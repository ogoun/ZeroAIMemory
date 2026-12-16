//! Short-lived delivery telemetry. No snippets, IDs of memory entries, URLs or model text.
use super::{json_body, scope::require_rw, sessions::session_in_scope};
use crate::{app::AppState, auth::Principal, error::ApiError};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::HeaderMap,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use zam_core::{Id, dialogue::Cost};

const TTL: Duration = Duration::from_secs(3600);
const MAX: usize = 4096;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Preserved,
    Included,
    Opened,
    Applied,
    Verified,
    Fallback,
    Interrupted,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    receipt: String,
    attempt: u32,
    epoch: u64,
    phase: Phase,
    elapsed_ms: u64,
    gaps: usize,
    cost: Cost,
}

struct Row {
    user: Id,
    session: String,
    when: Instant,
    receipt: Receipt,
}

#[derive(Default)]
pub(crate) struct Book(Mutex<VecDeque<Row>>);

impl Book {
    fn record(&self, user: Id, session: String, receipt: Receipt) {
        let mut rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rows.retain(|r| r.when.elapsed() < TTL);
        if rows.iter().any(|r| {
            r.user == user
                && r.session == session
                && r.receipt.receipt == receipt.receipt
                && r.receipt.attempt == receipt.attempt
                && r.receipt.epoch == receipt.epoch
                && r.receipt.phase == receipt.phase
        }) {
            return;
        }
        if rows.len() >= MAX {
            rows.pop_front();
        }
        rows.push_back(Row {
            user,
            session,
            when: Instant::now(),
            receipt,
        });
    }

    fn latest(&self, user: Id, session: &str) -> Value {
        let mut rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rows.retain(|r| r.when.elapsed() < TTL);
        let mut matching = rows
            .iter()
            .rev()
            .filter(|r| r.user == user && r.session == session);
        let Some(row) = matching.next() else {
            return json!({"latest":null});
        };
        let r = &row.receipt;
        json!({"latest":{"phase":r.phase,"epoch":r.epoch,"cost":r.cost,"elapsed_ms":r.elapsed_ms,
            "gaps":r.gaps,"age_secs":row.when.elapsed().as_secs()},"count":matching.count()+1})
    }
}

async fn checked(st: &AppState, p: &Principal, h: &HeaderMap, id: &str) -> Result<Id, ApiError> {
    let user = crate::auth::target_user(st, p, h).await?.id;
    let db = st.users.get(user).await?;
    let session = zam_store::get_session(&db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    session_in_scope(st, p, &session).await?;
    Ok(user)
}

pub async fn add(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    require_rw(&p)?;
    let user = checked(&st, &p, &h, &id).await?;
    let r: Receipt = json_body(body)?;
    if r.receipt.len() != 64
        || (r.phase == Phase::Preserved && (r.cost.total != 0 || r.cost.required_overflow))
        || !r.receipt.bytes().all(|c| c.is_ascii_hexdigit())
        || r.cost
            .required
            .checked_add(r.cost.optional)
            .and_then(|x| x.checked_add(r.cost.wrapper))
            != Some(r.cost.total)
        || (r.cost.total > r.cost.cap && !r.cost.required_overflow)
    {
        return Err(ApiError::BadRequest("invalid context receipt".into()));
    }
    st.context_receipts.record(user, id, r);
    Ok(Json(json!({"accepted":true})))
}

pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let user = checked(&st, &p, &h, &id).await?;
    Ok(Json(st.context_receipts.latest(user, &id)))
}
