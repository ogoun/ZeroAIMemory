//! Состояние векторного индекса и пересборка (§8.1, §17, §18 ТЗ).
//!
//! - `GET /index/status` — любой аутентифицированный. Токен видит только своего
//!   пользователя (очередь, неудавшиеся задания, точки); администратор — пользователя из
//!   `X-Zam-User` или, без заголовка, сумму по всем. Модель, устройство и Qdrant (состояние,
//!   версия, RSS процесса — метрика `zam_qdrant_rss_bytes`, перезапуски, неподтверждённые
//!   в WAL записи `wal_pending_ops`) и RSS самого
//!   `zam-server` (`server.rss_bytes`, цели §17) общие для сервера; время воркера
//!   (`worker`: заданий, инференс, запись в Qdrant — сумма по всем пользователям) — только
//!   администратору, токену — `null`. `dbs` — по каждой видимой базе (администратору — все
//!   или из `X-Zam-User`, токену — своя) `{user_id, rechunk}`: `rechunk` — ход фоновой
//!   перенарезки после смены настроек нарезки `{reason, changed, total, done}` или `null`
//!   (§8.2). `?only=rechunk` — лёгкий ответ для баннера WebUI: только `{dbs}` (без Qdrant,
//!   очереди и неудавшихся заданий; базы не открываются, задача 13 fix round 1, M-1).
//!   **Rules** (M6 §8, задача 8b): `rules: {solution, count, l1_tokens, warning}` — Rules
//!   пользователя запроса (личное пространство Rules — то же, что идёт в дайджест при любом
//!   решении; `solution` — GUID из `X-Zam-Solution` или `null`), `count` — заметок, `l1_tokens` —
//!   их L1 в сумме так, как их выдаёт дайджест (текст правила до 200 токенов), `warning:
//!   "rules_heavy"` — при больше [`RULES_HEAVY_COUNT`] правил или L1 больше
//!   [`RULES_HEAVY_L1_TOKENS`] токенов; администратору без `X-Zam-User` — `null`. То же поле
//!   (без `solution`) — у каждой базы `dbs[]`. `?only=rules` — лёгкий ответ `{rules}` (плашка у
//!   Rules в дереве WebUI). Сбой чтения Rules ответ не валит: `rules` — `null` (WARN).
//!   **Правила проекта** (M9.1, правила проекта §7.3, признак `project_rules`): решение —
//!   `?solution=<GUID>` (сильнее заголовка; не GUID — 400) или `X-Zam-Solution`, оно же в
//!   `rules.solution`; `rules.project` — `{solution, count, l1_tokens, warn_count, warn_tokens,
//!   warning}` каталога `rules/` решения по правам запроса (участнику — база владельца), пороги —
//!   пользователя запроса, отдельно от Rules. `null` — решения нет, нет доступа, решение вне
//!   области токена, сбой чтения (WARN), администратор без `X-Zam-User`; каталога нет — нули.
//!   У `dbs[]` поля нет.
//!   **Копии** (M6 §12б.4): `backup: {last_at, schedule, warning}` — любому аутентифицированному,
//!   без путей; `?only=backup` — лёгкий ответ `{backup}` (плашка `no_recent_backup` над
//!   страницами администратора WebUI, M7 §5.6 п. 3): без Qdrant, очередей и баз пользователей.
//! - `POST /admin/reindex {user?, space?, full?}` — только администратор, аудит
//!   `index.reindex`, ответ 202 с `job_count` (заметок области). Без `full` — точки
//!   области удаляются и пишутся заново из кэша `embeddings` без инференса (промахи кэша —
//!   задания); с `full` — перечанковка и задания для всех заметок области. Выполняет
//!   воркер индексации, итог — в `reindex.last` статуса и аудите `index.reindex_done`.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::space::project_rule_rel;
use zam_core::{Id, SolutionGuid};
use zam_index::supervisor::QdrantState;
use zam_index::{ReindexOutcome, ReindexRequest, VectorFilter, VectorScope};
use zam_ml::Device;
use zam_store::time::fmt_ts;
use zam_store::{
    Db, FailedJob, JobStats, NodeKind, RechunkProgress, SpaceKind, failed_jobs, indexable_count,
    job_stats, list_children, list_spaces, node_content, project_rule_notes,
};

use crate::app::AppState;
use crate::auth::{AdminOnly, Client, Principal, USER_HEADER, target_user};
use crate::error::ApiError;

use super::json_body;
use super::scope::{Mode, SpaceRef, find_space, space_scope};
use super::user_settings::cached_user_flags;

/// Неудавшихся заданий в ответе статуса.
const FAILED_ITEMS: usize = 20;
/// Предел ожидания подсчёта точек в Qdrant для статуса.
const POINTS_TIMEOUT: Duration = Duration::from_secs(2);

/// Пользователи, которых видит запрос статуса: токен — свой; администратор —
/// из `X-Zam-User`, иначе все (`all = true`).
async fn status_users(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<(Vec<Id>, bool), ApiError> {
    match p {
        Principal::Admin { .. } if headers.get(USER_HEADER).is_none() => {
            let all = st.system.list_users().await?;
            Ok((all.into_iter().map(|u| u.id).collect(), true))
        }
        _ => Ok((vec![target_user(st, p, headers).await?.id], false)),
    }
}

fn qdrant_state(s: &Option<QdrantState>) -> (&'static str, Option<String>) {
    match s {
        None => ("off", None),
        Some(QdrantState::Starting) => ("starting", None),
        Some(QdrantState::Ready { version, .. }) => ("ready", Some(version.clone())),
        Some(QdrantState::Restarting { .. }) => ("restarting", None),
        Some(QdrantState::Broken { .. }) => ("broken", None),
        Some(QdrantState::External) => ("external", None),
    }
}

/// Неудавшееся задание: цель — `node_id` у узла, `entry_id` у записи журнала,
/// `attachment_id` у документа вложения; у документа вложения ещё `node_id` — заметка-владелец,
/// чей путь в `path` (M8.10, рецензия T10: ссылка строки вложения; поле только добавлено).
fn failed_json(user: Id, f: &FailedJob) -> Value {
    let id_key = match f.target_kind {
        zam_core::TargetKind::Node => "node_id",
        zam_core::TargetKind::Entry => "entry_id",
        zam_core::TargetKind::Attachment => "attachment_id",
    };
    let mut v = json!({
        "id": f.id,
        "user_id": user,
        "space_id": f.space_id,
        "path": f.path,
        "deleted_at": f.deleted_at.map(fmt_ts),
        "op": f.op.as_str(),
        "error": f.error,
        "attempts": f.attempts,
        "updated_at": fmt_ts(f.updated_at),
    });
    v[id_key] = json!(f.node_id);
    // у документа вложения — код причины (`parse_crash`, `parse_timeout`, `parse_oom`,
    // `parse_error`, `pdfium_unavailable`, `too_large`, `blob_missing`, `index_failed`)
    if f.target_kind == zam_core::TargetKind::Attachment {
        v["reason"] = json!(f.reason);
        if let Some(owner) = f.owner_node {
            v["node_id"] = json!(owner);
        }
    }
    v
}

fn reindex_json(o: &ReindexOutcome) -> Value {
    let req = &o.request;
    let mut v = json!({
        "user": req.user,
        "space": req.space,
        "full": req.full,
        "finished_at": fmt_ts(o.finished_at),
    });
    match &o.result {
        Ok(r) => {
            v["result"] = json!({
                "users": r.users,
                "nodes": r.nodes,
                "entries": r.entries,
                "attachments": r.attachments,
                "points": r.points,
                "folders": r.folders,
                "misses": r.misses,
                "folder_misses": r.folder_misses,
                "jobs": r.jobs,
                "gc_deleted": r.gc_deleted,
                "recreated": r.recreated,
                "failed_users": r.failed_users.iter()
                    .map(|(u, e)| json!({"user_id": u, "error": e}))
                    .collect::<Vec<_>>(),
                "elapsed_ms": r.elapsed_ms,
            });
        }
        Err(e) => v["error"] = json!(e),
    }
    v
}

/// Rules больше этого числа — предупреждение `rules_heavy` (M6 §8); умолчание настройки
/// пользователя `rules.warn_count` (аудит 0.0.21-m8).
pub const RULES_HEAVY_COUNT: usize = 10;
/// L1 Rules в сумме больше этого числа токенов — предупреждение `rules_heavy` (M6 §8);
/// умолчание настройки пользователя `rules.warn_tokens`.
pub const RULES_HEAVY_L1_TOKENS: usize = 1500;

/// L1 правил пространства Rules и правил проекта пространства решения (каталог `rules/`, M9.1,
/// правила проекта §7.3) по снимку `(заметка, ревизия)`: полный `/index/status` WebUI
/// запрашивает раз в 5 с, а L1 зависит только от текста ревизии — пока набор `(id, rev)` заметок
/// пространства тот же, сумма берётся из кэша (точность прежняя: любая правка, перенос в Rules
/// или `rules/`, удаление или восстановление меняют набор; путь — в снимке: заголовок,
/// повторяющий путь, L1 не входит, задача 8c). Ключ — id пространства (ULID, уникален между
/// базами): Rules пользователя и пространство решения не пересекаются; в снимке — и
/// `tokenizer_id` счётчика выдачи (повторное ревью 8b): после смены счётчика (оценка →
/// токенизатор модели) сумма пересчитывается.
type RulesSnapshot = (String, Vec<(Id, i64, String)>);
static RULES_L1_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<Id, (RulesSnapshot, usize)>>,
> = std::sync::LazyLock::new(Default::default);

/// Число правил `notes` пространства `space` и сумма их L1 так, как их выдаёт дайджест (текст
/// правила до `RULE_L1_TOKENS`, [`super::recall::rule_l1`] от текста и пути правила `rel(путь)`).
/// Сумма — из [`RULES_L1_CACHE`] (ключ — id пространства), пока снимок ревизий тот же; узел,
/// удалённый между чтениями, не считается (и снимок не кэшируется). Общее для Rules и правил
/// проекта (M9.1, правила проекта §7.3).
async fn rules_l1(
    db: &Db,
    space: Id,
    notes: Vec<zam_store::Node>,
    rel: fn(&str) -> &str,
) -> Result<(usize, usize), zam_store::StoreError> {
    let snapshot: RulesSnapshot = (
        zam_store::budget_tokenizer_id(),
        notes
            .iter()
            .map(|n| (n.id, n.current_rev, n.path.clone()))
            .collect(),
    );
    let mut count = notes.len();
    let cached = RULES_L1_CACHE.lock().ok().and_then(|c| {
        c.get(&space)
            .filter(|(s, _)| *s == snapshot)
            .map(|(_, t)| *t)
    });
    if let Some(t) = cached {
        return Ok((count, t));
    }
    let mut sum = 0usize;
    let mut seen: Vec<(Id, i64, String)> = Vec::with_capacity(notes.len());
    for n in &notes {
        let (rev, text) = match node_content(db, n.id, None).await {
            Ok(v) => v,
            // узел удалён между чтениями — без него (и снимок не кэшируется)
            Err(zam_store::StoreError::NotFound) => {
                count -= 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        seen.push((n.id, rev, n.path.clone()));
        sum += zam_store::count_tokens(&super::recall::rule_l1(&text, rel(&n.path)).0);
    }
    // кэш — только если прочитано ровно то, что в снимке (без гонки с записью)
    if seen == snapshot.1
        && let Ok(mut c) = RULES_L1_CACHE.lock()
    {
        c.insert(space, (snapshot, sum));
    }
    Ok((count, sum))
}

/// Путь правила Rules — путь узла.
fn rules_rel(path: &str) -> &str {
    path
}

/// Путь правила проекта — без `rules/` ([`project_rule_rel`]).
fn project_rel(path: &str) -> &str {
    project_rule_rel(path).unwrap_or(path)
}

/// Объект статуса правил: `solution`, число, сумма L1, пороги и `rules_heavy` при числе правил
/// больше `warn.0` или L1 в сумме больше `warn.1`.
fn heavy_json(
    solution: Option<&str>,
    count: usize,
    l1_tokens: usize,
    warn: (usize, usize),
) -> Value {
    let heavy = count > warn.0 || l1_tokens > warn.1;
    json!({
        "solution": solution,
        "count": count,
        "l1_tokens": l1_tokens,
        "warn_count": warn.0,
        "warn_tokens": warn.1,
        "warning": heavy.then_some("rules_heavy"),
    })
}

/// Rules базы `db` (M6 §8): число заметок пространства Rules и сумма их L1 так, как их выдаёт
/// дайджест ([`rules_l1`]), и предупреждение `rules_heavy` при числе правил больше `warn.0` или
/// L1 в сумме больше `warn.1` (пороги пользователя `rules.warn_count` и `rules.warn_tokens`,
/// умолчания — [`RULES_HEAVY_COUNT`] и [`RULES_HEAVY_L1_TOKENS`]); пороги — в ответе
/// (`warn_count`, `warn_tokens`). Нет пространства Rules — нули.
async fn rules_of(
    db: &Db,
    solution: Option<&str>,
    warn: (usize, usize),
) -> Result<Value, zam_store::StoreError> {
    let (count, l1_tokens) = match list_spaces(db)
        .await?
        .into_iter()
        .find(|s| s.kind == SpaceKind::Rules)
    {
        Some(space) => {
            let notes: Vec<zam_store::Node> = list_children(db, space.id, None, 16)
                .await?
                .into_iter()
                .filter(|n| n.kind == NodeKind::Note)
                .collect();
            rules_l1(db, space.id, notes, rules_rel).await?
        }
        None => (0, 0),
    };
    Ok(heavy_json(solution, count, l1_tokens, warn))
}

/// Правила проекта пространства решения `space` базы `db` (M9.1, правила проекта §7.3): заметки
/// [`zam_store::project_rule_notes`], L1 — `rule_l1(текст, путь без rules/)`, пороги и
/// `rules_heavy` — те же, что у Rules пользователя запроса, но отдельно; `solution` — `guid`.
/// Каталога `rules/` нет — нули.
async fn project_rules_of(
    db: &Db,
    space: Id,
    guid: &str,
    warn: (usize, usize),
) -> Result<Value, zam_store::StoreError> {
    let notes = project_rule_notes(db, space).await?;
    let (count, l1_tokens) = rules_l1(db, space, notes, project_rel).await?;
    Ok(heavy_json(Some(guid), count, l1_tokens, warn))
}

/// Сбрасывает кэш `RULES_L1_CACHE` процесса (`zam-server restore`: пара `(id, ревизия)`
/// восстановленной базы может совпасть с другим текстом).
pub fn reset_rules_l1_cache() {
    if let Ok(mut c) = RULES_L1_CACHE.lock() {
        c.clear();
    }
}

/// Запись кэша [`RULES_L1_CACHE`] пространства `space`: `tokenizer_id` счётчика и сумма L1 —
/// для теста кэша.
#[doc(hidden)]
pub fn rules_l1_cached(space: Id) -> Option<(String, usize)> {
    RULES_L1_CACHE
        .lock()
        .ok()?
        .get(&space)
        .map(|((tok, _), t)| (tok.clone(), *t))
}

/// Подмена записи кэша пространства `space` (`tokenizer_id` и сумма) при том же снимке
/// ревизий — для теста: запись другого счётчика не должна отдаваться.
#[doc(hidden)]
pub fn rules_l1_cache_poison(space: Id, tokenizer: &str, sum: usize) {
    if let Ok(mut c) = RULES_L1_CACHE.lock()
        && let Some(((tok, _), t)) = c.get_mut(&space)
    {
        *tok = tokenizer.to_string();
        *t = sum;
    }
}

/// Пороги `rules_heavy` пользователя `user` (`rules.warn_count`, `rules.warn_tokens` —
/// [`cached_user_flags`]); сбой чтения настроек — умолчания (WARN).
async fn rules_warn(st: &AppState, user: Id) -> (usize, usize) {
    match cached_user_flags(st, user).await {
        Ok(f) => (f.rules_warn_count, f.rules_warn_tokens),
        Err(e) => {
            tracing::warn!(error = %e, "статус: пороги Rules пользователя не прочитаны");
            (RULES_HEAVY_COUNT, RULES_HEAVY_L1_TOKENS)
        }
    }
}

/// Rules базы пользователя `user` для ответа (его пороги — [`rules_warn`]): сбой чтения —
/// `null` (WARN без текста).
async fn rules_json(st: &AppState, user: Id, db: &Db, solution: Option<&str>) -> Value {
    let warn = rules_warn(st, user).await;
    match rules_of(db, solution, warn).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "статус: Rules базы не прочитаны");
            Value::Null
        }
    }
}

/// Поле `rules.project` (M9.1, правила проекта §7.3): правила проекта решения `guid` по правам
/// запроса (`space_scope(guid, чтение)`; участнику — база владельца), пороги пользователя
/// `user`. Решения нет, оно не найдено, нет доступа или решение вне области токена — `null` без
/// различения; сбой чтения — `null` (WARN без текста).
async fn project_json(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    user: Id,
    guid: Option<&SolutionGuid>,
) -> Value {
    let Some(g) = guid else {
        return Value::Null;
    };
    let sc = match space_scope(st, p, headers, g.as_str(), Mode::Read).await {
        Ok(sc) => sc,
        Err(
            ApiError::NotFound
            | ApiError::Forbidden
            | ApiError::Denied(_)
            | ApiError::SolutionAccess { .. }
            | ApiError::TokenScope { .. },
        ) => return Value::Null,
        Err(e) => {
            tracing::warn!(error = %e, "статус: решение правил проекта не открыто");
            return Value::Null;
        }
    };
    let warn = rules_warn(st, user).await;
    match project_rules_of(&sc.db, sc.space.id, g.as_str(), warn).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "статус: правила проекта не прочитаны");
            Value::Null
        }
    }
}

/// `rules` пользователя запроса `user` с полем `project` (M9.1, §7.3); `rules` — `null` (сбой
/// чтения Rules) — без `project`.
async fn with_project(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    user: Id,
    guid: Option<&SolutionGuid>,
    mut rules: Value,
) -> Value {
    if rules.is_object() {
        let project = project_json(st, p, headers, user, guid).await;
        if let Some(o) = rules.as_object_mut() {
            o.insert("project".into(), project);
        }
    }
    rules
}

/// Лишние параметры запроса игнорируются (как до `only`): строгий разбор сломал бы клиентов.
#[derive(Deserialize)]
pub struct StatusQuery {
    /// `rechunk` — только ход перенарезки баз (`dbs`); `rules` — только Rules (`rules`);
    /// `backup` — только копии (`backup`).
    only: Option<String>,
    /// GUID решения для `rules.solution` и `rules.project` (M9.1, правила проекта §7.3): сильнее
    /// `X-Zam-Solution`; не GUID — 400 в полном ответе и `only=rules`. Лёгкие `only=rechunk` и
    /// `only=backup` параметр не используют и не проверяют.
    solution: Option<String>,
}

#[derive(Default)]
struct OcrTotals {
    queued: i64,
    running: i64,
    queue_pages: i64,
    done: i64,
    failed: i64,
    ms: i64,
    timed: i64,
    jobs_queued: i64,
    jobs_running: i64,
    pages_left: i64,
}

async fn ocr_totals(
    db: &zam_store::Db,
    fingerprint: &str,
) -> Result<OcrTotals, zam_store::StoreError> {
    let fingerprint = fingerprint.to_string();
    db.read(move |c| {
        let mut out = OcrTotals::default();
        let mut statement = c.prepare_cached(
            "SELECT state, count(*) FROM index_jobs WHERE target_kind = 'ocr' GROUP BY state",
        )?;
        let rows =
            statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (state, n) = row?;
            match state.as_str() {
                "queued" => out.queued = n,
                "running" => out.running = n,
                _ => {}
            }
        }
        out.queue_pages = c
            .prepare_cached(
                "SELECT coalesce(sum(json_array_length(x.scan_pages) -
                 (SELECT count(*) FROM blob_ocr_pages p
                  WHERE p.blob_sha256 = x.blob_sha256 AND p.ocr_fp = ?1)), 0)
             FROM index_jobs j JOIN attachment_docs d ON d.id = j.target_id
             JOIN blob_extract x ON x.blob_sha256 = d.blob_sha256
                 AND x.extractor_version = ?2
             WHERE j.target_kind = 'ocr' AND j.state IN ('queued', 'running')",
            )?
            .query_row(
                rusqlite::params![fingerprint, zam_docs::EXTRACTOR_VERSION],
                |r| r.get(0),
            )?;
        let mut statement = c.prepare_cached(
            "SELECT state, count(*), coalesce(sum(ms), 0) FROM blob_ocr_pages
             WHERE ocr_fp = ?1 GROUP BY state",
        )?;
        let rows = statement.query_map([&fingerprint], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (state, n, ms) = row?;
            if state == "failed" {
                out.failed += n;
            } else {
                out.done += n;
                out.ms += ms;
                out.timed += n;
            }
        }
        let mut statement = c.prepare_cached(
            "SELECT state, count(*), coalesce(sum(max(pages_total - pages_done, 0)), 0)
             FROM recognize_jobs GROUP BY state",
        )?;
        let rows = statement.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (state, n, left) = row?;
            match state.as_str() {
                "queued" => {
                    out.jobs_queued = n;
                    out.pages_left += left;
                }
                "running" => {
                    out.jobs_running = n;
                    out.pages_left += left;
                }
                _ => {}
            }
        }
        Ok(out)
    })
    .await
}

/// `GET /index/status`.
pub async fn status(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<StatusQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = crate::api::query(q)?;
    // копии — без баз пользователей: опрос плашки не открывает их
    if q.only.as_deref() == Some("backup") {
        return Ok(Json(json!({ "backup": backup_status(&st).await })));
    }
    let (users, all) = status_users(&st, &p, &headers).await?;
    match q.only.as_deref() {
        None | Some("") => {}
        Some("rechunk") => {
            let mut dbs = Vec::with_capacity(users.len());
            for u in &users {
                dbs.push(json!({
                    "user_id": u,
                    "rechunk": st.users.rechunk_progress(*u).await.map(|r| rechunk_json(&r)),
                }));
            }
            return Ok(Json(json!({ "dbs": dbs })));
        }
        Some("rules") => {
            // `solution` относится только к ответам с правилами; лёгкий `rechunk` его не разбирает.
            let solution = super::files::query_solution(q.solution.as_deref(), &headers)?;
            let rules = match (all, users.first()) {
                (false, Some(u)) => {
                    let db = st.users.get(*u).await?;
                    let guid = solution.as_ref();
                    let rules = rules_json(&st, *u, &db, guid.map(SolutionGuid::as_str)).await;
                    with_project(&st, &p, &headers, *u, guid, rules).await
                }
                _ => Value::Null,
            };
            return Ok(Json(json!({ "rules": rules })));
        }
        Some(_) => {
            return Err(ApiError::BadRequest(
                "only: rechunk | rules | backup".into(),
            ));
        }
    }
    // Полный ответ тоже содержит `rules.solution` и `rules.project`.
    let solution = super::files::query_solution(q.solution.as_deref(), &headers)?;
    let rt = &st.index;
    // очередь и неудавшиеся задания видимых пользователей
    let mut queue = JobStats::default();
    let mut failed: Vec<(Id, FailedJob)> = Vec::new();
    // при обходе всех баз неоткрывающаяся (повреждённая) не ломает ответ: она в
    // `unavailable_dbs`; база, указанная явно, — ошибка как обычно
    let mut unavailable: Vec<Value> = Vec::new();
    // области точек: база каждого видимого пользователя со всеми её пространствами
    let mut scopes: Vec<VectorScope> = Vec::new();
    // перенарезка по базам (§8.2)
    let mut dbs: Vec<Value> = Vec::new();
    // Rules пользователя запроса (M6 §8); у администратора по всем базам — `null`
    let mut own_rules = Value::Null;
    let mut ocr = OcrTotals::default();
    for u in &users {
        let one = async {
            let db = st.users.get(*u).await?;
            let s = job_stats(&db).await?;
            let f = failed_jobs(&db, FAILED_ITEMS).await?;
            let sp: Vec<Id> = list_spaces(&db).await?.into_iter().map(|s| s.id).collect();
            let o = ocr_totals(&db, st.docs.ocr_fingerprint().unwrap_or_default()).await?;
            Ok::<_, zam_store::StoreError>((s, f, sp, db, o))
        };
        let (s, f, sp, db, o) = match one.await {
            Ok(v) => v,
            Err(e) if all => {
                unavailable.push(json!({ "user_id": u, "error": e.to_string() }));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        scopes.push(VectorScope {
            user_id: *u,
            space_ids: sp,
        });
        let rules = rules_json(&st, *u, &db, None).await;
        if !all {
            let mut own = rules.clone();
            if let Some(o) = own.as_object_mut() {
                o.insert(
                    "solution".into(),
                    json!(solution.as_ref().map(|g| g.as_str())),
                );
            }
            // правила проекта — только у `rules` запроса, у `dbs[]` поля нет (§7.3)
            own_rules = with_project(&st, &p, &headers, *u, solution.as_ref(), own).await;
        }
        dbs.push(json!({
            "user_id": u,
            "rechunk": st.users.rechunk_progress(*u).await.map(|r| rechunk_json(&r)),
            "rules": rules,
        }));
        queue.queued += s.queued;
        queue.running += s.running;
        queue.failed += s.failed;
        queue.oldest = match (queue.oldest, s.oldest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        ocr.queued += o.queued;
        ocr.running += o.running;
        ocr.queue_pages += o.queue_pages;
        ocr.done += o.done;
        ocr.failed += o.failed;
        ocr.ms += o.ms;
        ocr.timed += o.timed;
        ocr.jobs_queued += o.jobs_queued;
        ocr.jobs_running += o.jobs_running;
        ocr.pages_left += o.pages_left;
        // ограниченный токен (M8.2 §1.2) — сбои заданий пространств его области (путь узла —
        // содержимое проекта)
        let filter = crate::api::scope::ScopeFilter::of(&p, &db).await?;
        failed.extend(
            f.into_iter()
                .filter(|f| filter.allows_opt(f.space_id))
                .map(|f| (*u, f)),
        );
    }
    failed.sort_by_key(|(_, f)| std::cmp::Reverse(f.updated_at));
    failed.truncate(FAILED_ITEMS);

    let available = rt.vector_available();
    let reason = available.err();
    let wst = rt.worker.status();
    let (qstate, version) = qdrant_state(&rt.qdrant_state());
    let sup = rt.supervisor();
    // точки видимых пользователей; Qdrant недоступен или долго отвечает — null
    let points = match &rt.vector {
        Some(v) if wst.vector_ready => {
            let f = VectorFilter {
                scopes,
                ..VectorFilter::default()
            };
            tokio::time::timeout(POINTS_TIMEOUT, v.count(&f))
                .await
                .ok()
                .and_then(Result::ok)
        }
        _ => None,
    };
    let device = match &rt.device {
        Some(d) => json!({
            "kind": match d.device { Device::Cpu => "cpu", Device::Cuda { .. } => "cuda" },
            "reason": d.reason,
        }),
        None => json!({ "kind": null, "reason": rt.ml_error.clone().unwrap_or_default() }),
    };
    let own = |u: Option<Id>| all || u.is_some_and(|u| users.contains(&u));
    let last = wst
        .last_reindex
        .as_ref()
        .filter(|o| own(o.request.user))
        .map(reindex_json);
    let skipped: Vec<Value> = wst
        .rebuild_skipped
        .iter()
        .filter(|d| own(Some(d.user)))
        .map(|d| json!({"user_id": d.user, "error": d.error, "attempts": d.attempts}))
        .collect();
    let worker = match p {
        Principal::Admin { .. } => {
            let (embed, qdrant) = rt.worker.busy();
            json!({
                "jobs_done": rt.worker.jobs_done(),
                "embed_ms": embed.as_millis() as u64,
                "qdrant_ms": qdrant.as_millis() as u64,
                // ожидание уступки эмбеддингам запросов (в embed_ms не входит)
                "yield_ms": rt.worker.yield_wait().as_millis() as u64,
                // покой воркера: нет пачки в работе и отложенных свёрток L0 папок
                "batch_running": wst.batch_running,
                "rollups_pending": wst.rollups_pending,
            })
        }
        Principal::Token(_) | Principal::User { .. } => Value::Null,
    };
    let ocr_state = if st.docs.ocr_available() {
        "ready"
    } else if st.docs.ocr_reason() == Some("ocr_disabled") {
        "disabled"
    } else {
        "unavailable"
    };
    let ocr_reason = st.docs.ocr_reason().map(|reason| {
        if p.is_admin() {
            reason.to_string()
        } else if reason == "ocr_disabled" {
            "ocr_disabled".into()
        } else {
            "ocr_unavailable".into()
        }
    });
    // конвейер вложений (M5) — только администратору: причина недоступности pdfium содержит
    // путь установки сервера, счётчики — сумма по всем пользователям; токену — `null`
    let docs = match p {
        Principal::Admin { .. } => {
            let d = st.docs.status();
            json!({
                // `null` — pdfium загружен или PDF ещё не разбирались
                "pdfium_error": d.pdfium_error,
                "workers": d.workers,
                "running": d.running,
                "extracted": d.extracted,
                "cache_hits": d.cache_hits,
                "failed": d.failed,
                "spawned": d.spawned,
            })
        }
        Principal::Token(_) | Principal::User { .. } => Value::Null,
    };
    let backup = backup_status(&st).await;
    Ok(Json(json!({
        "backup": backup,
        "docs": docs,
        "ocr": {
            "state": ocr_state, "reason": ocr_reason, "model": st.docs.ocr_model(),
            "queue_docs": ocr.queued + ocr.running, "queue_pages": ocr.queue_pages,
            "pages_done": ocr.done, "pages_failed": ocr.failed,
            "avg_page_ms": if ocr.timed == 0 { 0 } else { ocr.ms / ocr.timed },
            "jobs": {"queued": ocr.jobs_queued, "running": ocr.jobs_running,
                "pages_left": ocr.pages_left},
        },
        "rules": own_rules,
        "vector": {
            "available": reason.is_none(),
            "reason": reason.map(|r| r.as_str()),
            "text": reason.map(|r| r.text()),
            "hint": reason.map(|r| r.hint()),
        },
        "device": device,
        // RSS самого zam-server (рабочий набор на Windows), без Qdrant — цели §17
        "server": {
            "rss_bytes": zam_index::supervisor::rss_bytes(std::process::id()),
        },
        "model": {
            "id": rt.model_id(),
            "dim": rt.embedder.as_ref().map_or(0, |e| e.dim()),
            "collection_model": wst.collection_model,
            "error": rt.ml_error,
        },
        "qdrant": {
            "state": qstate,
            "version": version,
            "rss_bytes": sup.as_ref().and_then(|s| s.rss_bytes()),
            "points": points,
            "restarts": sup.as_ref().map_or(0, |s| s.restarts()),
            // записей точек, не подтверждённых в WAL Qdrant (жёсткая остановка сейчас —
            // повтор WAL при следующем старте; задача 19 M3)
            "wal_pending_ops": sup.as_ref().and_then(|s| s.wal_pending()),
            "error": rt.qdrant_error,
        },
        "queue": {
            "queued": queue.queued,
            "running": queue.running,
            "failed": queue.failed,
            "oldest": queue.oldest.map(fmt_ts),
        },
        "failed_items": failed.iter().map(|(u, f)| failed_json(*u, f)).collect::<Vec<_>>(),
        // где воркер тратит время с запуска сервера: сумма по всем пользователям — только
        // администратору (токен видит только своего пользователя)
        "worker": worker,
        "reindex": {
            "running": wst.reindex_running,
            "queued": wst.reindex_queued,
            "last": last,
        },
        "rebuild_skipped": skipped,
        "unavailable_dbs": unavailable,
        "dbs": dbs,
    })))
}

/// Ход перенарезки базы: причина, изменившиеся параметры, целей всего и обработано.
fn rechunk_json(r: &RechunkProgress) -> Value {
    json!({
        "reason": r.notice.reason,
        "changed": r.notice.changed,
        "total": r.notice.targets,
        "done": r.done,
    })
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ReindexBody {
    user: Option<String>,
    space: Option<String>,
    #[serde(default)]
    full: bool,
}

/// Область reindex (общая для API и CLI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReindexScope {
    pub user: Option<Id>,
    pub space: Option<Id>,
    /// Индексируемых заметок в открывшихся базах области.
    pub job_count: i64,
    /// Базы, которые не открылись при обходе всех: `(пользователь, ошибка)`. Reindex их
    /// пропустит и отметит исключёнными (reindex — когда база снова откроется).
    pub unavailable: Vec<(Id, String)>,
}

/// Область reindex: пользователь (проверен), пространство (проверено), число заметок.
/// База, указанная явно, должна открыться; при обходе всех неоткрывающиеся пропускаются.
pub async fn reindex_scope(
    st_system: &zam_store::SystemStore,
    st_users: &zam_store::UserDbs,
    user: Option<&str>,
    space: Option<&str>,
) -> Result<ReindexScope, ApiError> {
    let user = user
        .map(|u| {
            u.trim()
                .parse::<Id>()
                .map_err(|_| ApiError::BadRequest("user: некорректный идентификатор".into()))
        })
        .transpose()?;
    if space.is_some() && user.is_none() {
        return Err(ApiError::BadRequest(
            "space задаётся только вместе с user".into(),
        ));
    }
    let users: Vec<Id> = match user {
        Some(u) => {
            st_system.get_user(u).await?.ok_or(ApiError::NotFound)?;
            vec![u]
        }
        None => st_system
            .list_users()
            .await?
            .into_iter()
            .map(|u| u.id)
            .collect(),
    };
    let mut space_id = None;
    let mut job_count = 0i64;
    let mut unavailable = Vec::new();
    for u in &users {
        let db = match st_users.get(*u).await {
            Ok(db) => db,
            Err(e) if user.is_none() => {
                unavailable.push((*u, e.to_string()));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if let Some(raw) = space {
            space_id = Some(find_space(&db, &SpaceRef::parse(raw)?).await?.id);
        }
        job_count += indexable_count(&db, space_id).await?;
    }
    Ok(ReindexScope {
        user,
        space: space_id,
        job_count,
        unavailable,
    })
}

/// Копии сервера (M6 §12б.4): время последней, расписание, `no_recent_backup` (каталог копий —
/// в блокирующем потоке; сбой потока — `null`).
async fn backup_status(st: &AppState) -> Value {
    let cfg = st.cfg.clone();
    tokio::task::spawn_blocking(move || crate::backup::status_json(&cfg, zam_store::time::now()))
        .await
        .unwrap_or(Value::Null)
}

/// `POST /admin/reindex`.
pub async fn reindex(
    _: AdminOnly,
    State(st): State<AppState>,
    client: Client,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: ReindexBody = match body {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => ReindexBody::default(),
        other => json_body(other)?,
    };
    let rt = &st.index;
    if !rt.worker.status().running {
        let reason = rt.vector_available().err();
        return Err(ApiError::conflict(format!(
            "векторный индекс не запущен ({}): {}; на остановленном сервере — `zam-server reindex`",
            reason.map_or("broken", |r| r.as_str()),
            reason.map_or("см. журнал", |r| r.hint()),
        )));
    }
    let scope = reindex_scope(
        &st.system,
        &st.users,
        req.user.as_deref(),
        req.space.as_deref(),
    )
    .await?;
    let (user, space, job_count) = (scope.user, scope.space, scope.job_count);
    let unavailable: Vec<Value> = scope
        .unavailable
        .iter()
        .map(|(u, e)| json!({ "user_id": u, "error": e }))
        .collect();
    st.system
        .audit(
            "admin",
            user,
            "index.reindex",
            space.map(|s| s.to_string()).as_deref(),
            Some(&client.ip.to_string()),
            json!({
                "full": req.full, "space": space, "job_count": job_count,
                "unavailable_dbs": unavailable.len(),
            }),
        )
        .await?;
    rt.worker.request_reindex(ReindexRequest {
        user,
        space,
        full: req.full,
    });
    tracing::info!(
        user = ?user.map(|u| u.to_string()),
        full = req.full,
        job_count,
        "reindex поставлен воркеру"
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "job_count": job_count,
            "user": user,
            "space": space,
            "full": req.full,
            "unavailable_dbs": unavailable,
            "accepted_at": fmt_ts(zam_store::time::now()),
        })),
    ))
}
