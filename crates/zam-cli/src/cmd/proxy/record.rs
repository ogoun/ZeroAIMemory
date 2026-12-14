//! Запись шагов и расхода на сервер zam (M9.1 §5.3, §8.2, §12): получатель итогов потока разбора
//! ([`sink`]) и поток записи ([`spawn_recorder`]) со спулом на диске ([`super::spool`]).
//!
//! - **Что пишется.** Шаг сессии с регистрацией ([`super::project`]) — [`Record::Step`]: пачками
//!   `POST /sessions/{id}/steps` на сервер проекта. Сессия без регистрации, запрос без id сессии
//!   (решение контроллера M9.1) и id, который сервер не примет (пустой, длиннее
//!   [`NAME_MAX`] символов, с управляющими символами, зарезервированный), — [`Record::Usage`]:
//!   только числа расхода (агент, модель, класс, usage, `errors` при статусе от 400, день UTC по
//!   началу шага), `POST /usage/models` на сервер по умолчанию — настройками домашнего каталога,
//!   «вне проекта». Имя модели и класс запроса до отправки — без управляющих символов, не длиннее
//!   [`NAME_MAX`] символов (решение контроллера M9.1; класс — итоговая рецензия M9.1, M1): иначе
//!   сервер отказывает всей пачке.
//! - **Субагент Codex** с регистрацией родителя ([`borrowed_parent`]; итоговая рецензия M9.1, I1)
//!   пишет шаги под своим id сессии с полем `parent` пачки — id родителя: сервер заводит его сессию
//!   дочерней, и она не попадает в «Последнее известное состояние» дайджеста. Родитель хранится и
//!   в строке спула; шаги с разными родителями в одну пачку не попадают.
//! - **Сервер записи** (решение контроллера M9.1). Адрес — поиском настроек проекта от `root`
//!   регистрации (файлы `CLAUDE.md`/`AGENTS.md` вверх от корня, `~/.zeroaimemory/config.toml`)
//!   **без** `ZAM_URL` окружения `serve`: посредник запущен из окружения одного агента, а пишет
//!   сессии всех проектов. Пара `ZAM_URL` + `ZAM_TOKEN` окружения — для сервера, чей адрес и есть
//!   `ZAM_URL` после нормализации ([`normalize_url`]; [`use_env`]): у корня свой адрес — только
//!   если он равен `ZAM_URL`; своего адреса нет — если `ZAM_URL` — сервер сессии (`server`
//!   регистрации: хук, записавший её, видел тот же сервер) или это расход вне проектов (там
//!   только числа). Токен окружения на другой адрес не уходит; нет ни адреса, ни подходящей пары
//!   — записи корня отбрасываются, строка в журнал одна. Адрес сессии (`server` регистрации, у
//!   строки спула — её `server`) после нормализации (хвостовой `/`, регистр схемы и хоста) не
//!   равен найденному — записи не отправляются (`dropped`), строка в журнал одна на корень; после
//!   правки настроек (найден другой адрес) — снова строка. Сервер и токен корня помнятся
//!   [`TARGET_TTL`] по ключу (корень, пара окружения).
//! - **Пачки.** Шаги — по сессии, до `batch_max` (64) шагов и [`BATCH_BYTES`] байт тела **[решение
//!   исполнителя M9.1]** (сервер принимает до 16 МиБ, а 413 — окончательный отказ) или раз в
//!   `flush_every` (2 с). Расход — суммами по (день, агент, модель, класс) раз в `flush_every`.
//!   Пачке расхода при сборке даётся `batch_id` (UUID), он хранится с ней в спуле: повтор той же
//!   пачки сервер не прибавляет второй раз (решение контроллера M9.1).
//! - **К серверу zam — напрямую** (решение контроллера M9.1): клиент [`crate::client`] собран с
//!   `proxy(None)` — прокси агентов и окружения посредника запись не касаются. Повторов внутри
//!   клиента нет ([`Retry::Off`]): повторяет спул.
//! - **Признак сервера.** Перед первой отправкой на сервер — `GET /health`: нужен признак
//!   `memory_proxy` (кэш [`FEATURE_TTL`], 10 мин — [`Features`], общий с обновлением режимов
//!   проекта). Нет признака — записи на этот сервер отбрасываются, одна строка в журнал на сервер.
//! - **Исходы отправки** (решения контроллера M9.1):
//!   - сеть, 5xx, 429 — повтор: пачка в спул, пауза сервера 2 с ×2 до `backoff_max` (5 мин);
//!   - 409 у шагов — сессия уже принадлежит другому решению: пачка отбрасывается, сессия
//!     запоминается до перезапуска, её следующие шаги отбрасываются без отправки, строка в журнал
//!     одна на сессию; отправки без `solution` нет;
//!   - прочие ответы 4xx (400, 403, 404, 413, 422; так же 401, 405, 415 **[решение исполнителя
//!     M9.1]**) — окончательный отказ: без повтора и без спула, строка в журнал со статусом и
//!     `detail` (обрезан, значения в кавычках скрыты), без текстов шага — одна на пару (сессия, а
//!     у расхода — сервер; статус), как у 409; счётчик `rejected`;
//!   - ответ сервера — успех, окончательный отказ или 409 — снимает паузу сервера;
//!   - ответ шагов с `renumbered > 0` — строка в журнал; `warnings: ["secrets_masked"]` — строка
//!     предупреждения; обе без текстов.
//! - **Спул** `spool/` ([`super::spool`]): шаги — `<hex16>.jsonl`, строка на шаг (время, сессия,
//!   агент, корень, решение, сервер, родитель — если есть, шаг); расход — `usage.jsonl`, строка
//!   на пачку с её `batch_id` и сервером. Досылка — только на сервер строки (строка без
//!   родителя — пачка без `parent`). Пока у сессии есть файл спула, её новые шаги дописываются
//!   туда же: порядок номеров сохраняется; файл сессии проверяется и на
//!   диске — его мог оставить прежний `serve`. Досылка — при запуске и по окончании паузы
//!   сервера. Каталог спула пересматривается раз в `rescan_every` (30 с), в том числе при пустом
//!   оглавлении (решение контроллера M9.1): прежний `serve` при закрытии (§9.5 — до 10 мин после
//!   запуска нового) кладёт несобранное в спул; незнакомые файлы входят в оглавление и
//!   досылаются, размер известных — по диску. Строка без `\n` в конце файла — её ещё пишут:
//!   досылка останавливается перед ней. Пачка расхода старше [`USAGE_KEEP`] (7 дней — столько
//!   сервер помнит ключи) при досылке отбрасывается со строкой в журнал. Предел `spool_max`
//!   (64 МиБ) соблюдается до записи: старейшие строки удаляются раньше, чем дописываются новые;
//!   счётчик `dropped`. Строка, которая не разбирается, отбрасывается.
//! - **Диск полон** (сбой записи спула): запись выключается до перезапуска `serve`, одна строка в
//!   журнал, `recording: false`; передача агентам идёт как прежде.
//! - **Закрытие** — очередь закрыта (поток разбора остановлен): несобранные пачки ложатся в спул
//!   без отправки (решение контроллера M9.1) — закрытие `serve` не ждёт сеть; досылка — при
//!   следующем запуске. Затем поток выходит ([`RecordStats::finished`]).
//! - **Передача** (решение контроллера M9.1, §9.5): с закрытием приёма ([`RecordStats::closed`])
//!   прежний `serve` дообслуживает соединения до 10 мин рядом с новым и только дописывает спул:
//!   готовые пачки — в спул без отправки, без досылки, пересмотра каталога, предела и среза.
//!   Досылку и срез ведёт новый `serve`; срез сверяет первую строку файла ([`Spool::cut_head`]).
//!   Дописывание и срез — под блокировкой спула; не взята за `spool::LOCK_WAIT` (решение
//!   контроллера M9.1, пересмотр): строки ничем не отбрасываются — ждут в памяти и повторяются на
//!   следующем шаге (новые строки того же файла — за ними, порядок сохраняется; пока они ждут,
//!   пачки сессии идут в спул, а не на сервер; пока они ждут, новые строки блокировку не ждут —
//!   одна попытка); при закрытии блокировка ждётся до [`PARK_LOCK_WAIT`] (5 с) от его начала на
//!   всё. `dropped` — только окончательный сбой: не дождались при закрытии, ждущих строк больше
//!   предела спула; срез — в следующий раз.
//! - **Счётчики** [`RecordStats`] — в `/_zam/status` объектом `record` (`recording`, `sent`,
//!   `dropped`, `rejected`, `spool_bytes`, `last_error`) **[решение исполнителя M9.1]**: ключ
//!   `rejected` верхнего уровня уже занят отказами 503 приёма. `sent`, `dropped`, `rejected` —
//!   шаги и строки расхода.
//! - В журнал — только формы: тексты шагов не пишутся; в спуле они уже замаскированы
//!   ([`super::step`]).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::ops::Range;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zam_core::proxy::{FEATURE, RequestClass, Step, UsageBatch, UsageRow, limits};

use super::log::log;
use super::paths::{ProxyPaths, hex16};
use super::pipeline::{PipelineOut, step_line};
use super::project::{Projects, Registration, borrowed_parent};
use super::spool::{self, Spool, line_records, trim_eol, unix_now};
use crate::client::{CliError, Client, Retry, read_json};
use crate::cmd::hook::cache::now_rfc3339;
use crate::cmd::hook::encode_segment;
use crate::locate::{Flags, URL_ENV, normalize_url};

/// Предел спула по умолчанию, байт (§8.2).
pub const SPOOL_MAX: u64 = 64 * 1024 * 1024;
/// Пауза записи по умолчанию (§8.2).
pub const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Наибольшая пауза сервера по умолчанию (§8.2).
pub const BACKOFF_MAX: Duration = Duration::from_secs(300);
/// Первая пауза сервера после сбоя; дальше — вдвое (§8.2).
const BACKOFF_START: Duration = Duration::from_secs(2);
/// Предел тела пачки шагов, байт (модуль).
const BATCH_BYTES: usize = 4 * 1024 * 1024;
/// Срок признака сервера `memory_proxy` (§8.2).
pub const FEATURE_TTL: Duration = Duration::from_secs(600);
/// Срок найденных сервера и токена корня **[решение исполнителя M9.1]**.
const TARGET_TTL: Duration = Duration::from_secs(600);
/// Пачка расхода в спуле старше этого срока отбрасывается: сервер помнит ключи пачек 7 дней.
const USAGE_KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// Строк расхода в пачке **[решение исполнителя M9.1]**.
const USAGE_ROWS_MAX: usize = 256;
/// Файл спула расхода (без `.jsonl`).
const USAGE_STEM: &str = "usage";
/// Предел текста сбоя в журнале и `last_error`, символов.
const DETAIL_MAX: usize = 160;
/// Предел имени модели и id сессии на сервере, символов (`zam_store`: `NAME_MAX_CHARS`,
/// `SESSION_ID_MAX_CHARS`).
pub const NAME_MAX: usize = 128;
/// Id сессии, занятые путями REST сервера (`zam_store::RESERVED_SESSION_IDS`).
const RESERVED_SESSION_IDS: [&str; 1] = ["unattributed"];
/// Наименьший промежуток между строками журнала о переполнении спула.
const TRIM_LOG_EVERY: Duration = Duration::from_secs(600);
/// Пересмотр каталога спула по умолчанию (решение контроллера M9.1).
pub const RESCAN_EVERY: Duration = Duration::from_secs(30);
/// Ожидание блокировки спула при закрытии для строк, которые её ждут (решение контроллера M9.1).
pub const PARK_LOCK_WAIT: Duration = Duration::from_secs(5);
/// Пределы шага ожидания очереди.
const TICK_MIN: Duration = Duration::from_millis(10);
const TICK_MAX: Duration = Duration::from_millis(500);

/// Запись для потока записи.
pub enum Record {
    /// Шаг сессии с регистрацией: сессия — своя (у субагента Codex — его id), регистрация —
    /// своя или родителя.
    Step {
        reg: Arc<Registration>,
        session_id: String,
        /// Id родителя, у которого взята регистрация ([`borrowed_parent`]); своя — `None`.
        parent: Option<String>,
        /// Шаг (`Box` — clippy `large_enum_variant`: шаг втрое больше строки расхода).
        step: Box<Step>,
    },
    /// Расход запроса без регистрации или без id сессии.
    Usage { row: UsageRow },
}

/// Параметры потока записи.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecorderOpts {
    /// Предел спула, байт (64 МиБ).
    pub spool_max: u64,
    /// Шагов в пачке (64).
    pub batch_max: usize,
    /// Пачка не ждёт дольше (2 с).
    pub flush_every: Duration,
    /// Наибольшая пауза сервера после сбоев (5 мин).
    pub backoff_max: Duration,
    /// Пересмотр каталога спула (30 с).
    pub rescan_every: Duration,
}

impl Default for RecorderOpts {
    fn default() -> RecorderOpts {
        RecorderOpts {
            spool_max: SPOOL_MAX,
            batch_max: limits::BATCH_MAX,
            flush_every: FLUSH_EVERY,
            backoff_max: BACKOFF_MAX,
            rescan_every: RESCAN_EVERY,
        }
    }
}

impl RecorderOpts {
    /// Умолчания; в отладочной сборке и с фичей `test-hooks` предел спула подменяет
    /// `ZAM_TEST_PROXY_SPOOL_MAX` (байт) — тест предела процессом `serve`.
    pub fn from_env() -> RecorderOpts {
        RecorderOpts {
            spool_max: test_spool_max().unwrap_or(SPOOL_MAX),
            ..RecorderOpts::default()
        }
    }
}

/// Тестовая подмена предела спула ([`RecorderOpts::from_env`]).
fn test_spool_max() -> Option<u64> {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(n) = std::env::var("ZAM_TEST_PROXY_SPOOL_MAX")
        .ok()
        .and_then(|v| v.trim().parse().ok())
    {
        return Some(n);
    }
    None
}

/// Счётчики потока записи для `/_zam/status` (модуль).
#[derive(Debug)]
pub struct RecordStats {
    /// Запись идёт; `false` — выключена сбоем записи спула до перезапуска `serve`.
    pub recording: AtomicBool,
    /// Принято сервером: шагов и строк расхода.
    pub sent: AtomicU64,
    /// Отброшено у себя: переполнение спула, сервер без признака, без настроек или не сервер
    /// сессии, сбой записи.
    pub dropped: AtomicU64,
    /// Окончательный отказ сервера (4xx, сессия другого решения).
    pub rejected: AtomicU64,
    /// Объём спула, байт.
    pub spool_bytes: AtomicU64,
    /// Последний сбой отправки (без текстов шагов).
    pub last_error: Mutex<Option<String>>,
    /// Поток записи вышел (несобранное в спуле).
    pub finished: AtomicBool,
    /// Приём закрыт (ставит [`super::listen`]): прежний `serve` при передаче новому только
    /// дописывает спул (решение контроллера M9.1) — без отправки, досылки, пересмотра каталога и
    /// среза; поток разбора не пишет состояние сессий ([`super::pipeline`]).
    pub closed: Arc<AtomicBool>,
}

impl Default for RecordStats {
    fn default() -> RecordStats {
        RecordStats {
            recording: AtomicBool::new(true),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            spool_bytes: AtomicU64::new(0),
            last_error: Mutex::new(None),
            finished: AtomicBool::new(false),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl RecordStats {
    /// Счётчики JSON-объектом (`record` в `/_zam/status`).
    pub fn json(&self) -> Value {
        json!({
            "recording": self.recording.load(Ordering::SeqCst),
            "sent": self.sent.load(Ordering::Relaxed),
            "dropped": self.dropped.load(Ordering::Relaxed),
            "rejected": self.rejected.load(Ordering::Relaxed),
            "spool_bytes": self.spool_bytes.load(Ordering::Relaxed),
            "last_error": *self.last_error.lock().unwrap_or_else(PoisonError::into_inner),
        })
    }

    fn set_error(&self, e: String) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(e);
    }
}

/// Прибавить `n` к счётчику.
fn add(c: &AtomicU64, n: usize) {
    c.fetch_add(n as u64, Ordering::Relaxed);
}

/// День UTC `yyyy-MM-dd` по началу шага `at` (RFC 3339); не разбирается — сегодня.
fn day_of(at: &str) -> String {
    let d = at.get(..10).unwrap_or("");
    let ok = d.len() == 10
        && d.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if ok {
        d.to_string()
    } else {
        now_rfc3339()[..10].to_string()
    }
}

/// Имя модели или класса запроса для сервера (решение контроллера M9.1): без управляющих
/// символов, первые [`NAME_MAX`] символов — сервер иначе отказывает всей пачке (400).
fn clean_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX)
        .collect()
}

/// Класс запроса для сервера (итоговая рецензия M9.1, M1): незнакомый ([`RequestClass::Other`],
/// до 256 байт из заголовка агента) — через [`clean_name`]; известные короче предела. Пустым он
/// не станет: классификатор пустой класс и управляющие символы не пропускает.
fn clean_class(c: &RequestClass) -> RequestClass {
    match c {
        RequestClass::Other(s) => RequestClass::Other(clean_name(s)),
        known => known.clone(),
    }
}

/// Id сессии, который сервер примет: непустой, до [`NAME_MAX`] символов, без управляющих, не
/// из [`RESERVED_SESSION_IDS`] (как `zam_store::check_session_id`).
fn session_ok(id: &str) -> bool {
    !id.trim().is_empty()
        && id.chars().count() <= NAME_MAX
        && !id.chars().any(char::is_control)
        && !RESERVED_SESSION_IDS.contains(&id.trim())
}

/// Строка расхода шага (§5.3): агент, модель ([`clean_name`]), класс ([`clean_class`]), usage,
/// один запрос, ошибка при статусе от 400; день UTC по началу шага.
pub fn usage_row(step: &Step) -> UsageRow {
    UsageRow {
        day: day_of(&step.started_at),
        agent: step.agent.clone(),
        model: clean_name(step.model.as_deref().unwrap_or("")),
        class: clean_class(&step.class),
        requests: 1,
        errors: u64::from(step.status >= 400),
        usage: step.usage,
    }
}

/// Запись по итогу разбора: шаг сессии с регистрацией и id, который сервер примет
/// ([`session_ok`]), — [`Record::Step`] с моделью [`clean_name`] и классом [`clean_class`]; у
/// регистрации родителя — его id ([`borrowed_parent`], если сервер его примет); иначе —
/// [`Record::Usage`].
pub fn to_record(projects: &Projects, out: PipelineOut) -> Record {
    let id = out
        .info
        .session_id
        .as_deref()
        .filter(|id| !out.session_hex.is_empty() && session_ok(id));
    let reg = id.and_then(|_| projects.lookup_for(&out.info));
    match (reg, id) {
        (Some(reg), Some(id)) => {
            let parent = borrowed_parent(&out.info, &reg)
                .filter(|p| session_ok(p))
                .map(String::from);
            let mut step = out.step;
            step.model = step
                .model
                .as_deref()
                .map(clean_name)
                .filter(|m| !m.is_empty());
            step.class = clean_class(&step.class);
            Record::Step {
                reg,
                session_id: id.to_string(),
                parent,
                step: Box::new(step),
            }
        }
        _ => Record::Usage {
            row: usage_row(&out.step),
        },
    }
}

/// Получатель итогов потока разбора: строка формы шага в журнал (без текстов), уборка
/// регистраций (раз в час), запись — в поток записи `tx`.
pub fn sink(
    paths: ProxyPaths,
    projects: Arc<Projects>,
    tx: Sender<Record>,
) -> Box<dyn FnMut(PipelineOut) + Send> {
    let mut stopped = false;
    Box::new(move |out: PipelineOut| {
        log(&paths, &step_line(&out));
        projects.gc();
        if tx.send(to_record(&projects, out)).is_err() && !stopped {
            stopped = true;
            log(
                &paths,
                "поток записи остановлен: шаги и расход не записываются",
            );
        }
    })
}

/// Сервер и решение корня проекта.
struct Target {
    client: Client,
    solution: Option<String>,
}

/// Поиск сервера и токена по корню проекта и серверу сессии (у расхода вне проектов —
/// `ZAM_URL`).
type Connect = Box<dyn FnMut(&Path, Option<&str>) -> Result<Target, String> + Send>;

/// `ZAM_URL` окружения `env` после нормализации; нет или пусто — `None`.
fn env_url(env: &[(String, String)]) -> Option<String> {
    env.iter()
        .find(|(k, _)| k == URL_ENV)
        .map(|(_, v)| normalize_url(v))
        .filter(|u| !u.is_empty())
}

/// Пара `ZAM_URL` + `ZAM_TOKEN` окружения — для сервера, чей адрес и есть `ZAM_URL` (`env_url`)
/// **[решение контроллера M9.1]**: у корня свой адрес `own` — только если он равен `ZAM_URL`;
/// своего нет — если `ZAM_URL` — сервер сессии `want` (хук, записавший регистрацию, видел тот же
/// сервер; у расхода вне проектов `want` — сам `ZAM_URL`).
fn use_env(own: Option<&str>, env_url: Option<&str>, want: Option<&str>) -> bool {
    match (own, env_url) {
        (Some(own), Some(e)) => own == e,
        (None, Some(e)) => want.is_some_and(|w| normalize_url(w) == e),
        _ => false,
    }
}

/// Сервер и токен корня `root` для сервера сессии `want` (модуль, решение контроллера M9.1):
/// адрес — настройками проекта от `root` и домашнего каталога `home` без окружения; пара
/// `ZAM_URL` + `ZAM_TOKEN` из `env` (окружение `serve`) — по [`use_env`]. Без повторов и без
/// сессии агента. Сбой — текст для журнала.
fn connect_root(
    root: &Path,
    want: Option<&str>,
    env: &[(String, String)],
    home: &Path,
) -> Result<Target, String> {
    let own = crate::locate::resolve(&Flags::default(), &[], root, home)?
        .url
        .map(|u| u.value);
    let pair: &[(String, String)] = if use_env(own.as_deref(), env_url(env).as_deref(), want) {
        env
    } else {
        &[]
    };
    let common = crate::cmd::Common::default();
    let ctx = crate::cmd::connect_env(&common, pair, root, home).map_err(|e| e.msg)?;
    let mut client = ctx.client;
    client.set_retry(Retry::Off);
    client.set_timeouts(crate::client::Timeouts::ProxyRecord);
    client.set_session(None);
    Ok(Target {
        client,
        solution: ctx.solution.map(|s| s.id),
    })
}

/// Адреса `a` и `b` — один сервер: равны после [`normalize_url`] (хвостовой `/`, регистр схемы и
/// хоста).
pub fn same_server(a: &str, b: &str) -> bool {
    normalize_url(a) == normalize_url(b)
}

/// Клиент сервера zam сессии с регистрацией `reg` и GUID её решения — тем же путём, что запись
/// (решение контроллера M9.1; читатель — [`super::settings::ModeSource`]): сервер и токен —
/// настройками корня регистрации ([`connect_root`]: без `ZAM_URL` окружения `env`, пара
/// окружения — только для своего адреса); сервер сессии (`server` регистрации) не равен
/// найденному — отказ, как у записи; к серверу — напрямую, без повторов. Решение — регистрации,
/// нет его там — `solution.toml` корня. Сбой — текст для журнала без значений в кавычках.
pub fn session_client(
    reg: &Registration,
    env: &[(String, String)],
    home: &Path,
) -> Result<(Client, Option<String>), String> {
    let want = reg.server.as_deref();
    let t = connect_root(Path::new(&reg.root), want, env, home).map_err(|e| clean(&e))?;
    if let Some(w) = want
        && !same_server(w, t.client.base())
    {
        return Err(format!(
            "сервер сессии {} — не сервер настроек {}",
            clean(w),
            t.client.base()
        ));
    }
    Ok((t.client, reg.solution.clone().or(t.solution)))
}

/// Признак `memory_proxy` серверов zam по адресу и момент проверки (кэш [`FEATURE_TTL`]) — общий
/// у потока записи и потока обновления режимов проекта ([`super::settings`]) **[решение
/// контроллера M9.1]**: один `GET /health` на сервер в срок. Сеть — без замка.
#[derive(Clone, Default)]
pub struct Features(Arc<Mutex<HashMap<String, (Instant, bool)>>>);

impl Features {
    /// Признак у сервера клиента `client` на момент `now`: из кэша или `GET /health` (ответ без
    /// признака или ответ 4xx — сервер без признака). Сеть, 5xx, 429 — `Err` ([`retryable`]), кэш
    /// не меняется.
    pub fn check(&self, client: &Client, now: Instant) -> Result<bool, CliError> {
        let base = client.base().to_string();
        let known = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&base)
            .copied();
        if let Some((t, f)) = known
            && now.duration_since(t) < FEATURE_TTL
        {
            return Ok(f);
        }
        let f = match client.get("/health", &[]).and_then(read_json) {
            Ok(v) => v["features"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(FEATURE))),
            Err(e) if retryable(&e) => return Err(e),
            // ответ сервера без `/health` — сервер без признака
            Err(_) => false,
        };
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(base, (now, f));
        Ok(f)
    }
}

/// Запустить поток записи (модуль): записи — в возвращённую очередь; поток выходит, когда все её
/// отправители удалены. `home` — домашний каталог: настройки серверов и корень расхода;
/// `features` — кэш признака серверов, общий с режимами проекта.
pub fn spawn_recorder(
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
    features: Features,
) -> Sender<Record> {
    let env = crate::cmd::zam_env();
    let url = env_url(&env);
    let h = home.clone();
    let connect: Connect =
        Box::new(move |root: &Path, want: Option<&str>| connect_root(root, want, &env, &h));
    let servers = Servers {
        connect,
        env_url: url,
        features,
    };
    spawn_with(paths, home, opts, stats, servers).0
}

/// Поиск серверов потока записи.
struct Servers {
    connect: Connect,
    /// `ZAM_URL` окружения `serve` после нормализации ([`env_url`]): сервер расхода вне
    /// проектов и ключ кэша серверов (корень, пара окружения).
    env_url: Option<String>,
    /// Признак серверов ([`Features`]).
    features: Features,
}

/// [`spawn_recorder`] с поиском серверов `servers`; поток — для тестов.
fn spawn_with(
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
    servers: Servers,
) -> (Sender<Record>, Option<JoinHandle<()>>) {
    let (tx, rx) = channel();
    let (p, st) = (paths.clone(), Arc::clone(&stats));
    let spawned = std::thread::Builder::new()
        .name("zam-proxy-record".into())
        .spawn(move || {
            let run = std::panic::catch_unwind(AssertUnwindSafe(|| {
                Recorder::new(p.clone(), home, opts, Arc::clone(&st), servers).run(&rx);
            }));
            if run.is_err() {
                st.recording.store(false, Ordering::SeqCst);
                log(
                    &p,
                    "поток записи упал: шаги и расход не записываются до перезапуска посредника",
                );
            }
            st.finished.store(true, Ordering::SeqCst);
        });
    match spawned {
        Ok(h) => (tx, Some(h)),
        Err(e) => {
            stats.recording.store(false, Ordering::SeqCst);
            stats.finished.store(true, Ordering::SeqCst);
            log(&paths, &format!("поток записи не запущен: {e}"));
            (tx, None)
        }
    }
}

/// Состояние сервера zam (признак — [`Features`]).
#[derive(Default)]
struct Server {
    /// Текущая пауза после сбоев; ноль — сбоев нет.
    pause: Duration,
    /// Отправка не раньше.
    until: Option<Instant>,
    /// Строка «нет признака» уже в журнале.
    warned: bool,
}

/// Исход одной отправки.
enum Sent {
    /// Принято: тело ответа (не разобралось — `Null`).
    Ok(Value),
    /// Повтор позже: сеть, 5xx, 429 или пауза сервера.
    Retry,
    /// Окончательный отказ сервера `base`.
    Final {
        base: String,
        status: u16,
        detail: String,
    },
    /// 409 сервера `base`: сессия другого решения.
    Conflict { base: String },
    /// У сервера нет признака `memory_proxy`.
    NoFeature,
    /// Сервер для корня не найден.
    NoConfig,
    /// Сервер настроек корня — не сервер сессии или строки спула.
    Mismatch,
}

/// Что делать с остатком после пачки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// Пачка учтена, дальше.
    Next,
    /// Остановиться: пачка и остаток — в спуле.
    Stop,
}

/// Несобранная пачка шагов сессии.
struct Pending {
    reg: Arc<Registration>,
    session_id: String,
    /// Id родителя ([`Record::Step`]): у всех шагов пачки один.
    parent: Option<String>,
    agent: String,
    steps: Vec<Step>,
    /// Размер каждого шага в JSON, байт.
    sizes: Vec<usize>,
    bytes: usize,
    since: Instant,
}

/// Куда пачка шагов: сессия, её корень, решение и сервер.
struct Dest<'a> {
    hex: &'a str,
    root: &'a str,
    agent: &'a str,
    session_id: &'a str,
    solution: Option<&'a str>,
    /// Сервер сессии; `None` — без сверки с сервером настроек корня.
    server: Option<&'a str>,
    /// Id родителя сессии (поле `parent` пачки); `None` — поля нет.
    parent: Option<&'a str>,
}

/// Корень, решение и сервер пачки сессии.
struct Route {
    root: String,
    solution: Option<String>,
    server: Option<String>,
}

/// Строка спула шага (запись).
#[derive(Serialize)]
struct SpoolStepOut<'a> {
    t: u64,
    session_id: &'a str,
    agent: &'a str,
    root: &'a str,
    solution: Option<&'a str>,
    server: Option<&'a str>,
    /// Id родителя; нет — поля нет (строка как у прежней версии).
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<&'a str>,
    step: &'a Step,
}

/// Строка спула шага (чтение); строка прежней версии без `parent` — без родителя.
#[derive(Deserialize)]
struct SpoolStepIn {
    session_id: String,
    agent: String,
    root: String,
    #[serde(default)]
    solution: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    parent: Option<String>,
    step: Step,
}

/// Строка спула расхода.
#[derive(Serialize, Deserialize)]
struct SpoolUsage {
    t: u64,
    /// Сервер, на который пачка досылается; `None` — сервер по умолчанию без сверки.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    batch: UsageBatch,
}

/// Ключ кэша серверов: корень и пара окружения (сервер сессии — `ZAM_URL`).
type TargetKey = (PathBuf, bool);

/// Поток записи (модуль).
struct Recorder {
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
    connect: Connect,
    /// `ZAM_URL` окружения `serve` ([`Servers::env_url`]).
    env_url: Option<String>,
    /// Сервер и решение корня с моментом поиска.
    targets: HashMap<TargetKey, (Instant, Result<Arc<Target>, String>)>,
    /// Корни без сервера, о которых уже строка в журнале; снимается, когда сервер нашёлся.
    no_config: HashSet<TargetKey>,
    /// Корни, у которых сервер сессии не совпал с сервером настроек (строка в журнале — одна);
    /// снимается, когда поиск нашёл другой адрес (настройки поправили).
    /// Сервер, о несовпадении с которым уже записана строка, по ключу настроек.
    mismatch: HashMap<TargetKey, String>,
    /// Серверы по адресу.
    servers: HashMap<String, Server>,
    /// Признак серверов ([`Features`]).
    features: Features,
    /// Несобранные пачки шагов по `hex16` сессии.
    pending: BTreeMap<String, Pending>,
    /// Суммы расхода по (день, агент, модель, класс).
    usage: BTreeMap<(String, String, String, String), UsageRow>,
    usage_since: Option<Instant>,
    /// Сессии с отказом 409 (решение контроллера M9.1).
    conflicts: HashSet<String>,
    /// Пары (сессия или сервер расхода, статус) окончательного отказа со строкой в журнале.
    refused: HashSet<(String, u16)>,
    spool: Spool,
    /// Строки, не записанные в спул из-за занятой блокировки (решение контроллера M9.1): по файлу,
    /// в порядке поступления; повторяются на следующем шаге.
    deferred: BTreeMap<String, Vec<String>>,
    /// Объём [`Recorder::deferred`], байт.
    deferred_bytes: u64,
    /// Досылка спула не раньше.
    next_resend: Option<Instant>,
    /// Следующий пересмотр каталога спула.
    next_rescan: Instant,
    /// Последняя строка о переполнении спула и отброшенное с неё.
    trim_logged: Option<Instant>,
    trimmed: u64,
    recording: bool,
}

impl Recorder {
    fn new(
        paths: ProxyPaths,
        home: PathBuf,
        opts: RecorderOpts,
        stats: Arc<RecordStats>,
        servers: Servers,
    ) -> Recorder {
        let spool = Spool::open(paths.spool_dir());
        let now = Instant::now();
        let mut r = Recorder {
            paths,
            home,
            opts,
            stats,
            connect: servers.connect,
            env_url: servers.env_url,
            features: servers.features,
            targets: HashMap::new(),
            no_config: HashSet::new(),
            mismatch: HashMap::new(),
            servers: HashMap::new(),
            pending: BTreeMap::new(),
            usage: BTreeMap::new(),
            usage_since: None,
            conflicts: HashSet::new(),
            refused: HashSet::new(),
            next_resend: None,
            next_rescan: now + opts.rescan_every,
            spool,
            deferred: BTreeMap::new(),
            deferred_bytes: 0,
            trim_logged: None,
            trimmed: 0,
            recording: true,
        };
        let cut = r.spool.trim(r.opts.spool_max);
        r.note_trim(cut, now);
        r.sync_spool();
        if !r.spool.is_empty() {
            r.next_resend = Some(now);
        }
        r
    }

    /// Цикл: записи из очереди, по шагу — отправка созревших пачек и досылка; очередь закрыта —
    /// несобранное в спул без отправки ([`Recorder::park`]).
    fn run(&mut self, rx: &Receiver<Record>) {
        let tick = (self.opts.flush_every / 4).clamp(TICK_MIN, TICK_MAX);
        loop {
            match rx.recv_timeout(tick) {
                Ok(rec) => self.accept(rec, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick(Instant::now());
        }
        if self.recording {
            self.park();
        }
    }

    /// Запись в пачку; полная пачка уходит сразу.
    fn accept(&mut self, rec: Record, now: Instant) {
        if !self.recording {
            add(&self.stats.dropped, 1);
            return;
        }
        match rec {
            Record::Step {
                reg,
                session_id,
                parent,
                step,
            } => {
                let hex = hex16(&step.agent, &session_id);
                if self.conflicts.contains(&hex) {
                    add(&self.stats.rejected, 1);
                    return;
                }
                // итоговая рецензия M9.1, I1: шаги с другим родителем — в другую пачку
                if self.pending.get(&hex).is_some_and(|p| p.parent != parent) {
                    self.flush_session(&hex);
                }
                let size = serde_json::to_vec(&step).map_or(0, |v| v.len());
                let p = self.pending.entry(hex.clone()).or_insert_with(|| Pending {
                    reg: Arc::clone(&reg),
                    session_id,
                    parent,
                    agent: step.agent.clone(),
                    steps: Vec::new(),
                    sizes: Vec::new(),
                    bytes: 0,
                    since: now,
                });
                p.reg = reg;
                p.steps.push(*step);
                p.sizes.push(size);
                p.bytes += size;
                if p.steps.len() >= self.opts.batch_max || p.bytes >= BATCH_BYTES {
                    self.flush_session(&hex);
                }
            }
            Record::Usage { row } => {
                let key = (
                    row.day.clone(),
                    row.agent.clone(),
                    row.model.clone(),
                    row.class.as_str().to_string(),
                );
                match self.usage.get_mut(&key) {
                    Some(r) => {
                        r.requests += row.requests;
                        r.errors += row.errors;
                        r.usage.add(&row.usage);
                    }
                    None => {
                        self.usage.insert(key, row);
                    }
                }
                self.usage_since.get_or_insert(now);
                if self.usage.len() >= USAGE_ROWS_MAX {
                    self.flush_usage();
                }
            }
        }
    }

    /// Пересмотр каталога спула (если пора), созревшие пачки (ждут `flush_every`) и досылка
    /// спула, если пора.
    fn tick(&mut self, now: Instant) {
        if !self.recording {
            return;
        }
        // [решение контроллера M9.1] строки, ждущие блокировки спула, — первыми
        self.retry_deferred(Instant::now() + spool::LOCK_WAIT);
        // [решение контроллера M9.1] приём закрыт: спул — у нового `serve`, здесь только дописать
        let handover = self.handover();
        if !handover && now >= self.next_rescan {
            self.rescan(now);
        }
        if !handover && self.next_resend.is_some_and(|t| now >= t) {
            self.resend(now);
        }
        let every = self.opts.flush_every;
        let due: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| now.duration_since(p.since) >= every)
            .map(|(k, _)| k.clone())
            .collect();
        for hex in due {
            self.flush_session(&hex);
        }
        if self
            .usage_since
            .is_some_and(|t| now.duration_since(t) >= every)
        {
            self.flush_usage();
        }
    }

    /// Приём закрыт ([`RecordStats::closed`]): прежний `serve` при передаче новому только
    /// дописывает спул (решение контроллера M9.1).
    fn handover(&self) -> bool {
        self.stats.closed.load(Ordering::SeqCst)
    }

    /// Закрытие (решение контроллера M9.1): несобранные пачки шагов и расхода — в спул без
    /// отправки; досылка — при следующем запуске. Строки, ждущие блокировки спула, ждут её до
    /// [`PARK_LOCK_WAIT`] от начала закрытия, всё вместе (после первой занятой блокировки пачки
    /// сразу встают в ожидание — [`Recorder::spool_lines`]); не дождались — отброшены
    /// (`dropped`, строка в журнал).
    fn park(&mut self) {
        let until = Instant::now() + PARK_LOCK_WAIT;
        let all: Vec<String> = self.pending.keys().cloned().collect();
        for hex in all {
            if let Some(p) = self.pending.remove(&hex) {
                let r = self.route(&p.reg);
                let d = dest(&hex, &p, &r);
                self.spool_steps(&d, &p.steps);
            }
        }
        if let Some(batch) = self.take_usage() {
            self.spool_usage(batch);
        }
        while self.recording && !self.deferred.is_empty() && Instant::now() < until {
            self.retry_deferred(until);
        }
        if !self.deferred.is_empty() {
            let lost = self.drop_deferred();
            log(
                &self.paths,
                &format!(
                    "спул занят другим посредником дольше {} с: при закрытии отброшено записей — \
                     {lost}",
                    PARK_LOCK_WAIT.as_secs()
                ),
            );
        }
    }

    /// Строки, ждущие блокировки спула, — в спул по файлам (ожидание блокировки — до `until` на
    /// все файлы вместе); блокировка снова не взята — остальные ждут следующего раза.
    fn retry_deferred(&mut self, until: Instant) {
        let stems: Vec<String> = self.deferred.keys().cloned().collect();
        for stem in stems {
            let wait = until.saturating_duration_since(Instant::now());
            let t = self
                .deferred
                .get(&stem)
                .and_then(|lines| lines.first())
                .map_or_else(unix_now, |line| spool::line_t(line.as_bytes()));
            if !self.recording || !self.write_lines(&stem, Vec::new(), t, wait) {
                break;
            }
        }
    }

    /// Отбросить строки, ждущие блокировки спула: число записей в них (в `dropped`).
    fn drop_deferred(&mut self) -> u64 {
        let lost: u64 = self
            .deferred
            .values()
            .flatten()
            .map(|l| line_records(l.as_bytes()))
            .sum();
        self.deferred.clear();
        self.deferred_bytes = 0;
        self.stats.dropped.fetch_add(lost, Ordering::Relaxed);
        lost
    }

    /// Пересмотр каталога спула (решение контроллера M9.1): файлы, которых нет в оглавлении
    /// (их оставил прежний `serve` при закрытии), досылаются сразу; размеры — по диску.
    fn rescan(&mut self, now: Instant) {
        self.next_rescan = now + self.opts.rescan_every;
        let fresh = self.spool.rescan();
        // вместе с чужими файлами спул мог выйти за предел — как при запуске
        let cut = self.spool.trim(self.opts.spool_max);
        self.note_trim(cut, now);
        if fresh && !self.spool.is_empty() {
            self.next_resend = Some(now);
        } else if self.spool.is_empty() {
            self.next_resend = None;
        }
        self.sync_spool();
    }

    fn server(&mut self, base: &str) -> &mut Server {
        self.servers.entry(base.to_string()).or_default()
    }

    /// Ключ кэша серверов корня `root` для сервера сессии `want`: пара окружения — если `want`
    /// и есть `ZAM_URL` (иначе от `want` поиск не зависит, [`use_env`]).
    fn key(&self, root: &Path, want: Option<&str>) -> TargetKey {
        let env = want.is_some_and(|w| self.env_url.as_deref() == Some(normalize_url(w).as_str()));
        (root.to_path_buf(), env)
    }

    /// Сервер и решение корня `root` для сервера сессии `want` (помнятся [`TARGET_TTL`] по
    /// [`Recorder::key`]); поиск — по настройкам, без сети. Сервер нашёлся — снимается строка
    /// «не найден». Повтор строки о несовпадении контролируется по последнему адресу в `post`.
    fn target(
        &mut self,
        root: &Path,
        want: Option<&str>,
        now: Instant,
    ) -> Result<Arc<Target>, String> {
        let key = self.key(root, want);
        if let Some((t, r)) = self.targets.get(&key)
            && now.duration_since(*t) < TARGET_TTL
        {
            return r.clone();
        }
        let r = (self.connect)(root, want).map(Arc::new);
        if r.is_ok() {
            self.no_config.remove(&key);
        }
        self.targets.insert(key, (now, r.clone()));
        r
    }

    /// Адрес сервера корня `root` для сервера сессии `want`; не найден — `None`.
    fn target_base(&mut self, root: &Path, want: Option<&str>) -> Option<String> {
        self.target(root, want, Instant::now())
            .ok()
            .map(|t| t.client.base().to_string())
    }

    /// Корень, решение и сервер пачки сессии с регистрацией `reg`: решение — регистрации, нет
    /// его там — `solution.toml` корня; сервер — регистрации, нет его там — сервер настроек
    /// корня (строка спула досылается только на него).
    fn route(&mut self, reg: &Registration) -> Route {
        let root = PathBuf::from(&reg.root);
        let want = reg.server.as_deref();
        let solution = reg.solution.clone().or_else(|| {
            self.target(&root, want, Instant::now())
                .ok()
                .and_then(|t| t.solution.clone())
        });
        let server = reg.server.clone().or_else(|| self.target_base(&root, None));
        Route {
            root: reg.root.clone(),
            solution,
            server,
        }
    }

    /// Пауза сервера `base` после сбоя `e`: 2 с, дальше вдвое до `backoff_max`.
    fn pause(&mut self, base: &str, e: &CliError, now: Instant) {
        let why = clean(&e.msg);
        let max = self.opts.backoff_max;
        let s = self.server(base);
        let first = s.pause.is_zero();
        s.pause = if first {
            BACKOFF_START.min(max)
        } else {
            (s.pause * 2).min(max)
        };
        s.until = Some(now + s.pause);
        let secs = s.pause.as_secs_f64();
        if first {
            log(
                &self.paths,
                &format!(
                    "запись на сервер {base} не удалась ({why}): записи — в спул, повтор через \
                     {secs:.1} с"
                ),
            );
        }
        self.stats.set_error(why);
    }

    /// Сервер `base` ответил (успех или окончательный отказ): паузы больше нет.
    fn resume(&mut self, base: &str) {
        let s = self.server(base);
        if !s.pause.is_zero() {
            s.pause = Duration::ZERO;
            s.until = None;
            log(
                &self.paths,
                &format!("сервер {base} снова принимает записи"),
            );
        }
    }

    /// Отправка `body` на путь `path` сервера корня `root` для сервера сессии `want`: сверка с
    /// ним (`check`), признак сервера, пауза, исход.
    fn post(
        &mut self,
        root: &Path,
        want: Option<&str>,
        check: bool,
        path: &str,
        body: &Value,
    ) -> Sent {
        let now = Instant::now();
        let key = self.key(root, want);
        let target = match self.target(root, want, now) {
            Ok(t) => t,
            Err(why) => {
                if self.no_config.insert(key) {
                    log(
                        &self.paths,
                        &format!(
                            "сервер памяти для {} не найден ({}): записи этого корня не \
                             отправляются",
                            root.display(),
                            clean(&why)
                        ),
                    );
                }
                return Sent::NoConfig;
            }
        };
        let base = target.client.base().to_string();
        if let Some(want) = want.filter(|_| check)
            && !same_server(want, &base)
        {
            if self.mismatch.get(&key).is_none_or(|old| old != &base) {
                log(
                    &self.paths,
                    &format!(
                        "сервер сессии {} — не сервер настроек {base} для {}: записи сессий \
                         этого корня с другим сервером не отправляются",
                        clean(want),
                        root.display()
                    ),
                );
                self.mismatch.insert(key, base.clone());
            }
            return Sent::Mismatch;
        }
        if self.server(&base).until.is_some_and(|u| now < u) {
            return Sent::Retry;
        }
        let feature = match self.features.check(&target.client, now) {
            Ok(f) => f,
            Err(e) => {
                self.pause(&base, &e, now);
                return Sent::Retry;
            }
        };
        if !feature {
            let s = self.server(&base);
            if !s.warned {
                s.warned = true;
                log(
                    &self.paths,
                    &format!(
                        "сервер {base} без признака {FEATURE} (старая версия): шаги и расход не \
                         записываются"
                    ),
                );
            }
            return Sent::NoFeature;
        }
        match target.client.post_json(path, body) {
            Ok(resp) => {
                self.resume(&base);
                Sent::Ok(read_json(resp).unwrap_or(Value::Null))
            }
            // ответ сервера — не сбой связи: пауза снимается, как после успеха
            Err(e) => match e.http_status() {
                Some(409) => {
                    self.resume(&base);
                    Sent::Conflict { base }
                }
                Some(status) if !retryable(&e) => {
                    self.resume(&base);
                    Sent::Final {
                        base,
                        status,
                        detail: detail_of(&e),
                    }
                }
                _ => {
                    self.pause(&base, &e, now);
                    Sent::Retry
                }
            },
        }
    }

    /// Окончательный отказ `status` для `key` (сессия или сервер расхода): строка `line` в журнал
    /// — только первая на пару (`key`, `status`).
    fn refuse(&mut self, key: &str, status: u16, detail: &str, line: String) {
        if self.refused.insert((key.to_string(), status)) {
            log(&self.paths, &line);
        }
        self.stats.set_error(format!("HTTP {status}: {detail}"));
    }

    /// Пачка шагов `steps` сессии `d` на сервер её корня: исход учтён в счётчиках и журнале.
    /// `from_spool` — пачка из спула: сервер не найден — остаток ждёт в спуле, а не отбрасывается.
    fn deliver_steps<S: Serialize>(&mut self, d: &Dest<'_>, steps: &[S], from_spool: bool) -> Flow {
        let (hex, n) = (d.hex, steps.len());
        if self.conflicts.contains(hex) {
            add(&self.stats.rejected, n);
            return Flow::Next;
        }
        let mut body = json!({"agent": d.agent, "solution": d.solution, "steps": steps});
        if let Some(parent) = d.parent {
            body["parent"] = json!(parent);
        }
        let path = format!("/sessions/{}/steps", encode_segment(d.session_id));
        match self.post(Path::new(d.root), d.server, true, &path, &body) {
            Sent::Ok(v) => {
                add(&self.stats.sent, n);
                self.steps_reply(hex, &v);
                Flow::Next
            }
            Sent::Retry => Flow::Stop,
            Sent::Final { status, detail, .. } => {
                add(&self.stats.rejected, n);
                let line = format!(
                    "шаги сессии {hex}: сервер отказал {status} ({detail}) — пачка из {n} \
                     отброшена; следующие отказы {status} этой сессии — без строки в журнал"
                );
                self.refuse(hex, status, &detail, line);
                Flow::Next
            }
            Sent::Conflict { .. } => {
                add(&self.stats.rejected, n);
                if self.conflicts.insert(hex.to_string()) {
                    log(
                        &self.paths,
                        &format!(
                            "шаги сессии {hex}: сессия уже принадлежит другому решению (409) — \
                             её шаги больше не отправляются"
                        ),
                    );
                }
                Flow::Next
            }
            Sent::NoConfig if from_spool => Flow::Stop,
            Sent::NoFeature | Sent::NoConfig | Sent::Mismatch => {
                add(&self.stats.dropped, n);
                Flow::Next
            }
        }
    }

    /// Ответ сервера на пачку шагов: новые номера — строка в журнал, `secrets_masked` — строка
    /// предупреждения (обе без текстов).
    fn steps_reply(&self, hex: &str, v: &Value) {
        if let Some(n) = v["renumbered"].as_u64().filter(|n| *n > 0) {
            log(
                &self.paths,
                &format!(
                    "шаги сессии {hex}: сервер записал {n} под новыми номерами (номер был занят)"
                ),
            );
        }
        let masked = v["warnings"]
            .as_array()
            .is_some_and(|a| a.iter().any(|w| w.as_str() == Some("secrets_masked")));
        if masked {
            log(
                &self.paths,
                &format!("предупреждение: сервер замаскировал секреты в шагах сессии {hex}"),
            );
        }
    }

    /// Пачка расхода на сервер по умолчанию (домашний каталог; своего адреса нет — `ZAM_URL` с
    /// парой окружения, [`use_env`]); `server` — сервер строки спула (сверка), `from_spool` —
    /// как у [`Recorder::deliver_steps`].
    fn deliver_usage(
        &mut self,
        batch: &UsageBatch,
        server: Option<&str>,
        from_spool: bool,
    ) -> Flow {
        let n = batch.rows.len();
        let body = serde_json::to_value(batch).unwrap_or(Value::Null);
        let home = self.home.clone();
        let want = server.map(String::from).or_else(|| self.env_url.clone());
        let sent = self.post(
            &home,
            want.as_deref(),
            server.is_some(),
            "/usage/models",
            &body,
        );
        let (base, status, detail) = match sent {
            Sent::Ok(_) => {
                add(&self.stats.sent, n);
                return Flow::Next;
            }
            Sent::Retry => return Flow::Stop,
            Sent::NoConfig if from_spool => return Flow::Stop,
            Sent::NoFeature | Sent::NoConfig | Sent::Mismatch => {
                add(&self.stats.dropped, n);
                return Flow::Next;
            }
            Sent::Final {
                base,
                status,
                detail,
            } => (base, status, detail),
            Sent::Conflict { base } => (base, 409, String::new()),
        };
        add(&self.stats.rejected, n);
        let line = format!(
            "расход: сервер {base} отказал {status} ({detail}) — пачка из {n} строк отброшена; \
             следующие отказы {status} этого сервера — без строки в журнал"
        );
        self.refuse(&base, status, &detail, line);
        Flow::Next
    }

    /// Пачка шагов сессии `hex`: есть файл спула — дописывается туда (порядок); иначе отправка
    /// частями, повтор — остаток в спул. Файла нет в оглавлении, а на диске он есть (его оставил
    /// прежний `serve`, решение контроллера M9.1) — входит в оглавление и досылается сразу.
    fn flush_session(&mut self, hex: &str) {
        let Some(p) = self.pending.remove(hex) else {
            return;
        };
        if !self.spool.has(hex) && self.spool.adopt(hex) {
            self.next_resend = Some(Instant::now());
        }
        let r = self.route(&p.reg);
        let d = dest(hex, &p, &r);
        // [решение контроллера M9.1] приём закрыт — готовая пачка в спул без отправки; строки
        // сессии ждут блокировки спула — новая пачка за ними (порядок номеров)
        if self.spool.has(hex) || self.deferred.contains_key(hex) || self.handover() {
            self.spool_steps(&d, &p.steps);
            return;
        }
        for range in chunks(&p.sizes, self.opts.batch_max) {
            if self.deliver_steps(&d, &p.steps[range.clone()], false) == Flow::Stop {
                self.spool_steps(&d, &p.steps[range.start..]);
                return;
            }
        }
    }

    /// Суммы расхода пачкой с новым `batch_id`; нет — `None`.
    fn take_usage(&mut self) -> Option<UsageBatch> {
        self.usage_since = None;
        if self.usage.is_empty() {
            return None;
        }
        Some(UsageBatch {
            rows: std::mem::take(&mut self.usage).into_values().collect(),
            batch_id: Some(zam_core::Id::new().as_uuid().to_string()),
        })
    }

    /// Суммы расхода — пачкой с новым `batch_id`; повтор — пачка в спул.
    fn flush_usage(&mut self) {
        let Some(batch) = self.take_usage() else {
            return;
        };
        // [решение контроллера M9.1] приём закрыт — пачка в спул без отправки
        if self.handover() || self.deliver_usage(&batch, None, false) == Flow::Stop {
            self.spool_usage(batch);
        }
    }

    /// Пачка расхода в спул с сервером по умолчанию.
    fn spool_usage(&mut self, batch: UsageBatch) {
        let (home, want) = (self.home.clone(), self.env_url.clone());
        let server = self.target_base(&home, want.as_deref());
        let t = unix_now();
        let line = serde_json::to_string(&SpoolUsage { t, server, batch }).unwrap_or_default();
        self.spool_lines(USAGE_STEM, &[line], t);
    }

    /// Шаги `steps` сессии `d` в её файл спула.
    fn spool_steps(&mut self, d: &Dest<'_>, steps: &[Step]) {
        let t = unix_now();
        let lines: Vec<String> = steps
            .iter()
            .filter_map(|step| {
                serde_json::to_string(&SpoolStepOut {
                    t,
                    session_id: d.session_id,
                    agent: d.agent,
                    root: d.root,
                    solution: d.solution,
                    server: d.server,
                    parent: d.parent,
                    step,
                })
                .ok()
            })
            .collect();
        self.spool_lines(d.hex, &lines, t);
    }

    /// Строки в файл спула `stem` ([`Recorder::write_lines`]): ожидание блокировки — до
    /// `spool::LOCK_WAIT`; блокировку уже ждут другие строки — без ожидания, одна попытка
    /// (решение контроллера M9.1: занятая блокировка не копит задержку на каждой пачке — строки
    /// сразу встают в ожидание и повторяются вместе).
    fn spool_lines(&mut self, stem: &str, lines: &[String], t: u64) {
        let wait = if self.deferred.is_empty() {
            spool::LOCK_WAIT
        } else {
            Duration::ZERO
        };
        self.write_lines(stem, lines.to_vec(), t, wait);
    }

    /// Строки `lines` в файл спула `stem` в пределе `spool_max` — после строк этого файла, ждущих
    /// блокировки: место освобождается до записи (отброшенное — в `dropped`, и когда запись затем
    /// не удалась); сбой записи — запись выключается. Приём закрыт — без предела (решение
    /// контроллера M9.1: срез — у нового `serve`, его пересмотр каталога и соблюдёт предел).
    /// Блокировка не взята за `wait` — строки ждут в памяти (решение контроллера M9.1, модуль),
    /// итог `false`; иначе `true`.
    fn write_lines(&mut self, stem: &str, lines: Vec<String>, t: u64, wait: Duration) -> bool {
        let now = Instant::now();
        let mut all = self.deferred.remove(stem).unwrap_or_default();
        self.deferred_bytes = self.deferred_bytes.saturating_sub(bytes_of(&all));
        all.extend(lines);
        if all.is_empty() {
            return true;
        }
        let max = if self.handover() {
            u64::MAX
        } else {
            self.opts.spool_max
        };
        let done = self.spool.append_within(stem, &all, t, max, wait);
        self.note_trim(done.dropped, now);
        if let Some(from) = done.busy {
            self.defer(stem, all.split_off(from));
            return false;
        }
        if let Some((e, lost)) = done.failed {
            self.disable(&e, lost);
            return true;
        }
        self.sync_spool();
        self.reschedule(now);
        true
    }

    /// Строки `lines` файла `stem` ждут блокировки спула (решение контроллера M9.1). Сверх предела
    /// отбрасываются старейшие строки по времени записи, а не всё содержимое очереди.
    fn defer(&mut self, stem: &str, lines: Vec<String>) {
        self.deferred_bytes += bytes_of(&lines);
        self.deferred.insert(stem.to_string(), lines);
        if self.deferred_bytes > self.opts.spool_max {
            let lost = self.trim_deferred();
            log(
                &self.paths,
                &format!(
                    "спул занят другим посредником, а ждущих строк больше {} байт: отброшено \
                     старейших записей — {lost}",
                    self.opts.spool_max
                ),
            );
        }
    }

    fn trim_deferred(&mut self) -> u64 {
        let mut lost = 0;
        while self.deferred_bytes > self.opts.spool_max {
            let oldest = self
                .deferred
                .iter()
                .filter_map(|(stem, lines)| {
                    lines
                        .first()
                        .map(|line| (spool::line_t(line.as_bytes()), stem.clone()))
                })
                .min_by_key(|(t, _)| *t)
                .map(|(_, stem)| stem);
            let Some(stem) = oldest else { break };
            let (line, empty) = {
                let lines = self.deferred.get_mut(&stem).expect("строка найдена");
                let line = lines.remove(0);
                (line, lines.is_empty())
            };
            self.deferred_bytes = self.deferred_bytes.saturating_sub(line.len() as u64 + 1);
            lost += line_records(line.as_bytes());
            if empty {
                self.deferred.remove(&stem);
            }
        }
        self.stats.dropped.fetch_add(lost, Ordering::Relaxed);
        lost
    }

    /// Отброшенные переполнением спула: счётчик и строка в журнал (не чаще [`TRIM_LOG_EVERY`]).
    fn note_trim(&mut self, cut: u64, now: Instant) {
        if cut == 0 {
            return;
        }
        self.stats.dropped.fetch_add(cut, Ordering::Relaxed);
        self.trimmed += cut;
        if self
            .trim_logged
            .is_none_or(|t| now.duration_since(t) >= TRIM_LOG_EVERY)
        {
            log(
                &self.paths,
                &format!(
                    "спул больше {} байт: отброшено старейших записей — {}",
                    self.opts.spool_max, self.trimmed
                ),
            );
            self.trim_logged = Some(now);
            self.trimmed = 0;
        }
    }

    /// Сбой записи спула: запись выключается до перезапуска, несобранное отброшено.
    fn disable(&mut self, e: &std::io::Error, records: u64) {
        let pending: usize = self.pending.values().map(|p| p.steps.len()).sum();
        let rows = self.usage.len();
        self.drop_deferred();
        self.pending.clear();
        self.usage.clear();
        self.usage_since = None;
        self.recording = false;
        self.stats.recording.store(false, Ordering::SeqCst);
        self.stats
            .dropped
            .fetch_add(records + (pending + rows) as u64, Ordering::Relaxed);
        let why = format!("спул не записан ({:?})", e.kind());
        log(
            &self.paths,
            &format!(
                "{why}: запись шагов и расхода выключена до перезапуска посредника, передача \
                 агентам продолжается"
            ),
        );
        self.stats.set_error(why);
        self.sync_spool();
    }

    fn sync_spool(&self) {
        self.stats
            .spool_bytes
            .store(self.spool.total(), Ordering::Relaxed);
    }

    /// Следующая досылка: спул пуст — нет; иначе — конец ближайшей паузы сервера, а без пауз
    /// (остаток ждёт настроек сервера) — через [`TARGET_TTL`]; назначенная раньше не отодвигается.
    fn reschedule(&mut self, now: Instant) {
        if self.spool.is_empty() {
            self.next_resend = None;
            return;
        }
        let soonest = self
            .servers
            .values()
            .filter_map(|s| s.until)
            .filter(|u| *u > now)
            .min();
        let at = soonest.unwrap_or(now + TARGET_TTL);
        self.next_resend = Some(self.next_resend.map_or(at, |t| t.min(at)));
    }

    /// Досылка спула: файлы по времени первой строки.
    fn resend(&mut self, now: Instant) {
        self.next_resend = None;
        for stem in self.spool.by_age() {
            if !self.recording {
                return;
            }
            if stem == USAGE_STEM {
                self.resend_usage();
            } else {
                self.resend_steps(&stem);
            }
        }
        self.sync_spool();
        self.reschedule(now);
    }

    /// Досылка файла спула шагов `stem` пачками (подряд идущие строки одной сессии, корня,
    /// решения, сервера и родителя); повтор — остаток остаётся.
    fn resend_steps(&mut self, stem: &str) {
        let path = self.spool.path(stem);
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.spool.forget(stem);
                }
                return;
            }
        };
        let mut r = BufReader::new(file);
        let (mut pos, mut done) = (0u64, 0u64);
        let mut batch: Vec<SpoolStepIn> = Vec::new();
        let mut sizes: Vec<usize> = Vec::new();
        let mut bad: Vec<u64> = Vec::new();
        let mut stopped = false;
        let (mut line, mut first) = (Vec::new(), None);
        loop {
            line.clear();
            let n = match r.read_until(b'\n', &mut line) {
                // строка без `\n` в конце — её ещё дописывают: досылка — до неё
                Ok(0) => break,
                Ok(_) if !line.ends_with(b"\n") => break,
                Ok(n) => n,
                Err(_) => {
                    stopped = true;
                    break;
                }
            };
            first.get_or_insert_with(|| line.clone());
            pos += n as u64;
            let Ok(s) = serde_json::from_slice::<SpoolStepIn>(trim_eol(&line)) else {
                bad.push(pos);
                if batch.is_empty() {
                    done = pos;
                }
                continue;
            };
            let same = batch.first().is_none_or(|b| {
                b.session_id == s.session_id
                    && b.agent == s.agent
                    && b.root == s.root
                    && b.solution == s.solution
                    && b.server == s.server
                    && b.parent == s.parent
            });
            let fits = same
                && batch.len() < self.opts.batch_max
                && sizes.iter().sum::<usize>() + n <= BATCH_BYTES;
            if !fits && !batch.is_empty() {
                if self.resend_batch(&batch) == Flow::Stop {
                    stopped = true;
                    break;
                }
                done = pos - n as u64;
                batch.clear();
                sizes.clear();
            }
            batch.push(s);
            sizes.push(n);
        }
        if !stopped && (batch.is_empty() || self.resend_batch(&batch) == Flow::Next) {
            done = pos;
        }
        drop(r);
        let lost = bad.iter().filter(|end| **end <= done).count();
        if lost > 0 {
            add(&self.stats.dropped, lost);
            log(
                &self.paths,
                &format!("спул {stem}: строк не разобрано — {lost}, отброшены"),
            );
        }
        self.finish_file(stem, done, &first.unwrap_or_default());
    }

    /// Пачка строк спула одной сессии — на сервер строки.
    fn resend_batch(&mut self, batch: &[SpoolStepIn]) -> Flow {
        let first = &batch[0];
        let hex = hex16(&first.agent, &first.session_id);
        let steps: Vec<&Step> = batch.iter().map(|s| &s.step).collect();
        let d = Dest {
            hex: &hex,
            root: &first.root,
            agent: &first.agent,
            session_id: &first.session_id,
            solution: first.solution.as_deref(),
            server: first.server.as_deref(),
            parent: first.parent.as_deref(),
        };
        self.deliver_steps(&d, &steps, true)
    }

    /// Досылка спула расхода: пачка на строку с её `batch_id` — на сервер строки; старше
    /// [`USAGE_KEEP`] — отбрасывается.
    fn resend_usage(&mut self) {
        let path = self.spool.path(USAGE_STEM);
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.spool.forget(USAGE_STEM);
                }
                return;
            }
        };
        let mut r = BufReader::new(file);
        let now = unix_now();
        let (mut done, mut old, mut bad) = (0u64, 0usize, 0usize);
        let (mut line, mut first) = (Vec::new(), None);
        loop {
            line.clear();
            let n = match r.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                // строка без `\n` в конце — её ещё дописывают
                Ok(_) if !line.ends_with(b"\n") => break,
                Ok(n) => n as u64,
            };
            first.get_or_insert_with(|| line.clone());
            match serde_json::from_slice::<SpoolUsage>(trim_eol(&line)) {
                Err(_) => bad += 1,
                Ok(u) if now.saturating_sub(u.t) > USAGE_KEEP.as_secs() => {
                    old += 1;
                    add(&self.stats.dropped, u.batch.rows.len());
                }
                Ok(u) => {
                    if self.deliver_usage(&u.batch, u.server.as_deref(), true) == Flow::Stop {
                        break;
                    }
                }
            }
            done += n;
        }
        drop(r);
        if bad > 0 {
            add(&self.stats.dropped, bad);
            log(
                &self.paths,
                &format!("спул расхода: строк не разобрано — {bad}, отброшены"),
            );
        }
        if old > 0 {
            log(
                &self.paths,
                &format!(
                    "спул расхода: отброшено пачек старше 7 дней — {old} (сервер помнит ключи \
                     пачек 7 дней)"
                ),
            );
        }
        self.finish_file(USAGE_STEM, done, &first.unwrap_or_default());
    }

    /// Убрать досланное начало файла спула `stem` (`done` байт, первая строка — `first`); сбой —
    /// строка в журнал, файл прежний (повтор досланного сервер узнаёт: шаги — повторы, расход —
    /// по `batch_id`). Первая строка файла уже другая (начало убрал другой `serve`) — файл не
    /// режется, размер — с диска (решение контроллера M9.1).
    fn finish_file(&mut self, stem: &str, done: u64, first: &[u8]) {
        if done == 0 {
            return;
        }
        match self.spool.cut_head(stem, done, first) {
            Ok(true) => {}
            Ok(false) => {
                log(
                    &self.paths,
                    &format!("спул {stem}: начало файла уже убрано другим посредником — не режем"),
                );
                if !self.spool.adopt(stem) {
                    self.spool.forget(stem);
                }
            }
            Err(e) => log(
                &self.paths,
                &format!("спул {stem}: досланное не убрано ({:?})", e.kind()),
            ),
        }
        self.sync_spool();
    }
}

/// Объём строк спула `lines` на диске (с `\n`), байт.
fn bytes_of(lines: &[String]) -> u64 {
    lines.iter().map(|l| l.len() as u64 + 1).sum()
}

/// Пачка сессии `hex` (`p`) по пути `r`.
fn dest<'a>(hex: &'a str, p: &'a Pending, r: &'a Route) -> Dest<'a> {
    Dest {
        hex,
        root: &r.root,
        agent: &p.agent,
        session_id: &p.session_id,
        solution: r.solution.as_deref(),
        server: r.server.as_deref(),
        parent: p.parent.as_deref(),
    }
}

/// Части пачки шагов по размерам `sizes`: до `max_n` шагов и [`BATCH_BYTES`] байт (шаг больше
/// предела — один в части).
fn chunks(sizes: &[usize], max_n: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, s) in sizes.iter().enumerate() {
        if i > start && (i - start >= max_n.max(1) || bytes + s > BATCH_BYTES) {
            out.push(start..i);
            start = i;
            bytes = 0;
        }
        bytes += s;
    }
    if start < sizes.len() {
        out.push(start..sizes.len());
    }
    out
}

/// Сбой отправки повторяется: сеть (ответа нет), 5xx, 429.
fn retryable(e: &CliError) -> bool {
    e.http_status().is_none_or(|s| s == 429 || s >= 500)
}

/// `detail` отказа сервера ([`clean`]); нет — текст ошибки.
fn detail_of(e: &CliError) -> String {
    let detail = e
        .problem
        .as_ref()
        .and_then(|p| p.get("detail"))
        .and_then(Value::as_str)
        .unwrap_or(&e.msg);
    clean(detail)
}

/// Текст сбоя для журнала и `last_error`: значения в кавычках («…», "…", `…`) скрыты, секреты
/// замаскированы, переводы строк — пробелы, не длиннее [`DETAIL_MAX`] символов.
pub(super) fn clean(s: &str) -> String {
    let mut hidden = String::with_capacity(s.len());
    let mut close: Option<char> = None;
    for c in s.chars() {
        match close {
            Some(q) if c == q => {
                hidden.push('…');
                hidden.push(c);
                close = None;
            }
            Some(_) => {}
            None => {
                hidden.push(c);
                close = match c {
                    '"' => Some('"'),
                    '«' => Some('»'),
                    '`' => Some('`'),
                    _ => None,
                };
            }
        }
    }
    if close.is_some() {
        hidden.push('…');
    }
    let masked = zam_secrets::mask_text(&hidden).replace(['\r', '\n'], " ");
    let mut out: String = masked.chars().take(DETAIL_MAX).collect();
    if masked.chars().count() > DETAIL_MAX {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hook::Agent;
    use crate::cmd::proxy::classify::{ReqInfo, classify_headers};
    use std::io::{Read, Write};
    use zam_core::proxy::{ProxyMode, Quota, Usage};

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Запрос, принятый заглушкой: метод, путь, тело, заголовок `Authorization`.
    #[derive(Clone)]
    struct Req {
        m: String,
        p: String,
        v: Value,
        auth: String,
    }

    /// Принятые заглушкой запросы.
    type Seen = Arc<Mutex<Vec<Req>>>;
    /// Ответ заглушки на (метод, путь, номер запроса с этим путём с 0): статус и тело; `None` —
    /// ответ «потерян» (запрос прочитан, соединение закрыто без ответа).
    type Script = dyn Fn(&str, &str, usize) -> Option<(u16, String)> + Send + Sync;

    /// Заглушка сервера zam в потоке теста: адрес и принятые запросы.
    fn stub(script: Arc<Script>) -> (String, Seen) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = Seen::default();
        let s2 = Arc::clone(&seen);
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let (seen, script) = (Arc::clone(&s2), Arc::clone(&script));
                std::thread::spawn(move || {
                    let mut r = BufReader::new(conn.try_clone().unwrap());
                    let mut line = String::new();
                    if r.read_line(&mut line).is_err() {
                        return;
                    }
                    let mut parts = line.split_whitespace();
                    let m = parts.next().unwrap_or("").to_string();
                    let p = parts.next().unwrap_or("").to_string();
                    let (mut len, mut auth) = (0usize, String::new());
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = h.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                len = v.trim().parse().unwrap_or(0);
                            }
                            if k.eq_ignore_ascii_case("authorization") {
                                auth = v.trim().to_string();
                            }
                        }
                    }
                    let mut b = vec![0u8; len];
                    let _ = r.read_exact(&mut b);
                    let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    let reply = {
                        let mut s = seen.lock().unwrap();
                        let n = s.iter().filter(|q| q.p == p).count();
                        let out = script(&m, &p, n);
                        s.push(Req { m, p, v, auth });
                        out
                    };
                    let mut c = conn;
                    match reply {
                        Some((status, body)) => {
                            let _ = write!(
                                c,
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                        }
                        None => {
                            let _ = c.shutdown(std::net::Shutdown::Both);
                        }
                    }
                });
            }
        });
        (url, seen)
    }

    /// Ответ `/health` сервера с признаком.
    fn health() -> Option<(u16, String)> {
        Some((
            200,
            json!({"status": "ok", "features": [FEATURE]}).to_string(),
        ))
    }

    /// Сервер с признаком, принимающий всё.
    fn accept_all(_: &str, p: &str, _: usize) -> Option<(u16, String)> {
        if p.starts_with("/api/v1/health") {
            return health();
        }
        Some((
            200,
            r#"{"accepted":1,"duplicates":0,"renumbered":0}"#.to_string(),
        ))
    }

    /// Параметры тестов: пауза сервера — до 100 мс, пачка — раз в 50 мс.
    fn fast() -> RecorderOpts {
        RecorderOpts {
            flush_every: Duration::from_millis(50),
            backoff_max: Duration::from_millis(100),
            ..RecorderOpts::default()
        }
    }

    /// Поток записи с заглушкой `url` и параметрами [`fast`].
    fn recorder(
        home: &Path,
        url: &str,
    ) -> (Sender<Record>, JoinHandle<()>, Arc<RecordStats>, ProxyPaths) {
        recorder_with(home, url, fast())
    }

    /// Поток записи с заглушкой `url` (токен `zam_test_token`) и параметрами `opts`.
    fn recorder_with(
        home: &Path,
        url: &str,
        opts: RecorderOpts,
    ) -> (Sender<Record>, JoinHandle<()>, Arc<RecordStats>, ProxyPaths) {
        let paths = ProxyPaths::new(home);
        let stats = Arc::new(RecordStats::default());
        let url = url.to_string();
        let connect: Connect = Box::new(move |_: &Path, _: Option<&str>| {
            let mut client = Client::new(&url, "zam_test_token", None);
            client.set_retry(Retry::Off);
            Ok(Target {
                client,
                solution: None,
            })
        });
        let servers = Servers {
            connect,
            env_url: None,
            features: Features::default(),
        };
        let (tx, h) = spawn_with(
            paths.clone(),
            home.to_path_buf(),
            opts,
            Arc::clone(&stats),
            servers,
        );
        (tx, h.unwrap(), stats, paths)
    }

    fn step(seq: u64, prompt: &str) -> Step {
        Step {
            seq,
            step_id: None,
            agent: "codex".to_string(),
            class: RequestClass::Main,
            sub_id: None,
            turn_key: Some("t1".to_string()),
            mode: ProxyMode::Normal,
            model: Some("gpt-x".to_string()),
            started_at: "2026-12-07T10:00:00Z".to_string(),
            ms: 5,
            status: 200,
            partial: false,
            prompt: Some(prompt.to_string()),
            calls: Vec::new(),
            answer: None,
            history_reset: false,
            usage: Usage {
                output: 3,
                ..Usage::default()
            },
            quota: Quota::new(),
        }
    }

    /// Регистрация сессии `session` Codex с корнем `root` и сервером `server`.
    fn reg_at(session: &str, root: &str, server: Option<&str>) -> Arc<Registration> {
        Arc::new(Registration {
            agent: "codex".to_string(),
            session_id: session.to_string(),
            cwd: root.to_string(),
            root: root.to_string(),
            solution: Some("0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162".to_string()),
            server: server.map(String::from),
            modes: None,
            holdout: false,
            at: String::new(),
        })
    }

    fn reg(session: &str) -> Arc<Registration> {
        reg_at(session, "/srv/app", None)
    }

    fn rec(session: &str, seq: u64, prompt: &str) -> Record {
        Record::Step {
            reg: reg(session),
            session_id: session.to_string(),
            parent: None,
            step: Box::new(step(seq, prompt)),
        }
    }

    /// Шаг `seq` сессии регистрации `reg`.
    fn rec_at(reg: Arc<Registration>, seq: u64) -> Record {
        Record::Step {
            session_id: reg.session_id.clone(),
            reg,
            parent: None,
            step: Box::new(step(seq, "a")),
        }
    }

    /// Шаг `seq` сессии субагента `session` с регистрацией родителя `parent` (итоговая рецензия
    /// M9.1, I1); `with_parent` — `None`: шаг без родителя.
    fn rec_child(session: &str, parent: &str, with_parent: Option<&str>, seq: u64) -> Record {
        Record::Step {
            reg: reg(parent),
            session_id: session.to_string(),
            parent: with_parent.map(String::from),
            step: Box::new(step(seq, "a")),
        }
    }

    /// Ждать `cond` не дольше 10 с.
    fn wait(what: &str, cond: impl Fn() -> bool) {
        let t0 = Instant::now();
        while !cond() {
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "не дождались: {what}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn count(c: &AtomicU64) -> u64 {
        c.load(Ordering::Relaxed)
    }

    /// Запросы `POST` на путь `path`.
    fn posts_of(seen: &Seen, path: &str) -> Vec<Req> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|r| r.m == "POST" && r.p == path)
            .cloned()
            .collect()
    }

    /// Тела запросов `POST` на путь `path`.
    fn posts(seen: &Seen, path: &str) -> Vec<Value> {
        posts_of(seen, path).into_iter().map(|r| r.v).collect()
    }

    /// Номера шагов в телах пачек по порядку.
    fn seqs(bodies: &[Value]) -> Vec<u64> {
        bodies
            .iter()
            .flat_map(|v| {
                v["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s["seq"].as_u64().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn spool_files(paths: &ProxyPaths) -> Vec<String> {
        std::fs::read_dir(paths.spool_dir())
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Строк журнала посредника с `needle`.
    fn log_lines(paths: &ProxyPaths, needle: &str) -> usize {
        let log = std::fs::read_to_string(paths.log()).unwrap_or_default();
        log.lines().filter(|l| l.contains(needle)).count()
    }

    /// §5.3, решение контроллера M9.1: шаг без id сессии и шаг без регистрации — строка расхода
    /// (день UTC по началу, `errors` при статусе от 400, модель или пусто); шаг сессии с
    /// регистрацией — шаг.
    #[test]
    fn records_by_registration() {
        let home = tmp("proxy-record-to-record");
        let paths = ProxyPaths::new(&home);
        let projects = Projects::new(paths.clone());
        let mut info = classify_headers(Agent::Codex, &[]);
        let mut s = step(1, "вопрос");
        s.status = 500;
        s.model = None;
        s.started_at = "2026-12-06T23:59:59Z".to_string();
        let out = PipelineOut {
            session_hex: String::new(),
            info: info.clone(),
            step: s.clone(),
        };
        let Record::Usage { row } = to_record(&projects, out) else {
            panic!("ожидалась строка расхода");
        };
        assert_eq!(row.day, "2026-12-06");
        assert_eq!((row.requests, row.errors), (1, 1));
        assert_eq!(row.model, "");
        assert_eq!(row.agent, "codex");
        assert_eq!(row.usage.output, 3);
        info.session_id = Some("sess-rec-fx".to_string());
        let hex = hex16("codex", "sess-rec-fx");
        let out = || PipelineOut {
            session_hex: hex.clone(),
            info: info.clone(),
            step: s.clone(),
        };
        assert!(matches!(to_record(&projects, out()), Record::Usage { .. }));
        crate::cmd::proxy::project::write_registration(&paths, &reg("sess-rec-fx")).unwrap();
        let projects = Projects::new(paths);
        match to_record(&projects, out()) {
            Record::Step {
                reg,
                session_id,
                parent,
                ..
            } => {
                assert_eq!(session_id, "sess-rec-fx");
                assert_eq!(reg.root, "/srv/app");
                assert_eq!(parent, None, "своя регистрация — без родителя");
            }
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
        assert_eq!(day_of("вчера"), &now_rfc3339()[..10]);
    }

    /// Итоговая рецензия M9.1, I1: субагент Codex со своим id и регистрацией родителя
    /// (`parent_thread_id`) — шаг под своим id с id родителя; обычная сессия и Claude Code с тем
    /// же родителем в сведениях — без родителя.
    #[test]
    fn codex_subagent_record_has_parent() {
        let home = tmp("proxy-record-parent");
        let paths = ProxyPaths::new(&home);
        crate::cmd::proxy::project::write_registration(&paths, &reg("par-fx")).unwrap();
        let projects = Projects::new(paths);
        let meta = json!({"session_id": "child-fx", "turn_id": "t1",
                          "parent_thread_id": "par-fx"});
        let h = vec![(
            "x-codex-turn-metadata".to_string(),
            meta.to_string().into_bytes(),
        )];
        let out = |info: ReqInfo| PipelineOut {
            session_hex: hex16(info.agent.name(), info.session_id.as_deref().unwrap()),
            info,
            step: step(1, "a"),
        };
        let child = classify_headers(Agent::Codex, &h);
        match to_record(&projects, out(child.clone())) {
            Record::Step {
                reg,
                session_id,
                parent,
                ..
            } => {
                assert_eq!(session_id, "child-fx");
                assert_eq!(reg.session_id, "par-fx");
                assert_eq!(parent.as_deref(), Some("par-fx"));
            }
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
        // сама сессия родителя — без родителя
        let mut own = child.clone();
        own.session_id = Some("par-fx".to_string());
        own.parent_session = None;
        match to_record(&projects, out(own)) {
            Record::Step { parent, .. } => assert_eq!(parent, None),
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
        // у Claude Code регистрация родителя не берётся: без регистрации — строка расхода
        let mut claude = classify_headers(Agent::Claude, &[]);
        claude.session_id = Some("child-fx".to_string());
        claude.parent_session = Some("par-fx".to_string());
        assert!(matches!(
            to_record(&projects, out(claude)),
            Record::Usage { .. }
        ));
    }

    /// Итоговая рецензия M9.1, I1: пачка шагов субагента несёт `parent`, пачка обычной сессии —
    /// без поля; шаги одной сессии с разными родителями уходят разными пачками.
    #[test]
    fn steps_batch_carries_parent() {
        let home = tmp("proxy-record-batch-parent");
        let (url, seen) = stub(Arc::new(accept_all));
        let (tx, h, stats, _paths) = recorder(&home, &url);
        tx.send(rec_child("child-b-fx", "par-b-fx", Some("par-b-fx"), 1))
            .unwrap();
        tx.send(rec_child("child-b-fx", "par-b-fx", None, 2))
            .unwrap();
        tx.send(rec("plain-b-fx", 1, "a")).unwrap();
        wait("три шага приняты", || count(&stats.sent) == 3);
        drop(tx);
        h.join().unwrap();
        let child = posts(&seen, "/api/v1/sessions/child-b-fx/steps");
        assert_eq!(child.len(), 2, "{child:?}");
        assert_eq!(seqs(&child[..1]), vec![1]);
        assert_eq!(child[0]["parent"], "par-b-fx");
        assert_eq!(seqs(&child[1..]), vec![2]);
        assert!(child[1].get("parent").is_none(), "{}", child[1]);
        let plain = posts(&seen, "/api/v1/sessions/plain-b-fx/steps");
        assert_eq!(plain.len(), 1, "{plain:?}");
        assert!(plain[0].get("parent").is_none(), "{}", plain[0]);
    }

    /// Итоговая рецензия M9.1, I1: родитель переживает спул. Пачка субагента после 503 — в спул
    /// и при досылке снова с `parent`; спул, оставленный до запуска, — строка с родителем и строка
    /// прежней версии без него (одна сессия) — разными пачками: с `parent` и без.
    #[test]
    fn spool_keeps_parent() {
        let home = tmp("proxy-record-spool-parent");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, n: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            if p == "/api/v1/sessions/child-s-fx/steps" && n == 0 {
                return Some((503, r#"{"status":503,"detail":"занят"}"#.to_string()));
            }
            accept_all("POST", p, n)
        }));
        // спул прежнего запуска: строка с родителем, затем строка прежней версии без поля
        let paths = ProxyPaths::new(&home);
        let st1 = step(1, "a");
        let with = serde_json::to_string(&SpoolStepOut {
            t: unix_now(),
            session_id: "child-old-fx",
            agent: "codex",
            root: "/srv/app",
            solution: None,
            server: Some(url.as_str()),
            parent: Some("par-old-fx"),
            step: &st1,
        })
        .unwrap();
        let st2 = step(2, "b");
        let legacy = json!({"t": unix_now(), "session_id": "child-old-fx", "agent": "codex",
                            "root": "/srv/app", "solution": null, "server": url, "step": st2})
        .to_string();
        // строка без родителя пишется, как у прежней версии, — без поля
        let no_parent = serde_json::to_string(&SpoolStepOut {
            t: 0,
            session_id: "child-old-fx",
            agent: "codex",
            root: "/srv/app",
            solution: None,
            server: None,
            parent: None,
            step: &st2,
        })
        .unwrap();
        assert!(!no_parent.contains("\"parent\""), "{no_parent}");
        std::fs::create_dir_all(paths.spool_dir()).unwrap();
        let hex = hex16("codex", "child-old-fx");
        std::fs::write(
            paths.spool_dir().join(format!("{hex}.jsonl")),
            format!("{with}\n{legacy}\n"),
        )
        .unwrap();
        let (tx, h, stats, paths) = recorder(&home, &url);
        tx.send(rec_child("child-s-fx", "par-s-fx", Some("par-s-fx"), 1))
            .unwrap();
        wait("все шаги приняты", || count(&stats.sent) == 3);
        wait("спул пуст", || spool_files(&paths).is_empty());
        drop(tx);
        h.join().unwrap();
        let live = posts(&seen, "/api/v1/sessions/child-s-fx/steps");
        assert_eq!(live.len(), 2, "отказ 503 и досылка: {live:?}");
        assert!(live.iter().all(|b| b["parent"] == "par-s-fx"), "{live:?}");
        let old = posts(&seen, "/api/v1/sessions/child-old-fx/steps");
        assert_eq!(old.len(), 2, "{old:?}");
        assert_eq!(seqs(&old[..1]), vec![1]);
        assert_eq!(old[0]["parent"], "par-old-fx");
        assert_eq!(seqs(&old[1..]), vec![2]);
        assert!(old[1].get("parent").is_none(), "{}", old[1]);
    }

    /// Итоговая рецензия M9.1, M1: класс запроса длиннее предела сервера (200 байт, часть —
    /// кириллица; классификатор пропускает до 256 байт) в шаге и строке расхода — первые 128
    /// символов по границе символа, пачку сервер принимает. Пределы клиента — пределы сервера
    /// (символы, не байты).
    #[test]
    fn long_class_cut_to_server_limit() {
        assert_eq!(NAME_MAX, zam_store::proxy_steps::NAME_MAX_CHARS);
        assert_eq!(NAME_MAX, zam_store::SESSION_ID_MAX_CHARS);
        let kind = format!("{}{}", "x".repeat(60), "я".repeat(70));
        assert_eq!(kind.len(), 200);
        let meta = json!({"session_id": "sess-class-fx", "request_kind": kind});
        let h = vec![(
            "x-codex-turn-metadata".to_string(),
            meta.to_string().into_bytes(),
        )];
        let info = classify_headers(Agent::Codex, &h);
        assert_eq!(info.class, RequestClass::Other(kind.clone()));
        let mut s = step(1, "a");
        s.class = info.class.clone();
        let raw = zam_core::proxy::StepsBatch {
            agent: "codex".to_string(),
            solution: None,
            parent: None,
            steps: vec![s.clone()],
        };
        assert!(zam_store::check_steps(&raw).is_err(), "без обрезки — 400");
        let cut = format!("{}{}", "x".repeat(60), "я".repeat(68));
        assert_eq!(usage_row(&s).class, RequestClass::Other(cut.clone()));
        let home = tmp("proxy-record-class");
        let paths = ProxyPaths::new(&home);
        crate::cmd::proxy::project::write_registration(&paths, &reg("sess-class-fx")).unwrap();
        let projects = Projects::new(paths);
        let out = PipelineOut {
            session_hex: hex16("codex", "sess-class-fx"),
            info,
            step: s,
        };
        let Record::Step { step, .. } = to_record(&projects, out) else {
            panic!("ожидался шаг");
        };
        assert_eq!(step.class, RequestClass::Other(cut));
        assert!(kind.starts_with(step.class.as_str()));
        let b = zam_core::proxy::StepsBatch {
            steps: vec![*step],
            ..raw
        };
        assert!(zam_store::check_steps(&b).is_ok());
        // известные классы не меняются
        assert_eq!(clean_class(&RequestClass::Subagent), RequestClass::Subagent);
    }

    /// Решение контроллера M9.1: имя модели — без управляющих символов и не длиннее 128
    /// символов (шаг и расход); id сессии, который сервер не примет, — строка расхода, даже если
    /// регистрация с ним есть.
    #[test]
    fn names_and_session_ids_cleaned() {
        let home = tmp("proxy-record-names");
        let paths = ProxyPaths::new(&home);
        let mut s = step(1, "вопрос");
        s.model = Some(format!("мод\u{7}ель\t-{}", "я".repeat(200)));
        let row = usage_row(&s);
        assert_eq!(row.model.chars().count(), NAME_MAX);
        assert!(row.model.starts_with("модель-я"), "{}", row.model);
        assert!(!row.model.chars().any(char::is_control));
        let long = "x".repeat(NAME_MAX + 1);
        let good = "sess-names-fx";
        for id in ["unattributed", long.as_str(), good] {
            crate::cmd::proxy::project::write_registration(&paths, &reg(id)).unwrap();
        }
        let projects = Projects::new(paths);
        let info = classify_headers(Agent::Codex, &[]);
        let out = |id: &str, step: &Step| {
            let mut info = info.clone();
            info.session_id = Some(id.to_string());
            PipelineOut {
                session_hex: hex16("codex", id),
                info,
                step: step.clone(),
            }
        };
        for id in [
            "",
            "  ",
            "id\nс переводом строки",
            long.as_str(),
            "unattributed",
        ] {
            assert!(
                matches!(to_record(&projects, out(id, &s)), Record::Usage { .. }),
                "{id:?}"
            );
        }
        match to_record(&projects, out(good, &s)) {
            Record::Step { step, .. } => assert_eq!(step.model.as_deref(), Some(&*row.model)),
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
        // модель из одних управляющих символов — шаг без модели
        s.model = Some("\u{1}\u{2}".to_string());
        match to_record(&projects, out(good, &s)) {
            Record::Step { step, .. } => assert_eq!(step.model, None),
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
    }

    /// Решение контроллера M9.1: окончательный отказ (422) — без повтора и без спула, `rejected`,
    /// строка в журнал со статусом и `detail` без значений в кавычках и без текстов шага — одна
    /// на пару (сессия, статус), сколько бы пачек ни отказали.
    #[test]
    fn final_rejection_not_spooled() {
        let home = tmp("proxy-record-final");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, _: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            let detail = r#"steps[0].seq: значение "секрет-fx" не годится"#;
            Some((422, json!({"status": 422, "detail": detail}).to_string()))
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        tx.send(rec("sess-final-fx", 1, "текст шага fx")).unwrap();
        wait("первый отказ", || count(&stats.rejected) == 1);
        tx.send(rec("sess-final-fx", 2, "текст шага fx")).unwrap();
        wait("второй отказ", || count(&stats.rejected) == 2);
        drop(tx);
        h.join().unwrap();
        let p = posts(&seen, "/api/v1/sessions/sess-final-fx/steps");
        assert_eq!(seqs(&p), vec![1, 2], "без повтора: {p:?}");
        assert_eq!(p.len(), 2, "две пачки");
        assert_eq!(p[0]["solution"], "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162");
        assert!(spool_files(&paths).is_empty(), "{:?}", spool_files(&paths));
        assert_eq!(count(&stats.sent), 0);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert_eq!(log_lines(&paths, "отказал 422"), 1, "{log}");
        assert!(log.contains("steps[0].seq"), "{log}");
        assert!(
            !log.contains("секрет-fx") && !log.contains("текст шага"),
            "{log}"
        );
        assert!(stats.finished.load(Ordering::SeqCst));
    }

    /// Решение контроллера M9.1: окончательный отказ — ответ сервера, его пауза снимается, как
    /// после успеха: шаг из спула отклонён, следующий шаг уходит сразу.
    #[test]
    fn final_rejection_resumes_server() {
        let home = tmp("proxy-record-final-resume");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, n: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            if n == 0 {
                return Some((503, r#"{"status":503,"detail":"занят"}"#.to_string()));
            }
            Some((422, r#"{"status":422,"detail":"неверный шаг"}"#.to_string()))
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        tx.send(rec("sess-resume-fx", 1, "a")).unwrap();
        wait("отказ шага из спула", || {
            count(&stats.rejected) == 1
        });
        wait("спул пуст", || spool_files(&paths).is_empty());
        assert_eq!(log_lines(&paths, "снова принимает записи"), 1);
        tx.send(rec("sess-resume-fx", 2, "a")).unwrap();
        wait("отказ второго шага", || {
            count(&stats.rejected) == 2
        });
        drop(tx);
        h.join().unwrap();
        let p = posts(&seen, "/api/v1/sessions/sess-resume-fx/steps");
        assert_eq!(seqs(&p), vec![1, 1, 2], "{p:?}");
        assert_eq!(log_lines(&paths, "отказал 422"), 1);
        assert_eq!(count(&stats.sent), 0);
    }

    /// Решение контроллера M9.1: 409 закрепляется за сессией — следующие её шаги не уходят,
    /// строка в журнал одна; другая сессия пишется как обычно.
    #[test]
    fn conflict_pins_session() {
        let home = tmp("proxy-record-409");
        let (url, seen) = stub(Arc::new(|m: &str, p: &str, n: usize| {
            if p.contains("sess-409-fx") {
                let detail = "solution: сессия уже принадлежит другому решению";
                return Some((409, json!({"status": 409, "detail": detail}).to_string()));
            }
            accept_all(m, p, n)
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        let a = "/api/v1/sessions/sess-409-fx/steps";
        tx.send(rec("sess-409-fx", 1, "a")).unwrap();
        wait("первый POST", || posts(&seen, a).len() == 1);
        tx.send(rec("sess-409-fx", 2, "a")).unwrap();
        tx.send(rec("sess-409-fx", 3, "a")).unwrap();
        tx.send(rec("sess-ok-fx", 1, "b")).unwrap();
        wait("шаг другой сессии", || {
            count(&stats.sent) == 1
        });
        drop(tx);
        h.join().unwrap();
        assert_eq!(posts(&seen, a).len(), 1);
        assert_eq!(posts(&seen, "/api/v1/sessions/sess-ok-fx/steps").len(), 1);
        assert_eq!(count(&stats.rejected), 3);
        let hex = hex16("codex", "sess-409-fx");
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert_eq!(
            log.lines()
                .filter(|l| l.contains(&hex) && l.contains("409"))
                .count(),
            1,
            "{log}"
        );
        assert!(spool_files(&paths).is_empty());
    }

    /// Решение контроллера M9.1: ответ на пачку расхода «потерян» (запрос дошёл, соединение
    /// закрыто) — пачка в спуле со своим `batch_id` и досылается с тем же ключом; суммы одной
    /// строкой (день, агент, модель, класс); спул пуст.
    #[test]
    fn usage_batch_id_kept_on_lost_response() {
        let home = tmp("proxy-record-usage");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, n: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            (n > 0).then(|| (200, r#"{"accepted":1,"duplicate":false}"#.to_string()))
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        tx.send(Record::Usage {
            row: usage_row(&step(1, "вопрос")),
        })
        .unwrap();
        let path = "/api/v1/usage/models";
        wait("досылка", || posts(&seen, path).len() == 2);
        wait("спул пуст", || spool_files(&paths).is_empty());
        drop(tx);
        h.join().unwrap();
        let p = posts(&seen, path);
        let id = p[0]["batch_id"].as_str().unwrap();
        assert_eq!(id.len(), 36, "{id}");
        assert_eq!(p[1]["batch_id"], id, "тот же ключ");
        assert_eq!(p[0]["rows"], p[1]["rows"]);
        assert_eq!(p[0]["rows"].as_array().unwrap().len(), 1);
        assert_eq!(p[0]["rows"][0]["requests"], 1);
        assert_eq!(p[0]["rows"][0]["usage"]["output"], 3);
        assert!(!p[0].to_string().contains("вопрос"), "без текстов");
        assert_eq!(count(&stats.sent), 1);
        assert_eq!(count(&stats.spool_bytes), 0);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert!(log.contains("снова принимает записи"), "{log}");
    }

    /// Решение контроллера M9.1: ответ шагов с `renumbered > 0` и `warnings: ["secrets_masked"]` —
    /// по строке в журнал, без текстов.
    #[test]
    fn steps_reply_logged() {
        let home = tmp("proxy-record-reply");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, _: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            let r = json!({"accepted": 2, "duplicates": 0, "renumbered": 1,
                           "warnings": ["secrets_masked"]});
            Some((200, r.to_string()))
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        tx.send(rec("sess-reply-fx", 1, "текст шага fx")).unwrap();
        tx.send(rec("sess-reply-fx", 2, "текст шага fx")).unwrap();
        wait("два шага приняты", || count(&stats.sent) == 2);
        drop(tx);
        h.join().unwrap();
        // строка — на пачку (обычно одна пачка из двух шагов)
        let batches = posts(&seen, "/api/v1/sessions/sess-reply-fx/steps").len();
        assert!(batches >= 1);
        assert_eq!(log_lines(&paths, "под новыми номерами"), batches);
        assert_eq!(
            log_lines(&paths, "предупреждение: сервер замаскировал секреты"),
            batches
        );
        assert_eq!(log_lines(&paths, "текст шага"), 0);
    }

    /// §8.2: сервер отвечает 503 — шаги в спуле `spool/<hex16>.jsonl` с сервером сессии (у
    /// регистрации без сервера — сервер настроек корня); следующий шаг той же сессии ложится туда
    /// же (порядок); сервер поднялся — спул дослан по порядку и удалён.
    #[test]
    fn spool_then_resend_in_order() {
        let home = tmp("proxy-record-spool");
        let down = Arc::new(AtomicBool::new(true));
        let d2 = Arc::clone(&down);
        let (url, seen) = stub(Arc::new(move |m: &str, p: &str, n: usize| {
            if d2.load(Ordering::SeqCst) {
                return Some((503, r#"{"status":503,"detail":"занят"}"#.to_string()));
            }
            accept_all(m, p, n)
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        let hex = hex16("codex", "sess-spool-fx");
        let file = paths.spool_dir().join(format!("{hex}.jsonl"));
        tx.send(rec("sess-spool-fx", 1, "a")).unwrap();
        wait("спул", || file.exists());
        tx.send(rec("sess-spool-fx", 2, "b")).unwrap();
        wait("второй шаг в спуле", || {
            std::fs::read_to_string(&file).is_ok_and(|t| t.lines().count() == 2)
        });
        let text = std::fs::read_to_string(&file).unwrap();
        for l in text.lines() {
            let v: Value = serde_json::from_str(l).unwrap();
            assert_eq!(v["server"], url.as_str(), "{l}");
        }
        assert!(count(&stats.spool_bytes) > 0);
        down.store(false, Ordering::SeqCst);
        wait("досылка", || !file.exists());
        drop(tx);
        h.join().unwrap();
        // пока сервер лежит, `/health` отвечает 503 — шаги не уходят; досланы по порядку
        let sent = posts(&seen, "/api/v1/sessions/sess-spool-fx/steps");
        assert_eq!(seqs(&sent), vec![1, 2]);
        assert_eq!(count(&stats.sent), 2);
        assert_eq!(count(&stats.spool_bytes), 0);
        assert!(stats.last_error.lock().unwrap().is_some());
    }

    /// Решение контроллера M9.1: закрытие — несобранные шаг и расход ложатся в спул без
    /// отправки (ни одного запроса); следующий запуск их досылает и очищает спул.
    #[test]
    fn close_parks_then_resends_on_start() {
        let home = tmp("proxy-record-park");
        let (url, seen) = stub(Arc::new(accept_all));
        let slow = RecorderOpts {
            flush_every: Duration::from_secs(30),
            ..fast()
        };
        let (tx, h, stats, paths) = recorder_with(&home, &url, slow);
        tx.send(rec("sess-park-fx", 1, "a")).unwrap();
        tx.send(Record::Usage {
            row: usage_row(&step(1, "")),
        })
        .unwrap();
        drop(tx);
        h.join().unwrap();
        assert!(stats.finished.load(Ordering::SeqCst));
        assert_eq!(seen.lock().unwrap().len(), 0, "закрытие — без сети");
        let hex = hex16("codex", "sess-park-fx");
        let steps_file = paths.spool_dir().join(format!("{hex}.jsonl"));
        let text = std::fs::read_to_string(&steps_file).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let line: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(line["server"], url.as_str(), "{line}");
        let usage = std::fs::read_to_string(paths.spool_dir().join("usage.jsonl")).unwrap();
        assert_eq!(usage.lines().count(), 1, "{usage}");
        assert_eq!(count(&stats.spool_bytes), (text.len() + usage.len()) as u64);
        // следующий запуск — досылка спула
        let (tx, h, stats, _) = recorder(&home, &url);
        wait("спул дослан", || spool_files(&paths).is_empty());
        drop(tx);
        h.join().unwrap();
        let sent = posts(&seen, "/api/v1/sessions/sess-park-fx/steps");
        assert_eq!(seqs(&sent), vec![1]);
        assert_eq!(posts(&seen, "/api/v1/usage/models").len(), 1);
        assert_eq!(count(&stats.sent), 2);
    }

    /// Окружение `serve`: `ZAM_URL` — `url`, `ZAM_TOKEN` — `token`.
    fn env_of(url: &str, token: &str) -> Vec<(String, String)> {
        vec![
            (URL_ENV.to_string(), url.to_string()),
            ("ZAM_TOKEN".to_string(), token.to_string()),
        ]
    }

    /// Поток записи с поиском сервера [`connect_root`] от домашнего каталога `home` и
    /// окружением `serve` `env`; параметры [`fast`].
    fn recorder_env(
        paths: &ProxyPaths,
        home: &Path,
        env: Vec<(String, String)>,
    ) -> (Sender<Record>, JoinHandle<()>, Arc<RecordStats>) {
        let url = env_url(&env);
        let h = home.to_path_buf();
        let connect: Connect =
            Box::new(move |r: &Path, w: Option<&str>| connect_root(r, w, &env, &h));
        let servers = Servers {
            connect,
            env_url: url,
            features: Features::default(),
        };
        let stats = Arc::new(RecordStats::default());
        let (tx, jh) = spawn_with(
            paths.clone(),
            home.to_path_buf(),
            fast(),
            Arc::clone(&stats),
            servers,
        );
        (tx, jh.unwrap(), stats)
    }

    /// Решение контроллера M9.1: сервер записи — настройками корня без `ZAM_URL` окружения
    /// `serve` (на сервер `ZAM_URL` — ни одного запроса, токен окружения — не на сервер
    /// настроек); сервер сессии — не сервер настроек: записи не уходят, строка в журнал одна на
    /// корень; `ZAM_URL` — тот же адрес в другой записи: пара окружения — для него.
    #[test]
    fn server_from_settings_not_env() {
        let base = tmp("proxy-record-server");
        let (a, seen_a) = stub(Arc::new(accept_all));
        let (b, seen_b) = stub(Arc::new(accept_all));
        let home = base.join("home");
        let root = base.join("repo");
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let tok_a = ["tok-", "a-", "fx"].concat();
        let tok_env = ["tok-", "env-", "fx"].concat();
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            format!("url = \"{a}\"\n\n[servers.\"{a}\"]\ntoken = \"{tok_a}\"\n"),
        )
        .unwrap();
        let root_s = root.to_string_lossy().into_owned();
        let paths = ProxyPaths::new(&home);
        let start = |zam_url: &str| recorder_env(&paths, &home, env_of(zam_url, &tok_env));
        let steps_of = |sess: &str| posts_of(&seen_a, &format!("/api/v1/sessions/{sess}/steps"));
        // `ZAM_URL` — другой сервер: шаг и расход — на сервер настроек с его токеном
        let (tx, h, stats) = start(&b);
        tx.send(rec_at(reg_at("sess-a-fx", &root_s, Some(a.as_str())), 1))
            .unwrap();
        tx.send(Record::Usage {
            row: usage_row(&step(1, "")),
        })
        .unwrap();
        wait(
            "шаг и расход на сервере настроек",
            || count(&stats.sent) == 2,
        );
        // сервер сессии — сервер `ZAM_URL`, а не настроек: не отправляется
        tx.send(rec_at(reg_at("sess-b1-fx", &root_s, Some(b.as_str())), 1))
            .unwrap();
        tx.send(rec_at(reg_at("sess-b2-fx", &root_s, Some(b.as_str())), 1))
            .unwrap();
        wait("два шага отброшены", || {
            count(&stats.dropped) == 2
        });
        drop(tx);
        h.join().unwrap();
        assert_eq!(
            seen_b.lock().unwrap().len(),
            0,
            "на сервер ZAM_URL — ничего"
        );
        assert_eq!(steps_of("sess-a-fx").len(), 1);
        assert_eq!(posts(&seen_a, "/api/v1/usage/models").len(), 1);
        assert!(steps_of("sess-b1-fx").is_empty() && steps_of("sess-b2-fx").is_empty());
        let bearer_a = format!("Bearer {tok_a}");
        assert!(
            seen_a.lock().unwrap().iter().all(|r| r.auth == bearer_a),
            "токен окружения не уходит на другой адрес"
        );
        assert_eq!(log_lines(&paths, "не сервер настроек"), 1);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert!(!log.contains(&tok_a) && !log.contains(&tok_env), "{log}");
        // `ZAM_URL` — адрес настроек (другой регистр схемы, хвостовой `/`): токен окружения
        let a_alt = format!("{}/", a.replace("http://", "HTTP://"));
        let (tx, h, stats) = start(&a_alt);
        tx.send(rec_at(
            reg_at("sess-env-fx", &root_s, Some(a_alt.as_str())),
            1,
        ))
        .unwrap();
        wait("шаг с токеном окружения", || {
            count(&stats.sent) == 1
        });
        drop(tx);
        h.join().unwrap();
        let got = steps_of("sess-env-fx");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].auth, format!("Bearer {tok_env}"));
        assert_eq!(seen_b.lock().unwrap().len(), 0);
    }

    /// Решение контроллера M9.1: у корня и дома своего адреса нет, `ZAM_URL` — A — пара
    /// окружения только для сессий, чей сервер — A (и для расхода вне проектов); сессия с
    /// сервером B — ни на A, ни на B; сессия без сервера — сервер не найден, строка одна.
    #[test]
    fn env_pair_only_for_its_server() {
        let base = tmp("proxy-record-envpair");
        let (a, seen_a) = stub(Arc::new(accept_all));
        let (b, seen_b) = stub(Arc::new(accept_all));
        let home = base.join("home");
        let root = base.join("repo");
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let root_s = root.to_string_lossy().into_owned();
        let paths = ProxyPaths::new(&home);
        let tok_env = ["tok-", "env-", "pair-", "fx"].concat();
        let (tx, h, stats) = recorder_env(&paths, &home, env_of(&a, &tok_env));
        tx.send(rec_at(reg_at("sess-pa-fx", &root_s, Some(a.as_str())), 1))
            .unwrap();
        tx.send(Record::Usage {
            row: usage_row(&step(1, "")),
        })
        .unwrap();
        wait("шаг и расход на A", || count(&stats.sent) == 2);
        tx.send(rec_at(reg_at("sess-pb-fx", &root_s, Some(b.as_str())), 1))
            .unwrap();
        tx.send(rec_at(reg_at("sess-pn-fx", &root_s, None), 1))
            .unwrap();
        wait("шаги без сервера отброшены", || {
            count(&stats.dropped) == 2
        });
        drop(tx);
        h.join().unwrap();
        let got = posts_of(&seen_a, "/api/v1/sessions/sess-pa-fx/steps");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].auth, format!("Bearer {tok_env}"));
        let usage = posts_of(&seen_a, "/api/v1/usage/models");
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].auth, format!("Bearer {tok_env}"));
        let a_paths: Vec<String> = seen_a.lock().unwrap().iter().map(|r| r.p.clone()).collect();
        assert!(
            a_paths
                .iter()
                .all(|p| !p.contains("sess-pb-fx") && !p.contains("sess-pn-fx")),
            "{a_paths:?}"
        );
        assert_eq!(seen_b.lock().unwrap().len(), 0, "на B — ничего");
        assert_eq!(count(&stats.sent), 2);
        assert_eq!(log_lines(&paths, "не найден"), 1);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert!(!log.contains(&tok_env), "{log}");
    }

    /// Решение контроллера M9.1: несовпадение сервера сессии с сервером настроек — строка в
    /// журнал одна; настройки поправили (поиск нашёл другой адрес) — снова строка.
    #[test]
    fn mismatch_logged_again_after_settings_change() {
        let home = tmp("proxy-record-mismatch");
        let stats = Arc::new(RecordStats::default());
        let found = Arc::new(Mutex::new("http://a.invalid".to_string()));
        let fail = Arc::new(AtomicBool::new(false));
        let f2 = Arc::clone(&found);
        let fail2 = Arc::clone(&fail);
        let connect: Connect = Box::new(move |_: &Path, _: Option<&str>| {
            if fail2.load(Ordering::SeqCst) {
                return Err("настройки временно не читаются".to_string());
            }
            let mut client = Client::new(&f2.lock().unwrap(), "zam_test_token", None);
            client.set_retry(Retry::Off);
            Ok(Target {
                client,
                solution: None,
            })
        });
        let servers = Servers {
            connect,
            env_url: None,
            features: Features::default(),
        };
        let paths = ProxyPaths::new(&home);
        let mut r = Recorder::new(
            paths.clone(),
            home.clone(),
            fast(),
            Arc::clone(&stats),
            servers,
        );
        let root = Path::new("/srv/app");
        let want = Some("http://b.invalid");
        let body = json!({});
        for _ in 0..2 {
            assert!(matches!(
                r.post(root, want, true, "/x", &body),
                Sent::Mismatch
            ));
        }
        assert_eq!(log_lines(&paths, "не сервер настроек"), 1);
        // найден → временно не найден → тот же адрес: предупреждение не повторяется
        fail.store(true, Ordering::SeqCst);
        let failed_at = Instant::now() + TARGET_TTL + Duration::from_secs(1);
        assert!(r.target(root, want, failed_at).is_err());
        fail.store(false, Ordering::SeqCst);
        let found_again = failed_at + TARGET_TTL + Duration::from_secs(1);
        assert!(r.target(root, want, found_again).is_ok());
        assert!(matches!(
            r.post(root, want, true, "/x", &body),
            Sent::Mismatch
        ));
        assert_eq!(log_lines(&paths, "не сервер настроек"), 1);
        // срок найденного вышел, настройки поправили: другой адрес — строка снова
        *found.lock().unwrap() = "http://c.invalid".to_string();
        let later = found_again + TARGET_TTL + Duration::from_secs(1);
        assert!(r.target(root, want, later).is_ok());
        assert!(matches!(
            r.post(root, want, true, "/x", &body),
            Sent::Mismatch
        ));
        assert_eq!(log_lines(&paths, "не сервер настроек"), 2);
    }

    /// Решение контроллера M9.1: файл спула, записанный вне потока записи (прежний `serve` при
    /// закрытии), досылается без перезапуска — пересмотром каталога; строка без `\n` в конце —
    /// её ещё пишут — ждёт, пока её не допишут.
    #[test]
    fn foreign_spool_file_resent_without_restart() {
        let home = tmp("proxy-record-rescan");
        let (url, seen) = stub(Arc::new(accept_all));
        let opts = RecorderOpts {
            rescan_every: Duration::from_millis(50),
            ..fast()
        };
        let (tx, h, stats, paths) = recorder_with(&home, &url, opts);
        // поток записи уже открыл спул (иначе файлы ниже прочитал бы запуск)
        tx.send(rec("sess-live-fx", 1, "a")).unwrap();
        wait("поток записи работает", || {
            count(&stats.sent) == 1
        });
        let hex = hex16("codex", "sess-old-fx");
        let line_of = |seq: u64| {
            let st = step(seq, "a");
            serde_json::to_string(&SpoolStepOut {
                t: unix_now(),
                session_id: "sess-old-fx",
                agent: "codex",
                root: "/srv/app",
                solution: Some("0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162"),
                server: Some(url.as_str()),
                parent: None,
                step: &st,
            })
            .unwrap()
        };
        let (l1, l2) = (line_of(1), line_of(2));
        let (head, tail) = l2.split_at(l2.len() / 2);
        std::fs::create_dir_all(paths.spool_dir()).unwrap();
        let file = paths.spool_dir().join(format!("{hex}.jsonl"));
        std::fs::write(&file, format!("{l1}\n{head}")).unwrap();
        let usage = serde_json::to_string(&SpoolUsage {
            t: unix_now(),
            server: Some(url.clone()),
            batch: UsageBatch {
                rows: vec![usage_row(&step(1, ""))],
                batch_id: Some("b-old-fx".to_string()),
            },
        })
        .unwrap();
        std::fs::write(paths.spool_dir().join("usage.jsonl"), format!("{usage}\n")).unwrap();
        let steps_path = "/api/v1/sessions/sess-old-fx/steps";
        wait(
            "первая строка и расход досланы",
            || {
                seqs(&posts(&seen, steps_path)) == vec![1]
                    && posts(&seen, "/api/v1/usage/models").len() == 1
            },
        );
        wait(
            "досланное убрано, хвост ждёт",
            || std::fs::read_to_string(&file).is_ok_and(|t| t == head),
        );
        assert_eq!(seqs(&posts(&seen, steps_path)), vec![1]);
        // строку дописали — досылается без перезапуска
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        writeln!(f, "{tail}").unwrap();
        drop(f);
        wait("дописанная строка дослана", || {
            seqs(&posts(&seen, steps_path)) == vec![1, 2]
        });
        wait("спул пуст", || spool_files(&paths).is_empty());
        drop(tx);
        h.join().unwrap();
        assert_eq!(count(&stats.sent), 4);
        assert_eq!(count(&stats.dropped), 0);
    }

    /// Решение контроллера M9.1: у сессии на диске файл спула, которого нет в оглавлении, — её
    /// новый шаг дописывается туда, номера уходят по порядку (без пересмотра каталога).
    #[test]
    fn live_step_joins_foreign_spool_file() {
        let home = tmp("proxy-record-adopt");
        let (url, seen) = stub(Arc::new(accept_all));
        let opts = RecorderOpts {
            rescan_every: Duration::from_secs(3600),
            ..fast()
        };
        let (tx, h, stats, paths) = recorder_with(&home, &url, opts);
        tx.send(rec("sess-live-fx", 1, "a")).unwrap();
        wait("поток записи работает", || {
            count(&stats.sent) == 1
        });
        let st = step(1, "a");
        let line = serde_json::to_string(&SpoolStepOut {
            t: unix_now(),
            session_id: "sess-join-fx",
            agent: "codex",
            root: "/srv/app",
            solution: Some("0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162"),
            server: Some(url.as_str()),
            parent: None,
            step: &st,
        })
        .unwrap();
        let hex = hex16("codex", "sess-join-fx");
        std::fs::create_dir_all(paths.spool_dir()).unwrap();
        std::fs::write(
            paths.spool_dir().join(format!("{hex}.jsonl")),
            format!("{line}\n"),
        )
        .unwrap();
        tx.send(rec("sess-join-fx", 2, "b")).unwrap();
        let steps_path = "/api/v1/sessions/sess-join-fx/steps";
        wait("оба шага досланы", || {
            seqs(&posts(&seen, steps_path)).len() == 2
        });
        assert_eq!(seqs(&posts(&seen, steps_path)), vec![1, 2]);
        wait("спул пуст", || spool_files(&paths).is_empty());
        drop(tx);
        h.join().unwrap();
        assert_eq!(count(&stats.sent), 3);
    }

    /// Решение контроллера M9.1 (передача, §9.5): два потока записи на одном спуле — прежний
    /// `serve` с закрытым приёмом и новый. Прежний ничего не отправляет и только дописывает спул
    /// (готовые пачки, затем остаток при закрытии), новый пересматривает каталог, досылает и
    /// срезает начало файла, пока прежний дописывает: каждый шаг дослан ровно раз и по порядку.
    #[test]
    fn handover_old_appends_new_resends() {
        let home = tmp("proxy-record-handover");
        let (url, seen) = stub(Arc::new(accept_all));
        let opts = RecorderOpts {
            rescan_every: Duration::from_millis(20),
            flush_every: Duration::from_millis(20),
            ..fast()
        };
        let (new_tx, new_h, new_stats, paths) = recorder_with(&home, &url, opts);
        let (old_tx, old_h, old_stats, _) = recorder_with(&home, &url, opts);
        old_stats.closed.store(true, Ordering::SeqCst);
        const N: u64 = 60;
        for seq in 1..=N {
            old_tx.send(rec("sess-hand-fx", seq, "a")).unwrap();
            std::thread::sleep(Duration::from_millis(3));
        }
        drop(old_tx);
        old_h.join().unwrap();
        let steps_path = "/api/v1/sessions/sess-hand-fx/steps";
        wait("все шаги досланы", || {
            seqs(&posts(&seen, steps_path)).len() as u64 >= N
        });
        wait("спул пуст", || spool_files(&paths).is_empty());
        drop(new_tx);
        new_h.join().unwrap();
        assert_eq!(seqs(&posts(&seen, steps_path)), (1..=N).collect::<Vec<_>>());
        assert_eq!(count(&old_stats.sent), 0, "прежний serve не отправляет");
        assert_eq!(count(&new_stats.sent), N);
        assert_eq!(count(&new_stats.dropped) + count(&old_stats.dropped), 0);
    }

    /// Решение контроллера M9.1 (пересмотр): блокировка спула занята — прежний `serve` ничего не
    /// отбрасывает: строки ждут в памяти и повторяются, новые пачки сессии — за ними; при
    /// закрытии блокировка ждётся (до 5 с) — в спуле все шаги по порядку, `dropped` — 0.
    #[test]
    fn handover_busy_lock_keeps_lines() {
        let home = tmp("proxy-record-busy");
        let (url, _seen) = stub(Arc::new(accept_all));
        let opts = RecorderOpts {
            flush_every: Duration::from_millis(20),
            ..fast()
        };
        let (tx, h, stats, paths) = recorder_with(&home, &url, opts);
        stats.closed.store(true, Ordering::SeqCst);
        std::fs::create_dir_all(paths.spool_dir()).unwrap();
        let lock = paths.spool_dir().with_file_name("spool.lock");
        let held = crate::cmd::proxy::paths::try_lock_file(&lock)
            .unwrap()
            .expect("блокировка спула свободна");
        const N: u64 = 20;
        for seq in 1..=N {
            tx.send(rec("sess-busy-fx", seq, "a")).unwrap();
        }
        // пачка созрела и не записана: ждёт блокировку, ничего не отброшено
        std::thread::sleep(Duration::from_millis(400));
        let file = paths
            .spool_dir()
            .join(format!("{}.jsonl", hex16("codex", "sess-busy-fx")));
        assert!(!file.exists(), "записано под чужой блокировкой");
        assert_eq!(count(&stats.dropped), 0);
        for seq in N + 1..=2 * N {
            tx.send(rec("sess-busy-fx", seq, "a")).unwrap();
        }
        // закрытие ждёт блокировку: её отпускают через 300 мс
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        drop(tx);
        h.join().unwrap();
        release.join().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let got: Vec<u64> = text
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["step"]["seq"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(got, (1..=2 * N).collect::<Vec<_>>());
        assert_eq!(count(&stats.dropped), 0);
        assert_eq!(count(&stats.sent), 0, "прежний serve не отправляет");
    }

    /// Решение контроллера M9.1 (повторная рецензия задачи 10, N4): блокировка спула занята всё
    /// закрытие, несобранных пачек — сто сессий. Закрытие укладывается в [`PARK_LOCK_WAIT`] от
    /// начала (после первой занятой блокировки пачки не ждут её по 100 мс каждая), не
    /// дождавшиеся строки — в `dropped` и строкой в журнал.
    #[test]
    fn park_busy_lock_within_deadline() {
        let home = tmp("proxy-record-park-busy");
        let (url, _seen) = stub(Arc::new(accept_all));
        let opts = RecorderOpts {
            flush_every: Duration::from_secs(600),
            ..fast()
        };
        let (tx, h, stats, paths) = recorder_with(&home, &url, opts);
        stats.closed.store(true, Ordering::SeqCst);
        std::fs::create_dir_all(paths.spool_dir()).unwrap();
        let lock = paths.spool_dir().with_file_name("spool.lock");
        let _held = crate::cmd::proxy::paths::try_lock_file(&lock)
            .unwrap()
            .expect("блокировка спула свободна");
        const N: u64 = 100;
        for i in 0..N {
            tx.send(rec(&format!("sess-park-{i}"), 1, "a")).unwrap();
        }
        // все записи приняты потоком до закрытия
        std::thread::sleep(Duration::from_millis(300));
        let t0 = Instant::now();
        drop(tx);
        h.join().unwrap();
        let took = t0.elapsed();
        assert!(
            took < PARK_LOCK_WAIT + Duration::from_millis(1500),
            "закрытие длилось {took:?}"
        );
        assert_eq!(count(&stats.dropped), N);
        assert!(spool_files(&paths).is_empty(), "{:?}", spool_files(&paths));
        let log = std::fs::read_to_string(paths.log()).unwrap_or_default();
        assert!(
            log.contains(&format!("при закрытии отброшено записей — {N}")),
            "{log}"
        );
    }

    /// §5.3: расход суммируется по (день, агент, модель, класс); сервер для домашнего каталога не
    /// найден — пачка отброшена (`dropped` — в строках), строка в журнал одна.
    #[test]
    fn usage_aggregated_by_key() {
        let home = tmp("proxy-record-agg");
        let stats = Arc::new(RecordStats::default());
        let connect: Connect =
            Box::new(|_: &Path, _: Option<&str>| Err("не задан адрес сервера".to_string()));
        let servers = Servers {
            connect,
            env_url: None,
            features: Features::default(),
        };
        let mut r = Recorder::new(
            ProxyPaths::new(&home),
            home.clone(),
            RecorderOpts::default(),
            Arc::clone(&stats),
            servers,
        );
        let now = Instant::now();
        let row = usage_row(&step(1, "вопрос"));
        let mut other = row.clone();
        other.model = "gpt-y".to_string();
        for x in [row.clone(), row, other] {
            r.accept(Record::Usage { row: x }, now);
        }
        assert_eq!(r.usage.len(), 2);
        let agg = r.usage.values().find(|x| x.model == "gpt-x").unwrap();
        assert_eq!((agg.requests, agg.usage.output), (2, 6));
        r.flush_usage();
        r.accept(
            Record::Usage {
                row: usage_row(&step(2, "")),
            },
            now,
        );
        r.flush_usage();
        assert_eq!(count(&stats.dropped), 3);
        let log = std::fs::read_to_string(ProxyPaths::new(&home).log()).unwrap();
        assert_eq!(log.matches("не найден").count(), 1, "{log}");
    }

    /// Отложенные строки: переполнение отбрасывает старейшие, а повтор сохраняет их исходное время.
    #[test]
    fn deferred_trim_oldest_and_retry_keeps_time() {
        let unit = |home: &Path, spool_max| {
            let connect: Connect =
                Box::new(|_: &Path, _: Option<&str>| Err("не задан адрес сервера".to_string()));
            Recorder::new(
                ProxyPaths::new(home),
                home.to_path_buf(),
                RecorderOpts {
                    spool_max,
                    ..RecorderOpts::default()
                },
                Arc::new(RecordStats::default()),
                Servers {
                    connect,
                    env_url: None,
                    features: Features::default(),
                },
            )
        };
        let line = |t| json!({"t": t}).to_string();
        let all = vec![line(20), line(10), line(30)];
        let home = tmp("proxy-record-deferred-trim");
        let mut r = unit(&home, bytes_of(&all) - 1);
        r.defer("b", vec![line(20)]);
        r.defer("a", vec![line(10), line(30)]);
        let mut left: Vec<u64> = r
            .deferred
            .values()
            .flatten()
            .map(|line| spool::line_t(line.as_bytes()))
            .collect();
        left.sort_unstable();
        assert_eq!(left, vec![20, 30]);
        assert_eq!(count(&r.stats.dropped), 1);

        let home = tmp("proxy-record-deferred-time");
        let mut r = unit(&home, 1024);
        for (stem, t) in [("b", 10), ("a", 20)] {
            let lines = vec![line(t)];
            r.deferred_bytes += bytes_of(&lines);
            r.deferred.insert(stem.to_string(), lines);
        }
        r.retry_deferred(Instant::now() + Duration::from_secs(1));
        assert!(r.deferred.is_empty());
        assert_eq!(r.spool.by_age(), vec!["b", "a"]);
    }

    /// Текст сбоя: значения в кавычках скрыты, переводы строк — пробелы, длина ограничена.
    #[test]
    fn clean_hides_values() {
        assert_eq!(
            clean("поле \"значение\" и «ещё»\nконец"),
            "поле \"…\" и «…» конец"
        );
        assert_eq!(clean("обрыв \"хвост"), "обрыв \"…");
        assert!(clean(&"я".repeat(500)).chars().count() <= DETAIL_MAX + 1);
        assert_eq!(chunks(&[1, 1, 1, 1, 1], 2), vec![0..2, 2..4, 4..5]);
        assert_eq!(chunks(&[BATCH_BYTES, 1, 1], 64), vec![0..1, 1..3]);
        assert!(chunks(&[], 64).is_empty());
    }
}
