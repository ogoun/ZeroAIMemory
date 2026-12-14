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
//! - Текст — блоки `text` подряд, без разделителя (так их показывает клиент), не длиннее
//!   [`super::TEXT_MAX`] на все блоки вместе (поправка 2026-12-08): дальше дельты текста
//!   пропускаются; `thinking`, `server_tool_use` и прочие блоки не записываются.
use std::collections::BTreeMap;

use serde_json::Value;
use zam_core::proxy::Usage;

use super::{
    Malformed, Parsed, SseEvent, TextCap, ToolCallOut, event_json, non_empty, num, num_opt, str_at,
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

/// Блок по `content_block` (поток) или элементу `content` (JSON); текст блока — в счёт `cap`.
fn block(b: &Value, cap: &mut TextCap) -> Block {
    let s = |k: &str| str_at(b, k).unwrap_or("").to_string();
    match str_at(b, "/type") {
        Some("text") => {
            let mut t = String::new();
            cap.push(&mut t, str_at(b, "/text").unwrap_or(""));
            Block::Text(t)
        }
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
    /// Счёт текста всех блоков `text`: итог — их сумма.
    cap: TextCap,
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
                    self.blocks.insert(i, block(b, &mut self.cap));
                }
            }
            "content_block_delta" => {
                let (Some(i), Some(d)) = (num_opt(&v, "/index"), v.get("delta")) else {
                    return Ok(());
                };
                match (self.blocks.get_mut(&i), str_at(d, "/type")) {
                    (Some(Block::Text(t)), Some("text_delta")) => {
                        self.cap.push(t, str_at(d, "/text").unwrap_or(""));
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
            let mut b = block(b, &mut self.cap);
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
    use super::super::{SSE, feed, long_text_pieces};
    use crate::cmd::hook::Agent;
    use crate::cmd::hook::snapshot::MASK_MARGIN;
    use serde_json::{Value, json};
    use zam_core::proxy::Usage;
    use zam_core::proxy::limits::ANSWER_MAX;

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

    /// Событие `error` посреди потока сохраняет уже разобранные текст и расход, даёт причину
    /// `error`, но не считается завершением ответа: итог `partial`.
    #[test]
    fn anthropic_error_event_partial() {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"Начало\"}}\n\n",
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n"
        );
        let r = feed(Agent::Claude, SSE, body.as_bytes(), 9, true);
        assert!(r.partial);
        assert_eq!(r.stop.as_deref(), Some("error"));
        assert_eq!(r.text.as_deref(), Some("Начало"));
        assert_eq!(r.usage.input_fresh, 12);
    }

    /// §7.4, поправка 2026-12-08 (i:01M9B3B7BMEQHB2TWPZSPPYNYS): текст копится только до головы
    /// шага `ANSWER_MAX + MASK_MARGIN` на сумму двух блоков `text` (каждый меньше предела), обрезка
    /// — посреди двухбайтового символа по его границе, дальше дельты текста пропускаются; итог —
    /// начало полного текста, не `partial`; расход, причина и вызов после длинного текста с
    /// аргументами целиком (длиннее предела) — на месте. То же у ответа JSON.
    #[test]
    fn anthropic_text_capped_at_answer_head() {
        let cap = ANSWER_MAX + MASK_MARGIN;
        let pieces = long_text_pieces(cap);
        let full = pieces.concat();
        assert!(full.len() > cap + 4096 && !full.is_char_boundary(cap));
        let ev = |v: Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap());
        let mut body = ev(json!({"type": "message_start", "message": {"usage": {
            "input_tokens": 12, "cache_read_input_tokens": 3400, "output_tokens": 1}}}));
        let half = pieces.len() / 2;
        for (i, part) in [(0, &pieces[..half]), (1, &pieces[half..])] {
            let start = json!({"type": "text", "text": ""});
            body += &ev(json!({"type": "content_block_start", "index": i, "content_block": start}));
            for t in part {
                let d = json!({"type": "text_delta", "text": t});
                body += &ev(json!({"type": "content_block_delta", "index": i, "delta": d}));
            }
            body += &ev(json!({"type": "content_block_stop", "index": i}));
        }
        let args = json!({"path": "a.rs", "content": "y".repeat(cap)}).to_string();
        let tool = json!({"type": "tool_use", "id": "toolu_fx_9", "name": "Write", "input": {}});
        body += &ev(json!({"type": "content_block_start", "index": 2, "content_block": tool}));
        for p in args.as_bytes().chunks(1000) {
            let d = json!({"type": "input_json_delta",
                "partial_json": std::str::from_utf8(p).unwrap()});
            body += &ev(json!({"type": "content_block_delta", "index": 2, "delta": d}));
        }
        body += &ev(json!({"type": "content_block_stop", "index": 2}));
        body += &ev(
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 9000}}),
        );
        body += &ev(json!({"type": "message_stop"}));
        for piece in [body.len(), 4096, 7] {
            let r = feed(Agent::Claude, SSE, body.as_bytes(), piece, true);
            // `String` — всегда валидный UTF-8: срез посреди символа упал бы паникой
            let text = r.text.as_deref().unwrap();
            assert!(text.len() <= cap && full.starts_with(text), "{piece}");
            assert_eq!(text.len(), cap - 1, "{piece}");
            assert!(!r.partial, "{piece}");
            assert_eq!(r.stop.as_deref(), Some("tool_use"));
            let u = &r.usage;
            assert_eq!((u.input_fresh, u.cache_read, u.output), (12, 3400, 9000));
            assert_eq!(r.calls.len(), 1, "{piece}");
            let c = &r.calls[0];
            assert_eq!((c.id.as_str(), c.name.as_str()), ("toolu_fx_9", "Write"));
            assert_eq!(c.args, args, "{piece}");
        }
        let input: Value = serde_json::from_str(&args).unwrap();
        let j = json!({"content": [
            {"type": "text", "text": pieces[..half].concat()},
            {"type": "text", "text": pieces[half..].concat()},
            {"type": "tool_use", "id": "toolu_fx_9", "name": "Write", "input": input}],
            "stop_reason": "tool_use", "usage": {"input_tokens": 12, "output_tokens": 9000}});
        let headers = [("content-type", "application/json")];
        let r = feed(
            Agent::Claude,
            &headers,
            j.to_string().as_bytes(),
            4096,
            true,
        );
        let text = r.text.as_deref().unwrap();
        assert!(text.len() == cap - 1 && full.starts_with(text) && !r.partial);
        let got: Value = serde_json::from_str(&r.calls[0].args).unwrap();
        assert_eq!(got, input);
    }
}
