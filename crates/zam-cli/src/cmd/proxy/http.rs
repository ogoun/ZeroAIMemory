//! HTTP/1.1 приёма посредника (M9.1 §10.1): разбор заголовков запроса (`httparse`), тело с
//! `Content-Length` и `chunked`, простые ответы.
//!
//! - [`read_head`] — заголовки до [`HEAD_MAX`] (64 КиБ, иначе 431); пустые строки перед строкой
//!   запроса пропускаются (RFC 9112 §2.2), строки — `CRLF` или `LF`.
//! - [`read_body`] — тело до `max` (у приёма — [`BODY_MAX`], 256 МиБ, иначе 413). `Content-Length`
//!   и `Transfer-Encoding` вместе, другая кодировка передачи, кроме `chunked`, и разные значения
//!   `Content-Length` — 400: так подменить границу запроса нельзя.
//! - [`ReqHead`] не печатает значения заголовков и ключ в пути ни в `Debug`, ни в журнал
//!   ([`ReqHead::masked_target`]): там токены агентов.
use std::io::{BufRead, Read, Write};
use std::time::{Duration, Instant};

/// Предел заголовков запроса вместе со строкой запроса и пустой строкой в конце, байт (§10.1).
pub const HEAD_MAX: usize = 64 * 1024;
/// Предел тела запроса, байт (§10.1).
pub const BODY_MAX: u64 = 256 * 1024 * 1024;
/// Наибольшее число заголовков: больше — 431, как длинные заголовки.
const HEADERS_MAX: usize = 256;
/// Предел строки размера куска `chunked` вместе с расширениями, байт.
const CHUNK_LINE_MAX: usize = 4096;

/// Ошибка приёма запроса: [`HttpError::status`] — ответ клиенту перед закрытием соединения.
#[derive(Debug)]
pub enum HttpError {
    /// Тело больше предела — 413.
    TooLarge,
    /// Заголовки (или трейлеры `chunked`) больше [`HEAD_MAX`] либо их больше 256 — 431.
    HeadersTooLarge,
    /// Неверный запрос — 400.
    Bad,
    /// Сбой чтения сокета (обрыв, срок): ответа нет, соединение закрывается
    /// **[решение исполнителя M9.1]** — 400 в оборванное соединение не дойдёт, а журнал и счётчик
    /// ошибок отличают обрыв клиента от неверного запроса.
    Io(std::io::Error),
}

impl HttpError {
    /// Статус ответа; у [`HttpError::Io`] ответа нет.
    pub fn status(&self) -> Option<u16> {
        match self {
            HttpError::TooLarge => Some(413),
            HttpError::HeadersTooLarge => Some(431),
            HttpError::Bad => Some(400),
            HttpError::Io(_) => None,
        }
    }
}

/// Заголовки запроса: метод, цель (путь с запросом), младшая цифра версии, заголовки как пришли
/// (имена — с исходным регистром, значения — байтами).
pub(crate) struct ReqHead {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) version_minor: u8,
    pub(crate) headers: Vec<(String, Vec<u8>)>,
}

impl std::fmt::Debug for ReqHead {
    /// Без значений заголовков и ключа в пути (модуль).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReqHead")
            .field("method", &self.method)
            .field("target", &self.masked_target())
            .field("version_minor", &self.version_minor)
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ReqHead {
    /// Первое значение заголовка `name` (имя — без учёта регистра).
    pub(crate) fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers_all(name).next()
    }

    /// Все значения заголовка `name` по порядку.
    fn headers_all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a [u8]> {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_slice())
    }

    /// Элементы списка заголовка `name` через запятую по всем его строкам: без пробелов по краям,
    /// в нижнем регистре, пустые пропущены.
    pub(crate) fn tokens(&self, name: &str) -> Vec<String> {
        self.headers_all(name)
            .flat_map(|v| v.split(|b| *b == b','))
            .map(|t| String::from_utf8_lossy(t.trim_ascii()).to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect()
    }

    /// Путь цели без запроса (`?…`).
    pub(crate) fn path(&self) -> &str {
        self.target.split(['?', '#']).next().unwrap_or("")
    }

    /// Соединение остаётся открытым после ответа: HTTP/1.1 без `Connection: close`. HTTP/1.0 —
    /// всегда закрытие: ответы посредника не несут `Connection: keep-alive`
    /// **[решение исполнителя M9.1]**.
    pub(crate) fn keep_alive(&self) -> bool {
        self.version_minor >= 1 && !self.tokens("connection").iter().any(|t| t == "close")
    }

    /// Клиент ждёт `100 Continue` перед телом (`Expect: 100-continue`, HTTP/1.1).
    pub(crate) fn expects_continue(&self) -> bool {
        self.version_minor >= 1
            && self
                .header("expect")
                .is_some_and(|v| v.trim_ascii().eq_ignore_ascii_case(b"100-continue"))
    }

    /// Цель для журнала и `Debug`: сегмент ключа установки в `/k/<ключ>/…` заменён на `***`,
    /// запрос (`?…`) отброшен.
    pub(crate) fn masked_target(&self) -> String {
        let path = self.path();
        match path.strip_prefix("/k/") {
            Some(rest) => match rest.split_once('/') {
                Some((_, tail)) => format!("/k/***/{tail}"),
                None => "/k/***".to_string(),
            },
            None => path.to_string(),
        }
    }
}

/// `fill_buf` с повтором при `Interrupted`.
fn fill<R: BufRead>(r: &mut R) -> Result<&[u8], HttpError> {
    loop {
        match r.fill_buf() {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(HttpError::Io(e)),
        }
    }
    r.fill_buf().map_err(HttpError::Io)
}

/// Конец заголовков в `buf`: позиция после пустой строки (`\n\n` или `\n\r\n`), поиск — с `from`.
fn head_end(buf: &[u8], from: usize) -> Option<usize> {
    (from..buf.len()).find_map(|i| {
        let empty = buf[i] == b'\n'
            && ((i >= 1 && buf[i - 1] == b'\n')
                || (i >= 2 && buf[i - 1] == b'\r' && buf[i - 2] == b'\n'));
        empty.then_some(i + 1)
    })
}

/// Заголовки следующего запроса соединения. `Ok(None)` — клиент закрыл соединение до первого
/// байта (конец keep-alive). Из `r` забираются ровно байты заголовков: тело остаётся для
/// [`read_body`].
pub(crate) fn read_head(r: &mut impl BufRead) -> Result<Option<ReqHead>, HttpError> {
    read_head_inner(r, None)
}

/// Заголовки с проверкой закрытия приёма на сроках чтения. Общий срок без новых байтов — `idle`.
pub(crate) fn read_head_while(
    r: &mut impl BufRead,
    idle: Duration,
    closing: impl Fn() -> bool,
) -> Result<Option<ReqHead>, HttpError> {
    read_head_inner(r, Some((idle, &closing)))
}

fn read_head_inner(
    r: &mut impl BufRead,
    watch: Option<(Duration, &dyn Fn() -> bool)>,
) -> Result<Option<ReqHead>, HttpError> {
    let mut last_read = Instant::now();
    let mut buf: Vec<u8> = Vec::new();
    let mut skipped = 0usize;
    let end = loop {
        let avail = match fill(r) {
            Err(HttpError::Io(e))
                if watch.is_some()
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
            {
                let (idle, closing) = watch.expect("проверено выше");
                if closing() {
                    return Ok(None);
                }
                if last_read.elapsed() >= idle {
                    return Err(HttpError::Io(e));
                }
                continue;
            }
            result => result?,
        };
        last_read = Instant::now();
        if avail.is_empty() {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err(HttpError::Bad)
            };
        }
        if buf.is_empty() {
            let lead = avail
                .iter()
                .take_while(|b| **b == b'\r' || **b == b'\n')
                .count();
            if lead > 0 {
                skipped += lead;
                r.consume(lead);
                if skipped > HEAD_MAX {
                    return Err(HttpError::Bad);
                }
                continue;
            }
        }
        let n = avail.len();
        let from = buf.len();
        buf.extend_from_slice(avail);
        if let Some(end) = head_end(&buf, from) {
            if end > HEAD_MAX {
                return Err(HttpError::HeadersTooLarge);
            }
            r.consume(n - (buf.len() - end));
            buf.truncate(end);
            break end;
        }
        r.consume(n);
        if buf.len() >= HEAD_MAX {
            return Err(HttpError::HeadersTooLarge);
        }
    };
    parse_head(&buf[..end]).map(Some)
}

/// Разбор заголовков `httparse`.
fn parse_head(buf: &[u8]) -> Result<ReqHead, HttpError> {
    let mut slots = vec![httparse::EMPTY_HEADER; HEADERS_MAX];
    let mut req = httparse::Request::new(&mut slots);
    match req.parse(buf) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(HttpError::Bad),
        Err(httparse::Error::TooManyHeaders) => return Err(HttpError::HeadersTooLarge),
        Err(_) => return Err(HttpError::Bad),
    }
    let (Some(method), Some(target), Some(version_minor)) = (req.method, req.path, req.version)
    else {
        return Err(HttpError::Bad);
    };
    Ok(ReqHead {
        method: method.to_string(),
        target: target.to_string(),
        version_minor,
        headers: req
            .headers
            .iter()
            .map(|h| (h.name.to_string(), h.value.to_vec()))
            .collect(),
    })
}

/// Длина тела по `Content-Length`: все значения всех строк заголовка (список через запятую)
/// одинаковы и десятичны; нет заголовка — `None`.
fn content_length(h: &ReqHead) -> Result<Option<u64>, HttpError> {
    let mut len: Option<u64> = None;
    for v in h.headers_all("content-length") {
        for part in v.split(|b| *b == b',') {
            let part = part.trim_ascii();
            if part.is_empty() || part.len() > 19 || !part.iter().all(u8::is_ascii_digit) {
                return Err(HttpError::Bad);
            }
            let n: u64 = std::str::from_utf8(part)
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or(HttpError::Bad)?;
            if len.is_some_and(|l| l != n) {
                return Err(HttpError::Bad);
            }
            len = Some(n);
        }
    }
    Ok(len)
}

/// Чтение тела с проверкой закрытия приёма на сроках сокета и общим сроком без новых байтов.
struct BodyWatch<'a, R: BufRead> {
    inner: &'a mut R,
    idle: Duration,
    last_read: Instant,
    closing: &'a dyn Fn() -> bool,
}

impl<R: BufRead> Read for BodyWatch<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = match self.inner.fill_buf() {
                Ok([]) => return Ok(0),
                Ok(avail) => {
                    let n = buf.len().min(avail.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    n
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    if (self.closing)() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionAborted,
                            "приём закрывается",
                        ));
                    }
                    if self.last_read.elapsed() >= self.idle {
                        return Err(e);
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            self.inner.consume(n);
            self.last_read = Instant::now();
            return Ok(n);
        }
    }
}

/// Тело с проверкой закрытия приёма, как у [`read_head_while`]. Сокет вызывающий настроил на
/// короткий срок чтения; без новых байтов дольше `idle` чтение завершается ошибкой.
pub(crate) fn read_body_while(
    r: &mut impl BufRead,
    h: &ReqHead,
    max: u64,
    idle: Duration,
    closing: impl Fn() -> bool,
) -> Result<Vec<u8>, HttpError> {
    let watched = BodyWatch {
        inner: r,
        idle,
        last_read: Instant::now(),
        closing: &closing,
    };
    read_body(&mut std::io::BufReader::new(watched), h, max)
}

/// Тело запроса `h` не больше `max` байт: по `Content-Length` или `Transfer-Encoding: chunked`
/// (трейлеры читаются и отбрасываются); без них — пустое.
pub(crate) fn read_body(r: &mut impl BufRead, h: &ReqHead, max: u64) -> Result<Vec<u8>, HttpError> {
    let te = h.tokens("transfer-encoding");
    let cl = content_length(h)?;
    if !te.is_empty() {
        if cl.is_some() || te != ["chunked"] {
            return Err(HttpError::Bad);
        }
        return read_chunked(r, max);
    }
    let Some(n) = cl else {
        return Ok(Vec::new());
    };
    if n > max {
        return Err(HttpError::TooLarge);
    }
    let mut body = Vec::with_capacity(usize::try_from(n.min(1 << 20)).unwrap_or(0));
    r.by_ref()
        .take(n)
        .read_to_end(&mut body)
        .map_err(HttpError::Io)?;
    if (body.len() as u64) < n {
        return Err(HttpError::Bad);
    }
    Ok(body)
}

/// Длина тела, которую объявил клиент: `Some(n)` по `Content-Length`; `chunked` и неверные
/// заголовки — `None` (их разбирает [`read_body`]).
pub(crate) fn declared_length(h: &ReqHead) -> Option<u64> {
    if !h.tokens("transfer-encoding").is_empty() {
        return None;
    }
    content_length(h).ok().flatten()
}

/// Есть ли у запроса тело: `Content-Length` больше нуля или `Transfer-Encoding`.
pub(crate) fn has_body(h: &ReqHead) -> bool {
    !h.tokens("transfer-encoding").is_empty() || declared_length(h).is_some_and(|n| n > 0)
}

/// Строка до `\n` без `\r\n`/`\n` в конце, не длиннее `max` байт: длиннее — `too_long`; конец
/// потока до `\n` — [`HttpError::Bad`].
fn read_line(
    r: &mut impl BufRead,
    max: usize,
    too_long: fn() -> HttpError,
) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    loop {
        let avail = fill(r)?;
        if avail.is_empty() {
            return Err(HttpError::Bad);
        }
        match avail.iter().position(|b| *b == b'\n') {
            Some(i) => {
                line.extend_from_slice(&avail[..i]);
                r.consume(i + 1);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return if line.len() > max {
                    Err(too_long())
                } else {
                    Ok(line)
                };
            }
            None => {
                let n = avail.len();
                line.extend_from_slice(avail);
                r.consume(n);
                if line.len() > max + 1 {
                    return Err(too_long());
                }
            }
        }
    }
}

/// Тело `chunked`: куски (`<hex>[;расширения]CRLF<байты>CRLF`), последний — нулевой, затем
/// трейлеры до пустой строки (вместе не больше [`HEAD_MAX`], иначе 431).
fn read_chunked(r: &mut impl BufRead, max: u64) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let line = read_line(r, CHUNK_LINE_MAX, || HttpError::Bad)?;
        let size = line
            .split(|b| *b == b';')
            .next()
            .unwrap_or(&[])
            .trim_ascii();
        if size.is_empty() || size.len() > 16 || !size.iter().all(u8::is_ascii_hexdigit) {
            return Err(HttpError::Bad);
        }
        let size = std::str::from_utf8(size)
            .ok()
            .and_then(|s| u64::from_str_radix(s, 16).ok())
            .ok_or(HttpError::Bad)?;
        if size == 0 {
            break;
        }
        if (body.len() as u64).saturating_add(size) > max {
            return Err(HttpError::TooLarge);
        }
        let before = body.len() as u64;
        r.by_ref()
            .take(size)
            .read_to_end(&mut body)
            .map_err(HttpError::Io)?;
        if body.len() as u64 - before < size {
            return Err(HttpError::Bad);
        }
        if !read_line(r, 0, || HttpError::Bad)?.is_empty() {
            return Err(HttpError::Bad);
        }
    }
    let mut trailers = 0usize;
    loop {
        let line = read_line(r, HEAD_MAX, || HttpError::HeadersTooLarge)?;
        if line.is_empty() {
            return Ok(body);
        }
        trailers += line.len() + 2;
        if trailers > HEAD_MAX {
            return Err(HttpError::HeadersTooLarge);
        }
    }
}

/// Первое значение заголовка как UTF-8 без пробелов по краям.
pub(crate) fn header<'a, V: AsRef<[u8]>>(
    headers: &'a [(String, V)],
    name: &str,
) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| std::str::from_utf8(v.as_ref()).ok())
        .map(str::trim)
}

/// Текст статуса ответа.
pub(crate) fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

/// Ответ целиком одной записью: статус, `Content-Type`, дополнительные заголовки `extra`, тело с
/// `Content-Length`; `close` — `Connection: close` (после ответа соединение закрывается).
pub(crate) fn write_response(
    out: &mut impl Write,
    status: u16,
    content_type: &str,
    extra: &[(&str, &str)],
    body: &[u8],
    close: bool,
) -> std::io::Result<()> {
    write_response_impl(out, status, content_type, extra, body, close, true)
}

/// Ответ на `HEAD`: заголовки и длина как у обычного ответа, тело не отправляется.
pub(crate) fn write_head_response(
    out: &mut impl Write,
    status: u16,
    content_type: &str,
    extra: &[(&str, &str)],
    body: &[u8],
    close: bool,
) -> std::io::Result<()> {
    write_response_impl(out, status, content_type, extra, body, close, false)
}

#[allow(clippy::too_many_arguments)]
fn write_response_impl(
    out: &mut impl Write,
    status: u16,
    content_type: &str,
    extra: &[(&str, &str)],
    body: &[u8],
    close: bool,
    send_body: bool,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n",
        reason(status),
        body.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if close {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    let mut msg = head.into_bytes();
    if send_body {
        msg.extend_from_slice(body);
    }
    out.write_all(&msg)?;
    out.flush()
}

/// Ответ JSON ([`write_response`]).
pub(crate) fn write_json(
    out: &mut impl Write,
    status: u16,
    v: &serde_json::Value,
    close: bool,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(v).unwrap_or_default();
    write_response(out, status, "application/json", &[], &body, close)
}

/// Тело ошибки посредника: `{"zam":"proxy","error":<код>,"message":<текст>}` — агент показывает
/// его человеку как есть **[решение исполнителя M9.1]**.
pub(crate) fn error_json(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({ "zam": "proxy", "error": code, "message": message })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    /// Начало и конец запроса [`padded_head`].
    const PAD_START: &str = "GET /_zam/health HTTP/1.1\r\nX-Pad: ";
    const PAD_END: &str = "\r\n\r\n";

    /// Длина значения `X-Pad` в запросе [`padded_head`] длиной `total`.
    fn pad_len(total: usize) -> usize {
        total - PAD_START.len() - PAD_END.len()
    }

    /// Запрос с заголовком `X-Pad` такой длины, что заголовки вместе с пустой строкой — `total`
    /// байт.
    fn padded_head(total: usize) -> Vec<u8> {
        format!("{PAD_START}{}{PAD_END}", "a".repeat(pad_len(total))).into_bytes()
    }

    fn head(raw: &[u8]) -> ReqHead {
        read_head(&mut &raw[..]).unwrap().expect("запрос")
    }

    /// §10.1: заголовки ровно 64 КиБ принимаются, на байт больше — 431; и когда всё приходит
    /// сразу, и мелкими кусками.
    #[test]
    fn read_head_limits() {
        let ok = padded_head(HEAD_MAX);
        assert_eq!(ok.len(), HEAD_MAX);
        let h = head(&ok);
        assert_eq!(h.method, "GET");
        assert_eq!(h.target, "/_zam/health");
        assert_eq!(h.version_minor, 1);
        assert_eq!(h.header("x-pad").map(<[u8]>::len), Some(pad_len(HEAD_MAX)));
        let over = padded_head(HEAD_MAX + 1);
        assert!(matches!(
            read_head(&mut over.as_slice()),
            Err(HttpError::HeadersTooLarge)
        ));
        assert!(matches!(
            read_head(&mut BufReader::with_capacity(7, over.as_slice())),
            Err(HttpError::HeadersTooLarge)
        ));
        let h = read_head(&mut BufReader::with_capacity(7, ok.as_slice()))
            .unwrap()
            .expect("запрос кусками");
        assert_eq!(h.header("X-PAD").map(<[u8]>::len), Some(pad_len(HEAD_MAX)));
        // без пустой строки и без конца потока: предел тот же
        let endless = vec![b'a'; HEAD_MAX + 10];
        assert!(matches!(
            read_head(&mut endless.as_slice()),
            Err(HttpError::HeadersTooLarge)
        ));
        assert_eq!(HttpError::HeadersTooLarge.status(), Some(431));
    }

    /// Конец соединения до первого байта — `None`; оборванные заголовки — 400; пустые строки
    /// перед запросом пропускаются; тело остаётся в потоке.
    #[test]
    fn read_head_eof_and_leading_lines() {
        assert!(read_head(&mut &b""[..]).unwrap().is_none());
        assert!(matches!(
            read_head(&mut &b"GET / HTTP/1.1\r\nHost: x\r\n"[..]),
            Err(HttpError::Bad)
        ));
        let mut r: &[u8] = b"\r\n\r\nPOST /a?q=1 HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi";
        let h = read_head(&mut r).unwrap().unwrap();
        assert_eq!((h.method.as_str(), h.path()), ("POST", "/a"));
        assert_eq!(read_body(&mut r, &h, BODY_MAX).unwrap(), b"hi");
        assert!(read_head(&mut r).unwrap().is_none());
    }

    /// §10.1: `chunked` — три куска (один с расширением) и трейлер: тело склеено, следующий
    /// запрос соединения читается с начала.
    #[test]
    fn read_body_chunked() {
        let raw = b"POST /k/abc/claude/v1/messages HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n\
            5\r\nhello\r\n1;ext=1\r\n \r\nA\r\n0123456789\r\n0\r\nX-Trailer: 1\r\n\r\n\
            GET /next HTTP/1.1\r\n\r\n";
        let mut r = BufReader::with_capacity(5, &raw[..]);
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(has_body(&h));
        assert_eq!(declared_length(&h), None);
        let body = read_body(&mut r, &h, BODY_MAX).unwrap();
        assert_eq!(body, b"hello 0123456789");
        let next = read_head(&mut r).unwrap().unwrap();
        assert_eq!(next.target, "/next");
        // ключ в пути не попадает в Debug и журнал
        assert_eq!(h.masked_target(), "/k/***/claude/v1/messages");
        assert!(!format!("{h:?}").contains("abc"));
        // кусок сверх предела — 413
        let mut r = BufReader::new(&raw[..]);
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(matches!(
            read_body(&mut r, &h, 10),
            Err(HttpError::TooLarge)
        ));
        // неверный размер куска и оборванный поток — 400
        let bad = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
        let mut r = &bad[..];
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(matches!(
            read_body(&mut r, &h, BODY_MAX),
            Err(HttpError::Bad)
        ));
        let cut = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel";
        let mut r = &cut[..];
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(matches!(
            read_body(&mut r, &h, BODY_MAX),
            Err(HttpError::Bad)
        ));
    }

    /// §10.1: `Content-Length` больше `max` на байт — 413 до чтения тела; ровно `max` —
    /// принимается.
    #[test]
    fn read_body_cl_too_large() {
        let max = 10u64;
        let over = b"POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n01234567890";
        let mut r = &over[..];
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(matches!(
            read_body(&mut r, &h, max),
            Err(HttpError::TooLarge)
        ));
        assert_eq!(HttpError::TooLarge.status(), Some(413));
        let ok = b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\n0123456789";
        let mut r = &ok[..];
        let h = read_head(&mut r).unwrap().unwrap();
        assert_eq!(read_body(&mut r, &h, max).unwrap(), b"0123456789");
        // тело короче объявленного — 400
        let short = b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nabc";
        let mut r = &short[..];
        let h = read_head(&mut r).unwrap().unwrap();
        assert!(matches!(read_body(&mut r, &h, max), Err(HttpError::Bad)));
    }

    /// Граница запроса однозначна: `Content-Length` вместе с `chunked`, разные `Content-Length`,
    /// незнакомая кодировка передачи — 400; одинаковые значения списком — принимаются.
    #[test]
    fn read_body_ambiguous_framing_rejected() {
        let cases: [&[u8]; 4] = [
            b"POST / HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            b"POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            b"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        ];
        for raw in cases {
            let mut r = raw;
            let h = read_head(&mut r).unwrap().unwrap();
            assert!(
                matches!(read_body(&mut r, &h, BODY_MAX), Err(HttpError::Bad)),
                "{h:?}"
            );
        }
        let mut r: &[u8] = b"POST / HTTP/1.1\r\nContent-Length: 2, 2\r\n\r\nok";
        let h = read_head(&mut r).unwrap().unwrap();
        assert_eq!(read_body(&mut r, &h, BODY_MAX).unwrap(), b"ok");
    }

    /// keep-alive: HTTP/1.1 — да, с `Connection: close` (любой регистр, в списке) — нет;
    /// HTTP/1.0 — нет.
    #[test]
    fn keep_alive_rules() {
        assert!(head(b"GET / HTTP/1.1\r\n\r\n").keep_alive());
        assert!(!head(b"GET / HTTP/1.1\r\nConnection: keep-alive, Close\r\n\r\n").keep_alive());
        assert!(!head(b"GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n").keep_alive());
        assert!(head(b"POST / HTTP/1.1\r\nExpect: 100-Continue\r\n\r\n").expects_continue());
    }

    /// Ответ: строка статуса, длина тела, `Connection: close` по флагу.
    #[test]
    fn write_response_form() {
        let mut out = Vec::new();
        write_json(&mut out, 404, &error_json("not_found", "нет"), true).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 404 Not Found\r\n"), "{text}");
        assert!(text.contains("\r\nConnection: close\r\n"), "{text}");
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(
            head.contains(&format!("Content-Length: {}", body.len())),
            "{text}"
        );
        assert!(body.contains("\"zam\":\"proxy\""), "{body}");
    }
}
