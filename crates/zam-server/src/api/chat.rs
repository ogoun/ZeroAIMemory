//! Agents use invitations and participant handles. The owner's browser needs
//! neither credential and can only manage rooms in the selected personal database.
use super::{
    json_body,
    scope::{self, Mode},
};
use crate::{
    app::AppState,
    auth::{Principal, target_user},
    error::ApiError,
};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{Id, SolutionGuid};
use zam_store::{
    Db,
    chat::{self, Access, Member},
};

type Result<T> = std::result::Result<T, ApiError>;
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Create,
    Join {
        link: String,
    },
    Send {
        handle: String,
        text: String,
        key: Option<String>,
    },
    Read {
        handle: String,
        #[serde(default)]
        after: i64,
    },
    Leave {
        handle: String,
    },
    Close {
        handle: String,
    },
    List {
        before: Option<Id>,
    },
    History {
        id: Id,
        after: Option<i64>,
    },
    Delete {
        id: Id,
    },
}

fn invalid() -> ApiError {
    ApiError::BadRequest("Check the chat request and project header".into())
}
fn secret(owner: Id) -> String {
    format!("{owner}.{:032x}", rand::random::<u128>())
}
fn digest(s: &str) -> String {
    blake3::hash(s.as_bytes()).to_hex().to_string()
}

async fn locate(st: &AppState, s: &str) -> Result<(Id, Db)> {
    let (owner, key) = s.split_once('.').ok_or(ApiError::NotFound)?;
    if key.len() != 32 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(ApiError::NotFound);
    }
    let id = owner.parse::<Id>().map_err(|_| ApiError::NotFound)?;
    if st
        .system
        .get_user(id)
        .await?
        .is_none_or(|u| u.disabled_at.is_some())
    {
        return Err(ApiError::NotFound);
    }
    Ok((id, st.users.get(id).await?))
}

async fn manage(st: &AppState, p: &Principal, h: &HeaderMap, request: Request) -> Result<Value> {
    let owner = target_user(st, p, h).await?;
    let db = st.users.get(owner.id).await?;
    Ok(match request {
        Request::List { before } => chat::list(&db, before).await?,
        Request::History { id, after } => chat::history(&db, Access::Owner(id), after).await?,
        Request::Delete { id } => {
            chat::remove(&db, Access::Owner(id), true).await?;
            json!({"deleted":true})
        }
        _ => return Err(ApiError::NotFound),
    })
}

async fn participate(
    st: &AppState,
    p: &Principal,
    h: &HeaderMap,
    request: Request,
) -> Result<Value> {
    let token = p.token_id().ok_or(ApiError::NotFound)?;
    let guid = h
        .get("x-zam-solution")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<SolutionGuid>().ok())
        .ok_or_else(invalid)?;
    let sc = scope::space_scope(st, p, h, guid.as_str(), Mode::Write).await?;
    let member = |s: &str| Member {
        token,
        project: sc.space.id,
        handle_hash: digest(s),
    };
    let handle = match &request {
        Request::Create | Request::Join { .. } => {
            let create = matches!(request, Request::Create);
            let link = match request {
                Request::Join { link } => link,
                _ => format!("zam://chat/{}", secret(sc.user.id)),
            };
            let (owner, db) = locate(
                st,
                link.strip_prefix("zam://chat/").ok_or(ApiError::NotFound)?,
            )
            .await?;
            let handle = secret(owner);
            let n = chat::join(&db, member(&handle), digest(&link), create).await?;
            let mut data = json!({"handle":handle,"member":n});
            if create {
                data["link"] = json!(link)
            }
            return Ok(data);
        }
        Request::Send { handle, .. }
        | Request::Read { handle, .. }
        | Request::Leave { handle }
        | Request::Close { handle } => handle,
        _ => return Err(ApiError::NotFound),
    };
    let (_, db) = locate(st, handle).await?;
    let m = member(handle);
    Ok(match request {
        Request::Send { text, key, .. } => {
            if text.trim().is_empty()
                || text.len() > 4096
                || key
                    .as_ref()
                    .is_some_and(|k| k.trim().is_empty() || k.len() > 128)
            {
                return Err(invalid());
            }
            json!({"seq":chat::send(&db,m,text,key).await?})
        }
        Request::Read { after, .. } => {
            chat::history(&db, Access::Participant(m), Some(after)).await?
        }
        Request::Leave { .. } | Request::Close { .. } => {
            let close = matches!(request, Request::Close { .. });
            chat::remove(&db, Access::Participant(m), close).await?;
            if close {
                json!({"closed":true})
            } else {
                json!({"left":true})
            }
        }
        _ => return Err(ApiError::NotFound),
    })
}

pub(super) async fn handle(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<Response> {
    let request = json_body(body).map_err(|_| invalid())?;
    let data = if p.is_human() {
        manage(&st, &p, &h, request).await?
    } else {
        participate(&st, &p, &h, request).await?
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
}
