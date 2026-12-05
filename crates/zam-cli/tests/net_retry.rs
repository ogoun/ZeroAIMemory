//! Повторы при сбое сети через бинарник (M8.9 T10, ревью A-I3 и A-m6): команда повторяет `GET`
//! после 503 и пишет строку повтора в stderr; `zam mcp` повторяет вызов инструмента с ключом
//! идемпотентности, без ключа отдаёт агенту ответ 503 как есть, строки повтора не пишет. Повторы
//! включены ([`common::NET_RETRY_ON`]); сервер — заглушка.
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

/// `zam` теста с адресом заглушки `url`, токеном и «домашним» каталогом в песочнице `name`.
fn zam(name: &str, url: &str) -> assert_cmd::Command {
    let dir = common::sandbox("cli-net-retry", name);
    let home = dir.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut c = common::zam_cmd();
    c.env(common::NET_RETRY_ON.0, common::NET_RETRY_ON.1)
        .env("ZAM_URL", url)
        .env("ZAM_TOKEN", "zam_test_token")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .current_dir(&dir);
    c
}

/// Команда (`zam guide`, `GET /agent-guide`): 503, затем 200 — успех после одного повтора через
/// 1 с, в stderr — строка повтора с причиной.
#[test]
fn command_retries_gateway_with_notice() {
    let (url, seen) = common::stub_with(Arc::new(|_: &str, p: &str, n: usize| {
        if p.starts_with("/api/v1/agent-guide") && n == 0 {
            (503, r#"{"detail":"перезапуск"}"#, Duration::ZERO)
        } else {
            (200, "# протокол", Duration::ZERO)
        }
    }));
    let o = zam("command", &url).arg("guide").output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{o:?}");
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("# протокол"),
        "{o:?}"
    );
    assert_eq!(seen.lock().unwrap().len(), 2, "один повтор");
    assert_eq!(
        err.trim(),
        "сервер недоступен (HTTP 503), повтор через 1 с…",
        "{err}"
    );
}

/// `zam mcp`: вызов с ключом идемпотентности в аргументах — 503, затем 200 (повтор); вызов без
/// ключа — 503 без повтора, агенту — ошибка JSON-RPC с HTTP 503. Строки повтора в stderr нет:
/// у `zam mcp` сбой — в ответе.
#[test]
fn mcp_retries_only_idempotent_calls() {
    let first_keyed = Arc::new(AtomicBool::new(true));
    let (url, seen) =
        common::stub_body(Arc::new(move |_: &str, _: &str, _: usize, req: &Value| {
            let keyed = req["params"]["arguments"]["idempotency_key"].is_string();
            let status = if !keyed || first_keyed.swap(false, Ordering::SeqCst) {
                503
            } else {
                200
            };
            let body = if status == 200 {
                json!({"jsonrpc": "2.0", "id": req["id"],
                       "result": {"content": [{"type": "text", "text": "ок"}]}})
                .to_string()
            } else {
                r#"{"detail":"перезапуск"}"#.to_string()
            };
            (status, body, Duration::ZERO)
        }));
    let stdin = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "memory_log",
                          "arguments": {"kind": "task", "title": "t", "idempotency_key": "k1"}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "memory_log", "arguments": {"kind": "task", "title": "u"}}}),
    ]
    .map(|v| v.to_string())
    .join("\n")
        + "\n";
    let o = zam("mcp", &url)
        .arg("mcp")
        .write_stdin(stdin)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let out: Vec<Value> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_id = |id: i64| out.iter().find(|v| v["id"] == id).cloned().unwrap();
    assert_eq!(by_id(1)["result"]["content"][0]["text"], "ок", "{out:?}");
    let e = by_id(2);
    assert!(
        e["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("HTTP 503")),
        "{e}"
    );
    let reqs = seen.lock().unwrap();
    let keyed = reqs
        .iter()
        .filter(|(_, _, b)| b["params"]["arguments"]["idempotency_key"].is_string())
        .count();
    assert_eq!((keyed, reqs.len() - keyed), (2, 1), "{reqs:?}");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("повтор через"), "{err}");
}
