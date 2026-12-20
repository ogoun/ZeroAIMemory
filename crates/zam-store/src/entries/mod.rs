//! Записи журналов решения (§7.2–7.5 ТЗ): Changelog, Releases и Insights, с M4.5 — термины
//! словаря, задачи и вопросы (спецификация M4.5 §1.3), с M5.5 — отчёты (`report`), с M5.7 —
//! идеи (`idea`, [`crate::ideas`]) в таблице `entries`, их ревизии (`entry_revisions`, только
//! дописываются) и синхронная индексация.
//!
//! Структура модуля:
//! - `mod.rs` — типы и отображение строк `entries`;
//! - [`write`] — создание (с `Idempotency-Key`), правка с ревизией, мягкое удаление и
//!   восстановление, замещение (`supersede`) и отзыв (`retract`) — каждая операция одной
//!   транзакцией писателя;
//! - `read` — запись по id, лента с курсором и фильтрами, ревизии;
//! - `chunks` — чанки записи (документ `# <title>\n\n<body>` → `chunk_note`), FTS и задания
//!   индексации (`target_kind = 'entry'`) в той же транзакции; данные для воркера и reindex;
//! - `reports` — отчёты (M5.5): создание с файлами (`entry_attachments`), файлы и миниатюры.
//!
//! Отчёт неизменяем: любая правка, замещение, отзыв, триггеры, задачи и вопросы над ним —
//! [`StoreError::ReportImmutable`] (и триггеры SQLite миграции 0022); корзина разрешена. Отчёт
//! индексируется только в FTS (`index_state = excluded`), рёбер и `file_refs` не создаёт.
//!
//! Хранилище проверяет только целостность: статуса нет только у changelog, release и report, у
//! остальных видов он из множества [`allowed_statuses`]; новая запись получает
//! [`initial_status`]. Переходы insight `active ↔ revisit` — правкой, `→ superseded` —
//! замещением, `→ retracted` — отзывом с непустой причиной; из `superseded` и `retracted`
//! обратно не возвращаются. Права на `certainty` (кто и когда может ставить
//! `axiom`/`theorem`) — [`crate::certainty`]: каждая операция записи проверяет их в своей
//! транзакции.

mod chunks;
mod read;
mod reports;
mod triggers;
mod write;

use jiff::Timestamp;
use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use zam_core::Id;

use crate::StoreError;
use crate::jobs::IndexState;
use crate::nodes::AuthorKind;
use crate::time::{conv_err, ts_at, ts_opt};

pub use chunks::{
    ReindexEntry, enqueue_entry_upserts, entry_chunks_for_index, finish_entries_reindexed,
    reindex_entries_page,
};
pub(crate) use chunks::{
    entry_index_state, index_entry_now, rechunk_entries, remask_entry, rescan_entry_secrets,
    set_entry_state,
};
pub use read::{
    CHANGELOG_BETWEEN_MAX, DEDUP_CANDIDATES_MAX, DedupCandidate, changelog_between,
    count_by_status, entry_revisions, entry_revisions_at, find_release_by_version, get_entry,
    list_entries, live_entries_by_ids, title_duplicates,
};
pub(crate) use reports::{ATT_COLS, att_row};
pub use reports::{
    EntryAttachment, NewReportFile, create_report, entry_attachment, entry_attachments,
    first_images, report_blob_meta_by_sha,
};
pub use triggers::{
    BROAD_PROGRAMS, KEYWORD_MAX_CHARS, NewTrigger, PATTERN_MAX_CHARS, TOOLS_MAX, TRIGGERS_MAX,
    Trigger, TriggerKind, TriggerRow, active_triggers, broad_command_program, entry_triggers,
    set_triggers, validate_trigger,
};
pub(crate) use triggers::{check_triggers, replace_triggers, same_triggers, tools_col};
pub(crate) use write::{
    Fields, Maker, check_key, content_data, ensure_not_report, ensure_release_version_free,
    insert_entry, insert_entry_as, revise, revise_with, save, scoped_key, tags_json,
};
pub use write::{
    create_entry, delete_entry, entry_by_idempotency_key, restore_entry, retract_entry,
    supersede_entry, update_entry,
};

/// Строковое перечисление с отображением в SQL (`TEXT`) и serde (нижний регистр).
macro_rules! text_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($var),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$var => $s),+
                }
            }

            /// Значение по строке; неизвестная — `None`.
            pub fn parse(s: &str) -> Option<$name> {
                match s {
                    $($s => Some($name::$var),)+
                    _ => None,
                }
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(self.as_str().into())
            }
        }

        impl FromSql for $name {
            fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
                let s = v.as_str()?;
                $name::parse(s).ok_or_else(|| {
                    rusqlite::types::FromSqlError::Other(
                        format!(concat!("неизвестное значение ", stringify!($name), ": {}"), s)
                            .into(),
                    )
                })
            }
        }
    };
}

text_enum!(
    /// Вид записи журнала (спецификация M4.5 §1.3): журналы решения, словарь (`term`),
    /// журнал задач (`task`), вопросы к человеку (`question`), отчёты для человека (`report`,
    /// M5.5) и идеи (`idea`, M5.7).
    EntryKind {
        Changelog => "changelog",
        Release => "release",
        Insight => "insight",
        Term => "term",
        Task => "task",
        Question => "question",
        Report => "report",
        Idea => "idea",
    }
);

impl EntryKind {
    /// Все виды записей в порядке объявления.
    pub const ALL: [EntryKind; 8] = [
        EntryKind::Changelog,
        EntryKind::Release,
        EntryKind::Insight,
        EntryKind::Term,
        EntryKind::Task,
        EntryKind::Question,
        EntryKind::Report,
        EntryKind::Idea,
    ];

    /// Буква ссылки записи в выдаче (`i:<id>`, §9.3 ТЗ; спецификация M4.5 §1.3): `i` —
    /// insight, `c` — changelog, `r` — release, `t` — term, `k` — task, `q` — question, `p` —
    /// report (M5.5), `w` — idea (M5.7, «wish»: `d:` занята документом вложения). Общая ссылка
    /// записи любого вида — `e:<id>`.
    pub fn ref_letter(self) -> &'static str {
        match self {
            EntryKind::Insight => "i",
            EntryKind::Changelog => "c",
            EntryKind::Release => "r",
            EntryKind::Term => "t",
            EntryKind::Task => "k",
            EntryKind::Question => "q",
            EntryKind::Report => "p",
            EntryKind::Idea => "w",
        }
    }

    /// Выдаётся ли вид агенту (токену): отчёты пишутся для человека и агенту не выдаются нигде
    /// (спецификация M5.5 §7), остальные виды — по общим правилам доступа.
    pub fn agent_visible(self) -> bool {
        match self {
            EntryKind::Changelog
            | EntryKind::Release
            | EntryKind::Insight
            | EntryKind::Term
            | EntryKind::Task
            | EntryKind::Question
            | EntryKind::Idea => true,
            EntryKind::Report => false,
        }
    }

    /// Вид по букве ссылки ([`EntryKind::ref_letter`]); `e` и прочие — `None`.
    pub fn from_ref_letter(s: &str) -> Option<EntryKind> {
        EntryKind::ALL.into_iter().find(|k| k.ref_letter() == s)
    }
}

/// Буквы ссылок записи: по виду ([`EntryKind::ref_letter`]) и общая `e`.
pub const ENTRY_REF_LETTERS: [&str; 9] = ["i", "c", "r", "t", "k", "q", "p", "w", "e"];

/// Буква — ссылка записи журнала (`i|c|r|t|k|q|p|w|e`).
pub fn is_entry_ref_letter(s: &str) -> bool {
    ENTRY_REF_LETTERS.contains(&s)
}

text_enum!(
    /// Статус записи по виду (§7.5 ТЗ, спецификация M4.5 §1.3): у insight и term — жизненный
    /// цикл знания, у task — ход работы, у question — ответ, у idea — решение по ней (M5.7;
    /// `returned` — «На доработку» после разбора агентом, M6.5 §4). Допустимые множества —
    /// [`allowed_statuses`]; `open` общий у task и question, `done` — у task и idea.
    EntryStatus {
        Active => "active",
        Revisit => "revisit",
        Superseded => "superseded",
        Retracted => "retracted",
        Open => "open",
        InProgress => "in_progress",
        Blocked => "blocked",
        Done => "done",
        Dropped => "dropped",
        Answered => "answered",
        Obsolete => "obsolete",
        New => "new",
        Proposed => "proposed",
        Accepted => "accepted",
        Deferred => "deferred",
        Declined => "declined",
        Returned => "returned",
    }
);

/// Допустимые статусы вида (спецификация M4.5 §1.3, M5.7 §5, M6.5 §4; та же таблица — CHECK
/// миграций 0015, 0022, 0024 и 0026). У changelog, release и report статуса нет — пусто.
pub fn allowed_statuses(kind: EntryKind) -> &'static [EntryStatus] {
    use EntryStatus::*;
    match kind {
        EntryKind::Changelog | EntryKind::Release | EntryKind::Report => &[],
        EntryKind::Insight => &[Active, Revisit, Superseded, Retracted],
        EntryKind::Term => &[Active, Superseded, Retracted],
        EntryKind::Task => &[Open, InProgress, Blocked, Done, Dropped],
        EntryKind::Question => &[Open, Answered, Obsolete],
        EntryKind::Idea => &[New, Proposed, Accepted, Deferred, Declined, Done, Returned],
    }
}

/// Начальный статус новой записи вида: insight и term — `active`, task и question — `open`,
/// idea — `new`, у changelog, release и report статуса нет.
pub fn initial_status(kind: EntryKind) -> Option<EntryStatus> {
    match kind {
        EntryKind::Changelog | EntryKind::Release | EntryKind::Report => None,
        EntryKind::Insight | EntryKind::Term => Some(EntryStatus::Active),
        EntryKind::Task | EntryKind::Question => Some(EntryStatus::Open),
        EntryKind::Idea => Some(EntryStatus::New),
    }
}

/// Есть ли у вида эпистемический статус `certainty` (спецификация M4.5 §1.3: insight и term;
/// у решения из ответа на вопрос — это insight).
pub fn has_certainty(kind: EntryKind) -> bool {
    match kind {
        EntryKind::Insight | EntryKind::Term => true,
        EntryKind::Changelog
        | EntryKind::Release
        | EntryKind::Task
        | EntryKind::Question
        | EntryKind::Report
        | EntryKind::Idea => false,
    }
}

text_enum!(
    /// Эпистемический статус (§7.5): насколько записи можно доверять. Правила —
    /// [`crate::certainty`].
    Certainty {
        Axiom => "axiom",
        Theorem => "theorem",
        Hypothesis => "hypothesis",
    }
);

/// Предел длины заголовка, символов. [решение исполнителя]
pub const TITLE_MAX_CHARS: usize = 500;
/// Предел длины области (как у заголовка `X-Zam-Area`), символов.
pub const AREA_MAX_CHARS: usize = 128;
/// Предел числа тегов и длины тега, символов. [решение исполнителя]
pub const TAGS_MAX: usize = 50;
pub const TAG_MAX_CHARS: usize = 100;
/// Предел длины `Idempotency-Key` и причины, символов. [решение исполнителя]
pub const KEY_MAX_CHARS: usize = 200;
pub const REASON_MAX_CHARS: usize = 2000;
/// Предел страницы ленты.
pub const LIST_LIMIT_MAX: usize = 200;

/// Автор записи или ревизии.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthorView {
    pub kind: AuthorKind,
    pub user_id: Option<Id>,
    pub token_id: Option<Id>,
    pub session_id: Option<String>,
    pub machine: Option<String>,
}

/// Новая запись журнала.
#[derive(Debug, Clone)]
pub struct NewEntry {
    pub space_id: Id,
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
    /// JSON-объект по виду записи (`kind` changelog/insight, `version` релиза, `evidence`, …).
    pub data: serde_json::Value,
    /// `None` — область из атрибуции (`X-Zam-Area`).
    pub area: Option<String>,
    pub tags: Vec<String>,
    /// Только у insight; `None` у insight — `active`. При создании — `active` или `revisit`.
    pub status: Option<EntryStatus>,
    pub certainty: Option<Certainty>,
    pub idempotency_key: Option<String>,
    /// Триггеры вспоминания (только у insight); пишутся в той же транзакции.
    pub triggers: Vec<NewTrigger>,
    /// Явные связи записи (`links` insight, §8.5): `(тип, цель)`, цель — живая заметка или
    /// запись этой базы; пишутся в той же транзакции (нет цели → `NotFound`, `supersedes` →
    /// `BadInput`). Область видимости цели проверяет сервер.
    pub links: Vec<(crate::graph::EdgeType, zam_core::TargetRef)>,
    /// Ссылки на файлы (поле запроса `refs`, M4.5 §6.1), до 64; у changelog к ним добавляются
    /// строки `data.refs.files` без хэша. Пишутся в той же транзакции. `None` при замещении —
    /// набор замещаемой записи.
    pub refs: Option<Vec<crate::file_refs::FileRef>>,
}

/// Запись журнала.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub id: Id,
    pub space_id: Id,
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
    pub data: serde_json::Value,
    pub tags: Vec<String>,
    pub area: Option<String>,
    pub status: Option<EntryStatus>,
    pub certainty: Option<Certainty>,
    pub supersedes_id: Option<Id>,
    pub superseded_by_id: Option<Id>,
    pub retract_reason: Option<String>,
    /// Текущая ревизия (`entries.current_rev`).
    pub rev: i64,
    /// Автор записи (создатель).
    pub author: AuthorView,
    pub index_state: IndexState,
    #[serde(serialize_with = "crate::time::ser_ts")]
    pub created_at: Timestamp,
    #[serde(serialize_with = "crate::time::ser_ts")]
    pub updated_at: Timestamp,
    #[serde(serialize_with = "crate::time::ser_ts_opt")]
    pub deleted_at: Option<Timestamp>,
}

impl Entry {
    /// Метки происхождения ZeroAgent (MEM-076). Любой из двух признаков исключает
    /// запись из фонового объединения и продвижения даже после положительных оценок.
    /// Старые записи без меток проходят обычный отбор. Это не проверка достоверности.
    pub fn marked_untrusted(&self) -> bool {
        self.tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case("tainted"))
            || self
                .data
                .pointer("/origin/tainted")
                .is_some_and(|flag| flag != false)
    }
}

/// Ревизия записи: полный снимок полей и автор правки.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntryRevision {
    pub rev: i64,
    pub title: String,
    pub body: String,
    pub data: serde_json::Value,
    pub tags: Vec<String>,
    pub area: Option<String>,
    pub status: Option<EntryStatus>,
    pub certainty: Option<Certainty>,
    /// Причина смены статуса или `certainty`.
    pub reason: Option<String>,
    #[serde(serialize_with = "crate::time::ser_ts")]
    pub ts: Timestamp,
    pub author: AuthorView,
}

/// Правка записи: `None` — поле не меняется.
#[derive(Debug, Clone, Default)]
pub struct EntryPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    /// Дописать к телу через пустую строку (вместе с `body` — `BadInput`).
    pub append_body: Option<String>,
    pub data: Option<serde_json::Value>,
    pub tags: Option<Vec<String>>,
    /// `Some(None)` — снять область.
    pub area: Option<Option<String>>,
    /// Только `active` или `revisit` и только у insight.
    pub status: Option<EntryStatus>,
    /// Только у insight; `Some(None)` — снять статус. Смена — по матрице прав
    /// [`crate::check_certainty`] с причиной `reason`.
    pub certainty: Option<Option<Certainty>>,
    /// Причина смены статуса или `certainty` (в ревизию).
    pub reason: Option<String>,
    /// Заменить набор триггеров (только у insight); ревизии не создаёт.
    pub triggers: Option<Vec<NewTrigger>>,
    /// Заменить набор ссылок на файлы (M4.5 §6.1); ревизии не создаёт. Без поля у changelog
    /// новые строки `data.refs.files` дописываются ссылками без хэша.
    pub refs: Option<Vec<crate::file_refs::FileRef>>,
    /// Правку сделал человек (сервер ставит у сессии WebUI и у токена с `by: human`; M6.5 §6):
    /// правка заголовка или тела (в том числе `append_body`) идеи `returned` переводит её в
    /// `new`.
    pub human_edit: bool,
    /// Захват задачи явной сессией правки при смене статуса на `in_progress`/`blocked` (M8.7
    /// §3.2, [`crate::TaskData::autoclaim`]): в той же транзакции, без ревизии, если меняется
    /// только захват. У прочих видов и статусов не действует.
    pub autoclaim: Option<crate::tasks::AutoClaim>,
}

/// Фильтр ленты записей пространства. Сборка — `EntryFilter { space_id, limit, …,
/// ..Default::default() }`: `space_id` и `limit` задаются явно (умолчание `limit` — 0, его
/// лента отклоняет), прочее по умолчанию — без ограничения.
#[derive(Debug, Clone, Default)]
pub struct EntryFilter {
    pub space_id: Id,
    /// `None` — любые виды, кроме report (если не [`EntryFilter::with_reports`]).
    pub kind: Option<EntryKind>,
    /// Пусто — любые статусы (и записи без статуса).
    pub statuses: Vec<EntryStatus>,
    /// Пусто — без ограничения.
    pub certainty: Vec<Certainty>,
    pub area: Option<String>,
    pub tag: Option<String>,
    /// `data.kind` записи (вид changelog или insight); `None` — любой.
    pub data_kind: Option<String>,
    /// `human` | `agent`: только решения с таким `data.decision.decided_by` (без поля — по автору
    /// записи: токен — `agent`, человек — `human`); `None` — любые.
    pub decided_by: Option<String>,
    /// `created_at >= since`.
    pub since: Option<Timestamp>,
    /// `created_at < until`.
    pub until: Option<Timestamp>,
    /// Курсор следующей страницы из прошлого ответа.
    pub cursor: Option<String>,
    /// 1..=200.
    pub limit: usize,
    /// При `kind = None` включать отчёты (только сессии WebUI; агенту отчёты не выдаются).
    pub with_reports: bool,
    /// Только удалённые записи (корзина): новые удаления первыми, курсор по `deleted_at`.
    pub deleted_only: bool,
    /// Идеи с таким `data.origin` (M5.7); только при `kind = Some(Idea)`, иначе `BadInput`.
    pub origin: Option<crate::ideas::IdeaOrigin>,
    /// Идеи с таким `data.priority` (M5.7); только при `kind = Some(Idea)`, иначе `BadInput`.
    pub priority: Option<crate::ideas::IdeaPriority>,
    /// Только задачи из идей — с системным ребром `derived_from` на живую идею из видимых
    /// запрашивающему пространств (пункты плана, M6.5 §9, фильтр «Из идей» «Задач» WebUI);
    /// `None` — без фильтра; только при `kind = Some(Task)`, иначе `BadInput`.
    pub from_idea: Option<crate::ideas::IdeaSpaces>,
    /// Только записи с этими id (лента `parent=<id>` — прямые подзадачи, M7 §5.4 п. 3); пустой
    /// список — пустая лента, `None` — без ограничения. Повторы id не в счёт.
    pub only_ids: Option<Vec<Id>>,
    /// Кроме записей с этими id (`top_level=1` — без подзадач); пусто — без ограничения.
    pub except_ids: Vec<Id>,
    /// Порядок ленты — порядок [`EntryFilter::only_ids`] (порядок шагов плана), а не «новые
    /// первыми»; курсор — позиция в списке. Без `only_ids` или с `deleted_only` — `BadInput`.
    pub ids_order: bool,
}

/// Нормализованный заголовок (дедупликация, §7.5): нижний регистр, всё, что не буква и не
/// цифра, — пробел, пробелы схлопнуты, по краям обрезаны.
pub fn normalize_title(s: &str) -> String {
    let mapped: String = s
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Область для сравнения: без пробелов по краям, пустая — `None` (как при записи).
pub fn normalize_area(a: Option<&str>) -> Option<String> {
    a.map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
}

/// Колонки записи для [`entry_row`]; таблица `entries` под псевдонимом `e`.
pub(crate) const ENTRY_COLS: &str = "e.id, e.space_id, e.kind, e.title, e.body, e.data, e.tags,
    e.area, e.status, e.certainty, e.supersedes_id, e.superseded_by_id, e.retract_reason,
    e.current_rev, e.author_kind, e.user_id, e.token_id, e.session_id, e.machine,
    e.index_state, e.created_at, e.updated_at, e.deleted_at";

/// JSON-колонка `i`.
pub(crate) fn json_col<T: serde::de::DeserializeOwned>(r: &Row, i: usize) -> rusqlite::Result<T> {
    let s: String = r.get(i)?;
    serde_json::from_str(&s).map_err(|e| conv_err(i, e))
}

pub(crate) fn entry_row(r: &Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(0)?,
        space_id: r.get(1)?,
        kind: r.get(2)?,
        title: r.get(3)?,
        body: r.get(4)?,
        data: json_col(r, 5)?,
        tags: json_col(r, 6)?,
        area: r.get(7)?,
        status: r.get(8)?,
        certainty: r.get(9)?,
        supersedes_id: r.get(10)?,
        superseded_by_id: r.get(11)?,
        retract_reason: r.get(12)?,
        rev: r.get(13)?,
        author: AuthorView {
            kind: r.get(14)?,
            user_id: r.get(15)?,
            token_id: r.get(16)?,
            session_id: r.get(17)?,
            machine: r.get(18)?,
        },
        index_state: r.get(19)?,
        created_at: ts_at(r, 20)?,
        updated_at: ts_at(r, 21)?,
        deleted_at: ts_opt(r, 22)?,
    })
}

/// Запись по id (в том числе удалённая); нет → `NotFound`.
pub(crate) fn load_entry(c: &Connection, id: Id) -> Result<Entry, StoreError> {
    c.prepare_cached(&format!(
        "SELECT {ENTRY_COLS} FROM entries e WHERE e.id = ?1"
    ))?
    .query_row([id], entry_row)
    .optional()?
    .ok_or(StoreError::NotFound)
}

/// Вид инсайта (`data.kind`, строка), если есть.
pub(crate) fn data_kind(data: &serde_json::Value) -> Option<String> {
    data.get("kind")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_title_rules() {
        assert_eq!(
            normalize_title("  Bash-скрипты   должны иметь LF!  "),
            "bash скрипты должны иметь lf"
        );
        assert_eq!(normalize_title("A.B,C;(d)"), "a b c d");
        assert_eq!(normalize_title("—"), "");
        assert_eq!(normalize_title("Ёж\tИ\nЛис"), "ёж и лис");
    }

    #[test]
    fn normalize_title_cases() {
        // регистр (в том числе кириллица и немецкая ß → ss нет: to_lowercase посимвольно)
        assert_eq!(
            normalize_title("CRLF в Bash-Скриптах"),
            normalize_title("crlf в bash скриптах")
        );
        // пунктуация, кавычки и тире — разделители; повторы пробелов схлопываются
        assert_eq!(
            normalize_title("«Bash» — скрипты:  LF!!!"),
            normalize_title("bash скрипты lf")
        );
        // цифры и подчёркивание: цифры значимы, `_` — разделитель
        assert_eq!(normalize_title("Python_3.12 venv"), "python 3 12 venv");
        assert_ne!(normalize_title("Ошибка 1"), normalize_title("Ошибка 2"));
        // заголовок без букв и цифр — пусто (дублей у него нет)
        assert_eq!(normalize_title("?!… —"), "");
    }

    #[test]
    fn enums_round_trip() {
        for k in EntryKind::ALL {
            assert_eq!(EntryKind::parse(k.as_str()), Some(k));
            assert_eq!(
                serde_json::to_string(&k).unwrap(),
                format!("\"{}\"", k.as_str())
            );
        }
        assert_eq!(Certainty::parse("axiom"), Some(Certainty::Axiom));
        assert_eq!(EntryStatus::parse("Active"), None);
        assert_eq!(
            serde_json::to_string(&EntryStatus::InProgress).unwrap(),
            "\"in_progress\""
        );
        assert_eq!(
            EntryStatus::parse("in_progress"),
            Some(EntryStatus::InProgress)
        );
        assert_eq!(
            serde_json::from_str::<Certainty>("\"hypothesis\"").unwrap(),
            Certainty::Hypothesis
        );
    }
}
