//! Надзор за посредником памяти (M9.1 §9, задача 10): надзиратель `zam proxy run` перезапускает
//! убитый `serve`, после `/_zam/drain` поднимает новый, не обрывая идущий поток; занятый чужой
//! программой порт — `failed.json` и код 1; хук после `failed.json` возвращает агентов на прямой
//! путь с заметкой человеку (команда без терминала — заметку показывает ближайший хук, один раз);
//! хук поднимает надзирателя, четыре хука сразу — ровно один; включение поднимает надзирателя и
//! ставит автозапуск, выключение последнего агента всё останавливает и снимает; остановка не
//! трогает процесс, который нельзя сверить, и предупреждает человека, а точно чужой процесс
//! (другое имя) — только строка в журнал и снятый `run.json`; включение снимает `failed.json`; без
//! включённых агентов заметки нет; хук Codex в контрольной группе отложенную заметку не трогает
//! (решение контроллера M9.1). Задача 11: `zam proxy stop` останавливает надзирателя и `serve`,
//! `zam proxy restart` — новый `serve` через надзирателя, без надзирателя — код 2.
//!
//! Безопасность:
//! - домашний каталог — песочница (`HOME`, `USERPROFILE`); каталоги агентов и прочие переменные
//!   снимает `common::zam_cmd`; порт посредника — свободный, `[proxy] port` песочницы;
//! - автозапуск — файл-заглушка (`ZAM_TEST_AUTOSTART_DIR`, каталог песочницы): настоящий
//!   реестр `HKCU\...\Run` и `systemctl --user` не трогаются;
//! - процессы (решение контроллера M9.1): все процессы теста запускаются из копии `zam` в
//!   каталоге песочницы ([`sandbox_zam`]: хуки и надзиратель берут свой путь exe для дочерних).
//!   [`Guard`] в `Drop` (и при панике) завершает надзирателя — дочерний процесс теста или pid из
//!   журнала песочницы — и `serve` из `run.json` и журнала песочницы, но только процесс этой
//!   песочницы ([`sandbox_owned`]): живой, его exe — копия песочницы (не `zam` сборки тестов, не
//!   установленный `zam` владельца, не процесс другого теста), создан не раньше песочницы;
//!   сверить нельзя — не трогается.
//! - release-сборка `zam` тестовых подмен не читает (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12): в
//!   release пропускаются (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z) все
//!   тесты, где работает настоящий надзиратель — `spawn_run`, хук (`ensure`), включение — или
//!   включение, выключение и аварийный возврат трогают автозапуск: надзиратель после пяти неудач
//!   `serve` снимает настоящий автозапуск в HKCU владельца (`supervise.rs`), даже на своём порту
//!   песочницы. Остальные (остановка и перезапуск без надзирателя, чужой pid, отложенная заметка
//!   без включённых агентов) идут и в release.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

use common::proxy::{CREATED_SLACK_MS, IO_WAIT, kill_pid, proc_of, proxy_dir, write_agents};
use common::upstream::{Scripted, sha256_hex, upstream};
use serde_json::{Value, json};

const CLAUDE: &str = include_str!("fixtures/proxy/agents/claude_settings.json");
const CODEX: &str = include_str!("fixtures/proxy/agents/codex_config.toml");
const KIMI: &str = include_str!("fixtures/proxy/agents/kimi_config.toml");
/// Срок подъёма посредника с нуля (запуск надзирателя и `serve` отладочной сборки).
const UP_WAIT: Duration = Duration::from_secs(30);
/// Срок ответа после перезапуска и подъёма хуком (П6, §9.3).
const RESTART_MAX: Duration = Duration::from_secs(2);
/// Бюджет хука с проверкой надзирателя (Review Focus 5).
const HOOK_MAX: Duration = Duration::from_millis(50);

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Свободный порт петли (занят на миг и отпущен).
fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Ждать `f` не дольше `max`.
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

/// Сейчас, мс от эпохи.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Копия `zam` сборки тестов в каталоге песочницы `home` (жёсткая ссылка, не вышло — копия;
/// подкаталог — с pid процесса тестов: копию прошлого прогона, возможно, ещё держит процесс):
/// канонический путь. Из неё запускаются все процессы теста — по ней страж узнаёт процессы
/// песочницы.
fn sandbox_zam(home: &Path) -> PathBuf {
    let src = PathBuf::from(common::zam_std().get_program());
    let dir = home
        .parent()
        .unwrap()
        .join(format!("bin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dst = dir.join(src.file_name().unwrap());
    if std::fs::hard_link(&src, &dst).is_err() {
        std::fs::copy(&src, &dst).unwrap();
    }
    std::fs::canonicalize(&dst).unwrap()
}

/// Процесс `pid` — `zam` песочницы (см. модуль): живой, его exe — копия песочницы `exe`, создан
/// не раньше песочницы (`since`, мс от эпохи); сверить нельзя — нет.
fn sandbox_owned(pid: u32, exe: &Path, since: u64) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let Some((path, created)) = proc_of(pid) else {
        return false;
    };
    std::fs::canonicalize(&path).is_ok_and(|p| p == exe)
        && created.is_some_and(|t| t + CREATED_SLACK_MS >= since)
}

/// Завершить процесс `pid`, если это `zam` песочницы ([`sandbox_owned`]); `true` — был жив.
fn kill_owned(pid: u32, exe: &Path, since: u64) -> bool {
    if !sandbox_owned(pid, exe, since) {
        return false;
    }
    kill_pid(pid);
    true
}

/// Песочница теста: домашний каталог, свободный порт посредника в `[proxy] port`, копия `zam`.
struct Sandbox {
    home: PathBuf,
    port: u16,
    /// Копия `zam` сборки тестов в песочнице ([`sandbox_zam`]).
    exe: PathBuf,
    /// Время создания песочницы, мс от эпохи.
    created: u64,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        Sandbox::with_port(name, free_port())
    }

    fn with_port(name: &str, port: u16) -> Sandbox {
        let created = now_ms();
        let home = common::sandbox("proxy-supervise", name);
        let cfg = home.join(".zeroaimemory");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("config.toml"), format!("[proxy]\nport = {port}\n")).unwrap();
        let exe = sandbox_zam(&home);
        Sandbox {
            home,
            port,
            exe,
            created,
        }
    }

    /// `zam` песочницы с её домашним каталогом; заглушка автозапуска — тоже в песочнице (не общая
    /// с другими тестами: их надзиратели снимают автозапуск).
    fn cmd(&self) -> assert_cmd::Command {
        let mut c = common::zam_cmd_at(&self.exe);
        c.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("ZAM_TEST_AUTOSTART_DIR", self.home.join("autostart-stub"))
            .current_dir(&self.home);
        c
    }

    /// `zam` песочницы долгоживущим процессом (std-команда, окружение — как у [`Sandbox::cmd`]).
    fn std_cmd(&self) -> std::process::Command {
        let mut c = common::zam_std_at(&self.exe);
        c.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("ZAM_TEST_AUTOSTART_DIR", self.home.join("autostart-stub"))
            .current_dir(&self.home);
        c
    }

    /// Надзиратель `zam proxy run` дочерним процессом теста (окружение `envs` поверх чистого).
    fn spawn_run(&self, envs: &[(&str, &str)]) -> Child {
        self.std_cmd()
            .envs(envs.iter().copied())
            .args(["proxy", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Страж процессов песочницы; `child` — надзиратель, запущенный тестом.
    fn guard(&self, child: Option<Child>) -> Guard {
        Guard {
            home: self.home.clone(),
            exe: self.exe.clone(),
            since: self.created,
            child,
        }
    }

    /// Процесс `pid` — живой `zam` песочницы ([`sandbox_owned`]).
    fn is_zam(&self, pid: u32) -> bool {
        sandbox_owned(pid, &self.exe, self.created)
    }

    /// Завершить процесс `pid`, если это `zam` песочницы; `true` — был жив.
    fn kill(&self, pid: u32) -> bool {
        kill_owned(pid, &self.exe, self.created)
    }

    fn path(&self, name: &str) -> PathBuf {
        proxy_dir(&self.home).join(name)
    }

    /// Записать файл `name` каталога посредника: каталог создаётся, если его ещё нет (до первого
    /// `zam proxy enable` или запуска посредника его в песочнице нет).
    fn put(&self, name: &str, text: &str) {
        std::fs::create_dir_all(proxy_dir(&self.home)).unwrap();
        std::fs::write(self.path(name), text).unwrap();
    }

    /// `run.json` песочницы (нет или не разбирается — `None`).
    fn run_json(&self) -> Option<Value> {
        let t = std::fs::read_to_string(self.path("run.json")).ok()?;
        serde_json::from_str(&t).ok()
    }

    /// Ключ установки (нет — пусто).
    fn key(&self) -> String {
        std::fs::read_to_string(self.path("key"))
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    fn log(&self) -> String {
        log_of(&self.home)
    }

    /// Живой `serve` из `run.json` (pid не `not`), отвечающий на `/_zam/health`: pid и порт.
    fn wait_up(&self, not: Option<u32>, max: Duration) -> (u32, u16) {
        wait_for(
            &format!("serve отвечает (не pid {not:?})"),
            max,
            || {
                let r = self.run_json()?;
                let pid = u32::try_from(r["serve_pid"].as_u64()?).ok()?;
                let port = u16::try_from(r["port"].as_u64()?).ok()?;
                (Some(pid) != not && health(port, &self.key())).then_some((pid, port))
            },
        )
    }

    /// Строки журнала посредника с `needle`.
    fn log_count(&self, needle: &str) -> usize {
        self.log().lines().filter(|l| l.contains(needle)).count()
    }

    /// Событие хука Claude Code `event` (сессия `session`, каталог — песочница).
    fn ev(&self, event: &str, session: &str) -> Vec<u8> {
        let mut v = json!({
            "session_id": session,
            "transcript_path": self.home.join("t.jsonl"),
            "cwd": self.home,
            "hook_event_name": event,
        });
        if event == "UserPromptSubmit" {
            v["prompt"] = json!("проверка посредника");
        }
        v.to_string().into_bytes()
    }

    /// Хук `kind` Claude Code (событие `event`) с окружением `envs`.
    fn hook(&self, kind: &str, event: &str, envs: &[(&str, &str)]) -> assert_cmd::Command {
        let mut c = self.cmd();
        c.envs(envs.iter().copied())
            .args(["hook", kind, "--agent", "claude"])
            .write_stdin(self.ev(event, "sess-supervise-fx"));
        c
    }
}

/// Журнал посредника песочницы `home` (нет — пусто).
fn log_of(home: &Path) -> String {
    std::fs::read_to_string(home.join(".zeroaimemory").join("logs").join("proxy.log"))
        .unwrap_or_default()
}

/// pid из строк журнала песочницы вида «<метка>: pid N» и «<метка> pid N».
fn logged_pids(home: &Path) -> Vec<u32> {
    let log = log_of(home);
    let mut out = Vec::new();
    for l in log.lines() {
        for (i, _) in l.match_indices("pid ") {
            let n: String = l[i + 4..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(p) = n.parse() {
                out.push(p);
            }
        }
    }
    out
}

/// Страж процессов песочницы (см. модуль).
struct Guard {
    home: PathBuf,
    /// Копия `zam` песочницы и время её создания ([`sandbox_owned`]).
    exe: PathBuf,
    since: u64,
    child: Option<Child>,
}

impl Guard {
    /// pid надзирателей (`supervisors`) или всех процессов песочницы — по журналу и `run.json`.
    fn pids(&self, supervisors: bool) -> Vec<u32> {
        let mut pids = if supervisors {
            log_of(&self.home)
                .lines()
                .filter(|l| l.contains("надзиратель запущен"))
                .flat_map(|l| {
                    l.rsplit_once("pid ")
                        .and_then(|(_, n)| n.trim().parse::<u32>().ok())
                })
                .collect()
        } else {
            logged_pids(&self.home)
        };
        if let Some(r) = std::fs::read_to_string(proxy_dir(&self.home).join("run.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        {
            let keys: &[&str] = if supervisors {
                &["supervisor_pid"]
            } else {
                &["supervisor_pid", "serve_pid"]
            };
            for k in keys {
                if let Some(p) = r[*k].as_u64().and_then(|p| u32::try_from(p).ok()) {
                    pids.push(p);
                }
            }
        }
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// Один обход: надзиратели — первыми (иначе убитый `serve` был бы перезапущен), затем все
    /// процессы песочницы; итог — сколько живых завершено.
    fn sweep(&self) -> usize {
        let mut n = 0;
        for supervisors in [true, false] {
            for p in self.pids(supervisors) {
                if kill_owned(p, &self.exe, self.since) {
                    n += 1;
                }
            }
        }
        n
    }

    /// Живые процессы песочницы по журналу и `run.json`.
    fn alive(&self) -> Vec<u32> {
        self.pids(false)
            .into_iter()
            .filter(|p| sandbox_owned(*p, &self.exe, self.since))
            .collect()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // надзиратель, ждущий `run.lock` (запущен хуком), после остальных не поднимется: без
        // включённых агентов `--background` выходит
        if proxy_dir(&self.home).join("agents.json").exists() {
            let _ = std::fs::write(
                proxy_dir(&self.home).join("agents.json"),
                json!({"v": 1, "agents": {}}).to_string(),
            );
        }
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
        // обходы до тишины: `serve`, чей надзиратель завершён до `ready`, попадает в `run.json`
        // позже
        let until = Instant::now() + Duration::from_secs(10);
        let mut quiet = 0;
        while quiet < 3 && Instant::now() < until {
            quiet = if self.sweep() == 0 { quiet + 1 } else { 0 };
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// `GET /_zam/health` на `127.0.0.1:port` с ключом `key`: 200 с `"zam":"proxy"`.
fn health(port: u16, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "GET /_zam/health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Zam-Proxy-Key: {key}\r\n\
         Connection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut body = String::new();
    let _ = s.read_to_string(&mut body);
    body.starts_with("HTTP/1.1 200") && body.contains("\"zam\":\"proxy\"")
}

/// `POST /_zam/drain` с ключом `key`: статус.
fn drain(port: u16, key: &str) -> u16 {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(IO_WAIT)).unwrap();
    write!(
        s,
        "POST /_zam/drain HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Zam-Proxy-Key: {key}\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    line.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap()
}

/// §9.1, П6: убитый `serve` — надзиратель сразу поднимает новый: новый pid в `run.json` и ответ
/// `/_zam/health` не позже 2 с; в `run.json` — pid надзирателя.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_supervisor_restarts_killed_serve() {
    let s = Sandbox::new("restart");
    let child = s.spawn_run(&[]);
    let sup = child.id();
    let _g = s.guard(Some(child));
    let (pid1, port) = s.wait_up(None, UP_WAIT);
    assert_eq!(port, s.port, "порт — [proxy] port");
    assert_eq!(
        s.run_json().unwrap()["supervisor_pid"],
        sup,
        "{:?}",
        s.run_json()
    );
    assert!(s.kill(pid1), "serve pid {pid1} жив");
    let t0 = Instant::now();
    let (pid2, _) = s.wait_up(Some(pid1), UP_WAIT);
    let took = t0.elapsed();
    eprintln!("ZAM_TIMING перезапуск убитого serve: {took:?}");
    assert_ne!(pid2, pid1);
    assert!(took <= RESTART_MAX, "новый serve ответил через {took:?}");
    assert!(s.is_zam(sup), "надзиратель работает");
}

/// §9.5 (решение контроллера M9.1: drain — напрямую `POST /_zam/drain` с ключом): поток SSE через
/// посредник к медленной заглушке; drain посреди потока — поток дочитан полностью, надзиратель
/// поднял новый `serve`, который отвечает; прежний дообслужил поток и вышел сам.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_supervisor_drain_keeps_stream() {
    use common::proxy::{header, read_chunk, read_head};
    let chunks = (0..5)
        .map(|i| {
            let pause = Duration::from_millis(if i == 0 { 0 } else { 400 });
            (
                format!("event: e\ndata: {{\"n\":{i}}}\n\n").into_bytes(),
                pause,
            )
        })
        .collect();
    let script = Scripted {
        status: 200,
        headers: vec![("Content-Type".into(), "text/event-stream".into())],
        chunks,
        content_length: false,
    };
    let want = sha256_hex(&script.body());
    let (base, _seen) = upstream(vec![script]);
    let s = Sandbox::new("drain");
    write_agents(
        &s.home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true, "upstream": base}}}),
    );
    let child = s.spawn_run(&[]);
    let sup = child.id();
    let _g = s.guard(Some(child));
    let (pid1, port) = s.wait_up(None, UP_WAIT);
    let key = s.key();
    let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(IO_WAIT)).unwrap();
    let mut w = c.try_clone().unwrap();
    let mut r = BufReader::new(c);
    write!(
        w,
        "POST /k/{key}/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Length: 2\r\n\r\n{{}}"
    )
    .unwrap();
    let (status, headers) = read_head(&mut r).unwrap();
    assert_eq!(status, 200, "{headers:?}");
    assert_eq!(header(&headers, "transfer-encoding"), Some("chunked"));
    let mut got = read_chunk(&mut r).unwrap().expect("первый кусок");
    assert_eq!(drain(port, &key), 202);
    // новый `serve` поднят, пока прежний дообслуживает поток
    let (pid2, _) = s.wait_up(Some(pid1), UP_WAIT);
    assert_ne!(pid2, pid1);
    while let Some(c) = read_chunk(&mut r).unwrap() {
        got.extend_from_slice(&c);
    }
    assert_eq!(sha256_hex(&got), want, "поток дочитан полностью");
    drop((w, r));
    wait_for("прежний serve вышел сам", UP_WAIT, || {
        (!s.is_zam(pid1)).then_some(())
    });
    assert!(health(port, &key), "новый serve отвечает");
    assert!(s.is_zam(sup), "надзиратель работает");
    assert_eq!(s.wait_up(Some(pid1), IO_WAIT).0, pid2);
}

/// §9.4: порт занят чужой программой — `serve` не поднимается; с `ZAM_TEST_PROXY_FAST=1` пять
/// неудач за окно — `failed.json` с понятной причиной (порт, без текста stderr и ключа) и код 1.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_foreign_port_failed_json() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let s = Sandbox::with_port("foreign-port", port);
    let _g = s.guard(None);
    let o = s
        .cmd()
        .env("ZAM_TEST_PROXY_FAST", "1")
        .args(["proxy", "run"])
        .timeout(Duration::from_secs(120))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1), "{}\n{}", out(&o), err(&o));
    assert!(err(&o).contains("failed.json"), "{}", err(&o));
    let text = std::fs::read_to_string(s.path("failed.json")).unwrap();
    let f: Value = serde_json::from_str(&text).unwrap();
    let reason = f["reason"].as_str().unwrap();
    assert!(reason.contains(&format!("127.0.0.1:{port}")), "{reason}");
    assert!(reason.contains("занят другой программой"), "{reason}");
    assert!(
        !reason.contains("os error"),
        "текст stderr не в причине: {reason}"
    );
    assert!(f["at"].as_str().is_some_and(|a| a.ends_with('Z')), "{f}");
    let key = s.key();
    assert!(key.is_empty() || !text.contains(&key), "ключа нет: {text}");
    assert_eq!(s.log_count("посредник: неудача"), 5, "{}", s.log());
    drop(busy);
}

/// §9.4, П8: после `failed.json` хук `prompt` Claude Code возвращает агентов на прямой путь —
/// настройки Claude побайтно как до включения, причина — в `agents.json`; человеку —
/// `systemMessage` с причиной и `zam proxy enable`; `failed.json` переименован. Второй хук заметки
/// не даёт.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_failed_json_disables_agents() {
    let s = Sandbox::new("failed-hook");
    let _g = s.guard(None);
    let settings = s.home.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let before = CLAUDE.replace("\r\n", "\n");
    std::fs::write(&settings, &before).unwrap();
    let o = s
        .cmd()
        .args(["proxy", "enable", "claude"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert_ne!(std::fs::read_to_string(&settings).unwrap(), before);
    let reason = "порт 127.0.0.1:1 занят другой программой — смените [proxy] port в \
                  ~/.zeroaimemory/config.toml";
    std::fs::write(
        s.path("failed.json"),
        json!({"reason": reason, "at": "2026-12-08T10:00:00Z"}).to_string(),
    )
    .unwrap();
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_str(out(&o).trim()).unwrap_or_else(|e| {
        panic!("вывод хука не JSON ({e}): {}", out(&o));
    });
    let msg = v["systemMessage"].as_str().unwrap_or_default();
    assert!(msg.contains("zam proxy enable"), "{v}");
    assert!(
        msg.contains(&format!("Посредник памяти не запустился ({reason})")),
        "{v}"
    );
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
    assert!(!s.path("failed.json").exists());
    assert!(s.path("failed.handled.json").exists());
    let a: Value =
        serde_json::from_str(&std::fs::read_to_string(s.path("agents.json")).unwrap()).unwrap();
    assert_eq!(a["agents"]["claude-code"]["enabled"], false, "{a}");
    assert_eq!(a["agents"]["claude-code"]["auto_disabled"], reason, "{a}");
    // заметка — один раз
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains("zam proxy enable"), "{}", out(&o));
}

/// Повреждённый `agents.json` не подменяется пустым: аварийный возврат восстанавливает Codex и
/// Kimi Code из их копий, удаляет использованные копии и не сообщает об успешно возвращённых как
/// о невозвращённых. Сам повреждённый реестр остаётся нетронутым для разбора человеком.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий автозапуск (см. шапку файла)"
)]
fn failed_json_with_broken_registry_restores_copies() {
    let s = Sandbox::new("failed-broken-registry");
    let _g = s.guard(None);
    let codex = s.home.join(".codex").join("config.toml");
    let kimi = s.home.join(".kimi-code").join("config.toml");
    for (path, text) in [(&codex, CODEX), (&kimi, KIMI)] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.replace("\r\n", "\n")).unwrap();
    }
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(windows)]
    let stub = {
        let path = bin.join("codex.cmd");
        std::fs::write(&path, "@echo off\r\necho Logged in using ChatGPT 1>&2\r\n").unwrap();
        path
    };
    #[cfg(not(windows))]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let path = bin.join("codex");
        std::fs::write(&path, "#!/bin/sh\necho 'Logged in using ChatGPT' >&2\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    for agent in ["codex", "kimi"] {
        let o = s
            .cmd()
            .env("ZAM_CODEX_BIN", &stub)
            .args(["proxy", "enable", agent])
            .output()
            .unwrap();
        assert!(o.status.success(), "{agent}: {}\n{}", out(&o), err(&o));
    }
    let before_codex = CODEX.replace("\r\n", "\n").into_bytes();
    let before_kimi = KIMI.replace("\r\n", "\n").into_bytes();
    let backup = |path: &Path| {
        let mut name = path.as_os_str().to_os_string();
        name.push(".zam-proxy.bak");
        PathBuf::from(name)
    };
    let backups = [backup(&codex), backup(&kimi)];
    assert!(backups.iter().all(|p| p.is_file()));
    let broken = b"{ broken agents registry\r\n";
    std::fs::write(s.path("agents.json"), broken).unwrap();
    put_failed(&s, "посредник завершился с кодом 1");

    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "mode", "codex"])
        .output()
        .unwrap();
    assert!(
        err(&o).contains("Посредник памяти не запустился"),
        "{}",
        err(&o)
    );
    assert_eq!(std::fs::read(&codex).unwrap(), before_codex);
    assert_eq!(std::fs::read(&kimi).unwrap(), before_kimi);
    assert!(backups.iter().all(|p| !p.exists()));
    assert_eq!(std::fs::read(s.path("agents.json")).unwrap(), broken);
    assert!(!s.path("failed.json").exists());
    assert!(s.path("failed.handled.json").exists());
    assert!(!s.log().contains("не переключены"), "{}", s.log());
}

/// §9.4 (решение контроллера M9.1): без хуков возврат делает команда человека — одна строка в
/// stderr. stderr команды не терминал — заметка отложена (`failed.handled.json` с `noted:
/// false`): первый хук `prompt` её показывает, второй — нет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn command_failed_json_disables_agents() {
    let s = Sandbox::new("failed-command");
    let _g = s.guard(None);
    let settings = s.home.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let before = CLAUDE.replace("\r\n", "\n");
    std::fs::write(&settings, &before).unwrap();
    assert!(
        s.cmd()
            .args(["proxy", "enable", "claude"])
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(
        s.path("failed.json"),
        json!({"reason": "посредник завершился с кодом 1", "at": "2026-12-08T10:00:00Z"})
            .to_string(),
    )
    .unwrap();
    // любая команда: `proxy mode` с одним агентом отказывает до сети
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "mode", "claude"])
        .output()
        .unwrap();
    let e = err(&o);
    let lines: Vec<&str> = e
        .lines()
        .filter(|l| l.contains("Посредник памяти не запустился"))
        .collect();
    assert_eq!(lines.len(), 1, "{e}");
    assert!(lines[0].contains("zam proxy enable"), "{e}");
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
    let noted = || -> Value {
        let t = std::fs::read_to_string(s.path("failed.handled.json")).unwrap();
        serde_json::from_str::<Value>(&t).unwrap()["noted"].clone()
    };
    assert_eq!(
        noted(),
        false,
        "stderr команды не терминал — заметка отложена"
    );
    // первый хук показывает отложенную заметку
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_str(out(&o).trim())
        .unwrap_or_else(|e| panic!("вывод хука не JSON ({e}): {}", out(&o)));
    let msg = v["systemMessage"].as_str().unwrap_or_default();
    assert!(
        msg.contains("Посредник памяти не запустился (посредник завершился с кодом 1)"),
        "{v}"
    );
    assert!(msg.contains("zam proxy enable"), "{v}");
    // заметка в выводе хука сессии — показанной её отметит следующий хук той же сессии
    // (поправка 0.0.37-m9.1.1, Д7 живой проверки)
    assert_eq!(noted(), false);
    // второй хук той же сессии — без повтора, сессия жива: заметка показана
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains("zam proxy enable"), "{}", out(&o));
    assert_eq!(noted(), true);
}

/// Д7 живой проверки 2026-12-09 (поправка 0.0.37-m9.1.1): хук сессии A сделал аварийный возврат и
/// отдал заметку, а сессия упала (следующего хука A нет) — заметку показывает хук сессии B, и
/// показанной она становится только со вторым хуком B.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_failed_note_survives_dead_session() {
    let s = Sandbox::new("failed-dead");
    let _g = s.guard(None);
    enabled_claude(&s);
    put_failed(&s, "порт 127.0.0.1:1 занят другой программой");
    let hook = |session: &str| {
        let o = s
            .cmd()
            .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
            .args(["hook", "session-start", "--agent", "claude"])
            .write_stdin(s.ev("SessionStart", session))
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", err(&o));
        out(&o)
    };
    let handled = || -> Value {
        let t = std::fs::read_to_string(s.path("failed.handled.json")).unwrap();
        serde_json::from_str(&t).unwrap()
    };
    let note = "Посредник памяти не запустился (порт 127.0.0.1:1 занят другой программой)";
    assert!(hook("sess-dead-a").contains(note));
    assert!(!s.path("failed.json").exists(), "возврат сделан");
    let h = handled();
    assert_eq!(
        (h["noted"].clone(), h["shown_in"].clone()),
        (json!(false), json!("sess-dead-a"))
    );
    // сессия A упала — заметку берёт сессия B
    assert!(hook("sess-dead-b").contains(note));
    assert_eq!(handled()["shown_in"], "sess-dead-b");
    assert!(
        !hook("sess-dead-b").contains(note),
        "повтора в той же сессии нет"
    );
    assert_eq!(handled()["noted"], true);
    assert!(
        !hook("sess-dead-c").contains(note),
        "показанная — больше никому"
    );
}

/// §9.3: надзирателя нет — `zam hook session-start` поднимает его отсоединённо; посредник
/// отвечает на `/_zam/health` не позже 2 с после хука.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_ensure_starts_supervisor() {
    let s = Sandbox::new("ensure-start");
    write_agents(
        &s.home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true}}}),
    );
    let _g = s.guard(None);
    let o = s
        .hook("session-start", "SessionStart", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let t0 = Instant::now();
    let (pid, port) = s.wait_up(None, UP_WAIT);
    let took = t0.elapsed();
    eprintln!("ZAM_TIMING подъём посредника хуком: {took:?}");
    assert!(took <= RESTART_MAX, "посредник ответил через {took:?}");
    assert_eq!(port, s.port);
    assert!(s.is_zam(pid));
    let sup = s.run_json().unwrap()["supervisor_pid"].as_u64().unwrap();
    assert!(
        s.is_zam(u32::try_from(sup).unwrap()),
        "надзиратель работает"
    );
}

/// §9.3, Review Focus 5: четыре хука `prompt` сразу — надзиратель ровно один (строка запуска в
/// журнале одна, `run.lock` занят им); каждый хук — не дольше 50 мс (`ZAM_TIMING`).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_ensure_race_single_supervisor() {
    let s = Sandbox::new("ensure-race");
    write_agents(
        &s.home,
        &json!({"v": 1, "agents": {"claude-code": {"enabled": true}}}),
    );
    let _g = s.guard(None);
    let times: Vec<_> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..4)
            .map(|_| {
                sc.spawn(|| {
                    let c = s.hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON]);
                    common::hook_timed(c, "prompt")
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let inner: Vec<Duration> = times.iter().map(|(_, t)| t.hook()).collect();
    eprintln!(
        "ZAM_TIMING prompt с проверкой надзирателя, 4 сразу: {}",
        common::stats(&inner)
    );
    for (o, t) in &times {
        assert!(o.status.success(), "{}", err(o));
        assert!(t.hook() <= HOOK_MAX, "хук {:?}", t.hook());
    }
    let (pid, _) = s.wait_up(None, UP_WAIT);
    // проигравшие ждут `run.lock` до 2 с и выходят
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!(s.log_count("надзиратель запущен"), 1, "{}", s.log());
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(s.path("run.lock"))
        .unwrap();
    assert!(
        matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        "run.lock держит надзиратель"
    );
    let sup = s.run_json().unwrap()["supervisor_pid"].as_u64().unwrap();
    assert!(
        s.is_zam(u32::try_from(sup).unwrap()),
        "надзиратель работает"
    );
    assert!(s.is_zam(pid));
    assert_eq!(
        _g.alive().len(),
        2,
        "остались только надзиратель и serve, короткоживущие проигравшие вышли"
    );
}

/// §9.2: `zam proxy enable` ставит автозапуск (заглушка: значение `Run` с `conhost.exe
/// --headless` на Windows, служба systemd с `Restart=always` на Linux), строка в отчёте;
/// `zam proxy disable` последнего агента его снимает.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_installs_autostart() {
    let s = Sandbox::new("autostart");
    let _g = s.guard(None);
    let stub_dir = s.home.join("autostart-stub");
    let stub = stub_dir.join("zam-proxy.autostart");
    let settings = s.home.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, CLAUDE.replace("\r\n", "\n")).unwrap();
    let o = s
        .cmd()
        .env("ZAM_TEST_AUTOSTART_DIR", &stub_dir)
        .args(["proxy", "enable", "claude"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("Автозапуск посредника"), "{}", out(&o));
    let text = std::fs::read_to_string(&stub).unwrap();
    assert!(text.contains("proxy run --background"), "{text}");
    if cfg!(windows) {
        assert!(text.contains("conhost.exe\" --headless \""), "{text}");
    } else {
        assert!(text.contains("Restart=always"), "{text}");
    }
    let o = s
        .cmd()
        .env("ZAM_TEST_AUTOSTART_DIR", &stub_dir)
        .args(["proxy", "disable"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!stub.exists(), "автозапуск снят");
}

/// Рецензия задачи 10, M1: `zam proxy enable` поднимает надзирателя и `serve` — посредник
/// отвечает на `/_zam/health` на `[proxy] port`; `zam proxy disable` последнего агента
/// останавливает оба — живых процессов песочницы не остаётся.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_starts_and_disable_stops() {
    let s = Sandbox::new("enable-disable");
    let g = s.guard(None);
    let settings = s.home.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, CLAUDE.replace("\r\n", "\n")).unwrap();
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "enable", "claude"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    eprintln!("enable: {}{}", out(&o), err(&o));
    let (pid, port) = s.wait_up(None, UP_WAIT);
    assert_eq!(port, s.port);
    let sup = u32::try_from(s.run_json().unwrap()["supervisor_pid"].as_u64().unwrap()).unwrap();
    assert!(s.is_zam(sup), "надзиратель работает");
    assert!(s.is_zam(pid), "serve работает");
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "disable"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        out(&o).contains("Посредник памяти остановлен"),
        "{}",
        out(&o)
    );
    wait_for(
        "надзиратель и serve завершились",
        UP_WAIT,
        || (!s.is_zam(sup) && !s.is_zam(pid)).then_some(()),
    );
    // надзиратель не успел поднять новый `serve`
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(g.alive(), Vec::<u32>::new(), "{}", s.log());
    assert!(!health(port, &s.key()), "посредник не отвечает");
}

/// Решение контроллера M9.1 (рецензия задачи 10, п. 1 и перенос (a) в задачу 11): в `run.json` —
/// pid живого процесса `zam` песочницы (заглушка: `zam hook prompt` ждёт stdin), а время его
/// создания сверить нельзя — тики запуска только у одной стороны (Windows: тики только в
/// `run.json`, Linux: только у процесса); `zam proxy disable` последнего агента его не трогает —
/// ни надзирателем, ни `serve`: процесс жив, в журнале — по строке «не тронут», человеку —
/// предупреждение, `run.json` на месте.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_disable_spares_unverified_pid() {
    let s = Sandbox::new("unverified-pid");
    enabled_claude(&s);
    let stub = s
        .std_cmd()
        .args(["hook", "prompt", "--agent", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = stub.id();
    // заглушка — дочерний процесс теста: страж завершит её и при панике
    let _g = s.guard(Some(stub));
    wait_for("заглушка видна", IO_WAIT, || {
        s.is_zam(pid).then_some(())
    });
    let mut run = json!({
        "serve_pid": pid,
        "supervisor_pid": pid,
        "port": s.port,
        "version": "0.0.0",
        "started_at": "2026-12-08T10:00:00Z",
        "serve_created": 1,
        "supervisor_created": 1,
    });
    // тики — только у одной стороны: на Windows у процесса их нет — пишутся в `run.json`; на
    // Linux они у процесса есть — в `run.json` их нет
    if cfg!(windows) {
        run["serve_start_ticks"] = json!(1);
        run["supervisor_start_ticks"] = json!(1);
    }
    s.put("run.json", &run.to_string());
    let o = s.cmd().args(["proxy", "disable"]).output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    std::thread::sleep(Duration::from_millis(500));
    assert!(s.is_zam(pid), "заглушка жива");
    assert!(
        s.path("run.json").exists(),
        "run.json не снят: сверить нельзя"
    );
    assert_eq!(
        s.log_count("тики запуска есть только у одной стороны"),
        2,
        "{}",
        s.log()
    );
    for what in ["надзиратель", "serve"] {
        assert_eq!(
            s.log_count(&format!("{what} pid {pid} из run.json не тронут")),
            1,
            "{}",
            s.log()
        );
    }
    assert!(!out(&o).contains("остановлен"), "{}", out(&o));
    // человеку — предупреждение о каждом не опознанном процессе (повторная рецензия, N2)
    for who in ["надзиратель посредника", "посредник памяти"] {
        assert!(
            err(&o).contains(&format!(
                "{who} (pid {pid}) не остановлен: процесс не опознан — см. \
                 ~/.zeroaimemory/logs/proxy.log"
            )),
            "{}",
            err(&o)
        );
    }
}

/// Решение контроллера M9.1 (рецензия задачи 11, Important 2 и M6): `run.json` с pid живого `zam`
/// песочницы, который сверить нельзя (тики запуска только у одной стороны, как в
/// [`proxy_disable_spares_unverified_pid`]), — `zam proxy status` и `zam status` показывают одно
/// состояние «не опознан» с pid и причиной, `zam proxy status` — код 2; по сети не ходят: на
/// порт из `run.json` (слушатель теста) не приходит ни одного соединения, ключ не уходит.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_status_unverified_no_network() {
    let s = Sandbox::new("status-unverified");
    enabled_claude(&s);
    let stub = s
        .std_cmd()
        .args(["hook", "prompt", "--agent", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = stub.id();
    let _g = s.guard(Some(stub));
    wait_for("заглушка видна", IO_WAIT, || {
        s.is_zam(pid).then_some(())
    });
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut run = json!({
        "serve_pid": pid,
        "supervisor_pid": pid,
        "port": port,
        "version": "0.0.0",
        "started_at": "2026-12-08T10:00:00Z",
        "serve_created": 1,
        "supervisor_created": 1,
    });
    if cfg!(windows) {
        run["serve_start_ticks"] = json!(1);
        run["supervisor_start_ticks"] = json!(1);
    }
    s.put("run.json", &run.to_string());
    let why = "тики запуска есть только у одной стороны";

    let o = s
        .cmd()
        .args(["proxy", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["state"], "unverified", "{v}");
    assert_eq!(v["running"], false);
    assert_eq!(v["pid"], pid);
    assert_eq!(v["port"], port);
    assert!(
        v["reason"].as_str().is_some_and(|r| r.starts_with(why)),
        "{v}"
    );
    let line = format!("Посредник памяти: не опознан (pid {pid} из run.json: {why}");
    let o = s.cmd().args(["proxy", "status"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
    assert!(out(&o).starts_with(&line), "{}", out(&o));
    // `zam status` без сервера: строки посредника печатаются и тогда (он локальный)
    let down = format!("http://127.0.0.1:{}", free_port());
    let o = s
        .cmd()
        .args(["status", "--url", &down, "--token", "t"])
        .output()
        .unwrap();
    assert!(out(&o).contains(&line), "{}{}", out(&o), err(&o));
    let o = s.cmd().args(["proxy", "restart"]).output().unwrap();
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("не опознан"), "{}", err(&o));
    // ни одного соединения на порт из run.json — ни status, ни restart
    match listener.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("соединение на порт из run.json: {other:?}"),
    }
    assert!(s.is_zam(pid), "заглушка жива");
    assert!(s.path("run.json").exists());
}

/// Решение контроллера M9.1 (повторная рецензия задачи 10, N3): включение снимает `failed.json`
/// само, под `agents.lock`, до записи `agents.json` — хук с аварийным возвратом после него не
/// выключает только что включённого агента.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn enable_clears_failed_json() {
    let s = Sandbox::new("enable-clears-failed");
    let _g = s.guard(None);
    put_failed(&s, "посредник завершился с кодом 1");
    let before = enabled_claude(&s);
    assert!(!s.path("failed.json").exists(), "отметка снята включением");
    assert_eq!(
        s.log_count("включение: аварийная отметка failed.json снята"),
        1,
        "{}",
        s.log()
    );
    let settings = s.home.join(".claude").join("settings.json");
    // хук после включения с разрешённым возвратом (перенос (b) рецензии задачи 10; надзирателя,
    // которого он поднимет, завершит страж): возвращать нечего, агент остаётся включённым
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains("zam proxy enable"), "{}", out(&o));
    assert_ne!(std::fs::read_to_string(&settings).unwrap(), before);
    let a: Value =
        serde_json::from_str(&std::fs::read_to_string(s.path("agents.json")).unwrap()).unwrap();
    assert_eq!(a["agents"]["claude-code"]["enabled"], true, "{a}");
}

/// Решение контроллера M9.1 (повторная рецензия задачи 10): `failed.json` есть, а включённых
/// агентов не было — возвращать некого: команда заметки «агенты переключены» не выводит, отметка
/// обработана (`failed.handled.json`, показывать нечего), следующий хук тоже молчит.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn failed_json_without_enabled_agents_no_note() {
    let s = Sandbox::new("failed-nobody");
    let _g = s.guard(None);
    write_agents(&s.home, &json!({"v": 1, "agents": {}}));
    put_failed(&s, "посредник завершился с кодом 1");
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "mode", "claude"])
        .output()
        .unwrap();
    assert!(
        !err(&o).contains("Посредник памяти не запустился"),
        "{}",
        err(&o)
    );
    assert!(!s.path("failed.json").exists());
    let t = std::fs::read_to_string(s.path("failed.handled.json")).unwrap();
    let h: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(h["noted"], true, "{h}");
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains("Посредник памяти"), "{}", out(&o));
}

/// Песочница с включённым Claude Code (`zam proxy enable claude`): текст настроек до включения.
fn enabled_claude(s: &Sandbox) -> String {
    let settings = s.home.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let before = CLAUDE.replace("\r\n", "\n");
    std::fs::write(&settings, &before).unwrap();
    let o = s
        .cmd()
        .args(["proxy", "enable", "claude"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    before
}

/// Д7 живой проверки 2026-12-09 (поправка 0.0.37-m9.1.1): Kimi Code перечитывает config.toml при
/// изменении — аварийный возврат не убирает провайдера посредника, а направляет его прямо к API
/// (адрес подписки): алиасы `zam/…` и `default_model` на месте, открытые сессии продолжают работу.
/// Повторное включение сначала возвращает файл и даёт тот же текст, что первое; явное выключение —
/// файл побайтно как до включения, отметка аварийного возврата снята.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn failed_json_retargets_kimi() {
    let s = Sandbox::new("failed-kimi");
    let _g = s.guard(None);
    let cfg = s.home.join(".kimi-code").join("config.toml");
    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    let before = KIMI.replace("\r\n", "\n");
    std::fs::write(&cfg, &before).unwrap();
    let read = || std::fs::read_to_string(&cfg).unwrap();
    let zam = |args: &[&str], run: bool| {
        let mut c = s.cmd();
        if run {
            c.env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1);
        }
        let o = c.args(args).output().unwrap();
        (o.status.success(), out(&o), err(&o))
    };
    let kimi = || -> Value {
        let t = std::fs::read_to_string(s.path("agents.json")).unwrap();
        serde_json::from_str::<Value>(&t).unwrap()["agents"]["kimi-code"].clone()
    };
    let (okay, _, e) = zam(&["proxy", "enable", "kimi"], false);
    assert!(okay, "{e}");
    let enabled = read();
    let reason = "порт 127.0.0.1:1 занят другой программой";
    let fall = || {
        put_failed(&s, reason);
        // любая команда человека делает возврат: `proxy mode` с одним агентом отказывает до сети
        let (_, _, e) = zam(&["proxy", "mode", "claude"], true);
        assert!(e.contains("Посредник памяти не запустился"), "{e}");
        assert!(!s.path("failed.json").exists(), "{e}");
    };
    fall();
    let doc: toml::Table = toml::from_str(&read()).unwrap();
    assert_eq!(
        doc["providers"]["zam-kimi"]["base_url"],
        doc["providers"]["managed:kimi-code"]["base_url"]
    );
    assert_eq!(doc["default_model"].as_str(), Some("zam/kimi-for-coding"));
    assert_eq!(
        doc["models"]["zam/kimi-for-coding"]["provider"].as_str(),
        Some("zam-kimi")
    );
    assert!(!read().contains("127.0.0.1"));
    let k = kimi();
    assert_eq!(
        (
            k["enabled"].clone(),
            k["retargeted"].clone(),
            k["auto_disabled"].clone()
        ),
        (json!(false), json!(true), json!(reason)),
        "{k}"
    );
    // повторное включение — с возвратом файла: текст тот же, что после первого включения
    let (okay, o, e) = zam(&["proxy", "enable", "kimi"], false);
    assert!(okay, "{e}");
    assert_eq!(read(), enabled, "{o}");
    assert_eq!(kimi()["retargeted"], Value::Null);
    // снова возврат — затем явное выключение: побайтно как до включения, отметки нет
    fall();
    let (okay, o, e) = zam(&["proxy", "disable", "kimi"], false);
    assert!(okay, "{e}");
    assert_eq!(read(), before, "{o}");
    let k = kimi();
    assert_eq!(
        (
            k["enabled"].clone(),
            k["retargeted"].clone(),
            k["auto_disabled"].clone()
        ),
        (json!(false), Value::Null, Value::Null),
        "{k}"
    );
    let (okay, o, _) = zam(&["proxy", "disable", "kimi"], false);
    assert!(okay && o.contains("не включён"), "{o}");
}

/// 0.0.37-m9.1.1, Д7 живой проверки: `zam proxy disable` агента, уже выключенного аварийным
/// возвратом, снимает отметку — `zam proxy status` больше не показывает старую причину.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn disable_clears_auto_disabled() {
    let s = Sandbox::new("disable-auto");
    let _g = s.guard(None);
    enabled_claude(&s);
    put_failed(&s, "посредник завершился с кодом 1");
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .args(["proxy", "mode", "claude"])
        .output()
        .unwrap();
    assert!(
        err(&o).contains("Посредник памяти не запустился"),
        "{}",
        err(&o)
    );
    let agents = || -> Value {
        let t = std::fs::read_to_string(s.path("agents.json")).unwrap();
        serde_json::from_str(&t).unwrap()
    };
    assert_eq!(
        agents()["agents"]["claude-code"]["auto_disabled"],
        "посредник завершился с кодом 1"
    );
    let o = s
        .cmd()
        .args(["proxy", "disable", "claude"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        out(&o).contains("отметка аварийного возврата снята"),
        "{}",
        out(&o)
    );
    assert_eq!(
        agents()["agents"]["claude-code"]["auto_disabled"],
        Value::Null
    );
}

/// `failed.json` песочницы с причиной `reason`.
fn put_failed(s: &Sandbox, reason: &str) {
    s.put(
        "failed.json",
        &json!({"reason": reason, "at": "2026-12-08T10:00:00Z"}).to_string(),
    );
}

/// Решение контроллера M9.1 (хук быстрый): `agents.lock` занят — хук ждёт его не дольше 200 мс,
/// аварийный возврат пропускает (`failed.json` на месте, заметки нет, строка в журнал); замок
/// свободен — следующий хук возвращает агентов и даёт заметку.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_failed_json_lock_busy_retries() {
    let s = Sandbox::new("failed-lock-busy");
    let _g = s.guard(None);
    let before = enabled_claude(&s);
    let settings = s.home.join(".claude").join("settings.json");
    put_failed(&s, "посредник завершился с кодом 1");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(s.path("agents.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let c = s.hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON]);
    let (o, t) = common::hook_timed(c, "prompt");
    eprintln!("ZAM_TIMING prompt при занятом agents.lock: {:?}", t.hook());
    assert!(o.status.success(), "{}", err(&o));
    assert!(!out(&o).contains("zam proxy enable"), "{}", out(&o));
    assert!(
        t.hook() < Duration::from_millis(1000),
        "хук ждал {:?}",
        t.hook()
    );
    assert!(s.path("failed.json").exists(), "failed.json не тронут");
    assert!(!s.path("failed.handled.json").exists());
    assert_ne!(std::fs::read_to_string(&settings).unwrap(), before);
    assert_eq!(s.log_count("аварийный возврат отложен"), 1, "{}", s.log());
    drop(lock);
    let o = s
        .hook("prompt", "UserPromptSubmit", &[common::PROXY_RUN_ON])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("zam proxy enable"), "{}", out(&o));
    assert!(s.path("failed.handled.json").exists());
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
}

/// Имя сессии в файлах кэша хуков (как `cmd::hook::cache::session_file_part`).
fn session_part(id: &str) -> String {
    let clean: String = id
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{clean}-{}", &blake3::hash(id.as_bytes()).to_hex()[..8])
}

/// Решение контроллера M9.1 (контрольная группа): сессия с маркером `holdout-…` после
/// аварийного возврата — у Claude Code только `systemMessage` с заметкой, без контекста модели;
/// у Codex — пустой вывод, заметка — только в журнал хуков проекта и снова отложенная
/// (`noted: false`).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn hook_failed_note_in_holdout() {
    let s = Sandbox::new("failed-holdout");
    let _g = s.guard(None);
    let proj = s.home.join("proj");
    let cache = proj.join(".zeroaimemory").join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let session = "sess-holdout-fx";
    std::fs::write(cache.join(format!("holdout-{}", session_part(session))), "").unwrap();
    let ev = json!({
        "session_id": session,
        "transcript_path": proj.join("t.jsonl"),
        "cwd": proj,
        "hook_event_name": "UserPromptSubmit",
        "prompt": "проверка посредника",
    })
    .to_string();
    let hook = |agent: &str| {
        s.cmd()
            .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
            .current_dir(&proj)
            .args(["hook", "prompt", "--agent", agent])
            .write_stdin(ev.clone().into_bytes())
            .output()
            .unwrap()
    };
    let note = "Посредник памяти не запустился (посредник завершился с кодом 1)";

    enabled_claude(&s);
    put_failed(&s, "посредник завершился с кодом 1");
    let o = hook("claude");
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_str(out(&o).trim())
        .unwrap_or_else(|e| panic!("вывод хука не JSON ({e}): {}", out(&o)));
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["systemMessage"], "только заметка: {v}");
    assert!(v["systemMessage"].as_str().unwrap().contains(note), "{v}");
    assert!(s.path("failed.handled.json").exists());

    // Codex: канал один — контекст модели; в контрольной группе — только журнал
    enabled_claude(&s);
    put_failed(&s, "посредник завершился с кодом 1");
    let o = hook("codex");
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).trim().is_empty(), "{}", out(&o));
    assert!(!s.path("failed.json").exists(), "возврат сделан");
    let log = std::fs::read_to_string(proj.join(".zeroaimemory").join("logs").join("hooks.log"))
        .unwrap_or_default();
    assert!(log.contains(note), "{log}");
    // до человека заметка не дошла — снова отложенная: её покажет команда в терминале
    // (повторная рецензия задачи 10)
    let t = std::fs::read_to_string(s.path("failed.handled.json")).unwrap();
    let h: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(h["noted"], false, "{h}");
}

/// Задача 11 (решение контроллера M9.1: остановка — `supervise::stop_running`): `zam proxy stop`
/// останавливает надзирателя и `serve` — оба процесса завершаются, посредник не отвечает,
/// `run.json` снят, код 0; агент включён — строка «агенты остаются включёнными — ближайший хук
/// поднимет посредник снова» (рецензия задачи 11, M1); повторная остановка — «не запущен», код 0.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_stop_stops_both() {
    let s = Sandbox::new("stop-both");
    enabled_claude(&s);
    let child = s.spawn_run(&[]);
    let sup = child.id();
    let g = s.guard(Some(child));
    let (pid, port) = s.wait_up(None, UP_WAIT);
    assert!(s.is_zam(sup) && s.is_zam(pid));
    let o = s.cmd().args(["proxy", "stop"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("Посредник памяти остановлен"),
        "{}",
        out(&o)
    );
    assert!(!err(&o).contains("не остановлен"), "{}", err(&o));
    assert!(
        out(&o).contains(
            "Агенты остаются включёнными — ближайший хук поднимет посредник снова; выключить: \
             zam proxy disable"
        ),
        "{}",
        out(&o)
    );
    wait_for(
        "надзиратель и serve завершились",
        UP_WAIT,
        || (!s.is_zam(sup) && !s.is_zam(pid)).then_some(()),
    );
    // надзиратель не успел поднять новый `serve`
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(g.alive(), Vec::<u32>::new(), "{}", s.log());
    assert!(!health(port, &s.key()), "посредник не отвечает");
    assert!(!s.path("run.json").exists(), "run.json снят");
    assert_eq!(s.log_count("run.json снят"), 1, "{}", s.log());
    let o = s.cmd().args(["proxy", "stop"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains("Посредник памяти не запущен"),
        "{}",
        out(&o)
    );
}

/// Задача 11 (решение контроллера M9.1: перезапуск — `POST /_zam/drain`, новый `serve` поднимает
/// надзиратель): `zam proxy restart` — код 0, строка «перезапущен: pid A → B», новый `serve`
/// отвечает, надзиратель тот же.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_restart_new_serve() {
    let s = Sandbox::new("restart-cmd");
    let child = s.spawn_run(&[]);
    let sup = child.id();
    let _g = s.guard(Some(child));
    let (old, _) = s.wait_up(None, UP_WAIT);
    let o = s.cmd().args(["proxy", "restart"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let (new, port) = s.wait_up(Some(old), UP_WAIT);
    assert_ne!(new, old);
    assert_eq!(port, s.port);
    assert!(
        out(&o).contains(&format!("Посредник памяти перезапущен: pid {old} → {new}")),
        "{}",
        out(&o)
    );
    assert!(s.is_zam(sup), "надзиратель тот же");
    assert_eq!(
        s.run_json().unwrap()["supervisor_pid"],
        sup,
        "{:?}",
        s.run_json()
    );
}

/// Решение контроллера M9.1: `serve` без надзирателя (`zam proxy serve` вручную) — `zam proxy
/// restart` его не трогает (drain только остановил бы посредник): код 2, подсказка `zam proxy
/// run`; `serve` жив и отвечает.
#[test]
fn proxy_restart_without_supervisor() {
    let s = Sandbox::new("restart-alone");
    let serve = s
        .std_cmd()
        .args(["proxy", "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _g = s.guard(Some(serve));
    let (pid, port) = s.wait_up(None, UP_WAIT);
    let o = s.cmd().args(["proxy", "restart"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("надзиратель посредника не запущен"),
        "{}",
        err(&o)
    );
    assert!(err(&o).contains("zam proxy run"), "{}", err(&o));
    assert!(s.is_zam(pid), "serve жив");
    assert!(health(port, &s.key()), "serve отвечает");
    assert_eq!(s.run_json().unwrap()["serve_pid"], pid);
}

/// Перенос (a) рецензии задачи 10 (решение контроллера M9.1): pid из `run.json` у процесса с
/// другим именем (переименованная копия `zam`, ждёт stdin) — точно не наш: свой процесс вышел.
/// `zam proxy stop` его не трогает, предупреждения нет, в журнале — по строке «не тронут»,
/// `run.json` снят, код 0.
#[test]
fn proxy_stop_forgets_foreign_pid() {
    let s = Sandbox::new("stop-foreign");
    let other = s
        .exe
        .with_file_name(format!("zamfx{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(&s.exe, &other).is_err() {
        std::fs::copy(&s.exe, &other).unwrap();
    }
    let stub = common::zam_std_at(&other)
        .env("HOME", &s.home)
        .env("USERPROFILE", &s.home)
        .env("ZAM_TEST_AUTOSTART_DIR", s.home.join("autostart-stub"))
        .current_dir(&s.home)
        .args(["hook", "prompt", "--agent", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = stub.id();
    // заглушка — дочерний процесс теста: страж завершит её и при панике
    let _g = s.guard(Some(stub));
    wait_for("заглушка видна", IO_WAIT, || {
        proc_of(pid).map(|_| ())
    });
    s.put(
        "run.json",
        &json!({
            "serve_pid": pid,
            "supervisor_pid": pid,
            "port": s.port,
            "version": "0.0.0",
            "started_at": "2026-12-08T10:00:00Z",
        })
        .to_string(),
    );
    let o = s.cmd().args(["proxy", "stop"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    assert!(!err(&o).contains("не остановлен"), "{}", err(&o));
    assert!(
        out(&o).contains("Посредник памяти не запущен"),
        "{}",
        out(&o)
    );
    assert!(proc_of(pid).is_some(), "заглушка жива");
    for what in ["надзиратель", "serve"] {
        assert_eq!(
            s.log_count(&format!(
                "{what} pid {pid} из run.json не тронут: это процесс zamfx"
            )),
            1,
            "{}",
            s.log()
        );
    }
    assert!(!s.path("run.json").exists(), "run.json снят");
}

/// Перенос (d) рецензии задачи 10 (решение контроллера M9.1): хук Codex в сессии, заведомо в
/// контрольной группе (маркер `holdout-…` в кэше проекта), отложенную заметку
/// (`failed.handled.json` с `noted: false`) не берёт — файл не переписан (время изменения
/// прежнее), заметка остаётся
/// отложенной, вывод пустой.
#[test]
fn hook_holdout_codex_keeps_deferred_note() {
    let s = Sandbox::new("holdout-deferred");
    let _g = s.guard(None);
    write_agents(&s.home, &json!({"v": 1, "agents": {}}));
    let proj = s.home.join("proj");
    let cache = proj.join(".zeroaimemory").join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let session = "sess-holdout-deferred";
    std::fs::write(cache.join(format!("holdout-{}", session_part(session))), "").unwrap();
    let handled = s.path("failed.handled.json");
    let body = json!({
        "reason": "посредник завершился с кодом 1",
        "at": "2026-12-08T10:00:00Z",
        "noted": false,
    })
    .to_string();
    std::fs::write(&handled, &body).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&handled)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let ev = json!({
        "session_id": session,
        "transcript_path": proj.join("t.jsonl"),
        "cwd": proj,
        "hook_event_name": "UserPromptSubmit",
        "prompt": "проверка посредника",
    })
    .to_string();
    let o = s
        .cmd()
        .env(common::PROXY_RUN_ON.0, common::PROXY_RUN_ON.1)
        .current_dir(&proj)
        .args(["hook", "prompt", "--agent", "codex"])
        .write_stdin(ev.into_bytes())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).trim().is_empty(), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(&handled).unwrap(), body);
    let mtime = std::fs::metadata(&handled).unwrap().modified().unwrap();
    let drift = mtime.duration_since(old).unwrap_or_else(|e| e.duration());
    assert!(
        drift < Duration::from_secs(2),
        "failed.handled.json переписан: {drift:?}"
    );
}
