//! Надзор за посредником памяти (M9.1 §9.1, §9.3–§9.5): надзиратель `zam proxy run`
//! ([`run_supervisor`]), запуск надзирателя хуками и включением ([`start_detached`],
//! [`bring_up`]), остановка ([`stop_running`], [`wind_down`]), аварийный возврат агентов на прямой
//! путь ([`handle_failed`]) и передача после `zam update` ([`after_update`]).
//!
//! - **Единственный надзиратель** — исключительная блокировка `run.lock` на всё время работы.
//!   Занята — «надзиратель уже работает», код 0. Надзиратель, запущенный хуком или автозапуском
//!   (`--background`), ждёт её до [`RUN_LOCK_WAIT`] **[решение исполнителя M9.1]**: хук держит
//!   блокировку, пока запускает процесс, — второй хук в это время надзирателя не запускает.
//! - **`serve` — дочерний процесс** `<exe> proxy serve --supervisor-pid <pid>` с окружением
//!   надзирателя без изменений (решение контроллера M9.1, i:01M982E7M6EP4A0DJ6ZCFW1X45): у
//!   автозапуска — окружение входа в систему, у запуска хуком — окружение агента. Путь `exe`
//!   берётся при запуске надзирателя ([`procs::own_exe`]): после `zam update` новый `serve`
//!   запускается уже из нового файла (§9.5). stdout `serve` читается построчно: `ready <порт>` —
//!   запущен, `drained` — приём закрыт; stderr — построчно в `proxy.log` (строка `serve: …`) и
//!   для причины неудачи.
//! - **Исходы `serve`:** нет `ready` за [`READY_WAIT`] (5 с) — неудача, процесс убивается;
//!   `drained` — сразу новый `serve`, прежний дообслуживает соединения и выходит сам (его не
//!   убивают, решение контроллера M9.1); код 0 — посредник остановлен, надзиратель выходит с
//!   кодом 0; код 4 (`serve.lock` занят) — осиротевший `serve` прежнего надзирателя: живой по
//!   `run.json` принимается под надзор ([`Supervisor::adopt`]: pid и `serve.lock` раз в
//!   [`TICK`], `/_zam/health`, после выхода — новый `serve`; `run.json` — с pid нового
//!   надзирателя), иначе — неудача (решение контроллера M9.1); прочий выход — неудача.
//! - **Проверка** `/_zam/health` раз в [`HEALTH_EVERY`] (10 с) с ключом установки, напрямую на
//!   `127.0.0.1`: 200 с `"zam":"proxy"` и 503 (все соединения заняты) — живой (решение
//!   контроллера M9.1); [`HEALTH_MISSES`] (3) промаха подряд — процесс убивается, неудача.
//! - **Неудачи:** перезапуск сразу, затем с паузами [`PAUSES`] (1, 2, 5, 10, 30 с); [`FAIL_LIMIT`]
//!   (5) неудач за [`FAIL_WINDOW`] (2 мин) — `failed.json {reason, at}`, автозапуск снимается,
//!   выход с кодом 1. `serve`, проработавший [`FAIL_WINDOW`], обнуляет счёт и паузы. Причина —
//!   понятная человеку строка без секретов: код 1 `serve` различается по тексту stderr
//!   ([`reason_of`]: порт занят, ключ, блокировка, настройки), сам текст в `failed.json` не
//!   попадает.
//! - **Аварийный возврат** ([`handle_failed`], §9.4): `failed.json` переименовывается в
//!   `failed.handled.json` (кто переименовал — тот и возвращает: два хука сразу не сообщат
//!   дважды **[решение исполнителя M9.1]**), агенты — на прямой путь (`agents::disable_locked`
//!   под `agents.lock`, решение контроллера M9.1), автозапуск снимается. Хук ждёт `agents.lock`
//!   не дольше [`HOOK_LOCK_WAIT`] (200 мс), команда — до 10 с; не взят — `failed.json` не
//!   тронут, возврат повторит следующий хук или команда (решение контроллера M9.1).
//! - **Включение** ([`bring_up`], решение контроллера M9.1): автозапуск ([`super::autostart`]) и
//!   надзиратель — отсоединённо ([`start_detached`]; служба systemd уже запущена `enable --now` —
//!   без второго **[решение исполнителя M9.1]**), до [`START_WAIT`] (2 с) ожидания
//!   `/_zam/health`; не поднялся — предупреждение, агенты остаются включёнными (поднимут хуки).
//!   Отсоединённый надзиратель на Windows выходит из job object агента
//!   (`CREATE_BREAKAWAY_FROM_JOB`; job не разрешает — запуск без флага, решение контроллера M9.1).
//! - **Остановка** ([`stop_running`], общая с `zam proxy stop`): надзиратель по pid из `run.json`
//!   завершается (иначе после `drained` он поднял бы новый `serve`), затем `serve` закрывает
//!   приём по `/_zam/drain` и выходит сам, дообслужив потоки. Завершается только процесс, чьё
//!   имя — имя этого `zam` ([`procs::probe`]): pid мог достаться другому процессу.
//! - **Тесты** (отладочная сборка и фича `test-hooks`): `ZAM_TEST_PROXY_FAST=1` делит паузы,
//!   срок проверки и окно неудач на 20 ([`FAST_DIV`]; срок `ready` — нет); `ZAM_TEST_PROXY_RUN=0`
//!   — хуки и включение надзирателя не запускают, а хуки и команды не делают аварийного возврата
//!   (`tests/common` ставит его всем тестам, кроме тестов надзора: тест без подмены домашнего
//!   каталога не тронет агентов владельца) **[решение исполнителя M9.1]**.
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::agents::{self, WARN};
use super::agents_file::read_agents;
use super::autostart::{self, Autostart};
use super::control::{self, KEY_HEADER, RunInfo, read_run, write_run};
use super::log::log;
use super::paths::{ProxyPaths, try_lock_file};
use crate::client::{CliError, EXIT_CONFIG, EXIT_CONFLICT};
use crate::cmd::hook::cache::{now_rfc3339, write_atomic};
use crate::cmd::hook::procs;

/// Срок строки `ready` нового `serve`.
pub const READY_WAIT: Duration = Duration::from_secs(5);
/// Проверка `/_zam/health`.
pub const HEALTH_EVERY: Duration = Duration::from_secs(10);
/// Промахов проверки подряд до перезапуска.
pub const HEALTH_MISSES: u32 = 3;
/// Паузы перед перезапуском после неудач подряд: сразу, затем 1, 2, 5, 10, 30 с.
pub const PAUSES: [Duration; 6] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// Неудач в окне [`FAIL_WINDOW`] до аварийного возврата.
pub const FAIL_LIMIT: usize = 5;
/// Окно неудач.
pub const FAIL_WINDOW: Duration = Duration::from_secs(120);
/// Ожидание `/_zam/health` после включения.
pub const START_WAIT: Duration = Duration::from_secs(2);
/// Ожидание `run.lock` надзирателем, запущенным хуком или автозапуском.
pub const RUN_LOCK_WAIT: Duration = Duration::from_secs(2);
/// Ожидание `agents.lock` аварийным возвратом в хуке (решение контроллера M9.1: хук быстрый).
pub const HOOK_LOCK_WAIT: Duration = Duration::from_millis(200);
/// Шаг надзора: строки stdout, выход процесса, `serve.lock` принятого `serve`.
pub const TICK: Duration = Duration::from_millis(100);
/// Срок одного запроса к `/_zam/*` (подключение, запись, чтение).
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
/// Делитель сроков `ZAM_TEST_PROXY_FAST=1`.
const FAST_DIV: u32 = 20;
/// Строк stderr `serve` для причины неудачи.
const STDERR_TAIL: usize = 20;
/// Предел строки stderr `serve` в журнале, символов.
const STDERR_LINE_MAX: usize = 300;
/// Предел читаемого `failed.json`, байт.
const FAILED_MAX: u64 = 64 * 1024;
/// Предел причины, символов.
const REASON_MAX: usize = 300;
/// Предел читаемого ответа `/_zam/*`, байт.
const REPLY_MAX: usize = 64 * 1024;

/// Текст заметки человеку после аварийного возврата (§9.4).
pub fn failed_note(reason: &str) -> String {
    format!(
        "Посредник памяти не запустился ({reason}); агенты переключены на прямой путь. Включить \
         снова: zam proxy enable"
    )
}

/// `failed.json`: причина и время (RFC 3339 UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub reason: String,
    pub at: String,
}

/// Тестовая подмена: `ZAM_TEST_PROXY_FAST=1` (отладочная сборка и фича `test-hooks`).
fn fast() -> u32 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var("ZAM_TEST_PROXY_FAST").as_deref() == Ok("1") {
        return FAST_DIV;
    }
    1
}

/// Срок `d` с тестовым делителем ([`fast`]).
fn scaled(d: Duration) -> Duration {
    d / fast()
}

/// Хуки и включение запускают надзирателя, хуки и команды делают аварийный возврат: в отладочной
/// сборке и с фичей `test-hooks` `ZAM_TEST_PROXY_RUN=0` запрещает (модуль).
pub fn run_allowed() -> bool {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var("ZAM_TEST_PROXY_RUN").as_deref() == Ok("0") {
        return false;
    }
    true
}

/// Хотя бы один агент включён в `agents.json` (сбой чтения — нет).
pub fn any_enabled(paths: &ProxyPaths) -> bool {
    read_agents(paths).is_ok_and(|f| f.agents.values().any(|a| a.enabled))
}

/// Процесс `pid` жив и это `zam` с тем же именем файла, что у этого процесса (pid мог достаться
/// другому процессу).
pub fn is_own_zam(pid: u32) -> bool {
    let Some(me) = procs::own_exe().ok().as_deref().and_then(procs::exe_name) else {
        return false;
    };
    procs::probe(pid).is_some_and(|p| p.name.as_deref() == Some(me.as_str()))
}

/// `run.json`, у которого `serve` жив ([`is_own_zam`]).
pub fn live_run(paths: &ProxyPaths) -> Option<RunInfo> {
    read_run(paths).filter(|r| is_own_zam(r.serve_pid))
}

/// Блокировка `path` с ожиданием до `wait` (`ZERO` — без ожидания).
fn lock_within(path: &Path, wait: Duration) -> std::io::Result<Option<File>> {
    let until = Instant::now() + wait;
    loop {
        match try_lock_file(path)? {
            Some(f) => return Ok(Some(f)),
            None if Instant::now() < until => std::thread::sleep(TICK),
            None => return Ok(None),
        }
    }
}

/// Строка человеку в интерактивном запуске (не `--background`).
fn say(background: bool, line: &str) {
    if !background {
        println!("{line}");
    }
}

/// `zam proxy run` (см. модуль): надзиратель до остановки `serve` (код 0) или аварийного возврата
/// (код 1).
pub fn run_supervisor(home: &Path, background: bool) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let wait = if background {
        RUN_LOCK_WAIT
    } else {
        Duration::ZERO
    };
    let lock = lock_within(&paths.run_lock(), wait)
        .map_err(|e| CliError::config(format!("блокировка {}: {e}", paths.run_lock().display())))?;
    let Some(_lock) = lock else {
        say(background, "надзиратель посредника памяти уже работает");
        return Ok(());
    };
    if let Some(f) = read_failed(&paths) {
        log(
            &paths,
            &format!(
                "надзиратель не запущен: посредник выключен аварийно ({})",
                f.reason
            ),
        );
        return Err(CliError::config(format!(
            "посредник памяти выключен аварийно ({}): агенты возвращаются на прямой путь; \
             включить снова: zam proxy enable",
            f.reason
        )));
    }
    if background && !any_enabled(&paths) {
        log(&paths, "надзиратель не запущен: включённых агентов нет");
        return Ok(());
    }
    let exe = procs::own_exe()
        .map_err(|e| CliError::config(format!("путь к этому zam неизвестен: {e}")))?;
    let me = std::process::id();
    log(&paths, &format!("надзиратель запущен: pid {me}"));
    let mut s = Supervisor {
        paths,
        home: home.to_path_buf(),
        exe,
        me,
        background,
        fails: VecDeque::new(),
        streak: 0,
        retired: Vec::new(),
    };
    let out = s.run();
    log(
        &s.paths,
        &match &out {
            Ok(()) => "надзиратель остановлен".to_string(),
            Err(e) => format!("надзиратель остановлен: {}", e.msg),
        },
    );
    out
}

/// Исход одного запуска `serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Exit {
    /// Код 0: посредник остановлен — надзиратель выходит.
    Stopped,
    /// `drained` (или принятый `serve` отпустил `serve.lock`): сразу новый `serve`.
    Drained,
    /// Код 4: `serve.lock` занят.
    Busy,
    /// Неудача с причиной для человека.
    Failed(String),
}

/// Запущенный `serve`.
struct Serve {
    child: Child,
    /// Строки stdout.
    lines: Receiver<String>,
    /// Последние строки stderr и поток их чтения.
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
    started: Instant,
    port: u16,
}

/// Состояние надзирателя.
struct Supervisor {
    paths: ProxyPaths,
    home: PathBuf,
    exe: PathBuf,
    me: u32,
    background: bool,
    /// Время неудач в окне [`FAIL_WINDOW`].
    fails: VecDeque<Instant>,
    /// Неудач подряд (номер паузы).
    streak: usize,
    /// Прежние `serve` после `drained`: дообслуживают соединения, их только подбирают.
    retired: Vec<Child>,
}

impl Supervisor {
    /// Цикл запусков (см. модуль).
    fn run(&mut self) -> Result<(), CliError> {
        loop {
            let exit = match self.start() {
                Ok(serve) => self.watch(serve),
                Err(exit) => exit,
            };
            let exit = if exit == Exit::Busy {
                self.adopt()
            } else {
                exit
            };
            match exit {
                Exit::Stopped => return Ok(()),
                Exit::Drained | Exit::Busy => {}
                Exit::Failed(reason) => {
                    log(&self.paths, &format!("посредник: неудача — {reason}"));
                    say(self.background, &format!("посредник памяти: {reason}"));
                    if let Some(e) = self.note_failure(&reason) {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Неудача `reason`: счёт в окне; предел — `failed.json`, автозапуск снят, ошибка с кодом 1;
    /// иначе — пауза по ряду [`PAUSES`].
    fn note_failure(&mut self, reason: &str) -> Option<CliError> {
        let now = Instant::now();
        let window = scaled(FAIL_WINDOW);
        while self
            .fails
            .front()
            .is_some_and(|t| now.duration_since(*t) > window)
        {
            self.fails.pop_front();
        }
        self.fails.push_back(now);
        self.streak += 1;
        if self.fails.len() >= FAIL_LIMIT {
            let f = Failed {
                reason: clean_reason(reason),
                at: now_rfc3339(),
            };
            let written = serde_json::to_vec_pretty(&f)
                .map_err(std::io::Error::other)
                .and_then(|b| write_atomic(&self.paths.failed(), &b));
            if let Err(e) = written {
                log(&self.paths, &format!("failed.json не записан: {e}"));
            }
            if let Err(e) = autostart::uninstall() {
                log(&self.paths, &format!("автозапуск не снят: {}", e.msg));
            }
            return Some(CliError::config(format!(
                "посредник памяти не поднимается ({}): {FAIL_LIMIT} неудач за 2 мин — агенты \
                 будут переключены на прямой путь (failed.json)",
                f.reason
            )));
        }
        let pause = PAUSES[(self.streak - 1).min(PAUSES.len() - 1)];
        self.sleep(scaled(pause));
        None
    }

    /// Пауза с подбором прежних `serve`.
    fn sleep(&mut self, d: Duration) {
        let until = Instant::now() + d;
        while Instant::now() < until {
            self.reap();
            std::thread::sleep(TICK.min(until.saturating_duration_since(Instant::now())));
        }
    }

    /// Подобрать вышедшие прежние `serve`.
    fn reap(&mut self) {
        self.retired
            .retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }

    /// Ключ установки (его создаёт `serve`); нет — `None`.
    fn key(&self) -> Option<String> {
        control::read_key(&self.paths).ok().flatten()
    }

    /// Запустить `serve` и дождаться `ready`; иначе — исход.
    fn start(&mut self) -> Result<Serve, Exit> {
        if let Err(e) = crate::locate::home_proxy_port(&self.home) {
            log(&self.paths, &format!("настройки посредника: {e}"));
            return Err(Exit::Failed(
                "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string(),
            ));
        }
        let mut c = Command::new(&self.exe);
        c.args(["proxy", "serve", "--supervisor-pid"])
            .arg(self.me.to_string())
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| {
            log(
                &self.paths,
                &format!("serve не запускается ({}): {e}", self.exe.display()),
            );
            Exit::Failed(format!("zam не запускается ({})", self.exe.display()))
        })?;
        let (tx, lines) = channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines() {
                    let Ok(l) = l else { break };
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
        }
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_reader = child.stderr.take().map(|err| {
            let (tail, paths) = (Arc::clone(&stderr), self.paths.clone());
            std::thread::spawn(move || read_stderr(err, &tail, &paths))
        });
        let mut s = Serve {
            child,
            lines,
            stderr,
            stderr_reader,
            started: Instant::now(),
            port: 0,
        };
        let until = Instant::now() + READY_WAIT;
        loop {
            match s.lines.recv_timeout(TICK) {
                Ok(l) => {
                    if let Some(port) = l.strip_prefix("ready ").and_then(|p| p.trim().parse().ok())
                    {
                        s.port = port;
                        s.started = Instant::now();
                        log(
                            &self.paths,
                            &format!("serve запущен: pid {}, порт {port}", s.child.id()),
                        );
                        say(
                            self.background,
                            &format!(
                                "посредник памяти работает: 127.0.0.1:{port} (pid {})",
                                s.child.id()
                            ),
                        );
                        return Ok(s);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return Err(exit_of(&mut s, st, &self.home));
            }
            if Instant::now() >= until {
                let _ = s.child.kill();
                let _ = s.child.wait();
                return Err(Exit::Failed(
                    "посредник не ответил «ready» за 5 с".to_string(),
                ));
            }
        }
    }

    /// Надзор за запущенным `serve` до его исхода.
    fn watch(&mut self, mut s: Serve) -> Exit {
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.reap();
            match s.lines.recv_timeout(TICK) {
                Ok(l) if l.trim() == "drained" => {
                    log(
                        &self.paths,
                        &format!(
                            "serve pid {} закрыл приём (drained): новый serve, прежний \
                             дообслуживает соединения",
                            s.child.id()
                        ),
                    );
                    self.retired.push(s.child);
                    self.streak = 0;
                    return Exit::Drained;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return exit_of(&mut s, st, &self.home);
            }
            // проработал окно — счёт неудач и паузы с начала
            if s.started.elapsed() >= scaled(FAIL_WINDOW)
                && (self.streak > 0 || !self.fails.is_empty())
            {
                self.streak = 0;
                self.fails.clear();
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                if self.healthy(s.port) {
                    misses = 0;
                } else {
                    misses += 1;
                    log(
                        &self.paths,
                        &format!(
                            "serve pid {}: /_zam/health не ответил ({misses})",
                            s.child.id()
                        ),
                    );
                }
                if misses >= HEALTH_MISSES {
                    let _ = s.child.kill();
                    let _ = s.child.wait();
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }

    /// Проверка `/_zam/health` на порту `port`; ключа нет — не живой.
    fn healthy(&self, port: u16) -> bool {
        self.key().is_some_and(|k| health(port, &k))
    }

    /// Код 4: `serve.lock` занят. Живой `serve` из `run.json` принимается под надзор до выхода
    /// или закрытия приёма (`serve.lock` свободен); нет живого — неудача (см. модуль).
    fn adopt(&mut self) -> Exit {
        let Some(mut run) = live_run(&self.paths) else {
            return Exit::Failed("serve.lock занят процессом, которого нет в run.json".to_string());
        };
        let pid = run.serve_pid;
        log(
            &self.paths,
            &format!(
                "serve pid {pid} уже работает (порт {}): под надзором",
                run.port
            ),
        );
        run.supervisor_pid = Some(self.me);
        if let Err(e) = write_run(&self.paths, &run) {
            log(&self.paths, &format!("run.json не записан: {e}"));
        }
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.sleep(TICK);
            // приём закрыт (drain) или процесс вышел — `serve.lock` свободен
            match try_lock_file(&self.paths.serve_lock()) {
                Ok(Some(lock)) => {
                    drop(lock);
                    log(&self.paths, &format!("serve pid {pid} отпустил serve.lock"));
                    return Exit::Drained;
                }
                Ok(None) => {}
                Err(e) => {
                    return Exit::Failed(format!(
                        "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается ({})",
                        e.kind()
                    ));
                }
            }
            if !is_own_zam(pid) {
                return Exit::Drained;
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                misses = if self.healthy(run.port) {
                    0
                } else {
                    misses + 1
                };
                if misses >= HEALTH_MISSES {
                    if let Err(e) = procs::terminate(pid) {
                        log(&self.paths, &format!("serve pid {pid} не завершён: {e}"));
                    }
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }
}

/// Строки stderr `serve`: в журнал (`serve: …`, обрезаны) и в хвост для причины неудачи.
fn read_stderr(err: impl Read, tail: &Mutex<VecDeque<String>>, paths: &ProxyPaths) {
    for l in BufReader::new(err).lines() {
        let Ok(l) = l else { break };
        let l: String = l.chars().take(STDERR_LINE_MAX).collect();
        if l.trim().is_empty() {
            continue;
        }
        log(paths, &format!("serve: {l}"));
        let mut t = tail.lock().unwrap_or_else(PoisonError::into_inner);
        if t.len() >= STDERR_TAIL {
            t.pop_front();
        }
        t.push_back(l);
    }
}

/// Исход вышедшего `serve` по коду и stderr.
fn exit_of(s: &mut Serve, st: ExitStatus, home: &Path) -> Exit {
    if let Some(h) = s.stderr_reader.take() {
        let _ = h.join();
    }
    match st.code() {
        Some(0) => Exit::Stopped,
        Some(c) if c == i32::from(EXIT_CONFLICT) => Exit::Busy,
        code => {
            let text = s
                .stderr
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let port = crate::locate::home_proxy_port(home).ok();
            Exit::Failed(reason_of(code, &text, port))
        }
    }
}

/// Причина неудачи `serve` для человека (решение контроллера M9.1): код 1 различается по тексту
/// stderr `text`, сам текст в причину не попадает (без секретов); `port` — `[proxy] port`.
pub fn reason_of(code: Option<i32>, text: &str, port: Option<u16>) -> String {
    let port = port.map_or_else(|| "посредника".to_string(), |p| format!("127.0.0.1:{p}"));
    if code == Some(i32::from(EXIT_CONFIG)) {
        if text.contains("не занял порт") {
            return format!(
                "порт {port} занят другой программой — смените [proxy] port в \
                 ~/.zeroaimemory/config.toml"
            );
        }
        if text.contains("ключ установки посредника") || text.contains("proxy/key")
        {
            return "ключ посредника ~/.zeroaimemory/proxy/key не читается".to_string();
        }
        if text.contains("блокировка") {
            return "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается".to_string();
        }
        if text.contains("[proxy] port") || text.contains("config.toml") {
            return "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string();
        }
        if text.contains("поток приёма") {
            return "поток приёма посредника упал".to_string();
        }
    }
    match code {
        Some(c) => format!("посредник завершился с кодом {c}"),
        None => "посредник завершился аварийно".to_string(),
    }
}

/// Причина для `failed.json`: без управляющих символов, не длиннее [`REASON_MAX`] символов.
fn clean_reason(r: &str) -> String {
    let r: String = r
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_MAX)
        .collect();
    if r.trim().is_empty() {
        "причина не записана".to_string()
    } else {
        r.trim().to_string()
    }
}

/// `failed.json`; нет файла — `None`; не разбирается — причина «не записана».
pub fn read_failed(paths: &ProxyPaths) -> Option<Failed> {
    let path = paths.failed();
    if !path.exists() {
        return None;
    }
    let text = zam_core::fsx::read_small_text(&path, FAILED_MAX).unwrap_or_default();
    Some(
        serde_json::from_str::<Failed>(&text).unwrap_or_else(|_| Failed {
            reason: String::new(),
            at: String::new(),
        }),
    )
}

/// Аварийный возврат (§9.4, решение контроллера M9.1): есть `failed.json` — под `agents.lock` он
/// переименовывается в `failed.handled.json`, агенты возвращаются на прямой путь
/// (`agents::disable_locked` с причиной), затем снимается автозапуск; итог — причина. Файла нет
/// или его уже переименовал другой процесс — `None`. `agents.lock` не взят за `wait` (хук —
/// [`HOOK_LOCK_WAIT`], команда — `agents::files::LOCK_WAIT`) — `None`, `failed.json` не тронут:
/// возврат повторит следующий хук или команда (решение контроллера M9.1). Сбои — в журнал
/// посредника.
pub fn handle_failed(home: &Path, wait: Duration) -> Option<String> {
    let paths = ProxyPaths::new(home);
    let f = read_failed(&paths)?;
    let lock = match agents::files::lock_within(&paths, wait) {
        Ok(Some(l)) => l,
        Ok(None) => {
            log(
                &paths,
                &format!(
                    "аварийный возврат отложен: {} занят дольше {} мс",
                    paths.agents_lock().display(),
                    wait.as_millis()
                ),
            );
            return None;
        }
        Err(e) => {
            log(
                &paths,
                &format!(
                    "аварийный возврат отложен: {}: {e}",
                    paths.agents_lock().display()
                ),
            );
            return None;
        }
    };
    // кто переименовал — тот и возвращает (два хука сразу не сообщат дважды)
    if let Err(e) = zam_core::fsx::rename_over(&paths.failed(), &paths.failed_handled()) {
        if e.kind() != std::io::ErrorKind::NotFound {
            log(&paths, &format!("failed.json не переименован: {e}"));
        }
        return None;
    }
    let reason = clean_reason(&f.reason);
    let done = agents::disable_locked(home, &agents::ALL, Some(&reason));
    drop(lock);
    match done {
        Ok(_) => log(
            &paths,
            &format!("аварийный возврат: агенты на прямом пути ({reason})"),
        ),
        Err(e) => log(
            &paths,
            &format!(
                "аварийный возврат ({reason}): не все агенты возвращены — {}",
                e.msg.replace('\n', "; ")
            ),
        ),
    }
    if let Err(e) = autostart::uninstall() {
        log(&paths, &format!("автозапуск не снят: {}", e.msg));
    }
    Some(reason)
}

/// Запустить надзирателя отсоединённо, если его нет (§9.3): `run.lock` свободен — держится, пока
/// запускается процесс, и отпускается; `Ok(true)` — запущен. Запрещено подменой
/// ([`run_allowed`]) — `Ok(false)`.
pub fn start_detached(home: &Path) -> std::io::Result<bool> {
    if !run_allowed() {
        return Ok(false);
    }
    let paths = ProxyPaths::new(home);
    let Some(lock) = try_lock_file(&paths.run_lock())? else {
        return Ok(false);
    };
    let exe = procs::own_exe()?;
    spawn_supervisor(&exe, home)?;
    drop(lock);
    Ok(true)
}

/// `<exe> proxy run --background` отсоединённо ([`procs::spawn_detached_with`]). Windows: сначала
/// с выходом из job object агента ([`procs::CREATE_BREAKAWAY_FROM_JOB`]) — иначе надзиратель,
/// поднятый хуком, погиб бы вместе с агентом, если тот закрывает свой job; job, не разрешающий
/// выход, отвечает отказом «доступ запрещён» — повтор без флага (решение контроллера M9.1). Unix
/// — флаг не используется.
fn spawn_supervisor(exe: &Path, home: &Path) -> std::io::Result<()> {
    let args = ["proxy", "run", "--background"].map(std::ffi::OsStr::new);
    match procs::spawn_detached_with(exe, &args, home, &[], procs::CREATE_BREAKAWAY_FROM_JOB) {
        // ERROR_ACCESS_DENIED: job без JOB_OBJECT_LIMIT_BREAKAWAY_OK
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(5) => {
            procs::spawn_detached(exe, &args, home, &[])
        }
        other => other,
    }
}

/// Ждать ответа `/_zam/health` живого `serve` из `run.json` до `wait`: порт или `None`.
pub fn wait_health(home: &Path, wait: Duration) -> Option<u16> {
    let paths = ProxyPaths::new(home);
    let until = Instant::now() + wait;
    loop {
        if let (Some(run), Ok(Some(key))) = (read_run(&paths), control::read_key(&paths))
            && health(run.port, &key)
        {
            return Some(run.port);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(TICK);
    }
}

/// После включения агентов (решение контроллера M9.1): автозапуск, надзиратель и ожидание
/// `/_zam/health` до [`START_WAIT`]; строки отчёта (предупреждения — с [`WARN`]).
pub fn bring_up(home: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let auto = match procs::own_exe() {
        Ok(exe) => match autostart::install(&exe) {
            Ok(a) => {
                lines.push(a.line());
                a
            }
            Err(e) => {
                lines.push(format!("{WARN}{}", e.msg));
                Autostart::None
            }
        },
        Err(e) => {
            lines.push(format!(
                "{WARN}автозапуск посредника не поставлен: путь zam: {e}"
            ));
            Autostart::None
        }
    };
    if !run_allowed() {
        return lines;
    }
    // служба systemd уже запустила надзирателя (`enable --now`)
    if !autostart::starts_now(auto)
        && let Err(e) = start_detached(home)
    {
        lines.push(format!("{WARN}надзиратель посредника не запущен: {e}"));
    }
    match wait_health(home, START_WAIT) {
        Some(port) => lines.push(format!("Посредник памяти работает: 127.0.0.1:{port}")),
        None => lines.push(format!(
            "{WARN}посредник памяти не ответил за 2 с — его поднимут хуки агентов; журнал: \
             ~/.zeroaimemory/logs/proxy.log"
        )),
    }
    lines
}

/// После выключения агентов (решение контроллера M9.1): включённых не осталось — автозапуск
/// снимается, надзиратель и `serve` останавливаются ([`stop_running`]); строки отчёта.
pub fn wind_down(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    if any_enabled(&paths) {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if let Err(e) = autostart::uninstall() {
        lines.push(format!("{WARN}{}", e.msg));
    }
    lines.extend(stop_running(home));
    lines
}

/// Остановить надзирателя и `serve` по `run.json` (см. модуль; общая с `zam proxy stop`): строки
/// отчёта; ничего не работает — пусто.
pub fn stop_running(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    let Some(run) = read_run(&paths) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    // надзиратель — первым: иначе после `drained` он поднял бы новый `serve`
    if let Some(pid) = run
        .supervisor_pid
        .filter(|p| *p != std::process::id() && is_own_zam(*p))
    {
        match procs::terminate(pid) {
            Ok(()) => log(&paths, &format!("надзиратель pid {pid} остановлен")),
            Err(e) => lines.push(format!(
                "{WARN}надзиратель посредника (pid {pid}) не остановлен: {e}"
            )),
        }
    }
    if !is_own_zam(run.serve_pid) {
        return lines;
    }
    match control::read_key(&paths) {
        Ok(Some(key)) => match control_request(run.port, &key, "POST", "/_zam/drain") {
            Ok((202, _)) => {
                log(
                    &paths,
                    &format!("serve pid {}: остановка (drain)", run.serve_pid),
                );
                lines.push(
                    "Посредник памяти остановлен: идущие ответы агентам дообслуживаются"
                        .to_string(),
                );
            }
            Ok((status, _)) => lines.push(format!(
                "{WARN}посредник памяти не остановлен: /_zam/drain ответил {status}"
            )),
            Err(e) => lines.push(format!("{WARN}посредник памяти не остановлен: {e}")),
        },
        _ => lines.push(format!(
            "{WARN}посредник памяти не остановлен: ключ ~/.zeroaimemory/proxy/key не читается"
        )),
    }
    lines
}

/// После замены файла `zam update` (§9.5): работающий `serve` закрывает приём (`/_zam/drain`),
/// надзиратель запускает новый `serve` из нового файла. Сбои — только в журнал посредника.
pub fn after_update(home: &Path) {
    let paths = ProxyPaths::new(home);
    let Some(run) = live_run(&paths) else {
        return;
    };
    let res = match control::read_key(&paths) {
        Ok(Some(key)) => control_request(run.port, &key, "POST", "/_zam/drain")
            .map(|(status, _)| status)
            .map_err(|e| e.to_string()),
        Ok(None) => Err("ключа нет".to_string()),
        Err(e) => Err(e.to_string()),
    };
    log(
        &paths,
        &match res {
            Ok(202) => format!("zam обновлён: serve pid {} закрывает приём", run.serve_pid),
            Ok(s) => format!("zam обновлён: /_zam/drain ответил {s}"),
            Err(e) => format!("zam обновлён: /_zam/drain не отправлен ({e})"),
        },
    );
}

/// `/_zam/health` на `127.0.0.1:port` с ключом `key` (см. модуль): 200 с `"zam":"proxy"` или 503
/// — живой.
pub fn health(port: u16, key: &str) -> bool {
    match control_request(port, key, "GET", "/_zam/health") {
        Ok((200, body)) => {
            serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|v| v["zam"] == "proxy")
        }
        Ok((503, _)) => true,
        _ => false,
    }
}

/// Запрос `method path` к управляющим путям посредника на `127.0.0.1:port` с ключом `key`, без
/// прокси, каждый шаг — не дольше [`CONTROL_TIMEOUT`]: статус и тело (до [`REPLY_MAX`] байт).
pub fn control_request(
    port: u16,
    key: &str,
    method: &str,
    path: &str,
) -> std::io::Result<(u16, Vec<u8>)> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, CONTROL_TIMEOUT)?;
    s.set_read_timeout(Some(CONTROL_TIMEOUT))?;
    s.set_write_timeout(Some(CONTROL_TIMEOUT))?;
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{KEY_HEADER}: {key}\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    s.flush()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, len) = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            break (i + 4, len.min(REPLY_MAX));
        }
        if buf.len() > REPLY_MAX {
            return Err(std::io::Error::other("заголовки ответа больше 64 КиБ"));
        }
    };
    let status = String::from_utf8_lossy(&buf[..head_end])
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("ответ не HTTP"))?;
    while buf.len() < head_end + len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = buf.len().min(head_end + len);
    Ok((status, buf[head_end..end].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Решение контроллера M9.1: причина неудачи — по тексту stderr `serve`, сам текст (с путями
    /// и значениями) в причину не попадает.
    #[test]
    fn reason_from_stderr_without_text() {
        let busy = "посредник памяти не занял порт 127.0.0.1:7811 (os error 10048): порт занят \
                    другой программой или закрыт системой";
        let r = reason_of(Some(1), busy, Some(7811));
        assert!(r.contains("порт 127.0.0.1:7811 занят"), "{r}");
        assert!(!r.contains("10048"), "{r}");
        let secret = ["to", "k-", "s3cr3t"].concat();
        let r = reason_of(Some(1), &format!("что-то иное: {secret}"), Some(7811));
        assert_eq!(r, "посредник завершился с кодом 1");
        assert!(reason_of(Some(1), "ключ установки посредника: x", None).contains("proxy/key"));
        assert_eq!(reason_of(None, "", None), "посредник завершился аварийно");
        assert_eq!(
            reason_of(Some(101), busy, None),
            "посредник завершился с кодом 101"
        );
    }

    /// Причина в `failed.json` — без управляющих символов и не длиннее 300 символов.
    #[test]
    fn reason_cleaned() {
        assert_eq!(clean_reason("a\nb\tc"), "a b c");
        assert_eq!(clean_reason("  "), "причина не записана");
        assert_eq!(clean_reason(&"я".repeat(500)).chars().count(), REASON_MAX);
    }
}
