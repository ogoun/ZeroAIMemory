//! Импорт документов в заметки (M8.6 §3–§4, признак `doc_import`): анализ пакета файлов и запись
//! выбранных заметками.
//!
//! **`POST /spaces/{space}/docs/import/preview`** — `multipart/form-data`, поле `file`
//! повторяется (другие поля — 400). Право — запись в пространство, как у создания заметки
//! (иначе 403; Human по токену — 404). Файлы пишутся потоком во временный каталог анализа
//! ([`crate::docs::import`]): файл больше `limits.blob_max_bytes` (предел вложения) — отказ
//! `too_large` без записи, сверх 50 файлов — отказ `batch`; тело целиком — не больше
//! [`body_max`] (413). Каждый принятый файл преобразуется в рабочем процессе превью
//! ([`crate::docs::DocPool::markdown`]: вид, Markdown, заголовок, предупреждения; больше
//! `docs.max_bytes` — `too_large` без разбора) под разрешением полосы импорта
//! ([`crate::docs::preview::Previews::import_permit`], M8.10 §6): интерактивным превью остаётся
//! свободный процесс. Ответ 200 `{token, expires_at, files: [{i, name,
//! size, kind, ok, reason?, reason_code?, title?, title_source, chars, preview, warnings}]}`;
//! `preview` — начало Markdown (до [`PREVIEW_CHARS`] символов), `reason_code` — машинный код
//! причины отказа ([`zam_docs::Refusal::code`], поле сверх контракта §4). Анализ живёт 30 минут.
//!
//! **`POST /spaces/{space}/docs/import/commit`** `{token, folder, attach_original, items: [{i,
//! title}]}` → 200 `{created: [{i, id, path, warnings?}], errors: [{i, reason}]}`. Токен
//! неизвестный, истёкший, уже записанный, чужого пользователя или пространства — 404
//! `/problems/import-expired` «анализ устарел — добавьте файлы снова». Каждый файл — своя
//! запись заметки тем же кодом, что `POST /nodes` (`create_note_in`: предел, сканер секретов и
//! предупреждения, индексация, уведомления); частичный успех допустим. Путь — `<folder>/<имя из
//! заголовка>` ([`zam_docs::markdown::note_name`]: `/` и `\` — «-», управляющие — пробел, до
//! 200 байт); занятое имя — ошибка файла «заметка с таким именем уже есть — измените
//! заголовок», без перезаписи. Заголовок, сменённый человеком, меняет и строку `# …` в начале
//! ([`zam_docs::markdown::retitle`]). `l0` — штатный авто-L0 хранилища (первый абзац,
//! маскированный) **[решение исполнителя M8.6]**: явный `l0` прошёл бы мимо маски секретов.
//! `attach_original` (по умолчанию `true`) — исходный файл вложением заметки и строка
//! «Исходный файл: [имя](_attachments/…)» в конце (ссылка — как у `POST /blobs`, sha256 считается
//! до записи заметки); вложение не удалось — заметка остаётся, предупреждение
//! `source_not_attached: …` у созданной. После записи каталог анализа удаляется.
//!
//! Поля тела `commit` разбираются нестрого (лишние пропускаются): `folder` — пусто или
//! отсутствует — корень пространства; `title` пункта отсутствует или пуст — заголовок анализа.
//!
//! **Правила проекта** (M9.1, правила проекта §5.4): по токену без `rules.agent_write` папка в
//! каталоге `rules/` решения — 403 с текстом отказа до записи (анализ не расходуется); путь файла
//! `rules` в корне — ошибка этого файла с тем же текстом.

use std::collections::HashSet;
use std::path::Path as FsPath;

use axum::Json;
use axum::body::Bytes;
use axum::extract::multipart::{Field, MultipartRejection};
use axum::extract::rejection::BytesRejection;
use axum::extract::{Multipart, Path, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use zam_core::Id;
use zam_docs::Refusal;
use zam_docs::markdown::{note_name, retitle, source_line};
use zam_store::{BlobStore, DocIntake, NodePath, attach};

use super::blobs::{multipart_err, next_field, pick_mime, sniff_blob};
use super::json_body;
use super::nodes::write::{NoteReq, create_note_in};
use super::scope::{MemScope, Mode, guard_project_rules, space_scope};
use crate::app::AppState;
use crate::auth::Principal;
use crate::docs::ParseFailure;
use crate::docs::import::{self as stage, DirGuard, FileMeta, Meta};
use crate::error::ApiError;

/// Файлов в пакете, не больше (§2).
pub const FILES_MAX: usize = 50;
/// Частей multipart вообще (сверх [`FILES_MAX`] файлы лишь перечисляются с отказом).
const PARTS_MAX: usize = 1000;
/// Предел тела анализа сверх одного вложения: суммарно файлов — не больше 512 МиБ, но не меньше
/// одного вложения `blob_max_bytes` **[решение исполнителя M8.6]**.
pub const BATCH_BYTES: usize = 512 * 1024 * 1024;
/// Запас тела на заголовки частей multipart.
const PARTS_OVERHEAD: usize = 1024 * 1024;
/// Символов предпросмотра Markdown.
pub const PREVIEW_CHARS: usize = 1200;
/// Запас под строку исходного файла и правку заголовка в пределе заметки.
const NOTE_RESERVE: usize = 8 * 1024;
/// Предел имени файла, символов.
const NAME_MAX: usize = 200;

/// Предел тела `preview`: [`BATCH_BYTES`], но не меньше одного вложения, плюс заголовки частей.
pub fn body_max(blob_max_bytes: usize) -> usize {
    BATCH_BYTES
        .max(blob_max_bytes)
        .saturating_add(PARTS_OVERHEAD)
}

/// Предел Markdown заметки при анализе: `note_max_bytes` без запаса под строку исходника.
fn md_cap(note_max_bytes: usize) -> u64 {
    note_max_bytes.saturating_sub(NOTE_RESERVE).max(1024) as u64
}

/// Имя файла из заголовка части: последний сегмент пути, без управляющих символов, не длиннее
/// [`NAME_MAX`]; пустое — «файл».
fn clean_name(raw: Option<&str>) -> String {
    let base = raw
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let s: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX)
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() || s == "." || s == ".." {
        "файл".into()
    } else {
        s
    }
}

/// Имя вложения исходника: допустимое имя файла (`check_filename`), иначе с заменой символов.
fn attachment_name(name: &str) -> String {
    if zam_store::blobs::check_filename(name).is_ok() {
        return name.to_string();
    }
    let s: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    if zam_store::blobs::check_filename(&s).is_ok() {
        s
    } else {
        "document".into()
    }
}

/// Отказ файла с причиной.
fn refused(i: usize, name: String, size: u64, kind: &str, code: &str, reason: String) -> FileMeta {
    FileMeta {
        i,
        name,
        size,
        kind: kind.to_string(),
        ok: false,
        reason: Some(reason),
        reason_code: Some(code.to_string()),
        title: None,
        title_source: "filename".into(),
        chars: 0,
        preview: String::new(),
        warnings: Vec::new(),
        recognize: false,
    }
}

fn mib(n: u64) -> u64 {
    n.div_ceil(1024 * 1024)
}

/// Часть `file` — в файл `path` не больше `limit` байт: `(размер, поместился ли)`. Сверх
/// предела часть дочитывается без записи (следующие файлы пакета ещё впереди), файл удаляется.
async fn save_part(mut f: Field<'_>, path: &FsPath, limit: u64) -> Result<(u64, bool), ApiError> {
    let mut out = tokio::fs::File::create(path)
        .await
        .map_err(|e| ApiError::Internal(format!("файл анализа: {e}")))?;
    let mut size = 0u64;
    let mut fits = true;
    while let Some(chunk) = f.chunk().await.map_err(multipart_err)? {
        size += chunk.len() as u64;
        if size > limit {
            fits = false;
            continue;
        }
        out.write_all(&chunk)
            .await
            .map_err(|e| ApiError::Internal(format!("файл анализа: {e}")))?;
    }
    out.flush()
        .await
        .map_err(|e| ApiError::Internal(format!("файл анализа: {e}")))?;
    drop(out);
    if !fits {
        let _ = tokio::fs::remove_file(path).await;
    }
    Ok((size, fits))
}

/// Первые `n` символов.
fn head_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// `POST /spaces/{space}/docs/import/preview` → 200 анализ пакета.
pub async fn preview(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(space): Path<String>,
    mp: Result<Multipart, MultipartRejection>,
) -> Result<Json<Value>, ApiError> {
    let sc = space_scope(&st, &p, &headers, &space, Mode::Write).await?;
    let mut mp = mp.map_err(|e| ApiError::BadRequest(format!("ожидается multipart: {e}")))?;
    let root = stage::root(st.data_dir.root());
    stage::sweep(root.clone(), Some(sc.user.id)).await;
    let token = stage::new_token();
    let dir = root.join(&token);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError::Internal(format!("каталог анализа: {e}")))?;
    let guard = DirGuard::new(dir);
    let blob_limit = st.cfg.limits.blob_max_bytes as u64;
    let docs_limit = st.cfg.docs.max_bytes;
    let mut files: Vec<FileMeta> = Vec::new();
    // принятые файлы: номер, имя, размер
    let mut accepted: Vec<(usize, String, u64)> = Vec::new();
    while let Some(f) = next_field(&mut mp).await? {
        if f.name() != Some("file") {
            return Err(ApiError::BadRequest(format!(
                "неизвестное поле {:?}: ожидаются поля file",
                f.name().unwrap_or_default()
            )));
        }
        let i = files.len();
        if i >= PARTS_MAX {
            return Err(ApiError::BadRequest(format!(
                "в пакете больше {PARTS_MAX} частей"
            )));
        }
        let name = clean_name(f.file_name());
        let path = stage::src_path(guard.path(), i);
        if i >= FILES_MAX {
            let (size, _) = save_part(f, &path, 0).await?;
            let r = Refusal::Batch;
            files.push(refused(
                i,
                name,
                size,
                "unknown",
                r.code(),
                r.reason().into(),
            ));
            continue;
        }
        let (size, fits) = save_part(f, &path, blob_limit).await?;
        if !fits {
            let r = Refusal::TooLarge;
            let reason = format!("файл больше предела вложения ({} МиБ)", mib(blob_limit));
            files.push(refused(i, name, size, "unknown", r.code(), reason));
            continue;
        }
        files.push(refused(i, name.clone(), size, "unknown", "", String::new()));
        accepted.push((i, name, size));
    }
    if files.is_empty() {
        return Err(ApiError::BadRequest("нет файлов: поле file".into()));
    }
    let cap = md_cap(st.cfg.limits.note_max_bytes);
    let pool = st.previews.pool();
    for (i, name, size) in accepted {
        let src = stage::src_path(guard.path(), i);
        let fm = if size > docs_limit {
            let r = Refusal::TooLarge;
            let reason = format!(
                "файл больше предела разбора документов ({} МиБ)",
                mib(docs_limit)
            );
            refused(i, name, size, "unknown", r.code(), reason)
        } else {
            // полоса импорта: файл читается в память, когда до него дошла очередь; разрешение
            // уходит в пул с заданием и снимается после разбора — и когда запрос оборван
            let lane = st.previews.import_permit().await;
            let bytes = tokio::fs::read(&src)
                .await
                .map_err(|e| ApiError::Internal(format!("файл анализа: {e}")))?;
            let parsed = pool
                .markdown(Bytes::from(bytes), name.clone(), cap, Some(lane))
                .await;
            match parsed {
                Ok(m) => match m.refusal.as_deref().and_then(Refusal::from_code) {
                    None => {
                        tokio::fs::write(stage::md_path(guard.path(), i), &m.markdown)
                            .await
                            .map_err(|e| ApiError::Internal(format!("файл анализа: {e}")))?;
                        FileMeta {
                            i,
                            name,
                            size,
                            kind: m.kind,
                            ok: true,
                            reason: None,
                            reason_code: None,
                            chars: m.markdown.chars().count(),
                            preview: head_chars(&m.markdown, PREVIEW_CHARS),
                            title: Some(m.title),
                            title_source: m.title_source,
                            warnings: m.warnings,
                            recognize: false,
                        }
                    }
                    Some(r)
                        if matches!(r, Refusal::Image | Refusal::Scan)
                            && st.docs.ocr_available() =>
                    {
                        FileMeta {
                            i,
                            name: name.clone(),
                            size,
                            kind: m.kind,
                            ok: true,
                            reason: None,
                            reason_code: None,
                            title: Some(name),
                            title_source: "filename".into(),
                            chars: 0,
                            preview: String::new(),
                            warnings: Vec::new(),
                            recognize: true,
                        }
                    }
                    Some(r) => refused(i, name, size, &m.kind, r.code(), r.reason().into()),
                },
                Err(f) => {
                    let r = match f {
                        ParseFailure::Timeout => Refusal::Timeout,
                        ParseFailure::Crash | ParseFailure::Oom => Refusal::Failed,
                        ParseFailure::Doc(zam_docs::DocError::TooLarge) => Refusal::TooLarge,
                        ParseFailure::Doc(_) => Refusal::Damaged,
                    };
                    tracing::warn!(reason = f.reason(), "импорт документа: разбор не удался");
                    refused(i, name, size, "unknown", r.code(), r.reason().into())
                }
            }
        };
        if !fm.ok {
            let _ = tokio::fs::remove_file(&src).await;
        }
        files[i] = fm;
    }
    let now = stage::now_secs();
    let meta = Meta {
        user: sc.user.id,
        owner: sc.owner,
        space: sc.space.id,
        created: now,
        expires: now + stage::TTL.as_secs(),
        files,
    };
    stage::save(guard.path(), &meta)
        .await
        .map_err(|e| ApiError::Internal(format!("итог анализа: {e}")))?;
    guard.keep();
    let expires_at = jiff::Timestamp::from_second(meta.expires as i64)
        .map(zam_store::time::fmt_ts)
        .unwrap_or_default();
    tracing::info!(
        user = %sc.user.id,
        space = %sc.space.id,
        files = meta.files.len(),
        ok = meta.files.iter().filter(|f| f.ok).count(),
        "анализ импорта документов"
    );
    Ok(Json(json!({
        "token": token,
        "expires_at": expires_at,
        "files": meta.files,
    })))
}

#[derive(Deserialize)]
pub struct CommitItem {
    i: usize,
    title: Option<String>,
    #[serde(default)]
    recognize: bool,
}

#[derive(Deserialize)]
pub struct CommitReq {
    token: String,
    folder: Option<String>,
    attach_original: Option<bool>,
    items: Vec<CommitItem>,
}

/// Папка назначения: пусто — корень; иначе проверенный путь узла (ведущие и замыкающие `/`
/// отбрасываются).
fn folder_of(raw: Option<&str>) -> Result<String, ApiError> {
    let f = raw.unwrap_or_default().trim().trim_matches('/');
    if f.is_empty() {
        return Ok(String::new());
    }
    NodePath::parse(f)
        .map(|p| p.as_str().to_string())
        .map_err(|e| ApiError::BadRequest(format!("folder: {e}")))
}

/// Текст ошибки записи заметки для файла: занятое имя — понятной фразой.
fn note_error(e: ApiError) -> String {
    match e {
        ApiError::Conflict { detail, .. } if detail.contains("уже занят") => {
            "заметка с таким именем уже есть — измените заголовок".into()
        }
        ApiError::Internal(m) => {
            tracing::warn!(error = %m, "импорт документа: заметка не записана");
            "внутренняя ошибка записи заметки".into()
        }
        e => e.to_string(),
    }
}

/// sha256 файла (hex) вне потока async.
async fn file_sha256(path: std::path::PathBuf) -> std::io::Result<String> {
    tokio::task::spawn_blocking(move || {
        use sha2::Digest as _;
        use std::io::Read as _;
        let mut f = std::fs::File::open(path)?;
        let mut h = sha2::Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Исходный файл — вложением заметки `node` (как `POST /blobs`: блоб владельца базы, вид
/// документа, задание индексации).
async fn attach_source(
    st: &AppState,
    sc: &MemScope,
    node: Id,
    src: &FsPath,
    filename: &str,
    author: zam_store::AuthorKind,
) -> Result<(), String> {
    let limit = st.cfg.limits.blob_max_bytes as u64;
    let store = BlobStore::new(&st.data_dir.blobs_dir(), sc.owner);
    let share = store.share().await;
    let file = tokio::fs::File::open(src)
        .await
        .map_err(|e| format!("файл анализа: {e}"))?;
    let (sha, size) = store.put(file, limit).await.map_err(|e| e.to_string())?;
    let limits = st.cfg.docs.limits();
    let kind = sniff_blob(store.path_of(&sha), filename.to_string(), limits.clone()).await;
    let intake = DocIntake::classify(kind, size, limits.max_bytes);
    let mime = pick_mime(filename, None);
    attach(&sc.db, node, &sha, size, filename, &mime, intake, author)
        .await
        .map_err(|e| e.to_string())?;
    drop(share);
    Ok(())
}

/// Одна заметка из файла анализа `f` в каталоге `dir`: `{i, id, path, warnings?}` или причина.
#[allow(clippy::too_many_arguments)]
async fn import_one(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    sc: &MemScope,
    dir: &FsPath,
    f: &FileMeta,
    title: Option<String>,
    folder: &str,
    attach_original: bool,
    recognize: bool,
) -> Result<Value, String> {
    let auto = f.title.clone().unwrap_or_default();
    let title = title
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| auto.clone());
    let name = note_name(&title).ok_or("пустой заголовок — укажите заголовок")?;
    let path = if folder.is_empty() {
        name
    } else {
        format!("{folder}/{name}")
    };
    let path = NodePath::parse(&path).map_err(|e| e.to_string())?;
    // правила проекта (M9.1, правила проекта §5.4): заметка `rules` в корне (папка пуста,
    // заголовок «rules») — ошибка этого файла с текстом отказа
    guard_project_rules(st, p, &sc.space, sc.role, path.as_str())
        .await
        .map_err(note_error)?;
    let recognize = recognize && f.recognize;
    let recognize_id = recognize.then(Id::new);
    let mut content = if let Some(id) = recognize_id {
        format!("# {title}\n\n{}\n", crate::docs::recognize::marker(id))
    } else {
        let md = tokio::fs::read_to_string(stage::md_path(dir, f.i))
            .await
            .map_err(|_| "анализ устарел — добавьте файлы снова".to_string())?;
        retitle(&md, &auto, &title)
    };
    let src = stage::src_path(dir, f.i);
    let attachment = if attach_original && !recognize {
        let fname = attachment_name(&f.name);
        let sha = file_sha256(src.clone())
            .await
            .map_err(|_| "анализ устарел — добавьте файлы снова".to_string())?;
        let link = zam_store::attachment_link(&sha, &fname);
        let trimmed = content.trim_end().len();
        content.truncate(trimmed);
        content.push_str("\n\n");
        content.push_str(&source_line(&fname, &link));
        content.push('\n');
        Some(fname)
    } else {
        None
    };
    let req = NoteReq {
        path,
        content,
        l0: None,
        message: Some(format!("импорт документа «{}»", f.name)),
        key: None,
    };
    let (node, _, v) = create_note_in(st, p, headers, sc, req)
        .await
        .map_err(note_error)?;
    let mut warnings: Vec<Value> = v["warnings"].as_array().cloned().unwrap_or_default();
    if let Some(id) = recognize_id {
        let result = async {
            let sha256 = file_sha256(src.clone()).await.map_err(|e| e.to_string())?;
            let expires_at = zam_store::time::now()
                .checked_add(jiff::Span::new().hours(st.cfg.ocr.result_ttl_hours as i64))
                .map(zam_store::time::fmt_ts)
                .map_err(|e| e.to_string())?;
            let attribution =
                crate::attrib::attribution(p, headers, None).map_err(|e| e.to_string())?;
            let job = zam_store::recognize::create_recognize_job(
                &sc.db,
                zam_store::recognize::NewRecognizeJob {
                    id,
                    space: sc.space.id,
                    node: node.id,
                    created_by: sc.user.id.to_string(),
                    author_kind: attribution.author_kind.as_str().into(),
                    filename: attachment_name(&f.name),
                    kind: f.kind.clone(),
                    sha256,
                    size: f.size,
                    keep_original: attach_original,
                    append: true,
                    expires_at,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            let dir = crate::docs::recognize::job_dir(&st.data_dir.blobs_dir(), id);
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| e.to_string())?;
            if let Err(e) = tokio::fs::rename(&src, dir.join("source")).await {
                let _ = zam_store::recognize::cancel_recognize_job(&sc.db, id).await;
                return Err(e.to_string());
            }
            Ok(job)
        }
        .await;
        match result {
            Ok(_) => st.docs.notify(),
            Err(e) => {
                let attribution =
                    crate::attrib::attribution(p, headers, None).map_err(|e| e.to_string())?;
                let _ = zam_store::update_note(
                    &sc.db,
                    node.id,
                    1,
                    format!("# {title}\n"),
                    None,
                    attribution,
                )
                .await;
                warnings.push(json!(format!("recognize_not_started: {e}")));
            }
        }
    }
    if let Some(fname) = attachment {
        // автор — как у `POST /blobs` (матрица certainty для вложения)
        let author = crate::attrib::attribution(p, headers, None)
            .map_err(|e| e.to_string())?
            .author_kind;
        if let Err(e) = attach_source(st, sc, node.id, &src, &fname, author).await {
            tracing::warn!(node = %node.id, error = %e, "импорт документа: исходник не прикреплён");
            warnings.push(json!(format!("source_not_attached: {e}")));
        }
    }
    let mut out = json!({ "i": f.i, "id": node.id, "path": node.path });
    if let Some(id) = recognize_id {
        out["recognize"] = json!(id);
    }
    if !warnings.is_empty() {
        out["warnings"] = Value::Array(warnings);
    }
    if let Some(s) = v.get("secrets_detected") {
        out["secrets_detected"] = s.clone();
    }
    Ok(out)
}

/// `POST /spaces/{space}/docs/import/commit` → 200 `{created, errors}`.
pub async fn commit(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(space): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let req: CommitReq = json_body(body)?;
    let sc = space_scope(&st, &p, &headers, &space, Mode::Write).await?;
    let folder = folder_of(req.folder.as_deref())?;
    // правила проекта (M9.1, правила проекта §5.4): папка под `rules` — 403 до записи, анализ
    // не расходуется
    guard_project_rules(&st, &p, &sc.space, sc.role, &folder).await?;
    if req.items.is_empty() {
        return Err(ApiError::BadRequest(
            "items пуст: нечего импортировать".into(),
        ));
    }
    if !stage::valid_token(&req.token) {
        return Err(ApiError::ImportExpired);
    }
    let root = stage::root(st.data_dir.root());
    stage::sweep(root.clone(), None).await;
    let claimed = stage::claim(&root, &req.token)
        .await
        .ok_or(ApiError::ImportExpired)?;
    let meta = match stage::load(&claimed).await {
        Some(m) if m.user == sc.user.id && m.space == sc.space.id && m.owner == sc.owner => m,
        Some(m) if !m.expired(stage::now_secs()) => {
            // анализ другого пользователя или пространства: не наш — вернуть как было
            stage::unclaim(&root, &claimed, &req.token).await;
            return Err(ApiError::ImportExpired);
        }
        _ => {
            stage::remove(claimed).await;
            return Err(ApiError::ImportExpired);
        }
    };
    let guard = DirGuard::new(claimed);
    if meta.expired(stage::now_secs()) {
        return Err(ApiError::ImportExpired);
    }
    let attach_original = req.attach_original.unwrap_or(true);
    let mut created: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for it in req.items {
        if !seen.insert(it.i) {
            errors.push(json!({ "i": it.i, "reason": "файл указан дважды" }));
            continue;
        }
        let Some(f) = meta.files.get(it.i).filter(|f| f.i == it.i) else {
            errors.push(json!({ "i": it.i, "reason": "в анализе нет такого файла" }));
            continue;
        };
        if !f.ok {
            let reason = f
                .reason
                .clone()
                .unwrap_or_else(|| "файл не прошёл анализ".into());
            errors.push(json!({ "i": it.i, "reason": reason }));
            continue;
        }
        match import_one(
            &st,
            &p,
            &headers,
            &sc,
            guard.path(),
            f,
            it.title,
            &folder,
            attach_original,
            it.recognize,
        )
        .await
        {
            Ok(v) => created.push(v),
            Err(reason) => errors.push(json!({ "i": it.i, "reason": reason })),
        }
    }
    drop(guard);
    if !created.is_empty() {
        st.render_gen.bump_user(sc.owner);
        st.docs.notify();
    }
    tracing::info!(
        user = %sc.user.id,
        space = %sc.space.id,
        created = created.len(),
        errors = errors.len(),
        "импорт документов записан"
    );
    Ok(Json(json!({ "created": created, "errors": errors })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_folders() {
        assert_eq!(clean_name(Some("C:\\docs\\отчёт.docx")), "отчёт.docx");
        assert_eq!(clean_name(Some("a/b/c.pdf")), "c.pdf");
        assert_eq!(clean_name(Some("..")), "файл");
        assert_eq!(clean_name(None), "файл");
        assert_eq!(folder_of(Some(" /Проекты/Док/ ")).unwrap(), "Проекты/Док");
        assert_eq!(folder_of(None).unwrap(), "");
        assert!(folder_of(Some("a//b")).is_err());
        assert_eq!(attachment_name("a\u{1}b.pdf"), "a_b.pdf");
        assert_eq!(head_chars("абв", 2), "аб");
        assert!(body_max(200 << 20) >= BATCH_BYTES);
        assert!(body_max(1 << 30) > 1 << 30);
    }
}
