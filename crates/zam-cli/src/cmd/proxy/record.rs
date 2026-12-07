//! Запись шагов и расхода на сервер zam (M9.1 §5.3, §8.2, §12): получатель итогов потока разбора
//! ([`sink`]) и поток записи ([`spawn_recorder`]) со спулом на диске.
//!
//! - **Что пишется.** Шаг сессии с регистрацией ([`super::project`]) — [`Record::Step`]: пачками
//!   `POST /sessions/{id}/steps` на сервер проекта; адрес и токен — поиском настроек от `root`
//!   регистрации ([`crate::cmd::connect_at`]). Сессия без регистрации и запрос без id сессии
//!   (решение контроллера M9.1) — [`Record::Usage`]: только числа расхода (агент, модель, класс,
//!   usage, `errors` при статусе от 400, день UTC по началу шага), `POST /usage/models` на сервер
//!   по умолчанию — поиском настроек от домашнего каталога, «вне проекта».
//! - **Пачки.** Шаги — по сессии, до `batch_max` (64) шагов и [`BATCH_BYTES`] байт тела **[решение
//!   исполнителя M9.1]** (сервер принимает до 16 МиБ, а 413 — окончательный отказ) или раз в
//!   `flush_every` (2 с). Расход — суммами по (день, агент, модель, класс) раз в `flush_every`.
//!   Пачке расхода при сборке даётся `batch_id` (UUID), он хранится с ней в спуле: повтор той же
//!   пачки сервер не прибавляет второй раз (решение контроллера M9.1).
//! - **К серверу zam — напрямую** (решение контроллера M9.1): клиент [`crate::client`] собран с
//!   `proxy(None)` — прокси агентов и окружения посредника запись не касаются. Повторов внутри
//!   клиента нет ([`Retry::Off`]): повторяет спул. Сервер и токен корня помнятся [`TARGET_TTL`].
//! - **Признак сервера.** Перед первой отправкой на сервер — `GET /health`: нужен признак
//!   `memory_proxy` (кэш [`FEATURE_TTL`], 10 мин). Нет признака — записи на этот сервер
//!   отбрасываются, одна строка в журнал на сервер.
//! - **Исходы отправки** (решения контроллера M9.1):
//!   - сеть, 5xx, 429 — повтор: пачка в спул, пауза сервера 2 с ×2 до `backoff_max` (5 мин);
//!   - 409 у шагов — сессия уже принадлежит другому решению: пачка отбрасывается, сессия
//!     запоминается до перезапуска, её следующие шаги отбрасываются без отправки, строка в журнал
//!     одна на сессию; отправки без `solution` нет;
//!   - прочие ответы 4xx (400, 403, 404, 413, 422; так же 401, 405, 415 **[решение исполнителя
//!     M9.1]**) — окончательный отказ: без повтора и без спула, строка в журнал со статусом и
//!     `detail` (обрезан, значения в кавычках скрыты), без текстов шага; счётчик `rejected`;
//!   - ответ шагов с `renumbered > 0` — строка в журнал; `warnings: ["secrets_masked"]` — строка
//!     предупреждения; обе без текстов.
//! - **Спул** `spool/`: шаги — `<hex16>.jsonl`, строка на шаг (время, сессия, агент, корень,
//!   решение, шаг); расход — `usage.jsonl`, строка на пачку с её `batch_id`. Пока у сессии есть
//!   файл спула, её новые шаги дописываются туда же: порядок номеров сохраняется. Досылка — при
//!   запуске и по окончании паузы сервера. Пачка расхода старше [`USAGE_KEEP`] (7 дней — столько
//!   сервер помнит ключи) при досылке отбрасывается со строкой в журнал. Сверх `spool_max`
//!   (64 МиБ) удаляются старейшие строки: файлы — по времени первой строки; счётчик `dropped`.
//!   Строка, которая не разбирается, отбрасывается.
//! - **Диск полон** (сбой записи спула): запись выключается до перезапуска `serve`, одна строка в
//!   журнал, `recording: false`; передача агентам идёт как прежде.
//! - **Закрытие** — очередь закрыта (поток разбора остановлен): несобранные пачки отправляются или
//!   ложатся в спул, затем поток выходит ([`RecordStats::finished`]).
//! - **Счётчики** [`RecordStats`] — в `/_zam/status` объектом `record` (`recording`, `sent`,
//!   `dropped`, `rejected`, `spool_bytes`, `last_error`) **[решение исполнителя M9.1]**: ключ
//!   `rejected` верхнего уровня уже занят отказами 503 приёма. `sent`, `dropped`, `rejected` —
//!   шаги и строки расхода.
//! - В журнал — только формы: тексты шагов не пишутся; в спуле они уже замаскированы
//!   ([`super::step`]).
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::ops::Range;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zam_core::proxy::{FEATURE, Step, UsageBatch, UsageRow, limits};

use super::log::log;
use super::paths::{ProxyPaths, hex16};
use super::pipeline::{PipelineOut, step_line};
use super::project::{Projects, Registration};
use crate::client::{CliError, Client, Retry, read_json};
use crate::cmd::hook::cache::{now_rfc3339, private_options};
use crate::cmd::hook::encode_segment;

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
const FEATURE_TTL: Duration = Duration::from_secs(600);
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
/// Наименьший промежуток между строками журнала о переполнении спула.
const TRIM_LOG_EVERY: Duration = Duration::from_secs(600);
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
        step: Step,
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
}

impl Default for RecorderOpts {
    fn default() -> RecorderOpts {
        RecorderOpts {
            spool_max: SPOOL_MAX,
            batch_max: limits::BATCH_MAX,
            flush_every: FLUSH_EVERY,
            backoff_max: BACKOFF_MAX,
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
    /// Отброшено у себя: переполнение спула, сервер без признака или без настроек, сбой записи.
    pub dropped: AtomicU64,
    /// Окончательный отказ сервера (4xx, сессия другого решения).
    pub rejected: AtomicU64,
    /// Объём спула, байт.
    pub spool_bytes: AtomicU64,
    /// Последний сбой отправки (без текстов шагов).
    pub last_error: Mutex<Option<String>>,
    /// Поток записи вышел (несобранное отправлено или в спуле).
    pub finished: AtomicBool,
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

/// Строка расхода шага (§5.3): агент, модель, класс, usage, один запрос, ошибка при статусе от
/// 400; день UTC по началу шага.
pub fn usage_row(step: &Step) -> UsageRow {
    UsageRow {
        day: day_of(&step.started_at),
        agent: step.agent.clone(),
        model: step.model.clone().unwrap_or_default(),
        class: step.class.clone(),
        requests: 1,
        errors: u64::from(step.status >= 400),
        usage: step.usage,
    }
}

/// Запись по итогу разбора: шаг сессии с регистрацией — [`Record::Step`]; без регистрации или
/// без id сессии (`session_hex` пустой) — [`Record::Usage`].
pub fn to_record(projects: &Projects, out: PipelineOut) -> Record {
    let reg = if out.session_hex.is_empty() {
        None
    } else {
        projects.lookup_for(&out.info)
    };
    match (reg, out.info.session_id) {
        (Some(reg), Some(session_id)) => Record::Step {
            reg,
            session_id,
            step: out.step,
        },
        _ => Record::Usage {
            row: usage_row(&out.step),
        },
    }
}

/// Получатель итогов потока разбора: строка формы шага в журнал (без текстов), уборка
/// регистраций (раз в час), запись — в поток записи `tx`.
pub fn sink(
    paths: ProxyPaths,
    projects: Projects,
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

/// Поиск сервера и токена по корню проекта.
type Connect = Box<dyn FnMut(&Path) -> Result<Target, String> + Send>;

/// Сервер и токен корня `root` — как у CLI ([`crate::cmd::connect_at`]); без повторов и без
/// сессии агента. Сбой — текст для журнала.
fn connect_root(root: &Path) -> Result<Target, String> {
    let ctx = crate::cmd::connect_at(&crate::cmd::Common::default(), root).map_err(|e| e.msg)?;
    let mut client = ctx.client;
    client.set_retry(Retry::Off);
    client.set_session(None);
    Ok(Target {
        client,
        solution: ctx.solution.map(|s| s.id),
    })
}

/// Запустить поток записи (модуль): записи — в возвращённую очередь; поток выходит, когда все её
/// отправители удалены.
pub fn spawn_recorder(
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
) -> Sender<Record> {
    spawn_with(paths, home, opts, stats, Box::new(connect_root)).0
}

/// [`spawn_recorder`] с поиском сервера `connect`; поток — для тестов.
fn spawn_with(
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
    connect: Connect,
) -> (Sender<Record>, Option<JoinHandle<()>>) {
    let (tx, rx) = channel();
    let (p, st) = (paths.clone(), Arc::clone(&stats));
    let spawned = std::thread::Builder::new()
        .name("zam-proxy-record".into())
        .spawn(move || {
            let run = std::panic::catch_unwind(AssertUnwindSafe(|| {
                Recorder::new(p.clone(), home, opts, Arc::clone(&st), connect).run(&rx);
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

/// Состояние сервера zam.
#[derive(Default)]
struct Server {
    /// Признак `memory_proxy` и момент проверки.
    feature: Option<(Instant, bool)>,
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
    /// Окончательный отказ.
    Final { status: u16, detail: String },
    /// 409: сессия другого решения.
    Conflict,
    /// У сервера нет признака `memory_proxy`.
    NoFeature,
    /// Сервер для корня не найден.
    NoConfig,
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
    agent: String,
    steps: Vec<Step>,
    /// Размер каждого шага в JSON, байт.
    sizes: Vec<usize>,
    bytes: usize,
    since: Instant,
}

/// Строка спула шага (запись).
#[derive(Serialize)]
struct SpoolStepOut<'a> {
    t: u64,
    session_id: &'a str,
    agent: &'a str,
    root: &'a str,
    solution: Option<&'a str>,
    step: &'a Step,
}

/// Строка спула шага (чтение).
#[derive(Deserialize)]
struct SpoolStepIn {
    session_id: String,
    agent: String,
    root: String,
    #[serde(default)]
    solution: Option<String>,
    step: Step,
}

/// Строка спула расхода.
#[derive(Serialize, Deserialize)]
struct SpoolUsage {
    t: u64,
    batch: UsageBatch,
}

/// Время строки спула.
#[derive(Deserialize)]
struct LineT {
    #[serde(default)]
    t: u64,
}

/// Секунды UNIX сейчас.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Строка без перевода строки в конце.
fn trim_eol(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Время первой строки файла спула; нет или не разбирается — 0 (удаляется первой).
fn first_line_t(path: &Path) -> u64 {
    let Ok(f) = File::open(path) else {
        return 0;
    };
    let mut line = Vec::new();
    if BufReader::new(f).read_until(b'\n', &mut line).is_err() {
        return 0;
    }
    serde_json::from_slice::<LineT>(trim_eol(&line)).map_or(0, |l| l.t)
}

/// Записей в строке спула: у пачки расхода — её строки, у шага и неразобранной строки — одна.
fn line_records(line: &[u8]) -> u64 {
    serde_json::from_slice::<Value>(trim_eol(line))
        .ok()
        .and_then(|v| v["batch"]["rows"].as_array().map(|a| a.len() as u64))
        .unwrap_or(1)
}

/// Открытие файла спула для дописывания (на Unix — права 0600).
fn append_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// Файл спула в оглавлении.
struct SpoolFile {
    bytes: u64,
    /// Время первой строки (порядок удаления при переполнении).
    first_t: u64,
}

/// Спул `spool/`: оглавление файлов и их объём.
struct Spool {
    dir: PathBuf,
    files: BTreeMap<String, SpoolFile>,
    total: u64,
}

impl Spool {
    /// Оглавление каталога `dir`: файлы `*.jsonl`; пустые и временные `.*.tmp` удаляются.
    fn open(dir: PathBuf) -> Spool {
        let mut s = Spool {
            dir,
            files: BTreeMap::new(),
            total: 0,
        };
        let Ok(rd) = std::fs::read_dir(&s.dir) else {
            return s;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if name.starts_with('.') && name.ends_with(".tmp") {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let Some(len) = e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()) else {
                continue;
            };
            if len == 0 {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            s.set(stem, len, first_line_t(&path));
        }
        s
    }

    fn path(&self, stem: &str) -> PathBuf {
        self.dir.join(format!("{stem}.jsonl"))
    }

    fn has(&self, stem: &str) -> bool {
        self.files.contains_key(stem)
    }

    fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Файлы по времени первой строки.
    fn by_age(&self) -> Vec<String> {
        let mut v: Vec<(&String, u64)> = self.files.iter().map(|(k, f)| (k, f.first_t)).collect();
        v.sort_by_key(|(_, t)| *t);
        v.into_iter().map(|(k, _)| k.clone()).collect()
    }

    fn set(&mut self, stem: &str, bytes: u64, first_t: u64) {
        self.forget(stem);
        self.total += bytes;
        self.files
            .insert(stem.to_string(), SpoolFile { bytes, first_t });
    }

    fn forget(&mut self, stem: &str) {
        if let Some(f) = self.files.remove(stem) {
            self.total = self.total.saturating_sub(f.bytes);
        }
    }

    /// Дописать строки `lines` (время `t`) в файл `stem` (каталог создаётся).
    fn append(&mut self, stem: &str, lines: &[String], t: u64) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut buf = Vec::new();
        for l in lines {
            buf.extend_from_slice(l.as_bytes());
            buf.push(b'\n');
        }
        append_options().open(self.path(stem))?.write_all(&buf)?;
        let n = buf.len() as u64;
        let f = self.files.entry(stem.to_string()).or_insert(SpoolFile {
            bytes: 0,
            first_t: t,
        });
        f.bytes += n;
        self.total += n;
        Ok(())
    }

    /// Убрать из файла `stem` первые `from` байт (целые строки): остаток — новым файлом рядом и
    /// переименованием; всё — файл удаляется.
    fn cut_head(&mut self, stem: &str, from: u64) -> std::io::Result<()> {
        let path = self.path(stem);
        let len = match std::fs::metadata(&path) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.forget(stem);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if from >= len {
            self.forget(stem);
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let tmp = self
            .dir
            .join(format!(".{stem}.jsonl.{}.{nanos}.tmp", std::process::id()));
        let copied = (|| {
            let mut src = File::open(&path)?;
            src.seek(SeekFrom::Start(from))?;
            let mut dst = private_options().open(&tmp)?;
            std::io::copy(&mut src, &mut dst)?;
            dst.flush()
        })();
        let moved = copied.and_then(|()| zam_core::fsx::rename_over(&tmp, &path));
        if moved.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return moved;
        }
        self.set(stem, len - from, first_line_t(&path));
        Ok(())
    }

    /// Сверх `max` байт — старейшие строки (файлы по времени первой строки); итог — число
    /// отброшенных записей ([`line_records`]).
    fn trim(&mut self, max: u64) -> u64 {
        let mut dropped = 0;
        while self.total > max {
            let Some(stem) = self.by_age().into_iter().next() else {
                break;
            };
            let need = self.total - max;
            let path = self.path(&stem);
            let head = (|| -> std::io::Result<(u64, u64)> {
                let mut r = BufReader::new(File::open(&path)?);
                let (mut cut, mut records) = (0u64, 0u64);
                let mut line = Vec::new();
                while cut < need {
                    line.clear();
                    let n = r.read_until(b'\n', &mut line)?;
                    if n == 0 {
                        break;
                    }
                    cut += n as u64;
                    records += line_records(&line);
                }
                Ok((cut, records))
            })();
            match head {
                Ok((cut, records)) if self.cut_head(&stem, cut).is_ok() => dropped += records,
                // файл не читается или не переписывается — удаляется целиком (оглавление в любом
                // случае его забывает: цикл не крутится на месте)
                other => {
                    let _ = std::fs::remove_file(&path);
                    self.forget(&stem);
                    dropped += other.map_or(1, |(_, r)| r.max(1));
                }
            }
        }
        dropped
    }
}

/// Поток записи (модуль).
struct Recorder {
    paths: ProxyPaths,
    home: PathBuf,
    opts: RecorderOpts,
    stats: Arc<RecordStats>,
    connect: Connect,
    /// Сервер и решение корня с моментом поиска.
    targets: HashMap<PathBuf, (Instant, Result<Arc<Target>, String>)>,
    /// Корни без сервера, о которых уже строка в журнале.
    no_config: HashSet<PathBuf>,
    /// Серверы по адресу.
    servers: HashMap<String, Server>,
    /// Несобранные пачки шагов по `hex16` сессии.
    pending: BTreeMap<String, Pending>,
    /// Суммы расхода по (день, агент, модель, класс).
    usage: BTreeMap<(String, String, String, String), UsageRow>,
    usage_since: Option<Instant>,
    /// Сессии с отказом 409 (решение контроллера M9.1).
    conflicts: HashSet<String>,
    spool: Spool,
    /// Досылка спула не раньше.
    next_resend: Option<Instant>,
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
        connect: Connect,
    ) -> Recorder {
        let spool = Spool::open(paths.spool_dir());
        let now = Instant::now();
        let mut r = Recorder {
            paths,
            home,
            opts,
            stats,
            connect,
            targets: HashMap::new(),
            no_config: HashSet::new(),
            servers: HashMap::new(),
            pending: BTreeMap::new(),
            usage: BTreeMap::new(),
            usage_since: None,
            conflicts: HashSet::new(),
            next_resend: None,
            spool,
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
    /// несобранное отправляется или ложится в спул.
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
            let all: Vec<String> = self.pending.keys().cloned().collect();
            for hex in all {
                self.flush_session(&hex);
            }
            self.flush_usage();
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
                step,
            } => {
                let hex = hex16(&step.agent, &session_id);
                if self.conflicts.contains(&hex) {
                    add(&self.stats.rejected, 1);
                    return;
                }
                let size = serde_json::to_vec(&step).map_or(0, |v| v.len());
                let p = self.pending.entry(hex.clone()).or_insert_with(|| Pending {
                    reg: Arc::clone(&reg),
                    session_id,
                    agent: step.agent.clone(),
                    steps: Vec::new(),
                    sizes: Vec::new(),
                    bytes: 0,
                    since: now,
                });
                p.reg = reg;
                p.steps.push(step);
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

    /// Созревшие пачки (ждут `flush_every`) и досылка спула, если пора.
    fn tick(&mut self, now: Instant) {
        if !self.recording {
            return;
        }
        if self.next_resend.is_some_and(|t| now >= t) {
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

    fn server(&mut self, base: &str) -> &mut Server {
        self.servers.entry(base.to_string()).or_default()
    }

    /// Сервер и решение корня `root` (помнятся [`TARGET_TTL`]).
    fn target(&mut self, root: &Path, now: Instant) -> Result<Arc<Target>, String> {
        if let Some((t, r)) = self.targets.get(root)
            && now.duration_since(*t) < TARGET_TTL
        {
            return r.clone();
        }
        let r = (self.connect)(root).map(Arc::new);
        if r.is_ok() {
            self.no_config.remove(root);
        }
        self.targets.insert(root.to_path_buf(), (now, r.clone()));
        r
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

    /// Сервер `base` ответил: паузы больше нет.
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

    /// Отправка `body` на путь `path` сервера корня `root`: признак сервера, пауза, исход.
    fn post(&mut self, root: &Path, path: &str, body: &Value) -> Sent {
        let now = Instant::now();
        let target = match self.target(root, now) {
            Ok(t) => t,
            Err(why) => {
                if self.no_config.insert(root.to_path_buf()) {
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
        let (paused, known) = {
            let s = self.server(&base);
            let known = s
                .feature
                .filter(|(t, _)| now.duration_since(*t) < FEATURE_TTL)
                .map(|(_, f)| f);
            (s.until.is_some_and(|u| now < u), known)
        };
        if paused {
            return Sent::Retry;
        }
        let feature = match known {
            Some(f) => f,
            None => match target.client.get("/health", &[]).and_then(read_json) {
                Ok(v) => {
                    let f = v["features"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(FEATURE)));
                    self.server(&base).feature = Some((now, f));
                    f
                }
                Err(e) if retryable(&e) => {
                    self.pause(&base, &e, now);
                    return Sent::Retry;
                }
                // ответ сервера без `/health` — сервер без признака
                Err(_) => {
                    self.server(&base).feature = Some((now, false));
                    false
                }
            },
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
            Err(e) => match e.http_status() {
                Some(409) => Sent::Conflict,
                Some(status) if !retryable(&e) => Sent::Final {
                    status,
                    detail: detail_of(&e),
                },
                _ => {
                    self.pause(&base, &e, now);
                    Sent::Retry
                }
            },
        }
    }

    /// Пачка шагов `steps` сессии `session_id` (`hex`) на сервер корня `root`: исход учтён в
    /// счётчиках и журнале. `from_spool` — пачка из спула: сервер не найден — остаток ждёт в
    /// спуле, а не отбрасывается.
    #[allow(clippy::too_many_arguments)]
    fn deliver_steps<S: Serialize>(
        &mut self,
        hex: &str,
        root: &Path,
        agent: &str,
        session_id: &str,
        solution: Option<&str>,
        steps: &[S],
        from_spool: bool,
    ) -> Flow {
        let n = steps.len();
        if self.conflicts.contains(hex) {
            add(&self.stats.rejected, n);
            return Flow::Next;
        }
        let body = json!({"agent": agent, "solution": solution, "steps": steps});
        let path = format!("/sessions/{}/steps", encode_segment(session_id));
        match self.post(root, &path, &body) {
            Sent::Ok(v) => {
                add(&self.stats.sent, n);
                self.steps_reply(hex, &v);
                Flow::Next
            }
            Sent::Retry => Flow::Stop,
            Sent::Final { status, detail } => {
                add(&self.stats.rejected, n);
                log(
                    &self.paths,
                    &format!(
                        "шаги сессии {hex}: сервер отказал {status} ({detail}) — пачка из {n} \
                         отброшена"
                    ),
                );
                self.stats.set_error(format!("HTTP {status}: {detail}"));
                Flow::Next
            }
            Sent::Conflict => {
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
            Sent::NoFeature | Sent::NoConfig => {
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

    /// Пачка расхода на сервер по умолчанию (домашний каталог); `from_spool` — как у
    /// [`Recorder::deliver_steps`].
    fn deliver_usage(&mut self, batch: &UsageBatch, from_spool: bool) -> Flow {
        let n = batch.rows.len();
        let body = serde_json::to_value(batch).unwrap_or(Value::Null);
        let home = self.home.clone();
        let (status, detail) = match self.post(&home, "/usage/models", &body) {
            Sent::Ok(_) => {
                add(&self.stats.sent, n);
                return Flow::Next;
            }
            Sent::Retry => return Flow::Stop,
            Sent::NoConfig if from_spool => return Flow::Stop,
            Sent::NoFeature | Sent::NoConfig => {
                add(&self.stats.dropped, n);
                return Flow::Next;
            }
            Sent::Final { status, detail } => (status, detail),
            Sent::Conflict => (409, String::new()),
        };
        add(&self.stats.rejected, n);
        log(
            &self.paths,
            &format!("расход: сервер отказал {status} ({detail}) — пачка из {n} строк отброшена"),
        );
        self.stats.set_error(format!("HTTP {status}: {detail}"));
        Flow::Next
    }

    /// Пачка шагов сессии `hex`: есть файл спула — дописывается туда (порядок); иначе отправка
    /// частями, повтор — остаток в спул.
    fn flush_session(&mut self, hex: &str) {
        let Some(p) = self.pending.remove(hex) else {
            return;
        };
        if self.spool.has(hex) {
            self.spool_steps(hex, &p.reg, &p.session_id, &p.agent, &p.steps);
            return;
        }
        let root = PathBuf::from(&p.reg.root);
        // решение — регистрации, нет его там — `solution.toml` корня
        let solution = p.reg.solution.clone().or_else(|| {
            self.target(&root, Instant::now())
                .ok()
                .and_then(|t| t.solution.clone())
        });
        for r in chunks(&p.sizes, self.opts.batch_max) {
            let batch = &p.steps[r.clone()];
            let flow = self.deliver_steps(
                hex,
                &root,
                &p.agent,
                &p.session_id,
                solution.as_deref(),
                batch,
                false,
            );
            if flow == Flow::Stop {
                self.spool_steps(hex, &p.reg, &p.session_id, &p.agent, &p.steps[r.start..]);
                return;
            }
        }
    }

    /// Суммы расхода — пачкой с новым `batch_id`; повтор — пачка в спул.
    fn flush_usage(&mut self) {
        self.usage_since = None;
        if self.usage.is_empty() {
            return;
        }
        let batch = UsageBatch {
            rows: std::mem::take(&mut self.usage).into_values().collect(),
            batch_id: Some(zam_core::Id::new().as_uuid().to_string()),
        };
        if self.deliver_usage(&batch, false) == Flow::Stop {
            let t = unix_now();
            let line = serde_json::to_string(&SpoolUsage { t, batch }).unwrap_or_default();
            let rows = line_records(line.as_bytes());
            self.spool_lines(USAGE_STEM, &[line], t, rows);
        }
    }

    /// Шаги `steps` сессии в её файл спула.
    fn spool_steps(
        &mut self,
        hex: &str,
        reg: &Registration,
        session_id: &str,
        agent: &str,
        steps: &[Step],
    ) {
        let t = unix_now();
        let lines: Vec<String> = steps
            .iter()
            .filter_map(|step| {
                serde_json::to_string(&SpoolStepOut {
                    t,
                    session_id,
                    agent,
                    root: &reg.root,
                    solution: reg.solution.as_deref(),
                    step,
                })
                .ok()
            })
            .collect();
        self.spool_lines(hex, &lines, t, steps.len() as u64);
    }

    /// Строки в файл спула `stem` (`records` — записей в них): сверх предела — старейшие
    /// удаляются; сбой записи — запись выключается.
    fn spool_lines(&mut self, stem: &str, lines: &[String], t: u64, records: u64) {
        let now = Instant::now();
        if let Err(e) = self.spool.append(stem, lines, t) {
            self.disable(&e, records);
            return;
        }
        let cut = self.spool.trim(self.opts.spool_max);
        self.note_trim(cut, now);
        self.sync_spool();
        self.reschedule(now);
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
    }

    fn sync_spool(&self) {
        self.stats
            .spool_bytes
            .store(self.spool.total, Ordering::Relaxed);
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

    /// Досылка файла спула шагов `stem` пачками (подряд идущие строки одной сессии и корня);
    /// повтор — остаток остаётся.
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
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = match r.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => {
                    stopped = true;
                    break;
                }
            };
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
        if !stopped {
            if batch.is_empty() || self.resend_batch(&batch) == Flow::Next {
                done = pos;
            }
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
        self.finish_file(stem, done);
    }

    /// Пачка строк спула одной сессии.
    fn resend_batch(&mut self, batch: &[SpoolStepIn]) -> Flow {
        let first = &batch[0];
        let hex = hex16(&first.agent, &first.session_id);
        let steps: Vec<&Step> = batch.iter().map(|s| &s.step).collect();
        let (agent, session_id, root) = (
            first.agent.clone(),
            first.session_id.clone(),
            PathBuf::from(&first.root),
        );
        let solution = first.solution.clone();
        self.deliver_steps(
            &hex,
            &root,
            &agent,
            &session_id,
            solution.as_deref(),
            &steps,
            true,
        )
    }

    /// Досылка спула расхода: пачка на строку с её `batch_id`; старше [`USAGE_KEEP`] —
    /// отбрасывается.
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
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = match r.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(n) => n as u64,
            };
            match serde_json::from_slice::<SpoolUsage>(trim_eol(&line)) {
                Err(_) => bad += 1,
                Ok(u) if now.saturating_sub(u.t) > USAGE_KEEP.as_secs() => {
                    old += 1;
                    add(&self.stats.dropped, u.batch.rows.len());
                }
                Ok(u) => {
                    if self.deliver_usage(&u.batch, true) == Flow::Stop {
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
        self.finish_file(USAGE_STEM, done);
    }

    /// Убрать досланное начало файла спула `stem` (`done` байт); сбой — строка в журнал, файл
    /// прежний (повтор досланного сервер узнаёт: шаги — повторы, расход — по `batch_id`).
    fn finish_file(&mut self, stem: &str, done: u64) {
        if done == 0 {
            return;
        }
        if let Err(e) = self.spool.cut_head(stem, done) {
            log(
                &self.paths,
                &format!("спул {stem}: досланное не убрано ({:?})", e.kind()),
            );
        }
        self.sync_spool();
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
fn clean(s: &str) -> String {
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
    use crate::cmd::proxy::classify::classify_headers;
    use std::io::Read;
    use zam_core::proxy::{ProxyMode, Quota, RequestClass, Usage};

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Принятые заглушкой запросы: метод, путь, тело.
    type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;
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
                    let mut len = 0usize;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = h.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut b = vec![0u8; len];
                    let _ = r.read_exact(&mut b);
                    let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    let reply = {
                        let mut s = seen.lock().unwrap();
                        let n = s.iter().filter(|(_, q, _)| *q == p).count();
                        let out = script(&m, &p, n);
                        s.push((m, p, v));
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

    /// Поток записи с заглушкой `url` (пауза сервера — до 100 мс, пачка — раз в 50 мс).
    fn recorder(
        home: &Path,
        url: &str,
    ) -> (Sender<Record>, JoinHandle<()>, Arc<RecordStats>, ProxyPaths) {
        let paths = ProxyPaths::new(home);
        let stats = Arc::new(RecordStats::default());
        let url = url.to_string();
        let connect: Connect = Box::new(move |_: &Path| {
            let mut client = Client::new(&url, "zam_test_token", None);
            client.set_retry(Retry::Off);
            Ok(Target {
                client,
                solution: None,
            })
        });
        let opts = RecorderOpts {
            flush_every: Duration::from_millis(50),
            backoff_max: Duration::from_millis(100),
            ..RecorderOpts::default()
        };
        let (tx, h) = spawn_with(
            paths.clone(),
            home.to_path_buf(),
            opts,
            Arc::clone(&stats),
            connect,
        );
        (tx, h.unwrap(), stats, paths)
    }

    fn step(seq: u64, prompt: &str) -> Step {
        Step {
            seq,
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

    fn reg(session: &str) -> Arc<Registration> {
        Arc::new(Registration {
            agent: "codex".to_string(),
            session_id: session.to_string(),
            cwd: "/srv/app".to_string(),
            root: "/srv/app".to_string(),
            solution: Some("0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162".to_string()),
            server: None,
            modes: None,
            at: String::new(),
        })
    }

    fn rec(session: &str, seq: u64, prompt: &str) -> Record {
        Record::Step {
            reg: reg(session),
            session_id: session.to_string(),
            step: step(seq, prompt),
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

    fn posts(seen: &Seen, path: &str) -> Vec<Value> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == "POST" && p == path)
            .map(|(_, _, v)| v.clone())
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
                reg, session_id, ..
            } => {
                assert_eq!(session_id, "sess-rec-fx");
                assert_eq!(reg.root, "/srv/app");
            }
            Record::Usage { .. } => panic!("ожидался шаг"),
        }
        assert_eq!(day_of("вчера"), &now_rfc3339()[..10]);
    }

    /// Решение контроллера M9.1: окончательный отказ (422) — без повтора и без спула, `rejected`,
    /// строка в журнал со статусом и `detail` без значений в кавычках и без текстов шага.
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
        tx.send(rec("sess-final-fx", 2, "текст шага fx")).unwrap();
        drop(tx);
        h.join().unwrap();
        let p = posts(&seen, "/api/v1/sessions/sess-final-fx/steps");
        let total: usize = p.iter().map(|v| v["steps"].as_array().unwrap().len()).sum();
        assert_eq!(total, 2, "без повтора: {p:?}");
        assert_eq!(p[0]["solution"], "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162");
        assert!(spool_files(&paths).is_empty(), "{:?}", spool_files(&paths));
        assert_eq!(stats.rejected.load(Ordering::Relaxed), 2);
        assert_eq!(stats.sent.load(Ordering::Relaxed), 0);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        assert!(log.contains("отказал 422"), "{log}");
        assert!(log.contains("steps[0].seq"), "{log}");
        assert!(
            !log.contains("секрет-fx") && !log.contains("текст шага"),
            "{log}"
        );
        assert!(stats.finished.load(Ordering::SeqCst));
    }

    /// Решение контроллера M9.1: 409 закрепляется за сессией — следующие её шаги не уходят,
    /// строка в журнал одна; другая сессия пишется как обычно.
    #[test]
    fn conflict_pins_session() {
        let home = tmp("proxy-record-409");
        let (url, seen) = stub(Arc::new(|_: &str, p: &str, _: usize| {
            if p.starts_with("/api/v1/health") {
                return health();
            }
            if p.contains("sess-409-fx") {
                let detail = "solution: сессия уже принадлежит другому решению";
                return Some((409, json!({"status": 409, "detail": detail}).to_string()));
            }
            Some((
                200,
                r#"{"accepted":1,"duplicates":0,"renumbered":0}"#.to_string(),
            ))
        }));
        let (tx, h, stats, paths) = recorder(&home, &url);
        let a = "/api/v1/sessions/sess-409-fx/steps";
        tx.send(rec("sess-409-fx", 1, "a")).unwrap();
        wait("первый POST", || posts(&seen, a).len() == 1);
        tx.send(rec("sess-409-fx", 2, "a")).unwrap();
        tx.send(rec("sess-409-fx", 3, "a")).unwrap();
        tx.send(rec("sess-ok-fx", 1, "b")).unwrap();
        drop(tx);
        h.join().unwrap();
        assert_eq!(posts(&seen, a).len(), 1);
        assert_eq!(posts(&seen, "/api/v1/sessions/sess-ok-fx/steps").len(), 1);
        assert_eq!(stats.rejected.load(Ordering::Relaxed), 3);
        assert_eq!(stats.sent.load(Ordering::Relaxed), 1);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        let hex = hex16("codex", "sess-409-fx");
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
        assert_eq!(stats.sent.load(Ordering::Relaxed), 1);
        assert_eq!(stats.spool_bytes.load(Ordering::Relaxed), 0);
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
        drop(tx);
        h.join().unwrap();
        assert_eq!(stats.sent.load(Ordering::Relaxed), 2);
        // строка — на пачку (обычно одна пачка из двух шагов)
        let batches = posts(&seen, "/api/v1/sessions/sess-reply-fx/steps").len();
        assert!(batches >= 1);
        let log = std::fs::read_to_string(paths.log()).unwrap();
        let count = |needle: &str| log.lines().filter(|l| l.contains(needle)).count();
        assert_eq!(count("под новыми номерами"), batches, "{log}");
        assert_eq!(
            count("предупреждение: сервер замаскировал секреты"),
            batches,
            "{log}"
        );
        assert!(!log.contains("текст шага"), "{log}");
    }

    /// §8.2: сервер отвечает 503 — шаги в спуле `spool/<hex16>.jsonl`; следующий шаг той же
    /// сессии ложится туда же (порядок); сервер поднялся — спул дослан по порядку и удалён.
    #[test]
    fn spool_then_resend_in_order() {
        let home = tmp("proxy-record-spool");
        let down = Arc::new(AtomicBool::new(true));
        let d2 = Arc::clone(&down);
        let (url, seen) = stub(Arc::new(move |_: &str, p: &str, _: usize| {
            if d2.load(Ordering::SeqCst) {
                return Some((503, r#"{"status":503,"detail":"занят"}"#.to_string()));
            }
            if p.starts_with("/api/v1/health") {
                return health();
            }
            Some((
                200,
                r#"{"accepted":1,"duplicates":0,"renumbered":0}"#.to_string(),
            ))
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
        assert!(stats.spool_bytes.load(Ordering::Relaxed) > 0);
        down.store(false, Ordering::SeqCst);
        wait("досылка", || !file.exists());
        drop(tx);
        h.join().unwrap();
        // пока сервер лежит, `/health` отвечает 503 — шаги не уходят; досланы по порядку
        let path = "/api/v1/sessions/sess-spool-fx/steps";
        let sent: Vec<u64> = posts(&seen, path)
            .into_iter()
            .flat_map(|v| {
                v["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s["seq"].as_u64().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(sent, vec![1, 2]);
        assert_eq!(stats.sent.load(Ordering::Relaxed), 2);
        assert_eq!(stats.spool_bytes.load(Ordering::Relaxed), 0);
        assert!(stats.last_error.lock().unwrap().is_some());
    }

    /// §8.2: спул сверх предела — удаляются старейшие строки (файлы по времени первой строки),
    /// счёт — в записях (у пачки расхода — её строки); остаток не больше предела.
    #[test]
    fn spool_trim_oldest() {
        let home = tmp("proxy-record-trim");
        let mut s = Spool::open(ProxyPaths::new(&home).spool_dir());
        let line = |t: u64, i: usize| format!(r#"{{"t":{t},"i":{i},"pad":"{}"}}"#, "x".repeat(80));
        let old: Vec<String> = (0..3).map(|i| line(100, i)).collect();
        let new: Vec<String> = (3..6).map(|i| line(200, i)).collect();
        s.append("bbbb", &new, 200).unwrap();
        s.append("aaaa", &old, 100).unwrap();
        let usage = serde_json::to_string(&SpoolUsage {
            t: 300,
            batch: UsageBatch {
                rows: vec![usage_row(&step(1, "")), usage_row(&step(2, ""))],
                batch_id: Some("b1".to_string()),
            },
        })
        .unwrap();
        s.append(USAGE_STEM, std::slice::from_ref(&usage), 300)
            .unwrap();
        let line_len = old[0].len() as u64 + 1;
        let max = s.total - 4 * line_len;
        assert_eq!(s.trim(max), 4);
        assert!(s.total <= max);
        assert!(!s.has("aaaa"));
        let rest = std::fs::read_to_string(s.path("bbbb")).unwrap();
        assert_eq!(rest.lines().count(), 2);
        assert!(rest.lines().next().unwrap().contains(r#""i":4"#), "{rest}");
        // остаток: две строки шагов и пачка расхода из двух строк — четыре записи
        assert_eq!(s.trim(0), 4);
        assert!(s.is_empty());
        // оглавление после перезапуска — с диска
        s.append("cccc", &old, 100).unwrap();
        let again = Spool::open(s.dir.clone());
        assert_eq!(again.total, s.total);
        assert_eq!(again.files["cccc"].first_t, 100);
    }

    /// §5.3: расход суммируется по (день, агент, модель, класс); сервер для домашнего каталога не
    /// найден — пачка отброшена (`dropped` — в строках), строка в журнал одна.
    #[test]
    fn usage_aggregated_by_key() {
        let home = tmp("proxy-record-agg");
        let stats = Arc::new(RecordStats::default());
        let connect: Connect = Box::new(|_: &Path| Err("не задан адрес сервера".to_string()));
        let mut r = Recorder::new(
            ProxyPaths::new(&home),
            home.clone(),
            RecorderOpts::default(),
            Arc::clone(&stats),
            connect,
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
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 3);
        let log = std::fs::read_to_string(ProxyPaths::new(&home).log()).unwrap();
        assert_eq!(log.matches("не найден").count(), 1, "{log}");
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
