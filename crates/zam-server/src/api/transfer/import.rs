//! Импорт архива экспорта (или zip папки `.md`) в пространство (M6 §12б.5) — **заданием**:
//! `POST /spaces/{space}/import?own=&on_conflict=skip|revision&axioms=demote|keep&dry_run=`
//! принимает тело и отвечает 202 `{job, status}`; проверка и запись идут в фоне,
//! `GET /spaces/{space}/imports/{job}` отдаёт этап, счётчики и итог.
//!
//! **Приём** (в обработчике). Остановка сервера — 503 → права (владелец пространства или
//! администратор; участник решения — 403, токен `ro` — 403, Human по токену — 404) →
//! `Content-Length` больше `import.max_bytes` — 413 без чтения → слот приёма (по одному на
//! пользователя, [`RECV_SLOTS`] на сервер; занято — 503 с `Retry-After`) → аудит `space.import`
//! (не записан — 500, тело не читается) → тело потоком в `<data_dir>/.incoming/<id>.part` с
//! пределом (413), сторожем простоя ([`STALL`]), общим сроком (`max(30 мин, max_bytes / 1 МиБ/с)`)
//! и минимальной скоростью ([`MIN_SPEED`] после [`SPEED_GRACE`]; 408), остановкой (503). Сбой
//! приёма — ответ сразу и аудит `space.import.done`.
//!
//! **Задание** (`tokio::spawn`, владеет `.part`, аудитом и итогом; обрыв клиента его не
//! прерывает). Очередь записи — одно задание на сервер ([`AppState::imports`], этап `queued`) →
//! `validating` (весь архив, 422) → id назначения и переписывание ссылок → `extracting`
//! (вложения в блобы владельца) → `writing` (пачки, счётчики) → итог. Остановка сервера —
//! задание кончается `Stopped` (503 в итоге); повтор безопасен: id назначения детерминированы
//! ([`zam_store::import::import_id`]), записанное пропускается. Если записана хоть одна пачка,
//! рендер, индексация и конвейер документов оповещаются и при ошибке. `dry_run` — тоже задание.
//!
//! **Задания живут в памяти** процесса: итог хранится не меньше [`JOB_KEEP`]; после
//! перезапуска сервера опрос отвечает 404 (повторите импорт — записанное пропустится). Опрос —
//! тому же пользователю (`bound_user` или пользователь `X-Zam-User` задания) или
//! администратору; остальным — 404.
//!
//! **Коллизии id.** Для всех кандидатов id назначения проверяются базы других пользователей
//! сервера и точки Qdrant других тенантов ([`zam_index::VectorIndex::foreign_targets`]).
//!
//! **Архив, снятый по токену** (опись `secrets_masked: true`, задача 5 M7.1): первым
//! предупреждением итога — [`super::archive::SECRETS_MASKED_WARNING`] («секреты в архиве
//! замаскированы и не восстановятся»); метки `‹secret›` записываются как есть. По токену с
//! `on_conflict=revision` такой архив — 422 [`MASKED_REVISION`] до записи: ревизия поверх живой
//! заметки затёрла бы значения метками (круг правок 1 задачи 6 M7.1).
//!
//! **Отказ при секрете** (`reject_secrets=true`, M7.5 §8.9 п. 5, признак `reject_secrets`):
//! заметки и записи, в тексте или истории которых сканер нашёл значения, похожие на секреты, не
//! пишутся — конфликт на файл `secrets: <вид> (строка N)` первым в `conflicts` итога; остальные
//! пишутся ([`reject_secret_items`]). Без параметра — как 0.0.17 (предупреждение
//! `secrets_detected`, значения — в исходнике).
//!
//! **Правила проекта** (M9.1, правила проекта §5.4, признак `project_rules`): в решение по токену
//! при `rules.agent_write = false` папки и заметки каталога `rules/` не пишутся — конфликт на узел
//! [`PROJECT_RULES_CONFLICT`] после конфликтов `secrets` ([`reject_project_rules_items`]); заметка,
//! чей id назначения — живое правило базы (ревизия или перенос правила), — тоже, связи от правил
//! базы пропускаются (`links_skipped`, [`reject_project_rules_existing`]). Остальное пишется.
//!
//! **Аудит** — без текста: `space.import {space, user, owner, own, on_conflict, axioms,
//! dry_run}` до тела и `space.import.done {space, user, owner, job?, complete, reason?,
//! created, revised, skipped, conflicts, bytes}` по окончании (`reason`: `client`, `too_large`,
//! `stall`, `deadline`, `slow`, `rejected`, `stop`, `error`). Причина сбоя — кодом ([`Recv`]),
//! не по тексту.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{FutureExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use zam_core::space::is_project_rules_path;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::import::{
    AxiomPolicy, Conflict, ImportError, ImportLimits, ImportOptions, ImportReport,
    MAX_RATIO_DEFAULT, OnConflict, Plan, Progress, apply_plan, extract_blobs, plan_ids, remap_refs,
    validate_archive,
};
use zam_store::{BlobStore, Db, DocIntake};

use crate::api::blobs::{admin_user, pick_mime, sniff_blob};
use crate::api::query;
use crate::api::scope::{Mode, Role, project_rules_closed, space_scope};
use crate::app::AppState;
use crate::auth::{Client, Principal};
use crate::error::ApiError;

/// Действие аудита до тела.
pub const AUDIT_ACTION: &str = "space.import";
/// Действие аудита по окончании.
pub const AUDIT_DONE: &str = "space.import.done";
/// Приёмов тела одновременно на сервер (у пользователя — один).
pub const RECV_SLOTS: usize = 2;
/// Заданий, проверяющих и пишущих одновременно (очередь): запись идёт одним писателем базы,
/// а план держит тексты архива в памяти.
pub const WRITE_SLOTS: usize = 1;
/// Итог задания хранится не меньше.
pub const JOB_KEEP: Duration = Duration::from_secs(3600);
/// Незавершённых заданий (приём, очередь, запись) на сервер не больше; у пользователя — одно.
pub const MAX_PENDING: usize = 4;
/// Элементов в списках итога задания не больше (`conflicts`, `unresolved`, `warnings`,
/// `remapped`); полные числа — в `*_total`.
pub const REPORT_LIST_MAX: usize = 1000;
/// `Retry-After` при занятом слоте, с.
const RETRY_AFTER_S: u64 = 30;
/// Каталог временных файлов тела в каталоге данных.
const INCOMING: &str = ".incoming";
/// Клиент не присылает тело дольше — приём обрывается (слот не держится вечно).
const STALL: Duration = Duration::from_secs(10 * 60);
/// Шаг ожидания куска тела: между шагами проверяется остановка сервера.
const TICK: Duration = Duration::from_millis(500);
/// Общий срок приёма — не меньше.
const DEADLINE_MIN: Duration = Duration::from_secs(30 * 60);
/// Скорость, по которой считается общий срок приёма, байт/с.
const DEADLINE_SPEED: u64 = 1 << 20;
/// Минимальная средняя скорость приёма после [`SPEED_GRACE`], байт/с.
const MIN_SPEED: u64 = 16 << 10;
/// Первые секунды приёма скорость не проверяется.
const SPEED_GRACE: Duration = Duration::from_secs(60);

/// Сверх предела тела при отказе дочитывается не больше (клиент, пишущий тело потоком, иначе
/// получает обрыв записи вместо ответа 413/503/507).
const DRAIN_MAX: u64 = 16 << 20;
/// Срок дочитывания при отказе.
const DRAIN_TIME: Duration = Duration::from_secs(5);
/// Оценка объёма тела без `Content-Length` (`zam import` каталога): резерв места и предел
/// тела вместо `import.max_bytes`.
pub const EXPECTED_HEADER: &str = "x-zam-expected-bytes";

/// Предел тела по оценке клиента `est`: оценка плюс небольшой запас (1/32 и 64 КиБ).
fn estimate_cap(est: u64) -> u64 {
    est.saturating_add(est / 32).saturating_add(64 << 10)
}

/// Дочитывает и выбрасывает тело (не больше [`DRAIN_MAX`] и [`DRAIN_TIME`]).
async fn drain(s: &mut axum::body::BodyDataStream) {
    let t0 = Instant::now();
    let mut n = 0u64;
    while n < DRAIN_MAX && t0.elapsed() < DRAIN_TIME {
        match tokio::time::timeout(TICK, s.next()).await {
            Ok(Some(Ok(c))) => n += c.len() as u64,
            Ok(_) => return,
            Err(_) => {}
        }
    }
}

/// Отказ до приёма тела — с дочитыванием тела (см. [`drain`]).
///
/// Клиент ждёт `100 Continue` (`Expect: 100-continue`, так шлёт `zam import`) — тело не
/// читается: hyper не отвечает `100`, клиент получает отказ, не отправив тело.
async fn refuse(body: Body, e: ApiError, expect: bool) -> ApiError {
    if !expect {
        drain(&mut body.into_data_stream()).await;
    }
    e
}

/// Общий срок приёма тела до `max_bytes`.
fn recv_deadline(max_bytes: u64) -> Duration {
    DEADLINE_MIN.max(Duration::from_secs(max_bytes / DEADLINE_SPEED))
}

/// Убирает `<data_dir>/.incoming/*.part`, оставшиеся от прерванного процесса (запуск сервера).
pub fn clean_incoming(root: &FsPath) {
    let dir = root.join(INCOMING);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "part")
            && let Err(err) = std::fs::remove_file(&p)
        {
            tracing::warn!(path = %p.display(), error = %err, "старый .part импорта не удалён");
        }
    }
}

#[derive(Deserialize)]
pub struct ImportQuery {
    own: Option<bool>,
    on_conflict: Option<String>,
    axioms: Option<String>,
    dry_run: Option<bool>,
    /// `X-Zam-User` администратора (как у экспорта).
    user: Option<String>,
    /// Имя каталога «папки `.md`» (`zam import <каталог>`): входит в источник id назначения —
    /// две разные папки не делят id.
    folder: Option<String>,
    /// Отказ при секрете (M7.5 §8.9 п. 5): заметка или запись, в тексте которой (или в ревизии
    /// истории) сканер нашёл секрет, не пишется — конфликт `secrets` на файл ([`reject_secret_items`]),
    /// остальные пишутся. Нет — как 0.0.17.
    reject_secrets: Option<bool>,
}

fn options_of(q: &ImportQuery) -> Result<ImportOptions, ApiError> {
    let on_conflict = match q.on_conflict.as_deref().map(str::trim) {
        None | Some("") | Some("skip") => OnConflict::Skip,
        Some("revision") => OnConflict::Revision,
        Some(x) => {
            return Err(ApiError::BadRequest(format!(
                "on_conflict: skip или revision, не «{x}»"
            )));
        }
    };
    let axioms = match q.axioms.as_deref().map(str::trim) {
        None | Some("") => None,
        Some("demote") => Some(AxiomPolicy::Demote),
        Some("keep") => Some(AxiomPolicy::Keep),
        Some(x) => {
            return Err(ApiError::BadRequest(format!(
                "axioms: demote или keep, не «{x}»"
            )));
        }
    };
    Ok(ImportOptions {
        own: q.own.unwrap_or(false),
        on_conflict,
        axioms,
        dry_run: q.dry_run.unwrap_or(false),
        ..ImportOptions::default()
    })
}

// ---------- задания ----------

/// Состояние задания.
#[derive(Clone)]
struct Job {
    /// Порядок создания (место в очереди).
    seq: u64,
    user: Id,
    space: String,
    dry_run: bool,
    stage: &'static str,
    progress: Arc<Progress>,
    report: Option<ImportReport>,
    /// Ошибка задания — problem+json (`status`, `type`, `detail`).
    error: Option<Value>,
    finished: Option<Instant>,
}

/// Импорты сервера: слоты приёма, очередь записи, задания (в памяти).
pub struct ImportRuntime {
    recv: Arc<tokio::sync::Semaphore>,
    recv_users: Arc<std::sync::Mutex<HashSet<Id>>>,
    write: Arc<tokio::sync::Semaphore>,
    jobs: std::sync::Mutex<HashMap<Id, Job>>,
    seq: std::sync::atomic::AtomicU64,
    /// Резерв места на диске: задание → ожидаемый объём (идущие приёмы и задания, у которых
    /// ещё лежит `.part`).
    disk: Arc<std::sync::Mutex<HashMap<Id, u64>>>,
}

impl Default for ImportRuntime {
    fn default() -> Self {
        ImportRuntime {
            recv: Arc::new(tokio::sync::Semaphore::new(RECV_SLOTS)),
            recv_users: Arc::default(),
            write: Arc::new(tokio::sync::Semaphore::new(WRITE_SLOTS)),
            jobs: std::sync::Mutex::default(),
            seq: std::sync::atomic::AtomicU64::new(0),
            disk: Arc::default(),
        }
    }
}

impl ImportRuntime {
    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<Id, Job>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Зарезервировано места под приёмы и лежащие `.part`, байт (тесты и диагностика).
    pub fn disk_reserved(&self) -> u64 {
        self.disk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .sum()
    }

    /// Свободных слотов приёма (тесты и диагностика).
    pub fn recv_available(&self) -> usize {
        self.recv.available_permits()
    }

    /// Свободных слотов записи (тесты и диагностика).
    pub fn write_available(&self) -> usize {
        self.write.available_permits()
    }

    /// Занять слот записи (тест очереди).
    #[doc(hidden)]
    pub fn hold_write(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.write
            .clone()
            .try_acquire_owned()
            .expect("слот записи свободен")
    }

    /// Занять слот приёма (тест занятости).
    #[doc(hidden)]
    pub fn hold_recv(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.recv
            .clone()
            .try_acquire_owned()
            .expect("слот приёма свободен")
    }

    /// Идущие задания (не кончились).
    pub fn running(&self) -> usize {
        self.jobs()
            .values()
            .filter(|j| j.finished.is_none())
            .count()
    }

    /// Резерв задания до приёма тела (этап `receiving`): у пользователя — одно незавершённое
    /// задание, на сервере — не больше [`MAX_PENDING`]; иначе 503 с `Retry-After`.
    fn reserve(&self, id: Id, user: Id, space: &str, dry_run: bool) -> Result<(), ApiError> {
        let busy = || ApiError::Busy {
            retry_after_s: RETRY_AFTER_S,
        };
        let mut j = self.jobs();
        j.retain(|_, x| x.finished.is_none_or(|t| t.elapsed() < JOB_KEEP));
        let open: Vec<&Job> = j.values().filter(|x| x.finished.is_none()).collect();
        if open.iter().any(|x| x.user == user) || open.len() >= MAX_PENDING {
            return Err(busy());
        }
        j.insert(
            id,
            Job {
                seq: self.seq.fetch_add(1, Ordering::SeqCst),
                user,
                space: space.to_string(),
                dry_run,
                stage: "receiving",
                progress: Arc::new(Progress::default()),
                report: None,
                error: None,
                finished: None,
            },
        );
        Ok(())
    }

    /// Резерв снят (приём не удался).
    fn drop_job(&self, id: Id) {
        self.jobs().remove(&id);
    }

    /// Место задания в очереди: незавершённых заданий, созданных раньше и уже принятых.
    fn queue_position(&self, id: Id) -> usize {
        let j = self.jobs();
        let Some(me) = j.get(&id) else { return 0 };
        j.values()
            .filter(|x| x.finished.is_none() && x.stage != "receiving" && x.seq < me.seq)
            .count()
    }

    fn progress(&self, id: Id) -> Arc<Progress> {
        self.jobs()
            .get(&id)
            .map(|j| j.progress.clone())
            .unwrap_or_default()
    }

    fn stage(&self, id: Id, stage: &'static str) {
        if let Some(j) = self.jobs().get_mut(&id) {
            j.stage = stage;
        }
    }

    fn finish(&self, id: Id, res: Result<ImportReport, Value>) {
        if let Some(j) = self.jobs().get_mut(&id) {
            j.finished = Some(Instant::now());
            match res {
                Ok(r) => {
                    j.stage = "done";
                    j.report = Some(r);
                }
                Err(e) => {
                    j.stage = "failed";
                    j.error = Some(e);
                }
            }
        }
    }

    fn get(&self, id: Id) -> Option<Job> {
        self.jobs().get(&id).cloned()
    }
}

/// Слот приёма пользователя: разрешение сервера и отметка; освобождается при уничтожении.
struct RecvSlot {
    _permit: tokio::sync::OwnedSemaphorePermit,
    users: Arc<std::sync::Mutex<HashSet<Id>>>,
    user: Id,
}

impl Drop for RecvSlot {
    fn drop(&mut self) {
        self.users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.user);
    }
}

fn recv_slot(rt: &ImportRuntime, user: Id) -> Result<RecvSlot, ApiError> {
    let busy = || ApiError::Busy {
        retry_after_s: RETRY_AFTER_S,
    };
    let mut users = rt.recv_users.lock().unwrap_or_else(|e| e.into_inner());
    if users.contains(&user) {
        return Err(busy());
    }
    let permit = rt.recv.clone().try_acquire_owned().map_err(|_| busy())?;
    users.insert(user);
    Ok(RecvSlot {
        _permit: permit,
        users: rt.recv_users.clone(),
        user,
    })
}

/// Ошибка API → problem+json для итога задания.
async fn problem(e: ApiError) -> Value {
    let r = e.into_response();
    let status = r.status().as_u16();
    let body = axum::body::to_bytes(r.into_body(), 64 << 10)
        .await
        .unwrap_or_default();
    let mut v: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    if let Value::Object(o) = &mut v {
        o.insert("status".into(), json!(status));
    }
    v
}

// ---------- приём тела ----------

/// Временный файл тела: удаляется при уничтожении (любой исход, в том числе паника и обрыв);
/// вместе с ним снимается резерв места ([`DiskReserve`]).
struct Part(
    PathBuf,
    #[allow(
        dead_code,
        reason = "резерв держится, пока жив `.part`, и снимается в Drop"
    )]
    Option<DiskReserve>,
);

impl Drop for Part {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.0.display(), error = %e, "временный файл импорта не удалён");
        }
    }
}

/// Причина сбоя приёма тела (кодом, без разбора текста).
#[derive(Debug)]
enum Recv {
    /// Больше `import.max_bytes`.
    TooLarge,
    /// Поток тела оборвался (клиент ушёл, ошибка сети).
    Client(String),
    /// Клиент не присылает тело дольше [`STALL`].
    Stall,
    /// Приём дольше общего срока.
    Deadline,
    /// Средняя скорость ниже [`MIN_SPEED`].
    Slow,
    /// Сервер останавливается.
    Stop,
    /// Запись временного файла.
    Io(std::io::Error),
}

impl Recv {
    fn reason(&self) -> &'static str {
        match self {
            Recv::TooLarge => "too_large",
            Recv::Client(_) => "client",
            Recv::Stall => "stall",
            Recv::Deadline => "deadline",
            Recv::Slow => "slow",
            Recv::Stop => "stop",
            Recv::Io(_) => "error",
        }
    }

    fn into_api(self, limit: u64) -> ApiError {
        match self {
            Recv::TooLarge => ApiError::PayloadTooLarge(format!(
                "архив больше предела import.max_bytes = {limit} байт"
            )),
            Recv::Client(m) => ApiError::BadRequest(format!("тело запроса оборвано: {m}")),
            Recv::Stall => ApiError::RequestTimeout(format!(
                "тело запроса не приходит дольше {} с",
                STALL.as_secs()
            )),
            Recv::Deadline => ApiError::RequestTimeout(format!(
                "приём архива дольше {} с",
                recv_deadline(limit).as_secs()
            )),
            Recv::Slow => ApiError::RequestTimeout(format!(
                "архив приходит медленнее {} КиБ/с",
                MIN_SPEED >> 10
            )),
            Recv::Stop => ApiError::ShuttingDown {
                retry_after_s: RETRY_AFTER_S,
            },
            Recv::Io(e) => ApiError::Internal(format!("временный файл импорта: {e}")),
        }
    }
}

/// Пределы приёма.
struct RecvLimits {
    max_bytes: u64,
    stall: Duration,
    deadline: Duration,
    min_speed: u64,
    grace: Duration,
}

/// Тело в файл `part` (см. [`RecvLimits`]); возвращает размер. Сервер останавливается
/// (`stop`) — [`Recv::Stop`].
async fn receive(
    s: &mut axum::body::BodyDataStream,
    part: &FsPath,
    lim: &RecvLimits,
    stop: &AtomicBool,
) -> Result<u64, Recv> {
    if let Some(dir) = part.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(Recv::Io)?;
    }
    let mut f = tokio::fs::File::create(part).await.map_err(Recv::Io)?;
    let mut n: u64 = 0;
    let t0 = Instant::now();
    let mut last = t0;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Recv::Stop);
        }
        let el = t0.elapsed();
        if el >= lim.deadline {
            return Err(Recv::Deadline);
        }
        if el >= lim.grace && n < lim.min_speed.saturating_mul(el.as_secs()) {
            return Err(Recv::Slow);
        }
        let next = match tokio::time::timeout(TICK.min(lim.stall), s.next()).await {
            Ok(x) => x,
            Err(_) if last.elapsed() >= lim.stall => return Err(Recv::Stall),
            Err(_) => continue,
        };
        let Some(chunk) = next else { break };
        last = Instant::now();
        let chunk = chunk.map_err(|e| Recv::Client(e.to_string()))?;
        n += chunk.len() as u64;
        if n > lim.max_bytes {
            return Err(Recv::TooLarge);
        }
        f.write_all(&chunk).await.map_err(Recv::Io)?;
    }
    f.flush().await.map_err(Recv::Io)?;
    f.sync_all().await.map_err(Recv::Io)?;
    Ok(n)
}

// ---------- обработчики ----------

/// Итог для аудита `space.import.done`.
#[derive(Default)]
struct Outcome {
    bytes: u64,
    reason: Option<&'static str>,
    report: Option<ImportReport>,
}

fn import_err(e: ImportError, out: &mut Outcome) -> ApiError {
    match e {
        ImportError::Rejected(m) => {
            out.reason = Some("rejected");
            ApiError::Unprocessable(m)
        }
        ImportError::Stopped => {
            out.reason = Some("stop");
            ApiError::ShuttingDown {
                retry_after_s: RETRY_AFTER_S,
            }
        }
        ImportError::Store(e) => {
            out.reason = Some("error");
            e.into()
        }
    }
}

/// Id-кандидаты, занятые вне базы `owner`: в базах других пользователей и точками Qdrant
/// других тенантов.
async fn taken_ids(
    st: &AppState,
    owner: Id,
    ids: &[Id],
    warnings: &mut Vec<String>,
) -> Result<HashSet<Id>, ApiError> {
    let mut taken = HashSet::new();
    if ids.is_empty() {
        return Ok(taken);
    }
    let list = json!(ids.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
    for u in st.system.list_users().await? {
        if u.id == owner {
            continue;
        }
        let db = st.users.get(u.id).await?;
        let l = list.clone();
        let found: Vec<Id> = db
            .read(move |c| {
                let mut out = Vec::new();
                for sql in [
                    "SELECT id FROM nodes WHERE id IN (SELECT value FROM json_each(?1))",
                    "SELECT id FROM entries WHERE id IN (SELECT value FROM json_each(?1))",
                    "SELECT id FROM attachment_docs WHERE id IN (SELECT value FROM json_each(?1))",
                ] {
                    let mut s = c.prepare(sql)?;
                    for r in s.query_map([&l], |r| r.get::<_, Id>(0))? {
                        out.push(r?);
                    }
                }
                Ok(out)
            })
            .await?;
        taken.extend(found);
    }
    if let Some(v) = st.index.vector.as_ref() {
        let targets: Vec<TargetRef> = ids
            .iter()
            .flat_map(|&id| {
                [
                    TargetRef {
                        kind: TargetKind::Node,
                        id,
                    },
                    TargetRef {
                        kind: TargetKind::Entry,
                        id,
                    },
                ]
            })
            .collect();
        match v.foreign_targets(owner, &targets).await {
            Ok(found) => taken.extend(found.into_iter().map(|t| t.id)),
            Err(e) => {
                tracing::warn!(error = %e, "импорт: точки Qdrant не проверены");
                warnings.push(
                    "точки Qdrant других пользователей не проверены (векторный индекс \
                     недоступен): коллизии id искались только в базах сервера"
                        .into(),
                );
            }
        }
    }
    Ok(taken)
}

/// Что заданию нужно от области запроса.
struct Target {
    db: Db,
    owner: Id,
    space: Id,
    /// `reject_secrets=true` запроса (M7.5 §8.9 п. 5).
    reject_secrets: bool,
    /// Запись в правила проекта закрыта (M9.1, правила проекта §5.4): решение, токен,
    /// `rules.agent_write = false` ([`crate::api::scope::project_rules_closed`]).
    reject_project_rules: bool,
}

/// Причина конфликта импорта узла правил проекта (M9.1, правила проекта §5.4).
pub const PROJECT_RULES_CONFLICT: &str =
    "rules: запись в правила проекта агенту закрыта (rules.agent_write = false)";

/// Правила проекта в импорте по токену без `rules.agent_write` (M9.1, правила проекта §5.4):
/// папки и заметки плана с путём в каталоге `rules/` ([`is_project_rules_path`]) убираются —
/// конфликт на узел с причиной [`PROJECT_RULES_CONFLICT`]; вложения, на которые больше никто не
/// ссылается, — тоже. Остальное пишется. Зовётся до id назначения, рядом с
/// [`reject_secret_items`]; узлы базы под `rules` — [`reject_project_rules_existing`].
fn reject_project_rules_items(plan: &mut Plan) -> Vec<Conflict> {
    let conflict = |src: Option<Id>, path: &str| Conflict {
        id: src.map(|s| s.to_string()),
        path: Some(path.to_string()),
        reason: PROJECT_RULES_CONFLICT.into(),
    };
    let mut out = Vec::new();
    plan.folders.retain(|f| {
        let hit = is_project_rules_path(&f.path);
        if hit {
            out.push(conflict(f.src, &f.path));
        }
        !hit
    });
    plan.notes.retain(|n| {
        let hit = is_project_rules_path(&n.path);
        if hit {
            out.push(conflict(n.src, &n.path));
        }
        !hit
    });
    if !out.is_empty() {
        prune_blobs(plan);
    }
    out
}

/// Второй проход правил проекта (§5.4: «ревизии `on_conflict=revision` поверх `rules/…` тоже не
/// пишутся») — после id назначения ([`plan_ids`], [`remap_refs`]) **[решение исполнителя
/// M9.1]**: заметка плана, чей id назначения — живая заметка каталога `rules/` в базе (свой архив,
/// где у правила другой путь), не пишется — иначе ревизия и перенос `zam_store::import` изменили
/// бы или вынесли правило; конфликт [`PROJECT_RULES_CONFLICT`] с путём правила. Связи от узлов
/// `rules/…` базы убираются (связь от правила — правка правила, §5.3); их число возвращается для
/// `links_skipped`. Один пакетный запрос по id плана.
async fn reject_project_rules_existing(
    db: &Db,
    space: Id,
    plan: &mut Plan,
) -> Result<(Vec<Conflict>, u64), ApiError> {
    let ids: Vec<String> = plan
        .notes
        .iter()
        .map(|n| n.id)
        .chain(
            plan.links
                .iter()
                .filter(|l| l.src.kind == TargetKind::Node)
                .map(|l| l.src.id),
        )
        .map(|id| id.to_string())
        .collect();
    if ids.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let list = json!(ids).to_string();
    let found: Vec<(Id, String, bool)> = db
        .read(move |c| {
            let mut s = c.prepare(
                "SELECT id, path, deleted_at IS NULL FROM nodes
                 WHERE space_id = ?1 AND id IN (SELECT value FROM json_each(?2))",
            )?;
            let rows = s.query_map(rusqlite::params![space, list], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?;
    // узлы правил проекта в базе: id → (путь, живой)
    let rules: HashMap<Id, (String, bool)> = found
        .into_iter()
        .filter(|(_, path, _)| is_project_rules_path(path))
        .map(|(id, path, live)| (id, (path, live)))
        .collect();
    if rules.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut out = Vec::new();
    plan.notes.retain(|n| match rules.get(&n.id) {
        // ревизию и перенос делает только живая заметка (`note_existing`)
        Some((path, true)) => {
            out.push(Conflict {
                id: n.src.map(|s| s.to_string()),
                path: Some(path.clone()),
                reason: PROJECT_RULES_CONFLICT.into(),
            });
            false
        }
        _ => true,
    });
    let before = plan.links.len();
    plan.links
        .retain(|l| !(l.src.kind == TargetKind::Node && rules.contains_key(&l.src.id)));
    let links = (before - plan.links.len()) as u64;
    if !out.is_empty() {
        prune_blobs(plan);
    }
    Ok((out, links))
}

/// Файлы вложений плана, на которые больше не ссылается ни одна заметка или запись (после
/// отказа элементам), из плана убираются: не распаковываются в блобы.
fn prune_blobs(plan: &mut Plan) {
    let used: HashSet<String> = plan
        .notes
        .iter()
        .flat_map(|n| n.attachments.iter())
        .chain(plan.entries.iter().flat_map(|e| e.files.iter()))
        .filter_map(|f| f.file.clone())
        .collect();
    plan.blobs.retain(|name, _| used.contains(name));
}

/// Отказ при секрете в импорте (M7.5 §8.9 п. 5): заметки и записи плана, в тексте которых
/// (заметка — текст и ревизии `_history`, запись — заголовок с телом и ревизии истории) сканер
/// нашёл значения, похожие на секреты, убираются из плана — конфликт на файл с причиной
/// `secrets: <вид> (строка N)[, …]` (у ревизии истории — `ревизия K, строка N`), без значений;
/// вложения, на которые больше никто не ссылается, — тоже. Остальное пишется как обычно.
fn reject_secret_items(plan: &mut Plan) -> Vec<Conflict> {
    let mut out = Vec::new();
    plan.notes.retain(|n| {
        let texts = std::iter::once((None, Cow::Borrowed(n.content.as_str()))).chain(
            n.history
                .iter()
                .enumerate()
                .map(|(k, h)| (Some(k + 1), Cow::Borrowed(h.content.as_str()))),
        );
        match secrets_reason(texts) {
            Some(reason) => {
                out.push(Conflict {
                    id: n.src.map(|s| s.to_string()),
                    path: Some(n.path.clone()),
                    reason,
                });
                false
            }
            None => true,
        }
    });
    plan.entries.retain(|e| {
        let texts = std::iter::once((None, Cow::Owned(format!("{}\n{}", e.title, e.body)))).chain(
            e.history
                .iter()
                .enumerate()
                .map(|(k, h)| (Some(k + 1), Cow::Owned(format!("{}\n{}", h.title, h.body)))),
        );
        match secrets_reason(texts) {
            Some(reason) => {
                out.push(Conflict {
                    id: Some(e.src.to_string()),
                    path: Some(e.file.clone()),
                    reason,
                });
                false
            }
            None => true,
        }
    });
    if !out.is_empty() {
        // вложения убранных — только если на файл архива больше никто не ссылается
        prune_blobs(plan);
    }
    out
}

/// Причина конфликта `secrets` по первому тексту с находками (`(ревизия истории, текст)`; `None`
/// — текущий текст); находок нет — `None`.
fn secrets_reason<'a>(
    texts: impl Iterator<Item = (Option<usize>, Cow<'a, str>)>,
) -> Option<String> {
    for (rev, t) in texts {
        let hits = zam_markdown::scan_secrets(&t);
        if hits.is_empty() {
            continue;
        }
        let list: Vec<String> = hits
            .iter()
            .map(|h| match rev {
                Some(r) => format!("{} (ревизия {r}, строка {})", h.kind.as_str(), h.line),
                None => format!("{} (строка {})", h.kind.as_str(), h.line),
            })
            .collect();
        return Some(format!("secrets: {}", list.join(", ")));
    }
    None
}

/// Резерв места на диске под приём: снимается при уничтожении (приём не удался, обработчик
/// снят, `.part` удалён — [`Part`] держит резерв до своего удаления).
struct DiskReserve {
    map: Arc<std::sync::Mutex<HashMap<Id, u64>>>,
    job: Id,
}

impl Drop for DiskReserve {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.job);
    }
}

/// Резерв места под тело `expected` байт: нужно `import.min_free_bytes + 2 × expected` (тело и
/// распакованные из него вложения) сверх уже зарезервированного идущими приёмами и заданиями с
/// лежащими `.part`; иначе 507. Резервируется `2 × expected` до удаления `.part` (после
/// распаковки вложений). Проверка и запись резерва — под одной блокировкой. Свободное место —
/// [`crate::backup::free_space`] (тестовая подмена по каталогу данных); тестовая точка
/// `import_disk_full` — «места нет».
fn disk_reserve(st: &AppState, job: Id, expected: u64) -> Result<DiskReserve, ApiError> {
    let full = || {
        ApiError::InsufficientStorage(
            "на диске сервера мало места для приёма архива — освободите место и повторите".into(),
        )
    };
    if crate::backup::fail_point(&st.cfg.data_dir, "import_disk_full").is_err() {
        return Err(full());
    }
    let hold = expected.saturating_mul(2);
    let need = st.cfg.import.min_free_bytes.saturating_add(hold);
    let map = st.imports.disk.clone();
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    match crate::backup::free_space(&st.cfg.data_dir, st.data_dir.root()) {
        Ok(free) => {
            let reserved: u64 = m.values().sum();
            if free.saturating_sub(reserved) < need {
                return Err(full());
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "импорт: свободное место не определено — проверка пропущена")
        }
    }
    m.insert(job, hold);
    drop(m);
    Ok(DiskReserve { map, job })
}

/// Страж обработчика на время приёма тела: обработчик снят (клиент оборвал соединение, hyper
/// бросил запрос) — резерв задания снимается и пишется аудит `space.import.done` с
/// `reason: client`. Снимается ([`RecvGuard::disarm`]), когда итог приёма записан явно.
struct RecvGuard {
    st: AppState,
    job: Id,
    audit: Option<Audit>,
}

impl RecvGuard {
    fn disarm(mut self) -> Audit {
        self.audit.take().expect("страж приёма снят один раз")
    }
}

impl Drop for RecvGuard {
    fn drop(&mut self) {
        let Some(audit) = self.audit.take() else {
            return;
        };
        self.st.imports.drop_job(self.job);
        let st = self.st.clone();
        tokio::spawn(async move {
            let out = Outcome {
                reason: Some("client"),
                ..Outcome::default()
            };
            if let Err(e) = audit.done(&st, &out, false, None).await {
                tracing::warn!(error = %e, "аудит оборванного импорта не записан");
            }
        });
    }
}

pub async fn import(
    State(st): State<AppState>,
    p: Principal,
    client: Client,
    mut headers: HeaderMap,
    Path(space): Path<String>,
    q: Result<Query<ImportQuery>, QueryRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    if st.stopping.load(Ordering::SeqCst) {
        return Err(ApiError::ShuttingDown {
            retry_after_s: RETRY_AFTER_S,
        });
    }
    let q = query(q)?;
    admin_user(&p, &mut headers, q.user.as_deref())?;
    let mut opts = options_of(&q)?;
    let sc = space_scope(&st, &p, &headers, &space, Mode::Write).await?;
    // импорт пишет много записей от имени владельца базы: участнику решения — нет
    if matches!(sc.role, Role::Member(_)) {
        return Err(ApiError::Denied(
            "импорт в решение — только владелец решения или администратор".into(),
        ));
    }
    // правила проекта (M9.1, §5.4): настройка — при приёме, до тела. Принятый риск: флаг
    // вычисляется при постановке задания и не перечитывается при его выполнении — если
    // администратор сменит `rules.agent_write` между приёмом и записью, задание применит прежнее
    // значение.
    let reject_project_rules = project_rules_closed(&st, &p, &sc.space).await?;
    let limit = st.cfg.import.max_bytes;
    let expect = headers
        .get(header::EXPECT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"));
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let estimate = match headers.get(EXPECTED_HEADER) {
        None => None,
        Some(v) => match v.to_str().ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            Some(n) => Some(n),
            None => {
                let e = ApiError::BadRequest(format!("{EXPECTED_HEADER} — целое число байт"));
                return Err(refuse(body, e, expect).await);
            }
        },
    };
    if declared.or(estimate).is_some_and(|n| n > limit) {
        return Err(refuse(body, Recv::TooLarge.into_api(limit), expect).await);
    }
    // предел тела и ожидаемый объём: Content-Length; без него — оценка клиента с запасом
    // (тело больше — 413, занижением резерв не обойти); без оценки — import.max_bytes
    let cap = match (declared, estimate) {
        (Some(n), _) => n,
        (None, Some(e)) => estimate_cap(e).min(limit),
        (None, None) => limit,
    };
    let slot = match recv_slot(&st.imports, sc.user.id) {
        Ok(s) => s,
        Err(e) => return Err(refuse(body, e, expect).await),
    };
    let job = Id::new();
    let disk = match disk_reserve(&st, job, cap) {
        Ok(d) => d,
        Err(e) => return Err(refuse(body, e, expect).await),
    };
    if let Err(e) = st.imports.reserve(job, sc.user.id, &space, opts.dry_run) {
        return Err(refuse(body, e, expect).await);
    }
    let mut attrib = match crate::attrib::attribution(&p, &headers, None) {
        Ok(a) => a,
        Err(e) => {
            st.imports.drop_job(job);
            return Err(e);
        }
    };
    attrib.area = None;
    opts.with_reports = p.is_human();
    opts.stop = Some(st.stopping.clone());
    opts.folder = q.folder.clone();
    // точка теста повтора после обрыва: две записи в пачке, остановка после первой пачки
    if crate::backup::fail_point(&st.cfg.data_dir, "import_one_batch").is_err() {
        opts.batch = 2;
        opts.stop_after = Some(1);
    }
    let audit = Audit {
        actor: p.actor(),
        user: sc.user.id,
        owner: sc.owner,
        space: sc.space.id,
        ip: client.ip.to_string(),
    };
    if let Err(e) = audit.start(&st, &q, &opts).await {
        st.imports.drop_job(job);
        return Err(ApiError::Internal(format!("аудит импорта: {e}")));
    }
    let guard = RecvGuard {
        st: st.clone(),
        job,
        audit: Some(audit),
    };
    let part = Part(
        st.data_dir
            .root()
            .join(INCOMING)
            .join(format!("{}.part", Id::new())),
        Some(disk),
    );
    let lim = RecvLimits {
        max_bytes: cap,
        stall: STALL,
        deadline: recv_deadline(cap),
        min_speed: MIN_SPEED,
        grace: SPEED_GRACE,
    };
    let mut out = Outcome::default();
    let mut stream = body.into_data_stream();
    let received = receive(&mut stream, &part.0, &lim, &st.stopping).await;
    if matches!(received, Err(Recv::TooLarge)) {
        drain(&mut stream).await;
    }
    let audit = guard.disarm();
    match received {
        Ok(n) => out.bytes = n,
        Err(e) => {
            st.imports.drop_job(job);
            out.reason = Some(e.reason());
            let err = match e {
                Recv::TooLarge if declared.is_none() && estimate.is_some() && cap < limit => {
                    ApiError::PayloadTooLarge(format!(
                        "архив больше заявленной оценки {EXPECTED_HEADER} (с запасом {cap} байт)"
                    ))
                }
                e => e.into_api(limit),
            };
            if let Err(e) = audit.done(&st, &out, false, None).await {
                tracing::warn!(space = %sc.space.id, error = %e, "аудит импорта не записан");
            }
            return Err(err);
        }
    }
    drop(slot);
    st.imports.stage(job, "queued");
    opts.progress = Some(st.imports.progress(job));
    let target = Target {
        db: sc.db.clone(),
        owner: sc.owner,
        space: sc.space.id,
        reject_secrets: q.reject_secrets == Some(true),
        reject_project_rules,
    };
    let st2 = st.clone();
    let running = st.import_tasks.clone().enter();
    tokio::spawn(async move {
        let _running = running;
        // паника задания — ошибка задания, а не тихая потеря итога и аудита
        let res = std::panic::AssertUnwindSafe(run(
            &st2,
            job,
            &target,
            part,
            limit,
            opts.clone(),
            attrib,
            &mut out,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| {
            tracing::error!(job = %job, "задание импорта аварийно прервано");
            Err(ApiError::Internal(
                "задание импорта аварийно прервано".into(),
            ))
        });
        if res.is_err() && out.reason.is_none() {
            out.reason = Some("error");
        }
        // записана хоть одна пачка — оповещения и на пути ошибки
        if opts
            .progress
            .as_ref()
            .is_some_and(|p| p.written.load(Ordering::SeqCst))
            && !opts.dry_run
        {
            st2.render_gen.bump_space(target.owner, target.space);
            st2.index.notify();
            st2.docs.notify();
        }
        if let Err(e) = audit.done(&st2, &out, res.is_ok(), Some(job)).await {
            tracing::warn!(space = %target.space, error = %e, "аудит импорта не записан");
        }
        let res = match res {
            Ok(mut r) => {
                r.truncate_lists(REPORT_LIST_MAX);
                Ok(r)
            }
            Err(e) => {
                tracing::warn!(job = %job, "импорт не завершён");
                Err(problem(e).await)
            }
        };
        st2.imports.finish(job, res);
    });
    let status = format!("/spaces/{space}/imports/{job}");
    Ok((
        StatusCode::ACCEPTED,
        [(header::LOCATION, format!("/api/v1{status}"))],
        Json(json!({"job": job, "status": status})),
    )
        .into_response())
}

/// `GET /spaces/{space}/imports/{job}` — этап, счётчики, итог или ошибка задания.
pub async fn status(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, job)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let id: Id = job.parse().map_err(|_| ApiError::NotFound)?;
    let j = st.imports.get(id).ok_or(ApiError::NotFound)?;
    let user = match p.bound_user() {
        Some(u) => Some(u),
        None => crate::auth::target_user_id(&st, &p, &headers).ok(),
    };
    // чужое задание — как несуществующее
    if j.space != space || !(p.is_admin() || user == Some(j.user)) {
        return Err(ApiError::NotFound);
    }
    let state = match (j.finished, &j.error) {
        (None, _) => "running",
        (Some(_), None) => "done",
        (Some(_), Some(_)) => "failed",
    };
    // место в очереди — пока задание ждёт записи
    let queue = (j.stage == "queued").then(|| st.imports.queue_position(id));
    let mut v = json!({
        "job": id,
        "state": state,
        "stage": j.stage,
        "queue": queue,
        "dry_run": j.dry_run,
        "progress": {
            "total": j.progress.total.load(Ordering::SeqCst),
            "done": j.progress.done.load(Ordering::SeqCst),
        },
        "report": j.report,
        "error": j.error,
    });
    // предупреждения итога называют записи заголовком («запись «…»: …», найденные секреты), текст
    // ошибки — строку архива: агенту по токену — с маской (задача 5 M7.1, круг правок 1)
    crate::api::agent_view::view_json(&p, &mut v, &["report.warnings", "error"]);
    Ok(Json(v))
}

/// Слот записи (очередь): ждём, пока сервер не остановится.
async fn write_slot(st: &AppState) -> Result<tokio::sync::OwnedSemaphorePermit, ImportError> {
    loop {
        if st.stopping.load(Ordering::SeqCst) {
            return Err(ImportError::Stopped);
        }
        match tokio::time::timeout(TICK, st.imports.write.clone().acquire_owned()).await {
            Ok(Ok(p)) => return Ok(p),
            Ok(Err(_)) => return Err(ImportError::Stopped),
            Err(_) => continue,
        }
    }
}

/// Отказ импорта по токену архива с маской (`secrets_masked: true`) с `on_conflict=revision`.
pub const MASKED_REVISION: &str = "архив с маской: секреты в нём заменены ‹secret›, ревизия поверх \
     заметки затёрла бы значения — используйте on_conflict=skip или копию из WebUI";

/// Задание: очередь, проверка, распаковка, запись (см. модуль); `out` — итог для аудита.
#[allow(clippy::too_many_arguments)]
async fn run(
    st: &AppState,
    job: Id,
    t: &Target,
    part: Part,
    limit: u64,
    mut opts: ImportOptions,
    attrib: zam_store::Attribution,
    out: &mut Outcome,
) -> Result<ImportReport, ApiError> {
    let _write = write_slot(st).await.map_err(|e| import_err(e, out))?;
    // точка теста стража задания: паника внутри задания
    if crate::backup::fail_point(&st.cfg.data_dir, "import_panic").is_err() {
        panic!("тестовая паника задания импорта");
    }
    st.imports.stage(job, "validating");
    let limits = ImportLimits {
        max_bytes: limit,
        max_files: st.cfg.import.max_files,
        max_ratio: MAX_RATIO_DEFAULT,
        max_text_bytes: st.cfg.import.max_text_bytes,
    };
    let path = part.0.clone();
    let folder = opts.folder.clone();
    let mut plan: Plan = tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(&path).map_err(|e| ImportError::Store(e.into()))?;
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(f))
            .map_err(|e| ImportError::Rejected(format!("тело — не архив zip: {e}")))?;
        validate_archive(&mut z, &limits)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("проверка архива: {e}")))?
    .map_err(|e| import_err(e, out))?;
    plan.folder_label = folder;
    // архив снят по токену (задача 5 M7.1, §4.3.1 п. 6): значений секретов в нём нет
    if plan.secrets_masked {
        // ревизия поверх живой заметки (`on_conflict=revision`, `zam_store::import` — правка
        // изменённой заметки) затёрла бы её значения метками; импорт по токену такого архива —
        // 422 до записи (круг правок 1 задачи 6 M7.1, M8). Сессия WebUI — человек, решает сам
        if opts.on_conflict == OnConflict::Revision && attrib.token_id.is_some() {
            return Err(import_err(
                ImportError::Rejected(MASKED_REVISION.into()),
                out,
            ));
        }
        plan.warnings
            .insert(0, super::archive::SECRETS_MASKED_WARNING.to_string());
    }
    // отказ при секрете (M7.5 §8.9 п. 5) — до id назначения и распаковки: файл с секретом не
    // пишется ни заметкой, ни ревизией
    let mut early_conflicts = if t.reject_secrets {
        reject_secret_items(&mut plan)
    } else {
        Vec::new()
    };
    // правила проекта (M9.1, §5.4) — тоже до id назначения: узел `rules/…` не пишется
    if t.reject_project_rules {
        early_conflicts.extend(reject_project_rules_items(&mut plan));
    }
    let own = plan.is_own(t.owner, opts.own);
    opts.own = own;
    let mut warnings = Vec::new();
    let taken = taken_ids(
        st,
        t.owner,
        &plan.candidate_ids(t.owner, t.space, own),
        &mut warnings,
    )
    .await?;
    let map = plan_ids(&t.db, t.owner, t.space, &plan, own, &taken).await?;
    let remap = remap_refs(&mut plan, &map);
    plan.warnings.extend(warnings);
    // правила проекта, второй проход: id назначения — заметка `rules/…` базы, связи от правил
    let mut rules_links = 0;
    if t.reject_project_rules {
        let (c, links) = reject_project_rules_existing(&t.db, t.space, &mut plan).await?;
        early_conflicts.extend(c);
        if links > 0 {
            plan.warnings.push(format!(
                "связи от правил проекта пропущены ({links}): {PROJECT_RULES_CONFLICT}"
            ));
        }
        rules_links = links;
    }
    // размер — фактический из архива, MIME — по имени, как при загрузке
    let sizes = plan.blobs.clone();
    let fix = |f: &mut zam_store::import::PlanFile| {
        if let Some((_, n)) = f.file.as_ref().and_then(|x| sizes.get(x)) {
            f.size = *n;
        }
        f.mime = Some(pick_mime(&f.name, None));
    };
    for n in &mut plan.notes {
        n.attachments.iter_mut().for_each(fix);
    }
    for e in &mut plan.entries {
        e.files.iter_mut().for_each(fix);
    }
    // замок блобов пользователя — от распаковки до записи строк плана (M7.4 §7.4 п. 3)
    let mut share = None;
    if !opts.dry_run {
        st.imports.stage(job, "extracting");
        let store = BlobStore::new(&st.data_dir.blobs_dir(), t.owner);
        let held = Arc::new(store.share().await);
        share = Some(held.clone());
        let blobs = std::mem::take(&mut plan.blobs);
        let (path, s2) = (part.0.clone(), store.clone());
        tokio::task::spawn_blocking(move || {
            let f = std::fs::File::open(&path).map_err(|e| ImportError::Store(e.into()))?;
            let mut z = zip::ZipArchive::new(std::io::BufReader::new(f))
                .map_err(|e| ImportError::Rejected(format!("тело — не архив zip: {e}")))?;
            extract_blobs(&mut z, &blobs, &s2, &held)
        })
        .await
        .map_err(|e| ApiError::Internal(format!("распаковка вложений: {e}")))?
        .map_err(|e| import_err(e, out))?;
        // вид документа вложения — по файлу блоба, как при загрузке
        let dl = st.cfg.docs.limits();
        let pairs: HashSet<(String, String, u64)> = plan
            .notes
            .iter()
            .flat_map(|n| n.attachments.iter())
            .map(|a| (a.sha256.clone(), a.name.clone(), a.size))
            .collect();
        for (sha, name, size) in pairs {
            let kind = sniff_blob(store.path_of(&sha), name.clone(), dl.clone()).await;
            plan.intakes
                .insert((sha, name), DocIntake::classify(kind, size, dl.max_bytes));
        }
    }
    drop(part);
    st.imports.stage(job, "writing");
    let mut report = apply_plan(&t.db, t.space, t.owner, plan, &opts, &attrib)
        .await
        .map_err(|e| import_err(e, out))?;
    drop(share);
    // конфликты `secrets`, затем `rules` — первыми: список итога урезается с конца
    report.conflicts.splice(0..0, early_conflicts);
    report.links_skipped += rules_links;
    for u in remap.unresolved {
        if !report.unresolved.contains(&u) {
            report.unresolved.push(u);
        }
    }
    report.id_remapped = map.remapped.len() as u64;
    report.remapped = map
        .remapped
        .iter()
        .map(|(a, b)| zam_store::import::Remapped {
            from: a.clone(),
            to: b.to_string(),
        })
        .collect();
    tracing::info!(
        space = %t.space,
        job = %job,
        created = report.created,
        revised = report.revised,
        skipped = report.skipped,
        conflicts = report.conflicts.len(),
        dry_run = report.dry_run,
        "импорт пространства"
    );
    out.report = Some(report.clone());
    Ok(report)
}

/// Аудит импорта без текста.
#[derive(Clone)]
struct Audit {
    actor: String,
    user: Id,
    owner: Id,
    space: Id,
    ip: String,
}

impl Audit {
    async fn record(
        &self,
        st: &AppState,
        action: &str,
        details: Value,
    ) -> Result<(), zam_store::StoreError> {
        st.system
            .audit(
                &self.actor,
                Some(self.user),
                action,
                Some(&self.space.to_string()),
                Some(&self.ip),
                details,
            )
            .await
    }

    /// `space.import` до тела; тестовая точка `import_audit` (фича `test-hooks`) — сбой.
    async fn start(
        &self,
        st: &AppState,
        q: &ImportQuery,
        o: &ImportOptions,
    ) -> Result<(), zam_store::StoreError> {
        crate::backup::fail_point(&st.cfg.data_dir, "import_audit")
            .map_err(|e| zam_store::StoreError::Io(std::io::Error::other(e.to_string())))?;
        self.record(
            st,
            AUDIT_ACTION,
            json!({
                "space": self.space, "user": self.user, "owner": self.owner, "own": o.own,
                "on_conflict": q.on_conflict.as_deref().unwrap_or("skip"),
                "axioms": q.axioms.as_deref(), "dry_run": o.dry_run,
            }),
        )
        .await
    }

    /// `space.import.done` по окончании.
    async fn done(
        &self,
        st: &AppState,
        out: &Outcome,
        ok: bool,
        job: Option<Id>,
    ) -> Result<(), zam_store::StoreError> {
        let mut d = json!({
            "space": self.space, "user": self.user, "owner": self.owner,
            "complete": ok, "bytes": out.bytes,
        });
        if let Value::Object(o) = &mut d {
            if let Some(j) = job {
                o.insert("job".into(), json!(j));
            }
            if !ok {
                o.insert("reason".into(), json!(out.reason.unwrap_or("error")));
            }
            if let Some(r) = &out.report {
                o.insert("created".into(), json!(r.created));
                o.insert("revised".into(), json!(r.revised));
                o.insert("skipped".into(), json!(r.skipped));
                o.insert("conflicts".into(), json!(r.conflicts.len()));
                o.insert("dry_run".into(), json!(r.dry_run));
            }
        }
        self.record(st, AUDIT_DONE, d).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_note(path: &str, file: Option<&str>) -> zam_store::import::PlanNote {
        zam_store::import::PlanNote {
            file: format!("{path}.md"),
            src: Some(Id::new()),
            id: Id::new(),
            path: path.into(),
            content: format!("# {path}\n"),
            rev: 1,
            l0: None,
            l0_source: None,
            created_at: None,
            updated_at: None,
            attachments: file
                .map(|f| zam_store::import::PlanFile {
                    sha256: "0".repeat(64),
                    name: "a.txt".into(),
                    mime: None,
                    size: 1,
                    created_at: None,
                    doc: None,
                    doc_to: None,
                    file: Some(f.into()),
                })
                .into_iter()
                .collect(),
            history: Vec::new(),
            content_hash: String::new(),
        }
    }

    /// Первый проход правил проекта (M9.1, §5.4): папки и заметки `rules` и `rules/…` убраны с
    /// конфликтом [`PROJECT_RULES_CONFLICT`] (id — исходный, путь — архива); похожие папки и
    /// вложенная `rules` остаются; вложение убранной заметки уходит, общее — остаётся.
    #[test]
    fn project_rules_items_removed() {
        let mut plan = Plan::default();
        for path in ["rules", "rules/sub", "Rules", "docs/rules"] {
            plan.folders.push(zam_store::import::PlanFolder {
                src: Some(Id::new()),
                id: Id::new(),
                path: path.into(),
                l0: None,
                l0_source: None,
            });
        }
        plan.notes
            .push(plan_note("rules/a", Some("_attachments/x/a.txt")));
        plan.notes
            .push(plan_note("rules/sub/b", Some("_attachments/y/b.txt")));
        plan.notes
            .push(plan_note("rules-old/c", Some("_attachments/y/b.txt")));
        plan.notes.push(plan_note("правила/d", None));
        plan.notes.push(plan_note("a/rules/e", None));
        for f in ["_attachments/x/a.txt", "_attachments/y/b.txt"] {
            plan.blobs.insert(f.into(), ("0".repeat(64), 1));
        }
        let src = plan.notes[0].src.unwrap().to_string();
        let out = reject_project_rules_items(&mut plan);
        let paths: Vec<&str> = out.iter().filter_map(|c| c.path.as_deref()).collect();
        assert_eq!(paths, ["rules", "rules/sub", "rules/a", "rules/sub/b"]);
        assert!(out.iter().all(|c| c.reason == PROJECT_RULES_CONFLICT));
        assert_eq!(out[2].id.as_deref(), Some(src.as_str()));
        let left: Vec<&str> = plan.notes.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(left, ["rules-old/c", "правила/d", "a/rules/e"]);
        let folders: Vec<&str> = plan.folders.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(folders, ["Rules", "docs/rules"]);
        assert_eq!(
            plan.blobs.keys().map(String::as_str).collect::<Vec<_>>(),
            ["_attachments/y/b.txt"]
        );
        // нечего убирать — пусто, план прежний
        assert!(reject_project_rules_items(&mut plan).is_empty());
        assert_eq!(plan.notes.len(), 3);
        assert_eq!(
            PROJECT_RULES_CONFLICT,
            "rules: запись в правила проекта агенту закрыта (rules.agent_write = false)"
        );
    }

    fn q(c: Option<&str>, a: Option<&str>) -> ImportQuery {
        ImportQuery {
            own: None,
            on_conflict: c.map(str::to_string),
            axioms: a.map(str::to_string),
            dry_run: None,
            user: None,
            folder: None,
            reject_secrets: None,
        }
    }

    #[test]
    fn options_parsing() {
        let o = options_of(&q(None, None)).unwrap();
        assert_eq!(o.on_conflict, OnConflict::Skip);
        assert_eq!(o.axioms, None);
        let o = options_of(&q(Some("revision"), Some("keep"))).unwrap();
        assert_eq!(o.on_conflict, OnConflict::Revision);
        assert_eq!(o.axioms, Some(AxiomPolicy::Keep));
        assert!(options_of(&q(Some("merge"), None)).is_err());
        assert!(options_of(&q(None, Some("drop"))).is_err());
    }

    #[test]
    fn recv_reasons_are_codes() {
        assert_eq!(Recv::TooLarge.reason(), "too_large");
        assert_eq!(Recv::Client("x".into()).reason(), "client");
        assert_eq!(Recv::Deadline.reason(), "deadline");
        assert_eq!(Recv::Slow.reason(), "slow");
        assert_eq!(Recv::Io(std::io::Error::other("x")).reason(), "error");
        assert_eq!(
            recv_deadline(2 << 30),
            Duration::from_secs(2048).max(DEADLINE_MIN)
        );
        assert_eq!(recv_deadline(64 << 30), Duration::from_secs(65536));
    }

    fn lim(stall: Duration, deadline: Duration, min_speed: u64, grace: Duration) -> RecvLimits {
        RecvLimits {
            max_bytes: 1 << 20,
            stall,
            deadline,
            min_speed,
            grace,
        }
    }

    fn silent() -> Body {
        Body::from_stream(futures_util::stream::pending::<
            Result<axum::body::Bytes, std::io::Error>,
        >())
    }

    /// Клиент молчит — приём обрывается по `stall`, общему сроку или скорости, а не ждёт вечно;
    /// остановка — сразу.
    #[tokio::test]
    async fn receive_gives_up_on_stall_and_stop() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("t18b2-recv");
        let p = dir.join("x.part");
        // без защиты приём ждал бы вечно: предел теста — 10 с
        let limit = Duration::from_secs(10);
        let long = Duration::from_secs(3600);
        let run = async |l: RecvLimits, stop: bool| {
            let t0 = Instant::now();
            let stop = AtomicBool::new(stop);
            let mut s = silent().into_data_stream();
            let r = tokio::time::timeout(limit, receive(&mut s, &p, &l, &stop))
                .await
                .expect("приём ждал молчащего клиента дольше 10 с");
            assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
            r
        };
        let r = run(lim(Duration::from_millis(100), long, 0, long), false).await;
        assert!(matches!(r, Err(Recv::Stall)), "{r:?}");
        let r = run(lim(long, Duration::from_millis(300), 0, long), false).await;
        assert!(matches!(r, Err(Recv::Deadline)), "{r:?}");
        let r = run(lim(long, long, 1 << 20, Duration::from_secs(1)), false).await;
        assert!(matches!(r, Err(Recv::Slow)), "{r:?}");
        let r = run(lim(long, long, 0, long), true).await;
        assert!(matches!(r, Err(Recv::Stop)), "{r:?}");
        drop(Part(p, None));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn part_removed_on_drop_and_on_start() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("t18b2-part");
        std::fs::create_dir_all(dir.join(INCOMING)).unwrap();
        let p = dir.join("x.part");
        std::fs::write(&p, b"x").unwrap();
        drop(Part(p.clone(), None));
        assert!(!p.exists());
        // запуск сервера убирает старые .part
        let old = dir.join(INCOMING).join("old.part");
        let keep = dir.join(INCOMING).join("keep.txt");
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&keep, b"x").unwrap();
        clean_incoming(&dir);
        assert!(!old.exists() && keep.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
