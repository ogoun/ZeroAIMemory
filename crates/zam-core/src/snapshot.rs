//! Нейтральный снимок сессии (спецификация M6 §8а): единственное место его типов. Клиент `zam`
//! собирает снимок из журнала агента адаптерами, хранилище пишет его в `session_snapshots`,
//! сервер показывает. Форматы журналов агентов сюда не попадают; общие для клиента и сервера —
//! таблица инструментов агентов ([`tools`]), фильтр вставок в запросе ([`prompt`]) и снимок из
//! шагов посредника памяти ([`steps`], M9.1 §8.4).
use serde::{Deserialize, Serialize};

pub mod prompt;
pub mod steps;
pub mod tools;

pub use steps::{merge, snapshot_from_steps};
pub use tools::{ToolKind, tool_kind};

/// Сессий в свидетельстве живости `local_sessions` (`live` и `gone` вместе; M8.10 §7 п. 6):
/// клиент шлёт не больше, сервер принимает не больше.
pub const LOCAL_SESSIONS_MAX: usize = 16;

/// Полнота снимка: `partial` — журнал прочитан не весь (срок, предел размера, пропуски).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapStatus {
    Complete,
    Partial,
}

impl SnapStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SnapStatus::Complete => "complete",
            SnapStatus::Partial => "partial",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [SnapStatus::Complete, SnapStatus::Partial]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// Повод снимка: событие хука агента, догоняющая отправка из очереди или явная команда;
/// [`SnapTrigger::Proxy`] — только у снимка, собранного сервером при выдаче.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapTrigger {
    PostCompact,
    PreCompact,
    SessionStartCompact,
    Stop,
    SessionEnd,
    CatchUp,
    Manual,
    /// Снимок сессии без снимка хука, собранный сервером из шагов посредника при выдаче (`GET
    /// /sessions/{id}/snapshot`, показ «последнего известного состояния»; M9.1 §8.4)
    /// **[решение контроллера M9.1]**: не хранится, не входит в [`SnapTrigger::ALL`] — [`parse`]
    /// его не знает, `PUT` с ним — 422, а строка `session_snapshots` с ним не читается.
    ///
    /// [`parse`]: SnapTrigger::parse
    Proxy,
}

impl SnapTrigger {
    /// Все поводы, которые клиент присылает и хранилище хранит (без [`SnapTrigger::Proxy`]).
    pub const ALL: [SnapTrigger; 7] = [
        SnapTrigger::PostCompact,
        SnapTrigger::PreCompact,
        SnapTrigger::SessionStartCompact,
        SnapTrigger::Stop,
        SnapTrigger::SessionEnd,
        SnapTrigger::CatchUp,
        SnapTrigger::Manual,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SnapTrigger::PostCompact => "post_compact",
            SnapTrigger::PreCompact => "pre_compact",
            SnapTrigger::SessionStartCompact => "session_start_compact",
            SnapTrigger::Stop => "stop",
            SnapTrigger::SessionEnd => "session_end",
            SnapTrigger::CatchUp => "catch_up",
            SnapTrigger::Manual => "manual",
            SnapTrigger::Proxy => "proxy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// Пределы полей снимка (§8а, «Пределы»): клиент собирает снимок в них, сервер усекает
/// присланное сверх них (остаются последние элементы и хвост конспекта).
pub mod limits {
    /// Запросов человека.
    pub const PROMPTS_MAX: usize = 5;
    /// Символов запроса.
    pub const PROMPT_CHARS: usize = 500;
    /// Изменённых файлов.
    pub const FILES_MAX: usize = 20;
    /// Символов пути файла.
    pub const FILE_CHARS: usize = 512;
    /// Команд.
    pub const COMMANDS_MAX: usize = 10;
    /// Символов команды.
    pub const COMMAND_CHARS: usize = 200;
    /// Байт конспекта (хвост).
    pub const SUMMARY_BYTES: usize = 8 * 1024;
    /// Символов типа субагента (M8.8 §2.3).
    pub const AGENT_TYPE_CHARS: usize = 64;
    /// Символов задачи субагента (как у запроса человека).
    pub const TASK_CHARS: usize = 500;
    /// Символов заголовка задачи субагента (`description` вызова делегирования, M8.8.3).
    pub const TITLE_CHARS: usize = 120;
    /// Символов итога субагента: при обрезке остаются начало и конец. До M8.8.3 — 2000: итог в
    /// 6–12 тыс. символов терял середину, а с ней — главное (замер M8.8 §8); снимок по-прежнему не
    /// больше `snapshot.max_bytes` — лишнее итога клиент срезает под предел.
    pub const RESULT_CHARS: usize = 8000;
    /// Символов итога, до которых его сокращают раньше прочитанных файлов при упоре в
    /// `snapshot.max_bytes` (прежний предел итога: не хуже, чем до M8.8.3).
    pub const RESULT_KEEP_CHARS: usize = 2000;

    /// Символов итога `r` после среза `over` лишних байт тела снимка (M8.8.3, клиент и сервер —
    /// сокращение итога на избыток): избыток в символах (байт на символ — по самому итогу;
    /// JSON-экранирование не меньше байта на байт) с запасом 1/8 и 8 символов — обычно один шаг.
    /// Всегда меньше числа символов итога при `over > 0`.
    pub fn result_fit_chars(r: &str, over: usize) -> usize {
        let chars = r.chars().count();
        let per_char = r.len() as f64 / chars.max(1) as f64;
        let cut = (over as f64 / per_char.max(1.0)).ceil() as usize;
        chars.saturating_sub(cut + cut / 8 + 8)
    }
    /// Прочитанных субагентом файлов (свежие последними, как у изменённых).
    pub const FILES_READ_MAX: usize = 30;
    /// Записей памяти субагента (id `i:`/`c:`/`k:`/`n:`…).
    pub const ENTRIES_MAX: usize = 20;
    /// Символов id записи с префиксом.
    pub const ENTRY_CHARS: usize = 64;
    /// Точных фактов итога.
    pub const FACTS_MAX: usize = 24;
    /// Символов факта.
    pub const FACT_CHARS: usize = 200;
}

/// Откуда клиент взял итог субагента (M8.8 §2.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentSource {
    /// Хук `SubagentStop`: журнал субагента и его последнее сообщение.
    #[default]
    SubagentStop,
    /// Запасной путь — хук после инструмента делегирования у родителя: только текст результата.
    PostTool,
}

impl SubagentSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SubagentSource::SubagentStop => "subagent_stop",
            SubagentSource::PostTool => "post_tool",
        }
    }
}

/// Итог субагента в снимке его сессии `<родитель>:<agent_id>` (M8.8 §2.3, признак сервера
/// `subagent_handoff`). Изменённые файлы и команды с исходом — в общих полях снимка
/// ([`SnapshotData::files`], [`SnapshotData::commands`]); здесь — только своё субагента
/// **[решение координатора M8.8]**:
///
/// - `agent_type` — тип субагента; `task` — задача из очереди `spawn` (`pre-tool` на инструменте
///   делегирования); `title` — её заголовок (`description` вызова: Claude Code, Kimi Code; M8.8.3),
///   у задачи без заголовка — `None`; `result` — последнее сообщение субагента, при обрезке —
///   начало и конец;
/// - `files_read` — прочитанные файлы (относительно корня решения); `entries` — записи памяти,
///   которые субагент создал или правил (`i:…`, `c:…`, `k:…`, `n:…`, …);
/// - `facts` — точные значения из итога (пути, `файл:строка`, id записей, версии, числа) —
///   детерминированно, без модели;
/// - `actions` — вызовов инструментов субагента по журналу (без журнала — `None`); `source` —
///   откуда итог.
///
/// Клиент собирает поле в пределах [`limits`] и маскирует секреты; сервер усекает присланное сверх
/// пределов и маскирует повторно. Сервер до 0.0.29 поле молча отбрасывает (без
/// `deny_unknown_fields`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default)]
    pub files_read: Vec<String>,
    #[serde(default)]
    pub entries: Vec<String>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<u32>,
    #[serde(default)]
    pub source: SubagentSource,
}

/// Команда из журнала агента; `failed` — исход, если журнал его знает.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapCommand {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
}

/// Содержимое снимка (JSON `{compact_summary?, prompts[], files[], commands[{cmd, failed?}],
/// task_id?, started_at?, ended_at?}`): хвост конспекта сжатия, последние запросы человека,
/// изменённые файлы, команды; с M7.6 (§9.4, признак `snapshot_m76`) — задача сессии и даты.
///
/// - `task_id` — задача, захваченная сессией снимка (`in_progress`/`blocked`, свежая по ревизии):
///   её пишет **сервер** при `PUT`, присланное клиентом отбрасывается;
/// - `started_at`, `ended_at` — время первой строки журнала агента со временем (голова журнала) и
///   последней строки хвоста, RFC 3339 UTC; их кладёт клиент, сервер проверяет формат (иное —
///   поле отбрасывается). Сервер 0.0.18 эти поля молча отбрасывает (без `deny_unknown_fields`);
/// - `subagent` — итог субагента в снимке его сессии (M8.8, [`SubagentData`]); у снимка обычной
///   сессии поля нет.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_summary: Option<String>,
    #[serde(default)]
    pub prompts: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub commands: Vec<SnapCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<crate::Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<SubagentData>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Имена в JSON совпадают с `as_str` и читаются обратно `parse`.
    #[test]
    fn names_round_trip() {
        for t in SnapTrigger::ALL {
            let json = serde_json::to_string(&t).unwrap();
            assert_eq!(json, format!("\"{}\"", t.as_str()));
            assert_eq!(SnapTrigger::parse(t.as_str()), Some(t));
        }
        assert_eq!(SnapTrigger::parse("compact"), None);
        // M9.1 §8.4: снимок из шагов — только в выдаче сервера, не повод записи
        assert_eq!(SnapTrigger::Proxy.as_str(), "proxy");
        assert_eq!(
            serde_json::to_string(&SnapTrigger::Proxy).unwrap(),
            "\"proxy\""
        );
        assert_eq!(SnapTrigger::parse("proxy"), None);
        assert!(!SnapTrigger::ALL.contains(&SnapTrigger::Proxy));
        for s in [SnapStatus::Complete, SnapStatus::Partial] {
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, format!("\"{}\"", s.as_str()));
            assert_eq!(SnapStatus::parse(s.as_str()), Some(s));
        }
        assert_eq!(SnapStatus::parse("done"), None);
    }

    /// Необязательное опускается, отсутствующие массивы читаются пустыми.
    #[test]
    fn data_json_shape() {
        let d = SnapshotData {
            compact_summary: None,
            prompts: vec!["p".into()],
            files: Vec::new(),
            commands: vec![
                SnapCommand {
                    cmd: "a".into(),
                    failed: Some(false),
                },
                SnapCommand {
                    cmd: "b".into(),
                    failed: None,
                },
            ],
            ..SnapshotData::default()
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(
            json,
            r#"{"prompts":["p"],"files":[],"commands":[{"cmd":"a","failed":false},{"cmd":"b"}]}"#
        );
        assert_eq!(serde_json::from_str::<SnapshotData>(&json).unwrap(), d);
        let empty: SnapshotData = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, SnapshotData::default());
    }

    /// M7.6 §9.4: задача и даты сессии — необязательные поля в конце; без них JSON прежний.
    #[test]
    fn data_task_and_dates_optional() {
        let id = crate::Id::new();
        let d = SnapshotData {
            task_id: Some(id),
            started_at: Some("2026-11-10T08:00:00Z".into()),
            ended_at: Some("2026-11-10T09:30:00Z".into()),
            ..SnapshotData::default()
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(
            json,
            format!(
                r#"{{"prompts":[],"files":[],"commands":[],"task_id":"{id}","started_at":"2026-11-10T08:00:00Z","ended_at":"2026-11-10T09:30:00Z"}}"#
            )
        );
        assert_eq!(serde_json::from_str::<SnapshotData>(&json).unwrap(), d);
    }

    /// M8.8 §2.3: итог субагента — необязательное поле в конце; пустые части опускаются только у
    /// `Option`, источник по умолчанию — `subagent_stop`; без поля JSON прежний.
    /// Срез итога на избыток: кириллица — 2 байта на символ, запас — 1/8 и 8 символов.
    #[test]
    fn result_fit_chars_by_excess() {
        let r = "и".repeat(1000);
        assert_eq!(limits::result_fit_chars(&r, 200), 1000 - 100 - 12 - 8);
        assert_eq!(limits::result_fit_chars("abc", 1), 0);
        assert!(limits::result_fit_chars(&"a".repeat(50), 1) < 50);
    }

    #[test]
    fn data_subagent_optional() {
        let d = SnapshotData {
            files: vec!["src/a.rs".into()],
            subagent: Some(SubagentData {
                agent_type: Some("Explore".into()),
                task: Some("найди вызовы".into()),
                title: Some("Вызовы".into()),
                result: Some("нашёл 3".into()),
                files_read: vec!["src/b.rs".into()],
                entries: vec!["i:01M8".into()],
                facts: vec!["src/b.rs:12".into()],
                actions: Some(7),
                source: SubagentSource::PostTool,
            }),
            ..SnapshotData::default()
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(
            json,
            r#"{"prompts":[],"files":["src/a.rs"],"commands":[],"subagent":{"agent_type":"Explore","task":"найди вызовы","title":"Вызовы","result":"нашёл 3","files_read":["src/b.rs"],"entries":["i:01M8"],"facts":["src/b.rs:12"],"actions":7,"source":"post_tool"}}"#
        );
        assert_eq!(serde_json::from_str::<SnapshotData>(&json).unwrap(), d);
        let bare: SnapshotData = serde_json::from_str(r#"{"subagent":{}}"#).unwrap();
        let sub = bare.subagent.unwrap();
        assert_eq!(sub, SubagentData::default());
        assert_eq!(sub.source.as_str(), "subagent_stop");
        assert_eq!(
            serde_json::to_string(&SnapshotData::default()).unwrap(),
            r#"{"prompts":[],"files":[],"commands":[]}"#
        );
    }
}
