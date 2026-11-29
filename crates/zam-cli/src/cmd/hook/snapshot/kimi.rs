//! Адаптер журнала Kimi Code (`<KIMI_CODE_HOME>/sessions/<рабочая папка>/<сессия>/agents/main/
//! wire.jsonl`), M8. Формат сверен с журналом пробной сессии Kimi Code 2.7.3 (разведка
//! координатора M8; фикстура `kimi-2.7.3-session.jsonl`), схема Kimi не документирована —
//! разбор с допусками: неизвестная запись пропускается, битая — в `skipped`.
//! - запись — `{"type": …, "agentId": …, "time": <мс Unix>, …}`; первая строка файла —
//!   `metadata` с `protocol_version` (её читает голова журнала вне окна хвоста, [`head_line`]):
//!   версия формата — в строку журнала хуков, если строки не разобрались
//!   ([`super::TranscriptAdapter::format_version`]);
//! - запрос человека — `turn.prompt` с `origin.kind: "user"` (`input` — части `{type: "text",
//!   text}`); `context.append_message` не берутся: там тот же запрос ещё раз и служебные вставки
//!   `<system-reminder>` (`origin.kind: "injection"`); вставки `<system-reminder>` и `<system>` в
//!   тексте запроса вырезаются;
//! - команда — `context.append_loop_event` с `event.type: "tool.call"` инструмента `Bash`
//!   (`args.command`); исход — `tool.result` с тем же `toolCallId` (`result.isError`, нет поля —
//!   успех);
//! - файл — `tool.call` `Write`/`Edit`: `display.path` (абсолютный) или `args.path` (относительно
//!   корня решения);
//! - мысли модели (`content.part` с `part.type: "think"`) и ответы не берутся;
//! - записи субагентов лежат в своих файлах (`agents/agent-N/`); строка с `agentId` не `main` —
//!   пропуск. Файл — одна сессия: её id — из входа хука (в журнале его нет).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use zam_core::snapshot::{SnapCommand, SnapshotData};
use zam_core::toolpath::glob_path;

use super::{TranscriptAdapter, strip_tags};

/// Признаки строк, которые стоит разбирать.
pub const PREFILTER: [&str; 4] = [
    "\"turn.prompt\"",
    "\"tool.call\"",
    "\"tool.result\"",
    "\"protocol_version\"",
];

/// Служебные вставки Kimi в тексте запроса — не слова человека.
const INSERT_TAGS: [&str; 2] = ["system-reminder", "system"];

/// Агент журнала главной сессии.
const MAIN_AGENT: &str = "main";

#[derive(Deserialize)]
struct Rec {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "agentId")]
    agent: Option<String>,
    protocol_version: Option<Value>,
    input: Option<Value>,
    origin: Option<Origin>,
    event: Option<Event>,
}

#[derive(Deserialize)]
struct Origin {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "toolCallId")]
    call: Option<String>,
    name: Option<String>,
    args: Option<Value>,
    display: Option<Value>,
    result: Option<Value>,
}

/// Адаптер журнала Kimi Code.
pub struct KimiAdapter {
    root: PathBuf,
    session: String,
    version: Option<String>,
    skipped: u32,
    data: SnapshotData,
    /// `toolCallId` → индекс команды (исход приходит позже, в `tool.result`).
    pending: HashMap<String, usize>,
}

impl KimiAdapter {
    pub fn new(root: &Path, session: &str) -> Self {
        KimiAdapter {
            root: root.to_path_buf(),
            session: session.to_string(),
            version: None,
            skipped: 0,
            data: SnapshotData::default(),
            pending: HashMap::new(),
        }
    }

    fn prompt(&mut self, input: Option<&Value>) {
        let Some(parts) = input.and_then(Value::as_array) else {
            return;
        };
        let text: Vec<&str> = parts
            .iter()
            .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();
        let text = strip_tags(&text.join("\n"), &INSERT_TAGS);
        if !text.is_empty() {
            self.data.prompts.push(text);
        }
    }

    fn tool_call(&mut self, e: Event) {
        let str_of = |v: Option<&Value>, k: &str| {
            v.and_then(|v| v.get(k))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        match e.name.as_deref() {
            Some("Bash") => {
                if let Some(cmd) = str_of(e.args.as_ref(), "command") {
                    if let Some(id) = e.call {
                        self.pending.insert(id, self.data.commands.len());
                    }
                    self.data.commands.push(SnapCommand { cmd, failed: None });
                }
            }
            Some("Write" | "Edit") => {
                // `display.path` — абсолютный путь Kimi; `args.path` — как его дала модель
                let shown =
                    str_of(e.display.as_ref(), "path").filter(|p| Path::new(p).is_absolute());
                let path = shown.or_else(|| str_of(e.args.as_ref(), "path"));
                if let Some(rel) = path.and_then(|p| glob_path(&p, &self.root, &self.root)) {
                    self.data.files.push(rel);
                }
            }
            _ => {}
        }
    }

    fn tool_result(&mut self, e: Event) {
        let Some(i) = e.call.as_ref().and_then(|id| self.pending.remove(id)) else {
            return;
        };
        let failed = e
            .result
            .as_ref()
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.data.commands[i].failed = Some(failed);
    }
}

impl TranscriptAdapter for KimiAdapter {
    fn accept_line(&mut self, line: &str) {
        let r: Rec = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(_) => {
                self.skipped += 1;
                return;
            }
        };
        if r.agent.as_deref().is_some_and(|a| a != MAIN_AGENT) {
            return;
        }
        match r.kind.as_deref() {
            Some("metadata") => {
                self.version = r.protocol_version.map(|v| match v {
                    Value::String(s) => s,
                    v => v.to_string(),
                });
            }
            Some("turn.prompt") => {
                let human = r
                    .origin
                    .as_ref()
                    .and_then(|o| o.kind.as_deref())
                    .is_none_or(|k| k == "user");
                if human {
                    self.prompt(r.input.as_ref());
                }
            }
            Some("context.append_loop_event") => {
                let Some(e) = r.event else { return };
                match e.kind.as_deref() {
                    Some("tool.call") => self.tool_call(e),
                    Some("tool.result") => self.tool_result(e),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn skipped(&self) -> u32 {
        self.skipped
    }

    fn session_hint(&self) -> Option<String> {
        (!self.session.is_empty()).then(|| self.session.clone())
    }

    fn format_version(&self) -> Option<String> {
        self.version.clone()
    }

    fn finish(self: Box<Self>) -> SnapshotData {
        self.data
    }
}

/// Первая строка файла для адаптера (она вне окна хвоста): только целая запись `metadata`.
pub fn head_line(head: &str, cut: bool) -> Option<String> {
    if cut {
        return None;
    }
    let r: Rec = serde_json::from_str(head).ok()?;
    (r.kind.as_deref() == Some("metadata")).then(|| head.to_string())
}

/// Время записи журнала Kimi — поле `time` верхнего уровня (мс Unix), в UTC с точностью до
/// секунды; нет поля или не число — `None`.
pub fn line_time(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct T {
        time: Option<Value>,
    }
    if !line.contains("\"time\"") {
        return None;
    }
    let t: T = serde_json::from_str(line.trim_end_matches('\r')).ok()?;
    let ms = t.time?.as_u64()?;
    Some(zam_core::time::rfc3339_from_secs((ms / 1000) as i64))
}

/// Id сессии из пути журнала `<сессия>/agents/main/wire.jsonl` (`zam session snapshot` без
/// `--session`): имя каталога сессии.
pub fn session_from_path(path: &Path) -> Option<String> {
    let agent = path.parent()?;
    let agents = agent.parent()?;
    if agents.file_name()? != "agents" {
        return None;
    }
    let s = agents.parent()?.file_name()?.to_str()?;
    (!s.is_empty()).then(|| s.to_string())
}

/// Предел чтения индекса сессий с конца, байт: новые сессии — в конце файла.
pub const INDEX_TAIL: u64 = 256 * 1024;
/// Каталогов рабочих папок, которые проверяет поиск журнала без индекса.
pub const WORKSPACES_MAX: usize = 512;

/// Журнал главной сессии `session` под корнем данных Kimi `home` (`KIMI_CODE_HOME`): по индексу
/// `session_index.jsonl` (`sessionId` → `sessionDir`, последние [`INDEX_TAIL`] байт), иначе —
/// каталог `sessions/<рабочая папка>/<сессия>` (до [`WORKSPACES_MAX`] рабочих папок). Id с
/// символами вне `[A-Za-z0-9_.-]` или `..` — `None` (путь из id не строится).
pub fn find_wire(home: &Path, session: &str) -> Option<PathBuf> {
    let safe = !session.is_empty()
        && !session.contains("..")
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !safe {
        return None;
    }
    let wire = |dir: &Path| {
        let p = dir.join("agents").join(MAIN_AGENT).join("wire.jsonl");
        p.is_file().then_some(p)
    };
    if let Some(dir) = index_dir(home, session)
        && let Some(p) = wire(&dir)
    {
        return Some(p);
    }
    std::fs::read_dir(home.join("sessions"))
        .ok()?
        .flatten()
        .take(WORKSPACES_MAX)
        .find_map(|ws| wire(&ws.path().join(session)))
}

/// Каталог сессии из хвоста индекса `session_index.jsonl` (последняя строка с этим id).
fn index_dir(home: &Path, session: &str) -> Option<PathBuf> {
    use std::io::{Read, Seek, SeekFrom};
    #[derive(Deserialize)]
    struct Row {
        #[serde(rename = "sessionId")]
        id: Option<String>,
        #[serde(rename = "sessionDir")]
        dir: Option<String>,
    }
    let mut f = std::fs::File::open(home.join("session_index.jsonl")).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(INDEX_TAIL)))
        .ok()?;
    let mut buf = Vec::new();
    f.take(INDEX_TAIL).read_to_end(&mut buf).ok()?;
    buf.split(|b| *b == b'\n').rev().find_map(|raw| {
        let line = std::str::from_utf8(raw).ok()?;
        if !line.contains(session) {
            return None;
        }
        let r: Row = serde_json::from_str(line.trim_end_matches('\r')).ok()?;
        if r.id.as_deref() != Some(session) {
            return None;
        }
        let d = PathBuf::from(r.dir?);
        Some(if d.is_absolute() { d } else { home.join(d) })
    })
}
