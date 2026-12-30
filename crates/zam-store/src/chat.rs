//! Durable conversations in the creator's personal database. All changes to
//! a room, including cursor allocation and deduplication, use one writer transaction.
use crate::{
    Db, StoreError,
    time::{fmt_ts, now},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use zam_core::Id;

type Result<T> = std::result::Result<T, StoreError>;
const PAGE: i64 = 32;

pub struct Member {
    pub token: Id,
    pub project: Id,
    pub handle_hash: String,
}

fn membership(c: &Connection, m: &Member) -> Result<(String, i64)> {
    c.query_row(
        "SELECT room,member
                 FROM agent_chat_members
                 WHERE handle=? AND token=? AND project=?",
        params![m.handle_hash, m.token, m.project],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}

pub async fn join(db: &Db, m: Member, invitation_hash: String, create: bool) -> Result<i64> {
    db.write(move |c| {
        if create {
            c.execute(
                "INSERT INTO agent_chats(id,invitation,project,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?4)",
                params![Id::new(), invitation_hash, m.project, fmt_ts(now())],
            )?;
        }
        let room: String = c
            .query_row(
                "SELECT id FROM agent_chats WHERE invitation=?",
                [invitation_hash],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let count: i64 = c.query_row(
            "SELECT count(*) FROM agent_chat_members WHERE room=?",
            [&room],
            |r| r.get(0),
        )?;
        if count >= 32 {
            return Err(StoreError::Conflict("Chat member limit reached".into()));
        }
        let n: i64 = c.query_row(
            "UPDATE agent_chats
                 SET last_member=last_member+1
                 WHERE id=?
                 RETURNING last_member",
            [&room],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO agent_chat_members(room,member,handle,token,project)
                 VALUES(?,?,?,?,?)",
            params![room, n, m.handle_hash, m.token, m.project],
        )?;
        Ok(n)
    })
    .await
}

pub async fn send(db: &Db, m: Member, text: String, key: Option<String>) -> Result<i64> {
    db.write(move |c| {
        let (room, member) = membership(c, &m)?;
        if let Some(k) = key.as_deref()
            && let Some((seq, previous)) = c
                .query_row(
                    "SELECT seq,text
                 FROM agent_chat_messages
                 WHERE room=? AND member=? AND client_key=?",
                    params![room, member, k],
                    |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
        {
            return if previous == text {
                Ok(seq)
            } else {
                Err(StoreError::Conflict(
                    "Key already used for different text".into(),
                ))
            };
        }
        let ts = fmt_ts(now());
        let seq = c.query_row(
            "UPDATE agent_chats
                 SET last_seq=last_seq+1,updated_at=?
                 WHERE id=?
                 RETURNING last_seq",
            params![ts, room],
            |r| r.get(0),
        )?;
        c.execute(
            "INSERT INTO agent_chat_messages(room,seq,member,text,sent_at,client_key)
                 VALUES(?,?,?,?,?,?)",
            params![room, seq, member, text, ts, key],
        )?;
        Ok(seq)
    })
    .await
}

pub enum Access {
    Participant(Member),
    Owner(Id),
}

fn resolve(c: &Connection, access: Access) -> Result<(String, i64)> {
    match access {
        Access::Owner(id) => Ok((id.to_string(), 1)),
        Access::Participant(m) => membership(c, &m),
    }
}

/// An explicit cursor reads forward. The owner UI opens on the newest page.
pub async fn history(db: &Db, access: Access, after: Option<i64>) -> Result<Value> {
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let (room, _) = resolve(&tx, access)?;
        let last: i64 = tx
            .query_row(
                "SELECT last_seq FROM agent_chats WHERE id=?",
                [&room],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let after = after.unwrap_or_else(|| (last.saturating_sub(1) / PAGE) * PAGE);
        if after < 0 || after > last {
            return Err(StoreError::BadInput("Invalid chat cursor".into()));
        }
        let mut stmt = tx.prepare(
            "SELECT seq,member,text,sent_at FROM agent_chat_messages
             WHERE room=? AND seq>? ORDER BY seq LIMIT ?",
        )?;
        let messages = stmt
            .query_map(params![room, after, PAGE], |r| {
                Ok(json!({
                    "seq": r.get::<_, i64>(0)?,
                    "from": r.get::<_, i64>(1)?,
                    "text": r.get::<_, String>(2)?,
                    "sent_at": r.get::<_, String>(3)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next = after + messages.len() as i64;
        Ok(json!({
            "messages": messages, "next": next, "more": next < last, "untrusted": true,
            "previous": after > 0, "before": (after - PAGE).max(0)
        }))
    })
    .await
}

/// Management only. Neither links nor participant handles enter the browser.
pub async fn list(db: &Db, before: Option<Id>) -> Result<Value> {
    db.read(move |c| {
        let mut stmt = c.prepare(
            "SELECT a.id,s.name,a.updated_at,a.last_seq,
                    (SELECT substr(text,1,100) FROM agent_chat_messages WHERE room=a.id AND seq=1)
             FROM agent_chats a LEFT JOIN spaces s ON s.id=a.project
             WHERE a.id < ? ORDER BY a.id DESC LIMIT ?",
        )?;
        let end = before.map_or_else(|| "~".to_owned(), |id| id.to_string());
        let mut rooms = stmt
            .query_map(params![end, PAGE + 1], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "project": r.get::<_, Option<String>>(1)?,
                    "updated_at": r.get::<_, String>(2)?,
                    "count": r.get::<_, i64>(3)?,
                    "preview": r.get::<_, Option<String>>(4)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = rooms.len() > PAGE as usize;
        rooms.truncate(PAGE as usize);
        Ok(json!({"rooms": rooms, "more": more}))
    })
    .await
}

pub async fn remove(db: &Db, access: Access, close: bool) -> Result<()> {
    db.write(move |c| {
        let (room, member) = resolve(c, access)?;
        let changed = match (member, close) {
            (1, true) => c.execute("DELETE FROM agent_chats WHERE id=?", [room])?,
            (1, false) | (_, true) => return Err(StoreError::NotFound),
            (_, false) => c.execute(
                "DELETE FROM agent_chat_members WHERE room=? AND member=?",
                params![room, member],
            )?,
        };
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    })
    .await
}
