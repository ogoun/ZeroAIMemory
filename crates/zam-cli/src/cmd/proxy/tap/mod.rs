//! Разбор копии ответа API модели (M9.1 §7.4): текст, вызовы инструментов, usage, квота, причина
//! остановки. Ответ агенту не меняется: [`ProtoTap`] получает копию каждого куска ([`Tap`]) уже
//! после того, как кусок ушёл клиенту.
//!
//! - **Протокол — по агенту:** Claude Code — Anthropic Messages ([`anthropic`]), Codex — OpenAI
//!   Responses ([`responses`]), Kimi Code — Chat Completions ([`chat`]).
//! - **Тело:** `text/event-stream` без сжатия разбирается потоком ([`sse`]); JSON (`Content-Type`
//!   с `json`) и сжатый ответ копятся до конца и распаковываются [`super::decode`] с пределом
//!   `max_copy`. Без `Content-Type` или с другим типом вид тела определяется по его началу
//!   ([`sniff`]): Codex по входу ChatGPT шлёт поток SSE без `Content-Type` (поправка 0.0.37-m9.1.1,
//!   i:01M9D9P8JEEN49YWSBQSGZ01NM). Не SSE и не JSON (страница прокси, пустое тело) — не
//!   разбирается.
//! - **`partial`** — разбор не завершён:
//!   - данные события или тело — не JSON;
//!   - сжатие не поддерживается (`br`) или сжатая копия повреждена;
//!   - копия больше `max_copy`;
//!   - тело оборвалось, поток кончился посреди события или без завершающего события протокола
//!     (в том числе после события ошибки). Обрыв после завершающего события — не `partial`;
//!   - ответ — от посредника, а не от API (сбой до ответа);
//!   - ответ 2xx — не SSE и не JSON: расход не разобран, нулевой расход шага не верен.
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
use super::http::header;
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

/// Вид тела ответа.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Sse,
    Json,
    /// Не протокол модели: страница прокси, текст, пустое тело.
    Other,
}

/// Сколько байт начала тела без сжатия ждать вида [`sniff`]; дальше — [`Form::Other`].
const SNIFF_MAX: usize = 4096;

/// Вид тела по началу `head` (тип не дан заголовком). Пробелы и BOM UTF-8 в начале
/// пропускаются; `{` или `[` — JSON; комментарий `:` или поле SSE (`event:`, `data:`, `id:`,
/// `retry:`) — SSE; иначе — не протокол. Байт мало для решения — `None`, если тело не кончилось
/// (`end`).
fn sniff(head: &[u8], end: bool) -> Option<Form> {
    const BOM: &[u8] = b"\xEF\xBB\xBF";
    const FIELDS: [&[u8]; 4] = [b"event:", b"data:", b"id:", b"retry:"];
    let undecided = || (end || head.len() >= SNIFF_MAX).then_some(Form::Other);
    if head.len() < BOM.len() && BOM.starts_with(head) && !head.is_empty() {
        return undecided();
    }
    let body = head.strip_prefix(BOM).unwrap_or(head);
    let Some(at) = body.iter().position(|b| !b.is_ascii_whitespace()) else {
        return undecided();
    };
    let rest = &body[at..];
    match rest[0] {
        b'{' | b'[' => return Some(Form::Json),
        b':' => return Some(Form::Sse),
        _ => {}
    }
    if FIELDS.iter().any(|f| rest.starts_with(f)) {
        return Some(Form::Sse);
    }
    if FIELDS.iter().any(|f| f.starts_with(rest)) {
        return undecided();
    }
    Some(Form::Other)
}

/// Тело ответа в разборе.
#[derive(Debug)]
enum Body {
    /// Заголовков ещё не было.
    Wait,
    /// Тип не дан заголовком, сжатия нет: начало тела копится до решения [`sniff`].
    Sniff(Vec<u8>),
    /// SSE без сжатия — разбор потоком.
    Stream(SseParser),
    /// Сжатый SSE — распаковка и разбор по мере поступления.
    CompressedStream {
        decoder: Box<decode::StreamDecoder>,
        parser: SseParser,
    },
    /// Копия копится до конца: JSON или сжатый ответ. `form` — вид после распаковки; `None` —
    /// тип не дан заголовком, вид — [`sniff`] распакованного.
    Buffer {
        bytes: Vec<u8>,
        encoding: Option<String>,
        form: Option<Form>,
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

    /// Тело не протокол модели: не разбирается; у ответа 2xx — `partial` (расход не разобран).
    fn foreign(&mut self) {
        if (200..300).contains(&self.status) {
            self.partial = true;
        }
        self.body = Body::Skip;
    }

    /// Начало тела без типа — в [`sniff`]: вид определён — разбор по нему с накопленных байт.
    fn sniffed(&mut self, head: Vec<u8>, end: bool) {
        match sniff(&head, end) {
            None => self.body = Body::Sniff(head),
            Some(Form::Other) => self.foreign(),
            Some(Form::Json) => {
                self.body = Body::Buffer {
                    bytes: head,
                    encoding: None,
                    form: Some(Form::Json),
                };
            }
            Some(Form::Sse) => {
                let mut p = SseParser::new();
                let events = p.push(&head);
                self.body = Body::Stream(p);
                self.events(events);
            }
        }
    }

    /// Накопленная копия `bytes` после конца тела: распаковка и разбор.
    fn parse_buffer(&mut self, bytes: &[u8], encoding: Option<&str>, form: Option<Form>) {
        let Ok(plain) = decode::decode(encoding, bytes, self.max_copy) else {
            self.partial = true;
            return;
        };
        let form = form.or_else(|| sniff(&plain, true)).unwrap_or(Form::Other);
        if form == Form::Other {
            self.foreign();
            return;
        }
        if form == Form::Sse {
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
        let form = if ctype.starts_with("text/event-stream") {
            Some(Form::Sse)
        } else if ctype.contains("json") {
            Some(Form::Json)
        } else {
            None
        };
        let encoding = header(headers, "content-encoding")
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("identity"));
        self.body = match (encoding, form) {
            (Some(e), _) if !decode::supported(Some(e)) => {
                self.partial = true;
                Body::Skip
            }
            (Some(e), Some(Form::Sse)) => match decode::StreamDecoder::new(e) {
                Ok(decoder) => Body::CompressedStream {
                    decoder: Box::new(decoder),
                    parser: SseParser::new(),
                },
                Err(_) => {
                    self.partial = true;
                    Body::Skip
                }
            },
            (Some(e), form) => Body::Buffer {
                bytes: Vec::new(),
                encoding: Some(e.to_string()),
                form,
            },
            (None, Some(Form::Sse)) => Body::Stream(SseParser::new()),
            (None, Some(form)) => Body::Buffer {
                bytes: Vec::new(),
                encoding: None,
                form: Some(form),
            },
            (None, None) => Body::Sniff(Vec::new()),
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
            Body::CompressedStream { decoder, parser } => {
                let plain = match decoder.push(b, self.max_copy) {
                    Ok(plain) => plain,
                    Err(_) => {
                        self.fail();
                        return;
                    }
                };
                parser.push(&plain)
            }
            Body::Buffer { bytes, .. } => {
                bytes.extend_from_slice(b);
                return;
            }
            Body::Sniff(head) => {
                let mut head = std::mem::take(head);
                head.extend_from_slice(b);
                self.sniffed(head, false);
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
        // поток дошёл до завершающего события — разбор полон: обрыв после него (Codex закрывает
        // соединение сразу после `response.completed`, хвост сверху не дочитан) — не `partial`
        // (поправка 0.0.37-m9.1.1, i:01M9DAB8N1EZQTZ20RPKQ2PZGE)
        let finished = matches!(self.body, Body::Stream(_) | Body::CompressedStream { .. })
            && self.proto.done();
        if !complete && !finished {
            self.partial = true;
        }
        let body = std::mem::replace(&mut self.body, Body::Skip);
        let body = match body {
            // тело кончилось до решения вида: решить по всему телу
            Body::Sniff(head) if complete => {
                self.sniffed(head, true);
                std::mem::replace(&mut self.body, Body::Skip)
            }
            body => body,
        };
        match body {
            Body::Wait => self.partial = true,
            Body::Skip | Body::Sniff(_) => {}
            Body::Stream(p) => {
                if !finished && (p.pending() || !self.proto.done()) {
                    self.partial = true;
                }
            }
            Body::CompressedStream {
                decoder,
                mut parser,
            } => {
                if complete {
                    match decoder.finish(self.max_copy) {
                        Ok(tail) => {
                            let events = parser.push(&tail);
                            self.events(events);
                        }
                        Err(_) => self.partial = true,
                    }
                }
                if !finished && (parser.pending() || !self.proto.done()) {
                    self.partial = true;
                }
            }
            // оборванная копия не разбирается: `partial` уже стоит
            Body::Buffer { .. } if !complete => {}
            Body::Buffer {
                bytes,
                encoding,
                form,
            } => self.parse_buffer(&bytes, encoding.as_deref(), form),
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
    const SSE_FINAL: &str =
        include_str!("../../../../tests/fixtures/proxy/anthropic_sse_final.txt");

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

    /// Сжатый SSE распаковывается потоком и даёт тот же разбор, что обычный: текст, вызовы,
    /// расход и завершение; куски сжатых байт специально не совпадают с границами событий.
    #[test]
    fn compressed_sse_gzip_and_zstd() {
        let plain = feed(Agent::Claude, SSE, SSE_FINAL.as_bytes(), 7, true);
        let gz = {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(SSE_FINAL.as_bytes()).unwrap();
            e.finish().unwrap()
        };
        let zs = zstd::encode_all(SSE_FINAL.as_bytes(), 3).unwrap();
        for (encoding, body) in [("gzip", gz), ("zstd", zs)] {
            let headers = [
                ("content-type", "text/event-stream; charset=utf-8"),
                ("content-encoding", encoding),
            ];
            let got = feed(Agent::Claude, &headers, &body, 5, true);
            assert_eq!(got, plain, "{encoding}");
            assert!(!got.partial, "{encoding}");
        }
    }

    /// Не-JSON в `data` SSE — ошибка разбора и `partial`, а не паника или нулевой полный расход.
    #[test]
    fn sse_non_json_data_partial() {
        let r = feed(
            Agent::Claude,
            SSE,
            b"event: message\ndata: definitely-not-json\n\n",
            3,
            true,
        );
        assert!(r.partial);
        assert_eq!(r.status, 200);
        assert_eq!(r.text, None);
        assert!(r.calls.is_empty());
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
    /// ответ посредника без заголовков — тоже `partial`; страница не SSE и не JSON не
    /// разбирается.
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
        // страница не SSE и не JSON: при ответе 2xx расход не разобран — `partial`; ошибка — нет
        let html = [("content-type", "text/html")];
        let r = feed(Agent::Kimi, &html, b"<html>proxy login</html>", 8, true);
        assert!(r.partial && r.text.is_none());
        let mut tap = ProtoTap::new(Agent::Kimi, COPY_MAX);
        tap.head(502, &h(&html));
        tap.chunk(b"<html>bad gateway</html>");
        tap.end(true);
        let r = tap.finish();
        assert!(!r.partial && r.text.is_none() && r.status == 502);
    }

    /// В 0.0.37-m9.1.1 (i:01M9D9P8JEEN49YWSBQSGZ01NM): вид тела без типа — по началу: пробелы и
    /// BOM пропускаются, поле SSE, разрезанное границей куска, ждёт следующих байт.
    #[test]
    fn sniff_body_form() {
        assert_eq!(sniff(b"event: response.created", false), Some(Form::Sse));
        assert_eq!(sniff(b"\xEF\xBB\xBF\r\ndata: {}", false), Some(Form::Sse));
        assert_eq!(sniff(b"\r\n\xEF\xBB\xBFdata: {}", false), Some(Form::Other));
        assert_eq!(sniff(b": keep-alive", false), Some(Form::Sse));
        assert_eq!(sniff(b"  {\"id\":1}", false), Some(Form::Json));
        assert_eq!(sniff(b"[1]", false), Some(Form::Json));
        assert_eq!(sniff(b"<html>", false), Some(Form::Other));
        assert_eq!(sniff(b"denied", false), Some(Form::Other));
        for short in [
            &b""[..],
            b"\xEF",
            b"\xEF\xBB",
            b"  ",
            b"ev",
            b"dat",
            b"retr",
        ] {
            assert_eq!(sniff(short, false), None, "{short:?}");
            assert_eq!(sniff(short, true), Some(Form::Other), "{short:?}");
        }
        assert_eq!(sniff(&[b' '; SNIFF_MAX], false), Some(Form::Other));
    }

    /// Д1 живой проверки 2026-12-09: Codex по входу ChatGPT получает поток SSE без
    /// `Content-Type` — разбор тот же, что с типом, при любой нарезке кусков (поле SSE и BOM
    /// режутся границей); запись в кэш — по срокам OpenAI (30 мин — короткий, 12 ч — долгий).
    #[test]
    fn responses_sse_without_content_type() {
        const LIVE: &str =
            include_str!("../../../../tests/fixtures/proxy/responses_sse_chatgpt.txt");
        let want = Usage {
            input_fresh: 41_250 - 39_936,
            cache_read: 39_936,
            cache_write_5m: 1000,
            cache_write_1h: 200,
            output: 410,
            reasoning: 256,
        };
        let typed = feed(Agent::Codex, SSE, LIVE.as_bytes(), LIVE.len(), true);
        assert!(!typed.partial);
        assert_eq!(typed.usage, want);
        let quota_only = [("x-codex-primary-used-percent", "12")];
        for piece in [1, 3, 7, LIVE.len()] {
            let r = feed(Agent::Codex, &quota_only, LIVE.as_bytes(), piece, true);
            assert!(!r.partial, "{piece}");
            assert_eq!(r.usage, want, "{piece}");
            assert_eq!(r.calls, typed.calls, "{piece}");
            assert_eq!(r.calls.len(), 1);
            assert_eq!(r.calls[0].name, "shell_command");
            assert_eq!(r.stop.as_deref(), Some("completed"));
            assert!(r.quota.contains_key("x-codex-primary-used-percent"));
        }
        let bom = [b"\xEF\xBB\xBF".as_slice(), LIVE.as_bytes()].concat();
        let r = feed(Agent::Codex, &[], &bom, 1, true);
        assert!(!r.partial && r.usage == want);
        // оборванный поток без типа — `partial`, разобранное до обрыва остаётся
        let cut = &LIVE.as_bytes()[..LIVE.find("event: response.completed").unwrap()];
        let r = feed(Agent::Codex, &[], cut, 5, false);
        assert!(r.partial && r.calls.len() == 1 && r.usage == Usage::default());
    }

    /// Д2 живой проверки (i:01M9DAB8N1EZQTZ20RPKQ2PZGE): клиент закрыл соединение сразу после
    /// завершающего события — передача кончилась `end(false)`, но разбор полон: не `partial`.
    /// Обрыв до завершающего события и оборванная копия JSON — `partial`, как прежде.
    #[test]
    fn closed_after_final_event_not_partial() {
        const LIVE: &str =
            include_str!("../../../../tests/fixtures/proxy/responses_sse_chatgpt.txt");
        let r = feed(Agent::Codex, SSE, LIVE.as_bytes(), 11, false);
        assert!(!r.partial);
        assert_eq!(r.usage.output, 410);
        // хвост после завершающего события оборван посреди строки — тоже не `partial`
        let tail = [LIVE.as_bytes(), b"event: keepalive\ndata: {"].concat();
        let r = feed(Agent::Codex, SSE, &tail, 11, false);
        assert!(!r.partial && r.usage.output == 410);
        let cut = &LIVE.as_bytes()[..LIVE.len() - 40];
        assert!(feed(Agent::Codex, SSE, cut, 11, false).partial);
        let json = [("content-type", "application/json")];
        assert!(feed(Agent::Claude, &json, JSON.as_bytes(), 11, false).partial);
    }

    /// Сжатый SSE разбирается по мере распаковки; при обрыве уже принятые события сохраняются.
    #[test]
    fn compressed_sse_streams_and_keeps_prefix_on_cut() {
        const LIVE: &str =
            include_str!("../../../../tests/fixtures/proxy/responses_sse_chatgpt.txt");
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(LIVE.as_bytes()).unwrap();
        let gzip = gzip.finish().unwrap();
        let zstd = zstd::encode_all(LIVE.as_bytes(), 3).unwrap();
        for (encoding, body) in [("gzip", gzip), ("zstd", zstd)] {
            let headers = [
                ("content-type", "text/event-stream"),
                ("content-encoding", encoding),
            ];
            let r = feed(Agent::Codex, &headers, &body, 7, true);
            assert!(!r.partial, "{encoding}");
            assert_eq!(r.usage.output, 410, "{encoding}");
            assert_eq!(r.calls.len(), 1, "{encoding}");
        }
        let cut = &LIVE.as_bytes()[..LIVE.find("event: response.completed").unwrap()];
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(cut).unwrap();
        let gzip = gzip.finish().unwrap();
        let headers = [
            ("content-type", "text/event-stream"),
            ("content-encoding", "gzip"),
        ];
        let r = feed(Agent::Codex, &headers, &gzip, 7, false);
        assert!(r.partial);
        assert_eq!(r.calls.len(), 1);
    }

    /// Сжатый ответ без типа: вид — по распакованному телу (JSON Anthropic в gzip).
    #[test]
    fn compressed_without_content_type() {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(JSON.as_bytes()).unwrap();
        let gz = e.finish().unwrap();
        let r = feed(Agent::Claude, &[("content-encoding", "gzip")], &gz, 7, true);
        assert!(!r.partial);
        assert_eq!(r.text.as_deref(), Some("Читаю."));
        assert_eq!(r.usage.cache_read, 2000);
        // сжатая страница без типа — не протокол: у ответа 2xx — `partial`
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b"<html>proxy</html>").unwrap();
        let gz = e.finish().unwrap();
        let r = feed(Agent::Claude, &[("content-encoding", "gzip")], &gz, 7, true);
        assert!(r.partial && r.text.is_none());
    }
}
