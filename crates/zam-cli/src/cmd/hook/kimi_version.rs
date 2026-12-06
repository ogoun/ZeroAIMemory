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
//!   [`PROBE_TIMEOUT`], но не дольше половины остатка срока HTTP хука (review T9 Minor 3:
//!   зависшая проба не съедает бюджет дайджеста); версия — первое `X.Y.Z` вывода
//!   ([`parse_first_xyz`]). Неуспешный выход, полный срок, нет `X.Y.Z` — кэш с пустой версией
//!   («неизвестно», причина — в `hooks.log`); повтор пробы — после смены бинарника или через
//!   [`UNKNOWN_RETRY`] **[решение исполнителя M8.10]**: иначе зависающая проба удлиняла бы каждый
//!   старт сессии на 5 с. Срок, урезанный бюджетом хука, вышел (или его нет) — без кэша, повтор
//!   на следующем старте **[решение исполнителя M8.10]**: первый запуск нового бинарника бывает
//!   медленным (антивирус), сутки без доставки после каждого обновления Kimi — дороже.
//! - **Прочие хуки** ([`known`]) — только чтение: ключ сверяется `stat` пути из кэша; бинарник
//!   заменён — «неизвестно» до следующего старта.
//! - **Включение** ([`inject_enabled`]): версия известна, порог задан, версия не ниже порога и
//!   [`zam_core::KIMI_INJECT_ENV`] не выключает (`0`, `false`, `no`, `off`). Решение хука —
//!   [`decide`] (поле `Env::inject`). `session-start` закрепляет его за сессией (поле
//!   `kimi_inject` показанного сессии — версия, при которой доставка включена) и пишет в
//!   `hooks.log` раз за сессию: «Kimi X.Y.Z: подсказки — с результатом инструмента» или «… — со
//!   следующим запросом». `post-tool` вставляет, только если решение сессии и кэш версии
//!   совпадают (review T9 Minor 4): кэш общий для установок Kimi, а сессия старого Kimi ответ
//!   `PostToolUse` не читает — снятые с очереди подсказки пропали бы.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zam_core::probe::ProbeError;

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

/// Проба `<exe> --version` до `until`: вывод (stdout) при успешном выходе, иначе причина
/// ([`ProbeError`]; неуспешный выход — [`ProbeError::Exit`], review T9 Minor 7).
fn probe(exe: &Path, until: Instant) -> Result<String, ProbeError> {
    use zam_core::probe::{PROBE_OUT_MAX, output_until, version_command};
    let (status, out) = output_until(version_command(exe, &[]), until, &|| false, PROBE_OUT_MAX)?;
    if !status.success() {
        return Err(ProbeError::Exit(status));
    }
    Ok(out)
}

/// Версия Kimi Code для `session-start` (см. модуль): ключ кэша совпал — версия из него, иначе
/// проба `kimi --version` не дольше `limit` и новый кэш. Строки журнала — в `log`.
pub fn refresh(home: &Path, limit: Duration, log: &dyn Fn(&str)) -> Option<Version> {
    refresh_with(
        home,
        locate(home),
        limit,
        super::tasks::now_secs(),
        &probe,
        log,
    )
}

/// [`refresh`] с найденным бинарником `exe`, моментом `now` (с от эпохи) и пробой `run`. Срок
/// `limit` короче [`PROBE_TIMEOUT`] урезан бюджетом хука: его срыв и нулевой срок — без кэша,
/// повтор на следующем старте (см. модуль).
fn refresh_with(
    home: &Path,
    exe: Option<PathBuf>,
    limit: Duration,
    now: u64,
    run: &dyn Fn(&Path, Instant) -> Result<String, ProbeError>,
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
    let again = "повтор на следующем старте";
    if limit.is_zero() {
        log(&format!(
            "версия Kimi: на пробу «{} --version» не осталось срока хука — {again}",
            exe.display()
        ));
        return None;
    }
    let version = match run(&exe, Instant::now() + limit) {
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
        Err(e @ ProbeError::Timeout(_)) if limit < PROBE_TIMEOUT => {
            log(&format!(
                "версия Kimi: «{} --version» {e} (срок урезан бюджетом хука) — {again}",
                exe.display()
            ));
            return None;
        }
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

/// Решение хука о доставке с результатом инструмента (`Env::inject`, см. модуль) по порогу
/// [`inject_min`] и выключателю [`env_off`] ([`decide_with`]).
pub fn decide(env: &Env, session: Option<&str>) -> bool {
    decide_with(env, session, inject_min(), env_off())
}

/// [`decide`] с порогом `min` и выключателем `off`: только Kimi Code. `session-start` — проба
/// версии ([`refresh`], и когда порога нет: кэш нужен проверке §14.4) не дольше половины
/// остатка срока HTTP, решение — за сессией и строкой в `hooks.log` ([`pin`]); `post-tool` —
/// решение сессии и [`known`] совпадают (порога нет, переменная выключает, нет сессии — без
/// чтения файлов); прочие хуки — `false`.
fn decide_with(env: &Env, session: Option<&str>, min: Option<[u64; 3]>, off: bool) -> bool {
    if env.agent != Agent::Kimi {
        return false;
    }
    match env.kind {
        Kind::SessionStart => {
            let limit = PROBE_TIMEOUT.min(env.http_left().unwrap_or_default() / 2);
            let v = refresh(&env.home, limit, &|m| env.log(m));
            let on = inject_enabled(v.as_ref(), min, off);
            if let Some(id) = session {
                pin(env, id, v.as_ref(), on);
            }
            on
        }
        Kind::PostTool => {
            let Some(id) = session.filter(|_| min.is_some() && !off) else {
                return false;
            };
            let Some(pinned) = cache::read_shown(env, id).kimi_inject else {
                return false;
            };
            known(&env.home)
                .is_some_and(|v| v.to_string() == pinned && inject_enabled(Some(&v), min, false))
        }
        _ => false,
    }
}

/// Решение старта — за сессией `session` (review T9 Minor 4): поле `kimi_inject` показанного
/// сессии — версия, при которой доставка включена (выключена — нет поля); строка решения в
/// `hooks.log` — раз за сессию (ключ `kimi_inject:<версия>:<решение>` в показанном: другое
/// решение той же сессии — новая строка).
fn pin(env: &Env, session: &str, v: Option<&Version>, on: bool) {
    let ver = v.map_or_else(|| "(версия неизвестна)".to_string(), Version::to_string);
    let key = format!("kimi_inject:{ver}:{on}");
    let pinned = v.filter(|_| on).map(Version::to_string);
    let mut sh = cache::read_shown(env, session);
    let fresh = !sh.shown.contains(&key);
    if !fresh && sh.kimi_inject == pinned {
        return;
    }
    if fresh {
        sh.shown.push(key);
    }
    sh.kimi_inject = pinned;
    cache::write_shown(env, session, &sh);
    if !fresh {
        return;
    }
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

    /// Полный срок пробы (не урезан бюджетом хука).
    fn full() -> Duration {
        PROBE_TIMEOUT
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
        let r = || refresh_with(&home, Some(exe.clone()), full(), 1000, &run, &|_| {});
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
        refresh_with(&home, Some(other), full(), 1000, &run, &|_| {});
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
        assert_eq!(refresh_with(&home, None, full(), 1000, &run, &|_| {}), None);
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
        // `Err` — срок пробы, вышедший у `kimi --version`
        let out = std::cell::RefCell::new(Ok::<_, Duration>("2.8.1".to_string()));
        let calls = Cell::new(0);
        let run = |_: &Path, _: Instant| {
            calls.set(calls.get() + 1);
            out.borrow().clone().map_err(ProbeError::Timeout)
        };
        let logs = std::cell::RefCell::new(Vec::<String>::new());
        let log = |m: &str| logs.borrow_mut().push(m.to_string());
        let r = |now: u64| refresh_with(&home, Some(exe.clone()), full(), now, &run, &log);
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
        *out.borrow_mut() = Err(PROBE_TIMEOUT);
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

    /// Review T9 Minor 3: срок, урезанный бюджетом хука, вышел — версия неизвестна, но кэш не
    /// пишется (повтор на следующем старте, а не через сутки); нулевой срок — без пробы; успех
    /// за урезанный срок — кэш как обычно; полный срок вышел — «неизвестно» в кэше.
    #[test]
    fn capped_probe_timeout_retries_next_start() {
        let d = dir("capped");
        let home = d.join("home");
        let exe = fake_exe(&d, "slow");
        let out = std::cell::RefCell::new(Err::<String, _>(Duration::from_millis(800)));
        let calls = Cell::new(0);
        let run = |_: &Path, _: Instant| {
            calls.set(calls.get() + 1);
            out.borrow().clone().map_err(ProbeError::Timeout)
        };
        let logs = std::cell::RefCell::new(Vec::<String>::new());
        let log = |m: &str| logs.borrow_mut().push(m.to_string());
        let r = |limit: Duration| refresh_with(&home, Some(exe.clone()), limit, 50, &run, &log);
        let capped = Duration::from_millis(800);
        assert_eq!(r(capped), None);
        assert_eq!(calls.get(), 1);
        assert!(!path(&home).exists(), "урезанный срок — без кэша");
        assert!(
            logs.borrow()
                .iter()
                .any(|l| l.contains("(срок урезан бюджетом хука) — повтор на следующем старте")),
            "{:?}",
            logs.borrow()
        );
        // нет срока — проба не запускается
        assert_eq!(r(Duration::ZERO), None);
        assert_eq!(calls.get(), 1);
        assert!(!path(&home).exists());
        assert!(
            logs.borrow()
                .iter()
                .any(|l| l.contains("не осталось срока хука")),
            "{:?}",
            logs.borrow()
        );
        // ответ уложился в урезанный срок — версия в кэше
        *out.borrow_mut() = Ok("kimi 2.9.0".into());
        assert_eq!(r(capped), Some(v(2, 9, 0)));
        assert_eq!(known(&home), Some(v(2, 9, 0)));
        // полный срок вышел — «неизвестно» в кэше (повтор через сутки)
        std::fs::write(&exe, "hung, longer").unwrap();
        *out.borrow_mut() = Err(PROBE_TIMEOUT);
        assert_eq!(r(full()), None);
        assert_eq!(calls.get(), 3);
        let c: KimiVersion =
            serde_json::from_str(&std::fs::read_to_string(path(&home)).unwrap()).unwrap();
        assert_eq!(c.version, "");
    }

    /// Пробу запускает только `refresh` (`session-start`): `known` при несовпавшем ключе кэш не
    /// трогает и `kimi` не запускает (у него нет пробы вовсе); `decide` у прочих хуков (с порогом:
    /// `post-tool` доходит до `known`, review T9 Minor 5) — без пробы и без записи кэша.
    #[test]
    fn only_session_start_probes() {
        let d = dir("probe");
        let home = d.join("home");
        let exe = fake_exe(&d, "v1");
        let run = |_: &Path, _: Instant| Ok("2.9.0".to_string());
        refresh_with(&home, Some(exe.clone()), full(), 10, &run, &|_| {});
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
        // старт сессии закрепил доставку: `post-tool` сверяет её с кэшем (`known`)
        let pinned = cache::Shown {
            kimi_inject: Some("2.9.0".into()),
            ..cache::Shown::default()
        };
        cache::write_shown(&env(Kind::PostTool), "s", &pinned);
        let min = Some([2, 9, 0]);
        for k in [
            Kind::PreTool,
            Kind::Prompt,
            Kind::Checkpoint,
            Kind::PostTool,
        ] {
            assert!(!decide(&env(k), Some("s")), "{k:?}");
            assert!(!decide_with(&env(k), Some("s"), min, false), "{k:?}");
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

    /// Review T9 Minor 4: `post-tool` вставляет, только когда решение старта сессии и кэш версии
    /// совпадают (кэш общий для установок Kimi); старт закрепляет решение и пишет строку журнала
    /// раз за сессию, другое решение — новой строкой.
    #[test]
    fn post_tool_follows_session_pin() {
        let d = dir("pin");
        let home = d.join("home");
        let run = |_: &Path, _: Instant| Ok("2.9.0".to_string());
        refresh_with(&home, Some(fake_exe(&d, "kimi")), full(), 10, &run, &|_| {});
        std::fs::create_dir_all(d.join(".zeroaimemory")).unwrap();
        let env = |kind: Kind| Env::new(kind, Agent::Kimi, Instant::now(), d.clone(), home.clone());
        let (start, post) = (env(Kind::SessionStart), env(Kind::PostTool));
        let min = Some([2, 9, 0]);
        let log = || std::fs::read_to_string(start.log_path()).unwrap_or_default();
        let on_line = "Kimi 2.9.0: подсказки — с результатом инструмента";
        // решения за сессией нет (старт до M8.10) — без вставки, хотя кэш говорит 2.9.0
        assert!(!decide_with(&post, Some("s"), min, false));
        // старт включил доставку: решение — за сессией, строка журнала — одна
        pin(&start, "s", Some(&v(2, 9, 0)), true);
        pin(&start, "s", Some(&v(2, 9, 0)), true);
        assert_eq!(
            cache::read_shown(&start, "s").kimi_inject.as_deref(),
            Some("2.9.0")
        );
        assert_eq!(log().matches(on_line).count(), 1, "{}", log());
        assert!(decide_with(&post, Some("s"), min, false));
        assert!(!decide_with(&post, Some("s"), min, true));
        assert!(!decide_with(&post, Some("s"), None, false));
        assert!(!decide_with(&post, None, min, false));
        // сессия старого Kimi: старт выключил доставку — без вставки при том же кэше
        pin(&start, "old", Some(&v(2, 8, 1)), false);
        assert_eq!(cache::read_shown(&start, "old").kimi_inject, None);
        assert!(!decide_with(&post, Some("old"), min, false));
        // решение старта — при другой версии, чем в кэше сейчас, — без вставки
        let mut sh = cache::read_shown(&start, "s");
        sh.kimi_inject = Some("2.10.0".into());
        cache::write_shown(&start, "s", &sh);
        assert!(!decide_with(&post, Some("s"), min, false));
        // новый старт той же сессии выключил доставку — решение снято, строка — новая
        pin(&start, "s", Some(&v(2, 9, 0)), false);
        assert_eq!(cache::read_shown(&start, "s").kimi_inject, None);
        assert!(
            log().contains("Kimi 2.9.0: подсказки — со следующим запросом"),
            "{}",
            log()
        );
        assert_eq!(log().matches(on_line).count(), 1, "{}", log());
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
