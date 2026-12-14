//! `zam hook pre-tool` (`PreToolUse`, matcher у Kimi Code — `Write|Edit|Bash|Read|Grep|Glob|
//! Agent|Task`; ≤ 5 мс сопоставление, ≤ 50 мс процесс; §10.3) — **только локально, без сети**.
//! После непустого пакета восстановления Kimi повторный общий обзор `Read`/`Grep`/`Glob`
//! блокируется до первого `Write`/`Edit`/`Bash`; новый запрос человека снимает эту защиту:
//!
//! - `file_glob` — по `tool_input.file_path` (у NotebookEdit — `notebook_path`) относительно
//!   корня (`/` как разделитель, `.` и `..` нормализуются; вне корня — не сопоставляется); на
//!   Windows без учёта регистра; сопоставление — общий с пакетом `brief` сервера модуль
//!   [`zam_search::triggers`] (M7.5 §8.9 п. 2); `command_regex` — по `tool_input.command`;
//! - триггер с `tools` — только для этих инструментов (без учёта регистра);
//! - Codex правит файлы инструментом `apply_patch` (`tool_input.command` — текст патча): пути для
//!   `file_glob` — из заголовков `*** Add File:`, `*** Update File:`, `*** Delete File:` (и
//!   `*** Move to:`), `command_regex` к патчу не применяется (fix round 1, I-3; ⚠️ формат
//!   входа на живом Codex не проверен);
//! - знание о файле (M4.5 §6.3, ключ `file_context`) у правки — первыми строками, до
//!   триггеров `file_glob`: те же строки, что у `post-tool` на `Read`, раз за сессию на файл;
//! - подсказка к записи по триггеру — раз за эпоху сессии (`shown-<сессия>.json`) и снова, если
//!   с её прошлого показа прошло не меньше [`REPEAT_AFTER`] вызовов `pre-tool` (M8.7 §4.3: опасная
//!   команда в той же эпохе раньше проходила без предупреждения; счётчик вызовов —
//!   `Shown::pre_calls`, номер показа записи — `Shown::pre_at`); знание о файле — раз за эпоху на
//!   файл, как раньше; правка
//!   Write/Edit/MultiEdit/NotebookEdit/`apply_patch` — маркер `edits-<сессия>` для `checkpoint`
//!   (R1). Маркер пишется и при выключенном `pre_tool`, если включён `checkpoint`
//!   **[решение исполнителя]**.
//!
//! Подсказка: `ZeroAIMemory: для <маска>: <title> [<вид>, <certainty>] — i:<id>`, для команды —
//! без «для …». Показ `pre_tool` в `usage` сервера не пишется: сети здесь нет.
//!
//! M4.5 §9.4: запуск субагента (инструмент `Agent`/`Task`, matcher `Agent|Task` регистрирует
//! `zam init`; M8.8 — и `spawn_agent` Codex) — запись `{at, agent_type, task}` в очередь
//! `spawn-<сессия>.json`; её берёт `subagent-start` (или `subagent-stop`, если старта не было).
//! Пишется по ключу `subagent_start` или `subagent_handoff`, независимо от `pre_tool`.
//!
//! M8.8: хук внутри субагента (во входе `agent_id`, Claude Code) — показы (`shown-*`) и учёт
//! вывода в сессии субагента ([`super::journal_session`]): его контекст отдельный от родителя;
//! маркер правок и очередь запусков — у родителя.
//!
//! M8.10 §4.1: у Kimi Code строка знания о файле — запись `file` очереди отложенного вывода
//! (предмет — нормализованный путь), подсказка триггера — запись `trigger` (предмет — id
//! триггера): новая запись того же предмета заменяет прежнюю ([`super::deferred`]). Повтор
//! подсказки через [`REPEAT_AFTER`] вызовов (M8.7 §4.3) очередь не гасит фильтром выданных
//! ссылок: ссылка повтора забывается ([`super::deferred::forget_ids`]) **[решение контроллера
//! M8.10, i:01M94WDZ94EAWARGXMTZ8XDQD6]**.

use regex::RegexBuilder;
// пути из входа инструментов агента — общие с адаптерами снимка сессии (§8а)
pub use zam_core::toolpath::{glob_path, patch_files};
use zam_search::triggers::glob_matches;

use super::cache::{self, Trigger};
use super::deferred::{self, Class, Tag};
use super::input::Input;
use super::output::Output;
use super::{Env, Flag, Kind, Settings};

/// Предел размера скомпилированного regex — как у проверки триггеров на сервере.
const REGEX_SIZE_LIMIT: usize = 1 << 20;
/// Вызовов `pre-tool` с прошлого показа подсказки к записи, после которых она показывается
/// снова (M8.7 §4.3).
pub const REPEAT_AFTER: u64 = 30;
/// Предел команды для сопоставления, байт.
const COMMAND_SCAN_MAX: usize = 64 * 1024;

/// Инструменты правки файлов (факт правок для `checkpoint`).
pub fn is_edit_tool(name: &str) -> bool {
    matches!(
        name,
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "apply_patch"
    )
}

/// Инструмент запуска субагента: `Agent` (Claude Code, Kimi Code; прежнее имя у Claude — `Task`),
/// `spawn_agent` (Codex, M8.8).
pub fn is_spawn_tool(name: &str) -> bool {
    matches!(name, "Agent" | "Task" | "spawn_agent")
}

/// Тип субагента, если `subagent_type` не задан (так делает сам Claude Code).
pub const DEFAULT_AGENT_TYPE: &str = "general-purpose";

/// Запуск субагента — в очередь `spawn-<сессия>.json` (§9.4): тип (`subagent_type`; у Codex —
/// `agent_type`/`role`), первые 2000 символов задачи (`prompt`; у Codex — `message`/`task`) и её
/// заголовок (`description` — Claude Code, Kimi Code; первая строка, до
/// [`zam_core::snapshot::limits::TITLE_CHARS`] символов; M8.8.3: задача часто начинается
/// общими правилами, а не сутью — замер M8.8 §8).
/// Ключи `subagent_start` и `subagent_handoff` оба выключены или нет сессии — ничего.
fn queue_spawn(env: &Env, inp: &Input, s: &Settings, session: Option<&str>) {
    let Some(id) = session else { return };
    if !s.on(Kind::SubagentStart) && !s.on(Kind::SubagentStop) {
        return;
    }
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| inp.tool_input(k).map(str::trim).filter(|t| !t.is_empty()))
    };
    let agent_type = first(&["subagent_type", "agent_type", "role"]).unwrap_or(DEFAULT_AGENT_TYPE);
    let task: String = first(&["prompt", "message", "task"])
        .unwrap_or_default()
        .chars()
        .take(super::input::PROMPT_SALVAGE_CHARS)
        .collect();
    let title = spawn_title(inp);
    cache::push_spawn(
        env,
        id,
        cache::Spawn {
            at: super::journal::Timestamp::now(),
            agent_type: agent_type.chars().take(128).collect(),
            task,
            title,
        },
    );
}

/// Заголовок задачи субагента из входа инструмента делегирования: `description` (Claude Code
/// `Agent`/`Task`, Kimi Code `Agent`) — первая непустая строка без управляющих символов, до
/// [`zam_core::snapshot::limits::TITLE_CHARS`] символов; нет — `None`.
pub fn spawn_title(inp: &Input) -> Option<String> {
    let t = inp.tool_input("description")?;
    let line: String = t
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .chars()
        .filter(|c| !c.is_control())
        .take(zam_core::snapshot::limits::TITLE_CHARS)
        .collect();
    let line = line.trim().to_string();
    (!line.is_empty()).then_some(line)
}

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    let tool = inp.str("tool_name").unwrap_or_default();
    let hints_on = s.on(Kind::PreTool);
    let parent = inp.session_id.as_deref();
    if deferred::recovery_pending(env, parent) {
        match tool {
            "Read" | "Grep" | "Glob" => {
                return Output::Block {
                    reason: "Пакет восстановления уже выдан. Выполните его конкретный next_step через Write, Edit или Bash либо назовите препятствие; повторный общий обзор запрещён.".into(),
                };
            }
            "Write" | "Edit" | "Bash" => {
                if let Some(id) = parent {
                    deferred::clear_recovery(env, id);
                }
            }
            _ => {}
        }
    }
    if is_spawn_tool(tool) {
        queue_spawn(env, inp, s, parent);
    }
    if is_edit_tool(tool)
        && s.on(Kind::Checkpoint)
        && let Some(id) = parent
    {
        cache::mark_edits(env, id);
    }
    // хук внутри субагента (M8.8): показы и учёт — в его сессии
    let jsession = super::journal_session(inp);
    let session = jsession.as_deref();
    if !hints_on {
        return Output::Empty;
    }
    let command = command_of(inp);
    let (files, command) = if tool == "apply_patch" {
        (patch_files(command.as_deref().unwrap_or_default()), None)
    } else {
        let f = inp
            .tool_input("file_path")
            .or_else(|| inp.tool_input("notebook_path"));
        (f.map(str::to_string).into_iter().collect(), command)
    };
    let mut shown = session.map(|id| cache::read_shown(env, id));
    // счётчик вызовов сессии — повтор подсказок через [`REPEAT_AFTER`] вызовов (M8.7 §4.3)
    if let Some(sh) = shown.as_mut() {
        sh.pre_calls += 1;
    }
    let mut dirty = shown.is_some();
    let mut lines: Vec<String> = Vec::new();
    // Kimi Code (M8.10 §4.1): строки знания о файле и триггеров — записи очереди своего класса и
    // предмета
    let defer = env.defers(env.kind);
    let hold = |class: Class, subject: &str, line: &str| {
        if defer {
            deferred::hold_tag(Tag {
                class,
                subject: Some(subject.to_string()),
                text: line.to_string(),
                ack: None,
            });
        }
    };
    // знание о файле (M4.5 §6.3) — перед триггерами `file_glob`, в общем пределе текста
    if is_edit_tool(tool) && s.flag_on(Flag::FileContext) {
        let rels: Vec<String> = files
            .iter()
            .filter_map(|f| crate::cmd::refs::ref_path(f, &env.cwd, &env.root).ok())
            .collect();
        let before = shown.as_ref().map_or(0, |sh| sh.shown.len());
        for (path, line) in super::post_tool::file_context(env, shown.as_mut(), &rels) {
            hold(Class::File, &path, &line);
            lines.push(line);
        }
        dirty |= shown.as_ref().map_or(0, |sh| sh.shown.len()) != before;
    }
    let server = env.server_url();
    if let Some(c) = cache::usable_triggers(env, server.as_deref()) {
        let found = matches(&c.triggers, tool, &files, command.as_deref(), env);
        let mut taken: Vec<&str> = Vec::new();
        // повторы M8.7 §4.3: их ссылки очередь Kimi забывает — строка выдаётся снова
        let mut again: Vec<String> = Vec::new();
        for (t, lead) in found {
            if taken.contains(&t.entry_id.as_str()) {
                continue;
            }
            taken.push(&t.entry_id);
            if let Some(sh) = shown.as_mut() {
                let repeat = sh.shown.contains(&t.entry_id);
                if !due(sh, &t.entry_id) {
                    continue;
                }
                if repeat {
                    again.push(format!("i:{}", t.entry_id));
                }
            }
            let line = t.hint(&lead);
            hold(Class::Trigger, &t.id, &line);
            lines.push(line);
        }
        // [решение контроллера M8.10, i:01M94WDZ94EAWARGXMTZ8XDQD6]: фильтр выданных ссылок
        // очереди (§4.1) не гасит осознанный повтор
        if defer && let Some(id) = session {
            deferred::forget_ids(env, id, &again);
        }
    }
    if dirty && let (Some(id), Some(sh)) = (session, shown.as_ref()) {
        cache::write_shown(env, id, sh);
    }
    let text = lines.join("\n");
    // выданное без сети — в очередь учёта, уйдёт со следующим сетевым хуком (M4.5 §9.5)
    if let Some(id) = session {
        cache::note_tokens(env, id, cache::TOKENS_PRE_TOOL, &text);
    }
    Output::context(&inp.event, &text)
}

/// Подсказку к записи `id` пора показать (M8.7 §4.3): в эпохе сессии её не было или с прошлого
/// показа прошло не меньше [`REPEAT_AFTER`] вызовов `pre-tool`; показ отмечается (`shown`,
/// номер вызова — `pre_at`).
pub fn due(sh: &mut cache::Shown, id: &str) -> bool {
    let now = sh.pre_calls;
    if sh.shown.iter().any(|x| x == id) {
        let last = sh.pre_at.get(id).copied().unwrap_or(0);
        if now.saturating_sub(last) < REPEAT_AFTER {
            return false;
        }
    } else {
        sh.shown.push(id.to_string());
    }
    sh.pre_at.insert(id.to_string(), now);
    true
}

/// `tool_input.command`: строка или массив аргументов (через пробел).
fn command_of(inp: &Input) -> Option<String> {
    let v = inp.v.get("tool_input")?.get("command")?;
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let parts: Vec<&str> = v.as_array()?.iter().filter_map(|x| x.as_str()).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Совпавшие триггеры и начало строки подсказки (`для <маска>: ` у `file_glob`).
fn matches<'a>(
    triggers: &'a [Trigger],
    tool: &str,
    files: &[String],
    command: Option<&str>,
    env: &Env,
) -> Vec<(&'a Trigger, String)> {
    let tool = (!tool.is_empty()).then_some(tool);
    let rels: Vec<String> = files
        .iter()
        .filter_map(|f| glob_path(f, &env.cwd, &env.root))
        .collect();
    let command = command.map(|c| super::head_bytes(c, COMMAND_SCAN_MAX));
    let mut out = Vec::new();
    for t in triggers.iter().filter(|t| t.for_tool(tool)) {
        match (t.kind.as_str(), command) {
            ("file_glob", _) if !rels.is_empty() => {
                match glob_matches(&t.pattern, &rels, cfg!(windows)) {
                    Ok(true) => out.push((t, format!("для {}: ", t.pattern))),
                    Ok(false) => {}
                    Err(_) => env.log(&format!("триггер {}: неверная маска", t.id)),
                }
            }
            ("command_regex", Some(cmd)) => {
                let r = RegexBuilder::new(&t.pattern)
                    .size_limit(REGEX_SIZE_LIMIT)
                    .dfa_size_limit(REGEX_SIZE_LIMIT)
                    .build();
                match r {
                    Ok(r) if r.is_match(cmd) => out.push((t, String::new())),
                    Ok(_) => {}
                    Err(_) => env.log(&format!("триггер {}: неверный regex", t.id)),
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Сопоставление `file_glob` до перехода на `zam_search::triggers` (M7.4): эталон поведения.
    fn old_glob(pattern: &str, rels: &[String]) -> Option<bool> {
        let m = globset::GlobBuilder::new(pattern)
            .case_insensitive(cfg!(windows))
            .build()
            .ok()?
            .compile_matcher();
        Some(rels.iter().any(|p| m.is_match(p)))
    }

    fn trig(id: &str, kind: &str, pattern: &str, tools: Option<&[&str]>) -> Trigger {
        Trigger {
            id: id.into(),
            entry_id: format!("E{id}"),
            kind: kind.into(),
            pattern: pattern.into(),
            tools: tools.map(|t| t.iter().map(|s| s.to_string()).collect()),
            ..Trigger::default()
        }
    }

    /// M8.7 §4.3: подсказка к записи — при первом совпадении и снова через 30 вызовов `pre-tool`
    /// с прошлого показа; запись, показанная до M8.7 (без номера), — как показанная на вызове 0.
    #[test]
    fn hint_repeats_after_30_calls() {
        let mut sh = cache::Shown::default();
        let call = |sh: &mut cache::Shown| sh.pre_calls += 1;
        call(&mut sh);
        assert!(due(&mut sh, "E1"), "первый показ");
        for _ in 0..29 {
            call(&mut sh);
            assert!(!due(&mut sh, "E1"));
        }
        call(&mut sh);
        assert_eq!(sh.pre_calls, 31);
        assert!(due(&mut sh, "E1"), "30 вызовов спустя — снова");
        assert!(!due(&mut sh, "E1"));
        assert_eq!(sh.pre_at["E1"], 31);
        assert_eq!(sh.shown, ["E1"]);
        // показ до M8.7: в `shown` без номера
        let mut old = cache::Shown {
            shown: vec!["E2".into()],
            pre_calls: 29,
            ..cache::Shown::default()
        };
        assert!(!due(&mut old, "E2"));
        old.pre_calls = 30;
        assert!(due(&mut old, "E2"));
        // формат файла: новые поля — только когда есть
        let v = serde_json::to_value(cache::Shown::default()).unwrap();
        assert_eq!(v, serde_json::json!({"shown": [], "reminded": false}));
        let back: cache::Shown =
            serde_json::from_value(serde_json::json!({"shown": ["x"], "reminded": true})).unwrap();
        assert_eq!(back.pre_calls, 0);
    }

    /// M7.5 §8.9 п. 2: `pre_tool::matches` на общем модуле даёт то же, что прежнее сопоставление —
    /// маски с `**`, `{a,b}`, классами, регистром ОС, путями вне корня и с `..`, неверная маска
    /// (пропуск и строка журнала), `tools`, `command_regex` рядом.
    #[test]
    fn triggers_match_same_as_pre_tool() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("t-m75-pre-tool");
        let env = Env {
            kind: Kind::PreTool,
            agent: super::super::Agent::Claude,
            started: std::time::Instant::now(),
            cwd: root.join("src"),
            root: root.clone(),
            solution: None,
            home: PathBuf::from("."),
            budget: Kind::PreTool.default_budget_ms(),
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            compact_prompt: None,
            start_hooks: None,
            inject: false,
            proxy_note: None,
        };
        let patterns = [
            "**/*.sh",
            "scripts/{a,b}/*.ps1",
            "src/*.rs",
            "*.rs",
            "**/Demo[A-Z]*.cs",
            "SRC/**",
            "a[b",
            "**",
        ];
        let files: [&[&str]; 7] = [
            &["deploy.sh"],
            &["../scripts/a/x.ps1"],
            &["lib.rs", "../README.md"],
            &["../Services/DemoStrategy.cs"],
            &["../../outside/x.sh"],
            &[],
            &["mod/../main.rs", "../src/x/y.sh"],
        ];
        let triggers: Vec<Trigger> = patterns
            .iter()
            .enumerate()
            .map(|(i, p)| trig(&i.to_string(), "file_glob", p, None))
            .chain([
                trig("t", "file_glob", "**/*.sh", Some(&["Bash"])),
                trig("c", "command_regex", "^git push", None),
            ])
            .collect();
        for fs in files {
            let fs: Vec<String> = fs.iter().map(|f| f.to_string()).collect();
            let rels: Vec<String> = fs
                .iter()
                .filter_map(|f| glob_path(f, &env.cwd, &env.root))
                .collect();
            for tool in ["Write", "Bash"] {
                let got: Vec<&str> = matches(&triggers, tool, &fs, Some("git push"), &env)
                    .into_iter()
                    .map(|(t, _)| t.id.as_str())
                    .collect();
                let mut want: Vec<&str> = Vec::new();
                for t in &triggers {
                    let applies = t.for_tool(Some(tool));
                    let hit = match t.kind.as_str() {
                        "file_glob" => {
                            !rels.is_empty() && old_glob(&t.pattern, &rels) == Some(true)
                        }
                        _ => true,
                    };
                    if applies && hit {
                        want.push(&t.id);
                    }
                }
                assert_eq!(got, want, "{fs:?} {tool}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
