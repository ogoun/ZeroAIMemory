//! Разбор копии ответа API модели (M9.1 §7.4): текст, вызовы инструментов, usage, квота, причина
//! остановки. Ответ агенту не меняется: [`ProtoTap`] получает копию каждого куска ([`Tap`]) уже
//! после того, как кусок ушёл клиенту.
//!
//! - **Протокол — по агенту:** Claude Code — Anthropic Messages ([`anthropic`]), Codex — OpenAI
//!   Responses ([`responses`]), Kimi Code — Chat Completions ([`chat`]).
//! - **Тело:** `text/event-stream` без сжатия разбирается потоком ([`sse`]); JSON (`Content-Type`
//!   с `json`) и сжатый ответ копятся до конца и распаковываются [`super::decode`] с пределом
//!   `max_copy`; ответ другого типа (страница прокси, пустое тело) не разбирается.
//! - **`partial`** — разбор не завершён:
//!   - данные события или тело — не JSON;
//!   - сжатие не поддерживается (`br`) или сжатая копия повреждена;
//!   - копия больше `max_copy`;
//!   - тело оборвалось, поток кончился посреди события или без завершающего события протокола
//!     (в том числе после события ошибки);
//!   - ответ — от посредника, а не от API (сбой до ответа).
//!
//!   После ошибки разбора куски пропускаются; разобранное до неё остаётся в итоге.
//! - **Квота** — [`quota`], по заголовкам ответа. Рассуждения модели (`thinking`, `reasoning`,
//!   `reasoning_content`) не записываются.
//! - **Текст ответа** Anthropic и Chat копится только до головы шага [`TEXT_MAX`] (поправка
//!   2026-12-08): дальше куски текста пропускаются, это не `partial`. Аргументы вызовов — целиком.
//!   Событие Responses держится целиком в пределах `max_copy`.
mod anthropic;
mod chat;
pub mod quota;
mod responses;
pub mod sse;

use serde_json::Value;
use zam_core::proxy::limits::ANSWER_MAX;
use zam_core::proxy::{Quota, Usage};

use self::quota::quota_from_headers;
use self::sse::{SseEvent, SseParser};
use super::decode;
use super::upstream::Tap;
use crate::cmd::hook::Agent;
use crate::cmd::hook::snapshot::MASK_MARGIN;

/// Предел копии ответа для разбора (сжатой и распакованной), байт (§7.4).
pub const COPY_MAX: usize = 32 * 1024 * 1024;

/// Предел текста ответа в разборе Anthropic и Chat, байт: шаг берёт только голову
/// `ANSWER_MAX + MASK_MARGIN` (`step::masked`), дальше текст не копится — память разбора не
/// растёт с длиной ответа (§7.4, поправка 2026-12-08, i:01M9B3B7BMEQHB2TWPZSPPYNYS).
const TEXT_MAX: usize = ANSWER_MAX + MASK_MARGIN;

/// Счёт текста ответа до [`TEXT_MAX`] байт — один на все блоки текста ответа.
#[derive(Debug, Default)]
struct TextCap {
    /// Байт текста принято; после обрезки — [`TEXT_MAX`].
    used: usize,
}

impl TextCap {
    /// Дописать `add` к `dst`, пока весь текст не больше [`TEXT_MAX`]: кусок сверх предела
    /// режется по границе символа UTF-8, после обрезки не дописывается ничего — итог остаётся
    /// началом полного текста (тем же, что `step::masked` взял бы из полного).
    fn push(&mut self, dst: &mut String, add: &str) {
        let room = TEXT_MAX - self.used;
        if add.len() <= room {
            dst.push_str(add);
            self.used += add.len();
        } else {
            dst.push_str(&add[..add.floor_char_boundary(room)]);
            self.used = TEXT_MAX;
        }
    }
}

/// Вызов инструмента из ответа модели: id вызова, имя, аргументы как пришли (JSON или текст).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallOut {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Итог разбора копии ответа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapResult {
    /// Текст ответа модели; нет текста — `None`.
    pub text: Option<String>,
    /// Вызовы инструментов по порядку ответа.
    pub calls: Vec<ToolCallOut>,
    /// Расход; полей, которых протокол не дал, — 0.
    pub usage: Usage,
    /// Квота из заголовков ответа.
    pub quota: Quota,
    /// Причина остановки: `stop_reason` Anthropic, `finish_reason` Chat, у Responses — причина
    /// `incomplete_details` или `status`; событие ошибки в потоке — `error`.
    pub stop: Option<String>,
    /// Разбор не завершён (модуль).
    pub partial: bool,
    /// Код ответа; заголовков не было — 0.
    pub status: u16,
}

/// Данные ответа не разбираются: не JSON или не та форма.
#[derive(Debug)]
struct Malformed;

/// Итог разбора протокола — без квоты, статуса и `partial`.
#[derive(Debug, Default)]
struct Parsed {
    text: Option<String>,
    calls: Vec<ToolCallOut>,
    usage: Usage,
    stop: Option<String>,
}

/// Разбор протокола агента.
#[derive(Debug)]
enum Proto {
    Anthropic(anthropic::Anthropic),
    Responses(responses::Responses),
    Chat(chat::Chat),
}

impl Proto {
    fn for_agent(agent: Agent) -> Proto {
        match agent {
            Agent::Claude => Proto::Anthropic(anthropic::Anthropic::default()),
            Agent::Codex => Proto::Responses(responses::Responses::default()),
            Agent::Kimi => Proto::Chat(chat::Chat::default()),
        }
    }

    /// Событие потока SSE.
    fn event(&mut self, ev: &SseEvent) -> Result<(), Malformed> {
        match self {
            Proto::Anthropic(p) => p.event(ev),
            Proto::Responses(p) => p.event(ev),
            Proto::Chat(p) => p.event(ev),
        }
    }

    /// Ответ JSON целиком.
    fn json(&mut self, v: &Value) -> Result<(), Malformed> {
        match self {
            Proto::Anthropic(p) => p.json(v),
            Proto::Responses(p) => p.json(v),
            Proto::Chat(p) => p.json(v),
        }
    }

    /// Поток дошёл до завершающего события протокола.
    fn done(&self) -> bool {
        match self {
            Proto::Anthropic(p) => p.done(),
            Proto::Responses(p) => p.done(),
            Proto::Chat(p) => p.done(),
        }
    }

    fn finish(self) -> Parsed {
        match self {
            Proto::Anthropic(p) => p.finish(),
            Proto::Responses(p) => p.finish(),
            Proto::Chat(p) => p.finish(),
        }
    }
}

/// Тело ответа в разборе.
#[derive(Debug)]
enum Body {
    /// Заголовков ещё не было.
    Wait,
    /// SSE без сжатия — разбор потоком.
    Stream(SseParser),
    /// Копия копится до конца: JSON или сжатый ответ (`sse` — после распаковки это поток SSE).
    Buffer {
        bytes: Vec<u8>,
        encoding: Option<String>,
        sse: bool,
    },
    /// Разбирать нечего или разбор прерван.
    Skip,
}

/// Отвод копии ответа с разбором протокола агента (модуль).
#[derive(Debug)]
pub struct ProtoTap {
    agent: Agent,
    max_copy: usize,
    status: u16,
    quota: Quota,
    proto: Proto,
    body: Body,
    /// Байт копии получено.
    copied: usize,
    partial: bool,
    ended: bool,
}

impl ProtoTap {
    /// Отвод для ответа агенту `agent`; копия больше `max_copy` байт ([`COPY_MAX`]) не
    /// разбирается — `partial`.
    pub fn new(agent: Agent, max_copy: usize) -> ProtoTap {
        ProtoTap {
            agent,
            max_copy,
            status: 0,
            quota: Quota::new(),
            proto: Proto::for_agent(agent),
            body: Body::Wait,
            copied: 0,
            partial: false,
            ended: false,
        }
    }

    /// Итог разбора. Без [`Tap::end`] ответ считается оборванным **[решение исполнителя M9.1]**.
    pub fn finish(mut self) -> TapResult {
        if !self.ended {
            self.end(false);
        }
        let Parsed {
            text,
            calls,
            usage,
            stop,
        } = self.proto.finish();
        TapResult {
            text,
            calls,
            usage,
            quota: self.quota,
            stop,
            partial: self.partial,
            status: self.status,
        }
    }

    /// Ошибка разбора: дальше куски не разбираются.
    fn fail(&mut self) {
        self.partial = true;
        self.body = Body::Skip;
    }

    /// События потока SSE — в разбор протокола; ошибка — [`ProtoTap::fail`].
    fn events(&mut self, events: Vec<SseEvent>) {
        for ev in events {
            if self.proto.event(&ev).is_err() {
                self.fail();
                return;
            }
        }
    }

    /// Накопленная копия `bytes` после конца тела: распаковка и разбор.
    fn parse_buffer(&mut self, bytes: &[u8], encoding: Option<&str>, sse: bool) {
        let Ok(plain) = decode::decode(encoding, bytes, self.max_copy) else {
            self.partial = true;
            return;
        };
        if sse {
            let mut p = SseParser::new();
            let events = p.push(&plain);
            self.events(events);
            if p.pending() || !self.proto.done() {
                self.partial = true;
            }
            return;
        }
        match serde_json::from_slice::<Value>(&plain) {
            Ok(v) if self.proto.json(&v).is_ok() => {}
            _ => self.partial = true,
        }
    }
}

/// Значение заголовка `name` (регистр имени не важен), без пробелов по краям.
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

impl Tap for ProtoTap {
    fn head(&mut self, status: u16, headers: &[(String, String)]) {
        if !matches!(self.body, Body::Wait) || self.ended {
            return;
        }
        self.status = status;
        self.quota = quota_from_headers(self.agent, headers);
        let ctype = header(headers, "content-type")
            .unwrap_or("")
            .to_ascii_lowercase();
        let sse = ctype.starts_with("text/event-stream");
        let json = !sse && ctype.contains("json");
        let encoding = header(headers, "content-encoding")
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("identity"));
        self.body = match encoding {
            _ if !sse && !json => Body::Skip,
            Some(e) if !decode::supported(Some(e)) => {
                self.partial = true;
                Body::Skip
            }
            Some(e) => Body::Buffer {
                bytes: Vec::new(),
                encoding: Some(e.to_string()),
                sse,
            },
            None if sse => Body::Stream(SseParser::new()),
            None => Body::Buffer {
                bytes: Vec::new(),
                encoding: None,
                sse: false,
            },
        };
    }

    fn chunk(&mut self, b: &[u8]) {
        if self.ended || matches!(self.body, Body::Wait | Body::Skip) {
            return;
        }
        self.copied = self.copied.saturating_add(b.len());
        if self.copied > self.max_copy {
            self.fail();
            return;
        }
        let events = match &mut self.body {
            Body::Stream(p) => p.push(b),
            Body::Buffer { bytes, .. } => {
                bytes.extend_from_slice(b);
                return;
            }
            Body::Wait | Body::Skip => return,
        };
        self.events(events);
    }

    fn end(&mut self, complete: bool) {
        if self.ended {
            return;
        }
        self.ended = true;
        if !complete {
            self.partial = true;
        }
        match std::mem::replace(&mut self.body, Body::Skip) {
            Body::Wait => self.partial = true,
            Body::Skip => {}
            Body::Stream(p) => {
                if p.pending() || !self.proto.done() {
                    self.partial = true;
                }
            }
            // оборванная копия не разбирается: `partial` уже стоит
            Body::Buffer { .. } if !complete => {}
            Body::Buffer {
                bytes,
                encoding,
                sse,
            } => self.parse_buffer(&bytes, encoding.as_deref(), sse),
        }
    }
}

/// JSON данных события SSE; не JSON — [`Malformed`].
fn event_json(ev: &SseEvent) -> Result<Value, Malformed> {
    serde_json::from_str(&ev.data).map_err(|_| Malformed)
}

/// Строка по указателю JSON `ptr`.
fn str_at<'a>(v: &'a Value, ptr: &str) -> Option<&'a str> {
    v.pointer(ptr).and_then(Value::as_str)
}

/// Число по указателю JSON `ptr`.
fn num_opt(v: &Value, ptr: &str) -> Option<u64> {
    v.pointer(ptr).and_then(Value::as_u64)
}

/// Число по указателю JSON `ptr`; нет или не целое неотрицательное — 0.
fn num(v: &Value, ptr: &str) -> u64 {
    num_opt(v, ptr).unwrap_or(0)
}

/// Пустой текст — `None`.
fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Тип `text/event-stream` для тестов протоколов.
#[cfg(test)]
const SSE: &[(&str, &str)] = &[("Content-Type", "text/event-stream; charset=utf-8")];

/// Ответ `body` агенту `agent` со статусом 200 и заголовками `headers` — в [`ProtoTap`] кусками по
/// `piece` байт, затем `end(complete)` и итог.
#[cfg(test)]
fn feed(
    agent: Agent,
    headers: &[(&str, &str)],
    body: &[u8],
    piece: usize,
    complete: bool,
) -> TapResult {
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    let mut tap = ProtoTap::new(agent, COPY_MAX);
    tap.head(200, &headers);
    for c in body.chunks(piece.max(1)) {
        tap.chunk(c);
    }
    tap.end(complete);
    tap.finish()
}

/// Куски текста ответа суммарно больше `cap` на несколько КиБ: «x», затем кириллица (2 байта на
/// символ) — граница `cap` приходится посреди символа. Сразу за куском с границей — «.» (1 байт):
/// дописанная после обрезки, она сделала бы текст не началом полного.
#[cfg(test)]
fn long_text_pieces(cap: usize) -> Vec<String> {
    let mut pieces = vec!["x".to_string()];
    while pieces.iter().map(String::len).sum::<usize>() < cap {
        pieces.push("ж".repeat(512));
    }
    pieces.push(".".to_string());
    pieces.extend((0..4).map(|_| "щ".repeat(512)));
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const JSON: &str = include_str!("../../../../tests/fixtures/proxy/anthropic_json.json");

    /// §7.4: ответ Anthropic JSON в gzip (кусками) распакован копией и разобран: текст, вызов с
    /// входом целиком, причина, usage (запись в кэш без разбивки — 5 мин), квота, статус.
    #[test]
    fn json_response_gzip() {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(JSON.as_bytes()).unwrap();
        let gz = e.finish().unwrap();
        let headers = [
            ("content-type", "application/json"),
            ("Content-Encoding", "gzip"),
            ("anthropic-ratelimit-unified-status", "allowed"),
        ];
        let r = feed(Agent::Claude, &headers, &gz, 5, true);
        assert!(!r.partial);
        assert_eq!(r.status, 200);
        assert_eq!(r.text.as_deref(), Some("Читаю."));
        assert_eq!(r.calls.len(), 1);
        assert_eq!(r.calls[0].id, "toolu_fx_2");
        assert_eq!(r.calls[0].name, "Grep");
        let args: Value = serde_json::from_str(&r.calls[0].args).unwrap();
        assert_eq!(args, serde_json::json!({"pattern": "fn main"}));
        assert_eq!(r.stop.as_deref(), Some("tool_use"));
        assert_eq!(
            r.usage,
            Usage {
                input_fresh: 30,
                cache_read: 2000,
                cache_write_5m: 100,
                output: 15,
                ..Usage::default()
            }
        );
        assert_eq!(
            r.quota
                .get("anthropic-ratelimit-unified-status")
                .map(String::as_str),
            Some("allowed")
        );
        // тот же ответ без сжатия
        let plain = feed(Agent::Claude, &headers[..1], JSON.as_bytes(), 64, true);
        assert_eq!(
            (plain.text, plain.calls, plain.usage),
            (r.text, r.calls, r.usage)
        );
    }

    /// §7.4, план M9.1: `Content-Encoding: br` не распаковывается — `partial`, статус и квота
    /// есть, текста и расхода нет.
    #[test]
    fn br_response_partial() {
        let headers = [
            ("content-type", "application/json"),
            ("content-encoding", "br"),
            ("anthropic-ratelimit-unified-status", "allowed"),
        ];
        let r = feed(Agent::Claude, &headers, JSON.as_bytes(), 16, true);
        assert!(r.partial);
        assert_eq!(r.status, 200);
        assert_eq!(r.text, None);
        assert!(r.calls.is_empty());
        assert_eq!(r.usage, Usage::default());
        assert_eq!(r.quota.len(), 1);
    }

    /// Копия больше `max_copy` — `partial`, дальнейшие куски не разбираются; ответ не JSON или
    /// ответ посредника без заголовков — тоже `partial`; страница не SSE и не JSON — не
    /// разбирается и не `partial`.
    #[test]
    fn copy_limit_and_foreign_bodies() {
        let h = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect()
        };
        let mut tap = ProtoTap::new(Agent::Claude, 64);
        tap.head(200, &h(&[("content-type", "application/json")]));
        tap.chunk(&JSON.as_bytes()[..60]);
        tap.chunk(&JSON.as_bytes()[60..]);
        tap.end(true);
        let r = tap.finish();
        assert!(r.partial && r.text.is_none());
        let r = feed(
            Agent::Codex,
            &[("content-type", "application/json")],
            b"{oops",
            3,
            true,
        );
        assert!(r.partial);
        let mut tap = ProtoTap::new(Agent::Kimi, COPY_MAX);
        tap.head(502, &[]);
        tap.end(false);
        let r = tap.finish();
        assert!(r.partial);
        assert_eq!(r.status, 502);
        let html = [("content-type", "text/html")];
        let r = feed(Agent::Kimi, &html, b"<html>bad gateway</html>", 8, true);
        assert!(!r.partial && r.text.is_none());
    }
}
