//! Пробы дочерних процессов со сроком (M8.10 §11, M8; D44): одна проба `--version` для
//! помощника обновления сервера (`zam-server --version`) и `zam update` (`zam --version`), её
//! основа [`output_until`] — и для прочих коротких проб (версия Kimi Code, задача 9 M8.10).
//!
//! - [`output_until`] — процесс с выводом stdout в память (первые `out_max` байт), опрос выхода
//!   раз в 20 мс. Срок вышел, поднят флаг остановки или ожидание выхода не удалось (`try_wait`
//!   вернул ошибку — D44) — процесс убивается (`kill` и `wait` до возврата), а не остаётся жить.
//! - [`version_command`] — команда `exe --version` без тестовой подмены версии вызывающего;
//!   [`version_until`] — её первая строка вывода.
//! - Разбор вывода — у вызывающих: сервер снимает имя программы, `zam update` требует `zam`,
//!   версия Kimi — первое `X.Y.Z` во всём выводе ([`output_until`] отдаёт его целиком, F14
//!   предполётной проверки M8.10).

use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::version::TEST_VERSION_ENV;

/// Предел читаемого вывода пробы `--version`, байт (строка версии — десятки байт).
pub const PROBE_OUT_MAX: u64 = 4096;

/// Период опроса выхода процесса и флага остановки.
const POLL: Duration = Duration::from_millis(20);

/// Почему проба не дала вывода. Текст — продолжение имени пробы для человека: «… не
/// запускается: …», «… не ответил за N с», «… прервано сигналом», «… завершился с …».
#[derive(Debug)]
pub enum ProbeError {
    /// Процесс не запустился.
    Spawn(std::io::Error),
    /// Ожидание выхода не удалось (`try_wait`); процесс убит. Текст «сбой ожидания выхода: …»
    /// **[решение исполнителя M8.10]** (спецификация его не задаёт).
    Wait(std::io::Error),
    /// Срок вышел — сколько прошло от запуска; процесс убит.
    Timeout(Duration),
    /// Поднят флаг остановки (сигнал помощника); процесс убит.
    Stopped,
    /// Процесс завершился неуспешно ([`version_until`]).
    Exit(ExitStatus),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeError::Spawn(e) => write!(f, "не запускается: {e}"),
            ProbeError::Wait(e) => write!(f, "сбой ожидания выхода: {e}"),
            ProbeError::Timeout(d) => {
                write!(f, "не ответил за {} с", (d.as_millis() + 500) / 1000)
            }
            ProbeError::Stopped => f.write_str("прервано сигналом"),
            ProbeError::Exit(st) => write!(f, "завершился с {st}"),
        }
    }
}

impl std::error::Error for ProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProbeError::Spawn(e) | ProbeError::Wait(e) => Some(e),
            _ => None,
        }
    }
}

/// Запускает `cmd` (stdout — в канал, прочее — как задал вызывающий) и ждёт выхода до `until`;
/// `stop` — флаг прерывания, опрашивается в цикле ожидания. Итог — код выхода и stdout: первые
/// `out_max` байт (не UTF-8 — с заменой символов), остаток читается и отбрасывается — процесс не
/// упирается в полный канал и не получает обрыв канала из-за предела **[решение исполнителя
/// M8.10]**. Срок, флаг или ошибка `try_wait` — процесс убивается (`kill` и `wait`), вывод не
/// возвращается. После выхода вывод ждётся до конца канала, но не дольше `until` и флага: внук,
/// унаследовавший канал, держал бы его открытым (D44: ожидание без срока) **[решение исполнителя
/// M8.10]**.
pub fn output_until(
    mut cmd: Command,
    until: Instant,
    stop: &dyn Fn() -> bool,
    out_max: u64,
) -> Result<(ExitStatus, String), ProbeError> {
    let child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(ProbeError::Spawn)?;
    wait_output(child, until, stop, out_max)
}

/// [`output_until`] для уже запущенного `child` (stdout — канал).
fn wait_output(
    mut child: Child,
    until: Instant,
    stop: &dyn Fn() -> bool,
    out_max: u64,
) -> Result<(ExitStatus, String), ProbeError> {
    let t0 = Instant::now();
    let buf = Arc::new(Mutex::new(Vec::new()));
    // канал закрывается с концом потока чтения: `recv_timeout` — `Disconnected`
    let (done, finished) = mpsc::channel::<()>();
    if let Some(mut out) = child.stdout.take() {
        let buf = Arc::clone(&buf);
        std::thread::spawn(move || {
            let _done = done;
            let mut chunk = [0u8; 4096];
            loop {
                match out.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut b = lock(&buf);
                        let room = out_max.saturating_sub(b.len() as u64).min(n as u64);
                        b.extend_from_slice(&chunk[..room as usize]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
    } else {
        drop(done);
    }
    let status = loop {
        let halt = match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if stop() => ProbeError::Stopped,
            Ok(None) if Instant::now() >= until => ProbeError::Timeout(t0.elapsed()),
            Ok(None) => {
                std::thread::sleep(POLL);
                continue;
            }
            Err(e) => ProbeError::Wait(e),
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(halt);
    };
    while let Err(RecvTimeoutError::Timeout) = finished.recv_timeout(POLL) {
        if stop() || Instant::now() >= until {
            break;
        }
    }
    let bytes = std::mem::take(&mut *lock(&buf));
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Буфер вывода; поток чтения не паникует под замком, но и отравленный замок — не повод терять
/// вывод.
fn lock(m: &Mutex<Vec<u8>>) -> MutexGuard<'_, Vec<u8>> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Команда `exe --version`: без тестовой подмены версии вызывающего (`env_remove`
/// [`TEST_VERSION_ENV`]), затем переменные `envs`; stdin и stderr — null, рабочий каталог —
/// каталог `exe` (путь — абсолютный); Windows — без окна консоли (`CREATE_NO_WINDOW`: фоновый
/// запуск хука консоли не имеет). Для [`output_until`] — так её берут пробы с разбором всего
/// вывода **[решение исполнителя M8.10]**.
pub fn version_command(exe: &Path, envs: &[(&str, &OsStr)]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .env_remove(TEST_VERSION_ENV)
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    // пустой каталог (имя без пути) — не рабочий каталог **[решение исполнителя M8.10]**
    if let Some(d) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
        cmd.current_dir(d);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Первая строка вывода `exe --version` ([`version_command`]) без пробелов по краям; срок —
/// `until`, флаг прерывания — `stop`, вывод — до [`PROBE_OUT_MAX`] байт ([`output_until`]).
/// Неуспешный выход — [`ProbeError::Exit`].
pub fn version_until(
    exe: &Path,
    envs: &[(&str, &OsStr)],
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<String, ProbeError> {
    let (status, text) = output_until(version_command(exe, envs), until, stop, PROBE_OUT_MAX)?;
    if !status.success() {
        return Err(ProbeError::Exit(status));
    }
    Ok(text.lines().next().unwrap_or("").trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    /// Процесс зависшей пробы (`ping -n 30` на Windows, `sleep 30` на Unix) — как `hung()` проб
    /// помощника обновления сервера.
    fn hung() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        }
    }

    /// Запуск `c` с выводом в канал; `pid` — номер процесса.
    fn spawn_piped(mut c: Command, pid: &mut u32) -> std::process::Child {
        let child = c.stdout(Stdio::piped()).spawn().unwrap();
        *pid = child.id();
        child
    }

    /// Процесс с номером `pid` ещё жив: Windows — строка `tasklist`, Unix — `kill -0`.
    fn alive(pid: u32) -> bool {
        if cfg!(windows) {
            let out = Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .expect("tasklist");
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
        } else {
            Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
    }

    /// Команда, печатающая две строки: `first` и `second 1.2.3`.
    fn two_lines() -> Command {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo first& echo second 1.2.3"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo first; echo second 1.2.3"]);
            c
        };
        c.stdin(Stdio::null());
        c
    }

    /// D44 (M8.10 §11): зависший процесс по сроку и по флагу остановки убивается (`kill` и `wait`
    /// — до возврата), после ошибки его нет; ошибка называет причину и фактический срок. Сроки —
    /// доли секунды вместо 2 мин.
    #[test]
    fn output_until_kills_on_deadline_stop() {
        let t0 = Instant::now();
        let mut pid = 0;
        let e = wait_output(
            spawn_piped(hung(), &mut pid),
            Instant::now() + Duration::from_millis(400),
            &|| false,
            PROBE_OUT_MAX,
        )
        .unwrap_err();
        assert!(matches!(e, ProbeError::Timeout(_)), "{e:?}");
        assert!(e.to_string().starts_with("не ответил за "), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        assert!(!alive(pid), "процесс {pid} пережил срок пробы");

        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            f2.store(true, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let e = wait_output(
            spawn_piped(hung(), &mut pid),
            Instant::now() + Duration::from_secs(60),
            &|| flag.load(Ordering::SeqCst),
            PROBE_OUT_MAX,
        )
        .unwrap_err();
        assert!(matches!(e, ProbeError::Stopped), "{e:?}");
        assert_eq!(e.to_string(), "прервано сигналом");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        assert!(!alive(pid), "процесс {pid} пережил остановку пробы");

        // та же проба целиком, через `output_until`
        let t0 = Instant::now();
        let e = output_until(
            hung(),
            Instant::now() + Duration::from_millis(300),
            &|| false,
            PROBE_OUT_MAX,
        )
        .unwrap_err();
        assert!(matches!(e, ProbeError::Timeout(_)), "{e:?}");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
    }

    /// Вывод — весь stdout, но не больше `out_max` байт (F14 предполётной проверки: задача 9
    /// ищет версию Kimi во всём выводе); код выхода — как есть.
    #[test]
    fn output_until_limits_output() {
        let until = || Instant::now() + Duration::from_secs(60);
        let (st, out) = output_until(two_lines(), until(), &|| false, PROBE_OUT_MAX).unwrap();
        assert!(st.success());
        let lines: Vec<&str> = out.lines().map(str::trim).collect();
        assert_eq!(lines, ["first", "second 1.2.3"], "{out:?}");
        let (st, out) = output_until(two_lines(), until(), &|| false, 4).unwrap();
        assert!(st.success());
        assert_eq!(out, "firs");
        let (_, out) = output_until(two_lines(), until(), &|| false, 0).unwrap();
        assert_eq!(out, "");
        // процесса нет — ошибка запуска
        let e = output_until(
            Command::new("zam-probe-no-such-exe"),
            until(),
            &|| false,
            PROBE_OUT_MAX,
        )
        .unwrap_err();
        assert!(matches!(e, ProbeError::Spawn(_)), "{e:?}");
        assert!(e.to_string().starts_with("не запускается: "), "{e}");
    }

    /// Тексты ошибок для человека: «не запускается: …», «не ответил за N с» (секунды
    /// округляются), «прервано сигналом», «завершился с …».
    #[test]
    fn probe_error_texts() {
        let io = || std::io::Error::other("нет");
        assert_eq!(ProbeError::Spawn(io()).to_string(), "не запускается: нет");
        assert_eq!(
            ProbeError::Wait(io()).to_string(),
            "сбой ожидания выхода: нет"
        );
        assert_eq!(
            ProbeError::Timeout(Duration::from_millis(119_600)).to_string(),
            "не ответил за 120 с"
        );
        assert_eq!(ProbeError::Stopped.to_string(), "прервано сигналом");
        let failed = if cfg!(windows) {
            Command::new("cmd").args(["/C", "exit 3"]).status()
        } else {
            Command::new("sh").args(["-c", "exit 3"]).status()
        }
        .unwrap();
        assert_eq!(
            ProbeError::Exit(failed).to_string(),
            format!("завершился с {failed}")
        );
    }

    /// `version_until`: нет файла — ошибка запуска; программа без `--version` (сам тестовый
    /// бинарник: libtest такой опции не знает) — «завершился с …», а не версия.
    #[test]
    fn version_until_errors() {
        let until = Instant::now() + Duration::from_secs(60);
        let missing = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-zam.exe");
        let e = version_until(&missing, &[], until, &|| false).unwrap_err();
        assert!(matches!(e, ProbeError::Spawn(_)), "{e:?}");
        let me = std::env::current_exe().unwrap();
        let e = version_until(&me, &[], until, &|| false).unwrap_err();
        assert!(matches!(e, ProbeError::Exit(st) if !st.success()), "{e:?}");
    }
}
