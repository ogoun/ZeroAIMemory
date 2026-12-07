//! Режим контекста проекта у посредника памяти (M9.1 §6.2, задача 8): новый режим — только на
//! границе хода, режимы с сервера — лишь у запроса, который открывает ход; команда
//! `zam proxy mode`.
//!
//! - Посредник — процесс `zam proxy serve` ([`common::proxy`]), API модели — заглушка
//!   ([`common::upstream`]), сервер zam — заглушка ([`common::stub_body`]): `GET
//!   /proxy/settings` отдаёт режимы, которые тест переключает посреди хода. Срок кэша режимов —
//!   0 (`ZAM_TEST_PROXY_MODES_TTL_MS`): каждый запрос режимов виден заглушке.
//! - Граница хода (решение контроллера M9.1) — как у шагов: Codex — новый `turn_id`; Kimi Code —
//!   `step_reason=turn_start`, в том числе при прежнем `user_input_id`.
//! - На этапе 1 доступен только «Обычный»: режим `limit` с сервера на новом ходу — шаги
//!   `mode: normal` и одна строка журнала на сессию.
mod common;

use std::io::{BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::proxy::{IO_WAIT, Proxy, proxy_dir, read_body, read_head, write_agents};
use common::upstream::{Scripted, upstream};
use serde_json::{Value, json};

/// GUID решения песочницы.
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e62";
/// Токен заглушки сервера zam.
const TOKEN: &str = "zam_test_token";
/// Путь Codex к модели (после `/codex`).
const CODEX_MODEL: &str = "/backend-api/codex/responses";
/// Хост Kimi, разрешённый в `agents.json` теста.
const KIMI_HOST: &str = "api.kimi.test";
/// Срок ожидания разбора и записи шагов.
const WAIT: Duration = Duration::from_secs(60);
/// Строка журнала о режиме вне доступных.
const UNSUPPORTED: &str = "не поддерживается этой версией";
/// Совет на отказ `PUT` токену.
const HINT: &str = "менять режим — в WebUI: Решения → Контекст агентов";

/// Имя файла сессии посредника: первые 16 hex-символов `blake3("<агент>:<сессия>")`.
fn hex16(agent: &str, session: &str) -> String {
    blake3::hash(format!("{agent}:{session}").as_bytes()).to_hex()[..16].to_string()
}

/// Ждать значение `f` не дольше [`WAIT`].
fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t0 = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t0.elapsed() < WAIT, "не дождались за {WAIT:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Песочница: проект с решением [`G`] и домашний каталог.
struct Sandbox {
    repo: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let w = common::sandbox("proxy-mode", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Посредник\"\n"),
        )
        .unwrap();
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        Sandbox { repo, home }
    }

    /// `~/.zeroaimemory/config.toml`: адрес сервера zam `url` и токен [`TOKEN`].
    fn server(&self, url: &str) {
        let text = format!(
            "url = \"{url}\"\n\n[code]\nauto = false\n\n[servers.\"{url}\"]\ntoken = \"{TOKEN}\"\n"
        );
        std::fs::write(self.home.join(".zeroaimemory/config.toml"), text).unwrap();
    }

    /// Регистрация сессии `session` агента `agent` (как её пишет хук) с режимами «Обычный».
    fn register(&self, agent: &str, session: &str) {
        let dir = proxy_dir(&self.home).join("reg");
        std::fs::create_dir_all(&dir).unwrap();
        let repo = self.repo.to_string_lossy();
        let r = json!({"agent": agent, "session_id": session, "cwd": repo, "root": repo,
                       "solution": G, "modes": {"default": "normal"},
                       "at": "2026-12-08T10:00:00Z"});
        std::fs::write(
            dir.join(format!("{}.json", hex16(agent, session))),
            r.to_string(),
        )
        .unwrap();
    }

    /// Номер последнего разобранного шага сессии `session` агента `agent` (файл состояния).
    fn seq(&self, agent: &str, session: &str) -> u64 {
        let path = proxy_dir(&self.home)
            .join("sessions")
            .join(format!("{}.json", hex16(agent, session)));
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["seq"].as_u64())
            .unwrap_or(0)
    }

    /// Ждать, пока поток разбора дойдёт до шага `n` сессии.
    fn wait_seq(&self, agent: &str, session: &str, n: u64) {
        wait_for(
            &format!("шаг {n} сессии {agent}:{session}"),
            || (self.seq(agent, session) >= n).then_some(()),
        );
    }
}

/// Ответ JSON вышестоящего API.
fn ok_json(body: &[u8]) -> Scripted {
    Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "application/json".into())],
        chunks: vec![(body.to_vec(), Duration::ZERO)],
        content_length: true,
    }
}

/// Запрос к посреднику `p` на путь `path` (после `/k/<ключ>`) со строками заголовков `extra`
/// (каждая с `\r\n`) и телом `body`; код ответа.
fn send(p: &Proxy, path: &str, extra: &str, body: &Value) -> u16 {
    let body = body.to_string();
    let raw = format!(
        "POST /k/{}{path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
         Connection: close\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        p.key(),
        body.len()
    );
    let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    (&s).write_all(raw.as_bytes()).unwrap();
    let mut r = BufReader::new(s);
    let (status, headers) = read_head(&mut r).unwrap();
    let _ = read_body(&mut r, &headers).unwrap();
    status
}

/// Запрос Codex к модели: сессия `session`, ход `turn`, вопрос `text`.
fn codex(p: &Proxy, session: &str, turn: &str, text: &str) {
    let meta = json!({"session_id": session, "turn_id": turn});
    let body = json!({"model": "gpt-x", "input": [
        {"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}
    ]});
    let extra = format!("x-codex-turn-metadata: {meta}\r\n");
    assert_eq!(send(p, &format!("/codex{CODEX_MODEL}"), &extra, &body), 200);
}

/// Запрос Kimi Code к модели: сессия `session`, шаг `step` (`turn_start`, `tool_results`),
/// ход `input`, причина хода `trigger`.
fn kimi(p: &Proxy, session: &str, step: &str, input: &str, trigger: &str) {
    let meta = json!({"agent_role": "main", "step_reason": step, "user_input_id": input,
                      "turn_trigger": trigger});
    let body = json!({"model": "kimi-x", "prompt_cache_key": session,
                      "messages": [{"role": "user", "content": "вопрос kimi"}]});
    let extra = format!("x-msh-client-metadata: {meta}\r\n");
    let path = format!("/kimi/{KIMI_HOST}/coding/v1/chat/completions");
    assert_eq!(send(p, &path, &extra, &body), 200);
}

/// Число запросов `GET /proxy/settings` к заглушке сервера zam.
fn settings_gets(seen: &common::Seen) -> usize {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "GET" && p.starts_with("/api/v1/proxy/settings"))
        .count()
}

/// Шаги, принятые заглушкой сервера zam для сессии `session`.
fn steps(seen: &common::Seen, session: &str) -> Vec<Value> {
    let path = format!("/api/v1/sessions/{session}/steps");
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && *p == path)
        .flat_map(|(_, _, v)| v["steps"].as_array().cloned().unwrap_or_default())
        .collect()
}

/// Ответ `GET /proxy/settings`: режим `mode` у всех агентов проекта.
fn settings_body(mode: &str) -> String {
    json!({"solution": G, "default": mode, "agents": {},
           "modes": {"claude-code": mode, "codex": mode, "kimi-code": mode},
           "limit_tokens": {}, "available": ["normal"], "rev": 1})
    .to_string()
}

/// П10, §6.2 (решения контроллера M9.1): заглушка переключает режим проекта на `limit` посреди
/// хода — запрос того же хода режимы не спрашивает и строки в журнал нет; новый ход спрашивает
/// режимы (один `GET` на ход), `limit` недоступен — «Обычный» и одна строка журнала на сессию.
/// Kimi Code: `tool_results` — не граница, `turn_start` при том же `user_input_id` — граница. Все
/// шаги — `mode: normal`.
#[test]
fn mode_changes_only_at_turn_boundary() {
    let s = Sandbox::new("turn-boundary");
    let limit = Arc::new(AtomicBool::new(false));
    let l2 = Arc::clone(&limit);
    let (url, seen) =
        common::stub_body(Arc::new(move |_: &str, path: &str, _: usize, v: &Value| {
            if path == "/api/v1/health" {
                let h = json!({"status": "ok", "features": ["memory_proxy"]});
                return (200, h.to_string(), Duration::ZERO);
            }
            if path.starts_with("/api/v1/proxy/settings") {
                let mode = if l2.load(Ordering::SeqCst) {
                    "limit"
                } else {
                    "normal"
                };
                return (200, settings_body(mode), Duration::ZERO);
            }
            let n = v["steps"].as_array().map_or(0, Vec::len);
            let ok = json!({"accepted": n, "duplicates": 0, "renumbered": 0});
            (200, ok.to_string(), Duration::ZERO)
        }));
    s.server(&url);
    let (base, _) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    write_agents(
        &s.home,
        &json!({"v": 1, "agents": {
            "codex": {"enabled": true, "upstream": base},
            "kimi-code": {"enabled": true, "kimi_hosts": {KIMI_HOST: base}},
        }}),
    );
    let (cx, km) = ("sess-mode-codex-fx", "sess-mode-kimi-fx");
    s.register("codex", cx);
    s.register("kimi-code", km);
    let p = Proxy::start_env(s.home.clone(), &[], &[("ZAM_TEST_PROXY_MODES_TTL_MS", "0")]);

    // Codex: ход t1 — режимы спрошены один раз
    codex(&p, cx, "t1", "первый вопрос");
    s.wait_seq("codex", cx, 1);
    assert_eq!(settings_gets(&seen), 1);
    // посреди хода t1 режим проекта стал `limit` — запрос того же хода режимы не спрашивает
    limit.store(true, Ordering::SeqCst);
    codex(&p, cx, "t1", "тот же ход");
    s.wait_seq("codex", cx, 2);
    assert_eq!(
        settings_gets(&seen),
        1,
        "посреди хода — без запроса режимов"
    );
    assert!(!p.log().contains(UNSUPPORTED), "{}", p.log());
    // новый ход t2: режимы спрошены, `limit` недоступен — «Обычный» и строка в журнал
    codex(&p, cx, "t2", "второй ход");
    s.wait_seq("codex", cx, 3);
    assert_eq!(settings_gets(&seen), 2);
    let line = format!("сессия {}: режим «limit» {UNSUPPORTED}", hex16("codex", cx));
    assert_eq!(p.log().matches(&line).count(), 1, "{}", p.log());
    // следующий ход — запрос режимов, но строка на сессию одна
    codex(&p, cx, "t3", "третий ход");
    s.wait_seq("codex", cx, 4);
    assert_eq!(settings_gets(&seen), 3);
    assert_eq!(p.log().matches(&line).count(), 1, "{}", p.log());

    // Kimi Code: начало хода in-1 при режиме «Обычный»
    limit.store(false, Ordering::SeqCst);
    kimi(&p, km, "turn_start", "in-1", "user");
    s.wait_seq("kimi-code", km, 1);
    assert_eq!(settings_gets(&seen), 4);
    limit.store(true, Ordering::SeqCst);
    // результаты инструментов того же хода — не граница
    kimi(&p, km, "tool_results", "in-1", "user");
    s.wait_seq("kimi-code", km, 2);
    assert_eq!(
        settings_gets(&seen),
        4,
        "tool_results — без запроса режимов"
    );
    // ход, начатый системой с прежним user_input_id, — граница
    kimi(&p, km, "turn_start", "in-1", "goal_continuation");
    s.wait_seq("kimi-code", km, 3);
    assert_eq!(
        settings_gets(&seen),
        5,
        "turn_start при том же ключе — граница хода"
    );
    let kline = format!(
        "сессия {}: режим «limit» {UNSUPPORTED}",
        hex16("kimi-code", km)
    );
    assert_eq!(p.log().matches(&kline).count(), 1, "{}", p.log());

    // режимы спрошены для решения проекта; все шаги — «Обычный»
    for (m, path, _) in seen.lock().unwrap().iter() {
        if m == "GET" && path.starts_with("/api/v1/proxy/settings") {
            assert!(path.contains(&format!("solution={G}")), "{path}");
        }
    }
    let all = wait_for("семь шагов на сервере", || {
        let mut a = steps(&seen, cx);
        a.extend(steps(&seen, km));
        (a.len() >= 7).then_some(a)
    });
    for st in &all {
        assert_eq!(st["mode"], "normal", "{st}");
    }
}

/// `zam proxy mode`: без аргументов — режимы проекта текущего каталога (`GET /proxy/settings`
/// решения из `solution.toml`); с агентом и режимом — весь выбор с заменой агента (`PUT`); 403
/// токену — совет про WebUI и код 3. Один аргумент, незнакомый агент или режим — код 6 без
/// запросов к серверу.
#[test]
fn zam_proxy_mode_put_403_hint() {
    let s = Sandbox::new("mode-cmd");
    let (url, seen) = common::stub_body(Arc::new(|m: &str, path: &str, _: usize, _: &Value| {
        if m == "GET" && path.starts_with("/api/v1/proxy/settings") {
            let mut v: Value = serde_json::from_str(&settings_body("normal")).unwrap();
            v["agents"] = json!({"kimi-code": "normal"});
            return (200, v.to_string(), Duration::ZERO);
        }
        if m == "PUT" {
            let p = json!({"type": "about:blank", "title": "Forbidden", "status": 403,
                           "detail": HINT});
            return (403, p.to_string(), Duration::ZERO);
        }
        (404, r#"{"status":404}"#.to_string(), Duration::ZERO)
    }));
    let run = |args: &[&str]| {
        common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", TOKEN)
            .env("HOME", &s.home)
            .env("USERPROFILE", &s.home)
            .current_dir(&s.repo)
            .args(["proxy", "mode"])
            .args(args)
            .output()
            .unwrap()
    };
    let o = run(&[]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines.contains(&"codex: normal (режим проекта)"), "{out}");
    assert!(lines.contains(&"kimi-code: normal"), "{out}");
    assert!(lines.contains(&"доступны: normal"), "{out}");
    let get = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(m, _, _)| m == "GET")
        .map(|(_, p, _)| p.clone());
    assert_eq!(get, Some(format!("/api/v1/proxy/settings?solution={G}")));

    let o = run(&["--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["modes"]["codex"], "normal", "{v}");

    let o = run(&["codex", "normal"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{err}");
    assert!(err.contains(HINT), "{err}");
    let put = seen
        .lock()
        .unwrap()
        .iter()
        .find(|(m, _, _)| m == "PUT")
        .cloned()
        .expect("PUT");
    assert_eq!(put.1, format!("/api/v1/solutions/{G}/proxy"));
    assert_eq!(
        put.2,
        json!({"default": "normal", "agents": {"codex": "normal", "kimi-code": "normal"},
               "limit_tokens": {}})
    );

    let before = seen.lock().unwrap().len();
    for args in [&["codex"][..], &["gemini", "normal"], &["codex", "turbo"]] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(6), "{args:?}");
    }
    assert_eq!(seen.lock().unwrap().len(), before, "без запросов к серверу");
}
