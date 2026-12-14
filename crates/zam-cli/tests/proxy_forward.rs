//! Передача вверх посредника памяти (M9.1 §7.1, §7.2, §10.1; задача 2): побайтная передача SSE,
//! сжатых ответов и тел запросов, фильтр hop-by-hop, 426, 403 для чужого хоста Kimi, 502 при
//! нечитаемом `agents.json`, обрыв клиента посреди потока (Review Focus 1), добавка ко времени
//! первого байта (П3). Прокси агента (§4.3; задача 3): прокси из `.env` Codex и `env` настроек
//! Claude Code — через подставной HTTP-прокси ([`fake_proxy`]). Поток разбора шагов (§7.5, §10.1;
//! задача 5): огромное тело Codex в zstd и бомба распаковки не задерживают передачу
//! (Review Focus 3).
//!
//! Посредник — процесс `zam proxy serve` ([`common::proxy`]), вышестоящий API — заглушка в
//! процессе теста ([`common::upstream`]). `agents.json` песочницы направляет `upstream` Claude и
//! Codex и хост Kimi [`KIMI_HOST`] на адрес заглушки.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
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

/// Коды и тела 3xx/5xx API передаются клиенту как есть, включая `Location` и служебный заголовок;
/// посредник не превращает их в собственную ошибку и не следует перенаправлению.
#[test]
fn proxy_upstream_redirect_and_error_pass_through() {
    let redirect = Scripted {
        status: 302,
        headers: vec![
            ("Content-Type".into(), "text/plain".into()),
            ("Location".into(), "https://api.example/retry".into()),
            ("X-Up".into(), "redirect".into()),
        ],
        chunks: vec![(b"redirect body".to_vec(), Duration::ZERO)],
        content_length: true,
    };
    let failed = Scripted {
        status: 503,
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Retry-After".into(), "7".into()),
        ],
        chunks: vec![(br#"{"error":"busy"}"#.to_vec(), Duration::ZERO)],
        content_length: true,
    };
    let (p, _, _) = setup("status-pass-through", vec![redirect, failed]);
    let key = p.key();
    let line = format!("POST /k/{key}/claude/v1/messages HTTP/1.1");
    let r = send(p.port, &line, b"{}");
    assert_eq!(r.status, 302, "{}", r.text());
    assert_eq!(r.body, b"redirect body");
    assert_eq!(r.header("location"), Some("https://api.example/retry"));
    assert_eq!(r.header("x-up"), Some("redirect"));
    let r = send(p.port, &line, b"{}");
    assert_eq!(r.status, 503, "{}", r.text());
    assert_eq!(r.body, br#"{"error":"busy"}"#);
    assert_eq!(r.header("retry-after"), Some("7"));
}

/// Отказ TCP-соединения к вышестоящему API — собственный 502 посредника с JSON ошибки, а не
/// обрыв соединения или ложный ответ модели.
#[test]
fn proxy_upstream_connection_refused_502() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let home = common::sandbox("proxy-forward", "connection-refused");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true, "upstream": base}}}),
    );
    let p = Proxy::start(home, &[]);
    let r = send(
        p.port,
        &format!("POST /k/{}/claude/v1/messages HTTP/1.1", p.key()),
        b"{}",
    );
    assert_eq!(r.status, 502, "{}", r.text());
    let body: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(body["zam"], "proxy", "{body}");
    assert!(body.get("error").is_some(), "{body}");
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

/// Тело короче `Content-Length` сверху — неполный ответ: посредник закрывает соединение и пишет
/// причину в журнал, а не считает обрыв полным телом.
#[test]
fn proxy_short_content_length_is_incomplete() {
    let script = Scripted {
        status: 200,
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Content-Length".into(), "10".into()),
        ],
        chunks: vec![(b"{}".to_vec(), Duration::ZERO)],
        content_length: true,
    };
    let (p, _, _) = setup("short-content-length", vec![script]);
    let key = p.key();
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    (&s).write_all(
        format!(
            "POST /k/{key}/claude/v1/messages/count_tokens HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                 Content-Length: 2\r\n\r\n{{}}"
        )
        .as_bytes(),
    )
    .unwrap();
    let mut raw = Vec::new();
    (&s).read_to_end(&mut raw).unwrap();
    let text = String::from_utf8(raw).unwrap();
    assert!(text.starts_with("HTTP/1.1 200 "), "{text}");
    assert!(text.ends_with("\r\n\r\n{}"), "{text}");
    log_with(&p, "тело сверху оборвалось");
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
/// `Proxy-Authenticate`, `Trailer`); `Authorization`, все повторы `anthropic-beta` (в том числе
/// OAuth-capability) и `anthropic-version` доходят без изменений, `Host` — вышестоящий; значений
/// секретов нет в журнале.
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
    let beta = [
        "claude-code-test,oauth-test-capability",
        "future-capability-test",
    ];
    let raw = format!(
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: client.example\r\n\
         Connection: keep-alive, X-Drop-Me\r\nKeep-Alive: timeout=5\r\n\
         Proxy-Authorization: {proxy_auth}\r\nAuthorization: {auth}\r\nX-Drop-Me: 1\r\n\
         anthropic-beta: {}\r\nAnthropic-Beta: {}\r\nanthropic-version: 2023-06-01\r\n\
         TE: trailers\r\nUpgrade: h2c\r\nX-Keep: 1\r\nContent-Length: 2\r\n\r\n{{}}",
        beta[0], beta[1]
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
    assert_eq!(up.header("anthropic-version"), Some("2023-06-01"));
    let got_beta: Vec<&str> = up
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("anthropic-beta"))
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(got_beta, beta, "capabilities переданы без allowlist");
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

/// Строки заголовков запросов к подставному прокси по порядку (у туннеля — только запрос
/// `CONNECT`, байты внутри туннеля сюда не попадают).
type ProxyLines = Arc<Mutex<Vec<String>>>;

/// Подставной HTTP-прокси агента в фоновом потоке: порт и строки принятых запросов. `CONNECT` при
/// `tunnel` — ответ 200 и туннель к цели (байты в обе стороны до закрытия); иначе и на прочие
/// запросы — 502 и закрытие.
fn fake_proxy(tunnel: bool) -> (u16, ProxyLines) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let lines = ProxyLines::default();
    let l2 = Arc::clone(&lines);
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(conn) = conn else { break };
            let lines = Arc::clone(&l2);
            std::thread::spawn(move || proxy_conn(conn, tunnel, &lines));
        }
    });
    (port, lines)
}

/// Соединение с подставным прокси ([`fake_proxy`]).
fn proxy_conn(conn: TcpStream, tunnel: bool, lines: &Mutex<Vec<String>>) {
    let _ = conn.set_read_timeout(Some(IO_WAIT));
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = line.trim_end().to_string();
        if line.is_empty() {
            break;
        }
        head.push(line);
    }
    lines.lock().unwrap().extend(head.iter().cloned());
    let target = head
        .first()
        .and_then(|l| l.strip_prefix("CONNECT "))
        .and_then(|l| l.split(' ').next());
    let up = match target {
        Some(t) if tunnel => TcpStream::connect(t).ok(),
        _ => None,
    };
    let mut w = conn;
    let Some(up) = up else {
        let _ = w.write_all(
            b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = w.shutdown(Shutdown::Write);
        return;
    };
    if w.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .is_err()
    {
        return;
    }
    let mut up_r = up.try_clone().unwrap();
    let mut down_w = w.try_clone().unwrap();
    let down = std::thread::spawn(move || {
        let _ = std::io::copy(&mut up_r, &mut down_w);
        let _ = down_w.shutdown(Shutdown::Write);
    });
    let mut up_w = up;
    let _ = std::io::copy(&mut r, &mut up_w);
    let _ = up_w.shutdown(Shutdown::Write);
    let _ = down.join();
}

/// §4.3: прокси из `.env` Codex (BOM, `export`, кавычки, CRLF) — запрос к `http://`-заглушке идёт
/// через него: прокси получил `CONNECT` к адресу заглушки с учётными данными из адреса прокси,
/// заглушка — сам запрос, клиент — её ответ. ureq 3 ходит через HTTP-прокси туннелем `CONNECT` и к
/// `http://` (абсолютной формы запроса у него нет) **[решение исполнителя M9.1: проверка — по
/// `CONNECT`]**. Значение прокси не попадает в журнал посредника.
#[test]
fn proxy_uses_agent_http_proxy() {
    let (base, seen) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    let (proxy_port, lines) = fake_proxy(true);
    let home = common::sandbox("proxy-forward", "agent-http-proxy");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"codex": {"enabled": true, "upstream": base}}}),
    );
    // учётные данные прокси — склейкой во время выполнения
    let user_pass = ["zam-", "user:", "pa", "ss-1"].concat();
    let proxy_url = format!("http://{user_pass}@127.0.0.1:{proxy_port}");
    let codex = home.join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(
        codex.join(".env"),
        format!("\u{feff}# прокси Codex\r\nexport HTTP_PROXY=\"{proxy_url}\"\r\n"),
    )
    .unwrap();
    let p = Proxy::start(home, &[]);
    let key = p.key();
    let r = send(
        p.port,
        &format!("POST /k/{key}/codex/v1/responses HTTP/1.1"),
        b"{}",
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.body, br#"{"ok":true}"#);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/responses");
    let lines = lines.lock().unwrap();
    let authority = base.strip_prefix("http://").unwrap();
    assert_eq!(
        lines.first().map(String::as_str),
        Some(format!("CONNECT {authority} HTTP/1.1").as_str()),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l
            .to_ascii_lowercase()
            .starts_with("proxy-authorization: basic ")),
        "учётные данные из адреса прокси: {lines:?}"
    );
    let log = log_with(&p, "/k/***/codex/v1/responses");
    assert!(log.contains("через прокси агента"), "{log}");
    assert!(
        !log.contains(&user_pass) && !log.contains(&proxy_url),
        "{log}"
    );
}

/// §4.3, §10.1: прокси из `env` настроек Claude Code (ключ в нижнем регистре; `NO_PROXY` с
/// добавкой `enable` петлю не затрагивает) и вышестоящий `https://upstream.invalid` — прокси
/// получил `CONNECT upstream.invalid:443` (имя разрешает прокси, не посредник), ответил 502 —
/// клиент получил 502 посредника; `Authorization` клиента до прокси не дошёл (он — внутри
/// туннеля) и не попал в журнал.
#[test]
fn proxy_connect_via_agent_proxy() {
    let (proxy_port, lines) = fake_proxy(false);
    let home = common::sandbox("proxy-forward", "agent-connect");
    write_agents(
        &home,
        &json!({
            "v": 1,
            "agents": {"claude-code": {"enabled": true, "upstream": "https://upstream.invalid"}}
        }),
    );
    let claude = home.join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let settings = json!({
        "env": {
            "https_proxy": format!("http://127.0.0.1:{proxy_port}"),
            "NO_PROXY": "127.0.0.1,localhost",
        }
    });
    std::fs::write(claude.join("settings.json"), settings.to_string()).unwrap();
    let p = Proxy::start(home, &[]);
    let key = p.key();
    let auth = ["Bearer ", "sk-ant-", "fake-", "4242"].concat();
    let r = send(
        p.port,
        &format!("POST /k/{key}/claude/v1/messages HTTP/1.1\r\nAuthorization: {auth}"),
        b"{}",
    );
    assert_eq!(r.status, 502, "{}", r.text());
    let body: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(body["zam"], "proxy", "{body}");
    assert_eq!(body["error"], "upstream", "{body}");
    let lines = lines.lock().unwrap();
    assert_eq!(
        lines.first().map(String::as_str),
        Some("CONNECT upstream.invalid:443 HTTP/1.1"),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.to_ascii_lowercase().starts_with("authorization:") || l.contains(&auth)),
        "Authorization у прокси: {lines:?}"
    );
    let log = log_with(&p, "/k/***/claude/v1/messages: 502");
    assert!(log.contains("прокси агента"), "{log}");
    assert!(!log.contains(&auth) && !log.contains(&key), "{log}");
}

/// Срок появления строки шага в журнале: разбор десятков МиБ в отладочной сборке идёт секунды.
const STEP_WAIT: Duration = Duration::from_secs(120);

/// Имя файла сессии посредника: первые 16 hex-символов `blake3("<агент>:<сессия>")`.
fn session_hex(agent: &str, session: &str) -> String {
    blake3::hash(format!("{agent}:{session}").as_bytes()).to_hex()[..16].to_string()
}

/// Строка журнала посредника с `needle`, когда она появилась (не дольше [`STEP_WAIT`]).
fn log_line(p: &Proxy, needle: &str) -> String {
    let t0 = Instant::now();
    loop {
        if let Some(l) = p.log().lines().find(|l| l.contains(needle)) {
            return l.to_string();
        }
        assert!(
            t0.elapsed() < STEP_WAIT,
            "нет «{needle}» в журнале:\n{}",
            p.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Кадр zstd с данными `data`.
fn zframe(data: &[u8]) -> Vec<u8> {
    zstd::encode_all(data, 1).unwrap()
}

/// Путь Codex к модели (после `/codex`): шаг и разбор.
const CODEX_MODEL: &str = "/backend-api/codex/responses";
/// Опорный путь Codex без шага (не запрос к модели, `is_model_call` посредника): передача та же,
/// разбора нет.
const CODEX_REF: &str = "/backend-api/codex/zam-test-ref";

/// Соединение с посредником (keep-alive — несколько запросов подряд).
fn connect(p: &Proxy) -> BufReader<TcpStream> {
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    BufReader::new(s)
}

/// Запрос Codex сессии `session` на путь `path` (после `/codex`) с телом `body` в zstd по
/// соединению `c`: время от конца отправки тела до заголовков ответа и ответ целиком.
fn codex_zstd(
    c: &mut BufReader<TcpStream>,
    key: &str,
    path: &str,
    session: &str,
    body: &[u8],
) -> (Duration, Resp) {
    let meta = json!({"session_id": session, "turn_id": "turn-fx-1"}).to_string();
    let head = format!(
        "POST /k/{key}/codex{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Type: application/json\r\nContent-Encoding: zstd\r\n\
         x-codex-turn-metadata: {meta}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    c.get_mut().write_all(head.as_bytes()).unwrap();
    c.get_mut().write_all(body).unwrap();
    let t0 = Instant::now();
    let (status, headers) = read_head(c).unwrap();
    let ttfb = t0.elapsed();
    let body = read_body(c, &headers).unwrap();
    (
        ttfb,
        Resp {
            status,
            headers,
            body,
        },
    )
}

/// Review Focus 3 (задача 5, §7.5, §10.1): тело Codex больше 40 МиБ в zstd (кадры случайного
/// base64, распакованно ~54 МиБ истории; разбор в отладочной сборке — секунды) не задерживает
/// передачу (раунды исправлений 1–2):
/// - **детерминированная проверка** — малый запрос **по тому же keep-alive-соединению** сразу
///   следом получил первый байт, а шага огромного в журнале ещё нет: разбор в потоке соединения
///   записал бы шаг раньше, чем поток прочёл следующий запрос;
/// - **эвристика** — первый байт огромного не позже опорного запроса того же тела на путь без
///   шага ([`CODEX_REF`], сделан первым, без фоновой работы) с запасом против шума: вдвое и
///   500 мс. Распаковку и разбор до передачи вверх ловит только этот порог: в release, где разбор
///   быстрый, — слабо.
///
/// Шаг огромного запроса — с запросом пользователя, без `partial`; состояние сессии на диске.
/// Бомба распаковки (300 МиБ нулей в 30 КиБ zstd) — передана побайтно и целиком, шаг `partial`
/// без содержимого. В журнале нет текста запроса. Печать `ZAM_TIMING proxy_huge_zstd`.
#[test]
fn proxy_huge_zstd_body_partial_not_blocking() {
    let (p, _, seen) = setup("huge-zstd", vec![ok_json(br#"{"ok":true}"#)]);
    // случайный base64 (xorshift): zstd его почти не сжимает
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let abc = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let noise: String = (0..1usize << 20)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            char::from(abc[(x & 63) as usize])
        })
        .collect();
    let item = json!({"type": "message", "role": "user",
                      "content": [{"type": "input_text", "text": noise}]});
    let question = "последний вопрос о длинной истории";
    let last = json!({"type": "message", "role": "user",
                      "content": [{"type": "input_text", "text": question}]});
    let item_frame = zframe(format!("{item},").as_bytes());
    let n = (40usize << 20) / item_frame.len() + 1;
    let mut huge = zframe(br#"{"model":"gpt-x","input":["#);
    for _ in 0..n {
        huge.extend_from_slice(&item_frame);
    }
    huge.extend_from_slice(&zframe(format!("{last}]}}").as_bytes()));
    assert!(huge.len() >= 40 << 20, "{}", huge.len());
    let small = zframe(br#"{"model":"gpt-x","input":[]}"#);
    let bomb = zframe(&vec![0u8; 1 << 20]).repeat(300);
    assert!(bomb.len() < 256 * 1024, "{}", bomb.len());

    let key = p.key();
    let huge_hex = session_hex("codex", "sess-huge-fx");
    let huge_step = format!("шаг codex {huge_hex}: ");

    // прогрев (первое соединение вверх, ленивые настройки) и опорный запрос — без шага
    let (_, r) = codex_zstd(&mut connect(&p), &key, CODEX_REF, "sess-ref-fx", &small);
    assert_eq!(r.status, 200, "{}", r.text());
    let (ttfb_ref, r) = codex_zstd(&mut connect(&p), &key, CODEX_REF, "sess-ref-fx", &huge);
    assert_eq!(r.status, 200, "{}", r.text());

    // огромный запрос и малый следом — по одному keep-alive-соединению
    let mut c = connect(&p);
    let (ttfb_huge, r) = codex_zstd(&mut c, &key, CODEX_MODEL, "sess-huge-fx", &huge);
    let done_huge = Instant::now();
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.body, br#"{"ok":true}"#);
    assert!(
        r.header("connection")
            .is_none_or(|v| !v.eq_ignore_ascii_case("close")),
        "соединение должно остаться открытым: {:?}",
        r.headers
    );
    let (ttfb_small, r) = codex_zstd(&mut c, &key, CODEX_MODEL, "sess-small-fx", &small);
    let at_small = p.log();
    assert_eq!(r.status, 200, "{}", r.text());
    // детерминированная проверка: поток соединения не занят разбором огромного тела
    assert!(
        !at_small.contains(&huge_step),
        "малый запрос того же соединения ждал разбора огромного (TTFB {ttfb_small:?}):\n{at_small}"
    );
    // эвристика: распаковка и разбор до передачи вверх задержали бы первый байт (порог)
    assert!(
        ttfb_huge <= ttfb_ref * 2 + Duration::from_millis(500),
        "первый байт огромного запроса {ttfb_huge:?} при опорном {ttfb_ref:?} — передача, \
         похоже, ждала распаковки или разбора"
    );
    let huge_line = log_line(&p, &huge_step);
    let step_after = done_huge.elapsed();
    assert!(
        huge_line.contains("№1, класс main, статус 200"),
        "{huge_line}"
    );
    assert!(huge_line.contains(", запрос"), "{huge_line}");
    assert!(!huge_line.contains("partial"), "{huge_line}");

    let (_, r) = codex_zstd(&mut connect(&p), &key, CODEX_MODEL, "sess-bomb-fx", &bomb);
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.body, br#"{"ok":true}"#, "передача бомбы завершена");
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert_eq!(
            seen[1].body_sha256,
            sha256_hex(&huge),
            "опорное тело — побайтно"
        );
        assert_eq!(seen[2].body_sha256, sha256_hex(&huge), "тело — побайтно");
        assert_eq!(seen[4].body_sha256, sha256_hex(&bomb), "бомба — побайтно");
    }
    let bomb_hex = session_hex("codex", "sess-bomb-fx");
    let bomb_line = log_line(&p, &format!("шаг codex {bomb_hex}: "));
    assert!(bomb_line.contains("partial"), "{bomb_line}");
    assert!(!bomb_line.contains(", запрос"), "{bomb_line}");
    let state: Value = serde_json::from_slice(
        &std::fs::read(
            common::proxy::proxy_dir(&p.home)
                .join("sessions")
                .join(format!("{huge_hex}.json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(state["v"], 1, "{state}");
    assert_eq!(state["seq"], 1, "{state}");
    assert_eq!(state["branches"]["main"]["count"], n + 1, "{state}");
    let log = p.log();
    assert!(!log.contains(question), "текст запроса в журнале:\n{log}");
    eprintln!(
        "ZAM_TIMING proxy_huge_zstd: тело {:.1} МиБ в zstd; первый байт {ttfb_huge:?} (опорный \
         без разбора {ttfb_ref:?}), малый запрос следом {ttfb_small:?}; шаг огромного готов \
         через {step_after:?} после ответа",
        huge.len() as f64 / f64::from(1 << 20)
    );
}
