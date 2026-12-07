//! Chat Completions — ответ Kimi Code (M9.1 §7.4).
//!
//! - **Поток:** куски `chat.completion.chunk`, конец — `data: [DONE]`. Из первого варианта ответа
//!   (`choices[].index` = 0): `delta.content` — текст; `delta.tool_calls` — вызовы по `index`: id
//!   и имя — из первого куска вызова, `function.arguments` склеиваются; `finish_reason` —
//!   причина остановки. `reasoning_content` не записывается.
//! - **Расход** — в последнем куске: `usage` куска (OpenAI, `stream_options.include_usage`) или
//!   `choices[].usage` (Moonshot). `prompt_tokens` включает кэш: свежий вход = `prompt_tokens` −
//!   `cached_tokens` (вверху `usage` или в `prompt_tokens_details`); `completion_tokens`,
//!   `completion_tokens_details.reasoning_tokens`. Записи в кэш у протокола нет — 0.
//! - **Конец потока** — `[DONE]` или причина остановки вместе с расходом (поставщик без
//!   `[DONE]`); иначе разбор не завершён. Кусок с объектом `error` — причина `error`.
//! - **JSON:** `choices[].message` (`content`, `tool_calls`), `finish_reason`, `usage`.
use std::collections::BTreeMap;

use serde_json::Value;
use zam_core::proxy::Usage;

use super::{
    Malformed, Parsed, SseEvent, ToolCallOut, event_json, non_empty, num, num_opt, str_at,
};

/// Вызов, собираемый из кусков.
#[derive(Debug, Default)]
struct CallParts {
    id: String,
    name: String,
    args: String,
}

/// Разбор ответа Chat Completions.
#[derive(Debug, Default)]
pub(super) struct Chat {
    text: String,
    /// Вызовы по `index`.
    calls: BTreeMap<u64, CallParts>,
    usage: Option<Usage>,
    stop: Option<String>,
    /// Пришёл `[DONE]` (или ответ JSON).
    done: bool,
}

/// Расход из `usage` (модуль).
fn usage(u: &Value) -> Usage {
    let prompt = num(u, "/prompt_tokens");
    let cached = num_opt(u, "/cached_tokens")
        .or_else(|| num_opt(u, "/prompt_tokens_details/cached_tokens"))
        .unwrap_or(0);
    Usage {
        input_fresh: prompt.saturating_sub(cached),
        cache_read: cached,
        output: num(u, "/completion_tokens"),
        reasoning: num(u, "/completion_tokens_details/reasoning_tokens"),
        ..Usage::default()
    }
}

/// Первый вариант ответа (`index` = 0; без `index` — тоже).
fn first_choice(v: &Value) -> impl Iterator<Item = &Value> {
    v.get("choices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| num(c, "/index") == 0)
}

/// Объект расхода по ключу `key` у `v`.
fn usage_at(v: &Value, key: &str) -> Option<Usage> {
    v.get(key).filter(|u| u.is_object()).map(usage)
}

impl Chat {
    pub(super) fn event(&mut self, ev: &SseEvent) -> Result<(), Malformed> {
        if ev.data.trim() == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let v = event_json(ev)?;
        if !v.is_object() {
            return Err(Malformed);
        }
        if v.get("error").is_some_and(Value::is_object) {
            self.stop = Some("error".to_string());
        }
        for c in first_choice(&v) {
            if let Some(d) = c.get("delta") {
                if let Some(t) = str_at(d, "/content") {
                    self.text.push_str(t);
                }
                let deltas = d.get("tool_calls").and_then(Value::as_array);
                for tc in deltas.into_iter().flatten() {
                    let call = self.calls.entry(num(tc, "/index")).or_default();
                    if let Some(id) = str_at(tc, "/id").filter(|s| !s.is_empty()) {
                        call.id = id.to_string();
                    }
                    if let Some(n) = str_at(tc, "/function/name").filter(|s| !s.is_empty()) {
                        call.name = n.to_string();
                    }
                    if let Some(a) = str_at(tc, "/function/arguments") {
                        call.args.push_str(a);
                    }
                }
            }
            if let Some(f) = str_at(c, "/finish_reason") {
                self.stop = Some(f.to_string());
            }
            if let Some(u) = usage_at(c, "usage") {
                self.usage = Some(u);
            }
        }
        if let Some(u) = usage_at(&v, "usage") {
            self.usage = Some(u);
        }
        Ok(())
    }

    pub(super) fn json(&mut self, v: &Value) -> Result<(), Malformed> {
        if !v.is_object() {
            return Err(Malformed);
        }
        for c in first_choice(v) {
            if let Some(m) = c.get("message") {
                if let Some(t) = str_at(m, "/content") {
                    self.text.push_str(t);
                }
                let tcs = m.get("tool_calls").and_then(Value::as_array);
                for (i, tc) in (0u64..).zip(tcs.into_iter().flatten()) {
                    let s = |k: &str| str_at(tc, k).unwrap_or("").to_string();
                    let call = CallParts {
                        id: s("/id"),
                        name: s("/function/name"),
                        args: s("/function/arguments"),
                    };
                    self.calls.insert(i, call);
                }
            }
            if let Some(f) = str_at(c, "/finish_reason") {
                self.stop = Some(f.to_string());
            }
        }
        if let Some(u) = usage_at(v, "usage") {
            self.usage = Some(u);
        }
        self.done = true;
        Ok(())
    }

    pub(super) fn done(&self) -> bool {
        self.done || (self.stop.is_some() && self.usage.is_some())
    }

    pub(super) fn finish(self) -> Parsed {
        let calls = self
            .calls
            .into_values()
            .map(|c| ToolCallOut {
                id: c.id,
                name: c.name,
                args: c.args,
            })
            .collect();
        Parsed {
            text: non_empty(self.text),
            calls,
            usage: self.usage.unwrap_or_default(),
            stop: self.stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SSE, feed};
    use crate::cmd::hook::Agent;
    use zam_core::proxy::Usage;

    const FINAL: &str = include_str!("../../../../tests/fixtures/proxy/chat_sse_final.txt");
    const TOOL: &str = include_str!("../../../../tests/fixtures/proxy/chat_sse_tool.txt");
    const CUT: &str = include_str!("../../../../tests/fixtures/proxy/chat_sse_truncated.txt");

    /// §7.4: свежий вход = `prompt_tokens` − `cached_tokens`; то же при
    /// `prompt_tokens_details.cached_tokens` и при расходе внутри варианта ответа (Moonshot);
    /// `reasoning_content` не в тексте.
    #[test]
    fn chat_usage_sse() {
        let want = Usage {
            input_fresh: 2000,
            cache_read: 6000,
            output: 500,
            ..Usage::default()
        };
        let details = FINAL.replace(
            "\"cached_tokens\":6000",
            "\"prompt_tokens_details\":{\"cached_tokens\":6000}",
        );
        assert_ne!(details, FINAL);
        for body in [FINAL, details.as_str()] {
            let r = feed(Agent::Kimi, SSE, body.as_bytes(), 10, true);
            assert_eq!(r.usage, want);
            assert_eq!(r.text.as_deref(), Some("Итого 16."));
            assert_eq!(r.stop.as_deref(), Some("stop"));
            assert!(r.calls.is_empty() && !r.partial);
        }
        let moonshot = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"},\
                        \"finish_reason\":\"stop\",\"usage\":{\"prompt_tokens\":8000,\
                        \"completion_tokens\":500,\"cached_tokens\":6000}}]}\n\ndata: [DONE]\n\n";
        let r = feed(Agent::Kimi, SSE, moonshot.as_bytes(), 4, true);
        assert_eq!(r.usage, want);
        assert!(!r.partial);
    }

    /// §7.4: `delta.tool_calls` по `index` собираются в один вызов (id и имя — из первого куска,
    /// аргументы — из трёх); второй индекс — второй вызов.
    #[test]
    fn chat_tool_calls_deltas() {
        let r = feed(Agent::Kimi, SSE, TOOL.as_bytes(), 17, true);
        assert!(!r.partial);
        assert_eq!(r.calls.len(), 2);
        assert_eq!(r.calls[0].id, "call_fx_k1");
        assert_eq!(r.calls[0].name, "ReadFile");
        assert_eq!(r.calls[0].args, "{\"path\":\"a.rs\"}");
        assert_eq!(
            (r.calls[1].id.as_str(), r.calls[1].name.as_str()),
            ("call_fx_k2", "Shell")
        );
        assert_eq!(r.calls[1].args, "{\"command\":\"ls\"}");
        assert_eq!(r.stop.as_deref(), Some("tool_calls"));
        assert_eq!(r.text.as_deref(), Some("Смотрю."));
        assert_eq!(
            r.usage,
            Usage {
                input_fresh: 900,
                output: 40,
                ..Usage::default()
            }
        );
    }

    /// §7.4: поток оборван посреди события (тело при этом «полное» или оборвано) — `partial`,
    /// расход нулевой; текст до обрыва остаётся.
    #[test]
    fn chat_truncated_partial() {
        for complete in [true, false] {
            let r = feed(Agent::Kimi, SSE, CUT.as_bytes(), 6, complete);
            assert!(r.partial, "{complete}");
            assert_eq!(r.usage, Usage::default());
            assert_eq!(r.text.as_deref(), Some("Начало"));
            assert_eq!(r.stop, None);
        }
    }
}
