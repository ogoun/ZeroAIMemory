//! Шаги сессий посредника памяти, расход моделей по дням и последняя квота агентов (M9.1 §8.1,
//! §8.3; миграция 0028). Типы провода — `zam_core::proxy`.
//!
//! - `session_steps` — шаг сессии [`Step`] в базе пользователя запроса, ключ `(session_id, seq)`.
//!   Сессия должна быть (внешний ключ; нет — [`StoreError::NotFound`]). Запись — [`insert_steps`],
//!   чтение — [`list_steps`], для снимка сессии (§8.4) — облегчённые последние шаги
//!   [`steps_for_snapshot`]; шаги удаляет [`crate::gc_sessions`] вместе с сессией;
//! - `model_usage_daily` — суммы запросов, ответов с кодом от 400 и расхода по дню UTC начала
//!   шага, агенту, модели (нет — `''`), классу и решению (`''` — «вне проекта»): шаги пишут их в
//!   той же транзакции ([`insert_steps`]), строки сессий вне проектов — [`add_usage_rows`];
//!   чтение по группам — [`usage_models`];
//! - `usage_batches` — ключи `batch_id` принятых пачек расхода (7 дней, [`add_usage_rows`]);
//! - `agent_quota` — последнее наблюдение квоты по агенту ([`quotas`]).
//!
//! **Проверка пачки** — [`check_steps`], до записи и до регистрации сессии (сервер): до
//! [`limits::BATCH_MAX`] шагов, `seq` от 1, имена, `started_at` — момент RFC 3339; иначе
//! [`StoreError::BadInput`], пачка не пишется.
//!
//! **Время.** `started_at` хранится в формате [`crate::time`] (UTC, шесть знаков долей) — как все
//! `*_at` базы; день — дата UTC **[решение исполнителя M9.1]**: порядок строк — хронологический,
//! окно `group = session` берёт индекс.
//!
//! **Тексты** (`prompt`, `answer`, аргументы и края результата вызовов) обрезаются по границе
//! символа до пределов [`limits`] **[решение контроллера M9.1]**: посредник режет их сам, но
//! сервер не полагается на клиента. Секреты маскирует сервер до вызова [`insert_steps`].
//!
//! **Повтор и занятый номер** ([`insert_steps`]) — по порядку для каждого шага пачки
//! **[решение контроллера M9.1]**:
//! 1. номер свободен — новый шаг, пишется со своим `seq`. Два разных шага одной секунды с равными
//!    полями (быстрые повторы 5xx у Codex; `started_at` посредника — до секунды) не сливаются;
//! 2. номер занят, а в сессии есть **тот же шаг** — записанный не этой пачкой или этой пачкой с
//!    тем же номером клиента, — повтор (`duplicates`), не пишется: посредник шлёт пачку снова,
//!    если ответ сервера не дошёл, а спул может слить одну запись в пачку дважды. Тот же —
//!    совпадают все поля, кроме номера: принятый шаг лежит на своём номере или перенумерован
//!    из-за занятого, а удаляются шаги только вместе с сессией. Двойник этой пачки с другим
//!    номером клиента — другой шаг (двойники одной секунды);
//! 3. номер занят другим шагом — шаг пишется со следующим номером сессии (`renumbered`; входят и в
//!    `accepted`): после сбоя состояния посредник начинает номера заново, при перезапуске пишут
//!    два его процесса, и отбросить такой шаг значило бы молча его потерять. Следующий номер —
//!    после наибольшего из записанных и из номеров пачки: шаг не занимает номер шага той же пачки.
//!
//! Расход дня и квота — только у записанных шагов: повтор не считается.
//!
//! **Решение сессии** **[решение контроллера M9.1]**: сессия без решения получает решение пачки
//! (иначе шаги проекта лежали бы в сессии «без проекта» и их читал бы токен любой области); у
//! сессии другое решение — [`StoreError::Conflict`] (409), пачка не пишется.

use std::collections::{BTreeMap, HashMap};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zam_core::proxy::{
    Call, ProxyMode, Quota, RequestClass, Step, StepsBatch, Usage, UsageBatch, limits,
};

use crate::sessions::check_session_id;
use crate::time::fmt_ts;
use crate::{Db, StoreError};

/// Предел имени агента, модели и класса запроса, символов (как у полей сессии).
pub const NAME_MAX_CHARS: usize = 128;
/// Предел ключа пачки расхода `batch_id`, символов.
pub const BATCH_ID_MAX_CHARS: usize = 128;
/// Сколько дней помнится ключ пачки расхода (`usage_batches`).
pub const USAGE_BATCH_TTL_DAYS: i64 = 7;

/// Общий эталон тестов схемы 0028: определение столбца `sessions`, добавленного миграцией.
pub const SESSIONS_COLUMN_0028: &str = "last_step_at TEXT";
/// Общий эталон тестов схемы 0028: имя индекса открытых корневых сессий.
pub const SESSIONS_INDEX_0028: &str = "sessions_open_root";
/// SQL индекса 0028 как его хранит `sqlite_master` (без заключительной точки с запятой).
pub const SESSIONS_INDEX_0028_SQL: &str = concat!(
    "CREATE INDEX sessions_open_root ON sessions(solution_guid) ",
    "WHERE ended_at IS NULL AND parent_id IS NULL"
);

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

/// Итог [`add_usage_rows`]; в JSON — ответ `POST /usage/models`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct UsageInsert {
    /// Прибавлено строк.
    pub accepted: u64,
    /// Пачка с этим `batch_id` уже принята: суммы не менялись.
    pub duplicate: bool,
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

/// Начало `s` не длиннее `max` байт по границе символа.
fn cut_head(s: &mut String, max: usize) {
    if s.len() > max {
        let mut i = max;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
    }
}

/// Конец `s` не длиннее `max` байт по границе символа.
fn cut_tail(s: &mut String, max: usize) {
    if s.len() > max {
        let mut i = s.len() - max;
        while !s.is_char_boundary(i) {
            i += 1;
        }
        s.drain(..i);
    }
}

/// Проверка шага `i` пачки (модуль): момент начала.
fn check_step(i: usize, s: &Step) -> Result<Timestamp, StoreError> {
    let bad = |m: &str| StoreError::BadInput(format!("steps[{i}].{m}"));
    // [решение контроллера M9.1] номера шагов — с 1: 0 посредник не выдаёт
    if s.seq == 0 || i64::try_from(s.seq).is_err() {
        return Err(bad("seq: от 1 до 2^63 − 1"));
    }
    check_name(&format!("steps[{i}].agent"), &s.agent, false)?;
    if let Some(id) = &s.step_id
        && (id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(bad("step_id: 32 hex-символа"));
    }
    check_name(&format!("steps[{i}].class"), s.class.as_str(), false)?;
    check_name(
        &format!("steps[{i}].model"),
        s.model.as_deref().unwrap_or(""),
        true,
    )?;
    s.started_at
        .trim()
        .parse()
        .map_err(|_| bad("started_at: момент RFC 3339"))
}

/// Проверка пачки шагов (модуль): до [`limits::BATCH_MAX`] шагов, каждый — `seq` от 1, имена
/// агента, класса и модели, `started_at` — момент RFC 3339. Иначе [`StoreError::BadInput`].
/// Сервер зовёт её до регистрации сессии: неверная пачка сессию не создаёт.
pub fn check_steps(b: &StepsBatch) -> Result<(), StoreError> {
    if b.steps.len() > limits::BATCH_MAX {
        return Err(StoreError::BadInput(format!(
            "steps: до {} шагов в пачке",
            limits::BATCH_MAX
        )));
    }
    for (i, s) in b.steps.iter().enumerate() {
        check_step(i, s)?;
    }
    Ok(())
}

/// Шаг, приведённый к виду хранения.
struct Prepared {
    /// `started_at` в формате [`crate::time`].
    started_at: String,
    /// День UTC начала шага.
    day: String,
    /// Тексты, обрезанные по [`limits`].
    prompt: Option<String>,
    answer: Option<String>,
    calls: String,
    quota: String,
}

/// Проверка шага `i` пачки и вид хранения: время в UTC, тексты по пределам [`limits`].
fn prepare(i: usize, s: &Step) -> Result<Prepared, StoreError> {
    let at = check_step(i, s)?;
    let cut = |t: &Option<String>, max: usize| {
        t.clone().map(|mut t| {
            cut_head(&mut t, max);
            t
        })
    };
    // [решение контроллера M9.1] пределы текстов — на сервере тоже; `calls` — JSON-массив `Call`:
    // `args` внутри — текст для чтения (посредник пересобирает аргументы команд), не JSON
    let mut calls = s.calls.clone();
    for c in &mut calls {
        cut_head(&mut c.args, limits::ARGS_MAX);
        cut_head(&mut c.result_head, limits::RESULT_EDGE);
        cut_tail(&mut c.result_tail, limits::RESULT_EDGE);
    }
    let json = |e: serde_json::Error| StoreError::BadInput(format!("steps[{i}]: {e}"));
    Ok(Prepared {
        started_at: fmt_ts(at),
        day: at.to_zoned(TimeZone::UTC).date().to_string(),
        prompt: cut(&s.prompt, limits::PROMPT_MAX),
        answer: cut(&s.answer, limits::ANSWER_MAX),
        calls: serde_json::to_string(&calls).map_err(json)?,
        quota: serde_json::to_string(&s.quota).map_err(json)?,
    })
}

/// Тот же шаг в сессии (правило 2 модуля): номера всех шагов, у которых совпадают все поля,
/// кроме номера (тексты — в виде хранения).
const SAME_STEP_SQL: &str = "SELECT seq FROM session_steps
     WHERE session_id = ?1 AND started_at = ?2 AND agent = ?3 AND class = ?4 AND mode = ?5
       AND sub_id IS ?6 AND turn_key IS ?7 AND model IS ?8 AND ms = ?9 AND status = ?10
       AND partial = ?11 AND history_reset = ?12 AND input_fresh = ?13 AND cache_read = ?14
       AND cache_write_5m = ?15 AND cache_write_1h = ?16 AND output = ?17 AND reasoning = ?18
       AND prompt IS ?19 AND answer IS ?20 AND calls = ?21 AND quota = ?22";

const INSERT_STEP_SQL: &str =
    "INSERT INTO session_steps (session_id, seq, step_id, agent, class, mode,
       sub_id, turn_key, model, prompt, answer, started_at, ms, status, partial, history_reset,
       calls, quota, input_fresh, cache_read, cache_write_5m, cache_write_1h, output, reasoning)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
             ?19, ?20, ?21, ?22, ?23, ?24)";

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

/// Начало последнего шага сессии с содержимым: `max(last_step_at, min(начало шага, сейчас))` —
/// досланный спулом старый шаг момент не уменьшает, а часы клиента в будущем не держат сессию
/// живой (M9.1 §8.4; рецензия T13, раунд исправлений 1).
const LAST_STEP_SQL: &str = "UPDATE sessions SET last_step_at = ?2
     WHERE id = ?1 AND (last_step_at IS NULL OR last_step_at < ?2)";

/// Пачка шагов сессии `session_id` (проверка, правило повтора и номера, решение сессии — в
/// описании модуля); в той же транзакции — суммы дня (`model_usage_daily`; решение — `solution`
/// пачки, нет — решение сессии, нет и его — `''`), квота агента (последний по `started_at`
/// записанный шаг с непустой квотой) и `sessions.last_step_at` — начало самого позднего
/// записанного шага классов `main` и `subagent` (`LAST_STEP_SQL`) **[решение контроллера
/// M9.1]**. Некорректная пачка — [`StoreError::BadInput`]; сессии нет
/// — [`StoreError::NotFound`]; у сессии другое решение — [`StoreError::Conflict`].
pub async fn insert_steps(
    db: &Db,
    session_id: &str,
    solution: Option<&str>,
    b: &StepsBatch,
) -> Result<StepsInsert, StoreError> {
    check_session_id(session_id)?;
    check_steps(b)?;
    let solution = solution
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_string);
    if let Some(g) = &solution {
        check_name("solution", g, false)?;
    }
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
    let server_now = fmt_ts(crate::time::now());
    db.write(move |t| insert_tx(t, &id, solution.as_deref(), &steps, &prepared, &server_now))
        .await
}

/// Решение шагов сессии `session` (модуль): решение пачки `solution` или сессии; сессия без
/// решения получает решение пачки.
fn steps_solution(
    t: &Transaction,
    session: &str,
    solution: Option<&str>,
) -> Result<String, StoreError> {
    let current: Option<String> = t
        .query_row(
            "SELECT solution_guid FROM sessions WHERE id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    match (solution, current) {
        (Some(g), None) => {
            // [решение контроллера M9.1] сессия без решения получает решение пачки: иначе шаги
            // проекта лежали бы в сессии «без проекта» и их читал бы токен любой области
            t.execute(
                "UPDATE sessions SET solution_guid = ?2 WHERE id = ?1 AND solution_guid IS NULL",
                params![session, g],
            )?;
            Ok(g.to_string())
        }
        // [решение контроллера M9.1] сессия уже в другом решении — 409: пачка верна, но
        // противоречит сессии; молча перенести сессию или записать шаги не в её решение нельзя
        (Some(g), Some(c)) if g != c => Err(StoreError::Conflict(
            "solution: сессия уже принадлежит другому решению".into(),
        )),
        (Some(g), Some(_)) => Ok(g.to_string()),
        (None, c) => Ok(c.unwrap_or_default()),
    }
}

fn insert_tx(
    t: &Transaction,
    session: &str,
    solution: Option<&str>,
    steps: &[Step],
    prepared: &[Prepared],
    server_now: &str,
) -> Result<StepsInsert, StoreError> {
    let solution = steps_solution(t, session, solution)?;
    let stored_max: i64 = t.query_row(
        "SELECT coalesce(max(seq), 0) FROM session_steps WHERE session_id = ?1",
        [session],
        |r| r.get(0),
    )?;
    // следующий номер — после записанных и после номеров пачки (правило 3 модуля)
    let mut max = steps.iter().map(|s| big(s.seq)).fold(stored_max, i64::max);
    let mut same = t.prepare_cached(SAME_STEP_SQL)?;
    let mut by_id = t.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM session_steps WHERE session_id = ?1 AND step_id = ?2)",
    )?;
    let mut taken = t.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM session_steps WHERE session_id = ?1 AND seq = ?2)",
    )?;
    let mut insert = t.prepare_cached(INSERT_STEP_SQL)?;
    let mut daily = t.prepare_cached(DAILY_SQL)?;
    let mut out = StepsInsert::default();
    // номера, записанные этой пачкой: номер в базе → номер клиента
    let mut written: HashMap<i64, u64> = HashMap::new();
    // агент → (момент, квота) последнего записанного шага пачки с квотой
    let mut quota: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    // начало самого позднего записанного шага с содержимым (`sessions.last_step_at`)
    let mut last_step: Option<&str> = None;
    for (s, p) in steps.iter().zip(prepared) {
        let u = &s.usage;
        let mut seq = big(s.seq);
        if let Some(id) = &s.step_id
            && by_id.query_row(params![session, id], |r| r.get::<_, bool>(0))?
        {
            out.duplicates += 1;
            continue;
        }
        // У шага без ключа сохраняется сравнение полей; с ключом занятый номер — сразу
        // перенумерация, потому что другой ключ означает другой запрос.
        if taken.query_row(params![session, seq], |r| r.get::<_, bool>(0))? {
            if s.step_id.is_none() {
                let twins = same
                    .query_map(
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
                            big(u.reasoning),
                            p.prompt,
                            p.answer,
                            p.calls,
                            p.quota
                        ],
                        |r| r.get::<_, i64>(0),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                let repeat = twins
                    .iter()
                    .any(|x| written.get(x).is_none_or(|client| *client == s.seq));
                if repeat {
                    out.duplicates += 1;
                    continue;
                }
            }
            seq = max
                .checked_add(1)
                .ok_or_else(|| StoreError::BadInput("seq: номера сессии исчерпаны".into()))?;
            out.renumbered += 1;
        }
        insert.execute(params![
            session,
            seq,
            s.step_id,
            s.agent,
            s.class.as_str(),
            s.mode.as_str(),
            s.sub_id,
            s.turn_key,
            s.model,
            p.prompt,
            p.answer,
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
        written.insert(seq, s.seq);
        max = max.max(seq);
        out.accepted += 1;
        if matches!(s.class, RequestClass::Main | RequestClass::Subagent) {
            let at = p.started_at.as_str().min(server_now);
            if last_step.is_none_or(|last| at > last) {
                last_step = Some(at);
            }
        }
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
    if let Some(at) = last_step {
        t.execute(LAST_STEP_SQL, params![session, at])?;
    }
    Ok(out)
}

/// Строки расхода сессий «вне проекта» (`POST /usage/models`): прибавляются к суммам дня с
/// решением `''`. С ключом `batch_id` — один раз **[решение контроллера M9.1]**: ключ уже принят
/// (повтор пачки после потерянного ответа, досылка спула) — `{accepted: 0, duplicate: true}`,
/// суммы не меняются; ключи старше [`USAGE_BATCH_TTL_DAYS`] дней удаляются здесь же. Без ключа
/// каждая пачка прибавляется. Некорректный день, имя или ключ — [`StoreError::BadInput`].
pub async fn add_usage_rows(db: &Db, b: &UsageBatch) -> Result<UsageInsert, StoreError> {
    for (i, r) in b.rows.iter().enumerate() {
        parse_day(&format!("rows[{i}].day"), &r.day)?;
        check_name(&format!("rows[{i}].agent"), &r.agent, false)?;
        check_name(&format!("rows[{i}].model"), &r.model, true)?;
        check_name(&format!("rows[{i}].class"), r.class.as_str(), false)?;
    }
    let key = match b.batch_id.as_deref().map(str::trim) {
        None => None,
        Some(k)
            if k.is_empty()
                || k.chars().count() > BATCH_ID_MAX_CHARS
                || k.chars().any(char::is_control) =>
        {
            return Err(StoreError::BadInput(format!(
                "batch_id: от 1 до {BATCH_ID_MAX_CHARS} печатных символов"
            )));
        }
        Some(k) => Some(k.to_string()),
    };
    if b.rows.is_empty() {
        return Ok(UsageInsert::default());
    }
    let now = crate::time::now();
    let at = fmt_ts(now);
    let expired = fmt_ts(now - SignedDuration::from_hours(24 * USAGE_BATCH_TTL_DAYS));
    let rows = b.rows.clone();
    db.write(move |t| {
        t.execute("DELETE FROM usage_batches WHERE at < ?1", [&expired])?;
        if let Some(k) = &key {
            let fresh = t.execute(
                "INSERT OR IGNORE INTO usage_batches (id, at) VALUES (?1, ?2)",
                params![k, at],
            )?;
            if fresh == 0 {
                return Ok(UsageInsert {
                    accepted: 0,
                    duplicate: true,
                });
            }
        }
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
        Ok(UsageInsert {
            accepted: rows.len() as u64,
            duplicate: false,
        })
    })
    .await
}

const STEP_COLS: &str = "seq, agent, class, mode, sub_id, turn_key, model, prompt, answer, \
                         started_at, ms, status, partial, history_reset, calls, quota, \
                         input_fresh, cache_read, cache_write_5m, cache_write_1h, output, \
                         reasoning, step_id";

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
        step_id: r.get(22)?,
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

/// First and last steps for a session summary. A single read keeps them consistent.
/// Both subqueries use the session/sequence index even with gaps in the journal.
pub async fn preview_steps(db: &Db, session_id: &str) -> Result<Vec<Step>, StoreError> {
    let id = session_id.to_string();
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT {STEP_COLS} FROM session_steps WHERE session_id = ?1 AND seq IN (
                (SELECT MIN(seq) FROM session_steps WHERE session_id = ?1),
                (SELECT MAX(seq) FROM session_steps WHERE session_id = ?1)
             ) ORDER BY seq"
        ))?;
        let rows = st.query_map(params![id], step_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
}

/// Последние `limit` полных шагов сессии по возрастанию номера и общее их число.
pub async fn latest_steps(
    db: &Db,
    session_id: &str,
    limit: u32,
) -> Result<(Vec<Step>, u64), StoreError> {
    let id = session_id.to_string();
    db.read(move |c| {
        // One SQLite snapshot for the page and the count, even during concurrent appends.
        let tx = c.unchecked_transaction()?;
        let mut st = tx.prepare_cached(&format!(
            "SELECT {STEP_COLS} FROM session_steps
             WHERE session_id = ?1 ORDER BY seq DESC LIMIT ?2"
        ))?;
        let rows = st.query_map(params![id, i64::from(limit)], step_row)?;
        let mut steps = rows.collect::<Result<Vec<_>, _>>()?;
        steps.reverse();
        let total: i64 = tx.query_row(
            "SELECT count(*) FROM session_steps WHERE session_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        Ok((steps, small(total)))
    })
    .await
}

/// Read past the ordinary page to reconstruct constraints, goals and open calls.
/// Filter before applying limits, so a busy child cannot displace the parent.
/// If the safety bound is reached the caller must keep the original history.
pub async fn dialogue_steps(
    db: &Db,
    session: &str,
    agent: &str,
) -> Result<(Vec<Step>, bool), StoreError> {
    let (id, agent) = (session.to_owned(), agent.to_owned());
    db.read(move |c| {
        let mut st = c.prepare_cached(&format!(
            "SELECT {STEP_COLS} FROM session_steps WHERE session_id=?1 AND agent=?2
             AND class='main' AND sub_id IS NULL ORDER BY seq DESC LIMIT 4097"
        ))?;
        let mut rows = st.query(params![id, agent])?;
        let mut steps = Vec::new();
        let mut remaining = 16 * 1024 * 1024_usize;
        let mut incomplete = false;
        while let Some(row) = rows.next()? {
            let mut size = 0;
            for idx in [1, 5, 6, 7, 8, 14, 15, 22] {
                if let rusqlite::types::ValueRef::Text(v) = row.get_ref(idx)? {
                    size += v.len();
                }
            }
            if size > remaining || steps.len() == 4096 {
                incomplete = true;
                break;
            }
            remaining -= size;
            steps.push(step_row(row)?);
        }
        steps.reverse();
        Ok((steps, incomplete))
    })
    .await
}

/// Символов начала запроса шага, которые читает снимок сессии: снимок хранит до
/// `zam_core::snapshot::limits::PROMPT_CHARS`, запас — повторной маскировке на выдаче (секрет на
/// границе обрезки виден сканеру целиком), как у клиента.
pub const SNAPSHOT_PROMPT_CHARS: usize = zam_core::snapshot::limits::PROMPT_CHARS + 4096;

/// Вызов шага для снимка: без конца результата и его меры.
#[derive(Deserialize)]
struct SnapshotCall {
    name: String,
    #[serde(default)]
    args: String,
    #[serde(default)]
    result_head: String,
    #[serde(default)]
    is_error: bool,
}

/// Шаги сессии для её снимка (M9.1 §8.4): последние `limit` шагов классов `main` и `subagent` по
/// возрастанию номера (индекс — первичный ключ `(session_id, seq)`) и признак, что были более
/// ранние шаги. Облегчённые **[решение исполнителя M9.1]**: заполнены `seq`, `agent`, `class`,
/// `sub_id`, `started_at`, начало `prompt` ([`SNAPSHOT_PROMPT_CHARS`]), у вызовов — `name`, `args`,
/// `result_head`, `is_error`; прочее — по умолчанию (`answer`, расход и квота не читаются). SQL
/// собирает облегчённый JSON вызовов: большие `result_tail` не передаются из SQLite в Rust.
/// Сессии нет — пусто.
pub async fn steps_for_snapshot(
    db: &Db,
    session_id: &str,
    limit: u32,
) -> Result<(Vec<Step>, bool), StoreError> {
    let id = session_id.to_string();
    let prompt_chars = i64::try_from(SNAPSHOT_PROMPT_CHARS).unwrap_or(i64::MAX);
    let fetch_limit = i64::from(limit).saturating_add(1);
    db.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT st.seq, st.agent, st.class, st.sub_id, substr(st.prompt, 1, ?3), st.started_at,
                    (SELECT json_group_array(json_object(
                         'name', json_extract(j.value, '$.name'),
                         'args', coalesce(json_extract(j.value, '$.args'), ''),
                         'result_head', coalesce(json_extract(j.value, '$.result_head'), ''),
                         'is_error', json(CASE
                             WHEN coalesce(json_extract(j.value, '$.is_error'), 0)
                             THEN 'true' ELSE 'false' END)))
                     FROM json_each(st.calls) AS j) AS calls
             FROM session_steps st
             WHERE st.session_id = ?1 AND st.class IN ('main', 'subagent')
             ORDER BY st.seq DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![id, fetch_limit, prompt_chars], |r| {
            let class: String = r.get(2)?;
            let calls: Vec<SnapshotCall> = json_col(r, 6)?;
            Ok(Step {
                seq: small(r.get(0)?),
                step_id: None,
                agent: r.get(1)?,
                class: RequestClass::from_wire(&class),
                sub_id: r.get(3)?,
                turn_key: None,
                mode: ProxyMode::Normal,
                model: None,
                started_at: r.get(5)?,
                ms: 0,
                status: 0,
                partial: false,
                prompt: r.get(4)?,
                calls: calls
                    .into_iter()
                    .map(|k| Call {
                        name: k.name,
                        args: k.args,
                        result_head: k.result_head,
                        result_tail: String::new(),
                        result_len: 0,
                        result_sha16: String::new(),
                        is_error: k.is_error,
                    })
                    .collect(),
                answer: None,
                history_reset: false,
                usage: Usage::default(),
                quota: Quota::new(),
            })
        })?;
        let mut steps = rows.collect::<Result<Vec<_>, _>>()?;
        steps.reverse();
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let truncated = steps.len() > limit;
        if truncated {
            steps.remove(0);
        }
        Ok((steps, truncated))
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
    usage_models_days(db, q, from, to).await
}

/// [`usage_models`] с уже разобранными днями: для HTTP-слоя, который вычисляет окно по умолчанию
/// и не должен разбирать и проверять его повторно.
pub async fn usage_models_days(
    db: &Db,
    q: &UsageQuery,
    from: Date,
    to: Date,
) -> Result<Vec<UsageAgg>, StoreError> {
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

/// Точный расход всей открытой сессии по модели и агенту, без окна по датам и предела шагов.
pub async fn session_usage(db: &Db, session_id: &str) -> Result<Vec<UsageAgg>, StoreError> {
    let id = session_id.to_string();
    db.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT coalesce(model, ''), agent, count(*), sum(status >= 400),
                    sum(input_fresh), sum(cache_read), sum(cache_write_5m),
                    sum(cache_write_1h), sum(output), sum(reasoning)
             FROM session_steps
             WHERE session_id = ?1
             GROUP BY coalesce(model, ''), agent
             ORDER BY coalesce(model, ''), agent",
        )?;
        let rows = st.query_map(params![id], agg_row)?;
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
