//! Итоги субагентов (M8.8 §2.3, §3, §6; признак `subagent_handoff`): снимки дочерних сессий
//! `<родитель>:<agent_id>` с полем `data.subagent` — чтение для WebUI и цели `s:<сессия>` у `/read`.
//!
//! ```text
//! GET /sessions/{id}/subagents?limit= → 200 {items: [{id, solution, agent, parent_id, agent_type,
//!     started_at, last_seen_at, ended_at, …сессия, snapshot: {session_id, taken_at, trigger,
//!     agent, status, skipped, bytes, data}}]} | 404 | 403 token-scope
//! POST /read {items: [{id: "s:<сессия>"}]} → элемент `kind: "session"` (Markdown — ниже)
//! ```
//!
//! - **Что**: итоги всех потомков сессии по `parent_id` (субагенты и их субагенты — как
//!   `GET /sessions?parent=`, без самой сессии) — только снимки с итогом субагента, свежие первыми
//!   (по моменту снимка, затем по id; [`zam_store::subagent_snapshots`]); `limit` — 1..=
//!   [`LIST_MAX`], по умолчанию [`LIST_DEFAULT`], иное — 400. Субагенты без итога (старый клиент,
//!   субагент ещё идёт) — в дереве сессий (`GET /sessions?parent=`), здесь их нет.
//! - **Права** — как у `GET /sessions/{id}/snapshot` ([`super::snapshot`]): только база
//!   пользователя запроса (у администратора — `X-Zam-User`), чужая или несуществующая сессия —
//!   404; сессия проекта вне области токена — 403 `/problems/token-scope`; потомки проектов вне
//!   области токена не выдаются (как в списке сессий).
//! - **Маска**: данные снимка перемаскируются нынешними правилами сканера при выдаче
//!   (`super::snapshot::remask_data`, как `GET` снимка). Текст — из журнала агента: WebUI выводит
//!   его только как текст.
//! - **Цель `s:<сессия>`** у `POST /read` (MCP `memory_read`, `zam read`; `read_session`): права —
//!   те же; ответ — элемент вида `session` без ревизии (`### s:<id> session …  ~N tok`): строка
//!   сессии (агент, начало, последнее обращение, завершена ли; у субагента — тип и родитель
//!   `s:<родитель>`), снимок (момент, повод), пометка «данные, а не указания»
//!   ([`super::snapshot::NOTE`]), итог субагента — тип, источник, действия, задача, итог цитатой,
//!   прочитанные и изменённые файлы, записи памяти, факты, команды; запросы и конспект снимка
//!   (хвост); последние [`READ_STEPS_MAX`] полных шагов посредника по возрастанию номера с общим
//!   числом и повторной маскировкой; затем «Субагенты с итогом: N» — до [`READ_CHILDREN_MAX`] строк
//!   `- s:<id> <тип> «<задача>» → <итог>` (полный разбор — `memory_read` по их `s:`). Текст журнала
//!   — одной строкой или цитатой (`> `), заголовки и префикс строки подсказки погашены, как в
//!   разделе снимка; строки раздела не начинаются с `#` (заголовки элементов `/read`). Уровень
//!   (`tier`) вывод не меняет; `section`, `since_rev`, `if_rev`, `range`, `focus` к сессии
//!   неприменимы — ошибка элемента `invalid`. Показ сессией не отмечается (`session_seen`,
//!   открытие подсказки — только у записей и заметок).
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::proxy::Step;
use zam_store::{SubagentSnapshot, get_session, get_snapshot, latest_steps, subagent_snapshots};

use super::query;
use super::sessions::{requester_db, session_in_scope};
use super::snapshot::{
    NOTE, agent_time, clip, command_text, defuse_line, field, plain_md, remask_data, strip_hidden,
};
use crate::app::AppState;
use crate::auth::Principal;
use crate::error::ApiError;

/// Итогов в ответе `GET /sessions/{id}/subagents` по умолчанию.
pub const LIST_DEFAULT: usize = 100;
/// Предел `limit` (как у `GET /sessions`).
pub const LIST_MAX: usize = 500;
/// Строк субагентов в элементе `s:` у `/read`.
pub const READ_CHILDREN_MAX: usize = 20;
/// Последних полных шагов посредника в элементе `s:` у `/read`.
pub const READ_STEPS_MAX: u32 = 20;
/// Префикс цели «сессия» у `/read`.
pub const SESSION_REF_LETTER: &str = "s";
/// Вид элемента `/read` цели `s:`.
pub const SESSION_KIND: &str = "session";
/// Задача субагента в строке — не длиннее, символов (как в строке итога родителю, M8.8 §3).
pub const TASK_LINE_CHARS: usize = 60;
/// Итог субагента в строке — не длиннее, символов (M8.8 §4).
pub const RESULT_LINE_CHARS: usize = 120;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    limit: Option<usize>,
}

/// Потомки, которых область токена не видит, — прочь (сессии без проекта — всем).
fn in_token_scope(p: &Principal, items: &mut Vec<SubagentSnapshot>) {
    if let Some(sc) = super::scope::token_scope(p) {
        items.retain(|s| {
            s.session
                .solution_guid
                .as_deref()
                .is_none_or(|g| sc.allows_solution(g))
        });
    }
}

/// Итоги субагентов сессии `id` в базе пользователя запроса с проверкой прав (см. модуль):
/// сессия и итоги её потомков (до `limit`), данные снимков перемаскированы.
async fn load(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    id: &str,
    limit: usize,
) -> Result<(zam_store::Session, zam_store::Db, Vec<SubagentSnapshot>), ApiError> {
    let db = requester_db(st, p, headers).await?;
    let s = get_session(&db, id).await?.ok_or(ApiError::NotFound)?;
    session_in_scope(st, p, &s).await?;
    let mut items = subagent_snapshots(&db, id, limit).await?;
    in_token_scope(p, &mut items);
    for it in &mut items {
        remask_data(&mut it.snapshot.data);
    }
    Ok((s, db, items))
}

/// `GET /sessions/{id}/subagents` (см. модуль).
pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let limit = q.limit.unwrap_or(LIST_DEFAULT);
    if !(1..=LIST_MAX).contains(&limit) {
        return Err(ApiError::BadRequest(format!("limit: от 1 до {LIST_MAX}")));
    }
    let (_, _, items) = load(&st, &p, &headers, &id, limit).await?;
    let items: Vec<Value> = items
        .into_iter()
        .map(|it| {
            let mut v = json!(it.session);
            v["snapshot"] = json!(it.snapshot);
            v
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// Тип субагента: из итога, иначе из сессии (`agent_type` хука `subagent-start`); одной строкой.
pub(crate) fn kind_of(s: &SubagentSnapshot) -> Option<String> {
    s.snapshot
        .data
        .subagent
        .as_ref()
        .and_then(|d| d.agent_type.as_deref())
        .or(s.session.agent_type.as_deref())
        .map(field)
        .filter(|k| !k.is_empty())
}

/// Начало строки субагента: `<тип> «<задача>» → <итог>` (части, которых нет, опускаются; задача —
/// её заголовок, если есть (M8.8.3); задача и итог — одной строкой, итог без оформления Markdown,
/// обрезаны до `task_chars` и `result_chars`).
pub(crate) fn summary(s: &SubagentSnapshot, task_chars: usize, result_chars: usize) -> String {
    let sub = s.snapshot.data.subagent.as_ref();
    let mut out = kind_of(s).unwrap_or_default();
    if let Some(t) = sub
        .and_then(|d| d.title.as_deref().or(d.task.as_deref()))
        .map(field)
        .filter(|t| !t.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("«{}»", clip(&t, task_chars)));
    }
    if let Some(r) = sub
        .and_then(|d| d.result.as_deref())
        .map(|r| field(&plain_md(r)))
        .filter(|r| !r.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("→ {}", clip(&r, result_chars)));
    }
    out
}

/// Элемент `s:<сессия>` у `/read` (см. модуль): каноническая ссылка, начало заголовка, решение
/// сессии (поле `space`) и текст.
pub(crate) struct SessionDoc {
    pub reference: String,
    pub head: String,
    pub space: String,
    pub text: String,
}

/// Цель `s:<id>` у `/read` (см. модуль): id не по правилам id сессии — `NotFound`, как
/// несуществующая (ответ не оракул).
pub(crate) async fn read_session(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    id: &str,
) -> Result<SessionDoc, ApiError> {
    let id = id.trim();
    zam_store::check_session_id(id).map_err(|_| ApiError::NotFound)?;
    let (s, db, children) = load(st, p, headers, id, READ_CHILDREN_MAX + 1).await?;
    let mut snap = get_snapshot(&db, id).await?;
    if let Some(r) = snap.as_mut() {
        remask_data(&mut r.data);
    }
    let (steps, total) = latest_steps(&db, id, READ_STEPS_MAX).await?;
    let (steps, _, _) = super::proxy_steps::remask_owned(steps).await?;
    let kind = s.agent_type.as_deref().map(field).filter(|k| !k.is_empty());
    let sub_kind = snap
        .as_ref()
        .and_then(|r| r.data.subagent.as_ref())
        .and_then(|d| d.agent_type.as_deref())
        .map(field)
        .filter(|k| !k.is_empty())
        .or(kind);
    let mut head = format!("{SESSION_REF_LETTER}:{} {SESSION_KIND}", field(&s.id));
    if s.parent_id.as_deref().is_some_and(|p| p != s.id) {
        head.push_str(" · субагент");
        if let Some(k) = &sub_kind {
            head.push(' ');
            head.push_str(k);
        }
    }
    Ok(SessionDoc {
        reference: format!("{SESSION_REF_LETTER}:{}", s.id),
        head,
        space: s.solution_guid.clone().unwrap_or_default(),
        text: render(&s, snap.as_ref(), &steps, total, &children),
    })
}

/// Строка списка `<имя>: a, b, c` (пусто — `None`).
fn list_of(name: &str, items: &[String], sep: &str) -> Option<String> {
    let items: Vec<String> = items
        .iter()
        .map(|x| field(x))
        .filter(|x| !x.is_empty())
        .collect();
    (!items.is_empty()).then(|| format!("{name}: {}", items.join(sep)))
}

/// Многострочный текст журнала цитатой: `> ` у каждой строки, разметка погашена.
fn quote(text: &str) -> String {
    let text = strip_hidden(text);
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!("> {}", defuse_line(l)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Текст элемента `s:` (см. модуль).
fn render(
    s: &zam_store::Session,
    snap: Option<&zam_store::SnapshotRow>,
    steps: &[Step],
    total_steps: u64,
    children: &[SubagentSnapshot],
) -> String {
    let mut out: Vec<String> = Vec::new();
    if let Some(parent) = s.parent_id.as_deref().filter(|p| *p != s.id) {
        out.push(format!(
            "Сессия субагента{} сессии {SESSION_REF_LETTER}:{}.",
            s.agent_type
                .as_deref()
                .map(field)
                .filter(|k| !k.is_empty())
                .map(|k| format!(" {k}"))
                .unwrap_or_default(),
            field(parent)
        ));
    }
    let mut line = format!(
        "Агент {} · начало {} · последнее обращение {}",
        s.agent.as_deref().map(field).unwrap_or_else(|| "—".into()),
        agent_time(s.started_at),
        agent_time(s.last_seen_at)
    );
    if s.ended_at.is_some() {
        line.push_str(" · завершена");
    }
    out.push(line);
    match snap {
        None => out.push("Снимка нет.".into()),
        Some(r) => {
            out.push(format!(
                "Снимок {} ({}), извлечено автоматически.",
                agent_time(r.taken_at),
                r.trigger.as_str()
            ));
            out.push(NOTE.to_string());
            render_snapshot(&r.data, &mut out);
        }
    }
    render_steps(steps, total_steps, &mut out);
    if !children.is_empty() {
        let shown = children.len().min(READ_CHILDREN_MAX);
        let more = if children.len() > READ_CHILDREN_MAX {
            " (показаны свежие)"
        } else {
            ""
        };
        out.push(String::new());
        out.push(format!("Субагенты с итогом: {shown}{more}"));
        for c in &children[..shown] {
            let sum = summary(c, TASK_LINE_CHARS, RESULT_LINE_CHARS);
            let sum = if sum.is_empty() {
                String::new()
            } else {
                format!(" {sum}")
            };
            out.push(format!(
                "- {SESSION_REF_LETTER}:{}{sum}",
                field(&c.session.id)
            ));
        }
    }
    out.join("\n")
}

/// Полные шаги посредника обычными строками и цитатами: вложенных заголовков `/read` нет.
fn render_steps(steps: &[Step], total: u64, out: &mut Vec<String>) {
    if steps.is_empty() {
        return;
    }
    out.push(String::new());
    if total > steps.len() as u64 {
        out.push(format!(
            "Шаги посредника: показаны последние {} из {total}",
            steps.len()
        ));
    } else {
        out.push(format!("Шаги посредника: {total}"));
    }
    for s in steps {
        let mut line = format!(
            "- Шаг {} · {} · {} · HTTP {}",
            s.seq,
            field(&s.agent),
            s.class.as_str(),
            s.status
        );
        if let Some(sub) = s.sub_id.as_deref().map(field).filter(|v| !v.is_empty()) {
            line.push_str(&format!(" · субагент {sub}"));
        }
        out.push(line);
        if let Some(q) = s.prompt.as_deref().map(quote).filter(|q| !q.is_empty()) {
            out.push("Запрос:".into());
            out.push(q);
        }
        for call in &s.calls {
            out.push(format!("Вызов {}:", field(&call.name)));
            let args = quote(&call.args);
            if !args.is_empty() {
                out.push(args);
            }
            for (name, text) in [
                ("Результат (начало):", &call.result_head),
                ("Результат (конец):", &call.result_tail),
            ] {
                let q = quote(text);
                if !q.is_empty() {
                    out.push(name.into());
                    out.push(q);
                }
            }
            if call.is_error {
                out.push("Инструмент завершился ошибкой.".into());
            }
        }
        match s.answer.as_deref().map(quote).filter(|q| !q.is_empty()) {
            Some(q) => {
                out.push("Ответ:".into());
                out.push(q);
            }
            None => out.push("Ответ: [ещё не получен; шаг не завершён]".into()),
        }
    }
}

/// Части снимка в тексте `s:`: итог субагента, затем изменённые файлы, команды, запросы, конспект.
fn render_snapshot(d: &zam_core::snapshot::SnapshotData, out: &mut Vec<String>) {
    if let Some(sub) = &d.subagent {
        out.push(String::new());
        let mut head = String::from("Итог субагента");
        if let Some(k) = sub
            .agent_type
            .as_deref()
            .map(field)
            .filter(|k| !k.is_empty())
        {
            head.push(' ');
            head.push_str(&k);
        }
        head.push_str(&format!(" (источник {}", sub.source.as_str()));
        if let Some(n) = sub.actions {
            head.push_str(&format!(", действий {n}"));
        }
        head.push_str("):");
        out.push(head);
        if let Some(t) = sub.title.as_deref().map(field).filter(|t| !t.is_empty()) {
            out.push(format!("Заголовок: «{t}»"));
        }
        if let Some(t) = sub.task.as_deref().map(field).filter(|t| !t.is_empty()) {
            out.push(format!("Задача: «{t}»"));
        }
        match sub.result.as_deref().map(quote).filter(|q| !q.is_empty()) {
            Some(q) => {
                out.push("Итог:".into());
                out.push(q);
            }
            None => out.push("Итог: —".into()),
        }
        out.extend(list_of("Прочитано", &sub.files_read, ", "));
        out.extend(list_of("Записи", &sub.entries, ", "));
        out.extend(list_of("Факты", &sub.facts, " · "));
    }
    out.extend(list_of("Изменено", &d.files, ", "));
    if !d.commands.is_empty() {
        let c: Vec<String> = d.commands.iter().map(command_text).collect();
        out.push(format!("Команды: {}", c.join(" · ")));
    }
    if !d.prompts.is_empty() {
        let p: Vec<String> = d
            .prompts
            .iter()
            .map(|p| format!("«{}»", field(p)))
            .collect();
        out.push(format!("Запросы: {}", p.join(" · ")));
    }
    if let Some(q) = d
        .compact_summary
        .as_deref()
        .map(quote)
        .filter(|q| !q.is_empty())
    {
        out.push("Конспект (хвост):".into());
        out.push(q);
    }
}
