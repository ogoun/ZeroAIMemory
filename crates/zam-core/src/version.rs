//! Версии ZeroAIMemory и заголовки версий клиента и сервера (M8.9 §3, §6.1). Один код у сервера
//! (проверка выпусков, `X-Zam-Version`, учёт клиентов) и клиента `zam` (`X-Zam-Client`,
//! самообновление); без внешних зависимостей.
//!
//! - **Разбор** ([`parse`]) — `X.Y.Z[-pre][ (sha)]`: ведущее `v` тега выпуска снимается, хвост —
//!   git-хэш в скобках из `[0-9a-f]` (`zam --version` — `0.0.33-m8.9 (abc123)`) или `(unknown)`
//!   сборки без git (запасной хвост `build.rs`) — отбрасывается и в сравнении не участвует. Ядро —
//!   три числа из цифр ASCII; `pre` — непустые части через `.` из букв и цифр ASCII и `-` (как у
//!   semver); прочее — `None`.
//! - **Порядок** ([`Version`]: `Ord`) — ядро числами; версия без `pre` старше той же с `pre`;
//!   `pre` — по частям через `.`, при равном начале больше частей — старше; часть — естественным
//!   порядком: `m10` > `m9`, `m8.10` > `m8.9`, часть без числа — строкой (`rc` > `beta`).
//! - **Подмена версии в тестах** ([`running`], решение R1 этапа) — только в отладочной сборке.
//! - **Заголовки** — [`CLIENT_HEADER`] (`zam/<версия> (<платформа>)`), [`VERSION_HEADER`],
//!   [`SHA256_HEADER`]; платформа сборки — [`PLATFORM`].

use std::cmp::Ordering;
use std::fmt;

/// Заголовок запроса клиента `zam`: `zam/<версия> (<платформа>)` ([`client_header_value`]).
/// Имена — в нижнем регистре, как их хранит `http::HeaderMap`.
pub const CLIENT_HEADER: &str = "x-zam-client";

/// Заголовок каждого ответа сервера: его версия (`X-Zam-Version: 0.0.33-m8.9`).
pub const VERSION_HEADER: &str = "x-zam-version";

/// Заголовок ответа раздачи `zam`: SHA-256 файла, hex.
pub const SHA256_HEADER: &str = "x-zam-sha256";

/// Подмена версии в отладочной сборке ([`running`]). Пробы `--version` чужих exe ставят процессу
/// `env_remove(TEST_VERSION_ENV)`, иначе подмена тестов перекрыла бы версию пробуемого файла.
pub const TEST_VERSION_ENV: &str = "ZAM_TEST_VERSION";

/// Платформа сборки — имя комплекта и раздачи `zam` (`/downloads/zam/<платформа>`).
#[cfg(all(windows, target_arch = "x86_64"))]
pub const PLATFORM: &str = "windows-x64";

/// Платформа сборки — имя комплекта и раздачи `zam` (`/downloads/zam/<платформа>`).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const PLATFORM: &str = "linux-x64";

/// Платформа сборки вне выпускаемых — **[решение исполнителя M8.9]**: `unknown`, а не ближайшая
/// из выпускаемых: раздачи с таким именем нет, и самообновление не заменит `zam` файлом чужой
/// платформы.
#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
pub const PLATFORM: &str = "unknown";

/// Предел длины значения [`CLIENT_HEADER`], символов, и платформы в нём — **[решение исполнителя
/// M8.9]**: сервер хранит версии клиентов в памяти (до 512 машин), длинное значение — отказ.
const CLIENT_HEADER_MAX_CHARS: usize = 128;
const PLATFORM_MAX_CHARS: usize = 32;

/// Версия `X.Y.Z[-pre]`. Порядок — см. модуль; он полный и согласован с `Eq`: разные `pre`,
/// естественно равные (`m08` и `m8`), различаются сравнением строк.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => pre_natural(a, b).then_with(|| a.cmp(b)),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        match &self.pre {
            Some(pre) => write!(f, "-{pre}"),
            None => Ok(()),
        }
    }
}

/// Версия из `X.Y.Z[-pre][ (sha)]` с необязательным ведущим `v`; пробелы по краям допустимы.
/// `None` — не версия: нет трёх чисел ядра, пустой или неверный `pre`, `+build`, хвост — не
/// git-хэш в скобках (`(` + `[0-9a-f]+` + `)`, D01 M8.10 §11) и не `(unknown)` — хвост сборки без
/// git и `ZAM_GIT_SHA` (`build.rs` сервера и клиента; решение контроллера M8.10, задача 2).
pub fn parse(s: &str) -> Option<Version> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let (head, tail) = s.split_once(' ').unwrap_or((s, ""));
    let tail = tail.trim();
    if !tail.is_empty() {
        let sha = tail.strip_prefix('(')?.strip_suffix(')')?;
        let hex = !sha.is_empty() && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !hex && sha != "unknown" {
            return None;
        }
    }
    let (core, pre) = match head.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (head, None),
    };
    let mut nums = core.split('.').map(core_number);
    let (major, minor, patch) = (nums.next()??, nums.next()??, nums.next()??);
    if nums.next().is_some() {
        return None;
    }
    if let Some(pre) = pre {
        let part_ok =
            |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !pre.split('.').all(part_ok) {
            return None;
        }
    }
    Some(Version {
        major,
        minor,
        patch,
        pre: pre.map(str::to_string),
    })
}

/// Число ядра: только цифры ASCII (`u64::from_str` принял бы и `+1`), в пределах `u64`.
fn core_number(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Отрезок части `pre`: число (без ведущих нулей: длина, цифры) или текст. Числа младше текста,
/// как в semver; числа — по значению при любой длине (без переполнения).
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Run<'a> {
    Num(usize, &'a str),
    Text(&'a str),
}

/// Отрезки части: подряд идущие цифры и подряд идущие не-цифры. **[решение исполнителя M8.9]**:
/// часть «буквенный префикс + число» (`m10`) и часть без числа (`rc`) сравниваются ровно по
/// правилу задачи (префикс строкой, затем число; без числа — строкой), а часть с несколькими
/// числами (`a10b2`) — так же по каждому отрезку, а не строкой префикса `a10b`.
fn runs(part: &str) -> impl Iterator<Item = Run<'_>> {
    let mut rest = part;
    std::iter::from_fn(move || {
        let digit = rest.chars().next()?.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digit)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        Some(if digit {
            let n = run.trim_start_matches('0');
            Run::Num(n.len(), n)
        } else {
            Run::Text(run)
        })
    })
}

/// Естественный порядок `pre`: части через `.` по очереди, при равном начале больше частей —
/// старше. `Equal` возможен и у разных строк (`m08` и `m8`) — их различает вызывающий.
fn pre_natural(a: &str, b: &str) -> Ordering {
    let (mut pa, mut pb) = (a.split('.'), b.split('.'));
    loop {
        match (pa.next(), pb.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => match runs(x).cmp(runs(y)) {
                Ordering::Equal => {}
                o => return o,
            },
        }
    }
}

/// Версия работающей программы: `pkg_version` вызывающего (`env!("CARGO_PKG_VERSION")`).
///
/// Решение R1 этапа: в отладочной сборке — подмена для тестов обновления (одна сборка играет
/// «старую» и «новую» версию): [`TEST_VERSION_ENV`], если это версия, иначе первая строка
/// файла-спутника `<current_exe>.test-version` (`zam-server.exe.test-version`). Подмена читается
/// один раз на процесс, строка утекает один раз. В выпускной сборке — всегда `pkg_version`, без
/// чтения окружения и файлов.
pub fn running(pkg_version: &'static str) -> &'static str {
    #[cfg(debug_assertions)]
    {
        static OVERRIDE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
        let o = OVERRIDE.get_or_init(|| {
            let exe = std::env::current_exe().ok();
            test_override(|k| std::env::var(k).ok(), exe.as_deref())
                .map(|s| &*Box::leak(s.into_boxed_str()))
        });
        if let Some(o) = *o {
            return o;
        }
    }
    pkg_version
}

/// Подмена версии отладочной сборки: переменная [`TEST_VERSION_ENV`] из `get`, иначе первая
/// строка `<exe>.test-version`; BOM отбрасывается, значение проверяется [`parse`] (D01 M8.10
/// §11): пустое или «не версия» — как нет. Итог — канонический вид [`Version`] (без `v` и хвоста
/// в скобках) **[решение исполнителя M8.10]**: `zam --version` и `X-Zam-Client` подмены
/// разбираются так же, как у выпуска.
#[cfg(debug_assertions)]
fn test_override(
    get: impl Fn(&str) -> Option<String>,
    exe: Option<&std::path::Path>,
) -> Option<String> {
    let valid = |s: &str| parse(s.trim_start_matches('\u{feff}')).map(|v| v.to_string());
    if let Some(v) = get(TEST_VERSION_ENV).as_deref().and_then(valid) {
        return Some(v);
    }
    let mut side = exe?.as_os_str().to_owned();
    side.push(".test-version");
    let text = std::fs::read_to_string(side).ok()?;
    valid(text.lines().next()?)
}

/// Значение [`CLIENT_HEADER`]: `zam/<версия> (<платформа сборки>)`.
pub fn client_header_value(version: &str) -> String {
    format!("zam/{version} ({PLATFORM})")
}

/// Разбор [`CLIENT_HEADER`]: `(версия, платформа)`; версия — как её печатает [`Version`] (без
/// `v`). `None` — не `zam/<версия> (<платформа>)`, версия не разбирается, платформа пустая, не
/// из `[a-z0-9_-]` или длиннее 32 символов, значение длиннее 128 символов.
pub fn parse_client_header(v: &str) -> Option<(String, String)> {
    if v.chars().count() > CLIENT_HEADER_MAX_CHARS {
        return None;
    }
    let (version, platform) = v.strip_prefix("zam/")?.split_once(' ')?;
    let platform = platform.strip_prefix('(')?.strip_suffix(')')?;
    let platform_ok = !platform.is_empty()
        && platform.chars().count() <= PLATFORM_MAX_CHARS
        && platform
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !platform_ok {
        return None;
    }
    Some((parse(version)?.to_string(), platform.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    fn v(s: &str) -> Version {
        parse(s).unwrap_or_else(|| panic!("версия {s:?} не разобрана"))
    }

    #[test]
    fn version_order_core_pre_natural() {
        // случаи задачи
        assert!(v("0.0.33-m8.9") > v("0.0.32-m8.8.3"));
        assert!(v("0.0.33") > v("0.0.33-m8.9"));
        assert!(v("0.0.33-m10") > v("0.0.33-m9"));
        assert!(v("0.0.33-m8.10") > v("0.0.33-m8.9"));
        assert_eq!(v("0.0.33-m8.9 (abc123)"), v("0.0.33-m8.9"));
        assert_eq!(
            v("0.0.33-m8.9 (abc123)").cmp(&v("0.0.33-m8.9")),
            Ordering::Equal
        );
        assert_eq!(v("v0.0.33-m8.9"), v("0.0.33-m8.9"));
        assert_eq!(
            v("0.0.33-m8.9"),
            Version {
                major: 0,
                minor: 0,
                patch: 33,
                pre: Some("m8.9".into())
            }
        );
        // ядро — числами, а не строкой
        assert!(v("0.0.10") > v("0.0.9"));
        assert!(v("0.10.0") > v("0.9.99"));
        assert!(v("1.0.0-m1") > v("0.99.99"));
        // pre: при равном начале больше частей — старше; часть без числа — строкой
        assert!(v("0.0.32-m8.8.3") > v("0.0.32-m8.8"));
        assert!(v("0.0.32-m8.8") > v("0.0.32-m8"));
        assert!(v("1.0.0-rc") > v("1.0.0-beta"));
        assert!(v("1.0.0-rc1") > v("1.0.0-rc"));
        assert!(v("1.0.0-rc.10") > v("1.0.0-rc.2"));
        // число внутри части — тоже естественно
        assert!(v("1.0.0-a10b2") > v("1.0.0-a9b2"));
        // Display — `X.Y.Z[-pre]`, без `v` и хвоста
        assert_eq!(v(" v0.0.33-m8.9  (abc123) ").to_string(), "0.0.33-m8.9");
        assert_eq!(v("0.0.33").to_string(), "0.0.33");
        // ведущие нули: естественно равны, но версии разные — порядок их различает
        let (a, b) = (v("1.0.0-m08"), v("1.0.0-m8"));
        assert_ne!(a, b);
        assert_ne!(a.cmp(&b), Ordering::Equal);
        for x in [&a, &b] {
            assert!(*x > v("1.0.0-m7") && *x < v("1.0.0-m9"));
        }
    }

    /// Порядок полный и согласован с `Eq`: антисимметрия, транзитивность, `Equal` ⇔ `==`.
    #[test]
    fn version_order_total_and_consistent_with_eq() {
        let sorted = [
            "0.0.9",
            "0.0.32-m8",
            "0.0.32-m8.8",
            "0.0.32-m8.8.3",
            "0.0.32",
            "0.0.33-1",
            "0.0.33-a10b2",
            "0.0.33-beta",
            "0.0.33-m",
            "0.0.33-m007",
            "0.0.33-m07",
            "0.0.33-m7",
            "0.0.33-m8.9",
            "0.0.33-m8.10",
            "0.0.33-m9",
            "0.0.33-m10",
            "0.0.33-rc-1",
            "0.0.33",
            "0.1.0-m1",
            "1.0.0",
        ];
        let all: Vec<Version> = sorted.iter().map(|s| v(s)).collect();
        let mut shuffled = all.clone();
        shuffled.reverse();
        shuffled.sort();
        assert_eq!(shuffled, all);
        for a in &all {
            for b in &all {
                assert_eq!(a.cmp(b) == Ordering::Equal, a == b, "{a} {b}");
                assert_eq!(a.cmp(b), b.cmp(a).reverse(), "{a} {b}");
                assert_eq!(a.partial_cmp(b), Some(a.cmp(b)));
                for c in &all {
                    if a <= b && b <= c {
                        assert!(a <= c, "{a} {b} {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn version_parse_rejects() {
        for s in [
            "",
            " ",
            "v",
            "1.2",
            "a.b.c",
            "1.2.3-",
            "1.2.3.4",
            "1..3",
            "+1.2.3",
            "1.+2.3",
            "-1.2.3",
            "1.2.3-m8..9",
            "1.2.3-.m8",
            "1.2.3-m8.",
            "1.2.3-m8_9",
            "1.2.3-м8",
            "1.2.3+build",
            "1.2.3 abc",
            "1.2.3 (abc",
            "1.2.3(abc)",
            "1.2.3-m 8",
            "vv1.2.3",
            "V1.2.3",
            "99999999999999999999.0.0",
        ] {
            assert_eq!(parse(s), None, "{s:?}");
        }
    }

    #[test]
    fn client_header_roundtrip() {
        let h = client_header_value("0.0.33-m8.9");
        assert_eq!(h, format!("zam/0.0.33-m8.9 ({PLATFORM})"));
        assert_eq!(
            parse_client_header(&h),
            Some(("0.0.33-m8.9".to_string(), PLATFORM.to_string()))
        );
        assert_eq!(
            parse_client_header("zam/0.0.32-m8.8.3 (linux-x64)"),
            Some(("0.0.32-m8.8.3".to_string(), "linux-x64".to_string()))
        );
        // `v` у версии снимается, как в `parse`
        assert_eq!(
            parse_client_header("zam/v0.0.33 (windows-x64)"),
            Some(("0.0.33".to_string(), "windows-x64".to_string()))
        );
        let long = format!("zam/0.0.33 ({})", "x".repeat(40));
        for bad in [
            "",
            "zam/",
            "curl/8.4.0",
            "Zam/0.0.33 (linux-x64)",
            "zam/0.0.33",
            "zam/0.0.33 ()",
            "zam/0.0.33 (linux-x64",
            "zam/0.0.33 (linux x64)",
            "zam/0.0.33 (linux-x64) x",
            "zam/0.0.33 (abc) (linux-x64)",
            "zam/x.y.z (linux-x64)",
            "zam/0.0.33 (linux\u{7}x64)",
            &long,
        ] {
            assert_eq!(parse_client_header(bad), None, "{bad:?}");
        }
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(PLATFORM, "windows-x64");
        }
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(PLATFORM, "linux-x64");
        }
        // имена — в нижнем регистре, как их хранит `http::HeaderMap`
        assert_eq!(CLIENT_HEADER, "x-zam-client");
        assert_eq!(VERSION_HEADER, "x-zam-version");
        assert_eq!(SHA256_HEADER, "x-zam-sha256");
    }

    /// D01 (M8.10 §11): хвост версии — только git-хэш в скобках, `(` + `[0-9a-f]+` + `)`, или
    /// запасной хвост сборки без git `(unknown)` (решение контроллера M8.10, задача 2).
    #[test]
    fn version_tail_only_hex_in_parens() {
        assert_eq!(v("0.0.33 (abc)").to_string(), "0.0.33");
        assert_eq!(v("0.0.33-m8.9 (0123456789ab)").to_string(), "0.0.33-m8.9");
        assert_eq!(v("0.0.33 (unknown)").to_string(), "0.0.33");
        for s in [
            "0.0.33 (Unknown)",
            "0.0.33 (unknownx)",
            "0.0.33 (xyz)",
            "0.0.33 abc",
            "0.0.33 ()",
            "0.0.33 (a b)",
            "0.0.33 (ABC)",
            "0.0.33 (abc) (def)",
            "0.0.33 (abc",
        ] {
            assert_eq!(parse(s), None, "{s:?}");
        }
    }

    /// D01 (M8.10 §11): длина значения и платформы — одной мерой, символами.
    #[test]
    fn client_header_lengths_in_chars() {
        let p = "x".repeat(PLATFORM_MAX_CHARS);
        assert!(parse_client_header(&format!("zam/0.0.33 ({p})")).is_some());
        let p = "x".repeat(PLATFORM_MAX_CHARS + 1);
        assert!(parse_client_header(&format!("zam/0.0.33 ({p})")).is_none());
        let pre = "a".repeat(CLIENT_HEADER_MAX_CHARS - "zam/0.0.33- (x)".len());
        let h = format!("zam/0.0.33-{pre} (x)");
        assert_eq!(h.chars().count(), CLIENT_HEADER_MAX_CHARS);
        assert!(parse_client_header(&h).is_some());
        assert!(parse_client_header(&format!("zam/0.0.33-{pre}a (x)")).is_none());
    }

    /// Признак дочернего процесса [`running_env_override`].
    const CHILD_ENV: &str = "ZAM_TEST_VERSION_CHILD";

    /// Дочерняя половина [`running_env_override`]: запускает её только родитель (с [`CHILD_ENV`]
    /// и `--ignored`); без признака — явное падение, а не пустой успех (D01, M8.10 §11).
    #[test]
    #[ignore = "дочерняя половина running_env_override"]
    fn running_env_override_child() {
        if std::env::var_os(CHILD_ENV).is_none() {
            panic!(
                "дочерняя половина running_env_override: без {CHILD_ENV} не запускается — её \
                 запускает running_env_override"
            );
        }
        let want = if cfg!(debug_assertions) {
            "9.9.9-test"
        } else {
            "0.0.1"
        };
        let pkg: &'static str = "0.0.1";
        assert_eq!(running(pkg), want);
        // подмена прочитана один раз и одна на процесс; без подмены — строка вызывающего
        assert!(std::ptr::eq(running(pkg), running(pkg)));
        if !cfg!(debug_assertions) {
            assert_eq!(running("0.0.2"), "0.0.2");
        }
    }

    /// `running` в отладочной сборке берёт `ZAM_TEST_VERSION`, в выпуске — нет. Переменная
    /// ставится дочернему процессу (этот же тестовый exe, только его пропускаемая половина —
    /// `--ignored --exact`), окружение тестов не меняется; неуспех — с выводом ребёнка.
    #[test]
    fn running_env_override() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "version::tests::running_env_override_child",
                "--ignored",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, "1")
            .env(TEST_VERSION_ENV, " 9.9.9-test ")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "дочерний процесс: {}\n{text}\n{err}",
            out.status
        );
        assert!(
            text.contains("1 passed"),
            "дочерний тест не запущен:\n{text}\n{err}"
        );
    }

    /// Каталог юнит-теста под `target/test-tmp` рабочей копии; пересоздаётся.
    #[cfg(debug_assertions)]
    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-core-version")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(debug_assertions)]
    #[test]
    fn test_override_env_then_sidecar() {
        let no_env = |_: &str| None;
        let env =
            |val: &'static str| move |k: &str| (k == TEST_VERSION_ENV).then(|| val.to_string());
        let d = tmp("sidecar");
        let exe = d.join("zam-server.exe");
        let side = d.join("zam-server.exe.test-version");
        // нет ни переменной, ни файла
        assert_eq!(test_override(no_env, Some(&exe)), None);
        assert_eq!(test_override(no_env, None), None);
        // переменная
        assert_eq!(
            test_override(env(" 0.0.40-m9 "), Some(&exe)).as_deref(),
            Some("0.0.40-m9")
        );
        // файл-спутник: первая строка без пробелов и BOM
        std::fs::write(&side, "\u{feff} 0.0.41-m9.1 \r\nвторая строка\r\n").unwrap();
        assert_eq!(
            test_override(no_env, Some(&exe)).as_deref(),
            Some("0.0.41-m9.1")
        );
        // переменная сильнее файла; пустая переменная — как нет её
        assert_eq!(
            test_override(env("0.0.40-m9"), Some(&exe)).as_deref(),
            Some("0.0.40-m9")
        );
        assert_eq!(
            test_override(env("  "), Some(&exe)).as_deref(),
            Some("0.0.41-m9.1")
        );
        // пустая первая строка файла — подмены нет (следующие строки не читаются)
        std::fs::write(&side, " \n0.0.42\n").unwrap();
        assert_eq!(test_override(no_env, Some(&exe)), None);
    }

    /// D01 (M8.10 §11): подмена проверяется [`parse`] — «не версия» игнорируется (переменная —
    /// как нет её, дальше файл-спутник), годная — в каноническом виде [`Version`].
    #[cfg(debug_assertions)]
    #[test]
    fn test_override_checked_by_parse() {
        let no_env = |_: &str| None;
        let env =
            |val: &'static str| move |k: &str| (k == TEST_VERSION_ENV).then(|| val.to_string());
        let d = tmp("checked");
        let exe = d.join("zam.exe");
        let side = d.join("zam.exe.test-version");
        assert_eq!(test_override(env("мусор"), Some(&exe)), None);
        assert_eq!(test_override(env("0.0.40 x"), Some(&exe)), None);
        std::fs::write(&side, "0.0.41\n").unwrap();
        assert_eq!(
            test_override(env("latest"), Some(&exe)).as_deref(),
            Some("0.0.41")
        );
        std::fs::write(&side, "не версия\n").unwrap();
        assert_eq!(test_override(no_env, Some(&exe)), None);
        assert_eq!(
            test_override(env(" v0.0.40-m9 (abc123) "), Some(&exe)).as_deref(),
            Some("0.0.40-m9")
        );
    }
}
