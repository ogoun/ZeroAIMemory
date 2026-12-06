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
use zam_core::Id;
use zam_index::supervisor::QdrantState;
use zam_index::{ReindexOutcome, ReindexRequest, VectorFilter, VectorScope};
use zam_ml::Device;
use zam_store::time::fmt_ts;
use zam_store::{
    Db, FailedJob, JobStats, NodeKind, RechunkProgress, SpaceKind, failed_jobs, indexable_count,
    job_stats, list_children, list_spaces, node_content,
};

use crate::app::AppState;
use crate::auth::{AdminOnly, Client, Principal, USER_HEADER, target_user};
use crate::error::ApiError;

use super::json_body;
use super::scope::{SpaceRef, find_space};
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

/// L1 правил пространства Rules по снимку `(заметка, ревизия)`: полный `/index/status` WebUI
/// запрашивает раз в 5 с, а L1 зависит только от текста ревизии — пока набор `(id, rev)` заметок
/// пространства тот же, сумма берётся из кэша (точность прежняя: любая правка, перенос в Rules,
/// удаление или восстановление меняют набор; путь — в снимке: заголовок, повторяющий путь, L1 не
/// входит, задача 8c). Ключ — id пространства (ULID, уникален между базами);
/// в снимке — и `tokenizer_id` счётчика выдачи (повторное ревью 8b): после смены счётчика
/// (оценка → токенизатор модели) сумма пересчитывается.
type RulesSnapshot = (String, Vec<(Id, i64, String)>);
static RULES_L1_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<Id, (RulesSnapshot, usize)>>,
> = std::sync::LazyLock::new(Default::default);

/// Rules базы `db` (M6 §8): число заметок пространства Rules и сумма их L1 так, как их выдаёт
/// дайджест (текст правила до `RULE_L1_TOKENS`, [`super::recall::rule_l1`]), и предупреждение
/// `rules_heavy` при числе правил больше `warn.0` или L1 в сумме больше `warn.1` (пороги
/// пользователя `rules.warn_count` и `rules.warn_tokens`, умолчания — [`RULES_HEAVY_COUNT`] и
/// [`RULES_HEAVY_L1_TOKENS`]); пороги — в ответе (`warn_count`, `warn_tokens`). Нет
/// пространства Rules — нули. Сумма L1 — из [`RULES_L1_CACHE`], пока снимок ревизий тот же.
async fn rules_of(
    db: &Db,
    solution: Option<&str>,
    warn: (usize, usize),
) -> Result<Value, zam_store::StoreError> {
    let mut count = 0usize;
    let mut l1_tokens = 0usize;
    if let Some(space) = list_spaces(db)
        .await?
        .into_iter()
        .find(|s| s.kind == SpaceKind::Rules)
    {
        let notes: Vec<zam_store::Node> = list_children(db, space.id, None, 16)
            .await?
            .into_iter()
            .filter(|n| n.kind == NodeKind::Note)
            .collect();
        let snapshot: RulesSnapshot = (
            zam_store::budget_tokenizer_id(),
            notes
                .iter()
                .map(|n| (n.id, n.current_rev, n.path.clone()))
                .collect(),
        );
        count = notes.len();
        let cached = RULES_L1_CACHE.lock().ok().and_then(|c| {
            c.get(&space.id)
                .filter(|(s, _)| *s == snapshot)
                .map(|(_, t)| *t)
        });
        l1_tokens = match cached {
            Some(t) => t,
            None => {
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
                    sum += zam_store::count_tokens(&super::recall::rule_l1(&text, &n.path).0);
                }
                // кэш — только если прочитано ровно то, что в снимке (без гонки с записью)
                if seen == snapshot.1
                    && let Ok(mut c) = RULES_L1_CACHE.lock()
                {
                    c.insert(space.id, (snapshot, sum));
                }
                sum
            }
        };
    }
    let heavy = count > warn.0 || l1_tokens > warn.1;
    Ok(json!({
        "solution": solution,
        "count": count,
        "l1_tokens": l1_tokens,
        "warn_count": warn.0,
        "warn_tokens": warn.1,
        "warning": heavy.then_some("rules_heavy"),
    }))
}

/// Сбрасывает кэш [`RULES_L1_CACHE`] процесса (`zam-server restore`: пара `(id, ревизия)`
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

/// Rules базы пользователя `user` для ответа (его пороги — [`cached_user_flags`], сбой чтения
/// настроек — умолчания): сбой чтения — `null` (WARN без текста).
async fn rules_json(st: &AppState, user: Id, db: &Db, solution: Option<&str>) -> Value {
    let warn = match cached_user_flags(st, user).await {
        Ok(f) => (f.rules_warn_count, f.rules_warn_tokens),
        Err(e) => {
            tracing::warn!(error = %e, "статус: пороги Rules пользователя не прочитаны");
            (RULES_HEAVY_COUNT, RULES_HEAVY_L1_TOKENS)
        }
    };
    match rules_of(db, solution, warn).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "статус: Rules базы не прочитаны");
            Value::Null
        }
    }
}

/// GUID решения из `X-Zam-Solution` для поля `rules.solution` (некорректный — `null`).
fn header_solution(headers: &HeaderMap) -> Option<String> {
    crate::attrib::header_value(headers, crate::api::search::SOLUTION_HEADER)
        .ok()
        .flatten()
        .and_then(|g| g.trim().parse::<zam_core::SolutionGuid>().ok())
        .map(|g| g.as_str().to_string())
}

/// Лишние параметры запроса игнорируются (как до `only`): строгий разбор сломал бы клиентов.
#[derive(Deserialize)]
pub struct StatusQuery {
    /// `rechunk` — только ход перенарезки баз (`dbs`); `rules` — только Rules (`rules`);
    /// `backup` — только копии (`backup`).
    only: Option<String>,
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
            let rules = match (all, users.first()) {
                (false, Some(u)) => {
                    let db = st.users.get(*u).await?;
                    rules_json(&st, *u, &db, header_solution(&headers).as_deref()).await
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
    for u in &users {
        let one = async {
            let db = st.users.get(*u).await?;
            let s = job_stats(&db).await?;
            let f = failed_jobs(&db, FAILED_ITEMS).await?;
            let sp: Vec<Id> = list_spaces(&db).await?.into_iter().map(|s| s.id).collect();
            Ok::<_, zam_store::StoreError>((s, f, sp, db))
        };
        let (s, f, sp, db) = match one.await {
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
            own_rules = rules.clone();
            if let Some(o) = own_rules.as_object_mut() {
                o.insert("solution".into(), json!(header_solution(&headers)));
            }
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
