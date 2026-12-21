//! Per-note reflection jobs. Never store source text in the queue. A pending
//! review contains only the proposed edits and the revision they refer to.
use super::{
    Attribution, AuthorKind, Node,
    revise::{commit_text, live_note},
};
use crate::{
    Db, StoreError,
    time::{fmt_ts, now, ts_at, ts_opt},
};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use zam_core::Id;

type Result<T> = std::result::Result<T, StoreError>;
const LEASE_MINUTES: i64 = 20;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Agent,
    Review,
    Local,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Review => "review",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub mode: Mode,
    pub period_days: u16,
    pub iterations: u8,
    pub token_id: Option<Id>,
}

#[derive(Serialize)]
pub struct Status {
    pub schedule: Schedule,
    pub next_at: Timestamp,
    pub last_at: Option<Timestamp>,
    pub outcome: String,
    pub running: bool,
    pub awaiting_review: bool,
    pub completed: u8,
}

pub struct Job {
    pub node: Node,
    pub lease: Id,
    pub schedule: Schedule,
    pub plan: Option<String>,
    /// Validated local draft. Never serialize it in status or agent responses.
    pub progress: Option<(u8, String)>,
}

fn status(c: &Connection, id: Id, at: Timestamp) -> Result<Option<Status>> {
    Ok(c.query_row("SELECT mode,period_days,iterations,token_id,next_at,last_at,outcome,lease_until,plan IS NOT NULL,completed
        FROM reflection_jobs WHERE node_id=?1",[id],|r|{
        let mode=match r.get::<_,String>(0)?.as_str() {
            "agent"=>Mode::Agent,"review"=>Mode::Review,"local"=>Mode::Local,
            _=>return Err(rusqlite::Error::InvalidQuery)
        };
        Ok(Status{schedule:Schedule{mode,period_days:r.get(1)?,iterations:r.get(2)?,token_id:r.get(3)?},
            next_at:ts_at(r,4)?,last_at:ts_opt(r,5)?,outcome:r.get(6)?,
            running:ts_opt(r,7)?.is_some_and(|until|until>at),awaiting_review:r.get(8)?,completed:r.get(9)?})
    }).optional()?)
}

fn eligible(c: &Connection, id: Id) -> Result<Node> {
    let node = live_note(c, id)?;
    let allowed: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM spaces WHERE id=?1
        AND archived_at IS NULL AND kind IN ('knowledge','solution','rules'))",
        [node.space_id],
        |r| r.get(0),
    )?;
    if !allowed {
        return Err(StoreError::NotFound);
    }
    Ok(node)
}

pub async fn get(db: &Db, id: Id) -> Result<Option<Status>> {
    db.read(move |c| status(c, id, now())).await
}

/// Changing any option cancels the lease and discards a pending review.
pub async fn set(db: &Db, id: Id, space: Id, rev: i64, setting: Option<Schedule>) -> Result<()> {
    db.write(move|c|{
        let node=eligible(c,id)?;
        if node.space_id!=space{return Err(StoreError::NotFound);}
        if node.current_rev!=rev{return Err(StoreError::StaleRevision{expected:rev,current:node.current_rev});}
        if setting.is_some() && node.marked_untrusted() {
            return Err(StoreError::BadInput("Саморефлексия недоступна для заметок с меткой tainted".into()));
        }
        c.execute("DELETE FROM reflection_jobs WHERE node_id=?1",[id])?;
        if let Some(s)=setting{
            if !(1..=365).contains(&s.period_days) || !(1..=5).contains(&s.iterations)
                || (s.mode==Mode::Local)!=s.token_id.is_none()
                || (s.mode==Mode::Review && s.iterations<2) {
                return Err(StoreError::BadInput("Проверьте период, число шагов и токен исполнителя".into()));
            }
            c.execute("INSERT INTO reflection_jobs(node_id,space_id,path,mode,period_days,iterations,token_id,next_at)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![id,space,node.path,s.mode.name(),s.period_days,s.iterations,s.token_id,fmt_ts(now())])?;
        }
        Ok(())
    }).await
}

/// Only personal, non-archived rule scopes. No access to other user databases.
pub async fn rule_spaces(db: &Db) -> Result<Vec<Id>> {
    db.read(|c| {
        let mut stmt = c.prepare(
            "SELECT id FROM spaces WHERE archived_at IS NULL
            AND kind IN ('rules','solution') ORDER BY id",
        )?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    })
    .await
}

/// The local model cannot claim the agent's review step. No content or paths here.
pub async fn due(db: &Db, token: Option<Id>, space: Option<Id>) -> Result<Vec<Id>> {
    db.read(move |c|{
        let mut stmt=c.prepare("SELECT j.node_id FROM reflection_jobs j JOIN spaces s ON s.id=j.space_id
            WHERE s.archived_at IS NULL AND j.next_at<=?1 AND (j.lease_until IS NULL OR j.lease_until<=?1)
              AND (?3 IS NULL OR j.space_id=?3)
              AND ((?2 IS NULL AND j.mode!='agent' AND j.plan IS NULL)
                 OR (?2 IS NOT NULL AND j.token_id=?2 AND (j.mode='agent' OR j.plan IS NOT NULL)))
            ORDER BY j.next_at,j.node_id LIMIT 32")?;
        Ok(stmt.query_map(params![fmt_ts(now()),token,space],|r|r.get(0))?.collect::<rusqlite::Result<Vec<Id>>>()?)
    }).await
}

pub async fn claim(db: &Db, id: Id, space: Option<Id>, token: Option<Id>) -> Result<Option<Job>> {
    db.write(move |c| {
        let at = now();
        let Some(s) = status(c, id, at)? else {
            return Ok(None);
        };
        let actor = if s.schedule.mode == Mode::Agent || s.awaiting_review {
            s.schedule.token_id
        } else {
            None
        };
        if s.running || s.next_at > at || actor != token {
            return Ok(None);
        }
        let node = eligible(c, id)?;
        if space.is_some_and(|space| space != node.space_id) {
            return Ok(None);
        }
        // Older schedules and notes retagged since scheduling must not reach
        // either model. Discard any drafts and make room in the bounded due queue.
        if node.marked_untrusted() {
            let next = at
                .checked_add(SignedDuration::from_hours(
                    i64::from(s.schedule.period_days) * 24,
                ))
                .unwrap_or(at);
            clear(c, id, "invalid", at, next)?;
            return Ok(None);
        }
        let (base, plan, working): (Option<i64>, Option<String>, Option<String>) = c.query_row(
            "SELECT base_rev,plan,working_plan FROM reflection_jobs
             WHERE node_id=?1 AND space_id=?2 AND path=?3",
            params![id, node.space_id, node.path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if (plan.is_some() || working.is_some()) && base != Some(node.current_rev) {
            clear(c, id, "stale", at, at)?;
            return Ok(None);
        }
        let lease = Id::new();
        let until = at
            .checked_add(SignedDuration::from_mins(LEASE_MINUTES))
            .unwrap_or(at);
        c.execute(
            "UPDATE reflection_jobs SET lease=?2,lease_until=?3,base_rev=?4 WHERE node_id=?1",
            params![id, lease, fmt_ts(until), node.current_rev],
        )?;
        Ok(Some(Job {
            node,
            lease,
            schedule: s.schedule,
            plan,
            progress: working.map(|p| (s.completed, p)),
        }))
    })
    .await
}

/// Re-check authorization and revision before every model dispatch and vote.
pub async fn current(db: &Db, id: Id, lease: Id, token: Option<Id>) -> Result<Job> {
    db.read(move |c| {
        let s = status(c, id, now())?.ok_or(StoreError::NotFound)?;
        let actor = if s.schedule.mode == Mode::Agent || s.awaiting_review {
            s.schedule.token_id
        } else {
            None
        };
        if !s.running || actor != token {
            return Err(StoreError::NotFound);
        }
        let node = eligible(c, id)?;
        if node.marked_untrusted() {
            return Err(StoreError::NotFound);
        }
        let plan = c
            .query_row(
                "SELECT plan FROM reflection_jobs WHERE node_id=?1 AND lease=?2 AND space_id=?3
             AND path=?4 AND base_rev=?5",
                params![id, lease, node.space_id, node.path, node.current_rev],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        Ok(Job {
            node,
            lease,
            schedule: s.schedule,
            plan,
            progress: None,
        })
    })
    .await
}

/// Advance exactly one local pass under the current lease. The final pass
/// goes directly through finish, in the same transaction as the decision.
pub async fn checkpoint(db: &Db, id: Id, lease: Id, completed: u8, draft: String) -> Result<()> {
    if draft.is_empty() || draft.len() > 128 * 1024 {
        return Err(StoreError::BadInput("Недопустимый размер черновика".into()));
    }
    db.write(move |c| {
        let node = eligible(c, id)?;
        if node.marked_untrusted() {
            return Err(StoreError::NotFound);
        }
        let changed = c.execute(
            "UPDATE reflection_jobs SET completed=?3,working_plan=?4
             WHERE node_id=?1 AND lease=?2 AND lease_until>?5
             AND space_id=?6 AND path=?7 AND base_rev=?8 AND mode!='agent' AND plan IS NULL
             AND completed+1=?3 AND ?3<iterations",
            params![
                id,
                lease,
                completed,
                draft,
                fmt_ts(now()),
                node.space_id,
                node.path,
                node.current_rev
            ],
        )?;
        if changed != 1 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    })
    .await
}

fn clear(c: &Connection, id: Id, outcome: &str, at: Timestamp, next: Timestamp) -> Result<()> {
    c.execute("UPDATE reflection_jobs SET outcome=?2,last_at=?3,next_at=?4,plan=NULL,base_rev=NULL,lease=NULL,lease_until=NULL,completed=0,working_plan=NULL WHERE node_id=?1",
        params![id,outcome,fmt_ts(at),fmt_ts(next)])?;
    Ok(())
}

pub enum Decision {
    Review(String),
    Apply { content: String, reason: String },
    Keep,
    Rejected,
    MissingEvidence,
    Unavailable,
    Invalid,
}

/// Consume a lease and advance the schedule in the same commit as the note.
/// A matching lease is mandatory even for a refusal or a retry.
pub async fn finish(
    db: &Db,
    id: Id,
    lease: Id,
    token: Option<Id>,
    decision: Decision,
) -> Result<&'static str> {
    db.write(move |c|{
        let at=now();
        let s=status(c,id,at)?.ok_or(StoreError::NotFound)?;
        let actor=if s.schedule.mode==Mode::Agent || s.awaiting_review {s.schedule.token_id} else {None};
        if !s.running || actor!=token {return Err(StoreError::NotFound);}
        let node=eligible(c,id)?;
        let base:i64=c.query_row("SELECT base_rev FROM reflection_jobs WHERE node_id=?1 AND lease=?2
           AND space_id=?3 AND path=?4",params![id,lease,node.space_id,node.path],|r|r.get(0)).optional()?.ok_or(StoreError::NotFound)?;
        if node.current_rev!=base {
            clear(c,id,"stale",at,at)?;
            return Ok("stale");
        }
        // Also cover leases issued before upgrading.
        let decision=if node.marked_untrusted(){Decision::Invalid}else{decision};
        let outcome=match decision{
            Decision::Review(plan)=>{
                if token.is_some() || s.schedule.mode!=Mode::Review || plan.len()>128*1024 || plan.is_empty(){
                    return Err(StoreError::BadInput("Некорректный план проверки".into()));
                }
                c.execute("UPDATE reflection_jobs SET plan=?2,lease=NULL,lease_until=NULL,outcome='review',last_at=?3,completed=0,working_plan=NULL WHERE node_id=?1",
                    params![id,plan,fmt_ts(at)])?;
                return Ok("review");
            }
            Decision::Apply{content,reason}=>{
                if s.schedule.mode==Mode::Review && token.is_none(){return Err(StoreError::NotFound);}
                let mut a=Attribution::new(if token.is_some(){AuthorKind::Agent}else{AuthorKind::System});
                a.token_id=token;
                a.message=Some(format!("Саморефлексия r{base}. {}",reason.chars().take(240).collect::<String>()));
                let changed=commit_text(c,node,&content,None,&a)?;
                if changed.current_rev==base {"unchanged"} else {"applied"}
            }
            Decision::Keep=>"unchanged",
            Decision::Rejected=>"rejected",
            Decision::MissingEvidence=>"missing_evidence",
            Decision::Unavailable=>"unavailable",
            Decision::Invalid=>"invalid",
        };
        let hours=if outcome=="unavailable" {1} else {i64::from(s.schedule.period_days)*24};
        let next=at.checked_add(SignedDuration::from_hours(hours)).unwrap_or(at);
        if outcome=="unavailable" {
            c.execute("UPDATE reflection_jobs SET outcome=?2,last_at=?3,next_at=?4,lease=NULL,lease_until=NULL WHERE node_id=?1",
                params![id,outcome,fmt_ts(at),fmt_ts(next)])?;
        } else {
            clear(c,id,outcome,at,next)?;
        }
        Ok(outcome)
    }).await
}
