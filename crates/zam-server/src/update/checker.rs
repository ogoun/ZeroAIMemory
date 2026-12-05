//! Проверка выпусков в процессе сервера (M8.9 §4, §5.4): [`UpdateChecker`] — `AppState::update`
//! и `zam-server update check`.
//!
//! - **Фоновая проверка** ([`UpdateChecker::start`]) — первая через [`FIRST_CHECK`] после старта
//!   (старт её не ждёт), дальше раз в `[update] interval_hours`; останавливается общим сигналом
//!   остановки сервера и [`UpdateChecker::stop`] (`AppState::shutdown`). `check = false` — не
//!   запускается, в сеть сервер не ходит.
//! - **«Проверить сейчас»** ([`UpdateChecker::check_now`]) — не чаще раза в [`MANUAL_GAP`] от
//!   прошлой попытки любой проверки, фоновой или ручной ([`CheckError::TooSoon`], в API — 429)
//!   **[решение исполнителя M8.9]**: интервал бережёт лимит GitHub (60 запросов в час без токена);
//!   часы, ушедшие назад, проверку не блокируют. `check = false` — [`CheckError::Disabled`].
//!   Проверки идут по одной (замок): ручная во время другой ждёт её не дольше
//!   [`MANUAL_LOCK_WAIT`] и получает [`CheckError::Running`] (в API — тоже 429, с другим кодом в
//!   теле). Ручная проверка синхронна (ответ — её итог): круг повторов запроса у неё — до
//!   [`releases::ROUND_MANUAL`] (50 с), у фоновой — до
//!   [`releases::ROUND_MAX`] (5 мин); запрос администратора не держится дольше минуты.
//! - **Запрос** — [`releases::list`] в блокирующем потоке с прошлым `ETag`: 304 оставляет прежний
//!   итог. Лимит GitHub — ошибка со временем сброса; до сброса (не дальше [`RATE_LIMIT_MAX_WAIT`]
//!   от ответа) проверки в сеть не ходят, ручная отвечает прежним итогом.
//! - **Итог** — в памяти процесса: время и ошибка последней проверки, доступный выпуск и «вышла X
//!   без комплекта». Ошибка проверки прежний итог не стирает **[решение исполнителя M8.9]**:
//!   администратор видит последнюю известную версию и причину, по которой она не обновилась.
//! - **Своя версия** не разбирается (подмена отладочной сборки — любой текст, решение R1) —
//!   каждая проверка — ошибка без запроса, без паники. Так же — **сборка** (`cpu|gpu`) не
//!   определилась ([`UpdateChecker::for_running`], M8.10 §11, D07): «не удалось определить сборку
//!   (cpu/gpu): …», доступного выпуска нет **[решение исполнителя M8.10]** — тихий `cpu` предложил
//!   бы gpu-установке чужой комплект.
//!
//! Время — `zam_store::time::now()` (в тестах — замороженные часы); ожидание фоновой проверки —
//! `tokio::time`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use tokio::task::JoinHandle;
use zam_core::version::{self, Version};
use zam_store::time::{self, ser_ts_opt};

use super::releases::{self, Listing, Missing, Release, ReleasesError};
use crate::app::ShutdownSignal;
use crate::config::UpdateSection;

/// Задержка первой фоновой проверки после старта (§4).
pub const FIRST_CHECK: Duration = Duration::from_secs(120);
/// «Проверить сейчас» ждёт идущую проверку не дольше (затем [`CheckError::Running`]): вместе с
/// кругом [`releases::ROUND_MANUAL`] запрос администратора укладывается в минуту.
pub const MANUAL_LOCK_WAIT: Duration = Duration::from_secs(5);
/// «Проверить сейчас» — не чаще (§5.4).
pub const MANUAL_GAP: SignedDuration = SignedDuration::from_secs(60);
/// Дальше этого от ответа сброс лимита не ждём **[решение исполнителя M8.9]**: лимит GitHub
/// сбрасывается каждый час, а неверный `x-ratelimit-reset` зеркала не должен выключить проверку
/// надолго.
pub const RATE_LIMIT_MAX_WAIT: SignedDuration = SignedDuration::from_hours(1);
/// Сборка, которая не определилась ([`UpdateChecker::flavor`]): в API и тексте вместо `cpu|gpu`.
pub const UNKNOWN_FLAVOR: &str = "unknown";

/// Отказ «Проверить сейчас».
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    /// `[update] check = false`.
    #[error("проверка выпусков выключена: [update] check = false")]
    Disabled,
    /// Прошлая попытка проверки — меньше [`MANUAL_GAP`] назад; `left` — сколько осталось до
    /// разрешённой проверки (в API — `Retry-After`, M8.10 §11, D65).
    #[error("проверка выпусков была меньше минуты назад: повторите позже")]
    TooSoon { left: Duration },
    /// Идёт другая проверка (фоновая или ручная) и не кончилась за [`MANUAL_LOCK_WAIT`].
    #[error("проверка выпусков уже идёт: повторите через минуту")]
    Running,
}

/// Архив комплекта доступного выпуска.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssetView {
    pub name: String,
    pub size: u64,
}

/// Доступный выпуск (§4): версия без `v`, время публикации, страница выпуска, заметки (до
/// 20 000 символов) и архив комплекта своей платформы и сборки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseView {
    pub version: String,
    /// Время публикации — в формате остального API (UTC с микросекундами, как `checked_at`), а
    /// не строкой GitHub (ревью M8.9 T2: странице — один формат); не разобрано — `null`.
    #[serde(serialize_with = "ser_ts_opt")]
    pub published_at: Option<Timestamp>,
    pub html_url: String,
    pub notes: String,
    pub asset: AssetView,
}

/// Итог проверки (§5.4: `check {enabled, checked_at, next_at, error}`, `available`,
/// `newer_without_asset`, `newer_missing`). Время — UTC с микросекундами, как в остальном API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckView {
    pub enabled: bool,
    /// Конец последней проверки, ходившей в сеть (и неудачной).
    #[serde(serialize_with = "ser_ts_opt")]
    pub checked_at: Option<Timestamp>,
    /// Следующая фоновая проверка; `null` — фоновая не идёт.
    #[serde(serialize_with = "ser_ts_opt")]
    pub next_at: Option<Timestamp>,
    /// Ошибка последней проверки; прежний итог при ней сохраняется.
    pub error: Option<String>,
    pub available: Option<ReleaseView>,
    /// «Вышла X, комплекта для платформы нет».
    pub newer_without_asset: Option<String>,
    /// Чего нет в `newer_without_asset` (M8.10 §11, D06): `no_asset` — архива комплекта этой
    /// платформы и сборки, `no_sums` — `SHA256SUMS` (архив проверить нечем).
    pub newer_missing: Option<&'static str>,
}

/// Текст для человека: в выпуске нет `SHA256SUMS` (`newer_missing = no_sums`).
pub const NO_SUMS_TEXT: &str = "в выпуске нет SHA256SUMS — обновление кнопкой невозможно";

impl CheckView {
    /// Текст для человека (`zam-server update check`): текущая версия, доступная, «без
    /// комплекта», ошибка.
    pub fn text(&self, current: &str, platform: &str, flavor: &str) -> String {
        let mut out = vec![format!("текущая версия: {current} ({platform}, {flavor})")];
        if !self.enabled {
            out.push(CheckError::Disabled.to_string());
        }
        match &self.available {
            Some(a) => {
                let when = a
                    .published_at
                    .map(|p| format!(", выпуск от {}", p.strftime("%Y-%m-%d")))
                    .unwrap_or_default();
                out.push(format!("доступна: {}{when} — {}", a.version, a.html_url));
                out.push(format!(
                    "комплект: {} ({} байт)",
                    a.asset.name, a.asset.size
                ));
            }
            None if self.error.is_none() && self.checked_at.is_some() => {
                out.push("новых версий нет".into());
            }
            None => {}
        }
        if let Some(v) = &self.newer_without_asset {
            if self.newer_missing == Some(Missing::Sums.code()) {
                out.push(format!("вышла {v}: {NO_SUMS_TEXT}"));
            } else {
                out.push(format!("вышла {v}, комплекта для этой платформы нет"));
            }
        }
        if let Some(e) = &self.error {
            out.push(format!("ошибка: {e}"));
        }
        out.join("\n")
    }
}

/// Состояние проверки.
#[derive(Debug, Default)]
struct State {
    checked_at: Option<Timestamp>,
    next_at: Option<Timestamp>,
    /// Начало последней попытки (и пропущенной до сброса лимита) — для [`MANUAL_GAP`].
    last_attempt: Option<Timestamp>,
    error: Option<String>,
    available: Option<Release>,
    newer_without_asset: Option<Version>,
    newer_missing: Option<Missing>,
    /// `ETag` последнего полного списка: 304 оставляет итог, посчитанный по нему.
    etag: Option<String>,
    /// Лимит GitHub: до этого момента проверки в сеть не ходят.
    blocked_until: Option<Timestamp>,
}

/// Проверка выпусков (`AppState::update`); дёшево делится через `Arc`.
#[derive(Debug)]
pub struct UpdateChecker {
    enabled: bool,
    api_url: String,
    repo: String,
    interval: Duration,
    /// Своя версия; не разобрана — текст ошибки каждой проверки.
    current: Result<Version, String>,
    platform: String,
    /// Сборка (`cpu|gpu`); не определилась — текст ошибки каждой проверки.
    flavor: Result<String, String>,
    state: Mutex<State>,
    /// Одна проверка за раз.
    run: tokio::sync::Mutex<()>,
    /// Фоновая проверка ([`Self::start`]).
    task: Mutex<Option<JoinHandle<()>>>,
}

impl UpdateChecker {
    /// Проверка по `[update]` для версии `current`, платформы (`windows-x64|linux-x64`) и сборки
    /// (`cpu|gpu`). Фоновая — только после [`Self::start`].
    pub fn new(cfg: &UpdateSection, current: Version, platform: &str, flavor: &str) -> Arc<Self> {
        Self::build(cfg, Ok(current), platform, Ok(flavor.to_string()))
    }

    /// Как [`Self::new`] для работающей программы: версия — текстом
    /// (`zam_core::version::running`), сборка — итог `update::running_flavor`. Версия не
    /// разобрана или сборка не определилась — проверки отвечают ошибкой без запроса.
    pub fn for_running(
        cfg: &UpdateSection,
        version: &str,
        platform: &str,
        flavor: Result<&'static str, String>,
    ) -> Arc<Self> {
        let current = version::parse(version).ok_or_else(|| {
            format!(
                "версия сервера «{version}» не вида X.Y.Z[-pre]: с какой версии обновляться, \
                 неизвестно"
            )
        });
        let flavor = flavor
            .map(str::to_string)
            .map_err(|e| format!("не удалось определить сборку (cpu/gpu): {e}"));
        Self::build(cfg, current, platform, flavor)
    }

    fn build(
        cfg: &UpdateSection,
        current: Result<Version, String>,
        platform: &str,
        flavor: Result<String, String>,
    ) -> Arc<Self> {
        Arc::new(UpdateChecker {
            enabled: cfg.check,
            api_url: cfg.api_url.clone(),
            repo: cfg.repo.clone(),
            interval: Duration::from_secs(u64::from(cfg.interval_hours) * 3600),
            current,
            platform: platform.to_string(),
            flavor,
            state: Mutex::default(),
            run: tokio::sync::Mutex::new(()),
            task: Mutex::default(),
        })
    }

    /// Платформа комплекта (`windows-x64|linux-x64`).
    pub fn platform(&self) -> &str {
        &self.platform
    }

    /// Сборка комплекта (`cpu|gpu`); не определилась — [`UNKNOWN_FLAVOR`].
    pub fn flavor(&self) -> &str {
        self.flavor.as_deref().unwrap_or(UNKNOWN_FLAVOR)
    }

    /// Итог проверки сейчас (без запроса).
    pub fn view(&self) -> CheckView {
        let st = self.state();
        CheckView {
            enabled: self.enabled,
            checked_at: st.checked_at,
            next_at: st.next_at,
            error: st.error.clone(),
            available: st.available.as_ref().map(|r| self.release_view(r)),
            newer_without_asset: st.newer_without_asset.as_ref().map(ToString::to_string),
            newer_missing: st.newer_missing.map(Missing::code),
        }
    }

    /// «Проверить сейчас»: проверка и итог; выключена — [`CheckError::Disabled`], идущая проверка
    /// не кончилась за [`MANUAL_LOCK_WAIT`] — [`CheckError::Running`], прошлая попытка меньше
    /// [`MANUAL_GAP`] назад — [`CheckError::TooSoon`] с остатком. Круг повторов запроса — до
    /// [`releases::ROUND_MANUAL`]. Ошибка запроса — в [`CheckView::error`], не `Err`.
    pub async fn check_now(&self) -> Result<CheckView, CheckError> {
        if !self.enabled {
            return Err(CheckError::Disabled);
        }
        // идёт фоновая проверка (круг до 5 мин) — ждать её до конца запрос не может
        let Ok(_run) = tokio::time::timeout(MANUAL_LOCK_WAIT, self.run.lock()).await else {
            return Err(CheckError::Running);
        };
        let last = self.state().last_attempt;
        if let Some(last) = last {
            let since = time::now().duration_since(last);
            if since >= SignedDuration::ZERO && since < MANUAL_GAP {
                let left = Duration::try_from(MANUAL_GAP - since).unwrap_or_default();
                return Err(CheckError::TooSoon { left });
            }
        }
        self.check(releases::ROUND_MANUAL).await;
        Ok(self.view())
    }

    /// Фоновая проверка: первая через [`FIRST_CHECK`], дальше раз в `interval_hours` (после
    /// лимита — не раньше сброса); конец — `shutdown`, [`Self::stop`] или сброс проверки.
    /// Выключена (`check = false`) или уже идёт — ничего не делает. Зовётся в рантайме tokio.
    pub fn start(self: &Arc<Self>, shutdown: ShutdownSignal) {
        if !self.enabled {
            return;
        }
        let mut task = self.task.lock().unwrap_or_else(PoisonError::into_inner);
        if task.is_none() {
            *task = Some(tokio::spawn(background(Arc::downgrade(self), shutdown)));
        }
    }

    /// Снимает фоновую проверку и ждёт её конца (идущий запрос дорабатывает в своём потоке, итог
    /// не записывается).
    pub async fn stop(&self) {
        let handle = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = handle {
            h.abort();
            let _ = h.await;
        }
        self.state().next_at = None;
    }

    /// Одна проверка (вызывающий держит замок `run`); `round` — потолок круга повторов запроса.
    async fn check(&self, round: Duration) {
        let now = time::now();
        let (etag, blocked) = {
            let mut st = self.state();
            st.last_attempt = Some(now);
            (st.etag.clone(), st.blocked_until.is_some_and(|u| now < u))
        };
        let (current, flavor) = match (&self.current, &self.flavor) {
            (Ok(v), Ok(f)) => (v.clone(), f.as_str()),
            (Err(e), _) | (_, Err(e)) => {
                let mut st = self.state();
                st.checked_at = Some(now);
                st.error = Some(e.clone());
                return;
            }
        };
        // лимит GitHub: до сброса не спрашиваем, ошибка со временем сброса уже в итоге
        if blocked {
            return;
        }
        let (api, repo) = (self.api_url.clone(), self.repo.clone());
        let res = joined(
            tokio::task::spawn_blocking(move || {
                releases::list_within(&api, &repo, etag.as_deref(), round)
            })
            .await,
        );
        let now = time::now();
        let mut st = self.state();
        st.checked_at = Some(now);
        st.blocked_until = None;
        match res {
            Ok(Listing::NotModified) => st.error = None,
            Ok(Listing::Fresh { releases, etag }) => {
                let p = releases::pick(&releases, &current, &self.platform, flavor);
                match &p.available {
                    Some(r) => {
                        tracing::info!(version = %r.version, "проверка выпусков: доступна новая версия")
                    }
                    None => tracing::debug!("проверка выпусков: новых версий нет"),
                }
                st.available = p.available;
                st.newer_without_asset = p.newer_without_asset;
                st.newer_missing = p.missing;
                st.etag = etag;
                st.error = None;
            }
            Err(e) => {
                let e = match e {
                    ReleasesError::RateLimited { reset_at } => {
                        let latest = now.checked_add(RATE_LIMIT_MAX_WAIT).ok();
                        let until = reset_at
                            .and_then(|s| Timestamp::from_second(s).ok())
                            .filter(|u| *u > now)
                            .map(|u| latest.map_or(u, |l| u.min(l)));
                        // сброс в прошлом — не ждём: следующая проверка — как обычно
                        st.blocked_until = until;
                        ReleasesError::RateLimited {
                            reset_at: until.map(Timestamp::as_second),
                        }
                    }
                    e => e,
                };
                tracing::warn!(error = %e, "проверка выпусков на GitHub не удалась");
                st.error = Some(e.to_string());
            }
        }
    }

    /// Ожидание следующей фоновой проверки: `interval_hours`, после лимита — не раньше сброса.
    fn next_wait(&self) -> Duration {
        let left = self
            .state()
            .blocked_until
            .map(|u| u.duration_since(time::now()))
            .and_then(|d| Duration::try_from(d).ok())
            .unwrap_or_default();
        self.interval.max(left)
    }

    fn release_view(&self, r: &Release) -> ReleaseView {
        let name = releases::asset_name(&r.version, &self.platform, self.flavor());
        let size = r.asset(&name).map_or(0, |a| a.size);
        ReleaseView {
            version: r.version.to_string(),
            published_at: r.published_at.as_deref().and_then(|p| p.parse().ok()),
            html_url: r.html_url.clone(),
            notes: r.notes.clone(),
            asset: AssetView { name, size },
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Цикл фоновой проверки; держит проверку слабой ссылкой (сброшена — выход).
async fn background(me: Weak<UpdateChecker>, shutdown: ShutdownSignal) {
    let mut wait = FIRST_CHECK;
    loop {
        {
            let Some(c) = me.upgrade() else { return };
            c.state().next_at = SignedDuration::try_from(wait)
                .ok()
                .and_then(|d| time::now().checked_add(d).ok());
        }
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = shutdown.wait() => break,
        }
        let Some(c) = me.upgrade() else { return };
        tokio::select! {
            () = async {
                let _run = c.run.lock().await;
                c.check(releases::ROUND_MAX).await;
            } => {}
            _ = shutdown.wait() => break,
        }
        wait = c.next_wait();
    }
    if let Some(c) = me.upgrade() {
        c.state().next_at = None;
    }
}

/// Итог потока запроса выпусков: поток прерван (паника) — [`ReleasesError::Internal`], а не
/// «нет связи с GitHub» (раунд 1 рецензии T3, Minor 6: связь тут ни при чём).
fn joined(
    res: Result<Result<Listing, ReleasesError>, tokio::task::JoinError>,
) -> Result<Listing, ReleasesError> {
    res.unwrap_or_else(|e| {
        Err(ReleasesError::Internal(format!(
            "поток запроса прерван: {e}"
        )))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Раунд 1 рецензии T3, Minor 6: паника потока запроса — внутренний сбой проверки, не сеть;
    /// итог потока без паники — как есть.
    #[tokio::test]
    async fn panicked_request_is_internal_error() {
        let res = tokio::task::spawn_blocking(|| -> Result<Listing, ReleasesError> {
            panic!("сбой разбора")
        })
        .await;
        let e = joined(res).unwrap_err();
        assert!(matches!(e, ReleasesError::Internal(_)), "{e:?}");
        let t = e.to_string();
        assert!(
            t.starts_with("внутренний сбой проверки выпусков: поток запроса прерван: "),
            "{t}"
        );
        assert!(!t.contains("нет связи"), "{t}");
        let ok = tokio::task::spawn_blocking(|| Ok(Listing::NotModified)).await;
        assert!(matches!(joined(ok), Ok(Listing::NotModified)));
    }

    fn view() -> CheckView {
        CheckView {
            enabled: true,
            checked_at: Some("2026-12-03T10:00:00Z".parse().unwrap()),
            next_at: None,
            error: None,
            available: None,
            newer_without_asset: None,
            newer_missing: None,
        }
    }

    #[test]
    fn view_text_for_human() {
        let t = view().text("0.0.33-m8.9", "windows-x64", "cpu");
        assert_eq!(
            t,
            "текущая версия: 0.0.33-m8.9 (windows-x64, cpu)\nновых версий нет"
        );
        let mut v = view();
        v.available = Some(ReleaseView {
            version: "0.0.34".into(),
            published_at: Some("2026-12-01T10:00:00Z".parse().unwrap()),
            html_url: "https://github.com/o/r/releases/tag/v0.0.34".into(),
            notes: "заметки".into(),
            asset: AssetView {
                name: "zam-server-0.0.34-windows-x64-cpu.zip".into(),
                size: 5,
            },
        });
        v.newer_without_asset = Some("0.0.35".into());
        v.newer_missing = Some("no_asset");
        v.error = Some("GitHub ответил кодом 500".into());
        let t = v.text("0.0.33-m8.9", "windows-x64", "cpu");
        for line in [
            "доступна: 0.0.34, выпуск от 2026-12-01 — https://github.com/o/r/releases/tag/v0.0.34",
            "комплект: zam-server-0.0.34-windows-x64-cpu.zip (5 байт)",
            "вышла 0.0.35, комплекта для этой платформы нет",
            "ошибка: GitHub ответил кодом 500",
        ] {
            assert!(t.lines().any(|l| l == line), "{line}\n{t}");
        }
        // M8.10 §11, D06: архив есть, `SHA256SUMS` нет
        v.newer_missing = Some("no_sums");
        let t = v.text("0.0.33-m8.9", "windows-x64", "cpu");
        let want = "вышла 0.0.35: в выпуске нет SHA256SUMS — обновление кнопкой невозможно";
        assert!(t.lines().any(|l| l == want), "{t}");
        // ошибка без итога — без «новых версий нет»
        let mut v = view();
        v.error = Some("нет связи".into());
        assert!(
            !v.text("1.0.0", "linux-x64", "gpu")
                .contains("новых версий нет")
        );
        let mut v = view();
        v.enabled = false;
        v.checked_at = None;
        assert!(
            v.text("1.0.0", "linux-x64", "gpu")
                .contains("check = false")
        );
    }

    /// «Проверить сейчас» во время другой проверки ждёт её [`MANUAL_LOCK_WAIT`] и получает
    /// [`CheckError::Running`] — не `TooSoon`: в API у этих 429 разные коды в теле.
    #[tokio::test]
    async fn check_now_while_other_check_runs() {
        let cfg = UpdateSection {
            api_url: "http://127.0.0.1:9".into(),
            ..UpdateSection::default()
        };
        let current = version::parse("0.0.33").unwrap();
        let c = UpdateChecker::new(&cfg, current, "windows-x64", "cpu");
        let _other = c.run.lock().await;
        let t = std::time::Instant::now();
        assert!(matches!(c.check_now().await, Err(CheckError::Running)));
        assert!(t.elapsed() >= MANUAL_LOCK_WAIT, "{:?}", t.elapsed());
        assert_eq!(c.view().checked_at, None, "в сеть не ходила");
    }

    /// M8.10 §11, D02: общий сигнал остановки сервера сам снимает фоновую проверку — `next_at`
    /// сбрасывается без [`UpdateChecker::stop`].
    #[tokio::test]
    async fn trigger_clears_next_at_without_stop() {
        let cfg = UpdateSection {
            api_url: "http://127.0.0.1:9".into(),
            ..UpdateSection::default()
        };
        let c = UpdateChecker::new(&cfg, version::parse("0.0.33").unwrap(), "linux-x64", "cpu");
        let stop = ShutdownSignal::new();
        c.start(stop.clone());
        let wait = async |want_set: bool| {
            let t = std::time::Instant::now();
            while c.view().next_at.is_some() != want_set {
                assert!(t.elapsed() < Duration::from_secs(5), "next_at: {want_set}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        wait(true).await;
        stop.trigger(crate::StopSource::Signal);
        wait(false).await;
        assert_eq!(c.view().checked_at, None, "в сеть не ходила");
    }

    /// M8.10 §11, D07: сборка (cpu/gpu) не определена — каждая проверка отвечает ошибкой без
    /// запроса и без доступного выпуска **[решение исполнителя M8.10]**: тихий `cpu` предложил
    /// бы gpu-установке чужой комплект.
    #[tokio::test]
    async fn flavor_error_is_check_error() {
        let cfg = UpdateSection {
            api_url: "http://127.0.0.1:9".into(),
            ..UpdateSection::default()
        };
        let c = UpdateChecker::for_running(
            &cfg,
            "0.0.33",
            "windows-x64",
            Err("каталог zam-server не найден".into()),
        );
        assert_eq!(c.flavor(), UNKNOWN_FLAVOR);
        let v = c.check_now().await.unwrap();
        assert_eq!(v.available, None);
        assert_eq!(
            v.error.as_deref(),
            Some("не удалось определить сборку (cpu/gpu): каталог zam-server не найден")
        );
        assert!(v.checked_at.is_some());
    }

    /// M8.10 §11, D65: «Проверить сейчас» раньше минуты — отказ с остатком до разрешённой
    /// проверки.
    #[tokio::test]
    async fn too_soon_carries_left() {
        let cfg = UpdateSection {
            api_url: "http://127.0.0.1:9".into(),
            ..UpdateSection::default()
        };
        // своя версия не разобрана — проверка без запроса, но попытка считается
        let c = UpdateChecker::for_running(&cfg, "x", "linux-x64", Ok("cpu"));
        let t0: Timestamp = "2026-12-03T10:00:00Z".parse().unwrap();
        {
            let _clock = zam_store::time::freeze_now(t0);
            c.check_now().await.unwrap();
        }
        let _clock = zam_store::time::freeze_now(t0 + SignedDuration::from_millis(20_500));
        assert_eq!(
            c.check_now().await,
            Err(CheckError::TooSoon {
                left: Duration::from_millis(39_500)
            })
        );
    }
}
