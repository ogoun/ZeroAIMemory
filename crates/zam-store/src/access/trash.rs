//! The registry owns the decision. Hide the space first on deletion and expose
//! it last on restore. A crash between commits can only leave a space hidden.
use super::{SOLUTION_COLS, solution_row};
use crate::{Db, SolutionInfo, StoreError, SystemStore, system::audit_tx, time::fmt_ts};
use rusqlite::{OptionalExtension, params};
use zam_core::{Id, SolutionGuid};

async fn mark(db: &Db, info: &SolutionInfo, hidden: bool) -> Result<(), StoreError> {
    let (space, guid) = (info.space_id, info.guid.clone());
    db.write(move |tx| {
        let when = hidden.then(|| fmt_ts(crate::time::now()));
        let n = tx.execute(
            "UPDATE spaces SET archived_at = ?3 WHERE id = ?1 AND solution_guid = ?2 AND kind = 'solution'",
            params![space, guid, when],
        )?;
        if n != 1 {return Err(StoreError::NotFound);}
        Ok(())
    }).await
}

impl SystemStore {
    /// Deleted solutions for a single owner or the administrator.
    pub async fn solution_trash(
        &self,
        owner: Option<Id>,
    ) -> Result<Vec<(SolutionInfo, String)>, StoreError> {
        self.db
            .read(move |c| {
                let mut s = c.prepare(&format!(
                    "SELECT {SOLUTION_COLS}, archived_at FROM solutions
                WHERE archived_at IS NOT NULL AND (?1 IS NULL OR owner_id = ?1)
                ORDER BY archived_at DESC, guid"
                ))?;
                let rows = s.query_map([owner], |r| Ok((solution_row(r)?, r.get(5)?)))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Check the persisted state before granting access to the owner's database.
    pub async fn solution_for_trash(
        &self,
        guid: &SolutionGuid,
        restoring: bool,
    ) -> Result<SolutionInfo, StoreError> {
        let guid = guid.clone();
        self.db.read(move |c| {
            c.query_row(&format!("SELECT {SOLUTION_COLS} FROM solutions WHERE guid = ?1 AND (archived_at IS NOT NULL) = ?2"),
                params![guid, restoring], solution_row).optional()?.ok_or(StoreError::NotFound)
        }).await
    }

    async fn record_trash(
        &self,
        info: &SolutionInfo,
        hidden: bool,
        actor: &str,
    ) -> Result<(), StoreError> {
        let (info, actor) = (info.clone(), actor.to_owned());
        self.db
            .write(move |tx| {
                let when = hidden.then(|| fmt_ts(crate::time::now()));
                let n = tx.execute(
                    "UPDATE solutions SET archived_at = ?5
                WHERE guid = ?1 AND owner_id = ?2 AND space_id = ?3 AND name = ?4
                  AND (archived_at IS NULL) = (?5 IS NOT NULL)",
                    params![info.guid, info.owner_id, info.space_id, info.name, when],
                )?;
                if n != 1 {
                    return Err(StoreError::Conflict("project changed".into()));
                }
                let event = if hidden {
                    "solution.trash"
                } else {
                    "solution.restore"
                };
                audit_tx(
                    tx,
                    &actor,
                    Some(info.owner_id),
                    event,
                    Some(info.guid.as_str()),
                    None,
                    &serde_json::json!({}),
                )?;
                Ok(())
            })
            .await
    }

    /// Caller serializes transitions. A dropped client must not cancel the second commit.
    pub async fn set_solution_trashed(
        &self,
        db: &Db,
        info: &SolutionInfo,
        hidden: bool,
        actor: &str,
    ) -> Result<(), StoreError> {
        if hidden {
            mark(db, info, true).await?;
            if let Err(e) = self.record_trash(info, true, actor).await {
                if self.get_solution(&info.guid).await?.is_some() {
                    mark(db, info, false).await?;
                }
                return Err(e);
            }
        } else {
            self.record_trash(info, false, actor).await?;
            if let Err(e) = mark(db, info, false).await {
                self.record_trash(info, true, actor).await?;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Run before legacy registration. Both a crash and a restored user backup can
    /// leave one side out of date. Only reconcile exact owner, space and GUID matches.
    pub(crate) async fn reconcile_solution_trash(
        &self,
        db: &Db,
        owner: Id,
    ) -> Result<(), StoreError> {
        let rows = db.read(|c| {
            let mut s = c.prepare("SELECT id,solution_guid,archived_at IS NOT NULL FROM spaces WHERE kind='solution'")?;
            let rows=s.query_map([], |r| Ok((r.get::<_,Id>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,bool>(2)?)))?;
            Ok(rows.collect::<Result<Vec<_>,_>>()?)
        }).await?;
        let changes=self.db.read(move |c| {
            let mut s=c.prepare(&format!("SELECT {SOLUTION_COLS} FROM solutions WHERE owner_id=?1 AND space_id=?2 AND guid=?3 AND (archived_at IS NULL)=?4"))?;
            let mut changes=Vec::new();
            for (id,guid,hidden) in rows {
                if let Some(info)=s.query_row(params![owner,id,guid,hidden],solution_row).optional()? {
                    changes.push((info,!hidden));
                }
            }
            Ok(changes)
        }).await?;
        for (info, hidden) in changes {
            mark(db, &info, hidden).await?;
        }
        Ok(())
    }
}
