//! Передача вверх посредника памяти (M9.1 §7.1, §7.2, §10.1; задача 2): побайтная передача SSE,
//! сжатых ответов и тел запросов, фильтр hop-by-hop, 426, 403 для чужого хоста Kimi, 502 при
//! нечитаемом `agents.json`, обрыв клиента посреди потока (Review Focus 1), добавка ко времени
//! первого байта (П3).
//!
//! Посредник — процесс `zam proxy serve` ([`common::proxy`]), вышестоящий API — заглушка в
//! процессе теста ([`common::upstream`]). `agents.json` песочницы направляет `upstream` Claude и
//! Codex и хост Kimi [`KIMI_HOST`] на адрес заглушки.
mod common;

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use common::proxy::{IO_WAIT, Proxy, header, read_body, read_chunk, read_head, write_agents};
use common::upstream::{Scripted, SeenReqs, sha256_hex, upstream};
use serde_json::{Value, json};

/// Хост Kimi, разрешённый в `agents.json` теста.
const KIMI_HOST: &str = "api.kimi.test";

/// Посредник в песочнице `name`, направленный на заглушку со сценарием `script`; база заглушки и
/// её принятые запросы.
fn setup(name: &str, script: Vec<Scripted>) -> (Proxy, String, SeenReqs) {
    let (base, seen) = upstream(script);
    let home = common::sandbox("proxy-forward", name);
    write_agents(
        &home,
        &json!({
            "v": 1,
            "agents": {
                "claude-code": {"enabled": true, "upstream": base},
                "codex": {"enabled": true, "upstream": base},
                "kimi-code": {"enabled": true, "kimi_hosts": {"api.kimi.test": base}},
            }
        }),
    );
    (Proxy::start(home, &[]), base, seen)
}

/// Ответ JSON из одного куска с `Content-Length`.
fn ok_json(body: &[u8]) -> Scripted {
    Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "application/json".into())],
        chunks: vec![(body.to_vec(), Duration::ZERO)],
        content_length: true,
    }
}

/// Ответ посредника.
struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Запрос `raw` (как есть) к порту `port` и ответ целиком.
fn send_raw(port: u16, raw: &[u8]) -> Resp {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    (&s).write_all(raw).unwrap();
    let mut r = BufReader::new(s);
    let (status, headers) = read_head(&mut r).unwrap();
    let body = read_body(&mut r, &headers).unwrap();
    Resp {
        status,
        headers,
        body,
    }
}

/// Запрос `line` (строка запроса и, через `\r\n`, свои заголовки) с телом `body`: `Host` и
/// `Content-Length` добавляются.
fn send(port: u16, line: &str, body: &[u8]) -> Resp {
    let mut raw = format!(
        "{line}\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    send_raw(port, &raw)
}

/// `/_zam/status` посредника; соединение запроса закрывается после ответа (`Connection: close`),
/// чтобы не попасть в счётчик следующего вызова.
fn status(p: &Proxy) -> Value {
    let r = send_raw(
        p.port,
        format!(
            "GET /_zam/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
             X-Zam-Proxy-Key: {}\r\n\r\n",
            p.key()
        )
        .as_bytes(),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    serde_json::from_slice(&r.body).unwrap()
}

/// Журнал посредника, когда в нём появилась строка с `needle` (строка пишется после ответа).
fn log_with(p: &Proxy, needle: &str) -> String {
    let t0 = Instant::now();
    loop {
        let log = p.log();
        if log.contains(needle) {
            return log;
        }
        assert!(t0.elapsed() < IO_WAIT, "нет «{needle}» в журнале:\n{log}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// П2: SSE из 5 кусков с паузами 30 мс доходит до клиента побайтно (sha256 то же) и потоком —
/// куски идут с паузами, посредник их не копит; путь с запросом, метод, тело и заголовки — у
/// заглушки как есть; в журнале — маска пути без ключа.
#[test]
fn proxy_sse_bytes_identical() {
    let events = [
        "message_start",
        "content_block_start",
        "content_block_delta",
        "content_block_stop",
        "message_stop",
    ];
    let chunks = events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let data =
                format!("event: {e}\ndata: {{\"type\":\"{e}\",\"i\":{i},\"t\":\"привет\"}}\n\n");
            let pause = Duration::from_millis(if i == 0 { 0 } else { 30 });
            (data.into_bytes(), pause)
        })
        .collect();
    let script = Scripted {
        status: 200,
        headers: vec![
            (
                "Content-Type".into(),
                "text/event-stream; charset=utf-8".into(),
            ),
            ("X-Up".into(), "1".into()),
        ],
        chunks,
        content_length: false,
    };
    let sent = script.body();
    let (p, _, seen) = setup("sse", vec![script]);
    let key = p.key();
    let req = br#"{"model":"claude-x","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut raw = format!(
        "POST /k/{key}/claude/v1/messages?beta=true HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Type: application/json\r\nAnthropic-Version: 2023-06-01\r\n\
         Content-Length: {}\r\n\r\n",
        req.len()
    )
    .into_bytes();
    raw.extend_from_slice(req);
    (&s).write_all(&raw).unwrap();
    let mut r = BufReader::new(s);
    let (st, headers) = read_head(&mut r).unwrap();
    assert_eq!(st, 200, "{headers:?}");
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/event-stream; charset=utf-8")
    );
    assert_eq!(header(&headers, "x-up"), Some("1"));
    assert_eq!(header(&headers, "transfer-encoding"), Some("chunked"));
    let mut got = read_chunk(&mut r).unwrap().expect("первый кусок");
    let t_first = Instant::now();
    while let Some(c) = read_chunk(&mut r).unwrap() {
        got.extend_from_slice(&c);
    }
    let spread = t_first.elapsed();
    assert_eq!(sha256_hex(&got), sha256_hex(&sent), "байты SSE те же");
    assert!(
        spread >= Duration::from_millis(60),
        "куски шли с паузами 30 мс (4 паузы), а дошли за {spread:?} — посредник копит ответ"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/v1/messages?beta=true");
    assert_eq!(seen[0].body_sha256, sha256_hex(req));
    assert_eq!(seen[0].header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    assert!(!seen[0].aborted.load(std::sync::atomic::Ordering::SeqCst));
    let log = log_with(&p, "/k/***/claude/v1/messages");
    assert!(
        log.contains("claude-code POST /k/***/claude/v1/messages: 200"),
        "{log}"
    );
    assert!(!log.contains(&key), "ключ в журнале:\n{log}");
}

/// §7.2, §10.1: сжатый ответ проходит без распаковки — gzip с `Content-Length` (тот же), zstd
/// потоком `chunked`; `Content-Encoding` передан; `Accept-Encoding` клиента дошёл до API как есть.
#[test]
fn proxy_json_gzip_and_zstd_identical() {
    let json_body = serde_json::to_vec(&json!({
        "id": "msg_1",
        "content": [{"type": "text", "text": "привет ".repeat(300)}],
        "usage": {"input_tokens": 12, "output_tokens": 87}
    }))
    .unwrap();
    let gz = {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&json_body).unwrap();
        e.finish().unwrap()
    };
    let zs = zstd::encode_all(&json_body[..], 3).unwrap();
    let split = |b: &[u8], n: usize| -> Vec<(Vec<u8>, Duration)> {
        b.chunks(b.len().div_ceil(n))
            .map(|c| (c.to_vec(), Duration::from_millis(10)))
            .collect()
    };
    let gz_script = Scripted {
        status: 200,
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Content-Encoding".into(), "gzip".into()),
        ],
        chunks: split(&gz, 2),
        content_length: true,
    };
    let zs_script = Scripted {
        status: 200,
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Content-Encoding".into(), "zstd".into()),
        ],
        chunks: split(&zs, 3),
        content_length: false,
    };
    let (p, _, seen) = setup("compressed", vec![gz_script, zs_script]);
    let key = p.key();
    let r = send(
        p.port,
        &format!(
            "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nAccept-Encoding: gzip, br, zstd\r\n\
             Content-Type: application/json"
        ),
        b"{}",
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.header("content-encoding"), Some("gzip"));
    assert_eq!(
        r.header("content-length"),
        Some(gz.len().to_string().as_str())
    );
    assert_eq!(r.header("transfer-encoding"), None);
    assert_eq!(sha256_hex(&r.body), sha256_hex(&gz), "gzip — те же байты");
    let r = send(
        p.port,
        &format!(
            "POST /k/{key}/codex/backend-api/codex/responses HTTP/1.1\r\n\
             Accept-Encoding: zstd\r\nContent-Type: application/json"
        ),
        b"{}",
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.header("content-encoding"), Some("zstd"));
    assert_eq!(r.header("transfer-encoding"), Some("chunked"));
    assert_eq!(sha256_hex(&r.body), sha256_hex(&zs), "zstd — те же байты");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].header("accept-encoding"), Some("gzip, br, zstd"));
    assert_eq!(seen[1].path, "/responses");
    assert_eq!(seen[1].header("accept-encoding"), Some("zstd"));
}

/// §7.2: тело запроса Codex в zstd (клиент шлёт его `chunked`) доходит до API побайтно, с
/// пересчитанным `Content-Length` и без `Transfer-Encoding`; `Content-Encoding` — как есть.
#[test]
fn proxy_request_body_zstd_identical() {
    let input = json!({
        "model": "gpt-x",
        "input": [{"type": "message", "role": "user",
                   "content": [{"type": "input_text", "text": "история ".repeat(20_000)}]}]
    });
    let zbody = zstd::encode_all(&serde_json::to_vec(&input).unwrap()[..], 3).unwrap();
    let (p, _, seen) = setup("req-zstd", vec![ok_json(br#"{"ok":true}"#)]);
    let key = p.key();
    let mut raw = format!(
        "POST /k/{key}/codex/v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Type: application/json\r\nContent-Encoding: zstd\r\n\
         Transfer-Encoding: chunked\r\n\r\n"
    )
    .into_bytes();
    for c in zbody.chunks(zbody.len().div_ceil(3)) {
        raw.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        raw.extend_from_slice(c);
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"0\r\n\r\n");
    let r = send_raw(p.port, &raw);
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.body, br#"{"ok":true}"#);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/responses");
    assert_eq!(
        seen[0].body_sha256,
        sha256_hex(&zbody),
        "тело zstd — побайтно"
    );
    assert_eq!(seen[0].header("content-encoding"), Some("zstd"));
    assert_eq!(
        seen[0].header("content-length"),
        Some(zbody.len().to_string().as_str())
    );
    assert_eq!(seen[0].header("transfer-encoding"), None);
}

/// §7.2: hop-by-hop не передаётся ни вверх (`Connection` и названный в нём заголовок,
/// `Keep-Alive`, `Proxy-Authorization`, `TE`, `Upgrade`), ни клиенту (`Keep-Alive`,
/// `Proxy-Authenticate`, `Trailer`); `Authorization` доходит без изменений, `Host` —
/// вышестоящий; значений секретов нет в журнале.
#[test]
fn proxy_hop_by_hop_filtered() {
    let script = Scripted {
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Keep-Alive".into(), "timeout=5".into()),
            ("Proxy-Authenticate".into(), "Basic".into()),
            ("Trailer".into(), "X-Sum".into()),
            ("X-Up".into(), "1".into()),
        ],
        ..ok_json(br#"{"ok":true}"#)
    };
    let (p, base, seen) = setup("hop-by-hop", vec![script]);
    let key = p.key();
    // фиктивные секреты — склейкой во время выполнения
    let auth = ["Bearer ", "sk-ant-", "fake-", "0123456789"].concat();
    let proxy_auth = ["Basic ", "dXNlcjpw", "YXNzd29yZA=="].concat();
    let raw = format!(
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: client.example\r\n\
         Connection: keep-alive, X-Drop-Me\r\nKeep-Alive: timeout=5\r\n\
         Proxy-Authorization: {proxy_auth}\r\nAuthorization: {auth}\r\nX-Drop-Me: 1\r\n\
         TE: trailers\r\nUpgrade: h2c\r\nX-Keep: 1\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    let r = send_raw(p.port, raw.as_bytes());
    assert_eq!(r.status, 200, "{}", r.text());
    for gone in ["keep-alive", "proxy-authenticate", "trailer"] {
        assert_eq!(r.header(gone), None, "{gone} у клиента: {:?}", r.headers);
    }
    assert_eq!(r.header("x-up"), Some("1"));
    let seen = seen.lock().unwrap();
    let up = &seen[0];
    for gone in [
        "connection",
        "keep-alive",
        "proxy-authorization",
        "x-drop-me",
        "te",
        "upgrade",
    ] {
        assert_eq!(
            up.header(gone),
            None,
            "{gone} дошёл вверх: {:?}",
            up.headers
        );
    }
    assert_eq!(up.header("authorization"), Some(auth.as_str()));
    assert_eq!(up.header("x-keep"), Some("1"));
    assert_eq!(up.header("host"), base.strip_prefix("http://"));
    let log = log_with(&p, "/k/***/claude/v1/messages");
    assert!(!log.contains(&auth) && !log.contains(&proxy_auth), "{log}");
}

/// §7.2: `Upgrade: websocket` — 426 от посредника, вверх ничего не уходит.
#[test]
fn proxy_websocket_426() {
    let (p, _, seen) = setup("websocket", vec![ok_json(b"{}")]);
    let key = p.key();
    let raw = format!(
        "GET /k/{key}/codex/backend-api/codex/responses HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    let r = send_raw(p.port, raw.as_bytes());
    assert_eq!(r.status, 426, "{}", r.text());
    assert!(r.text().contains("\"zam\":\"proxy\""), "{}", r.text());
    assert!(seen.lock().unwrap().is_empty());
}

/// Рецензия задачи 2: `agents.json` есть, но не разбирается, а прежнего содержимого у посредника
/// нет — маршрут агента отвечает 502 «agents.json не читается», а не уходит на адрес по умолчанию;
/// содержимого файла нет ни в ответе, ни в журнале. Файл исправлен — передача на сохранённый
/// адрес со следующего запроса.
#[test]
fn proxy_agents_file_unreadable_502() {
    let (base, seen) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    let home = common::sandbox("proxy-forward", "agents-unreadable");
    let dir = common::proxy::proxy_dir(&home);
    std::fs::create_dir_all(&dir).unwrap();
    let secret = ["gw-", "секрет-", "7"].concat();
    std::fs::write(
        dir.join("agents.json"),
        format!("{{\"v\": 1, \"agents\": {{\"claude-code\": {{\"upstream\": \"{secret}"),
    )
    .unwrap();
    let p = Proxy::start(home.clone(), &[]);
    let key = p.key();
    let line = format!("POST /k/{key}/claude/v1/messages HTTP/1.1");
    let r = send(p.port, &line, b"{}");
    assert_eq!(r.status, 502, "{}", r.text());
    let body: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(body["zam"], "proxy", "{body}");
    assert_eq!(body["error"], "agents_file", "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("agents.json не читается")),
        "{body}"
    );
    assert!(!r.text().contains(&secret), "{}", r.text());
    assert!(seen.lock().unwrap().is_empty(), "запрос ушёл вверх");
    let log = log_with(&p, "/k/***/claude/v1/messages: 502 agents_file");
    assert!(log.contains("маршруты агентов отвечают 502"), "{log}");
    assert!(!log.contains(&secret) && !log.contains(&key), "{log}");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true, "upstream": base}}}),
    );
    let r = send(p.port, &line, b"{}");
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// §7.1: хост Kimi не из `agents.json` — 403, вверх ничего не уходит; хост из `kimi_hosts` —
/// передача на его адрес; чужой ключ — 403, неизвестный префикс — 404.
#[test]
fn proxy_kimi_unknown_host_403() {
    let (p, _, seen) = setup("kimi-host", vec![ok_json(br#"{"ok":true}"#)]);
    let key = p.key();
    let r = send(
        p.port,
        &format!("POST /k/{key}/kimi/evil.example/coding/v1/chat/completions HTTP/1.1"),
        b"{}",
    );
    assert_eq!(r.status, 403, "{}", r.text());
    assert!(seen.lock().unwrap().is_empty());
    let other = format!(
        "{}{}",
        if key.starts_with('0') { '1' } else { '0' },
        &key[1..]
    );
    let r = send(
        p.port,
        &format!("POST /k/{other}/kimi/{KIMI_HOST}/coding/v1/chat/completions HTTP/1.1"),
        b"{}",
    );
    assert_eq!(r.status, 403, "{}", r.text());
    let r = send(p.port, &format!("POST /k/{key}/gemini/v1 HTTP/1.1"), b"{}");
    assert_eq!(r.status, 404, "{}", r.text());
    assert!(seen.lock().unwrap().is_empty());
    let r = send(
        p.port,
        &format!("POST /k/{key}/kimi/{KIMI_HOST}/coding/v1/chat/completions HTTP/1.1"),
        b"{}",
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/coding/v1/chat/completions");
}

/// Review Focus 1: клиент закрыл соединение посреди SSE, пока API молчит (следующий кусок — через
/// 10 с), — посредник закрывает соединение вверх за ≤ 1 с, поток соединения завершается, в
/// `/_zam/status` открыто только соединение самого запроса.
#[test]
fn proxy_client_abort_closes_upstream() {
    let script = Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "text/event-stream".into())],
        chunks: vec![
            (b"event: ping\ndata: {}\n\n".to_vec(), Duration::ZERO),
            (
                b"event: late\ndata: {}\n\n".to_vec(),
                Duration::from_secs(10),
            ),
        ],
        content_length: false,
    };
    let (p, _, seen) = setup("client-abort", vec![script]);
    let key = p.key();
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    (&s).write_all(
        format!(
            "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
             Content-Length: 2\r\n\r\n{{}}"
        )
        .as_bytes(),
    )
    .unwrap();
    let mut r = BufReader::new(s);
    let (st, headers) = read_head(&mut r).unwrap();
    assert_eq!(st, 200, "{headers:?}");
    let first = read_chunk(&mut r).unwrap().expect("первый кусок");
    assert_eq!(first, b"event: ping\ndata: {}\n\n");
    let aborted = std::sync::Arc::clone(&seen.lock().unwrap()[0].aborted);
    assert!(!aborted.load(std::sync::atomic::Ordering::SeqCst));
    drop(r);
    let t0 = Instant::now();
    while !aborted.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(
            t0.elapsed() <= Duration::from_secs(1),
            "посредник не закрыл соединение вверх за 1 с после обрыва клиента"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let t1 = Instant::now();
    loop {
        let v = status(&p);
        if v["connections"] == 1 {
            break;
        }
        assert!(
            t1.elapsed() < IO_WAIT,
            "поток соединения не завершился: {v}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = log_with(&p, "ответ не отправлен (POST /k/***/claude/v1/messages)");
    assert!(!log.contains(&key), "{log}");
}

/// П3 (проверка CI): время до первого байта ответа через посредник — не больше прямого + 50 мс
/// (медиана из 20); строгие +10 мс — замер задачи 14. Печать `ZAM_TIMING proxy_ttfb …`.
#[test]
fn proxy_ttfb_overhead() {
    let (p, base, _) = setup("ttfb", vec![ok_json(br#"{"ok":true}"#)]);
    let key = p.key();
    let direct_port: u16 = base.rsplit(':').next().unwrap().parse().unwrap();
    let ttfb = |port: u16, path: &str| -> Duration {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_nodelay(true).unwrap();
        s.set_read_timeout(Some(IO_WAIT)).unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
             Connection: close\r\nContent-Length: 2\r\n\r\n{{}}"
        );
        let t0 = Instant::now();
        (&s).write_all(req.as_bytes()).unwrap();
        let mut b = [0u8; 1];
        (&s).read_exact(&mut b).unwrap();
        let d = t0.elapsed();
        let mut rest = Vec::new();
        (&s).read_to_end(&mut rest).unwrap();
        assert!(
            rest.ends_with(br#"{"ok":true}"#),
            "{}",
            String::from_utf8_lossy(&rest)
        );
        d
    };
    let via = format!("/k/{key}/claude/v1/messages");
    // прогрев: первое соединение, чтение agents.json
    ttfb(direct_port, "/v1/messages");
    ttfb(p.port, &via);
    let (mut direct, mut proxied) = (Vec::new(), Vec::new());
    for _ in 0..20 {
        direct.push(ttfb(direct_port, "/v1/messages"));
        proxied.push(ttfb(p.port, &via));
    }
    let (d50, p50) = (
        common::quantile(&direct, 50),
        common::quantile(&proxied, 50),
    );
    eprintln!(
        "ZAM_TIMING proxy_ttfb: прямо {}; через посредник {}; добавка p50 {:.1} мс",
        common::stats(&direct),
        common::stats(&proxied),
        p50.saturating_sub(d50).as_secs_f64() * 1000.0
    );
    assert!(
        p50 <= d50 + Duration::from_millis(50),
        "медиана через посредник {p50:?} > прямо {d50:?} + 50 мс"
    );
}
