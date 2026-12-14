//! «Разобрать снова» (M8.10 §5.3, признак `docs_retry`): повтор разбора документов вложений
//! пространства.
//!
//! **`POST /spaces/{space}/attachments/retry`** `{ids?: [<id документа>], ocr?: bool}` (строго,
//! `deny_unknown_fields`; пустое тело — как `{}`) → 200 `{queued, by_reason: {parse_timeout,
//! parse_crash, parse_oom, blob_missing, partial, parse_error, unsupported, ocr_failed}, skipped: [{id,
//! reason}]}`. Право — запись в пространство ([`Mode::Write`]: токен только для чтения — 403).
//! Без `ids` — живые документы пространства `failed` со сбоем процесса, `blob_missing` (если
//! файл вернулся) и разобранные не полностью по сроку; с `ids` — ещё `parse_error` и
//! `unsupported` (кэш неудачи блоба снимается); `too_large` — никогда; чужие и неизвестные — в
//! `skipped` ([`zam_store::retry_docs`]). Повтор идемпотентен. Аудит `docs.retry {space, queued,
//! ids?, owner?}` (`owner` — владелец базы, если пространство — решение другого пользователя);
//! поставленное будит конвейер документов. Не запись в память: маршрут — в `service_routes`
//! (как пересборка индекса).

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::Id;
use zam_store::{BlobStore, RetryReport, retry_docs};

use super::json_body;
use super::scope::{Mode, space_scope};
use crate::app::AppState;
use crate::auth::{Client, Principal};
use crate::error::ApiError;

/// Предел `ids` одного запроса.
pub const IDS_MAX: usize = 1000;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryReq {
    /// Документы (`<id>` или `d:<id>`); нет — все сбои и частичные пространства.
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    ocr: bool,
}

/// Id документа из `<id>` или `d:<id>` (как его пишут `/read` и поиск).
fn doc_id(raw: &str) -> Result<Id, ApiError> {
    let s = raw.trim();
    let bare = s.strip_prefix("d:").unwrap_or(s);
    bare.parse::<Id>()
        .map_err(|_| ApiError::BadRequest(format!("ids: некорректный id документа «{s}»")))
}

/// Ответ по итогу [`retry_docs`].
fn report_json(r: &RetryReport) -> Value {
    json!({
        "queued": r.queued,
        "by_reason": r.by_reason,
        "skipped": r
            .skipped
            .iter()
            .map(|(id, reason)| json!({"id": id, "reason": reason}))
            .collect::<Vec<_>>(),
    })
}

/// `POST /spaces/{space}/attachments/retry` (см. модуль).
pub async fn retry(
    State(st): State<AppState>,
    p: Principal,
    client: Client,
    headers: HeaderMap,
    Path(space): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let req: RetryReq = match &body {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => RetryReq::default(),
        _ => json_body(body)?,
    };
    let ids: Option<Vec<Id>> = match &req.ids {
        Some(v) if v.len() > IDS_MAX => {
            return Err(ApiError::BadRequest(format!(
                "ids: не больше {IDS_MAX} документов за запрос"
            )));
        }
        Some(v) => Some(v.iter().map(|s| doc_id(s)).collect::<Result<_, _>>()?),
        None => None,
    };
    let sc = space_scope(&st, &p, &headers, &space, Mode::Write).await?;
    let blobs = BlobStore::new(&st.data_dir.blobs_dir(), sc.owner);
    let mut report = if req.ocr {
        RetryReport::default()
    } else {
        retry_docs(&sc.db, &blobs, sc.space.id, ids.as_deref()).await?
    };
    if let Some(fingerprint) = st.docs.ocr_fingerprint() {
        let ocr =
            zam_store::retry_ocr_pages(&sc.db, sc.space.id, ids.as_deref(), fingerprint).await?;
        report.queued += ocr.queued;
        for (reason, count) in ocr.by_reason {
            *report.by_reason.entry(reason).or_default() += count;
        }
        report.skipped.extend(ocr.skipped);
    }
    let mut details = json!({"space": sc.space.id, "queued": report.queued, "ocr": req.ocr});
    if let Some(ids) = &ids {
        details["ids"] = json!(ids);
    }
    if sc.owner != sc.user.id {
        details["owner"] = json!(sc.owner);
    }
    st.system
        .audit(
            &p.actor(),
            Some(sc.user.id),
            "docs.retry",
            Some(&sc.space.id.to_string()),
            Some(&client.ip.to_string()),
            details,
        )
        .await?;
    if report.queued > 0 {
        st.docs.notify();
        tracing::info!(
            space = %sc.space.id,
            queued = report.queued,
            "документы вложений снова в очереди на разбор"
        );
    }
    Ok(Json(report_json(&report)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_id_accepts_bare_and_prefixed() {
        let id = Id::new();
        assert_eq!(doc_id(&id.to_string()).unwrap(), id);
        assert_eq!(doc_id(&format!("d:{id}")).unwrap(), id);
        assert_eq!(doc_id(&format!("  d:{id} ")).unwrap(), id);
        assert!(doc_id("d:").is_err());
        assert!(doc_id("n:01M8AAAAAAAAAAAAAAAAAAAAAA").is_err());
    }

    #[test]
    fn report_has_all_reasons() {
        let mut r = RetryReport {
            queued: 1,
            ..RetryReport::default()
        };
        *r.by_reason.get_mut("partial").unwrap() = 1;
        let id = Id::new();
        r.skipped.push((id, "too_large".into()));
        let j = report_json(&r);
        assert_eq!(j["queued"], 1);
        for k in zam_store::RETRY_REASONS {
            assert!(j["by_reason"][k].is_u64(), "{k}: {j}");
        }
        assert_eq!(j["by_reason"]["partial"], 1);
        assert_eq!(j["skipped"], json!([{"id": id, "reason": "too_large"}]));
    }
}
