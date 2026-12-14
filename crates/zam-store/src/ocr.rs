use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use zam_core::Id;
use zam_docs::{DocKind, Locator, Unit};

use crate::time::fmt_ts;
use crate::{CachedExtract, Db, RetryReport, StoreError, cached_extract};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrJob {
    pub id: i64,
    pub target_id: Id,
    pub attempts: i64,
    pub claim_gen: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrTarget {
    pub attachment: Id,
    pub node: Id,
    pub blob_sha256: String,
    pub kind: DocKind,
    pub scan_pages: Vec<u32>,
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrPageResult {
    pub no: u32,
    pub state: String,
    pub text: String,
    pub reason: Option<String>,
    pub confidence: f32,
    pub angle: u32,
    pub ms: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OcrCounts {
    pub total: usize,
    pub done: usize,
    pub empty: usize,
    pub failed: usize,
}

#[cfg(test)]
fn pages_json(pages: &[u32]) -> Result<String, StoreError> {
    serde_json::to_string(pages).map_err(|e| StoreError::Corrupt(e.to_string()))
}

fn parse_pages(text: &str) -> Result<Vec<u32>, StoreError> {
    serde_json::from_str(text).map_err(|e| StoreError::Corrupt(format!("scan_pages: {e}")))
}

pub(crate) fn ensure_ocr_job_tx(
    tx: &Connection,
    attachment: Id,
    now: &str,
) -> Result<(), StoreError> {
    let row: Option<(String, String)> = tx
        .prepare_cached(
            "SELECT x.blob_sha256, x.scan_pages FROM attachment_docs d
             JOIN blob_extract x ON x.blob_sha256 = d.blob_sha256 AND x.extractor_version = ?2
             WHERE d.id = ?1",
        )?
        .query_row(params![attachment, zam_docs::EXTRACTOR_VERSION], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((sha, scan)) = row else {
        return Ok(());
    };
    if parse_pages(&scan)?.is_empty() {
        tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = NULL, ocr_error = NULL, ocr_needed = 0
             WHERE id = ?1",
        )?
        .execute([attachment])?;
        return Ok(());
    }
    tx.prepare_cached(
        "UPDATE attachment_docs SET ocr_state = 'pending', ocr_error = NULL, ocr_needed = 1
         WHERE id = ?1 AND deleted_at IS NULL",
    )?
    .execute([attachment])?;
    tx.prepare_cached(
        "DELETE FROM index_jobs WHERE target_kind = 'ocr' AND target_id = ?1 AND state = 'failed'",
    )?
    .execute([attachment])?;
    tx.prepare_cached(
        "INSERT INTO index_jobs (target_kind, target_id, rev, op, state, attempts, priority,
                                 not_before, enqueued_at, updated_at)
         SELECT 'ocr', ?1, 0, 'upsert', 'queued', 0, 1, ?2, ?2, ?2
         WHERE EXISTS (SELECT 1 FROM attachment_docs WHERE id = ?1 AND deleted_at IS NULL)
           AND NOT EXISTS (SELECT 1 FROM index_jobs
                           WHERE target_kind = 'ocr' AND target_id = ?1
                             AND state IN ('queued', 'running'))",
    )?
    .execute(params![attachment, now])?;
    let _ = sha;
    Ok(())
}

pub async fn mark_ocr_unavailable(db: &Db, attachment: Id, reason: &str) -> Result<(), StoreError> {
    let reason = reason.to_string();
    db.write(move |tx| {
        let changed = tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = 'unavailable', ocr_error = ?2, ocr_needed = 1
             WHERE id = ?1 AND deleted_at IS NULL AND EXISTS (
                 SELECT 1 FROM blob_extract x JOIN attachment_docs d ON d.blob_sha256 = x.blob_sha256
                 WHERE d.id = ?1 AND x.extractor_version = ?3 AND x.scan_pages <> '[]'
             )",
        )?
        .execute(params![attachment, reason, zam_docs::EXTRACTOR_VERSION])?;
        if changed > 0 {
            tx.prepare_cached("DELETE FROM index_jobs WHERE target_kind = 'ocr' AND target_id = ?1")?
                .execute([attachment])?;
        }
        Ok(())
    })
    .await
}

pub async fn requeue_running_ocr(db: &Db) -> Result<usize, StoreError> {
    db.write(|tx| {
        let now = fmt_ts(crate::time::now());
        let n = tx
            .prepare_cached(
                "UPDATE index_jobs SET state = 'queued', claim_gen = claim_gen + 1,
                                  not_before = ?1, updated_at = ?1
             WHERE target_kind = 'ocr' AND state = 'running'",
            )?
            .execute([&now])?;
        tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = 'pending'
             WHERE ocr_state = 'running'",
        )?
        .execute([])?;
        Ok(n)
    })
    .await
}

pub async fn ensure_ocr_jobs(db: &Db) -> Result<usize, StoreError> {
    db.write(|tx| {
        let now = fmt_ts(crate::time::now());
        let mut statement = tx.prepare_cached(
            "INSERT INTO index_jobs (target_kind, target_id, rev, op, state, attempts, priority,
                                     not_before, enqueued_at, updated_at)
             SELECT 'ocr', d.id, 0, 'upsert', 'queued', 0, 1, ?1, ?1, ?1
             FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             WHERE d.ocr_state = 'pending' AND d.deleted_at IS NULL AND n.deleted_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM index_jobs j
                               WHERE j.target_kind = 'ocr' AND j.target_id = d.id
                                 AND j.state IN ('queued', 'running'))",
        )?;
        let n = statement.execute([&now])?;
        Ok(n)
    })
    .await
}

pub async fn claim_ocr_jobs(
    db: &Db,
    limit: usize,
    now: Timestamp,
) -> Result<Vec<OcrJob>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    db.write(move |tx| {
        let now = fmt_ts(now);
        let mut jobs: Vec<OcrJob> = tx
            .prepare_cached(
                "SELECT j.id, j.target_id, j.attempts FROM index_jobs j
                 JOIN attachment_docs d ON d.id = j.target_id
                 JOIN nodes n ON n.id = d.node_id
                 WHERE j.target_kind = 'ocr' AND j.state = 'queued' AND j.not_before <= ?1
                   AND d.ocr_state = 'pending' AND d.deleted_at IS NULL AND n.deleted_at IS NULL
                 ORDER BY j.priority DESC, j.id LIMIT ?2",
            )?
            .query_map(params![now, limit], |r| {
                Ok(OcrJob {
                    id: r.get(0)?,
                    target_id: r.get(1)?,
                    attempts: r.get(2)?,
                    claim_gen: 0,
                })
            })?
            .collect::<Result<_, _>>()?;
        for job in &mut jobs {
            job.claim_gen = tx.prepare_cached(
                "UPDATE index_jobs SET state = 'running', claim_gen = claim_gen + 1, updated_at = ?2
                 WHERE id = ?1 AND state = 'queued' RETURNING claim_gen",
            )?
            .query_row(params![job.id, now], |r| r.get(0))?;
            tx.prepare_cached(
                "UPDATE attachment_docs SET ocr_state = 'running', ocr_error = NULL WHERE id = ?1",
            )?
            .execute([job.target_id])?;
        }
        Ok(jobs)
    })
    .await
}

pub async fn ocr_target(db: &Db, attachment: Id) -> Result<Option<OcrTarget>, StoreError> {
    db.read(move |c| {
        c.prepare_cached(
            "SELECT d.id, d.node_id, d.blob_sha256, x.kind, x.scan_pages,
                    d.deleted_at IS NULL AND n.deleted_at IS NULL
             FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             JOIN blob_extract x ON x.blob_sha256 = d.blob_sha256 AND x.extractor_version = ?2
             WHERE d.id = ?1",
        )?
        .query_row(params![attachment, zam_docs::EXTRACTOR_VERSION], |r| {
            let kind = match r.get::<_, String>(3)?.as_str() {
                "pdf" => DocKind::Pdf,
                "image" => DocKind::Image,
                "tiff" => DocKind::Tiff,
                _ => DocKind::Text,
            };
            Ok(OcrTarget {
                attachment: r.get(0)?,
                node: r.get(1)?,
                blob_sha256: r.get(2)?,
                kind,
                scan_pages: parse_pages(&r.get::<_, String>(4)?)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                live: r.get(5)?,
            })
        })
        .optional()
        .map_err(Into::into)
    })
    .await
}

pub async fn ocr_page_results(
    db: &Db,
    sha: &str,
    fingerprint: &str,
) -> Result<Vec<OcrPageResult>, StoreError> {
    let (sha, fingerprint) = (sha.to_string(), fingerprint.to_string());
    db.read(move |c| {
        let mut statement = c.prepare_cached(
            "SELECT page, state, reason, glyphs, confidence, angle, ms FROM blob_ocr_pages
             WHERE blob_sha256 = ?1 AND ocr_fp = ?2 ORDER BY page",
        )?;
        let rows = statement.query_map(params![sha, fingerprint], |r| {
            let no = r.get::<_, u32>(0)?;
            let glyphs = r.get::<_, Option<Vec<u8>>>(3)?;
            let text = glyphs
                .map(|encoded| {
                    serde_json::from_slice::<serde_json::Value>(&encoded)
                        .ok()
                        .and_then(|v| v["text"].as_str().map(str::to_string))
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            let reason = r.get::<_, Option<String>>(2)?;
            Ok(OcrPageResult {
                no,
                state: r.get(1)?,
                truncated: reason.as_deref() == Some("truncated: ocr_page_chars"),
                text,
                reason,
                confidence: r.get::<_, Option<f32>>(4)?.unwrap_or(0.0),
                angle: r.get::<_, i64>(5)?.clamp(0, u32::MAX.into()) as u32,
                ms: r.get::<_, Option<i64>>(6)?.unwrap_or(0).max(0) as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

pub async fn ocr_counts(db: &Db, sha: &str, fingerprint: &str) -> Result<OcrCounts, StoreError> {
    let (sha, fingerprint) = (sha.to_string(), fingerprint.to_string());
    db.read(move |c| {
        let scan: Option<String> = c
            .prepare_cached(
                "SELECT scan_pages FROM blob_extract
                 WHERE blob_sha256 = ?1 AND extractor_version = ?2",
            )?
            .query_row(params![sha, zam_docs::EXTRACTOR_VERSION], |r| r.get(0))
            .optional()?;
        let total = scan
            .map(|s| parse_pages(&s))
            .transpose()?
            .unwrap_or_default()
            .len();
        let mut counts = OcrCounts {
            total,
            ..OcrCounts::default()
        };
        let mut statement = c.prepare_cached(
            "SELECT state, count(*) FROM blob_ocr_pages
             WHERE blob_sha256 = ?1 AND ocr_fp = ?2 GROUP BY state",
        )?;
        let rows = statement.query_map(params![sha, fingerprint], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
        })?;
        for row in rows {
            let (state, n) = row?;
            match state.as_str() {
                "done" => counts.done = n,
                "empty" => counts.empty = n,
                "failed" => counts.failed = n,
                _ => {}
            }
        }
        Ok(counts)
    })
    .await
}

pub async fn pending_ocr_pages(
    db: &Db,
    sha: &str,
    fingerprint: &str,
    scan_pages: &[u32],
) -> Result<Vec<u32>, StoreError> {
    let (sha, fingerprint, scan_pages) = (
        sha.to_string(),
        fingerprint.to_string(),
        scan_pages.to_vec(),
    );
    db.read(move |c| {
        let existing: HashMap<u32, (String, Option<String>, i64)> = c
            .prepare_cached(
                "SELECT page, state, reason, attempts FROM blob_ocr_pages
                 WHERE blob_sha256 = ?1 AND ocr_fp = ?2",
            )?
            .query_map(params![sha, fingerprint], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
            })?
            .collect::<Result<_, _>>()?;
        Ok(scan_pages
            .into_iter()
            .filter(|page| match existing.get(page) {
                None => true,
                Some((state, reason, attempts)) => {
                    state == "failed" && reason.as_deref() == Some("ocr_timeout") && *attempts < 2
                }
            })
            .collect())
    })
    .await
}

fn terminal_state(
    tx: &Connection,
    sha: &str,
    fingerprint: &str,
    scan_pages: &[u32],
) -> Result<(bool, i64, i64), StoreError> {
    let existing: HashMap<u32, (String, Option<String>, i64)> = tx
        .prepare_cached(
            "SELECT page, state, reason, attempts FROM blob_ocr_pages
             WHERE blob_sha256 = ?1 AND ocr_fp = ?2",
        )?
        .query_map(params![sha, fingerprint], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    let mut pending = 0i64;
    let mut failed = 0i64;
    let mut succeeded = 0i64;
    for page in scan_pages {
        match existing.get(page) {
            Some((state, _, _)) if state == "done" || state == "empty" => succeeded += 1,
            Some((state, reason, attempts))
                if state == "failed"
                    && (reason.as_deref() != Some("ocr_timeout") || *attempts >= 2) =>
            {
                failed += 1;
            }
            _ => pending += 1,
        }
    }
    Ok((pending > 0, failed, succeeded))
}

fn update_ocr_state_tx(
    tx: &Connection,
    attachment: Id,
    sha: &str,
    fingerprint: &str,
    scan_pages: &[u32],
) -> Result<bool, StoreError> {
    let (pending, failed, succeeded) = terminal_state(tx, sha, fingerprint, scan_pages)?;
    let state = if pending {
        "pending"
    } else if failed == 0 {
        "done"
    } else if succeeded > 0 {
        "partial"
    } else {
        "failed"
    };
    tx.prepare_cached(
        "UPDATE attachment_docs SET ocr_state = ?2, ocr_needed = ?3,
                ocr_error = CASE WHEN ?4 = 0 THEN NULL ELSE 'ocr_pages_failed' END
         WHERE id = ?1",
    )?
    .execute(params![attachment, state, pending || failed > 0, failed])?;
    Ok(pending)
}

pub async fn save_ocr_batch(
    db: &Db,
    job: &OcrJob,
    fingerprint: &str,
    pages: &[OcrPageResult],
    scan_pages: &[u32],
    rest: bool,
) -> Result<bool, StoreError> {
    let job_id = job.id;
    let claim_gen = job.claim_gen;
    let attachment = job.target_id;
    let fingerprint = fingerprint.to_string();
    let pages = pages.to_vec();
    let scan_pages = scan_pages.to_vec();
    db.write(move |tx| {
        let claimed: Option<String> = tx
            .prepare_cached(
                "SELECT d.blob_sha256 FROM index_jobs j JOIN attachment_docs d ON d.id = j.target_id
                 WHERE j.id = ?1 AND j.claim_gen = ?2 AND j.state = 'running'
                   AND j.target_kind = 'ocr'",
            )?
            .query_row(params![job_id, claim_gen], |r| r.get(0))
            .optional()?;
        let Some(sha) = claimed else {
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
        let pending = update_ocr_state_tx(tx, attachment, &sha, &fingerprint, &scan_pages)?;
        if rest || pending {
            tx.prepare_cached(
                "UPDATE index_jobs SET state = 'queued', not_before = ?2, updated_at = ?2
                 WHERE id = ?1 AND claim_gen = ?3 AND state = 'running'",
            )?
            .execute(params![job_id, now, claim_gen])?;
        } else {
            tx.prepare_cached("DELETE FROM index_jobs WHERE id = ?1 AND claim_gen = ?2")?
                .execute(params![job_id, claim_gen])?;
        }
        Ok(true)
    })
    .await
}

pub async fn defer_ocr_job(
    db: &Db,
    job: &OcrJob,
    delay: std::time::Duration,
) -> Result<(), StoreError> {
    let (id, claim_gen, attachment) = (job.id, job.claim_gen, job.target_id);
    db.write(move |tx| {
        let now = crate::time::now();
        let at = now
            + jiff::SignedDuration::try_from(delay).unwrap_or(jiff::SignedDuration::from_secs(1));
        tx.prepare_cached(
            "UPDATE index_jobs SET state = 'queued', not_before = ?2, updated_at = ?3
             WHERE id = ?1 AND claim_gen = ?4 AND state = 'running' AND target_kind = 'ocr'",
        )?
        .execute(params![id, fmt_ts(at), fmt_ts(now), claim_gen])?;
        tx.prepare_cached("UPDATE attachment_docs SET ocr_state = 'pending' WHERE id = ?1")?
            .execute([attachment])?;
        Ok(())
    })
    .await
}

pub async fn cancel_ocr_job(db: &Db, job: &OcrJob) -> Result<(), StoreError> {
    let (id, claim_gen, attachment) = (job.id, job.claim_gen, job.target_id);
    db.write(move |tx| {
        tx.prepare_cached(
            "DELETE FROM index_jobs WHERE id = ?1 AND claim_gen = ?2 AND target_kind = 'ocr'",
        )?
        .execute(params![id, claim_gen])?;
        tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = NULL, ocr_error = NULL, ocr_needed = 0
             WHERE id = ?1 AND deleted_at IS NOT NULL",
        )?
        .execute([attachment])?;
        Ok(())
    })
    .await
}

pub async fn retry_ocr_publication(db: &Db, attachment: Id) -> Result<(), StoreError> {
    db.write(move |tx| {
        tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = 'pending', ocr_error = 'ocr_publish'
             WHERE id = ?1 AND deleted_at IS NULL",
        )?
        .execute([attachment])?;
        Ok(())
    })
    .await?;
    ensure_ocr_jobs(db).await?;
    Ok(())
}

pub async fn retry_ocr_pages(
    db: &Db,
    space: Id,
    ids: Option<&[Id]>,
    fingerprint: &str,
) -> Result<RetryReport, StoreError> {
    let wanted = ids.map(<[Id]>::to_vec);
    let fingerprint = fingerprint.to_string();
    db.write(move |tx| {
        let mut report = RetryReport::default();
        let list = wanted.as_ref().map(|ids| serde_json::to_string(ids)
            .map_err(|e| StoreError::BadInput(e.to_string()))).transpose()?;
        let mut statement = tx.prepare_cached(
            "SELECT d.id, d.blob_sha256, d.ocr_state FROM attachment_docs d
             JOIN nodes n ON n.id = d.node_id
             JOIN blob_extract x ON x.blob_sha256 = d.blob_sha256
                 AND x.extractor_version = ?3
             WHERE n.space_id = ?1 AND n.deleted_at IS NULL AND d.deleted_at IS NULL
               AND (?2 IS NULL OR d.id IN (SELECT value FROM json_each(?2)))
             ORDER BY d.id",
        )?;
        let rows = statement.query_map(params![space, list, zam_docs::EXTRACTOR_VERSION], |r| {
            Ok((r.get::<_, Id>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))
        })?.collect::<Result<Vec<_>, _>>()?;
        if let Some(ids) = &wanted {
            for id in ids {
                if !rows.iter().any(|(found, _, _)| found == id) {
                    report.skipped.push((*id, "not_found".into()));
                }
            }
        }
        for (id, sha, state) in rows {
            let failed = tx.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM blob_ocr_pages
                 WHERE blob_sha256 = ?1 AND ocr_fp = ?2 AND state = 'failed')",
            )?.query_row(params![sha, fingerprint], |r| r.get::<_, bool>(0))?;
            if !failed {
                report.skipped.push((id, match state.as_deref() {
                    Some("pending" | "running") => "pending",
                    _ => "done",
                }.into()));
                continue;
            }
            tx.prepare_cached(
                "DELETE FROM blob_ocr_pages WHERE blob_sha256 = ?1 AND ocr_fp = ?2 AND state = 'failed'",
            )?.execute(params![sha, fingerprint])?;
            tx.prepare_cached(
                "UPDATE attachment_docs SET ocr_state = 'pending', ocr_error = NULL, ocr_needed = 1
                 WHERE id = ?1",
            )?.execute([id])?;
            tx.prepare_cached("DELETE FROM index_jobs WHERE target_kind = 'ocr' AND target_id = ?1 AND state = 'failed'")?
                .execute([id])?;
            let now = fmt_ts(crate::time::now());
            tx.prepare_cached(
                "INSERT INTO index_jobs (target_kind, target_id, rev, op, state, attempts, priority,
                                         not_before, enqueued_at, updated_at)
                 SELECT 'ocr', ?1, 0, 'upsert', 'queued', 0, 1, ?2, ?2, ?2
                 WHERE NOT EXISTS (SELECT 1 FROM index_jobs
                                   WHERE target_kind = 'ocr' AND target_id = ?1
                                     AND state IN ('queued', 'running'))",
            )?.execute(params![id, now])?;
            report.queued += 1;
            *report.by_reason.entry("ocr_failed").or_default() += 1;
        }
        Ok(report)
    })
    .await
}

pub async fn fail_ocr_job(db: &Db, job: &OcrJob, reason: &str) -> Result<(), StoreError> {
    let (id, claim_gen, attachment, reason) =
        (job.id, job.claim_gen, job.target_id, reason.to_string());
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        tx.prepare_cached(
            "UPDATE index_jobs SET state = 'queued', attempts = attempts + 1, last_error = ?2,
                                  not_before = ?3, updated_at = ?3
             WHERE id = ?1 AND claim_gen = ?4 AND state = 'running' AND target_kind = 'ocr'",
        )?
        .execute(params![id, reason, now, claim_gen])?;
        tx.prepare_cached(
            "UPDATE attachment_docs SET ocr_state = 'pending', ocr_error = ?2 WHERE id = ?1",
        )?
        .execute(params![attachment, reason])?;
        Ok(())
    })
    .await
}

pub async fn merged_ocr_units(
    db: &Db,
    sha: &str,
    kind: DocKind,
    limits_fp: &str,
    fingerprint: &str,
) -> Result<Vec<Unit>, StoreError> {
    let Some(CachedExtract::Extracted(extracted)) =
        cached_extract(db, sha, kind, limits_fp).await?
    else {
        return Ok(Vec::new());
    };
    let (sha, fingerprint) = (sha.to_string(), fingerprint.to_string());
    let encoded: Vec<(u32, Vec<u8>)> = db
        .read(move |c| {
            Ok(c.prepare_cached(
                "SELECT page, glyphs FROM blob_ocr_pages
                 WHERE blob_sha256 = ?1 AND ocr_fp = ?2 AND state = 'done' ORDER BY page",
            )?
            .query_map(params![sha, fingerprint], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?)
        })
        .await?;
    let mut by_page: BTreeMap<u32, Unit> = extracted
        .units
        .into_iter()
        .filter_map(|unit| match unit.locator {
            Locator::Page(no) => Some((no, unit)),
            _ => None,
        })
        .collect();
    for (no, encoded) in encoded {
        let value: serde_json::Value = serde_json::from_slice(&encoded)
            .map_err(|e| StoreError::Corrupt(format!("OCR страницы {no}: {e}")))?;
        let text = value
            .get("text")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        if !text.is_empty() {
            by_page.insert(
                no,
                Unit {
                    locator: Locator::Page(no),
                    heading_path: Vec::new(),
                    text,
                },
            );
        }
    }
    Ok(by_page.into_values().collect())
}

pub async fn live_attachments_for_blob(db: &Db, sha: &str) -> Result<Vec<Id>, StoreError> {
    let sha = sha.to_string();
    db.read(move |c| {
        Ok(c.prepare_cached(
            "SELECT d.id FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             WHERE d.blob_sha256 = ?1 AND d.deleted_at IS NULL AND n.deleted_at IS NULL
             ORDER BY d.id",
        )?
        .query_map([sha], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
    })
    .await
}

pub fn fingerprint(input: &str) -> String {
    blake3::hash(input.as_bytes()).to_hex()[..8].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_short_and_stable() {
        assert_eq!(fingerprint("abc"), fingerprint("abc"));
        assert_eq!(fingerprint("abc").len(), 8);
        assert_ne!(fingerprint("abc"), fingerprint("abd"));
    }

    #[test]
    fn pages_json_roundtrip() {
        let pages = [1, 3, 8];
        assert_eq!(parse_pages(&pages_json(&pages).unwrap()).unwrap(), pages);
    }
}
