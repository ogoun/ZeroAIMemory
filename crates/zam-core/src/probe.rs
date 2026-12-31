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
    cmd.stdout(Stdio::piped());
    let child = spawn_probe(|| cmd.spawn(), until, stop)?;
    wait_output(child, until, stop, out_max)
}

// On Linux a concurrent fork can briefly retain the writer of a freshly unpacked
// binary until exec. Retry only a refused spawn, never an executed probe.
fn spawn_probe<T>(
    mut spawn: impl FnMut() -> std::io::Result<T>,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<T, ProbeError> {
    let retry_until = until.min(Instant::now() + Duration::from_secs(2));
    loop {
        let busy = match spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => e,
            Err(e) => return Err(ProbeError::Spawn(e)),
        };
        if stop() {
            return Err(ProbeError::Stopped);
        }
        if Instant::now() + POLL >= retry_until {
            return Err(ProbeError::Spawn(busy));
        }
        std::thread::sleep(POLL);
        if stop() {
            return Err(ProbeError::Stopped);
        }
        if Instant::now() >= retry_until {
            return Err(ProbeError::Spawn(busy));
        }
    }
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

    #[test]
    fn only_a_busy_executable_gets_another_spawn_attempt() {
        use std::io::ErrorKind::{ExecutableFileBusy, PermissionDenied};
        let until = Instant::now() + Duration::from_secs(5);
        let mut results = [Err(ExecutableFileBusy.into()), Ok(42)].into_iter();
        let value = spawn_probe(|| results.next().unwrap(), until, &|| false).unwrap();
        assert_eq!(value, 42);

        let mut results = [Err(PermissionDenied.into()), Ok(42)].into_iter();
        let denied = spawn_probe(|| results.next().unwrap(), until, &|| false);
        assert!(matches!(denied, Err(ProbeError::Spawn(e)) if e.kind() == PermissionDenied));
    }

    #[test]
    fn busy_executable_respects_stop_and_deadline() {
        let busy = || Err::<(), _>(std::io::ErrorKind::ExecutableFileBusy.into());
        let expired = spawn_probe(busy, Instant::now(), &|| false);
        assert!(matches!(expired, Err(ProbeError::Spawn(_))));

        let mut first = Some(busy());
        let until = Instant::now() + Duration::from_secs(5);
        let stopped = spawn_probe(|| first.take().unwrap(), until, &|| true);
        assert!(matches!(stopped, Err(ProbeError::Stopped)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_maps_etxtbsy_to_executable_file_busy() {
        assert_eq!(
            std::io::Error::from_raw_os_error(26).kind(),
            std::io::ErrorKind::ExecutableFileBusy
        );
    }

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

    /// Каталог теста под `target/tmp` рабочей копии; пересоздаётся.
    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-core-probe")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Сценарий «программы» в каталоге `dir`, отвечающей на `--version` (только на него, иначе —
    /// код 3) двумя строками: `  zam <ZAM_TEST_VERSION> (abc)  ` (с пробелами по краям) и
    /// `second line`. Windows — `.cmd`, Unix — `sh` с правами `0755`.
    fn version_script(dir: &std::path::Path) -> std::path::PathBuf {
        if cfg!(windows) {
            let p = dir.join("ver.cmd");
            let text = "@echo off\r\nif not \"%~1\"==\"--version\" exit /b 3\r\n\
                        echo   zam %ZAM_TEST_VERSION% (abc)  \r\necho second line\r\n";
            std::fs::write(&p, text).unwrap();
            p
        } else {
            let p = dir.join("ver.sh");
            let text = "#!/bin/sh\n[ \"$1\" = --version ] || exit 3\n\
                        printf '  zam %s (abc)  \\nsecond line\\n' \"$ZAM_TEST_VERSION\"\n";
            std::fs::write(&p, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        }
    }

    /// Рецензия задачи 2 M8.10 (Minor 5): команда `version_command` — `--version`, рабочий каталог
    /// — каталог exe, подмена версии вызывающего снята, `envs` — после снятия; успешный путь
    /// `version_until` на настоящем процессе — первая строка многострочного вывода без пробелов по
    /// краям, переменная из `envs` дошла до процесса.
    #[test]
    fn version_until_first_line_and_envs() {
        let dir = tmp("version");
        let exe = version_script(&dir);
        let cmd = version_command(&exe, &[]);
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--version"]);
        assert_eq!(cmd.get_current_dir(), Some(dir.as_path()));
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == TEST_VERSION_ENV && v.is_none()),
            "подмена версии вызывающего снята"
        );
        let v = OsStr::new("1.2.3");
        let cmd = version_command(&exe, &[(TEST_VERSION_ENV, v)]);
        assert!(
            cmd.get_envs()
                .any(|(k, val)| k == TEST_VERSION_ENV && val == Some(v)),
            "envs — после снятия"
        );
        let until = Instant::now() + Duration::from_secs(60);
        let line = version_until(&exe, &[(TEST_VERSION_ENV, v)], until, &|| false).unwrap();
        assert_eq!(line, "zam 1.2.3 (abc)");
    }

    /// Признак дочернего процесса тестов пробы — режим ребёнка ([`probe_child`]).
    const CHILD_ENV: &str = "ZAM_TEST_PROBE_CHILD";
    /// Файл-отметка внука режима `hold`: держит канал, пока её нет (не дольше 30 с), выходя —
    /// пишет `<отметка>.done`.
    const MARK_ENV: &str = "ZAM_TEST_PROBE_MARK";

    /// Этот же тестовый бинарник дочерним процессом: только [`probe_child`] (`--ignored --exact`)
    /// в режиме `mode`; stdin и stderr — null, stdout — как задаст вызывающий.
    fn me(mode: &str) -> Command {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args([
            "probe::tests::probe_child",
            "--ignored",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, mode)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
        c
    }

    /// Дочерняя половина тестов пробы (режим — [`CHILD_ENV`]): `many` — 256 КиБ в stdout (больше
    /// буфера канала) и успешный выход; `leave` — внук в режиме `hold` с унаследованным stdout,
    /// строка «ребёнок вышел» и выход без ожидания внука; `hold` — ждать файл [`MARK_ENV`].
    /// Без признака — явное падение, а не пустой успех.
    #[test]
    #[ignore = "дочерняя половина тестов пробы"]
    fn probe_child() {
        use std::io::Write;
        match std::env::var(CHILD_ENV).as_deref() {
            Ok("many") => {
                let mut out = std::io::stdout().lock();
                for _ in 0..256 {
                    out.write_all(&[b'z'; 1024]).unwrap();
                }
                out.flush().unwrap();
            }
            Ok("leave") => {
                // внук не ждётся: он держит канал после выхода ребёнка (как в `spawn_detached`)
                me("hold").spawn().map(drop).unwrap();
                let mut out = std::io::stdout().lock();
                out.write_all("ребёнок вышел\n".as_bytes()).unwrap();
                out.flush().unwrap();
            }
            Ok("hold") => {
                let mark = std::path::PathBuf::from(std::env::var_os(MARK_ENV).unwrap());
                let t0 = Instant::now();
                while !mark.exists() && t0.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut done = mark.into_os_string();
                done.push(".done");
                std::fs::write(done, "").unwrap();
            }
            other => panic!(
                "дочерняя половина тестов пробы: режим {other:?} — без {CHILD_ENV} не запускается"
            ),
        }
    }

    /// Рецензия задачи 2 M8.10 (Minor 1), решение исполнителя: вывод сверх `out_max` читается и
    /// отбрасывается — ребёнок, пишущий 256 КиБ, не повисает на полном канале и не получает
    /// обрыв канала (его выход успешный); итог — ровно `out_max` байт, задолго до срока.
    #[test]
    fn output_until_drains_beyond_limit() {
        let t0 = Instant::now();
        let (st, out) =
            output_until(me("many"), t0 + Duration::from_secs(60), &|| false, 4).unwrap();
        assert!(st.success(), "{st}");
        assert_eq!(out.len(), 4, "{out:?}");
        assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", t0.elapsed());
    }

    /// Рецензия задачи 2 M8.10 (Minor 1), решение исполнителя (D44: ожидание без срока): ребёнок
    /// вышел, но оставил внука с унаследованным stdout — канал открыт; итог `Ok` с выводом
    /// ребёнка к сроку `until`, пока внук ещё жив, а не к его выходу.
    #[test]
    fn output_until_bounded_after_exit() {
        let dir = tmp("leave");
        let mark = dir.join("release");
        let done = dir.join("release.done");
        let mut cmd = me("leave");
        cmd.env(MARK_ENV, &mark);
        let t0 = Instant::now();
        let limit = Duration::from_secs(4);
        let res = output_until(cmd, t0 + limit, &|| false, PROBE_OUT_MAX);
        let waited = t0.elapsed();
        let held = !done.exists();
        // отпустить внука до проверок: упавший тест не оставит его жить
        std::fs::write(&mark, "").unwrap();
        let t1 = Instant::now();
        while !done.exists() && t1.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (st, out) = res.unwrap();
        assert!(st.success(), "{st}");
        assert!(out.contains("ребёнок вышел"), "{out:?}");
        assert!(
            held,
            "внук вышел раньше итога — проверка ничего не доказывает"
        );
        assert!(waited >= limit, "{waited:?}: канал закрылся раньше срока");
        assert!(
            waited < limit + Duration::from_secs(2),
            "{waited:?}: ожидание вывода — дольше срока"
        );
        assert!(done.exists(), "внук не вышел по отметке");
        // внук после отметки выходит сразу; запас — чтобы его канал закрылся до конца теста
        std::thread::sleep(Duration::from_millis(300));
    }
}
