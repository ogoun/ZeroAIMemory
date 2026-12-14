//! Chat Completions — ответ Kimi Code (M9.1 §7.4).
//!
//! - **Поток:** куски `chat.completion.chunk`, конец — `data: [DONE]`. Из первого варианта ответа
//!   (`choices[].index` = 0): `delta.content` — текст; `delta.tool_calls` — вызовы по `index`: id
//!   и имя — из первого куска вызова, `function.arguments` склеиваются; `finish_reason` —
//!   причина остановки. `reasoning_content` не записывается.
//! - **Текст** — не длиннее [`super::TEXT_MAX`] (поправка 2026-12-08): дальше куски текста
//!   пропускаются; аргументы вызовов — целиком.
//! - **Расход** — в последнем куске: `usage` куска (OpenAI, `stream_options.include_usage`) или
//!   `choices[].usage` (Moonshot). `prompt_tokens` включает кэш: свежий вход = `prompt_tokens` −
//!   `cached_tokens` (вверху `usage` или в `prompt_tokens_details`); `completion_tokens`,
//!   `completion_tokens_details.reasoning_tokens`. Записи в кэш у протокола нет — 0.
//! - **Конец потока** — `[DONE]` или причина остановки вместе с расходом (поставщик без
//!   `[DONE]`) **[решение исполнителя M9.1]**; иначе разбор не завершён. Кусок с объектом `error`
//!   — причина `error`.
//! - **JSON:** `choices[].message` (`content`, `tool_calls`), `finish_reason`, `usage`.
use std::collections::BTreeMap;

use serde_json::Value;
use zam_core::proxy::Usage;

use super::{
    Malformed, Parsed, SseEvent, TextCap, ToolCallOut, event_json, non_empty, num, num_opt, str_at,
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
    /// Счёт текста: не больше головы шага.
    cap: TextCap,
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
                    self.cap.push(&mut self.text, t);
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
                    self.cap.push(&mut self.text, t);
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
    use super::super::{SSE, feed, long_text_pieces};
    use crate::cmd::hook::Agent;
    use crate::cmd::hook::snapshot::MASK_MARGIN;
    use serde_json::{Value, json};
    use zam_core::proxy::Usage;
    use zam_core::proxy::limits::ANSWER_MAX;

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

    /// Поставщик без `[DONE]`: причина остановки и расход уже есть, поэтому поток завершён и не
    /// считается оборванным; итог совпадает с обычной фикстурой.
    #[test]
    fn chat_without_done_marker_complete() {
        let without = FINAL.replace("data: [DONE]\n\n", "");
        assert_ne!(without, FINAL);
        let r = feed(Agent::Kimi, SSE, without.as_bytes(), 8, true);
        assert!(!r.partial);
        assert_eq!(r.stop.as_deref(), Some("stop"));
        assert_eq!(r.text.as_deref(), Some("Итого 16."));
        assert_eq!(r.usage.output, 500);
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

    /// §7.4, поправка 2026-12-08 (i:01M9B3B7BMEQHB2TWPZSPPYNYS): `delta.content` копится только
    /// до головы шага `ANSWER_MAX + MASK_MARGIN`, обрезка — посреди двухбайтового символа по его
    /// границе, дальше куски текста пропускаются; итог — начало полного текста, не `partial`;
    /// расход, причина и вызов после длинного текста с аргументами целиком (длиннее предела) — на
    /// месте. То же у ответа JSON.
    #[test]
    fn chat_text_capped_at_answer_head() {
        let cap = ANSWER_MAX + MASK_MARGIN;
        let pieces = long_text_pieces(cap);
        let full = pieces.concat();
        assert!(full.len() > cap + 4096 && !full.is_char_boundary(cap));
        let chunk = |c: Value| format!("data: {c}\n\n");
        let delta = |d: Value| chunk(json!({"choices": [{"index": 0, "delta": d}]}));
        let mut body: String = pieces
            .iter()
            .map(|t| delta(json!({"content": t})))
            .collect();
        let args = json!({"path": "a.rs", "content": "y".repeat(cap)}).to_string();
        let (a, b) = args.split_at(args.len() / 2);
        body += &delta(
            json!({"tool_calls": [{"index": 0, "id": "call_fx_k9", "type": "function",
            "function": {"name": "WriteFile", "arguments": a}}]}),
        );
        body += &delta(json!({"tool_calls": [{"index": 0, "function": {"arguments": b}}]}));
        let usage = json!({"prompt_tokens": 900, "completion_tokens": 9000, "cached_tokens": 100});
        body += &chunk(json!({"choices": [{"index": 0, "delta": {},
            "finish_reason": "tool_calls"}], "usage": usage}));
        body += "data: [DONE]\n\n";
        let want = Usage {
            input_fresh: 800,
            cache_read: 100,
            output: 9000,
            ..Usage::default()
        };
        for piece in [body.len(), 4096, 7] {
            let r = feed(Agent::Kimi, SSE, body.as_bytes(), piece, true);
            // `String` — всегда валидный UTF-8: срез посреди символа упал бы паникой
            let text = r.text.as_deref().unwrap();
            assert!(text.len() <= cap && full.starts_with(text), "{piece}");
            assert_eq!(text.len(), cap - 1, "{piece}");
            assert!(!r.partial, "{piece}");
            assert_eq!(r.stop.as_deref(), Some("tool_calls"));
            assert_eq!(r.usage, want, "{piece}");
            assert_eq!(r.calls.len(), 1, "{piece}");
            let c = &r.calls[0];
            assert_eq!(
                (c.id.as_str(), c.name.as_str()),
                ("call_fx_k9", "WriteFile")
            );
            assert_eq!(c.args, args, "{piece}");
        }
        let call = json!({"id": "call_fx_k9", "type": "function",
            "function": {"name": "WriteFile", "arguments": args}});
        let j = json!({"choices": [{"index": 0, "finish_reason": "tool_calls",
            "message": {"content": full, "tool_calls": [call]}}], "usage": usage});
        let headers = [("content-type", "application/json")];
        let r = feed(Agent::Kimi, &headers, j.to_string().as_bytes(), 4096, true);
        let text = r.text.as_deref().unwrap();
        assert!(text.len() == cap - 1 && full.starts_with(text) && !r.partial);
        assert_eq!(r.calls[0].args, args);
    }
}
