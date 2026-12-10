//! Сквозная проверка режимов `memory` и `limit` у процесса `zam proxy serve`.
//!
//! Заглушка сервера zam отдаёт пакет памяти, заглушка API сохраняет исходные байты запросов.
//! Проверяются сжатые тела Kimi/Codex, эпоха внутри хода, локальные ответы сжатия, один откат на
//! 400/422 и восстановление маркера Codex после перезапуска посредника.
mod common;

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::proxy::{IO_WAIT, Proxy, proxy_dir, read_body, read_head, write_agents};
use common::upstream::{Scripted, SeenReq, SeenReqs, upstream};
use serde_json::{Value, json};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e62";
const TOKEN: &str = "zam_test_token";
const KIMI_HOST: &str = "api.kimi.test";
const PACK: &str = "<session-memory version=\"1\">\n- Запрос пользователя: прежний факт\n  решение: использовать память\n</session-memory>";

struct Sandbox {
    repo: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let w = common::sandbox("proxy-context", name);
        let home = w.join("home");
        let repo = w.join("repo");
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Посредник\"\n"),
        )
        .unwrap();
        Sandbox { repo, home }
    }

    fn server(&self, url: &str) {
        let text = format!(
            "url = \"{url}\"\n\n[code]\nauto = false\n\n[servers.\"{url}\"]\ntoken = \"{TOKEN}\"\n"
        );
        std::fs::write(self.home.join(".zeroaimemory/config.toml"), text).unwrap();
    }

    fn register(&self, agent: &str, session: &str, mode: &str) {
        let dir = proxy_dir(&self.home).join("reg");
        std::fs::create_dir_all(&dir).unwrap();
        let root = self.repo.to_string_lossy();
        let hex = blake3::hash(format!("{agent}:{session}").as_bytes()).to_hex()[..16].to_string();
        let r = json!({"agent": agent, "session_id": session, "cwd": root, "root": root,
                       "solution": G, "modes": {"default": mode},
                       "at": "2026-12-10T10:00:00Z"});
        std::fs::write(dir.join(format!("{hex}.json")), r.to_string()).unwrap();
    }
}

fn ok_json(body: &[u8]) -> Scripted {
    Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "application/json".into())],
        chunks: vec![(body.to_vec(), Duration::ZERO)],
        content_length: true,
    }
}

fn zam_stub() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, path: &str, _: usize, v: &Value| {
        if path == "/api/v1/health" {
            return (
                200,
                json!({"status":"ok","features":["memory_proxy"]}).to_string(),
                Duration::ZERO,
            );
        }
        if path.starts_with("/api/v1/proxy/settings") {
            let body = json!({"solution":G,"default":"memory","agents":{},
                "modes":{"claude-code":"memory","codex":"memory","kimi-code":"memory"},
                "limit_tokens":{},"available":["normal","limit","memory"],"rev":1});
            return (200, body.to_string(), Duration::ZERO);
        }
        if path.starts_with("/api/v1/sessions/") && path.ends_with("/context") {
            let body = json!({"version":1,"pack":PACK,"through_seq":7,
                              "sha256":"fixture","tokens":20,"truncated":false});
            return (200, body.to_string(), Duration::ZERO);
        }
        let n = v["steps"].as_array().map_or(0, Vec::len);
        (
            200,
            json!({"accepted":n,"duplicates":0,"renumbered":0}).to_string(),
            Duration::ZERO,
        )
    }))
}

fn agents(home: &Path, base: &str, kimi: bool) {
    let mut all = json!({
        "claude-code":{"enabled":true,"upstream":base},
        "codex":{"enabled":true,"upstream":base}
    });
    if kimi {
        all["kimi-code"] = json!({"enabled":true,"kimi_hosts":{KIMI_HOST:base}});
    }
    write_agents(home, &json!({"v":1,"agents":all}));
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

fn decoded(req: &SeenReq) -> Value {
    let mut plain = Vec::new();
    match req.header("content-encoding") {
        Some("gzip") => {
            flate2::read::MultiGzDecoder::new(&req.body[..])
                .read_to_end(&mut plain)
                .unwrap();
        }
        Some("zstd") => {
            zstd::stream::read::Decoder::with_buffer(&req.body[..])
                .unwrap()
                .read_to_end(&mut plain)
                .unwrap();
        }
        None | Some("identity") => {
            plain = req.body.clone();
        }
        other => panic!("неожиданное Content-Encoding: {other:?}"),
    };
    serde_json::from_slice(&plain).unwrap()
}

fn send(
    p: &Proxy,
    path: &str,
    extra: &str,
    body: &Value,
    encoding: Option<&str>,
) -> (u16, Vec<u8>) {
    let plain = body.to_string().into_bytes();
    let bytes = match encoding {
        Some("gzip") => gzip(&plain),
        Some("zstd") => zstd::encode_all(&plain[..], 3).unwrap(),
        _ => plain,
    };
    let coding = encoding.map_or(String::new(), |v| format!("Content-Encoding: {v}\r\n"));
    let raw = format!(
        "POST /k/{}{path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
         Connection: close\r\n{coding}{extra}Content-Length: {}\r\n\r\n",
        p.key(),
        bytes.len()
    );
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    (&s).write_all(raw.as_bytes()).unwrap();
    (&s).write_all(&bytes).unwrap();
    let mut r = BufReader::new(s);
    let (status, headers) = read_head(&mut r).unwrap();
    let body = read_body(&mut r, &headers).unwrap();
    (status, body)
}

fn codex_body() -> Value {
    json!({"model":"gpt-x","input":[
        {"type":"message","role":"user","content":[{"type":"input_text","text":"прежний вопрос"}]},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"старый ответ"}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"текущий вопрос"}]}
    ]})
}

fn codex(
    p: &Proxy,
    session: &str,
    turn: &str,
    body: &Value,
    encoding: Option<&str>,
) -> (u16, Vec<u8>) {
    let meta = json!({"session_id":session,"turn_id":turn});
    send(
        p,
        "/codex/backend-api/codex/responses",
        &format!("x-codex-turn-metadata: {meta}\r\n"),
        body,
        encoding,
    )
}

fn claude_body() -> Value {
    json!({
        "model":"claude-x",
        "system":[{"type":"text","text":"инструкции"}],
        "future_gateway_field":{"nested":true},
        "messages":[
            {"role":"user","content":[{"type":"text","text":"прежний вопрос"}]},
            {"role":"assistant","content":[{"type":"text","text":"старый ответ"}]},
            {"role":"user","content":[{"type":"text","text":"текущий вопрос"}]}
        ]
    })
}

fn claude(
    p: &Proxy,
    session: &str,
    turn: &str,
    body: &Value,
    auth: &str,
    beta: &str,
) -> (u16, Vec<u8>) {
    let extra = format!(
        "x-claude-code-session-id: {session}\r\nx-claude-code-prompt-id: {turn}\r\n\
         x-claude-code-request-class: main\r\nAuthorization: {auth}\r\n\
         anthropic-beta: {beta}\r\nanthropic-version: 2023-06-01\r\n"
    );
    send(p, "/claude/v1/messages", &extra, body, None)
}

fn kimi_body() -> Value {
    json!({"model":"kimi-x","prompt_cache_key":"sess-context-kimi","messages":[
        {"role":"system","content":"инструкции"},
        {"role":"user","content":"прежний вопрос"},
        {"role":"assistant","content":"старый ответ"},
        {"role":"user","content":"текущий вопрос"}
    ]})
}

fn kimi(p: &Proxy, body: &Value, step: &str, encoding: Option<&str>) -> (u16, Vec<u8>) {
    let meta = json!({"agent_role":"main","step_reason":step,"user_input_id":"input-1",
                      "turn_trigger":"user"});
    send(
        p,
        &format!("/kimi/{KIMI_HOST}/coding/v1/chat/completions"),
        &format!("x-msh-client-metadata: {meta}\r\n"),
        body,
        encoding,
    )
}

fn requests(seen: &SeenReqs) -> Vec<SeenReq> {
    seen.lock().unwrap().clone()
}

fn contexts(seen: &common::Seen, session: &str) -> usize {
    let path = format!("/api/v1/sessions/{session}/context");
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "GET" && *p == path)
        .count()
}

fn log_with(p: &Proxy, needle: &str) -> String {
    let start = Instant::now();
    loop {
        let log = p.log();
        if log.contains(needle) {
            return log;
        }
        assert!(
            start.elapsed() < IO_WAIT,
            "нет «{needle}» в журнале:\n{log}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kimi gzip и Codex zstd: переписанный запрос сохраняет кодировку, содержит серверный пакет и
/// текущий вопрос, но не старый ответ. Повтор Kimi внутри хода использует прежнюю эпоху, не вызывает
/// `/context` повторно и сохраняет новый хвост инструмента.
#[test]
fn memory_compressed_protocols_and_epoch() {
    let s = Sandbox::new("compressed");
    let (url, zam) = zam_stub();
    s.server(&url);
    let (base, seen) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    agents(&s.home, &base, true);
    s.register("kimi-code", "sess-context-kimi", "memory");
    s.register("codex", "sess-context-codex", "memory");
    let p = Proxy::start(s.home.clone(), &[]);

    let (status, _) = kimi(&p, &kimi_body(), "turn_start", Some("gzip"));
    assert_eq!(status, 200);
    let (status, _) = codex(
        &p,
        "sess-context-codex",
        "turn-1",
        &codex_body(),
        Some("zstd"),
    );
    assert_eq!(status, 200);
    let got = requests(&seen);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].header("content-encoding"), Some("gzip"));
    assert_eq!(got[1].header("content-encoding"), Some("zstd"));
    let km = decoded(&got[0]);
    let messages = km["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{km}");
    assert!(
        messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("прежний факт")
    );
    assert_eq!(messages[2]["content"], "текущий вопрос");
    assert!(!messages.iter().any(|message| {
        message["role"] == "assistant" && message["content"] == "старый ответ"
    }));
    let cx = decoded(&got[1]);
    assert_eq!(cx["input"].as_array().unwrap().len(), 2, "{cx}");
    assert!(cx.to_string().contains("прежний факт"));
    assert!(cx.to_string().contains("текущий вопрос"));
    assert!(!cx["input"].as_array().unwrap().iter().any(|item| {
        item["role"] == "assistant" && item.to_string().contains("старый ответ")
    }));

    let mut next = kimi_body();
    next["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":null,"tool_calls":[
            {"id":"call-1","function":{"name":"Read","arguments":"{}"}}]}),
        json!({"role":"tool","tool_call_id":"call-1","content":"свежий результат"}),
    ]);
    assert_eq!(kimi(&p, &next, "tool_results", Some("gzip")).0, 200);
    let got = requests(&seen);
    assert_eq!(got.len(), 3);
    let km = decoded(&got[2]);
    assert!(km.to_string().contains("свежий результат"));
    assert!(!km["messages"].as_array().unwrap().iter().any(|message| {
        message["role"] == "assistant" && message["content"] == "старый ответ"
    }));
    assert_eq!(contexts(&zam, "sess-context-kimi"), 1);
    assert_eq!(contexts(&zam, "sess-context-codex"), 1);
}

/// Подписочный Claude Code в `memory`: пересобранное тело сохраняет неизвестные поля, а OAuth
/// `Authorization`, полный список `anthropic-beta` и `anthropic-version` доходят без изменений.
#[test]
fn claude_subscription_headers_survive_memory_rewrite() {
    let s = Sandbox::new("claude-subscription");
    let (url, zam) = zam_stub();
    s.server(&url);
    let (base, seen) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    agents(&s.home, &base, false);
    s.register("claude-code", "sess-context-claude", "memory");
    let p = Proxy::start(s.home.clone(), &[]);
    let body = claude_body();
    let auth = ["Bearer ", "sk-ant-", "oauth-", "fixture"].concat();
    let beta = "claude-code-test,oauth-test-capability,future-capability-test";

    let (status, _) = claude(&p, "sess-context-claude", "prompt-1", &body, &auth, beta);
    assert_eq!(status, 200);
    let got = requests(&seen);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].header("authorization"), Some(auth.as_str()));
    assert_eq!(got[0].header("anthropic-beta"), Some(beta));
    assert_eq!(got[0].header("anthropic-version"), Some("2023-06-01"));
    let rewritten = decoded(&got[0]);
    assert_ne!(rewritten, body);
    assert_eq!(rewritten["system"], body["system"]);
    assert_eq!(
        rewritten["future_gateway_field"],
        body["future_gateway_field"]
    );
    let messages = rewritten["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{rewritten}");
    let current = messages[1]["content"].as_array().unwrap();
    assert!(
        current[0]["text"]
            .as_str()
            .unwrap()
            .contains("прежний факт"),
        "{current:?}"
    );
    assert_eq!(current[1]["text"], "текущий вопрос");
    assert!(!messages.iter().any(|message| {
        message["role"] == "assistant" && message.to_string().contains("старый ответ")
    }));
    assert_eq!(contexts(&zam, "sess-context-claude"), 1);
    let log = log_with(&p, "claude-code POST /k/***/claude/v1/messages: 200");
    assert!(!log.contains(&auth), "{log}");
}

/// Для Claude Code повтор оригинала после 400/422 сохраняет те же подписочные заголовки, что и
/// первая попытка с пересобранным телом.
#[test]
fn claude_bad_rewrite_retries_original_with_subscription_headers() {
    for status in [400, 422] {
        let s = Sandbox::new(&format!("claude-fallback-{status}"));
        let (url, _) = zam_stub();
        s.server(&url);
        let rejected = Scripted {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            chunks: vec![(br#"{"error":"rewritten"}"#.to_vec(), Duration::ZERO)],
            content_length: true,
        };
        let (base, seen) = upstream(vec![rejected, ok_json(br#"{"from":"original"}"#)]);
        agents(&s.home, &base, false);
        s.register("claude-code", "sess-context-claude-fallback", "memory");
        let p = Proxy::start(s.home.clone(), &[]);
        let body = claude_body();
        let auth = ["Bearer ", "sk-ant-", "oauth-", "fixture"].concat();
        let beta = "claude-code-test,oauth-test-capability,future-capability-test";

        let (got_status, reply) = claude(
            &p,
            "sess-context-claude-fallback",
            "prompt-1",
            &body,
            &auth,
            beta,
        );
        assert_eq!(got_status, 200);
        assert_eq!(reply, br#"{"from":"original"}"#);
        let got = requests(&seen);
        assert_eq!(got.len(), 2, "{status}");
        assert_ne!(decoded(&got[0]), body);
        assert_eq!(got[1].body, body.to_string().as_bytes());
        for request in &got {
            assert_eq!(request.header("authorization"), Some(auth.as_str()));
            assert_eq!(request.header("anthropic-beta"), Some(beta));
            assert_eq!(request.header("anthropic-version"), Some("2023-06-01"));
        }
        let log = log_with(&p, "claude-code POST /k/***/claude/v1/messages: 200");
        assert!(!log.contains(&auth), "{log}");
    }
}

/// В `limit` три запроса сжатия хода обслуживаются локальным SSE, четвёртый уходит в API. Новый ход
/// сбрасывает счётчик и снова получает локальный ответ.
#[test]
fn limit_serves_three_compactions_per_turn() {
    let s = Sandbox::new("limit-counter");
    let (url, _) = zam_stub();
    s.server(&url);
    let (base, seen) = upstream(vec![ok_json(br#"{"from":"upstream"}"#)]);
    agents(&s.home, &base, false);
    s.register("codex", "sess-context-limit", "limit");
    let p = Proxy::start(s.home.clone(), &[]);
    let mut body = codex_body();
    body["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"compaction_trigger"}));

    for n in 1..=3 {
        let (status, reply) = codex(&p, "sess-context-limit", "turn-1", &body, None);
        assert_eq!(status, 200, "сжатие {n}");
        let text = String::from_utf8(reply).unwrap();
        assert!(text.contains("response.completed"), "{text}");
        assert!(text.contains("zam-pack:"), "{text}");
        assert!(requests(&seen).is_empty(), "сжатие {n} ушло в API");
    }
    let (status, reply) = codex(&p, "sess-context-limit", "turn-1", &body, None);
    assert_eq!(status, 200);
    assert_eq!(reply, br#"{"from":"upstream"}"#);
    assert_eq!(requests(&seen).len(), 1);
    let (status, reply) = codex(&p, "sess-context-limit", "turn-2", &body, None);
    assert_eq!(status, 200);
    assert!(String::from_utf8(reply).unwrap().contains("zam-pack:"));
    assert_eq!(requests(&seen).len(), 1);
}

/// На 400 и 422 переписанного тела клиент получает только повтор с исходным телом. До конца хода
/// эпоха отключена; новый ход снова пытается применить `memory`.
#[test]
fn memory_bad_rewrite_falls_back_once_until_next_turn() {
    for status in [400, 422] {
        let s = Sandbox::new(&format!("fallback-{status}"));
        let (url, zam) = zam_stub();
        s.server(&url);
        let rejected = Scripted {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            chunks: vec![(br#"{"error":"rewritten"}"#.to_vec(), Duration::ZERO)],
            content_length: true,
        };
        let (base, seen) = upstream(vec![rejected, ok_json(br#"{"from":"original"}"#)]);
        agents(&s.home, &base, false);
        s.register("codex", "sess-context-fallback", "memory");
        let p = Proxy::start(s.home.clone(), &[]);
        let body = codex_body();

        let (got_status, reply) = codex(&p, "sess-context-fallback", "turn-1", &body, None);
        assert_eq!(got_status, 200);
        assert_eq!(reply, br#"{"from":"original"}"#);
        let got = requests(&seen);
        assert_eq!(got.len(), 2, "{status}");
        assert_ne!(decoded(&got[0]), body);
        assert_eq!(got[1].body, body.to_string().as_bytes());
        assert_eq!(contexts(&zam, "sess-context-fallback"), 1);

        assert_eq!(
            codex(&p, "sess-context-fallback", "turn-1", &body, None).0,
            200
        );
        let got = requests(&seen);
        assert_eq!(got.len(), 3);
        assert_eq!(got[2].body, body.to_string().as_bytes());
        assert_eq!(contexts(&zam, "sess-context-fallback"), 1);

        assert_eq!(
            codex(&p, "sess-context-fallback", "turn-2", &body, None).0,
            200
        );
        let got = requests(&seen);
        assert_eq!(got.len(), 4);
        assert_ne!(decoded(&got[3]), body);
        assert_eq!(contexts(&zam, "sess-context-fallback"), 2);
    }
}

/// Маркер локального сжатия Codex хранится отдельно от процесса: после перезапуска посредник
/// подставляет пакет из `proxy/packs`, а внутренний `zam-pack:` в API не отправляет.
#[test]
fn codex_pack_survives_proxy_restart() {
    let s = Sandbox::new("restart-pack");
    let (url, _) = zam_stub();
    s.server(&url);
    let (base, seen) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    agents(&s.home, &base, false);
    s.register("codex", "sess-context-restart", "limit");
    let p = Proxy::start(s.home.clone(), &[]);
    let mut compact = codex_body();
    compact["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"compaction_trigger"}));
    let (status, reply) = codex(&p, "sess-context-restart", "turn-1", &compact, None);
    assert_eq!(status, 200);
    let reply = String::from_utf8(reply).unwrap();
    let marker = reply
        .split("zam-pack:")
        .nth(1)
        .and_then(|tail| tail.get(..16))
        .expect("маркер пакета")
        .to_string();
    drop(p);

    let p = Proxy::start(s.home.clone(), &[]);
    let mut next = codex_body();
    next["input"].as_array_mut().unwrap().insert(
        1,
        json!({"type":"compaction","encrypted_content":format!("zam-pack:{marker}")}),
    );
    assert_eq!(
        codex(&p, "sess-context-restart", "turn-2", &next, None).0,
        200
    );
    let got = requests(&seen);
    assert_eq!(got.len(), 1);
    let body = decoded(&got[0]);
    let restored = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .find(|text| text.starts_with("<session-memory"))
        .unwrap();
    assert!(
        restored.starts_with("<session-memory version=\"1\">"),
        "{restored}"
    );
    assert!(!body.to_string().contains("zam-pack:"), "{body}");
}
