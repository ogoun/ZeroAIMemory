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
//! - Путь exe процесса по pid ([`exe_of`]; M8.10 §4.3 — версия Kimi Code): Windows —
//!   `QueryFullProcessImageNameW`, Linux — `/proc/<pid>/exe`; файл exe заменён или удалён после
//!   запуска (Linux дописывает к цели ` (deleted)`) — суффикс срезается ([`strip_deleted`]): имя
//!   процесса не меняется от обновления бинарника (M8.10, хвост задачи 9). Сырой путь с суффиксом
//!   — [`Proc::exe`] ([`is_deleted`]): версию заменённого бинарника у старого процесса не узнать
//!   (рецензия T11а, Minor 2).
//! - Живость сессии по процессу агента (M8.10 §7 п. 6): [`probe`] — процесс по pid
//!   ([`ProcInfo`]: pid, имя, время создания) или «процесса нет»; [`info`] — то же для привязки.
//!   Имя — базовое имя файла из [`exe_of`] ([`exe_name`]) и у привязки, и у сверки (Ruling F6:
//!   `comm` Linux усечён до 15 символов — смешение источников дало бы ложное «оборвана»); время
//!   создания — Windows `GetProcessTimes`, Linux — поле 22 `/proc/<pid>/stat` (тики от загрузки,
//!   [`ProcInfo::start_ticks`]: сверка по ним, перевод часов их не сдвигает) и `btime` из
//!   `/proc/stat` (мс от эпохи). Завершившийся процесс (Windows — код выхода есть, Linux — зомби)
//!   — «процесса нет». Метка среды ([`host_id`]): Linux — `boot_id` и пространство pid, Windows —
//!   имя машины. Юнит-тесты (и фича `test-hooks`) — подмена списка (`set_fake_processes`, на
//!   поток; метка среды тогда — [`FAKE_HOST`]).
//!
//! Здесь же — запуск фоновых процессов, которых хук не ждёт: [`detach`] и [`spawn_detached`]; свой
//! путь exe ([`own_exe`]) и завершение процесса ([`terminate`]) — надзиратель посредника памяти
//! (M9.1 §9.1).

/// Процесс цепочки: pid и имя (без расширения, нижний регистр).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
}

impl Proc {
    /// Полный путь исполняемого файла процесса как есть — на Linux с суффиксом ` (deleted)`, если
    /// файл заменён или удалён после запуска ([`is_deleted`]); снимок предков его не хранит —
    /// запрос по pid только тому, кому путь нужен (версия Kimi Code, M8.10 §4.3).
    pub fn exe(&self) -> Option<std::path::PathBuf> {
        os::exe_raw(self.pid)
    }
}

/// Полный путь исполняемого файла процесса `pid` (M8.10 §4.3): Windows —
/// `QueryFullProcessImageNameW` (право `PROCESS_QUERY_LIMITED_INFORMATION`, путь Win32), Linux —
/// цель ссылки `/proc/<pid>/exe` без суффикса ` (deleted)` ([`strip_deleted`]); прочие ОС, нет
/// прав, процесса нет — `None`. pid мог смениться владельцем после снимка предков — имя файла
/// вызывающий сверяет сам. Имя процесса для живости ([`probe`]) — отсюда; на Windows [`probe`]
/// читает тот же путь своим дескриптором.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn exe_of(pid: u32) -> Option<std::path::PathBuf> {
    os::exe_raw(pid).map(strip_deleted)
}

/// Суффикс цели `/proc/<pid>/exe` Linux, когда файл exe удалён или заменён после запуска.
const DELETED_SUFFIX: &str = " (deleted)";

/// Сырой путь exe ([`Proc::exe`]) — файл заменён или удалён после запуска процесса (Linux,
/// суффикс [`DELETED_SUFFIX`]): по этому пути лежит уже другой файл или ничего.
pub fn is_deleted(p: &std::path::Path) -> bool {
    p.as_os_str()
        .as_encoded_bytes()
        .strip_suffix(DELETED_SUFFIX.as_bytes())
        .is_some_and(|rest| !rest.is_empty())
}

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

/// Имя процесса для «тот же процесс» (M8.10 §7 п. 6, Ruling F6): базовое имя файла пути exe
/// ([`exe_of`]) по правилу [`norm_name`]; нет имени файла — `None`.
pub fn exe_name(exe: &std::path::Path) -> Option<String> {
    exe.file_name().map(|n| norm_name(&n.to_string_lossy()))
}

/// Процесс для живости сессии (M8.10 §7 п. 6): pid, имя ([`exe_name`] пути [`exe_of`]) и время
/// создания; не прочиталось (нет прав, процесс другого пользователя) — `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: Option<String>,
    /// Время создания, мс от эпохи: Windows — `GetProcessTimes`, Linux — `btime` + тики поля 22
    /// (точность `btime` — секунда, и перевод часов его сдвигает: для сверки —
    /// [`Self::start_ticks`]).
    pub started_at: Option<u64>,
    /// Linux — время создания в тиках от загрузки (поле 22 `/proc/<pid>/stat`): от часов не
    /// зависит; прочие ОС — `None`.
    pub start_ticks: Option<u64>,
}

impl ProcInfo {
    /// Процесс есть, но ничего о нём не прочиталось.
    fn unread(pid: u32) -> ProcInfo {
        ProcInfo {
            pid,
            name: None,
            started_at: None,
            start_ticks: None,
        }
    }
}

/// Процесс `pid` для сверки живости (M8.10 §7 п. 6): `None` — живого процесса с этим pid нет
/// (Windows — `OpenProcess` отвечает «нет такого», код выхода есть; Linux — нет `/proc/<pid>`,
/// зомби); есть — [`ProcInfo`], поля которого могут не прочитаться (нет прав) — тогда сверка его
/// не решает. Один процесс за вызов: сбор `local_sessions` спрашивает только pid агентов привязок
/// и проверяет срок между ними (рецензия T11а, Minor 3). Прочие ОС — `None` (вызывающий проверяет
/// [`host_id`]: там его нет). Подмена — `set_fake_processes` (нет в списке — `None`).
pub fn probe(pid: u32) -> Option<ProcInfo> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(v) = FAKE_PROCS.with(|f| f.borrow().clone()) {
        return v.into_iter().find(|p| p.pid == pid);
    }
    os::probe(pid)
}

/// Время создания процесса для сверки «тот же процесс» (M8.10 §7 п. 6; посредник памяти M9.1 —
/// `run.json`): мс от эпохи и, на Linux, тики от загрузки ([`ProcInfo::start_ticks`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartMark {
    /// Мс от эпохи ([`ProcInfo::started_at`]).
    pub ms: Option<u64>,
    /// Тики от загрузки ([`ProcInfo::start_ticks`]).
    pub ticks: Option<u64>,
}

impl StartMark {
    /// Метка процесса `p`.
    pub fn of(p: &ProcInfo) -> StartMark {
        StartMark {
            ms: p.started_at,
            ticks: p.start_ticks,
        }
    }

    /// Метка процесса `pid` ([`probe`]; нет процесса — пустая).
    pub fn of_pid(pid: u32) -> StartMark {
        probe(pid).map(|p| StartMark::of(&p)).unwrap_or_default()
    }

    /// Одно и то же время создания (рецензия T11а Important 3; решение контроллера M9.1 — общая
    /// сверка привязок и `run.json`): тики есть у обеих сторон — их равенство (Linux: тики от
    /// загрузки от часов не зависят, а перевод часов — шаг NTP, пробуждение WSL2 — сдвигает
    /// `btime` и с ним мс); нет ни у одной — мс в пределах `slack_ms` (Windows: время создания
    /// сохранено при создании); тики только у одной стороны или мс не прочитались — не решить,
    /// `None`. Метку среды и загрузки ([`host_id`]) сверяет вызывающий: тики — от загрузки.
    pub fn same(&self, other: &StartMark, slack_ms: u64) -> Option<bool> {
        match (self.ticks, other.ticks) {
            (Some(a), Some(b)) => Some(a == b),
            (None, None) => self
                .ms
                .zip(other.ms)
                .map(|(a, b)| a.abs_diff(b) <= slack_ms),
            _ => None,
        }
    }
}

/// Процесс `pid` для привязки ([`probe`]; процесса нет или не прочитался — поля `None`).
pub fn info(pid: u32) -> ProcInfo {
    probe(pid).unwrap_or_else(|| ProcInfo::unread(pid))
}

/// Метка среды при подмене процессов (`set_fake_processes`).
#[cfg(any(test, feature = "test-hooks"))]
pub const FAKE_HOST: &str = "test";

/// Метка среды процессов (M8.10 §7 п. 6, рецензия T11а Important 3): pid и время создания
/// сверяются только у привязок той же среды — каталог проекта бывает общим у двух сред (WSL и
/// Windows, контейнер разработки с примонтированным проектом, сетевой ресурс), и pid чужой среды
/// здесь ничего не значит. Linux — `linux:<boot_id>:<пространство pid>` (`/proc/sys/kernel/random/
/// boot_id` общий у контейнеров одного ядра, пространство pid — своё у каждого; новая загрузка —
/// новый `boot_id`, тики поля 22 от неё); Windows — `windows:<имя машины>` (`GetComputerNameExW`,
/// DNS-имя); прочие ОС и сбой — `None` (живость по процессу не свидетельствует). Подмена
/// процессов — [`FAKE_HOST`].
pub fn host_id() -> Option<String> {
    #[cfg(any(test, feature = "test-hooks"))]
    if FAKE_PROCS.with(|f| f.borrow().is_some()) {
        return Some(FAKE_HOST.to_string());
    }
    os::host_id()
}

/// Время создания по FILETIME Windows (`high`, `low`: 100 нс от 1601-01-01) — мс от эпохи Unix;
/// раньше эпохи — `None`.
#[cfg_attr(not(windows), allow(dead_code))]
fn filetime_ms(high: u32, low: u32) -> Option<u64> {
    /// 1601-01-01 → 1970-01-01, в единицах 100 нс.
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
    ((u64::from(high) << 32) | u64::from(low))
        .checked_sub(EPOCH_DIFF)
        .map(|t| t / 10_000)
}

/// Тиков `/proc` в секунду (`USER_HZ`): 100 на всех архитектурах сборки `zam` (x86_64, aarch64) —
/// ABI `/proc` от `CONFIG_HZ` ядра не зависит.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const USER_HZ: u64 = 100;

/// `/proc/<pid>/stat` → состояние (поле 3) и время старта в тиках от загрузки (поле 22); `comm`
/// (поле 2) может содержать пробелы и скобки — поля считаются от последней `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat_start(s: &str) -> Option<(char, u64)> {
    let close = s.rfind(')')?;
    let rest: Vec<&str> = s.get(close + 1..)?.split_whitespace().collect();
    let state = rest.first()?.chars().next()?;
    // после `comm` первым идёт поле 3: поле 22 — девятнадцатое за ним
    let ticks = rest.get(19)?.parse().ok()?;
    Some((state, ticks))
}

/// `btime` (секунды от эпохи — момент загрузки) из `/proc/stat`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_btime(s: &str) -> Option<u64> {
    s.lines()
        .find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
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

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static FAKE_PROCS: std::cell::RefCell<Option<Vec<ProcInfo>>> =
        const { std::cell::RefCell::new(None) };
}

/// Подменяет процессы машины для [`probe`] и [`info`] в текущем потоке, метку среды — на
/// [`FAKE_HOST`] (юнит-тесты и фича `test-hooks`, M8.10 §7 п. 6).
#[cfg(any(test, feature = "test-hooks"))]
#[cfg_attr(not(test), allow(dead_code))]
pub fn set_fake_processes(v: Vec<ProcInfo>) {
    FAKE_PROCS.with(|f| *f.borrow_mut() = Some(v));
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
    detach_with(c, 0);
}

/// Флаг `CreateProcess`: процесс выходит из job object родителя (Windows).
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// [`detach`] с дополнительными флагами `CreateProcess` `extra` (Windows; на Unix не
/// используются): надзиратель посредника — [`CREATE_BREAKAWAY_FROM_JOB`] (M9.1 §9.3).
pub fn detach_with(c: &mut std::process::Command, extra: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | extra);
        std_handles_not_inherited();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = extra;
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
    spawn_detached_with(exe, args, cwd, vars, 0)
}

/// [`spawn_detached`] с дополнительными флагами `CreateProcess` `extra` ([`detach_with`]).
pub fn spawn_detached_with(
    exe: &std::path::Path,
    args: &[&std::ffi::OsStr],
    cwd: &std::path::Path,
    vars: &[(&str, &std::ffi::OsStr)],
    extra: u32,
) -> std::io::Result<()> {
    use std::process::Stdio;
    let mut c = std::process::Command::new(exe);
    c.args(args)
        .envs(vars.iter().copied())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach_with(&mut c, extra);
    // процесс не ждётся: `Child` без `wait` (unix — после выхода хука его подберёт init)
    c.spawn().map(drop)
}

/// Путь своего исполняемого файла (`current_exe`) без суффикса ` (deleted)` Linux (M9.1 §9.5):
/// надзиратель посредника запускает `serve` по прежнему пути и после замены файла `zam update`.
pub fn own_exe() -> std::io::Result<std::path::PathBuf> {
    std::env::current_exe().map(strip_deleted)
}

/// Завершить процесс `pid` сразу (M9.1 §9.1: зависший `serve`, остановка надзирателя): Windows
/// — `TerminateProcess`, Unix — `SIGKILL`; pid 0 и вне `i32` — отказ. Что pid — свой процесс
/// `zam`, сверяет вызывающий ([`probe`]).
pub fn terminate(pid: u32) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        os::terminate(pid)
    }
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let pid = i32::try_from(pid)
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| std::io::Error::other(format!("pid {pid} вне допустимого")))?;
        // SAFETY: `kill(2)` с положительным pid — один процесс (не группа), аргументы — значения.
        if unsafe { kill(pid, SIGKILL) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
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

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    pub fn ancestors(me: u32, max: usize) -> Vec<super::Proc> {
        let table = table();
        super::walk(me, max, |pid| table.get(&pid).cloned())
    }

    /// Все процессы: pid → (ppid, имя файла). Сбой — пустая таблица.
    fn table() -> HashMap<u32, (u32, String)> {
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

    /// Дескриптор процесса `pid` с правом `PROCESS_QUERY_LIMITED_INFORMATION` (его дают и
    /// процессам с повышенными правами того же пользователя); закрывается при drop.
    struct Handle(HANDLE);

    /// `HRESULT` ошибки `ERROR_INVALID_PARAMETER` (87): `OpenProcess` так отвечает, когда
    /// процесса с этим pid нет.
    const NO_SUCH_PROCESS: i32 = 0x8007_0057_u32 as i32;

    impl Handle {
        /// Открыть процесс `pid`: `Err(true)` — процесса нет, `Err(false)` — есть, но не открылся
        /// (нет прав).
        fn open(pid: u32) -> Result<Handle, bool> {
            use windows::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            // SAFETY: аргументы — значения; дескриптор закрывает `Drop` ровно один раз.
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map(Handle)
                .map_err(|e| e.code().0 == NO_SUCH_PROCESS)
        }

        /// Путь exe (`QueryFullProcessImageNameW`, путь Win32); сбой — `None`. Сначала буфер
        /// на 1024 символа (обычный путь — без большого выделения), не хватило — на длинный
        /// путь (`\\?\`, до 32 767 символов).
        fn image(&self) -> Option<std::path::PathBuf> {
            self.image_in(1024).or_else(|| self.image_in(32_768))
        }

        fn image_in(&self, cap: usize) -> Option<std::path::PathBuf> {
            use windows::Win32::System::Threading::{
                PROCESS_NAME_WIN32, QueryFullProcessImageNameW,
            };
            use windows::core::PWSTR;
            let mut buf = vec![0u16; cap];
            let mut len = buf.len() as u32;
            // SAFETY: буфер на `len` u16; Windows пишет не больше и возвращает длину без нуля.
            unsafe {
                QueryFullProcessImageNameW(
                    self.0,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
            }
            .ok()?;
            let len = (len as usize).min(buf.len());
            (len > 0).then(|| String::from_utf16_lossy(&buf[..len]).into())
        }

        /// Процесс завершился: код выхода есть (не `STILL_ACTIVE`). Код не прочитался — не
        /// завершился (дескриптор открылся — процесс есть, «процесса нет» не выводится).
        fn exited(&self) -> bool {
            use windows::Win32::Foundation::STILL_ACTIVE;
            use windows::Win32::System::Threading::GetExitCodeProcess;
            let mut code = 0u32;
            // SAFETY: дескриптор открыт; `code` — u32 на стеке.
            unsafe { GetExitCodeProcess(self.0, &mut code) }.is_ok()
                && code != STILL_ACTIVE.0 as u32
        }

        /// Время создания, мс от эпохи (`GetProcessTimes`); сбой — `None`.
        fn created(&self) -> Option<u64> {
            use windows::Win32::Foundation::FILETIME;
            use windows::Win32::System::Threading::GetProcessTimes;
            let (mut c, mut e, mut k, mut u) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            // SAFETY: дескриптор открыт; четыре FILETIME на стеке.
            unsafe { GetProcessTimes(self.0, &mut c, &mut e, &mut k, &mut u) }.ok()?;
            super::filetime_ms(c.dwHighDateTime, c.dwLowDateTime)
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: дескриптор получен из `OpenProcess` и закрывается один раз.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Завершить процесс `pid` (`OpenProcess(PROCESS_TERMINATE)` и `TerminateProcess`, код 1).
    pub fn terminate(pid: u32) -> std::io::Result<()> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        if pid == 0 {
            return Err(std::io::Error::other("pid 0"));
        }
        // SAFETY: аргументы — значения; дескриптор закрывает `Drop` ровно один раз.
        let h = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
            .map(Handle)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        // SAFETY: дескриптор открыт с правом `PROCESS_TERMINATE`.
        unsafe { TerminateProcess(h.0, 1) }.map_err(|e| std::io::Error::other(e.to_string()))
    }

    /// Путь exe процесса `pid` (`QueryFullProcessImageNameW`, путь Win32: суффикса
    /// ` (deleted)` у Windows нет); сбой — `None`.
    pub fn exe_raw(pid: u32) -> Option<std::path::PathBuf> {
        Handle::open(pid).ok()?.image()
    }

    /// Процесс `pid` (один дескриптор): процесса нет или он завершился — `None`; не открылся
    /// (нет прав) — поля `None` (сверка его не решает). pid 0 (System Idle) — `None`.
    pub fn probe(pid: u32) -> Option<super::ProcInfo> {
        if pid == 0 {
            return None;
        }
        let h = match Handle::open(pid) {
            Ok(h) => h,
            Err(true) => return None,
            Err(false) => return Some(super::ProcInfo::unread(pid)),
        };
        if h.exited() {
            return None;
        }
        Some(super::ProcInfo {
            pid,
            name: h.image().as_deref().and_then(super::exe_name),
            started_at: h.created(),
            start_ticks: None,
        })
    }

    /// `windows:<DNS-имя машины>` (`GetComputerNameExW`, нижний регистр); сбой — `None`.
    pub fn host_id() -> Option<String> {
        /// `COMPUTER_NAME_FORMAT::ComputerNamePhysicalDnsHostname`.
        const PHYSICAL_DNS_HOSTNAME: i32 = 5;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetComputerNameExW(format: i32, buf: *mut u16, size: *mut u32) -> i32;
        }
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: буфер на `len` u16; Windows пишет не больше и возвращает длину без нуля.
        let ok = unsafe { GetComputerNameExW(PHYSICAL_DNS_HOSTNAME, buf.as_mut_ptr(), &mut len) };
        let len = (len as usize).min(buf.len());
        if ok == 0 || len == 0 {
            return None;
        }
        Some(format!(
            "windows:{}",
            String::from_utf16_lossy(&buf[..len]).to_lowercase()
        ))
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

    /// Цель ссылки `/proc/<pid>/exe` как есть (с ` (deleted)`); сбой (нет прав, процесса нет) —
    /// `None`.
    pub fn exe_raw(pid: u32) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    /// Момент загрузки, мс от эпохи (`btime` из `/proc/stat`).
    fn boot_ms() -> Option<u64> {
        let s = std::fs::read_to_string("/proc/stat").ok()?;
        super::parse_btime(&s)?.checked_mul(1000)
    }

    /// Процесс `pid` по `/proc/<pid>/stat`: нет файла (процесса нет; при `hidepid` — и процесс
    /// другого пользователя, агент же — свой), зомби (`Z`) или мёртвый (`X`) — `None`; не
    /// прочитался иначе — поля `None`. Путь exe закрыт (процесс другого пользователя) — `name:
    /// None`.
    pub fn probe(pid: u32) -> Option<super::ProcInfo> {
        let s = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => return Some(super::ProcInfo::unread(pid)),
        };
        let Some((state, ticks)) = super::parse_stat_start(&s) else {
            return Some(super::ProcInfo::unread(pid));
        };
        if matches!(state, 'Z' | 'X') {
            return None;
        }
        let started_at =
            boot_ms().and_then(|b| b.checked_add(ticks.checked_mul(1000)? / super::USER_HZ));
        Some(super::ProcInfo {
            pid,
            name: super::exe_of(pid).as_deref().and_then(super::exe_name),
            started_at,
            start_ticks: Some(ticks),
        })
    }

    /// `linux:<boot_id>:<пространство pid>` (`/proc/sys/kernel/random/boot_id`, цель
    /// `/proc/self/ns/pid`); не прочиталось — `None`.
    pub fn host_id() -> Option<String> {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let boot = boot.trim();
        let ns = std::fs::read_link("/proc/self/ns/pid").ok()?;
        (!boot.is_empty()).then(|| format!("linux:{boot}:{}", ns.to_string_lossy()))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    pub fn ancestors(_me: u32, _max: usize) -> Vec<super::Proc> {
        Vec::new()
    }

    pub fn exe_raw(_pid: u32) -> Option<std::path::PathBuf> {
        None
    }

    pub fn probe(_pid: u32) -> Option<super::ProcInfo> {
        None
    }

    pub fn host_id() -> Option<String> {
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
        assert_eq!(
            exe_name(&s("/usr/bin/Kimi (deleted)")).as_deref(),
            Some("kimi")
        );
        // сырой путь: заменённый файл узнаётся (рецензия T11а, Minor 2)
        let d = |p: &str| is_deleted(std::path::Path::new(p));
        assert!(d("/usr/bin/kimi (deleted)"));
        assert!(!d("/usr/bin/kimi") && !d(" (deleted)") && !d("/opt/a (deleted)/kimi"));
    }

    /// Имя процесса для живости — базовое имя пути без усечения (Ruling F6).
    #[test]
    fn exe_name_full_basename() {
        use std::path::Path;
        assert_eq!(
            exe_name(Path::new("/opt/codex/codex-x86_64-unknown-linux-musl")).as_deref(),
            Some("codex-x86_64-unknown-linux-musl")
        );
        assert_eq!(
            exe_name(Path::new("/opt/x/Codex.EXE")).as_deref(),
            Some("codex")
        );
        assert_eq!(exe_name(Path::new("/")), None);
    }

    /// Разбор `/proc/<pid>/stat` (состояние, поле 22) и `btime`; FILETIME → мс эпохи.
    #[test]
    fn stat_start_btime_filetime() {
        // поля 3..: S ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime
        // stime cutime cstime priority nice threads itrealvalue starttime(22) vsize …
        let stat = "77 (my (odd) proc) S 1 77 77 0 -1 4194560 10 0 0 0 1 2 0 0 20 0 1 0 \
                    123456 1000 50";
        assert_eq!(parse_stat_start(stat), Some(('S', 123_456)));
        assert_eq!(
            parse_stat_start("9 (z) Z 1 9 9 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 42 0 0"),
            Some(('Z', 42))
        );
        assert_eq!(parse_stat_start("9 (short) S 1 2"), None);
        assert_eq!(parse_stat_start("garbage"), None);
        assert_eq!(
            parse_btime("cpu  1 2 3\nintr 5\nbtime 1764979200\nprocesses 9\n"),
            Some(1_764_979_200)
        );
        assert_eq!(parse_btime("cpu 1\n"), None);
        // 2026-12-06T00:00:00Z = 1 796 515 200 с от эпохи
        let ft = 116_444_736_000_000_000u64 + 1_796_515_200u64 * 10_000_000 + 1_234 * 10_000;
        assert_eq!(
            filetime_ms((ft >> 32) as u32, ft as u32),
            Some(1_796_515_200_000 + 1_234)
        );
        assert_eq!(filetime_ms(0, 5), None);
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    /// Время создания своего процесса — недавнее (процесс тестов моложе 6 ч) и не в будущем;
    /// несуществующий pid — «процесса нет» (pid `u32::MAX - 1`: на Windows pid кратны 4, на Linux
    /// больше `pid_max`).
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn started_at_self_is_recent() {
        let t = info(std::process::id())
            .started_at
            .expect("время создания своего процесса");
        let now = now_ms();
        assert!(t + 6 * 3_600_000 >= now, "{t} / {now}");
        assert!(t <= now + 1_000, "{t} / {now}");
        assert_eq!(probe(u32::MAX - 1), None);
        assert_eq!(info(u32::MAX - 1), ProcInfo::unread(u32::MAX - 1));
    }

    /// Свой процесс по [`probe`]: имя — по пути exe (то же правило, что у привязки), не усечённый
    /// `comm` (на Linux имя бинарника тестов `zam-<хеш>` длиннее 15 символов — F6); тики поля 22 —
    /// только на Linux и те же при повторе; метка среды — своей ОС и та же при повторе.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn probe_self_names_from_exe() {
        let me = std::process::id();
        let p = probe(me).expect("свой процесс");
        let exe = std::env::current_exe().unwrap();
        let want = norm_name(&exe.file_name().unwrap().to_string_lossy());
        assert_eq!(p.name.as_deref(), Some(want.as_str()));
        #[cfg(target_os = "linux")]
        {
            assert!(want.chars().count() > 15, "{want}");
            assert!(p.start_ticks.is_some());
            assert_eq!(probe(me).unwrap().start_ticks, p.start_ticks);
        }
        #[cfg(windows)]
        assert_eq!(p.start_ticks, None);
        assert!(p.started_at.is_some());
        let host = host_id().expect("метка среды");
        assert!(
            host.starts_with(if cfg!(windows) { "windows:" } else { "linux:" }),
            "{host}"
        );
        assert_eq!(host_id(), Some(host));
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
