//! Прокси агентов для передачи вверх (M9.1 §4.3, §10.1): посредник выходит к API через прокси
//! того агента, чей это запрос (решение владельца i:01M982E7M6EP4A0DJ6ZCFW1X45 rev2).
//!
//! | Агент | Источник |
//! |---|---|
//! | Claude Code | `env` в `<CLAUDE_CONFIG_DIR или ~/.claude>/settings.json` |
//! | Codex | `<CODEX_HOME или ~/.codex>/.env` |
//! | Kimi Code | `<KIMI_CODE_HOME или ~/.kimi-code>/.env` (как [`kimi_home`]) |
//!
//! - **Ключи Codex и Kimi Code** — `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY` в любом
//!   регистре; другие ключи файла не берутся и не хранятся. Каждый ключ — из `.env` агента, нет
//!   его там — из окружения посредника. Ключ в `.env` с пустым значением не задаёт прокси и
//!   закрывает только одноимённую переменную окружения: выбор продолжается со следующего ключа,
//!   поэтому пустой `HTTPS_PROXY` не отключает `ALL_PROXY`.
//! - **Регистр у Codex и Kimi Code [решение исполнителя M9.1]:** оба вида ключа в одном источнике —
//!   сильнее верхний (`HTTPS_PROXY` над `https_proxy`), повтор ключа в `.env` — сильнее последний.
//!   Для Codex это подтверждено по reqwest (`NoProxy::from_env` сначала читает `NO_PROXY`,
//!   <https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs>). Kimi Code использует httpx
//!   и `urllib.request.getproxies`, где одновременное присутствие регистров зависит от порядка
//!   окружения; детерминированный порядок здесь — явное правило посредника, а не заявленная
//!   совместимость httpx. Пустое значение в `.env` закрывает ключ и не даёт взять окружение;
//!   пустое значение из окружения после разбора — как отсутствующее (у reqwest пустой `NO_PROXY`
//!   тоже не даёт исключений).
//! - **Claude Code [решение контроллера M9.1]** — по документации Claude Code «Network
//!   configuration» (<https://code.claude.com/docs/en/network-config>, проверена 2026-12-07):
//!   - берутся только `https_proxy`, `HTTPS_PROXY`, `http_proxy`, `HTTP_PROXY`, `no_proxy`,
//!     `NO_PROXY`; `ALL_PROXY` не используется (в документации его нет — Claude Code с одним
//!     `ALL_PROXY`, например SOCKS от клиента вроде Clash, ходит напрямую, и посредник тоже);
//!   - прокси один для всех адресов (`https://` и `http://`) — первое непустое значение в порядке
//!     `https_proxy`, `HTTPS_PROXY`, `http_proxy`, `HTTP_PROXY`; `NO_PROXY` — первое непустое из
//!     `no_proxy`, `NO_PROXY`;
//!   - каждый ключ — из `env` настроек, нет его там — из окружения посредника; есть в `env`, пусть
//!     и пустой, — окружение для него не смотрится: Claude Code ставит `env` поверх окружения;
//!   - имена ключей в `env` и в окружении сравниваются как у переменных окружения ОС: в Linux и
//!     macOS — точно; в Windows — без учёта регистра, и из записей `env` с одним именем в разном
//!     регистре действует последняя в файле (Claude Code применяет `env` по порядку, и на Windows
//!     последняя затирает прежние). Поэтому на Windows порядок сводится к `HTTPS_PROXY`, затем
//!     `HTTP_PROXY`; `env` читается в порядке файла.
//! - **Каталоги агентов** (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `KIMI_CODE_HOME`; пустое значение —
//!   как нет) — из того же окружения `env`, что и ключи **[решение исполнителя M9.1]**: правило
//!   [`kimi_home`] и `init::codex_mcp::codex_home`, но без чтения окружения процесса — источник
//!   проверяется тестами в песочнице. Окружение посредника снимает [`process_env`].
//! - **[`proxy_for`]:** `https://` — `HTTPS_PROXY`, иначе `ALL_PROXY`; `http://` — `HTTP_PROXY`,
//!   иначе `ALL_PROXY` (у Claude Code [`AgentNet`] несёт один прокси в обоих ключах и без
//!   `ALL_PROXY`). Хост из `NO_PROXY` — напрямую: `*` — всё; `example.com`, `.example.com` и
//!   `*.example.com` — сам домен и его поддомены; `хост:порт` — только этот порт (без порта в
//!   адресе — 80 или 443); IP — точно; подсеть `10.0.0.0/8` — адреса IP из неё; элементы — через
//!   запятую или пробел. Регистр не важен.
//!   **Это явно обозначенное расширение, а не общий стандарт трёх клиентов** (сверено 2026-12-13):
//!   reqwest принимает CIDR и только одиночный `*` как wildcard; undici не принимает CIDR, а
//!   `*.example.com` у него исключает только поддомены, не сам домен; httpx 0.28.1 отличает
//!   `.example.com` от `example.com`, а обработка CIDR зависит от версии. Источники:
//!   <https://docs.rs/reqwest/latest/reqwest/struct.NoProxy.html>,
//!   <https://github.com/encode/httpx/blob/0.28.1/httpx/_utils.py>,
//!   <https://undici.nodejs.org/api/EnvHttpProxyAgent>. Единый список посредника не сужен, чтобы не
//!   ломать существующие настройки; несовпадение форм здесь зафиксировано вместо неверной ссылки
//!   «как у всех агентов».
//! - **`NO_PROXY` Claude Code — без добавки `zam proxy enable`** (§4.3, решение контроллера M9.1,
//!   перенос из задачи 3): `enable` пишет `127.0.0.1,localhost` в `env.no_proxy` и `env.NO_PROXY`
//!   настроек ([`ClaudeUndo`]; схема — `agents::claude`), прежние значения файла — в `saved`
//!   `agents.json`. Ключ `env` с нашим значением (`ours`) читается как прежнее значение
//!   пользователя (не было — ключа нет, берётся окружение посредника): иначе вышестоящий адрес на
//!   петле (свой шлюз пользователя на `127.0.0.1`) ложно шёл бы мимо прокси агента. Ключ,
//!   изменённый пользователем после включения, — как есть.
//! - **Только HTTP(S)-прокси** (`http://`, `https://`, без схемы — `http`). ureq ходит через
//!   HTTP-прокси туннелем `CONNECT` и к `https://`, и к `http://` (абсолютной формы запроса у ureq
//!   нет; §10.1). SOCKS (ureq собран без него) и неразбираемый адрес — отказ [`NetError`], маршрут
//!   отвечает 502 **[решение исполнителя M9.1, принято контроллером]**: запрос не уходит к API в
//!   обход прокси агента — прямой путь из сети, где агент ходит через прокси, раскрыл бы API
//!   настоящий адрес пользователя. Та же проверка ([`http_proxy`]) — у включения
//!   ([`unfit_proxy`]): агент с таким прокси не включается (решение контроллера M9.1
//!   i:01M9B5DQ71EPKADBGVHSW6BCAN).
//! - **[`NetCache`]** — для приёма: агент ureq ([`upstream::upstream_agent`]) на пару (агент,
//!   прокси), прокси — по вышестоящему адресу запроса.
//!   - Источник агента перечитывается, когда изменилась его отметка (время изменения, размер) и
//!     пока прошлое чтение было не позже [`MTIME_SLACK`] после времени изменения файла: запись той
//!     же длины в пределах грубого времени файловой системы отметку не меняет (рецензия задачи 2,
//!     M3; смена порта прокси — та же длина). Отметка берётся до чтения и не запоминается, если
//!     наличие файла по ней и при чтении разошлось (M11).
//!   - Нет файла — не сбой: значения из окружения. Сбой чтения (файл есть, но не читается,
//!     больше [`SOURCE_MAX`], не UTF-8, `settings.json` — не JSON) не запоминается: следующий
//!     запрос читает файл снова, до тех пор — последние значения, прочитанные из файла; их нет —
//!     только окружение, как без файла, **[решение исполнителя M9.1 по решению контроллера M9.1
//!     (задача 3): без ответа 502]**. Сбой — строка в журнале посредника один раз, пока не
//!     сменится его вид; восстановление — строкой «снова читается».
//!   - Значения прокси агента изменились — его прежние агенты ureq отбрасываются (идущие запросы
//!     дорабатывают на своих), в журнал — признаки «задано/нет».
//! - **Значения прокси не пишутся никуда:** `Debug` [`AgentNet`] — только «задано/нет», журнал и
//!   [`NetError`] — виды сбоев и пути файлов.
//!
//! [`kimi_home`]: crate::cmd::hook::kimi_home
use std::collections::HashMap;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use ureq::ProxyProtocol;
use ureq::http::Uri;

use super::agents_file::{AgentsFile, Stamp, file_stamp, json_why};
use super::log::log;
use super::paths::ProxyPaths;
use super::upstream;
use crate::cmd::hook::Agent;

/// Ключи прокси (верхний регистр); в источниках — в любом регистре.
const KEYS: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY"];
/// Переменные каталогов настроек агентов.
const DIR_VARS: [&str; 3] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", zam_core::KIMI_HOME_ENV];
/// Предел читаемого файла источника, байт (как `agents.json`).
pub const SOURCE_MAX: u64 = 1024 * 1024;
/// Запас на грубое время изменения файлов (FAT — 2 с): чтение раньше времени изменения файла плюс
/// запас не доказывает, что после него файл не переписан под той же отметкой (модуль).
pub const MTIME_SLACK: Duration = Duration::from_secs(2);

/// Действующий прокси агента: значения ключей (пустые — как нет; у Claude Code — один прокси в
/// `https` и `http`, `all` нет). `Debug` — без значений (модуль).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AgentNet {
    https: Option<String>,
    http: Option<String>,
    all: Option<String>,
    no_proxy: Option<String>,
}

impl std::fmt::Debug for AgentNet {
    /// Только признаки «задано/нет»: в значениях бывают учётные данные прокси.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |v: &Option<String>| {
            if v.is_some() {
                "задано"
            } else {
                "нет"
            }
        };
        f.debug_struct("AgentNet")
            .field("https", &format_args!("{}", set(&self.https)))
            .field("http", &format_args!("{}", set(&self.http)))
            .field("all", &format_args!("{}", set(&self.all)))
            .field("no_proxy", &format_args!("{}", set(&self.no_proxy)))
            .finish()
    }
}

/// Отказ передачи через прокси агента (модуль): текст для ответа 502 и журнала, без значений.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetError {
    pub why: String,
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for NetError {}

/// Прокси агента не годится посреднику (модуль): ureq ходит только через HTTP(S)-прокси.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfit {
    /// SOCKS (ureq собран без него).
    Socks,
    /// Адрес не разбирается как адрес HTTP(S)-прокси.
    Unparsed,
}

impl Unfit {
    /// Что не так — для ответа 502 и журнала посредника, без значения прокси.
    fn why(self) -> &'static str {
        match self {
            Unfit::Socks => "SOCKS, а посредник памяти ходит к API только через HTTP(S)-прокси",
            Unfit::Unparsed => "не разбирается как адрес HTTP(S)-прокси",
        }
    }
}

/// Прокси `p` как HTTP(S)-прокси ureq; SOCKS или не разбирается — [`Unfit`] (модуль). Одна
/// проверка у приёма ([`NetCache::agent_for`]) и у включения ([`unfit_proxy`]).
fn http_proxy(p: &str) -> Result<ureq::Proxy, Unfit> {
    match ureq::Proxy::new(p) {
        Ok(px) if matches!(px.protocol(), ProxyProtocol::Http | ProxyProtocol::Https) => Ok(px),
        Ok(_) => Err(Unfit::Socks),
        Err(_) => Err(Unfit::Unparsed),
    }
}

/// Окружение посредника для [`NetCache`]: ключи прокси (любой регистр) и каталоги агентов.
/// Не-UTF-8 значение сохраняется с заменой повреждённых последовательностей: оно не должно молча
/// исчезать и включать прямой путь вместо заданного прокси.
pub fn process_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(k, v)| env_pair(k, v))
        .filter(|(k, _)| {
            KEYS.iter()
                .chain(DIR_VARS.iter())
                .any(|n| k.eq_ignore_ascii_case(n))
        })
        .collect()
}

fn env_pair(k: std::ffi::OsString, v: std::ffi::OsString) -> Option<(String, String)> {
    Some((k.into_string().ok()?, v.to_string_lossy().into_owned()))
}

/// Переменная `name` среди пар `vars` (окружение или `env` настроек Claude Code — модуль): имя —
/// как у `std::env::var` (на Windows без учёта регистра); из нескольких совпадений — последнее.
pub(super) fn env_var<'a>(vars: &'a [(String, String)], name: &str) -> Option<&'a str> {
    vars.iter()
        .rev()
        .find(|(k, _)| {
            if cfg!(windows) {
                k.eq_ignore_ascii_case(name)
            } else {
                k == name
            }
        })
        .map(|(_, v)| v.as_str())
}

/// Значение ключа прокси `key` (верхний регистр) среди пар `vars` (модуль: верхний регистр сильнее,
/// среди равных — последний); `None` — ключа нет, `Some("")` — задан пустым.
fn pick<'a>(vars: &'a [(String, String)], key: &str) -> Option<&'a str> {
    vars.iter()
        .rev()
        .find(|(k, _)| k == key)
        .or_else(|| vars.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)))
        .map(|(_, v)| v.as_str())
}

/// Порядок ключей прокси Claude Code (модуль; документация Claude Code «Network configuration»).
const CLAUDE_PROXY_ORDER: [&str; 4] = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"];
/// Порядок ключей `NO_PROXY` Claude Code (модуль).
const CLAUDE_NO_PROXY_ORDER: [&str; 2] = ["no_proxy", "NO_PROXY"];

/// Действующий прокси агента `agent` из пар его файла `file` и окружения `env` (модуль); Claude
/// Code — [`resolve_claude`].
fn resolve(agent: Agent, file: &[(String, String)], env: &[(String, String)]) -> AgentNet {
    if agent == Agent::Claude {
        return resolve_claude(file, env);
    }
    let get = |key: &str| {
        pick(file, key)
            .or_else(|| pick(env, key))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    AgentNet {
        https: get("HTTPS_PROXY"),
        http: get("HTTP_PROXY"),
        all: get("ALL_PROXY"),
        no_proxy: get("NO_PROXY"),
    }
}

/// Действующий прокси Claude Code **[решение контроллера M9.1]** (модуль, документация Claude
/// Code «Network configuration»): один прокси для `https` и `http` — первое непустое значение в
/// порядке [`CLAUDE_PROXY_ORDER`], без `ALL_PROXY`; `NO_PROXY` — первое непустое в порядке
/// [`CLAUDE_NO_PROXY_ORDER`]. Ключ — из `env` настроек `file` (пары в порядке файла), иначе из
/// окружения `env`; есть в `file`, пусть и пустой, — окружение для него не смотрится. Имя в
/// обоих — одним правилом [`env_var`]: Claude Code ставит `env` настроек в окружение процесса.
fn resolve_claude(file: &[(String, String)], env: &[(String, String)]) -> AgentNet {
    let value = |key: &str| {
        env_var(file, key)
            .or_else(|| env_var(env, key))
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let first = |order: &[&str]| order.iter().find_map(|k| value(k)).map(str::to_string);
    let proxy = first(&CLAUDE_PROXY_ORDER);
    AgentNet {
        https: proxy.clone(),
        http: proxy,
        all: None,
        no_proxy: first(&CLAUDE_NO_PROXY_ORDER),
    }
}

/// Каталог настроек агента (модуль): из переменной окружения `env` (`CLAUDE_CONFIG_DIR`,
/// `CODEX_HOME`, `KIMI_CODE_HOME`; пустая — как нет), иначе под домашним каталогом `home`
/// (`.claude`, `.codex`, `.kimi-code`). Тот же каталог правит `zam proxy enable`.
pub(super) fn agent_dir(agent: Agent, home: &Path, env: &[(String, String)]) -> PathBuf {
    let dir = |var: &str, default: &str| {
        env_var(env, var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(default))
    };
    match agent {
        Agent::Claude => dir("CLAUDE_CONFIG_DIR", ".claude"),
        Agent::Codex => dir("CODEX_HOME", ".codex"),
        Agent::Kimi => dir(zam_core::KIMI_HOME_ENV, ".kimi-code"),
    }
}

/// Файл источника прокси агента (модуль): `settings.json` или `.env` в [`agent_dir`].
fn source_path(agent: Agent, home: &Path, env: &[(String, String)]) -> PathBuf {
    source_in(agent, &agent_dir(agent, home, env))
}

/// Файл источника прокси агента для посредника: у включённого агента — в каталоге его файла
/// настроек из `agents.json` (`file`; решение контроллера M9.1), иначе — [`source_path`].
fn source_of(agent: Agent, af: &AgentsFile, home: &Path, env: &[(String, String)]) -> PathBuf {
    af.agents
        .get(agent.name())
        .filter(|e| e.enabled && !e.file.is_empty())
        .and_then(|e| Path::new(&e.file).parent().map(|d| source_in(agent, d)))
        .unwrap_or_else(|| source_path(agent, home, env))
}

/// Файл источника прокси агента в его каталоге настроек `dir`: `settings.json` или `.env`.
fn source_in(agent: Agent, dir: &Path) -> PathBuf {
    let name = match agent {
        Agent::Claude => "settings.json",
        Agent::Codex | Agent::Kimi => ".env",
    };
    dir.join(name)
}

/// Пары ключей прокси из файла источника `path` агента: нет файла — `Ok(None)`; файл есть, но не
/// читается, больше [`SOURCE_MAX`], не UTF-8 или (`settings.json`) не JSON — вид сбоя без
/// содержимого файла.
pub(super) fn read_source(
    agent: Agent,
    path: &Path,
) -> Result<Option<Vec<(String, String)>>, String> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{:?}", e.kind())),
    };
    let mut bytes = Vec::new();
    f.take(SOURCE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{:?}", e.kind()))?;
    if bytes.len() as u64 > SOURCE_MAX {
        return Err(format!("больше {} КиБ", SOURCE_MAX / 1024));
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| "не UTF-8".to_string())?;
    let pairs = match agent {
        Agent::Claude => claude_env(text)?,
        Agent::Codex | Agent::Kimi => parse_dotenv(text),
    };
    Ok(Some(
        pairs
            .into_iter()
            .filter(|(k, _)| KEYS.iter().any(|n| k.eq_ignore_ascii_case(n)))
            .collect(),
    ))
}

/// Строковые значения объекта `env` настроек Claude Code `text` в порядке файла: на Windows из
/// записей одного имени в разном регистре действует последняя ([`resolve_claude`]). Нет объекта —
/// пусто; повтор `env` — последний; повтор имени точно — как `JSON.parse` (место первого,
/// значение последнего); значение не строка — имени нет.
fn claude_env(text: &str) -> Result<Vec<(String, String)>, String> {
    let top: JsonObject<SettingsEnv> = serde_json::from_str(text).map_err(|e| json_why(&e))?;
    let pairs = match top {
        JsonObject::Object(SettingsEnv(pairs)) => pairs,
        JsonObject::Other(_) => Vec::new(),
    };
    Ok(pairs
        .into_iter()
        .filter_map(|(k, v)| Some((k, v?)))
        .collect())
}

/// Значение JSON: объект — разбором `T` с ключами в порядке файла, иное — `Other`. Порядок нужен
/// [`claude_env`]: `serde_json::Map` в сборке zam-cli (без `preserve_order`) сортирует ключи, а
/// `untagged` буферизует объект в исходном порядке.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum JsonObject<T> {
    Object(T),
    Other(serde::de::IgnoredAny),
}

/// Пары `env` настроек Claude Code в порядке файла: имя и значение (`None` — не строка).
type EnvPairs = Vec<(String, Option<String>)>;

/// Объект настроек Claude Code: пары последнего `env` (не объект — пусто).
struct SettingsEnv(EnvPairs);

/// Объект `env` настроек Claude Code.
struct EnvObject(EnvPairs);

impl<'de> serde::Deserialize<'de> for SettingsEnv {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = SettingsEnv;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("объект настроек")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut m: A,
            ) -> Result<Self::Value, A::Error> {
                let mut env = Vec::new();
                while let Some(key) = m.next_key::<String>()? {
                    if key == "env" {
                        env = match m.next_value::<JsonObject<EnvObject>>()? {
                            JsonObject::Object(EnvObject(pairs)) => pairs,
                            JsonObject::Other(_) => Vec::new(),
                        };
                    } else {
                        m.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(SettingsEnv(env))
            }
        }
        d.deserialize_map(V)
    }
}

impl<'de> serde::Deserialize<'de> for EnvObject {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = EnvObject;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("объект env")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut m: A,
            ) -> Result<Self::Value, A::Error> {
                let mut pairs: EnvPairs = Vec::new();
                let mut at: HashMap<String, usize> = HashMap::new();
                while let Some((key, value)) = m.next_entry::<String, serde_json::Value>()? {
                    let value = match value {
                        serde_json::Value::String(s) => Some(s),
                        _ => None,
                    };
                    match at.get(&key) {
                        Some(&i) => pairs[i].1 = value,
                        None => {
                            at.insert(key.clone(), pairs.len());
                            pairs.push((key, value));
                        }
                    }
                }
                Ok(EnvObject(pairs))
            }
        }
        d.deserialize_map(V)
    }
}

/// [`agent_net_in`] с каталогом агента по окружению ([`agent_dir`]): для тестов разбора.
#[cfg(test)]
pub fn agent_net(agent: Agent, home: &Path, env: &[(String, String)]) -> AgentNet {
    agent_net_in(agent, &agent_dir(agent, home, env), env)
}

/// Прокси агента `agent` разово, без кэша (модуль): файл источника в каталоге настроек агента
/// `dir`, затем окружение `env`. Нет файла или сбой чтения — только окружение. Проверки вне
/// приёма (`zam proxy enable`: прокси Codex на пути к посреднику — в каталоге правимого файла,
/// у включённого — записанного в `agents.json`, рецензия задачи 9, раунд 2).
pub fn agent_net_in(agent: Agent, dir: &Path, env: &[(String, String)]) -> AgentNet {
    net_of(agent, &source_in(agent, dir), env, &ClaudeUndo::default())
}

/// Прокси агента `agent` разово: файл источника `source` (нет файла или сбой чтения — только
/// окружение `env`), у Claude Code — с прежними значениями `NO_PROXY` вместо наших (`undo`).
fn net_of(agent: Agent, source: &Path, env: &[(String, String)], undo: &ClaudeUndo) -> AgentNet {
    let file = read_source(agent, source)
        .ok()
        .flatten()
        .unwrap_or_default();
    resolve(agent, &undo.apply(file), env)
}

/// Проверка прокси агента при включении (`zam proxy enable`, `zam init --proxy on`; §4.3,
/// решение контроллера M9.1 i:01M9B5DQ71EPKADBGVHSW6BCAN) тем же разбором, что у приёма
/// ([`NetCache::agent_for`]): файл источника — в каталоге настроек агента `dir`, затем окружение
/// `env` (команды); у Claude Code — без добавки `NO_PROXY` записи `af` ([`ClaudeUndo`]). Прокси
/// хоть одного вышестоящего адреса `urls` ([`proxy_for`], с `NO_PROXY`) не годится — вид отказа и
/// файл источника (для текста); годится или напрямую — `None`.
pub fn unfit_proxy(
    agent: Agent,
    dir: &Path,
    env: &[(String, String)],
    af: &AgentsFile,
    urls: &[String],
) -> Option<(Unfit, PathBuf)> {
    let source = source_in(agent, dir);
    let undo = if agent == Agent::Claude {
        ClaudeUndo::of(af)
    } else {
        ClaudeUndo::default()
    };
    let net = net_of(agent, &source, env, &undo);
    urls.iter()
        .filter_map(|u| proxy_for(&net, u))
        .find_map(|p| http_proxy(&p).err())
        .map(|u| (u, source))
}

/// Прокси агента `net` задан (любой из `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`), а его
/// `NO_PROXY` не пускает мимо прокси адрес посредника `127.0.0.1:<port>` (`zam proxy enable`:
/// Codex идёт к посреднику через прокси своего `.env` или окружения, §4.1).
pub fn loopback_via_proxy(net: &AgentNet, port: u16) -> bool {
    let any = net.https.is_some() || net.http.is_some() || net.all.is_some();
    any && !net
        .no_proxy
        .as_deref()
        .is_some_and(|list| no_proxy_matches(list, "127.0.0.1", port))
}

/// Ключи `env` Claude Code с нашим значением `NO_PROXY` (`agents.json`, `zam proxy enable`) и
/// прежние значения файла (модуль): имя ключа `env`, наше значение, прежнее (`None` — ключа не
/// было). Пусто — агент не включён или ключей `NO_PROXY` в `ours` нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeUndo(Vec<(String, String, Option<String>)>);

impl ClaudeUndo {
    /// Наши ключи `env.no_proxy`, `env.NO_PROXY` (имя — любой регистр) записи Claude Code в `af`.
    pub fn of(af: &AgentsFile) -> ClaudeUndo {
        let Some(e) = af.agents.get(Agent::Claude.name()) else {
            return ClaudeUndo::default();
        };
        ClaudeUndo(
            e.ours
                .iter()
                .filter_map(|(k, ours)| {
                    let name = k.strip_prefix("env.")?;
                    name.eq_ignore_ascii_case("NO_PROXY").then(|| {
                        let saved = e.saved.get(k).cloned().flatten();
                        (name.to_string(), ours.clone(), saved)
                    })
                })
                .collect(),
        )
    }

    /// Пары `env` файла `file` с прежними значениями вместо наших: имя совпало точно и значение
    /// — наше; прежнего не было — пары нет. Изменённое пользователем — как есть.
    fn apply(&self, file: Vec<(String, String)>) -> Vec<(String, String)> {
        if self.0.is_empty() {
            return file;
        }
        file.into_iter()
            .filter_map(
                |(k, v)| match self.0.iter().find(|(n, ours, _)| *n == k && *ours == v) {
                    Some((_, _, saved)) => saved.clone().map(|old| (k, old)),
                    None => Some((k, v)),
                },
            )
            .collect()
    }
}

/// Пары `ключ=значение` файла `.env` по порядку (как dotenv у Codex):
/// - BOM в начале и `\r` в конце строки (CRLF) отбрасываются;
/// - пустые строки и строки с `#` в начале пропускаются, как и строки без `=` и с неверным ключом
///   (буквы, цифры, `_`, `.`);
/// - `export ` перед ключом отбрасывается;
/// - значение в `"…"` — с экранированием (`\n`, `\r`, `\t`, `\"`, `\\`, `\$`) и может занимать
///   несколько строк; в `'…'` — как есть; после закрывающей кавычки — комментарий;
///   незакрытая кавычка — пара пропускается, следующие строки читаются как обычно;
/// - без кавычек — до комментария (`#` в начале или после пробела), без пробелов по краям.
pub fn parse_dotenv(text: &str) -> Vec<(String, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = tail;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let s = line.trim_start();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let s = s
            .strip_prefix("export")
            .filter(|r| r.starts_with([' ', '\t']))
            .map_or(s, str::trim_start);
        let Some((key, value)) = s.split_once('=') else {
            continue;
        };
        let key = key.trim_end();
        let key_ok = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if !key_ok {
            continue;
        }
        let value = value.trim_start_matches([' ', '\t']);
        let parsed = match value.chars().next() {
            Some(q @ ('"' | '\'')) => match quoted(&value[1..], rest, q) {
                Some((v, after)) => {
                    rest = after;
                    v
                }
                None => continue,
            },
            _ => unquoted(value),
        };
        out.push((key.to_string(), parsed));
    }
    out
}

/// Значение в кавычках `q` ([`parse_dotenv`]): `first` — остаток строки после открывающей
/// кавычки, `rest` — текст после строки. Итог — значение и текст после строки с закрывающей
/// кавычкой; незакрытая — `None`.
fn quoted<'a>(first: &'a str, mut rest: &'a str, q: char) -> Option<(String, &'a str)> {
    let mut v = String::new();
    let mut cur = first;
    loop {
        let mut chars = cur.chars();
        while let Some(c) = chars.next() {
            if c == q {
                return Some((v, rest));
            }
            if c != '\\' || q != '"' {
                v.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => v.push('\n'),
                Some('r') => v.push('\r'),
                Some('t') => v.push('\t'),
                Some(e @ ('"' | '\\' | '$')) => v.push(e),
                Some(e) => {
                    v.push('\\');
                    v.push(e);
                }
                None => v.push('\\'),
            }
        }
        // строка кончилась без закрывающей кавычки — значение продолжается на следующей
        if rest.is_empty() {
            return None;
        }
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = tail;
        v.push('\n');
        cur = line.strip_suffix('\r').unwrap_or(line);
    }
}

/// Значение без кавычек ([`parse_dotenv`]).
fn unquoted(v: &str) -> String {
    let b = v.as_bytes();
    let end = v
        .char_indices()
        .find(|&(i, c)| c == '#' && (i == 0 || matches!(b[i - 1], b' ' | b'\t')))
        .map_or(v.len(), |(i, _)| i);
    v[..end].trim_end().to_string()
}

/// Прокси для вышестоящего адреса `url` по прокси агента `net` с учётом `NO_PROXY` (модуль);
/// `None` — напрямую.
pub fn proxy_for(net: &AgentNet, url: &str) -> Option<String> {
    let uri = url.parse::<Uri>().ok()?;
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    let host = uri.host()?;
    let (own, port) = match scheme.as_str() {
        "https" => (&net.https, uri.port_u16().unwrap_or(443)),
        "http" => (&net.http, uri.port_u16().unwrap_or(80)),
        _ => return None,
    };
    if net
        .no_proxy
        .as_deref()
        .is_some_and(|list| no_proxy_matches(list, host, port))
    {
        return None;
    }
    own.as_ref().or(net.all.as_ref()).cloned()
}

/// Хост `host` с портом `port` подходит под список `NO_PROXY` `list` (модуль).
pub(super) fn no_proxy_matches(list: &str, host: &str, port: u16) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let ip = host.parse::<IpAddr>().ok();
    list.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
        .any(|e| entry_matches(&e.to_ascii_lowercase(), &host, ip, port))
}

/// Элемент `NO_PROXY` `e` (в нижнем регистре) подходит хосту `host` (IP — `ip`) с портом `port`.
fn entry_matches(e: &str, host: &str, ip: Option<IpAddr>, port: u16) -> bool {
    if e == "*" {
        return true;
    }
    if let Some((net, bits)) = e.split_once('/') {
        return ip.is_some_and(|ip| in_subnet(ip, net, bits));
    }
    let (pat, pat_port) = split_host_port(e);
    if pat_port.is_some_and(|p| p != port) {
        return false;
    }
    if let Some(ip) = ip {
        // адрес IP — только точно, без суффиксов
        return pat.parse::<IpAddr>().is_ok_and(|p| p == ip);
    }
    let pat = pat
        .trim_start_matches('*')
        .trim_start_matches('.')
        .trim_end_matches('.');
    !pat.is_empty() && (host == pat || host.strip_suffix(pat).is_some_and(|sub| sub.ends_with('.')))
}

/// Элемент `NO_PROXY` → хост и порт: `[v6]:порт`, `хост:порт`; IPv6 без скобок — без порта.
fn split_host_port(e: &str) -> (&str, Option<u16>) {
    if let Some((h, after)) = e.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (h, after.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match e.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => match p.parse() {
            Ok(p) => (h, Some(p)),
            Err(_) => (e, None),
        },
        _ => (e, None),
    }
}

/// Адрес `ip` — в подсети `net`/`bits`.
fn in_subnet(ip: IpAddr, net: &str, bits: &str) -> bool {
    let (Ok(net), Ok(bits)) = (net.parse::<IpAddr>(), bits.parse::<u32>()) else {
        return false;
    };
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) if bits <= 32 => {
            let m = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            u32::from(a) & m == u32::from(n) & m
        }
        (IpAddr::V6(a), IpAddr::V6(n)) if bits <= 128 => {
            let m = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            u128::from(a) & m == u128::from(n) & m
        }
        _ => false,
    }
}

/// Агент ureq для агента `agent` и прокси `proxy` (`None` — напрямую); прокси не HTTP(S) или не
/// разбирается — [`NetError`] (модуль). `source` — файл источника прокси агента (для текста).
fn build(agent: Agent, proxy: Option<&str>, source: &Path) -> Result<ureq::Agent, NetError> {
    let Some(p) = proxy else {
        return Ok(upstream::upstream_agent(None));
    };
    let unfit = match http_proxy(p) {
        Ok(px) => return Ok(upstream::upstream_agent(Some(px))),
        Err(u) => u,
    };
    Err(NetError {
        why: format!(
            "прокси агента {} ({} или окружение посредника) — {}: запрос не отправлен, в \
             обход прокси агента посредник к API не ходит",
            agent.name(),
            source.display(),
            unfit.why()
        ),
    })
}

/// Агенты ureq передачи вверх по агенту и прокси (модуль).
pub struct NetCache {
    home: PathBuf,
    /// Окружение посредника ([`process_env`]).
    env: Vec<(String, String)>,
    /// Каталог посредника (журнал).
    paths: ProxyPaths,
    /// Состояния по агентам: чтение и разбор файла одного агента не блокируют остальных.
    state: [Mutex<NetState>; 3],
}

/// Состояние [`NetCache`].
#[derive(Default)]
struct NetState {
    /// Источник прокси агента по имени ([`Agent::name`]).
    sources: HashMap<&'static str, Source>,
    /// Агент ureq по агенту и прокси (`None` — напрямую); прокси не годится — отказ.
    agents: HashMap<(&'static str, Option<String>), Result<ureq::Agent, NetError>>,
}

/// Источник прокси агента в [`NetCache`].
#[derive(Default)]
struct Source {
    /// Файл источника ([`source_of`]); другой — состояние сбрасывается.
    path: Option<PathBuf>,
    /// Отметка файла (взята до чтения) и время начала чтения — у последнего удачного чтения;
    /// `None` — следующий запрос читает файл снова.
    stamp: Option<(Stamp, SystemTime)>,
    /// Пары ключей прокси, последними прочитанные из существующего файла, — замена при сбое
    /// чтения; файла не стало — `None`.
    good: Option<Vec<(String, String)>>,
    /// Текущие значения (файл и окружение); `None` — ещё не определялись.
    net: Option<AgentNet>,
    /// Прежние значения `NO_PROXY` Claude Code, с которыми получены `net` ([`ClaudeUndo`]).
    undo: ClaudeUndo,
    /// Вид сбоя чтения, уже записанный в журнал (повтор — без новой строки).
    failed: Option<String>,
}

/// Значения файла под отметкой `stamp`, прочитанного в `read_at`, можно брать без чтения: файла
/// нет, или чтение началось не раньше времени изменения плюс [`MTIME_SLACK`] (модуль). Время
/// изменения неизвестно — читать каждый раз.
fn settled(stamp: &Stamp, read_at: SystemTime) -> bool {
    match stamp {
        None => true,
        Some((Some(m), _)) => m
            .checked_add(MTIME_SLACK)
            .is_some_and(|ready| read_at >= ready),
        Some((None, _)) => false,
    }
}

fn net_slot(agent: Agent) -> usize {
    match agent {
        Agent::Claude => 0,
        Agent::Codex => 1,
        Agent::Kimi => 2,
    }
}

impl NetCache {
    /// Кэш для домашнего каталога `home` и окружения посредника `env`; журнал — в `paths`.
    pub fn new(home: &Path, env: Vec<(String, String)>, paths: &ProxyPaths) -> NetCache {
        NetCache {
            home: home.to_path_buf(),
            env,
            paths: paths.clone(),
            state: std::array::from_fn(|_| Mutex::new(NetState::default())),
        }
    }

    /// Агент ureq для запроса агента `agent` по вышестоящему адресу `url`: через прокси агента
    /// (с учётом `NO_PROXY`; у Claude Code — без добавки `zam proxy enable` по `af`,
    /// [`ClaudeUndo`]) или напрямую; прокси агента не годится — [`NetError`] (модуль). Источник
    /// прокси включённого агента — в каталоге его файла настроек из `agents.json` (`file`), а не
    /// по окружению посредника (решение контроллера M9.1, рецензия задачи 9, раунд 2, c).
    pub fn agent_for(
        &self,
        agent: Agent,
        url: &str,
        af: &AgentsFile,
    ) -> Result<ureq::Agent, NetError> {
        let source = source_of(agent, af, &self.home, &self.env);
        let undo = if agent == Agent::Claude {
            ClaudeUndo::of(af)
        } else {
            ClaudeUndo::default()
        };
        // время и отметка — до чтения: файл, изменённый во время чтения, перечитается
        let now = SystemTime::now();
        let stamp = file_stamp(&source);
        let mut st = self.state[net_slot(agent)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let net = self.refresh(&mut st, agent, &source, now, stamp, undo);
        let key = (agent.name(), proxy_for(&net, url));
        if let Some(made) = st.agents.get(&key) {
            return made.clone();
        }
        let made = build(agent, key.1.as_deref(), &source);
        if let Err(e) = &made {
            log(&self.paths, &e.why);
        }
        st.agents.insert(key, made.clone());
        made
    }

    /// Текущие значения прокси агента `agent` (источник `source`, отметка `stamp`, взятая в `now`;
    /// прежние значения `NO_PROXY` Claude Code — `undo`): из кэша или чтением файла (модуль).
    fn refresh(
        &self,
        st: &mut NetState,
        agent: Agent,
        source: &Path,
        now: SystemTime,
        stamp: Option<Stamp>,
        undo: ClaudeUndo,
    ) -> AgentNet {
        // источник сменился (агента включили с другим каталогом) — прежнее о нём забыто
        if st
            .sources
            .get(agent.name())
            .is_some_and(|s| s.path.as_deref() != Some(source))
        {
            st.sources.remove(agent.name());
            st.agents.retain(|(a, _), _| *a != agent.name());
        }
        let src = st.sources.entry(agent.name()).or_default();
        src.path = Some(source.to_path_buf());
        if let (Some(net), Some(cur), Some((was, read_at))) = (&src.net, &stamp, &src.stamp)
            && cur == was
            && settled(was, *read_at)
            && src.undo == undo
        {
            return net.clone();
        }
        let file = match read_source(agent, source) {
            Ok(found) => {
                // M11: отметка — только когда наличие файла по ней и при чтении совпало
                src.stamp = stamp
                    .filter(|s| s.is_some() == found.is_some())
                    .map(|s| (s, now));
                if src.failed.take().is_some() {
                    let name = agent.name();
                    let msg = if found.is_some() {
                        format!("прокси {name}: {} снова читается", source.display())
                    } else {
                        format!(
                            "прокси {name}: {} удалён; прокси — из окружения посредника",
                            source.display()
                        )
                    };
                    log(&self.paths, &msg);
                }
                src.good.clone_from(&found);
                found.unwrap_or_default()
            }
            Err(why) => {
                src.stamp = None;
                if src.failed.as_deref() != Some(why.as_str()) {
                    let then = if src.good.is_some() {
                        "прокси — по прежнему содержимому файла"
                    } else {
                        "прокси — из окружения посредника, как без файла"
                    };
                    let msg = format!(
                        "прокси {}: {} не читается ({why}): {then}",
                        agent.name(),
                        source.display()
                    );
                    log(&self.paths, &msg);
                    src.failed = Some(why);
                }
                src.good.clone().unwrap_or_default()
            }
        };
        let net = resolve(agent, &undo.apply(file), &self.env);
        src.undo = undo;
        if src.net.as_ref() != Some(&net) {
            if src.net.is_some() {
                st.agents.retain(|(a, _), _| *a != agent.name());
            }
            log(&self.paths, &format!("прокси {}: {net:?}", agent.name()));
            src.net = Some(net.clone());
        }
        net
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Пары `(ключ, значение)`: окружение и ожидаемый разбор `.env`.
    fn kv(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Файл `path` с содержимым `text` (каталоги создаются) и временем изменения `mtime`.
    fn put(path: &Path, text: &str, mtime: SystemTime) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
    }

    /// Давнее время изменения `T0 + secs` с: файл устоялся (чтение позже запаса).
    fn past(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs)
    }

    /// Прокси с учётными данными — склейкой во время выполнения.
    fn secret_proxy() -> String {
        ["http://", "us", "er:", "pa", "ss@h:1"].concat()
    }

    /// Кэш для домашнего каталога `home` с окружением `env`.
    fn cache(home: &Path, env: Vec<(String, String)>) -> NetCache {
        NetCache::new(home, env, &ProxyPaths::new(home))
    }

    /// Порт прокси агента ureq; `None` — напрямую.
    fn proxy_port(a: &ureq::Agent) -> Option<u16> {
        a.config().proxy().map(ureq::Proxy::port)
    }

    /// Порт прокси агента ureq кэша `c` для Codex и адреса `url`.
    fn codex_port(c: &NetCache, url: &str) -> Option<u16> {
        proxy_port(
            &c.agent_for(Agent::Codex, url, &AgentsFile::default())
                .unwrap(),
        )
    }

    fn log_of(home: &Path) -> String {
        std::fs::read_to_string(ProxyPaths::new(home).log()).unwrap_or_default()
    }

    /// §4.3: BOM, `export`, кавычки, комментарий и CRLF — две пары; формы значений `.env`.
    #[test]
    fn dotenv_forms() {
        let text = "\u{feff}# комментарий\r\nexport HTTPS_PROXY=\"http://h:1\"\r\n\r\n\
                    NO_PROXY=localhost,127.0.0.1 # петля\r\n";
        assert_eq!(
            parse_dotenv(text),
            kv(&[
                ("HTTPS_PROXY", "http://h:1"),
                ("NO_PROXY", "localhost,127.0.0.1")
            ])
        );
        let text = "A='x # y' # c\n  B = \"a\\\"b\\nc\"\nC=\"l1\r\nl2\"\nnot a pair\nD=\n\
                    E=v#keep\nexport=1\nbad key=2\nF=last\nF=again";
        assert_eq!(
            parse_dotenv(text),
            kv(&[
                ("A", "x # y"),
                ("B", "a\"b\nc"),
                ("C", "l1\nl2"),
                ("D", ""),
                ("E", "v#keep"),
                ("export", "1"),
                ("F", "last"),
                ("F", "again"),
            ])
        );
        // незакрытая кавычка — пара пропускается, следующие строки читаются
        assert_eq!(parse_dotenv("A=\"open\nB=2\n"), kv(&[("B", "2")]));
    }

    /// §4.3: `NO_PROXY` — `*`, суффиксы домена, ведущая точка, хост с портом, IP и подсеть; схема
    /// выбирает ключ, `ALL_PROXY` — запасной.
    #[test]
    fn no_proxy_matching() {
        let proxy = "http://proxy.test:3128";
        let net = |no: &str| AgentNet {
            https: Some(proxy.into()),
            http: Some(proxy.into()),
            all: None,
            no_proxy: Some(no.into()),
        };
        let via = Some(proxy.to_string());
        let table: [(&str, &str, Option<String>); 17] = [
            (
                ".anthropic.com",
                "https://api.anthropic.com/v1/messages",
                None,
            ),
            (".anthropic.com", "https://anthropic.com/v1", None),
            (".anthropic.com", "https://notanthropic.com/v1", via.clone()),
            (
                "localhost,127.0.0.1",
                "https://chatgpt.com/backend-api/codex/responses",
                via.clone(),
            ),
            ("localhost,127.0.0.1", "http://127.0.0.1:4000/v1", None),
            ("*", "https://chatgpt.com/backend-api/codex", None),
            ("*", "https://api.anthropic.com/v1", None),
            ("anthropic.com", "https://api.anthropic.com/v1", None),
            ("*.kimi.com", "https://api.kimi.com/coding/v1", None),
            ("api.openai.com:443", "https://api.openai.com/v1", None),
            (
                "api.openai.com:8443",
                "https://api.openai.com/v1",
                via.clone(),
            ),
            ("gw.corp:8443", "https://gw.corp:8443/v1", None),
            ("10.0.0.0/8", "http://10.1.2.3:4000/v1", None),
            ("10.0.0.0/8", "http://11.1.2.3:4000/v1", via.clone()),
            (
                " API.Anthropic.COM , x.test ",
                "https://api.anthropic.com/",
                None,
            ),
            ("[::1]", "http://[::1]:4000/v1", None),
            // адрес IP — без суффиксов
            ("0.0.1", "http://127.0.0.1/v1", via),
        ];
        for (no, url, want) in table {
            assert_eq!(proxy_for(&net(no), url), want, "NO_PROXY={no:?} {url}");
        }
        let n = AgentNet {
            https: Some("http://s:1".into()),
            http: None,
            all: Some("http://a:2".into()),
            no_proxy: None,
        };
        assert_eq!(proxy_for(&n, "https://x.test/"), Some("http://s:1".into()));
        assert_eq!(proxy_for(&n, "http://x.test/"), Some("http://a:2".into()));
        assert_eq!(proxy_for(&AgentNet::default(), "https://x.test/"), None);
    }

    /// §4.3, §12: значение прокси с учётными данными и `NO_PROXY` не попадают в `Debug`.
    #[test]
    fn agent_net_debug_hides_values() {
        let home = tmp("proxy-net-debug");
        let secret = secret_proxy();
        let no = ["corp", ".internal"].concat();
        put(
            &home.join(".codex").join(".env"),
            &format!("HTTPS_PROXY={secret}\nNO_PROXY={no}\n"),
            past(0),
        );
        let net = agent_net(Agent::Codex, &home, &[]);
        assert_eq!(net.https.as_deref(), Some(secret.as_str()));
        let dbg = format!("{net:?}");
        assert!(!dbg.contains(&secret) && !dbg.contains(&no), "{dbg}");
        assert!(
            dbg.contains("https: задано") && dbg.contains("http: нет"),
            "{dbg}"
        );
    }

    /// Решение контроллера M9.1 (документация Claude Code «Network configuration»): у Claude
    /// прокси — первое из `https_proxy`, `HTTPS_PROXY`, `http_proxy`, `HTTP_PROXY`, один для
    /// `https://` и `http://`; у Codex и Kimi с одним `HTTP_PROXY` адрес `https://` — напрямую;
    /// `NO_PROXY` действует и у Claude.
    #[test]
    fn claude_https_falls_back_to_http_proxy() {
        let home = tmp("proxy-net-claude-http");
        let api = "https://api.anthropic.com/v1/messages";
        let only_http = kv(&[("HTTP_PROXY", "http://h:1")]);
        let claude = agent_net(Agent::Claude, &home, &only_http);
        assert_eq!(proxy_for(&claude, api), Some("http://h:1".into()));
        for agent in [Agent::Codex, Agent::Kimi] {
            let net = agent_net(agent, &home, &only_http);
            assert_eq!(proxy_for(&net, api), None, "{}", agent.name());
        }
        let both = kv(&[("HTTP_PROXY", "http://h:1"), ("HTTPS_PROXY", "http://s:2")]);
        let claude = agent_net(Agent::Claude, &home, &both);
        assert_eq!(proxy_for(&claude, api), Some("http://s:2".into()));
        let bypass = kv(&[("HTTP_PROXY", "http://h:1"), ("NO_PROXY", ".anthropic.com")]);
        let claude = agent_net(Agent::Claude, &home, &bypass);
        assert_eq!(proxy_for(&claude, api), None);
    }

    /// Рецензия задачи 3, ⚠️ 4 (решение контроллера M9.1, документация Claude Code «Network
    /// configuration»): у Claude
    /// 1. один `ALL_PROXY` (SOCKS, как у клиентов вроде Clash) — прокси нет: напрямую, не 502;
    /// 2. `http_proxy` и `HTTPS_PROXY` — `HTTPS_PROXY`, он раньше по порядку;
    /// 4. адрес `http://` при одном `HTTPS_PROXY` — через прокси.
    ///
    /// Случай 3 — `claude_exact_names` (Linux, macOS) и `claude_last_in_file` (Windows).
    #[test]
    fn claude_proxy_order() {
        let home = tmp("proxy-net-claude-order");
        let api = "https://api.anthropic.com/v1/messages";
        // 1: через кэш приёма — агент ureq без прокси, а не отказ
        let socks = ["socks5://", "h", ":1"].concat();
        let c = cache(&home, kv(&[("ALL_PROXY", socks.as_str())]));
        let a = c
            .agent_for(Agent::Claude, api, &AgentsFile::default())
            .unwrap();
        assert_eq!(proxy_port(&a), None);
        let net = agent_net(Agent::Claude, &home, &kv(&[("ALL_PROXY", socks.as_str())]));
        assert_eq!(net, AgentNet::default());
        // 2: окружение (на Windows это одна переменная без учёта регистра — итог тот же)
        let e = kv(&[
            ("http_proxy", "http://low:1"),
            ("HTTPS_PROXY", "http://up:2"),
        ]);
        let net = agent_net(Agent::Claude, &home, &e);
        assert_eq!(proxy_for(&net, api), Some("http://up:2".into()));
        // 4: один прокси и для http://
        let e = kv(&[("HTTPS_PROXY", "http://up:2")]);
        let net = agent_net(Agent::Claude, &home, &e);
        assert_eq!(
            proxy_for(&net, "http://127.0.0.2:4000/v1"),
            Some("http://up:2".into())
        );
    }

    /// Случай 3 рецензии в Linux и macOS (имена — точно): `https_proxy` и `HTTPS_PROXY` в
    /// настройках с разными значениями — `https_proxy`; `no_proxy` раньше `NO_PROXY`.
    #[cfg(not(windows))]
    #[test]
    fn claude_exact_names() {
        let home = tmp("proxy-net-claude-exact");
        let api = "https://api.anthropic.com/v1/messages";
        put(
            &home.join(".claude").join("settings.json"),
            r#"{"env":{"HTTPS_PROXY":"http://up:2","https_proxy":"http://low:3",
                "NO_PROXY":"x.test","no_proxy":".anthropic.com"}}"#,
            past(0),
        );
        let net = agent_net(Agent::Claude, &home, &[]);
        assert_eq!(
            proxy_for(&net, "https://chatgpt.com/x"),
            Some("http://low:3".into())
        );
        assert_eq!(proxy_for(&net, api), None, "no_proxy раньше NO_PROXY");
    }

    /// Случай 3 рецензии в Windows (решение контроллера M9.1, раунд 3): имена — без учёта
    /// регистра, из записей `env` одного имени в разном регистре действует последняя в файле —
    /// в обоих порядках; так же `NO_PROXY`.
    #[cfg(windows)]
    #[test]
    fn claude_last_in_file() {
        let home = tmp("proxy-net-claude-last");
        let path = home.join(".claude").join("settings.json");
        let api = "https://api.anthropic.com/v1/messages";
        let other = "https://chatgpt.com/x";
        put(
            &path,
            r#"{"env":{"https_proxy":"http://low:3","HTTPS_PROXY":"http://up:2",
                "no_proxy":"x.test","NO_PROXY":".anthropic.com"}}"#,
            past(0),
        );
        let net = agent_net(Agent::Claude, &home, &[]);
        assert_eq!(proxy_for(&net, other), Some("http://up:2".into()));
        assert_eq!(proxy_for(&net, api), None, "последний — NO_PROXY");
        put(
            &path,
            r#"{"env":{"HTTPS_PROXY":"http://up:2","https_proxy":"http://low:3",
                "NO_PROXY":".anthropic.com","no_proxy":"x.test"}}"#,
            past(0),
        );
        let net = agent_net(Agent::Claude, &home, &[]);
        assert_eq!(proxy_for(&net, other), Some("http://low:3".into()));
        assert_eq!(
            proxy_for(&net, api),
            Some("http://low:3".into()),
            "последний — no_proxy"
        );
    }

    /// Рецензия задачи 3, раунд 3 (Important): `env` настроек Claude сильнее окружения
    /// посредника и в Windows, где имена — без учёта регистра:
    /// 1. `HTTPS_PROXY` в настройках и другой `HTTPS_PROXY` в окружении — из настроек;
    /// 2. `NO_PROXY` — из настроек;
    /// 3. в Windows и `https_proxy` окружения (другой регистр) настроек не перекрывает; в Linux и
    ///    macOS это отдельная переменная, раньше по порядку, — берётся она, как у Claude Code;
    /// 4. пустой `HTTPS_PROXY` в настройках — без прокси, окружение для него не смотрится.
    #[test]
    fn claude_settings_over_env() {
        let home = tmp("proxy-net-claude-over-env");
        let path = home.join(".claude").join("settings.json");
        let api = "https://api.anthropic.com/v1/messages";
        let other = "https://chatgpt.com/x";
        let sys = kv(&[("HTTPS_PROXY", "http://sys:9"), ("NO_PROXY", "x.test")]);
        put(
            &path,
            r#"{"env":{"HTTPS_PROXY":"http://set:1","NO_PROXY":".anthropic.com"}}"#,
            past(0),
        );
        let net = agent_net(Agent::Claude, &home, &sys);
        assert_eq!(proxy_for(&net, other), Some("http://set:1".into()));
        assert_eq!(proxy_for(&net, api), None, "NO_PROXY из настроек");
        let low = kv(&[("https_proxy", "http://sys:9")]);
        let want = if cfg!(windows) {
            "http://set:1"
        } else {
            "http://sys:9"
        };
        let net = agent_net(Agent::Claude, &home, &low);
        assert_eq!(proxy_for(&net, other), Some(want.into()));
        put(&path, r#"{"env":{"HTTPS_PROXY":""}}"#, past(0));
        let net = agent_net(Agent::Claude, &home, &sys);
        assert_eq!(proxy_for(&net, other), None, "пустой в настройках");
    }

    /// `env` настроек Claude — в порядке файла (раунд 3; `serde_json::Map` без `preserve_order`
    /// сортировал бы ключи): повтор имени — место первого, значение последнего; не строка —
    /// имени нет; повтор `env` — последний; `env` или весь документ не объект — пусто; не
    /// JSON — сбой.
    #[test]
    fn claude_env_keeps_file_order() {
        let text = r#"{"env":{"b":"1","A":"2","b":"3","N":5,"a":"4"},"x":[1,{"y":2}]}"#;
        assert_eq!(
            claude_env(text).unwrap(),
            kv(&[("b", "3"), ("A", "2"), ("a", "4")])
        );
        let none: Vec<(String, String)> = Vec::new();
        assert_eq!(claude_env(r#"{"env":{"A":"1"},"env":[1]}"#).unwrap(), none);
        assert_eq!(
            claude_env(r#"{"env":[1],"env":{"A":"1"}}"#).unwrap(),
            kv(&[("A", "1")])
        );
        for text in [
            "[]",
            "\"s\"",
            "null",
            "5",
            r#"{"env":"s"}"#,
            r#"{"env":null}"#,
        ] {
            assert_eq!(claude_env(text).unwrap(), none, "{text}");
        }
        assert!(claude_env("{").is_err());
        assert!(claude_env(r#"{"env":{}} x"#).is_err());
    }

    /// §4.3: источники агентов и окружение — по ключу; каталог из `CLAUDE_CONFIG_DIR`,
    /// `CODEX_HOME`, `KIMI_CODE_HOME`; пустое значение в файле — без прокси, окружение не
    /// смотрится; у Codex верхний регистр сильнее; прочие ключи файла не берутся.
    #[test]
    fn agent_net_sources() {
        let home = tmp("proxy-net-sources");
        let settings = serde_json::json!({
            "model": "m",
            "env": {"https_proxy": "http://c:1", "ANTHROPIC_BASE_URL": "http://gw", "NO_PROXY": 5}
        });
        put(
            &home.join(".claude").join("settings.json"),
            &format!("\u{feff}{settings}"),
            past(0),
        );
        let e = kv(&[("HTTP_PROXY", "http://e:2"), ("no_proxy", "localhost")]);
        let net = agent_net(Agent::Claude, &home, &e);
        assert_eq!(net.https.as_deref(), Some("http://c:1"));
        assert_eq!(
            net.http.as_deref(),
            Some("http://c:1"),
            "Claude: один прокси, https_proxy раньше HTTP_PROXY"
        );
        assert_eq!(
            net.no_proxy.as_deref(),
            Some("localhost"),
            "не строка — как нет"
        );
        assert_eq!(net.all, None);
        // свой каталог настроек Claude — файл оттуда
        let cfg = home.join("claude-cfg");
        put(
            &cfg.join("settings.json"),
            r#"{"env":{"HTTPS_PROXY":"http://cfg:3"}}"#,
            past(0),
        );
        let e = kv(&[("CLAUDE_CONFIG_DIR", cfg.to_str().unwrap())]);
        assert_eq!(
            agent_net(Agent::Claude, &home, &e).https.as_deref(),
            Some("http://cfg:3")
        );
        // Codex: CODEX_HOME; пустое HTTPS_PROXY в .env сильнее окружения; оба регистра
        let codex = home.join("codex-home");
        put(
            &codex.join(".env"),
            "HTTPS_PROXY=\nhttp_proxy=http://low:4\nHTTP_PROXY=http://up:5\n",
            past(0),
        );
        let e = kv(&[
            ("CODEX_HOME", codex.to_str().unwrap()),
            ("HTTPS_PROXY", "http://e:6"),
        ]);
        let net = agent_net(Agent::Codex, &home, &e);
        assert_eq!(net.https, None, "пустое значение файла — без прокси");
        assert_eq!(
            net.http.as_deref(),
            Some("http://up:5"),
            "верхний регистр сильнее"
        );
        // Kimi: KIMI_CODE_HOME; нет файла — только окружение
        let kimi = home.join("kimi-home");
        put(
            &kimi.join(".env"),
            "export ALL_PROXY='http://k:7'\n",
            past(0),
        );
        let e = kv(&[(zam_core::KIMI_HOME_ENV, kimi.to_str().unwrap())]);
        assert_eq!(
            agent_net(Agent::Kimi, &home, &e).all.as_deref(),
            Some("http://k:7")
        );
        let e = kv(&[("ALL_PROXY", "http://e:8")]);
        assert_eq!(
            agent_net(Agent::Kimi, &home, &e).all.as_deref(),
            Some("http://e:8")
        );
    }

    #[test]
    fn net_cache_lock_is_per_agent() {
        let home = tmp("proxy-net-cache-independent-agents");
        let c = cache(&home, Vec::new());
        let _claude = c.state[net_slot(Agent::Claude)].lock().unwrap();
        c.agent_for(
            Agent::Codex,
            "https://chatgpt.com/backend-api/codex",
            &AgentsFile::default(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn process_env_keeps_non_utf8_value() {
        use std::os::unix::ffi::OsStringExt;

        let (key, value) = env_pair(
            std::ffi::OsString::from("HTTPS_PROXY"),
            std::ffi::OsString::from_vec(vec![b'h', b':', 0xff]),
        )
        .unwrap();
        assert_eq!(key, "HTTPS_PROXY");
        assert_eq!(value, "h:\u{fffd}");
    }

    /// §4.3: агент ureq на пару (агент, прокси): прокси агента, `NO_PROXY` — напрямую, другой агент
    /// без прокси — напрямую; файл изменён — новый прокси, прежние агенты ureq этого агента
    /// отброшены; в журнале — признаки без значений.
    #[test]
    fn net_cache_agent_per_proxy() {
        let home = tmp("proxy-net-cache-agents");
        let dotenv = home.join(".codex").join(".env");
        put(
            &dotenv,
            "HTTPS_PROXY=http://127.0.0.1:1111\nNO_PROXY=.direct.test\n",
            past(0),
        );
        let c = cache(&home, Vec::new());
        assert_eq!(
            codex_port(&c, "https://chatgpt.com/backend-api/codex"),
            Some(1111)
        );
        assert_eq!(codex_port(&c, "https://gw.direct.test/v1"), None);
        let claude = c
            .agent_for(
                Agent::Claude,
                "https://api.anthropic.com/v1",
                &AgentsFile::default(),
            )
            .unwrap();
        assert_eq!(proxy_port(&claude), None);
        assert_eq!(
            c.state
                .iter()
                .map(|s| s.lock().unwrap().agents.len())
                .sum::<usize>(),
            3
        );
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:22222\n", past(10));
        assert_eq!(
            codex_port(&c, "https://chatgpt.com/backend-api/codex"),
            Some(22222)
        );
        let st = c.state[net_slot(Agent::Codex)].lock().unwrap();
        assert!(
            !st.agents
                .keys()
                .any(|(a, p)| *a == "codex" && p.as_deref() == Some("http://127.0.0.1:1111")),
            "прежний прокси Codex отброшен"
        );
        drop(st);
        let st = c.state[net_slot(Agent::Claude)].lock().unwrap();
        assert!(st.agents.keys().any(|(a, _)| *a == "claude-code"));
        drop(st);
        let log = log_of(&home);
        assert!(
            log.contains("прокси codex: AgentNet { https: задано"),
            "{log}"
        );
        assert!(!log.contains("1111") && !log.contains("22222"), "{log}");
    }

    /// Рецензия задачи 2, M3: запись той же длины под тем же временем изменения замечается, пока
    /// файл не устоялся (время изменения позже чтения минус запас); устоявшийся файл без смены
    /// отметки не перечитывается.
    #[test]
    fn net_cache_rereads_same_length_rewrite() {
        let home = tmp("proxy-net-cache-m3");
        let dotenv = home.join(".codex").join(".env");
        let fresh = SystemTime::now() + Duration::from_secs(3600);
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:1111\n", fresh);
        let c = cache(&home, Vec::new());
        assert_eq!(codex_port(&c, "https://chatgpt.com/x"), Some(1111));
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:2222\n", fresh);
        assert_eq!(
            codex_port(&c, "https://chatgpt.com/x"),
            Some(2222),
            "та же отметка, файл не устоялся — перечитан"
        );
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:3333\n", past(0));
        assert_eq!(codex_port(&c, "https://chatgpt.com/x"), Some(3333));
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:4444\n", past(0));
        assert_eq!(
            codex_port(&c, "https://chatgpt.com/x"),
            Some(3333),
            "устоявшийся файл под той же отметкой — из кэша"
        );
    }

    /// Рецензия задачи 2 (перенос в задачу 3): файл не читается — прежние значения из файла, сбой в
    /// журнале один раз и без значений; файл исправлен — новые значения со следующего запроса.
    #[test]
    fn net_cache_keeps_good_on_read_failure() {
        let home = tmp("proxy-net-cache-good");
        let dotenv = home.join(".codex").join(".env");
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:1111\n", past(0));
        let c = cache(&home, kv(&[("HTTPS_PROXY", "http://127.0.0.1:3333")]));
        assert_eq!(codex_port(&c, "https://chatgpt.com/x"), Some(1111));
        // каталог на месте файла: файл есть, но не читается
        std::fs::remove_file(&dotenv).unwrap();
        std::fs::create_dir(&dotenv).unwrap();
        for _ in 0..3 {
            assert_eq!(codex_port(&c, "https://chatgpt.com/x"), Some(1111));
        }
        let log = log_of(&home);
        assert_eq!(log.matches("не читается").count(), 1, "{log}");
        assert!(log.contains("по прежнему содержимому файла"), "{log}");
        std::fs::remove_dir(&dotenv).unwrap();
        put(&dotenv, "HTTPS_PROXY=http://127.0.0.1:2222\n", past(1));
        assert_eq!(codex_port(&c, "https://chatgpt.com/x"), Some(2222));
        let log = log_of(&home);
        assert!(log.contains(".env снова читается"), "{log}");
        assert!(!log.contains("1111") && !log.contains("3333"), "{log}");
    }

    /// Решение контроллера M9.1 (задача 3): файл не разбирается с запуска — прокси только из
    /// окружения, как без файла, а не отказ; сбой в журнале один раз и без содержимого файла; нет
    /// файла — не сбой.
    #[test]
    fn net_cache_failure_without_good_uses_env() {
        let home = tmp("proxy-net-cache-bad");
        let settings = home.join(".claude").join("settings.json");
        let secret = secret_proxy();
        put(
            &settings,
            &format!("{{\"env\": {{\"HTTPS_PROXY\": \"{secret}"),
            past(0),
        );
        let c = cache(&home, kv(&[("HTTPS_PROXY", "http://127.0.0.1:3333")]));
        let url = "https://api.anthropic.com/v1/messages";
        for _ in 0..2 {
            let a = c
                .agent_for(Agent::Claude, url, &AgentsFile::default())
                .unwrap();
            assert_eq!(proxy_port(&a), Some(3333));
        }
        let log = log_of(&home);
        assert_eq!(
            log.matches("из окружения посредника, как без файла")
                .count(),
            1,
            "{log}"
        );
        assert!(
            log.contains("settings.json не читается (JSON оборван"),
            "{log}"
        );
        assert!(!log.contains(&secret), "{log}");
        std::fs::remove_file(&settings).unwrap();
        let a = c
            .agent_for(Agent::Claude, url, &AgentsFile::default())
            .unwrap();
        assert_eq!(proxy_port(&a), Some(3333));
        assert_eq!(log_of(&home).matches("не читается").count(), 1);
        let log = log_of(&home);
        assert!(log.contains("settings.json удалён"), "{log}");
        assert!(!log.contains("settings.json снова читается"), "{log}");
    }

    /// Модуль: SOCKS и неразбираемый адрес прокси — отказ без значения, а не прямой путь; в
    /// журнале — строка на прокси, не на запрос.
    #[test]
    fn net_cache_refuses_unsupported_proxy() {
        let home = tmp("proxy-net-cache-socks");
        let dotenv = home.join(".codex").join(".env");
        let socks = ["socks5://", "us", "er:pa", "ss@h:1080"].concat();
        put(&dotenv, &format!("ALL_PROXY={socks}\n"), past(0));
        let c = cache(&home, Vec::new());
        for _ in 0..2 {
            let e = c
                .agent_for(
                    Agent::Codex,
                    "https://chatgpt.com/x",
                    &AgentsFile::default(),
                )
                .unwrap_err();
            assert!(e.why.contains("SOCKS") && !e.why.contains(&socks), "{e}");
        }
        put(&dotenv, "ALL_PROXY=ftp://h:21\n", past(1));
        let e = c
            .agent_for(
                Agent::Codex,
                "https://chatgpt.com/x",
                &AgentsFile::default(),
            )
            .unwrap_err();
        assert!(e.why.contains("не разбирается"), "{e}");
        let log = log_of(&home);
        assert_eq!(log.matches("SOCKS").count(), 1, "{log}");
        assert!(!log.contains(&socks) && !log.contains("ftp://"), "{log}");
    }

    /// Решение контроллера M9.1 (рецензия задачи 9, раунд 2, c): источник прокси включённого
    /// агента — `.env` рядом с его файлом настроек из `agents.json`, а не каталог по окружению
    /// посредника; другой файл в `agents.json` — источник сменился, прежний кэш забыт; не
    /// включён — каталог по окружению.
    #[test]
    fn enabled_agent_source_from_recorded_file() {
        let home = tmp("proxy-net-recorded-file");
        put(
            &home.join(".codex").join(".env"),
            "HTTPS_PROXY=http://127.0.0.1:3333\n",
            past(0),
        );
        put(
            &home.join("codex-a").join(".env"),
            "HTTPS_PROXY=http://127.0.0.1:2222\n",
            past(0),
        );
        put(
            &home.join("codex-b").join(".env"),
            "HTTPS_PROXY=http://127.0.0.1:4444\n",
            past(0),
        );
        let af_in = |dir: &str| {
            let e = super::super::agents_file::AgentEntry {
                enabled: true,
                file: home.join(dir).join("config.toml").display().to_string(),
                ..Default::default()
            };
            let mut af = AgentsFile::default();
            af.agents.insert("codex".into(), e);
            af
        };
        let c = cache(&home, Vec::new());
        let url = "https://chatgpt.com/backend-api/codex/responses";
        let port = |af: &AgentsFile| proxy_port(&c.agent_for(Agent::Codex, url, af).unwrap());
        assert_eq!(port(&af_in("codex-a")), Some(2222));
        assert_eq!(port(&af_in("codex-b")), Some(4444));
        assert_eq!(port(&AgentsFile::default()), Some(3333));
        let mut off = af_in("codex-a");
        off.agents.get_mut("codex").unwrap().enabled = false;
        assert_eq!(port(&off), Some(3333));
    }

    /// `agents.json` с записью Claude Code: наши `env.NO_PROXY` и `env.no_proxy` (`ours`) и
    /// прежние значения файла (`saved`).
    fn claude_agents(ours: &str, saved_upper: Option<&str>) -> AgentsFile {
        let mut e = super::super::agents_file::AgentEntry {
            enabled: true,
            ..Default::default()
        };
        for k in ["env.NO_PROXY", "env.no_proxy"] {
            e.ours.insert(k.into(), ours.into());
        }
        e.saved
            .insert("env.NO_PROXY".into(), saved_upper.map(str::to_string));
        e.saved.insert("env.no_proxy".into(), None);
        let mut af = AgentsFile::default();
        af.agents.insert("claude-code".into(), e);
        af
    }

    /// Решение контроллера M9.1 (перенос из задачи 3, §4.3): `NO_PROXY` Claude — без добавки
    /// `zam proxy enable`. Шлюз пользователя на петле при прокси агента:
    /// 1. в настройках наши `NO_PROXY` и `no_proxy` с `127.0.0.1` — по `agents.json` прежний
    ///    `NO_PROXY` (`corp.test`) без петли: к шлюзу — через прокси, `corp.test` — напрямую;
    /// 2. без записи в `agents.json` — значение файла как есть: петля напрямую;
    /// 3. пользователь сменил ключ после включения — его значение как есть;
    /// 4. прежнего ключа не было — окружение посредника.
    #[test]
    fn claude_no_proxy_without_our_addition() {
        let home = tmp("proxy-net-claude-undo");
        let path = home.join(".claude").join("settings.json");
        let ours = "corp.test,127.0.0.1,localhost";
        let gw = "http://127.0.0.1:4000/v1/messages";
        let text = format!(
            r#"{{"env":{{"HTTPS_PROXY":"http://127.0.0.1:1111","NO_PROXY":"{ours}",
                "no_proxy":"{ours}"}}}}"#
        );
        put(&path, &text, past(0));
        let c = cache(&home, Vec::new());
        let port = |c: &NetCache, url: &str, af: &AgentsFile| {
            proxy_port(&c.agent_for(Agent::Claude, url, af).unwrap())
        };
        // 1
        let af = claude_agents(ours, Some("corp.test"));
        assert_eq!(port(&c, gw, &af), Some(1111), "петля — через прокси агента");
        assert_eq!(port(&c, "https://api.corp.test/v1", &af), None);
        // 2: тот же файл без agents.json — кэш пересчитан
        assert_eq!(port(&c, gw, &AgentsFile::default()), None);
        // 3: пользователь сменил NO_PROXY и no_proxy после включения
        let edited = text.replace(ours, "127.0.0.1");
        put(&path, &edited, past(1));
        assert_eq!(port(&c, gw, &af), None, "своё значение пользователя");
        // 4: прежнего NO_PROXY не было — окружение посредника
        put(&path, &text, past(2));
        let c = cache(&home, kv(&[("NO_PROXY", "x.test")]));
        let af = claude_agents(ours, None);
        assert_eq!(port(&c, gw, &af), Some(1111));
        assert_eq!(port(&c, "https://x.test/v1", &af), None);
    }

    /// `zam proxy enable` (Codex): прокси без петли в `NO_PROXY` — к посреднику через прокси;
    /// `*`, IP и подсеть петли — мимо; без прокси — мимо.
    #[test]
    fn loopback_via_proxy_cases() {
        let net = |no: Option<&str>| AgentNet {
            https: Some("http://p:1".into()),
            http: None,
            all: None,
            no_proxy: no.map(str::to_string),
        };
        assert!(loopback_via_proxy(&net(None), 7811));
        assert!(loopback_via_proxy(&net(Some("localhost")), 7811));
        for no in ["127.0.0.1", "*", "127.0.0.0/8", "localhost,127.0.0.1:7811"] {
            assert!(!loopback_via_proxy(&net(Some(no)), 7811), "{no}");
        }
        assert!(loopback_via_proxy(&net(Some("127.0.0.1:9")), 7811));
        assert!(!loopback_via_proxy(&AgentNet::default(), 7811));
    }
}
