//! Очистка истории администратором (M8.2 §2, задача B): старые ревизии заметок, записей журналов
//! и Vault, корзина (навсегда), журнал аудита `system.db`, счётчики показов. Автоматически ничего
//! не удаляется — только по запросу администратора (`POST /admin/purge`).
//!
//! **Виды** ([`PurgeKind`]) и что не удаляется никогда:
//! - версии (`revisions`, `entry_revisions`, `vault_revisions`) — текущая ревизия объекта;
//!   **[решение исполнителя M8.2]** у заметок и записей журналов остаётся и последняя ревизия
//!   каждого другого участника решения (`user_id` не владельца базы): по ней внутренние работы
//!   узнают, что объект правил другой человек, и не отправляют его модели владельца
//!   (`NOT EXISTS … r.user_id != владелец` в `works`, `tidy`, `probes`);
//! - корзина — живые объекты; узел в корзине с потомком, который остаётся (живой или вне
//!   условия), не удаляется: дерево остаётся связным;
//! - аудит — строки `admin.purge` (**[решение исполнителя M8.2]**: след каждой очистки остаётся);
//! - счётчики показов (`usage`, `usage_opened`) — ограничений нет.
//!
//! **Условие** ([`PurgeCond`]) — одно на запуск: «старше даты» (время ревизии, `deleted_at`, время
//! строки) или «оставить N последних» (у версий — на объект, текущая входит в N; у корзины,
//! аудита и счётчиков — N самых новых строк каждой таблицы вида в базе: узлы, записи и элементы
//! Vault корзины считаются раздельно, `usage` и `usage_opened` — тоже). Граница «N последних»
//! у таблиц строк снимается один раз в начале прохода: строки, появившиеся во время очистки,
//! новее её и не удаляются.
//!
//! **Порядок**: версии → счётчики → корзина. Предпросмотр ([`purge_preview`]) считает каждый вид
//! по состоянию до очистки теми же условиями, что и удаление ([`purge`]): виды, идущие раньше, не
//! меняют набор строк следующих, поэтому числа предпросмотра равны итогу (если между ними базу не
//! меняли). Строки, удалённые вместе с объектом корзины (его ревизии, показы, рёбра), в числа
//! других видов не входят: корзина считает объекты.
//!
//! **Пачки**: каждая транзакция писателя ([`Db::write`]) удаляет порядка [`PURGE_BATCH_ROWS`]
//! строк — писатель базы не занят минутами (HDD), запись пользователей идёт между пачками.
//! Объект корзины удаляется одной транзакцией со всеми зависимыми строками; его старые ревизии
//! сверх пачки снимаются заранее отдельными пачками (текущая — последней, вместе с объектом:
//! восстановление из корзины между пачками возвращает объект с текущей ревизией). `VACUUM` не
//! запускается: освобождённые страницы переиспользуются.
//!
//! **Триггеры «только дописывание»** (`revisions_no_delete`, `entry_revisions_no_delete`,
//! `vault_revisions_no_delete`, `entry_attachments_no_delete`) снимаются и создаются заново
//! дословно (текст из `sqlite_master`) внутри той же транзакции писателя, что удаляет строки
//! ([`with_delete_allowed`]): другой код в это время писать не может (писатель один), сбой
//! откатывает и снятие; для остального кода защита не ослаблена.
//!
//! **Зависимые строки объекта корзины** — внешние ключи и косвенные ссылки по схеме
//! `migrations/user`: узел — ревизии, чанки (в том числе вложений; FTS — триггер `chunks_ad`),
//! документы вложений `attachment_docs`, пары `attachments` (`blobs.refcount` − 1; последняя
//! ссылка ставит `mtime` файла на «сейчас», как открепление, — дальше блоб убирает сборщик мусора
//! [`crate::blob_gc`]), ключи `node_idempotency`; запись журнала — ревизии, чанки, триггеры
//! insight, файлы отчёта `entry_attachments` (refcount − 1), ссылки `supersedes_id` и
//! `superseded_by_id` других записей (`NULL`); элемент Vault — ревизии и строка `vault_fts`.
//! Общие для узлов и записей: рёбра графа (источник и цель), ссылки на файлы `file_refs`, показы
//! `usage` и `usage_opened`, отметки выданного `session_seen` базы (`owner_id` — владелец).
//! Задания индекса цели (и документов вложений) заменяются заданием `delete` через очередь
//! (как при мягком удалении, [`crate::jobs`]): точки Qdrant снимает воркер индексации; оставшиеся
//! `failed` строки цели удаляются. Не трогаются: источники выжимок `cache_deps` (выжимка с
//! пропавшим источником — недействительна, а без строки источника выглядела бы годной),
//! служебные эмбеддинги узла (их убирает сборка мусора кэша [`crate::gc_embeddings`]: владелец
//! не жив), ссылки строками в JSON (`probes`, `works`, `proposals`: пропавшая цель там — как
//! удалённая), кэш извлечения `blob_extract` и отметки сессий в базах других пользователей (уходят
//! со сроком хранения сессий).

use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Statement, ToSql, params};
use serde::Serialize;
use zam_core::{Id, TargetKind, TargetRef};

use crate::jobs::{JobOp, PRIORITY_WRITE, enqueue_target, has_active_target};
use crate::time::fmt_ts;
use crate::user_db::SpaceKind;
use crate::{BlobStore, Db, StoreError, SystemStore};

/// Строк на транзакцию писателя (порядок; объект корзины целиком — в одной транзакции).
pub const PURGE_BATCH_ROWS: usize = 500;
/// Объектов корзины, выбираемых одной транзакцией.
const PURGE_BATCH_OBJECTS: usize = 64;
/// Действие аудита очистки: его строки очистка аудита не удаляет.
pub const PURGE_AUDIT_ACTION: &str = "admin.purge";

/// Вид очистки; порядок вариантов — порядок выполнения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeKind {
    /// Старые ревизии заметок (`revisions`).
    Revisions,
    /// Старые ревизии записей журналов (`entry_revisions`).
    EntryRevisions,
    /// Старые ревизии Vault (`vault_revisions`, шифротексты).
    VaultRevisions,
    /// Счётчики показов (`usage`, `usage_opened`).
    Usage,
    /// Корзина: узлы, записи и элементы Vault с `deleted_at` — навсегда.
    Trash,
    /// Журнал аудита `system.db` (всегда вся системная база).
    Audit,
}

impl PurgeKind {
    /// Все виды в порядке выполнения.
    pub const ALL: [PurgeKind; 6] = [
        PurgeKind::Revisions,
        PurgeKind::EntryRevisions,
        PurgeKind::VaultRevisions,
        PurgeKind::Usage,
        PurgeKind::Trash,
        PurgeKind::Audit,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PurgeKind::Revisions => "revisions",
            PurgeKind::EntryRevisions => "entry_revisions",
            PurgeKind::VaultRevisions => "vault_revisions",
            PurgeKind::Usage => "usage",
            PurgeKind::Trash => "trash",
            PurgeKind::Audit => "audit",
        }
    }

    pub fn parse(s: &str) -> Option<PurgeKind> {
        PurgeKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Условие очистки (одно на запуск).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeCond {
    /// Строго старше момента.
    Before(Timestamp),
    /// Оставить N последних: у версий — на объект (текущая входит в N; 0 — как 1), у таблиц
    /// строк — N самых новых строк таблицы.
    KeepLast(u32),
}

/// Числа очистки базы пользователя: строки версий и счётчиков, объекты корзины.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PurgeCounts {
    pub revisions: u64,
    pub entry_revisions: u64,
    pub vault_revisions: u64,
    pub usage: u64,
    pub usage_opened: u64,
    pub trash_nodes: u64,
    pub trash_entries: u64,
    pub trash_vault: u64,
}

impl PurgeCounts {
    /// Число вида: у счётчиков — обе таблицы, у корзины — все объекты; у аудита — 0 (он в
    /// `system.db`).
    pub fn of(&self, k: PurgeKind) -> u64 {
        match k {
            PurgeKind::Revisions => self.revisions,
            PurgeKind::EntryRevisions => self.entry_revisions,
            PurgeKind::VaultRevisions => self.vault_revisions,
            PurgeKind::Usage => self.usage + self.usage_opened,
            PurgeKind::Trash => self.trash_nodes + self.trash_entries + self.trash_vault,
            PurgeKind::Audit => 0,
        }
    }

    pub fn add(&mut self, o: &PurgeCounts) {
        self.revisions += o.revisions;
        self.entry_revisions += o.entry_revisions;
        self.vault_revisions += o.vault_revisions;
        self.usage += o.usage;
        self.usage_opened += o.usage_opened;
        self.trash_nodes += o.trash_nodes;
        self.trash_entries += o.trash_entries;
        self.trash_vault += o.trash_vault;
    }
}

// ---------- параметры запросов ----------

/// Значения именованных параметров запросов очистки; в оператор попадают только те, что в нём
/// есть ([`bind`]): условия собираются из частей.
#[derive(Debug, Clone, Default)]
struct Args {
    /// `:before` — граница «старше даты» ([`fmt_ts`]).
    before: Option<String>,
    /// `:keep` — сколько прежних ревизий оставить сверх текущей.
    keep: i64,
    /// `:owner` — владелец базы.
    owner: String,
    /// Граница «N последних» таблицы строк: `:b0`, `:b1`, … (`None` — удалять нечего).
    bound: Option<Vec<Value>>,
}

/// Привязывает к оператору параметры, которые в нём есть.
fn bind(st: &mut Statement<'_>, named: &[(&str, &dyn ToSql)]) -> Result<(), StoreError> {
    for (name, v) in named {
        if let Some(i) = st.parameter_index(name)? {
            st.raw_bind_parameter(i, *v)?;
        }
    }
    Ok(())
}

impl Args {
    fn new(owner: Id, cond: PurgeCond) -> Args {
        Args {
            owner: owner.to_string(),
            ..Args::system(cond)
        }
    }

    /// Параметры `system.db` (владельца нет).
    fn system(cond: PurgeCond) -> Args {
        Args {
            before: match cond {
                PurgeCond::Before(t) => Some(fmt_ts(t)),
                PurgeCond::KeepLast(_) => None,
            },
            keep: match cond {
                PurgeCond::KeepLast(n) => i64::from(n.saturating_sub(1)),
                PurgeCond::Before(_) => 0,
            },
            owner: String::new(),
            bound: None,
        }
    }

    /// Привязка общих параметров и `extra`.
    fn bind(&self, st: &mut Statement<'_>, extra: &[(&str, &dyn ToSql)]) -> Result<(), StoreError> {
        let empty: Vec<Value> = Vec::new();
        let b = self.bound.as_ref().unwrap_or(&empty);
        let mut named: Vec<(&str, &dyn ToSql)> = vec![
            (":before", &self.before),
            (":keep", &self.keep),
            (":owner", &self.owner),
        ];
        const B: [&str; 4] = [":b0", ":b1", ":b2", ":b3"];
        for (i, v) in b.iter().enumerate().take(B.len()) {
            named.push((B[i], v));
        }
        named.extend_from_slice(extra);
        bind(st, &named)
    }
}

/// `count(*)` оператора `sql` с параметрами `a`.
fn count(c: &Connection, sql: &str, a: &Args) -> Result<u64, StoreError> {
    let mut st = c.prepare_cached(sql)?;
    a.bind(&mut st, &[])?;
    let mut rows = st.raw_query();
    let n: i64 = match rows.next()? {
        Some(r) => r.get(0)?,
        None => 0,
    };
    Ok(u64::try_from(n).unwrap_or(0))
}

// ---------- триггеры «только дописывание» ----------

/// Триггер запрета удаления ревизий заметок (миграция 0003).
const REVISIONS_NO_DELETE: &str = "revisions_no_delete";
/// Ревизий записей журналов (0008).
const ENTRY_REVISIONS_NO_DELETE: &str = "entry_revisions_no_delete";
/// Ревизий Vault (0011).
const VAULT_REVISIONS_NO_DELETE: &str = "vault_revisions_no_delete";
/// Файлов отчёта (0022).
const ENTRY_ATTACHMENTS_NO_DELETE: &str = "entry_attachments_no_delete";

/// Выполняет `f` со снятыми триггерами `names` и создаёт их заново дословно (текст из
/// `sqlite_master`) — всё в транзакции писателя вызывающего: другой код в это время не пишет, а
/// ошибка `f` или пересоздания откатывает транзакцию вместе со снятием. Триггера нет (база
/// повреждена вручную) — он пропускается (WARN): удалению он и так не мешает.
fn with_delete_allowed<R>(
    tx: &Connection,
    names: &[&str],
    f: impl FnOnce() -> Result<R, StoreError>,
) -> Result<R, StoreError> {
    let mut saved: Vec<(&str, String)> = Vec::with_capacity(names.len());
    for &n in names {
        let sql: Option<String> = tx
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                [n],
                |r| r.get(0),
            )
            .optional()?;
        match sql {
            Some(s) => saved.push((n, s)),
            None => tracing::warn!(trigger = n, "очистка: триггера «только дописывание» нет"),
        }
    }
    for (n, _) in &saved {
        // имя — константа модуля, не ввод
        tx.execute_batch(&format!("DROP TRIGGER {n}"))?;
    }
    let r = f()?;
    for (_, sql) in &saved {
        tx.execute_batch(sql)?;
    }
    Ok(r)
}

// ---------- версии ----------

/// Таблица ревизий вида версий.
struct RevSpec {
    table: &'static str,
    key: &'static str,
    parent: &'static str,
    trigger: &'static str,
    /// Сохранять последнюю ревизию каждого другого участника (см. модуль).
    witness: bool,
}

const NODE_REVS: RevSpec = RevSpec {
    table: "revisions",
    key: "node_id",
    parent: "nodes",
    trigger: REVISIONS_NO_DELETE,
    witness: true,
};
const ENTRY_REVS: RevSpec = RevSpec {
    table: "entry_revisions",
    key: "entry_id",
    parent: "entries",
    trigger: ENTRY_REVISIONS_NO_DELETE,
    witness: true,
};
const VAULT_REVS: RevSpec = RevSpec {
    table: "vault_revisions",
    key: "item_id",
    parent: "vault_items",
    trigger: VAULT_REVISIONS_NO_DELETE,
    witness: false,
};

/// Условие удаляемой ревизии `r` объекта `o` (одно и то же у подсчёта и удаления).
fn rev_pred(s: &RevSpec, cond: PurgeCond) -> String {
    let (t, k) = (s.table, s.key);
    let mut p = String::from("r.rev <> o.current_rev");
    match cond {
        PurgeCond::Before(_) => p.push_str(" AND r.ts < :before"),
        PurgeCond::KeepLast(_) => p.push_str(&format!(
            " AND r.rev NOT IN (SELECT x.rev FROM {t} x WHERE x.{k} = r.{k}
                                  AND x.rev <> o.current_rev ORDER BY x.rev DESC LIMIT :keep)"
        )),
    }
    if s.witness {
        p.push_str(&format!(
            " AND NOT (r.user_id IS NOT NULL AND r.user_id <> :owner
                       AND r.rev = (SELECT max(w.rev) FROM {t} w
                                    WHERE w.{k} = r.{k} AND w.user_id = r.user_id))"
        ));
    }
    p
}

fn rev_count_sql(s: &RevSpec, cond: PurgeCond) -> String {
    format!(
        "SELECT count(*) FROM {} r CROSS JOIN {} o ON o.id = r.{} WHERE {}",
        s.table,
        s.parent,
        s.key,
        rev_pred(s, cond)
    )
}

/// Пачка ревизий к удалению по `rowid` от курсора (обход таблицы один раз за всю очистку).
fn rev_pick_sql(s: &RevSpec, cond: PurgeCond) -> String {
    format!(
        "SELECT r.rowid FROM {} r CROSS JOIN {} o ON o.id = r.{}
         WHERE r.rowid > :cursor AND {} ORDER BY r.rowid LIMIT :batch",
        s.table,
        s.parent,
        s.key,
        rev_pred(s, cond)
    )
}

async fn purge_revs(
    db: &Db,
    s: &'static RevSpec,
    a: &Args,
    cond: PurgeCond,
    progress: &AtomicU64,
) -> Result<u64, StoreError> {
    let pick = rev_pick_sql(s, cond);
    let mut cursor = 0i64;
    let mut total = 0u64;
    loop {
        let (a, pick) = (a.clone(), pick.clone());
        let (n, last, more) = db
            .write(move |tx| {
                let ids: Vec<i64> = {
                    let mut st = tx.prepare_cached(&pick)?;
                    let batch = PURGE_BATCH_ROWS as i64;
                    a.bind(&mut st, &[(":cursor", &cursor), (":batch", &batch)])?;
                    let mut rows = st.raw_query();
                    let mut v = Vec::new();
                    while let Some(r) = rows.next()? {
                        v.push(r.get(0)?);
                    }
                    v
                };
                let Some(&last) = ids.last() else {
                    return Ok((0u64, cursor, false));
                };
                let n = with_delete_allowed(tx, &[s.trigger], || {
                    let mut del =
                        tx.prepare_cached(&format!("DELETE FROM {} WHERE rowid = ?1", s.table))?;
                    let mut n = 0u64;
                    for id in &ids {
                        n += del.execute([id])? as u64;
                    }
                    Ok(n)
                })?;
                Ok((n, last, ids.len() == PURGE_BATCH_ROWS))
            })
            .await?;
        total += n;
        progress.fetch_add(n, Ordering::Relaxed);
        if !more {
            return Ok(total);
        }
        cursor = last;
    }
}

// ---------- таблицы строк: счётчики и аудит ----------

/// Таблица строк с целым ключом (`usage`, `audit`): «старше» — по времени строки, «N последних» —
/// по ключу (порядок вставки; у `usage` он совпадает с порядком времени, см. [`crate::usage`]).
struct RowSpec {
    table: &'static str,
    /// Дополнительное условие отбора (у аудита — не строки очистки).
    keep_out: &'static str,
}

const USAGE_ROWS: RowSpec = RowSpec {
    table: "usage",
    keep_out: "",
};
const AUDIT_ROWS: RowSpec = RowSpec {
    table: "audit",
    keep_out: " AND action <> 'admin.purge'",
};

fn row_pred(s: &RowSpec, cond: PurgeCond) -> String {
    let c = match cond {
        PurgeCond::Before(_) => "ts < :before",
        PurgeCond::KeepLast(_) => "id <= :b0",
    };
    format!("{c}{}", s.keep_out)
}

/// Граница «N последних» таблицы с целым ключом: ключ самой новой строки за пределами N.
fn row_bound(
    c: &Connection,
    s: &RowSpec,
    cond: PurgeCond,
) -> Result<Option<Vec<Value>>, StoreError> {
    let PurgeCond::KeepLast(n) = cond else {
        return Ok(Some(Vec::new()));
    };
    let id: Option<i64> = c
        .query_row(
            &format!(
                "SELECT id FROM {} ORDER BY id DESC LIMIT 1 OFFSET ?1",
                s.table
            ),
            [i64::from(n)],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.map(|id| vec![Value::Integer(id)]))
}

fn rows_count(c: &Connection, s: &RowSpec, a: &Args, cond: PurgeCond) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    count(
        c,
        &format!(
            "SELECT count(*) FROM {} WHERE {}",
            s.table,
            row_pred(s, cond)
        ),
        a,
    )
}

async fn purge_rows(
    db: &Db,
    s: &'static RowSpec,
    a: &Args,
    cond: PurgeCond,
    progress: &AtomicU64,
) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    let pick = format!(
        "SELECT id FROM {} WHERE id > :cursor AND {} ORDER BY id LIMIT :batch",
        s.table,
        row_pred(s, cond)
    );
    let del = format!("DELETE FROM {} WHERE id = ?1", s.table);
    let mut cursor = 0i64;
    let mut total = 0u64;
    loop {
        let (a, pick, del) = (a.clone(), pick.clone(), del.clone());
        let (n, last, more) = db
            .write(move |tx| {
                let ids: Vec<i64> = {
                    let mut st = tx.prepare_cached(&pick)?;
                    let batch = PURGE_BATCH_ROWS as i64;
                    a.bind(&mut st, &[(":cursor", &cursor), (":batch", &batch)])?;
                    let mut rows = st.raw_query();
                    let mut v = Vec::new();
                    while let Some(r) = rows.next()? {
                        v.push(r.get(0)?);
                    }
                    v
                };
                let Some(&last) = ids.last() else {
                    return Ok((0u64, cursor, false));
                };
                let mut st = tx.prepare_cached(&del)?;
                let mut n = 0u64;
                for id in &ids {
                    n += st.execute([id])? as u64;
                }
                Ok((n, last, ids.len() == PURGE_BATCH_ROWS))
            })
            .await?;
        total += n;
        progress.fetch_add(n, Ordering::Relaxed);
        if !more {
            return Ok(total);
        }
        cursor = last;
    }
}

// ---------- usage_opened (без rowid) ----------

fn opened_pred(cond: PurgeCond) -> &'static str {
    match cond {
        PurgeCond::Before(_) => "o.ts < :before",
        PurgeCond::KeepLast(_) => {
            "(o.ts, o.session_id, o.target_kind, o.target_id) <= (:b0, :b1, :b2, :b3)"
        }
    }
}

fn opened_bound(c: &Connection, cond: PurgeCond) -> Result<Option<Vec<Value>>, StoreError> {
    let PurgeCond::KeepLast(n) = cond else {
        return Ok(Some(Vec::new()));
    };
    Ok(c.query_row(
        "SELECT ts, session_id, target_kind, target_id FROM usage_opened
         ORDER BY ts DESC, session_id DESC, target_kind DESC, target_id DESC LIMIT 1 OFFSET ?1",
        [i64::from(n)],
        |r| {
            Ok(vec![
                Value::Text(r.get(0)?),
                Value::Text(r.get(1)?),
                Value::Text(r.get(2)?),
                Value::Text(r.get(3)?),
            ])
        },
    )
    .optional()?)
}

fn opened_count(c: &Connection, a: &Args, cond: PurgeCond) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    count(
        c,
        &format!(
            "SELECT count(*) FROM usage_opened o WHERE {}",
            opened_pred(cond)
        ),
        a,
    )
}

type OpenedKey = (String, String, String);

async fn purge_opened(
    db: &Db,
    a: &Args,
    cond: PurgeCond,
    progress: &AtomicU64,
) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    let first = format!(
        "SELECT o.session_id, o.target_kind, o.target_id FROM usage_opened o WHERE {}
         ORDER BY o.session_id, o.target_kind, o.target_id LIMIT :batch",
        opened_pred(cond)
    );
    let next = format!(
        "SELECT o.session_id, o.target_kind, o.target_id FROM usage_opened o
         WHERE (o.session_id, o.target_kind, o.target_id) > (:cs, :ck, :ci) AND {}
         ORDER BY o.session_id, o.target_kind, o.target_id LIMIT :batch",
        opened_pred(cond)
    );
    let mut cursor: Option<OpenedKey> = None;
    let mut total = 0u64;
    loop {
        let sql = if cursor.is_some() {
            next.clone()
        } else {
            first.clone()
        };
        let a = a.clone();
        let cur = cursor.clone();
        let (n, last, more) = db
            .write(move |tx| {
                let keys: Vec<OpenedKey> = {
                    let mut st = tx.prepare_cached(&sql)?;
                    let batch = PURGE_BATCH_ROWS as i64;
                    let (cs, ck, ci) = cur.clone().unwrap_or_default();
                    a.bind(
                        &mut st,
                        &[(":cs", &cs), (":ck", &ck), (":ci", &ci), (":batch", &batch)],
                    )?;
                    let mut rows = st.raw_query();
                    let mut v = Vec::new();
                    while let Some(r) = rows.next()? {
                        v.push((r.get(0)?, r.get(1)?, r.get(2)?));
                    }
                    v
                };
                let Some(last) = keys.last().cloned() else {
                    return Ok((0u64, cur, false));
                };
                let mut st = tx.prepare_cached(
                    "DELETE FROM usage_opened
                     WHERE session_id = ?1 AND target_kind = ?2 AND target_id = ?3",
                )?;
                let mut n = 0u64;
                for (s, k, i) in &keys {
                    n += st.execute(params![s, k, i])? as u64;
                }
                Ok((n, Some(last), keys.len() == PURGE_BATCH_ROWS))
            })
            .await?;
        total += n;
        progress.fetch_add(n, Ordering::Relaxed);
        if !more {
            return Ok(total);
        }
        cursor = last;
    }
}

// ---------- корзина ----------

/// Таблица объектов корзины.
#[derive(Clone, Copy)]
enum TrashTable {
    Nodes,
    Entries,
    Vault,
}

impl TrashTable {
    fn table(self) -> &'static str {
        match self {
            TrashTable::Nodes => "nodes",
            TrashTable::Entries => "entries",
            TrashTable::Vault => "vault_items",
        }
    }
}

/// Условие объекта корзины `o`.
fn trash_pred(cond: PurgeCond) -> &'static str {
    match cond {
        PurgeCond::Before(_) => "o.deleted_at IS NOT NULL AND o.deleted_at < :before",
        PurgeCond::KeepLast(_) => "o.deleted_at IS NOT NULL AND (o.deleted_at, o.id) <= (:b0, :b1)",
    }
}

/// Граница «N последних» таблицы корзины: `(deleted_at, id)` самого нового объекта за пределами N.
fn trash_bound(
    c: &Connection,
    t: TrashTable,
    cond: PurgeCond,
) -> Result<Option<Vec<Value>>, StoreError> {
    let PurgeCond::KeepLast(n) = cond else {
        return Ok(Some(Vec::new()));
    };
    Ok(c.query_row(
        &format!(
            "SELECT deleted_at, id FROM {} WHERE deleted_at IS NOT NULL
             ORDER BY deleted_at DESC, id DESC LIMIT 1 OFFSET ?1",
            t.table()
        ),
        [i64::from(n)],
        |r| Ok(vec![Value::Text(r.get(0)?), Value::Text(r.get(1)?)]),
    )
    .optional()?)
}

/// Узлы корзины к удалению: под условием и без потомков, которые остаются (живых или вне
/// условия) — тот же итог, что даёт удаление листьев проход за проходом.
fn nodes_count_sql(cond: PurgeCond) -> String {
    format!(
        "WITH RECURSIVE
           cand (id, space_id) AS MATERIALIZED (SELECT o.id, o.space_id FROM nodes o WHERE {p}),
           blk (id) AS (
             SELECT c.id FROM cand c
              WHERE EXISTS (SELECT 1 FROM nodes k
                            WHERE k.space_id = c.space_id AND k.parent_id = c.id
                              AND k.id NOT IN (SELECT id FROM cand))
             UNION
             SELECT p.id FROM blk b JOIN nodes x ON x.id = b.id JOIN cand p ON p.id = x.parent_id
           )
         SELECT (SELECT count(*) FROM cand) - (SELECT count(*) FROM blk)",
        p = trash_pred(cond)
    )
}

fn trash_count(
    c: &Connection,
    t: TrashTable,
    a: &Args,
    cond: PurgeCond,
) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    match t {
        TrashTable::Nodes => count(c, &nodes_count_sql(cond), a),
        _ => count(
            c,
            &format!(
                "SELECT count(*) FROM {} o WHERE {}",
                t.table(),
                trash_pred(cond)
            ),
            a,
        ),
    }
}

/// Объект корзины, выбранный транзакцией.
struct Pick {
    id: Id,
    current_rev: i64,
    /// Могут ли у объекта быть точки в Qdrant (не Human; заметка и запись — не `excluded`, папка —
    /// всегда): нужно ли `delete`.
    indexable: bool,
}

/// До [`PURGE_BATCH_OBJECTS`] объектов корзины: узлы — только листья (дети удалены раньше).
fn trash_picks(
    c: &Connection,
    t: TrashTable,
    a: &Args,
    cond: PurgeCond,
) -> Result<Vec<Pick>, StoreError> {
    let p = trash_pred(cond);
    let sql = match t {
        TrashTable::Nodes => format!(
            // у папки `excluded`, но точка уровня `folder` (свёртка L0) есть вне Human
            "SELECT o.id, o.current_rev, s.kind,
                    CASE WHEN o.kind = 'folder' THEN 'pending' ELSE o.index_state END
             FROM nodes o JOIN spaces s ON s.id = o.space_id
             WHERE {p} AND NOT EXISTS (SELECT 1 FROM nodes k
                                       WHERE k.space_id = o.space_id AND k.parent_id = o.id)
             ORDER BY o.id LIMIT :batch"
        ),
        TrashTable::Entries => format!(
            "SELECT o.id, o.current_rev, s.kind, o.index_state FROM entries o
             JOIN spaces s ON s.id = o.space_id
             WHERE {p} ORDER BY o.id LIMIT :batch"
        ),
        TrashTable::Vault => format!(
            "SELECT o.id, o.current_rev, 'human', 'excluded' FROM vault_items o
             WHERE {p} ORDER BY o.id LIMIT :batch"
        ),
    };
    let mut st = c.prepare_cached(&sql)?;
    let batch = PURGE_BATCH_OBJECTS as i64;
    a.bind(&mut st, &[(":batch", &batch)])?;
    let mut rows = st.raw_query();
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let kind: String = r.get(2)?;
        let state: String = r.get(3)?;
        out.push(Pick {
            id: r.get(0)?,
            current_rev: r.get(1)?,
            indexable: kind != SpaceKind::Human.as_str() && state != "excluded",
        });
    }
    Ok(out)
}

/// Ревизии объекта, кроме текущей: сколько их.
fn old_revs(c: &Connection, s: &RevSpec, p: &Pick) -> Result<u64, StoreError> {
    let n: i64 = c
        .prepare_cached(&format!(
            "SELECT count(*) FROM {} WHERE {} = ?1 AND rev <> ?2",
            s.table, s.key
        ))?
        .query_row(params![p.id, p.current_rev], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Снимает до `limit` старых ревизий объекта (подготовка большого объекта корзины; текущая
/// остаётся до удаления самого объекта).
fn trim_revs(c: &Connection, s: &RevSpec, p: &Pick, limit: usize) -> Result<u64, StoreError> {
    Ok(c.prepare_cached(&format!(
        "DELETE FROM {t} WHERE rowid IN (SELECT rowid FROM {t} WHERE {k} = ?1 AND rev <> ?2
                                         ORDER BY rev LIMIT ?3)",
        t = s.table,
        k = s.key
    ))?
    .execute(params![p.id, p.current_rev, limit as i64])? as u64)
}

/// Задания индекса цели: прежние неудачи снимаются, точки убирает `delete` через очередь (как
/// при мягком удалении); цели без точек `delete` ставится, только если у неё есть активное
/// задание (снять незавершённое).
fn unindex(
    c: &Connection,
    t: TargetRef,
    rev: i64,
    indexable: bool,
    now: &str,
) -> Result<(), StoreError> {
    c.prepare_cached(
        "DELETE FROM index_jobs WHERE target_kind = ?1 AND target_id = ?2
           AND state NOT IN ('queued', 'running')",
    )?
    .execute(params![crate::jobs::target_kind_sql(t.kind), t.id])?;
    if indexable || has_active_target(c, t)? {
        enqueue_target(c, t.kind, t.id, rev, JobOp::Delete, PRIORITY_WRITE, now)?;
    }
    Ok(())
}

/// Ссылка на блоб снята: `refcount − 1`; последняя — `mtime` файла «сейчас» (возраст для
/// сборщика мусора — с этого момента, как у открепления [`crate::attachments::detach`]).
fn unref_blob(c: &Connection, sha: &str, blobs: &BlobStore) -> Result<(), StoreError> {
    let left: Option<i64> = c
        .prepare_cached(
            "UPDATE blobs SET refcount = max(refcount - 1, 0) WHERE sha256 = ?1
             RETURNING refcount",
        )?
        .query_row([sha], |r| r.get(0))
        .optional()?;
    if left == Some(0) {
        let file = blobs.path_of(sha);
        if file.exists() {
            crate::blobs::touch_logged(&file);
        }
    }
    Ok(())
}

/// Ссылки на удалённые объекты вида `kind` (`node` | `entry`) из таблиц без внешних ключей —
/// одним проходом на транзакцию: рёбра (источник и цель), ссылки на файлы, показы, открытия,
/// отметки выданного сессиям базы.
fn drop_refs(c: &Connection, owner: &str, kind: &str, ids: &[Id]) -> Result<u64, StoreError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let list =
        serde_json::Value::from(ids.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
    let mut n = 0u64;
    for sql in [
        // частичные индексы `edges_src` / `edges_dst` — по живым рёбрам; мягко удалённые — проходом
        "DELETE FROM edges WHERE deleted_at IS NULL AND src_kind = ?1
           AND src_id IN (SELECT value FROM json_each(?2))",
        "DELETE FROM edges WHERE deleted_at IS NULL AND dst_kind = ?1
           AND dst_id IN (SELECT value FROM json_each(?2))",
        "DELETE FROM edges WHERE deleted_at IS NOT NULL
           AND ((src_kind = ?1 AND src_id IN (SELECT value FROM json_each(?2)))
                OR (dst_kind = ?1 AND dst_id IN (SELECT value FROM json_each(?2))))",
        "DELETE FROM file_refs WHERE owner_kind = ?1
           AND owner_id IN (SELECT value FROM json_each(?2))",
        "DELETE FROM usage WHERE target_kind = ?1
           AND target_id IN (SELECT value FROM json_each(?2))",
        "DELETE FROM usage_opened WHERE target_kind = ?1
           AND target_id IN (SELECT value FROM json_each(?2))",
    ] {
        n += c.prepare_cached(sql)?.execute(params![kind, list])? as u64;
    }
    n += c
        .prepare_cached(
            "DELETE FROM session_seen WHERE owner_id = ?3 AND target_kind = ?1
               AND target_id IN (SELECT value FROM json_each(?2))",
        )?
        .execute(params![kind, list, owner])? as u64;
    Ok(n)
}

/// Узел навсегда со всеми зависимыми строками (см. модуль); строк удалено.
fn purge_node(c: &Connection, p: &Pick, blobs: &BlobStore, now: &str) -> Result<u64, StoreError> {
    let id = p.id;
    let mut rows = 0u64;
    let docs: Vec<Id> = c
        .prepare_cached("SELECT id FROM attachment_docs WHERE node_id = ?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    unindex(
        c,
        TargetRef {
            kind: TargetKind::Node,
            id,
        },
        p.current_rev,
        p.indexable,
        now,
    )?;
    for &d in &docs {
        c.prepare_cached(
            "DELETE FROM index_jobs WHERE target_kind = 'attachment' AND target_id = ?1
               AND state NOT IN ('queued', 'running')",
        )?
        .execute([d])?;
        crate::attachments::enqueue_doc_delete(c, d, now)?;
    }
    rows += c
        .prepare_cached("DELETE FROM chunks WHERE node_id = ?1")?
        .execute([id])? as u64;
    for &d in &docs {
        rows += c
            .prepare_cached("DELETE FROM chunks WHERE attachment_id = ?1")?
            .execute([d])? as u64;
    }
    rows += c
        .prepare_cached("DELETE FROM attachment_docs WHERE node_id = ?1")?
        .execute([id])? as u64;
    let shas: Vec<String> = c
        .prepare_cached("DELETE FROM attachments WHERE node_id = ?1 RETURNING blob_sha256")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    rows += shas.len() as u64;
    for sha in &shas {
        unref_blob(c, sha, blobs)?;
    }
    rows += c
        .prepare_cached("DELETE FROM node_idempotency WHERE node_id = ?1")?
        .execute([id])? as u64;
    if !docs.is_empty() {
        let list =
            serde_json::Value::from(docs.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
        rows += c
            .prepare_cached(
                "DELETE FROM usage WHERE target_kind = 'attachment'
                   AND target_id IN (SELECT value FROM json_each(?1))",
            )?
            .execute([list])? as u64;
    }
    rows += c
        .prepare_cached("DELETE FROM revisions WHERE node_id = ?1")?
        .execute([id])? as u64;
    rows += c
        .prepare_cached("DELETE FROM nodes WHERE id = ?1")?
        .execute([id])? as u64;
    Ok(rows)
}

/// Запись журнала навсегда со всеми зависимыми строками (ссылки `supersedes_id` других записей
/// сняты вызывающим); строк удалено.
fn purge_entry(c: &Connection, p: &Pick, blobs: &BlobStore, now: &str) -> Result<u64, StoreError> {
    let id = p.id;
    let mut rows = 0u64;
    unindex(
        c,
        TargetRef {
            kind: TargetKind::Entry,
            id,
        },
        p.current_rev,
        p.indexable,
        now,
    )?;
    rows += c
        .prepare_cached("DELETE FROM chunks WHERE entry_id = ?1")?
        .execute([id])? as u64;
    rows += c
        .prepare_cached("DELETE FROM triggers WHERE entry_id = ?1")?
        .execute([id])? as u64;
    let shas: Vec<String> = c
        .prepare_cached("DELETE FROM entry_attachments WHERE entry_id = ?1 RETURNING blob_sha256")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    rows += shas.len() as u64;
    for sha in &shas {
        unref_blob(c, sha, blobs)?;
    }
    rows += c
        .prepare_cached("DELETE FROM entry_revisions WHERE entry_id = ?1")?
        .execute([id])? as u64;
    rows += c
        .prepare_cached("DELETE FROM entries WHERE id = ?1")?
        .execute([id])? as u64;
    Ok(rows)
}

/// Элемент Vault навсегда (строка `vault_fts` снята вызывающим); строк удалено.
fn purge_vault_item(c: &Connection, p: &Pick) -> Result<u64, StoreError> {
    let mut rows = c
        .prepare_cached("DELETE FROM vault_revisions WHERE item_id = ?1")?
        .execute([p.id])? as u64;
    rows += c
        .prepare_cached("DELETE FROM vault_items WHERE id = ?1")?
        .execute([p.id])? as u64;
    Ok(rows)
}

/// Одна транзакция корзины таблицы `t`: объекты целиком, пока строк не больше пачки; объект со
/// старыми ревизиями сверх пачки сначала теряет их пачками. `None` — удалять больше нечего.
fn trash_tx(
    tx: &Connection,
    t: TrashTable,
    owner: &str,
    a: &Args,
    cond: PurgeCond,
    blobs: &BlobStore,
) -> Result<Option<(u64, u64)>, StoreError> {
    let picks = trash_picks(tx, t, a, cond)?;
    if picks.is_empty() {
        return Ok(None);
    }
    let spec = match t {
        TrashTable::Nodes => &NODE_REVS,
        TrashTable::Entries => &ENTRY_REVS,
        TrashTable::Vault => &VAULT_REVS,
    };
    let triggers: &[&str] = match t {
        TrashTable::Nodes => &[REVISIONS_NO_DELETE],
        TrashTable::Entries => &[ENTRY_REVISIONS_NO_DELETE, ENTRY_ATTACHMENTS_NO_DELETE],
        TrashTable::Vault => &[VAULT_REVISIONS_NO_DELETE],
    };
    let now = fmt_ts(crate::time::now());
    with_delete_allowed(tx, triggers, || {
        // объекты этой транзакции: старые ревизии — главная часть строк
        let mut take: Vec<&Pick> = Vec::new();
        let mut rows = 0u64;
        for p in &picks {
            let old = old_revs(tx, spec, p)?;
            if take.is_empty() && old > PURGE_BATCH_ROWS as u64 {
                let n = trim_revs(tx, spec, p, PURGE_BATCH_ROWS)?;
                return Ok(Some((0, n)));
            }
            if !take.is_empty() && rows + old > PURGE_BATCH_ROWS as u64 {
                break;
            }
            rows += old;
            take.push(p);
        }
        let ids: Vec<Id> = take.iter().map(|p| p.id).collect();
        let list =
            serde_json::Value::from(ids.iter().map(Id::to_string).collect::<Vec<_>>()).to_string();
        let mut rows = 0u64;
        match t {
            TrashTable::Nodes => {
                for p in &take {
                    rows += purge_node(tx, p, blobs, &now)?;
                }
                rows += drop_refs(tx, owner, "node", &ids)?;
            }
            TrashTable::Entries => {
                // внешние ключи замещения: ссылки других записей на удаляемые — `NULL`
                for sql in [
                    "UPDATE entries SET supersedes_id = NULL
                     WHERE supersedes_id IN (SELECT value FROM json_each(?1))",
                    "UPDATE entries SET superseded_by_id = NULL
                     WHERE superseded_by_id IN (SELECT value FROM json_each(?1))",
                ] {
                    tx.prepare_cached(sql)?.execute([&list])?;
                }
                for p in &take {
                    rows += purge_entry(tx, p, blobs, &now)?;
                }
                rows += drop_refs(tx, owner, "entry", &ids)?;
            }
            TrashTable::Vault => {
                rows += tx
                    .prepare_cached(
                        "DELETE FROM vault_fts WHERE item_id IN (SELECT value FROM json_each(?1))",
                    )?
                    .execute([&list])? as u64;
                for p in &take {
                    rows += purge_vault_item(tx, p)?;
                }
            }
        }
        Ok(Some((take.len() as u64, rows)))
    })
}

async fn purge_trash(
    db: &Db,
    t: TrashTable,
    a: &Args,
    cond: PurgeCond,
    blobs: &BlobStore,
    progress: &AtomicU64,
) -> Result<u64, StoreError> {
    if a.bound.is_none() {
        return Ok(0);
    }
    let mut total = 0u64;
    loop {
        let (a, blobs) = (a.clone(), blobs.clone());
        let step = db
            .write(move |tx| trash_tx(tx, t, &a.owner, &a, cond, &blobs))
            .await?;
        let Some((objects, _rows)) = step else {
            return Ok(total);
        };
        total += objects;
        progress.fetch_add(objects, Ordering::Relaxed);
    }
}

// ---------- вход ----------

/// Границы «N последних» таблиц строк базы пользователя на этот момент.
struct Bounds {
    usage: Args,
    opened: Args,
    nodes: Args,
    entries: Args,
    vault: Args,
}

fn bounds(c: &Connection, base: &Args, cond: PurgeCond) -> Result<Bounds, StoreError> {
    let with = |b: Option<Vec<Value>>| Args {
        bound: b,
        ..base.clone()
    };
    Ok(Bounds {
        usage: with(row_bound(c, &USAGE_ROWS, cond)?),
        opened: with(opened_bound(c, cond)?),
        nodes: with(trash_bound(c, TrashTable::Nodes, cond)?),
        entries: with(trash_bound(c, TrashTable::Entries, cond)?),
        vault: with(trash_bound(c, TrashTable::Vault, cond)?),
    })
}

/// Предпросмотр очистки базы пользователя `owner`: сколько удалит [`purge`] по видам `kinds`
/// (аудит — [`purge_audit_preview`]); база не меняется.
pub async fn purge_preview(
    db: &Db,
    owner: Id,
    kinds: &[PurgeKind],
    cond: PurgeCond,
) -> Result<PurgeCounts, StoreError> {
    let kinds = kinds.to_vec();
    db.read(move |c| {
        let base = Args::new(owner, cond);
        let b = bounds(c, &base, cond)?;
        let mut out = PurgeCounts::default();
        for k in kinds {
            match k {
                PurgeKind::Revisions => {
                    out.revisions = count(c, &rev_count_sql(&NODE_REVS, cond), &base)?
                }
                PurgeKind::EntryRevisions => {
                    out.entry_revisions = count(c, &rev_count_sql(&ENTRY_REVS, cond), &base)?
                }
                PurgeKind::VaultRevisions => {
                    out.vault_revisions = count(c, &rev_count_sql(&VAULT_REVS, cond), &base)?
                }
                PurgeKind::Usage => {
                    out.usage = rows_count(c, &USAGE_ROWS, &b.usage, cond)?;
                    out.usage_opened = opened_count(c, &b.opened, cond)?;
                }
                PurgeKind::Trash => {
                    out.trash_nodes = trash_count(c, TrashTable::Nodes, &b.nodes, cond)?;
                    out.trash_entries = trash_count(c, TrashTable::Entries, &b.entries, cond)?;
                    out.trash_vault = trash_count(c, TrashTable::Vault, &b.vault, cond)?;
                }
                PurgeKind::Audit => {}
            }
        }
        Ok(out)
    })
    .await
}

/// Очистка базы пользователя `owner` по видам `kinds` (аудит — [`purge_audit`]) пачками; `done`
/// растёт по мере удаления (при ошибке в нём — уже удалённое), `progress` — сумма строк версий и
/// счётчиков и объектов корзины (для опроса страницы). `blobs` — блобы этого пользователя.
pub async fn purge(
    db: &Db,
    owner: Id,
    kinds: &[PurgeKind],
    cond: PurgeCond,
    blobs: &BlobStore,
    done: &mut PurgeCounts,
    progress: &AtomicU64,
) -> Result<(), StoreError> {
    let base = Args::new(owner, cond);
    let mut kinds = kinds.to_vec();
    kinds.sort();
    kinds.dedup();
    // границы «N последних» — один раз, до первой пачки (см. модуль)
    let b = {
        let base = base.clone();
        db.read(move |c| bounds(c, &base, cond)).await?
    };
    for k in kinds {
        match k {
            PurgeKind::Revisions => {
                done.revisions += purge_revs(db, &NODE_REVS, &base, cond, progress).await?
            }
            PurgeKind::EntryRevisions => {
                done.entry_revisions += purge_revs(db, &ENTRY_REVS, &base, cond, progress).await?
            }
            PurgeKind::VaultRevisions => {
                done.vault_revisions += purge_revs(db, &VAULT_REVS, &base, cond, progress).await?
            }
            PurgeKind::Usage => {
                done.usage += purge_rows(db, &USAGE_ROWS, &b.usage, cond, progress).await?;
                done.usage_opened += purge_opened(db, &b.opened, cond, progress).await?;
            }
            PurgeKind::Trash => {
                done.trash_nodes +=
                    purge_trash(db, TrashTable::Nodes, &b.nodes, cond, blobs, progress).await?;
                done.trash_entries +=
                    purge_trash(db, TrashTable::Entries, &b.entries, cond, blobs, progress).await?;
                done.trash_vault +=
                    purge_trash(db, TrashTable::Vault, &b.vault, cond, blobs, progress).await?;
            }
            PurgeKind::Audit => {}
        }
    }
    Ok(())
}

/// Предпросмотр очистки журнала аудита `system.db` (строки `admin.purge` не в счёт).
pub async fn purge_audit_preview(sys: &SystemStore, cond: PurgeCond) -> Result<u64, StoreError> {
    sys.db
        .read(move |c| {
            let a = Args {
                bound: row_bound(c, &AUDIT_ROWS, cond)?,
                ..Args::system(cond)
            };
            rows_count(c, &AUDIT_ROWS, &a, cond)
        })
        .await
}

/// Очистка журнала аудита `system.db` пачками; строк удалено. Строки `admin.purge` остаются.
pub async fn purge_audit(
    sys: &SystemStore,
    cond: PurgeCond,
    progress: &AtomicU64,
) -> Result<u64, StoreError> {
    let a = sys
        .db
        .read(move |c| {
            Ok(Args {
                bound: row_bound(c, &AUDIT_ROWS, cond)?,
                ..Args::system(cond)
            })
        })
        .await?;
    purge_rows(&sys.db, &AUDIT_ROWS, &a, cond, progress).await
}
