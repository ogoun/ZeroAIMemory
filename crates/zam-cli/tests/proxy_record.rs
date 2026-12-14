//! Регистрация сессий хуком и запись шагов и расхода посредником памяти (M9.1 §5, §8.2; задача 6).
//!
//! - Хук: `zam hook session-start --agent codex` пишет `~/.zeroaimemory/proxy/reg/<hex16>.json`
//!   (решение, режимы `hooks.proxy.modes` ответа, сервер, признак контрольной группы), только
//!   если Codex включён в `agents.json`; `prompt` дописывает регистрацию, если её нет. Прирост
//!   холодного старта — замеры `registration_cold_start` (Codex) и
//!   `registration_cold_start_claude` (Claude Code с проверкой своего адреса проекта) при живом
//!   надзирателе (тесты держат `run.lock`). Claude Code: свой (и пустой) `ANTHROPIC_BASE_URL`
//!   проекта — строка в `hooks.log` при первой удачной регистрации сессии (§4.1).
//! - Release-сборка `zam` тестовых подмен не читает (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12): в
//!   release пропускаются (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z) тесты
//!   хука с включённым агентом без удержания `run.lock` — хук запустил бы настоящего надзирателя
//!   на порту 7811 — и `proxy_spool_cap`: предел спула `ZAM_TEST_PROXY_SPOOL_MAX` читает только
//!   отладочная сборка. Замеры `registration_cold_start*` держат `run.lock` и идут в release;
//!   щедрый бюджет хука (`ROOMY`) — запас отладочной сборки, не опора. Страховка — уборка
//!   надзирателя и `serve` в `Drop` песочницы ([`common::proxy::reap`]).
//! - Посредник — процесс `zam proxy serve` ([`common::proxy`]), API модели — заглушка
//!   ([`common::upstream`]), сервер zam — заглушка ([`common::stub_body`], с заголовками —
//!   [`common::upstream`]) или сервер в процессе теста ([`common::docs_server`]). Сервер и токен
//!   посредник находит по настройкам: адрес и токен — в `~/.zeroaimemory/config.toml` песочницы;
//!   `ZAM_URL` и `ZAM_TOKEN` окружения `serve` — только для того же адреса.
//! - Решения контроллера M9.1: к серверу zam — напрямую (прокси окружения посредника мёртвый, а
//!   шаги доходят); пачка расхода досылается с тем же ключом (`batch_id`), суммы на сервере не
//!   удваиваются; спул не больше предела ни при каком чтении; диск полон — запись выключена,
//!   передача идёт.
//! - Секреты (П4, П12): значения заголовков, пароль прокси из `.env` Codex, ключ API в тексте
//!   запроса и токен окружения — склейкой во время выполнения; их и токена сервера zam нет ни в
//!   `proxy.log`, ни в `spool/`, `sessions/`, `reg/`, ни в телах запросов к серверу zam.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::proxy::{IO_WAIT, Proxy, hold_run_lock, proxy_dir, read_body, read_head, write_agents};
use common::upstream::{Scripted, SeenReqs, upstream};
use serde_json::{Value, json};

/// GUID решения песочницы.
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e61";
/// Токен заглушки сервера zam.
const TOKEN: &str = "zam_test_token";
/// Путь Codex к модели (после `/codex`).
const CODEX_MODEL: &str = "/backend-api/codex/responses";
/// Адрес без сервера: прокси окружения посредника, через который ничего не дойдёт.
const DEAD_PROXY: &str = "http://127.0.0.1:9";
/// Щедрый бюджет хука ради содержимого.
const ROOMY: (&str, &str) = ("ZAM_TEST_HOOK_BUDGET_MS", "10000");
/// Срок записи на сервер: пачка ждёт до 2 с, пауза сервера после сбоя — 2 с, затем 4 с.
const RECORD_WAIT: Duration = Duration::from_secs(60);
/// Ответ `/recall` с режимами проекта посредника.
const START_BODY: &str = r#"{"text":"","items":[],"warnings":[],
    "hooks":{"proxy":{"modes":{"default":"normal"},"available":["normal"]}}}"#;

/// Тесты файла — по одному: замер холодного старта и сроки записи не делят машину.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Имя файла сессии посредника: первые 16 hex-символов `blake3("<агент>:<сессия>")`.
fn hex16(agent: &str, session: &str) -> String {
    blake3::hash(format!("{agent}:{session}").as_bytes()).to_hex()[..16].to_string()
}

/// Ждать значение `f` не дольше `max`.
fn wait_for<T>(what: &str, max: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let t0 = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t0.elapsed() < max, "не дождались за {max:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Песочница: проект с решением [`G`] и домашний каталог (без фоновой `zam code sync`).
struct Sandbox {
    repo: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let w = common::sandbox("proxy-record", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Посредник\"\n"),
        )
        .unwrap();
        let s = Sandbox { repo, home };
        s.write_config(None);
        s
    }

    /// `~/.zeroaimemory/config.toml`: адрес сервера zam и его токен (`server`), без фоновой
    /// `zam code sync`.
    fn write_config(&self, server: Option<(&str, &str)>) {
        let text = match server {
            Some((url, token)) => format!(
                "url = \"{url}\"\n\n[code]\nauto = false\n\n[servers.\"{url}\"]\ntoken = \
                 \"{token}\"\n"
            ),
            None => "[code]\nauto = false\n".to_string(),
        };
        std::fs::write(self.home.join(".zeroaimemory/config.toml"), text).unwrap();
    }

    /// Регистрация сессии `session` Codex (как её пишет хук) без адреса сервера.
    fn register(&self, session: &str) {
        self.register_at(session, None);
    }

    /// Регистрация сессии `session` Codex с адресом сервера `server`.
    fn register_at(&self, session: &str, server: Option<&str>) {
        let dir = proxy_dir(&self.home).join("reg");
        std::fs::create_dir_all(&dir).unwrap();
        let repo = self.repo.to_string_lossy();
        let r = json!({"agent": "codex", "session_id": session, "cwd": repo, "root": repo,
                       "solution": G, "server": server, "modes": {"default": "normal"},
                       "at": "2026-12-07T10:00:00Z"});
        std::fs::write(
            dir.join(format!("{}.json", hex16("codex", session))),
            r.to_string(),
        )
        .unwrap();
    }

    /// `agents.json`: Codex включён (`enabled`) с вышестоящим адресом `upstream`.
    fn agents(&self, enabled: bool, upstream: &str) {
        write_agents(
            &self.home,
            &json!({"v": 1, "agents": {"codex": {"enabled": enabled, "upstream": upstream}}}),
        );
    }

    /// `.env` Codex песочницы.
    fn codex_env(&self, text: &str) {
        let d = self.home.join(".codex");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(".env"), text).unwrap();
    }

    /// Регистрация сессии `session` Codex в `reg/` (нет — `None`).
    fn reg(&self, session: &str) -> Option<Value> {
        self.reg_of("codex", session)
    }

    /// Регистрация сессии `session` агента `agent` (`claude-code`, `codex`) в `reg/`.
    fn reg_of(&self, agent: &str, session: &str) -> Option<Value> {
        let path = proxy_dir(&self.home)
            .join("reg")
            .join(format!("{}.json", hex16(agent, session)));
        let text = std::fs::read_to_string(path).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }

    /// Команда `zam hook <kind> --agent <agent>` (`claude`, `codex`) с событием `ev` к `url`.
    fn hook_cmd_as(&self, agent: &str, url: &str, kind: &str, ev: &Value) -> assert_cmd::Command {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", TOKEN)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env(zam_core::KIMI_HOME_ENV, self.home.join("kimi-home"))
            .env(ROOMY.0, ROOMY.1)
            .current_dir(&self.repo)
            .args(["hook", kind, "--agent", agent])
            .write_stdin(ev.to_string().into_bytes());
        c
    }

    /// `zam hook <kind>` Codex с замером; код 0.
    fn hook(&self, url: &str, kind: &str, ev: &Value) -> (Output, common::HookTimes) {
        self.hook_as("codex", url, kind, ev)
    }

    /// `zam hook <kind> --agent <agent>` с замером; код 0.
    fn hook_as(
        &self,
        agent: &str,
        url: &str,
        kind: &str,
        ev: &Value,
    ) -> (Output, common::HookTimes) {
        let (o, t) = common::hook_timed(self.hook_cmd_as(agent, url, kind, ev), kind);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        (o, t)
    }

    /// Событие хука сессии `session`.
    fn ev(&self, event: &str, session: &str, extra: Value) -> Value {
        let mut v = json!({"session_id": session, "cwd": self.repo, "hook_event_name": event});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn hooks_log(&self) -> String {
        std::fs::read_to_string(self.repo.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default()
    }

    /// Файлы каталога посредника `sub` (`spool`, `sessions`, `reg`): имя и содержимое.
    fn files(&self, sub: &str) -> Vec<(String, String)> {
        let Ok(rd) = std::fs::read_dir(proxy_dir(&self.home).join(sub)) else {
            return Vec::new();
        };
        rd.flatten()
            .filter_map(|e| {
                let text = std::fs::read(e.path()).ok()?;
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    String::from_utf8_lossy(&text).into_owned(),
                ))
            })
            .collect()
    }
}

impl Drop for Sandbox {
    /// Надзиратель и `serve`, поднятые хуком release-сборки, — завершить (и при панике теста).
    fn drop(&mut self) {
        common::proxy::reap(&self.home);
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

/// Заглушка API модели: на всё — `{"ok":true}`.
fn model_api() -> (String, SeenReqs) {
    upstream(vec![ok_json(br#"{"ok":true}"#)])
}

/// Сообщение пользователя в `input` Responses API.
fn user(text: &str) -> Value {
    json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})
}

/// Запрос Codex к модели через посредник: сессия `session` (в `x-codex-turn-metadata`), ход
/// `turn`, история `input`, свои строки заголовков `extra` (каждая с `\r\n`); код ответа.
fn codex(p: &Proxy, session: &str, turn: &str, input: &[Value], extra: &str) -> u16 {
    let body = json!({"model": "gpt-x", "input": input}).to_string();
    let meta = json!({"session_id": session, "turn_id": turn});
    let raw = format!(
        "POST /k/{}/codex{CODEX_MODEL} HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Type: application/json\r\nConnection: close\r\n\
         x-codex-turn-metadata: {meta}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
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

/// Запрос `method path` к серверу `url` (127.0.0.1) с токеном и телом JSON: статус и ответ.
fn api(url: &str, token: &str, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let addr = url.strip_prefix("http://").unwrap();
    let body = body.map(Value::to_string).unwrap_or_default();
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    write!(
        &s,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut r = BufReader::new(s);
    let (status, headers) = read_head(&mut r).unwrap();
    let b = read_body(&mut r, &headers).unwrap();
    (status, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// `/_zam/status` посредника.
fn status(p: &Proxy) -> Value {
    let (code, v) = {
        let s = TcpStream::connect(("127.0.0.1", p.port)).unwrap();
        s.set_read_timeout(Some(IO_WAIT)).unwrap();
        write!(
            &s,
            "GET /_zam/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
             X-Zam-Proxy-Key: {}\r\n\r\n",
            p.key()
        )
        .unwrap();
        let mut r = BufReader::new(s);
        let (code, headers) = read_head(&mut r).unwrap();
        let b = read_body(&mut r, &headers).unwrap();
        (code, serde_json::from_slice::<Value>(&b).unwrap())
    };
    assert_eq!(code, 200, "{v}");
    v
}

/// POST к заглушке сервера zam на путь, начинающийся с `prefix`: тела по порядку.
fn posts(seen: &common::Seen, prefix: &str) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && p.starts_with(prefix))
        .map(|(_, _, v)| v.clone())
        .collect()
}

/// Номера шагов в телах пачек `bodies` по порядку.
fn seqs(bodies: &[Value]) -> Vec<u64> {
    bodies
        .iter()
        .flat_map(|b| {
            b["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["seq"].as_u64().unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Ответ `/health` сервера с признаком посредника.
fn health(features: &[&str]) -> String {
    json!({"status": "ok", "features": features}).to_string()
}

// ---------------------------------------------------------------------------------------------
// Хук: регистрация сессии
// ---------------------------------------------------------------------------------------------

/// §5.1: Codex включён в `agents.json` — `session-start` пишет `reg/<hex16>.json`: агент, сессия,
/// корень проекта, решение из `solution.toml`, режимы из `hooks.proxy.modes` ответа `/recall`,
/// сервер ответа; токена в файле нет. Файла нет — `prompt` пишет его снова с режимами из кэша
/// `hooks.json`; файл есть — `prompt` его не трогает.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_registers_when_enabled() {
    let _g = serial();
    let s = Sandbox::new("hook-enabled");
    s.agents(true, "http://127.0.0.1:9");
    let (url, _) = common::stub(200, START_BODY, Duration::ZERO);
    let sess = "sess-hook-fx";
    s.hook(
        &url,
        "session-start",
        &s.ev("SessionStart", sess, json!({"source": "startup"})),
    );
    let r = s
        .reg(sess)
        .unwrap_or_else(|| panic!("нет регистрации:\n{}", s.hooks_log()));
    assert_eq!(r["agent"], "codex", "{r}");
    assert_eq!(r["session_id"], sess, "{r}");
    assert_eq!(r["solution"], G, "{r}");
    assert_eq!(r["modes"]["default"], "normal", "{r}");
    assert_eq!(r["server"], url.as_str(), "{r}");
    assert_eq!(r["holdout"], false, "{r}");
    let root = PathBuf::from(r["root"].as_str().unwrap());
    assert_eq!(
        root.canonicalize().unwrap(),
        s.repo.canonicalize().unwrap(),
        "{r}"
    );
    assert!(
        !r.to_string().contains(TOKEN),
        "токена в регистрации нет: {r}"
    );
    let reg_file = proxy_dir(&s.home)
        .join("reg")
        .join(format!("{}.json", hex16("codex", sess)));
    // `prompt`: файл есть — не переписывается
    let before = std::fs::metadata(&reg_file).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let prompt = s.ev("UserPromptSubmit", sess, json!({"prompt": "вопрос"}));
    s.hook(&url, "prompt", &prompt);
    assert_eq!(
        std::fs::metadata(&reg_file).unwrap().modified().unwrap(),
        before
    );
    // файла нет — `prompt` регистрирует с режимами из кэша `hooks.json`
    std::fs::remove_file(&reg_file).unwrap();
    s.hook(&url, "prompt", &prompt);
    let r = s
        .reg(sess)
        .unwrap_or_else(|| panic!("нет регистрации:\n{}", s.hooks_log()));
    assert_eq!(r["modes"]["default"], "normal", "{r}");
    assert_eq!(r["solution"], G, "{r}");
    assert_eq!(r["server"], url.as_str(), "{r}");
}

/// Решение контроллера M9.1: сессия в контрольной группе A/B (`holdout: true` в ответе
/// `/recall`) — регистрация с `holdout: true`; `prompt` дописывает регистрацию с признаком по
/// маркеру сессии в кэше.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_registers_holdout() {
    const HELD: &str = r#"{"text":"","items":[],"warnings":[],"holdout":true,
        "hooks":{"proxy":{"modes":{"default":"normal"},"available":["normal"]}}}"#;
    let _g = serial();
    let s = Sandbox::new("hook-holdout");
    s.agents(true, "http://127.0.0.1:9");
    let (url, _) = common::stub(200, HELD, Duration::ZERO);
    let sess = "sess-held-fx";
    s.hook(
        &url,
        "session-start",
        &s.ev("SessionStart", sess, json!({"source": "startup"})),
    );
    let r = s
        .reg(sess)
        .unwrap_or_else(|| panic!("нет регистрации:\n{}", s.hooks_log()));
    assert_eq!(r["holdout"], true, "{r}");
    let reg_file = proxy_dir(&s.home)
        .join("reg")
        .join(format!("{}.json", hex16("codex", sess)));
    std::fs::remove_file(&reg_file).unwrap();
    let prompt = s.ev("UserPromptSubmit", sess, json!({"prompt": "вопрос"}));
    s.hook(&url, "prompt", &prompt);
    let r = s
        .reg(sess)
        .unwrap_or_else(|| panic!("нет регистрации:\n{}", s.hooks_log()));
    assert_eq!(r["holdout"], true, "{r}");
}

/// §5.1: без `agents.json` и с выключенным Codex регистрации нет и строки в `hooks.log` о ней
/// нет; испорченный `agents.json` — строка в `hooks.log`, хук отвечает как обычно. Каталог вне
/// подключённого проекта (нет `solution.toml`) — без регистрации и при включённом Codex (§5.3).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_skips_when_not_enabled() {
    let _g = serial();
    let s = Sandbox::new("hook-disabled");
    let (url, _) = common::stub(200, START_BODY, Duration::ZERO);
    let start = |sess: &str| {
        s.hook(
            &url,
            "session-start",
            &s.ev("SessionStart", sess, json!({"source": "startup"})),
        )
    };
    start("sess-off-1");
    assert!(s.reg("sess-off-1").is_none());
    assert!(!proxy_dir(&s.home).join("reg").exists());
    s.agents(false, "http://127.0.0.1:9");
    start("sess-off-2");
    assert!(s.reg("sess-off-2").is_none());
    assert!(
        !s.hooks_log().contains("посредник памяти"),
        "{}",
        s.hooks_log()
    );
    std::fs::write(proxy_dir(&s.home).join("agents.json"), "{битый").unwrap();
    start("sess-off-3");
    assert!(s.reg("sess-off-3").is_none());
    let log = s.hooks_log();
    assert!(
        log.contains("посредник памяти: регистрация сессии пропущена"),
        "{log}"
    );
    s.agents(true, "http://127.0.0.1:9");
    std::fs::remove_file(s.repo.join(".zeroaimemory/solution.toml")).unwrap();
    start("sess-off-4");
    assert!(s.reg("sess-off-4").is_none());
}

/// §4.1 (решения контроллера M9.1 i:01M9B5DQ71EPKADBGVHSW6BCAN, i:01M9BM7MK4EZHS44K8J039758T):
/// Claude Code включён, проект задаёт свой `ANTHROPIC_BASE_URL` в `.claude/settings.local.json` —
/// первая регистрация сессии пишет в `hooks.log` одну строку без адреса; повторный старт той же
/// сессии и запрос её не повторяют. Пустое значение — тоже строка (с пометкой «пустой»). Без
/// ключа, с адресом посредника (`settings.local.json` сильнее `settings.json`) и с битым JSON —
/// строки нет; сессия регистрируется всегда. Задан `CLAUDE_PROJECT_DIR` — смотрится только он,
/// корень проекта — нет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn claude_project_base_url_logged() {
    let _g = serial();
    let s = Sandbox::new("claude-base-url");
    let ours = format!("http://127.0.0.1:7811/k/{}/claude", "5a".repeat(16));
    write_agents(
        &s.home,
        &json!({"v": 1, "port": 7811, "agents": {"claude-code": {
            "enabled": true, "ours": {"env.ANTHROPIC_BASE_URL": ours}}}}),
    );
    let (url, _) = common::stub(200, START_BODY, Duration::ZERO);
    let gw = "https://gw.example.test";
    let line = "проект задаёт свой";
    let count = || s.hooks_log().matches(line).count();
    let put = |name: &str, text: &str| {
        let dir = s.repo.join(".claude");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    };
    let base = |v: &str| json!({"env": {"ANTHROPIC_BASE_URL": v}}).to_string();
    let start = |sess: &str, source: &str| {
        let ev = s.ev("SessionStart", sess, json!({"source": source}));
        s.hook_as("claude", &url, "session-start", &ev);
        assert!(
            s.reg_of("claude-code", sess).is_some(),
            "нет регистрации {sess}:\n{}",
            s.hooks_log()
        );
    };

    // свой адрес — одна строка, без адреса; повтор старта той же сессии и запрос — без повтора
    put("settings.local.json", &base(gw));
    start("sess-cbu-1", "startup");
    let log = s.hooks_log();
    assert_eq!(count(), 1, "{log}");
    let l = log.lines().find(|l| l.contains(line)).unwrap();
    assert!(l.contains("свой ANTHROPIC_BASE_URL"), "{l}");
    assert!(l.contains(".claude/settings.local.json"), "{l}");
    assert!(l.contains("мимо посредника"), "{l}");
    assert!(
        !log.contains("gw.example.test"),
        "адреса в журнале нет: {log}"
    );
    start("sess-cbu-1", "compact");
    let prompt = s.ev(
        "UserPromptSubmit",
        "sess-cbu-1",
        json!({"prompt": "вопрос"}),
    );
    s.hook_as("claude", &url, "prompt", &prompt);
    assert_eq!(count(), 1, "{}", s.hooks_log());

    // без ключа — строки нет
    put(
        "settings.local.json",
        &json!({"env": {"DISABLE_TELEMETRY": "1"}}).to_string(),
    );
    start("sess-cbu-2", "startup");
    assert_eq!(count(), 1, "{}", s.hooks_log());

    // пустое значение перекрывает адрес посредника — строка «пустой»; `settings.local.json`
    // сильнее `settings.json`
    put("settings.local.json", &base(""));
    put("settings.json", &base(gw));
    start("sess-cbu-3", "startup");
    let log = s.hooks_log();
    assert_eq!(count(), 2, "{log}");
    let l = log.lines().filter(|l| l.contains(line)).nth(1).unwrap();
    assert!(l.contains("свой пустой ANTHROPIC_BASE_URL"), "{l}");
    assert!(l.contains(".claude/settings.local.json"), "{l}");

    // ключ ведёт на посредник: `settings.local.json` сильнее чужого адреса в `settings.json`
    put("settings.local.json", &base(&format!("{ours}/")));
    start("sess-cbu-4", "startup");
    assert_eq!(count(), 2, "{}", s.hooks_log());

    // битый JSON и нет второго файла — молча
    put("settings.local.json", "{\"env\": {битый");
    std::fs::remove_file(s.repo.join(".claude/settings.json")).unwrap();
    start("sess-cbu-5", "startup");
    assert_eq!(count(), 2, "{}", s.hooks_log());

    // задан `CLAUDE_PROJECT_DIR` — смотрится только он: чужой адрес в корне проекта не в счёт
    std::fs::remove_file(s.repo.join(".claude/settings.local.json")).unwrap();
    put("settings.json", &base(gw));
    let cpd = s.repo.join("cpd");
    std::fs::create_dir_all(cpd.join(".claude")).unwrap();
    let start_in = |sess: &str, dir: &std::path::Path, cpd_base: Option<&str>| {
        let file = cpd.join(".claude").join("settings.json");
        match cpd_base {
            Some(v) => std::fs::write(&file, base(v)).unwrap(),
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
        let ev = s.ev("SessionStart", sess, json!({"source": "startup"}));
        let mut c = s.hook_cmd_as("claude", &url, "session-start", &ev);
        c.env("CLAUDE_PROJECT_DIR", dir);
        let (o, _) = common::hook_timed(c, "session-start");
        assert!(o.status.success(), "{}", s.hooks_log());
        assert!(s.reg_of("claude-code", sess).is_some(), "{}", s.hooks_log());
    };
    start_in("sess-cbu-6", &cpd, Some(&ours));
    assert_eq!(count(), 2, "{}", s.hooks_log());
    start_in("sess-cbu-7", &cpd, None);
    assert_eq!(count(), 2, "{}", s.hooks_log());
    start_in("sess-cbu-8", &cpd, Some(gw));
    let log = s.hooks_log();
    assert_eq!(count(), 3, "{log}");
    let full = cpd
        .join(".claude")
        .join("settings.json")
        .display()
        .to_string();
    assert!(
        log.lines().any(|l| l.contains(line) && l.contains(&full)),
        "{log}"
    );
    // `CLAUDE_PROJECT_DIR` — сам корень проекта: одна строка
    start_in("sess-cbu-9", &s.repo, None);
    assert_eq!(count(), 4, "{}", s.hooks_log());
}

/// Текст `SessionStart` Kimi: до включения `additionalContext` хук оставляет stdout пустым и
/// сохраняет дайджест в очереди сессии для первого `UserPromptSubmit`.
fn kimi_start_text(s: &Sandbox, session: &str, o: &Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        o.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let start = format!("defer-{session}-");
    let path = std::fs::read_dir(s.repo.join(".zeroaimemory/cache"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_prefix(&start)
                .filter(|rest| rest.len() == 13 && rest.ends_with(".json"))
                .map(|_| e.path())
        });
    let Some(path) = path else {
        return String::new();
    };
    let queue: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    queue
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Kimi Code сообщает фактическую модель в `SessionStart`: прямой алиас — одна видимая заметка и
/// строка журнала после первой регистрации; повторный старт её не повторяет. Алиас `zam/…`,
/// отсутствующая модель, `profile` без модели и выключенный агент предупреждения не дают.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn kimi_direct_model_warns_once() {
    let _g = serial();
    let s = Sandbox::new("kimi-direct-model");
    write_agents(
        &s.home,
        &json!({"v":1,"agents":{"kimi-code":{"enabled":true}}}),
    );
    let (url, _) = common::stub(200, START_BODY, Duration::ZERO);
    let start = |sess: &str, source: &str, extra: Value| {
        let ev = s.ev(
            "SessionStart",
            sess,
            json!({"source":source, "model":extra["model"], "profile":extra["profile"]}),
        );
        let (o, _) = s.hook_as("kimi", &url, "session-start", &ev);
        kimi_start_text(&s, sess, &o)
    };
    let marker = "Kimi Code использует модель";
    let count = || s.hooks_log().matches(marker).count();

    let out = start(
        "sess-kimi-direct",
        "startup",
        json!({"model":"kimi-code/k3.1-pro"}),
    );
    assert!(out.contains("мимо посредника"), "{out}");
    assert!(out.contains("kimi-code/k3.1-pro"), "{out}");
    assert!(out.contains("Чистая память"), "{out}");
    assert!(
        out.contains("kimi --session sess-kimi-direct -m zam/k3.1-pro"),
        "{out}"
    );
    assert!(s.reg_of("kimi-code", "sess-kimi-direct").is_some());
    assert_eq!(count(), 1, "{}", s.hooks_log());
    let ev = s.ev(
        "UserPromptSubmit",
        "sess-kimi-direct",
        json!({"prompt":[{"type":"text","text":"продолжай"}]}),
    );
    let (o, _) = s.hook_as("kimi", &url, "prompt", &ev);
    let delivered = String::from_utf8(o.stdout).unwrap();
    assert_eq!(delivered.matches(marker).count(), 1, "{delivered}");
    let out = start(
        "sess-kimi-direct",
        "compact",
        json!({"model":"kimi-code/k3.1-pro"}),
    );
    assert!(!out.contains(marker), "{out}");
    assert_eq!(count(), 1, "{}", s.hooks_log());

    for (sess, extra) in [
        ("sess-kimi-zam", json!({"model":"zam/k3.1-pro"})),
        ("sess-kimi-no-model", json!({})),
        (
            "sess-kimi-profile-only",
            json!({"profile":"kimi-code/k3.1-pro"}),
        ),
    ] {
        let out = start(sess, "startup", extra);
        assert!(!out.contains(marker), "{sess}: {out}");
        assert!(s.reg_of("kimi-code", sess).is_some(), "{sess}");
    }
    assert_eq!(count(), 1, "{}", s.hooks_log());

    write_agents(
        &s.home,
        &json!({"v":1,"agents":{"kimi-code":{"enabled":false}}}),
    );
    let out = start(
        "sess-kimi-disabled",
        "startup",
        json!({"model":"kimi-code/k3.1-pro"}),
    );
    assert!(!out.contains(marker), "{out}");
    assert!(s.reg_of("kimi-code", "sess-kimi-disabled").is_none());
    assert_eq!(count(), 1, "{}", s.hooks_log());
}

/// Контрольная группа: обход посредника остаётся в журнале, но не попадает в контекст агента.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn kimi_direct_model_holdout_is_quiet() {
    const HELD: &str = r#"{"text":"","items":[],"warnings":[],"holdout":true,
        "hooks":{"proxy":{"modes":{"default":"normal"},"available":["normal"]}}}"#;
    let _g = serial();
    let s = Sandbox::new("kimi-direct-holdout");
    write_agents(
        &s.home,
        &json!({"v":1,"agents":{"kimi-code":{"enabled":true}}}),
    );
    let (url, _) = common::stub(200, HELD, Duration::ZERO);
    let ev = s.ev(
        "SessionStart",
        "sess-kimi-held",
        json!({"source":"startup", "model":"kimi-code/k3.1-pro"}),
    );
    let (o, _) = s.hook_as("kimi", &url, "session-start", &ev);
    let out = kimi_start_text(&s, "sess-kimi-held", &o);
    assert!(!out.contains("мимо посредника"), "{out}");
    assert_eq!(
        s.hooks_log().matches("Kimi Code использует модель").count(),
        1,
        "{}",
        s.hooks_log()
    );
}

/// Пар «без `agents.json`» и «с регистрацией» в попытке замера холодного старта ([`cold_start`];
/// чётное: порядок ABBA идёт четвёрками).
const COLD_PAIRS: usize = 20;
const _: () = assert!(COLD_PAIRS.is_multiple_of(2));
/// Предел прироста холодного старта `session-start` от регистрации (§5.1).
const COLD_MAX: Duration = Duration::from_millis(2);

/// §5.1, П-замер: прирост холодного старта `session-start` Codex от регистрации (Codex включён) к
/// старту без `agents.json` — не больше [`COLD_MAX`] ([`cold_start`]). Печать
/// `ZAM_TIMING registration_cold_start`.
#[test]
fn registration_cold_start() {
    let _g = serial();
    let s = Sandbox::new("cold-start");
    // после `s`: отпускается раньше уборки песочницы
    let _run_lock = hold_run_lock(&s.home);
    cold_start(&s, "registration_cold_start", "codex", "codex", || {
        s.agents(true, "http://127.0.0.1:9")
    });
}

/// §4.1, §5.1, П-замер (решение контроллера M9.1 i:01M9BM7MK4EZHS44K8J039758T): то же у Claude
/// Code — регистрация и проверка своего `ANTHROPIC_BASE_URL` проекта: в `.claude/` проекта
/// `settings.local.json` и `settings.json` без ключа (худший случай — читаются оба). Не больше
/// [`COLD_MAX`] ([`cold_start`]). Печать `ZAM_TIMING registration_cold_start_claude`.
#[test]
fn registration_cold_start_claude() {
    let _g = serial();
    let s = Sandbox::new("cold-start-claude");
    // после `s`: отпускается раньше уборки песочницы
    let _run_lock = hold_run_lock(&s.home);
    let dir = s.repo.join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        json!({"permissions": {"allow": ["Bash(git status)", "Bash(cargo test:*)"]},
               "env": {"DISABLE_TELEMETRY": "1"}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("settings.local.json"),
        json!({"env": {"MAX_THINKING_TOKENS": "8000"}}).to_string(),
    )
    .unwrap();
    let ours = format!("http://127.0.0.1:7811/k/{}/claude", "5a".repeat(16));
    let agents = json!({"v": 1, "port": 7811, "agents": {"claude-code": {
        "enabled": true, "ours": {"env.ANTHROPIC_BASE_URL": ours}}}});
    cold_start(
        &s,
        "registration_cold_start_claude",
        "claude",
        "claude-code",
        || write_agents(&s.home, &agents),
    );
    assert!(
        !s.hooks_log().contains("проект задаёт свой"),
        "{}",
        s.hooks_log()
    );
}

/// Замер `name`: прирост холодного старта `session-start` агента `agent` (`--agent`; в `reg/` —
/// `reg_agent`) от регистрации (`enable` пишет `agents.json` с включённым агентом) к старту без
/// `agents.json` — не больше [`COLD_MAX`] (время внутри процесса). Печать `ZAM_TIMING <name>`.
///
/// - Попытка — [`COLD_PAIRS`] пар в порядке ABBA: четвёрками «выкл., вкл., вкл., выкл.», пара —
///   два соседних вызова (решение контроллера M9.1, i:01M9B9NHQNEW1TA1QJ4S1EHP6Z); метрика —
///   медиана парных разностей `on_i − off_i` (отрицательная разность — ноль). Разность внутри пары
///   снимает дрейф машины между вызовами, смена порядка внутри пары — выигрыш второго вызова
///   пары (прогретые кэши после первого).
/// - Медиана больше предела — попытка повторяется один раз целиком, проверяется меньшая из двух
///   медиан (решение контроллера M9.1, i:01M9B9NHQNEW1TA1QJ4S1EHP6Z): всплеск нагрузки соседних
///   тестов nextest срывает одну попытку, а настоящий прирост больше предела — обе.
/// - Тест держит `run.lock` песочницы `s`, как живой надзиратель (§9.3; ловушка
///   i:01M9B4J4VCEEYA2K7ENREM9Q12): release-хук идёт путём «надзиратель уже есть» — регистрация
///   и проба блокировки, без запуска процесса, как установленная система между запусками.
///   Отладочный хук до пробы не доходит — запуск запрещён `ZAM_TEST_PROXY_RUN=0`.
fn cold_start(s: &Sandbox, name: &str, agent: &str, reg_agent: &str, enable: impl Fn()) {
    let (url, _) = common::stub(200, START_BODY, Duration::ZERO);
    let agents = proxy_dir(&s.home).join("agents.json");
    let run = |sess: &str| {
        let (_, t) = s.hook_as(
            agent,
            &url,
            "session-start",
            &s.ev("SessionStart", sess, json!({"source": "startup"})),
        );
        t.hook()
    };
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    // прогрев: кэши проекта, каталоги посредника
    enable();
    run("sess-cold-warm-on");
    let _ = std::fs::remove_file(&agents);
    run("sess-cold-warm-off");
    // попытка `k`: медиана парных разностей и строка для журнала
    let attempt = |k: usize| {
        let (mut off, mut on, mut diff) = (Vec::new(), Vec::new(), Vec::new());
        // один вызов: регистрация выключена (нет `agents.json`) или включена (агент включён)
        let call = |enabled: bool, i: usize| {
            let sess = if enabled {
                enable();
                format!("sess-cold-on-{k}-{i}")
            } else {
                let _ = std::fs::remove_file(&agents);
                format!("sess-cold-off-{k}-{i}")
            };
            let t = run(&sess);
            if enabled {
                assert!(s.reg_of(reg_agent, &sess).is_some(), "{}", s.hooks_log());
            }
            t
        };
        // ABBA: пара `2q` — «выкл., вкл.», пара `2q + 1` — «вкл., выкл.»
        for q in 0..COLD_PAIRS / 2 {
            for (i, on_first) in [(2 * q, false), (2 * q + 1, true)] {
                let (a, b) = if on_first {
                    let b = call(true, i);
                    (call(false, i), b)
                } else {
                    let a = call(false, i);
                    (a, call(true, i))
                };
                off.push(a);
                on.push(b);
                diff.push(b.saturating_sub(a));
            }
        }
        let m = common::quantile(&diff, 50);
        let line = format!(
            "попытка {k}: без agents.json {}; с регистрацией {}; медианы {:.2} → {:.2} мс; \
             медиана парных разностей {:.2} мс",
            common::stats(&off),
            common::stats(&on),
            ms(common::quantile(&off, 50)),
            ms(common::quantile(&on, 50)),
            ms(m)
        );
        (m, line)
    };
    let (first, line) = attempt(1);
    let mut lines = vec![line];
    let mut best = first;
    if first > COLD_MAX {
        let (second, line) = attempt(2);
        lines.push(line);
        best = best.min(second);
    }
    let lines = lines.join(" | ");
    eprintln!("ZAM_TIMING {name}: {lines}; итог {:.2} мс", ms(best));
    assert!(best <= COLD_MAX, "прирост {best:?}: {lines}");
}

// ---------------------------------------------------------------------------------------------
// Посредник: запись на сервер
// ---------------------------------------------------------------------------------------------

/// §5.3, §8.2: шаги зарегистрированной сессии доходят до сервера zam (сервер в процессе теста):
/// `GET /sessions/<id>/steps` — два шага, `seq` 1 и 2, с решением [`G`]. Решение контроллера
/// M9.1: у `serve` в окружении мёртвые `HTTPS_PROXY` и `HTTP_PROXY` (у Codex в `.env` — пустые:
/// запрос к модели идёт напрямую), а запись на сервер zam идёт мимо прокси и доходит.
#[test]
fn proxy_records_steps_for_registered_session() {
    let _g = serial();
    let Some(worker) = common::docs_worker("proxy_records_steps_for_registered_session") else {
        return;
    };
    let s = Sandbox::new("steps-docs");
    let data = common::sandbox("proxy-record", "steps-docs-data");
    let (url, token) = common::docs_server(data, worker);
    let (code, v) = api(
        &url,
        &token,
        "POST",
        "/api/v1/solutions",
        Some(&json!({"agent_solution_id": G, "name": "Посредник"})),
    );
    assert!((200..300).contains(&code), "{code} {v}");
    s.write_config(Some((&url, &token)));
    let (base, seen) = model_api();
    s.agents(true, &base);
    s.codex_env("HTTPS_PROXY=\nHTTP_PROXY=\n");
    let sess = "sess-steps-fx";
    s.register(sess);
    let p = Proxy::start_env(
        s.home.clone(),
        &[],
        &[("HTTPS_PROXY", DEAD_PROXY), ("HTTP_PROXY", DEAD_PROXY)],
    );
    let first = user("первый вопрос посредника");
    assert_eq!(
        codex(&p, sess, "turn-1", std::slice::from_ref(&first), ""),
        200
    );
    let second = user("второй вопрос посредника");
    assert_eq!(codex(&p, sess, "turn-2", &[first, second], ""), 200);
    assert_eq!(seen.lock().unwrap().len(), 2, "запросы к модели — напрямую");
    let path = format!("/api/v1/sessions/{sess}/steps");
    let items = wait_for("два шага на сервере", RECORD_WAIT, || {
        let (code, v) = api(&url, &token, "GET", &path, None);
        let items = v["items"].as_array().cloned().unwrap_or_default();
        (code == 200 && items.len() >= 2).then_some(items)
    });
    let got: Vec<u64> = items.iter().map(|i| i["seq"].as_u64().unwrap()).collect();
    assert_eq!(got, vec![1, 2], "{items:?}");
    assert_eq!(items[0]["agent"], "codex");
    assert!(
        items[0]["prompt"]
            .as_str()
            .is_some_and(|t| t.contains("первый вопрос")),
        "{items:?}"
    );
    let (_, sv) = api(
        &url,
        &token,
        "GET",
        &format!("/api/v1/sessions/{sess}"),
        None,
    );
    assert_eq!(sv["solution"], G, "{sv}");
    let st = wait_for("record.sent = 2", RECORD_WAIT, || {
        let st = status(&p);
        (st["record"]["sent"] == 2).then_some(st)
    });
    assert_eq!(st["record"]["recording"], true, "{st}");
    assert_eq!(st["record"]["rejected"], 0, "{st}");
    assert!(!p.log().contains("не удалась"), "{}", p.log());
}

/// §5.3: сессия без регистрации — на сервер уходит только `POST /usage/models` (агент, модель,
/// класс, один запрос, день UTC, ключ пачки), без текста запроса и без `prompt`; шагов нет.
#[test]
fn proxy_unregistered_usage_only() {
    let _g = serial();
    let s = Sandbox::new("usage-only");
    let (url, seen) = common::stub_body(Arc::new(|_: &str, path: &str, _: usize, _: &Value| {
        if path == "/api/v1/health" {
            return (200, health(&["memory_proxy"]), Duration::ZERO);
        }
        let ok = r#"{"accepted":1,"duplicate":false}"#.to_string();
        (200, ok, Duration::ZERO)
    }));
    s.write_config(Some((&url, TOKEN)));
    let (base, _) = model_api();
    s.agents(true, &base);
    let p = Proxy::start(s.home.clone(), &[]);
    let text = "вопрос без регистрации fx";
    assert_eq!(codex(&p, "sess-unreg-fx", "turn-1", &[user(text)], ""), 200);
    let bodies = wait_for("POST /usage/models", RECORD_WAIT, || {
        let b = posts(&seen, "/api/v1/usage/models");
        (!b.is_empty()).then_some(b)
    });
    let b = &bodies[0];
    let rows = b["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{b}");
    assert_eq!(rows[0]["agent"], "codex", "{b}");
    assert_eq!(rows[0]["model"], "gpt-x", "{b}");
    assert_eq!(rows[0]["class"], "main", "{b}");
    assert_eq!(rows[0]["requests"], 1, "{b}");
    assert_eq!(rows[0]["errors"], 0, "{b}");
    assert_eq!(rows[0]["day"].as_str().unwrap().len(), 10, "{b}");
    assert_eq!(b["batch_id"].as_str().unwrap().len(), 36, "{b}");
    let all = b.to_string();
    assert!(!all.contains(text) && !all.contains("prompt"), "{all}");
    assert!(posts(&seen, "/api/v1/sessions/").is_empty());
}

/// §8.2 (П11): сервер zam отвечает 503 — шаги в `spool/<hex16>.jsonl`, `spool_bytes` в
/// `/_zam/status`; сервер поднялся — шаги досланы по порядку, спул пуст. Решение контроллера
/// M9.1: у `serve` в окружении мёртвые `HTTPS_PROXY` и `HTTP_PROXY` — запись и досылка на
/// сервер zam идут мимо них.
#[test]
fn proxy_spool_when_server_down() {
    let _g = serial();
    let s = Sandbox::new("spool-down");
    let down = Arc::new(AtomicBool::new(true));
    let d2 = Arc::clone(&down);
    let (url, seen) =
        common::stub_body(Arc::new(move |_: &str, path: &str, _: usize, _: &Value| {
            if d2.load(Ordering::SeqCst) {
                let b = r#"{"status":503,"detail":"сервер занят"}"#.to_string();
                return (503, b, Duration::ZERO);
            }
            if path == "/api/v1/health" {
                return (200, health(&["memory_proxy"]), Duration::ZERO);
            }
            let ok = r#"{"accepted":1,"duplicates":0,"renumbered":0}"#.to_string();
            (200, ok, Duration::ZERO)
        }));
    s.write_config(Some((&url, TOKEN)));
    let (base, _) = model_api();
    s.agents(true, &base);
    s.codex_env("HTTPS_PROXY=\nHTTP_PROXY=\n");
    let sess = "sess-down-fx";
    s.register(sess);
    let p = Proxy::start_env(
        s.home.clone(),
        &[],
        &[("HTTPS_PROXY", DEAD_PROXY), ("HTTP_PROXY", DEAD_PROXY)],
    );
    let first = user("вопрос при лежащем сервере");
    assert_eq!(
        codex(&p, sess, "turn-1", std::slice::from_ref(&first), ""),
        200
    );
    assert_eq!(codex(&p, sess, "turn-2", &[first, user("ещё")], ""), 200);
    let spool = proxy_dir(&s.home)
        .join("spool")
        .join(format!("{}.jsonl", hex16("codex", sess)));
    wait_for("два шага в спуле", RECORD_WAIT, || {
        std::fs::read_to_string(&spool)
            .ok()
            .filter(|t| t.lines().count() == 2)
    });
    let st = status(&p);
    assert!(st["record"]["spool_bytes"].as_u64().unwrap() > 0, "{st}");
    assert!(st["record"]["last_error"].is_string(), "{st}");
    down.store(false, Ordering::SeqCst);
    wait_for("спул пуст", RECORD_WAIT, || {
        (!spool.exists()).then_some(())
    });
    let path = format!("/api/v1/sessions/{sess}/steps");
    let accepted: Vec<Value> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && *p == path)
        .map(|(_, _, v)| v.clone())
        .collect();
    // пока сервер лежал, `/health` отвечал 503 — шаги до него не уходили
    assert_eq!(seqs(&accepted), vec![1, 2], "{accepted:?}");
    assert_eq!(accepted[0]["solution"], G);
    let st = status(&p);
    assert_eq!(st["record"]["spool_bytes"], 0, "{st}");
    assert_eq!(st["record"]["sent"], 2, "{st}");
    let log = p.log();
    assert!(log.contains("записи — в спул"), "{log}");
    assert!(log.contains("снова принимает записи"), "{log}");
}

/// §8.2: предел спула (`ZAM_TEST_PROXY_SPOOL_MAX=4096`) — старейшие строки удаляются раньше,
/// чем дописываются новые (решение контроллера M9.1): файл спула ни при каком чтении не больше
/// предела, все его строки разбираются, в нём последние шаги; `record.dropped > 0` в
/// `/_zam/status`.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn proxy_spool_cap() {
    let _g = serial();
    let s = Sandbox::new("spool-cap");
    let (url, _) = common::stub(503, r#"{"status":503}"#, Duration::ZERO);
    s.write_config(Some((&url, TOKEN)));
    let (base, _) = model_api();
    s.agents(true, &base);
    let sess = "sess-cap-fx";
    s.register(sess);
    let p = Proxy::start_env(s.home.clone(), &[], &[("ZAM_TEST_PROXY_SPOOL_MAX", "4096")]);
    let n = 12u64;
    let spool = proxy_dir(&s.home)
        .join("spool")
        .join(format!("{}.jsonl", hex16("codex", sess)));
    // наибольший размер файла спула за все чтения
    let mut largest = 0u64;
    let mut input = Vec::new();
    for i in 1..=n {
        input.push(user(&format!("{i}: {}", "длинный вопрос ".repeat(60))));
        assert_eq!(codex(&p, sess, &format!("turn-{i}"), &input, ""), 200);
        largest = largest.max(std::fs::metadata(&spool).map_or(0, |m| m.len()));
    }
    let last = format!(r#""seq":{n},"#);
    let text = wait_for(
        "последний шаг в спуле",
        RECORD_WAIT,
        || {
            let t = std::fs::read_to_string(&spool).ok()?;
            largest = largest.max(t.len() as u64);
            let whole = t.lines().all(|l| serde_json::from_str::<Value>(l).is_ok());
            (whole && t.ends_with('\n') && t.contains(&last)).then_some(t)
        },
    );
    assert!(largest <= 4096, "файл спула вырос до {largest} байт");
    assert!(text.len() <= 4096, "{}", text.len());
    let kept: Vec<u64> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["step"]["seq"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert!(!kept.is_empty() && kept[0] > 1, "{kept:?}");
    assert_eq!(kept.last(), Some(&n), "{kept:?}");
    let st = status(&p);
    assert!(st["record"]["dropped"].as_u64().unwrap() > 0, "{st}");
    assert!(
        st["record"]["spool_bytes"].as_u64().unwrap() <= 4096,
        "{st}"
    );
    assert!(p.log().contains("спул больше 4096 байт"), "{}", p.log());
}

/// §8.2: сервер без признака `memory_proxy` (`/health` без него) — ни одного `POST`: шаг и
/// расход отброшены (`dropped`), строка в журнал одна.
#[test]
fn proxy_old_server_without_feature() {
    let _g = serial();
    let s = Sandbox::new("old-server");
    let (url, seen) = common::stub_body(Arc::new(|_: &str, path: &str, _: usize, _: &Value| {
        if path == "/api/v1/health" {
            return (200, health(&["local_models"]), Duration::ZERO);
        }
        (200, "{}".to_string(), Duration::ZERO)
    }));
    s.write_config(Some((&url, TOKEN)));
    let (base, _) = model_api();
    s.agents(true, &base);
    s.register("sess-old-reg");
    let p = Proxy::start(s.home.clone(), &[]);
    assert_eq!(codex(&p, "sess-old-reg", "turn-1", &[user("а")], ""), 200);
    assert_eq!(codex(&p, "sess-old-free", "turn-1", &[user("б")], ""), 200);
    wait_for(
        "шаг и расход отброшены",
        RECORD_WAIT,
        || (status(&p)["record"]["dropped"].as_u64() >= Some(2)).then_some(()),
    );
    let posted: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _, _)| m == "POST")
        .map(|(_, p, _)| p.clone())
        .collect();
    assert!(posted.is_empty(), "{posted:?}");
    let log = p.log();
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("без признака memory_proxy"))
            .count(),
        1,
        "{log}"
    );
}

/// П4, П12: значения `Authorization`, `x-api-key`, `cookie`, `chatgpt-account-id`,
/// `x-codex-turn-state`, пароль прокси из `.env` Codex и ключ API в тексте запроса (всё —
/// склейкой), а также токен сервера zam не попадают ни в `proxy.log`, ни в `spool/` (первая
/// отправка шагов получает 503 — спул появляется), ни в `sessions/`, `reg/`, ни в тела запросов
/// к серверу zam.
#[test]
fn proxy_secrets_never_logged_or_sent() {
    let _g = serial();
    let s = Sandbox::new("secrets");
    let (url, seen) = common::stub_body(Arc::new(|_: &str, path: &str, n: usize, _: &Value| {
        if path == "/api/v1/health" {
            return (200, health(&["memory_proxy"]), Duration::ZERO);
        }
        if path.starts_with("/api/v1/sessions/") && n == 0 {
            let b = r#"{"status":503,"detail":"занят"}"#.to_string();
            return (503, b, Duration::ZERO);
        }
        let ok = r#"{"accepted":1,"duplicates":0,"renumbered":0}"#.to_string();
        (200, ok, Duration::ZERO)
    }));
    s.write_config(Some((&url, TOKEN)));
    let (base, upstream_seen) = model_api();
    s.agents(true, &base);
    let pw = ["pr0xy-", "Pa55-", "fx"].concat();
    let proxy_url = format!("http://zam-user:{pw}@127.0.0.1:9");
    s.codex_env(&format!(
        "HTTPS_PROXY={proxy_url}\nHTTP_PROXY={proxy_url}\nNO_PROXY=127.0.0.1\n"
    ));
    let sess = "sess-secret-fx";
    s.register(sess);
    let p = Proxy::start(s.home.clone(), &[]);
    let bearer = ["eyJ", "hbGciOi", "JSUzI1NiJ9", ".fx-bearer"].concat();
    let api_key = ["sk-", "proj-", "XyZ", "fx-api-key-0042"].concat();
    let cookie = ["__Secure-", "next-auth=", "fx-cookie-", "77"].concat();
    let account = ["acct-", "fx-", "5150"].concat();
    let turn_state = ["ts-", "fx-", "opaque-", "9001"].concat();
    let sk_ant = ["sk-", "ant-", "api03-", &"A".repeat(40)].concat();
    let extra = format!(
        "Authorization: Bearer {bearer}\r\nx-api-key: {api_key}\r\nCookie: {cookie}\r\n\
         chatgpt-account-id: {account}\r\nx-codex-turn-state: {turn_state}\r\n"
    );
    let text = format!("проверь ключ {sk_ant} пожалуйста");
    assert_eq!(codex(&p, sess, "turn-1", &[user(&text)], &extra), 200);
    {
        let up = upstream_seen.lock().unwrap();
        assert_eq!(up.len(), 1);
        assert_eq!(
            up[0].header("authorization"),
            Some(format!("Bearer {bearer}").as_str()),
            "запрос к модели — как есть"
        );
    }
    // спул читается, пока он есть: вторая отправка шагов (после паузы сервера) его снимает
    let mut spooled: Vec<String> = Vec::new();
    let path = format!("/api/v1/sessions/{sess}/steps");
    wait_for(
        "досылка шагов после 503",
        RECORD_WAIT,
        || {
            for (_, t) in s.files("spool") {
                if !t.is_empty() {
                    spooled.push(t);
                }
            }
            (posts(&seen, &path).len() >= 2).then_some(())
        },
    );
    assert!(!spooled.is_empty(), "спул не появился:\n{}", p.log());
    let bodies: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(m, p, v)| format!("{m} {p} {v}"))
        .collect();
    let mut places: Vec<(String, String)> = vec![("proxy.log".into(), p.log())];
    places.extend(spooled.into_iter().map(|t| ("spool/".to_string(), t)));
    for sub in ["spool", "sessions", "reg"] {
        places.extend(
            s.files(sub)
                .into_iter()
                .map(|(n, t)| (format!("{sub}/{n}"), t)),
        );
    }
    places.extend(bodies.into_iter().map(|b| ("сервер zam".to_string(), b)));
    // и токен сервера zam (`Authorization` записи) — ни в журнале, ни в файлах посредника
    for secret in [
        bearer.as_str(),
        &api_key,
        &cookie,
        &account,
        &turn_state,
        &pw,
        &sk_ant,
        TOKEN,
    ] {
        for (place, t) in &places {
            assert!(!t.contains(secret), "значение в {place}:\n{t}");
        }
    }
    // шаг дошёл, ключ в тексте — замаскирован
    let sent = posts(&seen, &path);
    let prompt = sent[1]["steps"][0]["prompt"].as_str().unwrap_or_default();
    assert!(prompt.starts_with("проверь ключ"), "{prompt}");
}

/// Решение контроллера M9.1: сервер записи — настройками проекта, а не `ZAM_URL` окружения
/// `serve`. У `serve` `ZAM_URL` — сервер B с токеном окружения (склейкой), в настройках —
/// сервер A: шаг сессии с сервером A и расход — на A с токеном настроек, токен окружения на A не
/// уходит; шаг сессии с сервером B не уходит никуда (строка в журнал одна); на B — ни одного
/// запроса.
#[test]
fn proxy_server_from_settings_not_env() {
    let _g = serial();
    let s = Sandbox::new("server-settings");
    let body = br#"{"status":"ok","features":["memory_proxy"],"accepted":1,"duplicates":0,
        "renumbered":0}"#;
    let (a, seen_a) = upstream(vec![ok_json(body)]);
    let (b, seen_b) = upstream(vec![ok_json(body)]);
    s.write_config(Some((&a, TOKEN)));
    let (base, _) = model_api();
    s.agents(true, &base);
    s.register_at("sess-srv-a", Some(&a));
    s.register_at("sess-srv-b", Some(&b));
    let env_token = ["zam_", "env_", "token_", "fx"].concat();
    let p = Proxy::start_env(
        s.home.clone(),
        &[],
        &[("ZAM_URL", b.as_str()), ("ZAM_TOKEN", env_token.as_str())],
    );
    assert_eq!(codex(&p, "sess-srv-a", "turn-1", &[user("а")], ""), 200);
    assert_eq!(codex(&p, "sess-srv-b", "turn-1", &[user("б")], ""), 200);
    assert_eq!(codex(&p, "sess-srv-free", "turn-1", &[user("в")], ""), 200);
    let path_a = "/api/v1/sessions/sess-srv-a/steps";
    wait_for(
        "шаг и расход на сервере настроек",
        RECORD_WAIT,
        || {
            let seen = seen_a.lock().unwrap();
            let has = |path: &str| seen.iter().any(|r| r.method == "POST" && r.path == path);
            (has(path_a) && has("/api/v1/usage/models")).then_some(())
        },
    );
    wait_for(
        "шаг сессии с сервером B отброшен",
        RECORD_WAIT,
        || (status(&p)["record"]["dropped"].as_u64() >= Some(1)).then_some(()),
    );
    assert!(
        seen_b.lock().unwrap().is_empty(),
        "на сервер ZAM_URL — ни одного запроса"
    );
    let bearer = format!("Bearer {TOKEN}");
    for r in seen_a.lock().unwrap().iter() {
        assert_eq!(
            r.header("authorization"),
            Some(bearer.as_str()),
            "{}",
            r.path
        );
        assert!(!r.path.contains("sess-srv-b"), "{}", r.path);
    }
    let log = p.log();
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("не сервер настроек"))
            .count(),
        1,
        "{log}"
    );
    assert!(!log.contains(&env_token), "{log}");
}

/// §8.2: диск полон (спул не записать: на месте каталога `spool` — файл) — запись выключается
/// до перезапуска: `recording: false`, строка в журнал одна, следующие шаги отброшены; передача
/// агенту идёт как прежде.
#[test]
fn proxy_disk_full_keeps_forwarding() {
    let _g = serial();
    let s = Sandbox::new("disk-full");
    let (url, _) = common::stub(503, r#"{"status":503}"#, Duration::ZERO);
    s.write_config(Some((&url, TOKEN)));
    let (base, seen) = model_api();
    s.agents(true, &base);
    let sess = "sess-full-fx";
    s.register(sess);
    std::fs::write(proxy_dir(&s.home).join("spool"), "не каталог").unwrap();
    let p = Proxy::start(s.home.clone(), &[]);
    let mut input = vec![user("вопрос 1")];
    assert_eq!(codex(&p, sess, "turn-1", &input, ""), 200);
    let st = wait_for("recording: false", RECORD_WAIT, || {
        let st = status(&p);
        (st["record"]["recording"] == false).then_some(st)
    });
    assert!(st["record"]["last_error"].is_string(), "{st}");
    for i in 2..=3 {
        input.push(user(&format!("вопрос {i}")));
        assert_eq!(codex(&p, sess, &format!("turn-{i}"), &input, ""), 200);
    }
    wait_for(
        "шаги после выключения отброшены",
        RECORD_WAIT,
        || (status(&p)["record"]["dropped"].as_u64() >= Some(3)).then_some(()),
    );
    assert_eq!(seen.lock().unwrap().len(), 3, "все запросы дошли до модели");
    let log = p.log();
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("спул не записан"))
            .count(),
        1,
        "{log}"
    );
    assert_eq!(status(&p)["record"]["recording"], false);
}

/// Пересылающая заглушка перед сервером `target`: запрос уходит туда как есть (с
/// `Connection: close`), ответ — обратно клиенту; ответ на первый `POST /api/v1/usage/models`
/// «теряется»: сервер запрос принял, а соединение с клиентом закрывается без ответа. Адрес и
/// принятые запросы (метод, путь, тело).
fn forwarder(target: &str) -> (String, common::Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let target = target.strip_prefix("http://").unwrap().to_string();
    let seen = common::Seen::default();
    let s2 = Arc::clone(&seen);
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            let (seen, target) = (Arc::clone(&s2), target.clone());
            std::thread::spawn(move || forward_one(conn, &target, &seen));
        }
    });
    (url, seen)
}

/// Одно соединение пересылающей заглушки ([`forwarder`]).
fn forward_one(conn: TcpStream, target: &str, seen: &common::Seen) {
    let _ = conn.set_read_timeout(Some(IO_WAIT));
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (m, p) = (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
    );
    let mut head = vec![line.trim_end().to_string()];
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        let h = h.trim_end().to_string();
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
            if k.eq_ignore_ascii_case("connection") {
                continue;
            }
        }
        head.push(h);
    }
    let mut body = vec![0u8; len];
    if r.read_exact(&mut body).is_err() {
        return;
    }
    let lose = {
        let mut s = seen.lock().unwrap();
        let n = s.iter().filter(|(mm, pp, _)| *mm == m && *pp == p).count();
        let v = serde_json::from_slice(&body).unwrap_or(Value::Null);
        s.push((m.clone(), p.clone(), v));
        m == "POST" && p == "/api/v1/usage/models" && n == 0
    };
    head.push("Connection: close".to_string());
    let mut req = head.join("\r\n").into_bytes();
    req.extend_from_slice(b"\r\n\r\n");
    req.extend_from_slice(&body);
    let Ok(mut up) = TcpStream::connect(target) else {
        return;
    };
    let _ = up.set_read_timeout(Some(IO_WAIT));
    if up.write_all(&req).is_err() {
        return;
    }
    let mut resp = Vec::new();
    let _ = up.read_to_end(&mut resp);
    let mut c = conn;
    if lose {
        let _ = c.shutdown(Shutdown::Both);
        return;
    }
    let _ = c.write_all(&resp);
    let _ = c.shutdown(Shutdown::Write);
}

/// Решение контроллера M9.1: ответ на пачку расхода потерян (сервер её принял, соединение
/// закрыто без ответа) — пачка из спула досылается с тем же `batch_id`, сервер в процессе теста
/// её не прибавляет второй раз: сумма запросов за день — ровно число запросов к модели.
#[test]
fn proxy_usage_lost_response_not_doubled() {
    let _g = serial();
    let Some(worker) = common::docs_worker("proxy_usage_lost_response_not_doubled") else {
        return;
    };
    let s = Sandbox::new("usage-lost");
    let data = common::sandbox("proxy-record", "usage-lost-data");
    let (server, token) = common::docs_server(data, worker);
    let (url, seen) = forwarder(&server);
    s.write_config(Some((&url, &token)));
    let (base, _) = model_api();
    s.agents(true, &base);
    let p = Proxy::start(s.home.clone(), &[]);
    let n = 3;
    for i in 0..n {
        let sess = format!("sess-lost-{i}");
        assert_eq!(codex(&p, &sess, "turn-1", &[user("вопрос")], ""), 200);
    }
    let usage = wait_for(
        "досылка пачки расхода",
        RECORD_WAIT,
        || {
            let b = posts(&seen, "/api/v1/usage/models");
            (b.len() >= 2).then_some(b)
        },
    );
    assert_eq!(usage[0]["batch_id"], usage[1]["batch_id"], "{usage:?}");
    assert!(usage[0]["batch_id"].is_string(), "{usage:?}");
    wait_for("спул пуст", RECORD_WAIT, || {
        let st = status(&p);
        (st["record"]["spool_bytes"] == 0 && st["record"]["sent"].as_u64() >= Some(1)).then_some(())
    });
    let (code, v) = api(
        &server,
        &token,
        "GET",
        "/api/v1/usage/models?group=day&agent=codex&solution=",
        None,
    );
    assert_eq!(code, 200, "{v}");
    let total: u64 = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["requests"].as_u64().unwrap())
        .sum();
    assert_eq!(total, n, "{v}");
}
