//! Передача запроса агента вверх, к API модели (M9.1 §7.2, §10.1, §12).
//!
//! - **Агент ureq** ([`upstream_agent`]): соединение — 30 с, общего срока на ответ нет (потоки
//!   SSE идут минутами), перенаправления выключены, статус не превращается в ошибку. ureq собран
//!   без фич распаковки: байты ответа идут как пришли. Свои заголовки ureq не добавляет
//!   (`User-Agent`, `Accept`, `Accept-Encoding` — только от клиента). Прокси агента (CONNECT, в том
//!   числе для `http://`) и `NO_PROXY` выбирает [`super::net`].
//! - **Срок отправки** **[решение исполнителя M9.1]** (рецензия задачи 2, M1): каждая запись вверх
//!   (заголовки, кусок тела) — не дольше [`SEND_IDLE`] (60 с, как запись клиенту в приёме), то есть
//!   срок простоя, а не общий: общий срок на тело (`timeout_send_body` ureq) оборвал бы длинное
//!   тело Codex (десятки МиБ, до 256 МиБ) на медленном канале. API или прокси перестал принимать
//!   байты — передача прерывается, клиенту 502.
//! - **Запрос** ([`forward`]): заголовки как есть, кроме hop-by-hop (`Connection` и названные в
//!   нём, `Keep-Alive`, `Proxy-*`, `TE`, `Trailer`, `Transfer-Encoding`, `Upgrade`); `Host` —
//!   вышестоящий, `Content-Length` пересчитывается, `Expect` не передаётся (`100 Continue` уже
//!   ответил приём). Обычный `forward` передаёт тело побайтно, включая zstd у Codex. Режим
//!   «Чистая память» может пересобрать его; при ответе API 400/422 посредник один раз отправляет
//!   исходное тело, не показывая клиенту первый ответ.
//! - **Ответ**: статус и заголовки как есть, кроме hop-by-hop; тело — потоком: каждый прочитанный
//!   кусок сразу уходит клиенту (с `Content-Length` вверху — тем же `Content-Length`, иначе
//!   `chunked`), затем его копия — отводу [`Tap`] (у запроса к модели — разбор
//!   [`super::tap::ProtoTap`], у прочих запросов — [`NullTap`]).
//! - **Клиент закрыл соединение** (Review Focus 1): пока ureq ждёт байтов сверху, транспорт
//!   ([`WatchTransport`]) раз в [`WATCH_POLL`] проверяет соединение клиента и при обрыве прерывает
//!   ожидание — ответ и соединение вверх закрываются за доли секунды, даже если API молчит
//!   (модель думает). Так же, как отметки этапов клиента (`client::wire`), — переменная потока:
//!   ureq ведёт запрос в потоке вызывающего.
//! - **Сбой вверх до ответа** (сеть, срок соединения) — клиенту 502 с телом посредника; ответ API
//!   с любым статусом (в том числе 5xx) — как есть.
//! - Значения заголовков и тела не пишутся никуда, кроме сокетов (журнал — у вызывающего: метод,
//!   маска пути, статус, время).
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use ureq::http::{HeaderName, HeaderValue, Method, StatusCode, Uri};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport, time,
};

use super::http::{ReqHead, error_json, write_json};

/// Срок разрешения имени и соединения вверх (§7.2).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Шаг проверки соединения клиента, пока ureq ждёт байтов сверху **[решение исполнителя M9.1]**:
/// обрыв клиента закрывает соединение вверх не позже чем через ~0,2 с (Review Focus 1: ≤ 1 с).
pub const WATCH_POLL: Duration = Duration::from_millis(200);
/// Срок одной записи вверх (модуль) **[решение исполнителя M9.1]**: как `WRITE_IDLE` приёма.
pub const SEND_IDLE: Duration = Duration::from_secs(60);
/// Буфер чтения тела ответа.
const READ_BUF: usize = 32 * 1024;

/// Отвод копии ответа (разбор протокола — [`super::tap`]): заголовки, каждый переданный клиенту
/// кусок, конец (`complete` — тело сверху получено целиком). Не задерживает передачу и не влияет
/// на неё.
pub trait Tap {
    fn head(&mut self, status: u16, headers: &[(String, String)]);
    fn chunk(&mut self, b: &[u8]);
    fn end(&mut self, complete: bool);
}

/// Отвод без разбора.
pub struct NullTap;

impl Tap for NullTap {
    fn head(&mut self, _status: u16, _headers: &[(String, String)]) {}
    fn chunk(&mut self, _b: &[u8]) {}
    fn end(&mut self, _complete: bool) {}
}

/// Итог передачи.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forwarded {
    /// Статус, отправленный клиенту.
    pub status: u16,
    /// Время до заголовков ответа сверху, мс.
    pub ttfb_ms: u64,
    /// Время всей передачи, мс.
    pub total_ms: u64,
    /// Ответ отправлен клиенту целиком; `false` — тело сверху оборвалось, ответ клиенту не
    /// завершён (соединение с клиентом надо закрыть).
    pub complete: bool,
    /// Ответ — не от API, а от посредника (502, 400): вид сбоя для журнала, без значений
    /// **[решение исполнителя M9.1]**.
    pub upstream_error: Option<String>,
    /// Переписанный запрос отклонён API; клиенту отправлен оригинал.
    pub fallback: bool,
}

/// Агент ureq для передачи вверх (модуль): `proxy` — HTTP(S)-прокси агента ([`super::net`]),
/// `None` — напрямую (явно: умолчание ureq — прокси из окружения). Прокси SOCKS сюда не передавать:
/// ureq собран без него и на заданном вручную прокси SOCKS паникует.
pub fn upstream_agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_resolve(Some(CONNECT_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .user_agent("")
        .accept("")
        .accept_encoding("")
        .proxy(proxy)
        .build();
    ureq::Agent::with_parts(
        config,
        WatchConnector(DefaultConnector::new()),
        DefaultResolver::default(),
    )
}

/// Запрос просит WebSocket (`Upgrade: websocket`): посредник отвечает 426, Codex сам переходит на
/// HTTP SSE (§7.2).
pub fn is_websocket(head: &ReqHead) -> bool {
    head.tokens("upgrade").iter().any(|t| t == "websocket")
}

/// Заголовок `name` — hop-by-hop: не передаётся ни вверх, ни клиенту. `listed` — имена из
/// заголовка `Connection` того же сообщения (в нижнем регистре).
fn hop_by_hop(name: &str, listed: &[String]) -> bool {
    const HOP: [&str; 6] = [
        "connection",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ];
    HOP.iter().any(|h| name.eq_ignore_ascii_case(h))
        || name
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("proxy-"))
        || listed.iter().any(|l| name.eq_ignore_ascii_case(l))
}

/// Ответ посредника вместо ответа API (сбой до ответа, неверный запрос).
fn own_reply(
    out: &mut TcpStream,
    tap: &mut dyn Tap,
    t0: Instant,
    status: u16,
    code: &str,
    msg: &str,
    close: bool,
) -> std::io::Result<Forwarded> {
    let sent = write_json(out, status, &error_json(code, msg), close);
    tap.head(status, &[]);
    tap.end(false);
    sent?;
    let ms = elapsed_ms(t0);
    Ok(Forwarded {
        status,
        ttfb_ms: ms,
        total_ms: ms,
        complete: true,
        upstream_error: Some(code.to_string()),
        fallback: false,
    })
}

fn elapsed_ms(t0: Instant) -> u64 {
    u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Короткий вид сбоя ureq для ответа 502 и журнала: без адресов и значений (в тексте ошибки ureq
/// бывают адрес прокси и хост).
fn failure_kind(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Timeout(t) => format!("срок: {t:?}"),
        ureq::Error::HostNotFound => "хост не найден".into(),
        ureq::Error::Io(io) => format!("ввод-вывод: {:?}", io.kind()),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "TLS".into(),
        ureq::Error::ConnectionFailed => "соединение не установлено".into(),
        // текст ureq — только статус ответа прокси на CONNECT или «не ответил», без адресов
        ureq::Error::ConnectProxyFailed(why) => format!("прокси агента: {why}"),
        _ => "протокол".into(),
    }
}

/// Сломанный ответ клиенту: клиент закрыл соединение (см. модуль).
fn client_gone() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "клиент посредника закрыл соединение",
    )
}

/// Граница тела ответа клиенту.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// Тела нет (`HEAD`, 1xx, 204, 304): заголовки — как сверху, включая `Content-Length`.
    None,
    /// `Content-Length` сверху.
    Length(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Клиент HTTP/1.0 без длины сверху: тело до закрытия соединения.
    Close,
}

/// Передать запрос `head` с телом `body` по адресу `url` и ответ — клиенту `out` потоком, копию —
/// в `tap` (модуль). `close` — ответить с `Connection: close` (клиент или приём закрывают
/// соединение после ответа) **[решение исполнителя M9.1: параметр сверх плана — заголовок
/// закрытия должен быть в заголовках ответа, а их пишет передача]**.
///
/// `Err` — запись клиенту не удалась или клиент закрыл соединение: соединение с ним закрыть.
pub fn forward(
    agent: &ureq::Agent,
    url: &str,
    head: &ReqHead,
    body: &[u8],
    out: &mut TcpStream,
    tap: &mut dyn Tap,
    close: bool,
) -> std::io::Result<Forwarded> {
    forward_with_retry(agent, url, head, body, None, out, tap, close)
}

/// Передать переписанное тело, если оно есть. Ответ API 400/422 на такое тело не попадает
/// клиенту и отводу: ровно один раз отправляется оригинал.
#[allow(clippy::too_many_arguments)]
pub fn forward_with_retry(
    agent: &ureq::Agent,
    url: &str,
    head: &ReqHead,
    original: &[u8],
    rewritten: Option<&[u8]>,
    out: &mut TcpStream,
    tap: &mut dyn Tap,
    close: bool,
) -> std::io::Result<Forwarded> {
    let t0 = Instant::now();
    let Ok(uri) = url.parse::<Uri>() else {
        let msg = "неверный вышестоящий адрес в ~/.zeroaimemory/proxy/agents.json";
        return own_reply(out, tap, t0, 502, "bad_upstream", msg, close);
    };
    let Ok(method) = Method::from_bytes(head.method.as_bytes()) else {
        return own_reply(out, tap, t0, 400, "bad_request", "неверный метод", close);
    };
    let listed = head.tokens("connection");
    let mut headers = Vec::new();
    for (name, value) in &head.headers {
        let drop = hop_by_hop(name, &listed)
            || ["host", "content-length", "expect"]
                .iter()
                .any(|h| name.eq_ignore_ascii_case(h));
        if drop {
            continue;
        }
        let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value),
        ) else {
            return own_reply(
                out,
                tap,
                t0,
                400,
                "bad_request",
                "неверный заголовок",
                close,
            );
        };
        headers.push((n, v));
    }
    // тело — если клиент его обозначил (`Content-Length`, в том числе 0, или `chunked`): иначе
    // ureq не добавляет `Content-Length: 0` к GET
    let framed =
        head.header("content-length").is_some() || head.header("transfer-encoding").is_some();
    let watch = Watch::start(out);
    let send = |body: &[u8]| {
        let mut b = ureq::http::Request::builder()
            .method(method.clone())
            .uri(uri.clone());
        for (name, value) in &headers {
            b = b.header(name.clone(), value.clone());
        }
        if framed {
            b.body(body).map(|r| agent.run(r))
        } else {
            b.body(()).map(|r| agent.run(r))
        }
    };
    let sent = send(rewritten.unwrap_or(original));
    let mut resp = match sent {
        Err(_) => {
            return own_reply(out, tap, t0, 400, "bad_request", "запрос не собран", close);
        }
        Ok(Err(_)) if watch.gone() => {
            tap.end(false);
            return Err(client_gone());
        }
        Ok(Err(e)) => {
            let kind = failure_kind(&e);
            let msg = format!("API модели недоступен ({kind})");
            let mut fw = own_reply(out, tap, t0, 502, "upstream", &msg, close)?;
            fw.upstream_error = Some(kind);
            return Ok(fw);
        }
        Ok(Ok(r)) => r,
    };
    let mut fallback = false;
    if rewritten.is_some() && matches!(resp.status().as_u16(), 400 | 422) {
        drop(resp);
        resp = match send(original) {
            Err(_) => {
                return own_reply(out, tap, t0, 400, "bad_request", "запрос не собран", close);
            }
            Ok(Err(_)) if watch.gone() => {
                tap.end(false);
                return Err(client_gone());
            }
            Ok(Err(e)) => {
                let kind = failure_kind(&e);
                let msg = format!("API модели недоступен ({kind})");
                let mut fw = own_reply(out, tap, t0, 502, "upstream", &msg, close)?;
                fw.upstream_error = Some(kind);
                return Ok(fw);
            }
            Ok(Ok(r)) => r,
        };
        fallback = true;
    }
    let ttfb_ms = elapsed_ms(t0);
    let status = resp.status().as_u16();
    let (parts, resp_body) = resp.into_parts();
    let no_body = head.method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status);
    let framing = match resp_body.content_length() {
        _ if no_body => Framing::None,
        Some(n) => Framing::Length(n),
        None if head.version_minor == 0 => Framing::Close,
        None => Framing::Chunked,
    };
    let listed: Vec<String> = parts
        .headers
        .get_all("connection")
        .iter()
        .flat_map(|v| v.as_bytes().split(|c| *c == b','))
        .map(|t| String::from_utf8_lossy(t.trim_ascii()).to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let reason = StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("Unknown");
    let mut msg = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
    let mut seen = Vec::new();
    for (name, value) in &parts.headers {
        let n = name.as_str();
        if hop_by_hop(n, &listed) || (framing != Framing::None && n == "content-length") {
            continue;
        }
        msg.extend_from_slice(n.as_bytes());
        msg.extend_from_slice(b": ");
        msg.extend_from_slice(value.as_bytes());
        msg.extend_from_slice(b"\r\n");
        seen.push((
            n.to_string(),
            String::from_utf8_lossy(value.as_bytes()).into_owned(),
        ));
    }
    match framing {
        Framing::Length(n) => msg.extend_from_slice(format!("Content-Length: {n}\r\n").as_bytes()),
        Framing::Chunked => msg.extend_from_slice(b"Transfer-Encoding: chunked\r\n"),
        Framing::None | Framing::Close => {}
    }
    if close || framing == Framing::Close {
        msg.extend_from_slice(b"Connection: close\r\n");
    }
    msg.extend_from_slice(b"\r\n");
    if let Err(e) = out.write_all(&msg) {
        tap.end(false);
        return Err(e);
    }
    tap.head(status, &seen);
    let mut complete = true;
    if framing != Framing::None {
        let mut reader = resp_body.into_reader();
        let mut buf = vec![0u8; READ_BUF];
        let mut piece = Vec::with_capacity(READ_BUF + 16);
        let mut copied = 0u64;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) if watch.gone() => {
                    tap.end(false);
                    return Err(client_gone());
                }
                Err(_) => {
                    complete = false;
                    break;
                }
            };
            let data = &buf[..n];
            copied = copied.saturating_add(n as u64);
            let w = if framing == Framing::Chunked {
                piece.clear();
                piece.extend_from_slice(format!("{n:X}\r\n").as_bytes());
                piece.extend_from_slice(data);
                piece.extend_from_slice(b"\r\n");
                out.write_all(&piece)
            } else {
                out.write_all(data)
            };
            if let Err(e) = w {
                tap.end(false);
                return Err(e);
            }
            tap.chunk(data);
        }
        if matches!(framing, Framing::Length(expected) if copied != expected) {
            complete = false;
        }
        // оборванное тело не завершается: клиент увидит обрыв, а не полный ответ
        if complete
            && framing == Framing::Chunked
            && let Err(e) = out.write_all(b"0\r\n\r\n")
        {
            tap.end(false);
            return Err(e);
        }
    }
    drop(watch);
    tap.end(complete);
    Ok(Forwarded {
        status,
        ttfb_ms,
        total_ms: elapsed_ms(t0),
        complete,
        upstream_error: None,
        fallback,
    })
}

thread_local! {
    /// Соединение клиента текущей передачи потока ([`Watch`]); вне передачи — `None`.
    static WATCH: RefCell<Option<Watched>> = const { RefCell::new(None) };
}

/// Наблюдаемый клиент: копия его сокета и признак обрыва.
struct Watched {
    client: TcpStream,
    gone: bool,
}

/// Наблюдение за клиентом на время [`forward`]: снимается в `Drop`. Не удалось скопировать сокет —
/// передача идёт без наблюдения (обрыв заметит запись клиенту).
struct Watch;

impl Watch {
    fn start(client: &TcpStream) -> Watch {
        let w = client.try_clone().ok().map(|client| Watched {
            client,
            gone: false,
        });
        WATCH.with(|c| *c.borrow_mut() = w);
        Watch
    }

    /// Клиент закрыл соединение (по последней проверке транспорта или сейчас).
    fn gone(&self) -> bool {
        !client_alive()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCH.with(|c| *c.borrow_mut() = None);
    }
}

/// Наблюдение включено в этом потоке.
fn watching() -> bool {
    WATCH.with(|c| c.borrow().is_some())
}

/// Клиент текущей передачи на связи; вне передачи — `true`. Обрыв запоминается.
fn client_alive() -> bool {
    WATCH.with(|c| {
        let mut c = c.borrow_mut();
        let Some(w) = c.as_mut() else {
            return true;
        };
        if !w.gone && peer_closed(&w.client) {
            w.gone = true;
        }
        !w.gone
    })
}

/// Другая сторона закрыла сокет `s`: `peek` без ожидания — конец потока или сбой; байты или
/// «нет данных» — на связи. Сокет клиента в это время никто не читает (поток соединения занят
/// передачей), режим без ожидания снимается сразу. Конец потока — тоже обрыв, как у nginx
/// **[решение исполнителя M9.1]**: агенты не закрывают половину соединения, ожидая ответ.
fn peer_closed(s: &TcpStream) -> bool {
    if s.set_nonblocking(true).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    let r = s.peek(&mut b);
    let _ = s.set_nonblocking(false);
    match r {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::Interrupted
        ),
    }
}

/// Срок записи вверх ([`WatchTransport`]): срок ureq, но не больше [`SEND_IDLE`] (модуль).
fn send_deadline(timeout: NextTimeout) -> NextTimeout {
    match timeout.after {
        time::Duration::Exact(d) if d <= SEND_IDLE => timeout,
        _ => NextTimeout {
            after: time::Duration::Exact(SEND_IDLE),
            reason: timeout.reason,
        },
    }
}

/// Соединитель ureq: транспорт по умолчанию (TCP, прокси, TLS) в обёртке [`WatchTransport`].
#[derive(Debug)]
struct WatchConnector(DefaultConnector);

impl Connector for WatchConnector {
    type Out = WatchTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<WatchTransport>, ureq::Error> {
        Ok(self.0.connect(details, chained)?.map(WatchTransport))
    }
}

/// Транспорт вверх: под наблюдением ([`Watch`]) ожидание байтов идёт отрезками [`WATCH_POLL`],
/// между ними — проверка клиента; обрыв — ошибка `BrokenPipe` (ureq закрывает соединение). Срок
/// ureq соблюдается: последний отрезок — остаток срока.
#[derive(Debug)]
struct WatchTransport(Box<dyn Transport>);

impl Transport for WatchTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.0.transmit_output(amount, send_deadline(timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        if !watching() {
            return self.0.await_input(timeout);
        }
        let t0 = Instant::now();
        loop {
            let left = match timeout.after {
                time::Duration::Exact(d) => Some(d.saturating_sub(t0.elapsed())),
                time::Duration::NotHappening => None,
            };
            if let Some(left) = left
                && left <= WATCH_POLL
            {
                let last = NextTimeout {
                    after: time::Duration::Exact(left),
                    reason: timeout.reason,
                };
                return self.0.await_input(last);
            }
            let step = NextTimeout {
                after: time::Duration::Exact(WATCH_POLL),
                reason: timeout.reason,
            };
            match self.0.await_input(step) {
                Err(ureq::Error::Timeout(_)) => {}
                Err(ureq::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) => {}
                r => return r,
            }
            if !client_alive() {
                return Err(ureq::Error::Io(client_gone()));
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn head(raw: &str) -> ReqHead {
        super::super::http::read_head(&mut raw.as_bytes())
            .unwrap()
            .unwrap()
    }

    /// §7.2: hop-by-hop — список RFC 9110, `Proxy-*` и названные в `Connection`; прочие — нет.
    #[test]
    fn hop_by_hop_names() {
        let listed = vec!["x-drop-me".to_string()];
        for n in [
            "Connection",
            "keep-alive",
            "TE",
            "Trailer",
            "Transfer-Encoding",
            "Upgrade",
            "Proxy-Authorization",
            "proxy-connection",
            "X-Drop-Me",
        ] {
            assert!(hop_by_hop(n, &listed), "{n}");
        }
        for n in [
            "Authorization",
            "Host",
            "x-api-key",
            "Content-Encoding",
            "proxy",
            "trailers",
        ] {
            assert!(!hop_by_hop(n, &listed), "{n}");
        }
    }

    /// §7.2: 426 — только `Upgrade: websocket` (регистр и список не важны).
    #[test]
    fn websocket_detected() {
        assert!(is_websocket(&head(
            "GET / HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: WebSocket\r\n\r\n"
        )));
        assert!(is_websocket(&head(
            "GET / HTTP/1.1\r\nUpgrade: h2c, websocket\r\n\r\n"
        )));
        assert!(!is_websocket(&head(
            "GET / HTTP/1.1\r\nUpgrade: h2c\r\n\r\n"
        )));
        assert!(!is_websocket(&head("GET / HTTP/1.1\r\n\r\n")));
    }

    /// Рецензия задачи 2, M1: срок записи вверх — срок ureq, но не больше 60 с; без срока ureq —
    /// 60 с (простой, а не общий срок тела).
    #[test]
    fn send_idle_caps_upstream_writes() {
        assert_eq!(SEND_IDLE, Duration::from_secs(60));
        let t = |after| NextTimeout {
            after,
            reason: ureq::Timeout::SendBody,
        };
        let short = t(time::Duration::Exact(Duration::from_secs(5)));
        assert_eq!(send_deadline(short), short);
        let capped = t(time::Duration::Exact(SEND_IDLE));
        assert_eq!(send_deadline(t(time::Duration::NotHappening)), capped);
        let long = t(time::Duration::Exact(Duration::from_secs(600)));
        assert_eq!(send_deadline(long), capped);
    }

    /// Пара соединённых сокетов: (клиент, сторона посредника).
    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        (c, s)
    }

    /// Обрыв клиента: открытое соединение — на связи (и с непрочитанными байтами), закрытое
    /// другой стороной — обрыв; вне наблюдения — всегда на связи; после проверки сокет снова
    /// ждёт данных (режим без ожидания снят).
    #[test]
    fn peer_closed_detects_close() {
        let (c, s) = pair();
        assert!(!peer_closed(&s));
        (&c).write_all(b"x").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!peer_closed(&s), "байты от клиента — не обрыв");
        s.set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut b = [0u8; 4];
        assert_eq!((&s).read(&mut b).unwrap(), 1);
        let t0 = Instant::now();
        let e = (&s).read(&mut b).unwrap_err();
        assert!(
            t0.elapsed() >= Duration::from_millis(200),
            "чтение не ждало: {e:?}"
        );
        assert!(client_alive(), "вне наблюдения");
        let (c, s) = pair();
        let w = Watch::start(&s);
        assert!(watching() && !w.gone());
        drop(c);
        let t0 = Instant::now();
        while !w.gone() {
            assert!(t0.elapsed() < Duration::from_secs(5), "обрыв не замечен");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(w);
        assert!(!watching() && client_alive());
    }
}
