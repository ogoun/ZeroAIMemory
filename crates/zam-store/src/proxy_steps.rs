//! Шаги сессий посредника памяти, расход моделей по дням и последняя квота агентов (M9.1 §8.1,
//! §8.3; миграция 0028). Типы провода — `zam_core::proxy`.
//!
//! - `session_steps` — шаг сессии [`Step`] в базе пользователя запроса, ключ `(session_id, seq)`.
//!   Сессия должна быть (внешний ключ; нет — [`StoreError::NotFound`]). Запись — [`insert_steps`],
//!   чтение — [`list_steps`]; шаги удаляет [`crate::gc_sessions`] вместе с сессией;
//! - `model_usage_daily` — суммы запросов, ответов с кодом от 400 и расхода по дню UTC начала
//!   шага, агенту, модели (нет — `''`), классу и решению (`''` — «вне проекта»): шаги пишут их в
//!   той же транзакции ([`insert_steps`]), строки сессий вне проектов — [`add_usage_rows`];
//!   чтение по группам — [`usage_models`];
//! - `agent_quota` — последнее наблюдение квоты по агенту ([`quotas`]).
//!
//! **Время.** `started_at` шага — момент RFC 3339 (иначе [`StoreError::BadInput`]); хранится в
//! формате [`crate::time`] (UTC, шесть знаков долей) — как все `*_at` базы; день — дата UTC
//! **[решение исполнителя M9.1]**: порядок строк — хронологический, окно `group = session` берёт
//! индекс.
//!
//! **Повтор и занятый номер** ([`insert_steps`]) — по порядку для каждого шага пачки:
//! 1. в сессии уже есть **тот же шаг** — повтор (`duplicates`), не пишется: посредник шлёт пачку
//!    снова, если ответ сервера не дошёл. Тот же — совпадают `started_at`, агент, класс, режим,
//!    субагент, ключ хода, модель, длительность, код ответа, признаки `partial` и
//!    `history_reset` и шесть полей расхода; номер не сравнивается;
//! 2. номер свободен — шаг пишется со своим `seq`;
//! 3. номер занят другим шагом — шаг пишется с `seq = max(seq сессии) + 1` (`renumbered`; входят
//!    и в `accepted`) **[решение контроллера M9.1]**: после сбоя состояния сессии посредник
//!    начинает номера заново, при перезапуске пишут два процесса посредника, и отбросить такой шаг
//!    как повтор значило бы молча его потерять.
//!
//! Правило контроллера называет повтором занятый номер с тем же `started_at`; здесь повтор
//! узнаётся по шагу целиком и по всей сессии **[решение исполнителя M9.1]**: посредник пишет
//! `started_at` с точностью до секунды, и два разных запроса одной секунды с одним номером (два
//! процесса) иначе слились бы, а повтор пачки с перенумерованным шагом (его номер так и занят
//! прежним шагом) записал бы его второй раз и удвоил расход дня.
//!
//! Расход дня и квота — только у записанных шагов: повтор не считается.

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zam_core::proxy::{
    ProxyMode, Quota, RequestClass, Step, StepsBatch, Usage, UsageBatch, limits,
};

use crate::sessions::check_session_id;
use crate::time::fmt_ts;
use crate::{Db, StoreError};

/// Предел имени агента, модели и класса запроса, символов (как у полей сессии).
pub const NAME_MAX_CHARS: usize = 128;

/// Итог [`insert_steps`]; в JSON — ответ `POST /sessions/{id}/steps`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct StepsInsert {
    /// Записано шагов (с перенумерованными).
    pub accepted: u64,
    /// Повторов уже записанных шагов — не записаны.
    pub duplicates: u64,
    /// Записано с новым номером: свой номер был занят другим шагом (входят в `accepted`).
    pub renumbered: u64,
}

/// Группа сумм [`usage_models`]: `day` | `model` | `solution` | `session`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageGroup {
    /// По дню UTC (`yyyy-MM-dd`).
    #[default]
    Day,
    /// По модели (`''` — модель неизвестна).
    Model,
    /// По решению (`''` — «вне проекта»).
    Solution,
    /// По сессии — из шагов `session_steps`, а не из сумм дня.
    Session,
}

impl UsageGroup {
    /// Проводное имя.
    pub fn as_str(self) -> &'static str {
        match self {
            UsageGroup::Day => "day",
            UsageGroup::Model => "model",
            UsageGroup::Solution => "solution",
            UsageGroup::Session => "session",
        }
    }
}

/// Отбор [`usage_models`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageQuery {
    /// Первый день окна UTC, `yyyy-MM-dd` (включительно).
    pub from: String,
    /// Последний день окна UTC, `yyyy-MM-dd` (включительно).
    pub to: String,
    /// Только этот агент.
    pub agent: Option<String>,
    /// Только это решение (GUID); `Some("")` — «вне проекта». У `group = session` — решение сессии.
    pub solution: Option<String>,
    /// Группа сумм.
    pub group: UsageGroup,
}

/// Суммы одной группы и агента.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageAgg {
    /// Значение группы: день, модель, решение или id сессии.
    pub key: String,
    /// Агент.
    pub agent: String,
    /// Запросов.
    pub requests: u64,
    /// Ответов с кодом от 400.
    pub errors: u64,
    /// Суммарный расход.
    pub usage: Usage,
}

fn big(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn small(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// Имя агента, модели или класса: до [`NAME_MAX_CHARS`] символов без управляющих; `empty_ok` —
/// пустое допустимо (модель).
fn check_name(what: &str, v: &str, empty_ok: bool) -> Result<(), StoreError> {
    let bad = (!empty_ok && v.trim().is_empty())
        || v.chars().count() > NAME_MAX_CHARS
        || v.chars().any(char::is_control);
    if bad {
        let from = if empty_ok { 0 } else { 1 };
        return Err(StoreError::BadInput(format!(
            "{what}: от {from} до {NAME_MAX_CHARS} печатных символов"
        )));
    }
    Ok(())
}

/// День `yyyy-MM-dd` строго в этой записи.
fn parse_day(what: &str, s: &str) -> Result<Date, StoreError> {
    match s.parse::<Date>() {
        Ok(d) if d.to_string() == s => Ok(d),
        _ => Err(StoreError::BadInput(format!("{what}: день yyyy-MM-dd"))),
    }
}

/// Шаг, приведённый к виду хранения.
struct Prepared {
    /// `started_at` в формате [`crate::time`].
    started_at: String,
    /// День UTC начала шага.
    day: String,
    calls: String,
    quota: String,
}

/// Проверка шага `i` пачки и вид хранения.
fn prepare(i: usize, s: &Step) -> Result<Prepared, StoreError> {
    let bad = |m: &str| StoreError::BadInput(format!("steps[{i}].{m}"));
    i64::try_from(s.seq).map_err(|_| bad("seq: до 2^63 − 1"))?;
    check_name(&format!("steps[{i}].agent"), &s.agent, false)?;
    check_name(&format!("steps[{i}].class"), s.class.as_str(), false)?;
    check_name(
        &format!("steps[{i}].model"),
        s.model.as_deref().unwrap_or(""),
        true,
    )?;
    let at: Timestamp = s
        .started_at
        .trim()
        .parse()
        .map_err(|_| bad("started_at: момент RFC 3339"))?;
    // [решение контроллера M9.1] `calls` — JSON-массив `Call` как есть: `args` внутри — текст для
    // чтения (посредник пересобирает аргументы команд и режет их до 2 КиБ), не JSON
    let json = |e: serde_json::Error| StoreError::BadInput(format!("steps[{i}]: {e}"));
    Ok(Prepared {
        started_at: fmt_ts(at),
        day: at.to_zoned(TimeZone::UTC).date().to_string(),
        calls: serde_json::to_string(&s.calls).map_err(json)?,
        quota: serde_json::to_string(&s.quota).map_err(json)?,
    })
}

/// Тот же шаг в сессии (правило 1 модуля): номер любого совпавшего шага.
const SAME_STEP_SQL: &str = "SELECT seq FROM session_steps
     WHERE session_id = ?1 AND started_at = ?2 AND agent = ?3 AND class = ?4 AND mode = ?5
       AND sub_id IS ?6 AND turn_key IS ?7 AND model IS ?8 AND ms = ?9 AND status = ?10
       AND partial = ?11 AND history_reset = ?12 AND input_fresh = ?13 AND cache_read = ?14
       AND cache_write_5m = ?15 AND cache_write_1h = ?16 AND output = ?17 AND reasoning = ?18
     LIMIT 1";

const INSERT_STEP_SQL: &str = "INSERT INTO session_steps (session_id, seq, agent, class, mode,
       sub_id, turn_key, model, prompt, answer, started_at, ms, status, partial, history_reset,
       calls, quota, input_fresh, cache_read, cache_write_5m, cache_write_1h, output, reasoning)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
             ?19, ?20, ?21, ?22, ?23)";

/// Прибавка к суммам дня (`?6` запросов, `?7` ошибок, `?8..=?13` расход).
const DAILY_SQL: &str = "INSERT INTO model_usage_daily (day, agent, model, class, solution,
       requests, errors, input_fresh, cache_read, cache_write_5m, cache_write_1h, output,
       reasoning)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
     ON CONFLICT (day, agent, model, class, solution) DO UPDATE SET
       requests = requests + excluded.requests,
       errors = errors + excluded.errors,
       input_fresh = input_fresh + excluded.input_fresh,
       cache_read = cache_read + excluded.cache_read,
       cache_write_5m = cache_write_5m + excluded.cache_write_5m,
       cache_write_1h = cache_write_1h + excluded.cache_write_1h,
       output = output + excluded.output,
       reasoning = reasoning + excluded.reasoning";

/// Наблюдение квоты: старше хранимого — не заменяет его **[решение исполнителя M9.1]** (спул
/// посредника досылает старые шаги позже новых).
const QUOTA_SQL: &str = "INSERT INTO agent_quota (agent, at, quota) VALUES (?1, ?2, ?3)
     ON CONFLICT (agent) DO UPDATE SET at = excluded.at, quota = excluded.quota
     WHERE excluded.at >= agent_quota.at";

/// Пачка шагов сессии `session_id` (правило повтора и номера — в описании модуля); в той же
/// транзакции — суммы дня (`model_usage_daily`, решение `solution`, нет — `''`) и квота агента
/// (последний по `started_at` записанный шаг с непустой квотой). Шагов больше
/// [`limits::BATCH_MAX`], некорректное поле — [`StoreError::BadInput`]; сессии нет —
/// [`StoreError::NotFound`].
pub async fn insert_steps(
    db: &Db,
    session_id: &str,
    solution: Option<&str>,
    b: &StepsBatch,
) -> Result<StepsInsert, StoreError> {
    check_session_id(session_id)?;
    if b.steps.len() > limits::BATCH_MAX {
        return Err(StoreError::BadInput(format!(
            "steps: до {} шагов в пачке",
            limits::BATCH_MAX
        )));
    }
    let solution = solution.unwrap_or("").to_string();
    check_name("solution", &solution, true)?;
    let prepared = b
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| prepare(i, s))
        .collect::<Result<Vec<_>, _>>()?;
    if prepared.is_empty() {
        return Ok(StepsInsert::default());
    }
    let (id, steps) = (session_id.to_string(), b.steps.clone());
    db.write(move |t| insert_tx(t, &id, &solution, &steps, &prepared))
        .await
}

fn insert_tx(
    t: &Transaction,
    session: &str,
    solution: &str,
    steps: &[Step],
    prepared: &[Prepared],
) -> Result<StepsInsert, StoreError> {
    let exists: bool = t.query_row(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = ?1)",
        [session],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(StoreError::NotFound);
    }
    let mut max: i64 = t.query_row(
        "SELECT coalesce(max(seq), 0) FROM session_steps WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )?;
    let mut same = t.prepare_cached(SAME_STEP_SQL)?;
    let mut taken = t.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM session_steps WHERE session_id = ?1 AND seq = ?2)",
    )?;
    let mut insert = t.prepare_cached(INSERT_STEP_SQL)?;
    let mut daily = t.prepare_cached(DAILY_SQL)?;
    let mut out = StepsInsert::default();
    // агент → (момент, квота) последнего записанного шага пачки с квотой
    let mut quota: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for (s, p) in steps.iter().zip(prepared) {
        let u = &s.usage;
        let found: Option<i64> = same
            .query_row(
                params![
                    session,
                    p.started_at,
                    s.agent,
                    s.class.as_str(),
                    s.mode.as_str(),
                    s.sub_id,
                    s.turn_key,
                    s.model,
                    big(s.ms),
                    i64::from(s.status),
                    s.partial,
                    s.history_reset,
                    big(u.input_fresh),
                    big(u.cache_read),
                    big(u.cache_write_5m),
                    big(u.cache_write_1h),
                    big(u.output),
                    big(u.reasoning)
                ],
                |r| r.get(0),
            )
            .optional()?;
        if found.is_some() {
            out.duplicates += 1;
            continue;
        }
        let mut seq = big(s.seq);
        if taken.query_row(params![session, seq], |r| r.get::<_, bool>(0))? {
            // [решение контроллера M9.1] номер занят другим шагом — следующий номер сессии, а
            // не отказ: иначе шаг молча потерялся бы
            seq = max
                .checked_add(1)
                .ok_or_else(|| StoreError::BadInput("seq: номера сессии исчерпаны".into()))?;
            out.renumbered += 1;
        }
        insert.execute(params![
            session,
            seq,
            s.agent,
            s.class.as_str(),
            s.mode.as_str(),
            s.sub_id,
            s.turn_key,
            s.model,
            s.prompt,
            s.answer,
            p.started_at,
            big(s.ms),
            i64::from(s.status),
            s.partial,
            s.history_reset,
            p.calls,
            p.quota,
            big(u.input_fresh),
            big(u.cache_read),
            big(u.cache_write_5m),
            big(u.cache_write_1h),
            big(u.output),
            big(u.reasoning)
        ])?;
        max = max.max(seq);
        out.accepted += 1;
        daily.execute(params![
            p.day,
            s.agent,
            s.model.as_deref().unwrap_or(""),
            s.class.as_str(),
            solution,
            1_i64,
            i64::from(s.status >= 400),
            big(u.input_fresh),
            big(u.cache_read),
            big(u.cache_write_5m),
            big(u.cache_write_1h),
            big(u.output),
            big(u.reasoning)
        ])?;
        if !s.quota.is_empty()
            && quota
                .get(s.agent.as_str())
                .is_none_or(|(at, _)| p.started_at.as_str() >= *at)
        {
            quota.insert(s.agent.as_str(), (p.started_at.as_str(), p.quota.as_str()));
        }
    }
    let mut up = t.prepare_cached(QUOTA_SQL)?;
    for (agent, (at, q)) in quota {
        up.execute(params![agent, at, q])?;
    }
    Ok(out)
}

/// Строки расхода сессий «вне проекта» (`POST /usage/models`): прибавляются к суммам дня с
/// решением `''`. Некорректный день или имя — [`StoreError::BadInput`]. Число принятых строк.
pub async fn add_usage_rows(db: &Db, b: &UsageBatch) -> Result<u64, StoreError> {
    for (i, r) in b.rows.iter().enumerate() {
        parse_day(&format!("rows[{i}].day"), &r.day)?;
        check_name(&format!("rows[{i}].agent"), &r.agent, false)?;
        check_name(&format!("rows[{i}].model"), &r.model, true)?;
        check_name(&format!("rows[{i}].class"), r.class.as_str(), false)?;
    }
    if b.rows.is_empty() {
        return Ok(0);
    }
    let rows = b.rows.clone();
    db.write(move |t| {
        let mut st = t.prepare_cached(DAILY_SQL)?;
        for r in &rows {
            let u = &r.usage;
            st.execute(params![
                r.day,
                r.agent,
                r.model,
                r.class.as_str(),
                "",
                big(r.requests),
                big(r.errors),
                big(u.input_fresh),
                big(u.cache_read),
                big(u.cache_write_5m),
                big(u.cache_write_1h),
                big(u.output),
                big(u.reasoning)
            ])?;
        }
        Ok(rows.len() as u64)
    })
    .await
}

const STEP_COLS: &str = "seq, agent, class, mode, sub_id, turn_key, model, prompt, answer, \
                         started_at, ms, status, partial, history_reset, calls, quota, \
                         input_fresh, cache_read, cache_write_5m, cache_write_1h, output, \
                         reasoning";

/// JSON столбца `i`; не разбирается — ошибка преобразования столбца.
fn json_col<T: DeserializeOwned>(r: &rusqlite::Row, i: usize) -> rusqlite::Result<T> {
    let s: String = r.get(i)?;
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

/// [`Step`] из столбцов [`STEP_COLS`]. Режим, незнакомый этой версии, — `normal`.
fn step_row(r: &rusqlite::Row) -> rusqlite::Result<Step> {
    let n = |i: usize| -> rusqlite::Result<u64> { Ok(small(r.get(i)?)) };
    let class: String = r.get(2)?;
    let mode: String = r.get(3)?;
    Ok(Step {
        seq: n(0)?,
        agent: r.get(1)?,
        class: RequestClass::from_wire(&class),
        mode: ProxyMode::parse(&mode).unwrap_or_default(),
        sub_id: r.get(4)?,
        turn_key: r.get(5)?,
        model: r.get(6)?,
        prompt: r.get(7)?,
        answer: r.get(8)?,
        started_at: r.get(9)?,
        ms: n(10)?,
        status: u16::try_from(r.get::<_, i64>(11)?).unwrap_or(0),
        partial: r.get(12)?,
        history_reset: r.get(13)?,
        calls: json_col(r, 14)?,
        quota: json_col(r, 15)?,
        usage: Usage {
            input_fresh: n(16)?,
            cache_read: n(17)?,
            cache_write_5m: n(18)?,
            cache_write_1h: n(19)?,
            output: n(20)?,
            reasoning: n(21)?,
        },
    })
}

/// Шаги сессии с `seq > since_seq` по возрастанию номера, не больше `limit` (сессии нет — пусто).
pub async fn list_steps(
    db: &Db,
    session_id: &str,
    since_seq: u64,
    limit: u32,
) -> Result<Vec<Step>, StoreError> {
    let id = session_id.to_string();
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT {STEP_COLS} FROM session_steps
             WHERE session_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3"
        ))?;
        let rows = st.query_map(params![id, big(since_seq), i64::from(limit)], step_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Суммы одной строки: ключ, агент и восемь чисел (запросы, ошибки, расход) со столбца 0.
fn agg_row(r: &rusqlite::Row) -> rusqlite::Result<UsageAgg> {
    let n = |i: usize| -> rusqlite::Result<u64> { Ok(small(r.get(i)?)) };
    Ok(UsageAgg {
        key: r.get(0)?,
        agent: r.get(1)?,
        requests: n(2)?,
        errors: n(3)?,
        usage: Usage {
            input_fresh: n(4)?,
            cache_read: n(5)?,
            cache_write_5m: n(6)?,
            cache_write_1h: n(7)?,
            output: n(8)?,
            reasoning: n(9)?,
        },
    })
}

/// Суммы расхода окна `[from, to]` по группе и агенту, по возрастанию ключа и агента: `session` —
/// из шагов (`session_steps`, решение — решение сессии), прочие группы — из сумм дня
/// (`model_usage_daily`). Некорректный день или `from > to` — [`StoreError::BadInput`].
pub async fn usage_models(db: &Db, q: &UsageQuery) -> Result<Vec<UsageAgg>, StoreError> {
    let from = parse_day("from", &q.from)?;
    let to = parse_day("to", &q.to)?;
    if from > to {
        return Err(StoreError::BadInput("from: не позже to".into()));
    }
    let sql = match q.group {
        UsageGroup::Session => "SELECT st.session_id, st.agent, count(*), sum(st.status >= 400),
                   sum(st.input_fresh), sum(st.cache_read), sum(st.cache_write_5m),
                   sum(st.cache_write_1h), sum(st.output), sum(st.reasoning)
             FROM session_steps st LEFT JOIN sessions s ON s.id = st.session_id
             WHERE st.started_at >= ?1 AND st.started_at < ?2 AND (?3 IS NULL OR st.agent = ?3)
               AND (?4 IS NULL OR coalesce(s.solution_guid, '') = ?4)
             GROUP BY st.session_id, st.agent ORDER BY st.session_id, st.agent"
            .to_string(),
        group => {
            // имя столбца — из перечня, не из запроса
            let key = group.as_str();
            format!(
                "SELECT {key}, agent, sum(requests), sum(errors), sum(input_fresh),
                        sum(cache_read), sum(cache_write_5m), sum(cache_write_1h), sum(output),
                        sum(reasoning)
                 FROM model_usage_daily
                 WHERE day >= ?1 AND day <= ?2 AND (?3 IS NULL OR agent = ?3)
                   AND (?4 IS NULL OR solution = ?4)
                 GROUP BY {key}, agent ORDER BY {key}, agent"
            )
        }
    };
    // у шагов — моменты: окно до начала дня после `to` (строки формата `crate::time` сравниваются
    // хронологически, `"2026-12-07T…Z" >= "2026-12-07"`)
    let upper = match q.group {
        UsageGroup::Session => to
            .checked_add(Span::new().days(1))
            .map_err(|e| StoreError::BadInput(format!("to: {e}")))?
            .to_string(),
        _ => to.to_string(),
    };
    let (lower, agent, solution) = (from.to_string(), q.agent.clone(), q.solution.clone());
    db.read(move |c| {
        let mut st = c.prepare_cached(&sql)?;
        let rows = st.query_map(params![lower, upper, agent, solution], agg_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Последние наблюдения квоты: `(агент, момент, квота)` по имени агента.
pub async fn quotas(db: &Db) -> Result<Vec<(String, String, Quota)>, StoreError> {
    db.read(|c| {
        let mut st = c.prepare_cached("SELECT agent, at, quota FROM agent_quota ORDER BY agent")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, json_col(r, 2)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}
