//! Команды состояния посредника памяти и расхода моделей (M9.1 §9, §8.3, задача 11): `zam proxy
//! status [--json]` (устойчивый контракт ключей), строка «Посредник памяти» и аварийное состояние
//! в `zam status` (без аварийного возврата), одно состояние у обеих команд («работает, но не
//! ответил»), `zam usage` против сервера в процессе тестов и против старого сервера, `zam proxy
//! stop|restart` без запущенного посредника.
//!
//! Тесты остановки и перезапуска работающего посредника (надзиратель и `serve` — процессы со
//! стражем) и состояния «не опознан» — в `tests/proxy_supervise.rs`.
//!
//! Безопасность: домашний каталог — песочница (`HOME`, `USERPROFILE`); `common::zam_cmd` снимает
//! переменные агентов и ставит заглушку автозапуска; `serve` — [`common::proxy::Proxy`]
//! (`--port 0`, убивается в `Drop`); надзиратель не запускается (`ZAM_TEST_PROXY_RUN=0`, кроме
//! проверки, что `zam status` не делает возврата, — там включённых агентов нет).
//!
//! Release: подмену автозапуска `ZAM_TEST_AUTOSTART_DIR` читает только отладочная сборка
//! (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12) — `zam proxy status` в release смотрит настоящий
//! автозапуск (`HKCU\…\Run` владельца), и ответ `autostart` зависит от машины. Тесты, которые его
//! читают (`proxy_status_json_fields`, `proxy_status_not_responding`), в release пропускаются
//! (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z); `zam status`, `zam usage`,
//! `zam proxy stop|restart` автозапуск не читают.
mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::proxy::{Proxy, proxy_dir, write_agents};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zam_server::build;
use zam_server::config::ServerConfig;

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `zam` с домашним каталогом и рабочим каталогом `home`; заглушка автозапуска — своя у
/// песочницы (общую ставят и снимают тесты включения агентов).
fn zam(home: &Path) -> assert_cmd::Command {
    let mut c = common::zam_cmd();
    c.env("HOME", home)
        .env("USERPROFILE", home)
        .env("ZAM_TEST_AUTOSTART_DIR", home.join("autostart-stub"))
        .current_dir(home);
    c
}

/// Ключи `zam proxy status --json` (устойчивый контракт, `docs/cli-reference.md`).
const STATUS_KEYS: [&str; 27] = [
    "state",
    "reason",
    "running",
    "version",
    "pid",
    "supervisor_pid",
    "port",
    "started_at",
    "uptime_secs",
    "draining",
    "agents",
    "conns",
    "conns_total",
    "rejected",
    "requests",
    "classes",
    "errors",
    "upstream_errors",
    "recording",
    "sent",
    "dropped",
    "record_rejected",
    "spool_bytes",
    "last_error",
    "autostart",
    "failed",
    "auto_disabled",
];

/// Задача 11 (решение контроллера M9.1): `zam proxy status --json` работающего `serve` — все ключи
/// контракта (из брифа: `version, port, agents, conns, requests, spool_bytes, dropped`), значения
/// из `/_zam/status`; `conns` — без соединения самой команды; текст — строка «работает (агенты:
/// …)» и адрес. Посредник остановлен — те же ключи, `state: not_running`, счётчики `null`, код 2.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_status_json_fields() {
    let home = common::sandbox("proxy-cli", "status-json");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"codex": {"enabled": true}}}),
    );
    let mut p = Proxy::start(home.clone(), &[]);
    let o = zam(&home)
        .args(["proxy", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    for k in STATUS_KEYS {
        assert!(v.get(k).is_some(), "нет ключа {k}: {v}");
    }
    assert_eq!(v.as_object().unwrap().len(), STATUS_KEYS.len(), "{v}");
    assert_eq!(v["state"], "running", "{v}");
    assert_eq!(v["reason"], Value::Null);
    assert_eq!(v["running"], true);
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["pid"], p.child.id());
    assert_eq!(v["port"], p.port);
    assert_eq!(v["agents"], json!(["codex"]));
    assert_eq!(v["conns"], 0, "соединение самой команды не в счёт: {v}");
    assert!(v["requests"].as_u64().is_some_and(|n| n >= 1), "{v}");
    assert!(v["spool_bytes"].is_u64(), "{v}");
    assert_eq!(v["dropped"], 0);
    assert!(v["classes"].is_object(), "{v}");
    assert_eq!(v["upstream_errors"], 0);
    assert_eq!(v["autostart"], "none");
    assert_eq!(v["failed"], Value::Null);
    assert_eq!(v["auto_disabled"], json!({}));
    let key = p.key();
    assert!(
        !out(&o).contains(key.trim()),
        "ключа управления в выводе нет"
    );

    let o = zam(&home).args(["proxy", "status"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let text = out(&o);
    assert!(
        text.contains("Посредник памяти: работает (агенты: Codex)"),
        "{text}"
    );
    assert!(text.contains(&format!("127.0.0.1:{}", p.port)), "{text}");

    // остановлен: ключи те же, счётчики `null`, код 2
    let _ = p.child.kill();
    let _ = p.child.wait();
    let o = zam(&home)
        .args(["proxy", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v.as_object().unwrap().len(), STATUS_KEYS.len(), "{v}");
    assert_eq!(v["state"], "not_running", "{v}");
    assert_eq!(v["running"], false);
    for k in ["version", "pid", "conns", "requests", "dropped"] {
        assert_eq!(v[k], Value::Null, "{k}: {v}");
    }
    assert_eq!(v["spool_bytes"], 0);
    let o = zam(&home).args(["proxy", "status"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(
        out(&o).contains("Посредник памяти: не запущен"),
        "{}",
        out(&o)
    );
}

fn busy_proof(key: &str, nonce: &str) -> String {
    let mut block = [0u8; 64];
    let key = key.as_bytes();
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let digest = |pad: u8| {
        let mut h = Sha256::new();
        h.update(block.map(|b| b ^ pad));
        h
    };
    let mut inner = digest(0x36);
    inner.update(nonce.as_bytes());
    let mut outer = digest(0x5c);
    outer.update(inner.finalize());
    outer
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Заглушка на `127.0.0.1:0` вместо `serve`: на любой запрос — подписанный 503 и закрытие. Порт и
/// число принятых соединений.
fn busy_stub(key: &str) -> (u16, Arc<AtomicUsize>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let n = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&n);
    let key = key.to_string();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
            let Ok(read) = c.try_clone() else { continue };
            let mut r = BufReader::new(read);
            let mut nonce = None;
            // заголовки запроса — до пустой строки
            loop {
                let mut line = String::new();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line == "\r\n" => break,
                    Ok(_) => {
                        if let Some((name, value)) = line.split_once(':')
                            && name.eq_ignore_ascii_case("X-Zam-Proxy-Nonce")
                        {
                            nonce = Some(value.trim().to_string());
                        }
                    }
                }
            }
            let proof = nonce.map_or_else(String::new, |nonce| {
                format!("X-Zam-Proxy-Proof: {}\r\n", busy_proof(&key, &nonce))
            });
            let _ = c.write_all(
                format!(
                    "HTTP/1.1 503 Service Unavailable\r\n{proof}Content-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            );
        }
    });
    (port, n)
}

/// Решение контроллера M9.1 (рецензия задачи 11, Important 2): свой `serve` жив, а на порту из
/// `run.json` отвечает 503 (заглушка теста вместо него) — `zam proxy status` не пишет «не
/// запущен»: `state: not_responding`, причина «занят (ответ 503)», pid и порт из `run.json`, код
/// 2; `zam status` в ту же минуту показывает то же состояние (общая функция состояния).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_status_not_responding() {
    let home = common::sandbox("proxy-cli", "status-busy");
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"codex": {"enabled": true}}}),
    );
    let p = Proxy::start(home.clone(), &[]);
    let (port, asked) = busy_stub(&p.key());
    let run_path = proxy_dir(&home).join("run.json");
    let mut run: Value =
        serde_json::from_str(&std::fs::read_to_string(&run_path).unwrap()).unwrap();
    assert_eq!(run["serve_pid"], p.child.id(), "{run}");
    run["port"] = json!(port);
    std::fs::write(&run_path, run.to_string()).unwrap();

    let o = zam(&home)
        .args(["proxy", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v.as_object().unwrap().len(), STATUS_KEYS.len(), "{v}");
    assert_eq!(v["state"], "not_responding", "{v}");
    assert_eq!(v["reason"], "занят (ответ 503)", "{v}");
    assert_eq!(v["running"], false);
    assert_eq!(v["pid"], p.child.id());
    assert_eq!(v["port"], port);
    for k in ["version", "conns", "requests", "dropped"] {
        assert_eq!(v[k], Value::Null, "{k}: {v}");
    }
    assert!(asked.load(Ordering::SeqCst) >= 1, "serve спрошен");

    let o = zam(&home).args(["proxy", "status"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
    let text = out(&o);
    let line = "Посредник памяти: работает, но не ответил: занят (ответ 503)";
    assert!(text.starts_with(&format!("{line}\n")), "{text}");
    assert!(!text.contains("не запущен"), "{text}");
    assert!(!text.contains("Запустить:"), "{text}");

    let url = status_stub();
    let o = status(&home, &url, false, &[]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains(&format!("{line} — подробнее: zam proxy status")),
        "{}",
        out(&o)
    );
    let o = status(&home, &url, true, &[]);
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["proxy"]["state"], "not_responding", "{v}");
    assert_eq!(v["proxy"]["reason"], "занят (ответ 503)", "{v}");
    assert_eq!(v["proxy"]["pid"], p.child.id());
}

/// Заглушка сервера для `zam status`: `/health` и `/spaces` — 200, прочее — 404.
fn status_stub() -> String {
    let not_found = r#"{"type":"about:blank","title":"Not Found","status":404}"#;
    let (url, _) = common::stub_with(Arc::new(move |_: &str, p: &str, _: usize| match p {
        "/api/v1/health" => (
            200,
            r#"{"status":"ok","version":"0.0.36","git":"abc","features":["m6","memory_proxy"]}"#,
            Duration::ZERO,
        ),
        "/api/v1/spaces" => (
            200,
            r#"{"user":{"name":"u","id":"01M0AAAAAAAAAAAAAAAAAAAAAA"},"access":"rw","access_requests_pending":0}"#,
            Duration::ZERO,
        ),
        _ => (404, not_found, Duration::ZERO),
    }));
    url
}

/// `zam status` песочницы `home` против заглушки `url` с окружением `envs`.
fn status(home: &Path, url: &str, json: bool, envs: &[(&str, &str)]) -> Output {
    let mut c = zam(home);
    c.envs(envs.iter().copied())
        .args(["status", "--url", url, "--token", "t"]);
    if json {
        c.arg("--json");
    }
    c.output().unwrap()
}

/// Решение контроллера M9.1 (задача 11): строка «Посредник памяти: работает (агенты: …) | не
/// запущен | выключен» в `zam status` и объект `proxy` в `--json`; аварийное состояние — причина
/// `failed.json` и «Агент X переключён на прямой путь: …; включить снова: zam proxy enable».
/// `zam status` аварийный возврат не делает: `failed.json` после него на месте и с разрешённым
/// возвратом (`ZAM_TEST_PROXY_RUN=1`).
#[test]
fn zam_status_proxy_line() {
    let home = common::sandbox("proxy-cli", "status-line");
    let url = status_stub();

    // агентов не включали — выключен
    let o = status(&home, &url, false, &[]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("Посредник памяти: выключен"),
        "{}",
        out(&o)
    );

    // включён, не запущен
    write_agents(
        &home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true}}}),
    );
    let o = status(&home, &url, false, &[]);
    assert!(
        out(&o).contains("Посредник памяти: не запущен"),
        "{}",
        out(&o)
    );
    let o = status(&home, &url, true, &[]);
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["proxy"]["state"], "not_running", "{v}");
    assert_eq!(v["proxy"]["reason"], Value::Null, "{v}");
    assert_eq!(v["proxy"]["agents"], json!(["claude-code"]));

    // аварийное состояние: показывается, но возврата нет
    let reason = "порт 127.0.0.1:1 занят другой программой";
    write_agents(
        &home,
        &json!({"v": 1, "agents": {
            "claude-code": {"enabled": true},
            "codex": {"enabled": false, "auto_disabled": reason},
        }}),
    );
    let failed = proxy_dir(&home).join("failed.json");
    let body = json!({"reason": reason, "at": "2026-12-08T10:00:00Z"}).to_string();
    std::fs::write(&failed, &body).unwrap();
    let o = status(&home, &url, false, &[common::PROXY_RUN_ON]);
    let text = out(&o);
    assert!(text.contains("Посредник памяти: не запущен"), "{text}");
    assert!(
        text.contains(&format!("Посредник памяти не запускается ({reason}")),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "Агент Codex переключён на прямой путь: {reason}; включить снова: zam proxy enable"
        )),
        "{text}"
    );
    assert!(
        !err(&o).contains("Посредник памяти не запустился"),
        "возврата нет: {}",
        err(&o)
    );
    assert_eq!(
        std::fs::read_to_string(&failed).unwrap(),
        body,
        "failed.json на месте"
    );
    assert!(!proxy_dir(&home).join("failed.handled.json").exists());
    let o = status(&home, &url, true, &[common::PROXY_RUN_ON]);
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["proxy"]["failed"]["reason"], reason, "{v}");
    assert_eq!(v["proxy"]["auto_disabled"], json!({"codex": reason}));
    assert!(failed.exists());
    std::fs::remove_file(&failed).unwrap();

    // работает
    let p = Proxy::start(home.clone(), &[]);
    let o = status(&home, &url, false, &[]);
    assert!(
        out(&o).contains("Посредник памяти: работает (агенты: Claude Code)"),
        "{}",
        out(&o)
    );
    let o = status(&home, &url, true, &[]);
    let v: Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["proxy"]["state"], "running", "{v}");
    assert_eq!(v["proxy"]["pid"], p.child.id());
    assert_eq!(v["proxy"]["port"], p.port);
}

/// Поднимает сервер в процессе тестов на 127.0.0.1:0: адрес и токен администратора.
async fn start_server(name: &str) -> (String, String) {
    let cfg = ServerConfig {
        data_dir: common::sandbox("proxy-cli", &format!("{name}-data")),
        ..common::server_defaults()
    };
    let (app, _st, rep) = build(cfg, Some("pw".into())).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (url, rep.initial_token.unwrap())
}

/// `POST /api/v1<path>` с телом `body`: статус и текст ответа.
fn post(url: &str, token: &str, path: &str, body: &Value) -> (u16, String) {
    let a = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .build(),
    );
    let mut r = a
        .post(&format!("{url}/api/v1{path}"))
        .header("Authorization", format!("Bearer {token}"))
        .content_type("application/json")
        .send(body.to_string().as_bytes())
        .unwrap();
    let st = r.status().as_u16();
    (st, r.body_mut().read_to_string().unwrap_or_default())
}

/// Сегодня (UTC), `yyyy-MM-dd`.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (y, m, d) = zam_core::time::civil_from_days((secs / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `zam usage` в каталоге `cwd` против `url` с токеном `token`.
fn usage(cwd: &Path, url: &str, token: &str, args: &[&str]) -> Output {
    zam(cwd)
        .arg("usage")
        .args(args)
        .args(["--url", url, "--token", token])
        .output()
        .unwrap()
}

/// Шаг сессии `seq` агента Codex (модель `gpt-5`) в момент `at` с расходом `usage`.
fn step(seq: u64, at: &str, usage: Value) -> Value {
    json!({
        "seq": seq,
        "agent": "codex",
        "class": "main",
        "sub_id": null,
        "turn_key": "t1",
        "mode": "normal",
        "model": "gpt-5",
        "started_at": at,
        "ms": 1200,
        "status": 200,
        "partial": false,
        "prompt": "вопрос",
        "calls": [],
        "answer": "ответ",
        "history_reset": false,
        "usage": usage,
        "quota": {}
    })
}

/// Задача 11: `zam usage` — таблица по `GET /usage/models` сервера (табуляция, заголовок, строки,
/// «итого», окно): два шага сессии Codex — строка модели с суммами, строка расхода «вне проекта»
/// Claude Code — своя строка; `--by solution` — «вне проекта» у сессий без решения, `--agent` —
/// короткое имя агента; `--json` — ответ сервера.
#[tokio::test(flavor = "multi_thread")]
async fn zam_usage_table() {
    let (url, token) = start_server("usage").await;
    let cwd: PathBuf = common::sandbox("proxy-cli", "usage-cwd");
    let day = today();
    let used = json!({"input_fresh": 10, "cache_read": 4, "output": 5, "reasoning": 1});
    let steps = json!({
        "agent": "codex",
        "steps": [
            step(1, &format!("{day}T00:00:01Z"), used.clone()),
            step(2, &format!("{day}T00:00:02Z"), used),
        ],
    });
    let rows = json!({"rows": [
        {"day": day, "agent": "claude-code", "model": "claude-x", "class": "main",
         "requests": 3, "errors": 1, "usage": {"input_fresh": 100, "cache_read": 50, "output": 10}},
    ]});
    let (u, t) = (url.clone(), token.clone());
    let posted = tokio::task::spawn_blocking(move || {
        [
            post(&u, &t, "/sessions/s-usage/steps", &steps),
            post(&u, &t, "/usage/models", &rows),
        ]
    })
    .await
    .unwrap();
    for (st, body) in posted {
        assert_eq!(st, 200, "{body}");
    }
    let o = tokio::task::spawn_blocking(move || {
        let model = usage(&cwd, &url, &token, &["--by", "model"]);
        let codex = usage(
            &cwd,
            &url,
            &token,
            &["--by", "solution", "--agent", "codex", "--days", "2"],
        );
        let json = usage(&cwd, &url, &token, &["--json"]);
        (model, codex, json)
    })
    .await
    .unwrap();
    let (model, codex, js) = o;
    assert_eq!(model.status.code(), Some(0), "{}", err(&model));
    let text = out(&model);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "модель\tагент\tзапросов\tошибок\tвход\tиз кэша\tв кэш 5 мин\tв кэш 1 ч\tвыход\tрассуждения",
        "{text}"
    );
    assert!(
        lines.contains(&"claude-x\tclaude-code\t3\t1\t100\t50\t0\t0\t10\t0"),
        "{text}"
    );
    assert!(
        lines.contains(&"gpt-5\tcodex\t2\t0\t20\t8\t0\t0\t10\t2"),
        "{text}"
    );
    assert!(
        lines.contains(&"итого\t\t5\t1\t120\t58\t0\t0\t20\t2"),
        "{text}"
    );
    // Все команды могли перейти через полночь UTC: день ответа берём после них, а окно в двое
    // суток включает исходный день шагов в обоих случаях.
    let end_day = today();
    assert!(text.contains(&format!("— {end_day} (UTC)")), "{text}");

    assert_eq!(codex.status.code(), Some(0), "{}", err(&codex));
    let text = out(&codex);
    assert!(text.starts_with("решение\tагент\t"), "{text}");
    assert!(
        text.contains("вне проекта\tcodex\t2\t0\t20\t8\t0\t0\t10\t2"),
        "{text}"
    );
    assert!(!text.contains("claude-code"), "{text}");
    let to = end_day.parse::<jiff::civil::Date>().unwrap();
    let from = to.checked_sub(jiff::Span::new().days(1)).unwrap();
    assert!(
        text.contains(&format!("окно: {from} — {end_day} (UTC)")),
        "{text}"
    );

    assert_eq!(js.status.code(), Some(0), "{}", err(&js));
    let v: Value = serde_json::from_str(&out(&js)).unwrap();
    assert_eq!(v["group"], "day", "{v}");
    assert_eq!(v["to"], end_day);
    let days = if day == end_day { 2 } else { 3 };
    assert_eq!(v["items"].as_array().map(Vec::len), Some(days), "{v}");
}

/// Решение контроллера M9.1: сервер без маршрута расхода (404) и без признака `memory_proxy` —
/// «сервер не поддерживает расход моделей (нужна версия с memory_proxy)», код 2.
#[test]
fn zam_usage_old_server_code_2() {
    let not_found = r#"{"type":"about:blank","title":"Not Found","status":404}"#;
    let (url, seen) = common::stub_with(Arc::new(move |_: &str, p: &str, _: usize| {
        if p == "/api/v1/health" {
            (
                200,
                r#"{"status":"ok","version":"0.0.35-m8.10","features":["m6"]}"#,
                Duration::ZERO,
            )
        } else {
            (404, not_found, Duration::ZERO)
        }
    }));
    let cwd = common::sandbox("proxy-cli", "usage-old");
    let o = usage(&cwd, &url, "t", &[]);
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("сервер не поддерживает расход моделей (нужна версия с memory_proxy)"),
        "{}",
        err(&o)
    );
    let s = seen.lock().unwrap();
    assert!(
        s.iter()
            .any(|(m, p, _)| m == "GET" && p.starts_with("/api/v1/usage/models?")),
        "{s:?}"
    );
    drop(s);

    // рецензия задачи 11, M4 (решение контроллера M9.1): `/health` не ответил (404) — признак не
    // узнать, это не «не поддерживает»: ошибка запроса расхода как есть (общий `old_server`)
    let (url, _) = common::stub_with(Arc::new(move |_: &str, _: &str, _: usize| {
        (404, not_found, Duration::ZERO)
    }));
    let o = usage(&cwd, &url, "t", &[]);
    assert_ne!(o.status.code(), Some(0), "{}", err(&o));
    assert!(!err(&o).contains("не поддерживает"), "{}", err(&o));
}

/// Задача 11: без запущенного посредника `zam proxy stop` — «не запущен», код 0; `zam proxy
/// restart` — код 2 с подсказкой `zam proxy run`.
#[test]
fn proxy_stop_restart_not_running() {
    let home = common::sandbox("proxy-cli", "not-running");
    let o = zam(&home).args(["proxy", "stop"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("Посредник памяти не запущен"),
        "{}",
        out(&o)
    );
    let o = zam(&home).args(["proxy", "restart"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("zam proxy run"), "{}", err(&o));
}
