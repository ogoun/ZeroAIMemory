//! HTTP-клиент REST API (ureq, без tokio): заголовки атрибуции, разбор problem+json
//! (RFC 9457) в [`CliError`] с кодом выхода. Токен нигде не печатается.
//!
//! Версии в заголовках (M8.9 §6.1): каждый запрос несёт `X-Zam-Client: zam/<версия>
//! (<платформа>)` ([`attribute`]; версия — [`client_version`]), `X-Zam-Version` каждого ответа
//! запоминается ([`server_version_seen`]) — по ней хук `session-start` решает, обновлять ли `zam`.
use std::fmt;
use std::io::Read;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::http::Response;
use ureq::{Body, RequestBuilder};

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

    /// Уточнение: «<ctx>: <текст>».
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

/// Хост из URL без схемы, userinfo и порта (IPv6 без скобок).
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    if let Some(v6) = auth.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("");
    }
    auth.split(':').next().unwrap_or("")
}

/// К loopback системный прокси не применяется (см. [`proxy_env_for`]).
fn bypass_proxy(url: &str) -> bool {
    matches!(host_of(url), "127.0.0.1" | "localhost" | "::1")
}

/// Адрес прокси для `url` по переменным окружения — как у curl: схема `https` —
/// `https_proxy`/`HTTPS_PROXY`, остальные — `http_proxy`/`HTTP_PROXY`, затем у обеих
/// `all_proxy`/`ALL_PROXY`; хост из `no_proxy`/`NO_PROXY` ([`no_proxy_matches`]) и loopback —
/// без прокси. Сам ureq берёт первую из ALL/HTTPS/HTTP для любой схемы: `HTTPS_PROXY` уводил
/// `http://` к серверу в локальной сети в прокси (обкатка 0.0.11-m6).
fn proxy_env_for(url: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    if bypass_proxy(url) {
        return None;
    }
    let var = |keys: &[&str]| {
        keys.iter().find_map(|k| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
    };
    if var(&["no_proxy", "NO_PROXY"]).is_some_and(|l| no_proxy_matches(&l, host_of(url))) {
        return None;
    }
    let https = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if https {
        var(&["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"])
    } else {
        var(&["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"])
    }
}

/// Хост попадает в список `NO_PROXY` (через запятую или пробел): `*` — все; имя — оно само и
/// его поддомены (`example.com`, `.example.com`, `*.example.com`); IP — точное совпадение;
/// подсеть CIDR (`192.0.2.0/24`, `fd00::/8`). Порт у элемента (`host:7700`) не учитывается.
fn no_proxy_matches(list: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let ip = host.parse::<std::net::IpAddr>().ok();
    list.split([',', ' ', '\t'])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .any(|e| {
            if e == "*" {
                return true;
            }
            let e = e.to_ascii_lowercase();
            if let Some((net, bits)) = e.split_once('/') {
                let net = net.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
                return match (ip, net, bits.parse::<u8>()) {
                    (Some(ip), Ok(net), Ok(bits)) => in_cidr(ip, net, bits),
                    _ => false,
                };
            }
            let e = match e.strip_prefix('[') {
                Some(v6) => v6.split(']').next().unwrap_or(""),
                None if e.matches(':').count() == 1 => e.split(':').next().unwrap_or(""),
                None => e.as_str(),
            };
            let d = e.trim_start_matches("*.").trim_start_matches('.');
            if let (Some(ip), Ok(eip)) = (ip, d.parse::<std::net::IpAddr>()) {
                return ip == eip;
            }
            !d.is_empty() && (host == d || host.ends_with(&format!(".{d}")))
        })
}

fn in_cidr(ip: std::net::IpAddr, net: std::net::IpAddr, bits: u8) -> bool {
    use std::net::IpAddr::{V4, V6};
    match (ip, net) {
        (V4(a), V4(n)) if bits <= 32 => {
            let m = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
            u32::from(a) & m == u32::from(n) & m
        }
        (V6(a), V6(n)) if bits <= 128 => {
            let m = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
            u128::from(a) & m == u128::from(n) & m
        }
        _ => false,
    }
}

/// Профиль таймаутов агента.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeouts {
    /// `zam status`: быстрый ответ о доступности (10 с на всё).
    Probe,
    /// Команды заметок: тело (вложение до 200 МБ) может идти долго, общего предела нет.
    Transfer,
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
/// своего предела на запрос у него нет; самые долгие пути — разбор вложения рабочим процессом
/// (`docs.timeout_ms`, 60 с по умолчанию, в очереди из `docs.workers` = 2), реранк на CPU и
/// карта кода. 10 мин покрывают несколько таких сроков подряд при умолчаниях; дольше — пусть
/// решает тайм-аут инструмента самого агента.
pub const MCP_RECV_RESPONSE: Duration = Duration::from_secs(10 * 60);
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

pub fn agent(url: &str, t: Timeouts) -> ureq::Agent {
    let mut b = ureq::Agent::config_builder()
        .timeout_resolve(Some(Duration::from_secs(2)))
        .timeout_connect(Some(Duration::from_secs(2)))
        .http_status_as_error(false);
    b = match t {
        Timeouts::Probe => b
            .timeout_global(Some(Duration::from_secs(10)))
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
    // прокси выбирается всегда явно: умолчание ureq (`Proxy::try_from_env`) не смотрит на схему
    let proxy =
        proxy_env_for(url, |k| std::env::var(k).ok()).and_then(|p| ureq::Proxy::new(&p).ok());
    b = b.proxy(proxy);
    ureq::Agent::new_with_config(b.build())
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
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "потребитель — задача 6 M8.9 (автообновление)")
)]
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
            .finish()
    }
}

impl Client {
    /// `base` — без замыкающего `/`; `solution` — GUID для `X-Zam-Solution`.
    pub fn new(base: &str, token: &str, solution: Option<String>) -> Client {
        Client::with_timeouts(base, token, solution, Timeouts::Transfer)
    }

    /// Клиент с профилем таймаутов (`Deadline` — хуки агента).
    pub fn with_timeouts(base: &str, token: &str, solution: Option<String>, t: Timeouts) -> Client {
        Client {
            agent: agent(base, t),
            base: base.to_string(),
            token: token.to_string(),
            machine: machine_from(|k| std::env::var(k).ok()),
            solution,
            session: None,
            deadline: deadline_of(t),
        }
    }

    /// Сменить профиль таймаутов (`zam mcp` — [`Timeouts::Mcp`]).
    pub fn set_timeouts(&mut self, t: Timeouts) {
        self.agent = agent(&self.base, t);
        self.deadline = deadline_of(t);
    }

    /// Остаток до абсолютного срока клиента ([`Timeouts::Deadline`]): `None` — срока нет (прочие
    /// профили); ноль — срок вышел, запрос не начнётся.
    pub fn deadline_left(&self) -> Option<Duration> {
        self.deadline
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// Срок запроса по абсолютному сроку клиента: остаток в момент отправки — на разрешение
    /// имени, соединение и весь запрос с чтением ответа. Остатка нет (меньше [`DEADLINE_MIN`]) —
    /// запрос не начинается: ошибка [`CliError::is_unsent`]. Профили без срока — без изменений.
    fn timed<B>(&self, rb: RequestBuilder<B>) -> Result<RequestBuilder<B>, CliError> {
        let Some(left) = self.deadline_left() else {
            return Ok(rb);
        };
        if left < DEADLINE_MIN {
            return Err(CliError::unsent());
        }
        Ok(rb
            .config()
            .timeout_resolve(Some(left))
            .timeout_connect(Some(left))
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

    /// Заголовки атрибуции (с `X-Zam-Client`, M8.9 §6.1) и срок запроса ([`Client::timed`]).
    fn prepare<B>(&self, rb: RequestBuilder<B>) -> Result<RequestBuilder<B>, CliError> {
        let mut rb = self.timed(rb)?;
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

    /// Учёт запроса клиента со сроком (M8.7 §2.6, [`DEADLINE_LOG`]); прочие профили — ничего.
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

    /// GET `/api/v1{path}` с параметрами запроса (кодируются ureq).
    pub fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let mut rb = self.prepare(self.agent.get(&self.url(path)))?;
            for (k, v) in query {
                rb = rb.query(*k, *v);
            }
            self.check(rb.call())
        })();
        self.observe(path, None, r)
    }

    /// GET с дополнительными заголовками (`If-None-Match`): 304 — тоже ответ, а не ошибка.
    pub fn get_with(
        &self,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let mut rb = self.prepare(self.agent.get(&self.url(path)))?;
            for (k, v) in query {
                rb = rb.query(*k, *v);
            }
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(rb.call())
        })();
        self.observe(path, None, r)
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let rb = self.prepare(self.agent.post(&self.url(path)))?;
            self.check(
                rb.content_type("application/json")
                    .send(body.to_string().as_bytes()),
            )
        })();
        self.observe(path, Some(body), r)
    }

    /// POST JSON с дополнительными заголовками (`Idempotency-Key`, `X-Zam-Area`).
    pub fn post_json_with(
        &self,
        path: &str,
        body: &Value,
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let mut rb = self.prepare(self.agent.post(&self.url(path)))?;
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(
                rb.content_type("application/json")
                    .send(body.to_string().as_bytes()),
            )
        })();
        self.observe(path, Some(body), r)
    }

    /// DELETE `/api/v1{path}`.
    pub fn delete(&self, path: &str) -> Result<Response<Body>, CliError> {
        let r = (|| self.check(self.prepare(self.agent.delete(&self.url(path)))?.call()))();
        self.observe(path, None, r)
    }

    /// DELETE `/api/v1{path}` с телом JSON (причина снятия пробы `DELETE /check/probes/{id}
    /// {reason}`, M7.4): у DELETE тело в ureq — только явно (`force_send_body`).
    pub fn delete_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let rb = self.prepare(self.agent.delete(&self.url(path)))?;
        self.check(
            rb.force_send_body()
                .content_type("application/json")
                .send(body.to_string().as_bytes()),
        )
    }

    /// PATCH JSON без `If-Match`.
    pub fn patch_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let rb = self.prepare(self.agent.patch(&self.url(path)))?;
            self.check(
                rb.content_type("application/json")
                    .send(body.to_string().as_bytes()),
            )
        })();
        self.observe(path, Some(body), r)
    }

    /// PATCH JSON с `If-Match: "<rev>"`.
    pub fn patch_json_if(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let rb = self
            .prepare(self.agent.patch(&self.url(path)))?
            .header("If-Match", format!("\"{if_match}\""));
        self.check(
            rb.content_type("application/json")
                .send(body.to_string().as_bytes()),
        )
    }

    /// PUT с `If-Match: "<rev>"`.
    pub fn put_json(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let rb = self
            .prepare(self.agent.put(&self.url(path)))?
            .header("If-Match", format!("\"{if_match}\""));
        self.check(
            rb.content_type("application/json")
                .send(body.to_string().as_bytes()),
        )
    }

    /// PUT JSON без `If-Match` (готовое тело: размер пачки считает вызывающий).
    pub fn put_json_body(&self, path: &str, body: Vec<u8>) -> Result<Response<Body>, CliError> {
        let r = (|| {
            let rb = self.prepare(self.agent.put(&self.url(path)))?;
            self.check(rb.content_type("application/json").send(&body[..]))
        })();
        self.observe(path, None, r)
    }

    /// POST тела потоком известной длины (`Content-Length`, без chunked).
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
    /// ответа (RFC 9112 §9.6).
    pub fn send_import(
        &self,
        path: &str,
        content_type: &str,
        len: Option<u64>,
        expected: Option<u64>,
        reader: impl Read + 'static,
    ) -> Result<Response<Body>, CliError> {
        let mut rb = self
            .prepare(self.agent.post(&self.url(path)))?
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
        self.check(rb.send(ureq::SendBody::from_owned_reader(reader)))
    }

    /// POST тела потоком с дополнительными заголовками (`Idempotency-Key`).
    pub fn send_multipart_with(
        &self,
        path: &str,
        content_type: &str,
        len: u64,
        reader: impl Read + 'static,
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let mut rb = self
            .prepare(self.agent.post(&self.url(path)))?
            .header("Content-Type", content_type)
            .header("Content-Length", len.to_string());
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        self.check(rb.send(ureq::SendBody::from_owned_reader(reader)))
    }

    /// POST сообщения JSON-RPC на `{base}/mcp` (stdio-прокси `zam mcp`, §13.2): ответ любого
    /// статуса — разбирает вызывающий; ошибка — только сетевая.
    pub fn post_mcp(
        &self,
        body: &[u8],
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let mut rb = self
            .prepare(self.agent.post(&format!("{}/mcp", self.base)))?
            .header("Accept", "application/json, text/event-stream");
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        rb.content_type("application/json")
            .send(body)
            .inspect(note_server_version)
            .map_err(|e| net_error(&self.base, e))
    }

    /// 2xx и 304 (ответ на `If-None-Match`) → ответ; иначе ошибка с кодом выхода по статусу.
    /// Версия сервера любого ответа — в [`server_version_seen`].
    fn check(&self, r: Result<Response<Body>, ureq::Error>) -> Result<Response<Body>, CliError> {
        let resp = r.map_err(|e| net_error(&self.base, e))?;
        note_server_version(&resp);
        if resp.status().is_success() || resp.status().as_u16() == 304 {
            return Ok(resp);
        }
        Err(problem(resp))
    }
}

/// Ответ с ошибкой → [`CliError`]: текст из `detail` problem+json.
fn problem(mut resp: Response<Body>) -> CliError {
    let status = resp.status().as_u16();
    // занято, слишком велико, мало места: когда повторить — из `Retry-After`
    let retry = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(|v| format!("; повторите через {} с", v.trim()))
        .unwrap_or_default();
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
        401 => "токен отклонён сервером".to_string(),
        // область токена (M8.2 §1.4): что не так — `detail` сервера, что делать — совет
        403 if scope => format!("{detail}; {TOKEN_SCOPE_ADVICE} (HTTP 403)"),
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

/// Сетевая ошибка запроса к серверу `base` (ответа нет): «сервер … недоступен» с кодом
/// [`EXIT_UNREACHABLE`]. Срок клиента — по типу ошибки, а не по её тексту ([`timed_out`]) —
/// [`CliError::is_timeout`].
fn net_error(base: &str, e: ureq::Error) -> CliError {
    CliError {
        code: EXIT_UNREACHABLE,
        msg: format!("сервер {base} недоступен: {e}"),
        problem: None,
        timeout: timed_out(&e),
        network: true,
        unsent: false,
    }
}

/// Тело ответа не дочитано: ввод-вывод сокета и срок — транспорт ([`CliError::is_network`],
/// срок — [`CliError::is_timeout`]); предел размера и неверный UTF-8 — нет.
fn body_error(e: ureq::Error) -> CliError {
    let timeout = timed_out(&e);
    CliError {
        network: timeout || matches!(e, ureq::Error::Io(_)),
        timeout,
        ..CliError::new(EXIT_UNREACHABLE, format!("чтение ответа: {e}"))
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
    serde_json::from_str(&text)
        .map_err(|e| CliError::new(EXIT_UNREACHABLE, format!("ответ сервера не JSON: {e}")))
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

    /// M8.7 §2.6: метка запроса — путь без id сессии и параметров, у `/recall` — событие; учёт
    /// — только у клиента со сроком; запрос, не начатый за сроком, — срыв.
    #[test]
    fn deadline_requests_labeled_and_logged() {
        use serde_json::json;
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
        // клиент без срока — без учёта
        let c = Client::new("http://127.0.0.1:9", "t", None);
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
        let t = |p| agent("http://127.0.0.1:1", p).config().timeouts();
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
        let c = Client::with_timeouts(
            &url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_secs(30)),
        );
        let e = c.put_json_body("/x", b"{}".to_vec()).unwrap_err();
        assert!(!e.is_timeout(), "{e}");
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
    fn loopback_hosts_bypass_proxy() {
        for u in [
            "http://127.0.0.1:7700",
            "http://localhost",
            "https://localhost:1/x",
            "http://[::1]:7700",
            "http://user:pw@127.0.0.1/",
        ] {
            assert!(bypass_proxy(u), "{u}");
        }
        for u in [
            "http://192.168.1.5:7700",
            "http://zam.lan",
            "http://localhost.evil.com",
            "http://127.0.0.10",
        ] {
            assert!(!bypass_proxy(u), "{u}");
        }
    }

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn proxy_by_scheme_like_curl() {
        // обкатка 0.0.11-m6: HTTPS_PROXY не должен уводить http:// к серверу в LAN
        let only_https = env_of(&[("HTTPS_PROXY", "http://p:3128")]);
        assert_eq!(proxy_env_for("http://192.0.2.20:7700", &only_https), None);
        assert_eq!(
            proxy_env_for("https://zam.example.com", &only_https).as_deref(),
            Some("http://p:3128")
        );
        let only_http = env_of(&[("http_proxy", "http://h:8080")]);
        assert_eq!(
            proxy_env_for("http://zam.lan:7700", &only_http).as_deref(),
            Some("http://h:8080")
        );
        assert_eq!(proxy_env_for("https://zam.lan", &only_http), None);
        let all = env_of(&[("ALL_PROXY", "socks5://s:1080"), ("HTTP_PROXY", " ")]);
        assert_eq!(
            proxy_env_for("http://zam.lan", &all).as_deref(),
            Some("socks5://s:1080")
        );
        assert_eq!(
            proxy_env_for("HTTPS://zam.lan", &all).as_deref(),
            Some("socks5://s:1080")
        );
        let both = env_of(&[("https_proxy", "http://a:1"), ("ALL_PROXY", "http://b:2")]);
        assert_eq!(
            proxy_env_for("https://x", &both).as_deref(),
            Some("http://a:1")
        );
        assert_eq!(proxy_env_for("http://localhost:7700", &all), None);
        assert_eq!(proxy_env_for("http://x", env_of(&[])), None);
    }

    #[test]
    fn no_proxy_patterns() {
        let env = env_of(&[
            ("ALL_PROXY", "http://p:3128"),
            (
                "NO_PROXY",
                "zam.lan, .corp.example ,*.int, 10.0.0.0/8,192.0.2.20:7700,[fd00::1],fc00::/7",
            ),
        ]);
        for u in [
            "http://zam.lan:7700",
            "http://ZAM.LAN.",
            "http://a.zam.lan",
            "http://corp.example",
            "http://b.corp.example",
            "http://x.int",
            "http://10.20.30.40:7700",
            "http://192.0.2.20:7700",
            "http://[fd00::1]:7700",
            "http://[fc12::5]/",
        ] {
            assert_eq!(proxy_env_for(u, &env), None, "{u}");
        }
        for u in [
            "http://zam.lan.evil.com",
            "http://xzam.lan",
            "http://192.0.2.21",
            "http://11.0.0.1",
            "http://[fe80::1]",
        ] {
            assert!(proxy_env_for(u, &env).is_some(), "{u}");
        }
        let star = env_of(&[("HTTP_PROXY", "http://p:1"), ("no_proxy", "*")]);
        assert_eq!(proxy_env_for("http://any.host", &star), None);
        assert!(no_proxy_matches("0.0.0.0/0", "8.8.8.8"));
        assert!(!no_proxy_matches("192.0.2.0/33", "192.0.2.1"));
        assert!(!no_proxy_matches("bad/x,,", "bad"));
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

    #[test]
    fn debug_masks_token() {
        let t = "zam_abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let c = Client::new("http://127.0.0.1:1", t, None);
        let d = format!("{c:?}");
        assert!(!d.contains(t), "{d}");
        assert!(d.contains("zam_abcdefgh"), "{d}");
    }
}
