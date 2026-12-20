//! Opt-in per-file reflection. Local drafts use the existing Tidy model,
//! accounting, shutdown and night-window controls.
pub(crate) mod audit;
pub(crate) mod edits;
use super::{
    exec::{self, Payload, PayloadItem, RunKey},
    night::NightCtx,
};
use crate::{api::scope, app::AppState};
use serde_json::json;
use zam_core::{Id, space::is_project_rules_path};
use zam_store::{
    Db, SpaceKind, StoreError, get_space, node_content,
    nodes::reflection::{self as jobs, Decision, Job, Mode},
};

pub fn rule(kind: SpaceKind, path: &str) -> bool {
    kind == SpaceKind::Rules || (kind == SpaceKind::Solution && is_project_rules_path(path))
}

pub async fn allowed(st: &AppState, is_rule: bool) -> Result<bool, StoreError> {
    Ok(!is_rule
        || st
            .system
            .get_setting::<bool>(scope::RULES_AGENT_WRITE)
            .await?
            .unwrap_or(false))
}

pub fn bounded(st: &AppState, decision: Decision) -> Decision {
    if matches!(&decision,Decision::Apply{content,..} if content.len()>st.cfg.limits.note_max_bytes)
    {
        return Decision::Invalid;
    }
    decision
}

async fn draft(
    ctx: &NightCtx,
    user: Id,
    db: &Db,
    job: &Job,
    run: RunKey,
) -> Result<Decision, StoreError> {
    let id = job.node.id;
    let st = ctx.st();
    let space = get_space(db, job.node.space_id)
        .await?
        .ok_or(StoreError::NotFound)?;
    let rule = rule(space.kind, &job.node.path);
    let source = node_content(db, id, Some(job.node.current_rev)).await?.1;
    if !edits::safe_source(&source) {
        return Ok(Decision::Invalid);
    }
    let mut draft = if rule {
        json!(edits::rule_draft(&source))
    } else {
        serde_json::Value::Null
    };
    let mut completed = 0;
    if let Some((count, saved)) = &job.progress {
        let Ok(plan) = serde_json::from_str::<edits::Plan>(saved) else {
            return Ok(Decision::Invalid);
        };
        // Validate again after a restart, including current edit policy and size limits.
        let checked = bounded(st, edits::check(&source, rule, &plan, None));
        if !matches!(checked, Decision::Keep | Decision::Apply { .. }) {
            return Ok(checked);
        }
        draft = json!(plan);
        completed = *count;
    }
    let mut decision = Decision::Keep;
    for pass in completed..job.schedule.iterations {
        if ctx.stopping() || !allowed(st, rule).await? {
            return Ok(Decision::Unavailable);
        }
        jobs::current(db, id, job.lease, None).await?;
        let payload = Payload {
            instruction: edits::INSTRUCTION.into(),
            schema: edits::SCHEMA.into(),
            items: vec![PayloadItem {
                n: 1,
                text: json!({"source":source,"draft":draft,"rule":rule}).to_string(),
            }],
        };
        let Ok(reply) = exec::run_reflection(ctx, user, run, payload).await else {
            return Ok(Decision::Unavailable);
        };
        if !reply.dropped.is_empty() || reply.json.to_string().len() > 128 * 1024 {
            return Ok(Decision::Invalid);
        }
        let Ok(plan) = serde_json::from_value::<edits::Plan>(reply.json) else {
            return Ok(Decision::Invalid);
        };
        decision = bounded(st, edits::check(&source, rule, &plan, None));
        if !matches!(decision, Decision::Keep | Decision::Apply { .. }) {
            return Ok(decision);
        }
        draft = json!(plan);
        if pass + 1 < job.schedule.iterations {
            if !allowed(st, rule).await? {
                return Ok(Decision::Unavailable);
            }
            jobs::checkpoint(db, id, job.lease, pass + 1, draft.to_string()).await?;
        }
    }
    if ctx.stopping() || !allowed(st, rule).await? {
        return Ok(Decision::Unavailable);
    }
    if job.schedule.mode == Mode::Review && matches!(decision, Decision::Apply { .. }) {
        return Ok(Decision::Review(draft.to_string()));
    }
    Ok(decision)
}

pub async fn execute(
    ctx: &NightCtx,
    user: Id,
    db: &Db,
    job: Job,
    run: RunKey,
) -> Result<(), StoreError> {
    let result = draft(ctx, user, db, &job, run).await;
    let (decision, failure) = match result {
        Ok(d) => (d, None),
        Err(e) => (Decision::Unavailable, Some(e)),
    };
    jobs::finish(db, job.node.id, job.lease, None, decision).await?;
    if let Some(e) = failure {
        return Err(e);
    }
    Ok(())
}

pub async fn night(
    ctx: &NightCtx,
    user: Id,
    db: &Db,
    run: RunKey,
    until: jiff::Timestamp,
) -> Result<(), StoreError> {
    for id in jobs::due(db, None, None).await? {
        if ctx.stopping() || zam_store::time::now() >= until {
            break;
        }
        match jobs::claim(db, id, None, None).await {
            Ok(Some(job)) => {
                if execute(ctx, user, db, job, run).await.is_err() {
                    tracing::warn!(%user,%id,"проверка заметки прервана");
                }
            }
            Ok(None) | Err(StoreError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
