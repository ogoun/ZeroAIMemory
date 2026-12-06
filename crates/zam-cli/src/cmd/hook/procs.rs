//! Цепочка предков процесса (M6 §7.1): по ней хук `session-start` и `zam mcp` находят общий
//! процесс агента ([`super::binding`]).
//!
//! - **Windows** — снимок процессов ToolHelp32 (`CreateToolhelp32Snapshot`,
//!   `Process32FirstW`/`Process32NextW`: `th32ParentProcessID`, `szExeFile`).
//! - **Linux** — `/proc/<pid>/stat`: поле 2 (`comm`, в скобках, может содержать пробелы и
//!   скобки — берётся до последней `)`) и поле 4 (`ppid`).
//! - Прочие ОС и любая ошибка — пустой список (привязки нет, `zam mcp` идёт неявным путём).
//! - Имя — без расширения `.exe`, в нижнем регистре ([`norm_name`]).
//! - Юнит-тесты (и фича `test-hooks`) — подмена списка (`set_fake_ancestors`, на поток; без фичи
//!   функции нет, поэтому без rustdoc-ссылки).
//! - Путь exe процесса по pid ([`exe_of`], [`Proc::exe`]; M8.10 §4.3 — версия Kimi Code): Windows
//!   — `QueryFullProcessImageNameW`, Linux — `/proc/<pid>/exe`; файл exe заменён или удалён после
//!   запуска (Linux дописывает к цели ` (deleted)`) — суффикс срезается ([`strip_deleted`]): имя
//!   процесса не меняется от обновления бинарника (M8.10, хвост задачи 9).
//!
//! Здесь же — запуск фоновых процессов, которых хук не ждёт: [`detach`] и [`spawn_detached`].

/// Процесс цепочки: pid и имя (без расширения, нижний регистр).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
}

impl Proc {
    /// Полный путь исполняемого файла процесса ([`exe_of`]); снимок предков его не хранит —
    /// запрос по pid только тому, кому путь нужен (версия Kimi Code, M8.10 §4.3).
    pub fn exe(&self) -> Option<std::path::PathBuf> {
        exe_of(self.pid)
    }
}

/// Полный путь исполняемого файла процесса `pid` (M8.10 §4.3): Windows —
/// `QueryFullProcessImageNameW` (право `PROCESS_QUERY_LIMITED_INFORMATION`, путь Win32), Linux —
/// цель ссылки `/proc/<pid>/exe` без суффикса ` (deleted)` ([`strip_deleted`]); прочие ОС, нет
/// прав, процесса нет — `None`. pid мог смениться владельцем после снимка предков — имя файла
/// вызывающий сверяет сам.
pub fn exe_of(pid: u32) -> Option<std::path::PathBuf> {
    os::exe_of(pid)
}

/// Суффикс цели `/proc/<pid>/exe` Linux, когда файл exe удалён или заменён после запуска.
const DELETED_SUFFIX: &str = " (deleted)";

/// Путь exe без суффикса [`DELETED_SUFFIX`] (M8.10, хвост задачи 9): после обновления бинарника на
/// месте у живого процесса — прежний путь, а не `kimi (deleted)`. Байты пути, а не строка: путь
/// Linux может быть не UTF-8.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn strip_deleted(p: std::path::PathBuf) -> std::path::PathBuf {
    let cut = p
        .as_os_str()
        .as_encoded_bytes()
        .strip_suffix(DELETED_SUFFIX.as_bytes())
        .filter(|rest| !rest.is_empty())
        // SAFETY: срезан целый суффикс из ASCII — граница допустима для
        // `from_encoded_bytes_unchecked` (документация `OsStr::as_encoded_bytes`)
        .map(|rest| unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(rest) }.to_owned());
    cut.map_or(p, std::path::PathBuf::from)
}

/// Имена процессов агента (без расширения, нижний регистр): Codex, Claude Code (родной
/// бинарник и Node.js), Kimi Code (`kimi.exe` 2.7.3 — родной бинарник, M8).
pub const AGENT_PROC_NAMES: [&str; 4] = ["codex", "claude", "node", "kimi"];

/// Процесс агента по имени ([`AGENT_PROC_NAMES`]): точное имя или имя с суффиксом через `-`
/// (`codex-x86_64-pc-windows-msvc`, `claude-2.1`) — сборки агентов называют бинарник по-разному.
pub fn is_agent(p: &Proc) -> bool {
    AGENT_PROC_NAMES.iter().any(|n| {
        p.name == *n
            || p.name
                .strip_prefix(n)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

/// Имя исполняемого файла без расширения `.exe`, в нижнем регистре.
pub fn norm_name(exe: &str) -> String {
    let n = exe.trim().to_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static FAKE: std::cell::RefCell<Option<Vec<Proc>>> = const { std::cell::RefCell::new(None) };
}

/// Подменяет цепочку предков текущего потока (юнит-тесты и фича `test-hooks`).
#[cfg(any(test, feature = "test-hooks"))]
#[cfg_attr(not(test), allow(dead_code))]
pub fn set_fake_ancestors(v: Vec<Proc>) {
    FAKE.with(|f| *f.borrow_mut() = Some(v));
}

/// Готовит команду к запуску **отсоединённым** процессом, которого хук не ждёт (M5.6 §5 —
/// фоновая `zam code sync`; M8.7 §2.4 — `zam hook late`). Windows — `CREATE_NO_WINDOW |
/// CREATE_NEW_PROCESS_GROUP` **[решение исполнителя M5.6]**: своя консоль без окна, которую
/// наследуют дочерние `git.exe` (с `DETACHED_PROCESS` консоли нет, флаг `CREATE_NO_WINDOW` по
/// документации `CreateProcess` тогда игнорируется, и каждый `git.exe` открыл бы своё окно);
/// Ctrl+C консоли агента до процесса не доходит. Стандартные дескрипторы хука перед запуском
/// становятся ненаследуемыми (иначе процесс держал бы канал вывода хука, и агент ждал бы его
/// конца). Unix — своя группа процессов (`process_group(0)`).
pub fn detach(c: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        std_handles_not_inherited();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
}

/// `<exe> <args>` в каталоге `cwd` с переменными `vars` **отсоединённым** процессом ([`detach`]),
/// stdio — null, без ожидания (M8.10 §11, D56): фоновая `zam code sync` и `zam update
/// --background` из хуков.
pub fn spawn_detached(
    exe: &std::path::Path,
    args: &[&std::ffi::OsStr],
    cwd: &std::path::Path,
    vars: &[(&str, &std::ffi::OsStr)],
) -> std::io::Result<()> {
    use std::process::Stdio;
    let mut c = std::process::Command::new(exe);
    c.args(args)
        .envs(vars.iter().copied())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut c);
    // процесс не ждётся: `Child` без `wait` (unix — после выхода хука его подберёт init)
    c.spawn().map(drop)
}

/// Стандартные дескрипторы хука — ненаследуемые: `CreateProcess` с `bInheritHandles` передал
/// бы отсоединённому процессу канал вывода хука, и агент ждал бы его конца.
#[cfg(windows)]
fn std_handles_not_inherited() {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(h: *mut c_void, mask: u32, flags: u32) -> i32;
    }
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for h in handles {
        if h.is_null() {
            continue;
        }
        // SAFETY: дескрипторы стандартных потоков процесса живут до его конца; функция только
        // меняет флаг наследования, результат не важен (fail-open).
        unsafe {
            SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Предки текущего процесса, от родителя вверх, не больше `max`; сбой — пустой список.
pub fn ancestors(max: usize) -> Vec<Proc> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(v) = FAKE.with(|f| f.borrow().clone()) {
        return v.into_iter().take(max).collect();
    }
    if max == 0 {
        return Vec::new();
    }
    os::ancestors(std::process::id(), max)
}

/// Подъём по таблице «pid → (ppid, имя)» от `pid`: без циклов (Windows переиспользует pid, и
/// у процесса с умершим родителем ppid может указать на чужой процесс) и без pid 0.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn walk(start: u32, max: usize, parent_of: impl Fn(u32) -> Option<(u32, String)>) -> Vec<Proc> {
    let mut out: Vec<Proc> = Vec::new();
    let mut seen = vec![start];
    let Some((mut pid, _)) = parent_of(start) else {
        return out;
    };
    while out.len() < max && pid != 0 && !seen.contains(&pid) {
        let Some((ppid, name)) = parent_of(pid) else {
            break;
        };
        seen.push(pid);
        out.push(Proc {
            pid,
            name: norm_name(&name),
        });
        pid = ppid;
    }
    out
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    pub fn ancestors(me: u32, max: usize) -> Vec<super::Proc> {
        let table = snapshot();
        super::walk(me, max, |pid| table.get(&pid).cloned())
    }

    /// Все процессы: pid → (ppid, имя файла). Сбой — пустая таблица.
    fn snapshot() -> HashMap<u32, (u32, String)> {
        let mut out = HashMap::new();
        // SAFETY: снимок закрывается ниже; `PROCESSENTRY32W` — POD с заданным `dwSize`.
        unsafe {
            let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut e = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(h, &mut e).is_ok();
            while ok {
                let len = e
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                out.insert(e.th32ProcessID, (e.th32ParentProcessID, name));
                ok = Process32NextW(h, &mut e).is_ok();
            }
            let _ = CloseHandle(h);
        }
        out
    }

    /// Путь exe процесса `pid` (`QueryFullProcessImageNameW`, путь Win32); сбой — `None`.
    pub fn exe_of(pid: u32) -> Option<std::path::PathBuf> {
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        use windows::core::PWSTR;
        // SAFETY: аргументы — значения; дескриптор закрывается ниже ровно один раз.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        // длинные пути (`\\?\`) — до 32 767 символов
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        // SAFETY: буфер на `len` u16; Windows пишет не больше и возвращает длину без нуля.
        let r = unsafe {
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        };
        // SAFETY: дескриптор получен из `OpenProcess` выше и больше не используется.
        let _ = unsafe { CloseHandle(h) };
        r.ok()?;
        let len = (len as usize).min(buf.len());
        (len > 0).then(|| String::from_utf16_lossy(&buf[..len]).into())
    }
}

#[cfg(target_os = "linux")]
mod os {
    pub fn ancestors(me: u32, max: usize) -> Vec<super::Proc> {
        super::walk(me, max, |pid| {
            let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            super::parse_stat(&s)
        })
    }

    /// Цель ссылки `/proc/<pid>/exe` без ` (deleted)`; сбой (нет прав, процесса нет) — `None`.
    pub fn exe_of(pid: u32) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(super::strip_deleted)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    pub fn ancestors(_me: u32, _max: usize) -> Vec<super::Proc> {
        Vec::new()
    }

    pub fn exe_of(_pid: u32) -> Option<std::path::PathBuf> {
        None
    }
}

/// `/proc/<pid>/stat` → (ppid, comm).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat(s: &str) -> Option<(u32, String)> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let comm = s.get(open + 1..close)?.to_string();
    let mut rest = s.get(close + 1..)?.split_whitespace();
    let _state = rest.next()?;
    let ppid = rest.next()?.parse().ok()?;
    Some((ppid, comm))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_normalized() {
        assert_eq!(norm_name("Claude.EXE"), "claude");
        assert_eq!(norm_name("node.exe"), "node");
        assert_eq!(norm_name("codex"), "codex");
        assert!(is_agent(&Proc {
            pid: 1,
            name: norm_name("Codex.exe")
        }));
        assert!(!is_agent(&Proc {
            pid: 1,
            name: "bash".into()
        }));
        let agent = |n: &str| {
            is_agent(&Proc {
                pid: 1,
                name: norm_name(n),
            })
        };
        assert!(agent("codex-x86_64-pc-windows-msvc.exe") && agent("claude-2.1"));
        assert!(agent("Claude.exe") && agent("node.exe"));
        assert!(!agent("codexer") && !agent("claudette") && !agent("nodemon"));
    }

    #[test]
    fn stat_with_spaces_and_parens() {
        assert_eq!(
            parse_stat("4242 (my (odd) proc) S 17 4242 4242 0 -1"),
            Some((17, "my (odd) proc".into()))
        );
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn walk_stops_on_cycle_zero_and_max() {
        let t = |pid: u32| match pid {
            10 => Some((20, "zam.exe".to_string())),
            20 => Some((30, "bash.exe".into())),
            30 => Some((20, "claude.exe".into())),
            _ => None,
        };
        let names = |v: Vec<Proc>| v.into_iter().map(|p| p.name).collect::<Vec<_>>();
        // цикл 20 → 30 → 20 — обрыв
        assert_eq!(names(walk(10, 8, t)), ["bash", "claude"]);
        assert_eq!(names(walk(10, 1, t)), ["bash"]);
        let z = |pid: u32| (pid == 5).then(|| (0, "x".to_string()));
        assert!(walk(5, 4, z).is_empty());
    }

    /// Путь exe своего процесса — тот же файл, что `current_exe`; несуществующий pid — `None`.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn exe_of_self() {
        let me = exe_of(std::process::id()).expect("путь своего exe");
        let want = std::env::current_exe().unwrap();
        assert!(me.is_absolute(), "{}", me.display());
        assert_eq!(
            me.file_name().map(|n| n.to_ascii_lowercase()),
            want.file_name().map(|n| n.to_ascii_lowercase()),
            "{} / {}",
            me.display(),
            want.display()
        );
        assert_eq!(exe_of(u32::MAX - 1), None);
    }

    /// ` (deleted)` цели `/proc/<pid>/exe` срезается целиком и только в конце (хвост M8.10 T9).
    #[test]
    fn strip_deleted_suffix() {
        use std::path::PathBuf;
        let s = |p: &str| strip_deleted(PathBuf::from(p));
        assert_eq!(s("/usr/bin/kimi (deleted)"), PathBuf::from("/usr/bin/kimi"));
        assert_eq!(s("/usr/bin/kimi"), PathBuf::from("/usr/bin/kimi"));
        assert_eq!(
            s("/opt/a (deleted)/kimi"),
            PathBuf::from("/opt/a (deleted)/kimi")
        );
        // один суффикс — один срез; пустой остаток — путь как есть
        assert_eq!(
            s("/x/kimi (deleted) (deleted)"),
            PathBuf::from("/x/kimi (deleted)")
        );
        assert_eq!(s(" (deleted)"), PathBuf::from(" (deleted)"));
        let kimi = s("/usr/bin/Kimi (deleted)");
        assert_eq!(
            kimi.file_name().map(|n| norm_name(&n.to_string_lossy())),
            Some("kimi".to_string())
        );
    }

    /// Настоящая цепочка: у процесса тестов есть хотя бы родитель (cargo или оболочка).
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn real_ancestors_have_parent() {
        let v = os::ancestors(std::process::id(), 4);
        assert!(!v.is_empty());
        assert!(v.len() <= 4);
        assert!(v.iter().all(|p| p.pid != std::process::id()));
    }
}
