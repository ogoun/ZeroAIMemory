//! Anthropic Messages — ответ Claude Code (M9.1 §7.4).
//!
//! - **Поток:** `message_start` — расход входа (`message.usage`); `content_block_start` —
//!   блоки `text` и `tool_use` (id, имя) по `index`; `content_block_delta` — `text_delta` и
//!   `input_json_delta` (аргументы вызова склеиваются из кусков `partial_json`); `message_delta` —
//!   `stop_reason` и расход; `message_stop` — конец; `error` — сбой API посреди потока (причина
//!   `error`, ответ не завершён); `ping` и прочее пропускаются. Тип события — поле `type` данных.
//! - **JSON:** `content` (вход вызова — объект `input` целиком), `stop_reason`, `usage`.
//! - **Расход:** `input_tokens` — свежий вход, `cache_read_input_tokens`,
//!   `cache_creation.ephemeral_5m_input_tokens` и `ephemeral_1h_input_tokens`; без разбивки —
//!   `cache_creation_input_tokens` считается записью на 5 мин (срок кэша по умолчанию)
//!   **[решение исполнителя M9.1]**; `output_tokens`; рассуждений отдельно нет — 0. Числа
//!   `message_delta` накопительные: поле, которое есть, заменяет прежнее.
//! - Текст — блоки `text` подряд, без разделителя (так их показывает клиент); `thinking`,
//!   `server_tool_use` и прочие блоки не записываются.
use std::collections::BTreeMap;

use serde_json::Value;
use zam_core::proxy::Usage;

use super::{
    Malformed, Parsed, SseEvent, ToolCallOut, event_json, non_empty, num, num_opt, str_at,
};

/// Блок ответа.
#[derive(Debug)]
enum Block {
    Text(String),
    Tool {
        id: String,
        name: String,
        /// Склеенные куски `input_json_delta`.
        args: String,
        /// `input` из начала блока — аргументы, если кусков не было.
        input: String,
    },
    Other,
}

/// Блок по `content_block` (поток) или элементу `content` (JSON).
fn block(b: &Value) -> Block {
    let s = |k: &str| str_at(b, k).unwrap_or("").to_string();
    match str_at(b, "/type") {
        Some("text") => Block::Text(s("/text")),
        Some("tool_use") => Block::Tool {
            id: s("/id"),
            name: s("/name"),
            args: String::new(),
            input: b.get("input").map(Value::to_string).unwrap_or_default(),
        },
        _ => Block::Other,
    }
}

/// Разбор ответа Anthropic Messages.
#[derive(Debug, Default)]
pub(super) struct Anthropic {
    /// Блоки по `index`.
    blocks: BTreeMap<u64, Block>,
    usage: Usage,
    /// Запись в кэш уже пришла с разбивкой 5 мин / 1 ч.
    split_seen: bool,
    stop: Option<String>,
    done: bool,
}

impl Anthropic {
    pub(super) fn event(&mut self, ev: &SseEvent) -> Result<(), Malformed> {
        let v = event_json(ev)?;
        let kind = str_at(&v, "/type").or(ev.event.as_deref()).unwrap_or("");
        match kind {
            "message_start" => {
                if let Some(u) = v.pointer("/message/usage") {
                    self.apply_usage(u);
                }
            }
            "content_block_start" => {
                if let (Some(i), Some(b)) = (num_opt(&v, "/index"), v.get("content_block")) {
                    self.blocks.insert(i, block(b));
                }
            }
            "content_block_delta" => {
                let (Some(i), Some(d)) = (num_opt(&v, "/index"), v.get("delta")) else {
                    return Ok(());
                };
                match (self.blocks.get_mut(&i), str_at(d, "/type")) {
                    (Some(Block::Text(t)), Some("text_delta")) => {
                        t.push_str(str_at(d, "/text").unwrap_or(""));
                    }
                    (Some(Block::Tool { args, .. }), Some("input_json_delta")) => {
                        args.push_str(str_at(d, "/partial_json").unwrap_or(""));
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(s) = str_at(&v, "/delta/stop_reason") {
                    self.stop = Some(s.to_string());
                }
                if let Some(u) = v.get("usage") {
                    self.apply_usage(u);
                }
            }
            "message_stop" => self.done = true,
            "error" => self.stop = Some("error".to_string()),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn json(&mut self, v: &Value) -> Result<(), Malformed> {
        if !v.is_object() {
            return Err(Malformed);
        }
        let content = v.get("content").and_then(Value::as_array);
        for (i, b) in (0u64..).zip(content.into_iter().flatten()) {
            let mut b = block(b);
            if let Block::Tool { args, input, .. } = &mut b {
                *args = std::mem::take(input);
            }
            self.blocks.insert(i, b);
        }
        if let Some(s) = str_at(v, "/stop_reason") {
            self.stop = Some(s.to_string());
        }
        if let Some(u) = v.get("usage") {
            self.apply_usage(u);
        }
        self.done = true;
        Ok(())
    }

    pub(super) fn done(&self) -> bool {
        self.done
    }

    /// Расход из `usage` (модуль).
    fn apply_usage(&mut self, u: &Value) {
        if let Some(n) = num_opt(u, "/input_tokens") {
            self.usage.input_fresh = n;
        }
        if let Some(n) = num_opt(u, "/cache_read_input_tokens") {
            self.usage.cache_read = n;
        }
        if let Some(c) = u.get("cache_creation").filter(|c| c.is_object()) {
            self.usage.cache_write_5m = num(c, "/ephemeral_5m_input_tokens");
            self.usage.cache_write_1h = num(c, "/ephemeral_1h_input_tokens");
            self.split_seen = true;
        } else if let Some(n) = num_opt(u, "/cache_creation_input_tokens")
            && !self.split_seen
        {
            self.usage.cache_write_5m = n;
        }
        if let Some(n) = num_opt(u, "/output_tokens") {
            self.usage.output = n;
        }
    }

    pub(super) fn finish(self) -> Parsed {
        let mut text = String::new();
        let mut calls = Vec::new();
        for b in self.blocks.into_values() {
            match b {
                Block::Text(t) => text.push_str(&t),
                Block::Tool {
                    id,
                    name,
                    args,
                    input,
                } => calls.push(ToolCallOut {
                    id,
                    name,
                    args: if args.is_empty() { input } else { args },
                }),
                Block::Other => {}
            }
        }
        Parsed {
            text: non_empty(text),
            calls,
            usage: self.usage,
            stop: self.stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SSE, feed};
    use crate::cmd::hook::Agent;
    use zam_core::proxy::Usage;

    const FINAL: &str = include_str!("../../../../tests/fixtures/proxy/anthropic_sse_final.txt");
    const TOOL: &str = include_str!("../../../../tests/fixtures/proxy/anthropic_sse_tool.txt");

    /// §7.4: расход — вход из `message_start.message.usage` (с разбивкой записи в кэш), выход из
    /// `message_delta.usage`; текст без блока `thinking`; поток целиком, кусками по 7 байт (UTF-8
    /// режется посреди символа) и по байту — один итог.
    #[test]
    fn anthropic_usage_sse() {
        for piece in [FINAL.len(), 7, 1] {
            let r = feed(Agent::Claude, SSE, FINAL.as_bytes(), piece, true);
            assert_eq!(
                r.usage,
                Usage {
                    input_fresh: 12,
                    cache_read: 3400,
                    cache_write_5m: 0,
                    cache_write_1h: 220,
                    output: 87,
                    reasoning: 0,
                },
                "{piece}"
            );
            assert_eq!(r.text.as_deref(), Some("В файле a.rs 18 строк."), "{piece}");
            assert_eq!(r.stop.as_deref(), Some("end_turn"));
            assert!(r.calls.is_empty() && !r.partial, "{piece}");
        }
    }

    /// §7.4: вызов `tool_use` — имя и id из `content_block_start`, аргументы склеены из трёх
    /// кусков `input_json_delta`; причина — `tool_use`. Поток без `message_stop` — `partial`.
    #[test]
    fn anthropic_tool_use_assembled() {
        let r = feed(Agent::Claude, SSE, TOOL.as_bytes(), 11, true);
        assert!(!r.partial);
        assert_eq!(r.calls.len(), 1);
        assert_eq!(r.calls[0].args, "{\"path\":\"a.rs\"}");
        assert_eq!(r.calls[0].name, "Read");
        assert_eq!(r.calls[0].id, "toolu_fx_1");
        assert_eq!(r.stop.as_deref(), Some("tool_use"));
        assert_eq!(r.text.as_deref(), Some("Открываю файл."));
        assert_eq!(r.usage.output, 41);
        let cut = TOOL.find("event: message_stop").unwrap();
        let r = feed(Agent::Claude, SSE, &TOOL.as_bytes()[..cut], 64, true);
        assert!(r.partial);
        assert_eq!(r.calls[0].args, "{\"path\":\"a.rs\"}");
    }
}
