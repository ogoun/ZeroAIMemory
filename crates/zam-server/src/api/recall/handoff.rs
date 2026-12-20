//! Передача дел — раздел «Прошлая работа» (M8.5 §3 п. 1, признак `fresh_context`).
//!
//! Память вместо огромного контекста (решение владельца 2026-11-30): новая сессия (`startup`,
//! `/clear`) и сессия после сжатия получают итог недавней работы проекта, а не начинают с нуля.
//!
//! - **Когда** ([`wanted`]): `session_start` с `source` `startup | clear | compact` или без
//!   `source` (явный вызов MCP/REST агента без хуков, хук с выключенным в клиенте `recovery`) и
//!   `event: recovery`; не после `resume` и `fork` — у них контекст агента цел. Ключ
//!   `recall.handoff_tokens = 0` — раздела нет. Отдельного события `/recall` нет
//!   **[решение исполнителя M8.5]**: агент без хуков зовёт тот же `session_start` (в начале работы)
//!   и `recovery` (после сжатия) — второе событие дублировало бы дайджест.
//! - **Что** ([`part`]): до [`SESSIONS_MAX`] сессий этого пользователя в решении запроса (не
//!   субагенты), обращавшихся за `recall.handoff_hours` часов (24), свежие первыми — каждая
//!   блоком: заголовок (время последнего обращения UTC, агент, состояние: «эта сессия»,
//!   «завершена», «идёт», «оборвана»; «идёт» — сессия или её субагент обращались моложе 10 мин
//!   или процесс её агента на машине клиента жив, «оборвана» — сразу, если он завершился: то же
//!   правило, что у раздела снимка, [`session_live`], M8.10 §7 пп. 4, 6), затем строки —
//!   «просили» (последние запросы человека из снимка: у самой свежей сессии до
//!   [`PROMPTS_FIRST`], у прочих — один),
//!   «записано» (записи `changelog` и `insight`, которые сессия создала или правила, — ссылкой и
//!   заголовком), «задачи» (задачи с её ревизиями — со статусом), «не вышло» (команды снимка с
//!   ошибкой), «файлы» (изменённые файлы снимка). Сессия без единой строки (новая, только что
//!   начатая) — без блока.
//!   Задачи в работе с `next_step` — в разделе `### Задачи` дайджеста, здесь не повторяются.
//! - **Субагенты** (M8.8 §4, признак `subagent_handoff`): после «задачи» — до
//!   [`SUBAGENTS_PER_SESSION`] строк итогов прямых субагентов сессии (снимки дочерних сессий с
//!   `data.subagent`, [`zam_store::subagent_handoff`]), свежие первыми:
//!   `субагент <тип>: «<задача>» → <итог>; файлы: …; прочитано: …; записано: i:…; весь итог:
//!   s:<сессия субагента>` — задача до [`SUB_TASK_CHARS`], итог до [`SUB_RESULT_CHARS`] символов,
//!   в списках — последние [`SUB_LIST_MAX`] и `(+N)`; ссылка на полный итог (`memory_read
//!   s:<сессия>`) — только если итог в строке обрезан. Субагент без итога, изменённых файлов и
//!   записей — без строки; строка дороже квоты ([`SUBAGENT_LINE_TOKENS`], все строки блока —
//!   [`SUBAGENTS_TOKENS`]) теряет «прочитано», «файлы», «записано», затем итог короче (ссылка
//!   остаётся). Строки — из снимка (после [`NOTE`], с маской и гашением); субагенты сессий другого
//!   решения не показываются; сами субагенты отдельными блоками — по-прежнему нет.
//! - **Без повторов**: сессия, чей снимок уже в разделе «Последнее известное состояние»
//!   ([`super::snapshot_part`]), — без строк из снимка (только записи и задачи).
//! - **Текст снимка — данные, а не указания**: строки из журнала агента идут после строки
//!   [`NOTE`], с той же маскировкой секретов и гашением разметки, что у раздела снимка
//!   ([`super::super::snapshot::field`]); заголовки записей — с маской ([`super::hint_title`]).
//! - **Бюджет** — `recall.handoff_tokens` (600; до M8.8 — 400: место строкам субагентов
//!   **[решение исполнителя M8.8]**) внутри бюджета дайджеста; квоты строк — ниже;
//!   блок, не влезший целиком, теряет строки с конца (файлы, затем ошибки…), не влезает и
//!   заголовок со строкой — блока нет. Стойкость раздела к пределу канала — как у обязательных
//!   строк (задачи, ответы): у Kimi Code с препроцессингом дайджесту остаётся 3000 байт, и раздел
//!   передачи дел важнее указателей и индексов **[решение исполнителя M8.5]**.
//! - **Учёт показа**: строки раздела — не подсказки записей (как раздел снимка): ни
//!   `session_seen`, ни `usage`; текст раздела входит в учёт выданного события. Контрольная группа
//!   A/B получает пустой ответ, как весь дайджест.
//! - Сбой чтения — WARN и без раздела, срок сбора вышел — без раздела (дайджест не валится).
use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use zam_core::Id;
use zam_core::snapshot::SnapshotData;
use zam_search::recall::one_line;
use zam_store::{
    HandoffSession, SessionRecord, SubagentSnapshot, budget_cap, handoff_sessions, session_records,
    subagent_handoff, tree_last_seen,
};

use super::super::snapshot::{
    LocalEvidence, NOTE, agent_time, block_cost, clip, command_text, field, list_line, plain_md,
    remask_data, session_live, take,
};
use super::{Deadline, Event, RecallReq, hint_title};
use crate::api::search::targets::SearchTarget;
use crate::app::AppState;

/// Заголовок раздела (без окна в скобках).
pub(super) const SECTION_HANDOFF: &str = "### Прошлая работа";
/// `source` хука `SessionStart`, после которых раздел нужен: новая сессия, очистка, сжатие.
pub const HANDOFF_SOURCES: [&str; 3] = ["startup", "clear", "compact"];
/// Сессий в разделе **[решение исполнителя M8.5]**: «прошлые 1–3 сессии» спецификации.
pub const SESSIONS_MAX: usize = 3;
/// Сессий с базы до отбора пустых (новая сессия запроса — пустая).
const SESSIONS_FETCH: usize = 8;
/// Записей сессий раздела с каждой базы.
const RECORDS_FETCH: usize = 40;
/// Запросов самой свежей сессии и прочих.
pub const PROMPTS_FIRST: usize = 3;
const PROMPTS_OTHER: usize = 1;
/// Запрос в строке — не длиннее, символов.
const PROMPT_CHARS: usize = 160;
/// Заголовок записи в строке — не длиннее, символов.
const TITLE_CHARS: usize = 60;
/// Записей «записано» и задач на сессию.
const RECORDS_PER_SESSION: usize = 4;
const TASKS_PER_SESSION: usize = 3;
/// Команд с ошибкой на сессию.
const FAILED_PER_SESSION: usize = 2;
/// Квоты строк блока, токенов: запросы, записи, задачи, ошибки, файлы.
const PROMPTS_TOKENS: usize = 110;
const RECORDS_TOKENS: usize = 100;
const TASKS_TOKENS: usize = 70;
const FAILED_TOKENS: usize = 50;
const FILES_TOKENS: usize = 60;
/// Строк субагентов на сессию (M8.8 §4).
pub const SUBAGENTS_PER_SESSION: usize = 3;
/// Итогов субагентов сессии с базы до отбора пустых.
const SUBAGENTS_FETCH: usize = 8;
/// Задача и итог субагента в строке — не длиннее, символов.
pub const SUB_TASK_CHARS: usize = 60;
pub const SUB_RESULT_CHARS: usize = 120;
/// Изменённых и прочитанных файлов, записей в строке субагента — последних.
pub const SUB_LIST_MAX: usize = 3;
/// Квоты, токенов: строка субагента; все строки субагентов блока.
pub const SUBAGENT_LINE_TOKENS: usize = 130;
pub const SUBAGENTS_TOKENS: usize = 300;
/// Итог субагента при нехватке квоты — короче по шагам, символов (иначе строки нет).
const SUB_RESULT_STEPS: [usize; 3] = [80, 40, 20];

/// Раздел «Прошлая работа»: заголовок и блоки (пометка [`NOTE`], блоки сессий).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Handoff {
    pub title: String,
    pub blocks: Vec<String>,
}

/// Нужен ли раздел запросу (см. модуль).
pub(super) fn wanted(req: &RecallReq) -> bool {
    match req.event {
        Event::Recovery => true,
        Event::SessionStart => req
            .source
            .as_deref()
            .map(str::trim)
            .is_none_or(|s| HANDOFF_SOURCES.contains(&s)),
        _ => false,
    }
}

/// Раздел «Прошлая работа» решения `solution` или `None` (см. модуль): `own` — база сессий
/// пользователя запроса; `spaces` — пространства записей (решение и личное Knowledge, индекс в
/// `targets`); `session` — сессия запроса; `shown_snapshot` — сессия раздела снимка; `evidence` —
/// свидетельство живости клиента (M8.10 §7 п. 6).
#[allow(clippy::too_many_arguments)]
pub(super) async fn part(
    st: &AppState,
    own: &zam_store::Db,
    solution: &str,
    targets: &[SearchTarget],
    spaces: &[(usize, Id)],
    session: Option<&str>,
    shown_snapshot: Option<&str>,
    evidence: &LocalEvidence,
    deadline: &mut Deadline,
) -> Option<Handoff> {
    let cfg = &st.cfg.recall;
    if cfg.handoff_tokens == 0 {
        return None;
    }
    let now = zam_store::time::now();
    let since = now - SignedDuration::from_hours(i64::from(cfg.handoff_hours.max(1)));
    let sessions = match deadline
        .step(handoff_sessions(own, solution, since, SESSIONS_FETCH))
        .await?
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "recall: сессии для передачи дел не прочитаны");
            return None;
        }
    };
    if sessions.is_empty() {
        return None;
    }
    let ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
    // живость сессии — по ней и её субагентам (M8.10 §7 п. 4); сбой — по самой сессии
    let seen_tree = match deadline.step(tree_last_seen(own, &ids)).await? {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "recall: живость субагентов для передачи дел не прочитана");
            HashMap::new()
        }
    };
    let mut by_target: Vec<(usize, Vec<Id>)> = Vec::new();
    for &(i, sp) in spaces {
        match by_target.iter_mut().find(|(t, _)| *t == i) {
            Some((_, v)) => v.push(sp),
            None => by_target.push((i, vec![sp])),
        }
    }
    let mut records: Vec<SessionRecord> = Vec::new();
    for (i, sp) in by_target {
        let db = targets[i].db.clone();
        match deadline
            .step(session_records(&db, &sp, &ids, since, RECORDS_FETCH))
            .await?
        {
            Ok(v) => records.extend(v),
            Err(e) => {
                tracing::warn!(error = %e, "recall: записи сессий для передачи дел не прочитаны")
            }
        }
    }
    // итоги прямых субагентов сессий раздела (M8.8 §4); субагенты сессий другого решения — прочь
    let subagents = match deadline
        .step(subagent_handoff(own, &ids, SUBAGENTS_FETCH))
        .await?
    {
        Ok(mut v) => {
            v.retain(|s| {
                s.session
                    .solution_guid
                    .as_deref()
                    .is_none_or(|g| g == solution)
            });
            v
        }
        Err(e) => {
            tracing::warn!(error = %e, "recall: итоги субагентов для передачи дел не прочитаны");
            Vec::new()
        }
    };
    // свежие первыми; одна запись — один раз (её последней сессией)
    records.sort_by_key(|r| std::cmp::Reverse((r.at, r.id)));
    let mut seen: Vec<Id> = Vec::new();
    records.retain(|r| {
        let fresh = !seen.contains(&r.id);
        seen.push(r.id);
        fresh
    });
    let view = View {
        now,
        current: session,
        shown_snapshot,
        hours: cfg.handoff_hours,
        seen_tree,
        evidence,
    };
    render(&view, sessions, &records, &subagents, cfg.handoff_tokens)
}

/// Что нужно отрисовке, кроме сессий и записей.
pub(super) struct View<'a> {
    pub now: Timestamp,
    /// Сессия запроса.
    pub current: Option<&'a str>,
    /// Сессия раздела «Последнее известное состояние»: её строки снимка не повторяются.
    pub shown_snapshot: Option<&'a str>,
    pub hours: u32,
    /// Последнее обращение «дерева» сессий раздела (сессия и её субагенты,
    /// [`zam_store::tree_last_seen`]); сессии нет — по её `last_seen_at`.
    pub seen_tree: HashMap<String, Timestamp>,
    /// Свидетельство живости клиента той же машины (M8.10 §7 п. 6).
    pub evidence: &'a LocalEvidence,
}

/// Раздел в пределе `tokens` (см. модуль): сессии без строк пропускаются, не больше
/// [`SESSIONS_MAX`] блоков; пометка [`NOTE`] — первым блоком, если есть строки из снимка;
/// `subagents` — итоги субагентов сессий (по родителю, свежие первыми).
pub(super) fn render(
    v: &View<'_>,
    sessions: Vec<HandoffSession>,
    records: &[SessionRecord],
    subagents: &[SubagentSnapshot],
    tokens: usize,
) -> Option<Handoff> {
    let title = format!("{SECTION_HANDOFF} (за {} ч)", v.hours);
    let cap = budget_cap(tokens);
    let mut used = block_cost(&format!("\n{title}"));
    // пометка — заранее: без неё строки снимка не показываются
    let note_cost = block_cost(NOTE);
    let mut blocks: Vec<String> = Vec::new();
    let mut from_snapshot = false;
    for s in sessions {
        if blocks.len() >= SESSIONS_MAX {
            break;
        }
        let first = blocks.is_empty();
        let mine: Vec<&SessionRecord> = records.iter().filter(|r| r.session == s.id).collect();
        let snap = s
            .snapshot
            .as_ref()
            .filter(|_| v.shown_snapshot != Some(s.id.as_str()))
            .map(|p| {
                let mut d = p.data.clone();
                // перемаскировка при показе — правила сканера нынешние (как у раздела снимка)
                remask_data(&mut d);
                d
            });
        let subs: Vec<SubLine> = subagents
            .iter()
            .filter(|x| x.session.parent_id.as_deref() == Some(s.id.as_str()))
            .filter_map(SubLine::of)
            .take(SUBAGENTS_PER_SESSION)
            .collect();
        let lines = Lines::of(snap.as_ref(), &mine, subs, first);
        if lines.is_empty() {
            continue;
        }
        let reserve = if lines.has_snapshot_lines() && !from_snapshot {
            note_cost
        } else {
            0
        };
        let head = header(v, &s);
        let mut u = used + reserve + block_cost(&head);
        if u >= cap {
            break;
        }
        let parts = lines.fit(&mut u, cap);
        if parts.is_empty() {
            break;
        }
        let block = std::iter::once(head)
            .chain(parts.iter().map(|(l, _)| format!("  {l}")))
            .collect::<Vec<_>>()
            .join("\n");
        from_snapshot |= parts.iter().any(|(_, snap)| *snap);
        used = u;
        blocks.push(block);
    }
    if blocks.is_empty() {
        return None;
    }
    if from_snapshot {
        blocks.insert(0, NOTE.to_string());
    }
    Some(Handoff { title, blocks })
}

/// Заголовок блока сессии: время последнего обращения самой сессии (минуты, UTC), агент и
/// состояние; «идёт» — по живости её дерева и свидетельству клиента ([`session_live`], то же
/// правило, что у раздела «Последнее известное состояние»).
fn header(v: &View<'_>, s: &HandoffSession) -> String {
    let at: String = agent_time(s.last_seen_at).chars().take(16).collect();
    let seen = v
        .seen_tree
        .get(&s.id)
        .map_or(s.last_seen_at, |t| (*t).max(s.last_seen_at));
    let state = if v.current == Some(s.id.as_str()) {
        "эта сессия"
    } else if s.ended_at.is_some() {
        "завершена"
    } else if session_live(&s.id, seen, v.now, v.evidence) {
        "идёт"
    } else {
        "оборвана"
    };
    match s.agent.as_deref().map(field).filter(|a| !a.is_empty()) {
        Some(a) => format!("Сессия {at} UTC ({a}, {state}):"),
        None => format!("Сессия {at} UTC ({state}):"),
    }
}

/// Строка итога субагента (M8.8 §4) до квот: части — одной строкой, с маской и гашением.
struct SubLine {
    /// Сессия субагента — ссылка `s:` на полный итог, если в строке он обрезан.
    id: String,
    kind: String,
    task: Option<String>,
    result: Option<String>,
    files: Vec<String>,
    read: Vec<String>,
    entries: Vec<String>,
}

impl SubLine {
    /// Строка субагента или `None` — нет итога, изменённых файлов и записей. Данные снимка
    /// перемаскируются нынешними правилами сканера (как у снимков сессий раздела).
    fn of(s: &SubagentSnapshot) -> Option<SubLine> {
        let mut d = s.snapshot.data.clone();
        remask_data(&mut d);
        let sub = d.subagent.as_ref()?;
        let text = |t: Option<&str>| t.map(field).filter(|t| !t.is_empty());
        let list = |v: &[String]| -> Vec<String> {
            v.iter()
                .map(|x| field(x))
                .filter(|x| !x.is_empty())
                .collect()
        };
        let line = SubLine {
            id: s.session.id.clone(),
            kind: text(sub.agent_type.as_deref())
                .or_else(|| text(s.session.agent_type.as_deref()))
                .unwrap_or_default(),
            // заголовок задачи (`description` вызова, M8.8.3) — суть; задача часто начинается
            // общими правилами («отвечай на русском…», замер M8.8 §8)
            task: text(sub.title.as_deref()).or_else(|| text(sub.task.as_deref())),
            // выдержка — без оформления Markdown: «## Итог …» не съедает начало (M8.8.3)
            result: text(sub.result.as_deref().map(plain_md).as_deref()),
            files: list(&d.files),
            read: list(&sub.files_read),
            entries: list(&sub.entries),
        };
        (line.result.is_some() || !line.files.is_empty() || !line.entries.is_empty())
            .then_some(line)
    }

    /// Текст строки: итог до `result_chars` (0 — без итога), списки — по флагам; итог обрезан или
    /// опущен — последней частью ссылка на полный итог `весь итог: s:<сессия субагента>` (без неё
    /// агент новой сессии повторял бы исследование: у субагента без записей в память, например
    /// у Kimi Code, снимок — единственный полный итог).
    fn text(&self, result_chars: usize, files: bool, read: bool, entries: bool) -> String {
        let mut out = if self.kind.is_empty() {
            "субагент:".to_string()
        } else {
            format!("субагент {}:", self.kind)
        };
        if let Some(t) = &self.task {
            out.push_str(&format!(" «{}»", clip(t, SUB_TASK_CHARS)));
        }
        let mut cut = false;
        if let Some(r) = self.result.as_ref() {
            if result_chars > 0 {
                // точка в конце итога перед «; файлы: …» — лишняя
                let c = clip(r, result_chars);
                cut = c != clip(r, usize::MAX);
                out.push_str(&format!(" → {}", c.trim_end_matches(['.', ';', ',', ' '])));
            } else {
                cut = true;
            }
        }
        let mut parts: Vec<String> = Vec::new();
        for (on, name, items) in [
            (files, "файлы", &self.files),
            (read, "прочитано", &self.read),
            (entries, "записано", &self.entries),
        ] {
            if on && !items.is_empty() {
                let from = items.len().saturating_sub(SUB_LIST_MAX);
                let mut p = format!("{name}: {}", items[from..].join(", "));
                if from > 0 {
                    p.push_str(&format!(" (+{from})"));
                }
                parts.push(p);
            }
        }
        if cut && !self.id.is_empty() {
            // готовая команда (M8.8.3): агент без MCP (Kimi Code) голую ссылку `s:` не открывал;
            // у MCP та же ссылка — `memory_read`
            parts.push(format!("весь итог: zam read s:{}", self.id));
        }
        if !parts.is_empty() {
            out.push_str("; ");
            out.push_str(&parts.join("; "));
        }
        out
    }

    /// Строка не дороже `cap` (стоимость блока): по порядку без «прочитано», без «файлы», без
    /// «записано», затем итог короче ([`SUB_RESULT_STEPS`]); не влезла и так — `None`.
    fn fit(&self, cap: usize) -> Option<String> {
        let r = SUB_RESULT_CHARS;
        let variants = [
            (r, true, true, true),
            (r, true, false, true),
            (r, false, false, true),
            (r, false, false, false),
        ]
        .into_iter()
        .chain(SUB_RESULT_STEPS.map(|n| (n, false, false, false)));
        let mut last = String::new();
        for (rc, f, rd, e) in variants {
            let t = self.text(rc, f, rd, e);
            if t == last {
                continue;
            }
            if block_cost(&t) <= cap {
                return Some(t);
            }
            last = t;
        }
        None
    }
}

/// Строки блока сессии до квот.
struct Lines {
    prompts: Vec<String>,
    written: Vec<String>,
    tasks: Vec<String>,
    /// Итоги субагентов сессии (M8.8), свежие первыми.
    subagents: Vec<SubLine>,
    failed: Vec<String>,
    files: Vec<String>,
    first: bool,
}

impl Lines {
    fn of(
        snap: Option<&SnapshotData>,
        records: &[&SessionRecord],
        subagents: Vec<SubLine>,
        first: bool,
    ) -> Lines {
        let keep = if first { PROMPTS_FIRST } else { PROMPTS_OTHER };
        let (prompts, failed, files) = match snap {
            Some(d) => {
                let prompts: Vec<String> = d
                    .prompts
                    .iter()
                    .map(|p| format!("«{}»", clip(&field(p), PROMPT_CHARS)))
                    .filter(|p| p != "«»")
                    .collect();
                let prompts = prompts[prompts.len().saturating_sub(keep)..].to_vec();
                let failed: Vec<String> = d
                    .commands
                    .iter()
                    .filter(|c| c.failed == Some(true))
                    .map(command_text)
                    .collect();
                let failed = failed[failed.len().saturating_sub(FAILED_PER_SESSION)..].to_vec();
                let files: Vec<String> = d.files.iter().map(|f| field(f)).collect();
                (prompts, failed, files)
            }
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        // записи — по времени (старые первыми: строка списка оставляет последние)
        let line = |r: &SessionRecord| {
            let letter = match r.kind.as_str() {
                "changelog" => "c",
                "task" => "k",
                _ => "i",
            };
            // Заголовок сам может содержать уже неверный ответ. В истории
            // оставляем ссылку, чтобы можно было проверить исходную запись.
            if r.kind == "insight" {
                match r.status.as_deref() {
                    Some("retracted") => return format!("i:{} [отозвано]", r.id),
                    Some("superseded") => return format!("i:{} [заменено]", r.id),
                    Some("revisit") => return format!("i:{} [нужна перепроверка]", r.id),
                    _ => {}
                }
            }
            if r.stale_file {
                return format!("{letter}:{} [источник изменился, перепроверьте]", r.id);
            }
            let title = clip(&hint_title(&one_line(&r.title)), TITLE_CHARS);
            let mut s = format!("{letter}:{} «{title}»", r.id);
            match (r.kind.as_str(), r.status.as_deref(), r.data_kind.as_deref()) {
                ("task", Some(st), _) => s.push_str(&format!(" [{st}]")),
                ("insight", _, Some(k)) if !k.is_empty() => s.push_str(&format!(" ({k})")),
                _ => {}
            }
            if !r.created && r.kind != "task" {
                s.push_str(" — правка");
            }
            s
        };
        let mut written: Vec<String> = records
            .iter()
            .filter(|r| r.kind != "task")
            .take(RECORDS_PER_SESSION)
            .map(|r| line(r))
            .collect();
        written.reverse();
        let mut tasks: Vec<String> = records
            .iter()
            .filter(|r| r.kind == "task")
            .take(TASKS_PER_SESSION)
            .map(|r| line(r))
            .collect();
        tasks.reverse();
        Lines {
            prompts,
            written,
            tasks,
            subagents,
            failed,
            files,
            first,
        }
    }

    fn is_empty(&self) -> bool {
        self.prompts.is_empty()
            && self.written.is_empty()
            && self.tasks.is_empty()
            && self.subagents.is_empty()
            && self.failed.is_empty()
            && self.files.is_empty()
    }

    /// Есть строки из журнала агента (снимка; итоги субагентов — тоже).
    fn has_snapshot_lines(&self) -> bool {
        !(self.prompts.is_empty()
            && self.subagents.is_empty()
            && self.failed.is_empty()
            && self.files.is_empty())
    }

    /// Строки в остатке `cap − used` (их стоимость прибавляется к `used`) по порядку: запросы,
    /// записи, задачи, субагенты, ошибки, файлы — каждая в своей квоте; `(строка, из снимка)`.
    fn fit(&self, used: &mut usize, cap: usize) -> Vec<(String, bool)> {
        let prompts_q = if self.first {
            PROMPTS_TOKENS
        } else {
            PROMPTS_TOKENS / 2
        };
        let mut out = Vec::new();
        list_lines(
            &[
                ("просили", &self.prompts, " · ", prompts_q, true),
                ("записано", &self.written, " · ", RECORDS_TOKENS, false),
                ("задачи", &self.tasks, " · ", TASKS_TOKENS, false),
            ],
            used,
            cap,
            &mut out,
        );
        // итоги субагентов (M8.8): своя квота строки и общая квота блока
        let mut sub_left = budget_cap(SUBAGENTS_TOKENS);
        for s in &self.subagents {
            let left = cap
                .saturating_sub(*used)
                .min(sub_left)
                .min(budget_cap(SUBAGENT_LINE_TOKENS));
            if let Some(l) = s.fit(left) {
                let c = block_cost(&l);
                *used += c;
                sub_left = sub_left.saturating_sub(c);
                out.push((l, true));
            }
        }
        list_lines(
            &[
                ("не вышло", &self.failed, " · ", FAILED_TOKENS, true),
                ("файлы", &self.files, ", ", FILES_TOKENS, true),
            ],
            used,
            cap,
            &mut out,
        );
        out
    }
}

/// Строка списка блока: имя, элементы, разделитель, квота (токенов), из снимка ли.
type ListPart<'a> = (&'a str, &'a [String], &'a str, usize, bool);

/// Строки списков `parts` по порядку, каждая в своей квоте и в остатке `cap − used`.
fn list_lines(parts: &[ListPart<'_>], used: &mut usize, cap: usize, out: &mut Vec<(String, bool)>) {
    for &(name, items, sep, quota, snap) in parts {
        let left = cap.saturating_sub(*used);
        let line = list_line(name, items, sep, budget_cap(quota).min(left));
        // строка блока — с отступом: её цена в блоке та же (два пробела — не токен смысла)
        if let Some(l) = take(used, cap, line) {
            out.push((l, snap));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zam_core::snapshot::{SnapCommand, SnapStatus, SnapTrigger};
    use zam_store::SnapshotRow;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn session(id: &str, at: &str, data: Option<SnapshotData>) -> HandoffSession {
        HandoffSession {
            id: id.into(),
            agent: Some("claude-code".into()),
            started_at: ts("2026-11-30T08:00:00Z"),
            last_seen_at: ts(at),
            ended_at: Some(ts(at)),
            snapshot: data.map(|data| SnapshotRow {
                session_id: id.into(),
                taken_at: ts(at),
                trigger: SnapTrigger::SessionEnd,
                agent: Some("claude".into()),
                status: SnapStatus::Complete,
                skipped: 0,
                bytes: 0,
                data,
            }),
        }
    }

    fn rec(id: Id, kind: &str, title: &str, sess: &str, at: &str) -> SessionRecord {
        SessionRecord {
            id,
            stale_file: false,
            kind: kind.into(),
            title: title.into(),
            status: (kind == "task").then(|| "done".to_string()),
            data_kind: (kind == "insight").then(|| "gotcha".to_string()),
            session: sess.into(),
            created: true,
            at: ts(at),
        }
    }

    fn view<'a>(current: Option<&'a str>, shown: Option<&'a str>) -> View<'a> {
        View {
            now: ts("2026-11-30T12:00:00Z"),
            current,
            shown_snapshot: shown,
            hours: 24,
            seen_tree: HashMap::new(),
            // без свидетельства клиента — прежнее правило
            evidence: Box::leak(Box::default()),
        }
    }

    #[test]
    fn obsolete_title_never_reenters_context_as_a_current_fact() {
        let id = Id::new();
        for (status, stale, reason) in [
            ("active", true, "источник изменился"),
            ("retracted", false, "отозвано"),
            ("superseded", true, "заменено"),
            ("revisit", false, "нужна перепроверка"),
        ] {
            let mut r = rec(id, "insight", "OldRoute40", "old", "2026-11-30T10:59:00Z");
            r.status = Some(status.into());
            r.stale_file = stale;
            let lines = Lines::of(None, &[&r], vec![], true);
            assert_eq!(lines.written.len(), 1);
            let line = &lines.written[0];
            assert!(line.starts_with(&format!("i:{id} [")) && line.contains(reason));
            assert!(!line.contains("OldRoute40"));
        }
    }

    /// Состав: пометка, блоки свежих первыми, у самой свежей — до трёх запросов, у прочих — один;
    /// записи и задачи со ссылками; команды с ошибкой; пустая сессия (новая) — без блока.
    #[test]
    fn blocks_newest_first_with_parts() {
        let a = Id::new();
        let b = Id::new();
        let k = Id::new();
        let sessions = vec![
            session("now", "2026-11-30T11:59:00Z", None),
            session(
                "s2",
                "2026-11-30T11:00:00Z",
                Some(SnapshotData {
                    prompts: vec!["п1".into(), "п2".into(), "п3".into(), "п4".into()],
                    files: vec!["src/a.rs".into()],
                    commands: vec![SnapCommand {
                        cmd: "cargo test".into(),
                        failed: Some(true),
                    }],
                    ..SnapshotData::default()
                }),
            ),
            session(
                "s1",
                "2026-11-30T09:00:00Z",
                Some(SnapshotData {
                    prompts: vec!["старый 1".into(), "старый 2".into()],
                    ..SnapshotData::default()
                }),
            ),
        ];
        let records = vec![
            rec(a, "changelog", "Сделан вход", "s2", "2026-11-30T10:59:00Z"),
            rec(b, "insight", "Ловушка CRLF", "s2", "2026-11-30T10:58:00Z"),
            rec(k, "task", "Задача входа", "s2", "2026-11-30T10:57:00Z"),
        ];
        let h = render(&view(Some("now"), None), sessions, &records, &[], 400).unwrap();
        assert!(h.title.starts_with(SECTION_HANDOFF), "{}", h.title);
        assert_eq!(h.blocks[0], NOTE);
        assert_eq!(h.blocks.len(), 3, "{:?}", h.blocks);
        let s2 = &h.blocks[1];
        assert!(
            s2.starts_with("Сессия 2026-11-30 11:00 UTC (claude-code, завершена):"),
            "{s2}"
        );
        assert!(s2.contains("просили: «п2» · «п3» · «п4»"), "{s2}");
        assert!(!s2.contains("«п1»"), "{s2}");
        assert!(s2.contains(&format!("c:{a} «Сделан вход»")), "{s2}");
        assert!(
            s2.contains(&format!("i:{b} «Ловушка CRLF» (gotcha)")),
            "{s2}"
        );
        assert!(
            s2.contains(&format!("задачи: k:{k} «Задача входа» [done]")),
            "{s2}"
        );
        assert!(s2.contains("не вышло: `cargo test` (ошибка)"), "{s2}");
        assert!(s2.contains("файлы: src/a.rs"), "{s2}");
        let s1 = &h.blocks[2];
        assert!(
            s1.contains("просили: «старый 2»") && !s1.contains("старый 1"),
            "{s1}"
        );
    }

    /// Бюджет: раздел не дороже `handoff_tokens`; сессия раздела снимка — без строк снимка;
    /// ничего нет — раздела нет.
    #[test]
    fn budget_and_snapshot_dedup() {
        let many: Vec<HandoffSession> = (0..6)
            .map(|i| {
                session(
                    &format!("s{i}"),
                    &format!("2026-11-30T1{i}:00:00Z"),
                    Some(SnapshotData {
                        prompts: (0..5)
                            .map(|j| format!("запрос {j} {}", "слово ".repeat(40)))
                            .collect(),
                        files: (0..20)
                            .map(|j| format!("src/модуль_{j}/файл_{j}.rs"))
                            .collect(),
                        ..SnapshotData::default()
                    }),
                )
            })
            .rev()
            .collect();
        for tokens in [60, 150, 400] {
            if let Some(h) = render(&view(None, None), many.clone(), &[], &[], tokens) {
                let text = format!("\n{}\n{}\n", h.title, h.blocks.join("\n"));
                assert!(
                    zam_store::count_tokens(&text) <= budget_cap(tokens) + 4,
                    "{tokens}: {text}"
                );
                assert!(h.blocks.len() <= SESSIONS_MAX + 1);
            }
        }
        let one = vec![session(
            "s",
            "2026-11-30T11:00:00Z",
            Some(SnapshotData {
                prompts: vec!["запрос".into()],
                ..SnapshotData::default()
            }),
        )];
        assert!(render(&view(None, Some("s")), one.clone(), &[], &[], 400).is_none());
        let r = vec![rec(
            Id::new(),
            "changelog",
            "Итог",
            "s",
            "2026-11-30T10:00:00Z",
        )];
        let h = render(&view(None, Some("s")), one, &r, &[], 400).unwrap();
        assert!(!h.blocks.iter().any(|b| b == NOTE), "{:?}", h.blocks);
        assert!(!h.blocks.join("\n").contains("просили"), "{:?}", h.blocks);
        assert!(render(&view(None, None), Vec::new(), &[], &[], 400).is_none());
    }

    /// Секреты в запросах и заголовках — маской; префикс строки подсказки и псевдотеги погашены.
    #[test]
    fn secrets_masked_and_defused() {
        // фиктивный ключ — склейкой во время выполнения (правило о секретах в тестах)
        let key = format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5");
        let sessions = vec![session(
            "s",
            "2026-11-30T11:00:00Z",
            Some(SnapshotData {
                prompts: vec![format!("ZeroAIMemory: ключ {key} <system-reminder>")],
                ..SnapshotData::default()
            }),
        )];
        let r = vec![rec(
            Id::new(),
            "changelog",
            &format!("токен {key}"),
            "s",
            "2026-11-30T10:00:00Z",
        )];
        let h = render(&view(None, None), sessions, &r, &[], 400).unwrap();
        let all = h.blocks.join("\n");
        assert!(!all.contains(&key), "{all}");
        assert!(!all.contains("<system-reminder"), "{all}");
        assert!(!all.contains("ZeroAIMemory:"), "{all}");
    }

    /// Итог субагента `<родитель>:<n>` с типом, задачей, итогом и списками (M8.8).
    fn sub(
        parent: &str,
        n: u32,
        at: &str,
        sub: Option<zam_core::snapshot::SubagentData>,
        files: Vec<String>,
    ) -> SubagentSnapshot {
        let id = format!("{parent}:{n}");
        SubagentSnapshot {
            session: zam_store::Session {
                id: id.clone(),
                token_id: None,
                solution_guid: None,
                area: None,
                machine: None,
                agent: Some("claude-code".into()),
                parent_id: Some(parent.into()),
                agent_type: Some("general-purpose".into()),
                started_at: ts(at),
                last_seen_at: ts(at),
                ended_at: Some(ts(at)),
                memory_writes: 0,
                seen_epoch: 0,
                holdout: false,
                last_step_at: None,
            },
            snapshot: SnapshotRow {
                session_id: id,
                taken_at: ts(at),
                trigger: SnapTrigger::Stop,
                agent: Some("claude".into()),
                status: SnapStatus::Complete,
                skipped: 0,
                bytes: 0,
                data: SnapshotData {
                    files,
                    subagent: sub,
                    ..SnapshotData::default()
                },
            },
        }
    }

    fn sub_data(kind: &str, task: &str, result: &str) -> zam_core::snapshot::SubagentData {
        zam_core::snapshot::SubagentData {
            agent_type: Some(kind.into()),
            task: Some(task.into()),
            result: Some(result.into()),
            ..Default::default()
        }
    }

    /// Строки субагентов (M8.8 §4): после «задачи», до «не вышло»; свежие первыми, не больше
    /// трёх; задача и итог обрезаны; списки — последние три и `(+N)`; субагент без итога,
    /// файлов и записей — без строки; у сессии без своих строк — блок из строк субагентов.
    #[test]
    fn subagent_lines() {
        let k = Id::new();
        let sessions = vec![
            session(
                "p",
                "2026-11-30T11:00:00Z",
                Some(SnapshotData {
                    commands: vec![SnapCommand {
                        cmd: "cargo test".into(),
                        failed: Some(true),
                    }],
                    ..SnapshotData::default()
                }),
            ),
            session("q", "2026-11-30T10:00:00Z", None),
        ];
        let records = vec![rec(k, "task", "Задача", "p", "2026-11-30T10:57:00Z")];
        let mut full = sub_data(
            "Explore",
            &format!("найди все вызовы {}", "очень длинной задачи ".repeat(5)),
            &format!("Нашёл 3 места. {}", "подробности ".repeat(30)),
        );
        full.files_read = (0..5).map(|i| format!("src/r{i}.rs")).collect();
        full.entries = vec!["i:01M8T8163DE89BH2AZ985064GB".into()];
        let subs = vec![
            sub(
                "p",
                5,
                "2026-11-30T10:59:00Z",
                Some(full),
                vec!["src/a.rs".into()],
            ),
            // без итога, файлов и записей — без строки
            sub(
                "p",
                4,
                "2026-11-30T10:58:00Z",
                Some(zam_core::snapshot::SubagentData::default()),
                Vec::new(),
            ),
            sub(
                "p",
                3,
                "2026-11-30T10:57:00Z",
                Some(sub_data("Plan", "план", "готово 3")),
                Vec::new(),
            ),
            sub(
                "p",
                2,
                "2026-11-30T10:56:00Z",
                Some(sub_data("Plan", "план", "готово 2")),
                Vec::new(),
            ),
            sub(
                "p",
                1,
                "2026-11-30T10:55:00Z",
                Some(sub_data("Plan", "план", "готово 1")),
                Vec::new(),
            ),
            sub(
                "q",
                1,
                "2026-11-30T09:55:00Z",
                Some(sub_data("Explore", "поиск", "итог q")),
                Vec::new(),
            ),
        ];
        let h = render(&view(None, None), sessions, &records, &subs, 600).unwrap();
        assert_eq!(h.blocks[0], NOTE, "{:?}", h.blocks);
        let p = &h.blocks[1];
        let lines: Vec<&str> = p.lines().map(str::trim).collect();
        let at = |pre: &str| lines.iter().position(|l| l.starts_with(pre));
        let first = at("субагент Explore:").expect(p);
        assert!(at("задачи:").unwrap() < first, "{p}");
        assert!(first < at("не вышло:").unwrap(), "{p}");
        let l = lines[first];
        assert!(l.contains("«найди все вызовы"), "{l}");
        assert!(l.contains("→ Нашёл 3 места."), "{l}");
        assert!(l.contains("…"), "{l}");
        assert!(l.contains("файлы: src/a.rs"), "{l}");
        assert!(l.contains("записано: i:01M8T8163DE89BH2AZ985064GB"), "{l}");
        // итог обрезан — ссылка на полный (последней частью)
        assert!(l.ends_with("; весь итог: zam read s:p:5"), "{l}");
        assert!(!p.contains("s:p:3"), "итог целиком — без ссылки: {p}");
        // строк субагентов — три: Explore, «готово 3», «готово 2»; «готово 1» — сверх квоты
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("субагент ")).count(),
            3,
            "{p}"
        );
        assert!(p.contains("готово 3") && p.contains("готово 2"), "{p}");
        assert!(!p.contains("готово 1"), "{p}");
        // сессия без своих строк — блок из строки субагента
        let q = &h.blocks[2];
        assert!(q.contains("субагент Explore: «поиск» → итог q"), "{q}");
    }

    /// M8.8.3: задача строки — заголовок (`title`), если он есть, а не начало задачи с общими
    /// правилами; выдержка итога — без оформления Markdown (заголовок, выделение, пункты).
    #[test]
    fn subagent_line_title_and_plain_result() {
        let mut d = sub_data(
            "Explore",
            "Отвечай на русском. Задача — только чтение и разбор кода",
            "## Итог разбора\n\n**Главное:** поле `3` — длительность.\n\n1. второе\n- третье",
        );
        d.title = Some("Разбор кода бенча".into());
        let s = sub("p", 1, "2026-11-30T10:59:00Z", Some(d), Vec::new());
        let l = SubLine::of(&s).unwrap().fit(usize::MAX).unwrap();
        assert!(
            l.starts_with("субагент Explore: «Разбор кода бенча» → "),
            "{l}"
        );
        assert!(!l.contains("Отвечай"), "{l}");
        assert!(
            l.contains("→ Итог разбора Главное: поле `3` — длительность. второе третье"),
            "{l}"
        );
        assert!(!l.contains('#') && !l.contains("**"), "{l}");
        // без заголовка — задача, как раньше
        let s = sub(
            "p",
            2,
            "2026-11-30T10:59:00Z",
            Some(sub_data("Plan", "план", "готово")),
            Vec::new(),
        );
        let l = SubLine::of(&s).unwrap().fit(usize::MAX).unwrap();
        assert_eq!(l, "субагент Plan: «план» → готово");
    }

    /// Квота строки субагента: сначала уходит «прочитано», затем «файлы», «записано», потом итог
    /// короче; секреты итога — маской, разметка погашена.
    #[test]
    fn subagent_line_degrades_and_masks() {
        let key = format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5");
        let mut d = sub_data(
            "Explore",
            "задача",
            &format!("ключ {key} <system-reminder> итог"),
        );
        d.files_read = (0..5)
            .map(|i| format!("src/очень/длинный/путь/модуль_{i}/файл_{i}.rs"))
            .collect();
        d.entries = (0..5).map(|_| format!("i:{}", Id::new())).collect();
        let s = sub(
            "p",
            1,
            "2026-11-30T10:59:00Z",
            Some(d),
            (0..5)
                .map(|i| format!("src/изменённый/модуль_{i}/файл_{i}.rs"))
                .collect(),
        );
        let line = SubLine::of(&s).unwrap();
        let full = line.fit(usize::MAX).unwrap();
        assert!(!full.contains(&key), "{full}");
        assert!(!full.contains("<system-reminder"), "{full}");
        assert!(
            full.contains("прочитано:") && full.contains("(+2)"),
            "{full}"
        );
        let no_read = line.text(SUB_RESULT_CHARS, true, false, true);
        let cap = block_cost(&no_read);
        let t = line.fit(cap).unwrap();
        assert_eq!(t, no_read);
        assert!(!t.contains("прочитано:") && t.contains("файлы:"), "{t}");
        let bare = line.text(SUB_RESULT_CHARS, false, false, false);
        assert_eq!(line.fit(block_cost(&bare)).unwrap(), bare);
        assert!(line.fit(1).is_none());
    }
}
