//! OpenAI Responses — ответ Codex (M9.1 §7.4), и при входе по ChatGPT
//! (`chatgpt.com/backend-api/codex`), и по ключу API (`api.openai.com/v1`).
//!
//! - **Поток:** `response.output_item.done` — готовый элемент вывода; `response.completed` и
//!   `response.incomplete` — конец, в `response` — расход и состояние; `response.failed` и
//!   `error` — сбой (ответ не завершён); дельты и прочее пропускаются. Элементы из
//!   `response.output` завершающего события берутся, только если `output_item.done` не было
//!   (иначе вывод задвоится).
//! - **JSON:** объект ответа — элементы `output`, `usage`, состояние.
//! - **Элементы:** `message` — текст частей `output_text`; `function_call` — имя и `arguments`;
//!   `custom_tool_call` — имя и `input`; `local_shell_call` — имя `local_shell_call`, аргументы —
//!   `action` в JSON. Id вызова — `call_id` (нет — `id` элемента). `reasoning`, `compaction` и
//!   прочие элементы не записываются.
//! - **Расход:** `input_tokens` включает кэш — свежий вход = `input_tokens` −
//!   `input_tokens_details.cached_tokens`; `output_tokens` (с рассуждениями),
//!   `output_tokens_details.reasoning_tokens`. Запись в кэш — `cache_write_tokens` (в `usage` или
//!   `input_tokens_details`) с разбивкой `cache_write_tokens_details`: `ttl_30m_tokens` — в
//!   короткий срок (`cache_write_5m`), `ttl_12h_tokens` — в долгий (`cache_write_1h`); остаток
//!   без разбивки — в короткий (поправка 0.0.37-m9.1.1 по живой проверке 2026-12-09,
//!   i:01M9DAZBSWETYT94V6Z93SW4ZD).
//! - **Причина остановки** — `incomplete_details.reason`, иначе `status`.
//! - Текст — сообщения через пустую строку **[решение исполнителя M9.1]**.
use serde_json::Value;
use zam_core::proxy::Usage;

use super::{
    Malformed, Parsed, SseEvent, ToolCallOut, event_json, non_empty, num, num_opt, str_at,
};

/// Разбор ответа OpenAI Responses.
#[derive(Debug, Default)]
pub(super) struct Responses {
    /// Тексты сообщений по порядку.
    texts: Vec<String>,
    calls: Vec<ToolCallOut>,
    /// Было событие `response.output_item.done`.
    items_seen: bool,
    usage: Usage,
    stop: Option<String>,
    done: bool,
}

/// Расход из `response.usage` (модуль).
fn usage(u: &Value) -> Usage {
    let input = num(u, "/input_tokens");
    let cached = num(u, "/input_tokens_details/cached_tokens");
    let write = num_opt(u, "/cache_write_tokens")
        .or_else(|| num_opt(u, "/input_tokens_details/cache_write_tokens"))
        .unwrap_or(0);
    let details = u
        .pointer("/input_tokens_details/cache_write_tokens_details")
        .or_else(|| u.get("cache_write_tokens_details"))
        .unwrap_or(&Value::Null);
    let long = num(details, "/ttl_12h_tokens");
    let short = num(details, "/ttl_30m_tokens");
    // разбивка без итога — итог по ней; остаток итога без разбивки — в короткий срок
    let write = write.max(short.saturating_add(long));
    Usage {
        input_fresh: input.saturating_sub(cached),
        cache_read: cached,
        cache_write_5m: write.saturating_sub(long),
        cache_write_1h: long,
        output: num(u, "/output_tokens"),
        reasoning: num(u, "/output_tokens_details/reasoning_tokens"),
    }
}

impl Responses {
    pub(super) fn event(&mut self, ev: &SseEvent) -> Result<(), Malformed> {
        let v = event_json(ev)?;
        match str_at(&v, "/type").or(ev.event.as_deref()).unwrap_or("") {
            "response.output_item.done" => {
                self.items_seen = true;
                if let Some(item) = v.get("item") {
                    self.item(item);
                }
            }
            "response.completed" | "response.incomplete" => {
                if let Some(r) = v.get("response") {
                    self.response(r);
                }
                self.done = true;
            }
            "response.failed" => {
                if let Some(r) = v.get("response") {
                    self.response(r);
                }
                self.stop.get_or_insert_with(|| "failed".to_string());
            }
            "error" => self.stop = Some("error".to_string()),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn json(&mut self, v: &Value) -> Result<(), Malformed> {
        if !v.is_object() {
            return Err(Malformed);
        }
        self.response(v);
        self.done = true;
        Ok(())
    }

    pub(super) fn done(&self) -> bool {
        self.done
    }

    /// Объект ответа: расход, причина остановки, элементы `output` (модуль).
    fn response(&mut self, r: &Value) {
        if let Some(u) = r.get("usage").filter(|u| u.is_object()) {
            self.usage = usage(u);
        }
        let stop = str_at(r, "/incomplete_details/reason").or_else(|| str_at(r, "/status"));
        if let Some(s) = stop {
            self.stop = Some(s.to_string());
        }
        if !self.items_seen {
            for item in r
                .get("output")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                self.item(item);
            }
        }
    }

    /// Элемент вывода (модуль).
    fn item(&mut self, item: &Value) {
        let s = |k: &str| str_at(item, k).unwrap_or("").to_string();
        let call_id = || {
            str_at(item, "/call_id")
                .or_else(|| str_at(item, "/id"))
                .unwrap_or("")
                .to_string()
        };
        let call = match str_at(item, "/type") {
            Some("message") => {
                if str_at(item, "/role").is_some_and(|r| r != "assistant") {
                    return;
                }
                let parts = item.get("content").and_then(Value::as_array);
                let text: String = parts
                    .into_iter()
                    .flatten()
                    .filter(|p| str_at(p, "/type") == Some("output_text"))
                    .filter_map(|p| str_at(p, "/text"))
                    .collect();
                if !text.is_empty() {
                    self.texts.push(text);
                }
                return;
            }
            Some("function_call") => ToolCallOut {
                id: call_id(),
                name: s("/name"),
                args: s("/arguments"),
            },
            Some("custom_tool_call") => ToolCallOut {
                id: call_id(),
                name: s("/name"),
                args: s("/input"),
            },
            Some("local_shell_call") => ToolCallOut {
                id: call_id(),
                name: "local_shell_call".to_string(),
                args: item.get("action").map(Value::to_string).unwrap_or_default(),
            },
            _ => return,
        };
        self.calls.push(call);
    }

    pub(super) fn finish(self) -> Parsed {
        Parsed {
            text: non_empty(self.texts.join("\n\n")),
            calls: self.calls,
            usage: self.usage,
            stop: self.stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SSE, feed};
    use crate::cmd::hook::Agent;
    use serde_json::{Value, json};
    use zam_core::proxy::Usage;

    const FINAL: &str = include_str!("../../../../tests/fixtures/proxy/responses_sse_final.txt");
    const TOOL: &str = include_str!("../../../../tests/fixtures/proxy/responses_sse_tool.txt");

    /// §7.4: свежий вход = `input_tokens` − `cached_tokens`; выход и рассуждения — из
    /// `response.completed.response.usage`; текст сообщения — один раз, хотя он есть и в
    /// `output_item.done`, и в `response.output`; рассуждения не в тексте.
    #[test]
    fn responses_usage_sse() {
        for piece in [FINAL.len(), 13] {
            let r = feed(Agent::Codex, SSE, FINAL.as_bytes(), piece, true);
            assert_eq!(
                r.usage,
                Usage {
                    input_fresh: 904,
                    cache_read: 4096,
                    output: 300,
                    reasoning: 120,
                    ..Usage::default()
                },
                "{piece}"
            );
            assert_eq!(r.text.as_deref(), Some("Всего 34 строки."), "{piece}");
            assert_eq!(r.stop.as_deref(), Some("completed"));
            assert!(r.calls.is_empty() && !r.partial, "{piece}");
        }
    }

    /// §7.4: `response.output_item.done` с `function_call` → вызов с `call_id` в `id`; так же
    /// `custom_tool_call` (аргументы — `input`) и `local_shell_call` (аргументы — `action`);
    /// элемент `reasoning` — не вызов.
    #[test]
    fn responses_function_call() {
        let r = feed(Agent::Codex, SSE, TOOL.as_bytes(), 9, true);
        assert!(!r.partial);
        assert_eq!(r.calls.len(), 3);
        assert_eq!(r.calls[0].id, "call_fx_1");
        assert_eq!(r.calls[0].name, "shell");
        assert_eq!(r.calls[0].args, "{\"command\":[\"wc\",\"-l\",\"a.rs\"]}");
        assert_eq!(
            (r.calls[1].id.as_str(), r.calls[1].name.as_str()),
            ("call_fx_2", "apply_patch")
        );
        assert_eq!(r.calls[1].args, "*** Begin Patch\n*** End Patch\n");
        assert_eq!(
            (r.calls[2].id.as_str(), r.calls[2].name.as_str()),
            ("call_fx_3", "local_shell_call")
        );
        let action: Value = serde_json::from_str(&r.calls[2].args).unwrap();
        assert_eq!(action, json!({"type": "exec", "command": ["ls"]}));
        assert_eq!(r.text, None);
    }

    /// `response.failed` сохраняет вывод и расход, но остаётся `partial` с причиной `failed`;
    /// `response.incomplete` — завершённый ответ с причиной из `incomplete_details`.
    #[test]
    fn responses_failed_and_incomplete() {
        let item = "event: response.output_item.done\n\
                    data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Часть ответа\"}]}}\n\n";
        let failed = format!(
            "{item}event: response.failed\n\
             data: {{\"type\":\"response.failed\",\"response\":{{\"status\":\"failed\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":3}}}}}}\n\n"
        );
        let r = feed(Agent::Codex, SSE, failed.as_bytes(), 11, true);
        assert!(r.partial);
        assert_eq!(r.stop.as_deref(), Some("failed"));
        assert_eq!(r.text.as_deref(), Some("Часть ответа"));
        assert_eq!(r.usage.output, 3);

        let incomplete = format!(
            "{item}event: response.incomplete\n\
             data: {{\"type\":\"response.incomplete\",\"response\":{{\"status\":\"incomplete\",\"incomplete_details\":{{\"reason\":\"max_output_tokens\"}},\"usage\":{{\"input_tokens\":10,\"output_tokens\":3}}}}}}\n\n"
        );
        let r = feed(Agent::Codex, SSE, incomplete.as_bytes(), 11, true);
        assert!(!r.partial);
        assert_eq!(r.stop.as_deref(), Some("max_output_tokens"));
        assert_eq!(r.text.as_deref(), Some("Часть ответа"));
        assert_eq!(r.usage.output, 3);
    }
}
