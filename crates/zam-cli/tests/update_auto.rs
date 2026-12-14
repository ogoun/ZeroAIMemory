//! Автообновление `zam` при старте сессии агента (M8.9 §6.3) процессом `zam`.
//!
//! - Строка итога человеку один раз — против заглушки сервера (`common::stub_body`), итог в
//!   `update.json` пишет тест: у Claude Code — `systemMessage` (вместе с прочими сообщениями
//!   человеку, итог — первым), у Codex — первая строка дайджеста; хук молчит (старт выключен) —
//!   строка ждёт следующего старта.
//! - Запуск фона целиком — настоящий `zam-server` в процессе тестов с раздачей `zam` и
//!   «установленная» копия тестового `zam` вне `target/{debug,release}` с подменой версии файлом-
//!   спутником (решение R1, как `tests/update.rs`): хук видит в ответах версию сервера новее своей,
//!   запускает `zam update --background`, тот заменяет копию и пишет `update.json`; следующий старт
//!   сообщает «zam обновлён до V», третий молчит.
//!
//! Хуки из `target/debug` (`common::zam_cmd`, все прочие тесты хуков) фон не запускают никогда:
//! это сборка разработчика (`zam update` без `--force` её не обновляет, автообновление — тоже).
mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zam_server::build;
use zam_server::config::ServerConfig;

/// Имя клиента ОС.
const EXE: &str = if cfg!(windows) { "zam.exe" } else { "zam" };
/// Версия сборки: её сообщают сервер тестов и раздаваемый `zam`.
const V: &str = env!("CARGO_PKG_VERSION");
/// Хвост «установленной» копии: она отличается от раздаваемого файла.
const MARK: &[u8] = b"\0zam-auto-update-test-installed-copy";

/// Проект и «домашний» каталог теста.
struct Proj {
    repo: PathBuf,
    home: PathBuf,
}

impl Proj {
    fn new(name: &str) -> Proj {
        let w = common::sandbox("upa", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        // без фоновой `zam code sync` (как в `hooks.rs`)
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        Proj { repo, home }
    }

    /// Событие `SessionStart` сессии `session`.
    fn ev(&self, session: &str) -> Value {
        json!({"session_id": session, "transcript_path": self.repo.join("t.jsonl"),
               "cwd": self.repo, "hook_event_name": "SessionStart", "source": "startup"})
    }

    /// `<exe> hook session-start --agent <agent>` (`exe` — `None`: тестовый `zam` сборки) против
    /// сервера `url` с токеном `token`. Linux: копию exe тест записал сам — `ETXTBSY` (os error
    /// 26) у соседнего потока, запускающего процесс, проходит за миллисекунды: повтор до 2 с (как
    /// `tests/update.rs`).
    fn start(&self, exe: Option<&Path>, url: &str, token: &str, agent: &str, s: &str) -> Output {
        let mut c = match exe {
            Some(e) => common::zam_cmd_at(e),
            None => common::zam_cmd(),
        };
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", token)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .current_dir(&self.repo)
            .args(["hook", "session-start", "--agent", agent])
            .write_stdin(self.ev(s).to_string().into_bytes());
        let mut tries = 0;
        loop {
            match c.output() {
                Ok(o) => {
                    assert_eq!(o.status.code(), Some(0));
                    return o;
                }
                Err(e) if cfg!(unix) && e.raw_os_error() == Some(26) && tries < 100 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("запуск {e}"),
            }
        }
    }

    fn record_path(&self) -> PathBuf {
        self.home.join(".zeroaimemory/update.json")
    }

    fn record(&self) -> Option<Value> {
        let text = std::fs::read_to_string(self.record_path()).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }

    /// Итог фонового обновления, ещё не показанный человеку (как пишет `zam update --background`).
    fn write_record(&self, ok: bool, to: &str, error: Option<&str>) {
        let r = json!({"from": "0.0.1", "to": to, "at": "2026-12-04T12:31:00Z", "ok": ok,
                       "error": error, "reported": false});
        std::fs::write(self.record_path(), r.to_string()).unwrap();
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.repo.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default()
    }
}

/// Вывод хука как JSON (пусто — `Null`).
fn json_of(o: &Output) -> Value {
    let s = String::from_utf8_lossy(&o.stdout);
    if s.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(s.trim()).unwrap_or_else(|e| panic!("не JSON ({e}): {s}"))
}

fn context(o: &Output) -> String {
    json_of(o)["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Заглушка: `/recall` — дайджест «Дайджест.», прочее — `{}`.
fn digest_stub() -> String {
    common::stub_body(Arc::new(|m: &str, p: &str, _: usize, _: &Value| {
        let body = if m == "POST" && p == "/api/v1/recall" {
            json!({"text": "Дайджест."})
        } else {
            json!({})
        };
        (200, body.to_string(), Duration::ZERO)
    }))
    .0
}

/// §6.3: итог фонового обновления — человеку один раз. Claude Code — `systemMessage` «zam обновлён
/// до Y», дайджест не тронут, второй старт молчит; Codex — первая строка дайджеста с классом
/// причины отказа; вместе с прежним сообщением человеку (старые сроки хуков) — одно сообщение,
/// итог первым; хук молчит — итог ждёт и не отмечается показанным.
#[test]
fn session_start_reports_update_once() {
    let url = digest_stub();
    let p = Proj::new("note");
    let tok = "zam_test_token";

    // Claude Code: `systemMessage`, `reported: true`; второй старт — без сообщения
    p.write_record(true, "9.9.9", None);
    let o = p.start(None, &url, tok, "claude", "n-1");
    let v = json_of(&o);
    assert_eq!(
        v["systemMessage"], "ZeroAIMemory: zam обновлён до 9.9.9",
        "{v}"
    );
    assert_eq!(context(&o), "Дайджест.");
    assert_eq!(p.record().unwrap()["reported"], true);
    let o = p.start(None, &url, tok, "claude", "n-2");
    assert!(
        json_of(&o).get("systemMessage").is_none(),
        "{}",
        json_of(&o)
    );
    assert_eq!(context(&o), "Дайджест.");

    // Codex: без `systemMessage`, строка — первой в дайджесте; причина — классом
    p.write_record(false, "9.9.10", Some("нет связи с сервером: время вышло"));
    let o = p.start(None, &url, tok, "codex", "n-3");
    let v = json_of(&o);
    assert!(v.get("systemMessage").is_none(), "{v}");
    assert_eq!(
        context(&o),
        "ZeroAIMemory: не удалось обновить zam до 9.9.10 (сеть) — zam update\nДайджест."
    );
    let r = p.record().unwrap();
    assert_eq!(r["reported"], true);
    assert_eq!(
        r["error"], "нет связи с сервером: время вышло",
        "полный текст — в файле"
    );
    let o = p.start(None, &url, tok, "codex", "n-4");
    assert_eq!(context(&o), "Дайджест.");

    // вместе с прежним сообщением человеку (срок `session-start` у агента старый, M8.7 §4.5; хук
    // поднял его сам — M8.9 T12)
    std::fs::create_dir_all(p.repo.join(".claude")).unwrap();
    std::fs::write(
        p.repo.join(".claude/settings.json"),
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam",
            "args": ["hook", "session-start"], "timeout": 2}]}]}})
        .to_string(),
    )
    .unwrap();
    p.write_record(true, "9.9.11", None);
    let o = p.start(None, &url, tok, "claude", "n-5");
    assert_eq!(
        json_of(&o)["systemMessage"],
        format!(
            "ZeroAIMemory: zam обновлён до 9.9.11\n{}",
            common::HOOKS_RAISED_NOTE
        )
    );
    assert!(
        context(&o).starts_with(common::HOOKS_RAISED),
        "{}",
        context(&o)
    );
    std::fs::remove_file(p.repo.join(".claude/settings.json")).unwrap();
    assert!(
        !p.repo.join(".claude/settings.json.bak-zam").exists(),
        "копия — в кэше проекта"
    );

    // хук молчит (старт выключен в клиенте) — итог ждёт следующего старта
    p.write_record(true, "9.9.12", None);
    std::fs::write(
        p.home.join(".zeroaimemory/config.toml"),
        "[code]\nauto = false\n[hooks]\nsession_start = false\n",
    )
    .unwrap();
    let o = p.start(None, &url, tok, "claude", "n-6");
    assert!(o.stdout.is_empty(), "{}", json_of(&o));
    assert_eq!(p.record().unwrap()["reported"], false);
    std::fs::write(
        p.home.join(".zeroaimemory/config.toml"),
        "[code]\nauto = false\n",
    )
    .unwrap();
    let o = p.start(None, &url, tok, "claude", "n-7");
    assert_eq!(
        json_of(&o)["systemMessage"],
        "ZeroAIMemory: zam обновлён до 9.9.12"
    );
    // хук тестов — сборка разработчика: фон не запускался
    assert!(!p.log().contains("фоновое обновление"), "{}", p.log());
}

/// Версия заглушки [`newer_stub`]: новее любого тестового `zam`.
const NEWER: &str = "99.0.0";

/// Заглушка сервера новее клиента: каждый ответ несёт `X-Zam-Version: 99.0.0` (`common::stub_body`
/// его не шлёт — проверка ворот «сборка разработчика» против неё была бы пустой,
/// i:01M8Z46KXNENEAYQJR73EN703C); `/api/v1/recall` — дайджест «Дайджест.», `/api/v1/health` —
/// версия 99.0.0, раздача `zam` — 404, прочее — `{}`. Адрес.
fn newer_stub() -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut r = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let target = line.split_whitespace().nth(1).unwrap_or("");
                let path = target.split('?').next().unwrap_or("").to_string();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                let _ = r.read_exact(&mut body);
                let (status, payload) = match path.as_str() {
                    "/api/v1/recall" => (200, json!({"text": "Дайджест."}).to_string()),
                    "/api/v1/health" => {
                        (200, json!({"status": "ok", "version": NEWER}).to_string())
                    }
                    p if p.starts_with("/downloads/") => (404, "{}".to_string()),
                    _ => (200, "{}".to_string()),
                };
                let mut c = conn;
                let _ = write!(
                    c,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nX-Zam-Version: \
                     {NEWER}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
            });
        }
    });
    url
}

/// M8.10 §11, D51 (и D57): хук из `target/debug` (сборка разработчика) при сервере новее
/// (`X-Zam-Version` ответов — 99.0.0) фон не запускает: ни строки «запущено», ни строк о
/// настройке автообновления, ни отметки попытки. Контроль — «установленная» копия вне каталога
/// сборки с тем же сервером запускает фон; тот получает 404 раздачи и пишет `update.json` с
/// классом «сервер» (D48, D53).
#[test]
fn dev_build_from_target_debug_no_spawn() {
    // платформа без выпусков (`update::platform_released`: macOS, arm64 — `PLATFORM = "unknown"`)
    // фон не запускает и у «установленной» копии — контролю нечего проверять (рецензия A, T12
    // Minor 9)
    if zam_core::version::PLATFORM == "unknown" {
        eprintln!("платформа без выпусков zam — тест пропущен");
        return;
    }
    // условие теста: тестовый `zam` — в стандартном `target/{debug,release}`; при ином
    // CARGO_TARGET_DIR проверка пропускается, поскольку `is_dev_build` намеренно знает только target
    let built = Path::new(env!("CARGO_BIN_EXE_zam"));
    let name = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    };
    if !(["debug", "release"].contains(&name(built.parent()).as_str())
        && name(built.parent().and_then(Path::parent)) == "target")
    {
        eprintln!(
            "проверка относится только к стандартному target/{{debug,release}}: {}",
            built.display()
        );
        return;
    }
    let url = newer_stub();
    let p = Proj::new("dev-no-spawn");
    let tok = "zam_test_token";
    let attempt = p.home.join(".zeroaimemory/update-attempt.json");
    let o = p.start(None, &url, tok, "claude", "d-1");
    assert_eq!(context(&o), "Дайджест.", "{}", p.log());
    assert!(!p.log().contains("обновление zam"), "{}", p.log());
    assert!(!attempt.exists(), "попытка не отмечена");
    assert!(p.record().is_none());

    // контроль: копия вне `target/{debug,release}`
    let exe = install(&p.repo.parent().unwrap().join("bin"), "0.0.1");
    let o = p.start(Some(&exe), &url, tok, "claude", "d-2");
    assert_eq!(context(&o), "Дайджест.", "{}", p.log());
    assert!(
        p.log().contains(&format!(
            "обновление zam: фоновое обновление до {NEWER} запущено за "
        )),
        "{}",
        p.log()
    );
    assert!(attempt.exists(), "попытка отмечена");
    let t = Instant::now();
    let rec = loop {
        if let Some(r) = p.record() {
            break r;
        }
        assert!(
            t.elapsed() < Duration::from_secs(120),
            "update.json не появился; hooks.log:\n{}",
            p.log()
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(
        (&rec["ok"], &rec["class"], &rec["to"], &rec["reported"]),
        (
            &json!(false),
            &json!("server"),
            &json!(NEWER),
            &json!(false)
        ),
        "{rec}"
    );
    assert!(
        rec["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("на сервере нет zam для ")),
        "{rec}"
    );
}

/// Сервер на 127.0.0.1:0 с раздачей `zam` (копия тестового `zam` под именем клиента своей ОС):
/// адрес и первый токен администратора. Останавливается с рантаймом теста.
async fn serve(name: &str, root: &Path) -> (String, String) {
    let bundle = root.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join(EXE), served()).unwrap();
    let mut cfg = ServerConfig {
        data_dir: common::sandbox("upa", &format!("{name}-data")),
        ..common::server_defaults()
    };
    cfg.server.downloads_dir = Some(bundle);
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

/// Байты тестового `zam` (раздаёт сервер); не больше предела загрузки этой сборки
/// (`common::assert_downloadable`).
fn served() -> Vec<u8> {
    let b = std::fs::read(env!("CARGO_BIN_EXE_zam")).unwrap();
    common::assert_downloadable(&b);
    b
}

/// «Установленная» копия тестового `zam` в `dir` с хвостом [`MARK`] и версией `version` в
/// файле-спутнике `<exe>.test-version` (R1); на unix — права `0755`.
fn install(dir: &Path, version: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let exe = dir.join(EXE);
    let mut bytes = served();
    bytes.extend_from_slice(MARK);
    std::fs::write(&exe, &bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut side = exe.as_os_str().to_owned();
    side.push(".test-version");
    std::fs::write(PathBuf::from(side), format!("{version}\n")).unwrap();
    exe
}

/// Время запуска фона по строке `hooks.log` «запущено за T мс (проверки C мс, отметка M мс,
/// процесс P мс)», мс: всего, проверки, отметка, процесс.
fn spawn_times(log: &str) -> Vec<[f64; 4]> {
    log.lines()
        .filter_map(|l| {
            let rest = l.split(" запущено за ").nth(1)?;
            let num = |after: &str| -> Option<f64> {
                let r = if after.is_empty() {
                    rest
                } else {
                    rest.split(after).nth(1)?
                };
                r.split_whitespace().next()?.replace(',', ".").parse().ok()
            };
            Some([
                num("")?,
                num("(проверки ")?,
                num(", отметка ")?,
                num(", процесс ")?,
            ])
        })
        .collect()
}

/// §6.3 целиком: «установленный» `zam` 0.0.1, сервер V — старт сессии запускает
/// `zam update --background` (строка со временем в `hooks.log`), тот заменяет копию раздаваемым
/// `zam` и пишет `update.json` с `reported: false`; следующий старт — `systemMessage` «zam
/// обновлён до V» и без второго запуска (попытка на V — не чаще раза в час), третий — молчит.
#[tokio::test(flavor = "multi_thread")]
async fn auto_update_end_to_end() {
    let p = Proj::new("e2e");
    let (url, tok) = serve("e2e", &p.home).await;
    let exe = install(&p.repo.parent().unwrap().join("bin"), "0.0.1");
    let run = |s: &'static str| {
        let (exe, url, tok) = (exe.clone(), url.clone(), tok.clone());
        let p = Proj {
            repo: p.repo.clone(),
            home: p.home.clone(),
        };
        tokio::task::spawn_blocking(move || p.start(Some(&exe), &url, &tok, "claude", s))
    };

    let o = run("e2e-1").await.unwrap();
    assert!(
        json_of(&o).get("systemMessage").is_none(),
        "{}",
        json_of(&o)
    );
    let log = p.log();
    let times = spawn_times(&log);
    assert_eq!(times.len(), 1, "{log}");
    assert!(
        log.contains(&format!(
            "обновление zam: фоновое обновление до {V} запущено за "
        )),
        "{log}"
    );
    let [total, checks, mark, process] = times[0];
    eprintln!(
        "ZAM_TIMING автообновление: запуск фона {total:.2} мс (проверки {checks:.2} мс, отметка \
         {mark:.2} мс, процесс {process:.2} мс)"
    );
    // отладочная сборка под нагрузкой тестов: грубая граница (≤ 10 мс — у release, §6.3)
    assert!(total < 2000.0, "{log}");

    // фон: загрузка, сверка, замена, `update.json`
    let t = Instant::now();
    let rec = loop {
        if let Some(r) = p.record() {
            break r;
        }
        assert!(
            t.elapsed() < Duration::from_secs(120),
            "update.json не появился; hooks.log:\n{}",
            p.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(rec["ok"], true, "{rec}");
    assert_eq!(rec["from"], "0.0.1");
    assert_eq!(rec["to"], V);
    assert_eq!(rec["reported"], false, "{rec}");
    assert!(
        std::fs::read(&exe).unwrap() == served(),
        "клиент не заменён"
    );

    // следующий старт: итог человеку, второго запуска нет (спутник версии остался — сервер
    // по-прежнему «новее», но попытка на V была меньше часа назад)
    let o = run("e2e-2").await.unwrap();
    assert_eq!(
        json_of(&o)["systemMessage"],
        format!("ZeroAIMemory: zam обновлён до {V}")
    );
    assert_eq!(p.record().unwrap()["reported"], true);
    let o = run("e2e-3").await.unwrap();
    assert!(
        json_of(&o).get("systemMessage").is_none(),
        "{}",
        json_of(&o)
    );
    assert_eq!(spawn_times(&p.log()).len(), 1, "{}", p.log());
}
