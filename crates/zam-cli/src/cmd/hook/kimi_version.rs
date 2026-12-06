//! Версия Kimi Code и решение о доставке подсказок с результатом инструмента (M8.10 §4.3).
//!
//! Kimi 2.9.0 (PR #5509, #5762): `PostToolUse` при успехе ждёт хук и принимает
//! `hookSpecificOutput.updatedToolOutput`, `SessionStart` — `additionalContext`. С какой версии
//! хуки этим пользуются — [`KIMI_INJECT_MIN`]: до живой проверки с владельцем (§14.4) порога нет,
//! доставка выключена у любой версии, поведение — как у Kimi 2.8.1.
//!
//! - **Бинарник** ([`locate`]) **[решение исполнителя M8.10]**: exe предка хука с именем `kimi`
//!   (не дальше [`ANCESTORS_MAX`] поколений: Kimi запускает хук через оболочку; дальше — уже
//!   чужой Kimi, например запустивший сборку с тестами), имя файла exe тоже `kimi` (pid мог
//!   смениться владельцем после снимка предков); иначе `<kimi_home>/bin/kimi[.exe]`
//!   ([`super::kimi_home`]).
//! - **Кэш** `~/.zeroaimemory/kimi-version.json` ([`KimiVersion`]): путь, размер, mtime (мс от
//!   эпохи), версия, момент проверки (с от эпохи). Ключ — путь, размер и mtime.
//! - **Проба** — только `session-start` ([`refresh`]): ключ не совпал — `kimi --version` со сроком
//!   [`PROBE_TIMEOUT`] (не дальше срока HTTP хука), версия — первое `X.Y.Z` вывода
//!   ([`parse_first_xyz`]). Неуспешный выход, срок, нет `X.Y.Z` — кэш с пустой версией
//!   («неизвестно», причина — в `hooks.log`); повтор пробы — после смены бинарника или через
//!   [`UNKNOWN_RETRY`] **[решение исполнителя M8.10]**: иначе зависающая проба удлиняла бы каждый
//!   старт сессии на 5 с.
//! - **Прочие хуки** ([`known`]) — только чтение: ключ сверяется `stat` пути из кэша; бинарник
//!   заменён — «неизвестно» до следующего старта.
//! - **Включение** ([`inject_enabled`]): версия известна, порог задан, версия не ниже порога и
//!   [`zam_core::KIMI_INJECT_ENV`] не выключает (`0`, `false`, `no`, `off`). Решение хука —
//!   [`decide`] (поле `Env::inject`); `session-start` пишет его в `hooks.log` раз за сессию:
//!   «Kimi X.Y.Z: подсказки — с результатом инструмента» или «… — со следующим запросом».
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::cache::{self, read_json_file};
use super::procs::{self, Proc};
use super::{Agent, Env, Kind};

/// Наименьшая версия Kimi Code с доставкой подсказок с результатом инструмента и дайджеста полем
/// `additionalContext`. `Some([2, 9, 0])` — только после живой проверки с владельцем (§14.4);
/// до неё `None`: доставка выключена у любой версии.
pub const KIMI_INJECT_MIN: Option<[u64; 3]> = None;
/// Подмена порога в отладочной сборке (тесты): `X.Y.Z` — порог, иное — порога нет.
#[cfg(debug_assertions)]
pub const TEST_INJECT_MIN_ENV: &str = "ZAM_TEST_KIMI_INJECT_MIN";
/// Файл кэша версии в `~/.zeroaimemory`.
pub const FILE: &str = "kimi-version.json";
/// Срок пробы `kimi --version`.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Поколений предков хука, среди которых ищется процесс `kimi`.
pub const ANCESTORS_MAX: usize = 3;
/// Через сколько повторить пробу, давшую «неизвестно», у того же бинарника.
pub const UNKNOWN_RETRY: Duration = Duration::from_secs(24 * 3600);

/// Кэш версии Kimi Code (`~/.zeroaimemory/kimi-version.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KimiVersion {
    /// Путь бинарника.
    pub exe: PathBuf,
    /// Размер бинарника, байт.
    pub size: u64,
    /// Время изменения бинарника, мс от эпохи.
    pub mtime: u64,
    /// Версия `X.Y.Z`; пусто — проба не дала версии.
    pub version: String,
    /// Момент пробы, с от эпохи.
    pub checked_at: u64,
}

/// Версия `X.Y.Z` (порядок — по числам слева направо).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub [u64; 3]);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// Первое `X.Y.Z` в тексте: три числа через точку, слева не цифра и не точка, справа не цифра и
/// не `.<цифра>` (`1.2.3.4` — не версия); число больше `u64` — не версия.
pub fn parse_first_xyz(text: &str) -> Option<Version> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(\d+)\.(\d+)\.(\d+)").expect("regex версии")
    });
    let b = text.as_bytes();
    RE.captures_iter(text).find_map(|c| {
        let m = c.get(0)?;
        let before = m.start().checked_sub(1).map(|i| b[i]);
        if before.is_some_and(|x| x.is_ascii_digit() || x == b'.') {
            return None;
        }
        let after = b.get(m.end()).copied();
        let next = b.get(m.end() + 1).copied();
        if after.is_some_and(|x| x.is_ascii_digit())
            || (after == Some(b'.') && next.is_some_and(|x| x.is_ascii_digit()))
        {
            return None;
        }
        let n = |i: usize| c.get(i)?.as_str().parse::<u64>().ok();
        Some(Version([n(1)?, n(2)?, n(3)?]))
    })
}

/// Файл кэша версии.
pub fn path(home: &Path) -> PathBuf {
    home.join(".zeroaimemory").join(FILE)
}

/// Ключ бинарника: размер и mtime (мс от эпохи); файла нет — `None`.
fn key_of(exe: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(exe).ok().filter(|m| m.is_file())?;
    let mtime = m
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some((m.len(), u64::try_from(mtime).ok()?))
}

/// Кэш версии; нет или битый — `None`.
fn read(home: &Path) -> Option<KimiVersion> {
    read_json_file::<KimiVersion>(&path(home)).ok().flatten()
}

/// Версия из кэша, ключ которого совпадает с бинарником на диске (только чтение, без пробы —
/// прочие хуки, см. модуль); нет кэша, бинарник заменён, версия не разобрана — `None`.
pub fn known(home: &Path) -> Option<Version> {
    let c = read(home)?;
    (key_of(&c.exe)? == (c.size, c.mtime))
        .then(|| parse_first_xyz(&c.version))
        .flatten()
}

/// Имя файла `exe` — `kimi` (без `.exe`, регистр не важен).
fn is_kimi_file(exe: &Path) -> bool {
    exe.file_name()
        .is_some_and(|n| procs::norm_name(&n.to_string_lossy()) == "kimi")
}

/// Бинарник Kimi Code (см. модуль): exe предка `kimi`, иначе `<kimi_home>/bin/kimi[.exe]`; нет
/// ни того, ни другого — `None`.
pub fn locate(home: &Path) -> Option<PathBuf> {
    locate_with(
        &procs::ancestors(ANCESTORS_MAX),
        &Proc::exe,
        &super::kimi_home(home),
    )
}

/// [`locate`] по списку предков `ancestors` и пути exe процесса `exe_of`.
fn locate_with(
    ancestors: &[Proc],
    exe_of: &dyn Fn(&Proc) -> Option<PathBuf>,
    kimi_home: &Path,
) -> Option<PathBuf> {
    let from_parent = ancestors
        .iter()
        .take(ANCESTORS_MAX)
        .filter(|p| p.name == "kimi")
        .find_map(|p| exe_of(p).filter(|e| is_kimi_file(e) && e.is_file()));
    from_parent.or_else(|| {
        let f = kimi_home
            .join("bin")
            .join(format!("kimi{}", std::env::consts::EXE_SUFFIX));
        f.is_file().then_some(f)
    })
}

/// Проба `<exe> --version` до `until`: вывод (stdout) при успешном выходе, иначе причина.
fn probe(exe: &Path, until: Instant) -> Result<String, String> {
    use zam_core::probe::{PROBE_OUT_MAX, output_until, version_command};
    let (status, out) = output_until(version_command(exe, &[]), until, &|| false, PROBE_OUT_MAX)
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("завершился с {status}"));
    }
    Ok(out)
}

/// Версия Kimi Code для `session-start` (см. модуль): ключ кэша совпал — версия из него, иначе
/// проба `kimi --version` до `until` и новый кэш. Строки журнала — в `log`.
pub fn refresh(home: &Path, until: Instant, log: &dyn Fn(&str)) -> Option<Version> {
    refresh_with(
        home,
        locate(home),
        until,
        super::tasks::now_secs(),
        &probe,
        log,
    )
}

/// [`refresh`] с найденным бинарником `exe`, моментом `now` (с от эпохи) и пробой `run`.
fn refresh_with(
    home: &Path,
    exe: Option<PathBuf>,
    until: Instant,
    now: u64,
    run: &dyn Fn(&Path, Instant) -> Result<String, String>,
    log: &dyn Fn(&str),
) -> Option<Version> {
    let exe = exe?;
    let (size, mtime) = key_of(&exe)?;
    if let Some(c) = read(home).filter(|c| c.exe == exe && (c.size, c.mtime) == (size, mtime)) {
        let v = parse_first_xyz(&c.version);
        if v.is_some() || now.saturating_sub(c.checked_at) < UNKNOWN_RETRY.as_secs() {
            return v;
        }
    }
    let version = match run(&exe, until) {
        Ok(out) => match parse_first_xyz(&out) {
            Some(v) => v.to_string(),
            None => {
                log(&format!(
                    "версия Kimi: в выводе «{} --version» нет X.Y.Z",
                    exe.display()
                ));
                String::new()
            }
        },
        Err(e) => {
            log(&format!("версия Kimi: «{} --version» {e}", exe.display()));
            String::new()
        }
    };
    let c = KimiVersion {
        exe,
        size,
        mtime,
        version,
        checked_at: now,
    };
    let p = path(home);
    let written = p
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| cache::write_json_file(&p, &c));
    if let Err(e) = written {
        log(&format!("версия Kimi: кэш {} не записан: {e}", p.display()));
    }
    parse_first_xyz(&c.version)
}

/// Доставка с результатом инструмента включена: версия `v` известна, порог `min` задан, версия
/// не ниже порога, переменная не выключает (`env_off`).
pub fn inject_enabled(v: Option<&Version>, min: Option<[u64; 3]>, env_off: bool) -> bool {
    !env_off && matches!((v, min), (Some(v), Some(m)) if v.0 >= m)
}

/// Порог включения: [`KIMI_INJECT_MIN`]; в отладочной сборке — подмена
/// `ZAM_TEST_KIMI_INJECT_MIN` (`X.Y.Z` — порог, иное — порога нет).
pub fn inject_min() -> Option<[u64; 3]> {
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var(TEST_INJECT_MIN_ENV) {
        return parse_first_xyz(&v).map(|v| v.0);
    }
    KIMI_INJECT_MIN
}

/// [`zam_core::KIMI_INJECT_ENV`] выключает доставку (`0`, `false`, `no`, `off`).
pub fn env_off() -> bool {
    std::env::var(zam_core::KIMI_INJECT_ENV)
        .is_ok_and(|v| crate::cmd::update::auto::switched_off(&v))
}

/// Решение хука о доставке с результатом инструмента (`Env::inject`, см. модуль): только Kimi
/// Code; `session-start` — проба версии ([`refresh`], и когда порога нет: кэш нужен проверке
/// §14.4) и строка в `hooks.log` раз за сессию ([`note_once`]), `post-tool` — [`known`] (порога
/// нет или переменная выключает — без чтения кэша); прочие хуки — `false`.
pub fn decide(env: &Env, session: Option<&str>) -> bool {
    if env.agent != Agent::Kimi {
        return false;
    }
    match env.kind {
        Kind::SessionStart => {
            let until = (Instant::now() + PROBE_TIMEOUT).min(env.http_deadline());
            let v = refresh(&env.home, until, &|m| env.log(m));
            let on = inject_enabled(v.as_ref(), inject_min(), env_off());
            if let Some(id) = session {
                note_once(env, id, v.as_ref(), on);
            }
            on
        }
        Kind::PostTool => {
            let min = inject_min();
            min.is_some() && !env_off() && inject_enabled(known(&env.home).as_ref(), min, false)
        }
        _ => false,
    }
}

/// Строка решения в `hooks.log` раз за сессию (ключ `kimi_inject:<версия>:<решение>` в
/// показанном сессии: другое решение той же сессии — новая строка).
fn note_once(env: &Env, session: &str, v: Option<&Version>, on: bool) {
    let ver = v.map_or_else(|| "(версия неизвестна)".to_string(), Version::to_string);
    let key = format!("kimi_inject:{ver}:{on}");
    let mut sh = cache::read_shown(env, session);
    if sh.shown.contains(&key) {
        return;
    }
    sh.shown.push(key);
    cache::write_shown(env, session, &sh);
    let how = if on {
        "с результатом инструмента"
    } else {
        "со следующим запросом"
    };
    env.log(&format!("Kimi {ver}: подсказки — {how}"));
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::SystemTime;

    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-kimi-version")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Бинарник-заглушка `<d>/bin/kimi[.exe]` с содержимым `body`.
    fn fake_exe(d: &Path, body: &str) -> PathBuf {
        let f = d
            .join("bin")
            .join(format!("kimi{}", std::env::consts::EXE_SUFFIX));
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, body).unwrap();
        f
    }

    fn v(a: u64, b: u64, c: u64) -> Version {
        Version([a, b, c])
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn parse_first_xyz() {
        let p = super::parse_first_xyz;
        assert_eq!(p("2.9.0"), Some(v(2, 9, 0)));
        assert_eq!(p("kimi, version 2.8.1\n"), Some(v(2, 8, 1)));
        assert_eq!(p("Kimi Code v2.10.3 (build 1.2)"), Some(v(2, 10, 3)));
        assert_eq!(p("kimi 2.9.0-rc.1"), Some(v(2, 9, 0)));
        assert_eq!(p("версия 2.9.0."), Some(v(2, 9, 0)));
        // первое — не предыдущее частичное совпадение: 1.2.3.4 и 12.3 пропускаются
        assert_eq!(p("ip 1.2.3.4, kimi 3.0.1"), Some(v(3, 0, 1)));
        assert_eq!(p("x.2.9.0 и 4.5.6"), Some(v(4, 5, 6)));
        assert_eq!(p("2.9"), None);
        assert_eq!(p(""), None);
        assert_eq!(p("99999999999999999999.1.1"), None);
        assert_eq!(v(2, 9, 0).to_string(), "2.9.0");
        assert!(v(2, 10, 0) > v(2, 9, 9) && v(3, 0, 0) > v(2, 99, 99));
    }

    /// Ключ кэша — путь, размер и mtime: совпал — версия из кэша без пробы; другой путь, размер
    /// или mtime — проба и новый кэш; `known` верит только совпавшему ключу.
    #[test]
    fn cache_key_exe_size_mtime() {
        let d = dir("key");
        let home = d.join("home");
        let exe = fake_exe(&d, "kimi-1");
        let calls = Cell::new(0);
        let run = |_: &Path, _: Instant| {
            calls.set(calls.get() + 1);
            Ok("kimi 2.9.0\n".to_string())
        };
        let r = || refresh_with(&home, Some(exe.clone()), far(), 1000, &run, &|_| {});
        assert_eq!(r(), Some(v(2, 9, 0)));
        assert_eq!(calls.get(), 1);
        let c: KimiVersion =
            serde_json::from_str(&std::fs::read_to_string(path(&home)).unwrap()).unwrap();
        let (size, mtime) = key_of(&exe).unwrap();
        assert_eq!(
            c,
            KimiVersion {
                exe: exe.clone(),
                size,
                mtime,
                version: "2.9.0".into(),
                checked_at: 1000,
            }
        );
        assert_eq!(r(), Some(v(2, 9, 0)));
        assert_eq!(calls.get(), 1, "ключ совпал — без пробы");
        assert_eq!(known(&home), Some(v(2, 9, 0)));
        // другой путь (тот же размер и mtime не важны) — проба
        let other = d.join("kimi-copy");
        std::fs::copy(&exe, &other).unwrap();
        refresh_with(&home, Some(other), far(), 1000, &run, &|_| {});
        assert_eq!(calls.get(), 2);
        // кэш с чужим размером — `known` не верит
        let mut c2: KimiVersion =
            serde_json::from_str(&std::fs::read_to_string(path(&home)).unwrap()).unwrap();
        c2.size += 1;
        cache::write_json_file(&path(&home), &c2).unwrap();
        assert_eq!(known(&home), None);
        // mtime другой — тоже
        c2.size -= 1;
        c2.mtime += 1;
        cache::write_json_file(&path(&home), &c2).unwrap();
        assert_eq!(known(&home), None);
        c2.mtime -= 1;
        cache::write_json_file(&path(&home), &c2).unwrap();
        assert_eq!(known(&home), Some(v(2, 9, 0)));
        // нет бинарника — неизвестно, кэш не трогается
        assert_eq!(refresh_with(&home, None, far(), 1000, &run, &|_| {}), None);
        assert_eq!(calls.get(), 2);
    }

    /// Бинарник заменён (размер и mtime другие) — `known` до старта говорит «неизвестно»,
    /// `refresh` пробует снова и пишет новую версию; не разобранная версия — пусто в кэше, повтор
    /// пробы — только через сутки или после новой замены; причина — в журнале.
    #[test]
    fn refresh_after_binary_change() {
        let d = dir("change");
        let home = d.join("home");
        let exe = fake_exe(&d, "old");
        let out = std::cell::RefCell::new(Ok::<_, String>("2.8.1".to_string()));
        let calls = Cell::new(0);
        let run = |_: &Path, _: Instant| {
            calls.set(calls.get() + 1);
            out.borrow().clone()
        };
        let logs = std::cell::RefCell::new(Vec::<String>::new());
        let log = |m: &str| logs.borrow_mut().push(m.to_string());
        let r = |now: u64| refresh_with(&home, Some(exe.clone()), far(), now, &run, &log);
        assert_eq!(r(100), Some(v(2, 8, 1)));
        // новая версия Kimi: другой размер и mtime
        std::fs::write(&exe, "new binary, longer").unwrap();
        let t = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&exe)
            .unwrap()
            .set_modified(t)
            .unwrap();
        assert_eq!(known(&home), None, "до старта — неизвестно");
        *out.borrow_mut() = Ok("Kimi Code 2.9.0".into());
        assert_eq!(r(200), Some(v(2, 9, 0)));
        assert_eq!(calls.get(), 2);
        assert_eq!(known(&home), Some(v(2, 9, 0)));
        // проба не дала версии: кэш с пустой версией, строка в журнал; повтор — через сутки
        std::fs::write(&exe, "broken").unwrap();
        *out.borrow_mut() = Err("не ответил за 5 с".into());
        assert_eq!(r(300), None);
        assert_eq!(calls.get(), 3);
        let c: KimiVersion =
            serde_json::from_str(&std::fs::read_to_string(path(&home)).unwrap()).unwrap();
        assert_eq!((c.version.as_str(), c.checked_at), ("", 300));
        assert!(
            logs.borrow()
                .iter()
                .any(|l| l.contains("--version» не ответил за 5 с")),
            "{:?}",
            logs.borrow()
        );
        assert_eq!(r(300 + UNKNOWN_RETRY.as_secs() - 1), None);
        assert_eq!(calls.get(), 3, "до суток — без пробы");
        *out.borrow_mut() = Ok("help text without version".into());
        assert_eq!(r(300 + UNKNOWN_RETRY.as_secs()), None);
        assert_eq!(calls.get(), 4);
        assert!(
            logs.borrow().iter().any(|l| l.contains("нет X.Y.Z")),
            "{:?}",
            logs.borrow()
        );
    }

    /// Пробу запускает только `refresh` (`session-start`): `known` при несовпавшем ключе кэш не
    /// трогает и `kimi` не запускает (у него нет пробы вовсе); `decide` у прочих хуков — без
    /// пробы и без записи кэша.
    #[test]
    fn only_session_start_probes() {
        let d = dir("probe");
        let home = d.join("home");
        let exe = fake_exe(&d, "v1");
        let run = |_: &Path, _: Instant| Ok("2.9.0".to_string());
        refresh_with(&home, Some(exe.clone()), far(), 10, &run, &|_| {});
        let before = std::fs::read_to_string(path(&home)).unwrap();
        std::fs::write(&exe, "v2 longer").unwrap();
        assert_eq!(known(&home), None);
        assert_eq!(std::fs::read_to_string(path(&home)).unwrap(), before);
        // прочие хуки: `decide` без пробы (бинарник-заглушка не запускается) и без записи кэша;
        // корень проекта — каталог теста (журнал не уходит в репозиторий)
        std::fs::create_dir_all(d.join(".zeroaimemory")).unwrap();
        let env = |kind: Kind| {
            let mut e = Env::new(kind, Agent::Kimi, Instant::now(), d.clone(), home.clone());
            e.budget = 10_000;
            e
        };
        for k in [
            Kind::PreTool,
            Kind::Prompt,
            Kind::Checkpoint,
            Kind::PostTool,
        ] {
            assert!(!decide(&env(k), Some("s")), "{k:?}");
        }
        assert_eq!(std::fs::read_to_string(path(&home)).unwrap(), before);
        // не Kimi — `false` и у `session-start`, без пробы
        let claude = Env::new(
            Kind::SessionStart,
            Agent::Claude,
            Instant::now(),
            d.clone(),
            home.clone(),
        );
        assert!(!decide(&claude, Some("s")));
        assert_eq!(std::fs::read_to_string(path(&home)).unwrap(), before);
    }

    /// Таблица включения: 2.8.1 и «неизвестно» — выключено; не ниже порога — включено; порога нет
    /// или `ZAM_KIMI_INJECT=0` — выключено.
    #[test]
    fn inject_enabled_table() {
        let min = Some([2, 9, 0]);
        let (k281, k290, k2100, k300) = (v(2, 8, 1), v(2, 9, 0), v(2, 10, 0), v(3, 0, 0));
        assert!(!inject_enabled(Some(&k281), min, false));
        assert!(!inject_enabled(None, min, false));
        assert!(inject_enabled(Some(&k290), min, false));
        assert!(inject_enabled(Some(&k2100), min, false));
        assert!(inject_enabled(Some(&k300), min, false));
        assert!(!inject_enabled(Some(&k290), min, true));
        assert!(!inject_enabled(Some(&k300), None, false));
        assert!(!inject_enabled(None, None, true));
        // до живой проверки (§14.4) порога нет
        assert_eq!(KIMI_INJECT_MIN, None);
        let off = crate::cmd::update::auto::switched_off;
        assert!(off("0") && off(" OFF ") && off("False") && off("no"));
        assert!(!off("1") && !off("") && !off("on"));
    }

    /// Предок `kimi` с exe `kimi[.exe]` — его путь; имя exe другое (pid сменил владельца) или
    /// предок дальше трёх поколений — запасной путь `<kimi_home>/bin`; нет и его — `None`.
    #[test]
    fn locate_prefers_kimi_ancestor() {
        let d = dir("locate");
        let real = fake_exe(&d.join("app"), "kimi");
        let other = d.join("python.exe");
        std::fs::write(&other, "x").unwrap();
        let kh = d.join("kimi-home");
        let p = |pid: u32, name: &str| Proc {
            pid,
            name: name.into(),
        };
        let exe_of = |p: &Proc| match p.pid {
            7 => Some(real.clone()),
            8 => Some(other.clone()),
            _ => None,
        };
        let chain = [p(1, "bash"), p(7, "kimi")];
        assert_eq!(locate_with(&chain, &exe_of, &kh), Some(real.clone()));
        assert_eq!(locate_with(&[p(8, "kimi")], &exe_of, &kh), None);
        let far_chain = [p(1, "a"), p(2, "b"), p(3, "c"), p(7, "kimi")];
        assert_eq!(locate_with(&far_chain, &exe_of, &kh), None);
        let fallback = fake_exe(&kh, "kimi");
        assert_eq!(locate_with(&[p(8, "kimi")], &exe_of, &kh), Some(fallback));
    }
}
