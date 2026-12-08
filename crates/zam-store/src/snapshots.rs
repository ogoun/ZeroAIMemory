//! Снимок сессии (`session_snapshots`, спецификация M6 §8а, миграция 0025).
//!
//! - Один снимок на сессию базы пользователя: [`put_snapshot`] заменяет прежний целиком. Сессия
//!   должна существовать (внешний ключ на `sessions(id)`): её регистрирует явная сессия запроса.
//! - `data` — JSON нейтрального снимка [`SnapshotData`] после маскировки клиентом; размер `bytes`
//!   и полноту `status` присылает клиент, предел размера проверяет сервер.
//! - Удаление: вместе с сессией ([`crate::gc_sessions`], каскада нет) и по сроку
//!   `snapshot.keep_days` ([`gc_snapshots`], воркер обслуживания).
//! - Показ «последнего известного состояния» (§8а, задача 17c): кандидаты — последние снимки
//!   других **оборванных** сессий решения, до трёх свежих (M8.10 §7 п. 5, [`digest_snapshots`];
//!   с шагами посредника памяти M9.1 §8.4 — и сессии только с шагами, [`digest_candidates`]),
//!   запись в память другой сессией после снимка ([`writes_after`]), задачи сессии снимка
//!   ([`snapshot_tasks`], по `task_id` снимка — [`snapshot_task`]); моменты снимков списка сессий
//!   — [`snapshot_times`].
//! - Задача снимка `task_id` (M7.6 §9.4) — захваченная сессией задача `in_progress`/`blocked`,
//!   свежая по ревизии ([`session_claimed_task`]): её пишет сервер при `PUT`; захвата нет —
//!   остаётся задача хранимого снимка (M8.10 §7 п. 3, [`put_snapshot`]).
//! - Передача дел (M8.5 §3 п. 1, раздел «Прошлая работа» дайджеста): недавние сессии решения со
//!   снимками ([`handoff_sessions`]) и записи, которые они писали ([`session_records`]).
//! - Итог субагента (M8.8 §2.3): снимок дочерней сессии `<родитель>:<agent_id>` с полем
//!   `data.subagent` (JSON-объект); итог запасного пути (`source: post_tool`) итог `SubagentStop`
//!   не заменяет ([`put_snapshot`]). Свежие итоги прямых субагентов нескольких сессий — по квоте на
//!   родителя ([`subagent_handoff`], раздел «Прошлая работа»); итоги всех потомков одной сессии —
//!   [`subagent_snapshots`] (страница сессии WebUI, цель `s:` у `memory_read`).
use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde::Serialize;
use zam_core::Id;
use zam_core::snapshot::{SnapStatus, SnapTrigger, SnapshotData};

use crate::sessions::{SESSION_COLS, Session, session_row};
use crate::time::{conv_err, fmt_ts, ser_ts, ts_at, ts_opt};
use crate::{Db, StoreError};

/// Строка `session_snapshots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotRow {
    pub session_id: String,
    #[serde(serialize_with = "ser_ts")]
    pub taken_at: Timestamp,
    pub trigger: SnapTrigger,
    pub agent: Option<String>,
    pub status: SnapStatus,
    /// Пропущено строк журнала (не разобраны или вне предела).
    pub skipped: u32,
    /// Размер снимка после маскировки, байт.
    pub bytes: u32,
    pub data: SnapshotData,
}

/// Ошибка разбора столбца `i`.
fn corrupt(i: usize, what: String) -> rusqlite::Error {
    conv_err(i, StoreError::Corrupt(what))
}

fn snapshot_row(r: &rusqlite::Row) -> rusqlite::Result<SnapshotRow> {
    snapshot_row_at(r, 0)
}

/// Строка снимка из столбцов `o..o + 8` (`session_id, taken_at, trigger_kind, agent, status,
/// skipped, bytes, data`).
fn snapshot_row_at(r: &rusqlite::Row, o: usize) -> rusqlite::Result<SnapshotRow> {
    let trigger: String = r.get(o + 2)?;
    let status: String = r.get(o + 4)?;
    let data: String = r.get(o + 7)?;
    Ok(SnapshotRow {
        session_id: r.get(o)?,
        taken_at: ts_at(r, o + 1)?,
        trigger: SnapTrigger::parse(&trigger)
            .ok_or_else(|| corrupt(o + 2, format!("повод снимка «{trigger}»")))?,
        agent: r.get(o + 3)?,
        status: SnapStatus::parse(&status)
            .ok_or_else(|| corrupt(o + 4, format!("полнота снимка «{status}»")))?,
        skipped: r.get(o + 5)?,
        bytes: r.get(o + 6)?,
        data: serde_json::from_str(&data)
            .map_err(|e| corrupt(o + 7, format!("данные снимка: {e}")))?,
    })
}

/// Записывает снимок сессии, заменяя прежний, если тот не новее (`taken_at`): опоздавший старый
/// снимок (очередь клиента) новый не затирает — тогда `false`. Итог субагента запасного пути
/// (`data.subagent.source = post_tool`, только ответ инструмента делегирования) не заменяет итог
/// `SubagentStop` (журнал субагента; M8.8) и более новым — тоже `false`: у Kimi Code оба приходят
/// почти одновременно. Сессии нет — [`StoreError::NotFound`].
///
/// **Липкий `task_id`** (M8.10 §7 п. 3): нет его в новом снимке (захвата сейчас нет — снят или
/// перехвачен) — в той же транзакции берётся `task_id` хранимого снимка этой сессии; `bytes`
/// растёт на длину добавленного поля.
pub async fn put_snapshot(db: &Db, row: &SnapshotRow) -> Result<bool, StoreError> {
    let encode = |d: &SnapshotData| {
        serde_json::to_string(d).map_err(|e| StoreError::BadInput(format!("данные снимка: {e}")))
    };
    let mut data = encode(&row.data)?;
    let mut row = row.clone();
    db.write(move |t| {
        let exists = t
            .query_row(
                "SELECT 1 FROM sessions WHERE id = ?1",
                [&row.session_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Err(StoreError::NotFound);
        }
        if row.data.task_id.is_none() {
            let kept: Option<String> = t
                .query_row(
                    "SELECT json_extract(data, '$.task_id') FROM session_snapshots
                     WHERE session_id = ?1",
                    [&row.session_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(id) = kept.and_then(|s| s.parse::<Id>().ok()) {
                row.data.task_id = Some(id);
                let with = encode(&row.data)?;
                let grown = u32::try_from(with.len().saturating_sub(data.len())).unwrap_or(0);
                row.bytes = row.bytes.saturating_add(grown);
                data = with;
            }
        }
        let n = t.execute(
            "INSERT INTO session_snapshots (session_id, taken_at, trigger_kind, agent, status,
                                            skipped, bytes, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (session_id) DO UPDATE SET
               taken_at = excluded.taken_at, trigger_kind = excluded.trigger_kind,
               agent = excluded.agent, status = excluded.status, skipped = excluded.skipped,
               bytes = excluded.bytes, data = excluded.data
             WHERE excluded.taken_at >= session_snapshots.taken_at
               AND NOT (json_extract(excluded.data, '$.subagent.source') IS 'post_tool'
                        AND json_extract(session_snapshots.data, '$.subagent.source')
                            IS 'subagent_stop')",
            params![
                row.session_id,
                fmt_ts(row.taken_at),
                row.trigger.as_str(),
                row.agent,
                row.status.as_str(),
                row.skipped,
                row.bytes,
                data
            ],
        )?;
        Ok(n > 0)
    })
    .await
}

/// Снимок сессии; нет — `None`.
pub async fn get_snapshot(db: &Db, session: &str) -> Result<Option<SnapshotRow>, StoreError> {
    let session = session.to_string();
    db.read(move |c| {
        Ok(c.query_row(
            "SELECT session_id, taken_at, trigger_kind, agent, status, skipped, bytes, data
             FROM session_snapshots WHERE session_id = ?1",
            [session],
            snapshot_row,
        )
        .optional()?)
    })
    .await
}

/// Удаляет снимки, снятые раньше `cutoff` (срок `snapshot.keep_days`); число удалённых.
pub async fn gc_snapshots(db: &Db, cutoff: Timestamp) -> Result<u64, StoreError> {
    let cutoff = fmt_ts(cutoff);
    db.write(move |t| {
        let n = t.execute(
            "DELETE FROM session_snapshots WHERE taken_at < ?1",
            [cutoff],
        )?;
        Ok(n as u64)
    })
    .await
}

/// Кандидаты раздела «Последнее известное состояние» (M8.10 §7 п. 5): снимки **незавершённых**
/// сессий решения `solution` кроме `except`, снятые не раньше `since`, свежие первыми (по
/// `taken_at`, затем по id сессии — порядок однозначен), до `limit`. Показ проверяет их по
/// очереди: живая последняя сессия не скрывает раздел о более ранней оборванной. История снимков
/// внутри сессии не хранится — у сессии один снимок.
///
/// Завершённая сессия (§8а, решение владельца 2026-11-10: в дайджесте — только оборванные) не
/// выбирается вовсе, поэтому её снимок не заслоняет более ранний снимок оборванной. Завершена —
/// значит есть `ended_at` **или** последний снимок снят на `SessionEnd` (`session_end`): агент
/// сообщил о конце сессии, даже если отметка `ended_at` до сервера не дошла (сервер был
/// недоступен, снимок пришёл позже из очереди клиента). Сессии субагентов (`parent_id`) не
/// выбираются: их снимок — итог субагента (M8.8), отметки конца у них нет, и без отбора он
/// выходил «последним известным состоянием» оборванной работы человека.
pub async fn digest_snapshots(
    db: &Db,
    solution: &str,
    except: Option<&str>,
    since: Timestamp,
    limit: usize,
) -> Result<Vec<SnapshotRow>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (solution, except, since, limit) = (
        solution.to_string(),
        except.unwrap_or_default().to_string(),
        fmt_ts(since),
        i64::try_from(limit).unwrap_or(i64::MAX),
    );
    db.read(move |c| {
        let mut st = c.prepare(
            "SELECT p.session_id, p.taken_at, p.trigger_kind, p.agent, p.status, p.skipped,
                    p.bytes, p.data
             FROM session_snapshots p JOIN sessions s ON s.id = p.session_id
             WHERE s.solution_guid = ?1 AND p.session_id <> ?2 AND p.taken_at >= ?3
               AND s.ended_at IS NULL AND p.trigger_kind <> ?4 AND s.parent_id IS NULL
             ORDER BY p.taken_at DESC, p.session_id DESC LIMIT ?5",
        )?;
        let rows = st.query_map(
            params![
                solution,
                except,
                since,
                SnapTrigger::SessionEnd.as_str(),
                limit
            ],
            snapshot_row,
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Кандидат раздела «Последнее известное состояние» (M9.1 §8.4): сессия, её снимок хука и начало
/// последнего шага посредника с содержимым.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestCandidate {
    pub session_id: String,
    /// Снимок хука сессии (не `session_end`); нет — `None`.
    pub snapshot: Option<SnapshotRow>,
    /// Начало последнего по номеру шага классов `main`/`subagent`; шагов нет — `None`.
    pub last_step_at: Option<Timestamp>,
}

/// Кандидаты раздела дайджеста (M9.1 §8.4): как [`digest_snapshots`], но сессия входит и по шагам
/// посредника памяти — без снимка хука. Отбор сессий тот же (решение `solution`, не `except`, не
/// завершённая: без `ended_at` и без снимка `session_end`, не субагент); момент кандидата —
/// поздний из `taken_at` снимка и начала последнего шага ([`DigestCandidate::last_step_at`]),
/// один из них — не раньше `since`; свежие первыми, затем по id сессии, до `limit`. Без шагов
/// выбор и порядок — как у [`digest_snapshots`]: число запросов показа не растёт.
///
/// Последний шаг — по номеру (первичный ключ `(session_id, seq)`, чтение с конца до первого шага
/// с содержимым), а не по времени **[решение исполнителя M9.1]**: перенумерованный шаг почти
/// всегда и самый поздний, а перебора всех шагов сессии нет.
pub async fn digest_candidates(
    db: &Db,
    solution: &str,
    except: Option<&str>,
    since: Timestamp,
    limit: usize,
) -> Result<Vec<DigestCandidate>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (solution, except, since, limit) = (
        solution.to_string(),
        except.unwrap_or_default().to_string(),
        fmt_ts(since),
        i64::try_from(limit).unwrap_or(i64::MAX),
    );
    db.read(move |c| {
        let mut st = c.prepare(
            "SELECT sid, p_sid, taken_at, trigger_kind, agent, status, skipped, bytes, data,
                    last_step
             FROM (SELECT s.id AS sid, p.session_id AS p_sid, p.taken_at AS taken_at,
                          p.trigger_kind AS trigger_kind, p.agent AS agent, p.status AS status,
                          p.skipped AS skipped, p.bytes AS bytes, p.data AS data,
                          (SELECT t.started_at FROM session_steps t
                           WHERE t.session_id = s.id AND t.class IN ('main', 'subagent')
                           ORDER BY t.seq DESC LIMIT 1) AS last_step
                   FROM sessions s LEFT JOIN session_snapshots p ON p.session_id = s.id
                   WHERE s.solution_guid = ?1 AND s.id <> ?2 AND s.ended_at IS NULL
                     AND s.parent_id IS NULL
                     AND (p.trigger_kind IS NULL OR p.trigger_kind <> ?4))
             WHERE taken_at >= ?3 OR last_step >= ?3
             ORDER BY max(coalesce(taken_at, ''), coalesce(last_step, '')) DESC, sid DESC
             LIMIT ?5",
        )?;
        let rows = st.query_map(
            params![
                solution,
                except,
                since,
                SnapTrigger::SessionEnd.as_str(),
                limit
            ],
            |r| {
                let snapshot = match r.get::<_, Option<String>>(1)? {
                    Some(_) => Some(snapshot_row_at(r, 1)?),
                    None => None,
                };
                Ok(DigestCandidate {
                    session_id: r.get(0)?,
                    snapshot,
                    last_step_at: ts_opt(r, 9)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Писала ли в память после `after` другая сессия решения `solution` — не `session` и не её
/// потомок любой глубины по `parent_id` (субагенты и их субагенты, как [`crate::tree_last_seen`];
/// M8.10, наблюдение рецензии T11): `memory_writes > 0` и `last_seen_at > after` (§8а, признак
/// (а)). Самоссылка и цикл `parent_id` не зацикливают (`UNION`).
pub async fn writes_after(
    db: &Db,
    solution: &str,
    session: &str,
    after: Timestamp,
) -> Result<bool, StoreError> {
    let (solution, session, after) = (solution.to_string(), session.to_string(), fmt_ts(after));
    db.read(move |c| {
        Ok(c.query_row(
            "WITH RECURSIVE tree(id) AS (
               SELECT ?2
               UNION
               SELECT s.id FROM sessions s JOIN tree t ON s.parent_id = t.id
             )
             SELECT 1 FROM sessions
             WHERE solution_guid = ?1 AND id NOT IN (SELECT id FROM tree)
               AND memory_writes > 0 AND last_seen_at > ?3
             LIMIT 1",
            params![solution, session, after],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
    })
    .await
}

/// Задача сессии снимка (§8а): захваченная сессией (любой срок захвата) или с её ревизией, в
/// любом статусе — закрытая после снимка задача тоже признак того, что работа продолжилась.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapTask {
    pub id: Id,
    /// Статус задачи (`open`, `in_progress`, `blocked`, `done`, …).
    pub status: String,
    /// Последняя ревизия задачи — любой сессии и без сессии (WebUI): ревизия другой сессии
    /// после снимка (§8а, признак (б)) — частный случай «задача обновлялась после снимка».
    pub last_rev_at: Option<Timestamp>,
    /// Действующий захват (`until > now`) другой сессией.
    pub claimed_by_other: bool,
}

/// Задачи сессии `session` пространств `spaces` ([`SnapTask`]), недавно менявшиеся первыми, до
/// `limit`; `now` — для действующего захвата.
pub async fn snapshot_tasks(
    db: &Db,
    spaces: &[Id],
    session: &str,
    now: Timestamp,
    limit: usize,
) -> Result<Vec<SnapTask>, StoreError> {
    snap_tasks_where(
        db,
        spaces,
        session,
        now,
        "(json_extract(e.data, '$.claimed_by.session') = ?{s}
          OR EXISTS (SELECT 1 FROM entry_revisions r
                     WHERE r.entry_id = e.id AND r.session_id = ?{s}))
         ORDER BY e.updated_at DESC, e.id DESC
         LIMIT ?{x}",
        limit.to_string(),
    )
    .await
}

/// Задача `id` пространств `spaces` в виде [`SnapTask`] для сессии снимка `session` (M7.6 §9.4,
/// задача снимка `task_id`, которую не нашёл [`snapshot_tasks`]: захват снят или перехвачен);
/// нет такой живой задачи — `None`.
pub async fn snapshot_task(
    db: &Db,
    spaces: &[Id],
    id: Id,
    session: &str,
    now: Timestamp,
) -> Result<Option<SnapTask>, StoreError> {
    Ok(
        snap_tasks_where(db, spaces, session, now, "e.id = ?{x}", id.to_string())
            .await?
            .into_iter()
            .next(),
    )
}

/// Общий запрос [`snapshot_tasks`] и [`snapshot_task`]: `tail` — отбор, порядок и предел после
/// общих условий (`?{s}` — сессия, `?{x}` — значение `x`: предел или id задачи).
async fn snap_tasks_where(
    db: &Db,
    spaces: &[Id],
    session: &str,
    now: Timestamp,
    tail: &str,
    x: String,
) -> Result<Vec<SnapTask>, StoreError> {
    if spaces.is_empty() {
        return Ok(Vec::new());
    }
    let n = spaces.len();
    let mut args: Vec<String> = spaces.iter().map(ToString::to_string).collect();
    args.push(session.to_string());
    args.push(fmt_ts(now));
    args.push(x);
    let tail = tail
        .replace("?{s}", &format!("?{}", n + 1))
        .replace("?{x}", &format!("?{}", n + 3));
    let sql = format!(
        "SELECT e.id, e.status,
                (SELECT max(ts) FROM entry_revisions r WHERE r.entry_id = e.id),
                coalesce(json_extract(e.data, '$.claimed_by.session'), '') <> ?{s}
                  AND json_extract(e.data, '$.claimed_by.until') > ?{now}
         FROM entries e INDEXED BY entries_feed
         WHERE e.space_id IN ({list}) AND e.kind = 'task' AND e.deleted_at IS NULL
           AND {tail}",
        list = crate::questions::in_list(n),
        s = n + 1,
        now = n + 2,
    );
    db.read(move |c| {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(SnapTask {
                id: r.get(0)?,
                status: r.get(1)?,
                last_rev_at: ts_opt(r, 2)?,
                claimed_by_other: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Задача, захваченная сессией `session` (любой срок захвата) в пространствах `spaces`, со
/// статусом `in_progress` или `blocked` — свежая по ревизии (затем по id): `task_id` снимка,
/// который сервер пишет при `PUT` (M7.6 §9.4). Id задачи и момент её последней ревизии (для
/// выбора среди баз); нет — `None`.
pub async fn session_claimed_task(
    db: &Db,
    spaces: &[Id],
    session: &str,
) -> Result<Option<(Id, Option<Timestamp>)>, StoreError> {
    if spaces.is_empty() {
        return Ok(None);
    }
    let n = spaces.len();
    let mut args: Vec<String> = spaces.iter().map(ToString::to_string).collect();
    args.push(session.to_string());
    let sql = format!(
        "SELECT e.id, (SELECT max(ts) FROM entry_revisions r WHERE r.entry_id = e.id) AS rev
         FROM entries e INDEXED BY entries_feed
         WHERE e.space_id IN ({list}) AND e.kind = 'task' AND e.deleted_at IS NULL
           AND e.status IN ('in_progress', 'blocked')
           AND json_extract(e.data, '$.claimed_by.session') = ?{s}
         ORDER BY rev DESC, e.id DESC
         LIMIT 1",
        list = crate::questions::in_list(n),
        s = n + 1,
    );
    db.read(move |c| {
        Ok(c.query_row(&sql, params_from_iter(args), |r| {
            Ok((r.get(0)?, ts_opt(r, 1)?))
        })
        .optional()?)
    })
    .await
}

/// Сессия передачи дел (M8.5 §3 п. 1, раздел «Прошлая работа» дайджеста): сессия решения
/// (не субагент) и её снимок, если он есть.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffSession {
    pub id: String,
    pub agent: Option<String>,
    pub started_at: Timestamp,
    pub last_seen_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub snapshot: Option<SnapshotRow>,
}

/// Сессии решения `solution` базы пользователя, обращавшиеся не раньше `since`, — без сессий
/// субагентов (их работа — часть работы родителя): свежие первыми (`last_seen_at`, затем id —
/// порядок однозначен), до `limit`, каждая со своим снимком (M8.5 §3 п. 1).
pub async fn handoff_sessions(
    db: &Db,
    solution: &str,
    since: Timestamp,
    limit: usize,
) -> Result<Vec<HandoffSession>, StoreError> {
    let (solution, since, limit) = (solution.to_string(), fmt_ts(since), limit as i64);
    db.read(move |c| {
        let mut st = c.prepare(
            "SELECT s.id, s.agent, s.started_at, s.last_seen_at, s.ended_at,
                    p.session_id, p.taken_at, p.trigger_kind, p.agent, p.status, p.skipped,
                    p.bytes, p.data
             FROM sessions s LEFT JOIN session_snapshots p ON p.session_id = s.id
             WHERE s.solution_guid = ?1 AND s.parent_id IS NULL AND s.last_seen_at >= ?2
             ORDER BY s.last_seen_at DESC, s.id DESC
             LIMIT ?3",
        )?;
        let rows = st.query_map(params![solution, since, limit], |r| {
            let has_snap = r.get::<_, Option<String>>(5)?.is_some();
            Ok(HandoffSession {
                id: r.get(0)?,
                agent: r.get(1)?,
                started_at: ts_at(r, 2)?,
                last_seen_at: ts_at(r, 3)?,
                ended_at: ts_opt(r, 4)?,
                snapshot: if has_snap {
                    Some(snapshot_row_at(r, 5)?)
                } else {
                    None
                },
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Запись памяти, которую писала сессия передачи дел (M8.5 §3 п. 1): `changelog`, `insight` или
/// `task` с ревизией этой сессии.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: Id,
    /// Вид записи (`changelog`, `insight`, `task`).
    pub kind: String,
    pub title: String,
    /// Статус записи (у задачи — ход работы, у insight — жизненный цикл).
    pub status: Option<String>,
    /// `data.kind` (у insight — `gotcha`, `failure`, `decision`, …).
    pub data_kind: Option<String>,
    /// Сессия ревизий.
    pub session: String,
    /// Запись создана этой сессией (её первая ревизия), а не только правилась.
    pub created: bool,
    /// Последняя ревизия этой сессии.
    pub at: Timestamp,
}

/// Виды записей «итога» сессии в разделе «Прошлая работа».
pub const SESSION_RECORD_KINDS: [&str; 3] = ["changelog", "insight", "task"];

/// Записи пространств `spaces` видов [`SESSION_RECORD_KINDS`], у которых есть ревизии сессий
/// `sessions` не раньше `since`: по паре (запись, сессия) — последняя ревизия, создана ли запись
/// этой сессией; свежие первыми, до `limit`. Отбор по индексу `entries_feed` и
/// `updated_at >= since` (запись, правленная в окне, правлена позже `since`).
pub async fn session_records(
    db: &Db,
    spaces: &[Id],
    sessions: &[String],
    since: Timestamp,
    limit: usize,
) -> Result<Vec<SessionRecord>, StoreError> {
    if spaces.is_empty() || sessions.is_empty() {
        return Ok(Vec::new());
    }
    let (n, m) = (spaces.len(), sessions.len());
    let mut args: Vec<String> = spaces.iter().map(ToString::to_string).collect();
    args.extend(sessions.iter().cloned());
    let since = fmt_ts(since);
    args.push(since);
    args.push(limit.to_string());
    let kinds = SESSION_RECORD_KINDS
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let list = |from: usize, len: usize| {
        (from..from + len)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let sql = format!(
        "SELECT e.id, e.kind, e.title, e.status, json_extract(e.data, '$.kind'), r.session_id,
                min(r.rev) = 1, max(r.ts) AS at
         FROM entries e INDEXED BY entries_feed
              JOIN entry_revisions r ON r.entry_id = e.id
         WHERE e.space_id IN ({spaces}) AND e.kind IN ({kinds}) AND e.deleted_at IS NULL
           AND e.updated_at >= ?{since} AND r.session_id IN ({sessions}) AND r.ts >= ?{since}
         GROUP BY e.id, r.session_id
         ORDER BY at DESC, e.id DESC
         LIMIT ?{limit}",
        spaces = list(1, n),
        sessions = list(n + 1, m),
        since = n + m + 1,
        limit = n + m + 2,
    );
    db.read(move |c| {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok(SessionRecord {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                status: r.get(3)?,
                data_kind: r.get(4)?,
                session: r.get(5)?,
                created: r.get::<_, Option<bool>>(6)?.unwrap_or(false),
                at: ts_at(r, 7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Итог субагента (M8.8 §2.3): сессия субагента и её снимок, в `data` которого есть `subagent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentSnapshot {
    /// Сессия субагента (`parent_id` — сессия-родитель).
    pub session: Session,
    pub snapshot: SnapshotRow,
}

/// Столбцы [`SESSION_COLS`] с префиксом таблицы `p` (в соединении со снимками совпадают имена
/// `agent`).
fn session_cols_of(p: &str) -> String {
    SESSION_COLS
        .split(',')
        .map(|c| format!("{p}.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Столбцы снимка в порядке [`snapshot_row_at`].
const SNAPSHOT_COLS: &str =
    "p.session_id, p.taken_at, p.trigger_kind, p.agent, p.status, p.skipped, p.bytes, p.data";

/// Снимок с итогом субагента: `data.subagent` — объект.
const HAS_SUBAGENT: &str = "json_type(p.data, '$.subagent') = 'object'";

/// Строка [`SubagentSnapshot`]: столбцы сессии ([`session_cols_of`]), затем снимка.
fn subagent_row(r: &rusqlite::Row) -> rusqlite::Result<SubagentSnapshot> {
    let n = SESSION_COLS.split(',').count();
    Ok(SubagentSnapshot {
        session: session_row(r)?,
        snapshot: snapshot_row_at(r, n)?,
    })
}

/// Итоги прямых субагентов сессий `parents` (дочерние сессии по `parent_id`, без самоссылки) —
/// снимки с `data.subagent`; на каждого родителя — до `per_parent` свежих (по `taken_at`, затем по
/// id — порядок однозначен). Порядок ответа — по родителю, внутри — свежие первыми (M8.8 §4).
pub async fn subagent_handoff(
    db: &Db,
    parents: &[String],
    per_parent: usize,
) -> Result<Vec<SubagentSnapshot>, StoreError> {
    if parents.is_empty() || per_parent == 0 {
        return Ok(Vec::new());
    }
    let args: Vec<String> = parents.to_vec();
    // квота — числом в тексте запроса: параметр-строка сравнивался бы с рангом как TEXT (в SQLite
    // целое всегда меньше текста)
    let per_parent = i64::try_from(per_parent).unwrap_or(i64::MAX);
    // ранг — оконной функцией по родителю: квота каждого родителя одним запросом (частичный
    // индекс `sessions_parent` берёт `parent_id IN (…)`)
    let sql = format!(
        "WITH ranked AS (
           SELECT s.id AS sid,
                  row_number() OVER (PARTITION BY s.parent_id
                                     ORDER BY p.taken_at DESC, p.session_id DESC) AS rn
           FROM sessions s JOIN session_snapshots p ON p.session_id = s.id
           WHERE s.parent_id IN ({list}) AND s.id <> s.parent_id AND {HAS_SUBAGENT}
         )
         SELECT {cols}, {SNAPSHOT_COLS}
         FROM ranked r JOIN sessions s ON s.id = r.sid
              JOIN session_snapshots p ON p.session_id = s.id
         WHERE r.rn <= {per_parent}
         ORDER BY s.parent_id, p.taken_at DESC, p.session_id DESC",
        list = crate::questions::in_list(args.len()),
        cols = session_cols_of("s"),
    );
    db.read(move |c| {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(args), subagent_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Итоги субагентов сессии `root` — всех её потомков по `parent_id` (субагенты и их субагенты, как
/// `GET /sessions?parent=`; без самой сессии, самоссылка и цикл не зацикливают), только снимки с
/// `data.subagent`; свежие первыми (по `taken_at`, затем по id), до `limit` (M8.8 §6, цель `s:`).
pub async fn subagent_snapshots(
    db: &Db,
    root: &str,
    limit: usize,
) -> Result<Vec<SubagentSnapshot>, StoreError> {
    let (root, limit) = (root.to_string(), i64::try_from(limit).unwrap_or(i64::MAX));
    let sql = format!(
        "WITH RECURSIVE sub(id) AS (
           SELECT id FROM sessions WHERE parent_id = ?1
           UNION
           SELECT s.id FROM sessions s JOIN sub ON s.parent_id = sub.id
         )
         SELECT {cols}, {SNAPSHOT_COLS}
         FROM sessions s JOIN session_snapshots p ON p.session_id = s.id
         WHERE s.id IN (SELECT id FROM sub) AND s.id <> ?1 AND {HAS_SUBAGENT}
         ORDER BY p.taken_at DESC, p.session_id DESC
         LIMIT ?2",
        cols = session_cols_of("s"),
    );
    db.read(move |c| {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params![root, limit], subagent_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Моменты снимков сессий `ids` (у кого снимок есть).
pub async fn snapshot_times(
    db: &Db,
    ids: &[String],
) -> Result<HashMap<String, Timestamp>, StoreError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT session_id, taken_at FROM session_snapshots WHERE session_id IN ({})",
        crate::questions::in_list(ids.len())
    );
    let ids = ids.to_vec();
    db.read(move |c| {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params_from_iter(ids), |r| Ok((r.get(0)?, ts_at(r, 1)?)))?;
        Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionTouch, UserDbs, end_session, touch_session};

    /// Снимок сессии `id`, снятый в `at` (RFC 3339).
    fn snap(id: &str, at: &str) -> SnapshotRow {
        SnapshotRow {
            session_id: id.into(),
            taken_at: at.parse().unwrap(),
            trigger: SnapTrigger::Stop,
            agent: Some("claude".into()),
            status: SnapStatus::Complete,
            skipped: 0,
            bytes: 10,
            data: SnapshotData::default(),
        }
    }

    /// M8.10 §7 п. 5: кандидаты раздела снимка — свежие первыми (`taken_at`, при равенстве — id
    /// сессии по убыванию), не больше `limit` (3); своя сессия (`except`), завершённая, сессия
    /// субагента и снимок раньше `since` кандидатами не бывают.
    #[tokio::test]
    async fn digest_snapshots_order_limit_3() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/unit-tmp/zam-store-digest-snapshots");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = UserDbs::new(dir).get(Id::new()).await.unwrap();
        let guid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e17";
        for (id, parent) in [
            ("A", None),
            ("B", None),
            ("C", None),
            ("D", None),
            ("E", None),
            ("F", None),
            ("own", None),
            ("A:sub", Some("A")),
        ] {
            let s = SessionTouch {
                id: id.into(),
                solution_guid: Some(guid.parse().unwrap()),
                parent_id: parent.map(str::to_string),
                ..SessionTouch::default()
            };
            touch_session(&db, &s).await.unwrap();
        }
        for (id, at) in [
            ("A", "2026-11-05T09:00:00Z"),
            ("B", "2026-11-05T10:00:00Z"),
            ("C", "2026-11-05T10:00:00Z"),
            ("D", "2026-11-05T11:00:00Z"),
            ("E", "2026-11-05T08:00:00Z"),
            ("F", "2026-11-05T11:30:00Z"),
            ("own", "2026-11-05T12:00:00Z"),
            ("A:sub", "2026-11-05T12:30:00Z"),
        ] {
            assert!(put_snapshot(&db, &snap(id, at)).await.unwrap(), "{id}");
        }
        assert!(end_session(&db, "F", true, None).await.unwrap());
        let since: Timestamp = "2026-11-05T08:30:00Z".parse().unwrap();
        let pick = |limit: usize| {
            let db = db.clone();
            async move {
                digest_snapshots(&db, guid, Some("own"), since, limit)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|r| r.session_id)
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(pick(3).await, ["D", "C", "B"]);
        assert_eq!(pick(1).await, ["D"]);
        assert_eq!(pick(10).await, ["D", "C", "B", "A"]);
        assert!(pick(0).await.is_empty());
    }
}
