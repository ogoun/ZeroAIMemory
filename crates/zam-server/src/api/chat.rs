//! Short-lived consultations: a shareable invitation, never a project credential.
//! Each caller owns its cursor. No destructive reads, backlog eviction or automatic execution.
use super::{
    json_body,
    scope::{self, Mode},
};
use crate::{app::AppState, auth::Principal, error::ApiError};
use axum::{
    Json,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use zam_core::{Id, SolutionGuid};

const TTL: Duration = Duration::from_secs(3600);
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
        after: usize,
    },
    Leave {
        handle: String,
    },
    Close {
        handle: String,
    },
}
#[derive(Serialize)]
struct Message {
    seq: usize,
    from: usize,
    text: String,
    #[serde(skip)]
    key: Option<String>,
}
#[derive(PartialEq, Eq, Clone, Copy)]
struct Actor {
    token: Id,
    project: Id,
}
struct Room {
    until: Instant,
    host: Actor,
    members: HashMap<String, (Actor, usize)>,
    last_member: usize,
    messages: Vec<Message>,
}
#[derive(Default)]
pub(crate) struct Chats(Mutex<HashMap<String, Room>>);
fn secret() -> String {
    format!("{:032x}", rand::random::<u128>())
}
fn invalid() -> ApiError {
    ApiError::BadRequest("Check the chat request and project header".into())
}
fn full() -> ApiError {
    ApiError::conflict("Chat limit reached")
}
impl Room {
    fn join(&mut self, actor: Actor) -> Result<Value> {
        if self.members.len() >= 32 {
            return Err(full());
        }
        self.last_member += 1;
        let handle = secret();
        self.members
            .insert(handle.clone(), (actor, self.last_member));
        Ok(
            json!({"handle":handle,"member":self.last_member,"expires_in":self.until.saturating_duration_since(Instant::now()).as_secs()}),
        )
    }
    fn send(&mut self, from: usize, text: String, key: Option<String>) -> Result<Value> {
        if text.trim().is_empty()
            || text.len() > 4096
            || key
                .as_ref()
                .is_some_and(|k| k.trim().is_empty() || k.len() > 128)
        {
            return Err(invalid());
        }
        if key.is_some()
            && let Some(m) = self
                .messages
                .iter()
                .find(|m| m.from == from && m.key == key)
        {
            if m.text != text {
                return Err(ApiError::conflict("Key already used for different text"));
            }
            return Ok(json!({"seq":m.seq}));
        }
        if self.messages.len() >= 256 {
            return Err(full());
        }
        let seq = self.messages.len() + 1;
        self.messages.push(Message {
            seq,
            from,
            text,
            key,
        });
        Ok(json!({"seq":seq}))
    }
    fn read(&self, after: usize) -> Result<Value> {
        if after > self.messages.len() {
            return Err(invalid());
        }
        let next = (after + 32).min(self.messages.len());
        Ok(
            json!({"messages":&self.messages[after..next],"next":next,"more":next<self.messages.len(),"untrusted":true}),
        )
    }
}
impl Chats {
    fn apply(&self, actor: Actor, request: Request) -> Result<Value> {
        let mut rooms = self.0.lock().map_err(|_| ApiError::NotFound)?;
        let now = Instant::now();
        rooms.retain(|_, r| r.until > now);
        let handle = match &request {
            Request::Create => {
                if rooms.len() >= 64
                    || rooms
                        .values()
                        .filter(|r| r.host.project == actor.project)
                        .count()
                        >= 8
                {
                    return Err(full());
                }
                let link = format!("zam://chat/{}", secret());
                let mut room = Room {
                    until: now + TTL,
                    host: actor,
                    members: HashMap::new(),
                    last_member: 0,
                    messages: Vec::new(),
                };
                let mut reply = room.join(actor)?;
                reply["link"] = json!(link);
                rooms.insert(link, room);
                return Ok(reply);
            }
            Request::Join { link } => {
                return rooms.get_mut(link).ok_or(ApiError::NotFound)?.join(actor);
            }
            Request::Send { handle, .. }
            | Request::Read { handle, .. }
            | Request::Leave { handle }
            | Request::Close { handle } => handle,
        };
        let (link, room, member) = rooms
            .iter_mut()
            .find_map(|(link, r)| {
                let &(who, n) = r.members.get(handle)?;
                (who == actor).then_some((link, r, n))
            })
            .ok_or(ApiError::NotFound)?;
        match request {
            Request::Send { text, key, .. } => room.send(member, text, key),
            Request::Read { after, .. } => room.read(after),
            Request::Leave { handle } if member != 1 => {
                room.members.remove(&handle);
                Ok(json!({"left":true}))
            }
            Request::Close { .. } if member == 1 => {
                let link = link.clone();
                rooms.remove(&link);
                Ok(json!({"closed":true}))
            }
            _ => Err(ApiError::NotFound),
        }
    }
}
pub(super) async fn handle(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<Response> {
    let token = p.token_id().ok_or(ApiError::NotFound)?;
    let guid = h
        .get("x-zam-solution")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<SolutionGuid>().ok())
        .ok_or_else(invalid)?;
    let sc = scope::space_scope(&st, &p, &h, guid.as_str(), Mode::Write).await?;
    let request = json_body(body).map_err(|_| invalid())?;
    let data = st.chats.apply(
        Actor {
            token,
            project: sc.space.id,
        },
        request,
    )?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
}
