//! Обновление сервера из WebUI (M8.9 §5.3, §5.4): «Администрирование → Обновление». Только сессия
//! администратора WebUI (`AdminOnly`, как «Копии»); токену и пользователю — 403.
//!
//! - `GET /admin/update` → `{current, platform, flavor, mode {kind, service, can_apply, reason},
//!   check {enabled, checked_at, next_at, error}, available | null, newer_without_asset | null,
//!   newer_missing | null, job | null, clients [{machine, version, platform, last_seen}]}`:
//!   `newer_missing` — чего нет в `newer_without_asset` (`no_asset | no_sums`); `check` и
//!   `available` — итог проверки выпусков ([`crate::update::checker`]), `mode` — режим запуска
//!   ([`job::detect_mode`]), `job` — `status.json` рабочего каталога обновления, `clients` —
//!   версии клиентов `zam` по машинам, недавние первыми. Время — UTC с микросекундами.
//! - `POST /admin/update/check` → то же после проверки; чаще раза в 60 с — 429
//!   `/problems/rate-limited` с `Retry-After` (остаток до разрешённой проверки) и `code`
//!   [`CHECK_RECENT`]; идёт другая проверка и
//!   не кончилась за 5 с — тоже 429, `code` [`CHECK_RUNNING`]; `[update] check = false` — 409
//!   `/problems/update-check-disabled`.
//! - `POST /admin/update/apply {version}` → 202 `{job}` (§5.3 шаги 1–4): задача идёт (`status.json`
//!   не в итоговом состоянии) — 409 `/problems/update-running` с `job`, в `detail` — что идёт и
//!   когда задачу сочтут зависшей ([`job::running_detail`]); версия не равна
//!   `available.version` (или доступной нет) — 400; режим без кнопки — 409
//!   `/problems/update-unavailable` с причиной; копия уже идёт — 409 `/problems/backup-running`;
//!   сервер останавливается — 503. Дальше:
//!   1. `[update] backup = true` — копия каталога данных под общим замком копий
//!      ([`RunBy::Update`], имя — как у прочих копий) в фоне, `status.json` — `backup`; сбой
//!      копии — `failed` с причиной, запроса нет;
//!   2. `status.json` — `requested` (имя копии — в поле `backup` и в `message`), затем
//!      `request.json {version, requested_at, by: "webui"}` — в этом порядке: помощник Linux
//!      стартует по появлению файла запроса и пишет свой ход, сервер его уже не перезапишет; без
//!      копии `requested` пишется под замком начала задачи, запрос и помощник — после него
//!      (M8.10 §11, D21: копия exe помощника — сотни МБ — замок не держит);
//!   3. служба Windows — помощник (`job::spawn_helper`, только Windows); не запущен — запрос
//!      удаляется, `failed`;
//!   4. аудит `server.update.apply {from, to}` (цель — id задачи).
//!
//!   Задача, завершённая сервером неудачей (копия, запись файлов, помощник), сразу пишет
//!   `server.update.result` ([`job::audit_result`]); итог помощника записывают опрос
//!   `GET /admin/update`, следующий `POST /admin/update/apply` и старт сервера ([`job::boot`]) —
//!   один раз.
//!
//! Зависшая задача (помощник не взял запрос за 10 мин; шаг помощника без хода дольше
//! `start_timeout_s` + 3 ч; `backup`, а копия в этом процессе не идёт дольше минуты) снимается —
//! `failed` с причиной ([`job::expire_stale`], [`job::expire_backup`]) — при старте, в
//! `GET /admin/update` и в `POST /admin/update/apply` до отказа 409: кнопка возвращается сама.
//! Чтение `status.json` со снятием и проверка метки аудита итога ([`job::claim_audit`], M8.10
//! §11, D13) в обоих маршрутах — в одном блокирующем потоке под замком начала задачи
//! (`AppState::update_apply`); метку и запись итога ведёт задача tokio, а не обработчик:
//! обрыв соединения не бросает метку `pending` (раунд 1 рецензии T3).
//!
//! Слой [`stamp`] над всем роутером (`app.rs`): `X-Zam-Version` в каждом ответе и учёт
//! `X-Zam-Client` по `X-Zam-Machine` (ответы не 401/403, §6.1).

use std::sync::{Arc, PoisonError};

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_store::time::{fmt_ts, now};

use crate::app::AppState;
use crate::auth::{AdminOnly, Client};
use crate::backup::runner::{Busy, RunBy};
use crate::error::ApiError;
use crate::update::checker::{CheckError, CheckView, MANUAL_GAP};
use crate::update::clients::ClientRegistry;
use crate::update::job::{self, JobState, JobStatus, Mode, ModeKind};
use crate::update::update_dir;

/// `Retry-After` отказа во время остановки сервера, с.
const STOPPING_RETRY_S: u64 = 5;

/// `code` отказа 429 «Проверить сейчас»: прошлая проверка была меньше минуты назад.
pub const CHECK_RECENT: &str = "update_check_recent";
/// `code` отказа 429 «Проверить сейчас»: идёт другая проверка (обычно фоновая).
pub const CHECK_RUNNING: &str = "update_check_running";

/// Кто запросил обновление (`request.json`, поле `by`).
const REQUESTED_BY: &str = "webui";

/// `GET /admin/update`.
pub async fn view(_: AdminOnly, State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let check = st.update.view();
    render(&st, &check).await.map(Json)
}

/// `POST /admin/update/check`.
pub async fn check(_: AdminOnly, State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let check = st.update.check_now().await.map_err(check_error)?;
    render(&st, &check).await.map(Json)
}

/// Отказ «Проверить сейчас» ответом API: 429 — `Retry-After` с остатком до разрешённой проверки
/// (секунды вверх, не меньше 1; M8.10 §11, D65) или минута у идущей проверки; выключена — 409.
fn check_error(e: CheckError) -> ApiError {
    let rate = |retry_after_s, code| ApiError::TooManyRequests {
        detail: e.to_string(),
        retry_after_s,
        code: Some(code),
    };
    match e {
        CheckError::TooSoon { left } => {
            rate(crate::auth::rate::retry_after_secs(left), CHECK_RECENT)
        }
        CheckError::Running => rate(
            u64::try_from(MANUAL_GAP.as_secs()).unwrap_or(60),
            CHECK_RUNNING,
        ),
        CheckError::Disabled => ApiError::UpdateCheckDisabled(format!(
            "{e}: включите её в конфигурации сервера и перезапустите его"
        )),
    }
}

/// Тело `POST /admin/update/apply`.
#[derive(Debug, Deserialize)]
struct ApplyBody {
    version: String,
}

/// `POST /admin/update/apply`.
pub async fn apply(
    _: AdminOnly,
    State(st): State<AppState>,
    client: Client,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if st.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(ApiError::ShuttingDown {
            retry_after_s: STOPPING_RETRY_S,
        });
    }
    let ApplyBody { version } = super::json_body(body)?;
    let ip = client.ip.to_string();
    // отдельной задачей: обрыв соединения администратора (снятый обработчик) не бросает
    // начатую задачу на полпути (замок копии, `status.json` в `backup`)
    let job = tokio::spawn(start(st, version.trim().to_string(), ip))
        .await
        .map_err(|e| ApiError::aborted("начало обновления", &e))??;
    Ok((StatusCode::ACCEPTED, Json(json!({ "job": job }))))
}

/// Начало задачи (шаги 1–4 §5.3); ход на момент ответа.
async fn start(st: AppState, version: String, ip: String) -> Result<JobStatus, ApiError> {
    let s = st.clone();
    let (begun, last) = tokio::task::spawn_blocking(move || {
        let mut last = None;
        let begun = begin(&s, &version, &mut last);
        (begun, last)
    })
    .await
    .map_err(|e| ApiError::aborted("начало обновления", &e))?;
    let dir = update_dir(st.data_dir.root());
    // итог прошлой задачи (в том числе только что снятой зависшей) — в аудит, если ещё не там
    if let Some((l, claim)) = last {
        job::write_claimed(&st.system, &l, claim).await;
    }
    Ok(match begun? {
        Begun::Backup {
            status,
            guard,
            mode,
        } => {
            tracing::info!(to = %status.to, "обновление сервера: копия перед обновлением начата");
            let reply = status.clone();
            tokio::spawn(after_backup(st, dir, status, guard, mode, ip));
            reply
        }
        Begun::Requested { status, mode } => {
            // запрос и помощник (копия exe — сотни МБ) — вне замка начала задачи (M8.10 §11, D21)
            let status = if status.state == JobState::Requested {
                let config = st.config_file.clone();
                off_runtime(&dir, status, move |d, s| {
                    send_request(d, s, &mode, config.as_deref())
                })
                .await
            } else {
                status
            };
            finish(&st, &dir, &status, &ip).await;
            status
        }
    })
}

/// Отказ «обновление уже идёт» по идущей задаче `s`.
fn running(st: &AppState, dir: &std::path::Path, s: &JobStatus) -> ApiError {
    let request = dir.join(job::REQUEST_FILE).exists();
    ApiError::UpdateRunning {
        detail: job::running_detail(s, request, st.cfg.update.start_timeout_s),
        job: json!(s),
    }
}

/// Ход на диске изменился между чтением и первой записью новой задачи (`disk` — какой он
/// теперь): идущая задача — «обновление уже идёт», иначе — повторить.
fn started_meanwhile(st: &AppState, dir: &std::path::Path, disk: Option<JobStatus>) -> ApiError {
    match disk {
        Some(s) if !s.state.terminal() => running(st, dir, &s),
        _ => ApiError::Internal(
            "ход обновления изменился во время начала задачи — повторите запрос".into(),
        ),
    }
}

/// Задача начата: копия в фоне — или (без копии) `status.json` уже `requested` (запрос ещё не
/// записан) либо задача уже `failed`.
enum Begun {
    Backup {
        status: JobStatus,
        guard: crate::backup::runner::RunGuard,
        mode: Mode,
    },
    Requested {
        status: JobStatus,
        mode: Mode,
    },
}

/// Шаги 1–3 (§5.3) под замком начала задачи (блокирующая): идущая задача (зависшая снимается —
/// [`job::expire_stale`], [`job::expire_backup`]), версия, режим, замок копии; без копии —
/// `requested` (запрос пишет вызывающий, вне замка). В `last` — итоговая прошлая задача, итог
/// которой ещё не в аудите (метка взята, [`job::claim_audit`]): его пишет вызывающий.
fn begin(
    st: &AppState,
    version: &str,
    last: &mut Option<(JobStatus, job::AuditClaim)>,
) -> Result<Begun, ApiError> {
    let _one = st
        .update_apply
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = update_dir(st.data_dir.root());
    let mode = mode(st);
    let (current, claim) = current_job(st, &dir, &mode);
    if let Some(s) = &current {
        if !s.state.terminal() {
            return Err(running(st, &dir, s));
        }
        *last = claim.map(|c| (s.clone(), c));
    }
    match st.update.view().available.map(|a| a.version) {
        Some(a) if a == version => {}
        Some(a) => {
            return Err(ApiError::BadRequest(format!(
                "обновить можно только до доступной версии {a}, а не до «{version}»"
            )));
        }
        None => {
            return Err(ApiError::BadRequest(
                "доступной новой версии нет: сначала проверьте выпуски («Проверить сейчас»)".into(),
            ));
        }
    }
    if !mode.can_apply {
        return Err(ApiError::UpdateUnavailable {
            reason: mode
                .reason
                .unwrap_or_else(|| "обновление кнопкой в этом режиме недоступно".into()),
        });
    }
    let ts = fmt_ts(now());
    let status = JobStatus {
        job: zam_core::Id::new().to_string(),
        from: st.version.to_string(),
        to: version.to_string(),
        state: JobState::Backup,
        started_at: ts.clone(),
        updated_at: ts,
        message: None,
        error: None,
        backup: None,
    };
    if !st.cfg.update.backup {
        let status = JobStatus {
            state: JobState::Requested,
            updated_at: fmt_ts(now()),
            ..status
        };
        // первая запись — только поверх прочитанного хода: консольный помощник мог начать свою
        // задачу после чтения (раунд 1 рецензии T5: сравнение с подменой под замком)
        let status = match job::replace_status_if(&dir, current.as_ref(), &status) {
            Ok(Ok(())) => status,
            Ok(Err(disk)) => return Err(started_meanwhile(st, &dir, disk)),
            Err(e) => fail(&dir, status, format!("ход обновления не записан: {e}")),
        };
        return Ok(Begun::Requested { status, mode });
    }
    let guard = st
        .backups
        .try_start(RunBy::Update)
        .map_err(|Busy(r)| ApiError::BackupRunning(r))?;
    match job::replace_status_if(&dir, current.as_ref(), &status) {
        Ok(Ok(())) => {}
        Ok(Err(disk)) => {
            guard.release();
            return Err(started_meanwhile(st, &dir, disk));
        }
        Err(e) => {
            guard.release();
            return Err(ApiError::Internal(format!(
                "ход обновления не записан: {e}"
            )));
        }
    }
    Ok(Begun::Backup {
        status,
        guard,
        mode,
    })
}

/// Копия перед обновлением (фон): успех — запрос (имя копии — в поле `backup` и в `message`;
/// помощник переписывает `message` своим ходом, `backup` переносит до итога) и аудит
/// `server.update.apply`, сбой — `failed` и `server.update.result`.
async fn after_backup(
    st: AppState,
    dir: std::path::PathBuf,
    mut status: JobStatus,
    guard: crate::backup::runner::RunGuard,
    mode: Mode,
    ip: String,
) {
    let cfg = st.cfg.clone();
    let run = guard.run(&cfg, &st.system, Some(&ip)).await;
    let placed = match run.result {
        Ok(rep) => {
            status.backup = rep
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            status.message = status.backup.clone();
            let config = st.config_file.clone();
            off_runtime(&dir, status, move |d, s| {
                send_request(d, mark_requested(d, s), &mode, config.as_deref())
            })
            .await
        }
        Err(e) => fail(
            &dir,
            status,
            format!("копия перед обновлением не снята: {e}"),
        ),
    };
    finish(&st, &dir, &placed, &ip).await;
}

/// Шаг 4: запрос записан — аудит `server.update.apply`; задача уже `failed` — её итог
/// `server.update.result`.
async fn finish(st: &AppState, dir: &std::path::Path, status: &JobStatus, ip: &str) {
    if status.state == JobState::Failed {
        job::audit_result(dir, &st.system, status).await;
    } else {
        audit_apply(st, status, ip).await;
    }
}

/// Блокирующая запись запроса `f` (копия exe помощника на Windows — сотни МБ) вне потоков
/// runtime; паника — `failed` с причиной.
async fn off_runtime(
    dir: &std::path::Path,
    status: JobStatus,
    f: impl FnOnce(&std::path::Path, JobStatus) -> JobStatus + Send + 'static,
) -> JobStatus {
    let keep = status.clone();
    let d = dir.to_path_buf();
    match tokio::task::spawn_blocking(move || f(&d, status)).await {
        Ok(s) => s,
        Err(e) => fail(
            dir,
            keep,
            format!(
                "запись запроса обновления прервана (panic = {})",
                e.is_panic()
            ),
        ),
    }
}

/// Шаг 3, первая половина (блокирующая): `status.json` — `requested`. Итог — `requested` или
/// `failed` с причиной.
fn mark_requested(dir: &std::path::Path, mut status: JobStatus) -> JobStatus {
    status.state = JobState::Requested;
    status.updated_at = fmt_ts(now());
    if let Err(e) = job::write_status(dir, &status) {
        return fail(dir, status, format!("ход обновления не записан: {e}"));
    }
    status
}

/// Шаг 3, вторая половина (блокирующая): задача `requested` — `request.json`, служба Windows —
/// помощник. Итог — `requested` или (сбой; запрос удалён) `failed` с причиной; не `requested` —
/// как есть.
fn send_request(
    dir: &std::path::Path,
    status: JobStatus,
    mode: &Mode,
    config: Option<&std::path::Path>,
) -> JobStatus {
    if status.state != JobState::Requested {
        return status;
    }
    let req = job::Request {
        version: status.to.clone(),
        requested_at: status.updated_at.clone(),
        by: REQUESTED_BY.into(),
    };
    if let Err(e) = job::write_request(dir, &req) {
        return fail(
            dir,
            status,
            format!("файл запроса обновления не записан: {e}"),
        );
    }
    if mode.kind == ModeKind::Windows
        && let Err(e) = launch_helper(dir, mode, config)
    {
        let _ = std::fs::remove_file(dir.join(job::REQUEST_FILE));
        return fail(dir, status, format!("помощник обновления не запущен: {e}"));
    }
    status
}

/// Помощник службы Windows (`--config` и имя службы обязательны).
fn launch_helper(
    dir: &std::path::Path,
    mode: &Mode,
    config: Option<&std::path::Path>,
) -> std::io::Result<()> {
    let config = config.ok_or_else(|| std::io::Error::other("файл конфигурации не известен"))?;
    let service = mode
        .service
        .as_deref()
        .ok_or_else(|| std::io::Error::other("имя службы не известно"))?;
    #[cfg(windows)]
    {
        job::spawn_helper(dir, config, service)
    }
    #[cfg(not(windows))]
    {
        let _ = (dir, config, service);
        Err(std::io::Error::other(
            "служба Windows на этой платформе не запускается",
        ))
    }
}

/// Задача — `failed` с причиной `error` (WARN; запись `status.json`, её сбой — WARN).
fn fail(dir: &std::path::Path, mut status: JobStatus, error: String) -> JobStatus {
    tracing::warn!(error = %error, "обновление сервера не начато");
    status.state = JobState::Failed;
    status.updated_at = fmt_ts(now());
    status.error = Some(error);
    if let Err(e) = job::write_status(dir, &status) {
        tracing::warn!(error = %e, "итог failed задачи обновления не записан");
    }
    status
}

/// Аудит `server.update.apply {from, to}` (§5.3 п. 4); сбой — WARN.
async fn audit_apply(st: &AppState, status: &JobStatus, ip: &str) {
    tracing::info!(from = %status.from, to = %status.to, "обновление сервера запрошено");
    if let Err(e) = st
        .system
        .audit(
            "admin",
            None,
            "server.update.apply",
            Some(&status.job),
            Some(ip),
            json!({ "from": status.from, "to": status.to }),
        )
        .await
    {
        tracing::warn!(error = %e, "аудит server.update.apply не записан");
    }
}

/// Действующий режим запуска: подмена тестов (фича `test-hooks`) или [`job::detect_mode`]
/// (служба Windows без файла конфигурации — без кнопки, причина — с командой `service install`).
fn mode(st: &AppState) -> Mode {
    #[cfg(feature = "test-hooks")]
    if let Some(m) = st
        .update_mode_override
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        return m;
    }
    job::detect_mode(&st.run_mode, &setup(st), &st.cfg)
}

/// Как поставлен работающий сервер — для подсказок с командой `service install` и пути описи
/// отката ([`job::Setup::running`]: свой exe, файл конфигурации запуска, пользователь процесса).
fn setup(st: &AppState) -> job::Setup {
    job::Setup::running(st.config_file.as_deref())
}

/// `status.json` каталога `dir`; брошенная копия ([`job::expire_backup`]) и зависшая задача
/// ([`job::expire_stale`], подсказка — по режиму `mode`) снимаются на месте; итоговая задача, ещё
/// не записанная в аудит, — с меткой аудита ([`job::claim_audit`]: запись — у вызывающего, после
/// замка). Блокирующая; вызывающий держит замок начала задачи (`AppState::update_apply`): снятие
/// не перепишет задачу, начатую одновременно.
fn current_job(
    st: &AppState,
    dir: &std::path::Path,
    mode: &Mode,
) -> (Option<JobStatus>, Option<job::AuditClaim>) {
    let Some(s) = job::read_status(dir) else {
        return (None, None);
    };
    let at = now();
    let copies = st.backups.state();
    let s = job::expire_backup(
        dir,
        s,
        copies.running.is_some(),
        copies.last.map(|l| l.finished_at),
        at,
    );
    let s = job::expire_stale(dir, s, mode, &setup(st), st.cfg.update.start_timeout_s, at);
    let claim = job::claim_audit(dir, &s, false, at);
    (Some(s), claim)
}

/// `status.json` ([`current_job`]) и режим запуска для [`render`]; итог помощника (или снятой
/// зависшей задачи), ещё не записанный в аудит (новый сервер стартует до `done`), — в аудит.
/// Зовётся отдельной задачей tokio: метку `pending` берёт и снимает (`done`) она, а не
/// обработчик — снятый обрывом соединения обработчик (WebUI опрашивает с `AbortSignal`) не
/// бросает метку до перезапуска (раунд 1 рецензии T3, Minor 1). В задаче — и чтение под замком:
/// снятый во время него обработчик тоже не бросает взятую метку **[решение исполнителя M8.10]**.
async fn job_and_mode(st: AppState) -> Result<(Option<JobStatus>, Mode), ApiError> {
    // `status.json` и режим (cgroup, юнит помощника) — с диска: в блокирующем потоке
    let s = st.clone();
    let (job, claim, mode) = tokio::task::spawn_blocking(move || {
        let _one = s
            .update_apply
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mode = mode(&s);
        let (job, claim) = current_job(&s, &update_dir(s.data_dir.root()), &mode);
        (job, claim, mode)
    })
    .await
    .map_err(|e| ApiError::aborted("вид обновления", &e))?;
    if let (Some(j), Some(c)) = (&job, claim) {
        job::write_claimed(&st.system, j, c).await;
    }
    Ok((job, mode))
}

/// Ответ `GET /admin/update` по итогу проверки `check`.
async fn render(st: &AppState, check: &CheckView) -> Result<Value, ApiError> {
    let (job, mode) = tokio::spawn(job_and_mode(st.clone()))
        .await
        .map_err(|e| ApiError::aborted("вид обновления", &e))??;
    let c = serde_json::to_value(check)
        .map_err(|e| ApiError::Internal(format!("итог проверки выпусков: {e}")))?;
    Ok(json!({
        "current": st.version,
        "platform": st.update.platform(),
        "flavor": st.update.flavor(),
        "mode": mode,
        "check": {
            "enabled": c["enabled"],
            "checked_at": c["checked_at"],
            "next_at": c["next_at"],
            "error": c["error"],
        },
        "available": c["available"],
        "newer_without_asset": c["newer_without_asset"],
        "newer_missing": c["newer_missing"],
        "job": job,
        "clients": st.clients.list(),
    }))
}

/// Состояние слоя [`stamp`]: значение `X-Zam-Version` и реестр клиентов.
#[derive(Clone)]
pub struct Stamp {
    version: Option<HeaderValue>,
    clients: Arc<ClientRegistry>,
}

impl Stamp {
    /// Значение заголовка версии — `HeaderValue::from_str` (подмена версии отладочной сборки —
    /// любой текст): негодное — WARN один раз (при сборке роутера), ответы без заголовка.
    pub fn new(version: &str, clients: Arc<ClientRegistry>) -> Self {
        let version = match HeaderValue::from_str(version) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(error = %e, version, "версия сервера не годится для заголовка X-Zam-Version: ответы без него");
                None
            }
        };
        Stamp { version, clients }
    }
}

/// Слой над всем роутером (M8.9 §6.1): `X-Zam-Version` в каждом ответе; `X-Zam-Client` запроса —
/// в реестр клиентов по `X-Zam-Machine`, если ответ не 401/403.
pub async fn stamp(State(s): State<Stamp>, req: Request, next: Next) -> Response {
    let client = header_text(&req, zam_core::version::CLIENT_HEADER);
    let machine = client
        .as_ref()
        .and_then(|_| header_text(&req, crate::attrib::MACHINE_HEADER));
    let mut resp = next.run(req).await;
    if let Some(c) = client
        && !matches!(
            resp.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        )
    {
        s.clients.note(machine.as_deref(), &c);
    }
    if let Some(v) = s.version {
        resp.headers_mut().insert(
            HeaderName::from_static(zam_core::version::VERSION_HEADER),
            v,
        );
    }
    resp
}

/// Значение заголовка `name` запроса как текст UTF-8 (имя машины бывает не ASCII).
fn header_text(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// M8.10 §11, D65: `Retry-After` отказа «проверка была меньше минуты назад» — остаток до
    /// разрешённой проверки, в секундах с округлением вверх и не меньше 1, а не всегда 60.
    #[test]
    fn retry_after_is_left_seconds() {
        for (left, want) in [
            (Duration::from_millis(39_500), 40),
            (Duration::from_secs(60), 60),
            (Duration::from_millis(10), 1),
            (Duration::ZERO, 1),
        ] {
            match check_error(CheckError::TooSoon { left }) {
                ApiError::TooManyRequests {
                    retry_after_s,
                    code,
                    detail,
                } => {
                    assert_eq!(
                        (retry_after_s, code),
                        (want, Some(CHECK_RECENT)),
                        "{left:?}"
                    );
                    assert!(detail.contains("меньше минуты назад"), "{detail}");
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(
            check_error(CheckError::Running),
            ApiError::TooManyRequests {
                code: Some(CHECK_RUNNING),
                ..
            }
        ));
        assert!(matches!(
            check_error(CheckError::Disabled),
            ApiError::UpdateCheckDisabled(_)
        ));
    }
}
