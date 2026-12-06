//! Исполнение пакета работы подключённой моделью (M7.3, спецификация §6.2 пп. 4–8; §6.3 п. 3):
//! пакет → второй скан → вызов → разбор JSON с одним повтором.
//!
//! - **Пакет** ([`Payload`]) — инструкция и схема итога (системное сообщение) и элементы
//!   (пользовательское); элементы собирает построитель пакета вида работы (маска агента, границы
//!   `<record>` — задача 3).
//! - **Второй скан** ([`second_scan`]): тело запроса проходит `zam_secrets::scan_secrets`;
//!   элемент с находкой выбрасывается, остальное уходит (решение координатора п. 39); находка в
//!   постоянном тексте инструкции — ошибка кода (`secret_in_payload`).
//! - **JSON** ([`extract_json`], [`json_step`]): первый блок кода `json` или первый
//!   сбалансированный объект текста; не разобрался — **один** повтор той же беседы с сообщением
//!   «ответ не JSON: <ошибка разбора>; верни только JSON по схеме», второй сбой — `bad_json`.
//!   Причина каждой попытки — [`JsonFault`] (категория, строка и столбец разбора, время строки
//!   журнала отправок этого ответа) **без текста ответа** (M7.7): у `bad_json` — в
//!   `CallError::json`, затем в `result.json_errors` работы.
//! - **Выполнение** ([`run_payload`]): окно ночи, «стоп до следующей ночи» по строкам журнала
//!   **своего** запуска ([`RunKey`], столбец `work_calls.run`; решение координатора 77), второй
//!   скан, подключение ([`super::conn::prepare`]), затем на **каждое** обращение: действующий
//!   режим вида и пауза (иначе `blocked` без запроса), пределы суток и месяца, слот фоновой
//!   полосы (`max_parallel`; у пользователя — одно обращение, замок на весь пакет), аудит
//!   `works.model.key_use` раз на запуск, вызов в отдельном потоке, строка журнала; повторы
//!   `rate`, `unavailable` и `timeout`, пауза `auth`/`not_found` ([`super::pause`]).
//! - **Слоты** ([`CallSlots`], M8.10 §3.1): фоновая полоса (`max_parallel`) — ночь, ручной
//!   запуск, «Объяснить», проверка подключения работ; интерактивная (`preprocess_parallel`) —
//!   справка препроцессинга запроса и проверка его подключения; реестр идущих обращений по
//!   конечной точке ([`PointKey`]) — у обращений обеих полос.
//! - **Срок ответа** (M8.9 T11, решение владельца: результат не теряется из-за срока): первый
//!   `timeout` обращения — строка `timeout`, аудит `works.model.timeout_retry` и сразу один повтор
//!   с удвоенным сроком ([`timeout_retry`], не больше [`TIMEOUT_RETRY_MAX`]); следующий срок подряд
//!   у того же обращения — строка и класс `unavailable` с его повторами и стопом
//!   [`UNAVAILABLE_STOP`] (зависшая модель останавливает запуск, медленная — нет). Удвоенный срок
//!   действует до конца обращения.
//! - **Окно ночи** ([`night_left`]) сверяется в начале пакета и перед каждой попыткой обращения,
//!   в том числе перед повтором по сроку: вне окна — `aborted` (остаток работы — следующей ночью),
//!   срок попытки — не дольше остатка окна; урезанный срок вышел — строка `aborted` без повтора
//!   (зависшая модель не держит ночь после окна). Ручной запуск и проба подключения окна не имеют.
//! - **Остановка** не ждёт висящий вызов: по `ctx.stopped()` обращение бросается (строка
//!   `aborted` без длительности), а сам вызов идёт в **отвязанном** потоке `std::thread` — он не
//!   держит ни пул блокирующих задач рантайма, ни выход процесса (Review Focus 5).
//!
//! Поток вызова получает только данные запроса (подключение, маршрут, ключ, беседу) — ни `Db`, ни
//! `AppState` (решение координатора 56); остановка — `ctx.stopping()`/`ctx.stopped()`.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp, civil};
use serde_json::{Value, json};
use zam_core::Id;
use zam_store::work_calls::{self, CallRow};
use zam_store::works::WorkKind;

use super::conn::{self, Prepared};
use super::model::{self, CallClass, CallError, ChatMessage, ModelConn, ModelReply};
use super::night::NightCtx;
use super::pause;
use super::settings::{self, UserWorks};
use crate::config::{WorksMode, WorksSection};

/// Разделитель элементов пользовательского сообщения.
const ITEM_SEPARATOR: &str = "\n\n";
/// Предел текста ошибки разбора в сообщении повтора, символов.
const REPAIR_ERROR_MAX_CHARS: usize = 200;

/// Пакет работы для модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payload {
    /// Инструкция вида (постоянный текст).
    pub instruction: String,
    /// Схема итога (постоянный текст).
    pub schema: String,
    pub items: Vec<PayloadItem>,
}

/// Элемент пакета: номер `n` (как в `<record n="…">`) и готовый текст элемента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadItem {
    pub n: usize,
    pub text: String,
}

impl Payload {
    /// Системное сообщение: инструкция и схема.
    pub fn system(&self) -> String {
        format!("{}{ITEM_SEPARATOR}{}", self.instruction, self.schema)
    }

    /// Пользовательское сообщение: элементы через пустую строку.
    pub fn user(&self) -> String {
        assemble(&self.items).0
    }
}

/// Пакет после второго скана: что уходит и номера выброшенных элементов (по возрастанию).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scanned {
    pub payload: Payload,
    pub dropped: Vec<usize>,
}

/// Пользовательское сообщение и байтовые диапазоны элементов в нём.
fn assemble(items: &[PayloadItem]) -> (String, Vec<std::ops::Range<usize>>) {
    let mut out = String::new();
    let mut spans = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(ITEM_SEPARATOR);
        }
        let start = out.len();
        out.push_str(&it.text);
        spans.push(start..out.len());
    }
    (out, spans)
}

/// Второй скан тела запроса (§6.2 п. 6): находка в системном сообщении — `secret_in_payload`
/// (ошибка кода: постоянный текст); элементы, которых касается находка в собранном
/// пользовательском сообщении, выбрасываются, и скан повторяется по новому телу, пока находок
/// нет — уходит ровно то, что сканер признал чистым.
pub fn second_scan(mut payload: Payload) -> Result<Scanned, CallError> {
    if !zam_secrets::scan_secrets(&payload.system()).is_empty() {
        return Err(CallError::new(CallClass::SecretInPayload));
    }
    let mut dropped = Vec::new();
    loop {
        let (user, spans) = assemble(&payload.items);
        let hits = zam_secrets::scan_secrets(&user);
        if hits.is_empty() {
            break;
        }
        let touched: BTreeSet<usize> = hits
            .iter()
            .flat_map(|h| {
                spans
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| h.range.start < s.end && s.start < h.range.end)
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>()
            })
            .collect();
        // находка только в разделителях невозможна (постоянный текст); на всякий случай — как
        // находка в инструкции
        if touched.is_empty() {
            return Err(CallError::new(CallClass::SecretInPayload));
        }
        for i in touched.iter().rev() {
            dropped.push(payload.items.remove(*i).n);
        }
    }
    dropped.sort_unstable();
    Ok(Scanned { payload, dropped })
}

/// Рассуждение `<think>…</think>` в начале ответа (локальные серверы без разбора рассуждений)
/// ответом не считается.
fn strip_think(text: &str) -> &str {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix("<think>")
        && let Some((_, after)) = rest.split_once("</think>")
    {
        return after;
    }
    text
}

/// Содержимое первого блока кода с языком `json`.
fn first_json_fence(t: &str) -> Option<&str> {
    let mut rest = t;
    while let Some(i) = rest.find("```") {
        let (info, body) = rest[i + 3..].split_once('\n')?;
        let end = body.find("```")?;
        if info.trim().eq_ignore_ascii_case("json") {
            return Some(&body[..end]);
        }
        rest = &body[end + 3..];
    }
    None
}

/// Первый сбалансированный объект `{…}` текста (строки JSON с экранированием учитываются).
fn first_balanced_object(t: &str) -> Option<&str> {
    let start = t.find('{')?;
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    for (i, &c) in t.as_bytes().iter().enumerate().skip(start) {
        if in_str {
            match c {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&t[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Категория причины, по которой ответ модели не разобран как JSON-объект (M7.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonFaultKind {
    /// Синтаксис JSON (`serde_json` `Category::Syntax`, у `Value` — и `Io`).
    Syntax,
    /// JSON оборван: текст кончился посреди значения (`Category::Eof`).
    Eof,
    /// Данные не той формы (`Category::Data`; у разбора в `Value` не встречается).
    Data,
    /// В ответе нет ни блока ```` ```json ````, ни `{`.
    NoObject,
    /// Есть `{`, но объект не закрыт — ответ, похоже, оборван.
    Unclosed,
    /// JSON разобран, но это не объект (массив, строка, число).
    NotObject,
}

impl JsonFaultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            JsonFaultKind::Syntax => "syntax",
            JsonFaultKind::Eof => "eof",
            JsonFaultKind::Data => "data",
            JsonFaultKind::NoObject => "no_object",
            JsonFaultKind::Unclosed => "unclosed",
            JsonFaultKind::NotObject => "not_object",
        }
    }
}

/// Причина, по которой ответ модели не разобран как JSON-объект (M7.7), — **без текста ответа**:
/// категория, строка и столбец разбора в найденном JSON (блок ```` ```json ```` или первый объект
/// `{…}` текста; с 1), что не так — фраза из закрытого набора ([`fault_detail`]), время строки
/// журнала отправок этого ответа (`at`, ставит [`run_payload`]). Сообщение разбора `serde_json`
/// идёт только модели в просьбе исправить и нигде не хранится.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonFault {
    pub kind: JsonFaultKind,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub detail: Option<&'static str>,
    pub at: Option<Timestamp>,
    message: String,
}

impl JsonFault {
    fn of(kind: JsonFaultKind, message: &str) -> JsonFault {
        JsonFault {
            kind,
            line: None,
            column: None,
            detail: None,
            at: None,
            message: message.to_string(),
        }
    }

    fn parse(e: &serde_json::Error) -> JsonFault {
        use serde_json::error::Category;
        let kind = match e.classify() {
            Category::Eof => JsonFaultKind::Eof,
            Category::Data => JsonFaultKind::Data,
            Category::Syntax | Category::Io => JsonFaultKind::Syntax,
        };
        let message = e.to_string();
        JsonFault {
            kind,
            line: Some(e.line()),
            column: Some(e.column()),
            detail: fault_detail(&message),
            at: None,
            message,
        }
    }

    /// Текст для просьбы исправить (§6.2 п. 4) — модели, не в базу.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Причина попытки `attempt` (с 1) в `result.json_errors` работы и в строке журнала.
    pub fn to_json(&self, attempt: usize) -> Value {
        json!({
            "attempt": attempt,
            "kind": self.kind.as_str(),
            "line": self.line,
            "column": self.column,
            "detail": self.detail,
            "at": self.at.map(zam_store::time::fmt_ts),
        })
    }
}

/// Что не так в синтаксисе — по началу сообщения `serde_json` (закрытый набор, текста ответа в
/// сообщениях разбора в `Value` нет); незнакомое — `None` (остаются категория и позиция).
fn fault_detail(message: &str) -> Option<&'static str> {
    const KNOWN: &[(&str, &str)] = &[
        ("trailing comma", "лишняя запятая перед } или ]"),
        (
            "control character",
            "перевод строки или другой управляющий символ внутри строки без \\n",
        ),
        ("expected value", "ожидалось значение"),
        (
            "expected ident",
            "ожидалось значение (true, false или null)",
        ),
        ("key must be a string", "ключ не в двойных кавычках"),
        ("expected `:`", "нет двоеточия после ключа"),
        ("expected `,` or `}`", "нет запятой или закрывающей }"),
        ("expected `,` or `]`", "нет запятой или закрывающей ]"),
        (
            "invalid escape",
            "неверная последовательность с \\ в строке",
        ),
        ("invalid number", "неверное число"),
        ("number out of range", "число вне допустимого диапазона"),
        ("invalid unicode code point", "неверный код символа \\u"),
        ("lone leading surrogate", "неверный код символа \\u"),
        ("trailing characters", "лишний текст после JSON"),
        ("recursion limit exceeded", "слишком глубокая вложенность"),
        ("EOF while parsing", "JSON оборван"),
    ];
    KNOWN
        .iter()
        .find(|(k, _)| message.starts_with(k))
        .map(|(_, v)| *v)
}

fn parse_object(s: &str) -> Result<Value, JsonFault> {
    match serde_json::from_str::<Value>(s.trim()) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(_) => Err(JsonFault::of(
            JsonFaultKind::NotObject,
            "ответ — не JSON-объект",
        )),
        Err(e) => Err(JsonFault::parse(&e)),
    }
}

/// JSON-объект ответа (§6.2 п. 4): первый блок кода `json`, иначе первый сбалансированный объект
/// текста; ошибка — причина без текста ответа ([`JsonFault`]; её сообщение — для повтора).
pub fn extract_json(text: &str) -> Result<Value, JsonFault> {
    let t = strip_think(text);
    if let Some(block) = first_json_fence(t) {
        return parse_object(block);
    }
    match first_balanced_object(t) {
        Some(obj) => parse_object(obj),
        None if t.contains('{') => Err(JsonFault::of(
            JsonFaultKind::Unclosed,
            "JSON-объект не закрыт — ответ оборван",
        )),
        None => Err(JsonFault::of(
            JsonFaultKind::NoObject,
            "в ответе нет JSON-объекта",
        )),
    }
}

/// Сообщение повтора (§6.2 п. 4).
pub fn repair_prompt(err: &str) -> String {
    let err: String = err.chars().take(REPAIR_ERROR_MAX_CHARS).collect();
    format!("ответ не JSON: {err}; верни только JSON по схеме")
}

/// Что делать после ответа модели.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonStep {
    /// Итог разобран.
    Done(Value),
    /// Повтор той же беседы: ответ модели и просьба вернуть JSON; причина первой попытки.
    Retry(Vec<ChatMessage>, JsonFault),
    /// Второй сбой — `bad_json` (с учётом токенов ответа) и причина второй попытки; причины
    /// обеих попыток в `CallError::json` собирает [`run_payload`].
    Failed(CallError, JsonFault),
}

/// Шаг разбора JSON с одним повтором: `convo` — отправленная беседа, `reply` — ответ на неё,
/// `retried` — это уже ответ на повтор.
pub fn json_step(convo: &[ChatMessage], reply: &ModelReply, retried: bool) -> JsonStep {
    match extract_json(&reply.text) {
        Ok(v) => JsonStep::Done(v),
        Err(f) if !retried => {
            let mut next = convo.to_vec();
            next.push(ChatMessage::assistant(reply.text.clone()));
            next.push(ChatMessage::user(repair_prompt(f.message())));
            JsonStep::Retry(next, f)
        }
        Err(f) => JsonStep::Failed(
            CallError {
                usage: Some(reply.usage()),
                ..CallError::new(CallClass::BadJson)
            },
            f,
        ),
    }
}

// ---------- выполнение: запуск, пределы, журнал, повторы (§6.2 пп. 5, 7, 8) ----------

/// Ожидание перед повторами `unavailable` (§6.2 п. 5): через 10 и через 60 с.
pub const UNAVAILABLE_RETRY: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];
/// `rate`: `retry-after` не дольше стольких секунд — ожидание и один повтор, иначе стоп.
pub const RATE_WAIT_MAX_S: u64 = 60;
/// Столько `unavailable` за запуск (ночь, ручной запуск) — стоп до следующей ночи.
pub const UNAVAILABLE_STOP: usize = 3;
/// Потолок удвоенного срока повтора по `timeout` (M8.9 T11): верх `[works] call_timeout_s`.
pub const TIMEOUT_RETRY_MAX: Duration = Duration::from_secs(3600);

/// Срок повтора после `timeout` обращения со сроком `t`: вдвое больше, не больше
/// [`TIMEOUT_RETRY_MAX`].
pub fn timeout_retry(t: Duration) -> Duration {
    t.saturating_mul(2).min(TIMEOUT_RETRY_MAX)
}

/// Длительность в миллисекундах (аудит, журнал).
fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Запуск, по строкам журнала которого считаются «стоп до следующей ночи» и аудит `key_use`
/// «раз за ночь» (решение координатора 77): ночь (дата слота) или ручной запуск — его id
/// (один на весь ручной запуск, создаётся в его начале). Строка журнала несёт запуск в столбце
/// `run` ([`RunKey::run`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKey {
    Night(civil::Date),
    Manual(Id),
}

impl RunKey {
    /// Значение столбца `work_calls.run`: `night:<дата>` или `manual:<id>`.
    pub fn run(&self) -> String {
        match self {
            RunKey::Night(d) => format!("night:{d}"),
            RunKey::Manual(id) => format!("manual:{id}"),
        }
    }

    /// Окно ночи `[slot(d), slot(d) + window_min)` по `[works] at`, `tz`, `window_min`; у
    /// ручного запуска окна нет.
    pub fn night_window(&self, s: &WorksSection) -> Option<(Timestamp, Timestamp)> {
        let RunKey::Night(d) = self else {
            return None;
        };
        let start = crate::schedule::slot(*d, s.at_hm(), &s.time_zone());
        #[cfg(feature = "test-hooks")]
        if let Some(end) = test_hooks::night_end() {
            return Some((start, end));
        }
        let len = SignedDuration::from_mins(i64::from(s.window_min));
        Some((start, start.checked_add(len).unwrap_or(start)))
    }
}

/// Остаток окна ночи запуска `run` в момент `now`: `Ok(None)` — у запуска окна нет (ручной
/// запуск, проба подключения), `Ok(Some(d))` — внутри окна, до конца `d`; вне окна — `aborted`
/// (остаток работы — следующей ночью, как при выходе из окна между пакетами). Сверяется в начале
/// пакета и перед каждой попыткой обращения, срок попытки — не дольше остатка ([`Run::send`]).
fn night_left(
    run: RunKey,
    s: &WorksSection,
    now: Timestamp,
) -> Result<Option<Duration>, CallError> {
    let Some((from, until)) = run.night_window(s) else {
        return Ok(None);
    };
    if !(from <= now && now < until) {
        return Err(CallError::new(CallClass::Aborted));
    }
    Ok(Some(
        Duration::try_from(now.duration_until(until)).unwrap_or(Duration::ZERO),
    ))
}

/// Срок попытки обращения: срок `timeout` ([`call_timeout`] или удвоенный после `timeout`), не
/// дольше остатка окна ночи `left` ([`night_left`]); без окна — `timeout`.
fn attempt_timeout(timeout: Duration, left: Option<Duration>) -> Duration {
    left.map_or(timeout, |l| timeout.min(l))
}

/// Итог пакета: JSON ответа модели (`null` — после второго скана отправлять было нечего) и
/// номера элементов, выброшенных вторым сканом (в итоге работы — `secret_in_payload`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelOutcome {
    pub json: Value,
    pub dropped: Vec<usize>,
}

/// Полоса слотов обращений к модели (M8.10 §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Фоновая — `[works] max_parallel`: ночь, ручной запуск, «Объяснить», проверка подключения
    /// внутренних работ.
    Background,
    /// Интерактивная — `[works] preprocess_parallel`: справка препроцессинга запроса и проверка
    /// подключения препроцессинга.
    Interactive,
}

/// Слоты обращений к модели (§6.2 п. 7; M8.10 §3.1): две полосы — фоновая (не больше
/// `max_parallel` на сервер) и интерактивная (не больше `preprocess_parallel`), у пользователя —
/// одно обращение работ (замок держится всё выполнение пакета или проверку подключения;
/// препроцессинг его не берёт, M8.4). Предел каждой полосы меняет администратор без перезапуска
/// ([`CallSlots::resize`], [`CallSlots::resize_interactive`], M7.6 §9.9): рост — новые
/// разрешения сразу, снижение — свободные изымаются сразу, занятые — когда их вернут идущие
/// обращения (долг [`SlotsCap::debt`]).
///
/// Реестр идущих обращений по конечной точке ([`PointKey`]; M8.10 §3.1): обращение обеих полос
/// записано в нём на время запроса ([`CallSlots::enter`], [`call`]); обращения к другому хосту или
/// модели друг друга не учитывают. Ёмкость точки — [`super::props`] (кэш — [`CallSlots::props`]).
pub struct CallSlots {
    background: LaneSlots,
    interactive: LaneSlots,
    users: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    points: Arc<Points>,
    props: super::props::PropsCache,
}

/// Действующий предел слотов полосы и долг снижения.
#[derive(Debug, Default)]
struct SlotsCap {
    /// Предел полосы (`max_parallel` или `preprocess_parallel`).
    cap: usize,
    /// Разрешений ещё изъять: были заняты, когда предел снизили.
    debt: usize,
}

/// Семафор полосы и её предел с долгом снижения.
struct LaneSlots {
    sem: Arc<tokio::sync::Semaphore>,
    cap: Arc<Mutex<SlotsCap>>,
}

impl LaneSlots {
    fn new(limit: u32) -> LaneSlots {
        let n = usize::try_from(limit.max(1)).unwrap_or(1);
        LaneSlots {
            sem: Arc::new(tokio::sync::Semaphore::new(n)),
            cap: Arc::new(Mutex::new(SlotsCap { cap: n, debt: 0 })),
        }
    }

    /// Новый предел: рост гасит долг, остаток — новые разрешения; снижение изымает свободные, а
    /// занятые — долгом при возврате.
    fn resize(&self, limit: u32) {
        let n = usize::try_from(limit.max(1)).unwrap_or(1);
        let mut c = self.cap.lock().unwrap_or_else(|e| e.into_inner());
        if n > c.cap {
            let mut add = n - c.cap;
            let pay = add.min(c.debt);
            c.debt -= pay;
            add -= pay;
            self.sem.add_permits(add);
        } else if n < c.cap {
            let cut = c.cap - n;
            let forgot = self.sem.forget_permits(cut);
            c.debt += cut - forgot;
        }
        c.cap = n;
    }

    fn available(&self) -> usize {
        self.sem.available_permits()
    }

    fn slot(&self, permit: tokio::sync::OwnedSemaphorePermit) -> ModelSlot {
        ModelSlot {
            permit: Some(permit),
            cap: self.cap.clone(),
        }
    }
}

/// Слот обращения к модели ([`slot`], [`CallSlots::interactive_within`]): возврат разрешения —
/// с учётом долга снижения предела своей полосы.
pub(crate) struct ModelSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    cap: Arc<Mutex<SlotsCap>>,
}

impl Drop for ModelSlot {
    fn drop(&mut self) {
        let Some(p) = self.permit.take() else {
            return;
        };
        let mut c = self.cap.lock().unwrap_or_else(|e| e.into_inner());
        if c.debt > 0 {
            c.debt -= 1;
            p.forget();
        }
    }
}

/// Ключ конечной точки (M8.10 §3.1): схема, IP и порт закреплённого адреса (первый адрес
/// проверенного маршрута, `route.addrs[0]`) и модель.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointKey {
    scheme: String,
    addr: SocketAddr,
    model: String,
}

impl PointKey {
    /// Ключ точки подключения; у маршрута без адресов — `None`.
    pub fn of(p: &Prepared) -> Option<PointKey> {
        Some(PointKey {
            scheme: p.route.base.scheme.clone(),
            addr: *p.route.addrs.first()?,
            model: p.conn.model.clone(),
        })
    }
}

/// Идущие обращения по точкам и сигнал «точка освободилась».
#[derive(Debug, Default)]
struct Points {
    running: Mutex<HashMap<PointKey, u32>>,
    freed: tokio::sync::Notify,
}

/// Запись обращения в реестре точек ([`CallSlots::enter`]): уничтожение уменьшает счёт и будит
/// ждущих ([`CallSlots::wait_point`]). Живёт до конца запроса — в потоке вызова ([`call`]).
pub(crate) struct PointGuard {
    points: Arc<Points>,
    key: PointKey,
}

impl Drop for PointGuard {
    fn drop(&mut self) {
        {
            let mut m = self
                .points
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(n) = m.get_mut(&self.key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.key);
                }
            }
        }
        self.points.freed.notify_waiters();
    }
}

impl CallSlots {
    /// Полосы с пределами `max_parallel` (фоновая) и `preprocess_parallel` (интерактивная).
    pub fn new(max_parallel: u32, preprocess_parallel: u32) -> CallSlots {
        CallSlots {
            background: LaneSlots::new(max_parallel),
            interactive: LaneSlots::new(preprocess_parallel),
            users: Mutex::new(HashMap::new()),
            points: Arc::default(),
            props: super::props::PropsCache::default(),
        }
    }

    /// Новый предел фоновой полосы (`max_parallel` из WebUI администратора): со следующего
    /// обращения; идущие обращения дорабатывают. Интерактивную не трогает.
    pub fn resize(&self, max_parallel: u32) {
        self.background.resize(max_parallel);
    }

    /// Новый предел интерактивной полосы (`preprocess_parallel` из WebUI администратора) — та же
    /// логика долга, что у [`CallSlots::resize`]; фоновую не трогает.
    pub fn resize_interactive(&self, preprocess_parallel: u32) {
        self.interactive.resize(preprocess_parallel);
    }

    /// Свободных слотов фоновой полосы сейчас (тесты и отладка).
    pub fn available(&self) -> usize {
        self.background.available()
    }

    /// Свободных слотов интерактивной полосы сейчас (тесты и отладка).
    pub fn available_interactive(&self) -> usize {
        self.interactive.available()
    }

    /// Интерактивное разрешение — ждать не дольше `wait` (M8.10 §3.1 п. 2); нет — `None`.
    /// Свободное разрешение берётся и при нулевом `wait`.
    pub(crate) async fn interactive_within(&self, wait: Duration) -> Option<ModelSlot> {
        let sem = self.interactive.sem.clone();
        match tokio::time::timeout(wait, sem.acquire_owned()).await {
            Ok(Ok(p)) => Some(self.interactive.slot(p)),
            _ => None,
        }
    }

    /// Кэш ёмкости точек ([`super::props::capacity`]).
    pub fn props(&self) -> &super::props::PropsCache {
        &self.props
    }

    /// Идущих обращений к точке `key` сейчас (обе полосы).
    pub fn running(&self, key: &PointKey) -> u32 {
        self.points
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    /// Обращение к точке `key` записано в реестр до уничтожения записи (обе полосы, без
    /// ожидания).
    pub(crate) fn enter(&self, key: &PointKey) -> PointGuard {
        *self
            .points
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_insert(0) += 1;
        PointGuard {
            points: self.points.clone(),
            key: key.clone(),
        }
    }

    /// Запись в реестр, только если идущих обращений к точке меньше `cap` (проверка и запись — под
    /// одним замком).
    fn try_enter(&self, key: &PointKey, cap: u32) -> Option<PointGuard> {
        {
            let mut m = self
                .points
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let n = m.entry(key.clone()).or_insert(0);
            if *n >= cap {
                if *n == 0 {
                    m.remove(key);
                }
                return None;
            }
            *n += 1;
        }
        Some(PointGuard {
            points: self.points.clone(),
            key: key.clone(),
        })
    }

    /// Ждёт, пока идущих обращений к точке станет меньше `cap`, не дольше `until` (M8.10 §3.1
    /// п. 3): `true` — место есть, `false` — срок вышел.
    pub(crate) async fn wait_point(
        &self,
        key: &PointKey,
        cap: u32,
        until: tokio::time::Instant,
    ) -> bool {
        loop {
            // подписка — до проверки: освобождение между проверкой и ожиданием не теряется
            let freed = self.points.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if self.running(key) < cap {
                return true;
            }
            if tokio::time::timeout_at(until, freed).await.is_err() {
                return false;
            }
        }
    }

    /// Место на точке и запись в реестр, не дольше `until` ([`CallSlots::wait_point`]; место
    /// перехватили между ожиданием и записью — ожидание продолжается до того же срока).
    pub(crate) async fn enter_within(
        &self,
        key: &PointKey,
        cap: u32,
        until: tokio::time::Instant,
    ) -> Option<PointGuard> {
        loop {
            if !self.wait_point(key, cap, until).await {
                return None;
            }
            if let Some(g) = self.try_enter(key, cap) {
                return Some(g);
            }
        }
    }

    pub(crate) fn user(&self, user: Id) -> Arc<tokio::sync::Mutex<()>> {
        self.users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(user)
            .or_default()
            .clone()
    }
}

impl std::fmt::Debug for CallSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallSlots")
            .field("background_free", &self.background.available())
            .field("interactive_free", &self.interactive.available())
            .finish_non_exhaustive()
    }
}

/// Срок одного обращения: `[works] call_timeout_s` (тестовая точка — в миллисекундах).
pub fn call_timeout(s: &WorksSection) -> Duration {
    #[cfg(feature = "test-hooks")]
    if let Some(d) = test_hooks::call_timeout() {
        return d;
    }
    Duration::from_secs(u64::from(s.call_timeout_s))
}

fn unavailable_wait(i: usize) -> Duration {
    #[cfg(feature = "test-hooks")]
    if let Some(d) = test_hooks::retry_delay(i) {
        return d;
    }
    UNAVAILABLE_RETRY[i.min(UNAVAILABLE_RETRY.len() - 1)]
}

fn rate_wait(secs: u64) -> Duration {
    #[cfg(feature = "test-hooks")]
    if let Some(unit) = test_hooks::rate_unit() {
        return unit.saturating_mul(u32::try_from(secs).unwrap_or(u32::MAX));
    }
    Duration::from_secs(secs)
}

/// «Стоп до следующей ночи» по строкам запуска (без проверок подключения): строка `quota` или
/// `limit` — стоп; последняя строка — `rate` (повтор не помог или `retry-after` дольше 60 с) —
/// стоп; [`UNAVAILABLE_STOP`] строк `unavailable` — стоп.
pub fn stopped(rows: &[CallRow]) -> Option<CallClass> {
    let rows: Vec<&CallRow> = rows
        .iter()
        .filter(|r| r.kind != work_calls::KIND_TEST)
        .collect();
    let has = |c: CallClass| rows.iter().any(|r| r.outcome == c.as_str());
    if has(CallClass::Quota) {
        return Some(CallClass::Quota);
    }
    if has(CallClass::Limit) {
        return Some(CallClass::Limit);
    }
    if rows
        .last()
        .is_some_and(|r| r.outcome == CallClass::Rate.as_str())
    {
        return Some(CallClass::Rate);
    }
    let unavailable = rows
        .iter()
        .filter(|r| r.outcome == CallClass::Unavailable.as_str())
        .count();
    (unavailable >= UNAVAILABLE_STOP).then_some(CallClass::Unavailable)
}

/// Что пишется в строку журнала одного обращения.
pub(crate) struct Meta<'a> {
    pub(crate) kind: &'a str,
    pub(crate) work: Option<Id>,
    pub(crate) items: Option<u32>,
    pub(crate) run: Option<String>,
}

pub(crate) fn row_of(
    p: &Prepared,
    m: &Meta<'_>,
    outcome: &str,
    usage: Option<model::Usage>,
    ms: Option<u64>,
    http_status: Option<u16>,
) -> CallRow {
    let u = usage.unwrap_or_default();
    CallRow {
        ts: zam_store::time::now(),
        work_id: m.work,
        kind: m.kind.to_string(),
        host: p.host.clone(),
        model: p.conn.model.clone(),
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        estimated: u.estimated,
        ms,
        outcome: outcome.to_string(),
        http_status,
        external: p.route.external,
        items: m.items,
        run: m.run.clone(),
    }
}

pub(crate) async fn journal(db: &zam_store::Db, row: CallRow) {
    if let Err(e) = work_calls::record_call(db, &row).await {
        tracing::warn!(
            outcome = %row.outcome,
            error = %e,
            "внутренние работы: строка журнала отправок не записана"
        );
    }
}

/// Действующие пределы токенов пользователя на сутки и месяц UTC (§6.2 п. 7): потолки `[works]`,
/// сниженные его `works.limits`. Одна функция для отказа сервера ([`fits_limits`]) и показа в
/// WebUI (`GET /works/usage`; финальное ревью M7.3, Minor 6).
pub(crate) fn token_limits(works: &UserWorks, s: &WorksSection) -> (u64, u64) {
    let (mut daily, mut monthly) = (s.max_daily_tokens, s.max_monthly_tokens);
    if let Some(l) = works.limits {
        daily = daily.min(l.daily_tokens);
        monthly = monthly.min(l.monthly_tokens);
    }
    (daily, monthly)
}

/// Пределы токенов (§6.2 п. 7): оценка «вход (счётчик выдачи) + `max_tokens`» помещается в
/// остаток суток и месяца UTC пользователя ([`token_limits`]); расход — сумма по журналу
/// отправок с начала суток и месяца UTC (`zam_store::time::day_start_utc`, `month_start_utc`).
pub(crate) async fn fits_limits(
    db: &zam_store::Db,
    works: &UserWorks,
    s: &WorksSection,
    now: Timestamp,
    estimate: u64,
) -> Result<bool, zam_store::StoreError> {
    let (daily, monthly) = token_limits(works, s);
    if daily == 0 || monthly == 0 {
        return Ok(false);
    }
    let day = zam_store::time::day_start_utc(now);
    let month = zam_store::time::month_start_utc(now);
    let spent_day = work_calls::tokens_since(db, day).await?;
    if spent_day.saturating_add(estimate) > daily {
        return Ok(false);
    }
    let spent_month = work_calls::tokens_since(db, month).await?;
    Ok(spent_month.saturating_add(estimate) <= monthly)
}

/// Оценка расхода обращения: вход счётчиком выдачи + предел ответа.
pub(crate) fn estimate(conn: &ModelConn, convo: &[ChatMessage]) -> u64 {
    let joined: Vec<&str> = convo.iter().map(|m| m.content.as_str()).collect();
    (zam_store::count_tokens(&joined.join("\n")) as u64).saturating_add(u64::from(conn.max_tokens))
}

/// Слот фоновой полосы (`max_parallel`); остановка сервера раньше — `None`.
pub(crate) async fn slot(ctx: &NightCtx) -> Option<ModelSlot> {
    slot_in(ctx, Lane::Background).await
}

/// Слот полосы `lane` без предела ожидания (проверка подключения, работы); остановка сервера
/// раньше — `None`.
pub(crate) async fn slot_in(ctx: &NightCtx, lane: Lane) -> Option<ModelSlot> {
    let calls = &ctx.st().model_calls;
    let lane = match lane {
        Lane::Background => &calls.background,
        Lane::Interactive => &calls.interactive,
    };
    let permit = tokio::select! {
        p = lane.sem.clone().acquire_owned() => p.ok(),
        () = ctx.stopped() => None,
    }?;
    Some(lane.slot(permit))
}

/// Итог одного обращения: ответ или ошибка, длительность (есть — ответ получен) и «сбой сервера
/// без отправки» (поток вызова не запустился или кончился без ответа; ревью r2 Minor 3).
pub(crate) struct Called {
    pub(crate) result: Result<ModelReply, CallError>,
    pub(crate) ms: Option<u64>,
    internal: bool,
}

impl Called {
    fn new(result: Result<ModelReply, CallError>, ms: Option<u64>, internal: bool) -> Called {
        Called {
            result,
            ms,
            internal,
        }
    }

    /// Строка журнала обращения: `ok`, класс ошибки, `aborted` (остановка сервера после
    /// отправки — без `ms`; конец окна ночи — срок попытки, урезанный остатком окна, вышел — с
    /// `ms`) или `internal` (сбой без отправки, без `ms`; отправкой не считается).
    pub(crate) fn row(&self, p: &Prepared, m: &Meta<'_>) -> CallRow {
        match &self.result {
            Ok(reply) => row_of(
                p,
                m,
                work_calls::OUTCOME_OK,
                Some(reply.usage()),
                self.ms,
                Some(200),
            ),
            Err(_) if self.internal => row_of(p, m, work_calls::OUTCOME_INTERNAL, None, None, None),
            Err(e) => row_of(p, m, e.class.as_str(), e.usage, self.ms, e.http_status),
        }
    }
}

/// Одно обращение в **отвязанном** потоке `std::thread` (ни пул блокирующих задач рантайма, ни
/// выход процесса он не держит); поток получает только данные запроса. Остановка сервера
/// (`ctx.stopped()`) — `aborted` без длительности, вызов брошен (поток доживёт до срока `ureq` и
/// ответ выбросит); поток не запустился или кончился без ответа — `aborted` вызывающему, в
/// журнал — `internal`. Обращение записано в реестре точек ([`CallSlots::enter`], M8.10 §3.1),
/// пока поток ждёт ответ.
pub(crate) async fn call(
    ctx: &NightCtx,
    p: &Prepared,
    convo: &[ChatMessage],
    timeout: Duration,
) -> Called {
    let point = PointKey::of(p).map(|k| ctx.st().model_calls.enter(&k));
    call_in(ctx, p, convo, timeout, point).await
}

/// [`call`] с уже сделанной записью в реестре точек `point` (препроцессинг — после ожидания места
/// на точке, M8.10 §3.1 п. 3): запись уходит в поток вызова и снимается, когда запрос кончился.
pub(crate) async fn call_in(
    ctx: &NightCtx,
    p: &Prepared,
    convo: &[ChatMessage],
    timeout: Duration,
    point: Option<PointGuard>,
) -> Called {
    let (conn, route, key) = (p.conn.clone(), p.route.clone(), p.key_clone());
    let convo = convo.to_vec();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let started = Instant::now();
    let spawned = std::thread::Builder::new()
        .name("works-model-call".into())
        .spawn(move || {
            let r = model::call_chat_blocking(
                &conn,
                &route,
                key.as_ref().map(|k| k.as_str()),
                &convo,
                timeout,
            );
            drop(point);
            let _ = tx.send(r);
        });
    let aborted = || Err(CallError::new(CallClass::Aborted));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "внутренние работы: поток вызова модели не запущен");
        return Called::new(aborted(), None, true);
    }
    tokio::select! {
        r = rx => match r {
            Ok(r) => {
                let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Called::new(r, Some(ms), false)
            }
            Err(_) => {
                tracing::warn!("внутренние работы: поток вызова модели завершился без ответа");
                Called::new(aborted(), None, true)
            }
        },
        () = ctx.stopped() => Called::new(aborted(), None, false),
    }
}

/// Ожидание с остановкой: `false` — сервер останавливается.
async fn wait(ctx: &NightCtx, d: Duration) -> bool {
    tokio::select! {
        () = tokio::time::sleep(d) => true,
        () = ctx.stopped() => false,
    }
}

/// Состояние запуска внутри одного [`run_payload`].
struct Run<'a> {
    ctx: &'a NightCtx,
    user: Id,
    kind: WorkKind,
    /// Запуск: у ночи — окно, сверяемое перед каждой попыткой ([`night_left`]).
    run: RunKey,
    db: &'a zam_store::Db,
    p: &'a Prepared,
    meta: Meta<'a>,
    /// Уже было обращение с ключом в этом запуске (аудит `key_use` — раз на запуск).
    key_used: bool,
    /// Строк `unavailable` запуска.
    unavailable: usize,
    /// Время строки журнала последнего полученного ответа (причина `bad_json` — к ней, M7.7).
    last_ok: Option<Timestamp>,
}

impl Run<'_> {
    /// Одно обращение с повторами (§6.2 пп. 5, 7). Перед **каждой** попыткой: действующий режим
    /// вида и пауза (выключил человек, пока шло ожидание повтора, — `blocked` без запроса; ревью
    /// r1 Important 2), предел (не помещается — строка `limit`, запроса нет), слот сервера, аудит
    /// `key_use` перед первым обращением запуска (не записался — обращения нет); строка журнала
    /// на каждое обращение; `rate` с `retry-after` ≤ 60 с — ожидание и один повтор; `unavailable`
    /// — до двух повторов (через 10 и 60 с), пока строк запуска меньше трёх; первый `timeout` —
    /// сразу повтор с удвоенным сроком и аудит, следующий подряд — как `unavailable` (в журнале —
    /// `unavailable`); `auth`, `not_found` — пауза. У ночи перед каждой попыткой и перед повтором по
    /// сроку — окно ([`night_left`]): вне окна — `aborted` без запроса; срок попытки — не дольше
    /// остатка окна ([`attempt_timeout`]), урезанный срок вышел — строка и класс `aborted` без
    /// повтора (зависшая модель не держит ночь после окна).
    async fn send(&mut self, convo: &[ChatMessage]) -> Result<ModelReply, CallError> {
        let st = self.ctx.st();
        let mut timeout = call_timeout(&st.works());
        let (mut rate_retried, mut retries) = (false, 0usize);
        // прошлая попытка обращения кончилась сроком ответа
        let mut timed_out = false;
        loop {
            if self.ctx.stopping() {
                return Err(CallError::new(CallClass::Aborted));
            }
            // настройки сервера — на каждую попытку: правка администратора в WebUI (доступ,
            // потолки) действует и на повтор (M7.6 §9.9)
            let cfg = &st.works();
            // окно ночи — до строк журнала и аудита попытки
            night_left(self.run, cfg, zam_store::time::now())?;
            let works = settings::load(&st.system, self.user)
                .await
                .map_err(|e| conn::internal("настройки исполнителя", e).error)?;
            if settings::effective_mode(self.kind, &works, cfg).0 != WorksMode::Model {
                return Err(CallError::new(CallClass::Blocked));
            }
            let now = zam_store::time::now();
            let need = estimate(&self.p.conn, convo);
            match fits_limits(self.db, &works, cfg, now, need).await {
                Ok(true) => {}
                Ok(false) => {
                    journal(
                        self.db,
                        row_of(
                            self.p,
                            &self.meta,
                            CallClass::Limit.as_str(),
                            None,
                            None,
                            None,
                        ),
                    )
                    .await;
                    return Err(CallError::new(CallClass::Limit));
                }
                Err(e) => return Err(conn::internal("расход токенов", e).error),
            }
            let Some(_permit) = slot(self.ctx).await else {
                return Err(CallError::new(CallClass::Aborted));
            };
            // остаток окна — после ожидания слота: срок попытки не дольше него
            let attempt =
                attempt_timeout(timeout, night_left(self.run, cfg, zam_store::time::now())?);
            if self.p.has_key() && !self.key_used {
                let logged = pause::audit(
                    st,
                    pause::SYSTEM,
                    None,
                    self.user,
                    "works.model.key_use",
                    json!({"vault": format!("v:{}", self.p.conn.vault), "host": self.p.host}),
                )
                .await;
                // ключ без следа в аудите наружу не уходит
                if !logged {
                    return Err(CallError::new(CallClass::Aborted));
                }
                self.key_used = true;
            }
            let mut called = call(self.ctx, self.p, convo, attempt).await;
            let late = matches!(&called.result, Err(e) if e.class == CallClass::Timeout);
            // срок попытки, урезанный остатком окна, вышел — окно кончилось: строка `aborted`,
            // повтора нет (это не срок модели и не `unavailable`)
            let cut = late && attempt < timeout;
            if let Err(e) = &mut called.result {
                if cut {
                    e.class = CallClass::Aborted;
                } else if late && timed_out {
                    // срок подряд — как `unavailable` (строка журнала тоже: стоп — по строкам)
                    e.class = CallClass::Unavailable;
                }
            }
            timed_out = late && !cut;
            let row = called.row(self.p, &self.meta);
            let ts = row.ts;
            journal(self.db, row).await;
            let e = match called.result {
                Ok(reply) => {
                    self.last_ok = Some(ts);
                    return Ok(reply);
                }
                Err(e) => e,
            };
            match e.class {
                CallClass::Auth | CallClass::NotFound => {
                    pause::set_paused(st, self.user, e.class, None, pause::SYSTEM, None).await;
                    return Err(e);
                }
                CallClass::Rate
                    if !rate_retried && e.retry_after.is_some_and(|s| s <= RATE_WAIT_MAX_S) =>
                {
                    rate_retried = true;
                    if !wait(self.ctx, rate_wait(e.retry_after.unwrap_or(0))).await {
                        return Err(CallError::new(CallClass::Aborted));
                    }
                }
                CallClass::Timeout => {
                    // окно ночи кончилось за попытку — повтора нет (ни аудита повтора)
                    night_left(self.run, cfg, zam_store::time::now())?;
                    let next = timeout_retry(timeout);
                    // повтор по сроку виден в аудите; не записался — повтор всё равно идёт
                    // (обращение с ключом уже в аудите `key_use`)
                    pause::audit(
                        st,
                        pause::SYSTEM,
                        None,
                        self.user,
                        "works.model.timeout_retry",
                        json!({"host": self.p.host, "kind": self.meta.kind,
                               "timeout_ms": duration_ms(timeout), "next_ms": duration_ms(next)}),
                    )
                    .await;
                    tracing::info!(
                        host = %self.p.host,
                        timeout_ms = duration_ms(timeout),
                        next_ms = duration_ms(next),
                        "внутренние работы: модель не ответила в срок — повтор с удвоенным сроком"
                    );
                    timeout = next;
                }
                CallClass::Unavailable => {
                    self.unavailable += 1;
                    if self.unavailable >= UNAVAILABLE_STOP || retries >= UNAVAILABLE_RETRY.len() {
                        return Err(e);
                    }
                    if !wait(self.ctx, unavailable_wait(retries)).await {
                        return Err(CallError::new(CallClass::Aborted));
                    }
                    retries += 1;
                }
                _ => return Err(e),
            }
        }
    }
}

/// Выполняет пакет работы подключённой моделью (§6.2, §6.3 п. 7). Запроса нет вовсе (класс
/// `blocked`, без паузы), если действующий режим вида не `model` (`[works] enabled = false`,
/// режим `off`/`agent`, нет подключения, `model_access = "off"`, пауза) — и перед каждым
/// обращением, а не только в начале; у ночи — вне её окна (`aborted`); после «стопа до следующей
/// ночи» этого запуска (класс стопа); нулевой потолок и предел — `limit`. Второй скан
/// выбрасывает элементы с находкой (`dropped`); после него пусто — запроса нет, `json = null`.
/// Ответ не JSON — один повтор беседы, затем `bad_json`. `work` — работа `j:<id>` (строки
/// журнала). Паузу (`auth`, `not_found`, `blocked`, `vault`, `vault_changed`) ставит сам.
pub async fn run_payload(
    ctx: &NightCtx,
    user: Id,
    run: RunKey,
    payload: Payload,
    kind: WorkKind,
    work: Option<Id>,
) -> Result<ModelOutcome, CallError> {
    if ctx.stopping() {
        return Err(CallError::new(CallClass::Aborted));
    }
    let st = ctx.st();
    let cfg = &st.works();
    let lock = st.model_calls.user(user);
    let _guard = tokio::select! {
        g = lock.lock_owned() => g,
        () = ctx.stopped() => return Err(CallError::new(CallClass::Aborted)),
    };
    let works = settings::load(&st.system, user)
        .await
        .map_err(|e| conn::internal("настройки исполнителя", e).error)?;
    if settings::effective_mode(kind, &works, cfg).0 != WorksMode::Model {
        return Err(CallError::new(CallClass::Blocked));
    }
    night_left(run, cfg, zam_store::time::now())?;
    let db = st
        .users
        .get(user)
        .await
        .map_err(|e| conn::internal("база пользователя", e).error)?;
    let rows: Vec<CallRow> = work_calls::calls_of_run(&db, &run.run())
        .await
        .map_err(|e| conn::internal("журнал отправок", e).error)?;
    if let Some(class) = stopped(&rows) {
        return Err(CallError::new(class));
    }
    let Scanned { payload, dropped } = second_scan(payload)?;
    // только контекст вида (`n = 0`, заметки Rules) без элементов работы — запроса нет
    if payload.items.iter().all(|i| i.n == 0) {
        return Ok(ModelOutcome {
            json: Value::Null,
            dropped,
        });
    }
    let items = u32::try_from(payload.items.len()).ok();
    let p = match conn::prepare(ctx, user, &works, pause::SYSTEM, None).await {
        Ok(p) => p,
        Err(r) => {
            // имя не разрешилось — строка без отправки: три `unavailable` за запуск — стоп
            if r.error.class == CallClass::Unavailable
                && let Some(c) = &works.model
            {
                let host = c.pinned.as_ref();
                journal(
                    &db,
                    CallRow {
                        ts: zam_store::time::now(),
                        work_id: work,
                        kind: kind.as_str().to_string(),
                        host: host.map(super::egress::host_label).unwrap_or_default(),
                        model: c.model.clone(),
                        input_tokens: 0,
                        output_tokens: 0,
                        estimated: false,
                        ms: None,
                        outcome: CallClass::Unavailable.as_str().to_string(),
                        http_status: None,
                        external: host.is_none_or(|b| super::egress::assumed_external(&b.host)),
                        items,
                        run: Some(run.run()),
                    },
                )
                .await;
            }
            return Err(r.error);
        }
    };
    let mut call_run = Run {
        ctx,
        user,
        kind,
        run,
        db: &db,
        p: &p,
        meta: Meta {
            kind: kind.as_str(),
            work,
            items,
            run: Some(run.run()),
        },
        key_used: rows.iter().any(CallRow::sent),
        unavailable: rows
            .iter()
            .filter(|r| r.outcome == CallClass::Unavailable.as_str())
            .count(),
        last_ok: None,
    };
    let mut convo = vec![
        ChatMessage::system(payload.system()),
        ChatMessage::user(payload.user()),
    ];
    let mut retried = false;
    // причины неразобранных ответов (M7.7): время — строки журнала этого ответа
    let mut faults: Vec<JsonFault> = Vec::new();
    loop {
        let reply = call_run.send(&convo).await?;
        match json_step(&convo, &reply, retried) {
            JsonStep::Done(json) => return Ok(ModelOutcome { json, dropped }),
            JsonStep::Retry(next, f) => {
                faults.push(JsonFault {
                    at: call_run.last_ok,
                    ..f
                });
                convo = next;
                retried = true;
            }
            JsonStep::Failed(mut e, f) => {
                faults.push(JsonFault {
                    at: call_run.last_ok,
                    ..f
                });
                e.json = faults;
                return Err(e);
            }
        }
    }
}

/// Тестовые точки исполнения (фича `test-hooks`): срок обращения и ожидания повторов в
/// миллисекундах — тесты идут секунды. Настройки общие для процесса.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod test_hooks {
    use std::sync::Mutex;
    use std::time::Duration;

    use jiff::Timestamp;

    #[derive(Clone, Copy, Default)]
    struct Hooks {
        call_timeout: Option<Duration>,
        retry: Option<[Duration; 2]>,
        rate_unit: Option<Duration>,
        night_end: Option<Timestamp>,
    }

    static HOOKS: Mutex<Hooks> = Mutex::new(Hooks {
        call_timeout: None,
        retry: None,
        rate_unit: None,
        night_end: None,
    });

    fn get() -> Hooks {
        *HOOKS.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(f: impl FnOnce(&mut Hooks)) {
        f(&mut HOOKS.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Срок одного обращения вместо `[works] call_timeout_s`.
    pub fn set_call_timeout_ms(ms: u64) {
        set(|h| h.call_timeout = Some(Duration::from_millis(ms)));
    }

    /// Ожидание перед первым и вторым повтором `unavailable` вместо 10 и 60 с.
    pub fn set_retry_delays_ms(first: u64, second: u64) {
        set(|h| h.retry = Some([Duration::from_millis(first), Duration::from_millis(second)]));
    }

    /// Единица `retry-after` (`rate`) вместо секунды.
    pub fn set_rate_unit_ms(ms: u64) {
        set(|h| h.rate_unit = Some(Duration::from_millis(ms)));
    }

    /// Конец окна ночи ([`super::RunKey::night_window`]) вместо `slot + [works] window_min`
    /// (у `window_min` шаг — минута); `None` — по конфигурации. Только запуски ночи.
    pub fn set_night_end(t: Option<Timestamp>) {
        set(|h| h.night_end = t);
    }

    /// Снимает подмены.
    pub fn reset() {
        set(|h| *h = Hooks::default());
    }

    pub(crate) fn call_timeout() -> Option<Duration> {
        get().call_timeout
    }

    pub(super) fn retry_delay(i: usize) -> Option<Duration> {
        get().retry.map(|r| r[i.min(1)])
    }

    pub(super) fn rate_unit() -> Option<Duration> {
        get().rate_unit
    }

    pub(super) fn night_end() -> Option<Timestamp> {
        get().night_end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Слот фоновой полосы без ожидания (занятой полосы тест не ждёт).
    fn take(s: &CallSlots) -> ModelSlot {
        s.background
            .slot(s.background.sem.clone().try_acquire_owned().unwrap())
    }

    fn key(scheme: &str, addr: &str, model: &str) -> PointKey {
        PointKey {
            scheme: scheme.into(),
            addr: addr.parse().unwrap(),
            model: model.into(),
        }
    }

    /// `max_parallel` без перезапуска (M7.6 §9.9): рост — разрешения сразу; снижение при занятых
    /// слотах — свободные изымаются сразу, занятые — при возврате (долг), рост гасит долг.
    #[tokio::test]
    async fn call_slots_resize() {
        let s = CallSlots::new(2, 2);
        s.resize(4);
        assert_eq!(s.available(), 4);
        let (a, b, c) = (take(&s), take(&s), take(&s));
        // 3 заняты, 1 свободен: снижение до 1 — свободный изъят, долг 2
        s.resize(1);
        assert_eq!(s.available(), 0);
        drop(a);
        drop(b);
        assert_eq!(s.available(), 0, "возвращённые в долг не идут");
        drop(c);
        assert_eq!(s.available(), 1);
        let d = take(&s);
        s.resize(3);
        assert_eq!(s.available(), 2);
        // снижение при одном занятом гасится возвратом, рост до прежнего — без лишних
        s.resize(1);
        assert_eq!(s.available(), 0);
        s.resize(2);
        assert_eq!(s.available(), 1);
        drop(d);
        assert_eq!(s.available(), 2);
    }

    /// M8.10 §3.1: интерактивная полоса не ждёт занятую фоновую (ночной вызов держит слот), у неё
    /// свой предел; занята сама — ожидание не дольше заданного и отказ.
    #[tokio::test]
    async fn interactive_lane_ignores_busy_background() {
        let s = CallSlots::new(1, 2);
        let night = take(&s);
        assert_eq!(s.available(), 0);
        let a = s
            .interactive_within(Duration::ZERO)
            .await
            .expect("фоновая занята — интерактивная свободна");
        let b = s
            .interactive_within(Duration::from_millis(10))
            .await
            .expect("второе интерактивное разрешение");
        assert_eq!(s.available_interactive(), 0);
        let started = Instant::now();
        assert!(
            s.interactive_within(Duration::from_millis(100))
                .await
                .is_none()
        );
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "{:?}",
            started.elapsed()
        );
        drop(a);
        assert_eq!(s.available_interactive(), 1);
        assert!(s.interactive_within(Duration::ZERO).await.is_some());
        drop((b, night));
        assert_eq!((s.available(), s.available_interactive()), (1, 2));
    }

    /// M8.10 §3.1, §3.2: `resize` фоновой полосы не трогает интерактивную, `resize_interactive` —
    /// фоновую; долг снижения — у каждой полосы свой.
    #[tokio::test]
    async fn resize_background_keeps_interactive() {
        let s = CallSlots::new(1, 2);
        s.resize(4);
        assert_eq!((s.available(), s.available_interactive()), (4, 2));
        let i = s.interactive_within(Duration::ZERO).await.unwrap();
        // одно занято: свободное изъято сразу, занятое — без долга (предел 1)
        s.resize_interactive(1);
        assert_eq!((s.available(), s.available_interactive()), (4, 0));
        s.resize(1);
        assert_eq!((s.available(), s.available_interactive()), (1, 0));
        drop(i);
        assert_eq!((s.available(), s.available_interactive()), (1, 1));
        s.resize_interactive(8);
        assert_eq!((s.available(), s.available_interactive()), (1, 8));
        s.resize(3);
        assert_eq!((s.available(), s.available_interactive()), (3, 8));
    }

    /// M8.10 §3.1: реестр — по ключу точки (схема, IP и порт, модель): другая модель, хост, порт
    /// или схема — другая точка; запись снимается при уничтожении, пустые точки не копятся. Ключ
    /// подключения — первый адрес маршрута и модель; маршрут без адресов — без ключа.
    #[test]
    fn points_by_key_host_and_model() {
        let s = CallSlots::new(1, 2);
        let a = key("http", "192.168.0.117:8080", "qwen");
        let others = [
            key("http", "192.168.0.117:8080", "llama"),
            key("http", "192.168.0.118:8080", "qwen"),
            key("http", "192.168.0.117:8081", "qwen"),
            key("https", "192.168.0.117:8080", "qwen"),
        ];
        let g1 = s.enter(&a);
        let g2 = s.enter(&a);
        assert_eq!(s.running(&a), 2);
        for o in &others {
            assert_eq!(s.running(o), 0, "{o:?}");
        }
        let g3 = s.enter(&others[0]);
        assert_eq!((s.running(&a), s.running(&others[0])), (2, 1));
        drop(g1);
        assert_eq!(s.running(&a), 1);
        drop((g2, g3));
        assert_eq!((s.running(&a), s.running(&others[0])), (0, 0));
        assert!(s.points.running.lock().unwrap().is_empty());
        // ключ подключения: схема адреса, первый адрес маршрута, модель
        let route = |addrs: &[&str]| crate::works::egress::Route {
            base: crate::works::egress::BaseUrl {
                scheme: "http".into(),
                host: "llm.lan".into(),
                port: 8080,
                path: "/v1".into(),
            },
            addrs: addrs.iter().map(|x| x.parse().unwrap()).collect(),
            reach: crate::works::egress::Reach::Lan,
            external: false,
        };
        let p = Prepared::for_test(
            "openai",
            "qwen",
            route(&["192.168.0.117:8080", "192.168.0.118:8080"]),
        );
        assert_eq!(PointKey::of(&p), Some(a));
        assert_eq!(
            PointKey::of(&Prepared::for_test("openai", "qwen", route(&[]))),
            None
        );
    }

    /// M8.10 §3.1 п. 3: ёмкость точки заполнена — ожидание до срока и отказ (`busy` у
    /// вызывающего), реестр не тронут; точка освободилась за время ожидания — место сразу;
    /// ёмкость больше идущих — без ожидания.
    #[tokio::test]
    async fn known_capacity_full_waits_then_busy() {
        let s = CallSlots::new(1, 2);
        let k = key("http", "127.0.0.1:8080", "m");
        let night = s.enter(&k);
        let g = s
            .enter_within(&k, 2, tokio::time::Instant::now())
            .await
            .expect("ёмкость 2, идёт одно — место есть");
        assert_eq!(s.running(&k), 2);
        drop(g);
        let started = Instant::now();
        let until = tokio::time::Instant::now() + Duration::from_millis(200);
        assert!(!s.wait_point(&k, 1, until).await);
        assert!(s.enter_within(&k, 1, until).await.is_none());
        assert!(
            started.elapsed() >= Duration::from_millis(190),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(s.running(&k), 1, "отказ в реестр не пишет");
        // ночной вызов кончился через 50 мс — место за время ожидания
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(night);
        });
        let started = Instant::now();
        let g = s
            .enter_within(&k, 1, tokio::time::Instant::now() + Duration::from_secs(5))
            .await
            .expect("место после освобождения");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(s.running(&k), 1);
        release.await.unwrap();
        drop(g);
        assert_eq!(s.running(&k), 0);
    }

    fn item(n: usize, text: &str) -> PayloadItem {
        PayloadItem {
            n,
            text: text.into(),
        }
    }

    fn secret() -> String {
        format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5")
    }

    /// Действующие пределы — меньший из потолка `[works]` и своего `works.limits` по каждому
    /// окну; без своих — потолки (одна функция у отказа и у `GET /works/usage`, финальное ревью
    /// M7.3, Minor 6).
    #[test]
    fn token_limits_min_of_two() {
        let s = WorksSection {
            max_daily_tokens: 1000,
            max_monthly_tokens: 5000,
            ..WorksSection::default()
        };
        let mut u = UserWorks::default();
        assert_eq!(token_limits(&u, &s), (1000, 5000));
        u.limits = Some(settings::Limits {
            daily_tokens: 400,
            monthly_tokens: 9000,
        });
        assert_eq!(token_limits(&u, &s), (400, 5000));
    }

    /// Блок `json`, объект в тексте, строки со скобками, `<think>`, не объект, нет объекта.
    #[test]
    fn extract_json_cases() {
        assert_eq!(extract_json("{\"a\": 1}").unwrap(), json!({"a": 1}));
        assert_eq!(
            extract_json("Итог:\n```json\n{\"a\": [1, 2]}\n```\nконец").unwrap(),
            json!({"a": [1, 2]})
        );
        // блок без языка пропускается, объект — из текста
        assert_eq!(
            extract_json("```\nкод\n```\nи {\"b\": true}").unwrap(),
            json!({"b": true})
        );
        // блок json сильнее объекта раньше него
        assert_eq!(
            extract_json("{\"x\": 0} потом ```JSON\n{\"y\": 1}\n```").unwrap(),
            json!({"y": 1})
        );
        assert_eq!(
            extract_json("Вот: {\"q\": \"скобка } и { и \\\" кавычка\"} — всё").unwrap(),
            json!({"q": "скобка } и { и \" кавычка"})
        );
        assert_eq!(
            extract_json("<think>думаю {не JSON}</think>\n{\"ok\": true}").unwrap(),
            json!({"ok": true})
        );
        assert!(extract_json("[1, 2]").is_err());
        let kind = |t: &str| extract_json(t).unwrap_err().kind;
        assert_eq!(kind("```json\n[1]\n```"), JsonFaultKind::NotObject);
        assert_eq!(kind("просто текст"), JsonFaultKind::NoObject);
        // `{` без пары — ответ оборван, а не «нет объекта»
        assert_eq!(kind("{\"a\": "), JsonFaultKind::Unclosed);
        assert_eq!(kind("```json\n{\"a\": \n```"), JsonFaultKind::Eof);
        assert_eq!(kind("{\"a\": 1,}"), JsonFaultKind::Syntax);
    }

    /// M7.7: причина разбора — категория, строка, столбец и фраза из закрытого набора; текста
    /// ответа в ней нет (ни в JSON причины, ни во фразе).
    #[test]
    fn json_fault_position_without_reply_text() {
        let secret_word = "приватное-слово-7f";
        let f = extract_json(&format!("{{\n  \"a\": \"{secret_word}\",\n}}")).unwrap_err();
        assert_eq!(f.kind, JsonFaultKind::Syntax);
        assert_eq!((f.line, f.column), (Some(3), Some(1)));
        assert_eq!(f.detail, Some("лишняя запятая перед } или ]"));
        let v = f.to_json(2);
        assert_eq!(v["attempt"], 2);
        assert_eq!(v["kind"], "syntax");
        assert_eq!(v["line"], 3);
        assert!(!v.to_string().contains(secret_word), "{v}");
        // перевод строки внутри строки — частая ошибка моделей
        let f = extract_json("{\"a\": \"раз\nдва\"}").unwrap_err();
        assert_eq!(f.kind, JsonFaultKind::Syntax);
        assert!(f.detail.unwrap().contains("управляющий символ"), "{f:?}");
        // у «нет объекта» позиции нет
        let v = extract_json("текст").unwrap_err().to_json(1);
        assert_eq!(v["kind"], "no_object");
        assert!(v["line"].is_null() && v["column"].is_null());
    }

    /// Повтор — беседа плюс ответ и просьба; ошибка разбора усечена.
    #[test]
    fn json_step_retry_then_fail() {
        let convo = vec![ChatMessage::system("с"), ChatMessage::user("п")];
        let reply = ModelReply {
            text: "не JSON".into(),
            input_tokens: 5,
            output_tokens: 3,
            estimated: false,
            reasoning: false,
        };
        let JsonStep::Retry(next, first) = json_step(&convo, &reply, false) else {
            panic!("повтор");
        };
        assert_eq!(first.kind, JsonFaultKind::NoObject);
        assert_eq!(next.len(), 4);
        assert_eq!(next[2], ChatMessage::assistant("не JSON"));
        assert!(next[3].content.starts_with("ответ не JSON: "));
        let JsonStep::Failed(e, second) = json_step(&next, &reply, true) else {
            panic!("отказ");
        };
        assert_eq!(second.kind, JsonFaultKind::NoObject);
        assert_eq!(e.class, CallClass::BadJson);
        assert_eq!(e.usage.unwrap().output_tokens, 3);
        let long = repair_prompt(&"x".repeat(1000));
        assert!(long.chars().count() < 260, "{long}");
    }

    /// Второй скан: выброшены только элементы с находкой; находка в инструкции или схеме —
    /// `secret_in_payload`; чистый пакет не меняется.
    #[test]
    fn second_scan_drops_items() {
        let p = Payload {
            instruction: "инструкция".into(),
            schema: "{}".into(),
            items: vec![
                item(1, "чисто"),
                item(2, &format!("ключ {}", secret())),
                item(3, "тоже чисто"),
                item(4, &format!("и здесь {}", secret())),
            ],
        };
        let s = second_scan(p.clone()).unwrap();
        assert_eq!(s.dropped, vec![2, 4]);
        assert_eq!(s.payload.user(), "чисто\n\nтоже чисто");
        assert!(zam_secrets::scan_secrets(&s.payload.user()).is_empty());
        let clean = Payload {
            items: vec![item(1, "чисто")],
            ..p.clone()
        };
        assert_eq!(second_scan(clean.clone()).unwrap().payload, clean);
        let mut bad = p.clone();
        bad.schema = format!("{{\"k\": \"{}\"}}", secret());
        assert_eq!(
            second_scan(bad).unwrap_err().class,
            CallClass::SecretInPayload
        );
        assert_eq!(p.system(), "инструкция\n\n{}");
    }

    /// M8.9 T11: повтор по сроку — удвоенный срок, не больше [`TIMEOUT_RETRY_MAX`].
    #[test]
    fn timeout_retry_doubles_to_cap() {
        let s = Duration::from_secs;
        assert_eq!(timeout_retry(s(300)), s(600));
        assert_eq!(timeout_retry(s(1800)), s(3600));
        assert_eq!(timeout_retry(s(2500)), s(3600));
        assert_eq!(timeout_retry(s(3600)), s(3600));
        assert_eq!(TIMEOUT_RETRY_MAX, s(3600));
    }

    /// M8.9 T11, раунд правок 1 (I2): окно ночи перед попыткой — внутри окна остаток до конца,
    /// до начала и с концом окна — `aborted`; у ручного запуска окна нет. Срок попытки — не
    /// дольше остатка окна.
    #[test]
    fn night_left_caps_attempt() {
        let s = WorksSection {
            at: "04:30".into(),
            tz: "UTC".into(),
            window_min: 120,
            ..WorksSection::default()
        };
        let d = civil::date(2026, 12, 4);
        let at = |h: i8, m: i8, sec: i8| {
            d.at(h, m, sec, 0)
                .to_zoned(jiff::tz::TimeZone::UTC)
                .unwrap()
                .timestamp()
        };
        let night = RunKey::Night(d);
        let secs = Duration::from_secs;
        assert_eq!(
            night_left(night, &s, at(5, 0, 0)).unwrap(),
            Some(secs(90 * 60))
        );
        assert_eq!(night_left(night, &s, at(6, 29, 59)).unwrap(), Some(secs(1)));
        for t in [at(4, 29, 59), at(6, 30, 0), at(23, 0, 0)] {
            assert_eq!(
                night_left(night, &s, t).unwrap_err().class,
                CallClass::Aborted,
                "{t}"
            );
        }
        let manual = RunKey::Manual(Id::new());
        assert_eq!(night_left(manual, &s, at(12, 0, 0)).unwrap(), None);
        assert_eq!(attempt_timeout(secs(1800), None), secs(1800));
        assert_eq!(attempt_timeout(secs(1800), Some(secs(60))), secs(60));
        assert_eq!(attempt_timeout(secs(1800), Some(secs(7200))), secs(1800));
    }

    /// M8.9 T11: строки `timeout` (первый срок обращения) не считаются в [`UNAVAILABLE_STOP`];
    /// три `unavailable` — стоп.
    #[test]
    fn timeout_rows_do_not_stop_run() {
        let row = |outcome: &str| CallRow {
            ts: zam_store::time::now(),
            work_id: None,
            kind: "probes".into(),
            host: "127.0.0.1:1".into(),
            model: "m".into(),
            input_tokens: 0,
            output_tokens: 0,
            estimated: false,
            ms: None,
            outcome: outcome.into(),
            http_status: None,
            external: false,
            items: None,
            run: None,
        };
        let timeouts: Vec<CallRow> = (0..5).map(|_| row("timeout")).collect();
        assert_eq!(stopped(&timeouts), None);
        let mut rows = timeouts;
        rows.extend((0..2).map(|_| row("unavailable")));
        assert_eq!(stopped(&rows), None);
        rows.push(row("unavailable"));
        assert_eq!(stopped(&rows), Some(CallClass::Unavailable));
    }
}
