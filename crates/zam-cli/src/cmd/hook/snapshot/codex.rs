//! Адаптер журнала Codex (`~/.codex/sessions/…/rollout-*.jsonl`), §8а. Формат —
//! `RolloutLine {timestamp, type, payload}`; прежний вид строк — по документации и исходникам
//! Codex (фикстура `codex-doc-session.jsonl`), вид Codex 0.174 сверено с журналом Codex 0.174.0
//! 2026-12-07 (M8.10 §17.7 п. 2; фикстура `codex-0.174.0-session.jsonl` — структура, содержимое
//! выдуманное):
//! - конспект — `type: "compacted"`, текст в `payload.message`; `response_item` с
//!   `payload.type: "compaction"` несёт `encrypted_content` — не берётся. При удалённом сжатии
//!   (поставщик OpenAI) `message` пустой, сводка зашифрована (`replacement_history`) — конспекта
//!   нет; при локальном — берётся `compacted.message`;
//! - запрос человека — `type: "event_msg"` с `payload.type: "user_message"` (`payload.message`);
//!   Codex 0.174 — `event_msg` `item_completed` с `payload.item.type: "UserMessage"` (текст частей
//!   `content[]` вида `text`). `response_item` с `role: "user"` не берутся: в них
//!   `<environment_context>` и `<user_instructions>` (правила проекта не копируются, §2). Части
//!   запроса — вставки Codex целиком снимает [`user_text`] по правилу самого Codex
//!   ([`is_insert`]; общий с посредником памяти, M9.1);
//! - команда — `response_item` `function_call` с именем `shell`/`shell_command`/`exec_command`
//!   (`arguments` — JSON-строка: `command` строкой или массивом, `cmd`) или `local_shell_call`
//!   (`action.command`); исход — `function_call_output` с тем же `call_id` (`metadata.exit_code`
//!   или «Exit code: N»). Codex 0.174 — `item_completed` `CommandExecution`: `command` —
//!   `[оболочка, ключ, команда]`, исход — `exit_code` (без него — `status: "failed"`); вызовы
//!   `custom_tool_call` `exec` («режим кода») — сценарии, а не команды: их команды приходят теми
//!   же `CommandExecution`. `CommandExecution` с `id` уже учтённого вызова оболочки (журнал с
//!   обоими видами) только дополняет его исход;
//! - файлы — пути патча `apply_patch` (`custom_tool_call.input`, `function_call.arguments.input`
//!   или команда `apply_patch …`), относительно `cwd` сессии; Codex 0.174 — ключи объекта
//!   `item_completed` `FileChange.changes` (пути; `add`, `update`, `delete`) и `move_path`, как
//!   заголовки патча `Add`/`Update`/`Delete File` и `Move to`;
//! - запрос, пришедший обоими видами подряд (`user_message` и `UserMessage` с тем же текстом), —
//!   один; повтор файла снимает [`super::mask_and_limit`];
//! - сессия — `session_meta.payload.id`; файл Codex — одна сессия, фильтра по сессии нет.
//!   `session_meta` — первая строка файла: вне окна хвоста её читает `read_head` (мод. снимка);
//! - каталог путей патча — `cwd` последнего `turn_context` в окне, иначе `session_meta.payload.cwd`,
//!   иначе корень решения.
//!
//! Сверка с живым журналом (M8.10 §17.7 п. 2) — тест `tests::live_journal` с `#[ignore]`: путь
//! `rollout-*.jsonl` — в `ZAM_LIVE_CODEX_JOURNAL`, печатает виды строк и числа журнала, адаптера
//! и снимка хука.
//!
//! Режим субагента (M8.8, журнал субагента — свой файл `rollout-*.jsonl`, путь из
//! `agent_transcript_path` входа `SubagentStop`): сборщик итога ([`Collector`]) — каждый
//! `function_call`/`custom_tool_call`/`local_shell_call` — действие; файлы Codex читает командами
//! оболочки (`cat`, `sed -n`, `nl`…) или `read_file` (`path`/`file_path`); ответ инструмента
//! записи в память — `function_call_output` (`output` строкой или JSON) или `mcp_tool_call_end`
//! (`result`); последний ответ модели — `event_msg` `agent_message` и `response_item` `message`
//! с `role: assistant` (`output_text`).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use zam_core::snapshot::{SnapCommand, SnapshotData};
use zam_core::toolpath::{glob_path, patch_files};

use super::TranscriptAdapter;
use super::subagent::{Collector, SubOpts, value_text};

/// Признаки строк, которые стоит разбирать: §8а и вызовы инструментов Codex (`"function_call`
/// без закрывающей кавычки покрывает и `function_call_output`), `item_completed` Codex 0.174.
pub const PREFILTER: [&str; 8] = [
    "\"compacted\"",
    "\"user_message\"",
    "\"session_meta\"",
    "\"turn_context\"",
    "\"function_call",
    "\"custom_tool_call",
    "\"local_shell_call",
    "\"item_completed\"",
];

/// Режим субагента: и ответы модели, и ответы инструментов MCP.
pub const PREFILTER_SUB: [&str; 11] = [
    "\"compacted\"",
    "\"user_message\"",
    "\"session_meta\"",
    "\"turn_context\"",
    "\"function_call",
    "\"custom_tool_call",
    "\"local_shell_call",
    "\"item_completed\"",
    "\"agent_message\"",
    "\"output_text\"",
    "\"mcp_tool_call_end\"",
];

/// Вставки Codex в сообщения пользователя: начало и конец части целиком **[решение контроллера
/// M9.1]**. Правило и перечень — Codex 0.174.0, `codex-rs/thread-store/src/local/
/// rollout_migration/rollback.rs`, `is_known_contextual_user_text` (сохраняемые формы:
/// правила `AGENTS.md`, окружение, навык, команда `!` пользователя, прерванный ход, итог
/// субагента, подсказки плагинов, цель); плюс прежняя форма правил `<user_instructions>`
/// (Codex до правил `AGENTS.md`, снимок M6).
const INSERT_PAIRS: [(&str, &str); 9] = [
    ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
    ("<environment_context>", "</environment_context>"),
    ("<skill>", "</skill>"),
    ("<user_shell_command>", "</user_shell_command>"),
    ("<turn_aborted>", "</turn_aborted>"),
    ("<subagent_notification>", "</subagent_notification>"),
    ("<recommended_plugins>", "</recommended_plugins>"),
    ("<goal_context>", "</goal_context>"),
    ("<user_instructions>", "</user_instructions>"),
];

/// Предупреждения Codex с ролью `user` (тот же источник): по началу части.
const WARN_HEADS: [&str; 2] = [
    "Warning: The maximum number of unified exec processes you can keep open is",
    "Warning: Your account was flagged for potentially high-risk cyber activity",
];

/// Предупреждение об `apply_patch` через `exec_command` (тот же источник): начало и конец части.
const WARN_APPLY_PATCH: (&str, &str) = (
    "Warning: apply_patch was requested via ",
    "Use the apply_patch tool instead of exec_command.",
);

/// Начало сводки сжатия Codex (`SUMMARY_PREFIX`, `codex-rs/prompts/src/compact.rs`; так же
/// узнаёт её `core/tests/common/context_snapshot/normalize.rs`): часть, начинающаяся с него, —
/// сводка.
const SUMMARY_HEAD: &str = "Another language model started to solve this problem";

/// Продолжение от хука Codex (`codex-rs/protocol/src/items.rs`, `parse_hook_prompt_fragment`):
/// `<hook_prompt hook_run_id="…">…</hook_prompt>` с непустым `hook_run_id`.
fn is_hook_prompt(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("<hook_prompt") else {
        return false;
    };
    let Some((attrs, _)) = rest.split_once('>') else {
        return false;
    };
    attrs.starts_with(char::is_whitespace)
        && t.ends_with("</hook_prompt>")
        && attrs
            .split_once("hook_run_id=")
            .and_then(|(_, v)| v.trim_start().strip_prefix(['"', '\'']))
            .is_some_and(|v| {
                v.split(['"', '\''])
                    .next()
                    .is_some_and(|id| !id.trim().is_empty())
            })
}

/// Часть `text` сообщения пользователя Codex — вставка Codex целиком (модуль; единый источник для
/// снимка сессии и посредника памяти `cmd::proxy::history`, M9.1): после снятия пробелов по
/// краям начинается открывающей меткой и кончается закрывающей ([`INSERT_PAIRS`],
/// `<external_<ключ>>…</external_<ключ>>`, `<codex_internal_context…>`, продолжение от хука),
/// предупреждение Codex ([`WARN_HEADS`], [`WARN_APPLY_PATCH`]) или сводка сжатия
/// ([`SUMMARY_HEAD`]). Упоминание метки внутри текста человека — не вставка.
pub fn is_insert(text: &str) -> bool {
    let t = text.trim();
    is_hook_prompt(t)
        || INSERT_PAIRS
            .iter()
            .any(|(start, end)| t.starts_with(start) && t.ends_with(end))
        || (t.starts_with("<external_")
            && t.split_once('>')
                .and_then(|(start, _)| start.strip_prefix("<external_"))
                .is_some_and(|key| t.ends_with(&format!("</external_{key}>"))))
        || (t.starts_with("<codex_internal_context") && t.ends_with("</codex_internal_context>"))
        || WARN_HEADS.iter().any(|h| t.starts_with(h))
        || (t.starts_with(WARN_APPLY_PATCH.0) && t.ends_with(WARN_APPLY_PATCH.1))
        || t.starts_with(SUMMARY_HEAD)
}

/// Текст сообщения пользователя Codex из частей `parts` (строка сообщения — одна часть): части-
/// вставки ([`is_insert`]) сняты целиком, остальные — через перевод строки, пробелы по краям
/// сняты. Только вставки — пусто.
pub fn user_text<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    parts
        .into_iter()
        .filter(|p| !is_insert(p))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Инструменты оболочки Codex.
const SHELL_TOOLS: [&str; 4] = ["shell", "shell_command", "exec_command", "container.exec"];

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<Value>,
    cwd: Option<Value>,
    message: Option<Value>,
    name: Option<String>,
    arguments: Option<Value>,
    input: Option<Value>,
    action: Option<Value>,
    call_id: Option<String>,
    output: Option<Value>,
    role: Option<String>,
    content: Option<Value>,
    result: Option<Value>,
    /// `item_completed` Codex 0.174: `UserMessage`, `CommandExecution`, `FileChange` и прочие.
    item: Option<Value>,
}

/// Откуда взят запрос: прежний `user_message` или `UserMessage` Codex 0.174.
#[derive(Clone, Copy, PartialEq)]
enum PromptFrom {
    Event,
    Item,
}

/// Адаптер журнала Codex.
pub struct CodexAdapter {
    root: PathBuf,
    cwd: Option<PathBuf>,
    hint: Option<String>,
    skipped: u32,
    data: SnapshotData,
    pending: HashMap<String, usize>,
    /// `call_id` вызова оболочки прежнего вида → номер команды: `CommandExecution` с тем же `id`
    /// не добавляет команду второй раз.
    shell_ids: HashMap<String, usize>,
    /// Последний запрос и его вид: тот же текст другим видом подряд — не второй запрос.
    last_prompt: Option<(PromptFrom, String)>,
    /// Сборщик итога (режим субагента).
    sub: Option<Collector>,
}

impl CodexAdapter {
    pub fn new(root: &Path) -> Self {
        CodexAdapter {
            root: root.to_path_buf(),
            cwd: None,
            hint: None,
            skipped: 0,
            data: SnapshotData::default(),
            pending: HashMap::new(),
            shell_ids: HashMap::new(),
            last_prompt: None,
            sub: None,
        }
    }

    /// Режим субагента (см. модуль); `None` — обычный снимок.
    pub fn subagent(mut self, o: Option<&SubOpts>) -> Self {
        self.sub = o.map(|o| Collector::new(&self.root, o));
        self
    }

    /// Вызов инструмента для сборщика итога: действие, команда оболочки, чтение файла.
    fn sub_call(&mut self, call_id: Option<&str>, name: &str, args: &Value, cmd: Option<&str>) {
        let cwd = self.cwd.clone().unwrap_or_else(|| self.root.clone());
        let Some(c) = self.sub.as_mut() else { return };
        c.call(call_id, name);
        if let Some(cmd) = cmd {
            c.command(call_id, cmd, &cwd);
        }
        if super::subagent::is_read_tool(name)
            && let Some(p) = args
                .get("path")
                .or_else(|| args.get("file_path"))
                .and_then(Value::as_str)
        {
            c.read(p, &cwd);
        }
    }

    fn files(&mut self, patch: &str) {
        self.paths(patch_files(patch));
    }

    /// Пути изменённых файлов (как в патче — абсолютные или от `cwd` сессии) → относительно корня;
    /// вне корня — не берутся.
    fn paths(&mut self, paths: Vec<String>) {
        let cwd = self.cwd.clone().unwrap_or_else(|| self.root.clone());
        for p in paths {
            if let Some(rel) = glob_path(&p, &cwd, &self.root) {
                self.data.files.push(rel);
            }
        }
    }

    fn command(&mut self, cmd: String, call_id: Option<String>) {
        if cmd.trim_start().starts_with("apply_patch") {
            self.files(&cmd);
            return;
        }
        if let Some(id) = call_id {
            self.pending.insert(id.clone(), self.data.commands.len());
            self.shell_ids.insert(id, self.data.commands.len());
        }
        self.data.commands.push(SnapCommand { cmd, failed: None });
    }

    /// Запрос человека из частей `parts` без частей-вставок Codex ([`user_text`]); тот же текст
    /// сразу после запроса другого вида — повтор, не берётся.
    fn prompt(&mut self, parts: &[&str], from: PromptFrom) {
        let m = user_text(parts.iter().copied());
        if m.is_empty() {
            return;
        }
        if let Some((prev, last)) = &self.last_prompt
            && *prev != from
            && *last == m
        {
            self.last_prompt = None;
            return;
        }
        self.last_prompt = Some((from, m.clone()));
        self.data.prompts.push(m);
    }

    /// `event_msg` `item_completed` (Codex 0.174): запрос, команда с исходом, изменённые файлы.
    fn item(&mut self, item: &Value) {
        match item.get("type").and_then(Value::as_str) {
            Some("UserMessage") => {
                let text: Vec<&str> = item
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|x| x.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|x| x.get("text").and_then(Value::as_str))
                    .collect();
                self.prompt(&text, PromptFrom::Item);
            }
            Some("CommandExecution") => {
                let failed = item
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .map(|c| c != 0)
                    .or_else(|| match item.get("status").and_then(Value::as_str) {
                        Some("failed") => Some(true),
                        Some("completed") => Some(false),
                        _ => None,
                    });
                let known = item
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|id| self.shell_ids.get(id).copied());
                if let Some(i) = known {
                    // тот же вызов уже учтён прежним видом — только исход, если его ещё нет
                    let c = &mut self.data.commands[i];
                    if c.failed.is_none() {
                        c.failed = failed;
                    }
                    return;
                }
                let Some(cmd) = item.get("command").and_then(command_text) else {
                    return;
                };
                if cmd.trim().is_empty() {
                    return;
                }
                if cmd.trim_start().starts_with("apply_patch") {
                    self.files(&cmd);
                    return;
                }
                self.data.commands.push(SnapCommand { cmd, failed });
            }
            Some("FileChange") => {
                let mut paths: Vec<String> = Vec::new();
                let mut add = |p: Option<&str>| {
                    if let Some(p) = p.map(str::trim).filter(|p| !p.is_empty())
                        && !paths.iter().any(|x| x == p)
                    {
                        paths.push(p.to_string());
                    }
                };
                match item.get("changes") {
                    // `{<путь>: {type, unified_diff, move_path}}`
                    Some(Value::Object(m)) => {
                        for (path, ch) in m {
                            add(Some(path));
                            add(ch.get("move_path").and_then(Value::as_str));
                        }
                    }
                    // запасной вид — массив `[{path, move_path?}]`
                    Some(Value::Array(a)) => {
                        for ch in a {
                            add(ch.get("path").and_then(Value::as_str));
                            add(ch.get("move_path").and_then(Value::as_str));
                        }
                    }
                    _ => {}
                }
                self.paths(paths);
            }
            _ => {}
        }
    }

    fn response_item(&mut self, p: Payload) {
        match p.kind.as_deref() {
            Some("function_call") | Some("custom_tool_call") => {
                let name = p.name.as_deref().unwrap_or_default();
                // `arguments` — JSON-строка; `input` у `custom_tool_call` — сырой текст
                let args: Value = match &p.arguments {
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
                    Some(v) => v.clone(),
                    None => Value::Null,
                };
                let shell = SHELL_TOOLS
                    .contains(&name)
                    .then(|| args.get("command").or_else(|| args.get("cmd")))
                    .flatten()
                    .and_then(command_text);
                if self.sub.is_some() {
                    self.sub_call(p.call_id.as_deref(), name, &args, shell.as_deref());
                }
                if name == "apply_patch" {
                    let patch = p
                        .input
                        .as_ref()
                        .and_then(Value::as_str)
                        .or_else(|| args.get("input").and_then(Value::as_str));
                    if let Some(patch) = patch {
                        self.files(patch);
                    }
                } else if let Some(c) = shell {
                    self.command(c, p.call_id);
                }
            }
            Some("local_shell_call") => {
                let cmd = p.action.as_ref().and_then(|a| a.get("command"));
                if let Some(c) = cmd.and_then(command_text) {
                    if self.sub.is_some() {
                        self.sub_call(p.call_id.as_deref(), "local_shell", &Value::Null, Some(&c));
                    }
                    self.command(c, p.call_id);
                }
            }
            Some("message") if p.role.as_deref() == Some("assistant") => {
                if let (Some(c), Some(parts)) = (
                    self.sub.as_mut(),
                    p.content.as_ref().and_then(Value::as_array),
                ) {
                    let text: Vec<&str> = parts
                        .iter()
                        .filter(|x| x.get("type").and_then(Value::as_str) == Some("output_text"))
                        .filter_map(|x| x.get("text").and_then(Value::as_str))
                        .collect();
                    c.text(&text.join("\n"));
                }
            }
            Some("function_call_output") | Some("custom_tool_call_output") => {
                if let (Some(c), Some(id)) = (self.sub.as_mut(), p.call_id.as_deref())
                    && c.wants(id)
                {
                    let out = p.output.as_ref();
                    let failed = out.and_then(exit_failed) == Some(true);
                    c.output(id, &out.map(value_text).unwrap_or_default(), failed);
                }
                let i = p.call_id.as_ref().and_then(|id| self.pending.remove(id));
                if let (Some(i), Some(code)) = (i, p.output.as_ref().and_then(exit_failed)) {
                    self.data.commands[i].failed = Some(code);
                }
            }
            _ => {}
        }
    }
}

impl TranscriptAdapter for CodexAdapter {
    fn accept_line(&mut self, line: &str) {
        let l: Line = match serde_json::from_str(line) {
            Ok(l) => l,
            Err(_) => {
                self.skipped += 1;
                return;
            }
        };
        let Some(p) = l.payload else { return };
        match l.kind.as_deref() {
            Some("session_meta") => {
                self.hint = p.id.as_ref().and_then(Value::as_str).map(str::to_string);
                if self.cwd.is_none() {
                    self.cwd = p.cwd.as_ref().and_then(Value::as_str).map(PathBuf::from);
                }
            }
            // `cwd` хода: последний в окне — для путей патчей (сессия могла сменить каталог)
            Some("turn_context") => {
                if let Some(c) = p.cwd.as_ref().and_then(Value::as_str) {
                    self.cwd = Some(PathBuf::from(c));
                }
            }
            Some("compacted") => {
                if let Some(m) = p.message.as_ref().and_then(Value::as_str) {
                    let m = m.trim();
                    if !m.is_empty() {
                        self.data.compact_summary = Some(m.to_string());
                    }
                }
            }
            // режим субагента: ответ модели и ответ инструмента MCP
            Some("event_msg") if p.kind.as_deref() == Some("agent_message") => {
                if let (Some(c), Some(m)) = (
                    self.sub.as_mut(),
                    p.message.as_ref().and_then(Value::as_str),
                ) {
                    c.text(m);
                }
            }
            Some("event_msg") if p.kind.as_deref() == Some("mcp_tool_call_end") => {
                if let (Some(c), Some(id)) = (self.sub.as_mut(), p.call_id.as_deref())
                    && c.wants(id)
                {
                    let r = p.result.as_ref();
                    let failed = r.is_some_and(|r| r.get("Err").is_some())
                        || r.and_then(|r| r.pointer("/Ok/isError"))
                            .and_then(Value::as_bool)
                            == Some(true);
                    c.output(id, &r.map(value_text).unwrap_or_default(), failed);
                }
            }
            Some("event_msg") if p.kind.as_deref() == Some("user_message") => {
                if let Some(m) = p.message.as_ref().and_then(Value::as_str) {
                    self.prompt(&[m], PromptFrom::Event);
                }
            }
            Some("event_msg") if p.kind.as_deref() == Some("item_completed") => {
                if let Some(item) = &p.item {
                    self.item(item);
                }
            }
            Some("response_item") => self.response_item(p),
            _ => {}
        }
    }

    fn skipped(&self) -> u32 {
        self.skipped
    }

    fn session_hint(&self) -> Option<String> {
        self.hint.clone()
    }

    fn finish(self: Box<Self>) -> SnapshotData {
        let mut data = self.data;
        if let Some(c) = self.sub {
            data.subagent = Some(c.finish());
        }
        data
    }
}

/// Первая строка файла для адаптера (она вне окна хвоста): только `session_meta`. Целая строка
/// проверяется разбором; начало длинной строки (`cut`) — по признаку типа в начале, а `id` и
/// `cwd` достаёт [`meta_from_prefix`] и собирает из них короткую запись `session_meta`.
pub fn head_line(head: &str, cut: bool) -> Option<String> {
    if !cut {
        let l: Line = serde_json::from_str(head).ok()?;
        return (l.kind.as_deref() == Some("session_meta")).then(|| head.to_string());
    }
    let (id, cwd) = meta_from_prefix(head)?;
    let mut payload = serde_json::Map::new();
    payload.insert("id".into(), Value::String(id));
    if let Some(c) = cwd {
        payload.insert("cwd".into(), Value::String(c));
    }
    Some(serde_json::json!({"type": "session_meta", "payload": payload}).to_string())
}

/// `payload.id` и `payload.cwd` из начала строки `session_meta`, обрезанной до разбора
/// (`instructions`/`base_instructions` — AGENTS.md — длиннее предела чтения). Разбор
/// ограниченный, без полного JSON:
/// - тип — `"type":"session_meta"` до `"payload"`; после `"payload":` — объект `{`;
/// - обход по байтам с глубиной скобок `{}`/`[]` вне строк; строки — до неэкранированной
///   кавычки (`\\` пропускает следующий байт);
/// - ключи `id` и `cwd` берутся только на первом уровне `payload` (вложенный
///   `source.id` — нет), первое вхождение;
/// - обход кончается на ключе `instructions`/`base_instructions` первого уровня (в
///   `SessionMeta` Codex `id` и `cwd` идут раньше), на закрытии `payload` или на обрыве строки.
pub fn meta_from_prefix(prefix: &str) -> Option<(String, Option<String>)> {
    const KEY: &str = "\"payload\"";
    let p = prefix.find(KEY)?;
    if !prefix[..p].contains("\"type\":\"session_meta\"") {
        return None;
    }
    let rest = prefix[p + KEY.len()..].trim_start().strip_prefix(':')?;
    let body = rest.trim_start();
    if !body.starts_with('{') {
        return None;
    }
    let b = body.as_bytes();
    let (mut id, mut cwd): (Option<String>, Option<String>) = (None, None);
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            b'"' => {
                let Some(end) = string_end(b, i) else { break };
                let after = body[end + 1..].trim_start();
                let Some(value) = after.strip_prefix(':').filter(|_| depth == 1) else {
                    i = end + 1;
                    continue;
                };
                // ключ первого уровня `payload`
                let key: String = serde_json::from_str(&body[i..=end]).ok()?;
                if key == "instructions" || key == "base_instructions" {
                    break;
                }
                let value = value.trim_start();
                let at = body.len() - value.len();
                if (key == "id" || key == "cwd") && value.starts_with('"') {
                    let Some(ve) = string_end(b, at) else { break };
                    let v = serde_json::from_str::<String>(&body[at..=ve]).ok();
                    let slot = if key == "id" { &mut id } else { &mut cwd };
                    if slot.is_none() {
                        *slot = v;
                    }
                    i = ve + 1;
                    continue;
                }
                i = at;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Some((id?, cwd))
}

/// Индекс закрывающей кавычки JSON-строки, начатой кавычкой в `start`; `None` — строка
/// оборвана (конец начала строки журнала).
fn string_end(b: &[u8], start: usize) -> Option<usize> {
    let mut j = start + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// Текст команды: строка или массив аргументов; `bash -lc "<скрипт>"` → скрипт.
fn command_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let argv: Vec<&str> = v.as_array()?.iter().filter_map(Value::as_str).collect();
    let shell = |s: &str| {
        let base = s.rsplit(['/', '\\']).next().unwrap_or(s);
        matches!(
            base.trim_end_matches(".exe"),
            "bash" | "sh" | "zsh" | "pwsh" | "powershell" | "cmd"
        )
    };
    match argv.as_slice() {
        [sh, flag, script, ..] if shell(sh) && flag.starts_with(['-', '/']) => {
            Some(script.to_string())
        }
        [] => None,
        _ => Some(argv.join(" ")),
    }
}

/// Исход по выводу инструмента: `metadata.exit_code` (JSON — строкой или объектом),
/// `success`, либо строка «Exit code: N» / «Process exited with code N». `None` — неизвестно.
fn exit_failed(out: &Value) -> Option<bool> {
    let obj = match out {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v) if v.is_object() => v,
            _ => return exit_from_text(s),
        },
        v => v.clone(),
    };
    if let Some(code) = obj.pointer("/metadata/exit_code").and_then(Value::as_i64) {
        return Some(code != 0);
    }
    if let Some(ok) = obj.get("success").and_then(Value::as_bool) {
        return Some(!ok);
    }
    obj.get("output")
        .or_else(|| obj.get("content"))
        .and_then(Value::as_str)
        .and_then(exit_from_text)
}

fn exit_from_text(s: &str) -> Option<bool> {
    s.lines().take(4).find_map(|l| {
        let l = l.trim();
        let n = l
            .strip_prefix("Exit code:")
            .or_else(|| l.strip_prefix("Process exited with code"))?;
        n.trim().parse::<i64>().ok().map(|c| c != 0)
    })
}

/// Живая сверка адаптера с журналом Codex (M8.10 §17.7 п. 2): `live_journal` с `#[ignore]`,
/// путь `rollout-*.jsonl` — в `ZAM_LIVE_CODEX_JOURNAL`, без переменной — пропуск с сообщением.
/// Журнал только читается, сервер не нужен; печатаются числа, виды строк и имена
/// инструментов — без текста журнала (он в репозиторий и отчёты не копируется).
#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::time::Duration;

    use zam_core::snapshot::SnapTrigger;

    use super::super::{AgentKind, TakeOpts, take};
    use super::*;

    /// Путь к журналу `rollout-*.jsonl` живой сессии Codex.
    const LIVE_ENV: &str = "ZAM_LIVE_CODEX_JOURNAL";
    /// Хвост журнала у хука по умолчанию, КиБ (`hooks.snapshot_tail_kb`): модуль снимка от
    /// остального клиента не зависит — число повторено.
    const TAIL_KB: u32 = 2048;
    /// Предел записи снимка, байт (`snapshot.max_bytes` сервера по умолчанию).
    const MAX_BYTES: usize = 16 * 1024;

    /// Числа по строкам журнала — разбором вида строки, без адаптера.
    #[derive(Default)]
    struct Raw {
        lines: usize,
        bad: usize,
        /// `type` или `type/payload.type` → число строк.
        kinds: BTreeMap<String, usize>,
        /// `function_call:<имя>` и т. п. → число вызовов.
        tools: BTreeMap<String, usize>,
        session: Option<String>,
        cwd: Option<String>,
        cli_version: Option<String>,
        prompts: usize,
        compacted: usize,
        commands: usize,
        command_ids: HashSet<String>,
        output_ids: HashSet<String>,
        patches: usize,
        /// `event_msg/exec_command_end` с полем `exit_code` — запасной источник исхода.
        exec_end_codes: usize,
        /// Codex 0.174 (i:01M942W6AJEK2V1TEF57KXGBBB): `event_msg/item_completed` с `item.type` —
        /// `UserMessage` (запрос с текстом), `CommandExecution` (команда; с исходом — `exit_code`
        /// или `status`), `FileChange`.
        item_prompts: usize,
        item_commands: usize,
        item_exit_codes: usize,
        item_file_changes: usize,
    }

    impl Raw {
        fn call(&mut self, p: &Value, cmd: Option<String>) {
            match cmd {
                Some(c) if c.trim_start().starts_with("apply_patch") => self.patches += 1,
                Some(_) => {
                    self.commands += 1;
                    if let Some(id) = p.get("call_id").and_then(Value::as_str) {
                        self.command_ids.insert(id.to_string());
                    }
                }
                None => {}
            }
        }
    }

    fn raw_counts(text: &str) -> Raw {
        let mut r = Raw::default();
        for line in text.lines().map(|l| l.trim_end_matches('\r')) {
            if line.trim().is_empty() {
                continue;
            }
            r.lines += 1;
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                r.bad += 1;
                continue;
            };
            let ty = v.get("type").and_then(Value::as_str).unwrap_or("?");
            let p = v.get("payload").cloned().unwrap_or(Value::Null);
            let pty = p.get("type").and_then(Value::as_str);
            let item = p.pointer("/item/type").and_then(Value::as_str);
            let key = match (pty, item) {
                (Some(t), Some(i)) => format!("{ty}/{t}/{i}"),
                (Some(t), None) => format!("{ty}/{t}"),
                _ => ty.to_string(),
            };
            *r.kinds.entry(key).or_default() += 1;
            let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
            match item {
                // запрос — непустой текст частей `text` (как у адаптера)
                Some("UserMessage") => {
                    let text: Vec<&str> = p
                        .pointer("/item/content")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter(|x| x.get("type").and_then(Value::as_str) == Some("text"))
                        .filter_map(|x| x.get("text").and_then(Value::as_str))
                        .collect();
                    let text = user_text(text);
                    r.item_prompts += usize::from(!text.is_empty());
                }
                // исход — `exit_code`, без него — `status` `failed`/`completed`
                Some("CommandExecution") => {
                    r.item_commands += 1;
                    let code = p.pointer("/item/exit_code").is_some_and(Value::is_i64);
                    let status = matches!(
                        p.pointer("/item/status").and_then(Value::as_str),
                        Some("failed" | "completed")
                    );
                    r.item_exit_codes += usize::from(code || status);
                }
                Some("FileChange") => r.item_file_changes += 1,
                _ => {}
            }
            match (ty, pty) {
                ("session_meta", _) if r.session.is_none() => {
                    r.session = s("id");
                    r.cwd = s("cwd");
                    r.cli_version = s("cli_version");
                }
                ("event_msg", Some("user_message")) => {
                    let m = s("message").unwrap_or_default();
                    r.prompts += usize::from(!user_text([m.as_str()]).is_empty());
                }
                ("event_msg", Some("exec_command_end")) => {
                    r.exec_end_codes += usize::from(p.get("exit_code").is_some());
                }
                ("compacted", _) => {
                    r.compacted += usize::from(!s("message").unwrap_or_default().trim().is_empty());
                }
                ("response_item", Some(t @ ("function_call" | "custom_tool_call"))) => {
                    let name = s("name").unwrap_or_else(|| "?".into());
                    *r.tools.entry(format!("{t}:{name}")).or_default() += 1;
                    let args = match p.get("arguments") {
                        Some(Value::String(a)) => serde_json::from_str(a).unwrap_or(Value::Null),
                        Some(a) => a.clone(),
                        None => Value::Null,
                    };
                    if name == "apply_patch" {
                        r.patches += 1;
                    } else if SHELL_TOOLS.contains(&name.as_str()) {
                        let cmd = args.get("command").or_else(|| args.get("cmd"));
                        r.call(&p, cmd.and_then(command_text));
                    }
                }
                ("response_item", Some("local_shell_call")) => {
                    *r.tools.entry("local_shell_call".into()).or_default() += 1;
                    r.call(&p, p.pointer("/action/command").and_then(command_text));
                }
                ("response_item", Some("function_call_output" | "custom_tool_call_output")) => {
                    if let Some(id) = s("call_id") {
                        r.output_ids.insert(id);
                    }
                }
                _ => {}
            }
        }
        r
    }

    fn table(m: &BTreeMap<String, usize>) -> String {
        m.iter()
            .map(|(k, n)| format!("  {k}: {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    #[ignore = "живой журнал Codex: путь — в ZAM_LIVE_CODEX_JOURNAL"]
    fn live_journal() {
        let Some(path) = std::env::var_os(LIVE_ENV).map(PathBuf::from) else {
            eprintln!(
                "live_journal пропущен: задайте {LIVE_ENV} — путь к rollout-*.jsonl живой сессии \
                 Codex"
            );
            return;
        };
        let bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("{LIVE_ENV}: журнал не прочитан: {e}"));
        let text = String::from_utf8_lossy(&bytes);
        let raw = raw_counts(&text);
        let root = raw
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_default();

        // весь журнал — адаптеру, как хуку: предфильтр, затем разбор строки
        let mut a: Box<dyn TranscriptAdapter> = Box::new(CodexAdapter::new(&root));
        for line in text.lines().map(|l| l.trim_end_matches('\r')) {
            if PREFILTER.iter().any(|f| line.contains(f)) {
                a.accept_line(line);
            }
        }
        let skipped = a.skipped();
        let hint = a.session_hint();
        let data = a.finish();
        let with_exit = data.commands.iter().filter(|c| c.failed.is_some()).count();
        let with_output = raw.command_ids.intersection(&raw.output_ids).count();

        // снимок тем же путём, что у хука: хвост TAIL_KB, срок, маскировка и предел записи
        let opts = TakeOpts {
            root: root.clone(),
            agent: AgentKind::Codex,
            session: String::new(),
            trigger: SnapTrigger::Manual,
            tail_kb: TAIL_KB,
            deadline: Duration::from_secs(30),
            max_bytes: MAX_BYTES,
            summary: None,
            min_len: None,
            subagent: None,
        };
        let snap = take(&path, &opts).expect("take: снимок журнала не построен");

        println!(
            "Codex {}: строк {} (не JSON {}), байт {}\nвиды строк:\n{}\nинструменты:\n{}",
            raw.cli_version.as_deref().unwrap_or("?"),
            raw.lines,
            raw.bad,
            bytes.len(),
            table(&raw.kinds),
            table(&raw.tools)
        );
        println!(
            "по журналу: user_message {}, вызовов оболочки {} (с ответом {}), apply_patch {}, \
             compacted с текстом {}, exec_command_end с exit_code {}; item_completed — \
             UserMessage {}, CommandExecution {} (с исходом {}), FileChange {}",
            raw.prompts,
            raw.commands,
            with_output,
            raw.patches,
            raw.compacted,
            raw.exec_end_codes,
            raw.item_prompts,
            raw.item_commands,
            raw.item_exit_codes,
            raw.item_file_changes
        );
        println!(
            "адаптер (весь журнал): запросов {}, команд {} (с исходом {}, неудачных {}), файлов \
             патча {}, конспект {}, пропущено строк {}, сессия совпала {}",
            data.prompts.len(),
            data.commands.len(),
            with_exit,
            data.commands
                .iter()
                .filter(|c| c.failed == Some(true))
                .count(),
            data.files.len(),
            data.compact_summary.is_some(),
            skipped,
            hint.is_some() && hint == raw.session
        );
        println!(
            "снимок хука (хвост {TAIL_KB} КиБ): {:?}, запросов {}, команд {} (с исходом {}), \
             файлов {}, конспект {}, пропущено {}, начало {:?}, конец {:?}",
            snap.status,
            snap.data.prompts.len(),
            snap.data.commands.len(),
            snap.data
                .commands
                .iter()
                .filter(|c| c.failed.is_some())
                .count(),
            snap.data.files.len(),
            snap.data.compact_summary.is_some(),
            snap.skipped,
            snap.data.started_at,
            snap.data.ended_at
        );

        // ожидаемое — по тому виду строк, что есть в журнале: прежний (`user_message`, вызовы
        // оболочки с ответом) или `item_completed` Codex 0.174; если есть оба — по большему
        let prompts = raw.prompts.max(raw.item_prompts);
        let commands = raw.commands.max(raw.item_commands);
        let exits = with_output.max(raw.item_exit_codes);
        let mut bad: Vec<String> = Vec::new();
        let mut check = |ok: bool, what: String| {
            if !ok {
                bad.push(what);
            }
        };
        check(
            raw.session.is_some(),
            "в журнале нет session_meta с payload.id".into(),
        );
        check(
            hint.is_some() && hint == raw.session,
            "id сессии адаптера ≠ session_meta.payload.id".into(),
        );
        check(skipped == 0, format!("адаптер пропустил строк: {skipped}"));
        check(
            data.prompts.len() == prompts,
            format!("запросов: адаптер {}, журнал {prompts}", data.prompts.len()),
        );
        check(
            data.commands.len() == commands,
            format!("команд: адаптер {}, журнал {commands}", data.commands.len()),
        );
        check(
            with_exit == exits,
            format!("команд с кодом выхода: адаптер {with_exit}, журнал {exits}"),
        );
        check(
            raw.patches + raw.item_file_changes == 0 || !data.files.is_empty(),
            "правки файлов в журнале есть, файлов у адаптера нет".into(),
        );
        check(
            data.compact_summary.is_some() == (raw.compacted > 0),
            "конспект адаптера ≠ строкам compacted с текстом".into(),
        );
        check(
            snap.data.ended_at.is_some(),
            "у снимка хука нет времени последней строки".into(),
        );
        check(
            prompts + commands == 0
                || !snap.data.prompts.is_empty()
                || !snap.data.commands.is_empty(),
            "снимок хука пуст (хук не отправил бы его серверу)".into(),
        );
        assert!(
            bad.is_empty(),
            "формат журнала Codex разошёлся с адаптером: {bad:#?}"
        );
    }
}
