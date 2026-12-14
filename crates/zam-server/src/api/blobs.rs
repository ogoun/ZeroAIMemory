//! Вложения (§6.5, §12): `POST /blobs` и `GET /blobs/{sha256}/{filename}`.
//!
//! **Загрузка.** Multipart: сначала поле `node` (id живой заметки), затем `file`
//! с именем файла. Доступ — как запись в пространство узла; файл ложится в каталог блобов
//! владельца базы узла (узел общего решения — к владельцу решения, §11.6). Файл пишется потоком
//! (`BlobStore::put`), в памяти целиком не держится; больше
//! `limits.blob_max_bytes` → 413. MIME — `mime_guess` по имени, иначе тип части,
//! иначе `application/octet-stream`. Ответ 201 `{sha256, link, mime, size}`.
//!
//! **Отдача.** Пара (sha256, имя) должна быть привязана к узлу, который принципал
//! может читать (по токену — не в Human), иначе 404: сначала личная база, затем базы
//! владельцев чужих решений — только узлы пространства решения (отозванный или
//! неодобренный доступ — тот же 404, что и у несуществующей пары: без оракула; задача 8 M5,
//! правка ревью M-6; узлы и дерево решения по-прежнему отвечают 403 `solution-access`).
//! `?user=` выбирает пользователя
//! только для администратора (браузер не ставит `X-Zam-User` в `<img src>`);
//! для токена игнорируется, как и `X-Zam-User`. Файл отдаёт `ServeFile`
//! (`Range`/206, `If-Modified-Since`); `ETag` — `"<sha256>"` (содержимое неизменно),
//! `If-None-Match` проверяется здесь же. Заголовки безопасности — на любом ответе:
//! `nosniff`, CSP `sandbox`, `Content-Disposition` (`inline` только для безопасных
//! для показа типов). Ответы помечаются [`NoCompress`]: сжатие ломает `Range` и
//! бесполезно для медиа. Та же отдача (`serve`) — у файлов отчёта
//! (`GET /entries/{id}/attachments/…`, [`super::reports::view`]); блоб отчёта через
//! `/blobs/…` не отдаётся (пара привязана к записи, а не к узлу).
//!
//! **Документы вложений** (M5 §3). При загрузке вид определяется `zam_docs::sniff_file` по
//! содержимому файла без чтения его в память (zip — по центральному каталогу): поддерживаемый
//! вид ставит задание индексации вложения, поддерживаемый больше `docs.max_bytes` — `failed`
//! (`too_large`), остальное — `unsupported`. `GET /nodes/{id}/attachments` — список
//! вложений заметки с `extract_state` и `ocr_needed` (доступ — как чтение узла);
//! `DELETE /nodes/{id}/attachments/{sha256}/{filename}` — открепление (доступ — как запись
//! узла): `refcount − 1`, чанки и точки вложения удаляются, блоб остаётся; последняя ссылка
//! ставит файлу `mtime` «сейчас» — сборщик мусора уберёт его через `limits.blob_gc_days`
//! (M7.4 §7.4). Загрузка держит замок блобов пользователя от записи файла до привязки.
use axum::Json;
use axum::body::Body;
use axum::extract::multipart::{Field, MultipartError, MultipartRejection};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::io::StreamReader;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use zam_core::Id;
use zam_store::blobs::{check_filename, is_sha256};
use zam_store::{
    AttachmentDoc, BlobStore, DocIntake, NodeKind, StoreError, attach, blob_meta,
    blob_meta_in_space, detach, list_attachments,
};

use super::query;
use super::scope::{
    Mode, ScopeFilter, foreign_solutions, live, node_scope, owner_db, scope_allows_solution,
    scope_allows_team, skip_foreign, space_scope, user_db,
};
use crate::app::AppState;
use crate::auth::{Principal, USER_HEADER};
use crate::error::ApiError;

/// CSP ответа с блобом: документ (HTML, SVG) открывается в песочнице без скриптов.
pub const BLOB_CSP: &str =
    "sandbox; default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'";
/// Кэширование блоба: копия в браузере — только со сверкой (`no-cache`): каждый показ проходит
/// проверку прав (отзыв доступа, выход), неизменный файл — дешёвым 304 по `ETag` (аудит A08).
const BLOB_CACHE: &str = "private, no-cache";
/// Предел длины значения поля `node`, байт (id — 26 символов).
const NODE_FIELD_MAX: usize = 128;

/// Метка ответа, который не сжимается (см. `app::router`).
#[derive(Debug, Clone, Copy)]
pub struct NoCompress;

/// Обрыв потока тела из-за предела `DefaultBodyLimit`.
#[derive(Debug)]
struct BodyTooLarge;
impl std::fmt::Display for BodyTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("тело запроса превышает предел")
    }
}
impl std::error::Error for BodyTooLarge {}

/// Ошибка разбора multipart клиента (не сервера).
#[derive(Debug)]
struct ClientStream(String);
impl std::fmt::Display for ClientStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ClientStream {}

pub(crate) fn stream_err(e: MultipartError) -> std::io::Error {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        std::io::Error::other(BodyTooLarge)
    } else {
        std::io::Error::new(std::io::ErrorKind::InvalidData, ClientStream(e.body_text()))
    }
}

pub(crate) fn multipart_err(e: MultipartError) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::PayloadTooLarge("тело запроса превышает предел".into())
    } else {
        ApiError::BadRequest(format!("некорректный multipart: {}", e.body_text()))
    }
}

/// Запись блоба оборвана пределом: размер потока (`limit` [`BlobStore::put`]) или тела запроса.
pub(crate) fn put_too_large(e: &StoreError) -> bool {
    match e {
        StoreError::BadInput(m) => m == "too large",
        StoreError::Io(io) => io.get_ref().is_some_and(|r| r.is::<BodyTooLarge>()),
        _ => false,
    }
}

/// Ошибка записи блоба → ответ.
pub(crate) fn put_err(e: StoreError, limit: u64) -> ApiError {
    match e {
        StoreError::BadInput(m) if m == "too large" => {
            ApiError::PayloadTooLarge(format!("вложение больше предела {limit} байт"))
        }
        StoreError::Io(io) if io.get_ref().is_some_and(|r| r.is::<BodyTooLarge>()) => {
            ApiError::PayloadTooLarge(format!("вложение больше предела {limit} байт"))
        }
        StoreError::Io(io) if io.get_ref().is_some_and(|r| r.is::<ClientStream>()) => {
            ApiError::BadRequest(format!("некорректный multipart: {io}"))
        }
        other => other.into(),
    }
}

pub(crate) async fn next_field(mp: &mut Multipart) -> Result<Option<Field<'_>>, ApiError> {
    mp.next_field().await.map_err(multipart_err)
}

/// Значение короткого текстового поля без чтения лишнего в память.
async fn small_text(mut f: Field<'_>, max: usize) -> Result<String, ApiError> {
    let mut buf = Vec::new();
    while let Some(chunk) = f.chunk().await.map_err(multipart_err)? {
        buf.extend_from_slice(&chunk);
        if buf.len() > max {
            return Err(ApiError::BadRequest("поле node слишком длинное".into()));
        }
    }
    String::from_utf8(buf).map_err(|_| ApiError::BadRequest("поле node не UTF-8".into()))
}

/// MIME: по имени, иначе тип части (если разбирается), иначе octet-stream.
pub fn pick_mime(filename: &str, part: Option<&str>) -> String {
    if let Some(m) = mime_guess::from_path(filename).first() {
        return m.essence_str().to_string();
    }
    part.and_then(|p| p.parse::<mime_guess::mime::Mime>().ok())
        .map(|m| m.essence_str().to_string())
        .unwrap_or_else(|| "application/octet-stream".into())
}

/// `POST /blobs` → 201 `{sha256, link, mime, size}`.
pub async fn upload(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut mp = mp.map_err(|e| ApiError::BadRequest(format!("ожидается multipart: {e}")))?;
    let f = next_field(&mut mp)
        .await?
        .ok_or_else(|| ApiError::BadRequest("нет поля node".into()))?;
    if f.name() != Some("node") {
        return Err(ApiError::BadRequest(
            "первым должно идти поле node, затем file".into(),
        ));
    }
    let node = small_text(f, NODE_FIELD_MAX).await?;
    let sc = node_scope(&st, &p, &headers, node.trim(), Mode::Write).await?;
    live(&sc)?;
    if sc.node.kind != NodeKind::Note {
        return Err(ApiError::BadRequest(
            "вложение привязывается только к заметке".into(),
        ));
    }
    // вложение — изменение заметки по матрице certainty (§7.5; с M4 к axiom — любому
    // автору): проверка до приёма файла, окончательная — в транзакции привязки
    let author = crate::attrib::attribution(&p, &headers, None)?.author_kind;
    zam_store::check_certainty(
        author,
        sc.node.certainty,
        &zam_store::CertaintyChange::ModifyOther,
        None,
        None,
    )
    .map_err(zam_store::StoreError::from)?;
    let f = next_field(&mut mp)
        .await?
        .ok_or_else(|| ApiError::BadRequest("нет поля file".into()))?;
    if f.name() != Some("file") {
        return Err(ApiError::BadRequest(
            "после node ожидается поле file".into(),
        ));
    }
    let filename = f
        .file_name()
        .map(str::to_string)
        .ok_or_else(|| ApiError::BadRequest("у поля file нет имени файла".into()))?;
    check_filename(&filename)?;
    let mime = pick_mime(&filename, f.content_type());
    let limit = st.cfg.limits.blob_max_bytes as u64;
    let store = BlobStore::new(&st.data_dir.blobs_dir(), sc.owner);
    // от записи файла до строки привязки сборщик мусора этого пользователя не работает (M7.4 §7.4)
    let share = store.share().await;
    let reader = StreamReader::new(f.map_err(stream_err));
    let (sha, size) = store
        .put(reader, limit)
        .await
        .map_err(|e| put_err(e, limit))?;
    let limits = st.cfg.docs.limits();
    let kind = sniff_blob(store.path_of(&sha), filename.clone(), limits.clone()).await;
    let intake = DocIntake::classify(kind, size, limits.max_bytes);
    let link = attach(
        &sc.db, sc.node.id, &sha, size, &filename, &mime, intake, author,
    )
    .await?;
    drop(share);
    st.render_gen.bump_user(sc.owner);
    // задание извлечения — конвейеру документов
    st.docs.notify();
    tracing::info!(node = %sc.node.id, sha256 = %sha, size, "вложение загружено");
    Ok((
        StatusCode::CREATED,
        Json(json!({ "sha256": sha, "link": link, "mime": mime, "size": size })),
    ))
}

/// Вид документа файла блоба `filename` (`zam_docs::sniff_file`): файл в память не читается —
/// zip по центральному каталогу (число записей — по `limits.max_entries`) и началу
/// `[Content_Types].xml`/`mimetype`, остальное — по началу файла. Размер против `max_bytes`
/// решает вызывающий ([`DocIntake::classify`]). Ошибка чтения — `None` (вложение без
/// индексации, загрузка не падает).
pub(crate) async fn sniff_blob(
    path: std::path::PathBuf,
    filename: String,
    limits: zam_docs::Limits,
) -> Option<zam_docs::DocKind> {
    let name = path.clone();
    let res = tokio::task::spawn_blocking(move || {
        let f = std::io::BufReader::new(std::fs::File::open(&path)?);
        zam_docs::sniff_file(f, &filename, &limits)
    })
    .await;
    match res {
        Ok(Ok(k)) => k,
        Ok(Err(e)) => {
            tracing::warn!(path = %name.display(), error = %e, "вид вложения не определён");
            None
        }
        Err(e) => {
            tracing::warn!(error = %e, "вид вложения не определён: задача прервана");
            None
        }
    }
}

/// `GET /nodes/{id}/attachments` → `[{id, sha256, filename, mime, size, extract_state,
/// extract_error, ocr_needed, extract_partial, link, created_at}]` живой заметки;
/// `extract_partial` — разобран не полностью: не уложился в срок (M8.10 §5.3).
pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let sc = node_scope(&st, &p, &headers, &id, Mode::Read).await?;
    live(&sc)?;
    let docs = list_attachments(&sc.db, sc.node.id).await?;
    let fingerprint = st.docs.ocr_fingerprint().unwrap_or_default();
    let mut out = Vec::with_capacity(docs.len());
    for doc in &docs {
        let mut value = doc_json(doc);
        if doc.ocr_state.is_some() || doc.ocr_needed {
            let counts = zam_store::ocr_counts(&sc.db, &doc.blob_sha256, fingerprint).await?;
            value["ocr_pages"] = json!({
                "total": counts.total, "done": counts.done,
                "empty": counts.empty, "failed": counts.failed,
            });
        }
        out.push(value);
    }
    Ok(Json(out))
}

fn doc_json(d: &AttachmentDoc) -> Value {
    json!({
        "id": d.id,
        "sha256": d.blob_sha256,
        "filename": d.filename,
        "mime": d.mime,
        "size": d.size,
        "extract_state": d.extract_state,
        "extract_error": d.extract_error,
        "ocr_needed": d.ocr_needed,
        "ocr_state": d.ocr_state,
        "ocr_error": d.ocr_error,
        "extract_partial": d.extract_partial,
        "link": zam_store::attachment_link(&d.blob_sha256, &d.filename),
        "created_at": zam_store::time::fmt_ts(d.created_at),
    })
}

/// `DELETE /nodes/{id}/attachments/{sha256}/{filename}` → 204 (открепление).
pub async fn remove(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path((id, sha, filename)): Path<(String, String, String)>,
) -> Result<StatusCode, ApiError> {
    check_sha(&sha)?;
    let sc = node_scope(&st, &p, &headers, &id, Mode::Write).await?;
    live(&sc)?;
    let attrib = crate::attrib::attribution(&p, &headers, None)?;
    let store = BlobStore::new(&st.data_dir.blobs_dir(), sc.owner);
    detach(&sc.db, &store, sc.node.id, &sha, &filename, &attrib).await?;
    st.render_gen.bump_user(sc.owner);
    tracing::info!(node = %sc.node.id, sha256 = %sha, "вложение откреплено");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
pub struct BlobQuery {
    /// Пользователь (только для администратора).
    pub(crate) user: Option<String>,
}

/// Показывается в браузере сам (`inline`); остальное — только скачивание.
fn inline_ok(mime: &str) -> bool {
    let m = mime.to_ascii_lowercase();
    (m.starts_with("image/") && m != "image/svg+xml")
        || m.starts_with("video/")
        || m.starts_with("audio/")
        || m == "application/pdf"
}

/// Типы, которые браузер исполняет или применяет к странице при подключении по URL (`<script>`,
/// `import`, `Worker`, `<link rel=stylesheet>`, XSLT, WebAssembly): JavaScript (все MIME
/// JavaScript по WHATWG MIME Sniffing), CSS, XSLT, WebAssembly. Блоб такого типа с того же origin
/// обошёл бы CSP WebUI (`script-src 'self'`): `nosniff` пропускает скрипт, тип которого —
/// JavaScript, а `Content-Disposition: attachment` подключению не мешает.
fn executable_mime(mime: &str) -> bool {
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
            | "text/css"
            | "text/xsl"
            | "application/xslt+xml"
            | "application/wasm"
    ) || essence.ends_with("+javascript")
}

/// `Content-Type` ответа с блобом: исполняемые типы ([`executable_mime`]) — как
/// `application/octet-stream` (с `nosniff` браузер не подключит файл ни скриптом, ни стилем;
/// скачивание и имя файла — прежние). Остальное — как записано: SVG и изображения в `<img>`,
/// PDF во встроенном просмотрщике (финальное ревью M5, I-3).
fn served_mime(mime: &str) -> &str {
    if executable_mime(mime) {
        "application/octet-stream"
    } else {
        mime
    }
}

/// RFC 5987 `attr-char`; остальное — `%XX` от байтов UTF-8 (и имя файла экспорта заметки, M8.6).
pub(crate) fn rfc5987(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `Content-Disposition` для имени и типа.
pub fn disposition(mime: &str, filename: &str) -> String {
    if inline_ok(mime) {
        "inline".into()
    } else {
        format!("attachment; filename*=UTF-8''{}", rfc5987(filename))
    }
}

fn if_none_match_hits(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|t| t == "*" || t.strip_prefix("W/").unwrap_or(t) == etag)
}

/// Заголовки безопасности и кэширования любого ответа с блобом.
fn decorate(r: &mut Response, mime: &str, filename: &str, etag: &str) {
    let h = r.headers_mut();
    let ct = HeaderValue::from_str(served_mime(mime))
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_TYPE, ct);
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition(mime, filename))
            .expect("значение из ASCII: тип проверен, имя закодировано"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(BLOB_CSP),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(BLOB_CACHE));
    h.insert(
        header::ETAG,
        HeaderValue::from_str(etag).expect("sha256 hex — допустимый заголовок"),
    );
    r.extensions_mut().insert(NoCompress);
}

/// Заголовки запроса, которые учитывает `ServeFile`.
const FORWARDED: [header::HeaderName; 4] = [
    header::RANGE,
    header::IF_RANGE,
    header::IF_MODIFIED_SINCE,
    header::IF_UNMODIFIED_SINCE,
];

/// Владелец базы с привязкой пары (sha256, имя) и её MIME: личная база, затем базы
/// владельцев чужих решений в пределах пространства решения.
async fn locate_blob(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    sha: &str,
    filename: &str,
) -> Result<(Id, String), ApiError> {
    // Human своей базы — человеку (сессия WebUI), токену — нет
    let human = p.is_human();
    let (user, db) = user_db(st, p, headers).await?;
    // ограниченный токен (M8.2 §1.2) — только пространства его области, вне неё — как отсутствие
    let filter = ScopeFilter::of(p, &db).await?;
    match filter.ids() {
        None => {
            if let Some((mime, _)) = blob_meta(&db, sha, filename, human).await? {
                return Ok((user.id, mime));
            }
        }
        Some(ids) => {
            for space in ids {
                if let Some((mime, _)) = blob_meta_in_space(&db, sha, filename, space).await? {
                    return Ok((user.id, mime));
                }
            }
        }
    }
    if scope_allows_team(p)
        && let Ok(team) = space_scope(st, p, headers, "team", Mode::Read).await
        && let Some((mime, _)) = blob_meta_in_space(&team.db, sha, filename, team.space.id).await?
    {
        return Ok((team.owner, mime));
    }
    for (info, role) in foreign_solutions(st, p, &user).await? {
        // неодобренный или отозванный доступ — как отсутствие: тот же 404, без 403
        // `solution-access`, иначе ответ подтверждает существование пары sha–имя (ревью задачи 8
        // M5, M-6; так же, как у превью); решение вне области токена — тоже
        if role.is_err() || !scope_allows_solution(p, info.guid.as_str()) {
            continue;
        }
        let Some(odb) = owner_db(st, &info).await else {
            continue;
        };
        match blob_meta_in_space(&odb, sha, filename, info.space_id).await {
            Ok(Some((mime, _))) => {
                return Ok((info.owner_id, mime));
            }
            Ok(None) => {}
            Err(e) => skip_foreign(&info, &e),
        }
    }
    Err(ApiError::NotFound)
}

/// `GET /blobs/{sha256}/{filename}[?user=]`.
pub async fn download(
    State(st): State<AppState>,
    p: Principal,
    method: Method,
    mut headers: HeaderMap,
    Path((sha, filename)): Path<(String, String)>,
    q: Result<Query<BlobQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let q = query(q)?;
    check_sha(&sha)?;
    admin_user(&p, &mut headers, q.user.as_deref())?;
    let (owner, mime) = locate_blob(&st, &p, &headers, &sha, &filename).await?;
    serve(&st, owner, &sha, &filename, &mime, method, &headers).await
}

/// `sha256` пути: 64 hex в нижнем регистре, иначе 400.
pub(crate) fn check_sha(sha: &str) -> Result<(), ApiError> {
    if is_sha256(sha) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "sha256: 64 символа hex в нижнем регистре".into(),
        ))
    }
}

/// `?user=` администратора — как `X-Zam-User` (браузер не ставит заголовок в `<img src>`);
/// у остальных принципалов параметр игнорируется.
pub(crate) fn admin_user(
    p: &Principal,
    headers: &mut HeaderMap,
    user: Option<&str>,
) -> Result<(), ApiError> {
    if p.is_admin()
        && let Some(u) = user
    {
        let v = HeaderValue::from_str(u)
            .map_err(|_| ApiError::BadRequest("некорректный user".into()))?;
        headers.insert(USER_HEADER, v);
    }
    Ok(())
}

/// Отдача блоба `sha` из каталога владельца `owner` с заголовками [`decorate`]: `ServeFile`
/// (`Range`/206, `If-Modified-Since`), `If-None-Match` — 304; нет файла — 404 с WARN.
pub(crate) async fn serve(
    st: &AppState,
    owner: Id,
    sha: &str,
    filename: &str,
    mime: &str,
    method: Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let path = BlobStore::new(&st.data_dir.blobs_dir(), owner).path_of(sha);
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        tracing::warn!(sha256 = %sha, "файл блоба отсутствует при записи о привязке");
        return Err(ApiError::NotFound);
    }
    let etag = format!("\"{sha}\"");
    if if_none_match_hits(headers, &etag) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        decorate(&mut r, mime, filename, &etag);
        return Ok(r);
    }
    let mut req = Request::builder().method(method).uri("/");
    for name in FORWARDED {
        for v in headers.get_all(&name) {
            req = req.header(&name, v);
        }
    }
    let req = req
        .body(Body::empty())
        .map_err(|e| ApiError::Internal(format!("запрос к файлу: {e}")))?;
    let resp = ServeFile::new(&path)
        .oneshot(req)
        .await
        .map_err(|e| ApiError::Internal(format!("отдача файла: {e}")))?;
    let mut r = resp.map(Body::new);
    decorate(&mut r, mime, filename, &etag);
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposition_rules() {
        for m in ["image/png", "video/mp4", "audio/mpeg", "application/pdf"] {
            assert_eq!(disposition(m, "a"), "inline", "{m}");
        }
        assert_eq!(
            disposition("image/svg+xml", "a b.svg"),
            "attachment; filename*=UTF-8''a%20b.svg"
        );
        assert_eq!(
            disposition("text/html", "\"x\";.html"),
            "attachment; filename*=UTF-8''%22x%22%3B.html"
        );
    }

    #[test]
    fn executable_types_served_as_octet_stream() {
        for m in [
            "text/javascript",
            "application/javascript; charset=utf-8",
            "Text/JavaScript",
            "application/x-javascript",
            "text/ecmascript",
            "text/jscript",
            "text/css",
            "text/xsl",
            "application/xslt+xml",
            "application/wasm",
        ] {
            assert_eq!(served_mime(m), "application/octet-stream", "{m}");
            assert!(disposition(m, "a").starts_with("attachment"), "{m}");
        }
        // показ в браузере и просмотрщики не ломаются
        for m in [
            "image/png",
            "image/svg+xml",
            "application/pdf",
            "text/html",
            "text/plain",
            "application/json",
            "application/xml",
            "video/mp4",
        ] {
            assert_eq!(served_mime(m), m, "{m}");
        }
    }

    #[test]
    fn mime_choice() {
        assert_eq!(pick_mime("a.png", Some("text/plain")), "image/png");
        assert_eq!(pick_mime("a.zamx", Some("text/plain")), "text/plain");
        assert_eq!(
            pick_mime("a.zamx", Some("плохой")),
            "application/octet-stream"
        );
        assert_eq!(pick_mime("a", None), "application/octet-stream");
    }

    #[test]
    fn etag_match() {
        let mut h = HeaderMap::new();
        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"x\", W/\"y\""),
        );
        assert!(if_none_match_hits(&h, "\"y\""));
        assert!(!if_none_match_hits(&h, "\"z\""));
    }
}
