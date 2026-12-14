//! Заглушка вышестоящего API модели для тестов посредника памяти (M9.1 §7.2, задача 2): HTTP/1.1
//! на std-потоках в процессе теста, поток на соединение.
//!
//! - [`upstream`] — адрес `http://127.0.0.1:<порт>` и список принятых запросов [`SeenReq`]. Ответ
//!   на n-й запрос — `script[n]` (сверх длины — последний).
//! - Ответ [`Scripted`]: статус, заголовки, куски тела с паузой перед каждым; `Content-Length` или
//!   `chunked`; после ответа — `Connection: close` и закрытие.
//! - Тело запроса читается по `Content-Length` (ureq посредника шлёт тело с длиной); в
//!   [`SeenReq`] — его байты и sha256.
//! - **Обрыв** ([`SeenReq::aborted`]): во время пауз заглушка слушает сокет — другая сторона
//!   закрыла соединение (конец потока, сбой) или запись не удалась — признак ставится сразу.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Ответ заглушки на запрос.
#[derive(Debug, Clone)]
pub struct Scripted {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Куски тела: байты и пауза перед ними (пустые куски не шлются).
    pub chunks: Vec<(Vec<u8>, Duration)>,
    /// `Content-Length` (сумма кусков, если не задан в `headers`); `false` — `Transfer-Encoding: chunked`.
    pub content_length: bool,
}

impl Scripted {
    /// Тело ответа целиком.
    pub fn body(&self) -> Vec<u8> {
        self.chunks.iter().flat_map(|(b, _)| b.clone()).collect()
    }
}

/// Запрос, принятый заглушкой.
#[derive(Debug, Clone)]
pub struct SeenReq {
    pub method: String,
    /// Цель запроса (путь с `?…`).
    pub path: String,
    /// Заголовки как пришли.
    pub headers: Vec<(String, String)>,
    /// Тело как пришло (до распаковки Content-Encoding).
    pub body: Vec<u8>,
    /// sha256 тела, hex.
    pub body_sha256: String,
    /// Другая сторона закрыла соединение до конца ответа (модуль).
    pub aborted: Arc<AtomicBool>,
}

impl SeenReq {
    /// Первое значение заголовка `name` (имя — без учёта регистра).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Принятые заглушкой запросы по порядку.
pub type SeenReqs = Arc<Mutex<Vec<SeenReq>>>;

/// sha256 `b`, hex.
pub fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Заглушка в фоновом потоке (модуль): база `http://127.0.0.1:<порт>` и принятые запросы.
pub fn upstream(script: Vec<Scripted>) -> (String, SeenReqs) {
    assert!(!script.is_empty(), "нужен хотя бы один ответ");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = SeenReqs::default();
    let s2 = Arc::clone(&seen);
    let script = Arc::new(script);
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            let (seen, script) = (Arc::clone(&s2), Arc::clone(&script));
            std::thread::spawn(move || serve_one(conn, &seen, &script));
        }
    });
    (base, seen)
}

/// Один запрос соединения и ответ по сценарию.
fn serve_one(conn: TcpStream, seen: &SeenReqs, script: &[Scripted]) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(rd) = conn.try_clone() else { return };
    let mut r = BufReader::new(rd);
    let mut line = String::new();
    if r.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).unwrap_or(0) == 0 {
            return;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let len = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    if r.read_exact(&mut body).is_err() {
        return;
    }
    let aborted = Arc::new(AtomicBool::new(false));
    let sc = {
        let mut s = seen.lock().unwrap();
        let n = s.len();
        s.push(SeenReq {
            method,
            path,
            headers,
            body_sha256: sha256_hex(&body),
            body,
            aborted: Arc::clone(&aborted),
        });
        script[n.min(script.len() - 1)].clone()
    };
    if respond(&conn, &sc).is_err() {
        aborted.store(true, Ordering::SeqCst);
    }
}

/// Другая сторона закрыла соединение (обрыв).
#[derive(Debug)]
struct Closed;

/// Ответ по сценарию; обрыв — `Err`.
fn respond(c: &TcpStream, sc: &Scripted) -> Result<(), Closed> {
    let mut w = c;
    let mut head = format!("HTTP/1.1 {} Scripted\r\n", sc.status);
    for (k, v) in &sc.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let declared_length = sc
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
    if sc.content_length && !declared_length {
        head.push_str(&format!("Content-Length: {}\r\n", sc.body().len()));
    } else if !sc.content_length {
        head.push_str("Transfer-Encoding: chunked\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    w.write_all(head.as_bytes()).map_err(|_| Closed)?;
    for (bytes, pause) in &sc.chunks {
        wait_open(c, *pause)?;
        if bytes.is_empty() {
            continue;
        }
        let mut piece = Vec::new();
        if !sc.content_length {
            piece.extend_from_slice(format!("{:X}\r\n", bytes.len()).as_bytes());
        }
        piece.extend_from_slice(bytes);
        if !sc.content_length {
            piece.extend_from_slice(b"\r\n");
        }
        w.write_all(&piece).map_err(|_| Closed)?;
    }
    if !sc.content_length {
        w.write_all(b"0\r\n\r\n").map_err(|_| Closed)?;
    }
    let _ = c.shutdown(Shutdown::Write);
    // дочитать до закрытия другой стороной: закрытие с непрочитанным — RST
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    let mut r = c;
    let _ = std::io::copy(&mut r, &mut std::io::sink());
    Ok(())
}

/// Пауза `d` с прослушиванием сокета: другая сторона после запроса ничего не шлёт, поэтому конец
/// потока или сбой чтения — обрыв.
fn wait_open(c: &TcpStream, d: Duration) -> Result<(), Closed> {
    let until = Instant::now() + d;
    let mut r = c;
    let mut b = [0u8; 64];
    loop {
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        if c.set_read_timeout(Some(until - now)).is_err() {
            return Err(Closed);
        }
        match r.read(&mut b) {
            Ok(0) => return Err(Closed),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(Closed),
        }
    }
}
