//! Optional, short-lived masked tool output. Never stored in the usage journal.
//! The authoritative step must still be readable and its original digest must agree.
use super::{json_body, query, scope::require_rw, sessions::session_in_scope};
use crate::{app::AppState, auth::Principal, error::ApiError};
use axum::{
    Json,
    body::Bytes,
    extract::{
        Path, Query, State,
        rejection::{BytesRejection, QueryRejection},
    },
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use zam_core::Id;

const TTL: Duration = Duration::from_secs(1800);
const MAX: usize = 16 * 1024 * 1024;
const MAX_ITEM: usize = 512 * 1024;
const PAGE: usize = 8192;

#[derive(Clone, PartialEq, Eq)]
struct Key {
    user: Id,
    session: String,
    started: jiff::Timestamp,
    seq: u64,
    call: usize,
    digest: String,
    len: u64,
}
struct Row {
    key: Key,
    added: Instant,
    text: String,
}

#[derive(Default)]
pub(crate) struct Book(Mutex<VecDeque<Row>>);

impl Book {
    fn live(&self) -> std::sync::MutexGuard<'_, VecDeque<Row>> {
        let mut rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rows.retain(|r| r.added.elapsed() < TTL);
        rows
    }

    fn put(&self, key: Key, text: String) -> Result<(), ApiError> {
        if text.len() > MAX_ITEM {
            return Err(ApiError::BadRequest("observation too large".into()));
        }
        let mut rows = self.live();
        if let Some(prior) = rows.iter().find(|r| r.key == key) {
            if prior.text != text {
                return Err(ApiError::BadRequest("different observation".into()));
            }
            return Ok(());
        }
        let mut used = rows.iter().map(|r| r.text.len()).sum::<usize>();
        while used + text.len() > MAX || rows.len() >= 512 {
            let Some(first) = rows.pop_front() else { break };
            used -= first.text.len();
        }
        rows.push_back(Row {
            key,
            added: Instant::now(),
            text,
        });
        Ok(())
    }
}

#[test]
fn observation_expires_and_cannot_be_replaced() {
    let book = Book::default();
    let key = Key {
        user: Id::new(),
        session: "x".into(),
        started: zam_store::time::now(),
        seq: 1,
        call: 0,
        digest: "".into(),
        len: 6,
    };
    book.put(key.clone(), "masked".into()).unwrap();
    assert!(book.put(key, "other".into()).is_err());
    book.0.lock().unwrap().front_mut().unwrap().added = Instant::now() - TTL;
    assert!(book.live().is_empty());
}

async fn checked(
    st: &AppState,
    p: &Principal,
    h: &HeaderMap,
    (session, seq, call): (String, u64, usize),
) -> Result<Key, ApiError> {
    let user = crate::auth::target_user(st, p, h).await?.id;
    let db = st.users.get(user).await?;
    let s = zam_store::get_session(&db, &session)
        .await?
        .ok_or(ApiError::NotFound)?;
    session_in_scope(st, p, &s).await?;
    let steps = zam_store::list_steps(&db, &session, seq.saturating_sub(1), 1).await?;
    let c = steps
        .first()
        .filter(|s| s.seq == seq)
        .and_then(|s| s.calls.get(call))
        .ok_or(ApiError::NotFound)?;
    Ok(Key {
        user,
        session,
        started: s.started_at,
        seq,
        call,
        digest: c.result_sha16.clone(),
        len: c.result_len,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    text: String,
}

pub async fn add(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    Path(path): Path<(String, u64, usize)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    require_rw(&p)?;
    let key = checked(&st, &p, &h, path).await?;
    let Upload { text } = json_body(body)?;
    if text.len() > MAX_ITEM
        || text.len() as u64 != key.len
        || format!("{:x}", Sha256::digest(text.as_bytes()))[..16] != key.digest
    {
        return Err(ApiError::BadRequest(
            "observation length or digest mismatch".into(),
        ));
    }
    let text = super::agent_view::blocking(move || mask(&text)).await??;
    st.observations.put(key, text)?;
    Ok(Json(json!({"accepted":true,"max_ttl_secs":TTL.as_secs()})))
}

fn mask(text: &str) -> Result<String, ApiError> {
    let scan = zam_markdown::scan_secrets_ext(text);
    if scan.depth_capped {
        return Err(ApiError::BadRequest("incomplete scan".into()));
    }
    Ok(zam_markdown::mask_secrets(text, &scan.hits))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    #[serde(default)]
    start: usize,
    limit: Option<usize>,
}

pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    Path(path): Path<(String, u64, usize)>,
    q: Result<Query<Range>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Range { start, limit } = query(q)?;
    let limit = limit.unwrap_or(PAGE);
    let key = checked(&st, &p, &h, path).await?;
    let text = st
        .observations
        .live()
        .iter()
        .find(|r| r.key == key)
        .map(|r| r.text.clone())
        .ok_or(ApiError::NotFound)?;
    // The entire masked string precedes slicing, so ranges cannot bypass detection.
    if !(4..=PAGE).contains(&limit) || !text.is_char_boundary(start) {
        return Err(ApiError::BadRequest("invalid byte range".into()));
    }
    let end = text.floor_char_boundary((start + limit).min(text.len()));
    Ok(Json(
        json!({"text": &text[start..end], "range":[start,end], "bytes":text.len(),
        "next": (end<text.len()).then_some(end), "masked":true}),
    ))
}
