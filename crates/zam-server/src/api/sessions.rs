//! Сессии агентов (§6.3, §10.3, §12; задача 5 M4).
//!
//! - `POST /sessions {id?, agent?, solution?, area?, parent_id?, agent_type?, tokens?}` → 201
//!   `{id}`: без `id` — UUIDv7; существующая сессия обновляется (известные поля дописываются,
//!   `last_seen_at` — сейчас). **Регистрация** — тело без `tokens`, `new_epoch` и `holdout` (её
//!   шлёт хук `session-start` на каждом старте, в том числе `resume`) — ещё и снимает отметку
//!   конца `ended_at`: завершённую сессию продолжили (M6 §8а; иначе её снимок после обрыва не
//!   показался бы никогда, а в списке она осталась бы «завершена»). Прочие обращения — учёт
//!   токенов, новая эпоха, метка A/B, запросы с `X-Zam-Session`, `PUT` снимка — отметку не
//!   трогают: хвост запросов после `SessionEnd` сессию не «оживляет». Времени события в запросах
//!   нет, поэтому при встречной гонке (`SessionEnd` прежнего процесса и регистрация нового
//!   почти одновременно) действует **пришедший последним**: обычный порядок — конец, затем
//!   регистрация — даёт открытую сессию; обратный оставляет отметку до следующей регистрации
//!   (любой `session-start` этой сессии), цена — раздел снимка, не показанный один раз.
//!   Машина и токен — из `X-Zam-Machine` и принципала. `parent_id` и
//!   `agent_type` (до 128 печатных символов) — сессия субагента (M4.5 §9.4): её создаёт хук
//!   `subagent-start` с id `<session>:<agent_id>`. `tokens: {pre_tool, post_tool_local,
//!   subagent_local}` (M4.5 §9.5) — прибавка выданного хуками с локальным выводом: число
//!   (токены, одна выдача) или `{calls, tokens}` (пачка, которую хук копил до сетевого
//!   вызова); прочие ключи и значения вне `0..=`[`TOKENS_MAX`] — 400 (события `/recall`
//!   сервер считает сам);
//! - `POST /sessions {id, new_epoch: true}` → 201 `{id, epoch}` (M6 §7.2): новая эпоха
//!   `session_seen` — выданное раньше выданным больше не считается (`(seen)`, подсказки,
//!   «уже выдавалось»; показ идей — без эпохи). Шлёт хук `checkpoint` на `PreCompact`
//!   отдельным запросом: старый сервер отвечает на неизвестное поле 400, и хук молча
//!   продолжает. Без `id` — 400; сессии нет — она создаётся с эпохой 1. Прочие источники
//!   новой эпохи — `/recall` (`session_start` с `source` `compact | resume | clear`,
//!   `event: recovery`);
//! - `POST /sessions {id, holdout: true|false}` → 201 `{id, holdout}` (M6 §12): контрольная
//!   группа агентного A/B — в такой сессии `/recall` хуков отдаёт пустой `text` (учёт ведётся,
//!   [`super::recall`]); `false` снимает. Шлёт хук `session-start` (`hooks.holdout`) отдельным
//!   запросом: старый сервер отвечает 400, хук молча продолжает. Без `id` — 400. Сессия
//!   субагента (`parent_id`) при регистрации наследует метку родителя — только в сторону `true`:
//!   `holdout: false` у субагента контрольной группы метку не снимает (ответ — `holdout: true`);
//!   после compact метка остаётся (та же сессия);
//! - `PATCH /sessions/{id} {ended: true|false, at?}` → 204 (`false` снимает отметку конца; её же
//!   снимает регистрация `POST /sessions` — см. выше). `at` (M8.10 §7 п. 2, признак
//!   `session_end_at`) — момент события у клиента RFC 3339 (иначе 400), сводится к
//!   `[started_at, сейчас]`: отметка конца — этот момент, `last_seen_at` не убывает
//!   ([`zam_store::end_session`]); без `at` — «сейчас». Старый сервер отвечает на поле 400
//!   (`deny_unknown_fields`), клиент повторяет без него;
//! - `GET /sessions/{id}` → `{id, agent, solution, area, machine, parent_id, agent_type,
//!   started_at, last_seen_at, ended_at, memory_writes, seen_epoch, claimed_tasks: [{id, title,
//!   status, next_step?, updated_at}], session_tasks: [{id, title, status, next_step?,
//!   updated_at, claimed}], task_stale_min, holdout, tokens: {<событие>: {calls, tokens,
//!   reread_calls?}}}` (решение контроллера R6, читает хук `checkpoint`; `claimed_tasks` — задачи
//!   журнала, захваченные сессией, M4.5; `next_step` — с M8.5, для инструкции сводки
//!   `PreCompact`, маска секретов — как у `title`; `updated_at` — с M8.7; `session_tasks` — задачи
//!   сессии `in_progress`/`blocked` (M8.7 §3.1, признак `session_tasks`: захвачены ею, её последняя
//!   ревизия или созданы ею; до 5, недавно менявшиеся первыми; маска — как у `claimed_tasks`);
//!   `task_stale_min` — `recall.task_stale_min`, порог «шаг устарел» для клиента, M8.7 §4.1;
//!   `tokens` — выданное сессии по событию, §9.5; `reread_calls` — повторные выдачи `/read`,
//!   есть только ненулевое, M6 §7.3; `seen_epoch` — эпоха `session_seen`, M6 §7.2; `holdout` —
//!   контрольная группа A/B, M6 §12). События учёта (M6 §8): `/recall` — `session_start`,
//!   `recovery` (без Rules), `rules` (резерв Rules этих двух), `prompt`, `post_tool`, `brief`;
//!   `/search` и `/read` с явной сессией, не из MCP — `search`, `read` (выдача в токенах);
//!   инструменты MCP — `mcp`, чтения `/read` из MCP — ещё `mcp_read` (вызов и `reread_calls`,
//!   токенов 0 — их считает `mcp`); хуки с локальным
//!   выводом — `pre_tool`, `post_tool_local`, `subagent_local`. С M7.5 (§8.8 п. 2, признак
//!   `sessions_opened`) — ещё `hints_shown` и `hints_opened` (`hints_of`): целей, показанных
//!   сессии подсказкой `/recall` (узлы и записи, каждая один раз во всех эпохах), и из них
//!   открытых агентом (`usage_opened`, M7.3 §6.6);
//! - `GET /sessions?solution=&limit=&tokens=&parent=` → `{items}` — свои, свежие первыми (50, до
//!   500); `tokens=true` — у каждой ещё `tokens`, `hints_shown` и `hints_opened`, как в
//!   `GET /sessions/{id}` (`zam sessions tokens --last N`, `cargo xtask ab`, страница сессий
//!   WebUI); у сессии со снимком (M6 §8а) или шагами посредника (M9.1 §8.4) — `snapshot_at`
//!   (момент снимка — поздний из снимка хука и начала последнего шага, как `taken_at` у
//!   `GET /sessions/{id}/snapshot`, [`super::snapshot`]);
//!   `parent=<id>` (M7 §5.8 п. 1, признак `sessions_parent`) — только сессии субагентов сессии
//!   `<id>` и их субагентов (потомки по `parent_id`, без самой сессии — самоссылка и цикл её не
//!   добавляют): `zam sessions tokens --subagents`, `cargo xtask ab`, WebUI; некорректный id —
//!   400, сессий нет — пустой `items`;
//! - `GET /sessions/unattributed?days=N` → `{items: [{day, event, calls, tokens}]}` — выданное
//!   без явной сессии по суткам UTC (M6 §7.1, [`unattributed`]).
//!
//! Сессия лежит в базе пользователя запроса (у администратора — `X-Zam-User` или он сам):
//! чужая сессия — 404. Помимо явного `POST` сессия создаётся первым запросом с
//! `X-Zam-Session` (поиск, `/read`, `/recall`) и записью в память ([`count_memory_writes`]).
//! Токен `ro` сессии ведёт: это служебный учёт, а не запись в память.
//!
//! **Счётчик записей в память** (решение контроллера R1) — одна точка: слой
//! [`count_memory_writes`] на маршрутах записи в память (узлы, вложения, записи журналов,
//! связи, Vault). Обязательство (решение контроллера R12): **любой** новый путь записи в
//! память идёт через маршруты `memory_routes` (`api::router`) — `cache_put` и `promote`
//! задачи 7 добавляются туда же, а MCP (задача 9) вызывает эти REST-маршруты через внутренний
//! `Router` (`oneshot`) и потому считается тем же слоем; запись в память в обход маршрутов
//! (прямой вызов `zam_store`) счётчик не увидит. Изменяющий запрос с `X-Zam-Session`, завершившийся
//! успехом (2xx), увеличивает `memory_writes` этой сессии в базе пользователя запроса; сессии
//! нет — она создаётся. Неудачная запись и чтение не считаются. Принципал слой получает из
//! [`PrincipalSlot`], который заполняет извлечение обработчика, — токен не проверяется дважды.
//! Сбой счётчика ответ не портит (WARN без id сессии и текста).
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{Id, SolutionGuid};
use zam_store::{
    Db, SessionFilter, SessionTouch, SpaceKind, TokenCount, add_memory_write, add_token_counts,
    bump_epoch, claimed_tasks, end_session, get_session, hints_shown_many, list_sessions,
    list_spaces, opened_by_sessions, register_session, session_epoch, session_holdout,
    session_tokens, sessions_tokens, set_holdout, snapshot_times, touch_session,
};

use super::search::targets::{ScopeReq, resolve_targets};
use super::{json_body, query};
use crate::app::AppState;
use crate::attrib::{MACHINE_HEADER, SESSION_HEADER, header_value, session_touch};
use crate::auth::{Principal, PrincipalSlot};
use crate::error::ApiError;

/// Сессий в списке по умолчанию.
const LIST_DEFAULT: usize = 50;
/// Предел списка сессий.
const LIST_MAX: usize = 500;
/// События `tokens` в `POST /sessions`: хуки с локальным выводом (M4.5 §9.5).
pub const LOCAL_TOKEN_EVENTS: [&str; 3] = ["pre_tool", "post_tool_local", "subagent_local"];
/// Предел `tokens` и `calls` одной прибавки.
pub const TOKENS_MAX: u64 = 1_000_000_000;

/// База пользователя запроса (без проверки существования: принципал уже проверен); у
/// администратора — пользователя `X-Zam-User`.
pub(super) async fn requester_db(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<Db, ApiError> {
    Ok(requester(st, p, headers).await?.1)
}

/// Пользователь запроса (у администратора — `X-Zam-User`) и его база.
pub(super) async fn requester(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<(Id, Db), ApiError> {
    let user = crate::auth::target_user(st, p, headers).await?;
    Ok((user.id, st.users.get(user.id).await?))
}

/// Подсказки сессий `ids` пользователя `user` (M7.5 §8.8 п. 2, признак `sessions_opened`):
/// `(hints_shown, hints_opened)` — целей, показанных сессии подсказкой `/recall` (`session_seen`
/// базы сессии), и из них открытых агентом (`usage_opened` баз целей: своей и владельцев чужих
/// решений, чьи цели сессии показаны). Сессии нет в ответе — `(0, 0)`. База чужого владельца
/// недоступна — её открытия не считаются (WARN без id сессий).
async fn hints_of(
    st: &AppState,
    user: Id,
    db: &Db,
    ids: &[String],
) -> Result<std::collections::HashMap<String, (i64, i64)>, ApiError> {
    let shown = hints_shown_many(db, ids).await?;
    let mut opened = opened_by_sessions(db, user, ids).await?;
    let mut owners: std::collections::BTreeSet<Id> = shown
        .values()
        .flat_map(|h| h.owners.iter().copied())
        .collect();
    owners.remove(&user);
    for owner in owners {
        let with: Vec<String> = ids
            .iter()
            .filter(|s| shown.get(*s).is_some_and(|h| h.owners.contains(&owner)))
            .cloned()
            .collect();
        let foreign = match st.users.get(owner).await {
            Ok(fdb) => opened_by_sessions(&fdb, user, &with).await,
            Err(e) => Err(e),
        };
        match foreign {
            Ok(m) => {
                for (s, n) in m {
                    *opened.entry(s).or_default() += n;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "сессии: открытия подсказок чужой базы не прочитаны")
            }
        }
    }
    Ok(ids
        .iter()
        .map(|s| {
            let n = shown.get(s).map_or(0, |h| h.shown);
            (s.clone(), (n, opened.get(s).copied().unwrap_or(0)))
        })
        .collect())
}

/// Сессия запроса (касание по запросу) и база пользователя запроса, где она лежит.
///
/// M6 §7.1: учёт `session_tokens`, отметки `session_seen` и пометки выданного — только при
/// **явной** сессии (`explicit`). Неявная — сессия, которую подставил MCP без
/// `X-Zam-Session` (R13): она нужна счётчику записей, но не учёту выдачи.
pub struct RequestSession {
    pub touch: SessionTouch,
    pub db: Db,
    /// Сессия задана телом или заголовком запроса, а не подставлена MCP (см. [`McpOrigin`]).
    pub explicit: bool,
    /// Запрос пришёл из инструмента MCP (внутренний клиент `Rest`): учёт ведёт
    /// `McpServer::call_tool` (`mcp::account`, событие `mcp`, в фоне после ответа), а `(seen)` не
    /// прячет фрагмент (субагенты на общем подключении).
    pub via_mcp: bool,
}

/// Признак внутреннего запроса MCP — расширение запроса (`http::Extensions`). Его ставит только
/// внутренний клиент `mcp::Rest`: снаружи заголовками его не подделать. `implicit` — сессию
/// подставил сервер ([`crate::mcp`], R13), агент её не задавал.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct McpOrigin {
    pub implicit: bool,
}

/// Сессия запроса без записи: `session_id` из тела сильнее `X-Zam-Session`; `None` — запрос
/// без сессии. Некорректный id — 400. `origin` — признак MCP из расширений запроса.
/// Эпоха `session_seen` здесь не читается (`touch.epoch` — 0): она нужна только выдаче —
/// [`seen_session`].
pub async fn request_session(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    origin: Option<&McpOrigin>,
    body_session: Option<&str>,
) -> Result<Option<RequestSession>, ApiError> {
    let Some(touch) = session_touch(p, headers, body_session)? else {
        return Ok(None);
    };
    // несуществующий пользователь (`X-Zam-User` администратора) — 404, а не новая пустая база
    // `users/<id>.db` (финальное ревью M4, M-3)
    let user = crate::auth::target_user(st, p, headers).await?;
    let db = st.users.get(user.id).await?;
    let via_mcp = origin.is_some();
    // id в теле агент задал сам; заголовок неявен, только если его подставил MCP
    let body = body_session.is_some_and(|s| !s.trim().is_empty());
    let explicit = body || !origin.is_some_and(|o| o.implicit);
    Ok(Some(RequestSession {
        touch,
        db,
        explicit,
        via_mcp,
    }))
}

/// Сессия запроса выдачи (`/read`, `/recall`, `/search`): только явная (M6 §7.1, неявная —
/// `None`) и с текущей эпохой `session_seen` в `touch.epoch` (§7.2).
///
/// Эпоха читается в начале запроса: и чтение выданного, и отметки запроса идут в неё. Новая
/// эпоха, пришедшая во время запроса, отметки не переносит — запрос отметит выданное в прежней
/// эпохе, и оно один раз повторится (журнал задачи 2, M5: перенос отметки в новую эпоху спрятал
/// бы текст, который агент потерял при сжатии контекста). Сбой чтения эпохи — ошибка хранилища
/// (вызывающий выдаёт ответ без отметок и пометок, WARN).
pub async fn seen_session(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    origin: Option<&McpOrigin>,
    body_session: Option<&str>,
) -> Result<Option<RequestSession>, ApiError> {
    let Some(mut s) = explicit_only(request_session(st, p, headers, origin, body_session).await?)
    else {
        return Ok(None);
    };
    s.touch.epoch = session_epoch(&s.db, &s.touch.id).await?;
    Ok(Some(s))
}

/// Сессия запроса с явной сессией (M6 §7.1); неявная — `None`, как запрос без сессии.
pub fn explicit_only(s: Option<RequestSession>) -> Option<RequestSession> {
    s.filter(|s| s.explicit)
}

/// Отмечает обращение сессии запроса (оценка, `/read`, `/recall`): сессия создаётся, если её
/// нет ([`request_session`] и `touch_session`).
pub async fn touch_from_request(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    origin: Option<&McpOrigin>,
    body_session: Option<&str>,
) -> Result<Option<RequestSession>, ApiError> {
    let Some(s) = request_session(st, p, headers, origin, body_session).await? else {
        return Ok(None);
    };
    touch_session(&s.db, &s.touch).await?;
    Ok(Some(s))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSession {
    id: Option<String>,
    agent: Option<String>,
    solution: Option<String>,
    area: Option<String>,
    parent_id: Option<String>,
    agent_type: Option<String>,
    tokens: Option<serde_json::Map<String, Value>>,
    /// Новая эпоха `session_seen` (M6 §7.2); нужен `id`.
    new_epoch: Option<bool>,
    /// Контрольная группа агентного A/B (M6 §12): `true` ставит, `false` снимает; нужен `id`.
    holdout: Option<bool>,
}

/// Прибавки `tokens` тела `POST /sessions` (см. модуль).
fn local_tokens(m: &serde_json::Map<String, Value>) -> Result<Vec<TokenCount>, ApiError> {
    let bad = |k: &str| {
        ApiError::BadRequest(format!(
            "tokens.{k}: число 0..={TOKENS_MAX} или {{calls, tokens}}"
        ))
    };
    let num = |v: &Value| v.as_u64().filter(|n| *n <= TOKENS_MAX);
    let mut out = Vec::with_capacity(m.len());
    for (k, v) in m {
        if !LOCAL_TOKEN_EVENTS.contains(&k.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "tokens.{k}: неизвестное событие (ожидается {})",
                LOCAL_TOKEN_EVENTS.join(", ")
            )));
        }
        let (calls, tokens) = match v {
            Value::Object(o) => {
                if o.keys().any(|x| x != "calls" && x != "tokens") {
                    return Err(bad(k));
                }
                let get = |f: &str| o.get(f).map_or(Some(0), num);
                (
                    get("calls").ok_or_else(|| bad(k))?,
                    get("tokens").ok_or_else(|| bad(k))?,
                )
            }
            _ => (1, num(v).ok_or_else(|| bad(k))?),
        };
        out.push(TokenCount {
            event: k.clone(),
            calls,
            tokens,
            reread_calls: 0,
        });
    }
    Ok(out)
}

/// `POST /sessions`.
pub async fn create(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: NewSession = json_body(body)?;
    let solution_guid = req
        .solution
        .as_deref()
        .map(|g| {
            g.trim()
                .parse::<SolutionGuid>()
                .map_err(|_| ApiError::BadRequest("solution: GUID решения".into()))
        })
        .transpose()?;
    // проект сессии вне области токена (M8.2 §1.2) — 403 `token-scope`, как его чтение
    if let Some(g) = &solution_guid {
        super::scope::require_solution_in_scope(&st, &p, g.as_str()).await?;
    }
    let tokens = req.tokens.as_ref().map(local_tokens).transpose()?;
    let blank = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let new_epoch = req.new_epoch == Some(true);
    let id = blank(req.id);
    if new_epoch && id.is_none() {
        return Err(ApiError::BadRequest("new_epoch: нужен id сессии".into()));
    }
    if req.holdout.is_some() && id.is_none() {
        return Err(ApiError::BadRequest("holdout: нужен id сессии".into()));
    }
    let touch = SessionTouch {
        id: id.unwrap_or_else(|| uuid::Uuid::now_v7().to_string()),
        token_id: p.token_id(),
        solution_guid,
        area: blank(req.area),
        machine: header_value(&headers, MACHINE_HEADER)?,
        agent: blank(req.agent),
        parent_id: blank(req.parent_id),
        agent_type: blank(req.agent_type),
        // регистрация и учёт хуков отметок `session_seen` не пишут
        epoch: 0,
    };
    let db = requester_db(&st, &p, &headers).await?;
    // регистрация (хук `session-start`) — без служебных полей: она же снимает отметку конца
    let register = req.tokens.is_none() && req.new_epoch.is_none() && req.holdout.is_none();
    match tokens.filter(|t| !t.is_empty()) {
        Some(t) => add_token_counts(&db, &touch, &t).await?,
        None if register => {
            if register_session(&db, &touch).await? {
                // без id сессии
                tracing::debug!("сессия возобновлена: отметка конца снята");
            }
        }
        None => touch_session(&db, &touch).await?,
    }
    let mut out = json!({ "id": touch.id });
    // сессия субагента наследует метку родителя (M6 §12) — только в сторону `true`: `holdout:
    // false` у субагента метку родителя не снимает (родитель — по `parent_id` тела или строки)
    let parent = match touch.parent_id.clone() {
        Some(p) => Some(p),
        None if req.holdout.is_some() => {
            get_session(&db, &touch.id).await?.and_then(|x| x.parent_id)
        }
        None => None,
    };
    let inherited = match parent.as_deref() {
        Some(p) => session_holdout(&db, p, None).await?,
        None => false,
    };
    match req.holdout {
        Some(on) => {
            let on = on || inherited;
            set_holdout(&db, &touch.id, on).await?;
            out["holdout"] = json!(on);
        }
        None if inherited => set_holdout(&db, &touch.id, true).await?,
        None => {}
    }
    if new_epoch {
        out["epoch"] = json!(bump_epoch(&db, &touch.id).await?);
    }
    Ok((StatusCode::CREATED, Json(out)))
}

/// Тело `PATCH /sessions/{id}`: `at` — момент события у клиента (RFC 3339, M8.10 §7 п. 2).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchSession {
    ended: bool,
    #[serde(default)]
    at: Option<String>,
}

/// `PATCH /sessions/{id}`: `at` не RFC 3339 — 400; сводится к `[started_at, сейчас]`
/// ([`end_session`]).
pub async fn patch(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, ApiError> {
    let req: PatchSession = json_body(body)?;
    let at = match req.at.as_deref().map(str::trim) {
        None => None,
        Some(s) => Some(
            s.parse::<jiff::Timestamp>()
                .map_err(|_| ApiError::BadRequest("at: момент RFC 3339".into()))?,
        ),
    };
    let db = requester_db(&st, &p, &headers).await?;
    if !end_session(&db, &id, req.ended, at).await? {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /sessions/{id}` — сессия, `claimed_tasks: [{id, title, status, next_step?, updated_at}]`
/// (задачи, захваченные сессией: в её базе и в пространстве решения сессии, M4.5 §3;
/// `updated_at` — M8.7 §3.1), `session_tasks: [{id, title, status, next_step?, updated_at,
/// claimed}]` (задачи сессии в работе, M8.7 §3.1, [`zam_store::session_tasks`]) и
/// `task_stale_min` — порог застоя шага `recall.task_stale_min` (M8.7 §4.1: по нему клиент
/// отличает свежий шаг от устаревшего). Сбой чтения задач — пустые списки (WARN без текста):
/// сессию он не портит.
pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (user, db) = requester(&st, &p, &headers).await?;
    let s = get_session(&db, &id).await?.ok_or(ApiError::NotFound)?;
    session_in_scope(&st, &p, &s).await?;
    let lists = tasks_of(&st, &p, &headers, &db, &s).await;
    let tokens = session_tokens(&db, &s.id).await?;
    let hints = hints_of(&st, user, &db, std::slice::from_ref(&s.id)).await?;
    let mut v = serde_json::to_value(&s).map_err(|e| ApiError::Internal(e.to_string()))?;
    // заголовки задач — в напоминание `Stop` агенту: по токену с маской секретов (задача 5 M7.1;
    // клиент маскирует ещё раз — для старого сервера)
    let mut tasks = json!(lists.claimed);
    super::agent_view::view_json(&p, &mut tasks, &["title", "next_step"]);
    v["claimed_tasks"] = tasks;
    let mut tasks = json!(lists.session);
    super::agent_view::view_json(&p, &mut tasks, &["title", "next_step"]);
    v["session_tasks"] = tasks;
    v["task_stale_min"] = json!(st.cfg.recall.task_stale_min);
    v["tokens"] = json!(tokens);
    let (shown, opened) = hints.get(&s.id).copied().unwrap_or_default();
    v["hints_shown"] = json!(shown);
    v["hints_opened"] = json!(opened);
    Ok(Json(v))
}

/// Сессия `s` — в области токена запроса (M8.2 §1.2): сессия проекта вне области — 403
/// `/problems/token-scope` (её задачи, учёт и снимок — содержимое этого проекта); сессия без
/// проекта — всем.
pub(crate) async fn session_in_scope(
    st: &AppState,
    p: &Principal,
    s: &zam_store::Session,
) -> Result<(), ApiError> {
    match s.solution_guid.as_deref() {
        Some(g) => super::scope::require_solution_in_scope(st, p, g).await,
        None => Ok(()),
    }
}

/// Задачи сессии `s` в области пользователя запроса (`claimed_tasks` и `session_tasks`, M8.7
/// §3.1) — сбой чтения задач даёт пустые списки (WARN без текста): сессию он не портит.
struct SessionTaskLists {
    claimed: Vec<zam_store::ClaimedTask>,
    session: Vec<zam_store::SessionTask>,
}

/// Задачи, захваченные сессией `s`, и задачи сессии в работе ([`zam_store::session_tasks`]: до
/// [`zam_store::SESSION_TASKS_MAX`] по всем базам, недавно менявшиеся первыми) в области
/// пользователя запроса ([`task_dbs`]).
async fn tasks_of(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    own: &Db,
    s: &zam_store::Session,
) -> SessionTaskLists {
    let now = zam_store::time::now();
    let dbs = task_dbs(st, p, headers, own, s).await;
    let mut out = SessionTaskLists {
        claimed: Vec::new(),
        session: Vec::new(),
    };
    for (db, spaces) in &dbs {
        match claimed_tasks(db, spaces, &s.id, now).await {
            Ok(v) => out.claimed.extend(v),
            Err(e) => tracing::warn!(error = %e, "сессия: захваченные задачи не прочитаны"),
        }
        match zam_store::session_tasks(db, spaces, &s.id, now, zam_store::SESSION_TASKS_MAX).await {
            Ok(v) => out.session.extend(v),
            Err(e) => tracing::warn!(error = %e, "сессия: задачи сессии не прочитаны"),
        }
    }
    // несколько баз — общий порядок и предел
    out.session
        .sort_by_key(|t| std::cmp::Reverse((t.updated_at, t.id)));
    out.session.truncate(zam_store::SESSION_TASKS_MAX);
    out
}

/// Базы и пространства задач сессии `s` в области пользователя запроса: личная база — Knowledge и
/// свои решения; база владельца решения сессии (если доступ действует) — только пространство
/// этого решения (финальное ревью M4.5, M-1: Knowledge владельца участнику не виден, даже если
/// id сессий совпали).
async fn task_dbs(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    own: &Db,
    s: &zam_store::Session,
) -> Vec<(Db, Vec<Id>)> {
    let mut dbs: Vec<(Db, Vec<Id>)> = Vec::new();
    match list_spaces(own).await {
        Ok(spaces) => dbs.push((
            own.clone(),
            spaces
                .iter()
                .filter(|sp| matches!(sp.kind, SpaceKind::Knowledge | SpaceKind::Solution))
                // область токена (M8.2 §1.2): решения и Knowledge вне неё — без задач
                .filter(|sp| super::scope::token_can_read(p, sp))
                .map(|sp| sp.id)
                .collect(),
        )),
        Err(e) => tracing::warn!(error = %e, "сессия: пространства личной базы не прочитаны"),
    }
    if let Some(g) = &s.solution_guid {
        let scope = ScopeReq {
            solution: Some(g.clone()),
            ..ScopeReq::default()
        };
        match resolve_targets(st, p, headers, &scope).await {
            Ok((targets, _)) => {
                for t in targets {
                    if t.solution.is_some() {
                        let ids = t.space_ids();
                        dbs.push((t.db, ids));
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "сессия: база решения для задач недоступна"),
        }
    }
    dbs
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    solution: Option<String>,
    limit: Option<usize>,
    /// `true` — у каждой сессии `tokens` (выданное по событию).
    tokens: Option<bool>,
    /// Только сессии субагентов этой сессии и их субагентов (потомки по `parent_id`; M7 §5.8
    /// п. 1, признак `sessions_parent`).
    parent: Option<String>,
}

/// `GET /sessions`.
pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let limit = q.limit.unwrap_or(LIST_DEFAULT);
    if !(1..=LIST_MAX).contains(&limit) {
        return Err(ApiError::BadRequest(format!("limit: от 1 до {LIST_MAX}")));
    }
    let solution = q
        .solution
        .as_deref()
        .map(|g| {
            g.trim()
                .parse::<SolutionGuid>()
                .map_err(|_| ApiError::BadRequest("solution: GUID решения".into()))
        })
        .transpose()?;
    // id родителя — по правилам id сессии (пустой, длинный, с управляющими символами — 400)
    let parent = q.parent.as_deref().map(str::trim);
    if let Some(id) = parent {
        zam_store::check_session_id(id)
            .map_err(|_| ApiError::BadRequest("parent: id сессии родителя".into()))?;
    }
    let (user, db) = requester(&st, &p, &headers).await?;
    let filter = SessionFilter {
        solution: solution.as_ref(),
        parent,
    };
    // ограниченный токен (M8.2 §1.2) — сессии без проекта и проектов его области: отбор после
    // чтения с наибольшим пределом, затем `limit`
    let items = match super::scope::token_scope(&p) {
        None => list_sessions(&db, filter, limit).await?,
        Some(sc) => {
            let mut all = list_sessions(&db, filter, LIST_MAX).await?;
            all.retain(|s| {
                s.solution_guid
                    .as_deref()
                    .is_none_or(|g| sc.allows_solution(g))
            });
            all.truncate(limit);
            all
        }
    };
    let ids: Vec<String> = items.iter().map(|s| s.id.clone()).collect();
    let snaps = snapshot_times(&db, &ids).await?;
    // учёт выданного и доля открытых подсказок (M7.5 §8.8 п. 2) — только с `tokens=true`
    let (mut tokens, hints) = if q.tokens == Some(true) {
        (
            Some(sessions_tokens(&db, &ids).await?),
            Some(hints_of(&st, user, &db, &ids).await?),
        )
    } else {
        (None, None)
    };
    let items: Vec<Value> = items
        .iter()
        .map(|s| {
            let mut v = json!(s);
            if let Some(t) = tokens.as_mut() {
                v["tokens"] = json!(t.remove(&s.id).unwrap_or_default());
            }
            if let Some(h) = hints.as_ref() {
                let (shown, opened) = h.get(&s.id).copied().unwrap_or_default();
                v["hints_shown"] = json!(shown);
                v["hints_opened"] = json!(opened);
            }
            // момент снимка — как у `GET …/snapshot`: поздний из снимка хука и шагов посредника
            // (0.0.37-m9.1.1, Д4 живой проверки 2026-12-09: у сессии только с шагами поля не
            // было, и WebUI не предлагал её снимок)
            let at = match (snaps.get(&s.id).copied(), s.last_step_at) {
                (Some(h), Some(st)) => Some(h.max(st)),
                (h, st) => h.or(st),
            };
            if let Some(at) = at {
                v["snapshot_at"] = json!(zam_store::time::fmt_ts(at));
            }
            v
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// Окно `GET /sessions/unattributed` по умолчанию, суток.
const UNATTRIBUTED_DAYS_DEFAULT: i64 = 30;
/// Предел окна `GET /sessions/unattributed`, суток.
const UNATTRIBUTED_DAYS_MAX: i64 = 366;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattributedQuery {
    days: Option<i64>,
}

/// `GET /sessions/unattributed?days=N` (M6 §7.1) → `{items: [{day, event, calls, tokens}]}` —
/// выданное без явной сессии (MCP без привязки) в базе пользователя запроса за N суток UTC
/// (сегодня — первые; 30 по умолчанию, до 366), свежие первыми.
pub async fn unattributed(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<UnattributedQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let days = q.days.unwrap_or(UNATTRIBUTED_DAYS_DEFAULT);
    if !(1..=UNATTRIBUTED_DAYS_MAX).contains(&days) {
        return Err(ApiError::BadRequest(format!(
            "days: от 1 до {UNATTRIBUTED_DAYS_MAX}"
        )));
    }
    let today = zam_store::time::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date();
    let since = today
        .checked_sub(jiff::Span::new().days(days - 1))
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let db = requester_db(&st, &p, &headers).await?;
    let items = zam_store::unattributed_tokens(&db, since).await?;
    Ok(Json(json!({ "items": items })))
}

/// Слой маршрутов записи в память: успешный изменяющий запрос с `X-Zam-Session` —
/// `memory_writes + 1` у этой сессии (см. модуль).
pub async fn count_memory_writes(
    State(st): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let write = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    // некорректный заголовок отклонит сам обработчик (атрибуция, 400)
    if !write || !matches!(header_value(req.headers(), SESSION_HEADER), Ok(Some(_))) {
        return next.run(req).await;
    }
    let headers = req.headers().clone();
    let slot = PrincipalSlot::default();
    req.extensions_mut().insert(slot.clone());
    let resp = next.run(req).await;
    if !resp.status().is_success() {
        return resp;
    }
    if let Some(p) = slot.take()
        && let Err(e) = count(&st, &p, &headers).await
    {
        tracing::warn!(error = %e, "счётчик записей в память сессии не обновлён");
    }
    resp
}

async fn count(st: &AppState, p: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(touch) = session_touch(p, headers, None)? else {
        return Ok(());
    };
    let user = crate::auth::target_user(st, p, headers).await?;
    let db = st.users.get(user.id).await?;
    add_memory_write(&db, &touch).await?;
    Ok(())
}
