//! Автозапуск надзирателя посредника памяти при входе в систему (M9.1 §9.2): ставится при
//! включении агента (`zam proxy enable`, `zam init --proxy`), снимается, когда включённых агентов
//! не осталось, и при аварийном возврате (§9.4). Прав администратора не требует.
//!
//! - **Windows** — значение `zam-proxy` в `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//!   ([`run_value`]) через `reg.exe add|delete` (без новых фич крейта `windows`). Окно консоли не
//!   показывается: значение запускает `conhost.exe --headless` с `zam proxy run --background`
//!   **[решение исполнителя M9.1]** — живая проверка (Windows 11, `.tmp/m91/headless-check.ps1`):
//!   с `--headless` у дерева процессов видимых окон 0, без него — 1; команда выполняется.
//!   Самоперезапуск через `procs::detach` показал бы окно на миг при каждом входе.
//! - **Linux** — служба systemd пользователя `~/.config/systemd/user/zam-proxy.service`
//!   ([`systemd_unit`], `XDG_CONFIG_HOME` учитывается) и `systemctl --user enable --now`.
//!   `Restart=always`, но без перезапуска на осознанный выход надзирателя
//!   (`RestartPreventExitStatus=0 1`: 0 — надзиратель уже работает или посредник остановлен, 1 —
//!   аварийный возврат) и `KillMode=process`: остановка службы не обрывает потоки `serve`, его
//!   принимает следующий надзиратель **[решение исполнителя M9.1]**. Без systemd (`systemctl`
//!   нет или `--user` не работает) — [`Autostart::None`]: надзирателя поднимают хуки (§9.3).
//! - Прочие ОС — [`Autostart::None`].
//! - Тесты: в отладочной сборке и с фичей `test-hooks` каталог `ZAM_TEST_AUTOSTART_DIR` подменяет
//!   реестр и systemd — [`install`] пишет туда файл-заглушку [`STUB_FILE`] с текстом значения или
//!   службы, [`uninstall`] его удаляет. Тесты (`tests/common`) ставят подмену всегда: настоящий
//!   реестр и `systemctl --user` владельца ни один тест не трогает.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::client::CliError;

/// Раздел реестра автозапуска пользователя (Windows).
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// Имя значения в [`RUN_KEY`].
pub const RUN_NAME: &str = "zam-proxy";
/// Имя службы systemd пользователя (Linux).
pub const UNIT_NAME: &str = "zam-proxy.service";
/// Строка отчёта без автозапуска.
pub const NO_AUTOSTART: &str = "автозапуска нет — посредник поднимают хуки";
/// Файл-заглушка в каталоге `ZAM_TEST_AUTOSTART_DIR`.
pub const STUB_FILE: &str = "zam-proxy.autostart";

/// Способ автозапуска.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autostart {
    /// Значение `zam-proxy` в разделе `Run` реестра пользователя.
    WindowsRun,
    /// Служба systemd пользователя `zam-proxy.service`.
    SystemdUser,
    /// Автозапуска нет: надзирателя поднимают хуки.
    None,
}

impl Autostart {
    /// Строка отчёта `zam proxy enable`.
    pub fn line(self) -> String {
        match self {
            Autostart::WindowsRun => {
                format!("Автозапуск посредника при входе в Windows: {RUN_KEY}, значение {RUN_NAME}")
            }
            Autostart::SystemdUser => {
                format!("Автозапуск посредника при входе: служба systemd пользователя {UNIT_NAME}")
            }
            Autostart::None => NO_AUTOSTART.to_string(),
        }
    }

    /// Имя для `zam proxy status --json`: `windows_run`, `systemd_user`, `none`.
    pub fn code(self) -> &'static str {
        match self {
            Autostart::WindowsRun => "windows_run",
            Autostart::SystemdUser => "systemd_user",
            Autostart::None => "none",
        }
    }
}

/// Поставленный автозапуск (`zam proxy status`, задача 11): Windows — значение [`RUN_NAME`] в
/// [`RUN_KEY`] (`reg.exe query`), Linux — файл службы [`UNIT_NAME`]; подмена тестов — файл
/// [`STUB_FILE`] (вид — по ОС, как у [`install`]). Прочие ОС — [`Autostart::None`].
pub fn current() -> Autostart {
    if let Some(dir) = test_dir() {
        return if !dir.join(STUB_FILE).is_file() {
            Autostart::None
        } else if cfg!(windows) {
            Autostart::WindowsRun
        } else {
            Autostart::SystemdUser
        };
    }
    current_os()
}

/// Значение `zam-proxy` раздела [`RUN_KEY`]: `conhost.exe --headless` (без окна) с
/// `<exe> proxy run --background`; пути — в кавычках (путь с пробелом).
pub fn run_value(exe: &Path) -> String {
    let root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let conhost = root.join("System32").join("conhost.exe");
    format!(
        "\"{}\" --headless \"{}\" proxy run --background",
        conhost.display(),
        exe.display()
    )
}

/// Текст службы systemd пользователя: `ExecStart=<exe> proxy run --background` (путь в кавычках,
/// [`systemd_quote`]), `Restart=always` (модуль).
pub fn systemd_unit(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=ZeroAIMemory: посредник памяти zam (надзиратель zam proxy run)\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={} proxy run --background\n\
         Restart=always\n\
         RestartSec=5\n\
         RestartPreventExitStatus=0 1\n\
         KillMode=process\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quote(&exe.to_string_lossy())
    )
}

/// Аргумент строки `ExecStart` в двойных кавычках: `\` и `"` экранируются, `%` (спецификаторы
/// systemd) и `$` (подстановка окружения) удваиваются.
fn systemd_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' | '"' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Поставить автозапуск надзирателя для исполняемого файла `exe` (модуль). На Linux служба сразу
/// запускается (`enable --now`) — надзирателя поднял systemd.
pub fn install(exe: &Path) -> Result<Autostart, CliError> {
    if let Some(dir) = test_dir() {
        return install_stub(&dir, exe);
    }
    install_os(exe)
}

/// Снять автозапуск (модуль); его нет — без действия. На Linux служба останавливается без
/// ожидания (`--no-block`): с `KillMode=process` останавливается только надзиратель.
pub fn uninstall() -> Result<(), CliError> {
    if let Some(dir) = test_dir() {
        return match std::fs::remove_file(dir.join(STUB_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CliError::config(format!(
                "автозапуск посредника (заглушка {}): {e}",
                dir.display()
            ))),
            _ => Ok(()),
        };
    }
    uninstall_os()
}

/// Надзирателя уже запустил сам автозапуск `a` (служба systemd: `enable --now`); заглушка тестов
/// ничего не запускает.
pub fn starts_now(a: Autostart) -> bool {
    a == Autostart::SystemdUser && test_dir().is_none()
}

/// Подмена автозапуска для тестов: каталог `ZAM_TEST_AUTOSTART_DIR` (отладочная сборка и фича
/// `test-hooks`).
fn test_dir() -> Option<PathBuf> {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(d) = std::env::var_os("ZAM_TEST_AUTOSTART_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    None
}

/// Заглушка: текст значения реестра (Windows) или службы (прочие ОС) в файл [`STUB_FILE`].
fn install_stub(dir: &Path, exe: &Path) -> Result<Autostart, CliError> {
    let (kind, text) = if cfg!(windows) {
        (Autostart::WindowsRun, run_value(exe))
    } else {
        (Autostart::SystemdUser, systemd_unit(exe))
    };
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(dir.join(STUB_FILE), text))
        .map_err(|e| {
            CliError::config(format!(
                "автозапуск посредника (заглушка {}): {e}",
                dir.display()
            ))
        })?;
    Ok(kind)
}

/// Запуск служебной программы `prog` с аргументами `args` без окна и вывода: итог — код выхода
/// 0 или текст ошибки (stderr, обрезан); программы нет — `Err(None)`.
fn tool(prog: &str, args: &[&str]) -> Result<(), Option<String>> {
    let mut c = Command::new(prog);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let out = c
        .output()
        .map_err(|e| (e.kind() != std::io::ErrorKind::NotFound).then(|| format!("{prog}: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let text: String = text.trim().chars().take(300).collect();
    Err(Some(format!("{prog} {}: {text}", args.join(" "))))
}

#[cfg(windows)]
fn install_os(exe: &Path) -> Result<Autostart, CliError> {
    let value = run_value(exe);
    tool(
        "reg.exe",
        &[
            "add", RUN_KEY, "/v", RUN_NAME, "/t", "REG_SZ", "/d", &value, "/f",
        ],
    )
    .map_err(|e| {
        CliError::config(format!(
            "автозапуск посредника не поставлен: {}",
            e.unwrap_or_else(|| "reg.exe не найден".to_string())
        ))
    })?;
    Ok(Autostart::WindowsRun)
}

#[cfg(windows)]
fn current_os() -> Autostart {
    if tool("reg.exe", &["query", RUN_KEY, "/v", RUN_NAME]).is_ok() {
        Autostart::WindowsRun
    } else {
        Autostart::None
    }
}

#[cfg(windows)]
fn uninstall_os() -> Result<(), CliError> {
    // значения нет — снимать нечего (`reg delete` ответил бы ошибкой)
    if tool("reg.exe", &["query", RUN_KEY, "/v", RUN_NAME]).is_err() {
        return Ok(());
    }
    tool("reg.exe", &["delete", RUN_KEY, "/v", RUN_NAME, "/f"]).map_err(|e| {
        CliError::config(format!(
            "автозапуск посредника не снят: {}",
            e.unwrap_or_else(|| "reg.exe не найден".to_string())
        ))
    })
}

/// Каталог служб systemd пользователя: `$XDG_CONFIG_HOME/systemd/user` или
/// `~/.config/systemd/user`.
#[cfg(target_os = "linux")]
fn unit_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| crate::cmd::home_dir().join(".config"), PathBuf::from)
        .join("systemd")
        .join("user")
}

#[cfg(target_os = "linux")]
fn install_os(exe: &Path) -> Result<Autostart, CliError> {
    // systemd пользователя работает: иначе службу некому запускать
    if let Err(e) = tool("systemctl", &["--user", "is-system-running"]) {
        // `degraded` и `starting` — тоже работает (код не 0, но ответ есть)
        let alive = e
            .as_deref()
            .is_some_and(|t| !t.contains("Failed to connect") && !t.contains("not been booted"));
        if !alive {
            return Ok(Autostart::None);
        }
    }
    if exe.to_str().is_none() {
        return Err(CliError::config(format!(
            "автозапуск посредника не поставлен: путь {} не в UTF-8",
            exe.display()
        )));
    }
    let dir = unit_dir();
    let file = dir.join(UNIT_NAME);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&file, systemd_unit(exe)))
        .map_err(|e| {
            CliError::config(format!(
                "автозапуск посредника не поставлен: {}: {e}",
                file.display()
            ))
        })?;
    let failed = |e: Option<String>| {
        CliError::config(format!(
            "автозапуск посредника не поставлен: {}",
            e.unwrap_or_else(|| "systemctl не найден".to_string())
        ))
    };
    tool("systemctl", &["--user", "daemon-reload"]).map_err(failed)?;
    tool("systemctl", &["--user", "enable", "--now", UNIT_NAME]).map_err(failed)?;
    Ok(Autostart::SystemdUser)
}

#[cfg(target_os = "linux")]
fn current_os() -> Autostart {
    if unit_dir().join(UNIT_NAME).is_file() {
        Autostart::SystemdUser
    } else {
        Autostart::None
    }
}

#[cfg(target_os = "linux")]
fn uninstall_os() -> Result<(), CliError> {
    let file = unit_dir().join(UNIT_NAME);
    if !file.exists() {
        return Ok(());
    }
    // без ожидания: служба может останавливать и сам вызывающий надзиратель
    let stopped = tool(
        "systemctl",
        &["--user", "disable", "--now", "--no-block", UNIT_NAME],
    );
    std::fs::remove_file(&file).map_err(|e| {
        CliError::config(format!(
            "автозапуск посредника не снят: {}: {e}",
            file.display()
        ))
    })?;
    let _ = tool("systemctl", &["--user", "daemon-reload"]);
    stopped.map_err(|e| {
        CliError::config(format!(
            "служба {UNIT_NAME} не остановлена: {}",
            e.unwrap_or_else(|| "systemctl не найден".to_string())
        ))
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn install_os(_exe: &Path) -> Result<Autostart, CliError> {
    Ok(Autostart::None)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn uninstall_os() -> Result<(), CliError> {
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn current_os() -> Autostart {
    Autostart::None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §9.2: служба systemd — `Restart=always`, путь `zam` в кавычках с экранированием,
    /// `proxy run --background`.
    #[test]
    fn systemd_unit_text() {
        let t = systemd_unit(Path::new("/home/u/my apps/zam"));
        assert!(t.contains("Restart=always\n"), "{t}");
        assert!(
            t.contains("ExecStart=\"/home/u/my apps/zam\" proxy run --background\n"),
            "{t}"
        );
        assert!(t.contains("WantedBy=default.target"), "{t}");
        assert!(t.contains("RestartPreventExitStatus=0 1\n"), "{t}");
        assert!(t.contains("KillMode=process\n"), "{t}");
        let odd = systemd_unit(Path::new("/opt/a\"b\\c%d$e/zam"));
        assert!(
            odd.contains(r#"ExecStart="/opt/a\"b\\c%%d$$e/zam" proxy run"#),
            "{odd}"
        );
    }

    /// §9.2: значение `Run` — `conhost.exe --headless` и путь `zam` с пробелом в кавычках.
    #[test]
    fn run_value_quotes_path() {
        let v = run_value(Path::new(r"C:\Program Files\zam\zam.exe"));
        assert!(
            v.ends_with(r#" --headless "C:\Program Files\zam\zam.exe" proxy run --background"#),
            "{v}"
        );
        assert!(v.starts_with('"'), "{v}");
        assert!(v.contains(r"conhost.exe"), "{v}");
    }
}
