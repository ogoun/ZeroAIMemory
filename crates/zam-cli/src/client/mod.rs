//! HTTP-клиент REST API (ureq, без tokio): заголовки атрибуции, разбор problem+json
//! (RFC 9457) в [`CliError`] с кодом выхода. Токен нигде не печатается.
//!
//! Версии в заголовках (M8.9 §6.1): каждый запрос несёт `X-Zam-Client: zam/<версия>
//! (<платформа>)` ([`attribute`]; версия — [`client_version`]), `X-Zam-Version` каждого ответа
//! запоминается ([`server_version_seen`]) — по ней хук `session-start` решает, обновлять ли `zam`.
//!
//! **Повторы при сбое сети** (M8.9 T10) — здесь, одним механизмом для хуков, команд и `zam mcp`
//! ([`Client::retrying`], политика — [`retry`]): сбой до отправки запроса (отказ соединения, имя
//! не разрешилось, сеть недоступна; этап попытки знает агент [`wire`]) повторяется у любого
//! запроса; ответ 502, 503, 504 и обрыв уже начатого запроса — только у идемпотентного
//! ([`transient`], [`idempotent`]). Срок не повторяется: время уже ушло. Паузы — по профилю
//! ([`Retry`]): хуки — 200 мс, 500 мс, 1 с, 2 с, 4 с, затем по 4 с, пока после паузы остаётся окно
//! соединения не меньше [`SILENT_MIN`] (с запасом [`retry::PAUSE_SLACK`]); команды — 1, 2, 4, 8,
//! 15 с (около 30 с: столько длится перезапуск сервера при обновлении), при повторе — строка в
//! stderr ([`retry::notice`]). Тело потоком (вложения, импорт) не повторяется: поток уже
//! прочитан.
//!
//! **Доступность сервера** ([`Reach`], модель — [`retry`]): хост, молчащий при соединении в полном
//! окне, и круг повторов из одних сбоев до отправки и ответов 502–504 (служба за прокси) не короче
//! [`ROUND_MIN`] видит наблюдатель — метка недоступности хуков (`cmd::hook::reach`), пауза
//! повторов `zam mcp` ([`Breaker`]). Пока он велит, запрос идёт одной попыткой без повторов.
//!
//! **Соединения из пула.** ureq перед выдачей соединения из пула пробует его неблокирующим
//! чтением (`pool.rs`, `probe_tcp_stream`): закрытое сервером (FIN, RST, лишние байты) в дело не
//! идёт, и после перезапуска сервера запрос открывает новое соединение — отказ до отправки
//! повторяется у любого запроса. Остаётся гонка «сервер закрыл соединение одновременно с
//! передачей» — та же, что и у нового соединения при остановке сервера; отключение пула для
//! неидемпотентных запросов её не убирает, поэтому пул общий.
use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::http::Response;
use ureq::{Body, RequestBuilder};

pub mod retry;
mod wire;

pub use retry::{
    Breaker, Down, NoContact, ROUND_MIN, Reach, Retry, SILENT_MIN, Single, idempotent,
    test_retry_off, transient,
};
use retry::{Round, gateway};

/// Коды выхода `zam` (стабильны: на них опираются агенты).
pub const EXIT_CONFIG: u8 = 1;
pub const EXIT_UNREACHABLE: u8 = 2;
pub const EXIT_TOKEN: u8 = 3;
pub const EXIT_CONFLICT: u8 = 4;
pub const EXIT_NOT_FOUND: u8 = 5;
pub const EXIT_INPUT: u8 = 6;

/// Предел чтения тела ответа в память (JSON заметки до 5 МБ с экранированием, дифф).
const BODY_MAX: u64 = 64 * 1024 * 1024;

/// Тип problem отказа области токена (M8.2 §1.2, сервер с признаком `token_scope`).
pub const TOKEN_SCOPE_PROBLEM: &str = "/problems/token-scope";

/// Совет на отказ области токена (M8.2 §1.4): подключить токен с нужным проектом.
pub const TOKEN_SCOPE_ADVICE: &str = "подключите токен с этим проектом: zam init --token <токен>";

/// Ошибка команды: текст для stderr и код выхода; `problem` — тело problem+json сервера.
#[derive(Debug)]
pub struct CliError {
    pub code: u8,
    pub msg: String,
    pub problem: Option<Value>,
    /// Сетевая ошибка — истёк срок запроса: ответа сервера нет или его тело не дочитано за срок
    /// ([`CliError::is_timeout`]). Поле закрыто: признак ставят только [`net_error`] и
    /// [`body_error`], прочие ошибки строятся через [`CliError::new`] и
    /// [`CliError::with_problem`] — без него.
    timeout: bool,
    /// Транспорт: ответа сервера нет или тело не дочитано — соединение, обрыв, срок
    /// ([`CliError::is_network`]). Ставят только [`net_error`] и [`body_error`].
    network: bool,
    /// Запрос не начат: абсолютный срок клиента вышел до отправки ([`CliError::is_unsent`]).
    unsent: bool,
    /// Запрос не дошёл до сервера — сбой до отправки ([`CliError::no_contact`]). Ставит только
    /// [`net_error_at`].
    contact: Option<NoContact>,
}

impl CliError {
    pub fn new(code: u8, msg: impl Into<String>) -> CliError {
        CliError::with_problem(code, msg, None)
    }

    /// Ошибка по ответу сервера: код выхода, текст и тело problem+json (`problem`).
    pub fn with_problem(code: u8, msg: impl Into<String>, problem: Option<Value>) -> CliError {
        CliError {
            code,
            msg: msg.into(),
            problem,
            timeout: false,
            network: false,
            unsent: false,
            contact: None,
        }
    }

    /// Запрос не начат: абсолютный срок клиента ([`Timeouts::Deadline`]) вышел до отправки. Текст —
    /// [`zam_core::HOOK_BUDGET_SPENT`]: в `hooks.log` это та же причина, что и «клиента нет».
    fn unsent() -> CliError {
        CliError {
            unsent: true,
            ..CliError::new(EXIT_UNREACHABLE, zam_core::HOOK_BUDGET_SPENT)
        }
    }

    pub fn config(msg: impl Into<String>) -> CliError {
        CliError::new(EXIT_CONFIG, msg)
    }

    pub fn input(msg: impl Into<String>) -> CliError {
        CliError::new(EXIT_INPUT, msg)
    }

    /// Отказ области токена (M8.2 §1.2): 403 с типом [`TOKEN_SCOPE_PROBLEM`] — токен не даёт
    /// доступа к проекту, к Knowledge или к подключению новых проектов.
    pub fn is_token_scope(&self) -> bool {
        self.http_status() == Some(403)
            && self
                .problem
                .as_ref()
                .and_then(|p| p.get("type"))
                .and_then(Value::as_str)
                == Some(TOKEN_SCOPE_PROBLEM)
    }

    /// HTTP-статус ответа сервера с ошибкой (`problem.status`); сеть, разбор — `None`.
    pub fn http_status(&self) -> Option<u16> {
        self.problem
            .as_ref()?
            .get("status")?
            .as_u64()
            .and_then(|s| u16::try_from(s).ok())
    }

    /// Запрос оборван сроком клиента (разрешение имени, соединение, ожидание ответа, чтение тела
    /// ответа): сервер не ответил или не дослал ответ вовремя. Отказ соединения, обрыв и ответ
    /// сервера с ошибкой — не срок.
    pub fn is_timeout(&self) -> bool {
        self.timeout
    }

    /// Сбой транспорта: ответа сервера нет (отказ и обрыв соединения, срок) или тело ответа не
    /// дочитано. Ответ сервера с ошибкой, неверный JSON и запрос, не начатый за сроком
    /// ([`CliError::is_unsent`]), — не транспорт.
    pub fn is_network(&self) -> bool {
        self.network
    }

    /// Запрос не начат — абсолютный срок клиента вышел до отправки ([`Timeouts::Deadline`]):
    /// сервер запроса не видел. Это не [`CliError::is_timeout`] (там сервер не ответил вовремя).
    pub fn is_unsent(&self) -> bool {
        self.unsent
    }

    /// Почему запрос не дошёл до сервера (M8.9 T10): сбой до отправки — сервер запроса не видел.
    /// `None` — запрос мог уйти, или это не сбой сети.
    pub fn no_contact(&self) -> Option<NoContact> {
        self.contact
    }

    /// Сбой до отправки запроса (M8.9 T10): отказ соединения, имя не разрешилось, сеть или адрес
    /// недоступны — сервер запроса не видел, повтор безопасен у любого запроса ([`transient`]).
    /// Срок соединения ([`CliError::is_connect_timeout`]) сюда не входит.
    pub fn is_before_send(&self) -> bool {
        matches!(
            self.contact,
            Some(NoContact::Refused | NoContact::Unresolved | NoContact::Unreachable)
        )
    }

    /// Соединение не установилось за срок (M8.9 T10): имя не разрешилось или хост не ответил на
    /// соединение до конца окна попытки. Это и [`CliError::is_timeout`]. Хост молчит — если окно
    /// было не меньше [`SILENT_MIN`].
    pub fn is_connect_timeout(&self) -> bool {
        self.contact == Some(NoContact::Timeout)
    }

    /// Уточнение: «`<ctx>: <текст>`».
    pub fn context(mut self, ctx: impl fmt::Display) -> CliError {
        self.msg = format!("{ctx}: {}", self.msg);
        self
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

/// Профиль таймаутов агента.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeouts {
    /// `zam status`: быстрый ответ о доступности (10 с на всё).
    Probe,
    /// Команды заметок: тело (вложение до 200 МБ) может идти долго, общего предела нет.
    Transfer,
    /// Запись шагов посредника: вся попытка короче срока закрытия `serve` (15 с).
    ProxyRecord,
    /// Хуки агента (§10.3): абсолютный срок — момент, к которому кончаются все запросы клиента
    /// (старт хука + бюджет − резерв). Срок каждого запроса — остаток до этого момента в момент
    /// отправки (весь запрос, включая чтение ответа): последовательные запросы и параллельные
    /// потоки одного клиента делят один срок; без остатка запрос не начинается
    /// ([`CliError::is_unsent`]).
    Deadline(Instant),
    /// `zam mcp`: как `Transfer`, но ответ ждётся до [`MCP_RECV_RESPONSE`] — сервер (`json_response`)
    /// отдаёт заголовки только после конца инструмента.
    Mcp,
    /// `zam export`: заголовки — после снимка пространства (до [`MCP_RECV_RESPONSE`]), тело —
    /// архив любого размера потоком, без общего предела на его приём.
    Download,
}

/// Ожидание ответа `POST /mcp` (ревью задачи 3, m1). Сервер синхронно ждёт инструмент, а
/// своего предела на запрос у него нет; долгие пути — чтение вложения с разбором рабочим
/// процессом (`docs.timeout_ms`, 600 с по умолчанию с M8.9 T11, очередь из `docs.workers` = 2),
/// реранк на CPU и карта кода. 10 мин — один полный срок разбора; дольше — пусть решает
/// тайм-аут инструмента самого агента (M8.9, волна правок стыков, W4: текст сверен с умолчанием
/// сервера; импорт документов командой ждёт по числу файлов — `cmd::docs`).
pub const MCP_RECV_RESPONSE: Duration = Duration::from_secs(10 * 60);

/// Открыта ли в stderr строка хода без перевода строки (`\r`: перенос встроенной памяти): строка
/// повтора сети ([`retry::notice`]) сначала её закрывает — иначе склеилась бы с ней.
static STATUS_LINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Отметить строку хода в stderr открытой (`true`, выведена без перевода строки) или стёртой.
pub fn set_status_line(open: bool) {
    STATUS_LINE.store(open, std::sync::atomic::Ordering::Relaxed);
}

/// Открыта ли строка хода ([`set_status_line`]); её закрыла сторонняя строка — `false`.
pub fn status_line_open() -> bool {
    STATUS_LINE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Перевод строки перед сторонней строкой stderr, если открыта строка хода (она закрывается);
/// иначе пусто.
fn status_line_break() -> &'static str {
    if STATUS_LINE.swap(false, std::sync::atomic::Ordering::Relaxed) {
        "\n"
    } else {
        ""
    }
}

/// Запрос `rb` с ожиданием ответа `wait` вместо профильного; `None` — как есть.
fn waiting<B>(rb: RequestBuilder<B>, wait: Option<Duration>) -> RequestBuilder<B> {
    match wait {
        Some(w) => rb.config().timeout_recv_response(Some(w)).build(),
        None => rb,
    }
}
/// Ожидание ответа на `Expect: 100-continue` при импорте (по умолчанию ureq — 1 с: под нагрузкой
/// тело уходило до ответа сервера).
pub const AWAIT_100: Duration = Duration::from_secs(30);

/// Остаток до абсолютного срока, с которым запрос ещё начинается ([`Timeouts::Deadline`]):
/// меньше — ответа он не дождётся, только выйдет за срок на шаг таймера ОС. Порог — чуть больше
/// шага таймера Windows (15,6 мс): ожидание сокета возвращается с такой точностью и **раньше**
/// срока тоже, так что после запроса, снятого по сроку, остаток бывает от нуля до шага. С порогом
/// 1 мс следующий запрос хука в этот остаток начинался (задача 17d: `GET /file-refs` после
/// `POST /files/changed`, снятого сроком, — лишний запрос к серверу и ещё шаг таймера к выходу).
pub const DEADLINE_MIN: Duration = Duration::from_millis(16);

/// Учёт запросов со сроком ([`Timeouts::Deadline`], M8.7 §2.6): метка запроса
/// ([`request_label`]) и исход «сорван по сроку» (сервер не ответил за срок или запрос не начат
/// за сроком). Один процесс `zam hook` — один хук; счётчик ведёт `cmd::hook::stat`.
static DEADLINE_LOG: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());

/// Забирает учёт запросов со сроком этого процесса ([`DEADLINE_LOG`]).
pub fn take_deadline_log() -> Vec<(String, bool)> {
    std::mem::take(&mut *DEADLINE_LOG.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Метка запроса для учёта срывов (M8.7 §2.6): путь без `/api/v1`, параметров и id сессии
/// (`sessions/{id}`, `sessions/{id}/snapshot`); у `/recall` — событие тела (`recall(prompt)`).
pub fn request_label(path: &str, body: Option<&Value>) -> String {
    let path = path
        .split('?')
        .next()
        .unwrap_or(path)
        .trim_start_matches('/');
    if path == "recall"
        && let Some(ev) = body.and_then(|b| b["event"].as_str())
    {
        return format!("recall({ev})");
    }
    let segs: Vec<&str> = path.split('/').collect();
    match segs.as_slice() {
        ["sessions", _] => "sessions/{id}".to_string(),
        ["sessions", _, rest @ ..] => format!("sessions/{{id}}/{}", rest.join("/")),
        _ => path.to_string(),
    }
}

/// Абсолютный срок профиля ([`Timeouts::Deadline`]); у прочих профилей его нет.
fn deadline_of(t: Timeouts) -> Option<Instant> {
    match t {
        Timeouts::Deadline(at) => Some(at),
        _ => None,
    }
}

/// Срок разрешения имени и соединения у команд, `zam mcp` и загрузок ([`Timeouts::Transfer`],
/// [`Timeouts::Mcp`], [`Timeouts::Download`]; M8.9 T10): сервер в медленной сети или под
/// нагрузкой отвечает на соединение не сразу. У `zam status` ([`Timeouts::Probe`]) —
/// [`PROBE_CONNECT`], у хуков — остаток их срока.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Срок разрешения имени и соединения у `zam status`: быстрый ответ о доступности.
pub const PROBE_CONNECT: Duration = Duration::from_secs(2);

/// Окно соединения профиля `t` без срока клиента ([`Client::window`]).
fn connect_of(t: Timeouts) -> Duration {
    match t {
        Timeouts::Probe => PROBE_CONNECT,
        Timeouts::ProxyRecord => Duration::from_secs(3),
        _ => CONNECT_TIMEOUT,
    }
}

/// Агент ureq профиля `t`, всегда без прокси; этап попытки отмечает [`wire`].
pub fn agent(t: Timeouts) -> ureq::Agent {
    let connect = connect_of(t);
    let mut b = ureq::Agent::config_builder()
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
        .http_status_as_error(false);
    b = match t {
        Timeouts::Probe => b
            .timeout_global(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(5)))
            .timeout_recv_body(Some(Duration::from_secs(5))),
        Timeouts::ProxyRecord => b
            .timeout_global(Some(Duration::from_secs(10)))
            .timeout_send_request(Some(Duration::from_secs(5)))
            .timeout_send_body(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(5)))
            .timeout_recv_body(Some(Duration::from_secs(5))),
        Timeouts::Transfer => b
            .timeout_send_request(Some(Duration::from_secs(30)))
            .timeout_send_body(Some(Duration::from_secs(30 * 60)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_recv_body(Some(Duration::from_secs(5 * 60))),
        Timeouts::Mcp => b
            .timeout_send_request(Some(Duration::from_secs(30)))
            .timeout_send_body(Some(Duration::from_secs(30 * 60)))
            .timeout_recv_response(Some(MCP_RECV_RESPONSE))
            .timeout_recv_body(Some(Duration::from_secs(5 * 60))),
        Timeouts::Download => b
            .timeout_send_request(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(MCP_RECV_RESPONSE))
            .timeout_recv_body(None),
        // срок — у каждого запроса свой, по остатку до момента ([`Client::timed`]); у агента —
        // тот же остаток на случай запроса мимо клиента
        Timeouts::Deadline(at) => {
            let d = at.saturating_duration_since(Instant::now());
            b.timeout_resolve(Some(d))
                .timeout_connect(Some(d))
                .timeout_global(Some(d))
        }
    };
    // с сервером памяти — всегда напрямую (решение владельца 2026-12-05, 0.0.34-m8.9.1): хуки
    // идут в окружении агента, а его прокси (`HTTP(S)_PROXY`, `ALL_PROXY`) — для сети агента, не
    // для сервера памяти. Явный `None` обязателен: умолчание ureq — `Proxy::try_from_env`
    b = b.proxy(None);
    wire::agent(b.build())
}

/// Версия этого `zam` (M8.9 §6.1): `zam_core::version::running` — в отладочной сборке с
/// тестовой подменой (`ZAM_TEST_VERSION`, файл-спутник `<exe>.test-version`, решение R1 этапа).
pub fn client_version() -> &'static str {
    zam_core::version::running(env!("CARGO_PKG_VERSION"))
}

/// Значение `X-Zam-Client` ([`zam_core::version::client_header_value`]); строка, негодная для
/// заголовка HTTP (подмена версии — любой текст), — `None`: заголовок не шлётся, запрос не
/// падает. Строится один раз на процесс.
fn client_header() -> Option<&'static str> {
    static V: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        let v = zam_core::version::client_header_value(client_version());
        ureq::http::HeaderValue::from_str(&v).is_ok().then_some(v)
    })
    .as_deref()
}

/// Заголовки клиента запроса мимо [`Client`] (`zam update`, `zam status`): `X-Zam-Client` и
/// `X-Zam-Machine` (`machine`) — сервер ведёт по ним список клиентов (M8.9 §6.1); без токена.
pub fn attribute<B>(mut rb: RequestBuilder<B>, machine: Option<&str>) -> RequestBuilder<B> {
    if let Some(v) = client_header() {
        rb = rb.header(zam_core::version::CLIENT_HEADER, v);
    }
    if let Some(m) = machine {
        rb = rb.header("X-Zam-Machine", m);
    }
    rb
}

/// Предел длины запоминаемой `X-Zam-Version`, символов (решение контроллера задачи 5 M8.9).
const SERVER_VERSION_MAX: usize = 64;

/// Последняя `X-Zam-Version` ответов этого процесса ([`note_server_version`]).
static SERVER_VERSION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Версия сервера из `X-Zam-Version` последнего ответа этого процесса (M8.9 §6.1, §6.3): ответа
/// с годным заголовком не было — `None`. Значение — как прислал сервер (без пробелов по краям),
/// разбирается `zam_core::version::parse`.
pub fn server_version_seen() -> Option<String> {
    SERVER_VERSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Запоминает `X-Zam-Version` ответа ([`server_version_seen`]); нет заголовка, не UTF-8, длиннее
/// [`SERVER_VERSION_MAX`] символов или не версия (`zam_core::version::parse`) — прежнее значение
/// остаётся.
pub fn note_server_version<B>(resp: &Response<B>) {
    let Some(v) = resp
        .headers()
        .get(zam_core::version::VERSION_HEADER)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .map(str::trim)
    else {
        return;
    };
    if v.chars().count() > SERVER_VERSION_MAX || zam_core::version::parse(v).is_none() {
        return;
    }
    *SERVER_VERSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.to_string());
}

/// Имя машины для `X-Zam-Machine` (финальное ревью M4, M-4): [`zam_core::machine_name`]
/// (`ZAM_MACHINE`, `COMPUTERNAME`, `HOSTNAME`), на Linux без них — `/etc/hostname` (файл, не
/// внешний вызов). Тот же порядок, что у `.mcp.json` (`${ZAM_MACHINE:-}`), когда `ZAM_MACHINE`
/// задана, — команда установки `zam` её задаёт.
pub fn machine_from(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    zam_core::machine_name(get).or_else(os_hostname)
}

/// Имя машины из ОС без переменных окружения: на Linux — `/etc/hostname`.
#[cfg(unix)]
fn os_hostname() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .and_then(|s| s.lines().next().map(str::to_string))
        .and_then(zam_core::valid_machine)
}

#[cfg(not(unix))]
fn os_hostname() -> Option<String> {
    None
}

/// Клиент API одного сервера.
pub struct Client {
    agent: ureq::Agent,
    base: String,
    token: String,
    machine: Option<String>,
    solution: Option<String>,
    session: Option<String>,
    /// Абсолютный срок запросов ([`Timeouts::Deadline`]); прочие профили — `None`.
    deadline: Option<Instant>,
    /// Окно соединения профиля без срока клиента ([`connect_of`]).
    connect: Duration,
    /// Повторы при сбое сети (по профилю, [`Retry::of`]).
    retry: Retry,
    /// Строка в stderr при повторе ([`retry::notice`]): команды — да, хуки и `zam mcp` — нет.
    notice: bool,
    /// Наблюдатель доступности сервера ([`Reach`]); нет — запросы как обычно.
    reach: Option<Arc<dyn Reach>>,
}

/// В Debug токен — только маска.
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base)
            .field("token", &zam_core::mask_token(&self.token))
            .field("machine", &self.machine)
            .field("solution", &self.solution)
            .field("session", &self.session)
            .field("retry", &self.retry)
            .field("reach", &self.reach.is_some())
            .finish()
    }
}

/// Строка в stderr при повторе у профиля `t`: команды заметок и загрузки — да; хуки (их вывод —
/// для агента), `zam mcp` (stdout занят протоколом, сбой — в ответе) и `zam status` — нет.
fn notice_of(t: Timeouts) -> bool {
    matches!(t, Timeouts::Transfer | Timeouts::Download)
}

impl Client {
    /// `base` — без замыкающего `/`; `solution` — GUID для `X-Zam-Solution`.
    pub fn new(base: &str, token: &str, solution: Option<String>) -> Client {
        Client::with_timeouts(base, token, solution, Timeouts::Transfer)
    }

    /// Клиент с профилем таймаутов (`Deadline` — хуки агента).
    pub fn with_timeouts(base: &str, token: &str, solution: Option<String>, t: Timeouts) -> Client {
        Client {
            agent: agent(t),
            base: base.to_string(),
            token: token.to_string(),
            machine: machine_from(|k| std::env::var(k).ok()),
            solution,
            session: None,
            deadline: deadline_of(t),
            connect: connect_of(t),
            retry: Retry::of(t),
            notice: notice_of(t),
            reach: None,
        }
    }

    /// Сменить профиль таймаутов (`zam mcp` — [`Timeouts::Mcp`]); повторы — по новому профилю.
    pub fn set_timeouts(&mut self, t: Timeouts) {
        self.agent = agent(t);
        self.deadline = deadline_of(t);
        self.connect = connect_of(t);
        self.retry = Retry::of(t);
        self.notice = notice_of(t);
    }

    /// Повторы при сбое сети (по умолчанию — по профилю, [`Retry::of`]): процесс `zam hook late`
    /// ведёт свои паузы — [`Retry::Off`].
    pub fn set_retry(&mut self, r: Retry) {
        self.retry = r;
    }

    /// Наблюдатель доступности сервера ([`Reach`]): метка недоступности хуков, пауза повторов
    /// `zam mcp`.
    pub fn set_reach(&mut self, r: Option<Arc<dyn Reach>>) {
        self.reach = r;
    }

    /// Остаток до абсолютного срока клиента ([`Timeouts::Deadline`]): `None` — срока нет (прочие
    /// профили); ноль — срок вышел, запрос не начнётся.
    pub fn deadline_left(&self) -> Option<Duration> {
        self.deadline
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// Окно соединения попытки: остаток срока клиента (хуки) или окно профиля, не больше `cap`
    /// (одна попытка по велению наблюдателя, [`Single::connect_max`]).
    fn window(&self, cap: Option<Duration>) -> Duration {
        let w = self.deadline_left().unwrap_or(self.connect);
        cap.map_or(w, |c| w.min(c))
    }

    /// Сроки попытки с окном соединения `window` ([`Client::window`]). Абсолютный срок клиента:
    /// остаток в момент отправки — на разрешение имени и весь запрос с чтением ответа, окно — на
    /// соединение; остатка нет (меньше [`DEADLINE_MIN`]) — запрос не начинается: ошибка
    /// [`CliError::is_unsent`]. Профили без срока — окно соединения, если оно уже профильного.
    fn timed<B>(
        &self,
        rb: RequestBuilder<B>,
        window: Duration,
    ) -> Result<RequestBuilder<B>, CliError> {
        let Some(left) = self.deadline_left() else {
            return Ok(if window == self.connect {
                rb
            } else {
                rb.config().timeout_connect(Some(window)).build()
            });
        };
        if left < DEADLINE_MIN {
            return Err(CliError::unsent());
        }
        Ok(rb
            .config()
            .timeout_resolve(Some(left))
            .timeout_connect(Some(window.min(left)))
            .timeout_global(Some(left))
            .build())
    }

    /// Сессия агента для `X-Zam-Session` (запись в память учитывается в её `memory_writes`).
    pub fn set_session(&mut self, id: Option<String>) {
        self.session = id;
    }

    /// Адрес сервера (без `/api/v1`).
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Имя машины (`X-Zam-Machine`), если известно.
    pub fn machine(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.base)
    }

    /// Заголовки атрибуции (с `X-Zam-Client`, M8.9 §6.1) и сроки попытки ([`Client::timed`]).
    fn prepare<B>(
        &self,
        rb: RequestBuilder<B>,
        window: Duration,
    ) -> Result<RequestBuilder<B>, CliError> {
        let mut rb = self.timed(rb, window)?;
        rb = rb.header("Authorization", format!("Bearer {}", self.token));
        rb = attribute(rb, self.machine.as_deref());
        if let Some(s) = &self.solution {
            rb = rb.header("X-Zam-Solution", s.as_str());
        }
        if let Some(s) = &self.session {
            rb = rb.header("X-Zam-Session", s.as_str());
        }
        Ok(rb)
    }

    /// Попытка запроса `call` (вызов ureq) с отметкой этапа ([`wire::traced`]): сбой сети —
    /// [`CliError`] с этапом ([`net_error_at`]); версия сервера ответа — в
    /// [`server_version_seen`]. Ответ любого статуса — как есть.
    fn send(
        &self,
        call: impl FnOnce() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Response<Body>, CliError> {
        let (r, stage) = wire::traced(call);
        let resp = r.map_err(|e| net_error_at(&self.base, e, Some(stage)))?;
        note_server_version(&resp);
        Ok(resp)
    }

    /// [`Client::send`] и статус: 2xx и 304 (ответ на `If-None-Match`) → ответ; иначе ошибка с
    /// кодом выхода по статусу.
    fn check(
        &self,
        call: impl FnOnce() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Response<Body>, CliError> {
        let resp = self.send(call)?;
        if resp.status().is_success() || resp.status().as_u16() == 304 {
            return Ok(resp);
        }
        Err(problem(resp))
    }

    /// Учёт запроса клиента со сроком (M8.7 §2.6, [`DEADLINE_LOG`]); прочие профили — ничего.
    /// Запрос с повторами — одна запись с итогом круга.
    fn observe(
        &self,
        path: &str,
        body: Option<&Value>,
        r: Result<Response<Body>, CliError>,
    ) -> Result<Response<Body>, CliError> {
        if self.deadline.is_some() {
            let missed = matches!(&r, Err(e) if e.is_timeout() || e.is_unsent());
            DEADLINE_LOG
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((request_label(path, body), missed));
        }
        r
    }

    /// Запрос с повторами при сбое сети (M8.9 T10, модель — [`retry`]): `attempt` — одна попытка
    /// с окном соединения из аргумента; `idempotent` — повтор и после отправки ([`transient`]).
    /// Ответ 502–504 без ошибки (`zam mcp` разбирает любой статус сам) повторяется, как ошибка с
    /// таким статусом. Повтор, которому окна не хватит отличить отказ от молчания (меньше
    /// [`SILENT_MIN`]), не начинается: итог — исход прежней попытки (паузы хуков такой повтор и
    /// не планируют, [`Retry::pause`]). Наблюдатель ([`Reach`]) велит одну попытку без повторов —
    /// так и идёт, и недоступность она не отмечает; иначе ему — исходы ([`Client::note_reach`],
    /// [`Client::round_end`]). Команды при повторе пишут строку в stderr ([`retry::notice`]).
    fn retrying(
        &self,
        idempotent: bool,
        mut attempt: impl FnMut(Duration) -> Result<Response<Body>, CliError>,
    ) -> Result<Response<Body>, CliError> {
        let one = self.reach.as_ref().and_then(|r| r.single());
        let single = one.is_some();
        let cap = one.and_then(|s| s.connect_max);
        let retry = if single { Retry::Off } else { self.retry };
        let mut round = Round::new();
        let mut prev: Option<Result<Response<Body>, CliError>> = None;
        let mut n = 0;
        loop {
            let window = self.window(cap);
            if let Some(p) = prev.take()
                && window < SILENT_MIN
            {
                return self.round_end(p, single, &round);
            }
            let r = attempt(window);
            let again = match &r {
                Ok(resp) => idempotent && gateway(resp.status().as_u16()),
                Err(e) => transient(e, idempotent),
            };
            round.add(&r);
            self.note_reach(&r, window, single);
            if !again {
                return self.round_end(r, single, &round);
            }
            let Some(p) = retry.pause(n, self.deadline_left()) else {
                return self.round_end(r, single, &round);
            };
            if self.notice {
                let cause = match &r {
                    Ok(resp) => format!("HTTP {}", resp.status().as_u16()),
                    Err(e) => retry::cause(e),
                };
                eprintln!("{}{}", status_line_break(), retry::notice(&cause, p));
            }
            std::thread::sleep(p);
            n += 1;
            prev = Some(r);
        }
    }

    /// Исход попытки с окном соединения `window` — наблюдателю ([`Reach`]): ответ сервера (кроме
    /// 502–504) — `reached`; соединение не установилось за окно не меньше [`SILENT_MIN`] — хост
    /// молчит (`unreachable`). Под велением одной попытки (`single`) — только `reached`.
    fn note_reach(&self, r: &Result<Response<Body>, CliError>, window: Duration, single: bool) {
        let Some(x) = &self.reach else {
            return;
        };
        match r {
            Ok(resp) if !gateway(resp.status().as_u16()) => x.reached(),
            Err(e) if e.http_status().is_some_and(|s| !gateway(s)) => x.reached(),
            Err(e) if !single && e.is_connect_timeout() && window >= SILENT_MIN => {
                x.unreachable(Down {
                    why: NoContact::Timeout,
                    after: window,
                });
            }
            _ => {}
        }
    }

    /// Итог круга повторов `r`: каждая попытка круга `round` — сбой до отправки или ответ 502–504,
    /// и круг длился не меньше [`ROUND_MIN`] — служба недоступна (`unreachable`; причина —
    /// [`Round::why`]). Под велением одной попытки (`single`) — ничего.
    fn round_end(
        &self,
        r: Result<Response<Body>, CliError>,
        single: bool,
        round: &Round,
    ) -> Result<Response<Body>, CliError> {
        if let Some(x) = &self.reach
            && !single
            && let Some(why) = round.why(&r)
            && round.t0.elapsed() >= ROUND_MIN
        {
            x.unreachable(Down {
                why,
                after: round.t0.elapsed(),
            });
        }
        r
    }

    /// GET `/api/v1{path}` с параметрами запроса (кодируются ureq).
    pub fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response<Body>, CliError> {
        self.get_with(path, query, &[])
    }

    /// GET с дополнительными заголовками (`If-None-Match`): 304 — тоже ответ, а не ошибка.
    pub fn get_with(
        &self,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let r = self.retrying(idempotent("GET", path, None, headers), |w| {
            let mut rb = self.prepare(self.agent.get(&self.url(path)), w)?;
            for (k, v) in query {
                rb = rb.query(*k, *v);
            }
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(|| rb.call())
        });
        self.observe(path, None, r)
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        self.post_json_with(path, body, &[])
    }

    /// POST JSON с дополнительными заголовками (`Idempotency-Key`, `X-Zam-Area`).
    pub fn post_json_with(
        &self,
        path: &str,
        body: &Value,
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let idem = idempotent("POST", path, Some(body), headers);
        let text = body.to_string();
        let r = self.retrying(idem, |w| {
            let mut rb = self.prepare(self.agent.post(&self.url(path)), w)?;
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(body), r)
    }

    /// POST JSON, тело которого строится заново в каждой попытке (`body` зовётся перед каждой
    /// отправкой): поле, зависящее от остатка срока клиента (`timeout_ms` хука, M8.9, волна правок
    /// стыков, W1), у повтора — по остатку перед ним, а не перед первой попыткой. Повторяемость
    /// ([`idempotent`]) и строка учёта — по телу на момент вызова.
    pub fn post_json_each(
        &self,
        path: &str,
        body: impl Fn() -> Value,
    ) -> Result<Response<Body>, CliError> {
        let first = body();
        let idem = idempotent("POST", path, Some(&first), &[]);
        let r = self.retrying(idem, |w| {
            let text = body().to_string();
            let rb = self.prepare(self.agent.post(&self.url(path)), w)?;
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(&first), r)
    }

    /// DELETE `/api/v1{path}`.
    pub fn delete(&self, path: &str) -> Result<Response<Body>, CliError> {
        let r = self.retrying(idempotent("DELETE", path, None, &[]), |w| {
            let rb = self.prepare(self.agent.delete(&self.url(path)), w)?;
            self.check(|| rb.call())
        });
        self.observe(path, None, r)
    }

    /// DELETE `/api/v1{path}` с телом JSON (причина снятия пробы `DELETE /check/probes/{id}
    /// {reason}`, M7.4): у DELETE тело в ureq — только явно (`force_send_body`).
    pub fn delete_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let text = body.to_string();
        self.retrying(idempotent("DELETE", path, Some(body), &[]), |w| {
            let rb = self.prepare(self.agent.delete(&self.url(path)), w)?;
            self.check(|| {
                rb.force_send_body()
                    .content_type("application/json")
                    .send(text.as_bytes())
            })
        })
    }

    /// PATCH JSON без `If-Match`.
    pub fn patch_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let idem = idempotent("PATCH", path, Some(body), &[]);
        let text = body.to_string();
        let r = self.retrying(idem, |w| {
            let rb = self.prepare(self.agent.patch(&self.url(path)), w)?;
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(body), r)
    }

    /// PATCH JSON с `If-Match: "<rev>"`: после отправки не повторяется ([`idempotent`]).
    pub fn patch_json_if(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let tag = format!("\"{if_match}\"");
        let headers = [("If-Match", tag.as_str())];
        let idem = idempotent("PATCH", path, Some(body), &headers);
        let text = body.to_string();
        self.retrying(idem, |w| {
            let rb = self
                .prepare(self.agent.patch(&self.url(path)), w)?
                .header("If-Match", tag.as_str());
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        })
    }

    /// PUT с `If-Match: "<rev>"`: после отправки не повторяется ([`idempotent`]).
    pub fn put_json(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let tag = format!("\"{if_match}\"");
        let headers = [("If-Match", tag.as_str())];
        let idem = idempotent("PUT", path, Some(body), &headers);
        let text = body.to_string();
        self.retrying(idem, |w| {
            let rb = self
                .prepare(self.agent.put(&self.url(path)), w)?
                .header("If-Match", tag.as_str());
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        })
    }

    /// PUT JSON без `If-Match` (готовое тело: размер пачки считает вызывающий).
    pub fn put_json_body(&self, path: &str, body: Vec<u8>) -> Result<Response<Body>, CliError> {
        let r = self.retrying(idempotent("PUT", path, None, &[]), |w| {
            let rb = self.prepare(self.agent.put(&self.url(path)), w)?;
            self.check(|| rb.content_type("application/json").send(&body[..]))
        });
        self.observe(path, None, r)
    }

    /// POST тела потоком известной длины (`Content-Length`, без chunked). Без повторов: поток
    /// тела читает первая попытка.
    pub fn send_multipart(
        &self,
        path: &str,
        content_type: &str,
        len: u64,
        reader: impl Read + 'static,
    ) -> Result<Response<Body>, CliError> {
        self.send_multipart_with(path, content_type, len, reader, &[])
    }

    /// POST тела импорта: `.zip` — `len` (`Content-Length`), каталог — потоком (chunked, архив
    /// собирается на лету) с оценкой объёма `expected` (`X-Zam-Expected-Bytes`: резерв места и
    /// предел тела на сервере). `Expect: 100-continue`: ureq читает ответ сервера только после
    /// всего тела, а так отказ до приёма (413, 503, 507, 404 старого сервера) приходит до тела —
    /// тело не уходит, и ответ не теряется в обрыве записи. Ответ ждётся до [`AWAIT_100`];
    /// сервер (прокси) молчит дольше — тело уходит как обычно. `Connection: close`: ureq 3.4.2
    /// дочитывает ранний ответ на `Expect` только до закрытия соединения сервером (после
    /// Await100 ждёт новых данных), а прокси с keep-alive, ответивший до тела, держал бы CLI до
    /// срока ответа (10 мин); с `Connection: close` сервер обязан закрыть соединение после
    /// ответа (RFC 9112 §9.6). Без повторов: поток тела читает первая попытка.
    pub fn send_import(
        &self,
        path: &str,
        content_type: &str,
        len: Option<u64>,
        expected: Option<u64>,
        reader: impl Read + 'static,
    ) -> Result<Response<Body>, CliError> {
        let mut rb = self
            .prepare(self.agent.post(&self.url(path)), self.window(None))?
            .header("Content-Type", content_type)
            .header("Expect", "100-continue")
            .header("Connection", "close");
        if let Some(n) = len {
            rb = rb.header("Content-Length", n.to_string());
        }
        if let Some(n) = expected {
            rb = rb.header("X-Zam-Expected-Bytes", n.to_string());
        }
        let rb = rb.config().timeout_await_100(Some(AWAIT_100)).build();
        self.check(|| rb.send(ureq::SendBody::from_owned_reader(reader)))
    }

    /// POST тела потоком с дополнительными заголовками (`Idempotency-Key`). Без повторов: поток
    /// тела читает первая попытка.
    pub fn send_multipart_with(
        &self,
        path: &str,
        content_type: &str,
        len: u64,
        reader: impl Read + 'static,
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        self.multipart(path, content_type, len, reader, headers, None)
    }

    /// [`Client::send_multipart`] с ожиданием ответа `wait` вместо профильного (60 с у команд):
    /// сервер отвечает после синхронной работы над телом — разбор документов у
    /// `zam docs import` до `[docs] timeout_ms` на файл (M8.9, волна правок стыков, W4).
    pub fn send_multipart_waiting(
        &self,
        path: &str,
        content_type: &str,
        len: u64,
        reader: impl Read + 'static,
        wait: Duration,
    ) -> Result<Response<Body>, CliError> {
        self.multipart(path, content_type, len, reader, &[], Some(wait))
    }

    /// POST multipart: `wait` — ожидание ответа вместо профильного.
    fn multipart(
        &self,
        path: &str,
        content_type: &str,
        len: u64,
        reader: impl Read + 'static,
        headers: &[(&str, &str)],
        wait: Option<Duration>,
    ) -> Result<Response<Body>, CliError> {
        let mut rb = self
            .prepare(self.agent.post(&self.url(path)), self.window(None))?
            .header("Content-Type", content_type)
            .header("Content-Length", len.to_string());
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        let rb = waiting(rb, wait);
        self.check(|| rb.send(ureq::SendBody::from_owned_reader(reader)))
    }

    /// [`Client::post_json`] с ожиданием ответа `wait` вместо профильного (W4: `commit` импорта
    /// документов пишет заметки и исходники всех файлов до ответа).
    pub fn post_json_waiting(
        &self,
        path: &str,
        body: &Value,
        wait: Duration,
    ) -> Result<Response<Body>, CliError> {
        let idem = idempotent("POST", path, Some(body), &[]);
        let text = body.to_string();
        let r = self.retrying(idem, |w| {
            let rb = waiting(
                self.prepare(self.agent.post(&self.url(path)), w)?,
                Some(wait),
            );
            self.check(|| rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(body), r)
    }

    /// POST сообщения JSON-RPC на `{base}/mcp` (stdio-прокси `zam mcp`, §13.2): ответ любого
    /// статуса — разбирает вызывающий; ошибка — только сетевая. Повторы — как у прочих запросов
    /// ([`Client::retrying`]); идемпотентность — общим правилом ([`idempotent`]): заголовок
    /// `Idempotency-Key` или ключ идемпотентности в аргументах вызова инструмента
    /// (`params.arguments.idempotency_key`).
    pub fn post_mcp(
        &self,
        body: &[u8],
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let msg = serde_json::from_slice::<Value>(body).ok();
        let args = msg.as_ref().map(|m| &m["params"]["arguments"]);
        let idem = idempotent("POST", "/mcp", args, headers);
        self.retrying(idem, |w| {
            let mut rb = self
                .prepare(self.agent.post(&format!("{}/mcp", self.base)), w)?
                .header("Accept", "application/json, text/event-stream");
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.send(|| rb.content_type("application/json").send(body))
        })
    }
}

/// Ответ с ошибкой → [`CliError`]: текст из `detail` problem+json.
fn problem(resp: Response<Body>) -> CliError {
    problem_in(resp, crate::cli_help::russian())
}

// Keep server-owned fields and status codes independent of the display language.
fn problem_in(mut resp: Response<Body>, ru: bool) -> CliError {
    let status = resp.status().as_u16();
    // занято, слишком велико, мало места: когда повторить — из `Retry-After`
    let retry = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(|v| crate::cmd::localized!(ru, ", retry in {} s", "; повторите через {} с", v.trim()))
        .unwrap_or_default();
    // ответ сервера памяти — problem+json (RFC 9457); иной 401 — от промежуточного узла
    let problem_json = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("application/problem+json")
        });
    let text = resp
        .body_mut()
        .with_config()
        .limit(BODY_MAX)
        .read_to_string()
        .unwrap_or_default();
    let mut v: Option<Value> = serde_json::from_str(&text).ok();
    let detail = v
        .as_ref()
        .and_then(|v| v.get("detail"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| text.chars().take(200).collect());
    let code = match status {
        401 | 403 => EXIT_TOKEN,
        404 => EXIT_NOT_FOUND,
        409 | 412 | 428 => EXIT_CONFLICT,
        400 | 413 | 415 | 422 => EXIT_INPUT,
        _ => EXIT_UNREACHABLE,
    };
    let scope = status == 403
        && v.as_ref()
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            == Some(TOKEN_SCOPE_PROBLEM);
    let msg = match status {
        401 => unauthorized_text(ru, problem_json, v.as_ref()),
        // область токена (M8.2 §1.4): что не так — `detail` сервера, что делать — совет
        403 if scope => crate::cmd::localized!(
            ru,
            "{detail}. Connect a token for this project with zam init --token <token> (HTTP 403)",
            "{detail}; {TOKEN_SCOPE_ADVICE} (HTTP 403)"
        ),
        _ => format!("{detail} (HTTP {status}{retry})"),
    };
    // статус — всегда в `problem` ([`CliError::http_status`]): у тела не problem+json тоже
    match v.as_mut() {
        Some(Value::Object(o)) => {
            o.entry("status").or_insert(Value::from(status));
        }
        _ => v = Some(serde_json::json!({ "status": status })),
    }
    CliError::with_problem(code, msg, v)
}

/// Текст 401 (M8.10 §17.6б п. 7): ответ сервера памяти (`application/problem+json`, тело `p`) —
/// токен не принят, с текстом сервера; иной 401 — не от сервера памяти (прокси, шлюз): проверить
/// адрес. Текст сервера — `detail` problem, без него — `title`: у 401 сервера `title` — фраза
/// статуса «Unauthorized», пояснение — в `detail`, как у прочих отказов **[решение исполнителя
/// M8.10]**.
fn unauthorized_text(ru: bool, problem_json: bool, p: Option<&Value>) -> String {
    if !problem_json {
        return crate::cmd::localized!(
            ru,
            "The 401 response may have come from an intermediary. Check the memory server address.",
            "ответ 401 не от сервера памяти (промежуточный узел?) — проверьте адрес сервера"
        );
    }
    let field = |k: &str| p.and_then(|p| p.get(k)).and_then(Value::as_str);
    let said = field("detail")
        .or_else(|| field("title"))
        .unwrap_or("Unauthorized");
    crate::cmd::localized!(
        ru,
        "Memory server rejected the token: {said}. Check the token with zam status.",
        "сервер памяти не принял токен: {said}; проверьте токен — zam status"
    )
}

/// Сетевая ошибка запроса к серверу `base` (ответа нет) мимо [`Client`]: этап попытки неизвестен
/// ([`net_error_at`]).
pub fn net_error(base: &str, e: ureq::Error) -> CliError {
    net_error_at(base, e, None)
}

/// Сетевая ошибка запроса к серверу `base` на этапе попытки `stage` ([`wire`]; `None` —
/// неизвестен): «сервер … недоступен» с кодом [`EXIT_UNREACHABLE`]. Срок клиента — по типу
/// ошибки, а не по её тексту ([`timed_out`], [`CliError::is_timeout`]); сбой до отправки — по
/// этапу и виду ошибки ([`retry::no_contact`]).
fn net_error_at(base: &str, e: ureq::Error, stage: Option<wire::Stage>) -> CliError {
    CliError {
        code: EXIT_UNREACHABLE,
        msg: crate::cmd::localized!(
            crate::cli_help::russian(),
            "Server {base} unavailable: {e}",
            "сервер {base} недоступен: {e}"
        ),
        problem: None,
        timeout: timed_out(&e),
        network: true,
        unsent: false,
        contact: retry::no_contact(&e, stage),
    }
}

/// Тело ответа не дочитано: ввод-вывод сокета и срок — транспорт ([`CliError::is_network`],
/// срок — [`CliError::is_timeout`]); предел размера и неверный UTF-8 — нет.
fn body_error(e: ureq::Error) -> CliError {
    let timeout = timed_out(&e);
    CliError {
        network: timeout || matches!(e, ureq::Error::Io(_)),
        timeout,
        ..CliError::new(
            EXIT_UNREACHABLE,
            crate::cmd::localized!(
                crate::cli_help::russian(),
                "Could not read the response: {e}",
                "чтение ответа: {e}"
            ),
        )
    }
}

/// Ошибка клиента — истёкший срок: `Timeout` ureq или ввод-вывод сокета с `TimedOut` либо
/// `WouldBlock`. Срок чтения и записи сокета (`SO_RCVTIMEO`/`SO_SNDTIMEO`) Windows отдаёт как
/// `TimedOut`, unix — как `WouldBlock` (`EAGAIN`); сокеты клиента блокирующие, поэтому
/// `WouldBlock` у них бывает только по сроку. ureq сам сводит его к `Timeout`, но не на каждом
/// пути (ошибка ввода-вывода из чтения тела приходит как `Io`).
fn timed_out(e: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match e {
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(io) => matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
        _ => false,
    }
}

/// Тело ответа как JSON.
pub fn read_json(mut resp: Response<Body>) -> Result<Value, CliError> {
    let text = read_text_mut(&mut resp)?;
    serde_json::from_str(&text).map_err(|e| {
        CliError::new(
            EXIT_UNREACHABLE,
            crate::cmd::localized!(
                crate::cli_help::russian(),
                "Expected JSON from the server: {e}",
                "ответ сервера не JSON: {e}"
            ),
        )
    })
}

/// Тело ответа как текст UTF-8.
pub fn read_text(mut resp: Response<Body>) -> Result<String, CliError> {
    read_text_mut(&mut resp)
}

fn read_text_mut(resp: &mut Response<Body>) -> Result<String, CliError> {
    resp.body_mut()
        .with_config()
        .limit(BODY_MAX)
        .read_to_string()
        .map_err(body_error)
}

/// Тело ответа потоком (без предела: заметка до 5 МБ, сервер свой).
pub fn into_reader(resp: Response<Body>) -> impl Read {
    resp.into_body().into_reader()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тесты, которые забирают учёт запросов со сроком ([`take_deadline_log`]), — по одному:
    /// учёт общий на процесс, и параллельный тест забрал бы чужую запись (раунд правок 2: так
    /// упал `deadline_requests_labeled_and_logged` рядом с `retry_without_full_window_…`).
    static DEADLINE_LOG_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn deadline_log_test() -> std::sync::MutexGuard<'static, ()> {
        DEADLINE_LOG_TESTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// M8.7 §2.6: метка запроса — путь без id сессии и параметров, у `/recall` — событие; учёт
    /// — только у клиента со сроком; запрос, не начатый за сроком, — срыв.
    #[test]
    fn deadline_requests_labeled_and_logged() {
        use serde_json::json;
        let _g = deadline_log_test();
        assert_eq!(
            request_label("/recall", Some(&json!({"event": "prompt"}))),
            "recall(prompt)"
        );
        assert_eq!(request_label("/recall", None), "recall");
        assert_eq!(request_label("/sessions/abc-1", None), "sessions/{id}");
        assert_eq!(
            request_label("/sessions/abc-1/snapshot", None),
            "sessions/{id}/snapshot"
        );
        assert_eq!(request_label("/files/changed", None), "files/changed");
        assert_eq!(request_label("/triggers?x=1", None), "triggers");
        let _ = take_deadline_log();
        let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        let c = Client::with_timeouts("http://127.0.0.1:9", "t", None, Timeouts::Deadline(past));
        let _ = c.post_json("/recall", &json!({"event": "session_start"}));
        let log = take_deadline_log();
        assert!(
            log.contains(&("recall(session_start)".to_string(), true)),
            "{log:?}"
        );
        // клиент без срока — без учёта (без повторов: закрытый порт)
        let mut c = Client::new("http://127.0.0.1:9", "t", None);
        c.set_retry(Retry::Off);
        let _ = c.get("/no-deadline-probe", &[]);
        assert!(
            !take_deadline_log()
                .iter()
                .any(|(l, _)| l == "no-deadline-probe"),
            "учёт — только клиента со сроком"
        );
    }

    /// m1: `zam mcp` ждёт ответа инструмента до 10 мин, команды заметок — по-прежнему 60 с.
    #[test]
    fn mcp_profile_waits_long_for_response() {
        let t = |p| agent(p).config().timeouts();
        assert_eq!(t(Timeouts::Mcp).recv_response, Some(MCP_RECV_RESPONSE));
        assert!(MCP_RECV_RESPONSE >= Duration::from_secs(10 * 60));
        assert_eq!(
            t(Timeouts::Transfer).recv_response,
            Some(Duration::from_secs(60))
        );
        let mut c = Client::new("http://127.0.0.1:1", "t", None);
        c.set_timeouts(Timeouts::Mcp);
        assert_eq!(
            c.agent.config().timeouts().recv_response,
            Some(MCP_RECV_RESPONSE)
        );
    }

    /// Запись посредника завершает попытку до 15-секундного ожидания закрытия `serve`.
    #[test]
    fn proxy_record_profile_shorter_than_shutdown_wait() {
        let t = agent(Timeouts::ProxyRecord).config().timeouts();
        assert_eq!(t.global, Some(Duration::from_secs(10)));
        assert_eq!(t.connect, Some(Duration::from_secs(3)));
        assert_eq!(t.recv_response, Some(Duration::from_secs(5)));
        assert_eq!(Retry::of(Timeouts::ProxyRecord), Retry::Off);
    }

    /// Повторное ревью 76458e3 (17b), I1: срок клиента — типизированный признак ошибки.
    /// Сервер принял соединение и молчит — `is_timeout()`; отказ соединения — нет.
    #[test]
    fn timeout_is_typed_not_parsed_from_text() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_millis(50)),
        );
        let e = c.put_json_body("/x", b"{}".to_vec()).unwrap_err();
        assert!(e.is_timeout(), "{e}");
        assert_eq!(e.code, EXIT_UNREACHABLE);
        assert_eq!(e.http_status(), None);
        drop(silent);

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let mut c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_secs(30)),
        );
        // отказ повторялся бы весь срок (M8.9 T10) — здесь проверяется только вид ошибки
        c.set_retry(Retry::Off);
        let e = c.put_json_body("/x", b"{}".to_vec()).unwrap_err();
        assert!(!e.is_timeout(), "{e}");
        assert!(e.is_before_send() && !e.is_connect_timeout(), "{e}");
        assert_eq!(e.code, EXIT_UNREACHABLE);
    }

    /// Третье ревью 599c933 (17b), M2: срок сокета на unix приходит как `WouldBlock`; отказ и
    /// обрыв соединения — не срок.
    #[test]
    fn socket_timeout_kinds_are_timeouts() {
        use std::io::{Error, ErrorKind};
        let io = |k: ErrorKind| ureq::Error::Io(Error::from(k));
        assert!(timed_out(&io(ErrorKind::TimedOut)));
        assert!(timed_out(&io(ErrorKind::WouldBlock)));
        assert!(!timed_out(&io(ErrorKind::ConnectionRefused)));
        assert!(!timed_out(&io(ErrorKind::ConnectionReset)));
        assert!(net_error("http://x", io(ErrorKind::WouldBlock)).is_timeout());
        assert!(!net_error("http://x", io(ErrorKind::ConnectionReset)).is_timeout());
        assert!(!CliError::new(EXIT_UNREACHABLE, "timeout: global").is_timeout());
        assert!(!CliError::with_problem(EXIT_CONFLICT, "x", None).is_timeout());
    }

    /// M7.1, задача 7: признак транспорта — у отказа и обрыва соединения, срока и недочитанного
    /// тела; не у ответа сервера с ошибкой, неверного JSON и запроса, не начатого за сроком.
    #[test]
    fn network_flag_marks_transport_only() {
        use std::io::{Error, ErrorKind};
        let io = |k: ErrorKind| ureq::Error::Io(Error::from(k));
        assert!(net_error("http://x", io(ErrorKind::ConnectionRefused)).is_network());
        assert!(net_error("http://x", io(ErrorKind::TimedOut)).is_network());
        let cut = body_error(io(ErrorKind::ConnectionReset));
        assert!(cut.is_network() && !cut.is_timeout(), "{cut}");
        let slow = body_error(io(ErrorKind::TimedOut));
        assert!(slow.is_network() && slow.is_timeout(), "{slow}");
        let status = Some(serde_json::json!({"status": 500}));
        assert!(!CliError::with_problem(EXIT_UNREACHABLE, "x (HTTP 500)", status).is_network());
        assert!(!CliError::new(EXIT_UNREACHABLE, "ответ сервера не JSON").is_network());
        assert!(!CliError::unsent().is_network());
    }

    /// M8.10 §17.6б п. 7: 401 сервера памяти (`application/problem+json`) — «сервер памяти не
    /// принял токен: <текст сервера>; проверьте токен — zam status»; 401 не problem+json
    /// (промежуточный узел, страница HTML) — «ответ 401 не от сервера памяти …». Код — прежний
    /// `EXIT_TOKEN`, статус — в `problem`.
    #[test]
    fn client_401_foreign_vs_server_text() {
        let resp = |ct: &str, body: &str| {
            ureq::http::Response::builder()
                .status(401)
                .header("content-type", ct)
                .body(ureq::Body::builder().mime_type(ct).data(body))
                .unwrap()
        };
        let problem = |response| problem_in(response, true);
        let server = problem(resp(
            "application/problem+json",
            r#"{"type":"about:blank","title":"Unauthorized","status":401,"detail":"требуется аутентификация"}"#,
        ));
        assert_eq!(
            server.msg,
            "сервер памяти не принял токен: требуется аутентификация; проверьте токен — zam status"
        );
        assert_eq!(server.code, EXIT_TOKEN);
        assert_eq!(server.http_status(), Some(401));
        // problem+json без `detail` — `title`
        let titled = problem(resp(
            "application/problem+json",
            r#"{"type":"about:blank","title":"Unauthorized","status":401}"#,
        ));
        assert_eq!(
            titled.msg,
            "сервер памяти не принял токен: Unauthorized; проверьте токен — zam status"
        );
        let foreign = problem(resp(
            "text/html; charset=utf-8",
            "<html><body>401 Authorization Required</body></html>",
        ));
        assert_eq!(
            foreign.msg,
            "ответ 401 не от сервера памяти (промежуточный узел?) — проверьте адрес сервера"
        );
        assert_eq!(foreign.code, EXIT_TOKEN);
        assert_eq!(foreign.http_status(), Some(401));
        let english = problem_in(
            resp(
                "application/problem+json",
                r#"{"type":"about:blank","title":"Unauthorized","status":401,"detail":"требуется аутентификация"}"#,
            ),
            false,
        );
        assert_eq!(english.code, server.code);
        assert_eq!(english.problem, server.problem);
        assert_eq!(
            english.msg,
            "Memory server rejected the token: требуется аутентификация. Check the token with zam status."
        );
        let gateway = problem_in(resp("text/html", "<p>gateway response</p>"), false);
        assert_eq!(gateway.code, EXIT_TOKEN);
        assert!(gateway.msg.contains("intermediary"));
        assert!(!gateway.msg.contains("gateway response"));
    }

    #[test]
    fn client_project_scope_and_retry_preserve_server_problem() {
        for status in [403, 429] {
            let response = || {
                let data =
                    serde_json::json!({"type": TOKEN_SCOPE_PROBLEM, "detail": "Текст сервера"});
                ureq::http::Response::builder()
                    .status(status)
                    .header("content-type", "application/problem+json")
                    .header("retry-after", "7")
                    .body(ureq::Body::builder().data(data.to_string()))
                    .unwrap()
            };
            let english = problem_in(response(), false);
            let russian = problem_in(response(), true);
            assert_eq!(english.code, russian.code);
            assert_eq!(english.problem, russian.problem);
            assert_eq!(english.http_status(), Some(status));
            assert!(english.msg.starts_with("Текст сервера"));
            if status == 403 {
                assert!(english.msg.contains("zam init --token <token>"));
                assert!(russian.msg.contains(TOKEN_SCOPE_ADVICE));
            } else {
                assert!(english.msg.contains("retry in 7 s"));
                assert!(russian.msg.contains("повторите через 7 с"));
            }
        }
    }

    /// Задача 17b-http: срок клиента хуков — абсолютный, один на все запросы. Сервер принял
    /// соединение и молчит: первый запрос оборван сроком, второй (тем же клиентом, срок вышел) не
    /// начинается вовсе — оба вместе идут один срок, а не два. Сроки — сотни мс (срок 600, сон
    /// 300): планировщик занятой машины и шаг таймера ОС на исход не влияют.
    #[test]
    fn deadline_is_absolute_and_shared_by_requests() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let ms = 600;
        let t0 = Instant::now();
        let c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(t0 + Duration::from_millis(ms)),
        );
        let e = c.post_json("/x", &serde_json::json!({})).unwrap_err();
        assert!(e.is_timeout() && !e.is_unsent(), "{e}");
        let first = t0.elapsed();
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_unsent() && !e.is_timeout(), "{e}");
        assert_eq!(e.code, EXIT_UNREACHABLE);
        assert_eq!(e.to_string(), zam_core::HOOK_BUDGET_SPENT);
        let both = t0.elapsed();
        assert!(first >= Duration::from_millis(ms - 20), "{first:?}");
        assert!(
            both < Duration::from_millis(2 * ms - 100),
            "два запроса — один срок {ms} мс, а не два: {both:?}"
        );
        // ожидание сокета возвращается с точностью шага таймера ОС, бывает и чуть раньше срока
        assert!(c.deadline_left().is_some_and(|d| d < DEADLINE_MIN));
        // запрос, начатый позже, получает остаток, а не полный срок
        let t0 = Instant::now();
        let c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(t0 + Duration::from_millis(ms)),
        );
        let nap = 300;
        std::thread::sleep(Duration::from_millis(nap));
        let e = c.get("/x", &[]).unwrap_err();
        // сон затянулся за срок (занятая машина) — запрос не начат: тоже верный исход
        assert!(e.is_timeout() || e.is_unsent(), "{e}");
        let took = t0.elapsed();
        assert!(
            e.is_unsent() || took < Duration::from_millis(ms + nap - 100),
            "срок от создания клиента, а не от начала запроса: {took:?}"
        );
        // профили без срока — без изменений
        assert_eq!(Client::new(&url, "t", None).deadline_left(), None);
    }

    /// Задача 17d: остаток до срока меньше шага таймера ОС ([`DEADLINE_MIN`]) — запрос не
    /// начинается: сервер соединения не видит, ошибка — «бюджет исчерпан до запроса», не тайм-аут.
    /// С прежним порогом 1 мс такой запрос уходил и возвращался по сроку с опозданием на шаг
    /// таймера (после запроса, снятого сроком, остаток — от нуля до шага).
    #[test]
    fn request_with_remainder_below_timer_step_is_not_started() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        silent.set_nonblocking(true).unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_millis(10)),
        );
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_unsent() && !e.is_timeout(), "{e}");
        assert_eq!(e.to_string(), zam_core::HOOK_BUDGET_SPENT);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            silent.accept().is_err(),
            "запрос с остатком меньше шага таймера дошёл до сервера"
        );
    }

    #[test]
    fn machine_name_prefers_env() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            machine_from(env(&[("ZAM_MACHINE", "m"), ("COMPUTERNAME", "WIN")])).as_deref(),
            Some("m")
        );
        assert_eq!(
            machine_from(env(&[("COMPUTERNAME", "WIN"), ("HOSTNAME", "lin")])).as_deref(),
            Some("WIN")
        );
        // без переменных — имя из ОС (Linux) или ничего (Windows без COMPUTERNAME)
        assert_eq!(machine_from(env(&[])), os_hostname());
    }

    /// M8.9 §6.1: `X-Zam-Client` — версия и платформа клиента; `X-Zam-Version` ответа
    /// запоминается, негодное (не версия, длиннее 64 символов, нет заголовка) — нет. Ответы без
    /// заголовка версии в процессе юнит-тестов бывают (заглушки), с ним — только здесь.
    #[test]
    fn version_headers_sent_and_remembered() {
        assert_eq!(
            client_header(),
            Some(zam_core::version::client_header_value(client_version()).as_str())
        );
        assert!(client_header().unwrap().starts_with("zam/"));
        let resp = |v: Option<&str>| {
            let mut b = ureq::http::Response::builder();
            if let Some(v) = v {
                b = b.header(zam_core::version::VERSION_HEADER, v);
            }
            b.body(()).unwrap()
        };
        note_server_version(&resp(Some(" 0.0.33-m8.9 ")));
        assert_eq!(server_version_seen().as_deref(), Some("0.0.33-m8.9"));
        let long = format!("0.0.1-{}", "a".repeat(60));
        for bad in [Some("not-a-version"), Some(long.as_str()), None] {
            note_server_version(&resp(bad));
            assert_eq!(
                server_version_seen().as_deref(),
                Some("0.0.33-m8.9"),
                "{bad:?}"
            );
        }
        note_server_version(&resp(Some("0.0.34")));
        assert_eq!(server_version_seen().as_deref(), Some("0.0.34"));
    }

    /// Заглушка HTTP для повторов: на каждый запрос — статус из `replies` по номеру запроса
    /// (дальше — последний); число принятых запросов.
    fn serve(replies: Vec<u16>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n2 = n.clone();
        std::thread::spawn(move || serve_on(l, replies, n2));
        (url, n)
    }

    /// Ответы заглушки на слушателе `l` (см. [`serve`]).
    fn serve_on(
        l: std::net::TcpListener,
        replies: Vec<u16>,
        n: Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::io::{BufRead, BufReader, Write};
        for conn in l.incoming().flatten() {
            let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let status = replies[i.min(replies.len() - 1)];
            let mut r = BufReader::new(conn.try_clone().unwrap());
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
            let _ = std::io::Read::read_exact(&mut r, &mut b);
            let body = "{}";
            let mut c = conn;
            let _ = write!(
                c,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    }

    fn hook_client(url: &str, ms: u64) -> Client {
        let mut c = Client::with_timeouts(
            url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_millis(ms)),
        );
        c.set_retry(Retry::Hook);
        c
    }

    fn refused() -> CliError {
        net_error(
            "http://x",
            ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
        )
    }

    fn connect_timeout() -> CliError {
        net_error("http://x", ureq::Error::Timeout(ureq::Timeout::Connect))
    }

    /// Адрес закрытого порта 127.0.0.1.
    fn closed_port() -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        url
    }

    /// M8.9 T10 (красный шаг): сбой соединения повторяется в сроке хука. Сервер «перезапускается»:
    /// порт закрыт, через 3 с снова слушает — запрос хука получает ответ, а не отказ. 3 с — дольше
    /// одной попытки соединения: на Windows отказ закрытого порта приходит через ≈ 2 с (повторы
    /// SYN), и порт, открытый раньше, приняла бы и первая попытка — без повторов клиента.
    #[test]
    fn refused_connection_retried_within_budget() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n2 = n.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3000));
            let l = std::net::TcpListener::bind(addr).expect("порт занят другим процессом");
            serve_on(l, vec![200], n2);
        });
        let c = hook_client(&format!("http://{addr}"), 8000);
        let t0 = Instant::now();
        let r = c.get("/x", &[]);
        assert!(r.is_ok(), "{:?} за {:?}", r.err(), t0.elapsed());
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
        // без повторов — отказ
        let mut c = hook_client(&closed_port(), 8000);
        c.set_retry(Retry::Off);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_before_send(), "{e}");
    }

    /// M8.9 T10 (красный шаг): 503 на `POST` без ключа идемпотентности не повторяется; с ключом и
    /// у `GET` — повторяется, и второй ответ (200) доходит. Срок хука 3,5 с: повтор начинается,
    /// только если после паузы остаётся окно не меньше `SILENT_MIN`.
    #[test]
    fn gateway_retried_only_for_idempotent() {
        use serde_json::json;
        let (url, n) = serve(vec![503]);
        let e = hook_client(&url, 3500)
            .post_json("/log", &json!({"title": "t"}))
            .unwrap_err();
        assert_eq!(e.http_status(), Some(503));
        assert_eq!(
            n.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "без повтора"
        );
        let (url, n) = serve(vec![503]);
        let _ = hook_client(&url, 3500).post_json_with(
            "/log",
            &json!({"title": "t"}),
            &[("Idempotency-Key", "k")],
        );
        assert!(
            n.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "с ключом — повтор"
        );
        let (url, n) = serve(vec![503, 200]);
        let r = hook_client(&url, 3500).get("/x", &[]);
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
        let (url, n) = serve(vec![502, 200]);
        let r = hook_client(&url, 3500).post_json("/recall", &json!({"event": "prompt"}));
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
        // команды: пауза 1 с
        let (url, n) = serve(vec![504, 200]);
        let mut c = Client::new(&url, "t", None);
        c.set_retry(Retry::Command);
        let t0 = Instant::now();
        assert!(c.get("/x", &[]).is_ok());
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(
            t0.elapsed() >= Duration::from_millis(990),
            "{:?}",
            t0.elapsed()
        );
        // условный PUT (`If-Match`) после отправки не повторяется (ревью T10, A-m3)
        let (url, n) = serve(vec![503, 200]);
        let e = hook_client(&url, 3500)
            .put_json("/x", &json!({}), 3)
            .unwrap_err();
        assert_eq!(e.http_status(), Some(503));
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Ревью T10, A-m4: `zam mcp` — общее правило идемпотентности: заголовок `Idempotency-Key`
    /// или ключ в аргументах инструмента — повтор 503; без ключа — ответ 503 как есть.
    #[test]
    fn mcp_idempotency_by_common_rule() {
        let call = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_log","arguments":{"title":"t"}}}"#;
        let keyed = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_log","arguments":{"idempotency_key":"k"}}}"#;
        let (url, n) = serve(vec![503, 200]);
        let r = hook_client(&url, 3500).post_mcp(call, &[]).unwrap();
        assert_eq!(r.status().as_u16(), 503);
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (url, n) = serve(vec![503, 200]);
        let r = hook_client(&url, 3500)
            .post_mcp(call, &[("Idempotency-Key", "k")])
            .unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
        let (url, n) = serve(vec![503, 200]);
        let r = hook_client(&url, 3500).post_mcp(keyed, &[]).unwrap();
        assert_eq!(r.status().as_u16(), 200);
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// Наблюдатель для тестов: что велено (`single`) и что увидено.
    #[derive(Default)]
    struct Rec {
        single: std::sync::Mutex<Option<Single>>,
        seen: std::sync::Mutex<Vec<String>>,
        downs: std::sync::Mutex<Vec<Down>>,
    }

    impl Rec {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.seen.lock().unwrap())
        }
        fn downs(&self) -> Vec<Down> {
            std::mem::take(&mut *self.downs.lock().unwrap())
        }
    }

    impl Reach for Rec {
        fn single(&self) -> Option<Single> {
            *self.single.lock().unwrap()
        }
        fn unreachable(&self, down: Down) {
            self.seen
                .lock()
                .unwrap()
                .push(format!("down: {}", down.why));
            self.downs.lock().unwrap().push(down);
        }
        fn reached(&self) {
            self.seen.lock().unwrap().push("reached".into());
        }
    }

    fn observed(url: &str, ms: u64, rec: &Arc<Rec>) -> Client {
        let mut c = hook_client(url, ms);
        c.set_reach(Some(rec.clone()));
        c
    }

    /// Ревью T10, A-I1: срок соединения — «хост молчит», только если окно попытки не меньше
    /// `SILENT_MIN`; срок не повторяется. Велено «одна попытка» — окно не больше 1 с, повторов нет
    /// даже у отказа, недоступность не отмечается (метка не продлевается). Ответ сервера (и с
    /// ошибкой, кроме 502–504) — «достучался».
    #[test]
    fn reach_sees_silent_host_only_in_full_window() {
        let rec = Arc::new(Rec::default());
        let mut windows = Vec::new();
        let c = observed("http://127.0.0.1:1", 10_000, &rec);
        let r = c.retrying(true, |w| {
            windows.push(w);
            Err(connect_timeout())
        });
        assert!(r.unwrap_err().is_connect_timeout());
        assert_eq!(windows.len(), 1, "срок соединения не повторяется");
        assert!(windows[0] >= SILENT_MIN, "{windows:?}");
        assert_eq!(rec.take(), ["down: хост не отвечает"]);
        // окно меньше порога: на Windows так выглядит и отказ — не метка
        let c = observed("http://127.0.0.1:1", 1500, &rec);
        assert!(c.retrying(true, |_| Err(connect_timeout())).is_err());
        assert_eq!(rec.take(), Vec::<String>::new());
        // велено «одна попытка»: окно 1 с, отказ не повторяется, недоступность не отмечается
        *rec.single.lock().unwrap() = Some(Single {
            connect_max: Some(Duration::from_secs(1)),
        });
        let c = observed("http://127.0.0.1:1", 10_000, &rec);
        let mut windows = Vec::new();
        let r = c.retrying(false, |w| {
            windows.push(w);
            Err(refused())
        });
        assert!(r.unwrap_err().is_before_send());
        assert_eq!(windows, [Duration::from_secs(1)]);
        assert_eq!(rec.take(), Vec::<String>::new());
        // под паузой `zam mcp` (окно профиля 10 с) молчащий хост паузу не продлевает
        *rec.single.lock().unwrap() = Some(Single { connect_max: None });
        assert!(c.retrying(true, |_| Err(connect_timeout())).is_err());
        assert_eq!(rec.take(), Vec::<String>::new());
        *rec.single.lock().unwrap() = None;
        // ответ сервера (и с ошибкой, кроме 502–504) — «достучался»
        let (url, _) = serve(vec![404]);
        let c = observed(&url, 3000, &rec);
        assert_eq!(c.get("/x", &[]).unwrap_err().http_status(), Some(404));
        assert_eq!(rec.take(), ["reached"]);
        let (url, _) = serve(vec![503]);
        let c = observed(&url, 1000, &rec);
        assert_eq!(c.get("/x", &[]).unwrap_err().http_status(), Some(503));
        assert_eq!(rec.take(), Vec::<String>::new(), "503 — не ответ сервера");
    }

    /// Ревью T10, A-I1: закрытый порт и срок хука 1,5 с — метки нет (на Windows отказ приходит
    /// через ≈ 2 с и попытка кончается сроком соединения в окне меньше порога; на unix отказ
    /// сразу, а на повтор с полным окном срока нет).
    #[test]
    fn closed_port_with_short_budget_sets_no_mark() {
        let rec = Arc::new(Rec::default());
        let c = observed(&closed_port(), 1500, &rec);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_network(), "{e}");
        assert_eq!(rec.take(), Vec::<String>::new(), "{e}");
    }

    /// Ответ 503 прокси — ошибка со статусом ответа.
    fn gateway_503() -> CliError {
        CliError::with_problem(2, "x", Some(serde_json::json!({"status": 503})))
    }

    /// Обрыв уже отправленного запроса (сброс соединения на этапе передачи).
    fn cut_after_send() -> CliError {
        net_error_at(
            "http://x",
            ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
            Some(wire::Stage::Sent),
        )
    }

    /// Ревью T10, B-I1: круг из одних отказов не короче `ROUND_MIN` — служба не принимает
    /// соединения; короче — ничего. Срок 8,4 с: попытки в 0; 0,2; 0,7; 1,7; 3,7 с и последняя —
    /// с полным окном 3 с и запасом (пауза укорочена); круг ≈ 5,1 с. Срок 5 с: по расписанию
    /// попытки в 0; 0,2; 0,7; 1,7 с. Число попыток не сверяется точно (раунд правок 2): сон под
    /// нагрузкой затягивается, и последней попытки может не быть — проверяется, что повтор был и
    /// каждый — с полным окном.
    #[test]
    fn refused_round_marks_service_down() {
        let rec = Arc::new(Rec::default());
        let c = observed("http://127.0.0.1:1", 8400, &rec);
        let mut windows = Vec::new();
        let t0 = Instant::now();
        let r = c.retrying(false, |w| {
            windows.push(w);
            Err(refused())
        });
        assert!(r.unwrap_err().is_before_send());
        assert!(windows.len() >= 2, "{windows:?}");
        assert!(
            windows.iter().all(|w| *w >= SILENT_MIN),
            "повтор — только с полным окном: {windows:?}"
        );
        let downs = rec.downs();
        assert_eq!(downs.len(), 1, "{downs:?} за {:?}", t0.elapsed());
        assert_eq!(downs[0].why, NoContact::Refused);
        assert!(downs[0].after >= ROUND_MIN, "{downs:?}");
        // короткий круг — не метка
        let c = observed("http://127.0.0.1:1", 5000, &rec);
        let mut n = 0;
        let _ = c.retrying(false, |_| {
            n += 1;
            Err(refused())
        });
        assert!((2..=4).contains(&n), "попыток {n}");
        assert_eq!(rec.downs(), Vec::<Down>::new());
        // обрыв отправленного запроса — не «недоступность»: круг прерван
        let c = observed("http://127.0.0.1:1", 8400, &rec);
        let mut n = 0;
        let _ = c.retrying(true, |_| {
            n += 1;
            Err(if n == 1 { cut_after_send() } else { refused() })
        });
        assert!(n >= 2, "обрыв повторяется у идемпотентного: {n}");
        assert_eq!(rec.downs(), Vec::<Down>::new());
        // 503 прокси вместе с отказами — недоступность с причиной прокси (раунд правок 2)
        let c = observed("http://127.0.0.1:1", 8400, &rec);
        let mut n = 0;
        let _ = c.retrying(true, |_| {
            n += 1;
            Err(if n == 1 { gateway_503() } else { refused() })
        });
        let downs = rec.downs();
        assert_eq!(downs.len(), 1, "{downs:?}");
        assert_eq!(downs[0].why, NoContact::Gateway);
    }

    /// Раунд правок 2 (решение контроллера): за прокси (Traefik) остановленная служба отвечает
    /// 502–504 — круг идемпотентного запроса из одних таких ответов не короче `ROUND_MIN` ставит
    /// недоступность с причиной «служба за прокси не отвечает (502–504)»; короче — нет.
    /// Неидемпотентный запрос 503 не повторяет — его круг короток.
    #[test]
    fn gateway_round_marks_proxy_down() {
        let rec = Arc::new(Rec::default());
        let (url, n) = serve(vec![503]);
        let e = observed(&url, 8400, &rec).get("/x", &[]).unwrap_err();
        assert_eq!(e.http_status(), Some(503));
        assert!(n.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        let downs = rec.downs();
        assert_eq!(downs.len(), 1, "{downs:?}");
        assert_eq!(downs[0].why, NoContact::Gateway);
        assert!(downs[0].after >= ROUND_MIN, "{downs:?}");
        assert_eq!(rec.take(), ["down: служба за прокси не отвечает (502–504)"]);
        // короткий круг — нет
        let (url, _) = serve(vec![503]);
        let _ = observed(&url, 5000, &rec).get("/x", &[]);
        assert_eq!(rec.downs(), Vec::<Down>::new());
        // неидемпотентный — одна попытка
        let (url, n) = serve(vec![503]);
        let _ = observed(&url, 8400, &rec).post_json("/log", &serde_json::json!({}));
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(rec.downs(), Vec::<Down>::new());
    }

    /// Раунд правок 2: у `zam mcp` (профиль `Mcp`, пауза повторов [`Breaker`]) круг из 503 не
    /// короче `ROUND_MIN` включает паузу — следующий вызов идёт одной попыткой; круг короче — нет;
    /// ответ сервера снимает паузу. Паузы круга — тестовые (круг команд — около 30 с).
    #[test]
    fn mcp_gateway_round_holds_retries() {
        use std::sync::atomic::Ordering::SeqCst;
        let keyed = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_log","arguments":{"idempotency_key":"k"}}}"#;
        let mcp = |url: &str, pauses: &'static [Duration], b: &Arc<Breaker>| {
            let mut c = Client::with_timeouts(url, "t", None, Timeouts::Mcp);
            c.set_retry(Retry::Fixed(pauses));
            c.set_reach(Some(b.clone()));
            c
        };
        let b = Arc::new(Breaker::new(Duration::from_secs(60)));
        // круг ≈ 1 с — паузы нет
        let (url, n) = serve(vec![503]);
        const SHORT: &[Duration] = &[Duration::from_secs(1)];
        let r = mcp(&url, SHORT, &b).post_mcp(keyed, &[]).unwrap();
        assert_eq!(r.status().as_u16(), 503);
        assert_eq!(n.load(SeqCst), 2);
        assert_eq!(b.single(), None);
        // круг ≈ 5,2 с — пауза: следующий вызов — одна попытка
        const LONG: &[Duration] = &[Duration::from_millis(2600), Duration::from_millis(2600)];
        let (url, n) = serve(vec![503]);
        let c = mcp(&url, LONG, &b);
        let r = c.post_mcp(keyed, &[]).unwrap();
        assert_eq!(r.status().as_u16(), 503);
        assert_eq!(n.load(SeqCst), 3);
        assert!(b.single().is_some(), "круг из 503 включает паузу повторов");
        let _ = c.post_mcp(keyed, &[]).unwrap();
        assert_eq!(n.load(SeqCst), 4, "под паузой — одна попытка");
        // ответ сервера снимает паузу
        let (url, _) = serve(vec![200]);
        assert!(mcp(&url, LONG, &b).post_mcp(keyed, &[]).is_ok());
        assert_eq!(b.single(), None);
    }

    /// M8.9 T11 (хвост T10): круг с ответом 502–504 засчитывается только из двух попыток и
    /// больше. Одиночный медленный 504 (срок прокси у неповторяемого запроса, круг дольше
    /// `ROUND_MIN`) не ставит ни метку хуков, ни паузу повторов `zam mcp`; круг из нескольких
    /// 503 не короче `ROUND_MIN` ставит — [`gateway_round_marks_proxy_down`],
    /// [`mcp_gateway_round_holds_retries`].
    #[test]
    fn single_slow_gateway_sets_no_mark() {
        let gw504 = || -> Result<Response<Body>, CliError> {
            Err(CliError::with_problem(
                2,
                "x",
                Some(serde_json::json!({"status": 504})),
            ))
        };
        // учёт круга: одна попытка 504 — причины нет, две — прокси
        let mut round = Round::new();
        round.add(&gw504());
        assert_eq!(round.why(&gw504()), None);
        round.add(&gw504());
        assert_eq!(round.why(&gw504()), Some(NoContact::Gateway));
        // настоящий круг: единственная попытка отвечает 504 позже ROUND_MIN (оба наблюдателя —
        // параллельно, чтобы тест длился одно ожидание)
        let slow = || {
            std::thread::sleep(ROUND_MIN + Duration::from_millis(100));
            gw504()
        };
        let rec = Arc::new(Rec::default());
        let b = Arc::new(Breaker::new(Duration::from_secs(60)));
        std::thread::scope(|s| {
            s.spawn(|| {
                let c = observed("http://127.0.0.1:1", 20_000, &rec);
                let mut n = 0;
                let r = c.retrying(false, |_| {
                    n += 1;
                    slow()
                });
                assert_eq!(r.unwrap_err().http_status(), Some(504));
                assert_eq!(n, 1, "неидемпотентный 504 не повторяется");
            });
            s.spawn(|| {
                let mut c = Client::with_timeouts("http://127.0.0.1:1", "t", None, Timeouts::Mcp);
                c.set_reach(Some(b.clone()));
                let mut n = 0;
                let _ = c.retrying(false, |_| {
                    n += 1;
                    slow()
                });
                assert_eq!(n, 1);
            });
        });
        assert_eq!(rec.downs(), Vec::<Down>::new(), "метки нет");
        assert_eq!(b.single(), None, "паузы повторов нет");
    }

    /// Ревью T10, A-m2 и A-I1: повтор, которому окна не хватит отличить отказ от молчания, не
    /// начинается — итог — настоящая ошибка прежней попытки, а не «бюджет исчерпан»; в учёте
    /// хуков это не срыв срока. (Паузы хуков такой повтор не планируют — здесь паузы команд.)
    #[test]
    fn retry_without_full_window_returns_previous_error() {
        let _g = deadline_log_test();
        let _ = take_deadline_log();
        for ms in [1010, 2000] {
            let mut c = hook_client("http://127.0.0.1:1", ms);
            c.set_retry(Retry::Command);
            let mut n = 0;
            let r = c.retrying(false, |_| {
                n += 1;
                Err(refused())
            });
            let r = c.observe("/files/changed", None, r);
            let e = r.unwrap_err();
            assert_eq!(n, 1, "{ms}");
            assert!(e.is_before_send() && !e.is_unsent(), "{ms}: {e}");
            assert_ne!(e.to_string(), zam_core::HOOK_BUDGET_SPENT);
        }
        let log = take_deadline_log();
        assert!(
            log.iter()
                .all(|(l, missed)| l != "files/changed" || !missed),
            "{log:?}"
        );
    }

    /// Распознаватель имени для тестов: пауза `delay`, затем адрес 127.0.0.1:1; `silent` — молчит
    /// до конца срока.
    #[derive(Debug)]
    struct SlowName {
        delay: Duration,
        silent: bool,
    }

    impl ureq::unversioned::resolver::Resolver for SlowName {
        fn resolve(
            &self,
            _uri: &ureq::http::Uri,
            _config: &ureq::config::Config,
            timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
            if self.silent {
                std::thread::sleep(*timeout.after);
                return Err(ureq::Error::Timeout(timeout.reason));
            }
            std::thread::sleep(self.delay);
            let mut v = self.empty();
            v.push("127.0.0.1:1".parse().unwrap());
            Ok(v)
        }
    }

    /// Соединитель для тестов: хост молчит — ответа на соединение нет до конца срока.
    #[derive(Debug)]
    struct BlackHole;

    impl ureq::unversioned::transport::Connector for BlackHole {
        type Out = Box<dyn ureq::unversioned::transport::Transport>;
        fn connect(
            &self,
            details: &ureq::unversioned::transport::ConnectionDetails,
            _chained: Option<()>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            std::thread::sleep(*details.timeout.after);
            Err(ureq::Error::Timeout(details.timeout.reason))
        }
    }

    /// Клиент хука на имя `zam.test` со своими соединителем и распознавателем.
    fn named_client(
        ms: u64,
        connector: impl ureq::unversioned::transport::Connector<
            Out = Box<dyn ureq::unversioned::transport::Transport>,
        >,
        name: SlowName,
        rec: &Arc<Rec>,
    ) -> Client {
        let mut c = observed("http://zam.test:7700", ms, rec);
        let config = c.agent.config().clone();
        c.agent = wire::agent_with(config, connector, name);
        c
    }

    /// Ревью T10, B-m4 и A-m7: молчащий хост за именем распознаётся так же, как за IP. Имя
    /// разрешается 100 мс (дольше прежнего зазора 20 мс), соединение молчит — ureq снимает попытку
    /// общим сроком, а не сроком соединения; этап попытки («не соединилось») делает её сроком
    /// соединения, и в полном окне — меткой «хост не отвечает». Молчит и распознаватель — тоже
    /// срок соединения. Без сети: соединитель и распознаватель — тестовые.
    #[test]
    fn silent_host_behind_name_is_connect_timeout() {
        let rec = Arc::new(Rec::default());
        let slow = || SlowName {
            delay: Duration::from_millis(100),
            silent: false,
        };
        let c = named_client(3200, BlackHole, slow(), &rec);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_connect_timeout() && e.is_timeout(), "{e}");
        assert_eq!(rec.take(), ["down: хост не отвечает"]);
        // окно меньше порога — срок соединения, но не метка
        let c = named_client(600, BlackHole, slow(), &rec);
        assert!(c.get("/x", &[]).unwrap_err().is_connect_timeout());
        assert_eq!(rec.take(), Vec::<String>::new());
        // молчит распознаватель имени
        let silent = SlowName {
            delay: Duration::ZERO,
            silent: true,
        };
        let c = named_client(400, BlackHole, silent, &rec);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_connect_timeout(), "{e}");
        // имя разрешилось, порт закрыт: отказ при соединении — до отправки
        let c = named_client(
            600,
            ureq::unversioned::transport::DefaultConnector::new(),
            slow(),
            &rec,
        );
        let mut c = c;
        c.set_retry(Retry::Off);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_before_send() || e.is_connect_timeout(), "{e}");
    }

    /// Заглушка HTTP с keep-alive: на каждое соединение — ответы 200 на запросы, пока клиент не
    /// закроет; `close_after` — закрыть соединение через столько после первого ответа (сервер
    /// перезапустился). Число принятых соединений и запросов.
    fn serve_keepalive(
        close_after: Option<Duration>,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let conns = Arc::new(AtomicUsize::new(0));
        let reqs = Arc::new(AtomicUsize::new(0));
        let (c2, r2) = (conns.clone(), reqs.clone());
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                c2.fetch_add(1, Ordering::SeqCst);
                let reqs = r2.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(conn.try_clone().unwrap());
                    let mut w = conn;
                    loop {
                        let mut len = 0usize;
                        let mut first = true;
                        loop {
                            let mut h = String::new();
                            match r.read_line(&mut h) {
                                Ok(0) | Err(_) => return,
                                Ok(_) => {}
                            }
                            if h.trim().is_empty() {
                                if first {
                                    continue;
                                }
                                break;
                            }
                            first = false;
                            if let Some((k, v)) = h.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let mut b = vec![0u8; len];
                        if std::io::Read::read_exact(&mut r, &mut b).is_err() {
                            return;
                        }
                        reqs.fetch_add(1, Ordering::SeqCst);
                        let _ = write!(
                            w,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
                        );
                        let _ = w.flush();
                        if let Some(d) = close_after {
                            std::thread::sleep(d);
                            let _ = w.shutdown(std::net::Shutdown::Both);
                            return;
                        }
                    }
                });
            }
        });
        (url, conns, reqs)
    }

    /// Ревью T10 («проверить самому»): соединение из пула ureq проверяет перед выдачей — закрытое
    /// сервером (перезапуск) в дело не идёт, неидемпотентный `POST` уходит новым соединением и не
    /// теряется. Живое соединение пул переиспользует (иначе проверка ничего бы не значила).
    #[test]
    fn closed_pooled_connection_is_not_reused() {
        use serde_json::json;
        use std::sync::atomic::Ordering;
        let (url, conns, reqs) = serve_keepalive(None);
        let mut c = Client::new(&url, "t", None);
        c.set_retry(Retry::Off);
        for _ in 0..2 {
            let r = c.get("/x", &[]).unwrap();
            assert!(read_text(r).is_ok());
        }
        assert_eq!(
            conns.load(Ordering::SeqCst),
            1,
            "пул переиспользует соединение"
        );
        let (url, conns, reqs2) = serve_keepalive(Some(Duration::from_millis(50)));
        let mut c = Client::new(&url, "t", None);
        c.set_retry(Retry::Off);
        let r = c.post_json("/log", &json!({"title": "a"})).unwrap();
        assert!(read_text(r).is_ok());
        std::thread::sleep(Duration::from_millis(300));
        let r = c.post_json("/log", &json!({"title": "b"}));
        assert!(r.is_ok(), "закрытое соединение из пула: {:?}", r.err());
        assert_eq!(conns.load(Ordering::SeqCst), 2);
        assert_eq!(reqs2.load(Ordering::SeqCst), 2);
        assert_eq!(reqs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn debug_masks_token() {
        let t = "zam_abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let c = Client::new("http://127.0.0.1:1", t, None);
        let d = format!("{c:?}");
        assert!(!d.contains(t), "{d}");
        assert!(d.contains("zam_abcdefgh"), "{d}");
    }
}
