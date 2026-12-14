use axum::Json;
use axum::extract::multipart::MultipartRejection;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zam_core::Id;
use zam_store::recognize::{
    NewRecognizeJob, RecognizeJob, cancel_recognize_job, create_recognize_job, recognize_job,
    recognize_jobs, retry_recognize_job, set_recognize_state,
};

use super::scope::{Mode, live, node_scope, space_scope};
use crate::app::AppState;
use crate::auth::Principal;
use crate::docs::recognize::{job_dir, markdown_path, marker};
use crate::error::ApiError;

fn io(e: std::io::Error) -> ApiError {
    zam_store::StoreError::Io(e).into()
}

fn json(job: &RecognizeJob) -> Value {
    json!({
        "id": job.id, "node": job.node, "space": job.space, "filename": job.filename,
        "kind": job.kind, "sha256": job.sha256, "size": job.size,
        "keep_original": job.keep_original, "append": job.append,
        "pages_total": job.pages_total, "pages_done": job.pages_done,
        "pages_failed": job.pages_failed, "state": job.state, "reason": job.reason,
        "rev_inserted": job.rev_inserted, "marker": marker(job.id), "expires_at": job.expires_at,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateQuery {
    #[serde(default)]
    keep_original: bool,
    append: Option<bool>,
    insert: Option<bool>,
}

pub async fn create(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(node): Path<String>,
    Query(q): Query<CreateQuery>,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let sc = node_scope(&st, &p, &headers, &node, Mode::Write).await?;
    live(&sc)?;
    let mut mp = mp.map_err(|e| ApiError::BadRequest(format!("ожидается multipart: {e}")))?;
    let mut field = super::blobs::next_field(&mut mp)
        .await?
        .ok_or_else(|| ApiError::BadRequest("нет поля file".into()))?;
    if field.name() != Some("file") {
        return Err(ApiError::BadRequest("ожидается поле file".into()));
    }
    let filename = field
        .file_name()
        .map(str::to_string)
        .ok_or_else(|| ApiError::BadRequest("у поля file нет имени файла".into()))?;
    zam_store::blobs::check_filename(&filename)?;
    let id = Id::new();
    let dir = job_dir(&st.data_dir.blobs_dir(), id);
    tokio::fs::create_dir_all(&dir).await.map_err(io)?;
    let path = dir.join("source");
    let mut file = tokio::fs::File::create(&path).await.map_err(io)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let limit = st.cfg.limits.blob_max_bytes as u64;
    while let Some(chunk) = field.next().await {
        let chunk = chunk.map_err(super::blobs::multipart_err)?;
        size = size.saturating_add(chunk.len() as u64);
        if size > limit {
            drop(file);
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(ApiError::PayloadTooLarge(format!(
                "файл больше предела {limit} байт"
            )));
        }
        hash.update(&chunk);
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(io)?;
    }
    drop(file);
    let sha256 = format!("{:x}", hash.finalize());
    let kind = super::blobs::sniff_blob(path.clone(), filename.clone(), st.cfg.docs.limits())
        .await
        .ok_or_else(|| ApiError::Unprocessable("этот вид файла не распознаётся".into()))?;
    let attribution = crate::attrib::attribution(&p, &headers, None)?;
    let expires_at = zam_store::time::now()
        .checked_add(jiff::Span::new().hours(st.cfg.ocr.result_ttl_hours as i64))
        .map(zam_store::time::fmt_ts)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let job = create_recognize_job(
        &sc.db,
        NewRecognizeJob {
            id,
            space: sc.space.id,
            node: sc.node.id,
            created_by: sc.user.id.to_string(),
            author_kind: attribution.author_kind.as_str().into(),
            filename,
            kind: kind.as_str().into(),
            sha256,
            size,
            keep_original: q.keep_original,
            append: q.append.unwrap_or(true),
            expires_at,
        },
    )
    .await?;
    if q.insert.unwrap_or(true) {
        let (rev, old) = zam_store::node_content(&sc.db, sc.node.id, None).await?;
        let mark = marker(id);
        let content = format!("{}\n\n{}", old.trim_end(), mark);
        if let Err(e) =
            zam_store::update_note(&sc.db, sc.node.id, rev, content, None, attribution).await
        {
            let _ = cancel_recognize_job(&sc.db, id).await;
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(ApiError::Unprocessable(e.to_string()));
        }
    }
    st.docs.notify();
    Ok((StatusCode::ACCEPTED, Json(json(&job))))
}

async fn load(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    space: &str,
    id: &str,
    mode: Mode,
) -> Result<(zam_store::Db, RecognizeJob), ApiError> {
    let sc = space_scope(st, p, headers, space, mode).await?;
    let id = id.parse::<Id>().map_err(|_| ApiError::NotFound)?;
    let job = recognize_job(&sc.db, id).await?.ok_or(ApiError::NotFound)?;
    if job.space != sc.space.id {
        return Err(ApiError::NotFound);
    }
    Ok((sc.db, job))
}

pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(space): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sc = space_scope(&st, &p, &headers, &space, Mode::Read).await?;
    let jobs = recognize_jobs(&sc.db, None)
        .await?
        .into_iter()
        .filter(|job| job.space == sc.space.id)
        .map(|job| json(&job))
        .collect::<Vec<_>>();
    Ok(Json(json!({"jobs": jobs})))
}

pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (_, job) = load(&st, &p, &headers, &space, &id, Mode::Read).await?;
    Ok(Json(json(&job)))
}

async fn remove_marker(db: &zam_store::Db, job: &RecognizeJob) -> Result<(), ApiError> {
    let Ok((rev, old)) = zam_store::node_content(db, job.node, None).await else {
        return Ok(());
    };
    let mark = marker(job.id);
    if !old.contains(&mark) {
        return Ok(());
    }
    let content = old.replace(&format!("\n\n{mark}"), "").replace(&mark, "");
    let attribution = Attribution::new(AuthorKind::Human);
    zam_store::update_note(db, job.node, rev, content, None, attribution)
        .await
        .map_err(|e| ApiError::Unprocessable(e.to_string()))?;
    Ok(())
}

pub async fn cancel(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (db, job) = load(&st, &p, &headers, &space, &id, Mode::Write).await?;
    if !cancel_recognize_job(&db, job.id).await? {
        return Err(ApiError::Conflict {
            detail: "задание уже закрыто".into(),
            extra: Default::default(),
        });
    }
    remove_marker(&db, &job).await?;
    let _ = tokio::fs::remove_dir_all(job_dir(&st.data_dir.blobs_dir(), job.id)).await;
    Ok(Json(json!({"state": "cancelled"})))
}

pub async fn retry(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (db, job) = load(&st, &p, &headers, &space, &id, Mode::Write).await?;
    if !retry_recognize_job(&db, job.id).await? {
        return Err(ApiError::Conflict {
            detail: "повтор доступен только после неудачи".into(),
            extra: Default::default(),
        });
    }
    st.docs.notify();
    Ok(Json(json!({"state": "queued"})))
}

async fn markdown(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    space: &str,
    id: &str,
) -> Result<String, ApiError> {
    let (_, job) = load(st, p, headers, space, id, Mode::Read).await?;
    if !matches!(job.state.as_str(), "ready" | "inserted" | "taken") {
        return Err(ApiError::Conflict {
            detail: "распознавание ещё не готово".into(),
            extra: Default::default(),
        });
    }
    let text = tokio::fs::read_to_string(markdown_path(&st.data_dir.blobs_dir(), job.id))
        .await
        .map_err(io)?;
    super::agent_view::view_owned(p, text).await
}

pub async fn markdown_get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let text = markdown(&st, &p, &headers, &space, &id).await?;
    Ok(Json(json!({"markdown": text})))
}

pub async fn take(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (db, job) = load(&st, &p, &headers, &space, &id, Mode::Write).await?;
    let text = markdown(&st, &p, &headers, &space, &id).await?;
    if job.state == "ready" {
        set_recognize_state(&db, job.id, "taken", None).await?;
        remove_marker(&db, &job).await?;
    }
    Ok(Json(json!({"markdown": text, "state": "taken"})))
}

pub async fn attach(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let sc = space_scope(&st, &p, &headers, &space, Mode::Write).await?;
    let id = id.parse::<Id>().map_err(|_| ApiError::NotFound)?;
    let job = recognize_job(&sc.db, id).await?.ok_or(ApiError::NotFound)?;
    if job.space != sc.space.id {
        return Err(ApiError::NotFound);
    }
    st.docs
        .attach_recognize_original(sc.owner, &sc.db, &job)
        .await
        .map_err(ApiError::Unprocessable)?;
    Ok(Json(json!({"state": "attached"})))
}

use zam_store::{Attribution, AuthorKind};
