//! Owner schedules one file, one token can work its queue. No bearer can
//! configure schedules, choose a destination or replace a plan in a vote.
use super::{json_body, scope};
use crate::{
    app::AppState,
    auth::{Principal, target_user},
    error::ApiError,
    works::{
        exec::RunKey,
        reflection::{self, edits},
    },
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
use zam_core::Id;
use zam_store::{
    Access, NodeKind, SpaceKind, StoreError, node_content,
    nodes::reflection::{self as jobs, Decision, Mode, Schedule},
};

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status {
        id: Id,
    },
    Set {
        id: Id,
        rev: i64,
        schedule: Schedule,
    },
    Disable {
        id: Id,
        rev: i64,
    },
    Run {
        id: Id,
    },
    Next {},
    Submit {
        id: Id,
        lease: Id,
        result: Value,
    },
}

fn invalid() -> ApiError {
    ApiError::BadRequest("Проверьте расписание, доступ к правилам и токен исполнителя".into())
}

async fn checked(st: &AppState, p: &Principal, h: &HeaderMap, id: Id) -> Result<scope::NodeScope> {
    let s = scope::node_scope(st, p, h, &id.to_string(), scope::Mode::Write).await?;
    if s.owner != s.user.id
        || s.node.deleted_at.is_some()
        || s.node.kind != NodeKind::Note
        || s.space.kind == SpaceKind::Human
    {
        return Err(ApiError::NotFound);
    }
    Ok(s)
}

async fn owner(st: &AppState, p: &Principal, h: &HeaderMap, request: Request) -> Result<Value> {
    if !p.is_human() {
        return Err(ApiError::NotFound);
    }
    let id = match request {
        Request::Status { id }
        | Request::Set { id, .. }
        | Request::Disable { id, .. }
        | Request::Run { id } => id,
        _ => return Err(ApiError::NotFound),
    };
    let s = checked(st, p, h, id).await?;
    if target_user(st, p, &HeaderMap::new()).await?.id != s.owner {
        return Err(ApiError::NotFound);
    }
    let rule = reflection::rule(s.space.kind, &s.node.path);
    let untrusted = s.node.marked_untrusted();
    let allowed = !untrusted && reflection::allowed(st, rule).await?;
    match request {
        Request::Status { .. } => {}
        Request::Disable { rev, .. } => jobs::set(&s.db, id, s.space.id, rev, None).await?,
        Request::Set { rev, schedule, .. } if allowed => {
            if let Some(token) = schedule.token_id {
                let t = st.system.get_token(token).await?.ok_or_else(invalid)?;
                if t.user_id != s.owner
                    || t.access != Access::Rw
                    || t.revoked_at.is_some()
                    || t.scope.is_some_and(|scope| match s.space.kind {
                        SpaceKind::Solution => !scope
                            .allows_solution(s.space.solution_guid.as_deref().unwrap_or_default()),
                        SpaceKind::Knowledge => !scope.knowledge,
                        SpaceKind::Human => true,
                        SpaceKind::Rules => false,
                    })
                {
                    return Err(invalid());
                }
            }
            jobs::set(&s.db, id, s.space.id, rev, Some(schedule)).await?;
        }
        Request::Run { .. } if allowed => {
            let job = jobs::claim(&s.db, id, Some(s.space.id), None)
                .await?
                .ok_or_else(|| {
                    ApiError::BadRequest("Нет готового локального задания для этого файла".into())
                })?;
            let lease = job.lease;
            let db = s.db.clone();
            let user = s.owner;
            if st
                .night
                .spawn_tracked(move |ctx| async move {
                    if reflection::execute(&ctx, user, &db, job, RunKey::Manual(Id::new()))
                        .await
                        .is_err()
                    {
                        tracing::warn!(%id,"проверка заметки остановлена");
                    }
                })
                .is_err()
            {
                jobs::finish(&s.db, id, lease, None, Decision::Unavailable).await?;
                return Err(ApiError::ShuttingDown { retry_after_s: 5 });
            }
        }
        _ => return Err(invalid()),
    }
    let audit = if rule && !untrusted && matches!(request, Request::Status { .. }) {
        Some(reflection::audit::owner_report(st, &s).await?)
    } else {
        None
    };
    Ok(
        json!({"status":jobs::get(&s.db,id).await?,"rev":s.node.current_rev,"rule":rule,
            "allowed":allowed,"untrusted":untrusted,"audit":audit}),
    )
}

async fn next(st: &AppState, p: &Principal, h: &HeaderMap) -> Result<Value> {
    let token = p.token_id().ok_or(ApiError::NotFound)?;
    let (user, db) = scope::user_db(st, p, h).await?;
    if p.bound_user() != Some(user.id) {
        return Err(ApiError::NotFound);
    }
    for id in jobs::due(&db, Some(token), None).await? {
        let Ok(s) = checked(st, p, h, id).await else {
            continue;
        };
        let Some(job) = jobs::claim(&db, id, Some(s.space.id), Some(token)).await? else {
            continue;
        };
        let source = node_content(&db, id, Some(job.node.current_rev)).await?.1;
        let rule = reflection::rule(s.space.kind, &job.node.path);
        if !edits::safe_source(&source) || !reflection::allowed(st, rule).await? {
            jobs::finish(&db, id, job.lease, Some(token), Decision::Invalid).await?;
            continue;
        }
        let plan = job
            .plan
            .as_deref()
            .map(serde_json::from_str::<edits::Plan>)
            .transpose()
            .map_err(|_| invalid())?;
        let draft = if rule && plan.is_none() {
            edits::rule_draft(&source)
        } else {
            None
        };
        jobs::current(&db, id, job.lease, Some(token)).await?;
        return Ok(
            json!({"job":{"id":id,"lease":job.lease,"rev":job.node.current_rev,
            "iterations":job.schedule.iterations,"source":source,"rule":rule,"plan":plan,"draft":draft,
            "instruction":edits::INSTRUCTION,"schema":edits::SCHEMA}}),
        );
    }
    Ok(json!({"job":null}))
}

async fn submit(
    st: &AppState,
    p: &Principal,
    h: &HeaderMap,
    id: Id,
    lease: Id,
    result: Value,
) -> Result<Value> {
    let token = p.token_id().ok_or(ApiError::NotFound)?;
    let s = checked(st, p, h, id).await?;
    let db = &s.db;
    let job = match jobs::current(db, id, lease, Some(token)).await {
        Ok(job) => job,
        Err(StoreError::NotFound) => {
            // A stale lease can only close the rejected revision.
            return Ok(
                json!({"outcome":jobs::finish(db,id,lease,Some(token),Decision::Invalid).await?}),
            );
        }
        Err(e) => return Err(e.into()),
    };
    let source = node_content(db, id, Some(job.node.current_rev)).await?.1;
    let rule = reflection::rule(s.space.kind, &job.node.path);
    if !reflection::allowed(st, rule).await? {
        return Err(ApiError::NotFound);
    }
    let decision = match (job.schedule.mode, job.plan) {
        (Mode::Review, Some(plan)) => {
            match (serde_json::from_str(&plan), serde_json::from_value(result)) {
                (Ok(plan), Ok(votes)) => edits::check(&source, rule, &plan, Some(votes)),
                _ => Decision::Invalid,
            }
        }
        (Mode::Agent, None) => match serde_json::from_value(result) {
            Ok(plan) => edits::check(&source, rule, &plan, None),
            Err(_) => Decision::Invalid,
        },
        _ => return Err(ApiError::NotFound),
    };
    let outcome = jobs::finish(
        db,
        id,
        lease,
        Some(token),
        reflection::bounded(st, decision),
    )
    .await?;
    Ok(json!({"outcome":outcome}))
}

pub(super) async fn handle(
    State(st): State<AppState>,
    p: Principal,
    h: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<Response> {
    let data = match json_body(body).map_err(|_| invalid())? {
        Request::Next {} => next(&st, &p, &h).await?,
        Request::Submit { id, lease, result } => submit(&st, &p, &h, id, lease, result).await?,
        action => owner(&st, &p, &h, action).await?,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response())
}
