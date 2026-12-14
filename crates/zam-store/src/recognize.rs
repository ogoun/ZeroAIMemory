use rusqlite::{OptionalExtension, params};
use zam_core::Id;

use crate::time::fmt_ts;
use crate::{Db, OcrPageResult, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecognizeJob {
    pub id: Id,
    pub space: Id,
    pub node: Id,
    pub filename: String,
    pub kind: String,
    pub sha256: String,
    pub size: u64,
    pub source: String,
    pub keep_original: bool,
    pub append: bool,
    pub pages_total: u32,
    pub pages_done: u32,
    pub pages_failed: u32,
    pub state: String,
    pub reason: Option<String>,
    pub rev_inserted: Option<i64>,
    pub author_kind: String,
    pub expires_at: Option<String>,
}

pub struct NewRecognizeJob {
    pub id: Id,
    pub space: Id,
    pub node: Id,
    pub created_by: String,
    pub author_kind: String,
    pub filename: String,
    pub kind: String,
    pub sha256: String,
    pub size: u64,
    pub keep_original: bool,
    pub append: bool,
    pub expires_at: String,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecognizeJob> {
    Ok(RecognizeJob {
        id: r.get(0)?,
        space: r.get(1)?,
        node: r.get(2)?,
        filename: r.get(3)?,
        kind: r.get(4)?,
        sha256: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
        source: r.get(7)?,
        keep_original: r.get(8)?,
        append: r.get(9)?,
        pages_total: r.get::<_, i64>(10)?.max(0) as u32,
        pages_done: r.get::<_, i64>(11)?.max(0) as u32,
        pages_failed: r.get::<_, i64>(12)?.max(0) as u32,
        state: r.get(13)?,
        reason: r.get(14)?,
        rev_inserted: r.get(15)?,
        author_kind: r.get(16)?,
        expires_at: r.get(17)?,
    })
}

const SELECT: &str = "SELECT id, space, node, filename, kind, sha256, size, source,
    keep_original, append, pages_total, pages_done, pages_failed, state, reason, rev_inserted,
    author_kind, expires_at FROM recognize_jobs";

pub async fn create_recognize_job(
    db: &Db,
    new: NewRecognizeJob,
) -> Result<RecognizeJob, StoreError> {
    let id = new.id;
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        tx.prepare_cached(
            "INSERT INTO recognize_jobs (id, space, node, created_by, author_kind, filename, kind,
                sha256, size, source, keep_original, append, state, created_at, updated_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'job_dir', ?10, ?11,
                     'queued', ?12, ?12, ?13)",
        )?
        .execute(params![
            id,
            new.space,
            new.node,
            new.created_by,
            new.author_kind,
            new.filename,
            new.kind,
            new.sha256,
            i64::try_from(new.size).unwrap_or(i64::MAX),
            new.keep_original,
            new.append,
            now,
            new.expires_at,
        ])?;
        Ok(())
    })
    .await?;
    recognize_job(db, id).await?.ok_or(StoreError::NotFound)
}

pub async fn recognize_job(db: &Db, id: Id) -> Result<Option<RecognizeJob>, StoreError> {
    db.read(move |c| {
        Ok(c.prepare_cached(&format!("{SELECT} WHERE id = ?1"))?
            .query_row([id], row)
            .optional()?)
    })
    .await
}

pub async fn recognize_jobs(db: &Db, node: Option<Id>) -> Result<Vec<RecognizeJob>, StoreError> {
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "{SELECT} WHERE (?1 IS NULL OR node = ?1) ORDER BY created_at DESC"
        ))?;
        let rows = st.query_map([node], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .await
}

pub async fn claim_recognize_job(db: &Db) -> Result<Option<RecognizeJob>, StoreError> {
    let id = db
        .write(|tx| {
            let id = tx
                .prepare_cached(
                    "SELECT id FROM recognize_jobs WHERE state IN ('queued', 'running')
             ORDER BY created_at LIMIT 1",
                )?
                .query_row([], |r| r.get::<_, Id>(0))
                .optional()?;
            if let Some(id) = id {
                tx.prepare_cached(
                    "UPDATE recognize_jobs SET state = 'running', reason = NULL, updated_at = ?2
                 WHERE id = ?1",
                )?
                .execute(params![id, fmt_ts(crate::time::now())])?;
            }
            Ok(id)
        })
        .await?;
    match id {
        Some(id) => recognize_job(db, id).await,
        None => Ok(None),
    }
}

pub async fn save_recognize_pages(
    db: &Db,
    id: Id,
    fingerprint: &str,
    pages: &[OcrPageResult],
    total: u32,
) -> Result<bool, StoreError> {
    let fingerprint = fingerprint.to_string();
    let pages = pages.to_vec();
    db.write(move |tx| {
        let Some(sha): Option<String> = tx
            .prepare_cached(
                "SELECT sha256 FROM recognize_jobs WHERE id = ?1 AND state = 'running'",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?
        else {
            return Ok(false);
        };
        let now = fmt_ts(crate::time::now());
        for page in &pages {
            let encoded = serde_json::to_vec(&serde_json::json!({"text": page.text}))
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            tx.prepare_cached(
                "INSERT INTO blob_ocr_pages (blob_sha256, ocr_fp, page, state, reason, attempts,
                                             glyphs, confidence, angle, ms, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(blob_sha256, ocr_fp, page) DO UPDATE SET
                   state = excluded.state, reason = excluded.reason, attempts = attempts + 1,
                   glyphs = excluded.glyphs, confidence = excluded.confidence,
                   angle = excluded.angle, ms = excluded.ms, created_at = excluded.created_at",
            )?
            .execute(params![
                sha,
                fingerprint,
                page.no,
                page.state,
                page.reason,
                encoded,
                page.confidence,
                page.angle,
                i64::try_from(page.ms).unwrap_or(i64::MAX),
                now
            ])?;
        }
        tx.prepare_cached(
            "UPDATE recognize_jobs SET pages_total = ?2,
                pages_done = (SELECT count(*) FROM blob_ocr_pages p JOIN recognize_jobs j
                    ON j.sha256 = p.blob_sha256 WHERE j.id = ?1 AND p.ocr_fp = ?3
                    AND p.state IN ('done', 'empty')),
                pages_failed = (SELECT count(*) FROM blob_ocr_pages p JOIN recognize_jobs j
                    ON j.sha256 = p.blob_sha256 WHERE j.id = ?1 AND p.ocr_fp = ?3
                    AND p.state = 'failed'), updated_at = ?4
             WHERE id = ?1 AND state = 'running'",
        )?
        .execute(params![id, total, fingerprint, now])?;
        Ok(true)
    })
    .await
}

pub async fn set_recognize_state(
    db: &Db,
    id: Id,
    state: &str,
    reason: Option<&str>,
) -> Result<(), StoreError> {
    let (state, reason) = (state.to_string(), reason.map(str::to_string));
    db.write(move |tx| {
        tx.prepare_cached(
            "UPDATE recognize_jobs SET state = ?2, reason = ?3, updated_at = ?4 WHERE id = ?1",
        )?
        .execute(params![id, state, reason, fmt_ts(crate::time::now())])?;
        Ok(())
    })
    .await
}

pub async fn mark_recognize_inserted(db: &Db, id: Id, rev: i64) -> Result<(), StoreError> {
    db.write(move |tx| {
        tx.prepare_cached(
            "UPDATE recognize_jobs SET state = 'inserted', rev_inserted = ?2, updated_at = ?3
             WHERE id = ?1",
        )?
        .execute(params![id, rev, fmt_ts(crate::time::now())])?;
        Ok(())
    })
    .await
}

pub async fn cancel_recognize_job(db: &Db, id: Id) -> Result<bool, StoreError> {
    db.write(move |tx| {
        let n = tx
            .prepare_cached(
                "UPDATE recognize_jobs SET state = 'cancelled', updated_at = ?2
             WHERE id = ?1 AND state IN ('queued', 'running', 'ready', 'failed')",
            )?
            .execute(params![id, fmt_ts(crate::time::now())])?;
        Ok(n > 0)
    })
    .await
}

/// Удаляет завершённые задания после `expires_at`; активные `queued`/`running` не затрагиваются.
pub async fn cleanup_recognize_jobs(db: &Db) -> Result<Vec<Id>, StoreError> {
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        tx.prepare_cached(
            "UPDATE recognize_jobs SET state = 'expired', reason = 'result_ttl', updated_at = ?2
             WHERE expires_at <= ?1 AND state IN ('ready', 'failed', 'too_large')",
        )?
        .execute(params![now, now])?;
        let ids = tx
            .prepare_cached(
                "DELETE FROM recognize_jobs WHERE expires_at <= ?1
                 AND state IN ('inserted', 'taken', 'cancelled', 'expired') RETURNING id",
            )?
            .query_map([now], |r| r.get(0))?
            .collect::<Result<Vec<Id>, _>>()?;
        Ok(ids)
    })
    .await
}

pub async fn retry_recognize_job(db: &Db, id: Id) -> Result<bool, StoreError> {
    db.write(move |tx| {
        let n = tx
            .prepare_cached(
                "UPDATE recognize_jobs SET state = 'queued', reason = NULL, rev_inserted = NULL,
                pages_total = 0, pages_done = 0, pages_failed = 0, updated_at = ?2
             WHERE id = ?1 AND state IN ('failed', 'too_large')",
            )?
            .execute(params![id, fmt_ts(crate::time::now())])?;
        Ok(n > 0)
    })
    .await
}
