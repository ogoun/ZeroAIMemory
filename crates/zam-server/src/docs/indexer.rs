//! Конвейер индексации вложений (спецификация M5 §3, задача 5): задания извлечения
//! (`upsert` документа вложения в `extract_state = 'pending'`, [`zam_store::claim_extract_jobs`])
//! → вид по содержимому (`zam_docs::sniff_file`) и размер против `docs.max_bytes` → кэш
//! `blob_extract` по (`sha256`, `EXTRACTOR_VERSION`) или разбор в рабочем процессе
//! ([`DocPool`]) → [`zam_store::put_extract`] → нарезка и чанки
//! ([`zam_store::replace_attachment_chunks`]: сканер секретов, `done`, `upsert` ради точек).
//! Точки строит воркер векторного индекса; Human — только FTS.
//!
//! **Отдельно от воркера векторного индекса.** Конвейер работает и без модели и Qdrant (режим
//! FTS-only): текст вложений ищется полнотекстово всегда. Разбор не задерживает индексацию
//! заметок: у воркера свой цикл, а задания точек вложений идут с приоритетом ниже записей
//! заметок (`PRIORITY_ATTACHMENT`).
//!
//! **Все виды — в рабочем процессе (решение исполнителя, задача 5).** Не только PDF, но и OOXML,
//! таблицы, CSV и текст разбираются в `zam-server doc-worker`: пик памяти разбора (до
//! `max_unpacked` + 8 × `max_chars`, ≈ 650 МиБ при умолчаниях) ложится на процесс с лимитом
//! памяти (Job Object / `RLIMIT_AS`), а не на сервер; паника или зависание разборщика убивает
//! процесс, а не поток сервера (поток `spawn_blocking` прервать нельзя); срок — жёсткий. Цена —
//! копия файла в кадр запроса (base64) и текста в кадр ответа и запуск процесса раз в
//! `docs.worker_jobs` заданий; в сервере остаются файл и кадры (≤ `max_bytes` и выдача).
//!
//! **Одновременность.** Разборов одновременно — не больше `docs.workers` (слотов пула):
//! задания берутся по одному на пользователя за круг, пока есть свободный слот, — пользователи
//! делят слоты по очереди, один большой архив вложений не занимает конвейер целиком.
//!
//! **Неудачи.** Разбор не удался — документ `failed` с причиной (`parse_crash`,
//! `parse_timeout`, `parse_oom`, `parse_error: <область>`, `pdfium_unavailable`, `too_large`,
//! `blob_missing`; без подробностей разборщика и путей сервера), задание — сразу `failed`
//! (одной транзакцией с состоянием документа; одна строка `failed_items` на документ), повтор —
//! reindex или «Разобрать снова» (M8.10 §5.3). Детерминированные неудачи (`parse_error`, вид не
//! поддерживается разборщиком) кэшируются по (`sha256`, версия извлечения): падающий файл в N
//! заметках разбирается один раз; документы одного блоба разбираются по очереди (захват блоба).
//! PDF без pdfium — `failed`, а не `unsupported`: вид поддерживается, недоступна библиотека; при
//! запуске с pdfium такие документы извлекаются снова. Временные ошибки (база,
//! чтение файла) — повтор с backoff. Неподдерживаемый вид — `unsupported`, без неудачи.
//!
//! **Срок разбора (M8.10 §5.2).** Попытка с `attempts = a` прошлых неудач задания получает срок
//! `attempt_timeout` = `min(docs.timeout_ms × 2^a, 4 × docs.timeout_ms)`. Срок истёк без
//! частичного итога (`parse_timeout`) — повтор задания с отсрочкой ([`fail_job`]), а не `failed`
//! сразу; попытка со сроком-потолком — последняя: всего три (×1, ×2, ×4), итог —
//! `failed: parse_timeout`. Частичный по сроку итог (`truncated: timeout_ms`) — `done`, его
//! повторяют подъём срока ([`zam_store::sync_docs_timeout`]) и «Разобрать снова». Попытки
//! считаются по заданию (`job.attempts`), включая временные сбои (чтение файла, база): после двух
//! таких сбоев первая же попытка разбора получает срок-потолок и становится последней.
//!
//! **Запуск.** При первом открытии базы: задания извлечения, оставшиеся `running` после аварии, —
//! снова в очередь; документам `pending` без задания (дозаполнение миграции 0019, задания,
//! закрытые воркером до задачи 5) — задание; срок `docs.timeout_ms` вырос против записанного в
//! базе — `parse_timeout` и частичные по сроку разбираются заново (M8.10 §5.1).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use tokio::sync::{Notify, Semaphore, watch};
use tokio::task::JoinSet;
use zam_core::Id;
use zam_docs::{DocError, DocKind, Limits};
use zam_store::{
    BLOB_MISSING, BlobStore, CachedExtract, Db, DocLimitsKey, ExtractEnd, ExtractState, Job,
    JobOutcome, OcrJob, OcrPageResult, PDFIUM_UNAVAILABLE, StoreError, SystemStore, TOO_LARGE,
    UserDbs, cached_extract, cancel_ocr_job, claim_extract_jobs, claim_ocr_jobs, complete_job,
    defer_job, defer_ocr_job, ensure_extract_jobs, ensure_ocr_jobs, extract_target, fail_job,
    fail_ocr_job, finish_extract, has_failed_with, live_attachments_for_blob, mark_ocr_unavailable,
    merged_ocr_units, ocr_target, pending_ocr_pages, put_extract, put_extract_failure,
    replace_attachment_chunks, requeue_failed_with, requeue_running_extract, requeue_running_ocr,
    retry_ocr_publication, save_ocr_batch, sync_doc_limits, sync_docs_timeout,
};

use super::OcrRuntime;
use super::pool::{DocPool, ParseFailure};
use crate::config::DocsSection;

/// Опрос очереди без событий (повторы после backoff, задания от переноса и восстановления).
const IDLE_POLL: Duration = Duration::from_secs(2);
/// Пауза между попытками открыть базу, которая не открылась.
const BAD_USER_RETRY: Duration = Duration::from_secs(60);
/// Сколько ждать незаконченные разборы при остановке (затем задания остаются `running` и
/// возвращаются в очередь при следующем запуске).
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Через сколько снова выдать задание документа, блоб которого разбирается в другом слоте.
const BLOB_BUSY_RETRY: Duration = Duration::from_secs(1);

/// Блоб пользователя: `(пользователь, sha256)`.
type BlobKey = (Id, String);

/// Снимок конвейера для `/index/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocsStatus {
    /// Причина недоступности pdfium по последнему разбору PDF или проверке (`None` — pdfium
    /// загружен или ещё не требовался).
    pub pdfium_error: Option<String>,
    /// Слотов разбора (`docs.workers`).
    pub workers: usize,
    /// Документов в работе.
    pub running: usize,
    /// Разборов в рабочем процессе с запуска.
    pub extracted: u64,
    /// Извлечений из кэша `blob_extract` с запуска.
    pub cache_hits: u64,
    /// Документов, ушедших в `failed`, с запуска.
    pub failed: u64,
    /// Рабочих процессов запущено с запуска.
    pub spawned: u64,
}

pub(super) struct Inner {
    pub(super) pool: DocPool,
    pub(super) ocr: Option<OcrRuntime>,
    ocr_reason: Option<String>,
    pub(super) limits: Limits,
    /// Отпечаток `limits` ([`super::limits_fingerprint`]): ключ годности кэша извлечения.
    limits_fp: String,
    /// `docs.timeout_ms`: база срока попытки ([`attempt_timeout`]) и ключ `meta.docs_timeout_ms`.
    timeout_ms: u64,
    workers: usize,
    pub(super) system: SystemStore,
    pub(super) users: UserDbs,
    pub(super) blobs_dir: PathBuf,
    pub(super) notify: Notify,
    pub(super) note_max_bytes: u64,
    stop: watch::Sender<bool>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    extracted: AtomicU64,
    cache_hits: AtomicU64,
    failed: AtomicU64,
    running: AtomicUsize,
    /// pdfium загружается (проверка `ping` при запуске — один раз, только если есть документы,
    /// не извлечённые из-за его отсутствия).
    pdfium_ok: tokio::sync::OnceCell<bool>,
    /// Блобы, которые сейчас разбираются ([`try_lock_blob`]).
    blob_locks: Mutex<HashSet<BlobKey>>,
}

/// Конвейер индексации вложений сервера; дёшево клонируется через `Arc`.
pub struct DocIndexer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for DocIndexer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocIndexer")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl DocIndexer {
    /// Запускает конвейер на текущем runtime tokio: пул рабочих процессов по `[docs]` (процессы
    /// — по требованию) и задача цикла.
    pub fn start(
        cfg: &DocsSection,
        system: SystemStore,
        users: UserDbs,
        blobs_dir: PathBuf,
    ) -> Self {
        Self::start_with_ocr(cfg, system, users, blobs_dir, None)
    }

    pub fn start_with_ocr(
        cfg: &DocsSection,
        system: SystemStore,
        users: UserDbs,
        blobs_dir: PathBuf,
        ocr: Option<OcrRuntime>,
    ) -> Self {
        Self::start_with_ocr_reason(cfg, system, users, blobs_dir, ocr, None, 5_242_880)
    }

    pub fn start_with_ocr_reason(
        cfg: &DocsSection,
        system: SystemStore,
        users: UserDbs,
        blobs_dir: PathBuf,
        ocr: Option<OcrRuntime>,
        ocr_reason: Option<String>,
        note_max_bytes: u64,
    ) -> Self {
        let pool = match &cfg.worker_program {
            Some(p) => DocPool::with_program(cfg, p.clone()),
            None => DocPool::new(cfg),
        };
        let (stop, rx) = watch::channel(false);
        let inner = Arc::new(Inner {
            pool,
            ocr,
            ocr_reason,
            limits_fp: super::limits_fingerprint(&cfg.limits()),
            limits: cfg.limits(),
            timeout_ms: cfg.timeout_ms,
            workers: cfg.workers.max(1),
            system,
            users,
            blobs_dir,
            notify: Notify::new(),
            note_max_bytes,
            stop,
            task: Mutex::new(None),
            extracted: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            running: AtomicUsize::new(0),
            pdfium_ok: tokio::sync::OnceCell::new(),
            blob_locks: Mutex::default(),
        });
        let task = tokio::spawn(run(inner.clone(), rx));
        *lock(&inner.task) = Some(task);
        DocIndexer { inner }
    }

    /// Будит конвейер (вложение загружено, документ восстановлен или перенесён).
    pub fn notify(&self) {
        self.inner.notify.notify_one();
    }

    /// Разборов в рабочем процессе с запуска (без извлечений из кэша).
    pub fn extracted(&self) -> u64 {
        self.inner.extracted.load(Ordering::SeqCst)
    }

    /// Пул рабочих процессов (миниатюры, превью — следующие задачи M5).
    pub fn pool(&self) -> &DocPool {
        &self.inner.pool
    }

    pub fn ocr_available(&self) -> bool {
        self.inner.ocr.is_some()
    }

    pub fn ocr_fingerprint(&self) -> Option<&str> {
        self.inner.ocr.as_ref().map(|o| o.fingerprint.as_str())
    }

    pub fn ocr_model(&self) -> Option<&str> {
        self.inner.ocr.as_ref().map(|o| o.model.as_str())
    }

    pub fn ocr_reason(&self) -> Option<&str> {
        self.inner.ocr_reason.as_deref()
    }

    pub fn limits_fingerprint(&self) -> &str {
        &self.inner.limits_fp
    }

    pub async fn attach_recognize_original(
        &self,
        user: Id,
        db: &Db,
        job: &zam_store::recognize::RecognizeJob,
    ) -> Result<(), String> {
        super::recognize::attach_original(&self.inner, user, db, job).await
    }

    pub fn status(&self) -> DocsStatus {
        let i = &self.inner;
        DocsStatus {
            pdfium_error: i.pool.pdfium_error(),
            workers: i.workers,
            running: i.running.load(Ordering::SeqCst),
            extracted: i.extracted.load(Ordering::SeqCst),
            cache_hits: i.cache_hits.load(Ordering::SeqCst),
            failed: i.failed.load(Ordering::SeqCst),
            spawned: i.pool.spawned(),
        }
    }

    /// Останавливает цикл: новые задания не берутся, незаконченные разборы ждут не дольше
    /// `STOP_WAIT`. Повторный вызов — без действия.
    pub async fn shutdown(&self) {
        let _ = self.inner.stop.send(true);
        self.inner.notify.notify_one();
        let task = lock(&self.inner.task).take();
        if let Some(t) = task
            && let Err(e) = t.await
            && e.is_panic()
        {
            tracing::error!(error = %e, "конвейер документов завершился паникой");
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Цикл конвейера: базы по кругу, по заданию на пользователя за круг, пока есть свободный слот.
async fn run(inner: Arc<Inner>, mut stop: watch::Receiver<bool>) {
    tracing::info!(workers = inner.workers, "конвейер документов запущен");
    let ocr_task = inner
        .ocr
        .as_ref()
        .map(|_| tokio::spawn(run_ocr(inner.clone(), stop.clone())));
    let recognize_task = tokio::spawn(super::recognize::run(inner.clone(), stop.clone()));
    let slots = Arc::new(Semaphore::new(inner.workers));
    let mut tasks: JoinSet<()> = JoinSet::new();
    let mut opened: HashSet<Id> = HashSet::new();
    let mut bad: HashMap<Id, Instant> = HashMap::new();
    let mut rr = 0usize;
    loop {
        if *stop.borrow() {
            break;
        }
        while let Some(r) = tasks.try_join_next() {
            if let Err(e) = r
                && e.is_panic()
            {
                tracing::error!(error = %e, "задача извлечения вложения завершилась паникой");
            }
        }
        let users: Vec<Id> = match inner.system.list_bases().await {
            Ok(v) => v.into_iter().map(|u| u.id).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "конвейер документов: список пользователей");
                Vec::new()
            }
        };
        let mut claimed = false;
        for k in 0..users.len() {
            if slots.available_permits() == 0 || *stop.borrow() {
                break;
            }
            let user = users[(rr + k) % users.len()];
            if bad.get(&user).is_some_and(|t| Instant::now() < *t) {
                continue;
            }
            let db = match inner.users.get(user).await {
                Ok(db) => {
                    bad.remove(&user);
                    db
                }
                Err(e) => {
                    tracing::warn!(user = %user, error = %e, "конвейер документов: база не открылась");
                    bad.insert(user, Instant::now() + BAD_USER_RETRY);
                    continue;
                }
            };
            if opened.insert(user) {
                startup(&inner, user, &db).await;
            }
            let jobs = match claim_extract_jobs(&db, 1, zam_store::time::now()).await {
                Ok(j) => j,
                Err(e) => {
                    tracing::warn!(user = %user, error = %e, "выдача заданий извлечения");
                    continue;
                }
            };
            for job in jobs {
                // блоб уже разбирается в другом слоте — задание обратно в очередь, слот не занят
                let sha = match extract_target(&db, job.target_id).await {
                    Ok(Some(t)) => Some(t.blob_sha256),
                    _ => None,
                };
                let blob = match sha {
                    Some(sha) => match try_lock_blob(&inner, user, &sha) {
                        Some(g) => Some(g),
                        None => {
                            if let Err(e) =
                                defer_job(&db, job.id, job.claim_gen, BLOB_BUSY_RETRY).await
                            {
                                tracing::warn!(job = job.id, error = %e, "задание извлечения не отложено");
                            }
                            continue;
                        }
                    },
                    None => None,
                };
                let Ok(permit) = slots.clone().acquire_owned().await else {
                    break;
                };
                claimed = true;
                let (inner, db) = (inner.clone(), db.clone());
                tasks.spawn(async move {
                    inner.running.fetch_add(1, Ordering::SeqCst);
                    process(&inner, user, &db, job).await;
                    inner.running.fetch_sub(1, Ordering::SeqCst);
                    drop(blob);
                    drop(permit);
                });
            }
        }
        rr = rr.wrapping_add(1);
        // задание взято, слот ещё есть — следующий круг сразу
        if claimed && slots.available_permits() > 0 {
            continue;
        }
        let notify = inner.notify.notified();
        tokio::select! {
            _ = stop.changed() => break,
            () = notify => {}
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            () = tokio::time::sleep(IDLE_POLL) => {}
        }
    }
    // незаконченные разборы: недолго ждём, затем бросаем (задания `running` вернутся в
    // очередь при следующем запуске)
    let wait = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(STOP_WAIT, wait).await.is_err() {
        tracing::info!(
            "конвейер документов: незаконченные разборы прерваны, продолжатся при запуске"
        );
        tasks.abort_all();
    }
    if let Some(task) = ocr_task {
        let _ = task.await;
    }
    let _ = recognize_task.await;
    tracing::info!("конвейер документов остановлен");
}

/// Первое открытие базы после запуска: задания после аварии, `pending` без задания, документы,
/// не извлечённые без pdfium (если pdfium теперь загружается).
async fn startup(inner: &Inner, user: Id, db: &Db) {
    let key = DocLimitsKey {
        fingerprint: inner.limits_fp.clone(),
        max_bytes: inner.limits.max_bytes,
    };
    match sync_doc_limits(db, key).await {
        Ok(n) if n > 0 => {
            tracing::info!(user = %user, docs = n, "лимиты разбора изменились: документы извлекаются заново")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(user = %user, error = %e, "лимиты разбора базы"),
    }
    match sync_docs_timeout(db, inner.timeout_ms).await {
        Ok(n) if n > 0 => tracing::info!(
            user = %user,
            docs = n,
            "срок разбора документов вырос: {n} документов разбираются заново"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(user = %user, error = %e, "срок разбора базы"),
    }
    match requeue_running_extract(db).await {
        Ok(n) if n > 0 => {
            tracing::info!(user = %user, jobs = n, "задания извлечения после остановки снова в очереди")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(user = %user, error = %e, "сброс заданий извлечения"),
    }
    match ensure_extract_jobs(db).await {
        Ok(n) if n > 0 => {
            tracing::info!(user = %user, docs = n, "документы вложений без задания: задания поставлены")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(user = %user, error = %e, "задания документов без задания"),
    }
    if inner.ocr.is_some() {
        if let Err(e) = requeue_running_ocr(db).await {
            tracing::warn!(user = %user, error = %e, "сброс заданий OCR");
        }
        if let Err(e) = ensure_ocr_jobs(db).await {
            tracing::warn!(user = %user, error = %e, "восстановление заданий OCR");
        }
    }
    if !has_failed_with(db, PDFIUM_UNAVAILABLE)
        .await
        .unwrap_or(false)
    {
        return;
    }
    let ok = *inner
        .pdfium_ok
        .get_or_init(|| async { matches!(inner.pool.ping().await, Ok(None)) })
        .await;
    if ok {
        match requeue_failed_with(db, PDFIUM_UNAVAILABLE).await {
            Ok(n) => tracing::info!(
                user = %user,
                docs = n,
                "pdfium загружается: PDF, не извлечённые без него, извлекаются снова"
            ),
            Err(e) => tracing::warn!(user = %user, error = %e, "повтор PDF без pdfium"),
        }
    }
}

async fn run_ocr(inner: Arc<Inner>, mut stop: watch::Receiver<bool>) {
    let workers = inner.ocr.as_ref().expect("пул OCR").workers.max(1);
    tracing::info!(workers, "конвейер OCR запущен");
    let slots = Arc::new(Semaphore::new(workers));
    let mut tasks: JoinSet<()> = JoinSet::new();
    let mut rr = 0usize;
    loop {
        if *stop.borrow() {
            break;
        }
        while let Some(result) = tasks.try_join_next() {
            if let Err(e) = result
                && e.is_panic()
            {
                tracing::error!(error = %e, "задание OCR завершилось паникой");
            }
        }
        let users: Vec<Id> = match inner.system.list_bases().await {
            Ok(v) => v.into_iter().map(|u| u.id).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "конвейер OCR: список пользователей");
                Vec::new()
            }
        };
        let mut claimed = false;
        for k in 0..users.len() {
            if slots.available_permits() == 0 || *stop.borrow() {
                break;
            }
            let user = users[(rr + k) % users.len()];
            let db = match inner.users.get(user).await {
                Ok(db) => db,
                Err(e) => {
                    tracing::warn!(user = %user, error = %e, "конвейер OCR: база не открылась");
                    continue;
                }
            };
            let jobs = match claim_ocr_jobs(&db, 1, zam_store::time::now()).await {
                Ok(jobs) => jobs,
                Err(e) => {
                    tracing::warn!(user = %user, error = %e, "выдача заданий OCR");
                    continue;
                }
            };
            for job in jobs {
                let target = ocr_target(&db, job.target_id).await.ok().flatten();
                let blob = match target.as_ref() {
                    Some(target) if target.live => {
                        match try_lock_blob(&inner, user, &target.blob_sha256) {
                            Some(guard) => Some(guard),
                            None => {
                                let _ = defer_ocr_job(&db, &job, BLOB_BUSY_RETRY).await;
                                continue;
                            }
                        }
                    }
                    _ => None,
                };
                let Ok(permit) = slots.clone().acquire_owned().await else {
                    break;
                };
                claimed = true;
                let (inner, db) = (inner.clone(), db.clone());
                tasks.spawn(async move {
                    process_ocr(&inner, user, &db, job, target).await;
                    drop(blob);
                    drop(permit);
                });
            }
        }
        rr = rr.wrapping_add(1);
        if claimed && slots.available_permits() > 0 {
            continue;
        }
        let notify = inner.notify.notified();
        tokio::select! {
            _ = stop.changed() => break,
            () = notify => {}
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            () = tokio::time::sleep(IDLE_POLL) => {}
        }
    }
    let wait = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(STOP_WAIT, wait).await.is_err() {
        tasks.abort_all();
    }
    tracing::info!("конвейер OCR остановлен");
}

async fn process_ocr(
    inner: &Inner,
    user: Id,
    db: &Db,
    job: OcrJob,
    target: Option<zam_store::OcrTarget>,
) {
    let Some(target) = target.filter(|t| t.live) else {
        if let Err(e) = cancel_ocr_job(db, &job).await {
            tracing::warn!(job = job.id, error = %e, "отмена задания OCR");
        }
        return;
    };
    let runtime = inner.ocr.as_ref().expect("пул OCR");
    let pending = match pending_ocr_pages(
        db,
        &target.blob_sha256,
        &runtime.fingerprint,
        &target.scan_pages,
    )
    .await
    {
        Ok(pages) => pages,
        Err(e) => {
            let _ = fail_ocr_job(db, &job, &e.to_string()).await;
            return;
        }
    };
    let path = BlobStore::new(&inner.blobs_dir, user).path_of(&target.blob_sha256);
    let size = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata.len(),
        Err(e) => {
            let _ = fail_ocr_job(db, &job, &format!("файл OCR: {e}")).await;
            return;
        }
    };
    let batch = if pending.is_empty() {
        super::protocol::WireOcrBatch {
            pages: Vec::new(),
            rest: false,
        }
    } else {
        match runtime
            .pool
            .recognize(target.kind, path, target.blob_sha256.clone(), size, pending)
            .await
        {
            Ok(batch) => batch,
            Err(e) => {
                let _ = fail_ocr_job(db, &job, &format!("ocr: {}", e.reason())).await;
                return;
            }
        }
    };
    let page_count = batch.pages.len();
    let rest = batch.rest;
    let pages: Vec<OcrPageResult> = batch
        .pages
        .into_iter()
        .map(|page| OcrPageResult {
            no: page.no,
            state: page.state,
            text: page.text,
            reason: page.reason,
            confidence: page.confidence,
            angle: page.angle,
            ms: page.ms,
            truncated: page.truncated,
        })
        .collect();
    match save_ocr_batch(
        db,
        &job,
        &runtime.fingerprint,
        &pages,
        &target.scan_pages,
        rest,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            let _ = fail_ocr_job(db, &job, &e.to_string()).await;
            return;
        }
    }
    if rest && page_count < runtime.publish_pages {
        return;
    }
    if let Err(e) = publish_ocr(inner, db, &target).await {
        tracing::warn!(user = %user, attachment = %target.attachment, error = %e, "публикация OCR");
        let _ = retry_ocr_publication(db, target.attachment).await;
    }
}

async fn publish_ocr(
    inner: &Inner,
    db: &Db,
    target: &zam_store::OcrTarget,
) -> Result<(), StoreError> {
    let runtime = inner.ocr.as_ref().expect("пул OCR");
    let units = merged_ocr_units(
        db,
        &target.blob_sha256,
        target.kind,
        &inner.limits_fp,
        &runtime.fingerprint,
    )
    .await?;
    for attachment in live_attachments_for_blob(db, &target.blob_sha256).await? {
        replace_attachment_chunks(db, attachment, &units).await?;
    }
    Ok(())
}

/// Чем закончилось извлечение документа.
enum Step {
    /// Извлечению конец без записи (документ скрыт, откреплён, уже не `pending`): задание
    /// закрывается.
    Skip,
    /// Итог для базы: чанки, `unsupported` или `failed` — одной транзакцией с заданием.
    End(ExtractEnd),
    /// Временная ошибка (база, чтение файла) или срок разбора истёк не на последней попытке
    /// ([`attempt_timeout`]): повтор с backoff.
    Retry(String),
}

impl From<StoreError> for Step {
    fn from(e: StoreError) -> Self {
        Step::Retry(e.to_string())
    }
}

/// Задание извлечения: шаг и его итог в базе (состояние документа и задание — одной
/// транзакцией, [`zam_store::finish_extract`]).
async fn process(inner: &Inner, user: Id, db: &Db, job: Job) {
    let att = job.target_id;
    let outcome = match extract_doc(inner, user, db, att, job.attempts).await {
        Step::Skip => complete_job(db, job.id, job.claim_gen).await,
        Step::End(end) => {
            if let ExtractEnd::Failed(reason) = &end {
                inner.failed.fetch_add(1, Ordering::SeqCst);
                tracing::warn!(user = %user, attachment = %att, reason = %reason, "вложение не извлечено");
            }
            match finish_extract(db, job.id, job.claim_gen, att, end).await {
                Ok(o) => Ok(o),
                Err(e) => {
                    fail_job(
                        db,
                        job.id,
                        job.claim_gen,
                        &e.to_string(),
                        zam_store::time::now(),
                    )
                    .await
                }
            }
        }
        Step::Retry(e) => {
            tracing::debug!(user = %user, attachment = %att, error = %e, "извлечение: повтор");
            fail_job(db, job.id, job.claim_gen, &e, zam_store::time::now()).await
        }
    };
    if inner.ocr.is_none() {
        let reason = if inner.ocr_reason.as_deref() == Some("ocr_disabled") {
            "ocr_disabled"
        } else {
            "ocr_unavailable"
        };
        if let Err(e) = mark_ocr_unavailable(db, att, reason).await {
            tracing::warn!(user = %user, attachment = %att, error = %e, "состояние недоступного OCR");
        }
    }
    match outcome {
        Ok(JobOutcome::Failed) => {
            tracing::debug!(attachment = %att, "задание извлечения failed")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(job = job.id, error = %e, "итог задания извлечения"),
    }
}

/// Вид по содержимому и размер файла блоба (в пуле блокирующих задач: чтение файла).
async fn sniff(
    path: PathBuf,
    filename: String,
    limits: Limits,
) -> std::io::Result<(Option<DocKind>, u64)> {
    tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(&path)?;
        let size = f.metadata()?.len();
        let kind = zam_docs::sniff_file(std::io::BufReader::new(f), &filename, &limits)?;
        Ok((kind, size))
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Захват блоба `sha` пользователя `user` на время разбора без ожидания: `None` — блоб уже
/// разбирается. Второй документ того же файла не ждёт в слоте, а возвращается в очередь
/// ([`BLOB_BUSY_RETRY`]) и потом берёт результат из кэша — слот достаётся другому файлу.
fn try_lock_blob(inner: &Arc<Inner>, user: Id, sha: &str) -> Option<BlobGuard> {
    let key = (user, sha.to_string());
    lock(&inner.blob_locks)
        .insert(key.clone())
        .then(|| BlobGuard {
            inner: inner.clone(),
            key,
        })
}

/// Захват блоба (`try_lock_blob`); освобождается при удалении.
pub struct BlobGuard {
    inner: Arc<Inner>,
    key: BlobKey,
}

impl Drop for BlobGuard {
    fn drop(&mut self) {
        lock(&self.inner.blob_locks).remove(&self.key);
    }
}

#[cfg(feature = "test-hooks")]
impl DocIndexer {
    /// Захватить блоб, как его захватывает разбор (тест: документ этого файла не должен
    /// занимать слот, пока блоб занят). `None` — уже захвачен.
    #[doc(hidden)]
    pub fn hold_blob(&self, user: Id, sha: &str) -> Option<BlobGuard> {
        try_lock_blob(&self.inner, user, sha)
    }
}

/// Попыток разбора со сроком, кончившихся сроком (×1, ×2, ×4): потолок срока — множитель
/// `2^(TIMEOUT_ATTEMPTS − 1)`. **[решение исполнителя M8.10]** Четвёртая попытка с тем же
/// сроком-потолком ничего не добавила бы, а слот разбора занят часами.
const TIMEOUT_ATTEMPTS: i64 = 3;

/// Срок попытки разбора с `attempts` прошлыми неудачами задания (M8.10 §5.2):
/// `min(base × 2^attempts, 4 × base)`.
pub(crate) fn attempt_timeout(base: Duration, attempts: i64) -> Duration {
    let cap = 1u32 << (TIMEOUT_ATTEMPTS - 1);
    let a = u32::try_from(attempts.clamp(0, TIMEOUT_ATTEMPTS - 1)).unwrap_or(0);
    base.saturating_mul((1u32 << a).min(cap))
}

/// Срок истёк без частичного итога: процесс убит пулом или разборщик вернул `Timeout`.
fn is_timeout(f: &ParseFailure) -> bool {
    matches!(
        f,
        ParseFailure::Timeout | ParseFailure::Doc(DocError::Timeout)
    )
}

/// Извлечение документа `att` пользователя `user`; `attempts` — прошлых неудач задания (срок
/// попытки — [`attempt_timeout`]).
async fn extract_doc(inner: &Inner, user: Id, db: &Db, att: Id, attempts: i64) -> Step {
    let t = match extract_target(db, att).await {
        Ok(Some(t)) => t,
        Ok(None) => return Step::Skip,
        Err(e) => return e.into(),
    };
    // скрыт, откреплён или уже обработан: восстановление поставит задание заново
    if !t.live || t.state != ExtractState::Pending {
        return Step::Skip;
    }
    let path = BlobStore::new(&inner.blobs_dir, user).path_of(&t.blob_sha256);
    let (kind, size) = match sniff(path.clone(), t.filename.clone(), inner.limits.clone()).await {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Step::End(ExtractEnd::Failed(BLOB_MISSING.into()));
        }
        Err(e) => return Step::Retry(format!("файл вложения: {e}")),
    };
    // вид и размер — по файлу и `[docs]` (не кэшируются: дёшевы и зависят от конфигурации)
    let Some(kind) = kind else {
        return Step::End(ExtractEnd::Unsupported);
    };
    if size > inner.limits.max_bytes {
        return Step::End(ExtractEnd::Failed(TOO_LARGE.into()));
    }
    // кэш — того же вида (CSV и текст различает имя файла) и годный при текущих лимитах
    match cached_extract(db, &t.blob_sha256, kind, &inner.limits_fp).await {
        Ok(Some(c)) => {
            inner.cache_hits.fetch_add(1, Ordering::SeqCst);
            return Step::End(match c {
                CachedExtract::Extracted(x) => ExtractEnd::Units(x.units),
                CachedExtract::Failed(reason) => ExtractEnd::Failed(reason),
                CachedExtract::Unsupported => ExtractEnd::Unsupported,
            });
        }
        Ok(None) => {}
        Err(e) => return e.into(),
    }
    let bytes = match read(&path).await {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Step::End(ExtractEnd::Failed(BLOB_MISSING.into()));
        }
        Err(e) => return Step::Retry(format!("файл вложения: {e}")),
    };
    inner.extracted.fetch_add(1, Ordering::SeqCst);
    let started = Instant::now();
    let timeout = attempt_timeout(Duration::from_millis(inner.timeout_ms), attempts);
    let x = match inner.pool.extract(kind, bytes, timeout).await {
        Ok(x) => x,
        // срок истёк не на последней попытке — повтор с удвоенным сроком (M8.10 §5.2)
        Err(f) if is_timeout(&f) && attempts < TIMEOUT_ATTEMPTS - 1 => {
            tracing::info!(
                user = %user,
                attachment = %att,
                timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                attempt = attempts + 1,
                "разбор не уложился в срок: повтор с удвоенным сроком"
            );
            return Step::Retry(format!(
                "parse_timeout: попытка {} со сроком {} мс",
                attempts + 1,
                timeout.as_millis()
            ));
        }
        Err(f) => {
            let (end, cache) = failure(inner, kind, f);
            if cache {
                let reason = match &end {
                    ExtractEnd::Failed(r) => Some(r.as_str()),
                    _ => None,
                };
                if let Err(e) =
                    put_extract_failure(db, &t.blob_sha256, kind, reason, &inner.limits_fp).await
                {
                    tracing::warn!(error = %e, "неудача разбора не записана в кэш");
                }
            }
            return Step::End(end);
        }
    };
    tracing::debug!(
        user = %user,
        attachment = %att,
        kind = kind.as_str(),
        units = x.units.len(),
        warnings = x.warnings.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "вложение разобрано"
    );
    // частичный по сроку результат не кэшируется (store: `put_extract`): reindex извлечёт заново
    if let Err(e) = put_extract(db, &t.blob_sha256, &x, &inner.limits_fp).await {
        return e.into();
    }
    Step::End(ExtractEnd::Units(x.units))
}

/// Чтение файла блоба (не больше `max_bytes`: размер проверен до чтения).
async fn read(path: &Path) -> std::io::Result<Bytes> {
    tokio::fs::read(path).await.map(Bytes::from)
}

/// Итог неудачного разбора для базы и признак «кэшировать» (неудача — свойство файла этой
/// версии извлечения). В `extract_error` — код и область ([`DocError::area`]), без
/// подробностей разборщика (имён тегов, сущностей) и без путей сервера: причина
/// недоступности pdfium (путь библиотеки) — только в журнал и администратору в `/index/status`.
fn failure(inner: &Inner, kind: DocKind, f: ParseFailure) -> (ExtractEnd, bool) {
    match f {
        // PDF без pdfium: вид поддерживается, библиотеки нет (не кэшируется: не свойство файла)
        ParseFailure::Doc(DocError::Unsupported) if kind == DocKind::Pdf => {
            tracing::warn!(
                pdfium = inner
                    .pool
                    .pdfium_error()
                    .as_deref()
                    .unwrap_or("pdfium не загружен"),
                "PDF не разобран: pdfium недоступен"
            );
            (ExtractEnd::Failed(PDFIUM_UNAVAILABLE.into()), false)
        }
        other => classify(other),
    }
}

/// Итог неудачного разбора (кроме PDF без pdfium) и признак «кэшировать». Кэшируются только
/// свойства файла: `Malformed` (`parse_error: <область>`) и вид, который разборщик не
/// поддерживает. `Internal` — паника разборщика или ошибка кадра в рабочем процессе — сбой
/// процесса (`parse_crash`), как и падение, срок и нехватка памяти: не кэшируются.
fn classify(f: ParseFailure) -> (ExtractEnd, bool) {
    match f {
        ParseFailure::Doc(DocError::Unsupported) => (ExtractEnd::Unsupported, true),
        ParseFailure::Doc(e @ DocError::Malformed(_)) => (
            ExtractEnd::Failed(format!("{}: {}", PARSE_ERROR, e.area())),
            true,
        ),
        ParseFailure::Doc(DocError::TooLarge) => (ExtractEnd::Failed(TOO_LARGE.into()), false),
        // срок истёк без частичного результата на последней попытке ([`attempt_timeout`]) —
        // сбой, а не свойство файла; прежние попытки повторяет [`extract_doc`]
        ParseFailure::Doc(DocError::Timeout) => (ExtractEnd::Failed("parse_timeout".into()), false),
        ParseFailure::Doc(DocError::Internal(_)) => (
            ExtractEnd::Failed(ParseFailure::Crash.reason().into()),
            false,
        ),
        other => (ExtractEnd::Failed(other.reason().into()), false),
    }
}

/// Код ошибки документа (`DocError::Malformed`).
const PARSE_ERROR: &str = "parse_error";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_error_reason_has_area_only() {
        let e =
            DocError::Malformed("xml (word/document.xml): неизвестная сущность &секрет;".into());
        assert_eq!(e.area(), "xml (word/document.xml)");
        assert_eq!(
            format!("{PARSE_ERROR}: {}", e.area()),
            "parse_error: xml (word/document.xml)"
        );
        assert_eq!(DocError::Internal("тег <w:p>".into()).area(), "internal");
        // кэшируются только свойства файла; паника разборщика (`Internal`) — сбой процесса
        let end = |f| classify(f);
        assert_eq!(
            end(ParseFailure::Doc(e.clone())),
            (
                ExtractEnd::Failed("parse_error: xml (word/document.xml)".into()),
                true
            )
        );
        assert_eq!(
            end(ParseFailure::Doc(DocError::Unsupported)),
            (ExtractEnd::Unsupported, true)
        );
        assert_eq!(
            end(ParseFailure::Doc(DocError::Internal("паника".into()))),
            (ExtractEnd::Failed("parse_crash".into()), false)
        );
        for (f, code) in [
            (ParseFailure::Crash, "parse_crash"),
            (ParseFailure::Timeout, "parse_timeout"),
            (ParseFailure::Oom, "parse_oom"),
            (ParseFailure::Doc(DocError::Timeout), "parse_timeout"),
        ] {
            assert_eq!(end(f), (ExtractEnd::Failed(code.into()), false));
        }
        assert_eq!(
            zam_store::error_code("parse_error: xml (word/document.xml)"),
            "parse_error"
        );
        assert_eq!(zam_store::error_code("parse_crash"), "parse_crash");
    }

    /// M8.10 §5.2: срок попытки — ×1, ×2, ×4 и дальше потолок ×4; отрицательные попытки — как 0;
    /// повтор по сроку — только до последней (третьей) попытки.
    #[test]
    fn attempt_timeout_doubles_to_cap() {
        let base = Duration::from_millis(60_000);
        let got: Vec<u64> = [-1, 0, 1, 2, 3, 4, 40]
            .into_iter()
            .map(|a| u64::try_from(attempt_timeout(base, a).as_millis()).unwrap())
            .collect();
        assert_eq!(
            got,
            [60_000, 60_000, 120_000, 240_000, 240_000, 240_000, 240_000]
        );
        assert_eq!(TIMEOUT_ATTEMPTS, 3);
        assert!(is_timeout(&ParseFailure::Timeout));
        assert!(is_timeout(&ParseFailure::Doc(DocError::Timeout)));
        assert!(!is_timeout(&ParseFailure::Crash));
        assert!(!is_timeout(&ParseFailure::Oom));
    }
}
