//! Выпуски на GitHub (M8.9 §4): запрос к API, выбор кандидата, имя комплекта, `SHA256SUMS`.
//!
//! - **Запрос** ([`list`], [`by_tag`]) — `GET {api_url}/repos/{repo}/releases?per_page=30` и
//!   `…/releases/tags/v<версия>` с заголовками `Accept: application/vnd.github+json`,
//!   `X-GitHub-Api-Version: 2022-11-28`, `User-Agent: zam-server` (без версии и сведений о
//!   владельце), `If-None-Match` с прошлым `ETag` (304 не тратит лимит GitHub). Срок попытки —
//!   [`TIMEOUT`], тело — до [`BODY_MAX`], прокси — из окружения, кроме адресов петли (как
//!   `zam_fetch::download`). Блокирующий (`ureq`): вызывающий зовёт из `spawn_blocking`.
//! - **Повторы** (M8.9 T11): сбой сети, 5xx и 429 без срока сброса — до трёх повторов после пауз
//!   [`RETRY_PAUSES`] (2, 5, 10 с); лимит со сбросом не дальше [`RESET_WAIT_MAX`] (60 с) —
//!   пауза до сброса и повтор (тоже из трёх); иначе — ошибка сразу. 4xx — без повтора. Весь круг
//!   (попытки, паузы, ожидание сброса) — не дольше потолка: [`ROUND_MAX`] (5 мин), у «Проверить
//!   сейчас» — [`ROUND_MANUAL`] (50 с, [`list_within`]); срок попытки — не дольше остатка круга,
//!   повтор — только если пауза и [`ATTEMPT_MIN`] на попытку в остаток помещаются.
//! - **Лимит** — 403/429 с `x-ratelimit-remaining: 0` (сброс — `x-ratelimit-reset`, секунды
//!   Unix) или с `retry-after`; 429 без них — лимит без времени сброса
//!   ([`ReleasesError::RateLimited`]).
//! - **Разбор** — выпуск с тегом не `v<версия>` ([`zam_core::version::parse`]) пропускается
//!   **[решение исполнителя M8.9]**: помощник обновления берёт выпуск по тегу `v<версия>`
//!   ([`by_tag`]), другой тег он не нашёл бы; заметки (`body`) — до [`NOTES_MAX_CHARS`] символов.
//! - **Кандидат** ([`pick`]) — не черновик, новее своей версии, есть архив комплекта своей
//!   платформы и сборки ([`asset_name`]) и `SHA256SUMS`; самый новый. Новее доступного, но
//!   негодный (нет архива или `SHA256SUMS`) — [`Pick::newer_without_asset`], чего нет —
//!   [`Pick::missing`] (M8.10 §11, D06).
//! - **Ошибка** (M8.10 §11, D05) — по виду: нет связи ([`ReleasesError::Net`]), ответ не 2xx
//!   ([`ReleasesError::Status`]; 404 списка — с советом проверить `[update] repo`), нет выпуска с
//!   тегом ([`ReleasesError::NoRelease`]: 404 у [`by_tag`] — проверить версию и репозиторий),
//!   лимит, ответ не разобран, внутренний сбой проверки ([`ReleasesError::Internal`]).

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use zam_core::version::{self, Version};

/// Выпусков на страницу запроса (новые первыми; старше 30-го — не кандидаты).
pub const PER_PAGE: u32 = 30;
/// Срок одной попытки запроса целиком (соединение, ответ, тело).
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// Паузы перед повторами запроса при сбое сети, 5xx и 429 без срока сброса (M8.9 T11).
pub const RETRY_PAUSES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
/// Лимит GitHub со сбросом не дальше этого — пауза до сброса и повтор; дальше — ошибка сразу.
pub const RESET_WAIT_MAX: Duration = Duration::from_secs(60);
/// Потолок круга повторов запроса — попытки, паузы и ожидание сброса лимита вместе (M8.9 T11,
/// раунд правок 1): фоновая проверка и помощник обновления не висят на GitHub дольше.
pub const ROUND_MAX: Duration = Duration::from_secs(5 * 60);
/// Потолок круга у «Проверить сейчас» (`POST /admin/update/check`, `zam-server update check`):
/// запрос администратора — синхронный, вместе с ожиданием идущей проверки он укладывается в минуту.
pub const ROUND_MANUAL: Duration = Duration::from_secs(50);
/// Повтор начинается, только если после паузы на попытку остаётся хотя бы столько.
pub const ATTEMPT_MIN: Duration = Duration::from_secs(1);
/// Предел тела ответа, байт (4 МиБ).
pub const BODY_MAX: u64 = 4 << 20;
/// Предел заметок выпуска, символов.
pub const NOTES_MAX_CHARS: usize = 20_000;
/// Файл сумм выпуска.
pub const SUMS_NAME: &str = "SHA256SUMS";
/// Версия REST API GitHub (`X-GitHub-Api-Version`).
pub const API_VERSION: &str = "2022-11-28";
/// `User-Agent` запросов: без версии и сведений о владельце.
pub const USER_AGENT: &str = "zam-server";
/// Предел текста ошибки GitHub (`message`) в ошибке, символов.
const MESSAGE_MAX_CHARS: usize = 200;

/// Файл выпуска: имя, размер, ссылка загрузки (`browser_download_url`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

/// Выпуск: версия из тега `v<версия>`, признаки, время публикации (как у GitHub, RFC 3339),
/// страница выпуска, заметки (до [`NOTES_MAX_CHARS`]) и файлы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    pub draft: bool,
    pub prerelease: bool,
    pub published_at: Option<String>,
    pub html_url: String,
    pub notes: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// Файл выпуска по имени.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// Итог [`list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// 304: список не изменился с `ETag`, переданного в запросе.
    NotModified,
    /// Список выпусков (теги не `v<версия>` пропущены) и `ETag` ответа.
    Fresh {
        releases: Vec<Release>,
        etag: Option<String>,
    },
}

/// Ошибка запроса выпусков; текст — для администратора.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleasesError {
    /// Нет связи: соединение, имя, прокси, срок, обрыв тела.
    #[error("нет связи с GitHub: {0}")]
    Net(String),
    /// Ответ не 2xx и не лимит: код и `message` GitHub (пусто — без него).
    #[error("{}", status_text(.code, .text))]
    Status { code: u16, text: String },
    /// Лимит запросов GitHub; `reset_at` — время сброса, секунды Unix.
    #[error("{}", rate_limited_text(.reset_at))]
    RateLimited { reset_at: Option<i64> },
    /// Ответ не разобран: не JSON, не тот вид, больше [`BODY_MAX`].
    #[error("ответ GitHub не разобран: {0}")]
    Invalid(String),
    /// Выпуска с тегом `tag` нет: 404 у [`by_tag`] — опечатка в версии или чужой `[update] repo`
    /// (раунд 1 рецензии T3, Minor 5: совет только про репозиторий здесь неверен; текст —
    /// **[решение исполнителя M8.10]**).
    #[error("выпуска {tag} на GitHub нет (код 404) — проверьте версию и [update] repo")]
    NoRelease { tag: String },
    /// Внутренний сбой проверки: поток запроса прерван паникой — не связь и не GitHub (раунд 1
    /// рецензии T3, Minor 6; вариант и текст — **[решение исполнителя M8.10]**).
    #[error("внутренний сбой проверки выпусков: {0}")]
    Internal(String),
}

/// «GitHub ответил кодом N[: message]»; 404 списка — нет репозитория: совет проверить
/// `[update] repo` (выпуск по тегу — [`ReleasesError::NoRelease`]).
fn status_text(code: &u16, text: &str) -> String {
    let mut t = format!("GitHub ответил кодом {code}");
    if !text.is_empty() {
        t.push_str(": ");
        t.push_str(text);
    }
    if *code == 404 {
        t.push_str(" — проверьте [update] repo");
    }
    t
}

fn rate_limited_text(reset_at: &Option<i64>) -> String {
    match reset_at.and_then(|s| jiff::Timestamp::from_second(s).ok()) {
        Some(t) => format!(
            "GitHub ограничил число запросов: следующая проверка — не раньше {}",
            t.strftime("%Y-%m-%d %H:%M UTC")
        ),
        None => "GitHub ограничил число запросов: повторите проверку позже".into(),
    }
}

/// Имя архива комплекта сервера: `zam-server-<V>-<платформа>-<сборка>.zip` для Windows,
/// `.tar.gz` — для прочих платформ.
pub fn asset_name(version: &Version, platform: &str, flavor: &str) -> String {
    let ext = if platform.starts_with("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("zam-server-{version}-{platform}-{flavor}.{ext}")
}

/// Чего нет в выпуске новее доступного ([`Pick::missing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// Нет архива комплекта этой платформы и сборки (и, может быть, `SHA256SUMS`).
    Asset,
    /// Архив есть, `SHA256SUMS` нет: проверить архив нечем — обновление кнопкой невозможно.
    Sums,
}

impl Missing {
    /// Код в API (`newer_missing`): `no_asset` | `no_sums`.
    pub fn code(self) -> &'static str {
        match self {
            Missing::Asset => "no_asset",
            Missing::Sums => "no_sums",
        }
    }
}

/// Итог [`pick`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pick {
    /// Самый новый годный выпуск новее своей версии.
    pub available: Option<Release>,
    /// Самый новый выпуск новее своей версии и новее `available`, но без архива комплекта этой
    /// платформы и сборки или без `SHA256SUMS` («вышла X, комплекта для платформы нет»).
    pub newer_without_asset: Option<Version>,
    /// Чего нет в [`Pick::newer_without_asset`] (есть он — есть и причина).
    pub missing: Option<Missing>,
}

/// Кандидат на обновление из `releases` (порядок списка не важен). Без `SHA256SUMS` выпуск тоже
/// негоден **[решение исполнителя M8.9]**: архив без сумм проверить нечем.
pub fn pick(releases: &[Release], current: &Version, platform: &str, flavor: &str) -> Pick {
    let mut newer: Vec<&Release> = releases
        .iter()
        .filter(|r| !r.draft && r.version > *current)
        .collect();
    newer.sort_by(|a, b| b.version.cmp(&a.version));
    let missing = |r: &Release| {
        if r.asset(&asset_name(&r.version, platform, flavor)).is_none() {
            Some(Missing::Asset)
        } else if r.asset(SUMS_NAME).is_none() {
            Some(Missing::Sums)
        } else {
            None
        }
    };
    let available = newer
        .iter()
        .find(|r| missing(r).is_none())
        .map(|r| (*r).clone());
    let without = newer
        .iter()
        .find_map(|r| missing(r).map(|m| (r, m)))
        .filter(|(r, _)| available.as_ref().is_none_or(|a| r.version > a.version));
    Pick {
        available,
        newer_without_asset: without.map(|(r, _)| r.version.clone()),
        missing: without.map(|(_, m)| m),
    }
}

/// Суммы `SHA256SUMS`: имя файла → hex в нижнем регистре. Строки `<hex>  <имя>` (текстовый
/// режим `sha256sum`) и `<hex> *<имя>` (двоичный); `\r` в конце и BOM в начале отбрасываются;
/// строки не этого вида (hex не из 64 знаков, нет имени) пропускаются.
pub fn parse_sha256sums(text: &str) -> HashMap<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some((hex, rest)) = line.split_at_checked(64) else {
            continue;
        };
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let name = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .unwrap_or("");
        if !name.is_empty() {
            out.insert(name.to_string(), hex.to_ascii_lowercase());
        }
    }
    out
}

/// Список выпусков `repo` (новые первыми, до [`PER_PAGE`]); `etag` — прошлый `ETag`
/// (`If-None-Match`): не изменилось — [`Listing::NotModified`]. Круг повторов — до [`ROUND_MAX`].
pub fn list(api_url: &str, repo: &str, etag: Option<&str>) -> Result<Listing, ReleasesError> {
    list_within(api_url, repo, etag, ROUND_MAX)
}

/// [`list`] с потолком круга повторов `round` ([`ROUND_MANUAL`] у «Проверить сейчас»).
pub fn list_within(
    api_url: &str,
    repo: &str,
    etag: Option<&str>,
    round: Duration,
) -> Result<Listing, ReleasesError> {
    let url = format!(
        "{}/repos/{repo}/releases?per_page={PER_PAGE}",
        api_url.trim_end_matches('/')
    );
    let resp = get(&url, etag, round)?;
    if resp.status().as_u16() == 304 {
        return Ok(Listing::NotModified);
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let Value::Array(items) = read_json(resp)? else {
        return Err(ReleasesError::Invalid("ожидался список выпусков".into()));
    };
    let releases = items.into_iter().filter_map(release_of).collect();
    Ok(Listing::Fresh { releases, etag })
}

/// Выпуск с тегом `v<version>`; нет такого (404) — [`ReleasesError::NoRelease`]. Круг повторов —
/// до [`ROUND_MAX`].
pub fn by_tag(api_url: &str, repo: &str, version: &Version) -> Result<Release, ReleasesError> {
    let url = format!(
        "{}/repos/{repo}/releases/tags/v{version}",
        api_url.trim_end_matches('/')
    );
    let resp = get(&url, None, ROUND_MAX).map_err(|e| match e {
        ReleasesError::Status { code: 404, .. } => ReleasesError::NoRelease {
            tag: format!("v{version}"),
        },
        e => e,
    })?;
    let r = release_of(read_json(resp)?)
        .ok_or_else(|| ReleasesError::Invalid(format!("выпуск v{version} без тега v<версия>")))?;
    if r.version != *version {
        return Err(ReleasesError::Invalid(format!(
            "вместо выпуска v{version} пришёл {}",
            r.tag
        )));
    }
    Ok(r)
}

/// `GET url` с заголовками §4 и повторами (см. модуль) в круге не дольше `round`: 2xx и 304 —
/// ответ, лимит — [`ReleasesError::RateLimited`], сбой связи — [`ReleasesError::Net`], прочее —
/// [`ReleasesError::Status`] с кодом и `message` GitHub; после повторов или по потолку круга —
/// итог последней попытки.
fn get(
    url: &str,
    etag: Option<&str>,
    round: Duration,
) -> Result<ureq::http::Response<ureq::Body>, ReleasesError> {
    let started = std::time::Instant::now();
    let mut n = 0;
    loop {
        let timeout = TIMEOUT.min(round.saturating_sub(started.elapsed()));
        let (r, again) = match get_once(url, etag, timeout) {
            Ok(resp) => return Ok(resp),
            Err(f) => (f.error, f.again),
        };
        let pause = match again {
            Again::No => None,
            Again::Pause => RETRY_PAUSES.get(n).copied(),
            Again::At(reset) => {
                let left = reset.saturating_sub(zam_store::time::now().as_second());
                let max = i64::try_from(RESET_WAIT_MAX.as_secs()).unwrap_or(i64::MAX);
                (n < RETRY_PAUSES.len() && left <= max)
                    .then(|| Duration::from_secs(u64::try_from(left.max(1)).unwrap_or(1)))
            }
        };
        let Some(p) = pause.filter(|p| fits(started.elapsed(), scaled(*p), round)) else {
            return Err(r);
        };
        tracing::info!(
            error = %r,
            pause_ms = u64::try_from(p.as_millis()).unwrap_or(u64::MAX),
            "запрос к GitHub не удался — повтор"
        );
        std::thread::sleep(scaled(p));
        n += 1;
    }
}

/// Повтор после паузы `pause` укладывается в круг `round` (прошло `spent`): пауза и хотя бы
/// [`ATTEMPT_MIN`] на попытку.
fn fits(spent: Duration, pause: Duration, round: Duration) -> bool {
    spent.saturating_add(pause).saturating_add(ATTEMPT_MIN) <= round
}

/// Повторять ли неудачную попытку [`get_once`].
enum Again {
    No,
    /// Сбой сети, 5xx, 429 без срока сброса — пауза из [`RETRY_PAUSES`].
    Pause,
    /// Лимит со временем сброса (секунды Unix) — пауза до него, если близко.
    At(i64),
}

/// Неудача одной попытки: ошибка и повтор.
struct Failed {
    error: ReleasesError,
    again: Again,
}

/// Пауза повтора: в тестах (фича `test-hooks`) секунда — короче ([`test_hooks::set_second`]).
fn scaled(d: Duration) -> Duration {
    #[cfg(feature = "test-hooks")]
    if let Some(unit) = test_hooks::second() {
        return unit.mul_f64(d.as_secs_f64());
    }
    d
}

/// Сбой сети, который стоит повтора: срок, обрыв, отказ соединения, имя не разрешилось.
fn transient(e: &ureq::Error) -> bool {
    matches!(
        e,
        ureq::Error::Timeout(_)
            | ureq::Error::Io(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::ConnectProxyFailed(_)
    )
}

/// Одна попытка [`get`] со сроком `timeout` ([`TIMEOUT`] или остаток круга).
fn get_once(
    url: &str,
    etag: Option<&str>,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, Failed> {
    let mut cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT);
    if zam_fetch::is_loopback(url) {
        cfg = cfg.proxy(None);
    }
    // M8.9 §5.2: запрос к https:// не уходит перенаправлением на http://
    if zam_fetch::is_https(url) {
        cfg = cfg.https_only(true);
    }
    let agent: ureq::Agent = cfg.build().into();
    let mut rb = agent
        .get(url)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", API_VERSION);
    if let Some(e) = etag {
        rb = rb.header("if-none-match", e);
    }
    let resp = rb.call().map_err(|e| Failed {
        again: if transient(&e) {
            Again::Pause
        } else {
            Again::No
        },
        error: ReleasesError::Net(e.to_string()),
    })?;
    let status = resp.status().as_u16();
    if (200..300).contains(&status) || status == 304 {
        return Ok(resp);
    }
    if let Some(e) = rate_limited(status, resp.headers()) {
        let again = match &e {
            ReleasesError::RateLimited {
                reset_at: Some(reset),
            } => Again::At(*reset),
            _ if status == 429 => Again::Pause,
            _ => Again::No,
        };
        return Err(Failed { error: e, again });
    }
    let message = resp
        .into_body()
        .with_config()
        .limit(64 << 10)
        .read_to_vec()
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["message"].as_str().map(clean_message))
        .unwrap_or_default();
    Err(Failed {
        error: ReleasesError::Status {
            code: status,
            text: message,
        },
        again: if (500..=599).contains(&status) {
            Again::Pause
        } else {
            Again::No
        },
    })
}

/// Лимит GitHub (документация REST «Rate limits»): 403/429 с `x-ratelimit-remaining: 0`
/// (первичный, сброс — `x-ratelimit-reset`) или с `retry-after` (вторичный, сброс — через столько
/// секунд); 429 без них — лимит без времени сброса; 403 без них — не лимит (нет доступа).
fn rate_limited(status: u16, h: &ureq::http::HeaderMap) -> Option<ReleasesError> {
    if status != 403 && status != 429 {
        return None;
    }
    let num = |name: &str| -> Option<i64> { h.get(name)?.to_str().ok()?.trim().parse().ok() };
    if num("x-ratelimit-remaining") == Some(0) {
        return Some(ReleasesError::RateLimited {
            reset_at: num("x-ratelimit-reset"),
        });
    }
    if let Some(after) = num("retry-after").filter(|s| *s >= 0) {
        let now = zam_store::time::now().as_second();
        return Some(ReleasesError::RateLimited {
            reset_at: Some(now.saturating_add(after)),
        });
    }
    (status == 429).then_some(ReleasesError::RateLimited { reset_at: None })
}

/// Текст `message` GitHub для ошибки: без управляющих символов, до [`MESSAGE_MAX_CHARS`].
fn clean_message(m: &str) -> String {
    m.chars()
        .filter(|c| !c.is_control())
        .take(MESSAGE_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Тело ответа как JSON, не больше [`BODY_MAX`].
fn read_json(resp: ureq::http::Response<ureq::Body>) -> Result<Value, ReleasesError> {
    let bytes = resp
        .into_body()
        .with_config()
        .limit(BODY_MAX)
        .read_to_vec()
        .map_err(|e| match e {
            ureq::Error::BodyExceedsLimit(_) => {
                ReleasesError::Invalid(format!("ответ больше {} МиБ", BODY_MAX >> 20))
            }
            e => ReleasesError::Net(e.to_string()),
        })?;
    serde_json::from_slice(&bytes).map_err(|e| ReleasesError::Invalid(format!("не JSON: {e}")))
}

/// Поля выпуска GitHub REST, которые читает сервер.
#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

/// Выпуск из объекта GitHub; не тот вид или тег не `v<версия>` — `None` (выпуск пропускается,
/// список — нет).
fn release_of(v: Value) -> Option<Release> {
    let r: GhRelease = serde_json::from_value(v).ok()?;
    let version = version::parse(r.tag_name.strip_prefix('v')?)?;
    // тег — ровно `v<версия>`: хвост `(sha)` и пробелы `parse` пропустил бы
    if r.tag_name != format!("v{version}") {
        return None;
    }
    Some(Release {
        version,
        tag: r.tag_name,
        draft: r.draft,
        prerelease: r.prerelease,
        published_at: r.published_at,
        html_url: r.html_url,
        notes: r
            .body
            .unwrap_or_default()
            .chars()
            .take(NOTES_MAX_CHARS)
            .collect(),
        assets: r
            .assets
            .into_iter()
            .map(|a| Asset {
                name: a.name,
                size: a.size,
                url: a.browser_download_url,
            })
            .collect(),
    })
}

/// Тестовые точки (фича `test-hooks`): длина «секунды» пауз повторов и ожидания сброса лимита —
/// тесты идут миллисекунды. Настройка общая для процесса.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod test_hooks {
    use std::sync::Mutex;
    use std::time::Duration;

    static SECOND: Mutex<Option<Duration>> = Mutex::new(None);

    /// Секунда пауз [`super::RETRY_PAUSES`] и ожидания сброса лимита — `unit`.
    pub fn set_second(unit: Duration) {
        *SECOND.lock().unwrap_or_else(|e| e.into_inner()) = Some(unit);
    }

    pub(super) fn second() -> Option<Duration> {
        *SECOND.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.9 T11, раунд правок 1 (m5): повтор — только если пауза и [`ATTEMPT_MIN`] помещаются в
    /// остаток круга; потолки круга — 5 мин и 50 с.
    #[test]
    fn round_fits_pause_and_attempt() {
        let s = Duration::from_secs;
        assert_eq!((ROUND_MAX, ROUND_MANUAL), (s(300), s(50)));
        assert!(fits(s(0), s(2), s(50)));
        assert!(fits(s(39), s(10), s(50)));
        assert!(!fits(s(40), s(10), s(50)));
        // лимит со сбросом через 60 с — в круге «Проверить сейчас» не ждём
        assert!(!fits(s(0), RESET_WAIT_MAX, ROUND_MANUAL));
        assert!(fits(s(0), RESET_WAIT_MAX, ROUND_MAX));
        assert!(!fits(s(240), RESET_WAIT_MAX, ROUND_MAX));
    }

    /// Тег — ровно `v<версия>`: без `v`, с хвостом в скобках и с пробелами выпуск пропускается.
    #[test]
    fn release_tag_must_be_v_version() {
        let obj = |tag: &str| serde_json::json!({"tag_name": tag, "assets": []});
        assert!(release_of(obj("v0.0.34-m9")).is_some());
        for tag in [
            "0.0.34",
            "v0.0.34 (abc)",
            " v0.0.34",
            "vv0.0.34",
            "nightly",
            "v0.0",
        ] {
            assert!(release_of(obj(tag)).is_none(), "{tag}");
        }
        // не объект выпуска — пропуск, не паника
        assert!(release_of(serde_json::json!({"name": "x"})).is_none());
        assert!(release_of(serde_json::json!(42)).is_none());
    }

    /// Поддельный API на петле: каждое соединение получает ответ кодом `status` с телом `body`.
    fn serve(status: u16, body: &'static str) -> String {
        serve_counted(status, body).0
    }

    /// [`serve`] и счётчик принятых соединений (попыток клиента).
    fn serve_counted(
        status: u16,
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&count);
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { return };
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut req = Vec::new();
                let mut b = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => req.extend_from_slice(&b[..k]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            }
        });
        (url, count)
    }

    /// M8.10 §11, D05: текст ошибки по виду — сети нет («нет связи с GitHub»), ответ не 2xx
    /// («GitHub ответил кодом N» с `message` GitHub), 404 — ещё и «проверьте [update] repo».
    /// Круг 2 с: пауза повтора (2 с) и попытка в него не помещаются — одна попытка.
    #[test]
    fn error_text_by_kind() {
        let round = Duration::from_secs(2);
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let e = list_within(&closed, "o/r", None, round).unwrap_err();
        assert!(matches!(e, ReleasesError::Net(_)), "{e:?}");
        assert!(e.to_string().starts_with("нет связи с GitHub: "), "{e}");

        let api = serve(500, r#"{"message":"Server Error"}"#);
        let e = list_within(&api, "o/r", None, round).unwrap_err();
        assert_eq!(
            e,
            ReleasesError::Status {
                code: 500,
                text: "Server Error".into()
            }
        );
        assert_eq!(e.to_string(), "GitHub ответил кодом 500: Server Error");

        let api = serve(404, r#"{"message":"Not Found"}"#);
        let e = list_within(&api, "o/r", None, round).unwrap_err();
        assert_eq!(
            e.to_string(),
            "GitHub ответил кодом 404: Not Found — проверьте [update] repo"
        );
        // без `message` — только код
        let api = serve(502, "<html>");
        let e = list_within(&api, "o/r", None, round).unwrap_err();
        assert_eq!(e.to_string(), "GitHub ответил кодом 502");
        let e = ReleasesError::Status {
            code: 404,
            text: String::new(),
        };
        assert_eq!(
            e.to_string(),
            "GitHub ответил кодом 404 — проверьте [update] repo"
        );
    }

    /// Раунд 1 рецензии T3, Minor 5: 404 у выпуска по тегу — не «проверьте [update] repo», а
    /// своя ошибка с тегом (опечатка в версии `update apply --to` вероятнее чужого репозитория);
    /// прочие коды — как у списка. 4xx — без повтора, одна попытка.
    #[test]
    fn by_tag_404_names_version() {
        let (api, tries) = serve_counted(404, r#"{"message":"Not Found"}"#);
        let e = by_tag(&api, "o/r", &version::parse("0.0.99").unwrap()).unwrap_err();
        assert_eq!(
            tries.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "4xx — без повтора"
        );
        assert_eq!(
            e,
            ReleasesError::NoRelease {
                tag: "v0.0.99".into()
            }
        );
        assert_eq!(
            e.to_string(),
            "выпуска v0.0.99 на GitHub нет (код 404) — проверьте версию и [update] repo"
        );
        let api = serve(403, r#"{"message":"Forbidden"}"#);
        let e = by_tag(&api, "o/r", &version::parse("0.0.99").unwrap()).unwrap_err();
        assert_eq!(e.to_string(), "GitHub ответил кодом 403: Forbidden");
    }

    /// Выпуск `tag` с файлами `names`.
    fn rel(tag: &str, names: &[&str]) -> Release {
        Release {
            version: version::parse(tag).unwrap(),
            tag: format!("v{tag}"),
            draft: false,
            prerelease: false,
            published_at: None,
            html_url: String::new(),
            notes: String::new(),
            assets: names
                .iter()
                .map(|n| Asset {
                    name: (*n).to_string(),
                    size: 1,
                    url: String::new(),
                })
                .collect(),
        }
    }

    /// M8.10 §11, D06: выпуск новее доступного без архива своей платформы — `Missing::Asset`, с
    /// архивом, но без `SHA256SUMS` — `Missing::Sums`; нет ни того, ни другого — `Asset`; у
    /// годного — причины нет. Коды для API — `no_asset`, `no_sums`.
    #[test]
    fn pick_distinguishes_no_asset_and_no_sums() {
        let cur = version::parse("0.0.33").unwrap();
        let (p, f) = ("windows-x64", "cpu");
        let name = |v: &str| asset_name(&version::parse(v).unwrap(), p, f);
        let ok = rel("0.0.34", &[&name("0.0.34"), SUMS_NAME]);

        let no_sums = rel("0.0.35", &[&name("0.0.35")]);
        let got = pick(&[no_sums, ok.clone()], &cur, p, f);
        assert_eq!(got.available.map(|r| r.tag), Some("v0.0.34".into()));
        assert_eq!(
            got.newer_without_asset.map(|v| v.to_string()),
            Some("0.0.35".into())
        );
        assert_eq!(got.missing, Some(Missing::Sums));

        let no_asset = rel(
            "0.0.36",
            &[SUMS_NAME, "zam-server-0.0.36-linux-x64-cpu.tar.gz"],
        );
        let got = pick(&[no_asset, ok.clone()], &cur, p, f);
        assert_eq!(got.missing, Some(Missing::Asset));
        let empty = rel("0.0.37", &[]);
        assert_eq!(pick(&[empty], &cur, p, f).missing, Some(Missing::Asset));
        // годный — самый новый: причины нет
        let got = pick(&[ok], &cur, p, f);
        assert_eq!((got.newer_without_asset, got.missing), (None, None));
        assert_eq!(
            (Missing::Asset.code(), Missing::Sums.code()),
            ("no_asset", "no_sums")
        );
    }

    #[test]
    fn rate_limit_text_has_reset_time() {
        let e = ReleasesError::RateLimited {
            reset_at: Some(1_796_294_400),
        };
        assert!(e.to_string().contains("2026-12-03 10:40 UTC"), "{e}");
        let e = ReleasesError::RateLimited { reset_at: None };
        assert!(e.to_string().contains("позже"), "{e}");
    }
}
