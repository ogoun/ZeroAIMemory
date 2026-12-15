use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::Id;
use zam_docs::Locator;
use zam_store::{CachedExtract, ocr_page_results, ocr_target};

use super::scope::{MemScope, Mode, space_scope};
use crate::app::AppState;
use crate::auth::Principal;
use crate::error::ApiError;

async fn document(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    space: &str,
    raw: &str,
) -> Result<(MemScope, zam_store::OcrTarget), ApiError> {
    let sc = space_scope(st, p, headers, space, Mode::Read).await?;
    let id = raw
        .strip_prefix("d:")
        .unwrap_or(raw)
        .parse::<Id>()
        .map_err(|_| ApiError::NotFound)?;
    let target = ocr_target(&sc.db, id).await?.ok_or(ApiError::NotFound)?;
    let node = zam_store::get_node(&sc.db, target.node).await?;
    if !target.live || node.space_id != sc.space.id {
        return Err(ApiError::NotFound);
    }
    Ok((sc, target))
}

fn text_pages(extracted: CachedExtract) -> BTreeMap<u32, Value> {
    let CachedExtract::Extracted(extracted) = extracted else {
        return BTreeMap::new();
    };
    extracted
        .units
        .into_iter()
        .filter_map(|unit| match unit.locator {
            Locator::Page(no) => Some((
                no,
                json!({"page": no, "source": "text", "state": "done",
                    "confidence": null, "angle": 0, "reason": null}),
            )),
            _ => None,
        })
        .collect()
}

async fn pages_map(
    st: &AppState,
    sc: &MemScope,
    target: &zam_store::OcrTarget,
) -> Result<BTreeMap<u32, Value>, ApiError> {
    let mut pages = match zam_store::cached_extract(
        &sc.db,
        &target.blob_sha256,
        target.kind,
        st.docs.limits_fingerprint(),
    )
    .await?
    {
        Some(extracted) => text_pages(extracted),
        None => BTreeMap::new(),
    };
    for no in &target.scan_pages {
        pages.entry(*no).or_insert_with(|| {
            json!({"page": no, "source": "none", "state": "pending",
                "confidence": null, "angle": 0, "reason": null})
        });
    }
    if let Some(fingerprint) = st.docs.ocr_fingerprint() {
        for page in ocr_page_results(&sc.db, &target.blob_sha256, fingerprint).await? {
            pages.insert(
                page.no,
                json!({
                    "page": page.no, "source": if page.text.is_empty() { "none" } else { "ocr" },
                    "locator": format!("page:{}",page.no), "blob_sha256":target.blob_sha256,
                    "ocr_fingerprint":fingerprint,
                    "state": page.state, "confidence": page.confidence, "angle": page.angle,
                    "reason": page.reason, "text": page.text,
                }),
            );
        }
    }
    Ok(pages)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PagesQuery {
    offset: Option<usize>,
    limit: Option<usize>,
}

pub async fn pages(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, doc)): Path<(String, String)>,
    Query(q): Query<PagesQuery>,
) -> Result<Json<Value>, ApiError> {
    let (sc, target) = document(&st, &p, &headers, &space, &doc).await?;
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(500);
    if limit == 0 || limit > 500 {
        return Err(ApiError::BadRequest("limit: от 1 до 500".into()));
    }
    let pages = pages_map(&st, &sc, &target).await?;
    let total = pages.len();
    let items = pages
        .into_values()
        .map(|mut page| {
            page.as_object_mut()
                .expect("страница — объект")
                .remove("text");
            page
        })
        .skip(offset)
        .take(limit)
        .collect::<Vec<_>>();
    Ok(Json(json!({"total": total, "pages": items})))
}

pub async fn page(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((space, doc, no)): Path<(String, String, u32)>,
) -> Result<Json<Value>, ApiError> {
    let (sc, target) = document(&st, &p, &headers, &space, &doc).await?;
    let pages = pages_map(&st, &sc, &target).await?;
    let mut page = pages
        .into_iter()
        .find_map(|(page, value)| (page == no).then_some(value))
        .ok_or(ApiError::NotFound)?;
    if page["source"] != "ocr" {
        page.as_object_mut()
            .expect("страница — объект")
            .remove("text");
    } else if let Some(text) = page["text"].as_str() {
        page["text"] = json!(super::agent_view::view_owned(&p, text.to_string()).await?);
    }
    Ok(Json(page))
}
