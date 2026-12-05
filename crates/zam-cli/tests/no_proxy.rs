//! Клиент `zam` соединяется с сервером памяти напрямую: переменные прокси окружения агента
//! (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`) не применяются (решение владельца 2026-12-05,
//! 0.0.34-m8.9.1). Повод: хуки zam в окружении Codex с прокси шли к серверу в LAN через внешний
//! прокси и падали «CONNECT proxy failed: 503».
//!
//! Сервер — на `127.0.0.2`, а не на `127.0.0.1`: до 0.0.34 мимо прокси шли только
//! `127.0.0.1`, `localhost` и `::1`, и тест на них не отличил бы старое поведение. Весь
//! `127.0.0.0/8` — петля на Windows и Linux (macOS без псевдонима — нет, его в CI нет).
mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Слушатель в фоновом потоке: на каждое соединение читает заголовки запроса, отвечает
/// `status` с телом `body` и считает соединения.
fn listener(addr: &str, status: u16, body: &'static str) -> (String, Arc<AtomicUsize>) {
    let l = TcpListener::bind(addr).unwrap();
    let at = l.local_addr().unwrap().to_string();
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            h2.fetch_add(1, Ordering::SeqCst);
            let mut r = BufReader::new(conn.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let mut c = conn;
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (at, hits)
}

#[test]
fn proxy_env_vars_are_ignored() {
    // «прокси» отвечает 503, как внешний прокси на CONNECT к адресу в локальной сети
    let (proxy, proxy_hits) = listener("127.0.0.1:0", 503, "");
    let (server, server_hits) = listener(
        "127.0.0.2:0",
        200,
        r#"{"status":"ok","version":"0.0.0-test","git_sha":"test"}"#,
    );
    let dir = common::sandbox("cli", "no-proxy-cwd");
    let proxy_url = format!("http://{proxy}");
    let mut c = common::zam_cmd();
    c.args(["status", "--json"])
        .env("ZAM_URL", format!("http://{server}"))
        .env("ZAM_TOKEN", "zam_test_token")
        .env("HOME", &dir)
        .env("USERPROFILE", &dir)
        .current_dir(&dir);
    for k in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        c.env(k, &proxy_url);
    }
    c.env_remove("NO_PROXY").env_remove("no_proxy");
    let o = c.output().unwrap();
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert_eq!(
        proxy_hits.load(Ordering::SeqCst),
        0,
        "клиент пошёл через прокси окружения; stderr: {stderr}"
    );
    assert!(
        server_hits.load(Ordering::SeqCst) >= 1,
        "запрос не дошёл до сервера напрямую; stderr: {stderr}"
    );
    assert!(!stderr.contains("proxy"), "{stderr}");
}
