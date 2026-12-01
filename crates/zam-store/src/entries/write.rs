//! Запись журналов: каждая операция — одна транзакция писателя. Строка `entries`, ревизия
//! (`entry_revisions`), чанки, FTS и задание outbox фиксируются вместе или не фиксируются
//! вовсе (§8.1 ТЗ). Ничего не удаляется: удаление мягкое, замещение и отзыв — смена статуса.

use rusqlite::{Connection, OptionalExtension, params};
use zam_core::{Id, TargetKind, TargetRef};

use super::chunks::{entry_index_state, index_entry_now, unindex_entry};
use super::{
    AREA_MAX_CHARS, Certainty, Entry, EntryKind, EntryPatch, EntryStatus, KEY_MAX_CHARS, NewEntry,
    REASON_MAX_CHARS, TAG_MAX_CHARS, TAGS_MAX, TITLE_MAX_CHARS, allowed_statuses, check_triggers,
    has_certainty, initial_status, load_entry, normalize_title, replace_triggers, same_triggers,
};
use crate::cache::StaleKind;
use crate::certainty::{
    CertaintyChange, Evidence, check_certainty, check_final_state, default_certainty,
};
use crate::glossary::{check_term, ensure_names_free, terms_written};
use crate::graph::EdgeOrigin;
use crate::ideas::IdeaData;
use crate::nodes::{Attribution, AuthorKind};
use crate::questions::{
    QuestionData, check_question, check_question_transition, check_server_question,
};
use crate::tasks::{TaskData, check_task, check_task_transition};
use crate::time::fmt_ts;
use crate::user_db::SpaceKind;
use crate::{Db, StoreError};

/// Поля записи, которые входят в ревизию.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fields {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) data: serde_json::Value,
    pub(crate) tags: Vec<String>,
    pub(crate) area: Option<String>,
    pub(crate) status: Option<EntryStatus>,
    pub(crate) certainty: Option<Certainty>,
}

impl Fields {
    pub(crate) fn of(e: &Entry) -> Fields {
        Fields {
            title: e.title.clone(),
            body: e.body.clone(),
            data: e.data.clone(),
            tags: e.tags.clone(),
            area: e.area.clone(),
            status: e.status,
            certainty: e.certainty,
        }
    }
}

fn bad(msg: impl Into<String>) -> StoreError {
    StoreError::BadInput(msg.into())
}

/// Заголовок без пробелов по краям: непустой, не длиннее [`TITLE_MAX_CHARS`].
fn check_title(t: &str) -> Result<String, StoreError> {
    let t = t.trim();
    if t.is_empty() {
        return Err(bad("пустой заголовок"));
    }
    if t.chars().count() > TITLE_MAX_CHARS {
        return Err(bad(format!("заголовок длиннее {TITLE_MAX_CHARS} символов")));
    }
    Ok(t.to_string())
}

/// Область: пустая — `None`; до [`AREA_MAX_CHARS`] печатных символов.
fn check_area(a: Option<String>) -> Result<Option<String>, StoreError> {
    let Some(a) = a.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()) else {
        return Ok(None);
    };
    if a.chars().count() > AREA_MAX_CHARS || a.chars().any(char::is_control) {
        return Err(bad(format!("area: до {AREA_MAX_CHARS} печатных символов")));
    }
    Ok(Some(a))
}

/// Теги без пробелов по краям, без пустых и повторов (порядок сохраняется).
fn check_tags(tags: Vec<String>) -> Result<Vec<String>, StoreError> {
    let mut out: Vec<String> = Vec::with_capacity(tags.len());
    for t in tags {
        let t = t.trim();
        if t.is_empty() || out.iter().any(|o| o == t) {
            continue;
        }
        if t.chars().count() > TAG_MAX_CHARS || t.chars().any(char::is_control) {
            return Err(bad(format!("тег: до {TAG_MAX_CHARS} печатных символов")));
        }
        out.push(t.to_string());
    }
    if out.len() > TAGS_MAX {
        return Err(bad(format!("тегов больше {TAGS_MAX}")));
    }
    Ok(out)
}

/// `data` — JSON-объект.
fn check_data(d: &serde_json::Value) -> Result<(), StoreError> {
    if d.is_object() {
        Ok(())
    } else {
        Err(bad("data должно быть JSON-объектом"))
    }
}

/// Причина: если задана — непустая и не длиннее [`REASON_MAX_CHARS`].
fn check_reason(r: Option<String>) -> Result<Option<String>, StoreError> {
    let Some(r) = r else {
        return Ok(None);
    };
    let r = r.trim();
    if r.is_empty() {
        return Err(bad("пустая причина"));
    }
    if r.chars().count() > REASON_MAX_CHARS {
        return Err(bad(format!("причина длиннее {REASON_MAX_CHARS} символов")));
    }
    Ok(Some(r.to_string()))
}

/// `Idempotency-Key`: если задан — непустой, до [`KEY_MAX_CHARS`] печатных символов.
pub(crate) fn check_key(k: Option<String>) -> Result<Option<String>, StoreError> {
    let Some(k) = k else {
        return Ok(None);
    };
    let k = k.trim();
    if k.is_empty() || k.chars().count() > KEY_MAX_CHARS || k.chars().any(char::is_control) {
        return Err(bad(format!(
            "Idempotency-Key: от 1 до {KEY_MAX_CHARS} печатных символов"
        )));
    }
    Ok(Some(k.to_string()))
}

/// Тело с дописанным текстом: через пустую строку (у пустого тела — сам текст).
fn appended(body: &str, more: &str) -> String {
    let head = body.trim_end();
    if head.is_empty() {
        more.to_string()
    } else {
        format!("{head}\n\n{more}")
    }
}

/// Вид пространства; нет пространства → `NotFound`.
pub(super) fn space_kind_of(c: &Connection, space: Id) -> Result<SpaceKind, StoreError> {
    c.prepare_cached("SELECT kind FROM spaces WHERE id = ?1")?
        .query_row([space], |r| r.get(0))
        .optional()?
        .ok_or(StoreError::NotFound)
}

/// Ключ идемпотентности в границах автора: `<автор>:<ключ>`, автор — пользователь, иначе
/// токен, иначе `-` (администратор без пользователя). Идемпотентность по `(автор, ключ)`:
/// в общем решении ключ участника не совпадает с ключом владельца. [решение исполнителя]
pub(crate) fn scoped_key(a: &Attribution, key: &str) -> String {
    let who = a
        .user_id
        .map(|u| u.to_string())
        .or_else(|| a.token_id.map(|t| format!("t{t}")))
        .unwrap_or_else(|| "-".into());
    format!("{who}:{key}")
}

/// Запись с ключом идемпотентности `key` (уже с автором), если есть.
pub(super) fn by_key(c: &Connection, key: &str) -> Result<Option<Entry>, StoreError> {
    let id: Option<Id> = c
        .prepare_cached("SELECT id FROM entries WHERE idempotency_key = ?1")?
        .query_row([key], |r| r.get(0))
        .optional()?;
    id.map(|id| load_entry(c, id)).transpose()
}

/// Запись автора `a` по `Idempotency-Key` (в том числе удалённая), если есть.
pub async fn entry_by_idempotency_key(
    db: &Db,
    a: &Attribution,
    key: &str,
) -> Result<Option<Entry>, StoreError> {
    let key = check_key(Some(key.to_string()))?.map(|k| scoped_key(a, &k));
    db.read(move |c| match key {
        Some(k) => by_key(c, &k),
        None => Ok(None),
    })
    .await
}

/// Повтор запроса с тем же ключом: та же запись, если отпечаток запроса (вид, пространство,
/// заголовок, тело, `data`) совпал с первой ревизией, а триггеры — с текущим набором записи
/// (триггеры в ревизию не входят: после замены набора правкой повтор исходного запроса
/// расходится) **[решение исполнителя]**; расхождение → `IdempotencyMismatch`, удалённая
/// запись → `Conflict`.
pub(super) fn same_request(c: &Connection, ex: Entry, e: &NewEntry) -> Result<Entry, StoreError> {
    let first: Option<(String, String, String)> = c
        .prepare_cached(
            "SELECT title, body, data FROM entry_revisions WHERE entry_id = ?1 AND rev = 1",
        )?
        .query_row([ex.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    // первая ревизия снята очисткой истории (M8.2 §2.3): сверить повтор не с чем — как другой
    // запрос, а не сбой **[решение исполнителя M8.2]**
    let Some((title, body, data)) = first else {
        return Err(StoreError::IdempotencyMismatch(
            "Idempotency-Key уже использован, а первая ревизия записи очищена \
             администратором: повтор не сверить — используйте новый ключ"
                .into(),
        ));
    };
    let data: serde_json::Value =
        serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    // `data` идеи хранится нормализованной (`priority`, `origin` — всегда): запрос сравнивается
    // в том же виде и без проверки даты `horizon` — сверка не зависит от часов (M5.7)
    let asked = match e.kind {
        EntryKind::Idea => {
            crate::ideas::idea_request_value(&e.data).unwrap_or_else(|_| e.data.clone())
        }
        _ => e.data.clone(),
    };
    if ex.space_id != e.space_id
        || ex.kind != e.kind
        || title != e.title.trim()
        || body != e.body
        || data != asked
        || !same_triggers(c, ex.id, &e.triggers)?
    {
        return Err(StoreError::IdempotencyMismatch(
            "Idempotency-Key уже использован запросом с другим содержимым".into(),
        ));
    }
    if ex.deleted_at.is_some() {
        return Err(StoreError::Conflict(
            "запись по этому Idempotency-Key удалена: восстановите её или используйте новый ключ"
                .into(),
        ));
    }
    Ok(ex)
}

/// Версия релиза свободна среди живых релизов пространства (кроме `except`) — иначе
/// `Conflict`. Вызывается внутри транзакции писателя (`BEGIN IMMEDIATE`), поэтому проверка и
/// запись атомарны.
pub(crate) fn ensure_release_version_free(
    c: &Connection,
    space: Id,
    data: &serde_json::Value,
    except: Option<Id>,
) -> Result<(), StoreError> {
    let Some(v) = data.get("version").and_then(serde_json::Value::as_str) else {
        return Ok(());
    };
    let other: Option<Id> = c
        .prepare_cached(
            "SELECT id FROM entries
             WHERE space_id = ?1 AND kind = 'release' AND deleted_at IS NULL
               AND json_extract(data, '$.version') = ?2 AND (?3 IS NULL OR id <> ?3)
             LIMIT 1",
        )?
        .query_row(params![space, v, except], |r| r.get(0))
        .optional()?;
    if other.is_some() {
        return Err(StoreError::Conflict(format!(
            "релиз с версией «{v}» уже есть в пространстве"
        )));
    }
    Ok(())
}

/// Статус новой записи: без явного — [`initial_status`] вида. У insight — `active` или
/// `revisit`; у term, task и question — только начальный (замещение, отзыв и переходы
/// статуса — отдельные операции, задачи M4.5 2, 4, 5) **[решение исполнителя]**; у
/// changelog и release статуса нет.
fn new_status(kind: EntryKind, s: Option<EntryStatus>) -> Result<Option<EntryStatus>, StoreError> {
    let initial = initial_status(kind);
    match (kind, s) {
        (_, None) => Ok(initial),
        (_, Some(_)) if initial.is_none() => Err(bad(format!("у {} статуса нет", kind.as_str()))),
        (EntryKind::Insight, Some(s @ (EntryStatus::Active | EntryStatus::Revisit))) => Ok(Some(s)),
        (_, Some(s)) if Some(s) == initial => Ok(Some(s)),
        (_, Some(s)) if allowed_statuses(kind).contains(&s) => Err(bad(format!(
            "новая запись {} не может быть {}: замещение, отзыв и смена статуса — отдельные операции",
            kind.as_str(),
            s.as_str()
        ))),
        (_, Some(s)) => Err(bad(format!(
            "статус {} недопустим для {}",
            s.as_str(),
            kind.as_str()
        ))),
    }
}

/// Кто создаёт запись: клиент (запрос) или сервер — служебные записи операций идей (вопрос
/// `propose`, задача «начать», M5.7). У записи сервера связи `links` — системные
/// (`origin: system`), а `data` вопроса может нести поля сервера (`idea`, `task_space`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Maker {
    Client,
    Server,
}

/// Вставляет новую запись клиента с ревизией 1, чанками и заданием. Возвращает её id.
pub(crate) fn insert_entry(
    c: &Connection,
    e: NewEntry,
    key: Option<String>,
    a: &Attribution,
    supersedes: Option<Id>,
    now: &str,
) -> Result<Id, StoreError> {
    insert_entry_as(c, e, key, a, supersedes, now, Maker::Client)
}

/// [`insert_entry`] от имени `maker` ([`Maker`]).
pub(crate) fn insert_entry_as(
    c: &Connection,
    mut e: NewEntry,
    key: Option<String>,
    a: &Attribution,
    supersedes: Option<Id>,
    now: &str,
    maker: Maker,
) -> Result<Id, StoreError> {
    let space_kind = space_kind_of(c, e.space_id)?;
    check_data(&e.data)?;
    if e.kind == EntryKind::Release {
        ensure_release_version_free(c, e.space_id, &e.data, None)?;
    }
    if e.kind == EntryKind::Term {
        // замещаемый термин при проверке имён не учитывается: он станет `superseded`
        // в той же транзакции
        let (title, td) = check_term(&e.title, &e.data).map_err(bad)?;
        ensure_names_free(c, e.space_id, &title, &td, supersedes)?;
        e.data = td.to_value();
    }
    if e.kind == EntryKind::Task {
        e.data = check_task(&e.data).map_err(bad)?.to_value();
    }
    if e.kind == EntryKind::Question {
        e.data = match maker {
            Maker::Client => check_question(&e.data),
            Maker::Server => check_server_question(&e.data),
        }
        .map_err(bad)?
        .to_value();
    }
    if e.kind == EntryKind::Idea {
        e.data = crate::ideas::idea_from_request(&e.data)
            .map_err(bad)?
            .to_value();
    }
    let status = new_status(e.kind, e.status)?;
    if !has_certainty(e.kind) && e.certainty.is_some() {
        return Err(bad("certainty есть только у insight и term"));
    }
    // без явного статуса insight агента — hypothesis, человека и system — без статуса (§7.5)
    let certainty = e
        .certainty
        .or_else(|| default_certainty(a.author_kind, e.kind));
    check_certainty(
        a.author_kind,
        None,
        &CertaintyChange::Create(certainty),
        Evidence::from_data(&e.data).as_ref(),
        None,
    )?;
    if e.kind != EntryKind::Insight && !e.triggers.is_empty() {
        return Err(bad("триггеры есть только у insight"));
    }
    let triggers = check_triggers(e.triggers)?;
    let links = e.links;
    let refs = e.refs.unwrap_or_default();
    let f = Fields {
        title: check_title(&e.title)?,
        body: e.body,
        data: e.data,
        tags: check_tags(e.tags)?,
        area: check_area(e.area.or_else(|| a.area.clone()))?,
        status,
        certainty,
    };
    let id = Id::new();
    c.prepare_cached(
        "INSERT INTO entries (id, space_id, kind, title, title_norm, body, data, tags, area,
                              status, certainty, supersedes_id, idempotency_key, current_rev,
                              author_kind, user_id, token_id, session_id, machine, index_state,
                              created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1,
                 ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?20)",
    )?
    .execute(params![
        id,
        e.space_id,
        e.kind,
        f.title,
        normalize_title(&f.title),
        f.body,
        f.data.to_string(),
        tags_json(&f.tags),
        f.area,
        f.status,
        f.certainty,
        supersedes,
        key,
        a.author_kind,
        a.user_id,
        a.token_id,
        a.session_id,
        a.machine,
        entry_index_state(space_kind, e.kind).as_str(),
        now,
    ])?;
    insert_revision(c, id, 1, e.kind, &f, None, a, now)?;
    replace_triggers(c, id, &triggers, now)?;
    index_entry_now(c, id, None, now)?;
    let origin = match maker {
        Maker::Client => EdgeOrigin::Explicit,
        Maker::Server => EdgeOrigin::System,
    };
    crate::graph::insert_entry_links(c, id, &links, a, now, origin)?;
    crate::file_refs::sync_new_entry(c, id, e.space_id, e.kind, &refs, &f.data, a, now)?;
    if e.kind == EntryKind::Term {
        terms_written(c, e.space_id)?;
    }
    Ok(id)
}

pub(crate) fn tags_json(tags: &[String]) -> String {
    serde_json::to_string(tags).expect("сериализация списка строк")
}

/// `data` для ревизии и сравнения «правка без изменений»: у task без `claimed_by` — захват
/// это оперативное состояние, а не содержимое записи (решение контроллера, M4.5 задача 5).
pub(crate) fn content_data(kind: EntryKind, data: &serde_json::Value) -> serde_json::Value {
    let mut d = data.clone();
    if kind == EntryKind::Task
        && let Some(o) = d.as_object_mut()
    {
        o.remove("claimed_by");
    }
    d
}

/// Дописывает ревизию (ревизии только дописываются).
#[allow(clippy::too_many_arguments)]
fn insert_revision(
    c: &Connection,
    id: Id,
    rev: i64,
    kind: EntryKind,
    f: &Fields,
    reason: Option<&str>,
    a: &Attribution,
    now: &str,
) -> Result<(), StoreError> {
    c.prepare_cached(
        "INSERT INTO entry_revisions (entry_id, rev, title, body, data, tags, area, status,
                                      certainty, reason, ts, author_kind, user_id, token_id,
                                      session_id, machine)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?
    .execute(params![
        id,
        rev,
        f.title,
        f.body,
        content_data(kind, &f.data).to_string(),
        tags_json(&f.tags),
        f.area,
        f.status,
        f.certainty,
        reason,
        now,
        a.author_kind,
        a.user_id,
        a.token_id,
        a.session_id,
        a.machine,
    ])?;
    Ok(())
}

/// Новая ревизия `cur.rev + 1` с полями `f`: строка записи, ревизия, чанки и задание
/// `upsert` (payload меняется и при смене одного статуса или `certainty`). Выход идеи из
/// `returned` `save` снимает сам — записанная `data` тогда без `returned_at`, чем и отличается
/// от переданной (`ideas::returned_exit_data`, M6.5 §6).
pub(crate) fn save(
    c: &Connection,
    cur: &Entry,
    f: &Fields,
    reason: Option<&str>,
    a: &Attribution,
    now: &str,
) -> Result<(), StoreError> {
    // идея вышла из `returned` любым путём (правка человеком, решение, разбор) — без
    // `returned_at` в этой же ревизии (M6.5 §6); `returned` бывает только у идеи
    let left_returned = crate::ideas::returned_exit_data(cur.status, f.status, &f.data)
        .map(|data| Fields { data, ..f.clone() });
    let f = left_returned.as_ref().unwrap_or(f);
    let rev = cur.rev + 1;
    c.prepare_cached(
        "UPDATE entries SET title = ?2, title_norm = ?3, body = ?4, data = ?5, tags = ?6,
                            area = ?7, status = ?8, certainty = ?9, current_rev = ?10,
                            updated_at = ?11,
                            index_state = CASE WHEN index_state = 'excluded' THEN 'excluded'
                                               ELSE 'pending' END
         WHERE id = ?1",
    )?
    .execute(params![
        cur.id,
        f.title,
        normalize_title(&f.title),
        f.body,
        f.data.to_string(),
        tags_json(&f.tags),
        f.area,
        f.status,
        f.certainty,
        rev,
        now,
    ])?;
    insert_revision(c, cur.id, rev, cur.kind, f, reason, a, now)?;
    // выжимки кэша с этим источником (§9.4): замещение и отзыв — по статусу, правка —
    // `changed` (тело или секция с прежним текстом остаются действующими)
    let stale = match (cur.status, f.status) {
        (old, Some(EntryStatus::Superseded)) if old != f.status => StaleKind::Superseded,
        (old, Some(EntryStatus::Retracted)) if old != f.status => StaleKind::Retracted,
        _ => StaleKind::Changed,
    };
    crate::cache::invalidate_revised(c, entry_ref(cur.id), rev, &f.body, stale)?;
    index_entry_now(c, cur.id, Some(cur.index_state), now)?;
    if cur.kind == EntryKind::Term {
        terms_written(c, cur.space_id)?;
    }
    Ok(())
}

fn entry_ref(id: Id) -> TargetRef {
    TargetRef {
        kind: TargetKind::Entry,
        id,
    }
}

/// Содержимое insight `superseded`/`retracted` не переписывается (история только дописывается:
/// для исправления создаётся новая запись) → `Conflict`.
pub(crate) fn ensure_editable(e: &Entry) -> Result<(), StoreError> {
    match e.status {
        Some(s @ (EntryStatus::Superseded | EntryStatus::Retracted)) => {
            Err(StoreError::Conflict(format!(
                "запись {}: содержимое не меняется — для исправления создайте новую запись",
                s.as_str()
            )))
        }
        _ => Ok(()),
    }
}

/// Отчёт не меняется после записи (спецификация M5.5 §4) → `ReportImmutable`; корзина отчёта
/// (удаление и восстановление) — не изменение содержимого и сюда не относится.
pub(crate) fn ensure_not_report(e: &Entry) -> Result<(), StoreError> {
    match e.kind {
        EntryKind::Report => Err(StoreError::ReportImmutable),
        EntryKind::Changelog
        | EntryKind::Release
        | EntryKind::Insight
        | EntryKind::Term
        | EntryKind::Task
        | EntryKind::Question
        | EntryKind::Idea => Ok(()),
    }
}

/// Любое изменение записи (правка, замещение, отзыв, удаление, восстановление, триггеры) —
/// по матрице `certainty` (§7.5; с M4 разрешено всем, в том числе у `axiom`).
fn ensure_may_modify(e: &Entry, author: AuthorKind) -> Result<(), StoreError> {
    Ok(check_certainty(
        author,
        e.certainty,
        &CertaintyChange::ModifyOther,
        None,
        None,
    )?)
}

/// Ожидаемая ревизия `if_rev` (`If-Match`, §11.3) против текущей: расхождение →
/// [`StoreError::StaleRevision`]. Проверяется раньше прав и прочих правил операции.
fn check_rev(e: &Entry, if_rev: Option<i64>) -> Result<(), StoreError> {
    match if_rev {
        Some(expected) if expected != e.rev => Err(StoreError::StaleRevision {
            expected,
            current: e.rev,
        }),
        _ => Ok(()),
    }
}

/// Служебная правка без проверок вида: статус и `data` одной новой ревизией (ответ на вопрос).
pub(crate) fn revise(
    c: &Connection,
    cur: &Entry,
    status: Option<EntryStatus>,
    data: serde_json::Value,
    a: &Attribution,
    now: &str,
) -> Result<(), StoreError> {
    revise_with(c, cur, status, data, None, a, now)
}

/// [`revise`] с причиной в ревизии (переходы идей, M5.7).
pub(crate) fn revise_with(
    c: &Connection,
    cur: &Entry,
    status: Option<EntryStatus>,
    data: serde_json::Value,
    reason: Option<&str>,
    a: &Attribution,
    now: &str,
) -> Result<(), StoreError> {
    let mut f = Fields::of(cur);
    f.status = status;
    f.data = data;
    save(c, cur, &f, reason, a, now)
}

/// Живая запись по id: нет или удалена → `NotFound`.
fn live_entry(c: &Connection, id: Id) -> Result<Entry, StoreError> {
    let e = load_entry(c, id)?;
    if e.deleted_at.is_some() {
        return Err(StoreError::NotFound);
    }
    Ok(e)
}

/// Создаёт запись журнала (ревизия 1, чанки, FTS, задание `upsert` — одной транзакцией).
/// Повтор с тем же `idempotency_key` возвращает уже созданную запись и `false`; ключ,
/// расходящийся по отпечатку (вид, пространство, заголовок, тело, `data`) →
/// `IdempotencyMismatch`, удалённая запись → `Conflict`. Ключ действует в границах автора
/// (пользователь или токен). Нет пространства →
/// `NotFound`; пустой заголовок, `data` не объект, статус или `certainty` не у insight →
/// `BadInput`. Область по умолчанию — `a.area` (`X-Zam-Area`). Отчёт (`report`) создаётся
/// только [`super::create_report`] (с файлами) — здесь `BadInput`.
pub async fn create_entry(
    db: &Db,
    e: NewEntry,
    a: &Attribution,
) -> Result<(Entry, bool), StoreError> {
    if e.kind == EntryKind::Report {
        return Err(bad("отчёт создаётся через create_report (с файлами)"));
    }
    let a = a.clone();
    db.write(move |tx| {
        let key = check_key(e.idempotency_key.clone())?.map(|k| scoped_key(&a, &k));
        if let Some(k) = &key
            && let Some(ex) = by_key(tx, k)?
        {
            return same_request(tx, ex, &e).map(|ex| (ex, false));
        }
        let now = fmt_ts(crate::time::now());
        let id = insert_entry(tx, e, key, &a, None, &now)?;
        Ok((load_entry(tx, id)?, true))
    })
    .await
}

/// Правит запись: новая ревизия с причиной `p.reason`, пересборка чанков и `upsert`.
/// `if_rev` не совпал с текущей ревизией → `StaleRevision`; запись удалена или нет → `NotFound`.
/// `body` вместе с `append_body`, статус или `certainty` не у insight, статус кроме
/// `active`/`revisit`, пустая причина → `BadInput`; смена статуса у `superseded` или
/// `retracted` → `Conflict`. Правка без изменений возвращает запись как есть, без ревизии.
/// `triggers` заменяет набор триггеров insight в той же транзакции (неверный → `BadInput`);
/// триггеры в ревизию не входят. Правка содержимого (заголовок, тело, `data`, теги, область,
/// триггеры) insight `superseded`/`retracted` → `Conflict`. Отчёт → `ReportImmutable`.
/// Содержимое идеи меняется только в `new`, `deferred` и `returned` (иначе `Conflict`); правка
/// человеком (`p.human_edit`) заголовка или тела (в том числе `append_body`) идеи `returned`
/// возвращает её на разбор: статус `new` и без `data.returned_at` в той же ревизии (M6.5 §6).
pub async fn update_entry(
    db: &Db,
    id: Id,
    if_rev: Option<i64>,
    p: EntryPatch,
    a: &Attribution,
) -> Result<Entry, StoreError> {
    let a = a.clone();
    db.write(move |tx| {
        let now_ts = crate::time::now();
        let cur = live_entry(tx, id)?;
        ensure_not_report(&cur)?;
        // конфликт ревизии — раньше прав (§7.5, §11.3)
        check_rev(&cur, if_rev)?;
        ensure_may_modify(&cur, a.author_kind)?;
        let reason = check_reason(p.reason)?;
        let autoclaim = p.autoclaim;
        let content = p.title.is_some()
            || p.body.is_some()
            || p.append_body.is_some()
            || p.data.is_some()
            || p.tags.is_some()
            || p.area.is_some()
            || p.triggers.is_some();
        let term_edit = cur.kind == EntryKind::Term && (p.title.is_some() || p.data.is_some());
        if content {
            ensure_editable(&cur)?;
        }
        if content && cur.kind == EntryKind::Question && cur.status != Some(EntryStatus::Open) {
            return Err(StoreError::Conflict(
                "вопрос уже не открыт: содержимое не меняется — задайте новый вопрос".into(),
            ));
        }
        // вопрос-предложение идеи: варианты и текст фиксирует сервер (M5.7 §5.1); устаревание
        // (статус с причиной) — разрешено
        if content
            && cur.kind == EntryKind::Question
            && QuestionData::from_stored(&cur.data).idea.is_some()
        {
            return Err(StoreError::Conflict(
                "вопрос-предложение идеи не правится: варианты и текст ведёт сервер".into(),
            ));
        }
        if content
            && cur.kind == EntryKind::Idea
            && !matches!(
                cur.status,
                Some(EntryStatus::New | EntryStatus::Deferred | EntryStatus::Returned)
            )
        {
            return Err(StoreError::Conflict(format!(
                "идея {}: содержимое меняется только в new, deferred и returned",
                cur.status.map_or("?", EntryStatus::as_str)
            )));
        }
        if p.body.is_some() && p.append_body.is_some() {
            return Err(bad("body и append_body вместе"));
        }
        let mut f = Fields::of(&cur);
        // task: `data` — слияние полей клиента поверх прежней, поля сервера сохраняются
        let task = (cur.kind == EntryKind::Task).then(|| TaskData::from_stored(&cur.data));
        let mut task_patch: Option<serde_json::Value> = None;
        let mut task_status: Option<EntryStatus> = None;
        // question: `data` — слияние полей спросившего поверх прежней, `answer` сохраняется
        let question =
            (cur.kind == EntryKind::Question).then(|| QuestionData::from_stored(&cur.data));
        let mut question_patch: Option<serde_json::Value> = None;
        // idea: `data` — слияние полей клиента, `origin` и поля сервера сохраняются (M5.7)
        let idea = (cur.kind == EntryKind::Idea).then(|| IdeaData::from_stored(&cur.data));
        let mut idea_patch: Option<serde_json::Value> = None;
        if let Some(t) = p.title {
            f.title = check_title(&t)?;
        }
        if let Some(b) = p.body {
            f.body = b;
        }
        if let Some(more) = p.append_body {
            f.body = appended(&f.body, &more);
        }
        let data_given = p.data.is_some();
        if let Some(d) = p.data {
            check_data(&d)?;
            if cur.kind == EntryKind::Release {
                ensure_release_version_free(tx, cur.space_id, &d, Some(cur.id))?;
            }
            if task.is_some() {
                task_patch = Some(d);
            } else if question.is_some() {
                question_patch = Some(d);
            } else if idea.is_some() {
                idea_patch = Some(d);
            } else {
                f.data = d;
            }
        }
        if term_edit {
            let (title, td) = check_term(&f.title, &f.data).map_err(bad)?;
            if cur.status == Some(EntryStatus::Active) {
                ensure_names_free(tx, cur.space_id, &title, &td, Some(cur.id))?;
            }
            f.title = title;
            f.data = td.to_value();
        }
        if let Some(t) = p.tags {
            f.tags = check_tags(t)?;
        }
        if let Some(ar) = p.area {
            f.area = check_area(ar)?;
        }
        if let Some(s) = p.status {
            if cur.kind == EntryKind::Task {
                let from = cur.status.unwrap_or(EntryStatus::Open);
                check_task_transition(from, s, reason.as_deref()).map_err(|code| {
                    bad(format!(
                        "{code}: {} → {} не разрешён (переоткрытие — в open и с причиной)",
                        from.as_str(),
                        s.as_str()
                    ))
                })?;
                task_status = Some(s);
            } else if cur.kind == EntryKind::Question {
                let from = cur.status.unwrap_or(EntryStatus::Open);
                check_question_transition(from, s, reason.as_deref()).map_err(|code| {
                    bad(format!(
                        "{code}: {} → {} не разрешён (устаревание — с причиной, ответ — answer)",
                        from.as_str(),
                        s.as_str()
                    ))
                })?;
            } else if cur.kind == EntryKind::Idea {
                return Err(bad(
                    "статус идеи меняется операциями propose, decide, adopt",
                ));
            } else if cur.kind != EntryKind::Insight {
                return Err(bad(format!(
                    "статус {} правкой не меняется",
                    cur.kind.as_str()
                )));
            } else if !matches!(s, EntryStatus::Active | EntryStatus::Revisit) {
                return Err(bad(
                    "superseded и retracted ставятся замещением и отзывом, а не правкой",
                ));
            }
            if let Some(old @ (EntryStatus::Superseded | EntryStatus::Retracted)) = cur.status
                && old != s
            {
                return Err(StoreError::Conflict(format!(
                    "запись {}: статус больше не меняется",
                    old.as_str()
                )));
            }
            f.status = Some(s);
        }
        if let Some(mut t) = task {
            // следы смены статуса, затем явные поля клиента (они сильнее)
            if let Some(s) = task_status {
                t.on_transition(cur.status, s, now_ts);
            }
            if let Some(d) = &task_patch {
                t.apply_patch(d).map_err(bad)?;
            }
            // захват без отдельного шага (M8.7 §3.2): статус `in_progress`/`blocked` явной сессией
            if let (Some(s), Some(ac)) = (task_status, &autoclaim) {
                t.autoclaim(s, ac, now_ts);
            }
            f.data = t.to_value();
        }
        if let (Some(mut qd), Some(d)) = (question, &question_patch) {
            qd.apply_patch(d).map_err(bad)?;
            f.data = qd.to_value();
        }
        if let (Some(mut idd), Some(d)) = (idea, &idea_patch) {
            idd.apply_patch(d).map_err(bad)?;
            f.data = idd.to_value();
        }
        // возвращённую идею дописал человек (заголовок, тело или `append_body`) — снова на
        // разбор: `returned → new`, история разборов остаётся, `returned_at` снимает запись
        // ревизии ([`save`]); правку определяет, кто правит (M6.5 §6): правка агента, правка
        // только `data` и правка без изменений статус не меняют
        if p.human_edit
            && cur.kind == EntryKind::Idea
            && cur.status == Some(EntryStatus::Returned)
            && (f.title != cur.title || f.body != cur.body)
        {
            f.status = Some(EntryStatus::New);
        }
        if let Some(c) = p.certainty {
            if !has_certainty(cur.kind) {
                return Err(bad("certainty есть только у insight и term"));
            }
            f.certainty = c;
        }
        if f.certainty != cur.certainty {
            // доказательство — в итоговой `data` (переданной в этой же правке или прежней)
            check_certainty(
                a.author_kind,
                cur.certainty,
                &CertaintyChange::Transition {
                    from: cur.certainty,
                    to: f.certainty,
                },
                Evidence::from_data(&f.data).as_ref(),
                reason.as_deref(),
            )?;
        }
        let now = fmt_ts(now_ts);
        if let Some(ts) = p.triggers {
            if cur.kind != EntryKind::Insight {
                return Err(bad("триггеры есть только у insight"));
            }
            replace_triggers(tx, id, &check_triggers(ts)?, &now)?;
        }
        // ссылки на файлы — без ревизии, как триггеры (M4.5 §6.1)
        crate::file_refs::sync_patched_entry(
            tx,
            id,
            cur.space_id,
            cur.kind,
            p.refs.as_deref(),
            &f.data,
            data_given,
            &a,
            &now,
        )?;
        let mut now_f = f.clone();
        let mut was_f = Fields::of(&cur);
        now_f.data = content_data(cur.kind, &now_f.data);
        was_f.data = content_data(cur.kind, &was_f.data);
        if now_f == was_f {
            // изменился только захват (M8.7 §3.2) — без ревизии, как `claim_task`
            if autoclaim.is_some() && f.data != cur.data {
                tx.execute(
                    "UPDATE entries SET data = ?2 WHERE id = ?1",
                    params![id, f.data.to_string()],
                )?;
                return load_entry(tx, id);
            }
            return Ok(cur);
        }
        // theorem агента — с полным доказательством и после правки
        check_final_state(
            a.author_kind,
            f.certainty,
            Evidence::from_data(&f.data).as_ref(),
        )?;
        save(tx, &cur, &f, reason.as_deref(), &a, &now)?;
        // связанные идеи — в той же транзакции (M5.7 §5.3, §5.5)
        if let (Some(from), Some(to)) = (cur.status, f.status)
            && from != to
        {
            match cur.kind {
                EntryKind::Task => crate::ideas::on_task_status_tx(tx, &cur, from, to, &a, &now)?,
                EntryKind::Question if to == EntryStatus::Obsolete => {
                    crate::ideas::on_proposal_closed_tx(tx, &cur, &a, &now)?;
                }
                _ => {}
            }
        }
        load_entry(tx, id)
    })
    .await
}

/// Мягко удаляет запись: чанки убираются (и из FTS), индексируемой — `delete`. Ревизии
/// остаются. Нет записи или уже удалена → `NotFound`; `if_rev` не совпал с текущей ревизией →
/// `StaleRevision`. В строке записи автор удаления не хранится, как и у узлов. Идея и её
/// вопрос-предложение — по §5.6 спецификации M5.7 в той же транзакции.
pub async fn delete_entry(
    db: &Db,
    id: Id,
    if_rev: Option<i64>,
    a: &Attribution,
) -> Result<(), StoreError> {
    let a = a.clone();
    db.write(move |tx| {
        let cur = live_entry(tx, id)?;
        check_rev(&cur, if_rev)?;
        ensure_may_modify(&cur, a.author_kind)?;
        let now = fmt_ts(crate::time::now());
        tx.execute(
            "UPDATE entries SET deleted_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        crate::cache::invalidate_target(tx, entry_ref(id), StaleKind::Deleted)?;
        unindex_entry(tx, id, cur.rev, cur.index_state, &now)?;
        if cur.kind == EntryKind::Term {
            terms_written(tx, cur.space_id)?;
        }
        crate::ideas::on_entry_deleted_tx(tx, &cur, &a, &now)?;
        Ok(())
    })
    .await
}

/// Восстанавливает удалённую запись: чанки из текущих полей, `upsert`. Нет → `NotFound`;
/// `if_rev` (необязателен) не совпал с текущей ревизией → `StaleRevision`; не удалена →
/// `BadInput`. Идея и вопрос-предложение без пары после восстановления приводятся в согласие
/// (M5.7 §5.6, `ideas::on_entry_restored_tx`).
pub async fn restore_entry(
    db: &Db,
    id: Id,
    if_rev: Option<i64>,
    a: &Attribution,
) -> Result<Entry, StoreError> {
    let a = a.clone();
    db.write(move |tx| {
        let cur = load_entry(tx, id)?;
        check_rev(&cur, if_rev)?;
        ensure_may_modify(&cur, a.author_kind)?;
        if cur.deleted_at.is_none() {
            return Err(bad("запись не удалена"));
        }
        if cur.kind == EntryKind::Release {
            ensure_release_version_free(tx, cur.space_id, &cur.data, Some(cur.id))?;
        }
        if cur.kind == EntryKind::Term && cur.status == Some(EntryStatus::Active) {
            // имя могли занять, пока термин лежал в корзине
            let (title, td) = check_term(&cur.title, &cur.data).map_err(bad)?;
            ensure_names_free(tx, cur.space_id, &title, &td, Some(cur.id))?;
        }
        let now = fmt_ts(crate::time::now());
        tx.execute(
            "UPDATE entries SET deleted_at = NULL,
                                index_state = CASE WHEN index_state = 'excluded' THEN 'excluded'
                                                   ELSE 'pending' END
             WHERE id = ?1",
            [id],
        )?;
        index_entry_now(tx, id, Some(cur.index_state), &now)?;
        if cur.kind == EntryKind::Term {
            terms_written(tx, cur.space_id)?;
        }
        crate::ideas::on_entry_restored_tx(tx, &load_entry(tx, id)?, &a, &now)?;
        load_entry(tx, id)
    })
    .await
}

/// Замещает insight или term `old` новой записью того же вида одной транзакцией: новая получает
/// `supersedes_id = old` и системное ребро графа `supersedes` (новая → старая), старая —
/// `superseded`, `superseded_by_id` и новую ревизию; обе переиндексируются. Возвращает `(новая, старая)`. Повтор с тем же `idempotency_key`
/// возвращает ту же пару. Не insight, другое пространство → `BadInput`; старая уже
/// `superseded`/`retracted` → `Conflict`; нет или удалена → `NotFound`; `if_rev` (ревизия
/// старой, необязательна) не совпал с текущей → `StaleRevision` (повтор по ключу ревизию не
/// сверяет: после первого ответа она уже выросла). Старая — отчёт → `ReportImmutable`.
pub async fn supersede_entry(
    db: &Db,
    old: Id,
    if_rev: Option<i64>,
    mut new: NewEntry,
    a: &Attribution,
) -> Result<(Entry, Entry), StoreError> {
    let a = a.clone();
    db.write(move |tx| {
        let o = live_entry(tx, old)?;
        ensure_not_report(&o)?;
        if !matches!(o.kind, EntryKind::Insight | EntryKind::Term) || new.kind != o.kind {
            return Err(bad(
                "замещаются только insight и term, записью того же вида",
            ));
        }
        if new.space_id != o.space_id {
            return Err(bad("новая запись — в пространстве замещаемой"));
        }
        let key = check_key(new.idempotency_key.clone())?.map(|k| scoped_key(&a, &k));
        if let Some(k) = &key
            && let Some(ex) = by_key(tx, k)?
        {
            if ex.supersedes_id != Some(old) {
                return Err(StoreError::IdempotencyMismatch(
                    "Idempotency-Key уже использован другим запросом".into(),
                ));
            }
            let ex = same_request(tx, ex, &new)?;
            return Ok((ex, load_entry(tx, old)?));
        }
        check_rev(&o, if_rev)?;
        // замещение — изменение старой записи (матрица certainty)
        ensure_may_modify(&o, a.author_kind)?;
        if let Some(s @ (EntryStatus::Superseded | EntryStatus::Retracted)) = o.status {
            return Err(StoreError::Conflict(format!(
                "запись {}: замещение невозможно",
                s.as_str()
            )));
        }
        let now = fmt_ts(crate::time::now());
        // без `refs` новая запись наследует ссылки на файлы замещаемой (M4.5 §6.1) — вместе с
        // решением и состоянием ссылок
        let inherit = new.refs.is_none();
        if inherit {
            new.refs = Some(crate::file_refs::owner_refs(tx, entry_ref(old))?);
        }
        let nid = insert_entry(tx, new, key, &a, Some(old), &now)?;
        if inherit {
            crate::file_refs::inherit_ref_state(tx, old, nid)?;
        }
        // системная связь графа: новая → старая (§8.5)
        crate::graph::insert_supersedes(tx, nid, old, o.space_id, Some(&a), &now)?;
        tx.execute(
            "UPDATE entries SET superseded_by_id = ?2 WHERE id = ?1",
            params![old, nid],
        )?;
        let mut f = Fields::of(&o);
        f.status = Some(EntryStatus::Superseded);
        save(tx, &o, &f, None, &a, &now)?;
        Ok((load_entry(tx, nid)?, load_entry(tx, old)?))
    })
    .await
}

/// Отзывает insight или term с обязательной причиной: статус `retracted`, `retract_reason`, ревизия
/// с причиной, переиндексация. Пустая причина или не insight → `BadInput`; уже отозвана →
/// `Conflict`; нет или удалена → `NotFound`; `if_rev` (необязателен) не совпал с текущей
/// ревизией → `StaleRevision`; отчёт → `ReportImmutable`.
pub async fn retract_entry(
    db: &Db,
    id: Id,
    if_rev: Option<i64>,
    reason: &str,
    a: &Attribution,
) -> Result<Entry, StoreError> {
    let reason = check_reason(Some(reason.to_string()))?.expect("причина задана");
    let a = a.clone();
    db.write(move |tx| {
        let cur = live_entry(tx, id)?;
        ensure_not_report(&cur)?;
        check_rev(&cur, if_rev)?;
        ensure_may_modify(&cur, a.author_kind)?;
        if !matches!(cur.kind, EntryKind::Insight | EntryKind::Term) {
            return Err(bad("отзываются только insight и term"));
        }
        if cur.status == Some(EntryStatus::Retracted) {
            return Err(StoreError::Conflict("запись уже отозвана".into()));
        }
        let now = fmt_ts(crate::time::now());
        tx.execute(
            "UPDATE entries SET retract_reason = ?2 WHERE id = ?1",
            params![id, reason],
        )?;
        let mut f = Fields::of(&cur);
        f.status = Some(EntryStatus::Retracted);
        save(tx, &cur, &f, Some(&reason), &a, &now)?;
        load_entry(tx, id)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_with_blank_line() {
        assert_eq!(appended("a", "b"), "a\n\nb");
        assert_eq!(appended("a\n\n\n", "b"), "a\n\nb");
        assert_eq!(appended("  ", "b"), "b");
    }

    #[test]
    fn tags_and_area_normalized() {
        assert_eq!(
            check_tags(vec![" a ".into(), "".into(), "a".into(), "b".into()]).unwrap(),
            vec!["a", "b"]
        );
        assert!(check_tags(vec!["x".repeat(101)]).is_err());
        assert_eq!(check_area(Some("  ".into())).unwrap(), None);
        assert_eq!(
            check_area(Some(" web ".into())).unwrap().as_deref(),
            Some("web")
        );
        assert!(check_area(Some("a\tb".into())).is_err());
        assert!(check_reason(Some(" ".into())).is_err());
        assert!(check_key(Some("".into())).is_err());
    }
}
