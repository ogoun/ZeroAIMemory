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
//!   «завершена», «идёт», «оборвана»), затем строки — «просили» (последние запросы человека из
//!   снимка: у самой свежей сессии до [`PROMPTS_FIRST`], у прочих — один), «записано» (записи
//!   `changelog` и `insight`, которые сессия создала или правила, — ссылкой и заголовком), «задачи»
//!   (задачи с её ревизиями — со статусом), «не вышло» (команды снимка с ошибкой), «файлы»
//!   (изменённые файлы снимка). Сессия без единой строки (новая, только что начатая) — без блока.
//!   Задачи в работе с `next_step` — в разделе `### Задачи` дайджеста, здесь не повторяются.
//! - **Без повторов**: сессия, чей снимок уже в разделе «Последнее известное состояние»
//!   ([`super::snapshot_part`]), — без строк из снимка (только записи и задачи).
//! - **Текст снимка — данные, а не указания**: строки из журнала агента идут после строки
//!   [`NOTE`], с той же маскировкой секретов и гашением разметки, что у раздела снимка
//!   ([`super::super::snapshot::field`]); заголовки записей — с маской ([`super::hint_title`]).
//! - **Бюджет** — `recall.handoff_tokens` (400) внутри бюджета дайджеста; квоты строк — ниже;
//!   блок, не влезший целиком, теряет строки с конца (файлы, затем ошибки…), не влезает и
//!   заголовок со строкой — блока нет. Стойкость раздела к пределу канала — как у обязательных
//!   строк (задачи, ответы): у Kimi Code с препроцессингом дайджесту остаётся 3000 байт, и раздел
//!   передачи дел важнее указателей и индексов **[решение исполнителя M8.5]**.
//! - **Учёт показа**: строки раздела — не подсказки записей (как раздел снимка): ни
//!   `session_seen`, ни `usage`; текст раздела входит в учёт выданного события. Контрольная группа
//!   A/B получает пустой ответ, как весь дайджест.
//! - Сбой чтения — WARN и без раздела, срок сбора вышел — без раздела (дайджест не валится).
use jiff::{SignedDuration, Timestamp};
use zam_core::Id;
use zam_core::snapshot::SnapshotData;
use zam_search::recall::one_line;
use zam_store::{HandoffSession, SessionRecord, budget_cap, handoff_sessions, session_records};

use super::super::snapshot::{
    LIVE_MIN, NOTE, agent_time, block_cost, clip, command_text, field, list_line, remask_data, take,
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
/// `targets`); `session` — сессия запроса; `shown_snapshot` — сессия раздела снимка.
#[allow(clippy::too_many_arguments)]
pub(super) async fn part(
    st: &AppState,
    own: &zam_store::Db,
    solution: &str,
    targets: &[SearchTarget],
    spaces: &[(usize, Id)],
    session: Option<&str>,
    shown_snapshot: Option<&str>,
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
    };
    render(&view, sessions, &records, cfg.handoff_tokens)
}

/// Что нужно отрисовке, кроме сессий и записей.
pub(super) struct View<'a> {
    pub now: Timestamp,
    /// Сессия запроса.
    pub current: Option<&'a str>,
    /// Сессия раздела «Последнее известное состояние»: её строки снимка не повторяются.
    pub shown_snapshot: Option<&'a str>,
    pub hours: u32,
}

/// Раздел в пределе `tokens` (см. модуль): сессии без строк пропускаются, не больше
/// [`SESSIONS_MAX`] блоков; пометка [`NOTE`] — первым блоком, если есть строки из снимка.
pub(super) fn render(
    v: &View<'_>,
    sessions: Vec<HandoffSession>,
    records: &[SessionRecord],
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
        let lines = Lines::of(snap.as_ref(), &mine, first);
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

/// Заголовок блока сессии: время последнего обращения (минуты, UTC), агент и состояние.
fn header(v: &View<'_>, s: &HandoffSession) -> String {
    let at: String = agent_time(s.last_seen_at).chars().take(16).collect();
    let state = if v.current == Some(s.id.as_str()) {
        "эта сессия"
    } else if s.ended_at.is_some() {
        "завершена"
    } else if s.last_seen_at > v.now - SignedDuration::from_mins(LIVE_MIN) {
        "идёт"
    } else {
        "оборвана"
    };
    match s.agent.as_deref().map(field).filter(|a| !a.is_empty()) {
        Some(a) => format!("Сессия {at} UTC ({a}, {state}):"),
        None => format!("Сессия {at} UTC ({state}):"),
    }
}

/// Строки блока сессии до квот.
struct Lines {
    prompts: Vec<String>,
    written: Vec<String>,
    tasks: Vec<String>,
    failed: Vec<String>,
    files: Vec<String>,
    first: bool,
}

impl Lines {
    fn of(snap: Option<&SnapshotData>, records: &[&SessionRecord], first: bool) -> Lines {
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
            let title = clip(&hint_title(&one_line(&r.title)), TITLE_CHARS);
            let letter = match r.kind.as_str() {
                "changelog" => "c",
                "task" => "k",
                _ => "i",
            };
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
            failed,
            files,
            first,
        }
    }

    fn is_empty(&self) -> bool {
        self.prompts.is_empty()
            && self.written.is_empty()
            && self.tasks.is_empty()
            && self.failed.is_empty()
            && self.files.is_empty()
    }

    /// Есть строки из журнала агента (снимка).
    fn has_snapshot_lines(&self) -> bool {
        !(self.prompts.is_empty() && self.failed.is_empty() && self.files.is_empty())
    }

    /// Строки в остатке `cap − used` (их стоимость прибавляется к `used`) по порядку: запросы,
    /// записи, задачи, ошибки, файлы — каждая в своей квоте; `(строка, из снимка)`.
    fn fit(&self, used: &mut usize, cap: usize) -> Vec<(String, bool)> {
        let prompts_q = if self.first {
            PROMPTS_TOKENS
        } else {
            PROMPTS_TOKENS / 2
        };
        let parts: [(&str, &[String], &str, usize, bool); 5] = [
            ("просили", &self.prompts, " · ", prompts_q, true),
            ("записано", &self.written, " · ", RECORDS_TOKENS, false),
            ("задачи", &self.tasks, " · ", TASKS_TOKENS, false),
            ("не вышло", &self.failed, " · ", FAILED_TOKENS, true),
            ("файлы", &self.files, ", ", FILES_TOKENS, true),
        ];
        let mut out = Vec::new();
        for (name, items, sep, quota, snap) in parts {
            let left = cap.saturating_sub(*used);
            let line = list_line(name, items, sep, budget_cap(quota).min(left));
            // строка блока — с отступом: её цена в блоке та же (два пробела — не токен смысла)
            if let Some(l) = take(used, cap, line) {
                out.push((l, snap));
            }
        }
        out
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
        let h = render(&view(Some("now"), None), sessions, &records, 400).unwrap();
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
            if let Some(h) = render(&view(None, None), many.clone(), &[], tokens) {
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
        assert!(render(&view(None, Some("s")), one.clone(), &[], 400).is_none());
        let r = vec![rec(
            Id::new(),
            "changelog",
            "Итог",
            "s",
            "2026-11-30T10:00:00Z",
        )];
        let h = render(&view(None, Some("s")), one, &r, 400).unwrap();
        assert!(!h.blocks.iter().any(|b| b == NOTE), "{:?}", h.blocks);
        assert!(!h.blocks.join("\n").contains("просили"), "{:?}", h.blocks);
        assert!(render(&view(None, None), Vec::new(), &[], 400).is_none());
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
        let h = render(&view(None, None), sessions, &r, 400).unwrap();
        let all = h.blocks.join("\n");
        assert!(!all.contains(&key), "{all}");
        assert!(!all.contains("<system-reminder"), "{all}");
        assert!(!all.contains("ZeroAIMemory:"), "{all}");
    }
}
