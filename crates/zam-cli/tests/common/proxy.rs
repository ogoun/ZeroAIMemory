//! Посредник памяти `zam proxy serve` процессом для интеграционных тестов (M9.1, задачи 1–2):
//! у `zam-cli` нет цели lib, поэтому посредник в процессе теста не поднять.
//!
//! - [`Proxy::start`] — `zam proxy serve --port 0` с домашним каталогом `home` (`HOME`,
//!   `USERPROFILE`) и чистым окружением [`super::zam_std`] ([`Proxy::start_env`] — с добавками);
//!   порт — из строки `ready <порт>` в stdout. Процесс убивается в `Drop`: после теста он не
//!   остаётся.
//! - [`write_agents`] — `agents.json` посредника в домашнем каталоге теста (до запуска или во
//!   время работы: посредник перечитывает файл при изменении).
//! - [`reap`] — уборка надзирателя и `serve` песочницы в `Drop` (release-сборка `zam` тестовых
//!   подмен не читает); [`hold_run_lock`] — `run.lock` песочницы, как у живого надзирателя.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Срок строки `ready <порт>` от запуска.
pub const READY_WAIT: Duration = Duration::from_secs(30);
/// Срок ответа посредника и выхода процесса.
pub const IO_WAIT: Duration = Duration::from_secs(10);
/// Допуск сверки времени создания процесса, мс: на Linux время создания считается от `btime`
/// с точностью до секунды.
pub const CREATED_SLACK_MS: u64 = 1_500;
/// Срок уборки [`reap`]: надзиратель, чей `serve` не поднялся (порт занят посредником другой
/// песочницы), выходит сам после пяти неудачных запусков — около 20 с. Это не норма, а вред: на
/// выходе он пишет `failed.json` и снимает автозапуск (`autostart::uninstall`, `supervise.rs`), а
/// в release, где подмены `ZAM_TEST_AUTOSTART_DIR` нет, — настоящий автозапуск в HKCU владельца.
/// Поэтому тесты с настоящим надзирателем в release пропускаются (решение контроллера M9.1
/// i:01M9B9NHQNEW1TA1QJ4S1EHP6Z), а срок — лишь предел страховки, не путь, на который тест
/// рассчитывает.
const REAP_WAIT: Duration = Duration::from_secs(30);

/// Каталог посредника `<home>/.zeroaimemory/proxy`.
pub fn proxy_dir(home: &Path) -> PathBuf {
    home.join(".zeroaimemory").join("proxy")
}

/// `agents.json` посредника в домашнем каталоге `home`.
pub fn write_agents(home: &Path, v: &serde_json::Value) {
    let d = proxy_dir(home);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("agents.json"), serde_json::to_vec_pretty(v).unwrap()).unwrap();
}

/// JSON файла `path` (нет файла или не разбирается — `None`).
fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Живой процесс `pid`: путь exe и время создания, мс от эпохи (не прочиталось — `None`);
/// завершившийся — `None`.
#[cfg(windows)]
pub fn proc_of(pid: u32) -> Option<(PathBuf, Option<u64>)> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;
    /// 1601-01-01 → 1970-01-01, в единицах 100 нс.
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
    // SAFETY: аргументы — значения; дескриптор закрывается ниже ровно один раз.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut code = 0u32;
    // SAFETY: дескриптор открыт; `code` — u32 на стеке.
    let alive =
        unsafe { GetExitCodeProcess(h, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32;
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: дескриптор открыт; буфер на `len` u16, Windows пишет не больше.
    let named = alive
        && unsafe {
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        }
        .is_ok();
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: дескриптор открыт; четыре FILETIME на стеке.
    let created = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) }
        .is_ok()
        .then(|| {
            let ft = (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime);
            ft.saturating_sub(EPOCH_DIFF) / 10_000
        });
    // SAFETY: дескриптор получен из `OpenProcess` и закрывается один раз.
    let _ = unsafe { CloseHandle(h) };
    let len = (len as usize).min(buf.len());
    named.then(|| {
        (
            PathBuf::from(String::from_utf16_lossy(&buf[..len])),
            created,
        )
    })
}

/// Живой процесс `pid`: путь exe и время создания, мс от эпохи (`btime` и поле 22
/// `/proc/<pid>/stat`; не прочиталось — `None`); завершившийся и зомби — `None`: ссылки `exe` у
/// них нет.
#[cfg(not(windows))]
pub fn proc_of(pid: u32) -> Option<(PathBuf, Option<u64>)> {
    /// Тиков `/proc` в секунду (`USER_HZ`).
    const USER_HZ: u64 = 100;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    if matches!(rest.first().copied(), Some("Z" | "X")) {
        return None;
    }
    // после `comm` первым идёт поле 3: поле 22 — девятнадцатое за ним
    let ticks: Option<u64> = rest.get(19).and_then(|t| t.parse().ok());
    let btime: Option<u64> = std::fs::read_to_string("/proc/stat").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
    });
    let created = ticks.zip(btime).map(|(t, b)| b * 1000 + t * 1000 / USER_HZ);
    Some((exe, created))
}

/// Завершить процесс `pid` без сверки (`taskkill /F`, `kill -9`): сверяет вызывающий.
pub fn kill_pid(pid: u32) {
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .output();
}

/// Процесс `pid` из `run.json` — свой (см. [`reap`]): живой, не этот процесс тестов, образ —
/// `exe`, время создания совпадает с записью `created` (нет записи или не читается — не свой).
fn run_owned(pid: u32, exe: &Path, created: Option<u64>) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let Some((path, at)) = proc_of(pid) else {
        return false;
    };
    std::fs::canonicalize(&path).is_ok_and(|p| p == exe)
        && matches!((at, created), (Some(a), Some(c)) if a.abs_diff(c) <= CREATED_SLACK_MS)
}

/// `run.lock` в каталоге посредника `dir`: `Ok(Some)` — взят, `Ok(None)` — занят, `Err` — нет
/// файла (надзирателя не запускали) или не открыть.
fn try_run_lock(dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("run.lock"))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Взять `run.lock` песочницы `home` (каталог и файл создаются), как живой надзиратель (M9.1
/// §9.3): хук идёт путём «надзиратель уже есть» и процесса не запускает. Блокировка — до
/// `drop` файла.
pub fn hold_run_lock(home: &Path) -> std::fs::File {
    let d = proxy_dir(home);
    std::fs::create_dir_all(&d).unwrap();
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.join("run.lock"))
        .unwrap();
    f.try_lock().expect("run.lock песочницы свободен");
    f
}

/// Убрать надзирателя и `serve` посредника песочницы `home` — вызов в `Drop` песочниц, где хук или
/// `zam proxy enable` идут с включённым агентом (`Drop` идёт и при панике теста).
///
/// Release-сборка `zam` тестовых подмен не читает (`ZAM_TEST_PROXY_RUN=0` — только отладочная
/// сборка и фича `test-hooks`): хук запускает настоящего надзирателя, и, оставшись, он держит
/// `target/release/zam.exe` — следующая сборка падает с «Access is denied» (ловушка
/// i:01M9B4J4VCEEYA2K7ENREM9Q12).
///
/// - Завершается только свой процесс: pid — из `run.json` песочницы, процесс живой, его образ —
///   `zam` сборки тестов (`target/<профиль>/zam`, оба пути канонические), время создания
///   совпадает с записью `*_created` ([`CREATED_SLACK_MS`]). Иначе процесс не трогается.
/// - Порядок: надзиратель, затем `serve` (иначе надзиратель поднял бы `serve` снова); выход
///   каждого ждётся до [`IO_WAIT`].
/// - До того `agents.json` песочницы — без агентов, как у стража `tests/proxy_supervise.rs`:
///   надзиратель, запущенный последним хуком и ещё не взявший `run.lock`, без включённых агентов
///   выходит сам.
/// - `run.lock` занят — надзиратель песочницы жив, а `run.json` его ещё не назвал (`serve`
///   поднимается или не может занять порт): `run.json` перечитывается до [`REAP_WAIT`].
/// - После завершения процессов `run.json` перечитывается, пока в нём живой свой процесс (тоже
///   до [`REAP_WAIT`]): надзиратель мог успеть поднять новый `serve` и записать его между
///   прочтением и своим завершением.
///
/// Не `zam proxy stop` **[решение исполнителя M9.1]**: он сверяет процесс по имени и времени
/// создания, а не по пути образа, и `serve` останавливает через `/_zam/drain`, не дожидаясь выхода.
pub fn reap(home: &Path) {
    let dir = proxy_dir(home);
    if !dir.exists() {
        return;
    }
    if dir.join("agents.json").exists() {
        let _ = std::fs::write(
            dir.join("agents.json"),
            serde_json::json!({"v": 1, "agents": {}}).to_string(),
        );
    }
    let Ok(exe) = std::fs::canonicalize(super::zam_std().get_program()) else {
        return;
    };
    let t0 = Instant::now();
    loop {
        // в этом прочтении `run.json` был живой свой процесс
        let mut found = false;
        if let Some(run) = read_json(&dir.join("run.json")) {
            for role in ["supervisor", "serve"] {
                let pid = run[format!("{role}_pid")].as_u64();
                let Some(pid) = pid.and_then(|p| u32::try_from(p).ok()) else {
                    continue;
                };
                if run_owned(pid, &exe, run[format!("{role}_created")].as_u64()) {
                    found = true;
                    kill_pid(pid);
                    let t = Instant::now();
                    while proc_of(pid).is_some() && t.elapsed() < IO_WAIT {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }
        // `run.lock` свободен или нет файла — надзирателя песочницы нет; живого своего в
        // `run.json` не было — и `serve` нет (иначе перечитать: надзиратель мог записать новый)
        if !found && !matches!(try_run_lock(&dir), Ok(None)) {
            return;
        }
        if t0.elapsed() >= REAP_WAIT {
            eprintln!(
                "уборка посредника {}: надзиратель или serve песочницы живы дольше {REAP_WAIT:?}",
                dir.display()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Запущенный `zam proxy serve`; процесс убивается в `Drop`.
pub struct Proxy {
    pub child: Child,
    pub port: u16,
    pub home: PathBuf,
    /// Строки stdout после `ready`.
    pub lines: Receiver<String>,
}

impl Proxy {
    /// Посредник с домашним каталогом `home` и дополнительными аргументами `extra`.
    pub fn start(home: PathBuf, extra: &[&str]) -> Proxy {
        Proxy::start_env(home, extra, &[])
    }

    /// [`Proxy::start`] с переменными окружения `envs` поверх чистого (прокси окружения,
    /// тестовые подмены `ZAM_TEST_*`).
    pub fn start_env(home: PathBuf, extra: &[&str], envs: &[(&str, &str)]) -> Proxy {
        let mut child = super::zam_std()
            .envs(envs.iter().copied())
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&home)
            .args(["proxy", "serve", "--port", "0"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut p = Proxy {
            child,
            port: 0,
            home,
            lines: rx,
        };
        let line = match p.lines.recv_timeout(READY_WAIT) {
            Ok(l) => l,
            Err(e) => panic!("нет строки ready ({e:?}): {}", p.stderr()),
        };
        p.port = line
            .strip_prefix("ready ")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("ожидалась строка «ready <порт>»: {line}"));
        p
    }

    /// stderr процесса (процесс убивается).
    pub fn stderr(&mut self) -> String {
        let _ = self.child.kill();
        let mut s = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            let _ = e.read_to_string(&mut s);
        }
        s
    }

    /// Ключ установки из `~/.zeroaimemory/proxy/key` песочницы.
    pub fn key(&self) -> String {
        std::fs::read_to_string(proxy_dir(&self.home).join("key")).unwrap()
    }

    /// Журнал посредника `~/.zeroaimemory/logs/proxy.log` песочницы (нет — пусто).
    pub fn log(&self) -> String {
        std::fs::read_to_string(
            self.home
                .join(".zeroaimemory")
                .join("logs")
                .join("proxy.log"),
        )
        .unwrap_or_default()
    }

    /// Код выхода процесса, не дольше [`IO_WAIT`].
    pub fn exit_code(&mut self) -> Option<i32> {
        let t0 = Instant::now();
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s.code();
            }
            assert!(t0.elapsed() < IO_WAIT, "посредник не вышел за {IO_WAIT:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Строка статуса и заголовки ответа (имена — как пришли).
pub fn read_head(r: &mut impl BufRead) -> std::io::Result<(u16, Vec<(String, String)>)> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("строка статуса: {line:?}")))?;
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let h = h.trim_end();
        if h.is_empty() {
            return Ok((status, headers));
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
}

/// Первое значение заголовка `name` (имя — без учёта регистра).
pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Один кусок тела `chunked`; нулевой (конец) — `None`, трейлеры прочитаны.
pub fn read_chunk(r: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let size = line.trim().split(';').next().unwrap_or("").trim();
    let size = usize::from_str_radix(size, 16)
        .map_err(|e| std::io::Error::other(format!("размер куска {line:?}: {e}")))?;
    if size == 0 {
        loop {
            let mut t = String::new();
            if r.read_line(&mut t)? == 0 || t.trim().is_empty() {
                return Ok(None);
            }
        }
    }
    let mut b = vec![0u8; size];
    r.read_exact(&mut b)?;
    let mut crlf = [0u8; 2];
    r.read_exact(&mut crlf)?;
    if &crlf != b"\r\n" {
        return Err(std::io::Error::other("нет CRLF после куска"));
    }
    Ok(Some(b))
}

/// Тело ответа по заголовкам `headers`: `chunked`, `Content-Length` или до конца соединения.
pub fn read_body(r: &mut impl BufRead, headers: &[(String, String)]) -> std::io::Result<Vec<u8>> {
    if header(headers, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut body = Vec::new();
        while let Some(c) = read_chunk(r)? {
            body.extend_from_slice(&c);
        }
        return Ok(body);
    }
    if let Some(n) = header(headers, "content-length") {
        let n: usize = n.parse().map_err(std::io::Error::other)?;
        let mut body = vec![0u8; n];
        r.read_exact(&mut body)?;
        return Ok(body);
    }
    let mut body = Vec::new();
    r.read_to_end(&mut body)?;
    Ok(body)
}
