//! Снимок сессии (спецификация M6 §8а, задача 17a): адаптеры журналов агента, чтение хвоста
//! (`take`), маскировка и пределы (`mask_and_limit`). Модуль клиента подключается исходником —
//! у `zam` нет библиотечной цели, а модуль снимка зависит только от внешних крейтов.
//!
//! Фикстуры — `tests/fixtures/transcripts/<агент>-<версия>-<случай>.jsonl`:
//! - `claude-2.1.314-*` — структура записей живого журнала Claude Code 2.1.314 (обезличена:
//!   все строки — заглушки, id фиктивные; задача 17a, шаг 0, ответ владельца А);
//! - `claude-doc-*`, `codex-doc-*` — по документации (прежний вид журнала Codex);
//! - `codex-0.174.0-session.jsonl` — структура журнала Codex 0.174.0 (`item_completed`), сверенная
//!   с живым журналом 2026-12-07 (M8.10 §17.7 п. 2); содержимое выдуманное;
//! - `kimi-2.7.3-session.jsonl` — журнал `wire.jsonl` пробной сессии Kimi Code 2.7.3 (M8, разведка
//!   координатора): пути — `@ROOT@`, мысли модели урезаны, системный промпт и описания
//!   инструментов опущены.
//!
//! Заглушки `@ROOT@`, `@OUTSIDE@`, `@TRANSCRIPT@` подставляет [`fixture`]. Приманки-секреты
//! собираются конкатенацией — целого ключа в одной строке исходника нет (push protection).
//!
//! Release: точку сбоя потока снимка `<журнал>.stall-ms` модуль читает только в отладочной сборке
//! и с фичей `test-hooks` (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12) — тест на ней в release
//! пропускается (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z).
mod common;

#[allow(dead_code)]
#[path = "../src/cmd/hook/snapshot/mod.rs"]
mod snapshot;

use std::path::{Path, PathBuf};
use std::time::Duration;

use snapshot::{AgentKind, Snapshot, TakeOpts};
use zam_core::snapshot::{SnapCommand, SnapStatus, SnapTrigger, SnapshotData};

const SESSION: &str = "00000000-0000-4000-8000-000000000001";
const MAX: usize = 16 * 1024;

fn tmp(name: &str) -> PathBuf {
    common::sandbox("cli-snapshot", name)
}

fn json_str(s: &str) -> String {
    let q = serde_json::to_string(s).unwrap();
    q[1..q.len() - 1].to_string()
}

/// Текст фикстуры с подставленными корнем решения и каталогом вне корня.
fn fixture(name: &str, root: &Path, outside: &Path) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts")
        .join(name);
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .replace("@ROOT@", &json_str(&root.to_string_lossy()))
        .replace("@OUTSIDE@", &json_str(&outside.to_string_lossy()))
        .replace("@TRANSCRIPT@", "transcript.jsonl")
}

struct Case {
    root: PathBuf,
    outside: PathBuf,
    dir: PathBuf,
}

impl Case {
    fn new(name: &str) -> Self {
        let dir = tmp(name);
        let root = dir.join("proj");
        let outside = dir.join("other");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        Case { root, outside, dir }
    }

    /// Журнал из фикстур (по порядку) и добавочных строк; путь файла.
    fn journal(&self, fixtures: &[&str], extra: &[String]) -> PathBuf {
        let mut text = String::new();
        for f in fixtures {
            text.push_str(&fixture(f, &self.root, &self.outside));
        }
        for l in extra {
            text.push_str(l);
            text.push('\n');
        }
        let p = self.dir.join("journal.jsonl");
        std::fs::write(&p, text).unwrap();
        p
    }

    fn opts(&self, agent: AgentKind, session: &str) -> TakeOpts {
        TakeOpts {
            root: self.root.clone(),
            agent,
            session: session.to_string(),
            trigger: SnapTrigger::Manual,
            tail_kb: 2048,
            deadline: Duration::from_secs(10),
            max_bytes: MAX,
            summary: None,
            min_len: None,
            subagent: None,
        }
    }

    fn take(&self, agent: AgentKind, session: &str, p: &Path) -> Snapshot {
        snapshot::take(p, &self.opts(agent, session)).expect("снимок")
    }
}

/// Запись человека Claude (структура живой записи) с заданным текстом.
fn claude_human(c: &Case, text: &str) -> String {
    let line = fixture("claude-2.1.314-prompts.jsonl", &c.root, &c.outside)
        .lines()
        .next()
        .unwrap()
        .to_string();
    let mut v: serde_json::Value = serde_json::from_str(&line).unwrap();
    v["message"]["content"] = serde_json::Value::String(text.to_string());
    v.to_string()
}

/// Вызов Bash (структура живой записи) с заданной командой.
fn claude_bash(c: &Case, cmd: &str, id: &str) -> String {
    let line = fixture("claude-2.1.314-tools.jsonl", &c.root, &c.outside)
        .lines()
        .next()
        .unwrap()
        .to_string();
    let mut v: serde_json::Value = serde_json::from_str(&line).unwrap();
    v["message"]["content"][0]["input"]["command"] = serde_json::Value::String(cmd.to_string());
    v["message"]["content"][0]["id"] = serde_json::Value::String(id.to_string());
    v.to_string()
}

// ---------------------------------------------------------------- Claude

/// Запись `type: "summary"` — заголовок сессии для `/resume`, а не конспект.
#[test]
fn claude_summary_record_is_not_compact() {
    let c = Case::new("summary");
    let p = c.journal(&["claude-doc-summary.jsonl"], &[]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.compact_summary, None);
    assert_eq!(s.data.prompts, ["Запрос без сжатия."]);
    // запись `summary` сразу после границы сжатия и с признаком `isCompactSummary` (проходит
    // предфильтр) — всё равно не конспект: конспект только у `type: "user"`
    let boundary = fixture("claude-2.1.314-compact.jsonl", &c.root, &c.outside)
        .lines()
        .find(|l| l.contains("\"compact_boundary\""))
        .unwrap()
        .to_string();
    let summary = format!(
        r#"{{"type":"summary","summary":"Заголовок сессии","isCompactSummary":true,"sessionId":"{SESSION}","message":{{"role":"user","content":"Заголовок сессии"}}}}"#
    );
    let p = c.journal(&[], &[boundary, summary]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.compact_summary, None);
    assert!(s.data.prompts.is_empty());
}

/// Конспект — `isCompactSummary` после `compact_boundary`; без границы не берётся.
/// Обёртка Claude (первая строка и хвостовые указания) снимается, разделы остаются.
#[test]
fn claude_compact_after_boundary() {
    let c = Case::new("compact");
    let p = c.journal(&["claude-2.1.314-compact.jsonl"], &[]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    let sum = s.data.compact_summary.expect("конспект");
    assert!(sum.contains("8. Current Work:"), "{sum}");
    assert!(sum.ends_with("Запустить тесты модуля A."), "{sum}");
    assert!(!sum.contains("This session is being continued"), "{sum}");
    assert!(!sum.contains("If you need specific details"), "{sum}");
    assert!(!sum.contains("transcript.jsonl"), "{sum}");
    assert!(!sum.contains("Continue the conversation"), "{sum}");
    assert_eq!(
        s.data.prompts,
        ["Первый запрос до сжатия.", "Запрос после сжатия."]
    );
    assert_eq!(s.session_hint.as_deref(), Some(SESSION));

    // та же запись без границы перед ней — не конспект
    let text = fixture("claude-2.1.314-compact.jsonl", &c.root, &c.outside);
    let no_boundary: Vec<&str> = text
        .lines()
        .filter(|l| !l.contains("\"compact_boundary\""))
        .collect();
    let p = c.journal(
        &[],
        &no_boundary
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.compact_summary, None);
    // и конспект не стал запросом человека
    assert_eq!(s.data.prompts.len(), 2, "{:?}", s.data.prompts);

    // вставка харнесса перед конспектом (Claude Code 2.1.3xx, живая проверка M8.8) — снимается
    let head = r#""content":"This session is being continued"#;
    assert!(text.contains(head), "фикстура");
    let with_reminder = text.replacen(
        head,
        r#""content":"<system-reminder>\n<tools-used-before-summary>Agent, Bash</tools-used-before-summary>\n</system-reminder>\nThis session is being continued"#,
        1,
    );
    let p = c.journal(
        &[],
        &with_reminder
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>(),
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    let sum = s.data.compact_summary.expect("конспект");
    assert!(!sum.contains("system-reminder"), "{sum}");
    assert!(!sum.contains("tools-used-before-summary"), "{sum}");
    assert!(sum.contains("8. Current Work:"), "{sum}");
}

/// Белый список запросов: вставки, мета-записи, уведомления задач, субагенты, картинки,
/// чужая сессия — не запросы человека.
#[test]
fn claude_whitelist_drops_inserts() {
    let c = Case::new("whitelist");
    // уведомление фоновой задачи без тега — отсекает `origin.kind`, а не вырезка вставок
    let note = fixture("claude-2.1.314-prompts.jsonl", &c.root, &c.outside)
        .lines()
        .nth(1)
        .unwrap()
        .to_string();
    let mut v: serde_json::Value = serde_json::from_str(&note).unwrap();
    assert_eq!(v["origin"]["kind"], "task-notification");
    v["message"]["content"] = "Фоновая задача завершена.".into();
    let p = c.journal(
        &["claude-2.1.314-prompts.jsonl", "claude-doc-inserts.jsonl"],
        &[v.to_string()],
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(
        s.data.prompts,
        [
            "Обычный запрос человека.",
            "Второй запрос  человека.",
            "Запрос с картинкой.",
            "Последний запрос.",
        ]
    );
    let all = s.data.prompts.join("\n");
    for bad in [
        "bash-",
        "local-command",
        "command-name",
        "system-reminder",
        "task-notification",
        "Request interrupted",
        "субагент",
        "старой сессии",
        "ZeroAIMemory",
        "Напоминание",
        "Ответ агента",
        "Фоновая задача",
    ] {
        assert!(!all.contains(bad), "{bad}: {all}");
    }
    assert!(s.data.commands.is_empty() && s.data.files.is_empty());
}

/// Без известной сессии берётся последняя сессия файла: после `/resume` старые записи идут раньше.
#[test]
fn claude_unknown_session_takes_last() {
    let c = Case::new("lastsession");
    let p = c.journal(&["claude-doc-inserts.jsonl"], &[]);
    let s = c.take(AgentKind::Claude, "", &p);
    assert_eq!(s.session_hint.as_deref(), Some(SESSION));
    // запись чужой (старой) сессии идёт четвёртой — всё до неё отброшено сменой сессии
    assert_eq!(s.data.prompts, ["Последний запрос."]);
}

/// Команды Bash (первая строка, исход по `is_error`) и файлы `Edit`/`Write` внутри корня.
#[test]
fn claude_commands_and_files() {
    let c = Case::new("tools");
    let p = c.journal(&["claude-2.1.314-tools.jsonl"], &[]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(
        s.data.commands,
        [
            SnapCommand {
                cmd: "cargo test -p demo".into(),
                failed: Some(true)
            },
            SnapCommand {
                cmd: "cargo build".into(),
                failed: Some(false)
            },
        ]
    );
    assert_eq!(s.data.files, ["src/a.rs"]);
    assert!(s.data.prompts.is_empty() && s.data.compact_summary.is_none());
    // вывод инструментов и содержимое правок не попадают никуда (§17 п. 19)
    let all = serde_json::to_string(&s).unwrap();
    for marker in [
        "ВЫВОД-ИНСТРУМЕНТА",
        "СОДЕРЖИМОЕ-ФАЙЛА",
        "СТАРЫЙ-ТЕКСТ",
        "НОВЫЙ-ТЕКСТ",
        "echo второй",
    ] {
        assert!(!all.contains(marker), "{marker}: {all}");
    }
}

// ---------------------------------------------------------------- Codex

#[test]
fn codex_compacted_and_user_message() {
    let c = Case::new("codex");
    let p = c.journal(&["codex-doc-session.jsonl"], &[]);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(
        s.data.compact_summary.as_deref(),
        Some("Конспект сжатия Codex: работа над модулем A, следующий шаг — тесты.")
    );
    assert_eq!(
        s.data.prompts,
        ["Первый запрос человека.", "Второй запрос человека."]
    );
    assert_eq!(
        s.session_hint.as_deref(),
        Some("00000000-0000-4000-8000-0000000000c1")
    );
    assert_eq!(
        s.data.commands,
        [
            SnapCommand {
                cmd: "cargo test -p demo".into(),
                failed: Some(true)
            },
            SnapCommand {
                cmd: "cargo build".into(),
                failed: Some(false)
            },
        ]
    );
    assert_eq!(s.data.files, ["src/a.rs", "src/b.rs"]);
}

/// M8.10 §17.7 п. 2: журнал Codex 0.174.0 — запросы `UserMessage`, команды `CommandExecution` с
/// исходом по `exit_code` (вызовы `exec` «режима кода» и `wait` — не команды), файлы — ключи
/// `FileChange.changes` (`add`, `update`, `delete`; вне корня — нет); `compacted` с пустым
/// `message` — конспекта нет; `response_item` с `role: user` — не запрос.
#[test]
fn codex_live_format_fixture() {
    let c = Case::new("codex-0174");
    let p = c.journal(&["codex-0.174.0-session.jsonl"], &[]);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.status, SnapStatus::Complete, "{s:?}");
    assert_eq!(s.skipped, 0);
    assert_eq!(
        s.session_hint.as_deref(),
        Some("00000000-0000-4000-8000-0000000001a4")
    );
    assert_eq!(
        s.data.prompts,
        [
            "Добавь проверку длины строки в модуль разбора.",
            "Найди, где ещё используется MAX."
        ]
    );
    assert_eq!(
        s.data.commands,
        [
            SnapCommand {
                cmd: "cargo test -p demo".into(),
                failed: Some(true)
            },
            SnapCommand {
                cmd: "cargo build".into(),
                failed: Some(false)
            },
            SnapCommand {
                cmd: "Select-String -Path src/*.rs -Pattern MAX_LEN".into(),
                failed: Some(true)
            },
        ]
    );
    let failed = s.data.commands.iter().filter(|c| c.failed == Some(true));
    assert_eq!(failed.count(), 2);
    // порядок ключей объекта `changes` зависит от сборки serde_json — сверка без порядка
    let mut files = s.data.files.clone();
    files.sort();
    assert_eq!(
        files,
        ["src/limits.rs", "src/old_limits.rs", "src/parse.rs"]
    );
    assert_eq!(s.data.compact_summary, None);
    assert_eq!(s.data.started_at.as_deref(), Some("2026-12-07T10:00:00Z"));
    assert_eq!(s.data.ended_at.as_deref(), Some("2026-12-07T10:05:05Z"));
}

/// `CommandExecution` с выводом больше общего предела строки не теряется: гигантский
/// `aggregated_output` читается потоковым deserializer с ограничением, команда и исход сохраняются.
#[test]
fn codex_long_command_execution_is_kept() {
    let c = Case::new("codex-long-command");
    let line = codex_rec(
        "event_msg",
        serde_json::json!({"type": "item_completed", "item": {
            "type": "CommandExecution", "id": "long-1",
            "command": ["bash", "-lc", "cargo test -p demo"],
            "aggregated_output": "x".repeat(snapshot::LINE_MAX + 100_000),
            "exit_code": 1, "status": "failed"
        }}),
    );
    assert!(line.len() > snapshot::LINE_MAX);
    let p = c.journal(&[], &[line]);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.status, SnapStatus::Complete, "{s:?}");
    assert_eq!(s.skipped, 0);
    assert_eq!(
        s.data.commands,
        [SnapCommand {
            cmd: "cargo test -p demo".into(),
            failed: Some(true)
        }]
    );
}

/// `FileChange.move_path` добавляет новый путь; неподтверждённый массив `changes` и мусорные
/// типы полей игнорируются. `declined` — неудача, строковый `exit_code` не скрывает `status`,
/// числовой код сильнее противоречащего статуса.
#[test]
fn codex_item_field_types_move_path_and_declined() {
    let c = Case::new("codex-item-fields");
    let item = |item: serde_json::Value| {
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "item_completed", "item": item}),
        )
    };
    let command = |id: &str, cmd: &str, code: serde_json::Value, status: &str| {
        item(serde_json::json!({"type": "CommandExecution", "id": id,
            "command": ["bash", "-lc", cmd], "exit_code": code, "status": status}))
    };
    let lines = [
        command("c1", "one", serde_json::json!("7"), "completed"),
        command("c2", "two", serde_json::Value::Null, "declined"),
        command("c3", "three", serde_json::json!(0), "failed"),
        item(serde_json::json!({"type": "FileChange", "changes": {
            "src/old.rs": {"type": "update", "move_path": "src/new.rs"}
        }})),
        item(serde_json::json!({"type": "FileChange", "changes": [
            {"path": "src/not-confirmed.rs"}
        ]})),
        item(serde_json::json!({"type": "FileChange", "changes": "junk"})),
    ];
    let p = c.journal(&[], &lines);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.skipped, 0);
    assert_eq!(
        s.data.commands,
        [
            SnapCommand {
                cmd: "one".into(),
                failed: Some(false)
            },
            SnapCommand {
                cmd: "two".into(),
                failed: Some(true)
            },
            SnapCommand {
                cmd: "three".into(),
                failed: Some(false)
            },
        ]
    );
    let mut files = s.data.files.clone();
    files.sort();
    assert_eq!(files, ["src/new.rs", "src/old.rs"]);
}

/// Журнал с обоими видами (переходная версия Codex): запрос `user_message` и сразу тот же
/// `UserMessage` — один запрос; вызов оболочки и `CommandExecution` с тем же `id` — одна команда,
/// исход — из `CommandExecution`, если ответа инструмента нет; тот же текст позже — новый запрос.
#[test]
fn codex_both_formats_counted_once() {
    let c = Case::new("codex-both");
    let item = |item: serde_json::Value| {
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "item_completed", "item": item}),
        )
    };
    let lines = [
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "user_message", "message": "Собери проект."}),
        ),
        item(serde_json::json!({"type": "UserMessage", "id": "u1",
            "content": [{"type": "text", "text": "Собери проект.", "text_elements": []}]})),
        codex_call(
            "call_7",
            "exec_command",
            serde_json::json!({"cmd": "cargo build"}),
        ),
        item(
            serde_json::json!({"type": "CommandExecution", "id": "call_7",
            "command": ["bash", "-lc", "cargo build"], "exit_code": 2, "status": "failed"}),
        ),
        item(serde_json::json!({"type": "UserMessage", "id": "u2",
            "content": [{"type": "text", "text": "Собери проект.", "text_elements": []}]})),
    ];
    let p = c.journal(&[], &lines);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.data.prompts, ["Собери проект.", "Собери проект."]);
    assert_eq!(
        s.data.commands,
        [SnapCommand {
            cmd: "cargo build".into(),
            failed: Some(true)
        }]
    );
}

/// M9.1 T5, раунд исправлений 2 (решение контроллера M9.1): вставкой Codex считается часть
/// запроса целиком, по правилу самого Codex (0.174.0, `is_known_contextual_user_text`), — текст
/// человека, где метка вставки лишь упомянута (незакрытый `<skill>`, `<skill …>` с атрибутами,
/// «# AGENTS.md instructions» и начало сводки сжатия посреди текста), сохраняется полностью;
/// часть-вставка `UserMessage` и запрос из одной вставки сняты.
#[test]
fn codex_user_text_mentioning_tags_kept() {
    let c = Case::new("codex-tags-kept");
    let event = |m: &str| {
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "user_message", "message": m}),
        )
    };
    let kept = [
        "Вопрос про <skill>: как его закрыть?",
        "пример: <skill level=\"3\">Rust</skill> — что не так?",
        "Смотри раздел\n# AGENTS.md instructions for /srv\nв документации",
        "Начни так: Another language model started to solve this problem — фраза Codex",
    ];
    let env = "<environment_context>\n  <cwd>/srv</cwd>\n</environment_context>";
    let lines = [
        event(kept[0]),
        event(kept[1]),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "item_completed", "item": {"type": "UserMessage",
                "id": "u1", "content": [{"type": "text", "text": env},
                                         {"type": "text", "text": kept[2]}]}}),
        ),
        event("<turn_aborted>\nход прерван\n</turn_aborted>"),
        event(kept[3]),
    ];
    let p = c.journal(&[], &lines);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.data.prompts, kept);
}

/// `session_meta` (первая строка) вне окна хвоста читается отдельно: id сессии есть, пути патча —
/// от `cwd` сессии; более поздний `turn_context` в окне меняет `cwd`.
#[test]
fn codex_session_meta_outside_window() {
    let c = Case::new("codex-head");
    let sub = c.root.join("crates").join("x");
    std::fs::create_dir_all(&sub).unwrap();
    let meta = format!(
        r#"{{"type":"session_meta","payload":{{"id":"00000000-0000-4000-8000-0000000000c2","cwd":"{}","instructions":"Правила."}}}}"#,
        json_str(&sub.to_string_lossy())
    );
    let pad = format!(
        r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"{}"}}}}"#,
        "п".repeat(40 * 1024)
    );
    let patch = r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":"*** Begin Patch\n*** Update File: src/a.rs\n*** End Patch"}}"#;
    let p = c.journal(&[], &[meta.clone(), pad.clone(), patch.to_string()]);
    let mut o = c.opts(AgentKind::Codex, "");
    o.tail_kb = 64; // окно не захватывает первую строку
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(
        s.session_hint.as_deref(),
        Some("00000000-0000-4000-8000-0000000000c2")
    );
    assert_eq!(s.data.files, ["crates/x/src/a.rs"]);
    assert_eq!(s.skipped, 0);
    // `turn_context` в окне — последний `cwd` побеждает
    let other = c.root.join("crates").join("y");
    let turn = format!(
        r#"{{"type":"turn_context","payload":{{"cwd":"{}"}}}}"#,
        json_str(&other.to_string_lossy())
    );
    let p = c.journal(&[], &[meta, pad, turn, patch.to_string()]);
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(s.data.files, ["crates/y/src/a.rs"]);
}

/// Длинная `session_meta` (instructions — AGENTS.md — больше 64 КиБ, перевода строки в первых
/// 64 КиБ нет): `id` и `cwd` достаются из начала строки.
#[test]
fn codex_long_session_meta_prefix() {
    let c = Case::new("codex-longmeta");
    let sub = c.root.join("crates").join("x");
    std::fs::create_dir_all(&sub).unwrap();
    let meta = format!(
        r#"{{"timestamp":"2026-01-01T00:00:00.000Z","type":"session_meta","payload":{{"id":"00000000-0000-4000-8000-0000000000c3","timestamp":"2026-01-01T00:00:00.000Z","cwd":"{}","originator":"codex_cli_rs","cli_version":"0.0.0","instructions":"{}"}}}}"#,
        json_str(&sub.to_string_lossy()),
        "п".repeat(40_000)
    );
    assert!(meta.len() > 64 * 1024 + 1024);
    let pad = format!(
        r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"{}"}}}}"#,
        "о".repeat(40 * 1024)
    );
    let patch = r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":"*** Begin Patch\n*** Update File: src/a.rs\n*** End Patch"}}"#;
    let p = c.journal(&[], &[meta, pad, patch.to_string()]);
    let mut o = c.opts(AgentKind::Codex, "");
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(
        s.session_hint.as_deref(),
        Some("00000000-0000-4000-8000-0000000000c3")
    );
    assert_eq!(s.data.files, ["crates/x/src/a.rs"]);
    assert_eq!((s.skipped, s.status), (0, SnapStatus::Complete));
}

/// Длинная `session_meta`: `id`/`cwd` — только первого уровня `payload`; вложенные
/// (`source.id`) не берутся, даже если идут раньше.
#[test]
fn codex_long_meta_nested_id_ignored() {
    let c = Case::new("codex-nested");
    let sub = c.root.join("crates").join("x");
    std::fs::create_dir_all(&sub).unwrap();
    let wrong = c.root.join("crates").join("wrong");
    let meta = format!(
        r#"{{"type":"session_meta","payload":{{"source":{{"id":"N","cwd":"{}","list":[{{"id":"L"}}],"s":"\"id\":\"Q\" }}"}},"id":"A","cwd":"{}","instructions":"{}"}}}}"#,
        json_str(&wrong.to_string_lossy()),
        json_str(&sub.to_string_lossy()),
        "п".repeat(40_000)
    );
    let pad = format!(
        r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"{}"}}}}"#,
        "о".repeat(40 * 1024)
    );
    let patch = r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":"*** Begin Patch\n*** Update File: src/a.rs\n*** End Patch"}}"#;
    let p = c.journal(&[], &[meta, pad, patch.to_string()]);
    let mut o = c.opts(AgentKind::Codex, "");
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(s.session_hint.as_deref(), Some("A"));
    assert_eq!(s.data.files, ["crates/x/src/a.rs"]);
}

/// Первая строка вне окна берётся, только если это `session_meta`: старая запись другого типа
/// (запрос человека) в снимок не попадает.
#[test]
fn codex_head_other_type_ignored() {
    let c = Case::new("codex-headtype");
    let old = r#"{"type":"event_msg","payload":{"type":"user_message","message":"Старый запрос вне окна."}}"#;
    let pad = format!(
        r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"{}"}}}}"#,
        "о".repeat(40 * 1024)
    );
    let new = r#"{"type":"event_msg","payload":{"type":"user_message","message":"Новый запрос."}}"#;
    let p = c.journal(&[], &[old.to_string(), pad, new.to_string()]);
    let mut o = c.opts(AgentKind::Codex, "");
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(s.data.prompts, ["Новый запрос."]);
    assert_eq!(s.session_hint, None);
}

/// `response_item` с `role: user` (правила проекта, окружение) и `compaction` с
/// `encrypted_content` не берутся.
#[test]
fn codex_ignores_user_instructions_and_encrypted() {
    let c = Case::new("codex-ignore");
    let p = c.journal(&["codex-doc-session.jsonl"], &[]);
    let s = c.take(AgentKind::Codex, "", &p);
    let all = serde_json::to_string(&s.data).unwrap();
    for bad in [
        "AGENTS.md",
        "user_instructions",
        "environment_context",
        "gAAAAB",
        "Ответ агента",
    ] {
        assert!(!all.contains(bad), "{bad}: {all}");
    }
    // без `compacted` конспекта нет: шифрованная `compaction` его не даёт
    let text = fixture("codex-doc-session.jsonl", &c.root, &c.outside);
    let lines: Vec<String> = text
        .lines()
        .filter(|l| !l.contains("\"type\":\"compacted\""))
        .map(str::to_string)
        .collect();
    let p = c.journal(&[], &lines);
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!(s.data.compact_summary, None);
    // запрос в `<user_instructions>` внутри `user_message` тоже снимается
    let p = c.journal(
        &[],
        &[r#"{"type":"event_msg","payload":{"type":"user_message","message":"<user_instructions>правила</user_instructions>"}}"#.to_string()],
    );
    assert!(c.take(AgentKind::Codex, "", &p).data.prompts.is_empty());
}

// ---------------------------------------------------------------- разбор

#[test]
fn broken_and_unknown_lines_skipped() {
    let c = Case::new("broken");
    let p = c.journal(
        &[],
        &[
            r#"{"type":"user","message":{"content":"#.to_string(),
            "не json \"type\":\"user\"".to_string(),
            r#"{"type":"user","sessionId":"00000000-0000-4000-8000-000000000001","message":{"role":"user","content":42}}"#.to_string(),
            r#"{"type":"новый-тип","x":1}"#.to_string(),
            "\u{feff}".to_string(),
            String::new(),
            claude_human(&c, "Живой запрос."),
        ],
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.prompts, ["Живой запрос."]);
    // три строки прошли предфильтр и не разобрались; неизвестный тип и пустые — не пропуск
    assert_eq!(s.skipped, 3);
    assert_eq!(s.status, SnapStatus::Partial);
    // без битых строк — complete
    let p = c.journal(&[], &[claude_human(&c, "Живой запрос.")]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!((s.skipped, s.status), (0, SnapStatus::Complete));
}

/// Строка длиннее 1 МиБ не разбирается и считается в `skipped`; соседние строки целы.
#[test]
fn huge_line_skipped() {
    let c = Case::new("huge");
    let big = "я".repeat(600 * 1024); // 1,2 МиБ UTF-8
    let p = c.journal(
        &[],
        &[
            claude_human(&c, "До."),
            claude_human(&c, &big),
            claude_human(&c, "После."),
        ],
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.prompts, ["До.", "После."]);
    assert_eq!(s.skipped, 1);
    // огромная и не UTF-8 строки чужого вида (очередь, прогресс) — не пропуск и не `partial`
    let mut bytes = Vec::new();
    for l in [
        claude_human(&c, "До."),
        format!(r#"{{"type":"queue-operation","content":"{big}"}}"#),
    ] {
        bytes.extend_from_slice(l.as_bytes());
        bytes.push(b'\n');
    }
    bytes.extend_from_slice(b"{\"type\":\"progress\",\"x\":\"\xff\xfe\"}\n");
    bytes.extend_from_slice(claude_human(&c, "После.").as_bytes());
    bytes.push(b'\n');
    std::fs::write(&p, &bytes).unwrap();
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.prompts, ["До.", "После."]);
    assert_eq!((s.skipped, s.status), (0, SnapStatus::Complete));
    // не UTF-8 строка своего вида — пропуск
    let mut bad = claude_human(&c, "x").into_bytes();
    let at = bad.len() - 10;
    bad[at] = 0xff;
    bad.push(b'\n');
    std::fs::write(&p, &bad).unwrap();
    assert_eq!(c.take(AgentKind::Claude, SESSION, &p).skipped, 1);
}

/// Последняя строка без перевода строки (агент её дописывает): разобралась — берётся; нет —
/// пропуск и `partial`, даже если обрыв унёс признак предфильтра.
#[test]
fn last_unterminated_line() {
    let c = Case::new("unterminated");
    let p = c.dir.join("journal.jsonl");
    let full = claude_human(&c, "Запрос.");
    std::fs::write(&p, &full).unwrap();
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!((s.data.prompts.len(), s.skipped), (1, 0));
    // обрыв до `"type":"user"`
    let cut = &full[..full.find("\"type\"").unwrap() + 3];
    std::fs::write(&p, format!("{full}\n{cut}")).unwrap();
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.prompts, ["Запрос."]);
    assert_eq!((s.skipped, s.status), (1, SnapStatus::Partial));
}

/// Пути вне корня решения (абсолютные и через `..`) не берутся.
#[test]
fn path_outside_root_dropped() {
    let c = Case::new("outside");
    let p = c.journal(&["claude-2.1.314-tools.jsonl"], &[]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.files, ["src/a.rs"]);
    let all = serde_json::to_string(&s.data).unwrap();
    assert!(!all.contains("notes.md"), "{all}");
    // Codex: `../outside.rs` из патча
    let p = c.journal(&["codex-doc-session.jsonl"], &[]);
    let s = c.take(AgentKind::Codex, "", &p);
    assert!(
        !s.data.files.iter().any(|f| f.contains("outside")),
        "{:?}",
        s.data.files
    );
}

/// Строки без признаков предфильтра не разбираются: битая строка без них — не пропуск.
#[test]
fn prefilter_skips_unrelated_lines() {
    let c = Case::new("prefilter");
    let p = c.journal(
        &[],
        &[
            r#"{"type":"queue-operation","operation":"enqueue","content":"сломано"#.to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"нет"#.to_string(),
            claude_human(&c, "Запрос."),
        ],
    );
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.prompts, ["Запрос."]);
    assert_eq!(s.skipped, 0);
    // у Codex свои признаки: строка Claude-формата у него не разбирается
    let s = c.take(AgentKind::Codex, "", &p);
    assert_eq!((s.skipped, s.data.prompts.len()), (0, 0));
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        assert!(agent.prefilter().iter().all(|t| t.starts_with('"')));
    }
}

/// Хвост: читается не больше `tail_kb`, первая обрезанная строка отбрасывается.
#[test]
fn tail_window_drops_cut_line() {
    let c = Case::new("tail");
    let mut lines = vec![claude_human(&c, "Старый запрос.")];
    let pad = "п".repeat(40 * 1024);
    lines.push(claude_human(&c, &pad)); // ~80 КиБ, окно 64 КиБ режет её
    lines.push(claude_human(&c, "Новый запрос."));
    let p = c.journal(&[], &lines);
    let mut o = c.opts(AgentKind::Claude, SESSION);
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).unwrap();
    assert_eq!(s.data.prompts, ["Новый запрос."]);
    assert_eq!(s.skipped, 0);
}

/// Нет файла или это каталог — снимка нет; срок вышел — тоже нет, поток брошен.
#[test]
fn take_missing_or_dir_is_none() {
    let c = Case::new("missing");
    let o = c.opts(AgentKind::Claude, SESSION);
    assert!(snapshot::take(&c.dir.join("нет.jsonl"), &o).is_none());
    assert!(snapshot::take(&c.dir, &o).is_none());
}

/// Задача 17d (пункт h): журнал есть, но не открывается (на Windows — открыт другим процессом
/// без совместного доступа) — отдельный исход `Unreadable`, а не «журнала нет»: хук пишет о нём
/// строку в `hooks.log`.
#[cfg(windows)]
#[test]
fn take_locked_file_is_unreadable() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::new("locked");
    let p = c.dir.join("t.jsonl");
    std::fs::write(
        &p,
        claude_human(&c, "запрос")
            + "
",
    )
    .unwrap();
    let o = c.opts(AgentKind::Claude, SESSION);
    assert!(matches!(
        snapshot::take_ext(&p, &o),
        snapshot::Taken::Snap(..)
    ));
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&p)
        .unwrap();
    assert!(matches!(
        snapshot::take_ext(&p, &o),
        snapshot::Taken::Unreadable
    ));
    drop(held);
    assert!(matches!(
        snapshot::take_ext(&c.dir.join("нет.jsonl"), &o),
        snapshot::Taken::Missing
    ));
}

// ---------------------------------------------------------------- маскировка и пределы

/// Приманки — конкатенацией: целого «ключа» в одной строке исходника нет.
fn bait() -> (String, String, String) {
    let pw = ["Sx9", "kQ2", "vLm", "7Rt"].concat();
    let token = [
        "eyJhbGciOiJIUzI1NiJ9",
        ".",
        "eyJzdWIiOiJ4In0",
        ".",
        "c2lnbmF0dXJlLXRlc3Q",
    ]
    .concat();
    let gh = [concat!("gh", "p_"), "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"].concat();
    (pw, token, gh)
}

#[test]
fn secrets_masked_in_prompts_and_flags() {
    let (pw, token, gh) = bait();
    // короткий токен без признаков сканера — ловит только контекст `Authorization:`
    let plain = ["Abc", "123", "Def", "456"].concat();
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            compact_summary: Some(format!("Работа. Токен {gh} в конфиге.")),
            prompts: vec![
                format!("вот пароль password={pw} для базы"),
                format!("ключ {gh}"),
            ],
            files: vec!["src/a.rs".into()],
            commands: vec![
                SnapCommand {
                    cmd: format!("mysql -u root -p{pw} db"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("psql --password {pw} -h h"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("curl -u admin:{pw} https://h/x"),
                    failed: Some(false),
                },
                SnapCommand {
                    cmd: format!("curl -H \"Authorization: Bearer {token}\" https://h"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("gpg --batch --passphrase {pw} -d f.gpg"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("tool --secret-key {pw} --client-secret {pw}"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("az login --client-secret={pw}"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("mysql -u root -p'{pw} {pw}' db"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("curl -H 'Authorization: Bearer {plain}' https://h"),
                    failed: None,
                },
            ],
            ..SnapshotData::default()
        },
    };
    let out = snapshot::mask_and_limit(snap, MAX);
    let all = serde_json::to_string(&out.data).unwrap();
    for secret in [&pw, &token, &gh, &plain] {
        assert!(!all.contains(secret.as_str()), "{secret}: {all}");
    }
    assert_eq!(
        out.data.commands[7].cmd,
        format!("mysql -u root -p'{}' db", zam_secrets::SECRET_MARK)
    );
    assert!(all.contains(zam_secrets::SECRET_MARK));
    // то же, что `mask_text` по каждому полю
    assert_eq!(
        out.data.prompts[0],
        zam_secrets::mask_text(&format!("вот пароль password={pw} для базы"))
    );
    assert!(
        out.data.commands[0].cmd.starts_with("mysql -u root -p"),
        "{all}"
    );
    assert_eq!(out.data.commands[2].failed, Some(false));
    assert!(!out.scan_depth_capped);
}

/// Правила флагов — только у команд и только в своём контексте: проза с «basic»/«bearer»,
/// `docker run -u 1000:1000`, числовой `-u` у curl, `-u` у не-HTTP команды и `-p` без mysql не
/// маскируются.
#[test]
fn flags_do_not_touch_prose_and_uid() {
    let prose = "This is a basic implementation of the parser; bearer of bad news";
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            compact_summary: Some(format!("{prose}. Basic setup done.")),
            prompts: vec![
                prose.to_string(),
                "use Bearer tokens in headers".into(),
                // флаги в прозе запроса — не команда: правила флагов сюда не применяются
                "Use the --token option, mysql -pdemo and curl -u user:name".into(),
            ],
            files: Vec::new(),
            commands: vec![
                SnapCommand {
                    cmd: "docker run -u 1000:1000 image".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "curl -u 1000:1000 http://h".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "cargo test -pzam-cli".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "echo \"basic implementation\" --verbose".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "ssh -u admin:secretword host".into(),
                    failed: None,
                },
                // ссылка на переменную — не секрет; слово-схему тоже не трогаем
                SnapCommand {
                    cmd: "curl -H \"Authorization: Bearer $TOKEN\" https://h".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "curl -H 'Authorization: Bearer ${API_TOKEN}' https://h".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "curl -H \"Authorization: Basic %CREDS%\" https://h".into(),
                    failed: None,
                },
                SnapCommand {
                    cmd: "curl -H \"Authorization: Bearer $TK\" https://h".into(),
                    failed: None,
                },
            ],
            ..SnapshotData::default()
        },
    };
    let before = snap.data.clone();
    let out = snapshot::mask_and_limit(snap, MAX);
    assert_eq!(out.data, before);
}

/// Значение `Authorization:` пропускается, только если оно целиком — ссылка на переменную:
/// `%2F…` (URL-кодирование) и `$2b$10$…` (хэш bcrypt) маскируются.
#[test]
fn authorization_value_not_a_reference_masked() {
    let enc = ["%2F", "abcdef123"].concat();
    let hash = ["$2b$10$", "abcdefghijklmnop"].concat();
    let mk = |cmd: String| SnapCommand { cmd, failed: None };
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            commands: vec![
                mk(format!("curl -H \"Authorization: Bearer {enc}\" https://h")),
                mk(format!("curl -H \"Authorization: {hash}\" https://h")),
                mk(format!("psql --password {hash}")),
            ],
            ..SnapshotData::default()
        },
    };
    let out = snapshot::mask_and_limit(snap, MAX);
    for (c, secret) in out.data.commands.iter().zip([&enc, &hash, &hash]) {
        assert!(!c.cmd.contains(secret.as_str()), "{}", c.cmd);
        assert!(c.cmd.contains(zam_secrets::SECRET_MARK), "{}", c.cmd);
    }
}

/// Команда: сначала первая непустая строка, затем маска по ней (окно — строка плюс запас), затем
/// обрезка до 200 символов. Остальные строки (тело here-doc с ключом) в снимок не идут вовсе;
/// секрет на границе обрезки маскируется целиком, а не по обрывку.
#[test]
fn command_first_line_after_mask() {
    let (pw, _, gh) = bait();
    let pem = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7";
    let end = ["-----END ", "PRIVATE KEY-----"].concat();
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            commands: vec![
                SnapCommand {
                    cmd: format!("cat > k <<EOF\n{pem}\n{body}\n{end}\nEOF"),
                    failed: None,
                },
                SnapCommand {
                    cmd: format!("\n\nexport DB_PASSWORD={pw}\nnext"),
                    failed: None,
                },
                // ключ на границе 200 символов: обрезка до маски оставила бы его начало
                SnapCommand {
                    cmd: format!("{} {gh}", "x".repeat(185)),
                    failed: None,
                },
            ],
            ..SnapshotData::default()
        },
    };
    let out = snapshot::mask_and_limit(snap, MAX);
    assert_eq!(out.data.commands[0].cmd, "cat > k <<EOF");
    assert_eq!(
        out.data.commands[1].cmd,
        format!("export DB_PASSWORD={}", zam_secrets::SECRET_MARK)
    );
    let cut = &out.data.commands[2].cmd;
    assert!(!cut.contains(&gh[4..10]), "{cut}");
    assert!(cut.chars().count() <= 200);
}

fn sized(n: usize, tag: &str) -> String {
    format!("{tag}:{}", "ж".repeat(n))
}

/// Пределы полей, затем порядок сокращения: команды (старые), запросы (старые), конспект с
/// начала (хвост остаётся). Итог ≤ `max_bytes` всего JSON.
#[test]
fn limit_order_commands_prompts_summary() {
    let mk = |summary: usize| Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Codex,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            compact_summary: (summary > 0).then(|| format!("НАЧАЛО {} КОНЕЦ", "к".repeat(summary))),
            prompts: (0..8).map(|i| sized(600, &format!("p{i}"))).collect(),
            files: (0..30).map(|i| format!("src/f{i}.rs")).collect(),
            commands: (0..14)
                .map(|i| SnapCommand {
                    cmd: sized(300, &format!("c{i}")),
                    failed: None,
                })
                .collect(),
            ..SnapshotData::default()
        },
    };
    // шаг 1: поля ограничены сами
    let out = snapshot::mask_and_limit(mk(100), 64 * 1024);
    let d = &out.data;
    assert_eq!(d.prompts.len(), 5);
    assert!(d.prompts[0].starts_with("p3:") && d.prompts[4].starts_with("p7:"));
    assert!(d.prompts.iter().all(|p| p.chars().count() <= 500));
    assert_eq!(d.files.len(), 20);
    assert_eq!(d.files[0], "src/f10.rs");
    assert_eq!(d.commands.len(), 10);
    assert!(d.commands[0].cmd.starts_with("c4:"));
    assert!(d.commands.iter().all(|c| c.cmd.chars().count() <= 200));
    assert_eq!(out.status, SnapStatus::Complete);

    let size = |s: &Snapshot| serde_json::to_vec(s).unwrap().len();
    // шаг 2: сначала уходят команды — с самых старых
    let full = size(&out);
    let out2 = snapshot::mask_and_limit(mk(100), full - 300);
    assert!(size(&out2) <= full - 300);
    assert!(out2.data.commands.len() < 10 && !out2.data.commands.is_empty());
    assert!(out2.data.commands.last().unwrap().cmd.starts_with("c13:"));
    assert_eq!(out2.data.prompts.len(), 5);
    assert_eq!(out2.status, SnapStatus::Partial);
    // затем запросы — с самых старых, команд уже нет
    let out3 = snapshot::mask_and_limit(mk(100), full - 4500);
    assert!(out3.data.commands.is_empty());
    assert!(out3.data.prompts.len() < 5 && !out3.data.prompts.is_empty());
    assert!(out3.data.prompts.last().unwrap().starts_with("p7:"));
    assert!(out3.data.compact_summary.is_some());
    // затем конспект — с начала, хвост остаётся
    let out4 = snapshot::mask_and_limit(mk(6000), 4096);
    assert!(size(&out4) <= 4096, "{}", size(&out4));
    assert!(out4.data.commands.is_empty() && out4.data.prompts.is_empty());
    let sum = out4.data.compact_summary.as_deref().unwrap();
    assert!(sum.ends_with("КОНЕЦ") && !sum.contains("НАЧАЛО"), "{sum}");
    assert_eq!(out4.data.files.len(), 20);
}

/// Конспект > 8 КиБ: ключевые разделы («Pending Tasks», «Current Work», «Optional Next Step»,
/// русские варианты) берутся целиком, даже если за ними длинный прочий раздел; остальное — с
/// конца до предела.
#[test]
fn summary_keeps_tail_sections() {
    let long = |n: usize| "слово ".repeat(n);
    let text = [
        "1. Primary Request and Intent:".to_string(),
        long(1500),
        "7. **Pending Tasks:**".to_string(),
        "   - задача B".to_string(),
        "8. Current Work:".to_string(),
        "   Работа над модулем A.".to_string(),
        "9. **Optional Next Step**".to_string(),
        "   Запустить тесты.".to_string(),
        "10. Notes:".to_string(),
        long(1500),
        "ХВОСТ".to_string(),
    ]
    .join("\n");
    assert!(text.len() > 16 * 1024);
    let snap = Snapshot {
        trigger: SnapTrigger::PostCompact,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data: SnapshotData {
            compact_summary: Some(text),
            ..SnapshotData::default()
        },
    };
    let out = snapshot::mask_and_limit(snap.clone(), MAX);
    let sum = out.data.compact_summary.unwrap();
    assert!(sum.len() <= 8 * 1024, "{}", sum.len());
    for h in [
        "7. **Pending Tasks:**\n   - задача B",
        "8. Current Work:\n   Работа над модулем A.",
        "9. **Optional Next Step**\n   Запустить тесты.",
    ] {
        assert!(sum.contains(h), "{h}");
    }
    assert!(sum.ends_with("ХВОСТ"), "хвост прочего раздела");
    assert!(!sum.contains("1. Primary Request"));
    // русские заголовки
    let ru = format!(
        "1. **Основной запрос и намерение**\n{}\n7. **Ожидающие задачи**\n- Б\n8. **Текущая работа**\nА\n9. **Следующий шаг**\nтесты\n10. Прочее:\n{}",
        long(1500),
        long(1500)
    );
    let mut s2 = snap;
    s2.data.compact_summary = Some(ru);
    let sum = snapshot::mask_and_limit(s2, MAX)
        .data
        .compact_summary
        .unwrap();
    assert!(sum.len() <= 8 * 1024);
    for h in [
        "**Ожидающие задачи**\n- Б",
        "**Текущая работа**\nА",
        "**Следующий шаг**\nтесты",
    ] {
        assert!(sum.contains(h), "{h}");
    }
}

/// Жёсткий срок: поток задержан точкой подмены (`<журнал>.stall-ms`) — `take` возвращает `None`
/// по сроку, не дожидаясь потока.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn take_hard_deadline_abandons_thread() {
    let c = Case::new("stall");
    let p = c.journal(&[], &[claude_human(&c, "Запрос.")]);
    std::fs::write(format!("{}.stall-ms", p.display()), "3000").unwrap();
    let mut o = c.opts(AgentKind::Claude, SESSION);
    o.deadline = Duration::from_millis(50);
    let t = std::time::Instant::now();
    let s = snapshot::take(&p, &o);
    let took = t.elapsed();
    assert!(s.is_none());
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

/// Срок: поток не успел — `None`, вызывающий не ждёт сверх срока.
#[test]
fn take_deadline_returns_in_time() {
    let c = Case::new("deadline");
    let line = claude_human(&c, &"з".repeat(1000));
    let lines: Vec<String> = std::iter::repeat_n(line, 4000).collect();
    let p = c.journal(&[], &lines);
    let mut o = c.opts(AgentKind::Claude, SESSION);
    o.tail_kb = 16 * 1024;
    o.deadline = Duration::from_millis(5);
    let t = std::time::Instant::now();
    let s = snapshot::take(&p, &o);
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
    // успел — тогда неполный по сроку или полный; не успел — None
    if let Some(s) = s {
        assert!(s.data.prompts.len() <= 5);
    }
}

/// Срез конспекта с начала не режет метку `‹secret›`: обрывков метки нет.
#[test]
fn summary_cut_keeps_mark_whole() {
    let mark = zam_secrets::SECRET_MARK;
    let clean = |s: &str| {
        let rest = s.replace(mark, "");
        !rest.contains('‹') && !rest.contains('›')
    };
    for shift in 0..mark.len() + 2 {
        let text = format!("{}{}{}", "а".repeat(3000 + shift), mark, "б".repeat(2000));
        for max in 4000..4030 {
            assert!(clean(&snapshot::summary_tail(&text, max)), "{shift}/{max}");
        }
    }
    // и сокращение второго шага (`mask_and_limit`) — тоже
    let text = format!("{}{}{}", "а".repeat(3000), mark, "б".repeat(2000));
    for max in 4300..4460 {
        let snap = Snapshot {
            trigger: SnapTrigger::Stop,
            agent: AgentKind::Claude,
            status: SnapStatus::Complete,
            skipped: 0,
            session_hint: None,
            scan_depth_capped: false,
            format_version: None,
            data: SnapshotData {
                compact_summary: Some(text.clone()),
                ..SnapshotData::default()
            },
        };
        let out = snapshot::mask_and_limit(snap, max);
        assert!(
            clean(&out.data.compact_summary.unwrap_or_default()),
            "max {max}"
        );
    }
}

/// Пункт списка без отступа («1. сделать X») не обрывает ключевой раздел.
#[test]
fn summary_list_items_stay_in_section() {
    let long = |n: usize| "слово ".repeat(n);
    let text = [
        "1. Primary Request and Intent:".to_string(),
        long(1500),
        "8. Current Work:".to_string(),
        "1. первый пункт работы".to_string(),
        "детали текущей работы".to_string(),
        "2. **второй пункт**".to_string(),
        "ещё детали".to_string(),
        "9. Optional Next Step:".to_string(),
        "шаг".to_string(),
        "10. Notes:".to_string(),
        long(1500),
    ]
    .join("\n");
    let sum = snapshot::summary_tail(&text, 8 * 1024);
    let part = "8. Current Work:\n1. первый пункт работы\nдетали текущей работы\n2. **второй пункт**\nещё детали";
    assert!(sum.contains(part), "{sum}");
}

/// Команды Claude из длинной сессии: последние 10, исход сохраняется.
#[test]
fn claude_many_commands_keep_last() {
    let c = Case::new("manycmd");
    let lines: Vec<String> = (0..15)
        .map(|i| claude_bash(&c, &format!("echo {i}"), &format!("toolu_{i}")))
        .collect();
    let p = c.journal(&[], &lines);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.commands.len(), 10);
    assert_eq!(s.data.commands[0].cmd, "echo 5");
    assert_eq!(s.data.commands[9].failed, None);
}

// ------------------------------------------------- `zam session snapshot` (задача 17b)

/// Заглушка сервера для `zam session snapshot`: `GET /sessions/{id}` — `get` (статус), прочее —
/// 2xx; принятые запросы — в `Seen`.
fn cli_stub(get: u16) -> (String, common::Seen) {
    common::stub_body(std::sync::Arc::new(
        move |m: &str, p: &str, _: usize, _: &serde_json::Value| {
            if m == "GET" && p.starts_with("/api/v1/sessions/") {
                let body = if get == 200 {
                    r#"{"id":"x","memory_writes":0}"#.to_string()
                } else {
                    format!(r#"{{"status":{get},"detail":"нет сессии"}}"#)
                };
                (get, body, Duration::ZERO)
            } else if m == "PUT" {
                (204, String::new(), Duration::ZERO)
            } else {
                (201, "{}".to_string(), Duration::ZERO)
            }
        },
    ))
}

/// `zam session snapshot` в каталоге `c.root` против `url`.
fn cli(c: &Case, url: &str, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let home = c.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut cmd = common::zam_cmd();
    cmd.env("ZAM_URL", url)
        .env("ZAM_TOKEN", "zam_x")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .current_dir(&c.root)
        .args(["session", "snapshot"])
        .args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn seen_of(seen: &common::Seen) -> Vec<(String, String, serde_json::Value)> {
    seen.lock().unwrap().clone()
}

/// §8а: сессия снимка по порядку — `--session`, `ZAM_SESSION_ID`, id из журнала (Claude —
/// `sessionId` записей); записи журнала берутся последней сессии файла при любом источнике.
#[test]
fn cli_snapshot_session_source_order() {
    let c = Case::new("cli-order");
    let p = c.journal(&[], &[claude_human(&c, "запрос из журнала")]);
    let t = p.to_string_lossy().into_owned();
    for (args, env, want) in [
        (
            vec!["--transcript", &t, "--session", "S-flag"],
            vec![("ZAM_SESSION_ID", "S-env")],
            "S-flag",
        ),
        (
            vec!["--transcript", &t],
            vec![("ZAM_SESSION_ID", "S-env")],
            "S-env",
        ),
        (
            vec!["--transcript", &t, "--format", "claude"],
            vec![],
            SESSION,
        ),
    ] {
        let (url, seen) = cli_stub(200);
        let o = cli(&c, &url, &args, &env);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{want}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(out.contains(&format!("снимок сессии {want}: ")), "{out}");
        let puts: Vec<_> = seen_of(&seen)
            .into_iter()
            .filter(|(m, _, _)| m == "PUT")
            .collect();
        assert_eq!(puts.len(), 1, "{want}");
        assert_eq!(puts[0].1, format!("/api/v1/sessions/{want}/snapshot"));
        let b = &puts[0].2;
        assert_eq!(b["trigger"], "manual");
        assert_eq!(b["agent"], "claude");
        assert_eq!(
            b["data"]["prompts"],
            serde_json::json!(["запрос из журнала"]),
            "{b}"
        );
        assert!(
            b["taken_at"].as_str().is_some_and(|s| s.ends_with('Z')),
            "{b}"
        );
    }
}

/// §8а: сессии нет на сервере (`GET` → 404) — `POST /sessions {id, agent}` до `PUT`; есть —
/// не регистрируется заново (`POST` освежил бы `last_seen_at`). Codex — формат по первой
/// строке, id из `session_meta`.
#[test]
fn cli_snapshot_registers_session() {
    let c = Case::new("cli-register");
    let p = c.journal(&["codex-doc-session.jsonl"], &[]);
    let t = p.to_string_lossy().into_owned();
    let codex_id = "00000000-0000-4000-8000-0000000000c1";
    let (url, seen) = cli_stub(404);
    let o = cli(&c, &url, &["--transcript", &t, "--json"], &[]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["session"], codex_id);
    assert_eq!(v["trigger"], "manual");
    let reqs = seen_of(&seen);
    let order: Vec<String> = reqs.iter().map(|(m, p, _)| format!("{m} {p}")).collect();
    assert_eq!(
        order,
        [
            format!("GET /api/v1/sessions/{codex_id}"),
            "POST /api/v1/sessions".to_string(),
            format!("PUT /api/v1/sessions/{codex_id}/snapshot"),
        ]
    );
    assert_eq!(reqs[1].2["id"], codex_id);
    assert_eq!(reqs[1].2["agent"], "codex");
    assert_eq!(reqs[2].2["agent"], "codex");
    // сессия есть — без POST
    let (url, seen) = cli_stub(200);
    let o = cli(&c, &url, &["--transcript", &t], &[]);
    assert_eq!(o.status.code(), Some(0));
    assert!(!seen_of(&seen).iter().any(|(m, _, _)| m == "POST"));
}

/// §8а: ни `--session`, ни `ZAM_SESSION_ID`, ни id в журнале — код 1, «укажите --session»,
/// запросов к серверу нет.
#[test]
fn cli_snapshot_no_session_exit_1() {
    let c = Case::new("cli-no-session");
    let line = r#"{"timestamp":"2026-01-01T00:00:00.000Z","type":"event_msg","payload":{"type":"user_message","message":"запрос без session_meta","images":[]}}"#;
    let p = c.journal(&[], &[line.to_string()]);
    let t = p.to_string_lossy().into_owned();
    let (url, seen) = cli_stub(200);
    let o = cli(&c, &url, &["--transcript", &t, "--format", "codex"], &[]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("укажите --session"), "{err}");
    assert!(seen_of(&seen).is_empty());
    // плохой формат и нет файла — ошибки ввода, не паника
    let o = cli(&c, &url, &["--transcript", &t, "--format", "gemini"], &[]);
    assert!(o.status.code().is_some_and(|x| x != 0));
    // пустой снимок (в журнале нет ни одной записи формата) — с M7.5 не ошибка: «снимать
    // нечего», код 0, без запросов (`snapshot_no_requests_nothing_to_take`)
    let empty_t = c.dir.join("empty.jsonl");
    std::fs::write(
        &empty_t,
        "{\"type\":\"progress\",\"data\":\"x\"}
",
    )
    .unwrap();
    let et = empty_t.to_string_lossy().into_owned();
    let o = cli(&c, &url, &["--transcript", &et, "--session", "S"], &[]);
    assert_eq!(o.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("снимать нечего"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let o = cli(
        &c,
        &url,
        &["--transcript", "нет.jsonl", "--session", "S"],
        &[],
    );
    assert!(o.status.code().is_some_and(|x| x != 0));
    assert!(seen_of(&seen).is_empty());
}

// ------------------------------------------------- M7.5 §8.9 п. 4: большие и пустые журналы

/// Служебная строка Claude Code с `sessionId` (не проходит предфильтр снимка).
fn bridge_line(s: &str) -> String {
    serde_json::json!({"type": "bridge-session", "sessionId": s, "timestamp": "2026-11-28T10:00:00Z"})
        .to_string()
}

/// Запрос человека без поля `sessionId` (старые и служебные записи).
fn human_without_session(c: &Case, text: &str) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&claude_human(c, text)).unwrap();
    v.as_object_mut().unwrap().remove("sessionId");
    v.to_string()
}

/// Id сессии — из любой строки журнала: у записей с запросами `sessionId` нет, он есть только
/// в служебной строке `bridge-session` (её предфильтр снимка не пропускает) — снимок уходит в эту
/// сессию, а не «укажите --session».
#[test]
fn snapshot_session_id_from_any_line() {
    let c = Case::new("cli-any-line");
    let p = c.journal(
        &[],
        &[
            bridge_line("S-old"),
            human_without_session(&c, "запрос без id"),
            bridge_line("S-any"),
            human_without_session(&c, "ещё запрос"),
        ],
    );
    let t = p.to_string_lossy().into_owned();
    let (url, seen) = cli_stub(200);
    let o = cli(&c, &url, &["--transcript", &t, "--format", "claude"], &[]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("снимок сессии S-any: "), "{out}");
    let puts: Vec<_> = seen_of(&seen)
        .into_iter()
        .filter(|(m, _, _)| m == "PUT")
        .collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].1, "/api/v1/sessions/S-any/snapshot");
    assert_eq!(
        puts[0].2["data"]["prompts"],
        serde_json::json!(["запрос без id", "ещё запрос"])
    );
}

/// Журнал без запросов (отменённый `/resume`, `/model`, `bridge-session`) — «в журнале нет
/// запросов — снимать нечего», код 0, без запросов к серверу; `--json` — `status: empty`.
#[test]
fn snapshot_no_requests_nothing_to_take() {
    let c = Case::new("cli-nothing");
    let model = serde_json::json!({"type": "system", "subtype": "local_command",
        "sessionId": "S-empty", "content": "<command-name>/model</command-name>"})
    .to_string();
    let p = c.journal(&[], &[bridge_line("S-empty"), model]);
    let t = p.to_string_lossy().into_owned();
    let (url, seen) = cli_stub(200);
    let o = cli(&c, &url, &["--transcript", &t], &[]);
    assert_eq!(o.status.code(), Some(0));
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        out.trim(),
        "в журнале нет запросов — снимать нечего (сессия S-empty)"
    );
    let o = cli(&c, &url, &["--transcript", &t, "--json"], &[]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"session": "S-empty", "bytes": 0, "status": "empty"})
    );
    assert!(seen_of(&seen).is_empty());
}

/// `--tail-kb` — хвост журнала: старый запрос за окном 64 КиБ в снимок не входит, с окном по
/// умолчанию (2048 КиБ) — входит.
#[test]
fn snapshot_tail_kb_reads_tail() {
    let c = Case::new("cli-tail-kb");
    let filler = bridge_line(&"x".repeat(1000));
    let mut lines = vec![claude_human(&c, "старый запрос")];
    lines.extend(std::iter::repeat_n(filler, 100));
    lines.push(claude_human(&c, "новый запрос"));
    let p = c.journal(&[], &lines);
    let t = p.to_string_lossy().into_owned();
    let prompts = |extra: &[&str]| {
        let (url, seen) = cli_stub(200);
        let mut args = vec!["--transcript", t.as_str()];
        args.extend_from_slice(extra);
        let o = cli(&c, &url, &args, &[]);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        seen_of(&seen)
            .into_iter()
            .find(|(m, _, _)| m == "PUT")
            .map(|(_, _, b)| b["data"]["prompts"].clone())
            .unwrap()
    };
    assert_eq!(
        prompts(&["--tail-kb", "64"]),
        serde_json::json!(["новый запрос"])
    );
    assert_eq!(
        prompts(&[]),
        serde_json::json!(["старый запрос", "новый запрос"])
    );
}

/// Ответ `GET /sessions/{id}/snapshot` заглушки.
const SNAPSHOT_REPLY: &str = r#"{"session_id":"S-show","taken_at":"2026-11-28T10:00:00Z",
"trigger":"stop","agent":"claude","status":"partial","skipped":2,"bytes":321,
"data":{"compact_summary":"Сделали шаг 1.\nДальше шаг 2.","prompts":["почини хук","и тесты\nвторой строкой"],
"files":["src/a.rs"],"commands":[{"cmd":"cargo test","failed":true},{"cmd":"git status","failed":false}]}}"#;

/// `zam sessions show <id>` — снимок с сервера текстом (время `agent_ts` UTC, повод, полнота,
/// размер, конспект, запросы, файлы, команды с пометкой ошибки); `--json` — ответ как есть;
/// снимка нет — код 5.
#[test]
fn sessions_show_prints_snapshot() {
    let c = Case::new("cli-show");
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |_: &str, p: &str, _: usize, _: &serde_json::Value| {
            if p == "/api/v1/sessions/S-show/snapshot" {
                (200, SNAPSHOT_REPLY.to_string(), Duration::ZERO)
            } else {
                (
                    404,
                    r#"{"status":404,"detail":"нет снимка"}"#.to_string(),
                    Duration::ZERO,
                )
            }
        },
    ));
    let show = |args: &[&str]| {
        let home = c.dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", "zam_x")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&c.root)
            .args(["sessions", "show"])
            .args(args)
            .output()
            .unwrap()
    };
    let o = show(&["S-show"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8_lossy(&o.stdout);
    let want = "снимок сессии S-show · 2026-11-28 10:00:00 UTC · stop · partial · 321 байт · \
                пропущено строк 2\n\
                конспект:\n  Сделали шаг 1.\n  Дальше шаг 2.\n\
                запросы (2):\n  - почини хук\n  - и тесты\n    второй строкой\n\
                файлы (1):\n  - src/a.rs\n\
                команды (2):\n  - [ошибка] cargo test\n  - git status\n";
    assert_eq!(out, want);
    let o = show(&["S-show", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["bytes"], 321);
    let o = show(&["S-none"]);
    assert_eq!(o.status.code(), Some(5));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("снимка сессии S-none нет"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        seen_of(&seen)
            .iter()
            .all(|(m, p, _)| m == "GET" && p.ends_with("/snapshot")),
        "{:?}",
        seen_of(&seen)
    );
}

// ------------------------------------------------- M7.6 §9.4 п. 5: даты сессии

/// Запись человека Claude со временем `ts` (поле `timestamp` верхнего уровня).
fn human_at(c: &Case, text: &str, ts: &str) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&claude_human(c, text)).unwrap();
    v["timestamp"] = serde_json::json!(ts);
    v.to_string()
}

/// Даты сессии — время первой строки журнала со временем (голова: и когда окно хвоста её не
/// захватило) и последней строки хвоста, RFC 3339 UTC с секундами; строки без времени и
/// недописанная последняя строка не в счёт; в журнале без времени дат нет.
#[test]
fn snapshot_dates_from_journal_head_and_tail() {
    let c = Case::new("dates");
    let mut lines = vec![
        r#"{"type":"summary","summary":"Тема","leafUuid":"x"}"#.to_string(),
        human_at(&c, "первый", "2026-11-10T11:00:00.250+03:00"),
    ];
    for i in 0..300 {
        let text = format!("запрос {i} {}", "п".repeat(200));
        lines.push(human_at(&c, &text, "2026-11-10T08:30:00Z"));
    }
    lines.push(human_at(&c, "последний", "2026-11-10T09:45:10.9Z"));
    let p = c.journal(&[], &lines);
    // агент ещё пишет строку: время в ней есть, но она не дописана
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    std::io::Write::write_all(&mut f, br#"{"timestamp":"2026-11-10T10:00:00Z","type":"us"#)
        .unwrap();
    drop(f);
    assert!(std::fs::metadata(&p).unwrap().len() > 3 * 64 * 1024);
    let mut o = c.opts(AgentKind::Claude, SESSION);
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).expect("снимок");
    assert_eq!(s.data.started_at.as_deref(), Some("2026-11-10T08:00:00Z"));
    assert_eq!(s.data.ended_at.as_deref(), Some("2026-11-10T09:45:10Z"));
    assert_eq!(s.data.prompts.last().map(String::as_str), Some("последний"));
    // журнал целиком в окне — голова из того же чтения
    let p = c.journal(&[], &lines[..3]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!(s.data.started_at.as_deref(), Some("2026-11-10T08:00:00Z"));
    assert_eq!(s.data.ended_at.as_deref(), Some("2026-11-10T08:30:00Z"));
    // время не RFC 3339 и строки без времени — дат нет
    let mut bad: serde_json::Value = serde_json::from_str(&claude_human(&c, "x")).unwrap();
    bad["timestamp"] = serde_json::json!("вчера");
    let mut none: serde_json::Value = serde_json::from_str(&claude_human(&c, "y")).unwrap();
    none.as_object_mut().unwrap().remove("timestamp");
    let p = c.journal(&[], &[bad.to_string(), none.to_string()]);
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert_eq!((s.data.started_at, s.data.ended_at), (None, None));
}

/// `zam sessions show` печатает даты сессии «сессия: <начало> — <конец> UTC» (`agent_ts`) и
/// задачу снимка, если сервер их отдал; без них — как раньше (`sessions_show_prints_snapshot`).
#[test]
fn sessions_show_prints_dates() {
    let c = Case::new("cli-show-dates");
    let reply = |data: &str| {
        format!(
            r#"{{"session_id":"S","taken_at":"2026-11-28T10:00:00Z","trigger":"stop",
"agent":"claude","status":"complete","skipped":0,"bytes":100,"data":{data}}}"#
        )
    };
    let full = reply(
        r#"{"prompts":["шаг"],"files":[],"commands":[],"task_id":"01JABCDEFGHJKMNPQRSTVWXYZ0",
"started_at":"2026-11-28T08:00:00Z","ended_at":"2026-11-28T09:59:30Z"}"#,
    );
    let start_only = reply(r#"{"prompts":["шаг"],"started_at":"2026-11-28T08:00:00Z"}"#);
    let (url, _seen) = common::stub_body(std::sync::Arc::new(
        move |_: &str, p: &str, _: usize, _: &serde_json::Value| match p {
            "/api/v1/sessions/S-full/snapshot" => (200, full.clone(), Duration::ZERO),
            _ => (200, start_only.clone(), Duration::ZERO),
        },
    ));
    let show = |id: &str| {
        let home = c.dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let o = common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", "zam_x")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&c.root)
            .args(["sessions", "show", id])
            .output()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let text = show("S-full");
    assert!(
        text.starts_with(
            "снимок сессии S-full · 2026-11-28 10:00:00 UTC · stop · complete · 100 байт\n\
             сессия: 2026-11-28 08:00:00 — 2026-11-28 09:59:30 UTC\n\
             задача: k:01JABCDEFGHJKMNPQRSTVWXYZ0\n\
             запросы (1):"
        ),
        "{text}"
    );
    // только начало — конец «?»
    let text = show("S-start");
    assert!(
        text.contains(" байт\nсессия: 2026-11-28 08:00:00 — ? UTC\nзапросы (1):"),
        "{text}"
    );
}

// ------------------------------------------------- Kimi Code (M8)

/// Журнал Kimi Code из фикстуры и добавочных строк — в
/// `<каталог теста>/kimi/sessions/wd_proj_000000000000/<сессия>/agents/main/wire.jsonl`.
fn kimi_wire(c: &Case, session: &str, extra: &[String]) -> PathBuf {
    let dir = c
        .dir
        .join("kimi/sessions/wd_proj_000000000000")
        .join(session)
        .join("agents/main");
    std::fs::create_dir_all(&dir).unwrap();
    let mut text = fixture("kimi-2.7.3-session.jsonl", &c.root, &c.outside);
    for l in extra {
        text.push_str(l);
        text.push('\n');
    }
    let p = dir.join("wire.jsonl");
    std::fs::write(&p, text).unwrap();
    p
}

/// M8: `wire.jsonl` Kimi Code — запрос человека из `turn.prompt` (`origin.kind: user`, вставки
/// `<system-reminder>` вырезаны; запрос субагента и системный — мимо), файлы `Write`/`Edit`
/// (`display.path`, без повторов), команда `Bash` с исходом `tool.result`; мысли модели, ответ и
/// служебные `context.append_message` в снимок не попадают; неизвестная запись — пропуск, битая —
/// `skipped` и `partial`; версия формата — из `metadata`; даты — из `time`.
#[test]
fn kimi_wire_prompts_files_commands() {
    let c = Case::new("kimi-wire");
    let extra = [
        r#"{"type":"turn.prompt","agentId":"agent-1","input":[{"type":"text","text":"задача субагента"}],"origin":{"kind":"user"},"time":1795912752000}"#,
        r#"{"type":"turn.prompt","agentId":"main","input":[{"type":"text","text":"продолжи"}],"origin":{"kind":"system_trigger"},"time":1795912752100}"#,
        r#"{"type":"turn.prompt","agentId":"main","input":[{"type":"text","text":"<system-reminder>\nслужебное\n</system-reminder>\nвторой запрос"}],"origin":{"kind":"user"},"time":1795912752200}"#,
        // Kimi 2.8.1: вывод хука `UserPromptSubmit` — первой частью запроса, с атрибутом
        r#"{"type":"turn.prompt","agentId":"main","input":[{"type":"text","text":"<hook_result hook_event=\"UserPromptSubmit\">\n### Правила\nправило хука\n</hook_result>"},{"type":"text","text":"третий запрос"}],"origin":{"kind":"user"},"time":1795912752250}"#,
        r#"{"type":"turn.prompt","agentId":"main","input":"#,
        r#"{"type":"future.record","agentId":"main","time":1795912752300}"#,
    ]
    .map(String::from);
    let p = kimi_wire(&c, "session_x", &extra);
    let s = c.take(AgentKind::Kimi, "session_x", &p);
    assert_eq!(s.data.prompts.len(), 3, "{:?}", s.data.prompts);
    assert!(
        s.data.prompts[0].starts_with("Работай только в текущем каталоге. 1) Создай файл"),
        "{:?}",
        s.data.prompts
    );
    assert_eq!(s.data.prompts[1], "второй запрос");
    assert_eq!(s.data.prompts[2], "третий запрос");
    assert_eq!(s.data.files, vec!["hello.txt".to_string()]);
    assert_eq!(
        s.data.commands,
        vec![SnapCommand {
            cmd: "ls -la".into(),
            failed: Some(false)
        }]
    );
    assert_eq!((s.skipped, s.status), (1, SnapStatus::Partial));
    assert_eq!(s.agent, AgentKind::Kimi);
    assert_eq!(s.format_version.as_deref(), Some("1.5"));
    assert_eq!(s.session_hint.as_deref(), Some("session_x"));
    assert_eq!(s.data.started_at.as_deref(), Some("2026-11-29T00:38:50Z"));
    assert_eq!(s.data.ended_at.as_deref(), Some("2026-11-29T00:39:12Z"));
    let json = serde_json::to_string(&s).unwrap();
    for no in [
        "I need perform",
        "Respond with one",
        "system-reminder",
        "hook_result",
        "правило хука",
        "Auto permission mode",
        "задача субагента",
        "продолжи",
        "Создан `hello.txt`",
    ] {
        assert!(!json.contains(no), "«{no}» в снимке: {json}");
    }
    // без битой строки — снимок полный
    let p = kimi_wire(&c, "session_y", &[]);
    let s = c.take(AgentKind::Kimi, "session_y", &p);
    assert_eq!((s.skipped, s.status), (0, SnapStatus::Complete));
}

/// M8: длинный журнал — `metadata` вне окна хвоста читает голова журнала (версия формата и
/// начало сессии), записи хвоста — по окну.
#[test]
fn kimi_head_metadata_outside_window() {
    let c = Case::new("kimi-head");
    let filler: Vec<String> = (0..400u64)
        .map(|i| {
            format!(
                r#"{{"type":"usage.record","agentId":"main","pad":"{}","time":{}}}"#,
                "x".repeat(200),
                1_795_912_760_000 + i
            )
        })
        .collect();
    let p = kimi_wire(&c, "session_h", &filler);
    let mut o = c.opts(AgentKind::Kimi, "session_h");
    o.tail_kb = 64;
    let s = snapshot::take(&p, &o).expect("снимок");
    assert_eq!(s.format_version.as_deref(), Some("1.5"));
    assert!(s.data.prompts.is_empty(), "{:?}", s.data.prompts);
    assert_eq!(s.data.started_at.as_deref(), Some("2026-11-29T00:38:50Z"));
}

/// M8: журнал сессии Kimi по `KIMI_CODE_HOME`: индекс `session_index.jsonl` (последняя строка с
/// id, `sessionDir` абсолютный и относительный), иначе каталог рабочей папки; id не из
/// `[A-Za-z0-9_.-]` или с `..` — `None`; id сессии из пути журнала.
#[test]
fn kimi_find_wire_by_index_and_dirs() {
    let c = Case::new("kimi-find");
    let p = kimi_wire(&c, "session_a", &[]);
    let home = c.dir.join("kimi");
    assert_eq!(
        snapshot::kimi::find_wire(&home, "session_a"),
        Some(p.clone())
    );
    let mk = |rel: &str| {
        let d = home.join(rel);
        std::fs::create_dir_all(d.join("agents/main")).unwrap();
        std::fs::write(d.join("agents/main/wire.jsonl"), "{}\n").unwrap();
        d
    };
    let abs = mk("elsewhere/session_b");
    mk("rel/session_c");
    let index = [
        serde_json::json!({"sessionId": "session_b", "sessionDir": "gone/session_b"}),
        serde_json::json!({"sessionId": "session_b", "sessionDir": abs, "workDir": "/p"}),
        serde_json::json!({"sessionId": "session_c", "sessionDir": "rel/session_c"}),
    ]
    .map(|v| format!("{v}\n"))
    .concat();
    std::fs::write(home.join("session_index.jsonl"), index).unwrap();
    assert_eq!(
        snapshot::kimi::find_wire(&home, "session_b"),
        Some(abs.join("agents/main/wire.jsonl"))
    );
    assert_eq!(
        snapshot::kimi::find_wire(&home, "session_c"),
        Some(home.join("rel/session_c/agents/main/wire.jsonl"))
    );
    assert_eq!(snapshot::kimi::find_wire(&home, "session_none"), None);
    for bad in ["../session_a", "a/b", "", "a\\b", ".."] {
        assert_eq!(snapshot::kimi::find_wire(&home, bad), None, "{bad}");
    }
    assert_eq!(
        snapshot::kimi::session_from_path(&p).as_deref(),
        Some("session_a")
    );
    assert_eq!(
        snapshot::kimi::session_from_path(Path::new("/x/wire.jsonl")),
        None
    );
    // id субагента — каталог его журнала (M8.8); журнал главного агента и чужой путь — нет
    assert_eq!(
        snapshot::kimi::agent_of_wire(Path::new("/s/session_a/agents/agent-0/wire.jsonl"))
            .as_deref(),
        Some("agent-0")
    );
    assert_eq!(snapshot::kimi::agent_of_wire(&p), None);
    assert_eq!(
        snapshot::kimi::agent_of_wire(Path::new("/s/agent-0/wire.jsonl")),
        None
    );
}

/// M8: `zam session snapshot --transcript <wire.jsonl>` без `--format` и `--session`: формат Kimi
/// — по первой строке (`metadata` с `protocol_version`), id сессии — каталог сессии в пути;
/// регистрация — агент `kimi-code`, снимок — `agent: kimi`.
#[test]
fn cli_snapshot_kimi_wire() {
    let c = Case::new("cli-kimi");
    let p = kimi_wire(&c, "session_cli", &[]);
    let t = p.to_string_lossy().into_owned();
    let (url, seen) = cli_stub(404);
    let o = cli(&c, &url, &["--transcript", &t, "--json"], &[]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["session"], "session_cli");
    let reqs = seen_of(&seen);
    let post = reqs
        .iter()
        .find(|(m, _, _)| m == "POST")
        .expect("POST /sessions");
    assert_eq!(post.2["agent"], "kimi-code");
    let put = reqs
        .iter()
        .find(|(m, _, _)| m == "PUT")
        .expect("PUT снимка");
    assert_eq!(put.1, "/api/v1/sessions/session_cli/snapshot");
    assert_eq!(put.2["agent"], "kimi");
    // корень — каталог с `.git` над каталогом теста: путь файла относительно него
    let files = put.2["data"]["files"].as_array().unwrap();
    assert!(
        files.len() == 1 && files[0].as_str().unwrap().ends_with("proj/hello.txt"),
        "{files:?}"
    );
    // неизвестный формат — подсказка с kimi
    let o = cli(&c, &url, &["--transcript", &t, "--format", "gemini"], &[]);
    assert_ne!(o.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("kimi"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

// ------------------------------------------- M8.8: журнал субагента (итог в снимке)

/// Ссылка записи памяти в ответах инструментов записи.
const REF: &str = "01M8T77K1GEW5V1KD0WC0XGFB0";

/// Параметры снимка в режиме субагента (тип — `Explore`, источник — `SubagentStop`).
fn sub_opts(c: &Case, agent: AgentKind, last: Option<&str>) -> TakeOpts {
    let mut o = c.opts(agent, &format!("{SESSION}:a7f3"));
    o.trigger = SnapTrigger::Stop;
    o.subagent = Some(snapshot::subagent::SubOpts {
        agent_id: Some("a7f3".into()),
        agent_type: Some("Explore".into()),
        last_message: last.map(str::to_string),
        ..Default::default()
    });
    o
}

/// Запись журнала субагента Claude Code (`subagents/agent-<id>.jsonl`): `isSidechain: true`,
/// `sessionId` родителя, `agentId` субагента.
fn claude_sub(c: &Case, kind: &str, content: serde_json::Value) -> String {
    let role = if kind == "user" { "user" } else { "assistant" };
    let mut v = serde_json::json!({
        "parentUuid": null,
        "isSidechain": true,
        "agentId": "a7f3",
        "type": kind,
        "message": {"role": role, "content": content},
        "uuid": "00000000-0000-4000-9000-0000000000f1",
        "timestamp": "2026-01-01T00:00:00.000Z",
        "cwd": c.root,
        "sessionId": SESSION,
        "version": "2.1.314",
    });
    let results = v["message"]["content"]
        .as_array()
        .is_some_and(|a| a.iter().any(|b| b["type"] == "tool_result"));
    if results {
        v["toolUseResult"] = serde_json::json!({});
    }
    v.to_string()
}

fn tool_use(id: &str, name: &str, input: serde_json::Value) -> serde_json::Value {
    serde_json::json!([{"type": "tool_use", "id": id, "name": name, "input": input}])
}

fn tool_result(id: &str, text: &str) -> serde_json::Value {
    serde_json::json!([{"type": "tool_result", "tool_use_id": id,
                        "content": [{"type": "text", "text": text}]}])
}

/// M8.8: журнал субагента Claude Code (`isSidechain: true`, `sessionId` родителя) — в режиме
/// субагента берётся целиком: задача — первый запрос, действия — вызовы инструментов
/// (`SubagentHandback` — не действие), прочитанные файлы — `Read` и `sed -n`, запись — ссылка из
/// ответа `memory_log`, итог — отчёт `SubagentHandback` (сильнее `last_assistant_message`), факты
/// итога. Обычный снимок тот же файл пропускает (записи субагента).
#[test]
fn claude_subagent_journal_result() {
    let c = Case::new("sub-claude");
    let a = c.root.join("src/a.rs").to_string_lossy().into_owned();
    let handback = format!("Итог: журнал читают src/a.rs:12 и src/b.rs; записал i:{REF}.");
    let lines = [
        claude_sub(&c, "user", "Найди, где читается журнал сессии".into()),
        claude_sub(
            &c,
            "assistant",
            serde_json::json!([{"type": "text", "text": "Начинаю."},
                               {"type": "tool_use", "id": "t1", "name": "Read",
                                "input": {"file_path": a}}]),
        ),
        claude_sub(&c, "user", tool_result("t1", "fn a() {}")),
        claude_sub(
            &c,
            "assistant",
            tool_use(
                "t2",
                "Bash",
                serde_json::json!({"command": "sed -n '1,40p' src/b.rs"}),
            ),
        ),
        claude_sub(&c, "user", tool_result("t2", "fn b() {}")),
        claude_sub(
            &c,
            "assistant",
            tool_use(
                "t3",
                "mcp__zeroaimemory__memory_log",
                serde_json::json!({"kind": "insight", "title": "x"}),
            ),
        ),
        claude_sub(
            &c,
            "user",
            tool_result(
                "t3",
                &format!("Записано i:{REF} insight/discovery «x» rev1"),
            ),
        ),
        claude_sub(
            &c,
            "assistant",
            tool_use(
                "t4",
                "SubagentHandback",
                serde_json::json!({"message": handback}),
            ),
        ),
        claude_sub(
            &c,
            "assistant",
            serde_json::json!([{"type": "text", "text": "Готово."}]),
        ),
    ];
    let p = c.journal(&[], &lines);
    let s = snapshot::take(&p, &sub_opts(&c, AgentKind::Claude, Some("Готово."))).expect("снимок");
    let sub = s.data.subagent.as_ref().expect("subagent");
    assert_eq!(sub.agent_type.as_deref(), Some("Explore"));
    assert_eq!(
        sub.task.as_deref(),
        Some("Найди, где читается журнал сессии")
    );
    assert_eq!(sub.actions, Some(3));
    assert_eq!(sub.files_read, ["src/a.rs", "src/b.rs"]);
    assert_eq!(sub.entries, [format!("i:{REF}")]);
    assert_eq!(sub.result.as_deref(), Some(handback.as_str()));
    assert!(
        sub.facts.contains(&"src/a.rs:12".to_string()),
        "{:?}",
        sub.facts
    );
    assert_eq!(s.data.commands.len(), 1, "{:?}", s.data.commands);
    // обычный снимок сессии: записи субагента (`isSidechain`) — мимо
    let s = c.take(AgentKind::Claude, SESSION, &p);
    assert!(s.data.subagent.is_none());
    assert!(s.data.prompts.is_empty() && s.data.commands.is_empty());
}

/// Запись журнала Codex `{timestamp, type, payload}`.
fn codex_rec(kind: &str, payload: serde_json::Value) -> String {
    serde_json::json!({"timestamp": "2026-01-01T00:00:00.000Z", "type": kind,
                       "payload": payload})
    .to_string()
}

/// Вызов инструмента Codex (`function_call`, аргументы — строкой JSON).
fn codex_call(id: &str, name: &str, args: serde_json::Value) -> String {
    codex_rec(
        "response_item",
        serde_json::json!({"type": "function_call", "name": name,
                           "arguments": args.to_string(), "call_id": id}),
    )
}

/// M8.8: журнал субагента Codex (свой `rollout-*.jsonl`): файлы — командой чтения оболочки,
/// запись — ответ MCP `mcp_tool_call_end` (ответ с ошибкой — не запись), итог — последний
/// `agent_message`.
#[test]
fn codex_subagent_journal_result() {
    let c = Case::new("sub-codex");
    let ok_text = format!("Записано i:{REF} insight/gotcha «a»");
    let err_text = format!("Записано i:{SESSION}");
    let last = format!("Модуль a исправен; записал i:{REF}.");
    let lines = [
        codex_rec(
            "session_meta",
            serde_json::json!({"id": "00000000-0000-4000-8000-0000000000c2",
                               "cwd": c.root, "originator": "codex_cli_rs"}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "user_message", "message": "Проверь модуль a"}),
        ),
        codex_call(
            "c1",
            "exec_command",
            serde_json::json!({"cmd": "cat src/a.rs"}),
        ),
        codex_rec(
            "response_item",
            serde_json::json!({"type": "function_call_output", "call_id": "c1",
                               "output": "Exit code: 0\nOutput:\nfn a() {}"}),
        ),
        codex_call(
            "c2",
            "mcp__zeroaimemory__memory_log",
            serde_json::json!({"kind": "insight"}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "mcp_tool_call_end", "call_id": "c2",
                               "result": {"Ok": {"content": [{"type": "text", "text": ok_text}],
                                                 "isError": false}}}),
        ),
        codex_call(
            "c3",
            "mcp__zeroaimemory__memory_log",
            serde_json::json!({"kind": "insight"}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "mcp_tool_call_end", "call_id": "c3",
                               "result": {"Err": err_text}}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "agent_message", "message": "Промежуточный ответ."}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "agent_message", "message": last}),
        ),
    ];
    let p = c.journal(&[], &lines);
    let s = snapshot::take(&p, &sub_opts(&c, AgentKind::Codex, None)).expect("снимок");
    let sub = s.data.subagent.as_ref().expect("subagent");
    assert_eq!(sub.task.as_deref(), Some("Проверь модуль a"));
    assert_eq!(sub.actions, Some(3));
    assert_eq!(sub.files_read, ["src/a.rs"]);
    assert_eq!(sub.entries, [format!("i:{REF}")]);
    assert_eq!(sub.result.as_deref(), Some(last.as_str()));
}

/// Codex 0.174: `CommandExecution` — те же действия субагента, что прежние вызовы оболочки:
/// чтение файла, результат записи `zam`, последний ответ модели.
#[test]
fn codex_subagent_item_command_result() {
    let c = Case::new("sub-codex-items");
    let item = |item: serde_json::Value| {
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "item_completed", "item": item}),
        )
    };
    let last = format!("Прочитал b и записал i:{REF}.");
    let lines = [
        codex_rec(
            "session_meta",
            serde_json::json!({"id": "00000000-0000-4000-8000-0000000000c3",
                               "cwd": c.root, "originator": "codex_cli_rs"}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "user_message", "message": "Проверь модуль b"}),
        ),
        item(
            serde_json::json!({"type": "CommandExecution", "id": "item-read",
            "command": ["bash", "-lc", "cat src/b.rs"],
            "aggregated_output": "fn b() {}", "exit_code": 0, "status": "completed"}),
        ),
        item(
            serde_json::json!({"type": "CommandExecution", "id": "item-zam",
            "command": ["bash", "-lc", "zam log insight --kind gotcha --title b"],
            "aggregated_output": format!("Записано i:{REF} insight/gotcha «b»"),
            "exit_code": 0, "status": "completed"}),
        ),
        codex_rec(
            "event_msg",
            serde_json::json!({"type": "agent_message", "message": last}),
        ),
    ];
    let p = c.journal(&[], &lines);
    let s = snapshot::take(&p, &sub_opts(&c, AgentKind::Codex, None)).expect("снимок");
    let sub = s.data.subagent.as_ref().expect("subagent");
    assert_eq!(sub.task.as_deref(), Some("Проверь модуль b"));
    assert_eq!(sub.actions, Some(2));
    assert_eq!(sub.files_read, ["src/b.rs"]);
    assert_eq!(sub.entries, [format!("i:{REF}")]);
    assert_eq!(sub.result.as_deref(), Some(last.as_str()));
}

/// Событие цикла субагента Kimi Code `agent-1`.
fn kimi_sub_ev(event: serde_json::Value) -> String {
    serde_json::json!({"type": "context.append_loop_event", "agentId": "agent-1",
                       "event": event, "time": 1_795_912_760_000u64})
    .to_string()
}

/// M8.8: журнал субагента Kimi Code — `agents/<id>/wire.jsonl` сессии родителя
/// ([`snapshot::kimi::find_agent_wire`]: по id; без id — свежий журнал агента, не `main`);
/// строки `agentId: main` — мимо; `Read` и `head` — прочитанные файлы; части ответа одного шага
/// (`content.part`, один `stepUuid`) — один итог.
#[test]
fn kimi_subagent_wire_result() {
    let c = Case::new("sub-kimi");
    let main = kimi_wire(&c, "session_s", &[]);
    let dir = main.parent().unwrap().parent().unwrap().join("agent-1");
    std::fs::create_dir_all(&dir).unwrap();
    let shown = c.root.join("src/c.rs").to_string_lossy().into_owned();
    let lines = [
        r#"{"type":"metadata","protocol_version":"1.5"}"#.to_string(),
        r#"{"type":"turn.prompt","agentId":"agent-1","input":[{"type":"text","text":"Найди конфиг"}],"origin":{"kind":"system_trigger"},"time":1795912760000}"#.to_string(),
        r#"{"type":"turn.prompt","agentId":"main","input":[{"type":"text","text":"чужой запрос"}],"origin":{"kind":"user"},"time":1795912760001}"#.to_string(),
        kimi_sub_ev(serde_json::json!({"type": "tool.call", "toolCallId": "k1", "name": "Read",
                                       "args": {"path": "src/c.rs"},
                                       "display": {"path": shown}})),
        kimi_sub_ev(serde_json::json!({"type": "tool.call", "toolCallId": "k2", "name": "Bash",
                                       "args": {"command": "head -n 5 src/d.rs"}})),
        kimi_sub_ev(serde_json::json!({"type": "tool.result", "toolCallId": "k2",
                                       "result": {"output": "x"}})),
        kimi_sub_ev(serde_json::json!({"type": "content.part", "stepUuid": "s3",
                                       "part": {"type": "text", "text": "Конфиг — src/c.rs:7"}})),
        kimi_sub_ev(serde_json::json!({"type": "content.part", "stepUuid": "s3",
                                       "part": {"type": "text", "text": "и src/d.rs."}})),
    ];
    let wire = dir.join("wire.jsonl");
    std::fs::write(&wire, lines.join("\n") + "\n").unwrap();
    let home = c.dir.join("kimi");
    assert_eq!(
        snapshot::kimi::find_agent_wire(&home, "session_s", Some("agent-1")),
        Some(wire.clone())
    );
    assert_eq!(
        snapshot::kimi::find_agent_wire(&home, "session_s", None),
        Some(wire.clone())
    );
    assert_eq!(
        snapshot::kimi::find_agent_wire(&home, "session_s", Some("../main")),
        None
    );
    let s = snapshot::take(&wire, &sub_opts(&c, AgentKind::Kimi, None)).expect("снимок");
    assert_eq!(s.data.prompts, ["Найди конфиг"]);
    let sub = s.data.subagent.as_ref().expect("subagent");
    assert_eq!(sub.task.as_deref(), Some("Найди конфиг"));
    assert_eq!(sub.actions, Some(2));
    assert_eq!(sub.files_read, ["src/c.rs", "src/d.rs"]);
    assert_eq!(
        sub.result.as_deref(),
        Some("Конфиг — src/c.rs:7\nи src/d.rs.")
    );
    assert_eq!(s.data.commands.len(), 1, "{:?}", s.data.commands);
}

/// M8.8.3: итог субагента до 8000 символов — в пределе снимка (16 КиБ) длинный итог на кириллице
/// сокращается на избыток (не вдвое), начало и конец на месте; прочитанные файлы остаются.
#[test]
fn subagent_long_result_fits_by_excess() {
    let data = SnapshotData {
        subagent: Some(zam_core::snapshot::SubagentData {
            title: Some("Разбор".into()),
            // кириллица без пробелов: 8000 символов — 16 000 байт, больше предела
            result: Some(format!("НАЧАЛО {} КОНЕЦ", "и".repeat(9000))),
            files_read: (0..30)
                .map(|i| format!("src/module_{i:02}/file_{i:02}.rs"))
                .collect(),
            ..Default::default()
        }),
        ..SnapshotData::default()
    };
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data,
    };
    let s = snapshot::mask_and_limit(snap, 16 * 1024);
    let json = serde_json::to_string(&s).unwrap();
    assert!(json.len() <= 16 * 1024, "{}", json.len());
    let sub = s.data.subagent.as_ref().unwrap();
    let r = sub.result.as_deref().unwrap();
    assert!(r.starts_with("НАЧАЛО") && r.ends_with("КОНЕЦ"), "{r}");
    // 8000 символов не влезают (кириллица — 2 байта), но итог — больше половины предела
    let n = r.chars().count();
    assert!((6000..8000).contains(&n), "{n}");
    assert_eq!(sub.files_read.len(), 30);
    assert_eq!(sub.title.as_deref(), Some("Разбор"));
}

/// M8.8: снимок субагента в пределе — поле `subagent` маскируется (секрет в итоге) и
/// сокращается (итог — на избыток, списки), снимок укладывается в предел.
#[test]
fn subagent_masked_and_limited() {
    let key = ["sk-", "ant-", "api03-", &"A".repeat(40)].concat();
    let data = SnapshotData {
        files: vec!["src/a.rs".into()],
        subagent: Some(zam_core::snapshot::SubagentData {
            result: Some(format!("ключ {key} и {}", "итог ".repeat(4000))),
            files_read: (0..200).map(|i| format!("src/f{i}.rs")).collect(),
            ..Default::default()
        }),
        ..SnapshotData::default()
    };
    let snap = Snapshot {
        trigger: SnapTrigger::Stop,
        agent: AgentKind::Claude,
        status: SnapStatus::Complete,
        skipped: 0,
        session_hint: None,
        scan_depth_capped: false,
        format_version: None,
        data,
    };
    let s = snapshot::mask_and_limit(snap, 4096);
    let json = serde_json::to_string(&s.data).unwrap();
    assert!(json.len() <= 4096, "{}", json.len());
    assert!(!json.contains(&key), "секрет в снимке");
    let sub = s.data.subagent.as_ref().unwrap();
    assert!(sub.result.as_deref().is_some_and(|r| !r.is_empty()));
    assert_eq!(s.data.files, ["src/a.rs"]);
}

/// Снимок сессии субагента в ответе сервера (M8.8, поле `data.subagent`).
const SUB_REPLY: &str = r#"{"session_id":"p1:a7","taken_at":"2026-12-02T10:00:00Z",
"trigger":"stop","agent":"claude","status":"complete","skipped":0,"bytes":512,
"data":{"files":["src/a.rs"],"commands":[{"cmd":"cargo test","failed":true}],
"subagent":{"agent_type":"Explore","task":"Найди чтение журнала\nвторая строка задачи",
"result":"Нашёл 2 места.\nsrc/a.rs:12\nsrc/b.rs:40","files_read":["src/a.rs","src/b.rs"],
"entries":["i:01M8T77K1GEW5V1KD0WC0XGFB0"],"facts":["src/a.rs:12","src/b.rs:40"],
"actions":14,"source":"subagent_stop"}}}"#;

/// M8.8: `zam sessions show <сессия субагента>` — итог субагента коротко (тип, действия,
/// источник, задача первой строкой, итог, прочитанные файлы, записи, факты); `zam read
/// s:<сессия>` — тот же текст (`GET /sessions/{id}/snapshot`, id в пути закодирован), `--json` —
/// ответ как есть; `--rev` к снимку — код 6; снимка нет — код 5.
#[test]
fn sessions_show_and_read_subagent_snapshot() {
    let c = Case::new("cli-sub-show");
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |_: &str, p: &str, _: usize, _: &serde_json::Value| {
            if p == "/api/v1/sessions/p1%3Aa7/snapshot" {
                (200, SUB_REPLY.to_string(), Duration::ZERO)
            } else {
                (
                    404,
                    r#"{"status":404,"detail":"нет снимка"}"#.to_string(),
                    Duration::ZERO,
                )
            }
        },
    ));
    let zam = |args: &[&str]| {
        let home = c.dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", "zam_x")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&c.root)
            .args(args)
            .output()
            .unwrap()
    };
    let o = zam(&["sessions", "show", "p1:a7"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let shown = String::from_utf8_lossy(&o.stdout).into_owned();
    let want = "снимок сессии p1:a7 · 2026-12-02 10:00:00 UTC · stop · complete · 512 байт\n\
                субагент Explore · действий 14 · subagent_stop\n\
                задача субагента: Найди чтение журнала\n\
                итог:\n  Нашёл 2 места.\n  src/a.rs:12\n  src/b.rs:40\n\
                прочитано (2): src/a.rs, src/b.rs\n\
                записи: i:01M8T77K1GEW5V1KD0WC0XGFB0\n\
                факты: src/a.rs:12; src/b.rs:40\n\
                файлы (1):\n  - src/a.rs\n\
                команды (1):\n  - [ошибка] cargo test\n";
    assert_eq!(shown, want);
    let o = zam(&["read", "s:p1:a7"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&o.stdout), shown);
    let o = zam(&["read", "s:p1:a7", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["data"]["subagent"]["actions"], 14);
    let o = zam(&["read", "s:p1:a7", "--rev", "2"]);
    assert_eq!(
        o.status.code(),
        Some(6),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let o = zam(&["read", "s:p1:none"]);
    assert_eq!(o.status.code(), Some(5));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("снимка сессии p1:none нет"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // сервер без цели `s:` у `/read` (стаб отвечает 404) — прежний путь через снимок
    assert!(
        seen_of(&seen)
            .iter()
            .all(|(m, p, _)| (m == "GET" && p.ends_with("/snapshot"))
                || (m == "POST" && p == "/api/v1/read")),
        "{:?}",
        seen_of(&seen)
    );
}

/// M8.8.1: `zam read s:<сессия>` у сервера с целью `s:` — текст `POST /read` (снимок и список
/// субагентов сессии, как у `memory_read`), `--json` — элемент ответа; снимок не запрашивается.
#[test]
fn read_session_via_read_endpoint() {
    let c = Case::new("cli-read-s");
    let item = serde_json::json!({
        "id": "s:p1",
        "kind": "session",
        "text": "Агент claude-code · начало …\n\nСубагенты с итогом: 1\n- s:p1:a7 Explore «Найди» → Нашёл 2 места.",
    });
    let reply = serde_json::json!({ "items": [item] }).to_string();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        move |_: &str, p: &str, _: usize, body: &serde_json::Value| {
            if p == "/api/v1/read" && body["items"][0]["id"] == "s:p1" {
                (200, reply.clone(), Duration::ZERO)
            } else {
                (404, r#"{"status":404}"#.to_string(), Duration::ZERO)
            }
        },
    ));
    let zam = |args: &[&str]| {
        let home = c.dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", "zam_x")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&c.root)
            .args(args)
            .output()
            .unwrap()
    };
    let o = zam(&["read", "s:p1"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("- s:p1:a7 Explore"), "{out}");
    assert!(out.ends_with('\n'), "{out}");
    let o = zam(&["read", "s:p1", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["kind"], "session");
    assert!(
        seen_of(&seen)
            .iter()
            .all(|(m, p, _)| m == "POST" && p == "/api/v1/read"),
        "{:?}",
        seen_of(&seen)
    );
}
