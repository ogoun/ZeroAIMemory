use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use zam_core::Id;
use zam_docs::{DocKind, Locator};
use zam_store::recognize::{
    RecognizeJob, claim_recognize_job, cleanup_recognize_jobs, mark_recognize_inserted,
    recognize_job, save_recognize_pages, set_recognize_state,
};
use zam_store::{Attribution, AuthorKind, BlobStore, DocIntake, OcrPageResult};

use super::indexer::Inner;

pub fn job_dir(blobs_dir: &Path, id: Id) -> PathBuf {
    blobs_dir
        .parent()
        .unwrap_or(blobs_dir)
        .join("tmp/recognize")
        .join(id.to_string())
}

pub fn source_path(blobs_dir: &Path, job: &RecognizeJob) -> PathBuf {
    job_dir(blobs_dir, job.id).join("source")
}

pub fn markdown_path(blobs_dir: &Path, id: Id) -> PathBuf {
    job_dir(blobs_dir, id).join("text.md")
}

pub fn marker(id: Id) -> String {
    format!("⟪zam-recognize:{id}⟫")
}

pub(super) async fn run(inner: Arc<Inner>, mut stop: watch::Receiver<bool>) {
    let mut last_cleanup = std::collections::HashMap::new();
    loop {
        if *stop.borrow() {
            break;
        }
        let users = inner
            .system
            .list_users()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|u| u.id)
            .collect::<Vec<_>>();
        let mut worked = false;
        for user in users {
            let Ok(db) = inner.users.get(user).await else {
                continue;
            };
            if last_cleanup
                .get(&user)
                .is_none_or(|t: &std::time::Instant| t.elapsed() >= Duration::from_secs(3600))
            {
                match cleanup_recognize_jobs(&db).await {
                    Ok(ids) => {
                        for id in ids {
                            let _ = tokio::fs::remove_dir_all(job_dir(&inner.blobs_dir, id)).await;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(user = %user, error = %e, "очистка заданий распознавания")
                    }
                }
                last_cleanup.insert(user, std::time::Instant::now());
            }
            match claim_recognize_job(&db).await {
                Ok(Some(job)) => {
                    worked = true;
                    if let Err(e) = process(&inner, user, &db, job).await {
                        tracing::warn!(user = %user, error = %e, "задание распознавания");
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(user = %user, error = %e, "выдача задания распознавания"),
            }
        }
        if worked {
            continue;
        }
        tokio::select! {
            _ = stop.changed() => break,
            () = inner.notify.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

async fn process(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: RecognizeJob,
) -> Result<(), String> {
    let result = recognize(inner, user, db, &job).await;
    match result {
        Ok(text) => {
            let path = markdown_path(&inner.blobs_dir, job.id);
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            tokio::fs::write(&path, &text)
                .await
                .map_err(|e| e.to_string())?;
            set_recognize_state(db, job.id, "ready", None)
                .await
                .map_err(|e| e.to_string())?;
            insert_ready(inner, user, db, &job, &text).await?;
            cleanup_source(inner, &job).await;
            Ok(())
        }
        Err(e) if e == "cancelled" => Ok(()),
        Err(e) => set_recognize_state(db, job.id, "failed", Some(&e))
            .await
            .map_err(|e| e.to_string()),
    }
}

async fn recognize(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: &RecognizeJob,
) -> Result<String, String> {
    let path = source_path(&inner.blobs_dir, job);
    let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
    let kind = super::protocol::parse_kind(&job.kind).ok_or("unsupported")?;
    if !matches!(kind, DocKind::Image | DocKind::Tiff) {
        let extracted = inner
            .pool
            .extract(kind, bytes.clone().into(), inner.pool.timeout())
            .await
            .map_err(|e| e.reason().to_string())?;
        if extracted.scan_pages.is_empty() {
            let converted = inner
                .pool
                .markdown(
                    bytes.into(),
                    job.filename.clone(),
                    inner.note_max_bytes,
                    None,
                )
                .await
                .map_err(|e| e.reason().to_string())?;
            if let Some(reason) = converted.refusal {
                return Err(reason);
            }
            keep_original(inner, user, db, job).await?;
            return Ok(converted.markdown);
        }
        return recognize_scans(inner, user, db, job, kind, extracted).await;
    }
    let extracted = inner
        .pool
        .extract(kind, bytes.into(), inner.pool.timeout())
        .await
        .map_err(|e| e.reason().to_string())?;
    recognize_scans(inner, user, db, job, kind, extracted).await
}

async fn recognize_scans(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: &RecognizeJob,
    kind: DocKind,
    extracted: zam_docs::Extracted,
) -> Result<String, String> {
    let runtime = inner.ocr.as_ref().ok_or("ocr_unavailable")?;
    let total = u32::try_from(extracted.scan_pages.len()).unwrap_or(u32::MAX);
    loop {
        let current = recognize_job(db, job.id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("recognize_job_missing")?;
        if current.state != "running" {
            return Err("cancelled".into());
        }
        let pending = zam_store::pending_ocr_pages(
            db,
            &job.sha256,
            &runtime.fingerprint,
            &extracted.scan_pages,
        )
        .await
        .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            break;
        }
        let batch = runtime
            .pool
            .recognize(
                kind,
                source_path(&inner.blobs_dir, job),
                job.sha256.clone(),
                job.size,
                pending,
            )
            .await
            .map_err(|e| e.reason().to_string())?;
        let pages = batch
            .pages
            .into_iter()
            .map(|page| OcrPageResult {
                no: page.no,
                state: page.state,
                text: page.text,
                reason: page.reason,
                confidence: page.confidence,
                angle: page.angle,
                ms: page.ms,
                truncated: page.truncated,
            })
            .collect::<Vec<_>>();
        if !save_recognize_pages(db, job.id, &runtime.fingerprint, &pages, total)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err("cancelled".into());
        }
    }
    let results = zam_store::ocr_page_results(db, &job.sha256, &runtime.fingerprint)
        .await
        .map_err(|e| e.to_string())?;
    if results.iter().any(|p| p.state == "failed") {
        return Err("ocr_pages_failed".into());
    }
    let mut pages = BTreeMap::<u32, String>::new();
    for unit in extracted.units {
        if let Locator::Page(no) = unit.locator {
            pages.insert(no, unit.text);
        }
    }
    for page in results {
        if !page.text.is_empty() {
            pages.insert(page.no, page.text);
        }
    }
    let mut out = String::new();
    for (no, text) in pages {
        out.push_str(&format!("## Страница {no}\n\n{}\n\n", text.trim()));
    }
    keep_original(inner, user, db, job).await?;
    Ok(out)
}

async fn keep_original(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: &RecognizeJob,
) -> Result<(), String> {
    if job.keep_original {
        attach_original(inner, user, db, job).await
    } else {
        Ok(())
    }
}

pub(super) async fn attach_original(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: &RecognizeJob,
) -> Result<(), String> {
    let store = BlobStore::new(&inner.blobs_dir, user);
    let file = tokio::fs::File::open(source_path(&inner.blobs_dir, job))
        .await
        .map_err(|e| e.to_string())?;
    let (sha, size) = store.put(file, job.size).await.map_err(|e| e.to_string())?;
    if sha != job.sha256 || size != job.size {
        return Err("attachment_changed".into());
    }
    let kind = super::protocol::parse_kind(&job.kind);
    let intake = DocIntake::classify(kind, size, inner.limits.max_bytes);
    let kind = match job.author_kind.as_str() {
        "agent" => AuthorKind::Agent,
        "model" => AuthorKind::System,
        _ => AuthorKind::Human,
    };
    let mut attribution = Attribution::new(kind);
    attribution.user_id = Some(user);
    attribution.message = Some(format!("исходный файл задания распознавания {}", job.id));
    zam_store::attach(
        db,
        job.node,
        &sha,
        size,
        &job.filename,
        mime_guess::from_path(&job.filename)
            .first_or_octet_stream()
            .as_ref(),
        intake,
        attribution.author_kind,
    )
    .await
    .map_err(|e| e.to_string())?;
    inner.notify.notify_one();
    Ok(())
}

async fn insert_ready(
    inner: &Arc<Inner>,
    user: Id,
    db: &zam_store::Db,
    job: &RecognizeJob,
    text: &str,
) -> Result<(), String> {
    let (rev, old) = zam_store::node_content(db, job.node, None)
        .await
        .map_err(|e| e.to_string())?;
    let mark = marker(job.id);
    let has_marker = old.contains(&mark);
    if !job.append && !has_marker {
        return Ok(());
    }
    let content = if has_marker {
        old.replace(&mark, text.trim())
    } else {
        format!("{}\n\n{}", old.trim_end(), text.trim())
    };
    if content.len() as u64 > inner.note_max_bytes {
        return Err("note_too_large".into());
    }
    let kind = match job.author_kind.as_str() {
        "agent" => AuthorKind::Agent,
        "model" => AuthorKind::System,
        _ => AuthorKind::Human,
    };
    let mut attribution = Attribution::new(kind);
    attribution.user_id = Some(user);
    attribution.message = Some(format!("распознавание {}: {}", job.id, job.filename));
    zam_store::update_note(db, job.node, rev, content, None, attribution)
        .await
        .map_err(|e| e.to_string())?;
    mark_recognize_inserted(db, job.id, rev + 1)
        .await
        .map_err(|e| e.to_string())
}

async fn cleanup_source(inner: &Arc<Inner>, job: &RecognizeJob) {
    if job.keep_original {
        return;
    }
    let _ = tokio::fs::remove_file(source_path(&inner.blobs_dir, job)).await;
}
