//! HTTP-клиент REST API (ureq, без tokio): заголовки атрибуции, разбор problem+json
//! (RFC 9457) в [`CliError`] с кодом выхода. Токен нигде не печатается.
//!
//! Версии в заголовках (M8.9 §6.1): каждый запрос несёт `X-Zam-Client: zam/<версия>
//! (<платформа>)` ([`attribute`]; версия — [`client_version`]), `X-Zam-Version` каждого ответа
//! запоминается ([`server_version_seen`]) — по ней хук `session-start` решает, обновлять ли `zam`.
//!
//! **Повторы при сбое сети** (M8.9 T10) — здесь, одним механизмом для хуков, команд, `zam mcp` и
//! загрузок ([`Client::retrying`]): сбой до отправки запроса (отказ соединения, имя не
//! разрешилось, сеть недоступна) повторяется у любого запроса; ответ 502, 503, 504 и обрыв уже
//! начатого запроса — только у идемпотентного ([`transient`]: `GET`, `PUT`, `DELETE`, `POST
//! /recall`, `POST /search`, запрос с ключом идемпотентности). Срок не повторяется: время уже
//! ушло. Паузы — по профилю ([`Retry`]): хуки — 200 мс, 500 мс, 1 с, 2 с, 4 с, затем по 4 с, пока
//! остаток их срока больше паузы и [`DEADLINE_MIN`]; команды — 1, 2, 4, 8, 15 с (около 30 с:
//! столько длится перезапуск сервера при обновлении). Так сервер переживает перезапуск без
//! потери ответа. Тело потоком (вложения, импорт) не повторяется: поток уже прочитан.
//!
//! **Доступность сервера** ([`Reach`]): хост, молчащий при соединении, и неудачный круг повторов
//! видит наблюдатель — метка недоступности хуков (`cmd::hook::reach`), пауза повторов `zam mcp`
//! ([`Breaker`]). Пока он велит, запрос идёт одной попыткой без повторов.
use std::fmt;
use std::io::Read;
use std::sync::Arc;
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
    /// Сбой до отправки запроса: отказ соединения, имя не разрешилось, сеть недоступна
    /// ([`CliError::is_before_send`]). Ставит только [`net_error`].
    before_send: bool,
    /// Соединение не установилось за срок: хост молчит ([`CliError::is_connect_timeout`]).
    connect_timeout: bool,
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
            before_send: false,
            connect_timeout: false,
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

    /// Сбой до отправки запроса (M8.9 T10): отказ соединения, имя не разрешилось, сеть или адрес
    /// недоступны — сервер запроса не видел, повтор безопасен у любого запроса ([`transient`]).
    /// Срок соединения ([`CliError::is_connect_timeout`]) сюда не входит.
    pub fn is_before_send(&self) -> bool {
        self.before_send
    }

    /// Соединение не установилось за срок (M8.9 T10): хост молчит, а не отказал. Это и
    /// [`CliError::is_timeout`].
    pub fn is_connect_timeout(&self) -> bool {
        self.connect_timeout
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

/// Срок разрешения имени и соединения у команд, `zam mcp` и загрузок ([`Timeouts::Transfer`],
/// [`Timeouts::Mcp`], [`Timeouts::Download`]; M8.9 T10): сервер в медленной сети или под
/// нагрузкой отвечает на соединение не сразу. У `zam status` ([`Timeouts::Probe`]) —
/// [`PROBE_CONNECT`], у хуков — остаток их срока.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Срок разрешения имени и соединения у `zam status`: быстрый ответ о доступности.
pub const PROBE_CONNECT: Duration = Duration::from_secs(2);
/// Зазор между сроком соединения и общим сроком запроса хука ([`Timeouts::Deadline`]): срок
/// соединения кончается раньше общего, и молчащий хост ureq отдаёт как срок соединения
/// ([`CliError::is_connect_timeout`]), а не как общий срок.
const CONNECT_GAP: Duration = Duration::from_millis(20);

/// Паузы повторов хуков ([`Retry::Hook`]): дальше — по последней, пока остаток срока клиента
/// больше паузы и [`DEADLINE_MIN`].
pub const HOOK_RETRY_PAUSES: [Duration; 5] = [
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
/// Паузы повторов команд, `zam mcp` и загрузок ([`Retry::Command`]): всего около 30 с — столько
/// длится перезапуск сервера при обновлении.
pub const COMMAND_RETRY_PAUSES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];

/// Повторы запроса при сбое сети (M8.9 T10; когда повторять — [`transient`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// Без повторов: `zam status` (быстрый ответ о доступности), процесс `zam hook late` (свои
    /// паузы), метка недоступности ([`Reach::single`]).
    Off,
    /// Хуки ([`Timeouts::Deadline`]): паузы [`HOOK_RETRY_PAUSES`], дальше по последней, пока
    /// остаток срока клиента больше паузы и [`DEADLINE_MIN`].
    Hook,
    /// Команды, `zam mcp`, загрузки: паузы [`COMMAND_RETRY_PAUSES`].
    Command,
}

impl Retry {
    /// Повторы профиля `t`: `zam status` — без повторов, хуки — [`Retry::Hook`], прочие —
    /// [`Retry::Command`]. Отладочная сборка или фича `test-hooks`: `ZAM_TEST_NET_RETRY=0` —
    /// без повторов (тесты с выключенным сервером иначе ждали бы весь круг; как
    /// `ZAM_TEST_LATE`).
    pub fn of(t: Timeouts) -> Retry {
        if test_retry_off() {
            return Retry::Off;
        }
        match t {
            Timeouts::Probe => Retry::Off,
            Timeouts::Deadline(_) => Retry::Hook,
            Timeouts::Transfer | Timeouts::Mcp | Timeouts::Download => Retry::Command,
        }
    }

    /// Пауза перед повтором номер `n` (с 0); `left` — остаток абсолютного срока клиента (у
    /// хуков). Повторов больше нет — `None`.
    pub fn pause(self, n: usize, left: Option<Duration>) -> Option<Duration> {
        match self {
            Retry::Off => None,
            Retry::Hook => {
                let p = HOOK_RETRY_PAUSES[n.min(HOOK_RETRY_PAUSES.len() - 1)];
                left.is_some_and(|l| l > p + DEADLINE_MIN).then_some(p)
            }
            Retry::Command => COMMAND_RETRY_PAUSES.get(n).copied(),
        }
    }
}

/// Повторы выключены тестовой переменной `ZAM_TEST_NET_RETRY=0` ([`Retry::of`]).
pub fn test_retry_off() -> bool {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var("ZAM_TEST_NET_RETRY").is_ok_and(|v| v.trim() == "0") {
        return true;
    }
    false
}

/// Одна попытка без повторов ([`Reach::single`]): `connect_max` — окно соединения не больше.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Single {
    pub connect_max: Option<Duration>,
}

/// Наблюдатель доступности сервера (M8.9 T10): что видит клиент — молчащий при соединении хост,
/// неудачный круг повторов, ответ сервера — и как идёт следующий запрос. Хуки — метка
/// недоступности в кэше проекта (`cmd::hook::reach`), `zam mcp` — [`Breaker`].
pub trait Reach: Send + Sync {
    /// Запрос идёт одной попыткой без повторов (`Some`), окно соединения — не больше
    /// `connect_max`; `None` — как обычно.
    fn single(&self) -> Option<Single>;
    /// Соединение не установилось за срок ([`CliError::is_connect_timeout`]).
    fn connect_timed_out(&self);
    /// Сбой сети или 502–504 остался после всех повторов (или срока соединения).
    fn round_failed(&self);
    /// Сервер ответил (кроме 502, 503, 504).
    fn reached(&self);
}

/// Пауза повторов долгоживущего процесса (`zam mcp`, M8.9 T10): весь круг повторов не удался —
/// следующие запросы в течение `hold` идут одной попыткой без повторов; первый ответ сервера
/// снимает паузу.
#[derive(Debug)]
pub struct Breaker {
    hold: Duration,
    until: std::sync::Mutex<Option<Instant>>,
}

impl Breaker {
    pub fn new(hold: Duration) -> Breaker {
        Breaker {
            hold,
            until: std::sync::Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.until.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Reach for Breaker {
    fn single(&self) -> Option<Single> {
        self.lock()
            .is_some_and(|u| Instant::now() < u)
            .then_some(Single { connect_max: None })
    }

    fn connect_timed_out(&self) {}

    fn round_failed(&self) {
        *self.lock() = Instant::now().checked_add(self.hold);
    }

    fn reached(&self) {
        *self.lock() = None;
    }
}

/// Ответ шлюза: сервер за прокси не готов (502, 503, 504) — повтор у идемпотентного запроса.
fn gateway(status: u16) -> bool {
    matches!(status, 502..=504)
}

/// Сбой, после которого запрос стоит повторить (M8.9 T10): сбой до отправки
/// ([`CliError::is_before_send`]) — у любого запроса; ответ 502, 503, 504 и обрыв уже начатого
/// запроса — только у идемпотентного (`idempotent`). Срок — нет: сервер не ответил или хост молчит
/// при соединении за отведённое время (у хуков — весь остаток срока), запрос не начат за сроком
/// клиента; ответ сервера с иной ошибкой — нет.
pub fn transient(e: &CliError, idempotent: bool) -> bool {
    if e.is_unsent() || e.is_timeout() {
        return false;
    }
    if e.is_before_send() {
        return true;
    }
    idempotent && (e.is_network() || e.http_status().is_some_and(gateway))
}

/// Запрос идемпотентен для повтора после отправки (M8.9 T10): `GET`, `PUT`, `DELETE`; `POST
/// /recall` и `POST /search` (чтение); запрос с ключом идемпотентности — поле тела
/// `idempotency_key` или заголовок `Idempotency-Key`.
pub fn idempotent(
    method: &str,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    let keyed = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("idempotency-key") && !v.trim().is_empty())
        || body
            .and_then(|b| b.get("idempotency_key"))
            .and_then(Value::as_str)
            .is_some_and(|k| !k.trim().is_empty());
    match method {
        "GET" | "HEAD" | "PUT" | "DELETE" => true,
        "POST" => keyed || matches!(path, "/recall" | "/search"),
        _ => keyed,
    }
}

pub fn agent(url: &str, t: Timeouts) -> ureq::Agent {
    let connect = match t {
        Timeouts::Probe => PROBE_CONNECT,
        _ => CONNECT_TIMEOUT,
    };
    let mut b = ureq::Agent::config_builder()
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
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
    /// Повторы при сбое сети (по профилю, [`Retry::of`]).
    retry: Retry,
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
            retry: Retry::of(t),
            reach: None,
        }
    }

    /// Сменить профиль таймаутов (`zam mcp` — [`Timeouts::Mcp`]); повторы — по новому профилю.
    pub fn set_timeouts(&mut self, t: Timeouts) {
        self.agent = agent(&self.base, t);
        self.deadline = deadline_of(t);
        self.retry = Retry::of(t);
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

    /// Срок запроса по абсолютному сроку клиента: остаток в момент отправки — на разрешение
    /// имени, соединение (без [`CONNECT_GAP`]: молчащий хост — срок соединения, а не общий) и весь
    /// запрос с чтением ответа. Остатка нет (меньше [`DEADLINE_MIN`]) — запрос не начинается:
    /// ошибка [`CliError::is_unsent`]. `connect_max` — окно соединения не больше (метка
    /// недоступности, [`Reach::single`]). Профили без срока — только окно соединения.
    fn timed<B>(
        &self,
        rb: RequestBuilder<B>,
        connect_max: Option<Duration>,
    ) -> Result<RequestBuilder<B>, CliError> {
        let Some(left) = self.deadline_left() else {
            return Ok(match connect_max {
                Some(c) => rb.config().timeout_connect(Some(c)).build(),
                None => rb,
            });
        };
        if left < DEADLINE_MIN {
            return Err(CliError::unsent());
        }
        let connect = left
            .checked_sub(CONNECT_GAP)
            .filter(|d| !d.is_zero())
            .unwrap_or(left);
        let connect = connect_max.map_or(connect, |c| connect.min(c));
        Ok(rb
            .config()
            .timeout_resolve(Some(left))
            .timeout_connect(Some(connect))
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
    fn prepare<B>(
        &self,
        rb: RequestBuilder<B>,
        connect_max: Option<Duration>,
    ) -> Result<RequestBuilder<B>, CliError> {
        let mut rb = self.timed(rb, connect_max)?;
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
    /// Запрос с повторами — одна запись с итогом последней попытки.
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

    /// Запрос с повторами при сбое сети (M8.9 T10, см. модуль): `attempt` — одна попытка с окном
    /// соединения не больше аргумента; `idempotent` — повтор и после отправки ([`transient`]).
    /// Наблюдатель доступности ([`Reach`]) велит одну попытку без повторов — так и идёт; ему же
    /// — исходы: молчащий хост, неудачный круг, ответ сервера. Ответ 502–504 без ошибки (`zam
    /// mcp` разбирает любой статус сам) повторяется, как ошибка с таким статусом.
    fn retrying(
        &self,
        idempotent: bool,
        mut attempt: impl FnMut(Option<Duration>) -> Result<Response<Body>, CliError>,
    ) -> Result<Response<Body>, CliError> {
        let single = self.reach.as_ref().and_then(|r| r.single());
        let retry = if single.is_some() {
            Retry::Off
        } else {
            self.retry
        };
        let connect_max = single.and_then(|s| s.connect_max);
        let mut n = 0;
        loop {
            let r = attempt(connect_max);
            let again = match &r {
                Ok(resp) => idempotent && gateway(resp.status().as_u16()),
                Err(e) => transient(e, idempotent),
            };
            self.note_reach(&r, again);
            if !again {
                return r;
            }
            match retry.pause(n, self.deadline_left()) {
                Some(p) => {
                    std::thread::sleep(p);
                    n += 1;
                }
                None => {
                    if let Some(x) = &self.reach {
                        x.round_failed();
                    }
                    return r;
                }
            }
        }
    }

    /// Исход попытки — наблюдателю доступности ([`Reach`]): ответ сервера (кроме 502–504) —
    /// `reached`; молчащий при соединении хост — `connect_timed_out` и (повторов у срока нет)
    /// `round_failed`. `again` — попытка будет повторена.
    fn note_reach(&self, r: &Result<Response<Body>, CliError>, again: bool) {
        let Some(x) = &self.reach else {
            return;
        };
        match r {
            Ok(resp) if !gateway(resp.status().as_u16()) => x.reached(),
            Err(e) if e.http_status().is_some_and(|s| !gateway(s)) => x.reached(),
            Err(e) if e.is_connect_timeout() => {
                x.connect_timed_out();
                if !again {
                    x.round_failed();
                }
            }
            _ => {}
        }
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
        let r = self.retrying(true, |cap| {
            let mut rb = self.prepare(self.agent.get(&self.url(path)), cap)?;
            for (k, v) in query {
                rb = rb.query(*k, *v);
            }
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(rb.call())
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
        let r = self.retrying(idem, |cap| {
            let mut rb = self.prepare(self.agent.post(&self.url(path)), cap)?;
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            self.check(rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(body), r)
    }

    /// DELETE `/api/v1{path}`.
    pub fn delete(&self, path: &str) -> Result<Response<Body>, CliError> {
        let r = self.retrying(true, |cap| {
            self.check(
                self.prepare(self.agent.delete(&self.url(path)), cap)?
                    .call(),
            )
        });
        self.observe(path, None, r)
    }

    /// DELETE `/api/v1{path}` с телом JSON (причина снятия пробы `DELETE /check/probes/{id}
    /// {reason}`, M7.4): у DELETE тело в ureq — только явно (`force_send_body`).
    pub fn delete_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let text = body.to_string();
        self.retrying(true, |cap| {
            let rb = self.prepare(self.agent.delete(&self.url(path)), cap)?;
            self.check(
                rb.force_send_body()
                    .content_type("application/json")
                    .send(text.as_bytes()),
            )
        })
    }

    /// PATCH JSON без `If-Match`.
    pub fn patch_json(&self, path: &str, body: &Value) -> Result<Response<Body>, CliError> {
        let idem = idempotent("PATCH", path, Some(body), &[]);
        let text = body.to_string();
        let r = self.retrying(idem, |cap| {
            let rb = self.prepare(self.agent.patch(&self.url(path)), cap)?;
            self.check(rb.content_type("application/json").send(text.as_bytes()))
        });
        self.observe(path, Some(body), r)
    }

    /// PATCH JSON с `If-Match: "<rev>"`.
    pub fn patch_json_if(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let idem = idempotent("PATCH", path, Some(body), &[]);
        let text = body.to_string();
        self.retrying(idem, |cap| {
            let rb = self
                .prepare(self.agent.patch(&self.url(path)), cap)?
                .header("If-Match", format!("\"{if_match}\""));
            self.check(rb.content_type("application/json").send(text.as_bytes()))
        })
    }

    /// PUT с `If-Match: "<rev>"`.
    pub fn put_json(
        &self,
        path: &str,
        body: &Value,
        if_match: i64,
    ) -> Result<Response<Body>, CliError> {
        let text = body.to_string();
        self.retrying(true, |cap| {
            let rb = self
                .prepare(self.agent.put(&self.url(path)), cap)?
                .header("If-Match", format!("\"{if_match}\""));
            self.check(rb.content_type("application/json").send(text.as_bytes()))
        })
    }

    /// PUT JSON без `If-Match` (готовое тело: размер пачки считает вызывающий).
    pub fn put_json_body(&self, path: &str, body: Vec<u8>) -> Result<Response<Body>, CliError> {
        let r = self.retrying(true, |cap| {
            let rb = self.prepare(self.agent.put(&self.url(path)), cap)?;
            self.check(rb.content_type("application/json").send(&body[..]))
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
            .prepare(self.agent.post(&self.url(path)), None)?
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
        let mut rb = self
            .prepare(self.agent.post(&self.url(path)), None)?
            .header("Content-Type", content_type)
            .header("Content-Length", len.to_string());
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        self.check(rb.send(ureq::SendBody::from_owned_reader(reader)))
    }

    /// POST сообщения JSON-RPC на `{base}/mcp` (stdio-прокси `zam mcp`, §13.2): ответ любого
    /// статуса — разбирает вызывающий; ошибка — только сетевая. Повторы — как у прочих запросов
    /// ([`Client::retrying`]); идемпотентен вызов инструмента с ключом идемпотентности в
    /// аргументах (`params.arguments.idempotency_key`).
    pub fn post_mcp(
        &self,
        body: &[u8],
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, CliError> {
        let idem = serde_json::from_slice::<Value>(body).is_ok_and(|v| {
            v["params"]["arguments"]["idempotency_key"]
                .as_str()
                .is_some_and(|k| !k.trim().is_empty())
        });
        self.retrying(idem, |cap| {
            let mut rb = self
                .prepare(self.agent.post(&format!("{}/mcp", self.base)), cap)?
                .header("Accept", "application/json, text/event-stream");
            for (k, v) in headers {
                rb = rb.header(*k, *v);
            }
            rb.content_type("application/json")
                .send(body)
                .inspect(note_server_version)
                .map_err(|e| net_error(&self.base, e))
        })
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
pub fn net_error(base: &str, e: ureq::Error) -> CliError {
    CliError {
        code: EXIT_UNREACHABLE,
        msg: format!("сервер {base} недоступен: {e}"),
        problem: None,
        timeout: timed_out(&e),
        network: true,
        unsent: false,
        before_send: before_send(&e),
        connect_timeout: matches!(e, ureq::Error::Timeout(ureq::Timeout::Connect)),
    }
}

/// Сбой до отправки запроса (M8.9 T10, [`CliError::is_before_send`]): имя не разрешилось
/// (`HostNotFound`; ошибка разрешения ОС — ввод-вывод без своего вида), соединение не создано, ввод-вывод
/// соединения — отказ, сеть или адрес недоступны. Ввод-вывод уже открытого соединения (обрыв,
/// сброс, конец потока, срок, неверные данные) — нет: запрос мог уйти.
fn before_send(e: &ureq::Error) -> bool {
    use std::io::ErrorKind as K;
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        ureq::Error::Io(io) => !matches!(
            io.kind(),
            K::ConnectionReset
                | K::ConnectionAborted
                | K::BrokenPipe
                | K::UnexpectedEof
                | K::TimedOut
                | K::WouldBlock
                | K::Interrupted
                | K::WriteZero
                | K::InvalidData
                | K::InvalidInput
                | K::Other
        ),
        _ => false,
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

    /// M8.9 T10: паузы повторов — у хуков 200, 500 мс, 1, 2, 4 с и дальше по 4 с, пока остаток
    /// срока больше паузы и `DEADLINE_MIN`; у команд — 1, 2, 4, 8, 15 с; `zam status` и
    /// выключенные — без повторов.
    #[test]
    fn retry_pauses_by_profile() {
        let ms = Duration::from_millis;
        let s = Duration::from_secs;
        let far = Some(s(3600));
        let hook: Vec<_> = (0..7).map(|n| Retry::Hook.pause(n, far)).collect();
        assert_eq!(
            hook,
            [ms(200), ms(500), s(1), s(2), s(4), s(4), s(4)].map(Some)
        );
        // остаток срока не вмещает паузу и шаг таймера — повторов нет
        assert_eq!(Retry::Hook.pause(0, Some(ms(216))), None);
        assert_eq!(Retry::Hook.pause(0, Some(ms(217))), Some(ms(200)));
        assert_eq!(Retry::Hook.pause(4, Some(s(4))), None);
        assert_eq!(Retry::Hook.pause(0, None), None);
        let cmd: Vec<_> = (0..6).map(|n| Retry::Command.pause(n, None)).collect();
        assert_eq!(
            cmd,
            [
                Some(s(1)),
                Some(s(2)),
                Some(s(4)),
                Some(s(8)),
                Some(s(15)),
                None
            ]
        );
        assert_eq!(COMMAND_RETRY_PAUSES.iter().sum::<Duration>(), s(30));
        assert_eq!(Retry::Off.pause(0, far), None);
        if !test_retry_off() {
            assert_eq!(Retry::of(Timeouts::Probe), Retry::Off);
            assert_eq!(Retry::of(Timeouts::Transfer), Retry::Command);
            assert_eq!(Retry::of(Timeouts::Mcp), Retry::Command);
            assert_eq!(Retry::of(Timeouts::Download), Retry::Command);
            assert_eq!(Retry::of(Timeouts::Deadline(Instant::now())), Retry::Hook);
        }
        // соединение у команд, `zam mcp` и загрузок — 10 с, у `zam status` — 2 с
        let t = |p| agent("http://127.0.0.1:1", p).config().timeouts();
        for p in [Timeouts::Transfer, Timeouts::Mcp, Timeouts::Download] {
            assert_eq!(t(p).connect, Some(s(10)), "{p:?}");
            assert_eq!(t(p).resolve, Some(s(10)), "{p:?}");
        }
        assert_eq!(t(Timeouts::Probe).connect, Some(s(2)));
    }

    /// M8.9 T10: что повторять. Сбой до отправки — у любого запроса; 502–504 и обрыв начатого
    /// запроса — только у идемпотентного; срок (в том числе соединения), запрос не начатый за
    /// сроком и ответ сервера с иной ошибкой — нет.
    #[test]
    fn transient_failures() {
        use std::io::{Error, ErrorKind};
        let io = |k: ErrorKind| net_error("http://x", ureq::Error::Io(Error::from(k)));
        let refused = io(ErrorKind::ConnectionRefused);
        assert!(refused.is_before_send() && !refused.is_connect_timeout());
        assert!(transient(&refused, false) && transient(&refused, true));
        let dns = net_error("http://x", ureq::Error::HostNotFound);
        assert!(transient(&dns, false));
        // ошибка разрешения имени ОС — ввод-вывод без своего вида
        let gai = net_error(
            "http://x",
            ureq::Error::Io(Error::from_raw_os_error(if cfg!(windows) {
                11001
            } else {
                -2
            })),
        );
        assert!(
            gai.is_before_send() || !cfg!(windows),
            "WSAHOST_NOT_FOUND: {gai}"
        );
        for k in [ErrorKind::HostUnreachable, ErrorKind::NetworkUnreachable] {
            assert!(transient(&io(k), false), "{k:?}");
        }
        let reset = io(ErrorKind::ConnectionReset);
        assert!(!reset.is_before_send());
        assert!(!transient(&reset, false) && transient(&reset, true));
        let connect = net_error("http://x", ureq::Error::Timeout(ureq::Timeout::Connect));
        assert!(connect.is_connect_timeout() && connect.is_timeout());
        assert!(!transient(&connect, true));
        let global = net_error("http://x", ureq::Error::Timeout(ureq::Timeout::Global));
        assert!(!global.is_connect_timeout() && !transient(&global, true));
        assert!(!transient(&CliError::unsent(), true));
        let status =
            |s: u16| CliError::with_problem(2, "x", Some(serde_json::json!({"status": s})));
        for s in [502, 503, 504] {
            assert!(
                transient(&status(s), true) && !transient(&status(s), false),
                "{s}"
            );
        }
        for s in [500, 501, 404, 409, 429] {
            assert!(!transient(&status(s), true), "{s}");
        }
    }

    /// M8.9 T10: идемпотентны `GET`, `PUT`, `DELETE`, `POST /recall`, `POST /search` и запрос с
    /// ключом идемпотентности в теле или заголовке.
    #[test]
    fn idempotent_requests() {
        use serde_json::json;
        assert!(idempotent("GET", "/notes", None, &[]));
        assert!(idempotent("PUT", "/sessions/x/snapshot", None, &[]));
        assert!(idempotent("DELETE", "/x", None, &[]));
        assert!(idempotent("POST", "/recall", Some(&json!({})), &[]));
        assert!(idempotent("POST", "/search?x=1", Some(&json!({})), &[]));
        assert!(!idempotent(
            "POST",
            "/log",
            Some(&json!({"title": "t"})),
            &[]
        ));
        assert!(idempotent(
            "POST",
            "/log",
            Some(&json!({"idempotency_key": "k1"})),
            &[]
        ));
        assert!(!idempotent(
            "POST",
            "/log",
            Some(&json!({"idempotency_key": " "})),
            &[]
        ));
        assert!(idempotent(
            "POST",
            "/blobs",
            None,
            &[("Idempotency-Key", "k")]
        ));
        assert!(!idempotent("PATCH", "/sessions/x", Some(&json!({})), &[]));
        assert!(idempotent(
            "PATCH",
            "/x",
            Some(&json!({"idempotency_key": "k"})),
            &[]
        ));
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
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let mut c = hook_client(&url, 8000);
        c.set_retry(Retry::Off);
        let e = c.get("/x", &[]).unwrap_err();
        assert!(e.is_before_send(), "{e}");
    }

    /// M8.9 T10 (красный шаг): 503 на `POST` без ключа идемпотентности не повторяется; с ключом и
    /// у `GET` — повторяется, и второй ответ (200) доходит.
    #[test]
    fn gateway_retried_only_for_idempotent() {
        use serde_json::json;
        let (url, n) = serve(vec![503]);
        let e = hook_client(&url, 3000)
            .post_json("/log", &json!({"title": "t"}))
            .unwrap_err();
        assert_eq!(e.http_status(), Some(503));
        assert_eq!(
            n.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "без повтора"
        );
        let (url, n) = serve(vec![503]);
        let _ = hook_client(&url, 1500).post_json_with(
            "/log",
            &json!({"title": "t"}),
            &[("Idempotency-Key", "k")],
        );
        assert!(
            n.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "с ключом — повтор"
        );
        let (url, n) = serve(vec![503, 200]);
        let r = hook_client(&url, 3000).get("/x", &[]);
        assert!(r.is_ok(), "{:?}", r.err());
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 2);
        let (url, n) = serve(vec![502, 200]);
        let r = hook_client(&url, 3000).post_json("/recall", &json!({"event": "prompt"}));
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
    }

    /// Наблюдатель для тестов: что велено (`single`) и что увидено.
    #[derive(Default)]
    struct Rec {
        single: std::sync::Mutex<Option<Single>>,
        seen: std::sync::Mutex<Vec<&'static str>>,
    }

    impl Rec {
        fn push(&self, e: &'static str) {
            self.seen.lock().unwrap().push(e);
        }
        fn take(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.seen.lock().unwrap())
        }
    }

    impl Reach for Rec {
        fn single(&self) -> Option<Single> {
            *self.single.lock().unwrap()
        }
        fn connect_timed_out(&self) {
            self.push("connect");
        }
        fn round_failed(&self) {
            self.push("round");
        }
        fn reached(&self) {
            self.push("reached");
        }
    }

    /// M8.9 T10 (красный шаг): срок соединения — наблюдателю и без повторов; велено «одна
    /// попытка» — окно соединения не больше 1 с и повторов нет даже у отказа; ответ сервера
    /// снимает.
    #[test]
    fn reach_sees_connect_timeout_and_limits_attempts() {
        let rec = Arc::new(Rec::default());
        let mut c = hook_client("http://127.0.0.1:1", 10_000);
        c.set_reach(Some(rec.clone()));
        let mut caps = Vec::new();
        let r = c.retrying(true, |cap| {
            caps.push(cap);
            Err(net_error(
                "http://x",
                ureq::Error::Timeout(ureq::Timeout::Connect),
            ))
        });
        assert!(r.unwrap_err().is_connect_timeout());
        assert_eq!(caps, [None], "срок соединения не повторяется");
        assert_eq!(rec.take(), ["connect", "round"]);
        // велено «одна попытка»: окно 1 с, отказ не повторяется
        *rec.single.lock().unwrap() = Some(Single {
            connect_max: Some(Duration::from_secs(1)),
        });
        let mut caps = Vec::new();
        let r = c.retrying(false, |cap| {
            caps.push(cap);
            Err(net_error(
                "http://x",
                ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
            ))
        });
        assert!(r.unwrap_err().is_before_send());
        assert_eq!(caps, [Some(Duration::from_secs(1))]);
        assert_eq!(rec.take(), ["round"]);
        // ответ сервера (и с ошибкой, кроме 502–504) — «достучался»
        let (url, _) = serve(vec![404]);
        let mut c = hook_client(&url, 3000);
        c.set_reach(Some(rec.clone()));
        assert_eq!(c.get("/x", &[]).unwrap_err().http_status(), Some(404));
        assert_eq!(rec.take(), ["reached"]);
        // без метки: отказ повторяется, пока есть срок
        *rec.single.lock().unwrap() = None;
        let mut n = 0;
        let c = {
            let mut c = hook_client("http://127.0.0.1:1", 1500);
            c.set_reach(Some(rec.clone()));
            c
        };
        let _ = c.retrying(false, |_| {
            n += 1;
            Err(net_error(
                "http://x",
                ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
            ))
        });
        assert_eq!(n, 3, "попытки в 0, 200 и 700 мс; на паузу 1 с остатка нет");
        assert_eq!(rec.take(), ["round"]);
    }

    /// M8.9 T10: окно соединения хука кончается раньше общего срока — молчащий хост ureq отдаёт
    /// сроком соединения. Адрес без ответа (10.255.255.1) в сети, которая сразу отвечает
    /// «недоступна», проверку пропускает.
    #[test]
    fn silent_host_is_connect_timeout() {
        let c = hook_client("http://10.255.255.1:7700", 400);
        let e = c.get("/x", &[]).unwrap_err();
        if e.is_timeout() {
            assert!(
                e.is_connect_timeout(),
                "молчащий хост — не срок соединения: {e}"
            );
        } else {
            eprintln!("SKIP silent_host_is_connect_timeout: {e}");
        }
    }

    /// M8.9 T10: пауза повторов `zam mcp` — после неудачного круга одна попытка до конца паузы,
    /// ответ сервера снимает.
    #[test]
    fn breaker_holds_and_resets() {
        let b = Breaker::new(Duration::from_secs(60));
        assert_eq!(b.single(), None);
        b.round_failed();
        assert_eq!(b.single(), Some(Single { connect_max: None }));
        b.reached();
        assert_eq!(b.single(), None);
        let short = Breaker::new(Duration::from_millis(1));
        short.round_failed();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(short.single(), None, "пауза кончилась");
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
