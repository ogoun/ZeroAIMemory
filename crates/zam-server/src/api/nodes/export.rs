//! Экспорт заметки в файл (M8.6 §4, §5; признак `note_export`):
//! `GET /nodes/{id}/export?format=md|pdf`, `GET /nodes/by-path/export?space=&path=&format=` (по
//! образцу чтения `GET /nodes/{id}` и `/nodes/by-path`) и синоним `GET /notes/{id}/export` — так
//! путь записан в контракте спецификации M8.6 §4 **[решение исполнителя M8.6]**.
//!
//! - **Доступ** — как чтение узла (`Mode::Read`): чужое пространство — 403, нет узла или он в
//!   корзине — 404, папка — 400; `format` обязателен (`md` | `pdf`, иное — 400), прочие параметры
//!   запроса — 400.
//! - **Ответ** — файл: `Content-Disposition: attachment; filename*=UTF-8''<имя заметки>.<md|pdf>`
//!   (RFC 8187, имя — байты UTF-8 в `%XX`; знаки, недопустимые в именах файлов Windows, и
//!   управляющие — `_`), `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`.
//! - **md** — текст текущей ревизии как сохранён (с frontmatter), `text/markdown; charset=utf-8`,
//!   `ETag: "<rev>"`. Секреты — по правилам выдачи ([`crate::api::agent_view`]): человеку (сессия
//!   WebUI) — исходник, как `GET /nodes/{id}`; агенту по токену — `‹secret›`, как нередактируемая
//!   выдача.
//! - **pdf** — `application/pdf` из `zam_pdf` (Typst в процессе сервера; выбор и цифры — модуль
//!   `zam-pdf`): тело — `zam_markdown::to_typst` текста с той же маской, титул — имя заметки (если
//!   текст не начинается таким же H1), строка под ним — пространство, путь, ревизия и время
//!   правки; метаданные — Title (имя), Subject (`description`), Keywords (`tags`), дата сборки.
//!   Картинки — вложения заметки по ссылкам `![…](_attachments/<sha16>/<имя>)`, разрешённые как в
//!   HTML-рендере ([`crate::api::render::attach_scope`]): не больше [`zam_pdf::MAX_IMAGES`], файл
//!   — до [`IMAGE_MAX_BYTES`], все — до [`IMAGES_MAX_TOTAL`], растр — до
//!   [`zam_pdf::IMAGE_MAX_PIXELS`]; остальные — подписью.
//! - **Пределы PDF** **[решение исполнителя M8.6]** (замер: 330 МБ памяти и 1,7 с на 1 МБ
//!   разметки): текст больше [`PDF_MAX_BYTES`] — 413 (Markdown выгружается без предела);
//!   одновременно собирается [`PDF_SLOTS`] PDF — занято — 503 `/problems/busy` с `Retry-After`;
//!   сборка дольше [`PDF_TIMEOUT`] — 503 (задача в пуле блокирующих доработает и отпустит слот —
//!   Typst не прерывается).
//! - **Отказ сборки** (ошибка разметки, битая картинка, паника в Typst) — WARN в журнал и повтор:
//!   без картинок, затем весь текст одним блоком кода; не собралось и так — 500.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use zam_markdown::{LinkKind, NoImages, TypstImages, attachment_ref, parse, to_typst};
use zam_store::{
    BlobStore, NodeKind, NodePath, get_node_by_path, node_content, resolve_attachment,
};

use crate::api::agent_view;
use crate::api::blobs::rfc5987;
use crate::api::query;
use crate::api::render::{RenderCtx, Viewer, attach_scope};
use crate::api::scope::{Mode, NodeScope, live, node_scope, space_scope};
use crate::app::AppState;
use crate::auth::Principal;
use crate::error::ApiError;

/// Текст заметки больше этого в PDF не собирается (413), байт: 1 МиБ — около 250 страниц и
/// 0,5 ГБ памяти сборки.
pub const PDF_MAX_BYTES: usize = 1024 * 1024;
/// Срок сборки PDF.
pub const PDF_TIMEOUT: Duration = Duration::from_secs(60);
/// PDF, собираемых одновременно (память сборки — сотни МБ).
pub const PDF_SLOTS: usize = 1;
/// `Retry-After` ответа «занято», с.
const RETRY_AFTER_S: u64 = 5;
/// Файл картинки больше этого не встраивается, байт.
pub const IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Все картинки документа вместе — не больше, байт.
pub const IMAGES_MAX_TOTAL: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Md,
    Pdf,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ExportQuery {
    format: Option<String>,
    /// Только для `by-path`.
    space: Option<String>,
    /// Только для `by-path`.
    path: Option<String>,
}

fn parse_format(s: Option<&str>) -> Result<Format, ApiError> {
    match s {
        Some("md") => Ok(Format::Md),
        Some("pdf") => Ok(Format::Pdf),
        _ => Err(ApiError::BadRequest("format: md или pdf".into())),
    }
}

/// `GET /nodes/{id}/export` (и синоним `/notes/{id}/export`).
pub async fn by_id(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    q: Result<Query<ExportQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = query(q)?;
    if q.space.is_some() || q.path.is_some() {
        return Err(ApiError::BadRequest(
            "space и path — только у /nodes/by-path/export".into(),
        ));
    }
    let format = parse_format(q.format.as_deref())?;
    let sc = node_scope(&st, &p, &headers, &id, Mode::Read).await?;
    export(&st, &p, sc, format).await
}

/// `GET /nodes/by-path/export?space=&path=&format=`.
pub async fn by_path(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<ExportQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = query(q)?;
    let format = parse_format(q.format.as_deref())?;
    let (Some(space), Some(path)) = (q.space.as_deref(), q.path.as_deref()) else {
        return Err(ApiError::BadRequest("нужны параметры space и path".into()));
    };
    let sc = space_scope(&st, &p, &headers, space, Mode::Read).await?;
    let node = get_node_by_path(&sc.db, sc.space.id, &NodePath::parse(path)?).await?;
    let ns = NodeScope {
        user: sc.user,
        owner: sc.owner,
        db: sc.db,
        space: sc.space,
        node,
        role: sc.role,
    };
    export(&st, &p, ns, format).await
}

async fn export(
    st: &AppState,
    p: &Principal,
    sc: NodeScope,
    format: Format,
) -> Result<Response, ApiError> {
    live(&sc)?;
    if sc.node.kind == NodeKind::Folder {
        return Err(ApiError::BadRequest(
            "узел — папка: экспортируется заметка".into(),
        ));
    }
    let (rev, text) = node_content(&sc.db, sc.node.id, Some(sc.node.current_rev)).await?;
    // агенту — `‹secret›` (нередактируемая выдача), человеку — исходник
    let text = agent_view::view_owned(p, text).await?;
    let stem = file_stem(&sc.node.name);
    match format {
        Format::Md => {
            let mut r = text.into_response();
            let h = r.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/markdown; charset=utf-8"),
            );
            h.insert(
                header::ETAG,
                HeaderValue::from_str(&format!("\"{rev}\"")).expect("число — допустимый заголовок"),
            );
            attachment_headers(&mut r, &format!("{stem}.md"));
            Ok(r)
        }
        Format::Pdf => {
            let pdf = pdf(st, p, &sc, rev, text).await?;
            let mut r = pdf.into_response();
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            );
            attachment_headers(&mut r, &format!("{stem}.pdf"));
            Ok(r)
        }
    }
}

/// Имя файла по имени заметки: управляющие и `/ \ : * ? " < > |` — `_`, без точек и пробелов в
/// конце (Windows их отрезает); пустое — `note`.
pub(crate) fn file_stem(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim().trim_end_matches(['.', ' ']);
    if s.is_empty() {
        "note".into()
    } else {
        s.into()
    }
}

/// Заголовки ответа-файла (см. модуль).
fn attachment_headers(r: &mut Response, filename: &str) {
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            rfc5987(filename)
        ))
        .expect("значение из ASCII: имя закодировано"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
}

/// Картинки документа: `(sha16, имя)` → путь в мире Typst.
struct Pics(HashMap<(String, String), String>);

impl TypstImages for Pics {
    fn image(&self, sha16: &str, filename: &str) -> Option<String> {
        self.0
            .get(&(sha16.to_string(), filename.to_string()))
            .cloned()
    }
}

/// Всё для сборки в пуле блокирующих задач.
struct Job {
    text: String,
    title: String,
    subtitle: String,
    description: Option<String>,
    keywords: Vec<String>,
    pics: Pics,
    images: Vec<zam_pdf::Image>,
    ident: String,
}

async fn pdf(
    st: &AppState,
    p: &Principal,
    sc: &NodeScope,
    rev: i64,
    text: String,
) -> Result<Vec<u8>, ApiError> {
    if text.len() > PDF_MAX_BYTES {
        return Err(ApiError::PayloadTooLarge(format!(
            "заметка больше {} КиБ — в PDF не собирается; выгрузите Markdown (format=md)",
            PDF_MAX_BYTES / 1024
        )));
    }
    let permit = st
        .pdf_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::PdfBusy {
            retry_after_s: RETRY_AFTER_S,
        })?;
    let ctx = RenderCtx {
        space: sc.space.id,
        viewer: Viewer::of(st, p, sc.owner, sc.role),
    };
    let (pics, images) = load_images(st, sc, ctx, &text).await?;
    let node = &sc.node;
    let fm = node.frontmatter.as_ref();
    let description = fm
        .and_then(|f| f.get("description"))
        .and_then(|d| d.as_str())
        .map(|d| agent_view::view(p, d).into_owned());
    let keywords = fm
        .and_then(|f| f.get("tags"))
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str())
                .map(|t| agent_view::view(p, t).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let job = Job {
        text,
        title: node.name.clone(),
        subtitle: format!(
            "{}: {} · ревизия {rev} · изменена {}",
            sc.space.name,
            node.path,
            node.updated_at.strftime("%Y-%m-%d %H:%M UTC")
        ),
        description,
        keywords,
        pics,
        images,
        ident: node.id.to_string(),
    };
    let task = tokio::task::spawn_blocking(move || {
        // слот — до конца сборки, даже если ответ уже ушёл по сроку
        let _permit = permit;
        build(&job)
    });
    match tokio::time::timeout(PDF_TIMEOUT, task).await {
        Err(_) => {
            tracing::warn!(node = %node.id, "PDF не собран за {} с", PDF_TIMEOUT.as_secs());
            Err(ApiError::Unavailable(format!(
                "PDF не собран за {} с — выгрузите Markdown (format=md)",
                PDF_TIMEOUT.as_secs()
            )))
        }
        Ok(Err(e)) => Err(ApiError::aborted("сборка PDF", &e)),
        Ok(Ok(r)) => r,
    }
}

/// Картинки-вложения текста (см. модуль): разрешение ссылок — как в HTML-рендере, файл — из
/// каталога блобов владельца базы заметки.
async fn load_images(
    st: &AppState,
    sc: &NodeScope,
    ctx: RenderCtx,
    text: &str,
) -> Result<(Pics, Vec<zam_pdf::Image>), ApiError> {
    let mut refs: Vec<(String, String)> = parse(text)
        .links
        .into_iter()
        .filter(|l| l.kind == LinkKind::Image)
        .filter_map(|l| match attachment_ref(&l.target) {
            Some((sha16, Some(name))) => Some((sha16, name)),
            _ => None,
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    refs.retain(|r| seen.insert(r.clone()));
    let store = BlobStore::new(&st.data_dir.blobs_dir(), sc.owner);
    let scope = attach_scope(ctx);
    let (mut map, mut images, mut total) = (HashMap::new(), Vec::new(), 0u64);
    for (sha16, name) in refs {
        if images.len() >= zam_pdf::MAX_IMAGES {
            break;
        }
        let Some((sha, _mime)) = resolve_attachment(&sc.db, &sha16, &name, scope).await? else {
            continue;
        };
        let path = store.path_of(&sha);
        let Ok(meta) = tokio::fs::metadata(&path).await else {
            continue;
        };
        if meta.len() > IMAGE_MAX_BYTES || total.saturating_add(meta.len()) > IMAGES_MAX_TOTAL {
            continue;
        }
        let Ok(data) = tokio::fs::read(&path).await else {
            continue;
        };
        let Some(format) = zam_pdf::sniff_image(&data) else {
            continue;
        };
        if !zam_pdf::image_fits(&data, format) {
            continue;
        }
        let Some(vpath) = zam_pdf::image_path(images.len(), format) else {
            break;
        };
        total += data.len() as u64;
        map.insert((sha16, name), vpath.clone());
        images.push(zam_pdf::Image {
            path: vpath,
            data: Arc::from(data),
        });
    }
    Ok((Pics(map), images))
}

/// Сборка с повторами (см. модуль «Отказ сборки»).
fn build(job: &Job) -> Result<Vec<u8>, ApiError> {
    let now = zam_store::time::now().to_zoned(jiff::tz::TimeZone::UTC);
    let created = zam_pdf::Moment {
        year: i32::from(now.year()),
        month: u8::try_from(now.month()).unwrap_or(1),
        day: u8::try_from(now.day()).unwrap_or(1),
        hour: u8::try_from(now.hour()).unwrap_or(0),
        minute: u8::try_from(now.minute()).unwrap_or(0),
        second: u8::try_from(now.second()).unwrap_or(0),
    };
    let creator = format!("ZeroAIMemory {}", env!("CARGO_PKG_VERSION"));
    let attempt = |body: &str, show_title: bool, images: &[zam_pdf::Image]| {
        zam_pdf::render(&zam_pdf::Document {
            title: &job.title,
            show_title,
            subtitle: &job.subtitle,
            description: job.description.as_deref(),
            keywords: &job.keywords,
            body,
            images,
            ident: &job.ident,
            creator: &creator,
            created,
        })
    };
    let markup = to_typst(&job.text, &job.pics);
    let show_title = markup
        .leading_h1
        .as_deref()
        .is_none_or(|h| h.trim() != job.title.trim());
    let first = attempt(&markup.body, show_title, &job.images);
    let err = match first {
        Ok(pdf) => return Ok(pdf),
        Err(e) => e,
    };
    tracing::warn!(node = %job.ident, error = %err, "PDF: разметка не собралась — повтор без картинок");
    if !job.images.is_empty() {
        let plain = to_typst(&job.text, &NoImages);
        match attempt(&plain.body, show_title, &[]) {
            Ok(pdf) => return Ok(pdf),
            Err(e) => {
                tracing::warn!(node = %job.ident, error = %e, "PDF без картинок не собрался");
            }
        }
    }
    let raw = format!(
        "#raw(block: true, {})",
        zam_markdown::typst_string(&job.text)
    );
    attempt(&raw, true, &[]).map_err(|e| {
        tracing::warn!(node = %job.ident, error = %e, "PDF исходником не собрался");
        ApiError::Internal(format!("сборка PDF: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_stem_cleans_names() {
        assert_eq!(file_stem("План: этап 1"), "План_ этап 1");
        assert_eq!(file_stem("a/b\\c*?\"<>|"), "a_b_c______");
        assert_eq!(file_stem("Отчёт. "), "Отчёт");
        assert_eq!(file_stem(" ... "), "note");
        assert_eq!(file_stem("x\u{7}y"), "x_y");
    }

    #[test]
    fn format_is_required() {
        assert_eq!(parse_format(Some("md")).unwrap(), Format::Md);
        assert_eq!(parse_format(Some("pdf")).unwrap(), Format::Pdf);
        assert!(parse_format(None).is_err());
        assert!(parse_format(Some("PDF")).is_err());
    }
}
