//! Вложения как цель индексации (спецификация M5 §3): документы `attachment_docs`, кэш
//! извлечения `blob_extract` и чанки вложений (`chunks.attachment_id`).
//!
//! **Документ вложения** — пара (узел, блоб, имя) из `attachments` со своим id: цель заданий
//! `index_jobs` (`target_kind = 'attachment'`, [`TargetKind::Attachment`]) и владелец чанков.
//! Чанки и права — на каждое вложение (один блоб в двух заметках — два документа со своими
//! чанками и областью узла-владельца); извлечение — одно на `blob_sha256` и
//! [`EXTRACTOR_VERSION`] в базе пользователя (блоб другого пользователя — в его базе, кэш не
//! общий).
//!
//! **Изоляция от заметки** (Review Focus 2): чанк вложения несёт `node_id` узла-владельца и
//! `attachment_id`; код заметки (нарезка, сравнение нарезки, удаление чанков, пересчёт
//! префиксов, векторный индекс узла, поиск) берёт только `attachment_id IS NULL`. Операции над
//! узлом каскадируют на его документы: удаление — `deleted_at` меткой узла и `delete`,
//! восстановление — снятие метки и `upsert`, перенос — новый `context_prefix` и `upsert`.
//! Чанки вложений удалённого узла остаются (скрыты меткой), восстановление их возвращает.
//!
//! **Human** — только FTS: извлечение (задание) нужно и Human-вложению, а задание ради точек
//! Qdrant (новая нарезка, перенос, восстановление) ему не ставится; векторный индекс Human не
//! берёт и сам (как у заметок, `jobs::index_chunks`).
//!
//! **Конвейер (задача 5 M5).** Задание извлечения (`upsert` документа в `pending`,
//! [`crate::claim_extract_jobs`]) выполняет конвейер документов сервера: вид по содержимому,
//! кэш [`extract_cached`] или разбор, [`put_extract`], [`replace_attachment_chunks`] (нарезка
//! единиц, сканер секретов, `done`). Новая нарезка ставит `upsert` ради точек — его выполняет
//! воркер векторного индекса по [`attachment_chunks_for_index`]. Неудача — `failed` с причиной
//! ([`error_code`]); повтор — reindex ([`reindex_docs`]), подъём срока разбора
//! ([`sync_docs_timeout`]) и «Разобрать снова» ([`retry_docs`], M8.10 §5). Отпечаток нарезки
//! вложений ([`rechunk_docs_if_stale`], `meta.chunker_attachments`) включает
//! [`EXTRACTOR_VERSION`]: при расхождении документы снова `pending` (кэш той же версии — без
//! разбора).
//!
//! Типы извлечения — из `zam-docs` ([`Extracted`], [`Unit`], [`Locator`], [`DocKind`]);
//! [`ExtractState`] — состояние строки базы, поэтому здесь.

use std::collections::{BTreeMap, HashSet};

use jiff::Timestamp;
use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zam_core::{Id, TargetKind, TargetRef};
use zam_markdown::mask_text;

pub use zam_docs::{DocKind, EXTRACTOR_VERSION, Extracted, Locator, Unit};

use crate::cache::{StaleKind, invalidate_target};
use crate::certainty::{CertaintyChange, check_certainty};
use crate::embeddings::embed_key_of;
use crate::entries::Certainty;
use crate::jobs::{
    AttachmentPayload, IndexChunk, JobOp, JobOutcome, NodePayload, PRIORITY_ATTACHMENT,
    complete_in, enqueue_target, give_up_in, has_active_target,
};
use crate::nodes::{Attribution, context_prefix, token_counter};
use crate::paths::path_ancestors;
use crate::time::{fmt_ts, ts_at};
use crate::user_db::SpaceKind;
use crate::{Db, StoreError};

/// Уровень чанка вложения (`chunks.level`).
pub const LEVEL_ATTACHMENT: &str = "attachment";
/// Буква ссылки на фрагмент вложения: `a:<chunk_id>` — карточка поиска, `/read` (с `locator`
/// чанка по умолчанию), сессии, CLI (M5, задача 6). Документ наружу — полем `attachment_id`
/// (внутренняя форма цели — `d:<id>`, [`TargetKind::Attachment`]); блоб — `b:<sha256>`.
pub const CHUNK_REF_LETTER: &str = "a";

/// Ссылка на фрагмент вложения `a:<chunk_id>` ([`CHUNK_REF_LETTER`]).
pub fn chunk_ref(chunk_id: &str) -> String {
    format!("{CHUNK_REF_LETTER}:{chunk_id}")
}

/// Есть ли в пространствах `spaces` хоть один чанк вложения живого документа живой заметки —
/// кандидат точек Qdrant. По нему поиск решает, запускать ли prefetch вложений (раунд правок 2
/// задачи 6 M5). Проверяются чанки, а не `extract_state`: после смены версии извлечения
/// (`rechunk_docs_if_stale`: `done` → `pending`) и при неудаче (`failed`) чанки и точки остаются,
/// и вложение должно искаться (раунд 3). Проход — по частичному индексу `chunks_attachment`.
/// Human вызывающий в `spaces` не передаёт. Пустой список — `false`.
pub async fn has_attachment_chunks(db: &Db, spaces: Vec<Id>) -> Result<bool, StoreError> {
    if spaces.is_empty() {
        return Ok(false);
    }
    let list =
        serde_json::Value::from(spaces.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
    db.read(move |c| Ok(c.query_row(HAS_ATTACHMENT_CHUNKS_SQL, [list], |r| r.get(0))?))
        .await
}

/// [`has_attachment_chunks`]: `?1` — JSON-массив id пространств. Сначала — есть ли в базе хоть
/// один чанк вложения (первая запись частичного индекса `chunks_attachment`, O(1)): база без
/// вложений отвечает сразу. Иначе — обход от живых заметок области (`nodes_live_path`) к их
/// документам и первому чанку. Прежний обход всех чанков вложений базы в области без вложений
/// стоил 48 мс на 100 тыс. и 0,9 с на 1 млн чанков на поиск; обход заметок линеен по области:
/// 43 мс на 100 тыс. заметок без вложений, если вложения есть в другой области (компромисс,
/// замер `attachment_queries_scale`, задача 10 M5).
pub(crate) const HAS_ATTACHMENT_CHUNKS_SQL: &str =
    "SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM chunks INDEXED BY chunks_attachment
                                  WHERE attachment_id IS NOT NULL) THEN 0
     ELSE EXISTS (SELECT 1 FROM nodes n INDEXED BY nodes_live_path
     CROSS JOIN attachment_docs ad ON ad.node_id = n.id
     WHERE n.space_id IN (SELECT value FROM json_each(?1)) AND n.deleted_at IS NULL
       AND ad.deleted_at IS NULL
       AND EXISTS (SELECT 1 FROM chunks c INDEXED BY chunks_attachment
                   WHERE c.attachment_id = ad.id)) END";

/// Узел-владелец фрагмента вложения `chunk_id` живого документа (`attachment_docs.deleted_at IS
/// NULL`) живой заметки; `space` — только в этом пространстве (участник общего решения видит
/// лишь пространство решения). `None` — нет такого чанка, документ или заметка скрыты, другое
/// пространство. Права проверяет вызывающий (источник выжимки `a:<chunk>`, задача 6 M5).
pub async fn attachment_chunk_owner(
    db: &Db,
    chunk_id: String,
    space: Option<Id>,
) -> Result<Option<Id>, StoreError> {
    db.read(move |c| {
        use rusqlite::OptionalExtension;
        Ok(c.query_row(
            "SELECT c.node_id FROM chunks c
             JOIN attachment_docs ad ON ad.id = c.attachment_id
             JOIN nodes n ON n.id = c.node_id
             WHERE c.id = ?1 AND ad.deleted_at IS NULL AND n.deleted_at IS NULL
               AND (?2 IS NULL OR n.space_id = ?2)",
            rusqlite::params![chunk_id, space],
            |r| r.get(0),
        )
        .optional()?)
    })
    .await
}

/// Как `/read` ищет документ вложения (M5, задача 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocLookup {
    /// Фрагмент `a:<chunk_id>` — его документ.
    Chunk(String),
    /// Документ `d:<id>`.
    Doc(Id),
    /// Блоб `b:<sha256>` — его вложения (64 hex в нижнем регистре).
    Blob(String),
}

/// Живой документ вложения, найденный для `/read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocFound {
    pub id: Id,
    pub node_id: Id,
    pub space_id: Id,
    /// Путь заметки-владельца.
    pub path: String,
    pub filename: String,
    pub blob_sha256: String,
    pub extract_state: ExtractState,
    /// Время привязки (первое по дате — у `b:` с несколькими вложениями).
    pub created_at: Timestamp,
    /// Сырой `locator` фрагмента ([`DocLookup::Chunk`]); у прочих — `None`.
    pub chunk_locator: Option<String>,
}

/// Живые документы (`attachment_docs.deleted_at IS NULL`) живых заметок пространств `spaces` по
/// `lookup`, по дате привязки. Чужие пространства, удалённые узлы и откреплённые документы не
/// отличаются от несуществующих (пустой ответ). Права на `spaces` проверяет вызывающий.
pub async fn find_docs(
    db: &Db,
    lookup: DocLookup,
    spaces: Vec<Id>,
) -> Result<Vec<DocFound>, StoreError> {
    if spaces.is_empty() {
        return Ok(Vec::new());
    }
    let list =
        serde_json::Value::from(spaces.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
    db.read(move |c| {
        let (filter, key, chunk) = match &lookup {
            DocLookup::Chunk(id) => ("ch.id = ?2", id.clone(), "ch.locator"),
            DocLookup::Doc(id) => ("ad.id = ?2", id.to_string(), "NULL"),
            DocLookup::Blob(sha) => ("ad.blob_sha256 = ?2", sha.clone(), "NULL"),
        };
        let join = match lookup {
            DocLookup::Chunk(_) => "JOIN chunks ch ON ch.attachment_id = ad.id",
            _ => "",
        };
        let mut st = c.prepare(&format!(
            "SELECT ad.id, ad.node_id, n.space_id, n.path, ad.filename, ad.blob_sha256,
                    ad.extract_state, ad.created_at, {chunk}
             FROM attachment_docs ad JOIN nodes n ON n.id = ad.node_id {join}
             WHERE {filter} AND ad.deleted_at IS NULL AND n.deleted_at IS NULL
               AND n.space_id IN (SELECT value FROM json_each(?1))
             ORDER BY ad.created_at, ad.id"
        ))?;
        let rows = st.query_map(params![list, key], |r| {
            Ok(DocFound {
                id: r.get(0)?,
                node_id: r.get(1)?,
                space_id: r.get(2)?,
                path: r.get(3)?,
                filename: r.get(4)?,
                blob_sha256: r.get(5)?,
                extract_state: r.get(6)?,
                created_at: ts_at(r, 7)?,
                chunk_locator: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Чанк документа вложения без текста: порядок, сырой `locator`, путь заголовков (маскирован),
/// размер.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocChunkHead {
    pub ordinal: i64,
    pub locator: Option<String>,
    pub heading_path: String,
    /// Размер текста чанка в токенах (`/read` читает тексты в пределах бюджета).
    pub token_count: i64,
}

/// Чанки документа `att` без текста, по порядку (`/read`: выбор по `locator`, оглавление).
pub async fn doc_chunk_heads(db: &Db, att: Id) -> Result<Vec<DocChunkHead>, StoreError> {
    db.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT ordinal, locator, heading_path, token_count FROM chunks INDEXED BY chunks_attachment
             WHERE attachment_id IS NOT NULL AND attachment_id = ?1 ORDER BY ordinal",
        )?;
        let rows = st.query_map([att], |r| {
            Ok(DocChunkHead {
                ordinal: r.get(0)?,
                locator: r.get(1)?,
                heading_path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                token_count: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Различные `locator` листов (`sheet:…`) документа `att` в порядке их первых чанков — одним
/// запросом: по ним карточка поиска нумерует листы так же, как `/read` (номер листа с секретом в
/// имени, задача 7 M5, раунд правок 2).
pub async fn doc_sheet_locators(db: &Db, att: Id) -> Result<Vec<String>, StoreError> {
    db.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT locator FROM chunks INDEXED BY chunks_attachment
             WHERE attachment_id IS NOT NULL AND attachment_id = ?1 AND locator LIKE 'sheet:%'
             GROUP BY locator ORDER BY min(ordinal)",
        )?;
        let rows = st.query_map([att], |r| r.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// [`doc_sheet_locators`] блоба `sha`: по первому по дате извлечённому живому документу этого
/// файла (у документов одного файла нарезка одна). Номера листов `sheet:#N` превью (задача 8)
/// выводятся из них так же, как в `/read` и поиске. Нет такого документа — пусто.
pub async fn blob_sheet_locators(db: &Db, sha: &str) -> Result<Vec<String>, StoreError> {
    let sha = sha.to_string();
    let doc: Option<Id> = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT id FROM attachment_docs
                 WHERE blob_sha256 = ?1 AND deleted_at IS NULL AND extract_state = 'done'
                 ORDER BY created_at LIMIT 1",
                [sha],
                |r| r.get(0),
            )
            .optional()?)
        })
        .await?;
    match doc {
        Some(id) => doc_sheet_locators(db, id).await,
        None => Ok(Vec::new()),
    }
}

/// Тексты чанков `ordinals` документа `att` (секреты замаскированы при нарезке), по порядку;
/// `max_chars` — только первые символы (первая строка оглавления).
pub async fn doc_chunk_texts(
    db: &Db,
    att: Id,
    ordinals: Vec<i64>,
    max_chars: Option<usize>,
) -> Result<Vec<(i64, String)>, StoreError> {
    if ordinals.is_empty() {
        return Ok(Vec::new());
    }
    let list = serde_json::Value::from(ordinals).to_string();
    let max = max_chars.map_or(-1, |m| i64::try_from(m).unwrap_or(i64::MAX));
    db.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT ordinal, CASE WHEN ?3 < 0 THEN text ELSE substr(text, 1, ?3) END
             FROM chunks INDEXED BY chunks_attachment
             WHERE attachment_id IS NOT NULL AND attachment_id = ?1
               AND ordinal IN (SELECT value FROM json_each(?2))
             ORDER BY ordinal",
        )?;
        let rows = st.query_map(params![att, list, max], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Ревизия заданий и чанков вложения: у документа ревизий нет (содержимое блоба неизменно).
const DOC_REV: i64 = 0;
/// Уровень сжатия zstd `blob_extract.units`: быстрый, текст сжимается в 3–5 раз.
const ZSTD_LEVEL: i32 = 3;
/// Предел длины `extract_error`, символов.
const EXTRACT_ERROR_MAX_CHARS: usize = 1000;
/// Ключ `meta`: отпечаток нарезки вложений базы ([`attachment_chunker_fingerprint`]).
pub const CHUNKER_ATTACHMENTS_KEY: &str = "chunker_attachments";

/// Причина `failed`: pdfium не загружен (PDF не разобрать, пока библиотеки нет; при следующем
/// запуске с pdfium такие документы извлекаются снова).
pub const PDFIUM_UNAVAILABLE: &str = "pdfium_unavailable";
/// Причина `failed`: файла блоба нет на диске.
pub const BLOB_MISSING: &str = "blob_missing";

/// Код причины `extract_error`: часть до `:` (`parse_error: zip: …` → `parse_error`).
pub fn error_code(e: &str) -> &str {
    e.split(':').next().unwrap_or(e).trim()
}

/// Пространство имён UUIDv5 id чанков вложений (отлично от blake3-схемы чанков заметок).
fn chunk_namespace() -> Uuid {
    Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        b"https://zeroaimemory/chunk/attachment",
    )
}

/// Состояние извлечения текста вложения (`attachment_docs.extract_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtractState {
    /// Ждёт извлечения (задание `Attachment` в очереди).
    Pending,
    /// Текст извлечён, чанки записаны.
    Done,
    /// Разбор не удался (`extract_error` — причина).
    Failed,
    /// Вид не поддерживается (изображение, архив, видео…): без задания.
    Unsupported,
}

impl ExtractState {
    pub fn as_str(self) -> &'static str {
        match self {
            ExtractState::Pending => "pending",
            ExtractState::Done => "done",
            ExtractState::Failed => "failed",
            ExtractState::Unsupported => "unsupported",
        }
    }
}

impl ToSql for ExtractState {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl FromSql for ExtractState {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        match v.as_str()? {
            "pending" => Ok(ExtractState::Pending),
            "done" => Ok(ExtractState::Done),
            "failed" => Ok(ExtractState::Failed),
            "unsupported" => Ok(ExtractState::Unsupported),
            other => Err(rusqlite::types::FromSqlError::Other(
                format!("неизвестное состояние извлечения: {other}").into(),
            )),
        }
    }
}

/// Документ вложения узла.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentDoc {
    pub id: Id,
    pub node_id: Id,
    pub blob_sha256: String,
    pub filename: String,
    pub mime: Option<String>,
    /// Размер файла, байт.
    pub size: u64,
    pub extract_state: ExtractState,
    /// Причина `failed` (без текста документа).
    pub extract_error: Option<String>,
    /// Есть страницы без текстового слоя, ещё не в поиске.
    pub ocr_needed: bool,
    pub ocr_state: Option<String>,
    pub ocr_error: Option<String>,
    /// Разобран не полностью: не уложился в срок (`done` без годной строки кэша текущей версии
    /// извлечения — частичный по сроку итог не кэшируется, [`put_extract`]; M8.10 §5.3).
    pub extract_partial: bool,
    #[serde(serialize_with = "crate::time::ser_ts")]
    pub created_at: Timestamp,
}

/// Условие SQL «документ `d` разобран не полностью по сроку»: `done`, а строки кэша текущей
/// версии извлечения без `truncated: timeout_ms` нет (частичный итог не кэшируется; прежние
/// версии кэшировали и такой). Обрезанные лимитом (`truncated: max_chars` …) строку имеют:
/// отпечаток лимитов не сверяется ([`stale_done_sql`] с `NULL`).
fn partial_sql() -> String {
    stale_done_sql(&EXTRACTOR_VERSION.to_string(), "NULL")
}

/// Условие SQL «документ `d` — `done` без годной строки кэша» версии извлечения `version` при
/// отпечатке лимитов `fp` (выражения SQL: литерал или `?N`; [`fresh_row_sql`]). Общее у
/// частичного по сроку ([`partial_sql`]) и устаревшего при других лимитах
/// ([`repend_stale_docs`]).
fn stale_done_sql(version: &str, fp: &str) -> String {
    format!(
        "(d.extract_state = 'done'
          AND NOT EXISTS (SELECT 1 FROM blob_extract x
                          WHERE x.blob_sha256 = d.blob_sha256
                            AND x.extractor_version = {version} AND {}))",
        fresh_row_sql(fp)
    )
}

/// Имя вида документа для `blob_extract.kind`.
fn kind_from_str(s: &str) -> Option<DocKind> {
    Some(match s {
        "pdf" => DocKind::Pdf,
        "docx" => DocKind::Docx,
        "pptx" => DocKind::Pptx,
        "xlsx" => DocKind::Xlsx,
        "xls" => DocKind::Xls,
        "ods" => DocKind::Ods,
        "csv" => DocKind::Csv,
        "text" => DocKind::Text,
        "image" => DocKind::Image,
        "tiff" => DocKind::Tiff,
        _ => return None,
    })
}

fn att_ref(id: Id) -> TargetRef {
    TargetRef {
        kind: TargetKind::Attachment,
        id,
    }
}

/// Ставит задание `op` документу вложения (в транзакции писателя).
pub(crate) fn enqueue_doc(c: &Connection, id: Id, op: JobOp, now: &str) -> Result<(), StoreError> {
    enqueue_target(
        c,
        TargetKind::Attachment,
        id,
        DOC_REV,
        op,
        PRIORITY_ATTACHMENT,
        now,
    )
}

/// Повторное извлечение документа `id` (разностная перепроверка секретов,
/// [`crate::secrets_delta`]). Сначала сохранённые чанки документа маскируются **на месте**
/// текущими правилами (`text`, `heading_path`, `context_prefix`, `text_hash`, `embed_key`; FTS —
/// триггером `chunks_au`):
/// значение уходит из `chunks` и FTS сразу, даже если повторное извлечение не удастся. Затем —
/// `extract_state = 'pending'` и задание извлечения у живого, как в [`rechunk_docs_if_stale`]:
/// извлечение из кэша `blob_extract` лишь уточнит границы чанков. `false` — документ не в `done`
/// (уже ждёт извлечения или не извлекается; чанки всё равно замаскированы).
pub(crate) fn reextract_doc(c: &Connection, id: Id, now: &str) -> Result<bool, StoreError> {
    mask_doc_chunks(c, id)?;
    let live: Option<bool> = c
        .prepare_cached(
            "UPDATE attachment_docs SET extract_state = 'pending', extract_error = NULL
             WHERE id = ?1 AND extract_state = 'done'
             RETURNING deleted_at IS NULL
               AND (SELECT deleted_at IS NULL FROM nodes WHERE id = node_id)",
        )?
        .query_row([id], |r| r.get(0))
        .optional()?;
    if live == Some(true) {
        enqueue_doc(c, id, JobOp::Upsert, now)?;
    }
    Ok(live.is_some())
}

/// Маскирует на месте сохранённые чанки документа `att` текущими правилами сканера; число
/// переписанных строк.
pub(crate) fn mask_doc_chunks(c: &Connection, att: Id) -> Result<u64, StoreError> {
    let rows: Vec<(i64, String, String, String)> = c
        .prepare_cached(
            "SELECT seq, text, heading_path, context_prefix FROM chunks WHERE attachment_id = ?1",
        )?
        .query_map([att], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let mut upd = c.prepare_cached(
        "UPDATE chunks SET text = ?2, heading_path = ?3, context_prefix = ?4, text_hash = ?5,
                           embed_key = ?6
         WHERE seq = ?1",
    )?;
    let mut n = 0;
    for (seq, text, heading, prefix) in rows {
        let (t, h, p) = (mask_text(&text), mask_text(&heading), mask_text(&prefix));
        if t == text && h == heading && p == prefix {
            continue;
        }
        let hash = blake3::hash(t.as_bytes()).to_hex().to_string();
        upd.execute(params![seq, t, h, p, hash, embed_key_of(&p, &t)])?;
        n += 1;
    }
    Ok(n)
}

/// Что известно о файле при привязке ([`crate::blobs::attach`]): вид по `zam_docs::sniff` и
/// размер против `docs.max_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocIntake {
    /// Поддерживаемый вид: `pending` с заданием `Attachment`.
    Index(DocKind),
    /// Поддерживаемый вид, но файл больше `docs.max_bytes`: `failed` с `too_large` без задания
    /// (разбор всё равно отказал бы `DocError::TooLarge`).
    TooLarge(DocKind),
    /// Вид не поддерживается: `unsupported` без задания.
    Unsupported,
}

impl DocIntake {
    /// Решение по виду `kind` (`None` — не поддерживается) и размеру файла.
    pub fn classify(kind: Option<DocKind>, size: u64, max_bytes: u64) -> DocIntake {
        match kind {
            None => DocIntake::Unsupported,
            Some(k) if size > max_bytes => DocIntake::TooLarge(k),
            Some(k) => DocIntake::Index(k),
        }
    }

    /// Начальные `extract_state` и `extract_error` документа.
    fn state(self) -> (ExtractState, Option<&'static str>) {
        match self {
            DocIntake::Index(_) => (ExtractState::Pending, None),
            DocIntake::TooLarge(_) => (ExtractState::Failed, Some(TOO_LARGE)),
            DocIntake::Unsupported => (ExtractState::Unsupported, None),
        }
    }
}

/// `extract_error` файла больше `docs.max_bytes`.
pub const TOO_LARGE: &str = "too_large";

/// Создаёт документ пары (узел, блоб, имя) или возвращает откреплённый (с новым `created_at`:
/// порядок списка — по последней привязке) в состоянии по `intake`; задание `Attachment` — только
/// [`DocIntake::Index`]. Живой документ пары не меняется. В транзакции привязки.
pub(crate) fn ensure_doc(
    c: &Connection,
    node: Id,
    sha: &str,
    filename: &str,
    mime: &str,
    intake: DocIntake,
    now: &str,
) -> Result<Id, StoreError> {
    ensure_doc_as(c, None, node, sha, filename, mime, intake, now)
}

/// [`ensure_doc`] с id нового документа `want` (импорт пространства, M6 §12б.5: ссылки `d:`
/// архива переписаны на заранее выбранные id); `None` — новый id.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_doc_as(
    c: &Connection,
    want: Option<Id>,
    node: Id,
    sha: &str,
    filename: &str,
    mime: &str,
    intake: DocIntake,
    now: &str,
) -> Result<Id, StoreError> {
    let (state, err) = intake.state();
    let row: Option<(Id, bool)> = c
        .prepare_cached(
            "SELECT id, deleted_at IS NOT NULL FROM attachment_docs
             WHERE node_id = ?1 AND blob_sha256 = ?2 AND filename = ?3",
        )?
        .query_row(params![node, sha, filename], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let id = match row {
        Some((id, false)) => return Ok(id),
        Some((id, true)) => {
            c.prepare_cached(
                "UPDATE attachment_docs
                 SET deleted_at = NULL, extract_state = ?2, extract_error = ?3, ocr_needed = 0,
                     mime = ?4, created_at = ?5
                 WHERE id = ?1",
            )?
            .execute(params![id, state, err, mime, now])?;
            id
        }
        None => {
            // `Id::default()` — новый UUIDv7
            let id = want.unwrap_or_default();
            c.prepare_cached(
                "INSERT INTO attachment_docs (id, node_id, blob_sha256, filename, mime,
                                              extract_state, extract_error, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(params![id, node, sha, filename, mime, state, err, now])?;
            id
        }
    };
    if state == ExtractState::Pending {
        enqueue_doc(c, id, JobOp::Upsert, now)?;
    }
    Ok(id)
}

/// Пространство узла-владельца документа — Human (вложение только в FTS).
fn doc_in_human(c: &Connection, id: Id) -> Result<bool, StoreError> {
    let kind: SpaceKind = c
        .prepare_cached(
            "SELECT s.kind FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             JOIN spaces s ON s.id = n.space_id WHERE d.id = ?1",
        )?
        .query_row([id], |r| r.get(0))?;
    Ok(kind == SpaceKind::Human)
}

/// Документ скрыт или откреплён: точки убираются (`delete`). Human-документу `delete` нужен,
/// только если у него есть активное задание (снять незавершённое извлечение).
pub(crate) fn enqueue_doc_delete(c: &Connection, id: Id, now: &str) -> Result<(), StoreError> {
    if !doc_in_human(c, id)? || has_active_target(c, att_ref(id))? {
        enqueue_doc(c, id, JobOp::Delete, now)?;
    }
    Ok(())
}

/// Документу нужно задание после восстановления или переноса узла: `pending` — всегда
/// (извлечение не закончено, его задание могло быть заменено `delete`), `done` — ради точек
/// (не Human); `failed` и `unsupported` — нет (повтор — `reindex`).
fn requeue_doc(c: &Connection, id: Id, state: ExtractState, now: &str) -> Result<(), StoreError> {
    let need = match state {
        ExtractState::Pending => true,
        ExtractState::Done => !doc_in_human(c, id)?,
        ExtractState::Failed | ExtractState::Unsupported => false,
    };
    if need {
        enqueue_doc(c, id, JobOp::Upsert, now)?;
    }
    Ok(())
}

/// Удаление узла: живые документы узла получают метку удаления узла `stamp` и `delete`.
/// Чанки остаются (скрыты меткой): восстановление возвращает их без повторного извлечения.
pub(crate) fn hide_node_docs(
    c: &Connection,
    node: Id,
    stamp: &str,
    now: &str,
) -> Result<(), StoreError> {
    let ids: Vec<Id> = c
        .prepare_cached(
            "UPDATE attachment_docs SET deleted_at = ?2
             WHERE node_id = ?1 AND deleted_at IS NULL RETURNING id",
        )?
        .query_map(params![node, stamp], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        enqueue_doc_delete(c, id, now)?;
    }
    Ok(())
}

/// Восстановление узла (до снятия его метки): документы, скрытые той же меткой, что у узла,
/// снова живые и получают задание ([`requeue_doc`]). Откреплённые раньше (своя метка) — нет.
pub(crate) fn restore_node_docs(c: &Connection, node: Id, now: &str) -> Result<(), StoreError> {
    let docs: Vec<(Id, ExtractState)> = c
        .prepare_cached(
            "UPDATE attachment_docs SET deleted_at = NULL
             WHERE node_id = ?1
               AND deleted_at = (SELECT deleted_at FROM nodes WHERE id = ?1)
             RETURNING id, extract_state",
        )?
        .query_map([node], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, state) in docs {
        requeue_doc(c, id, state, now)?;
    }
    Ok(())
}

/// `context_prefix` чанка вложения: `[<space>/<путь заметки>] <имя файла> > <heading_path>`
/// (спецификация M5 §3); маскируется сканером секретов целиком, как префикс заметки.
pub(crate) fn attachment_prefix(space: &str, path: &str, filename: &str, heading: &str) -> String {
    context_prefix(space, path, filename, heading, &[])
}

/// Перенос узла: `context_prefix` и `embed_key` чанков всех документов узла (в том числе скрытых
/// удалением — восстановление вернёт их с верным путём) — по новому пути; живым документам
/// живого узла — задание ([`requeue_doc`]). Путь узла — уже новый.
pub(crate) fn refresh_node_docs(
    c: &Connection,
    space: &str,
    node: Id,
    now: &str,
) -> Result<(), StoreError> {
    let (path, live): (String, bool) = c
        .prepare_cached("SELECT path, deleted_at IS NULL FROM nodes WHERE id = ?1")?
        .query_row([node], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let docs: Vec<(Id, String, bool, ExtractState)> = c
        .prepare_cached(
            "SELECT id, filename, deleted_at IS NULL, extract_state FROM attachment_docs
             WHERE node_id = ?1",
        )?
        .query_map([node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let mut read =
        c.prepare_cached("SELECT seq, heading_path, text FROM chunks WHERE attachment_id = ?1")?;
    let mut upd =
        c.prepare_cached("UPDATE chunks SET context_prefix = ?2, embed_key = ?3 WHERE seq = ?1")?;
    for (id, filename, doc_live, state) in docs {
        let rows: Vec<(i64, String, String)> = read
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (seq, heading, text) in rows {
            let prefix = attachment_prefix(space, &path, &filename, &heading);
            upd.execute(params![seq, prefix, embed_key_of(&prefix, &text)])?;
        }
        if live && doc_live {
            requeue_doc(c, id, state, now)?;
        }
    }
    Ok(())
}

/// Смена `index: false` у заметки `node` (не Human): живым извлечённым документам узла —
/// `upsert` точек. Воркер векторного индекса строит их по [`attachment_chunks_for_index`]: у
/// заметки `index: false` список пуст — точки убираются, иначе возвращаются из чанков без
/// повторного извлечения. `pending` не трогаются (точки поставит их извлечение), `failed` и
/// `unsupported` точек не имеют.
pub(crate) fn requeue_note_doc_points(
    c: &Connection,
    node: Id,
    now: &str,
) -> Result<(), StoreError> {
    let ids: Vec<Id> = c
        .prepare_cached(
            "SELECT id FROM attachment_docs
             WHERE node_id = ?1 AND deleted_at IS NULL AND extract_state = 'done'",
        )?
        .query_map([node], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        enqueue_doc(c, id, JobOp::Upsert, now)?;
    }
    Ok(())
}

/// Смена GUID решения: живым документам пространства — `upsert`: извлечённым — новый
/// `solution_guid` в payload точек, `pending` — извлечение (его задание могло быть закрыто
/// воркером до задачи 5 M5 или заменено `delete`).
pub(crate) fn requeue_space_docs(c: &Connection, space: Id, now: &str) -> Result<(), StoreError> {
    let ids: Vec<Id> = c
        .prepare_cached(
            "SELECT d.id FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             JOIN spaces s ON s.id = n.space_id
             WHERE n.space_id = ?1 AND n.deleted_at IS NULL AND d.deleted_at IS NULL
               AND (d.extract_state = 'pending'
                    OR (d.extract_state = 'done' AND s.kind <> 'human'))",
        )?
        .query_map([space], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        enqueue_doc(c, id, JobOp::Upsert, now)?;
    }
    Ok(())
}

/// Окончательная неудача задания извлечения ([`crate::jobs::fail_job`]): `pending` → `failed`
/// с причиной, если её не записал воркер.
pub(crate) fn mark_job_failed(c: &Connection, id: Id) -> Result<(), StoreError> {
    c.prepare_cached(
        "UPDATE attachment_docs
         SET extract_state = 'failed', extract_error = coalesce(extract_error, 'index_failed')
         WHERE id = ?1 AND extract_state = 'pending'",
    )?
    .execute([id])?;
    Ok(())
}

/// Живые документы вложений узла `node` (по времени привязки).
pub async fn list_attachments(db: &Db, node: Id) -> Result<Vec<AttachmentDoc>, StoreError> {
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT d.id, d.node_id, d.blob_sha256, d.filename, d.mime, coalesce(a.size, 0),
                    d.extract_state, d.extract_error, d.ocr_needed, d.ocr_state, d.ocr_error,
                    d.created_at, {}
             FROM attachment_docs d
             LEFT JOIN attachments a ON a.node_id = d.node_id AND a.blob_sha256 = d.blob_sha256
                                    AND a.filename = d.filename
             WHERE d.node_id = ?1 AND d.deleted_at IS NULL
             ORDER BY d.created_at, d.filename",
            partial_sql()
        ))?;
        let rows = st.query_map([node], |r| {
            Ok(AttachmentDoc {
                id: r.get(0)?,
                node_id: r.get(1)?,
                blob_sha256: r.get(2)?,
                filename: r.get(3)?,
                mime: r.get(4)?,
                size: u64::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
                extract_state: r.get(6)?,
                extract_error: r.get(7)?,
                ocr_needed: r.get(8)?,
                ocr_state: r.get(9)?,
                ocr_error: r.get(10)?,
                created_at: ts_at(r, 11)?,
                extract_partial: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .await
}

/// Открепляет вложение (`sha`, `filename`) от живой заметки `node`: строка `attachments`
/// удаляется, `blobs.refcount − 1`, чанки документа удаляются (FTS — триггером), документ
/// получает метку открепления и `delete` (точки). Блоб при `refcount = 0` остаётся: его файл
/// в `blobs` (`store`) получает `mtime` «сейчас» в той же транзакции, и сборщик мусора уберёт
/// его не раньше `limits.blob_gc_days` (M7.4 §7.4 п. 2). Нет живой заметки или пары →
/// `NotFound`; права — по матрице `certainty` (§7.5).
pub async fn detach(
    db: &Db,
    store: &crate::BlobStore,
    node: Id,
    sha: &str,
    filename: &str,
    attrib: &Attribution,
) -> Result<(), StoreError> {
    let (sha, name, author) = (sha.to_string(), filename.to_string(), attrib.author_kind);
    let file = store.path_of(&sha);
    db.write(move |t| {
        let certainty: Option<Option<Certainty>> = t
            .query_row(
                "SELECT certainty FROM nodes
                 WHERE id = ?1 AND kind = 'note' AND deleted_at IS NULL",
                [node],
                |r| r.get(0),
            )
            .optional()?;
        let Some(certainty) = certainty else {
            return Err(StoreError::NotFound);
        };
        check_certainty(author, certainty, &CertaintyChange::ModifyOther, None, None)?;
        let gone = t.execute(
            "DELETE FROM attachments WHERE node_id = ?1 AND blob_sha256 = ?2 AND filename = ?3",
            params![node, sha, name],
        )?;
        if gone == 0 {
            return Err(StoreError::NotFound);
        }
        let left: Option<i64> = t
            .query_row(
                "UPDATE blobs SET refcount = max(refcount - 1, 0) WHERE sha256 = ?1
                 RETURNING refcount",
                [&sha],
                |r| r.get(0),
            )
            .optional()?;
        // последняя ссылка: возраст блоба для сборщика — с этого момента (до COMMIT: проход
        // сборщика, идущий следом, уже видит новое время)
        if left == Some(0) && file.exists() {
            crate::blobs::touch_logged(&file);
        }
        let now = fmt_ts(crate::time::now());
        let doc: Option<Id> = t
            .query_row(
                "UPDATE attachment_docs SET deleted_at = ?4
                 WHERE node_id = ?1 AND blob_sha256 = ?2 AND filename = ?3
                   AND deleted_at IS NULL
                 RETURNING id",
                params![node, sha, name, now],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = doc {
            t.prepare_cached("DELETE FROM chunks WHERE attachment_id = ?1")?
                .execute([id])?;
            enqueue_doc_delete(t, id, &now)?;
        }
        // источник выжимок изменился (§9.4)
        invalidate_target(
            t,
            TargetRef {
                kind: TargetKind::Node,
                id: node,
            },
            StaleKind::Changed,
        )?;
        Ok(())
    })
    .await
}

/// Единица в JSON `blob_extract.units` (в столбце — zstd этого JSON, спецификация M5 §3).
#[derive(Serialize, Deserialize)]
struct UnitJson {
    locator: String,
    heading_path: Vec<String>,
    text: String,
}

/// Извлечение блоба `sha` текущей версии [`EXTRACTOR_VERSION`] из кэша. Строка, которую эта
/// версия не разбирает (повреждена), — `None` с предупреждением: кэш выводится заново.
pub async fn extract_cached(db: &Db, sha: &str) -> Result<Option<Extracted>, StoreError> {
    let sha = sha.to_string();
    let row: Option<(String, Vec<u8>, String, String, bool)> = db
        .read(move |c| {
            Ok(c.prepare_cached(
                "SELECT kind, units, warnings, scan_pages, ocr_needed FROM blob_extract
                 WHERE blob_sha256 = ?1 AND extractor_version = ?2",
            )?
            .query_row(params![sha, EXTRACTOR_VERSION], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?)
        })
        .await?;
    let Some((kind, units, warnings, scan_pages, ocr_needed)) = row else {
        return Ok(None);
    };
    // закэшированная неудача разбора — не извлечение ([`cached_extract`])
    if kind == KIND_FAILED || kind == KIND_UNSUPPORTED {
        return Ok(None);
    }
    let parsed = (|| {
        let kind = kind_from_str(&kind)?;
        let json = zstd::stream::decode_all(units.as_slice()).ok()?;
        let units: Vec<UnitJson> = serde_json::from_slice(&json).ok()?;
        let units = units
            .into_iter()
            .map(|u| {
                Some(Unit {
                    locator: Locator::parse(&u.locator).ok()?,
                    heading_path: u.heading_path,
                    text: u.text,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let warnings: Vec<String> = serde_json::from_str(&warnings).ok()?;
        let scan_pages: Vec<u32> = serde_json::from_str(&scan_pages).ok()?;
        Some(Extracted {
            kind,
            units,
            warnings,
            scan_pages,
            ocr_needed,
        })
    })();
    if parsed.is_none() {
        tracing::warn!("кэш извлечения блоба не разбирается: будет извлечён заново");
    }
    Ok(parsed)
}

/// Кладёт извлечение блоба `sha` в кэш под текущей [`EXTRACTOR_VERSION`] (повтор заменяет):
/// вид разбора — `e.kind`, `limits_fp` — отпечаток лимитов разбора, при которых оно получено
/// (строка с `truncated: <лимит>` при других лимитах не годится, [`cached_extract`]).
/// Частичный по сроку результат (`truncated: timeout_ms`) — не свойство файла, а загрузки
/// машины: он **не кэшируется** (`false`), следующий reindex извлекает файл заново
/// ([`reindex_docs`]; финальное ревью M5, I-2).
pub async fn put_extract(
    db: &Db,
    sha: &str,
    e: &Extracted,
    limits_fp: &str,
) -> Result<bool, StoreError> {
    if e.warnings.iter().any(|w| w == TRUNCATED_TIMEOUT) {
        return Ok(false);
    }
    let units: Vec<UnitJson> = e
        .units
        .iter()
        .map(|u| UnitJson {
            locator: u.locator.render(),
            heading_path: u.heading_path.clone(),
            text: u.text.clone(),
        })
        .collect();
    let json = serde_json::to_vec(&units).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    let units = zstd::bulk::compress(&json, ZSTD_LEVEL)?;
    drop(json);
    let warnings =
        serde_json::to_string(&e.warnings).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    let scan_pages =
        serde_json::to_string(&e.scan_pages).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    let (sha, kind, ocr) = (sha.to_string(), e.kind.as_str(), e.ocr_needed);
    let fp = limits_fp.to_string();
    db.write(move |t| {
        t.prepare_cached(
            "INSERT OR REPLACE INTO blob_extract (blob_sha256, extractor_version, kind, units,
                                                  warnings, scan_pages, ocr_needed, created_at,
                                                  src_kind, limits_fp)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?3, ?9)",
        )?
        .execute(params![
            sha,
            EXTRACTOR_VERSION,
            kind,
            units,
            warnings,
            scan_pages,
            ocr,
            fmt_ts(crate::time::now()),
            fp
        ])?;
        Ok(true)
    })
    .await
}

/// Копирует сырую строку кэша извлечения между базами без пересборки zstd и с исходным
/// отпечатком лимитов. Нет строки — `false`.
pub async fn copy_extract(source: &Db, target: &Db, sha: &str) -> Result<bool, StoreError> {
    let sha = sha.to_string();
    let row = {
        let sha = sha.clone();
        source
            .read(move |c| {
                Ok(c.prepare_cached(
                    "SELECT extractor_version, kind, units, warnings, scan_pages, ocr_needed,
                            created_at, src_kind, limits_fp
                     FROM blob_extract WHERE blob_sha256 = ?1",
                )?
                .query_row([&sha], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                })
                .optional()?)
            })
            .await?
    };
    let Some((version, kind, units, warnings, pages, ocr, created, src_kind, limits)) = row else {
        return Ok(false);
    };
    target
        .write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO blob_extract (blob_sha256, extractor_version, kind, units,
                    warnings, scan_pages, ocr_needed, created_at, src_kind, limits_fp)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    sha, version, kind, units, warnings, pages, ocr, created, src_kind, limits
                ],
            )?;
            Ok(())
        })
        .await?;
    Ok(true)
}

/// Предупреждение частичного по сроку разбора (`zam_docs`: `truncated: timeout_ms`).
const TRUNCATED_TIMEOUT: &str = "truncated: timeout_ms";

/// Условие SQL «строка кэша `x` годна документу при отпечатке лимитов `fp`» (выражение SQL:
/// `?N` или литерал; NULL — отпечаток неизвестен: лимиты не сверяются): не частичная по сроку
/// и, если обрезана лимитом, получена при тех же лимитах. Вид не сверяется (его сверяет
/// [`cached_extract`] по `src_kind`): здесь — решение «извлечь ли документ заново».
fn fresh_row_sql(fp: &str) -> String {
    format!(
        "x.warnings NOT LIKE '%{TRUNCATED_TIMEOUT}%'
         AND ({fp} IS NULL OR x.warnings NOT LIKE '%\"truncated:%' OR x.limits_fp = {fp})"
    )
}

/// Состояние извлечения документа `att` и причина (`err` — без текста документа, длиннее
/// 1000 символов обрезается). `done` переносит `ocr_needed` из кэша извлечения блоба.
/// Нет документа → `NotFound`.
pub async fn set_extract_state(
    db: &Db,
    att: Id,
    state: ExtractState,
    err: Option<&str>,
) -> Result<(), StoreError> {
    let err: Option<String> = err.map(|e| e.chars().take(EXTRACT_ERROR_MAX_CHARS).collect());
    db.write(move |t| {
        let n = t
            .prepare_cached(
                "UPDATE attachment_docs
                 SET extract_state = ?2, extract_error = ?3,
                     ocr_needed = CASE WHEN ?2 = 'done' THEN coalesce(
                         (SELECT x.ocr_needed FROM blob_extract x
                          WHERE x.blob_sha256 = attachment_docs.blob_sha256
                            AND x.extractor_version = ?4), ocr_needed)
                       ELSE ocr_needed END
                 WHERE id = ?1",
            )?
            .execute(params![att, state, err, EXTRACTOR_VERSION])?;
        if n == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    })
    .await
}

/// Детерминированный id чанка вложения: UUIDv5(`attachment_id ‖ ordinal ‖ text_hash`) в hex
/// (32 символа, как у чанков заметок; пространство имён своё — без коллизий с ними).
pub(crate) fn attachment_chunk_id(att: Id, ordinal: i64, text_hash: &str) -> String {
    let mut name = Vec::with_capacity(16 + 8 + text_hash.len());
    name.extend_from_slice(att.as_uuid().as_bytes());
    name.extend_from_slice(&ordinal.to_le_bytes());
    name.extend_from_slice(text_hash.as_bytes());
    Uuid::new_v5(&chunk_namespace(), &name).simple().to_string()
}

/// Строка чанка вложения до вставки.
struct AttChunk {
    id: String,
    heading_path: String,
    ordinal: i64,
    text: String,
    context_prefix: String,
    token_count: i64,
    text_hash: String,
    embed_key: String,
    locator: String,
}

/// Строка `chunks` (колонки — как в [`same_chunks`]) совпадает с `want`.
fn row_same(r: &rusqlite::Row<'_>, want: &AttChunk, sha: &str, node: Id) -> rusqlite::Result<bool> {
    Ok(r.get_ref(0)?.as_str()? == want.id
        && r.get_ref(1)?.as_str()? == want.heading_path
        && r.get::<_, i64>(2)? == want.ordinal
        && r.get_ref(3)?.as_str()? == want.text
        && r.get_ref(4)?.as_str()? == want.context_prefix
        && r.get::<_, i64>(5)? == want.token_count
        && r.get_ref(6)?.as_str()? == want.text_hash
        && r.get::<_, Option<String>>(7)?.as_deref() == Some(want.embed_key.as_str())
        && r.get::<_, Option<String>>(8)?.as_deref() == Some(want.locator.as_str())
        && r.get::<_, Option<String>>(9)?.as_deref() == Some(sha)
        && r.get::<_, Option<Id>>(10)? == Some(node)
        && r.get_ref(11)?.as_str()? == LEVEL_ATTACHMENT
        && r.get::<_, i64>(12)? == DOC_REV)
}

/// Совпадает ли записанная нарезка документа с `rows` (все записываемые столбцы).
fn same_chunks(
    c: &Connection,
    att: Id,
    sha: &str,
    node: Id,
    rows: &[AttChunk],
) -> Result<bool, StoreError> {
    let mut st = c.prepare_cached(
        "SELECT id, heading_path, ordinal, text, context_prefix, token_count, text_hash,
                embed_key, locator, blob_sha256, node_id, level, rev
         FROM chunks WHERE attachment_id = ?1 ORDER BY ordinal",
    )?;
    let mut stored = st.query([att])?;
    for want in rows {
        let Some(r) = stored.next()? else {
            return Ok(false);
        };
        if !row_same(r, want, sha, node)? {
            return Ok(false);
        }
    }
    Ok(stored.next()?.is_none())
}

/// Куски единиц документа: `(locator, heading_path, текст, токенов)`. Значения секретов
/// маскируются до нарезки (секрет не разрезается между кусками), единица длиннее
/// `chunk_hard_max` режется по предложениям ([`zam_markdown::split_plain`]: те же пороги и
/// счётчик токенов, что у заметок); `locator` и `heading_path` у кусков — единицы.
pub fn attachment_pieces(units: &[Unit]) -> Vec<(String, String, String, i64)> {
    let p = crate::nodes::chunk_params();
    let tc = token_counter();
    let mut out = Vec::with_capacity(units.len());
    for u in units {
        let locator = u.locator.render();
        let heading = mask_text(&u.heading_path.join(" > "));
        let text = mask_text(&u.text);
        for r in zam_markdown::split_plain(&text, &p, tc.as_ref()) {
            let piece = text[r].trim();
            if piece.is_empty() {
                continue;
            }
            out.push((
                locator.clone(),
                heading.clone(),
                piece.to_string(),
                tc.count(piece) as i64,
            ));
        }
    }
    out
}

/// Заменяет чанки документа `att` кусками единиц `units` ([`attachment_pieces`], в их порядке):
/// `level = 'attachment'`, `locator`, `blob_sha256`, `heading_path` через ` > `, текст с
/// замаскированными секретами (§7.6), префикс `attachment_prefix`; документ — `done`
/// (`ocr_needed` — из кэша извлечения), его неудавшиеся задания снимаются. Совпадающая нарезка не
/// переписывается. Новая нарезка ставит `upsert` документа (точки Qdrant), кроме Human, и
/// отмечает выжимки узла-владельца устаревшими (§9.4: источник изменился). Документ откреплён
/// или скрыт удалением узла → `NotFound` (результат бросается: восстановление поставит задание).
/// Нарезка идёт в пуле блокирующих задач, не в исполнителе tokio.
pub async fn replace_attachment_chunks(db: &Db, att: Id, units: &[Unit]) -> Result<(), StoreError> {
    let pieces = pieces_blocking(units).await?;
    db.write(move |t| {
        if write_chunks(t, att, &pieces)? {
            Ok(())
        } else {
            Err(StoreError::NotFound)
        }
    })
    .await
}

/// Кусок единицы документа: `(locator, heading_path, текст, токенов)`.
type Piece = (String, String, String, i64);

/// [`attachment_pieces`] в пуле блокирующих задач.
async fn pieces_blocking(units: &[Unit]) -> Result<Vec<Piece>, StoreError> {
    let units = units.to_vec();
    tokio::task::spawn_blocking(move || attachment_pieces(&units))
        .await
        .map_err(|e| StoreError::Corrupt(format!("нарезка вложения: {e}")))
}

/// Тело [`replace_attachment_chunks`] в транзакции писателя; `false` — документ скрыт или
/// откреплён (ничего не записано). Документ, который был не `done` (перенарезка, повтор после
/// неудачи, восстановление узла), получает `upsert` ради точек и при той же нарезке: пока он
/// был `pending`, его точки могли удалить (reindex из кэша их не восстанавливает, удаление узла
/// убирает), а задание точек ему не ставилось.
fn write_chunks(t: &Connection, att: Id, units: &[Piece]) -> Result<bool, StoreError> {
    {
        let doc: Option<(Id, String, String, String, String, SpaceKind, ExtractState)> = t
            .prepare_cached(
                "SELECT d.node_id, d.blob_sha256, d.filename, n.path, s.name, s.kind,
                        d.extract_state
                 FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
                 JOIN spaces s ON s.id = n.space_id
                 WHERE d.id = ?1 AND d.deleted_at IS NULL AND n.deleted_at IS NULL",
            )?
            .query_row([att], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .optional()?;
        let Some((node, sha, filename, path, space, kind, prev)) = doc else {
            return Ok(false);
        };
        let points = kind != SpaceKind::Human;
        let now = fmt_ts(crate::time::now());
        // документ извлечён: `done`, причина прежней неудачи и её задания сняты
        t.prepare_cached(
            "UPDATE attachment_docs
             SET extract_state = 'done', extract_error = NULL,
                 ocr_needed = CASE
                     WHEN ocr_state = 'done' THEN 0
                     WHEN ocr_state IN ('partial', 'failed') THEN 1
                     ELSE coalesce((SELECT x.ocr_needed FROM blob_extract x
                                    WHERE x.blob_sha256 = attachment_docs.blob_sha256
                                      AND x.extractor_version = ?2), ocr_needed) END
             WHERE id = ?1",
        )?
        .execute(params![att, EXTRACTOR_VERSION])?;
        t.prepare_cached(
            "DELETE FROM index_jobs
             WHERE target_kind = 'attachment' AND target_id = ?1 AND state = 'failed'",
        )?
        .execute([att])?;
        let rows: Vec<AttChunk> = units
            .iter()
            .enumerate()
            .map(|(i, (locator, heading, text, tokens))| {
                let ordinal = i as i64;
                let text_hash = blake3::hash(text.as_bytes()).to_hex().to_string();
                let prefix = attachment_prefix(&space, &path, &filename, heading);
                AttChunk {
                    id: attachment_chunk_id(att, ordinal, &text_hash),
                    heading_path: heading.clone(),
                    ordinal,
                    embed_key: embed_key_of(&prefix, text),
                    context_prefix: prefix,
                    token_count: *tokens,
                    text_hash,
                    text: text.clone(),
                    locator: locator.clone(),
                }
            })
            .collect();
        if same_chunks(t, att, &sha, node, &rows)? {
            if prev != ExtractState::Done && points {
                enqueue_doc(t, att, JobOp::Upsert, &now)?;
            }
            return Ok(true);
        }
        t.prepare_cached("DELETE FROM chunks WHERE attachment_id = ?1")?
            .execute([att])?;
        let mut ins = t.prepare_cached(
            "INSERT INTO chunks (id, node_id, attachment_id, rev, level, heading_path, ordinal,
                                 text, context_prefix, token_count, text_hash, embed_key,
                                 blob_sha256, locator)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        for r in &rows {
            ins.execute(params![
                r.id,
                node,
                att,
                DOC_REV,
                LEVEL_ATTACHMENT,
                r.heading_path,
                r.ordinal,
                r.text,
                r.context_prefix,
                r.token_count,
                r.text_hash,
                r.embed_key,
                sha,
                r.locator,
            ])?;
        }
        if !token_counter().is_exact() {
            t.prepare_cached("INSERT OR IGNORE INTO meta (key, value) VALUES (?1, '1')")?
                .execute([crate::user_db::CHUNKED_APPROX])?;
        }
        if points {
            enqueue_doc(t, att, JobOp::Upsert, &now)?;
        }
        // источник выжимок изменился (§9.4): текст вложения — часть заметки
        invalidate_target(
            t,
            TargetRef {
                kind: TargetKind::Node,
                id: node,
            },
            StaleKind::Changed,
        )?;
        Ok(true)
    }
}

/// Итог задания извлечения документа ([`finish_extract`]).
#[derive(Debug, Clone, PartialEq)]
pub enum ExtractEnd {
    /// Текст извлечён: единицы документа (нарезка, чанки, `done`).
    Units(Vec<Unit>),
    /// Вид не поддерживается.
    Unsupported,
    /// Окончательная неудача: причина для `extract_error` (код и область, без текста документа).
    Failed(String),
}

/// Итог задания извлечения `job_id`/`claim_gen` документа `att` **одной транзакцией**: чанки и
/// `done` | `unsupported` | `failed` с причиной — вместе с закрытием задания (неудача — задание
/// сразу `failed`, оно в `failed_items`). Между записью состояния и закрытием задания не
/// вклинится сброс заданий после аварии. Документ скрыт или откреплён — результат бросается,
/// задание закрывается. Нарезка — в пуле блокирующих задач до транзакции.
pub async fn finish_extract(
    db: &Db,
    job_id: i64,
    claim_gen: i64,
    att: Id,
    end: ExtractEnd,
) -> Result<JobOutcome, StoreError> {
    let pieces = match &end {
        ExtractEnd::Units(u) => Some(pieces_blocking(u).await?),
        ExtractEnd::Unsupported | ExtractEnd::Failed(_) => None,
    };
    db.write(move |t| match end {
        ExtractEnd::Units(_) => {
            write_chunks(t, att, pieces.as_deref().unwrap_or_default())?;
            crate::ocr::ensure_ocr_job_tx(t, att, &fmt_ts(crate::time::now()))?;
            complete_in(t, job_id, claim_gen)
        }
        ExtractEnd::Unsupported => {
            t.prepare_cached(
                "UPDATE attachment_docs SET extract_state = 'unsupported', extract_error = NULL
                 WHERE id = ?1",
            )?
            .execute([att])?;
            complete_in(t, job_id, claim_gen)
        }
        ExtractEnd::Failed(reason) => {
            let reason: String = reason.chars().take(EXTRACT_ERROR_MAX_CHARS).collect();
            t.prepare_cached(
                "UPDATE attachment_docs SET extract_state = 'failed', extract_error = ?2
                 WHERE id = ?1",
            )?
            .execute(params![att, reason])?;
            give_up_in(t, job_id, claim_gen, &reason)
        }
    })
    .await
}

/// Вид строки кэша `blob_extract` с детерминированной неудачей разбора (не единицы).
const KIND_FAILED: &str = "failed";
const KIND_UNSUPPORTED: &str = "unsupported";

/// Извлечение блоба из кэша с учётом закэшированных неудач.
#[derive(Debug, Clone, PartialEq)]
pub enum CachedExtract {
    Extracted(Extracted),
    /// Разбор этой версии извлечения не удался детерминированно: причина.
    Failed(String),
    /// Разборщик этой версии вид не поддерживает.
    Unsupported,
}

/// Детерминированная неудача разбора блоба `sha` текущей версии извлечения — в кэш (повтор того
/// же файла в другой заметке не разбирается): `reason` — `parse_error: …` (код и область), `None`
/// — вид не поддерживается. Сбои процесса (`parse_crash`, `parse_timeout`, `parse_oom`) и
/// отсутствие pdfium не кэшируются: они не свойство файла.
pub async fn put_extract_failure(
    db: &Db,
    sha: &str,
    src_kind: DocKind,
    reason: Option<&str>,
    limits_fp: &str,
) -> Result<(), StoreError> {
    let (kind, warnings) = match reason {
        Some(r) => (KIND_FAILED, vec![r.to_string()]),
        None => (KIND_UNSUPPORTED, Vec::new()),
    };
    let warnings =
        serde_json::to_string(&warnings).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    let units = zstd::bulk::compress(b"[]", ZSTD_LEVEL)?;
    let (sha, src, fp) = (sha.to_string(), src_kind.as_str(), limits_fp.to_string());
    db.write(move |t| {
        t.prepare_cached(
            "INSERT OR REPLACE INTO blob_extract (blob_sha256, extractor_version, kind, units,
                                                  warnings, ocr_needed, created_at, src_kind,
                                                  limits_fp)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8)",
        )?
        .execute(params![
            sha,
            EXTRACTOR_VERSION,
            kind,
            units,
            warnings,
            fmt_ts(crate::time::now()),
            src,
            fp
        ])?;
        Ok(())
    })
    .await
}

/// Кэш извлечения блоба `sha` текущей версии для разбора видом `kind` при отпечатке лимитов
/// `limits_fp`: единицы или закэшированная неудача. Строка не годится (`None` — разобрать
/// заново), если её получили другим видом (`src_kind`: один файл как `a.csv` и `a.txt`), она
/// частичная по сроку (прежние версии кэшировали и такие) или обрезана лимитом
/// (`truncated: <лимит>`) при других лимитах `[docs]` (финальное ревью M5, M-1, M-2).
pub async fn cached_extract(
    db: &Db,
    sha: &str,
    kind: DocKind,
    limits_fp: &str,
) -> Result<Option<CachedExtract>, StoreError> {
    let sha2 = sha.to_string();
    let row: Option<(String, String, Option<String>, String)> = db
        .read(move |c| {
            Ok(c.prepare_cached(
                "SELECT kind, warnings, src_kind, limits_fp FROM blob_extract
                 WHERE blob_sha256 = ?1 AND extractor_version = ?2",
            )?
            .query_row(params![sha2, EXTRACTOR_VERSION], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?)
        })
        .await?;
    let row = row.filter(|(_, w, src, fp)| {
        let warnings: Vec<String> = serde_json::from_str(w).unwrap_or_default();
        let truncated = warnings.iter().any(|w| w.starts_with("truncated:"));
        src.as_deref() == Some(kind.as_str())
            && !warnings.iter().any(|w| w == TRUNCATED_TIMEOUT)
            && (!truncated || fp == limits_fp)
    });
    match row {
        None => Ok(None),
        Some((k, ..)) if k == KIND_UNSUPPORTED => Ok(Some(CachedExtract::Unsupported)),
        Some((k, w, ..)) if k == KIND_FAILED => {
            let reason = serde_json::from_str::<Vec<String>>(&w)
                .ok()
                .and_then(|v| v.into_iter().next())
                .unwrap_or_else(|| "parse_error".into());
            Ok(Some(CachedExtract::Failed(reason)))
        }
        Some(_) => Ok(extract_cached(db, sha).await?.map(CachedExtract::Extracted)),
    }
}

/// Что нужно конвейеру документов для задания извлечения документа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractTarget {
    pub node_id: Id,
    pub blob_sha256: String,
    pub filename: String,
    /// Документ и узел-владелец живы (иначе извлекать незачем).
    pub live: bool,
    pub state: ExtractState,
}

/// Документ `att` для извлечения; `None` — документа нет.
pub async fn extract_target(db: &Db, att: Id) -> Result<Option<ExtractTarget>, StoreError> {
    db.read(move |c| {
        Ok(c.prepare_cached(
            "SELECT d.node_id, d.blob_sha256, d.filename,
                    d.deleted_at IS NULL AND n.deleted_at IS NULL, d.extract_state
             FROM attachment_docs d JOIN nodes n ON n.id = d.node_id WHERE d.id = ?1",
        )?
        .query_row([att], |r| {
            Ok(ExtractTarget {
                node_id: r.get(0)?,
                blob_sha256: r.get(1)?,
                filename: r.get(2)?,
                live: r.get(3)?,
                state: r.get(4)?,
            })
        })
        .optional()?)
    })
    .await
}

/// Поля payload документа (живого, извлечённого, не Human, заметка не `index: false`); `None`
/// — точек у документа быть не должно. Нет документа → `NotFound`.
fn doc_payload(
    c: &Connection,
    att: Id,
) -> Result<Option<(NodePayload, AttachmentPayload)>, StoreError> {
    let row = c
        .prepare_cached(
            "SELECT d.node_id, n.space_id, s.kind, s.solution_guid, n.path, n.area, d.created_at,
                    d.blob_sha256,
                    d.deleted_at IS NULL AND n.deleted_at IS NULL AND d.extract_state = 'done'
                      AND n.index_state <> 'excluded' AND s.kind <> 'human'
             FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
             JOIN spaces s ON s.id = n.space_id WHERE d.id = ?1",
        )?
        .query_row([att], |r| {
            Ok((
                NodePayload {
                    node_id: r.get(0)?,
                    space_id: r.get(1)?,
                    space_kind: r.get(2)?,
                    solution_guid: r.get(3)?,
                    path: r.get(4)?,
                    path_ancestors: Vec::new(),
                    tags: Vec::new(),
                    area: r.get(5)?,
                    updated_at: ts_at(r, 6)?,
                    certainty: None,
                },
                r.get::<_, String>(7)?,
                r.get::<_, bool>(8)?,
            ))
        })
        .optional()?;
    let Some((mut node, sha, indexable)) = row else {
        return Err(StoreError::NotFound);
    };
    // Human — только FTS (инвариант): точек нет, даже если задание поставлено в обход
    if !indexable || node.space_kind == SpaceKind::Human {
        return Ok(None);
    }
    node.path_ancestors = path_ancestors(&node.path);
    Ok(Some((
        node,
        AttachmentPayload {
            attachment_id: att,
            blob_sha256: sha,
            locator: None,
        },
    )))
}

/// Чанки документа `att` с полями payload (`node` — узел-владелец).
fn doc_chunks(
    c: &Connection,
    node: &NodePayload,
    pl: &AttachmentPayload,
) -> Result<Vec<IndexChunk>, StoreError> {
    let mut st = c.prepare_cached(
        "SELECT id, level, heading_path, ordinal, text, context_prefix, text_hash, token_count,
                rev, embed_key, locator
         FROM chunks WHERE attachment_id = ?1 ORDER BY ordinal",
    )?;
    let rows = st.query_map([pl.attachment_id], |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ),
            (
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, Option<String>>(10)?,
            ),
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let ((id, level, heading_path, ordinal), (text, prefix, hash, tokens, rev, key, loc)) =
            row?;
        let Some(level) = crate::jobs::parse_level(&level) else {
            continue;
        };
        let embed_key = key
            .filter(|k| !k.is_empty())
            .unwrap_or_else(|| embed_key_of(&prefix, &text));
        out.push(IndexChunk {
            id,
            level,
            heading_path,
            ordinal,
            text,
            context_prefix: prefix,
            text_hash: hash,
            embed_key,
            token_count: tokens,
            rev,
            node: node.clone(),
            entry: None,
            attachment: Some(AttachmentPayload {
                locator: loc,
                ..pl.clone()
            }),
        });
    }
    Ok(out)
}

/// Чанки документа вложения для векторного индекса с полями payload: `kind = attachment`,
/// `node_id` — узел-владелец (область, права), `attachment_id`, `blob_sha256`, `locator`.
/// Документ не извлечён, скрыт, откреплён, в Human или у заметки `index: false` — пустой
/// список (точки убираются). Нет документа → `NotFound`.
pub async fn attachment_chunks_for_index(db: &Db, att: Id) -> Result<Vec<IndexChunk>, StoreError> {
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        match doc_payload(&tx, att)? {
            Some((node, pl)) => doc_chunks(&tx, &node, &pl),
            None => Ok(Vec::new()),
        }
    })
    .await
}

/// Документ вложения для пересборки индекса из кэша: его чанки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReindexAttachment {
    pub attachment_id: Id,
    pub chunks: Vec<IndexChunk>,
}

/// Страница живых извлечённых документов (не Human, заметка индексируется) пространства
/// `space` (`None` — всех) с чанками: по возрастанию id после `after`, не больше `limit`.
pub async fn reindex_attachments_page(
    db: &Db,
    space: Option<Id>,
    after: Option<Id>,
    limit: usize,
) -> Result<Vec<ReindexAttachment>, StoreError> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    db.read(move |c| {
        let tx = c.unchecked_transaction()?;
        let ids: Vec<Id> = {
            let mut st = tx.prepare_cached(
                "SELECT d.id FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
                 JOIN spaces s ON s.id = n.space_id
                 WHERE d.extract_state = 'done' AND d.deleted_at IS NULL
                   AND n.deleted_at IS NULL AND n.index_state <> 'excluded'
                   AND s.kind <> 'human'
                   AND (?1 IS NULL OR n.space_id = ?1) AND (?2 IS NULL OR d.id > ?2)
                 ORDER BY d.id LIMIT ?3",
            )?;
            st.query_map(params![space, after, limit], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let chunks = match doc_payload(&tx, id)? {
                Some((node, pl)) => doc_chunks(&tx, &node, &pl)?,
                None => Vec::new(),
            };
            out.push(ReindexAttachment {
                attachment_id: id,
                chunks,
            });
        }
        Ok(out)
    })
    .await
}

/// `upsert` (точки) документам `ids` — промахам кэша эмбеддингов при пересборке индекса.
pub async fn enqueue_attachment_upserts(db: &Db, ids: Vec<Id>) -> Result<u64, StoreError> {
    if ids.is_empty() {
        return Ok(0);
    }
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        for id in &ids {
            enqueue_doc(tx, *id, JobOp::Upsert, &now)?;
        }
        Ok(ids.len() as u64)
    })
    .await
}

/// Живые документы пространства `space` (`None` — всех) для полного reindex и пересборки
/// коллекции: извлечённые (не Human) — `upsert` ради точек; неудавшиеся (кроме `too_large`:
/// файл не изменится) и неподдерживаемые — снова `pending` с заданием (повтор разбора,
/// закэшированные неудачи их блобов снимаются); извлечённые без годной строки кэша (частичные
/// по сроку, обрезанные при других лимитах `meta.docs_limits`) и `too_large`, которым хватает
/// записанного там `max_bytes`, — тоже (`repend_stale_docs`); `pending` без активного задания
/// — задание. Возвращает число поставленных заданий.
pub async fn reindex_docs(db: &Db, space: Option<Id>) -> Result<u64, StoreError> {
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        // полный reindex — способ повтора разбора (спецификация §2): закэшированные неудачи
        // блобов области снимаются, `failed` (кроме `too_large`) и `unsupported` — снова `pending`
        tx.prepare_cached(&format!(
            "DELETE FROM blob_extract
             WHERE kind IN ('{KIND_FAILED}', '{KIND_UNSUPPORTED}')
               AND blob_sha256 IN (
                   SELECT d.blob_sha256 FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
                   WHERE d.deleted_at IS NULL AND n.deleted_at IS NULL
                     AND (?1 IS NULL OR n.space_id = ?1))"
        ))?
        .execute(params![space])?;
        tx.prepare_cached(
            "UPDATE attachment_docs SET extract_state = 'pending', extract_error = NULL
             WHERE (extract_state = 'unsupported'
                    OR (extract_state = 'failed' AND coalesce(extract_error, '') <> ?2))
               AND deleted_at IS NULL
               AND node_id IN (SELECT id FROM nodes
                               WHERE deleted_at IS NULL AND (?1 IS NULL OR space_id = ?1))",
        )?
        .execute(params![space, TOO_LARGE])?;
        // частичные по сроку и обрезанные при других лимитах извлечения, `too_large` по силам
        // текущему `docs.max_bytes` — заново (финальное ревью M5, I-2, M-1)
        let limits = stored_doc_limits(tx)?;
        repend_stale_docs(tx, space, limits.as_ref())?;
        let ids: Vec<(Id, bool)> = tx
            .prepare_cached(
                "SELECT d.id, d.extract_state = 'pending' FROM attachment_docs d
                 JOIN nodes n ON n.id = d.node_id JOIN spaces s ON s.id = n.space_id
                 WHERE d.deleted_at IS NULL AND n.deleted_at IS NULL
                   AND (?1 IS NULL OR n.space_id = ?1)
                   AND (d.extract_state = 'pending'
                        OR (d.extract_state = 'done' AND s.kind <> 'human'))
                 ORDER BY d.id",
            )?
            .query_map(params![space], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut n = 0u64;
        for (id, pending) in ids {
            if pending && has_active_target(tx, att_ref(id))? {
                continue;
            }
            enqueue_doc(tx, id, JobOp::Upsert, &now)?;
            n += 1;
        }
        Ok(n)
    })
    .await
}

/// Ключ `meta`: лимиты разбора, с которыми работает конвейер документов этой базы
/// (`<отпечаток>;<max_bytes>`, [`sync_doc_limits`]).
pub const DOCS_LIMITS_KEY: &str = "docs_limits";

/// Лимиты разбора конвейера документов: отпечаток лимитов `[docs]` и `max_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLimitsKey {
    pub fingerprint: String,
    pub max_bytes: u64,
}

fn stored_doc_limits(c: &Connection) -> Result<Option<DocLimitsKey>, StoreError> {
    let v: Option<String> = c
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [DOCS_LIMITS_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(v.and_then(|v| {
        let (fp, max) = v.rsplit_once(';')?;
        Some(DocLimitsKey {
            fingerprint: fp.to_string(),
            max_bytes: max.parse().ok()?,
        })
    }))
}

/// Живые документы области `space`, которым нужно извлечение заново, — `pending` (без задания:
/// его ставит вызывающий). `done` без годной строки кэша текущей версии: частичный по сроку
/// результат не кэшируется ([`put_extract`]), строка, обрезанная лимитом, получена при других
/// лимитах (`limits`; неизвестны — не сверяются). `failed: too_large`, если файл не больше
/// `limits.max_bytes` (лимит подняли). Чанки и точки остаются до нового извлечения.
fn repend_stale_docs(
    tx: &Connection,
    space: Option<Id>,
    limits: Option<&DocLimitsKey>,
) -> Result<Vec<Id>, StoreError> {
    let (fp, max) = match limits {
        Some(l) => (
            Some(l.fingerprint.as_str()),
            Some(i64::try_from(l.max_bytes).unwrap_or(i64::MAX)),
        ),
        None => (None, None),
    };
    let sql = format!(
        "UPDATE attachment_docs AS d SET extract_state = 'pending', extract_error = NULL
         WHERE d.deleted_at IS NULL
           AND d.node_id IN (SELECT id FROM nodes
                             WHERE deleted_at IS NULL AND (?1 IS NULL OR space_id = ?1))
           AND ({}
                OR (d.extract_state = 'failed' AND d.extract_error = ?4 AND ?5 IS NOT NULL
                    AND (SELECT a.size FROM attachments a
                         WHERE a.node_id = d.node_id AND a.blob_sha256 = d.blob_sha256
                           AND a.filename = d.filename) <= ?5))
         RETURNING id",
        stale_done_sql("?2", "?3")
    );
    let ids = tx
        .prepare_cached(&sql)?
        .query_map(params![space, EXTRACTOR_VERSION, fp, TOO_LARGE, max], |r| {
            r.get(0)
        })?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Запуск конвейера документов (первое открытие базы): лимиты разбора `limits` расходятся с
/// записанными в `meta.docs_limits` — документы, извлечённые с обрезкой при прежних лимитах, и
/// `too_large`, которым хватает нового `max_bytes`, снова `pending` с заданием; новые лимиты
/// записываются (по ним и reindex решает, что извлекать заново). Возвращает число документов.
pub async fn sync_doc_limits(db: &Db, limits: DocLimitsKey) -> Result<u64, StoreError> {
    db.write(move |tx| {
        let stored = stored_doc_limits(tx)?;
        if stored.as_ref() == Some(&limits) {
            return Ok(0);
        }
        let ids = repend_stale_docs(tx, None, Some(&limits))?;
        let now = fmt_ts(crate::time::now());
        for id in &ids {
            enqueue_doc(tx, *id, JobOp::Upsert, &now)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![
                DOCS_LIMITS_KEY,
                format!("{};{}", limits.fingerprint, limits.max_bytes)
            ],
        )?;
        Ok(ids.len() as u64)
    })
    .await
}

/// Запуск конвейера документов: живым документам `pending` без активного задания — задание
/// извлечения. Такие остаются после воркера до задачи 5 M5 (задание закрывалось пустым
/// `delete`) и дозаполнения миграции 0019. Возвращает их число.
pub async fn ensure_extract_jobs(db: &Db) -> Result<u64, StoreError> {
    db.write(|tx| {
        let now = fmt_ts(crate::time::now());
        let ids: Vec<Id> = tx
            .prepare_cached(
                "SELECT d.id FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
                 WHERE d.extract_state = 'pending' AND d.deleted_at IS NULL
                   AND n.deleted_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM index_jobs j
                                   WHERE j.target_kind = 'attachment' AND j.target_id = d.id
                                     AND j.state IN ('queued', 'running'))",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in &ids {
            enqueue_doc(tx, *id, JobOp::Upsert, &now)?;
        }
        Ok(ids.len() as u64)
    })
    .await
}

/// Есть ли живые документы `failed` с кодом причины `code` ([`error_code`]).
pub async fn has_failed_with(db: &Db, code: &str) -> Result<bool, StoreError> {
    let like = format!("{code}%");
    db.read(move |c| {
        Ok(c.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM attachment_docs
                            WHERE extract_state = 'failed' AND deleted_at IS NULL
                              AND extract_error LIKE ?1)",
        )?
        .query_row([like], |r| r.get(0))?)
    })
    .await
}

/// Документ `id` снова в очереди на разбор: задание извлечения; прежние неудавшиеся задания
/// документа снимаются — строка «Неудавшиеся задания» уходит, документ ждёт разбора
/// **[решение исполнителя M8.10]** (§5.3). Состояние `pending` ставит вызывающий.
fn queue_reparse(tx: &Connection, id: Id, now: &str) -> Result<(), StoreError> {
    tx.prepare_cached(
        "DELETE FROM index_jobs
         WHERE target_kind = 'attachment' AND target_id = ?1 AND state = 'failed'",
    )?
    .execute([id])?;
    enqueue_doc(tx, id, JobOp::Upsert, now)
}

/// Живые документы по условию `cond` (SQL над `d`, параметры `params`) — снова `pending`, с
/// заданием ([`queue_reparse`]). Общее у [`requeue_failed_with`] и [`sync_docs_timeout`].
fn requeue_docs_where(
    tx: &Connection,
    cond: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Id>, StoreError> {
    let ids: Vec<Id> = tx
        .prepare_cached(&format!(
            "UPDATE attachment_docs AS d SET extract_state = 'pending', extract_error = NULL
             WHERE d.deleted_at IS NULL
               AND d.node_id IN (SELECT id FROM nodes WHERE deleted_at IS NULL)
               AND ({cond})
             RETURNING id"
        ))?
        .query_map(params, |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let now = fmt_ts(crate::time::now());
    for id in &ids {
        queue_reparse(tx, *id, &now)?;
    }
    Ok(ids)
}

/// Живые документы `failed` с кодом причины `code` — снова `pending` с заданием (причина
/// устранена: например, pdfium теперь загружается; `requeue_docs_where`). Возвращает их
/// число.
pub async fn requeue_failed_with(db: &Db, code: &str) -> Result<u64, StoreError> {
    let like = format!("{code}%");
    db.write(move |tx| {
        let cond = "d.extract_state = 'failed' AND d.extract_error LIKE ?1";
        Ok(requeue_docs_where(tx, cond, [like])?.len() as u64)
    })
    .await
}

/// Ключ `meta`: срок разбора `[docs] timeout_ms`, с которым работал конвейер документов этой
/// базы ([`sync_docs_timeout`], M8.10 §5.1).
pub const DOCS_TIMEOUT_KEY: &str = "docs_timeout_ms";

/// Запуск конвейера документов (первое открытие базы): срок разбора `timeout_ms` больше
/// записанного в `meta.docs_timeout_ms` — живые документы `failed: parse_timeout` и разобранные
/// не полностью по сроку (`partial_sql`) снова `pending` с заданием, их неудавшиеся задания
/// сняты (`requeue_docs_where`); обрезанные лимитами (`max_chars` …) и `too_large` не
/// трогаются. Затем срок записывается; меньший или равный — только записывается. Ключа нет
/// (база до 0.0.35) — записанным считается 0 **[решение исполнителя M8.10]**: первый старт сам
/// переразберёт упавшее при прежнем сроке.
/// Возвращает число документов.
pub async fn sync_docs_timeout(db: &Db, timeout_ms: u64) -> Result<u64, StoreError> {
    db.write(move |tx| {
        let stored: u64 = tx
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [DOCS_TIMEOUT_KEY],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut ids: Vec<Id> = Vec::new();
        if timeout_ms > stored {
            let cond = format!(
                "(d.extract_state = 'failed' AND d.extract_error LIKE ?1) OR {}",
                partial_sql()
            );
            ids = requeue_docs_where(tx, &cond, [format!("{PARSE_TIMEOUT}%")])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![DOCS_TIMEOUT_KEY, timeout_ms.to_string()],
        )?;
        Ok(ids.len() as u64)
    })
    .await
}

/// Причина `failed`: срок разбора истёк без частичного итога на последней попытке.
const PARSE_TIMEOUT: &str = "parse_timeout";

/// Ключи `by_reason` отчёта «Разобрать снова» ([`RetryReport`], M8.10 §5.3): сбои процесса,
/// вернувшийся файл, частичный по сроку итог (`partial`) и — только по `ids` — ошибка разбора и
/// неподдерживаемый вид.
pub const RETRY_REASONS: [&str; 8] = [
    PARSE_TIMEOUT,
    "parse_crash",
    "parse_oom",
    BLOB_MISSING,
    "partial",
    "parse_error",
    "unsupported",
    "ocr_failed",
];

/// Итог «Разобрать снова» ([`retry_docs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryReport {
    /// Документов снова `pending` с заданием.
    pub queued: u64,
    /// Поставленных по причине: все ключи [`RETRY_REASONS`] (без поставленных — 0).
    pub by_reason: BTreeMap<&'static str, u64>,
    /// Не поставленные из `ids`: `(id, причина)` — `not_found` (нет в пространстве, скрыт,
    /// чужой или неизвестный), `too_large` (повтор не поможет), `blob_missing` (файла всё ещё
    /// нет), `pending` (уже в очереди), `done` (разобран полностью), иначе — код `failed`
    /// (`pdfium_unavailable`, `index_failed`).
    pub skipped: Vec<(Id, String)>,
}

impl Default for RetryReport {
    fn default() -> Self {
        RetryReport {
            queued: 0,
            by_reason: RETRY_REASONS.iter().map(|r| (*r, 0)).collect(),
            skipped: Vec::new(),
        }
    }
}

/// Причина повтора документа (ключ [`RETRY_REASONS`]) или почему он не повторяется.
/// `by_id` — документ назван явно (повторяются ещё `parse_error` и `unsupported`), `file_back` —
/// файл блоба на диске (для `blob_missing`), `partial` — [`partial_sql`].
fn retry_reason(
    state: ExtractState,
    error: Option<&str>,
    partial: bool,
    by_id: bool,
    file_back: bool,
) -> Result<&'static str, String> {
    let reason = |code: &str| RETRY_REASONS.iter().copied().find(|r| *r == code);
    match state {
        ExtractState::Pending => Err("pending".into()),
        ExtractState::Done if partial => Ok("partial"),
        ExtractState::Done => Err("done".into()),
        ExtractState::Unsupported if by_id => Ok("unsupported"),
        ExtractState::Unsupported => Err("unsupported".into()),
        ExtractState::Failed => {
            let code = error_code(error.unwrap_or(""));
            match code {
                PARSE_TIMEOUT | "parse_crash" | "parse_oom" => {
                    Ok(reason(code).unwrap_or(PARSE_TIMEOUT))
                }
                BLOB_MISSING if file_back => Ok(BLOB_MISSING),
                "parse_error" if by_id => Ok("parse_error"),
                "" => Err("failed".into()),
                other => Err(other.to_string()),
            }
        }
    }
}

/// «Разобрать снова» (M8.10 §5.3): живые документы пространства `space` снова `pending` с
/// заданием. Без `ids` — `failed` со сбоем процесса (`parse_timeout`, `parse_crash`,
/// `parse_oom`), `blob_missing`, если файл вернулся в хранилище `blobs`, и разобранные не
/// полностью по сроку. С `ids` — эти документы, а также `parse_error` и `unsupported`: строка
/// кэша неудачи их блоба снимается (как в [`reindex_docs`]). `too_large` не повторяется
/// никогда; чужие, неизвестные и прочие — в `skipped`. Прежние неудавшиеся задания
/// поставленного документа снимаются: строка «Неудавшиеся задания» уходит, документ — в очереди
/// **[решение исполнителя M8.10]**. Повтор идемпотентен: поставленные уже `pending` и второй раз
/// не ставятся (по `ids` — `skipped: pending`).
pub async fn retry_docs(
    db: &Db,
    blobs: &crate::BlobStore,
    space: Id,
    ids: Option<&[Id]>,
) -> Result<RetryReport, StoreError> {
    let mut wanted: Vec<Id> = Vec::new();
    if let Some(ids) = ids {
        let mut seen = HashSet::new();
        wanted = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    }
    // файлы `blob_missing` пространства — до транзакции (чтение диска не держит писателя)
    let missing: Vec<String> = db
        .read(move |c| {
            Ok(c.prepare_cached(
                "SELECT DISTINCT d.blob_sha256 FROM attachment_docs d
                 JOIN nodes n ON n.id = d.node_id
                 WHERE n.space_id = ?1 AND d.deleted_at IS NULL AND n.deleted_at IS NULL
                   AND d.extract_state = 'failed' AND d.extract_error = ?2",
            )?
            .query_map(params![space, BLOB_MISSING], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
        })
        .await?;
    let paths: Vec<(String, std::path::PathBuf)> = missing
        .into_iter()
        .map(|sha| {
            let p = blobs.path_of(&sha);
            (sha, p)
        })
        .collect();
    let back: HashSet<String> = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .filter(|(_, p)| p.is_file())
            .map(|(sha, _)| sha)
            .collect()
    })
    .await
    .map_err(|e| std::io::Error::other(e.to_string()))?;
    let by_id = ids.is_some();
    db.write(move |tx| {
        let now = fmt_ts(crate::time::now());
        let partial = partial_sql();
        // (id, состояние, причина, блоб, частичный, живой в пространстве)
        type Row = (Id, ExtractState, Option<String>, String, bool, bool);
        let read_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Row> {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        };
        let rows: Vec<Row> = if by_id {
            let mut st = tx.prepare_cached(&format!(
                "SELECT d.id, d.extract_state, d.extract_error, d.blob_sha256, {partial},
                        n.space_id = ?2 AND d.deleted_at IS NULL AND n.deleted_at IS NULL
                 FROM attachment_docs d JOIN nodes n ON n.id = d.node_id WHERE d.id = ?1"
            ))?;
            let mut out = Vec::with_capacity(wanted.len());
            for id in &wanted {
                // неизвестный (в том числе чужой: его документа в этой базе нет) — не живой
                let row = st.query_row(params![id, space], read_row).optional()?;
                out.push(row.unwrap_or((
                    *id,
                    ExtractState::Pending,
                    None,
                    String::new(),
                    false,
                    false,
                )));
            }
            out
        } else {
            tx.prepare_cached(&format!(
                "SELECT d.id, d.extract_state, d.extract_error, d.blob_sha256, {partial}, 1
                 FROM attachment_docs d JOIN nodes n ON n.id = d.node_id
                 WHERE n.space_id = ?1 AND d.deleted_at IS NULL AND n.deleted_at IS NULL
                   AND (d.extract_state = 'failed' OR {partial})
                 ORDER BY d.id"
            ))?
            .query_map(params![space], read_row)?
            .collect::<Result<_, _>>()?
        };
        let mut report = RetryReport::default();
        let mut requeue = tx.prepare_cached(
            "UPDATE attachment_docs SET extract_state = 'pending', extract_error = NULL
             WHERE id = ?1",
        )?;
        let mut drop_cached = tx.prepare_cached(&format!(
            "DELETE FROM blob_extract
             WHERE blob_sha256 = ?1 AND kind IN ('{KIND_FAILED}', '{KIND_UNSUPPORTED}')"
        ))?;
        for (id, state, error, sha, part, live) in rows {
            if !live {
                report.skipped.push((id, "not_found".into()));
                continue;
            }
            let reason =
                match retry_reason(state, error.as_deref(), part, by_id, back.contains(&sha)) {
                    Ok(r) => r,
                    Err(why) => {
                        if by_id {
                            report.skipped.push((id, why));
                        }
                        continue;
                    }
                };
            if matches!(reason, "parse_error" | "unsupported") {
                drop_cached.execute([&sha])?;
            }
            requeue.execute([id])?;
            queue_reparse(tx, id, &now)?;
            report.queued += 1;
            *report.by_reason.entry(reason).or_insert(0) += 1;
        }
        Ok(report)
    })
    .await
}

/// Отпечаток нарезки вложений процесса: пороги и флаги нарезки (как у заметок), версия
/// извлечения [`EXTRACTOR_VERSION`] и токенизатор (`;tok=…` последним — сравнение
/// `crate::nodes::same_chunker`).
pub fn attachment_chunker_fingerprint() -> String {
    format!(
        "{};ext={EXTRACTOR_VERSION};tok={}",
        crate::nodes::chunker_base(),
        token_counter().tokenizer_id()
    )
}

/// При открытии базы: отпечаток нарезки вложений (`meta.chunker_attachments`) расходится с
/// текущим — документы снова `pending` и живым ставится задание извлечения: та же версия
/// извлечения — перенарезка из кэша без разбора, другая — разбор заново. Не трогаются `pending`
/// (их задание и так впереди) и `failed`/`too_large` (файл не изменится). Скрытые удалением
/// узла получают задание при восстановлении. Работа — у конвейера документов (здесь только
/// состояние и задания в одной транзакции), поэтому не фоновая перенарезка с баннером.
/// Возвращает число документов.
pub async fn rechunk_docs_if_stale(db: &Db) -> Result<u64, StoreError> {
    let current = attachment_chunker_fingerprint();
    let exact = crate::nodes::token_counter_exact();
    let n = db
        .write(move |tx| {
            let stored: Option<String> = tx
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    [CHUNKER_ATTACHMENTS_KEY],
                    |r| r.get(0),
                )
                .optional()?;
            if crate::nodes::same_chunker(stored.as_deref(), &current, exact) {
                return Ok(0);
            }
            let ids: Vec<(Id, bool)> = tx
                .prepare_cached(
                    "UPDATE attachment_docs SET extract_state = 'pending', extract_error = NULL
                     WHERE extract_state IN ('done', 'unsupported', 'failed')
                       AND NOT (extract_state = 'failed' AND coalesce(extract_error, '') = ?1)
                     RETURNING id, deleted_at IS NULL
                       AND (SELECT deleted_at IS NULL FROM nodes WHERE id = node_id)",
                )?
                .query_map([TOO_LARGE], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let now = fmt_ts(crate::time::now());
            for (id, live) in &ids {
                if *live {
                    enqueue_doc(tx, *id, JobOp::Upsert, &now)?;
                }
            }
            // строки кэша прежних версий извлечения больше не читаются (финальное ревью M5, M-5)
            tx.execute(
                "DELETE FROM blob_extract WHERE extractor_version <> ?1",
                [EXTRACTOR_VERSION],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![CHUNKER_ATTACHMENTS_KEY, current],
            )?;
            Ok(ids.len() as u64)
        })
        .await?;
    if n > 0 {
        tracing::info!(
            docs = n,
            "нарезка вложений изменилась: документы извлекаются заново (из кэша, если он подходит)"
        );
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §5.3: что повторяет «Разобрать снова» — без `ids` сбои процесса, вернувшийся файл и
    /// частичный; по `ids` ещё `parse_error` и `unsupported`; `too_large` — никогда.
    #[test]
    fn retry_reason_matrix() {
        use ExtractState::{Done, Failed, Pending, Unsupported};
        let r = |st, err: Option<&str>, partial, by_id, back| {
            retry_reason(st, err, partial, by_id, back)
        };
        for by_id in [false, true] {
            assert_eq!(
                r(Failed, Some("parse_timeout"), false, by_id, false),
                Ok("parse_timeout")
            );
            assert_eq!(
                r(Failed, Some("parse_crash"), false, by_id, false),
                Ok("parse_crash")
            );
            assert_eq!(
                r(Failed, Some("parse_oom"), false, by_id, false),
                Ok("parse_oom")
            );
            assert_eq!(
                r(Failed, Some("blob_missing"), false, by_id, true),
                Ok("blob_missing")
            );
            assert_eq!(
                r(Failed, Some("blob_missing"), false, by_id, false),
                Err("blob_missing".into())
            );
            assert_eq!(r(Done, None, true, by_id, false), Ok("partial"));
            assert_eq!(r(Done, None, false, by_id, false), Err("done".into()));
            assert_eq!(r(Pending, None, false, by_id, false), Err("pending".into()));
            assert_eq!(
                r(Failed, Some("too_large"), false, by_id, true),
                Err("too_large".into())
            );
            assert_eq!(
                r(Failed, Some("pdfium_unavailable"), false, by_id, false),
                Err("pdfium_unavailable".into())
            );
        }
        assert_eq!(
            r(
                Failed,
                Some("parse_error: xml (word/document.xml)"),
                false,
                true,
                false
            ),
            Ok("parse_error")
        );
        assert_eq!(
            r(Failed, Some("parse_error: xml"), false, false, false),
            Err("parse_error".into())
        );
        assert_eq!(r(Unsupported, None, false, true, false), Ok("unsupported"));
        assert_eq!(
            r(Unsupported, None, false, false, false),
            Err("unsupported".into())
        );
        assert_eq!(r(Failed, None, false, true, false), Err("failed".into()));
        let d = RetryReport::default();
        assert_eq!(d.by_reason.len(), RETRY_REASONS.len());
        assert!(d.by_reason.values().all(|v| *v == 0));
    }

    #[test]
    fn chunk_id_deterministic_and_distinct() {
        let a = Id::new();
        let b = Id::new();
        let h = "ab".repeat(32);
        assert_eq!(attachment_chunk_id(a, 0, &h), attachment_chunk_id(a, 0, &h));
        assert_ne!(attachment_chunk_id(a, 0, &h), attachment_chunk_id(a, 1, &h));
        assert_ne!(attachment_chunk_id(a, 0, &h), attachment_chunk_id(b, 0, &h));
        // схема заметки (blake3) с тем же входом даёт другой id
        assert_ne!(
            attachment_chunk_id(a, 0, &h),
            crate::nodes::chunk_id(a, 0, &h)
        );
        assert_eq!(attachment_chunk_id(a, 0, &h).len(), 32);
    }

    #[test]
    fn doc_kind_names_roundtrip() {
        for k in [
            DocKind::Pdf,
            DocKind::Docx,
            DocKind::Pptx,
            DocKind::Xlsx,
            DocKind::Xls,
            DocKind::Ods,
            DocKind::Csv,
            DocKind::Text,
        ] {
            assert_eq!(kind_from_str(k.as_str()), Some(k));
        }
        assert_eq!(kind_from_str("doc"), None);
    }
}
