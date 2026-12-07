//! Приём HTTP/1.1 посредника (M9.1 §9.1, §10.1): `std::net::TcpListener` только на
//! `127.0.0.1`, поток на соединение, keep-alive, пределы приёма.
//!
//! - [`start`] — `serve.lock` (занят — код 4), ключ установки, порт (занят — код 1 с советом
//!   сменить `[proxy] port`), поток приёма. [`serve`] — то же для `zam proxy serve`: `run.json`,
//!   строка `ready <порт>` в stdout, ожидание закрытия приёма и потоков соединений.
//! - Соединений не больше [`MAX_CONN`] (256): сверх — 503 и закрытие. Счётчик — `AtomicUsize`
//!   в [`Stats`](super::control::Stats): прибавляет только поток приёма, убавляет поток
//!   соединения при выходе.
//! - Запрос: заголовки и тело ([`super::http`]), затем `/_zam/*` — [`super::control`], прочее —
//!   [`Handler`] (маршруты агентов — задача 2; пока — 404).
//! - **Закрытие приёма** (`/_zam/drain`, [`ServeHandle::drain`]): поток приёма будится
//!   соединением к себе, закрывает слушающий сокет и отпускает `serve.lock` — новый `serve`
//!   занимает порт сразу (§9.5); в stdout — строка `drained`. Открытые соединения дообслуживают
//!   текущий запрос и закрываются; простаивающие keep-alive закрываются за [`IDLE_POLL`].
//!   `serve` после этого ждёт потоков соединений до 10 мин и выходит с кодом 0.
//! - Сроки чтения **[решение исполнителя M9.1]**: ожидание следующего запроса соединения —
//!   без срока (keep-alive агентов), но с проверкой закрытия приёма каждые [`IDLE_POLL`];
//!   заголовки и тело запроса — [`READ_IDLE`] без новых байт; на время ответа срока нет (потоки
//!   SSE идут минутами).
use std::fs::File;
use std::io::{BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::control::{self, RunInfo, Stats, VERSION, bump, write_run};
use super::http::{self, BODY_MAX, HttpError, ReqHead, error_json};
use super::log::log;
use super::paths::{ProxyPaths, try_lock_file};
use crate::client::{CliError, EXIT_CONFLICT};

/// Наибольшее число открытых соединений (§10.1).
pub const MAX_CONN: usize = 256;
/// Срок [`ServeHandle::stop`] на потоки соединений.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Срок `serve` на потоки соединений после закрытия приёма (§9.5).
const DRAIN_WAIT: Duration = Duration::from_secs(600);
/// Шаг проверки закрытия приёма простаивающим соединением.
const IDLE_POLL: Duration = Duration::from_millis(250);
/// Срок чтения заголовков и тела запроса без новых байт.
const READ_IDLE: Duration = Duration::from_secs(60);
/// Срок соединения потока приёма к себе (пробуждение при закрытии).
const WAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Пауза после сбоя `accept` (нехватка дескрипторов не превращается в горячий цикл).
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
/// Шаг ожидания потоков соединений.
const WAIT_STEP: Duration = Duration::from_millis(20);
/// Буфер чтения соединения.
const READ_BUF: usize = 16 * 1024;

/// Обработчик запроса вне `/_zam/`: пишет ответ целиком в `out`. Соединение остаётся открытым,
/// если запрос это допускает ([`ReqHead::keep_alive`]) и приём не закрывается, — ответ обязан
/// иметь границу (`Content-Length` или `chunked`). Ошибка — соединение закрывается.
pub(crate) trait Handler: Send + Sync {
    fn handle(&self, head: ReqHead, body: Vec<u8>, out: &mut TcpStream) -> std::io::Result<()>;
}

/// Маршрутов агентов ещё нет (задача 2): всё вне `/_zam/` — 404.
struct NotFound;

impl Handler for NotFound {
    fn handle(&self, head: ReqHead, _body: Vec<u8>, out: &mut TcpStream) -> std::io::Result<()> {
        http::write_json(
            out,
            404,
            &error_json("not_found", "неизвестный путь посредника"),
            !head.keep_alive(),
        )
    }
}

/// Параметры приёма.
pub struct ServeOpts {
    /// Адрес приёма: `127.0.0.1:<порт>` (порт 0 — любой свободный).
    pub bind: SocketAddr,
    pub paths: ProxyPaths,
    /// Домашний каталог пользователя.
    #[expect(
        dead_code,
        reason = "потребитель — задачи 6 и 8: регистрации и сервер zam по домашнему каталогу"
    )]
    pub home: PathBuf,
    /// Строки `ready <порт>` и `drained` в stdout (их читает надзиратель).
    pub announce: bool,
    /// pid надзирателя для `run.json` (скрытый флаг `--supervisor-pid`, задача 10).
    pub supervisor_pid: Option<u32>,
}

/// Общее состояние приёма и потоков соединений.
struct Shared {
    stats: Stats,
    key: String,
    paths: ProxyPaths,
    /// Занятый адрес (порт 0 в [`ServeOpts::bind`] — уже настоящий).
    addr: SocketAddr,
    announce: bool,
    started_at: String,
    handler: Box<dyn Handler>,
    /// Приём закрывается: соединения дообслуживают текущий запрос и закрываются.
    closing: AtomicBool,
    /// Закрытие — по drain: после закрытия приёма в stdout строка `drained`.
    drain: AtomicBool,
    /// `serve.lock`: отпускается вместе с портом.
    lock: Mutex<Option<File>>,
}

impl Shared {
    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Закрыть приём (`drain` — с отметкой `drained`): флаг и соединение потока приёма к себе,
    /// чтобы он вышел из `accept`. Повтор — без действия.
    fn close(&self, drain: bool) {
        if drain {
            self.drain.store(true, Ordering::SeqCst);
        }
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut wake = self.addr;
        if wake.ip().is_unspecified() {
            wake.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
        if let Err(e) = TcpStream::connect_timeout(&wake, WAKE_TIMEOUT) {
            log(&self.paths, &format!("приём не разбужен: {e}"));
        }
    }

    /// Ждать, пока открытых соединений не останется, не дольше `max`; итог — сколько осталось.
    fn wait_idle(&self, max: Duration) -> usize {
        let until = Instant::now() + max;
        loop {
            let n = self.stats.active.load(Ordering::SeqCst);
            if n == 0 || Instant::now() >= until {
                return n;
            }
            std::thread::sleep(WAIT_STEP);
        }
    }
}

/// Запущенный приём.
pub struct ServeHandle {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Mutex<Option<JoinHandle<()>>>,
}

impl ServeHandle {
    /// Занятый адрес.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Закрыть приём, как `POST /_zam/drain`: порт и `serve.lock` свободны по возврату, открытые
    /// соединения дообслуживают текущий запрос.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "интерфейс задачи 1: `zam proxy serve` закрывает приём по /_zam/drain, \
                      в процессе — модульные тесты"
        )
    )]
    pub fn drain(&self) {
        self.shared.close(true);
        self.join_accept();
    }

    /// Остановить: закрыть приём и дождаться потоков соединений, не дольше 5 с.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "интерфейс задачи 1: посредник в процессе — модульные тесты"
        )
    )]
    pub fn stop(self) {
        self.shared.close(false);
        self.join_accept();
        self.shared.wait_idle(STOP_WAIT);
    }

    /// Дождаться выхода потока приёма (после закрытия приёма).
    fn join_accept(&self) {
        let t = self
            .accept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(t) = t {
            let _ = t.join();
        }
    }
}

impl Drop for ServeHandle {
    /// Приём не переживает свой `ServeHandle` (паника теста посредника в процессе): закрыть приём
    /// без ожидания соединений; после `drain`, `stop` и [`serve`] — без действия.
    fn drop(&mut self) {
        self.shared.close(false);
        self.join_accept();
    }
}

/// Запустить приём: `serve.lock`, ключ установки, порт, поток приёма.
pub fn start(opts: ServeOpts) -> Result<ServeHandle, CliError> {
    start_with(opts, Box::new(NotFound))
}

/// [`start`] с обработчиком запросов вне `/_zam/`.
fn start_with(opts: ServeOpts, handler: Box<dyn Handler>) -> Result<ServeHandle, CliError> {
    let paths = opts.paths;
    let lock_path = paths.serve_lock();
    let lock = match try_lock_file(&lock_path) {
        Ok(Some(f)) => f,
        Ok(None) => return Err(CliError::new(EXIT_CONFLICT, "посредник памяти уже запущен")),
        Err(e) => {
            return Err(CliError::config(format!(
                "блокировка {}: {e}",
                lock_path.display()
            )));
        }
    };
    let key = control::ensure_key(&paths)
        .map_err(|e| CliError::config(format!("ключ установки посредника: {e}")))?;
    let listener = TcpListener::bind(opts.bind).map_err(|e| {
        CliError::config(format!(
            "посредник памяти не занял порт {} ({e}): порт занят другой программой или закрыт \
             системой — смените [proxy] port в ~/.zeroaimemory/config.toml",
            opts.bind
        ))
    })?;
    let addr = listener
        .local_addr()
        .map_err(|e| CliError::config(format!("адрес приёма посредника: {e}")))?;
    let shared = Arc::new(Shared {
        stats: Stats::default(),
        key,
        paths,
        addr,
        announce: opts.announce,
        started_at: crate::cmd::hook::cache::now_rfc3339(),
        handler,
        closing: AtomicBool::new(false),
        drain: AtomicBool::new(false),
        lock: Mutex::new(Some(lock)),
    });
    let sh = Arc::clone(&shared);
    let accept = std::thread::Builder::new()
        .name("zam-proxy-accept".into())
        .spawn(move || accept_loop(&sh, listener))
        .map_err(|e| CliError::config(format!("поток приёма посредника: {e}")))?;
    log(
        &shared.paths,
        &format!(
            "запущен: {addr}, pid {}, версия {VERSION}",
            std::process::id()
        ),
    );
    Ok(ServeHandle {
        addr,
        shared,
        accept: Mutex::new(Some(accept)),
    })
}

/// `zam proxy serve`: приём, `run.json`, `ready <порт>`; затем ожидание закрытия приёма
/// (`/_zam/drain`) и потоков соединений (до 10 мин). Сбой записи `run.json` посредник не
/// останавливает — только строка в журнале **[решение исполнителя M9.1]**: агенты важнее
/// сведений для `zam proxy status`.
pub fn serve(opts: ServeOpts) -> Result<(), CliError> {
    let supervisor_pid = opts.supervisor_pid;
    let h = start(opts)?;
    let sh = Arc::clone(&h.shared);
    let port = h.addr().port();
    let run = RunInfo {
        serve_pid: std::process::id(),
        supervisor_pid,
        port,
        version: VERSION.to_string(),
        started_at: sh.started_at.clone(),
    };
    if let Err(e) = write_run(&sh.paths, &run) {
        log(&sh.paths, &format!("run.json не записан: {e}"));
    }
    if sh.announce {
        say(&format!("ready {port}"));
    }
    h.join_accept();
    let left = sh.wait_idle(DRAIN_WAIT);
    log(
        &sh.paths,
        &format!("остановлен: незавершённых соединений {left}"),
    );
    Ok(())
}

/// Строка в stdout для надзирателя; закрытый канал — не ошибка.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// Поток приёма: до закрытия приёма; затем слушающий сокет закрывается, `serve.lock`
/// отпускается.
fn accept_loop(sh: &Arc<Shared>, listener: TcpListener) {
    for conn in listener.incoming() {
        if sh.closing() {
            break;
        }
        match conn {
            Ok(s) => admit(sh, s),
            Err(e) => {
                log(&sh.paths, &format!("приём соединения: {e}"));
                std::thread::sleep(ACCEPT_PAUSE);
            }
        }
    }
    drop(listener);
    drop(
        sh.lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(),
    );
    let drain = sh.drain.load(Ordering::SeqCst);
    log(
        &sh.paths,
        if drain {
            "приём закрыт (drain): порт и serve.lock свободны"
        } else {
            "приём закрыт"
        },
    );
    if drain && sh.announce {
        say("drained");
    }
}

/// Открытое соединение: убавляет счётчик при выходе потока (и когда поток не запустился).
struct Active(Arc<Shared>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.stats.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Принять соединение: в пределе — поток соединения, сверх — 503.
fn admit(sh: &Arc<Shared>, s: TcpStream) {
    if sh.stats.active.load(Ordering::SeqCst) >= MAX_CONN {
        bump(&sh.stats.rejected);
        reject(s);
        log(
            &sh.paths,
            &format!("отказ 503: открыто {MAX_CONN} соединений"),
        );
        return;
    }
    sh.stats.active.fetch_add(1, Ordering::SeqCst);
    bump(&sh.stats.connections);
    let guard = Active(Arc::clone(sh));
    let spawned = std::thread::Builder::new()
        .name("zam-proxy-conn".into())
        .spawn(move || {
            let g = guard;
            conn_loop(&g.0, s);
        });
    if let Err(e) = spawned {
        log(&sh.paths, &format!("поток соединения не запущен: {e}"));
    }
}

/// 503 соединению сверх предела: уже пришедшие байты запроса вычитываются без ожидания (иначе
/// закрытие с непрочитанными данными сбросило бы соединение до ответа), ответ — с закрытием.
fn reject(mut s: TcpStream) {
    if s.set_nonblocking(true).is_ok() {
        let _ = std::io::copy(
            &mut std::io::Read::take(&s, http::HEAD_MAX as u64),
            &mut std::io::sink(),
        );
        let _ = s.set_nonblocking(false);
    }
    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = http::write_json(
        &mut s,
        503,
        &error_json(
            "busy",
            &format!("у посредника памяти открыто {MAX_CONN} соединений — повторите запрос"),
        ),
        true,
    );
    let _ = s.shutdown(Shutdown::Write);
}

/// Ждать начала следующего запроса соединения: `true` — байты есть; `false` — клиент закрыл
/// соединение, сбой или приём закрывается (простаивающее соединение закрывается).
fn wait_request(r: &BufReader<TcpStream>, sh: &Shared) -> bool {
    if !r.buffer().is_empty() {
        return true;
    }
    let s = r.get_ref();
    if s.set_read_timeout(Some(IDLE_POLL)).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    loop {
        match s.peek(&mut b) {
            Ok(0) => return false,
            Ok(_) => return true,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                if sh.closing() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

/// Поток соединения: запросы по порядку, пока соединение живо, допускает keep-alive и приём
/// открыт.
fn conn_loop(sh: &Shared, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let mut out = match stream.try_clone() {
        Ok(o) => o,
        Err(e) => {
            log(
                &sh.paths,
                &format!("соединение не разделено на чтение и запись: {e}"),
            );
            return;
        }
    };
    let mut r = BufReader::with_capacity(READ_BUF, stream);
    loop {
        if !wait_request(&r, sh) {
            return;
        }
        let _ = r.get_ref().set_read_timeout(Some(READ_IDLE));
        let head = match http::read_head(&mut r) {
            Ok(Some(h)) => h,
            Ok(None) => return,
            Err(e) => return refuse(sh, &mut out, &e, "заголовки"),
        };
        bump(&sh.stats.requests);
        if head.expects_continue()
            && http::has_body(&head)
            && !http::declared_length(&head).is_some_and(|n| n > BODY_MAX)
            && out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err()
        {
            return;
        }
        let body = match http::read_body(&mut r, &head, BODY_MAX) {
            Ok(b) => b,
            Err(e) => return refuse(sh, &mut out, &e, &head.masked_target()),
        };
        let _ = r.get_ref().set_read_timeout(None);
        let keep = head.keep_alive() && !sh.closing();
        let sent = if control::is_control(head.path()) {
            control_reply(sh, &head, &mut out, !keep)
        } else {
            sh.handler.handle(head, body, &mut out)
        };
        if let Err(e) = sent {
            bump(&sh.stats.errors);
            log(&sh.paths, &format!("ответ не отправлен: {}", e.kind()));
            return;
        }
        if !keep {
            let _ = out.shutdown(Shutdown::Write);
            return;
        }
    }
}

/// Ответ на неверный или неполученный запрос (`what` — что читалось, без значений) и закрытие.
fn refuse(sh: &Shared, out: &mut TcpStream, e: &HttpError, what: &str) {
    bump(&sh.stats.errors);
    let (code, msg) = match e {
        HttpError::TooLarge => ("too_large", "тело запроса больше 256 МиБ"),
        HttpError::HeadersTooLarge => ("headers_too_large", "заголовки запроса больше 64 КиБ"),
        HttpError::Bad => ("bad_request", "неверный запрос HTTP/1.1"),
        HttpError::Io(io) => {
            log(
                &sh.paths,
                &format!("чтение запроса ({what}): {}", io.kind()),
            );
            return;
        }
    };
    let status = e.status().unwrap_or(400);
    log(&sh.paths, &format!("отказ {status} ({what}): {msg}"));
    let _ = http::write_json(out, status, &error_json(code, msg), true);
    let _ = out.shutdown(Shutdown::Write);
}

/// Ответ управляющего пути; `/_zam/drain` — после ответа закрытие приёма.
fn control_reply(
    sh: &Shared,
    head: &ReqHead,
    out: &mut TcpStream,
    close: bool,
) -> std::io::Result<()> {
    let info = control::Info {
        stats: &sh.stats,
        port: sh.addr.port(),
        started_at: &sh.started_at,
        draining: sh.closing(),
    };
    let reply = control::route(head, &sh.key, &info);
    let body = serde_json::to_vec(&reply.body).unwrap_or_default();
    let allow: Vec<(&str, &str)> = reply.allow.map(|m| ("Allow", m)).into_iter().collect();
    let sent = http::write_response(
        out,
        reply.status,
        "application/json",
        &allow,
        &body,
        close || reply.drain,
    );
    if reply.drain {
        log(&sh.paths, "drain: закрытие приёма по /_zam/drain");
        sh.close(true);
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read};

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn opts(home: &std::path::Path, port: u16) -> ServeOpts {
        ServeOpts {
            bind: SocketAddr::from(([127, 0, 0, 1], port)),
            paths: ProxyPaths::new(home),
            home: home.to_path_buf(),
            announce: false,
            supervisor_pid: None,
        }
    }

    /// Статус ответа и тело (по `Content-Length`).
    fn response(r: &mut BufReader<TcpStream>) -> (u16, String) {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                len = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).unwrap();
        (status, String::from_utf8(body).unwrap())
    }

    /// §9.5: закрытие приёма отпускает порт и `serve.lock` сразу — второй экземпляр на тот же
    /// порт и каталог запускается, пока первый ещё жив; простаивающее keep-alive соединение
    /// первого закрывается; `stop` дожидается его потока.
    #[test]
    fn drain_releases_port_and_lock() {
        let home = tmp("proxy-drain");
        let a = start(opts(&home, 0)).unwrap();
        let port = a.addr().port();
        let e = start(opts(&home, port))
            .err()
            .expect("второй при живом первом");
        assert_eq!(e.code, EXIT_CONFLICT);
        let key = std::fs::read_to_string(ProxyPaths::new(&home).key()).unwrap();
        let s = TcpStream::connect(a.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        write!(
            w,
            "GET /_zam/health HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\n\r\n"
        )
        .unwrap();
        let (status, body) = response(&mut r);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"zam\":\"proxy\""), "{body}");
        a.drain();
        let b = start(opts(&home, port)).expect("порт и serve.lock свободны после drain");
        assert_eq!(b.addr().port(), port);
        // простаивающее соединение первого закрыто без ответа
        let mut rest = Vec::new();
        let _ = r.read_to_end(&mut rest);
        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
        assert_eq!(a.shared.wait_idle(Duration::from_secs(5)), 0);
        a.stop();
        b.stop();
    }
}
