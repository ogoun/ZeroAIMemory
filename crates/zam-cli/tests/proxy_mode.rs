//! Режим контекста проекта у посредника памяти (M9.1 §6.2, задача 8): новый режим — только на
//! границе хода, режимы с сервера обновляются вне потока разбора; команда `zam proxy mode`.
//!
//! - Посредник — процесс `zam proxy serve` ([`common::proxy`]), API модели — заглушка
//!   ([`common::upstream`]), сервер zam — заглушка ([`common::stub_body`]): `GET
//!   /proxy/settings` отдаёт режимы, которые тест переключает. Срок кэша режимов — 0
//!   (`ZAM_TEST_PROXY_MODES_TTL_MS`): обновление заказывает каждая граница хода, если прежнее
//!   закончено.
//! - Граница хода (решение контроллера M9.1) — как у шагов: Codex — новый `turn_id`; Kimi Code —
//!   `step_reason=turn_start`, в том числе при прежнем `user_input_id`.
//! - Обновление идёт в своём потоке (решение контроллера M9.1): ответ сервера действует с
//!   границы хода после его прихода. Поэтому тест ждёт его повтором новых ходов, а не сном.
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

/// GUID решения песочницы (проект Codex).
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e62";
/// GUID второго решения (проект Kimi Code): свой корень и свой счёт запросов режимов.
const G2: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e63";
/// Токен заглушки сервера zam.
const TOKEN: &str = "zam_test_token";
/// Путь Codex к модели (после `/codex`).
const CODEX_MODEL: &str = "/backend-api/codex/responses";
/// Хост Kimi, разрешённый в `agents.json` теста.
const KIMI_HOST: &str = "api.kimi.test";
/// Срок ожидания разбора и записи шагов.
const WAIT: Duration = Duration::from_secs(60);
/// Наибольшее число ходов, которыми тест ждёт обновления режимов.
const TURNS_MAX: u32 = 40;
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

/// Песочница: проекты с решениями [`G`] (`repo`) и [`G2`] (`repo2`) и домашний каталог.
struct Sandbox {
    repo: PathBuf,
    repo2: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let w = common::sandbox("proxy-mode", name);
        let home = w.join("home");
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        let project = |dir: &str, guid: &str| {
            let repo = w.join(dir);
            std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
            std::fs::write(
                repo.join(".zeroaimemory/solution.toml"),
                format!("agent_solution_id = \"{guid}\"\nname = \"Посредник\"\n"),
            )
            .unwrap();
            repo
        };
        Sandbox {
            repo: project("repo", G),
            repo2: project("repo2", G2),
            home,
        }
    }

    /// `~/.zeroaimemory/config.toml`: адрес сервера zam `url` и токен [`TOKEN`].
    fn server(&self, url: &str) {
        let text = format!(
            "url = \"{url}\"\n\n[code]\nauto = false\n\n[servers.\"{url}\"]\ntoken = \"{TOKEN}\"\n"
        );
        std::fs::write(self.home.join(".zeroaimemory/config.toml"), text).unwrap();
    }

    /// Регистрация сессии `session` агента `agent` (как её пишет хук) в проекте `root` с решением
    /// `guid` и режимами «Обычный».
    fn register(&self, agent: &str, session: &str, root: &std::path::Path, guid: &str) {
        let dir = proxy_dir(&self.home).join("reg");
        std::fs::create_dir_all(&dir).unwrap();
        let root = root.to_string_lossy();
        let r = json!({"agent": agent, "session_id": session, "cwd": root, "root": root,
                       "solution": guid, "modes": {"default": "normal"},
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

/// Число запросов `GET /proxy/settings` решения `guid` к заглушке сервера zam.
fn settings_gets(seen: &common::Seen, guid: &str) -> usize {
    let path = format!("/api/v1/proxy/settings?solution={guid}");
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "GET" && *p == path)
        .count()
}

/// Ждать не дольше `max`, пока запросов режимов решения `guid` станет не меньше `n`.
fn gets_reach(seen: &common::Seen, guid: &str, n: usize, max: Duration) -> bool {
    let t0 = Instant::now();
    loop {
        if settings_gets(seen, guid) >= n {
            return true;
        }
        if t0.elapsed() >= max {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Сколько раз в журнале посредника `p` строка `line`.
fn lines(p: &Proxy, line: &str) -> usize {
    p.log().matches(line).count()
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

/// Заглушка сервера zam: `/health` с признаком посредника, `GET /proxy/settings` — режим `limit`
/// или `normal` по флагу после задержки `delay`, пачки шагов — приняты.
fn zam_stub(limit: Arc<AtomicBool>, delay: Duration) -> (String, common::Seen) {
    common::stub_body(Arc::new(move |_: &str, path: &str, _: usize, v: &Value| {
        if path == "/api/v1/health" {
            let h = json!({"status": "ok", "features": ["memory_proxy"]});
            return (200, h.to_string(), Duration::ZERO);
        }
        if path.starts_with("/api/v1/proxy/settings") {
            let mode = if limit.load(Ordering::SeqCst) {
                "limit"
            } else {
                "normal"
            };
            return (200, settings_body(mode), delay);
        }
        let n = v["steps"].as_array().map_or(0, Vec::len);
        let ok = json!({"accepted": n, "duplicates": 0, "renumbered": 0});
        (200, ok.to_string(), Duration::ZERO)
    }))
}

/// П10, §6.2 (решения контроллера M9.1): режимы проекта обновляются только по границе хода и
/// действуют с границы хода после ответа сервера.
/// - Codex: ход t1 заказывает обновление («Обычный»); режим проекта становится `limit`, новые
///   ходы заказывают его снова. Запросы того же хода обновлений не заказывают и строки в журнал
///   не дают, даже когда `limit` уже известен. Следующая граница хода — «Обычный» (`limit`
///   недоступен) и одна строка журнала на сессию.
/// - Kimi Code (свой проект): `tool_results` — не граница; `turn_start` при том же
///   `user_input_id` — граница: строка журнала и новый запрос режимов.
/// - Все шаги — `mode: normal`.
#[test]
fn mode_changes_only_at_turn_boundary() {
    let s = Sandbox::new("turn-boundary");
    let limit = Arc::new(AtomicBool::new(false));
    let (url, seen) = zam_stub(Arc::clone(&limit), Duration::ZERO);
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
    s.register("codex", cx, &s.repo, G);
    s.register("kimi-code", km, &s.repo2, G2);
    let p = Proxy::start_env(s.home.clone(), &[], &[("ZAM_TEST_PROXY_MODES_TTL_MS", "0")]);
    let cline = format!("сессия {}: режим «limit» {UNSUPPORTED}", hex16("codex", cx));
    let kline = format!(
        "сессия {}: режим «limit» {UNSUPPORTED}",
        hex16("kimi-code", km)
    );

    // Codex: ход t1 заказывает обновление — сервер отвечает «Обычный»
    codex(&p, cx, "t1", "первый вопрос");
    let mut seq = 1;
    s.wait_seq("codex", cx, seq);
    assert!(gets_reach(&seen, G, 1, WAIT), "нет запроса режимов");
    // режим проекта стал `limit`: новые ходы, пока не уйдёт второй запрос (первый мог быть ещё в
    // полёте — тогда граница хода нового не заказывает)
    limit.store(true, Ordering::SeqCst);
    let mut turn = 1;
    loop {
        turn += 1;
        assert!(
            turn <= TURNS_MAX,
            "второй запрос режимов не ушёл за {TURNS_MAX} ходов"
        );
        codex(&p, cx, &format!("t{turn}"), "новый ход");
        seq += 1;
        s.wait_seq("codex", cx, seq);
        if gets_reach(&seen, G, 2, Duration::from_secs(1)) {
            break;
        }
    }
    // запросы того же хода: обновлений не заказывают и строки не дают — и когда ответ `limit` уже
    // пришёл (паузы дают ему время); обычно строки ещё нет: ответ `limit` пришёл после границы
    let before = lines(&p, &cline);
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(100));
        codex(&p, cx, &format!("t{turn}"), "тот же ход");
        seq += 1;
        s.wait_seq("codex", cx, seq);
    }
    assert_eq!(
        settings_gets(&seen, G),
        2,
        "посреди хода — без запроса режимов"
    );
    assert_eq!(
        lines(&p, &cline),
        before,
        "посреди хода режим не меняется: {}",
        p.log()
    );
    // новые ходы — до строки о недоступном `limit`; строка на сессию одна
    while lines(&p, &cline) == 0 {
        turn += 1;
        assert!(
            turn <= 2 * TURNS_MAX,
            "нет строки о режиме «limit»: {}",
            p.log()
        );
        std::thread::sleep(Duration::from_millis(100));
        codex(&p, cx, &format!("t{turn}"), "новый ход");
        seq += 1;
        s.wait_seq("codex", cx, seq);
    }
    turn += 1;
    codex(&p, cx, &format!("t{turn}"), "ещё ход");
    seq += 1;
    s.wait_seq("codex", cx, seq);
    assert_eq!(lines(&p, &cline), 1, "{}", p.log());
    let boundaries = usize::try_from(turn).unwrap();
    assert!(
        settings_gets(&seen, G) <= boundaries,
        "запросов режимов больше границ хода"
    );

    // Kimi Code: начало хода in-1 — режимы регистрации («Обычный»), заказано обновление (`limit`)
    kimi(&p, km, "turn_start", "in-1", "user");
    let mut kseq = 1;
    s.wait_seq("kimi-code", km, kseq);
    assert!(
        gets_reach(&seen, G2, 1, WAIT),
        "нет запроса режимов Kimi Code"
    );
    // результаты инструментов того же хода — не граница
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(100));
        kimi(&p, km, "tool_results", "in-1", "user");
        kseq += 1;
        s.wait_seq("kimi-code", km, kseq);
    }
    assert_eq!(
        settings_gets(&seen, G2),
        1,
        "tool_results — без запроса режимов"
    );
    assert_eq!(lines(&p, &kline), 0, "{}", p.log());
    // ход, начатый системой с прежним user_input_id, — граница: строка и новый запрос
    let mut starts = 0;
    while lines(&p, &kline) == 0 {
        starts += 1;
        assert!(
            starts <= TURNS_MAX,
            "нет строки о режиме «limit»: {}",
            p.log()
        );
        std::thread::sleep(Duration::from_millis(100));
        kimi(&p, km, "turn_start", "in-1", "goal_continuation");
        kseq += 1;
        s.wait_seq("kimi-code", km, kseq);
    }
    assert!(
        gets_reach(&seen, G2, 2, WAIT),
        "turn_start при том же ключе — граница хода"
    );
    assert_eq!(lines(&p, &kline), 1, "{}", p.log());

    // все шаги — «Обычный»
    let all = wait_for("все шаги на сервере", || {
        let (a, b) = (steps(&seen, cx), steps(&seen, km));
        let done = a.len() as u64 >= seq && b.len() as u64 >= kseq;
        done.then(|| a.into_iter().chain(b).collect::<Vec<_>>())
    });
    for st in &all {
        assert_eq!(st["mode"], "normal", "{st}");
    }
}

/// Решение контроллера M9.1: сервер молчит на `GET /proxy/settings` (заглушка отвечает через
/// 30 с) — поток разбора его не ждёт. 70 ходов подряд (больше очереди разбора — 64 задания)
/// разобраны все и быстрее одного ответа сервера, отброшенных заданий нет; на корень — один
/// запрос режимов в полёте.
#[test]
fn mode_refresh_never_blocks_pipeline() {
    let s = Sandbox::new("no-wait");
    let (url, seen) = zam_stub(Arc::new(AtomicBool::new(false)), Duration::from_secs(30));
    s.server(&url);
    let (base, _) = upstream(vec![ok_json(br#"{"ok":true}"#)]);
    write_agents(
        &s.home,
        &json!({"v": 1, "agents": {"codex": {"enabled": true, "upstream": base}}}),
    );
    let cx = "sess-mode-nowait-fx";
    s.register("codex", cx, &s.repo, G);
    let p = Proxy::start_env(s.home.clone(), &[], &[("ZAM_TEST_PROXY_MODES_TTL_MS", "0")]);
    let t0 = Instant::now();
    let hang = Duration::from_secs(25);
    for i in 1..=70 {
        codex(&p, cx, &format!("t{i}"), "ход без ожидания сервера");
    }
    while s.seq("codex", cx) < 70 {
        assert!(
            t0.elapsed() < hang,
            "разбор ждал сервер: шаг {} из 70 за {hang:?}\n{}",
            s.seq("codex", cx),
            p.log()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = p.log();
    assert!(!log.contains("задание разбора отброшено"), "{log}");
    assert!(gets_reach(&seen, G, 1, WAIT), "нет запроса режимов");
    assert!(
        t0.elapsed() < Duration::from_secs(30),
        "ответ сервера мог прийти"
    );
    assert_eq!(
        settings_gets(&seen, G),
        1,
        "на корень — один запрос в полёте"
    );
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
