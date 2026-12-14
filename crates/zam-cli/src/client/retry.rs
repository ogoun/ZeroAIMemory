//! Политика повторов при сбое сети (M8.9 T10): что повторять ([`transient`], [`idempotent`]),
//! почему запрос не дошёл до службы ([`NoContact`]), паузы ([`Retry`]) и наблюдатель доступности
//! ([`Reach`], [`Breaker`]). Сам круг повторов ведёт [`super::Client::retrying`].
//!
//! **Модель недоступности.** Сервер считается недоступным ([`Reach::unreachable`]) в двух случаях:
//! - соединение не установилось за срок, а окно попытки было не меньше [`SILENT_MIN`] — хост
//!   молчит ([`NoContact::Timeout`]). Окно меньше порога ничего не значит: на Windows отказ
//!   закрытого порта приходит через ≈ 2 с (повторы SYN), и при окне 0,5–1,5 с он выглядит сроком;
//! - каждая попытка круга повторов — сбой до отправки (отказ, сброс при соединении, имя не
//!   разрешилось, сеть недоступна) или ответ 502, 503, 504, а круг длился не меньше
//!   [`ROUND_MIN`]. Причина — «служба не принимает соединения» (и прочие [`NoContact`] сбоя), а
//!   если в круге был хоть один ответ 502–504 — «служба за прокси не отвечает» ([`NoContact::Gateway`]:
//!   за обратным прокси, например Traefik, остановленная служба отвечает так, а не отказом).
//!   Круг с ответом 502–504 засчитывается только из двух попыток и больше: одиночный медленный
//!   504 (срок прокси у неповторяемого запроса) о недоступности службы не говорит.
//!   Обрыв уже отправленного запроса и любой другой ответ круг «недоступности» прерывают.
//!
//! Пока наблюдатель велит ([`Reach::single`]), запрос идёт одной попыткой без повторов; такая
//! попытка недоступность не отмечает (и метку не продлевает). Любой ответ сервера, кроме 502–504,
//! — [`Reach::reached`].
use std::fmt;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::Body;
use ureq::http::Response;

use super::wire::Stage;
use super::{CliError, DEADLINE_MIN, Timeouts};

/// Паузы повторов хуков ([`Retry::Hook`]): дальше — по последней, пока после паузы остаётся окно
/// не меньше [`SILENT_MIN`].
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

/// Порог «хост молчит»: срок соединения значит молчание хоста, только если окно попытки было не
/// меньше. На Windows отказ закрытого порта приходит через ≈ 2 с (стек повторяет SYN после RST;
/// замер: окна 0,5, 1,0 и 1,5 с — срок, окно 3 с — отказ через 2,03 с), так что попытка с окном
/// меньше порога не отличает отказ от молчания. Повтор с окном меньше порога не начинается
/// ([`Retry::pause`], [`super::Client::retrying`]).
pub const SILENT_MIN: Duration = Duration::from_millis(3000);

/// Круг повторов из одних сбоев до отправки и ответов 502–504 не короче этого — служба не
/// принимает соединения или не отвечает за прокси ([`Reach::unreachable`]). Короче — перезапуск
/// сервера, его переживает следующий круг.
pub const ROUND_MIN: Duration = Duration::from_millis(5000);

/// Запас окна сверх [`SILENT_MIN`] и [`DEADLINE_MIN`] после укороченной паузы хука
/// ([`Retry::pause`]). Повтор без полного окна не начинается ([`super::Client::retrying`]), а сон
/// под нагрузкой (Windows, занятая машина) затягивается дольше шага таймера: без запаса уже
/// запланированная последняя попытка терялась бы из-за опоздания сна на десятки миллисекунд.
pub const PAUSE_SLACK: Duration = Duration::from_millis(150);

/// Повторы запроса при сбое сети (когда повторять — [`transient`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// Без повторов: `zam status` (быстрый ответ о доступности), процесс `zam hook late` (свои
    /// паузы), одна попытка по велению наблюдателя ([`Reach::single`]).
    Off,
    /// Хуки ([`Timeouts::Deadline`]): паузы [`HOOK_RETRY_PAUSES`], дальше по последней, пока после
    /// паузы остаётся окно не меньше [`SILENT_MIN`].
    Hook,
    /// Команды, `zam mcp`, загрузки: паузы [`COMMAND_RETRY_PAUSES`].
    Command,
    /// Тесты: свои паузы (круг команд длится около 30 с).
    #[cfg(test)]
    Fixed(&'static [Duration]),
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
            Timeouts::Probe | Timeouts::ProxyRecord => Retry::Off,
            Timeouts::Deadline(_) => Retry::Hook,
            Timeouts::Transfer | Timeouts::Mcp | Timeouts::Download => Retry::Command,
        }
    }

    /// Пауза перед повтором номер `n` (с 0); `left` — остаток абсолютного срока клиента (у
    /// хуков). Повторов больше нет — `None`. У хуков после паузы остаётся окно не меньше
    /// [`SILENT_MIN`] с запасом на шаг таймера [`DEADLINE_MIN`] и опоздание сна [`PAUSE_SLACK`]:
    /// пауза, после которой окна не хватит, укорачивается — последний повтор начинается с полным
    /// окном; короче первой паузы — повторов нет.
    pub fn pause(self, n: usize, left: Option<Duration>) -> Option<Duration> {
        match self {
            Retry::Off => None,
            Retry::Hook => {
                let p = HOOK_RETRY_PAUSES[n.min(HOOK_RETRY_PAUSES.len() - 1)];
                let room = left?.checked_sub(SILENT_MIN + DEADLINE_MIN + PAUSE_SLACK)?;
                let p = p.min(room);
                (p >= HOOK_RETRY_PAUSES[0]).then_some(p)
            }
            Retry::Command => COMMAND_RETRY_PAUSES.get(n).copied(),
            #[cfg(test)]
            Retry::Fixed(p) => p.get(n).copied(),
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

/// Почему запрос не дошёл до службы: сбой до отправки ([`CliError::no_contact`]) или — только как
/// причина недоступности ([`Down`]) — ответы прокси 502–504.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoContact {
    /// Соединение не установилось за срок (имя не разрешилось или хост не ответил на
    /// соединение). Хост молчит — если окно попытки было не меньше [`SILENT_MIN`]. Это срок
    /// ([`CliError::is_timeout`]), он не повторяется.
    Timeout,
    /// Отказ или сброс соединения до отправки: служба не принимает соединения.
    Refused,
    /// Имя сервера не разрешилось.
    Unresolved,
    /// Сеть или адрес недоступны.
    Unreachable,
    /// Прокси ответил 502, 503 или 504: служба за ним не отвечает. Это не сбой до отправки —
    /// [`CliError::no_contact`] её не даёт; только причина круга недоступности ([`Down`]).
    Gateway,
}

impl fmt::Display for NoContact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NoContact::Timeout => "хост не отвечает",
            NoContact::Refused => "служба не принимает соединения",
            NoContact::Unresolved => "имя сервера не разрешается",
            NoContact::Unreachable => "сеть до сервера недоступна",
            NoContact::Gateway => "служба за прокси не отвечает (502–504)",
        })
    }
}

/// Сбой до отправки запроса по ошибке ureq `e` и этапу попытки `stage` ([`super::wire`]); иначе —
/// `None` (запрос мог уйти, или это не сбой сети). Разрешающий список: неизвестный вид ошибки —
/// «после отправки».
///
/// - Этап известен: до передачи байтов ([`Stage::Sent`]) — срок до соединения; ошибка
///   распознавателя имени (любой ввод-вывод на этапе [`Stage::Start`]); отказ, сброс, обрыв
///   соединения и недоступность сети на этапе соединения. Ошибки TLS, протокола, адреса — нет.
/// - Этап неизвестен (запрос мимо [`super::Client`]): только сбои, которые бывают лишь до
///   соединения, — отказ, адрес недоступен, имя не найдено (в том числе коды распознавателя
///   Windows), срок разрешения имени и соединения.
pub(super) fn no_contact(e: &ureq::Error, stage: Option<Stage>) -> Option<NoContact> {
    use std::io::ErrorKind as K;
    use ureq::Error as E;
    match stage {
        None => match e {
            E::HostNotFound => Some(NoContact::Unresolved),
            E::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect) => Some(NoContact::Timeout),
            E::Io(io) if resolver_code(io) => Some(NoContact::Unresolved),
            E::Io(io) => match io.kind() {
                K::ConnectionRefused => Some(NoContact::Refused),
                K::AddrNotAvailable => Some(NoContact::Unreachable),
                _ => None,
            },
            _ => None,
        },
        Some(Stage::Sent) => None,
        Some(s) => match e {
            E::Timeout(_) => (s < Stage::Connected).then_some(NoContact::Timeout),
            E::HostNotFound => Some(NoContact::Unresolved),
            E::ConnectionFailed => Some(NoContact::Unreachable),
            E::Io(_) if s == Stage::Start => Some(NoContact::Unresolved),
            E::Io(io) if resolver_code(io) => Some(NoContact::Unresolved),
            E::Io(io) => match io.kind() {
                K::ConnectionRefused
                | K::ConnectionReset
                | K::ConnectionAborted
                | K::NotConnected
                | K::BrokenPipe
                | K::UnexpectedEof => Some(NoContact::Refused),
                K::AddrNotAvailable
                | K::HostUnreachable
                | K::NetworkUnreachable
                | K::NetworkDown => Some(NoContact::Unreachable),
                K::TimedOut | K::WouldBlock if s < Stage::Connected => Some(NoContact::Timeout),
                _ => None,
            },
            _ => None,
        },
    }
}

/// Код ошибки распознавателя имени Windows: `WSAHOST_NOT_FOUND` (11001), `WSATRY_AGAIN` (11002),
/// `WSANO_DATA` (11004). На unix ошибки `getaddrinfo` кода ОС не несут — их узнаёт этап попытки.
fn resolver_code(io: &std::io::Error) -> bool {
    cfg!(windows) && matches!(io.raw_os_error(), Some(11001 | 11002 | 11004))
}

/// Ответ шлюза: сервер за прокси не готов (502, 503, 504) — повтор у идемпотентного запроса.
pub fn gateway(status: u16) -> bool {
    matches!(status, 502..=504)
}

/// Сбой, после которого запрос стоит повторить: сбой до отправки ([`CliError::is_before_send`]) —
/// у любого запроса; ответ 502, 503, 504 и обрыв уже начатого запроса — только у идемпотентного
/// (`idempotent`). Срок — нет: сервер не ответил или хост молчит при соединении за отведённое
/// время, запрос не начат за сроком клиента; ответ сервера с иной ошибкой — нет.
pub fn transient(e: &CliError, idempotent: bool) -> bool {
    if e.is_unsent() || e.is_timeout() {
        return false;
    }
    if e.is_before_send() {
        return true;
    }
    idempotent && (e.is_network() || e.http_status().is_some_and(gateway))
}

/// Запрос идемпотентен для повтора после отправки: `GET`, `HEAD`, `PUT`, `DELETE`; `POST /recall` и
/// `POST /search` (чтение); запрос с ключом идемпотентности — поле тела `idempotency_key` или
/// заголовок `Idempotency-Key`. Условный запрос (`If-Match`, `If-None-Match`) небезопасного метода
/// — нет: повтор после потерянного успеха дал бы 412 или 404. Безопасный метод (`GET`, `HEAD`) с
/// условием — да: повтор не меняет сервер и даёт тот же исход (200 или 304).
pub fn idempotent(
    method: &str,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    let header = |name: &str| {
        headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case(name) && !v.trim().is_empty())
    };
    let keyed = header("idempotency-key")
        || body
            .and_then(|b| b.get("idempotency_key"))
            .and_then(Value::as_str)
            .is_some_and(|k| !k.trim().is_empty());
    match method {
        "GET" | "HEAD" => true,
        _ if header("if-match") || header("if-none-match") => false,
        "PUT" | "DELETE" => true,
        "POST" => keyed || matches!(path, "/recall" | "/search"),
        _ => keyed,
    }
}

/// Причина повтора простыми словами (строка команды при повторе, [`notice`]): почему запрос не
/// дошёл, статус шлюза или обрыв.
pub fn cause(e: &CliError) -> String {
    match (e.no_contact(), e.http_status()) {
        (Some(why), _) => why.to_string(),
        (None, Some(s)) => format!("HTTP {s}"),
        (None, None) => "обрыв соединения".to_string(),
    }
}

/// Строка команды при повторе (в stderr, и у `--json`): «сервер недоступен (<причина>), повтор
/// через N с…».
pub fn notice(cause: &str, pause: Duration) -> String {
    let s = pause.as_secs_f64();
    let n = if pause.subsec_millis() == 0 {
        format!("{}", pause.as_secs())
    } else {
        format!("{s:.1}").replace('.', ",")
    };
    format!("сервер недоступен ({cause}), повтор через {n} с…")
}

/// Одна попытка без повторов ([`Reach::single`]): `connect_max` — окно соединения не больше.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Single {
    pub connect_max: Option<Duration>,
}

/// Сервер недоступен ([`Reach::unreachable`]): причина и за сколько это выяснилось (окно
/// соединения у [`NoContact::Timeout`], длительность круга повторов у прочих).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Down {
    pub why: NoContact,
    pub after: Duration,
}

/// Круг повторов одного запроса ([`super::Client::retrying`]): начало и признаки недоступности
/// (модель — в описании модуля).
pub(super) struct Round {
    pub(super) t0: Instant,
    /// Каждая попытка — сбой до отправки или ответ 502–504.
    down_only: bool,
    /// Был ответ 502–504.
    via_proxy: bool,
    /// Попыток в круге.
    attempts: u32,
}

impl Round {
    pub(super) fn new() -> Round {
        Round {
            t0: Instant::now(),
            down_only: true,
            via_proxy: false,
            attempts: 0,
        }
    }

    /// Учесть исход попытки `r`.
    pub(super) fn add(&mut self, r: &Result<Response<Body>, CliError>) {
        let gw = gateway_of(r);
        self.down_only &= gw || matches!(r, Err(e) if e.is_before_send());
        self.via_proxy |= gw;
        self.attempts += 1;
    }

    /// Причина недоступности по кругу с итогом `last`: каждая попытка — сбой до отправки или
    /// ответ 502–504; был такой ответ — [`NoContact::Gateway`] (только при двух попытках и
    /// больше: один медленный 504 — срок прокси, а не остановленная служба), иначе — причина
    /// последнего сбоя. Иной исход хоть одной попытки — `None`. Длительность круга сверяет
    /// вызывающий.
    pub(super) fn why(&self, last: &Result<Response<Body>, CliError>) -> Option<NoContact> {
        if !self.down_only {
            return None;
        }
        if self.via_proxy {
            return (self.attempts >= 2).then_some(NoContact::Gateway);
        }
        last.as_ref().err().and_then(CliError::no_contact)
    }
}

/// Исход попытки — ответ 502, 503 или 504 (ответ как есть или ошибка со статусом ответа).
fn gateway_of(r: &Result<Response<Body>, CliError>) -> bool {
    match r {
        Ok(resp) => gateway(resp.status().as_u16()),
        Err(e) => e.http_status().is_some_and(gateway),
    }
}

/// Наблюдатель доступности сервера (модель — в описании модуля): как идёт следующий запрос и что
/// увидел клиент. Хуки — метка недоступности в кэше проекта (`cmd::hook::reach`), `zam mcp` —
/// [`Breaker`].
pub trait Reach: Send + Sync {
    /// Запрос идёт одной попыткой без повторов (`Some`), окно соединения — не больше
    /// `connect_max`; `None` — как обычно.
    fn single(&self) -> Option<Single>;
    /// Сервер недоступен: хост молчит в полном окне или круг из одних сбоев до отправки и ответов
    /// 502–504 длился не меньше [`ROUND_MIN`]. Под [`Reach::single`] не зовётся.
    fn unreachable(&self, down: Down);
    /// Сервер ответил (кроме 502, 503, 504).
    fn reached(&self);
}

/// Пауза повторов долгоживущего процесса (`zam mcp`): сервер недоступен ([`Reach::unreachable`])
/// — следующие запросы в течение `hold` идут одной попыткой без повторов; первый ответ сервера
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

    fn unreachable(&self, _down: Down) {
        *self.lock() = Instant::now().checked_add(self.hold);
    }

    fn reached(&self) {
        *self.lock() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{agent, net_error, net_error_at};
    use super::*;

    /// Паузы повторов: у хуков 200, 500 мс, 1, 2, 4 с и дальше по 4 с, пока после паузы остаётся
    /// окно не меньше `SILENT_MIN` (+ шаг таймера и `PAUSE_SLACK`): последняя пауза укорачивается,
    /// короче первой — повторов нет; у команд — 1, 2, 4, 8, 15 с; `zam status` и выключенные —
    /// без повторов.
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
        // после паузы — окно не меньше 3 с, шага таймера и запаса на опоздание сна (16 + 150 мс)
        assert_eq!(Retry::Hook.pause(0, Some(ms(3365))), None);
        assert_eq!(Retry::Hook.pause(0, Some(ms(3366))), Some(ms(200)));
        assert_eq!(Retry::Hook.pause(4, Some(s(8))), Some(s(4)));
        assert_eq!(
            Retry::Hook.pause(4, Some(ms(6300))),
            Some(ms(3134)),
            "последняя пауза укорочена"
        );
        assert_eq!(Retry::Hook.pause(3, Some(ms(3100))), None);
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
        let t = |p| agent(p).config().timeouts();
        for p in [Timeouts::Transfer, Timeouts::Mcp, Timeouts::Download] {
            assert_eq!(t(p).connect, Some(s(10)), "{p:?}");
            assert_eq!(t(p).resolve, Some(s(10)), "{p:?}");
        }
        assert_eq!(t(Timeouts::Probe).connect, Some(s(2)));
    }

    /// Ревью T10, A-I2: что повторять — разрешающий список. Этап попытки известен: до передачи —
    /// отказ, сброс, недоступность сети, ошибка распознавателя (любой ввод-вывод до разрешения
    /// имени); после передачи — ничего. Этап неизвестен — только сбои, возможные лишь до
    /// соединения; `HostUnreachable` и прочие — «после отправки»: неидемпотентный запрос не
    /// повторяется. 502–504 и обрыв — только у идемпотентного; срок — нет.
    #[test]
    fn transient_failures() {
        use std::io::{Error, ErrorKind};
        let io = |k: ErrorKind| ureq::Error::Io(Error::from(k));
        let at = |e: ureq::Error, s: Stage| net_error_at("http://x", e, Some(s));
        // этап неизвестен
        let refused = net_error("http://x", io(ErrorKind::ConnectionRefused));
        assert_eq!(refused.no_contact(), Some(NoContact::Refused));
        assert!(refused.is_before_send() && !refused.is_connect_timeout());
        assert!(transient(&refused, false) && transient(&refused, true));
        let dns = net_error("http://x", ureq::Error::HostNotFound);
        assert!(transient(&dns, false));
        for k in [
            ErrorKind::HostUnreachable,
            ErrorKind::NetworkUnreachable,
            ErrorKind::NetworkDown,
            ErrorKind::NotConnected,
            ErrorKind::ConnectionReset,
            ErrorKind::Other,
        ] {
            let e = net_error("http://x", io(k));
            assert!(!e.is_before_send(), "{k:?}");
            assert!(
                !transient(&e, false),
                "{k:?}: неидемпотентный не повторяется"
            );
            assert!(transient(&e, true), "{k:?}: идемпотентный — повтор обрыва");
        }
        // код распознавателя Windows; на unix кода ОС нет — без этапа «после отправки»
        let gai = net_error("http://x", ureq::Error::Io(Error::from_raw_os_error(11001)));
        assert_eq!(
            gai.is_before_send(),
            cfg!(windows),
            "WSAHOST_NOT_FOUND: {gai}"
        );
        // этап известен: ошибка распознавателя (unix: `getaddrinfo` без кода ОС) — до отправки
        let lookup = at(
            ureq::Error::Io(Error::other("failed to lookup address information")),
            Stage::Start,
        );
        assert_eq!(lookup.no_contact(), Some(NoContact::Unresolved));
        assert!(transient(&lookup, false));
        for k in [
            ErrorKind::HostUnreachable,
            ErrorKind::NetworkUnreachable,
            ErrorKind::ConnectionReset,
            ErrorKind::UnexpectedEof,
        ] {
            let e = at(io(k), Stage::Connecting);
            assert!(e.is_before_send(), "{k:?} при соединении");
            assert!(transient(&e, false), "{k:?} при соединении — повтор");
            let e = at(io(k), Stage::Sent);
            assert!(
                !e.is_before_send() && !transient(&e, false),
                "{k:?} после передачи"
            );
        }
        // TLS и прочее при соединении — не сбой сети
        let tls = at(io(ErrorKind::InvalidData), Stage::Connecting);
        assert!(!tls.is_before_send() && !transient(&tls, false));
        // срок до соединения — «хост молчит», не повтор; после передачи — просто срок
        for (e, s) in [
            (
                ureq::Error::Timeout(ureq::Timeout::Global),
                Stage::Connecting,
            ),
            (ureq::Error::Timeout(ureq::Timeout::Resolve), Stage::Start),
            (
                ureq::Error::Timeout(ureq::Timeout::Connect),
                Stage::Resolved,
            ),
        ] {
            let e = at(e, s);
            assert!(e.is_connect_timeout() && e.is_timeout(), "{e} на {s:?}");
            assert!(!transient(&e, true));
        }
        let late = at(ureq::Error::Timeout(ureq::Timeout::Global), Stage::Sent);
        assert!(late.is_timeout() && !late.is_connect_timeout());
        let connect = net_error("http://x", ureq::Error::Timeout(ureq::Timeout::Connect));
        assert!(connect.is_connect_timeout() && !transient(&connect, true));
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

    /// Идемпотентны `GET`, `HEAD`, `PUT`, `DELETE`, `POST /recall`, `POST /search` и запрос с
    /// ключом идемпотентности в теле или заголовке; условный запрос небезопасного метода — нет
    /// (ревью T10, A-m3), безопасного — да.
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
        assert!(!idempotent(
            "POST",
            "/blobs",
            None,
            &[("Idempotency-Key", " ")]
        ));
        assert!(!idempotent("PATCH", "/sessions/x", Some(&json!({})), &[]));
        assert!(idempotent(
            "PATCH",
            "/x",
            Some(&json!({"idempotency_key": "k"})),
            &[]
        ));
        // условные: небезопасный метод — нет, безопасный — да
        assert!(!idempotent("PUT", "/x", None, &[("If-Match", "\"3\"")]));
        assert!(!idempotent("DELETE", "/x", None, &[("if-match", "\"3\"")]));
        assert!(!idempotent("PUT", "/x", None, &[("If-None-Match", "*")]));
        assert!(!idempotent(
            "PATCH",
            "/x",
            Some(&json!({"idempotency_key": "k"})),
            &[("If-Match", "\"1\"")]
        ));
        assert!(idempotent("GET", "/x", None, &[("If-None-Match", "\"e\"")]));
    }

    /// Ревью T10, A-m6: строка команды при повторе — причина и пауза.
    #[test]
    fn retry_notice_text() {
        use std::io::{Error, ErrorKind};
        let refused = net_error(
            "http://x",
            ureq::Error::Io(Error::from(ErrorKind::ConnectionRefused)),
        );
        assert_eq!(
            notice(&cause(&refused), Duration::from_secs(2)),
            "сервер недоступен (служба не принимает соединения), повтор через 2 с…"
        );
        let busy = CliError::with_problem(2, "x", Some(serde_json::json!({"status": 503})));
        assert_eq!(cause(&busy), "HTTP 503");
        let cut = net_error(
            "http://x",
            ureq::Error::Io(Error::from(ErrorKind::ConnectionReset)),
        );
        assert_eq!(cause(&cut), "обрыв соединения");
        assert_eq!(
            notice("x", Duration::from_millis(1500)),
            "сервер недоступен (x), повтор через 1,5 с…"
        );
    }

    /// Пауза повторов `zam mcp`: сервер недоступен — одна попытка до конца паузы, ответ сервера
    /// снимает.
    #[test]
    fn breaker_holds_and_resets() {
        let down = Down {
            why: NoContact::Refused,
            after: Duration::from_secs(30),
        };
        let b = Breaker::new(Duration::from_secs(60));
        assert_eq!(b.single(), None);
        b.unreachable(down);
        assert_eq!(b.single(), Some(Single { connect_max: None }));
        b.reached();
        assert_eq!(b.single(), None);
        let short = Breaker::new(Duration::from_millis(1));
        short.unreachable(down);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(short.single(), None, "пауза кончилась");
    }
}
