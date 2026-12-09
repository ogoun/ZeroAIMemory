//! `zam recall <событие>` — вспоминание без MCP (поправка 0.0.37-m9.1.1, Д3 живой проверки
//! 2026-12-09): тот же пакет, что `memory_recall`, — `POST /api/v1/recall {event, …}`, текст
//! пакета (`text`) в stdout, с `--json` — ответ целиком.
//!
//! - События: `session_start` (дайджест старта), `recovery` (после сжатия или возобновления),
//!   `prompt` (к запросу, `--prompt`), `post_tool` (после ошибки, `--error`, `--tool`), `brief`
//!   (пакет субагенту под `--task`). Очередь идей и внутренние работы — `zam idea queue` и
//!   `zam work next`.
//! - Сессия — как у прочих команд `zam` (`ZAM_SESSION`, сессия агента: `KIMI_CODE_SESSION_ID`,
//!   `CODEX_SESSION_ID`, `session.json` хуков). Агент без хуков (Codex в недоверенном проекте)
//!   звал вместо этого `zam hook session-start` с выдуманным id — на сервере плодились сессии.
use clap::ValueEnum;
use serde_json::json;

use super::{Ctx, emit, emit_json};
use crate::client::{CliError, read_json};

/// Событие вспоминания (`event` тела `/recall`).
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[value(rename_all = "snake_case")]
pub enum Event {
    SessionStart,
    Recovery,
    Prompt,
    PostTool,
    Brief,
}

impl Event {
    fn wire(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::Recovery => "recovery",
            Self::Prompt => "prompt",
            Self::PostTool => "post_tool",
            Self::Brief => "brief",
        }
    }
}

/// Поля запроса `zam recall`.
#[derive(Debug, Default)]
pub struct Req<'a> {
    pub task: Option<&'a str>,
    pub prompt: Option<&'a str>,
    pub error: Option<&'a str>,
    pub tool: Option<&'a str>,
    pub budget: Option<u32>,
}

/// Тело `POST /recall` события `ev`: заданные поля, `budget_tokens` — из `budget`.
fn body(ev: Event, r: &Req) -> serde_json::Value {
    let mut b = json!({"event": ev.wire()});
    for (k, v) in [
        ("task", r.task),
        ("prompt", r.prompt),
        ("error", r.error),
        ("tool", r.tool),
    ] {
        if let Some(v) = v.filter(|v| !v.trim().is_empty()) {
            b[k] = json!(v);
        }
    }
    if let Some(n) = r.budget {
        b["budget_tokens"] = json!(n);
    }
    b
}

/// `zam recall <событие> [--task|--prompt|--error|--tool|--budget]`.
pub fn run(ctx: &Ctx, ev: Event, r: &Req) -> Result<(), CliError> {
    if ev == Event::PostTool && r.error.is_none_or(|e| e.trim().is_empty()) {
        return Err(CliError::input("post_tool: нужен --error <текст ошибки>"));
    }
    let v = ctx
        .client
        .post_json("/recall", &body(ev, r))
        .and_then(read_json)?;
    if ctx.json {
        return emit_json(&v);
    }
    let mut out = v["text"]
        .as_str()
        .unwrap_or_default()
        .trim_end()
        .to_string();
    if out.is_empty() {
        out.push_str("Память ничего не добавила.");
    }
    out.push('\n');
    emit(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тело: имя события как у сервера, пустые поля не шлются.
    #[test]
    fn recall_body_fields() {
        let b = body(
            Event::Brief,
            &Req {
                task: Some("почини парсер"),
                prompt: Some("  "),
                budget: Some(900),
                ..Req::default()
            },
        );
        assert_eq!(
            b,
            json!({"event": "brief", "task": "почини парсер", "budget_tokens": 900})
        );
        assert_eq!(
            body(Event::SessionStart, &Req::default()),
            json!({"event": "session_start"})
        );
        assert_eq!(Event::PostTool.wire(), "post_tool");
    }
}
