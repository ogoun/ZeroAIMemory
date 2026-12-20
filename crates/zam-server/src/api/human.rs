//! Explicit Human assignments. Token paths (node, search, recall, exports) stay
//! closed. Only the WebUI owner can hand exact revisions to one active session.
//! The table is process-local. Restart, expiry and revocation all fail closed.
use super::{
    agent_view, json_body,
    nodes::write::{NoteReq, create_note_in},
    scope::{self, Mode},
    sessions,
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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};
use zam_core::{Id, space::is_project_rules_path};
use zam_store::{
    Db, NodeKind, NodePath, SpaceKind, get_node, get_session, node_content, space_of_kind,
};

const TTL: Duration = Duration::from_secs(600);
const MAX_TEXT: usize = 128 * 1024;
type Result<T> = std::result::Result<T, ApiError>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    id: Id,
    rev: i64,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Issue {
        session: String,
        sources: Vec<Source>,
        destination: String,
        path: String,
        instruction: String,
    },
    Read {
        id: Id,
    },
    Complete {
        id: Id,
        content: String,
    },
    Revoke {
        id: Id,
    },
    List {},
}

#[derive(Clone)]
struct Order {
    owner: Id,
    token: Id,
    session: String,
    started: jiff::Timestamp,
    solution: Option<String>,
    sources: Vec<Source>,
    destination: String,
    space: Id,
    path: String,
    instruction: String,
    until: Instant,
    issued: bool,
}

#[derive(Default)]
pub(crate) struct Assignments(Mutex<HashMap<Id, Order>>);

impl Assignments {
    fn access<T>(&self, f: impl FnOnce(&mut HashMap<Id, Order>) -> Result<T>) -> Result<T> {
        let mut map = self.0.lock().map_err(|_| ApiError::NotFound)?;
        let now = Instant::now();
        map.retain(|_, order| order.until > now);
        f(&mut map)
    }

    fn issue(&self, order: Order) -> Result<Id> {
        self.access(|map| {
            if map.len() >= 1024 || map.values().filter(|o| o.owner == order.owner).count() >= 16 {
                return Err(ApiError::BadRequest(
                    "Закройте предыдущие поручения Human".into(),
                ));
            }
            let id = Id::new();
            map.insert(id, order);
            Ok(id)
        })
    }

    fn checked(&self, id: Id, owner: Id, token: Id, session: &str, read: bool) -> Result<Order> {
        self.access(|map| {
            map.get(&id)
                .filter(|o| {
                    o.owner == owner && o.token == token && o.session == session && o.issued != read
                })
                .cloned()
                .ok_or(ApiError::NotFound)
        })
    }

    // Linearization point after all async checks. Competing callers, revocation
    // and expiry can win until here. A failed write never reopens a read.
    fn consume(&self, id: Id, read: bool) -> Result<()> {
        self.access(|map| {
            let order = map.get_mut(&id).ok_or(ApiError::NotFound)?;
            if order.issued == read {
                return Err(ApiError::NotFound);
            }
            if read {
                order.issued = true;
            } else {
                map.remove(&id);
            }
            Ok(())
        })
    }
}

fn invalid() -> ApiError {
    ApiError::BadRequest("Проверьте заметки, сеанс, поручение и путь результата".into())
}

async fn sources(db: &Db, selected: &[Source], extract: bool) -> Result<Vec<String>> {
    let human = space_of_kind(db, SpaceKind::Human).await?;
    let mut total = 0usize;
    let mut notes = Vec::new();
    for item in selected {
        let n = get_node(db, item.id)
            .await
            .map_err(|_| ApiError::NotFound)?;
        if n.space_id != human.id
            || n.deleted_at.is_some()
            || n.kind != NodeKind::Note
            || n.current_rev != item.rev
        {
            return Err(ApiError::NotFound);
        }
        if extract {
            let (_, text) = node_content(db, n.id, Some(item.rev)).await?;
            total = total.saturating_add(text.len());
            if total > MAX_TEXT {
                return Err(invalid());
            }
            notes.push(agent_view::mask(&text).into_owned());
        }
    }
    Ok(notes)
}

async fn destination(
    st: &AppState,
    p: &Principal,
    h: &HeaderMap,
    owner: Id,
    solution: Option<&str>,
    dest: &str,
) -> Result<scope::MemScope> {
    if dest != "knowledge" && Some(dest) != solution {
        return Err(ApiError::NotFound);
    }
    let sc = scope::space_scope(st, p, h, dest, Mode::Write).await?;
    if sc.owner != owner || !matches!(sc.space.kind, SpaceKind::Solution | SpaceKind::Knowledge) {
        return Err(ApiError::NotFound);
    }
    Ok(sc)
}

async fn human(st: &AppState, p: &Principal, h: &HeaderMap, action: Request) -> Result<Value> {
    if !p.is_human() {
        return Err(ApiError::NotFound);
    }
    let owner = target_user(st, p, h).await?.id;
    if p.is_admin() && target_user(st, p, &HeaderMap::new()).await?.id != owner {
        return Err(ApiError::NotFound);
    }
    let ledger = &st.assignments;
    match action {
        Request::Issue { session, sources: selected, destination: dest, path, instruction } => {
            let mut ids = HashSet::new();
            if !(1..=8).contains(&selected.len())
                || selected.iter().any(|s| s.rev < 1 || !ids.insert(s.id))
                || instruction.trim().is_empty()
                || instruction.len() > 4096
                || path.len() > 1024
            {
                return Err(invalid());
            }
            let path = NodePath::parse(&path).map_err(|_| invalid())?;
            if is_project_rules_path(path.as_str()) {
                return Err(invalid());
            }
            super::secrets::reject(&instruction, None)?;
            super::secrets::reject(path.as_str(), None)?;
            let db = st.users.get(owner).await?;
            let s = get_session(&db, &session).await?
                .filter(|s| s.ended_at.is_none())
                .ok_or(ApiError::NotFound)?;
            let token = s.token_id.ok_or(ApiError::NotFound)?;
            let sc = destination(st, p, h, owner, s.solution_guid.as_deref(), &dest).await?;
            sources(&db, &selected, false).await?;
            let id = ledger.issue(Order {
                owner, token, session, started: s.started_at, solution: s.solution_guid,
                sources: selected, destination: dest, space: sc.space.id, path: path.as_str().to_owned(),
                instruction, until: Instant::now() + TTL, issued: false,
            })?;
            Ok(json!({"id":id,"expires_in":TTL.as_secs()}))
        }
        Request::Revoke { id } => ledger.access(|map| {
            if map.get(&id).is_none_or(|o| o.owner != owner) {
                return Err(ApiError::NotFound);
            }
            map.remove(&id);
            Ok(json!({"revoked":true}))
        }),
        Request::List {} => ledger.access(|map| {
            let rows: Vec<_> = map.iter().filter(|(_, o)| o.owner == owner).map(|(id, o)| {
                json!({
                    "id":id,"session":o.session,"sources":o.sources,"destination":o.destination,
                    "path":o.path,"expires_in":o.until.saturating_duration_since(Instant::now()).as_secs(),
                    "read":o.issued
                })
            }).collect();
            Ok(json!({"assignments":rows}))
        }),
        _ => Err(ApiError::NotFound),
    }
}

async fn agent(
    st: &AppState,
    p: &Principal,
    h: &HeaderMap,
    id: Id,
    content: Option<String>,
) -> Result<Value> {
    let owner = p.bound_user().ok_or(ApiError::NotFound)?;
    let token = p.token_id().ok_or(ApiError::NotFound)?;
    if h.get_all("x-zam-session").iter().count() != 1 {
        return Err(ApiError::NotFound);
    }
    let req = sessions::request_session(st, p, h, None, None)
        .await?
        .ok_or(ApiError::NotFound)?;
    let read = content.is_none();
    let order = st
        .assignments
        .checked(id, owner, token, &req.touch.id, read)?;
    let s = get_session(&req.db, &order.session)
        .await?
        .ok_or(ApiError::NotFound)?;
    if s.token_id != Some(token)
        || s.ended_at.is_some()
        || s.started_at != order.started
        || s.solution_guid != order.solution
    {
        return Err(ApiError::NotFound);
    }
    sessions::session_in_scope(st, p, &s).await?;
    let sc = destination(
        st,
        p,
        h,
        owner,
        s.solution_guid.as_deref(),
        &order.destination,
    )
    .await?;
    if sc.space.id != order.space {
        return Err(ApiError::NotFound);
    }
    let notes = sources(&req.db, &order.sources, read).await?;
    if let Some(content) = content {
        if content.trim().is_empty() || content.len() > MAX_TEXT {
            return Err(invalid());
        }
        super::secrets::reject(&content, None)?;
        let note = NoteReq {
            path: NodePath::parse(&order.path)?,
            content,
            l0: None,
            message: Some("Поручение владельца".into()),
            key: None,
        };
        st.assignments.consume(id, false)?;
        let (node, _, _) = create_note_in(st, p, h, &sc, note).await?;
        Ok(json!({"id":node.id,"rev":node.current_rev}))
    } else {
        st.assignments.consume(id, true)?;
        Ok(json!({"instruction":order.instruction,"notes":notes}))
    }
}

pub(super) async fn handle(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<Response> {
    let data = match json_body(body).map_err(|_| invalid())? {
        Request::Read { id } => agent(&st, &p, &h, id, None).await?,
        Request::Complete { id, content } => agent(&st, &p, &h, id, Some(content)).await?,
        action => human(&st, &p, &h, action).await?,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_assignments_never_allow_read_or_write() {
        let ledger = Assignments::default();
        for issued in [true, false] {
            let owner = Id::new();
            let token = Id::new();
            let order = Order {
                owner,
                token,
                session: "test".into(),
                started: jiff::Timestamp::now(),
                solution: None,
                sources: vec![],
                destination: "knowledge".into(),
                space: Id::new(),
                path: "Report".into(),
                instruction: "Summarize".into(),
                until: Instant::now(),
                issued,
            };
            let id = ledger.issue(order).unwrap();
            assert!(ledger.checked(id, owner, token, "test", !issued).is_err());
            assert!(ledger.consume(id, !issued).is_err());
            assert!(ledger.0.lock().unwrap().is_empty());
        }
    }
}
