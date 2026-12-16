//! Приём HTTP/1.1 посредника (M9.1 §7.1, §9.1, §10.1): `std::net::TcpListener` только на
//! `127.0.0.1`, поток на соединение, keep-alive, пределы приёма, маршруты агентов.
//!
//! - [`start`] — `serve.lock` (занят — код 4), ключ установки, порт (занят — код 1 с советом
//!   сменить `[proxy] port`), поток приёма. На Windows слушающий сокет создаётся с
//!   `SO_EXCLUSIVEADDRUSE` до `bind`: другой процесс не может разделить или перехватить адрес.
//!   [`serve`] — то же для `zam proxy serve`: `run.json`,
//!   строка `ready <порт>` в stdout, ожидание закрытия приёма и потоков соединений; поток приёма
//!   упал — код 1.
//! - Соединений не больше [`MAX_CONN`] (256): сверх — 503 и закрытие. Счётчик — `AtomicUsize`
//!   в [`Stats`]: прибавляет только поток приёма, убавляет поток
//!   соединения при выходе.
//! - Запрос: заголовки и тело ([`super::http`]), затем `/_zam/*` — [`super::control`], прочее —
//!   [`Handler`]: маршруты агентов ([`AgentRoutes`]) — 403, 404, 426, 502 (`agents.json` не
//!   читается, прокси агента не HTTP(S)) или передача вверх ([`super::upstream`]) через прокси
//!   агента ([`super::net`]) или напрямую. Запрос к модели после передачи уходит заданием в поток
//!   разбора шагов ([`super::pipeline`]); передача его не ждёт. Итог разбора — в поток записи на
//!   сервер zam ([`super::record`]).
//! - **Закрытие приёма** (`/_zam/drain`, [`ServeHandle::drain`]): поток приёма будится
//!   соединением к себе, закрывает слушающий сокет и отпускает `serve.lock` — новый `serve`
//!   занимает порт сразу (§9.5); в stdout — строка `drained`. Открытые соединения дообслуживают
//!   текущий запрос (поток SSE — до конца) и закрываются сразу после ответа; простаивающие
//!   keep-alive закрываются за [`IDLE_POLL`]. `serve` после этого ждёт потоков соединений до
//!   10 мин, затем закрывает очередь разбора и ждёт поток записи до 15 с (несобранные шаги — в
//!   спул без отправки, досылка — при следующем запуске) и выходит с кодом 0. С закрытием приёма
//!   прежний `serve` только дописывает спул и не пишет состояние сессий (решение контроллера
//!   M9.1, [`RecordStats::closed`]): рядом уже работает новый.
//! - Сроки **[решение исполнителя M9.1]**: ожидание следующего запроса соединения — без срока
//!   (keep-alive агентов), но с проверкой закрытия приёма каждые [`IDLE_POLL`]; заголовки и тело
//!   запроса — [`READ_IDLE`] без новых байт; на время ответа общего срока нет (потоки SSE идут
//!   минутами), но каждая запись клиенту — не дольше [`WRITE_IDLE`] (клиент перестал читать, не
//!   закрыв сокет, — соединение закрывается).
//! - **Мягкое закрытие** ([`close_gently`]): после ответа с закрытием (в том числе отказов 400,
//!   413, 431, 503) — `shutdown(Write)` и дочитывание входа клиента, не дольше [`LINGER_WAIT`] и
//!   не больше [`LINGER_BYTES`]: закрытие с непрочитанными байтами — RST, и клиент получил бы
//!   сбой соединения вместо ответа.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::agents_file::AgentsCache;
use super::classify::{self, classify_body};
use super::context;
use super::control::{self, RunInfo, Stats, Traffic, VERSION, bump, write_run};
use super::decode;
use super::http::{self, BODY_MAX, HttpError, ReqHead, error_json};
use super::log::log;
use super::net::{self, NetCache};
use super::paths::{ProxyPaths, hex16, try_lock_file};
use super::pipeline::{self, Job, PipelineOut, PipelineTx};
use super::project::Projects;
use super::record::{self, RecordStats, RecorderOpts};
use super::route::{self, Route, RouteError};
use super::settings::{self, ModeSource};
use super::state::SessionState;
use super::step;
use super::tap::{self, ProtoTap};
use super::upstream::{self, Forwarded, NullTap, Tap};
use crate::client::{CliError, EXIT_CONFIG, EXIT_CONFLICT};
use crate::cmd::hook::procs;
use zam_core::proxy::ProxyMode;

/// Наибольшее число открытых соединений (§10.1).
pub const MAX_CONN: usize = 256;
/// Срок [`ServeHandle::stop`] на потоки соединений.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Срок `serve` на потоки соединений после закрытия приёма (§9.5).
const DRAIN_WAIT: Duration = Duration::from_secs(600);
/// Срок `serve` на поток записи после соединений ([`wait_closed`]).
const RECORD_WAIT: Duration = Duration::from_secs(15);
/// Шаг проверки закрытия приёма простаивающим соединением.
const IDLE_POLL: Duration = Duration::from_millis(250);
/// Срок чтения заголовков и тела запроса без новых байт.
const READ_IDLE: Duration = Duration::from_secs(60);
/// Срок одной записи клиенту (решение контроллера M9.1, задача 2).
const WRITE_IDLE: Duration = Duration::from_secs(60);
/// Мягкое закрытие: срок дочитывания входа клиента (решение контроллера M9.1, задача 2).
const LINGER_WAIT: Duration = Duration::from_secs(2);
/// Мягкое закрытие: предел дочитываемого входа клиента, байт (решение контроллера M9.1).
const LINGER_BYTES: usize = 1024 * 1024;
/// Наибольшее число потоков отказа 503 сразу **[решение исполнителя M9.1]**: сверх — 503 без
/// ожидания входа клиента (поток приёма не ждёт).
const REJECT_THREADS: usize = 32;
/// Срок записи ответа 503.
const REJECT_WRITE: Duration = Duration::from_secs(1);
/// Срок соединения потока приёма к себе (пробуждение при закрытии).
const WAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Пауза после сбоя `accept` (нехватка дескрипторов не превращается в горячий цикл).
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
/// Шаг ожидания потоков соединений.
const WAIT_STEP: Duration = Duration::from_millis(20);
/// Буфер чтения соединения.
const READ_BUF: usize = 16 * 1024;

/// Обработчик запроса вне `/_zam/`: пишет ответ целиком в `out`.
///
/// - `keep` — запрос допускает keep-alive ([`ReqHead::keep_alive`]) и приём не закрывается: без
///   него ответ несёт `Connection: close`. Ответ обязан иметь границу (`Content-Length` или
///   `chunked`).
/// - `Ok(true)` — соединение можно держать дальше; `Ok(false)` — закрыть после ответа (ответ
///   с `Connection: close` или оборван). Приём сверх того закрывает соединение, если за время
///   ответа начал закрываться.
/// - `Err` — ответ не отправлен (клиент закрыл соединение, срок записи): соединение закрывается,
///   сбой считается в `errors`.
/// - Из `out` можно только `peek`, читать нельзя: байты следующего запроса принадлежат приёму.
pub(crate) trait Handler: Send + Sync {
    fn handle(
        &self,
        head: ReqHead,
        body: Vec<u8>,
        out: &mut TcpStream,
        keep: bool,
    ) -> std::io::Result<bool>;

    /// Приём закрыт и соединения дообслужены ([`serve`]): фоновая работа обработчика может
    /// завершаться. По умолчанию — ничего.
    fn close(&self) {}
}

/// Маршруты агентов (§7.1, §7.2, §4.3): путь → агент и вышестоящий адрес ([`route`]); неверный
/// ключ и хост Kimi не из `agents.json` — 403, неизвестный префикс — 404, WebSocket — 426,
/// `agents.json` не читается и прежнего содержимого нет ([`AgentsCache`]) — 502, прокси агента не
/// HTTP(S) ([`NetCache`]) — 502; иначе передача вверх ([`upstream::forward`]) через прокси агента
/// или напрямую.
///
/// Запрос к модели ([`pipeline::is_model_call`]) идёт с отводом [`ProtoTap`] (разбор копии
/// ответа); до передачи режим `memory` пересобирает его контекст, а режимы `memory` и `limit`
/// обслуживают сжатие локально ([`context`]); после передачи — в том числе оборванной клиентом —
/// запрос и итог разбора уходят заданием в поток разбора ([`pipeline`]) без ожидания. Итоги
/// разбора получает [`record::sink`]: шаг или расход — в поток записи на сервер zam
/// ([`record`]); класс запроса — в счётчик [`Traffic`] ([`counted`]). Прочие запросы — с
/// [`NullTap`], без шага. Ошибка вверх (ответ посредника вместо API, оборванное тело) — в
/// [`Traffic::upstream_errors`]. Строка журнала на запрос — агент, метод, маска пути, статус,
/// время, признак прокси; без значений заголовков, тел и прокси.
struct AgentRoutes {
    key: String,
    paths: ProxyPaths,
    agents: AgentsCache,
    net: NetCache,
    /// Очередь потока разбора шагов; `None` — закрыта ([`Handler::close`]).
    pipeline: RwLock<Option<PipelineTx>>,
    /// Запросы к модели для `/_zam/status`.
    traffic: Arc<Traffic>,
    projects: Arc<Projects>,
    modes: Arc<ModeSource>,
    /// Общее состояние перехвата и потока разбора; сеть выполняется вне его замка.
    sessions: Mutex<HashMap<String, Arc<Mutex<SessionState>>>>,
    home: PathBuf,
    env: Vec<(String, String)>,
    closed: Arc<AtomicBool>,
}

/// Получатель итогов разбора `sink` со счётом класса запроса в `traffic` (задача 11).
fn counted(
    mut sink: Box<dyn FnMut(PipelineOut) + Send>,
    traffic: Arc<Traffic>,
) -> Box<dyn FnMut(PipelineOut) + Send> {
    Box::new(move |out: PipelineOut| {
        traffic.count_class(out.step.class.as_str());
        sink(out);
    })
}

impl AgentRoutes {
    /// Маршруты с ключом установки `key`; прокси агентов — от домашнего каталога `home` и
    /// окружения посредника; поток разбора шагов и поток записи (счётчики — `record`), запросы к
    /// модели — в `traffic`.
    fn new(
        key: &str,
        paths: &ProxyPaths,
        home: &Path,
        record: Arc<RecordStats>,
        traffic: Arc<Traffic>,
    ) -> AgentRoutes {
        // признак серверов zam — общий у записи и режимов проекта (решение контроллера M9.1)
        let features = record::Features::default();
        let closed = Arc::clone(&record.closed);
        let tx = record::spawn_recorder(
            paths.clone(),
            home.to_path_buf(),
            RecorderOpts::from_env(),
            record,
            features.clone(),
        );
        // регистрации сессий — общие у режимов проекта и получателя итогов
        let projects = Arc::new(Projects::new(paths.clone()));
        let modes = Arc::new(ModeSource::for_serve(
            paths.clone(),
            home.to_path_buf(),
            features,
        ));
        let sink = counted(
            record::sink(paths.clone(), Arc::clone(&projects), tx),
            Arc::clone(&traffic),
        );
        AgentRoutes {
            key: key.to_string(),
            paths: paths.clone(),
            agents: AgentsCache::default(),
            net: NetCache::new(home, net::process_env(), paths),
            pipeline: RwLock::new(Some(pipeline::spawn_pipeline(
                paths.clone(),
                sink,
                Arc::clone(&closed),
            ))),
            traffic,
            projects,
            modes,
            sessions: Mutex::new(HashMap::new()),
            home: home.to_path_buf(),
            env: crate::cmd::zam_env(),
            closed,
        }
    }

    fn session(&self, hex: &str) -> Arc<Mutex<SessionState>> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if sessions.len() >= 1024
            && !sessions.contains_key(hex)
            && let Some(key) = sessions.keys().next().cloned()
        {
            sessions.remove(&key);
        }
        Arc::clone(
            sessions
                .entry(hex.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(SessionState::load(&self.paths, hex)))),
        )
    }

    fn save_session(&self, hex: &str, state: &Arc<Mutex<SessionState>>) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let st = state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(e) = st.save(&self.paths, hex) {
            log(
                &self.paths,
                &format!("состояние сессии {hex} не записано: {}", e.kind()),
            );
        }
    }

    fn send_job(&self, job: Job) {
        // постановка в очередь не ждёт (`try_send`); закрытая очередь — шаг не пишется
        if let Some(q) = self
            .pipeline
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            q.send(job);
        }
    }
}

impl Handler for AgentRoutes {
    fn handle(
        &self,
        head: ReqHead,
        body: Vec<u8>,
        out: &mut TcpStream,
        keep: bool,
    ) -> std::io::Result<bool> {
        let deny = |out: &mut TcpStream, status: u16, code: &str, msg: &str| {
            log(
                &self.paths,
                &format!("{} {}: {status} {code}", head.method, head.masked_target()),
            );
            let body = serde_json::to_vec(&error_json(code, msg)).unwrap_or_default();
            let write = if head.method.eq_ignore_ascii_case("HEAD") {
                http::write_head_response
            } else {
                http::write_response
            };
            write(out, status, "application/json", &[], &body, !keep).map(|()| keep)
        };
        let not_found = "неизвестный путь посредника";
        let (agent, kind, rest) = match route::parse_route(&head.target, &self.key) {
            Ok(Route::Agent {
                agent,
                upstream_path,
                rest,
            }) => (agent, upstream_path, rest),
            Ok(Route::Control(path)) => {
                // управляющие пути отвечает приём до обработчика (conn_loop)
                log(
                    &self.paths,
                    &format!("{path}: управляющий путь у обработчика"),
                );
                return deny(out, 404, "not_found", not_found);
            }
            Err(RouteError::NotFound) => return deny(out, 404, "not_found", not_found),
            Err(RouteError::Forbidden) => {
                let msg = "неверный ключ установки в адресе посредника (~/.zeroaimemory/proxy/key)";
                return deny(out, 403, "forbidden", msg);
            }
            Err(RouteError::BadRequest) => {
                return deny(out, 400, "bad_request", "неверный путь запроса клиента");
            }
            Err(RouteError::BadUpstream) => {
                return deny(
                    out,
                    502,
                    "bad_upstream",
                    "неверный вышестоящий адрес в ~/.zeroaimemory/proxy/agents.json",
                );
            }
        };
        if upstream::is_websocket(&head) {
            let msg = "посредник памяти не передаёт WebSocket — нужен HTTP (SSE)";
            return deny(out, 426, "websocket", msg);
        }
        let agents = match self.agents.get(&self.paths) {
            Ok(af) => af,
            // сбой чтения без прежнего содержимого — не умолчания: запрос с учётными данными
            // пользователя ушёл бы не на его шлюз
            Err(e) => return deny(out, 502, "agents_file", &e.to_string()),
        };
        let url = match route::upstream_url(&agents, &kind, &rest) {
            Ok(u) => u,
            Err(e) => {
                let (code, msg) = match e {
                    RouteError::BadRequest => ("bad_request", "неверный путь запроса клиента"),
                    RouteError::BadUpstream => (
                        "bad_upstream",
                        "неверный вышестоящий адрес в ~/.zeroaimemory/proxy/agents.json",
                    ),
                    _ => (
                        "forbidden",
                        "хост Kimi не из ~/.zeroaimemory/proxy/agents.json — посредник не \
                         пересылает запросы на другие хосты",
                    ),
                };
                return deny(out, e.status(), code, msg);
            }
        };
        let ua = match self.net.agent_for(agent, &url, &agents) {
            Ok(a) => a,
            // прокси агента не годится — не в обход него (net.rs)
            Err(e) => return deny(out, 502, "agent_proxy", &e.to_string()),
        };
        let via_proxy = ua.config().proxy().is_some();
        let fw = if pipeline::is_model_call(agent, &head.method, &rest) {
            let mut info = classify::classify_headers(agent, &head.headers);
            let started_at = crate::cmd::hook::cache::now_rfc3339();
            let t0 = Instant::now();
            let mut tap = ProtoTap::new(agent, tap::COPY_MAX);
            let encoding = head
                .header("content-encoding")
                .and_then(|v| std::str::from_utf8(v).ok())
                .filter(|v| !v.is_empty());
            let parse_json = || {
                decode::decode(encoding, &body, pipeline::BODY_PLAIN_MAX)
                    .ok()
                    .and_then(|plain| serde_json::from_slice::<serde_json::Value>(&plain).ok())
            };
            // Обычный Claude и Codex с id в заголовке идут вверх без распаковки тела. Kimi и Codex
            // без id разбираются для привязки сессии; выбранные режимы и свои маркеры — ниже.
            let mut json = (agent == crate::cmd::hook::Agent::Kimi
                || (agent == crate::cmd::hook::Agent::Codex && info.session_id.is_none()))
            .then(parse_json)
            .flatten();
            if let Some(value) = &json {
                classify_body(&mut info, &head.headers, value);
            }
            let session_hex = info.session_id.as_deref().map(|s| hex16(agent.name(), s));
            let state = session_hex.as_ref().map(|hex| self.session(hex));
            let registration = self.projects.lookup_for(&info);
            let modes = registration
                .as_ref()
                .map(|reg| self.modes.modes(reg))
                .unwrap_or_default();
            let (mode, previous, blocked, unsupported, context_epoch) = if let Some(state) = &state
            {
                let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
                let boundary = step::new_turn(&st, &info);
                let was_unsupported = st.mode_unsupported;
                let mode = settings::mode_at_turn(&mut st, &info, &modes);
                let unsupported = (was_unsupported.is_none())
                    .then_some(st.mode_unsupported)
                    .flatten();
                if boundary {
                    if let Some(key) = &info.turn_key {
                        st.turn_key = Some(key.clone());
                    }
                    st.compactions_in_turn = 0;
                }
                let blocked = !boundary && st.epoch.as_ref().is_some_and(|e| e.disabled);
                let previous = st.epoch.as_ref().filter(|e| !e.disabled).cloned();
                if mode == ProxyMode::Normal {
                    st.epoch = None;
                }
                (
                    mode,
                    previous,
                    blocked,
                    unsupported,
                    st.seq.saturating_add(1),
                )
            } else {
                (ProxyMode::Normal, None, false, None, 0)
            };
            let restore = agent == crate::cmd::hook::Agent::Codex
                && state.as_ref().is_some_and(|state| {
                    state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .local_packs
                });
            if json.is_none() && (mode != ProxyMode::Normal || restore) {
                json = parse_json();
                if let Some(value) = &json {
                    classify_body(&mut info, &head.headers, value);
                }
            }
            let compaction_reserved = mode != ProxyMode::Normal
                && info.compaction
                && info.sub_id.is_none()
                && !blocked
                && state.as_ref().is_some_and(|state| {
                    let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
                    let reserved = st.compactions_in_turn < 3;
                    if reserved {
                        st.compactions_in_turn += 1;
                    }
                    reserved
                });
            if let (Some(hex), Some(mode)) = (&session_hex, unsupported) {
                log(&self.paths, &settings::unsupported_line(hex, mode));
            }

            let restored = match (agent, json.as_ref()) {
                (crate::cmd::hook::Agent::Codex, Some(value)) => {
                    context::restore_codex(value, |id| context::load_pack(&self.paths, id))
                }
                _ => None,
            };
            let working = restored.as_ref().or(json.as_ref());
            let encode_body = |value: &serde_json::Value| {
                serde_json::to_vec(value)
                    .ok()
                    .and_then(|plain| decode::encode(encoding, &plain).ok())
            };
            let mut swapped = restored.as_ref().and_then(encode_body);
            let mut delivery = None;
            let mut preserved = false;
            let mut applied = false;
            let trace_prefix = info.class == zam_core::proxy::RequestClass::Main
                && info.sub_id.is_none()
                && matches!(
                    agent,
                    crate::cmd::hook::Agent::Codex | crate::cmd::hook::Agent::Kimi
                )
                && std::env::var("ZAM_MEASURE_PREFIX").as_deref() == Ok("1");
            let mut selected_prefix = None;
            let mut evidence = None;
            if mode == ProxyMode::Memory
                && !blocked
                && let Some(value) = working
            {
                let reg = registration.clone();
                let session_id = info.session_id.clone();
                let window = std::env::var("ZAM_CONTEXT_WINDOW")
                    .ok()
                    .and_then(|v| v.parse().ok());
                let cap = std::env::var("ZAM_CONTEXT_CAP")
                    .ok()
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(zam_core::dialogue::MAX_INSERT)
                    .min(zam_core::dialogue::MAX_INSERT);
                let rewrite = if let Some(reg) = reg.as_ref()
                    && settings::context_variant(reg) == Some("clean")
                {
                    let started = std::time::Instant::now();
                    match context::clean::rewrite(value, &info, previous.as_ref(), cap, |query| {
                        settings::fetch_context(
                            reg,
                            session_id.as_deref()?,
                            &self.env,
                            &self.home,
                            info.turn_key.as_deref()?,
                            query,
                            context_epoch,
                        )
                        .ok()
                    }) {
                        Ok((rewrite, stats)) => {
                            if let Some(stats) = stats {
                                let cost = stats.cost;
                                let (id, gaps) = stats.receipt;
                                let ms = started.elapsed().as_millis() as u64;
                                let action = if rewrite.body == *value {
                                    preserved = true;
                                    "preserve"
                                } else if cost.total == 0 {
                                    "clear"
                                } else {
                                    "replace"
                                };
                                log(
                                    &self.paths,
                                    &format!(
                                        "context clean estimated bytes={} required={} optional={} wrapper={} omitted={} duplicates={} ms={ms} retained={} action={action} prefix_bytes={} history_bytes={} kept_bytes={} excerpts={} verified_suffix={}",
                                        cost.total,
                                        cost.required,
                                        cost.optional,
                                        cost.wrapper,
                                        cost.omitted,
                                        cost.duplicates,
                                        stats.retained,
                                        stats.prefix_bytes,
                                        stats.history_bytes,
                                        stats.kept_bytes,
                                        stats.excerpts,
                                        stats.verified_suffix
                                    ),
                                );
                                delivery = Some(
                                    serde_json::json!({"receipt":id,"attempt":1,"epoch":context_epoch,"elapsed_ms":ms,"gaps":gaps,"cost":cost}),
                                );
                            }
                            Some(rewrite)
                        }
                        Err(reason) => {
                            log(
                                &self.paths,
                                &format!("context clean skipped reason={reason}"),
                            );
                            None
                        }
                    }
                } else {
                    context::rewrite(agent, value, &info, previous.as_ref(), |dropped| {
                        let started = std::time::Instant::now();
                        let query = context::query(value);
                        let server = match (reg.as_ref(), session_id.as_deref()) {
                            (Some(reg), Some(id)) => {
                                match settings::fetch_context(
                                    reg,
                                    id,
                                    &self.env,
                                    &self.home,
                                    info.turn_key.as_deref().unwrap_or_default(),
                                    &query,
                                    context_epoch,
                                ) {
                                    Ok(pack) if pack.overflow => {
                                        log(&self.paths, "context required_overflow");
                                        return None;
                                    }
                                    Ok(pack) => Some(pack),
                                    Err(e) => {
                                        log(
                                            &self.paths,
                                            &format!(
                                                "пакет памяти сервера не получен: {e}; используется локальная выжимка"
                                            ),
                                        );
                                        None
                                    }
                                }
                            }
                            _ => None,
                        };
                        let through_seq = server.as_ref().map_or(0, |pack| pack.through_seq);
                        if let Some((bytes, gaps, ms)) = server.as_ref().and_then(|s| s.shadow) {
                            log(
                                &self.paths,
                                &format!("context shadow server bytes={bytes} gaps={gaps} ms={ms}"),
                            );
                        }
                        let receipt = server.as_ref().and_then(|s| s.receipt.clone());
                        let strategy = server.as_ref().map_or("local", |p| p.path);
                        let adaptive = strategy == "v2"
                            && matches!(
                                agent,
                                crate::cmd::hook::Agent::Codex | crate::cmd::hook::Agent::Kimi
                            );
                        let pressure = adaptive && !context::within_window(value, window);
                        let warm = adaptive
                            && state.as_ref().is_some_and(|s| {
                                s.lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .warm_prefix(info.model.as_deref())
                            });
                        let blocks = server.map(|s| s.blocks).unwrap_or_default();
                        let candidate = if !adaptive
                            || pressure
                            || (!warm && context::worth_replacing(dropped, "", false))
                        {
                            let local = context::local_blocks(agent, dropped, |id| {
                                context::load_pack(&self.paths, id)
                            });
                            let local = if strategy == "v2" {
                                context::focused_local(local, &query)
                            } else {
                                local
                            };
                            let limit = window.map_or(cap, |w| {
                                cap.min(context::remaining(agent, value, &info, w))
                            });
                            context::merge_packs(blocks.clone(), local, limit).filter(
                                |(pack, _)| {
                                    !adaptive || context::worth_replacing(dropped, pack, pressure)
                                },
                            )
                        } else {
                            None
                        };
                        let preserve_prefix = adaptive && candidate.is_none() && !pressure;
                        let selected = if preserve_prefix {
                            let (delta, duplicates) = context::delta_blocks(value, blocks);
                            preserved = delta.is_empty();
                            if preserved {
                                Some((
                                    String::new(),
                                    zam_core::dialogue::Cost {
                                        estimated: true,
                                        cap,
                                        duplicates,
                                        ..Default::default()
                                    },
                                ))
                            } else {
                                context::merge_packs(delta, Vec::new(), cap).map(
                                    |(pack, mut cost)| {
                                        cost.duplicates += duplicates;
                                        (pack, cost)
                                    },
                                )
                            }
                        } else {
                            candidate
                        };
                        let Some((pack, cost)) = selected else {
                            log(&self.paths, "context empty_or_required_overflow");
                            return None;
                        };
                        log(
                            &self.paths,
                            &format!(
                                "context {strategy} estimated bytes={} required={} optional={} wrapper={} omitted={} duplicates={} ms={} action={}",
                                cost.total,
                                cost.required,
                                cost.optional,
                                cost.wrapper,
                                cost.omitted,
                                cost.duplicates,
                                started.elapsed().as_millis(),
                                if preserved {
                                    "preserve"
                                } else if preserve_prefix {
                                    "append"
                                } else {
                                    "replace"
                                }
                            ),
                        );
                        if let Some((id, gaps)) = receipt {
                            delivery = Some(
                                serde_json::json!({"receipt":id,"attempt":1,"epoch":context_epoch,"elapsed_ms":started.elapsed().as_millis() as u64,"gaps":gaps,"cost":cost}),
                            );
                        }
                        (!preserved).then_some(context::FetchedPack {
                            pack,
                            through_seq,
                            preserve_prefix,
                        })
                    })
                };
                if let Some(rewrite) = rewrite
                    && context::within_window(&rewrite.body, window)
                    && let Some(bytes) = if &rewrite.body == value {
                        Some(None)
                    } else {
                        encode_body(&rewrite.body).map(Some)
                    }
                {
                    if let Some(bytes) = bytes {
                        swapped = Some(bytes);
                    }
                    if trace_prefix {
                        selected_prefix = super::state::MessagePrefix::measure(&rewrite.body);
                        evidence = super::state::evidence::compare(
                            value,
                            &rewrite.body,
                            &rewrite.epoch.pack,
                        );
                    }
                    applied = true;
                    if let Some(state) = &state {
                        state.lock().unwrap_or_else(PoisonError::into_inner).epoch =
                            Some(rewrite.epoch);
                    }
                } else if preserved && let Some(state) = &state {
                    state.lock().unwrap_or_else(PoisonError::into_inner).epoch = None;
                }
            }
            let local = if compaction_reserved {
                working.and_then(|value| {
                    context::local_compaction(agent, value, |id| {
                        context::load_pack(&self.paths, id)
                    })
                    .and_then(|reply| {
                        if let Some(id) = &reply.pack_id
                            && let Err(e) = context::save_pack(&self.paths, &reply.pack)
                        {
                            log(
                                &self.paths,
                                &format!("пакет локального сжатия {id} не записан: {}", e.kind()),
                            );
                            return None;
                        }
                        if reply.pack_id.is_some()
                            && let Some(state) = &state
                        {
                            state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .local_packs = true;
                        }
                        Some(reply)
                    })
                })
            } else {
                None
            };
            if let (Some(hex), Some(state)) = (&session_hex, &state) {
                self.save_session(hex, state);
            }

            let (sent, fw) = if let Some(local) = local {
                let headers = vec![("Content-Type".to_string(), "text/event-stream".to_string())];
                tap.head(200, &headers);
                tap.chunk(&local.sse);
                tap.end(true);
                let sent =
                    http::write_response(out, 200, "text/event-stream", &[], &local.sse, !keep);
                let ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
                (
                    sent,
                    Forwarded {
                        status: 200,
                        ttfb_ms: ms,
                        total_ms: ms,
                        complete: true,
                        upstream_error: None,
                        fallback: false,
                    },
                )
            } else {
                match upstream::forward_with_retry(
                    &ua,
                    &url,
                    &head,
                    &body,
                    swapped.as_deref(),
                    out,
                    &mut tap,
                    !keep,
                ) {
                    Ok(fw) => (Ok(()), fw),
                    Err(e) => (
                        Err(e),
                        Forwarded {
                            status: 0,
                            ttfb_ms: 0,
                            total_ms: 0,
                            complete: false,
                            upstream_error: None,
                            fallback: false,
                        },
                    ),
                }
            };
            // Test-only diagnostics. Normal mode keeps its no-decode fast path
            // unless explicitly enabled. No text or hash leaves this process.
            let measured = trace_prefix
                && !fw.fallback
                && sent.is_ok()
                && fw.complete
                && (200..300).contains(&fw.status)
                && !info.compaction;
            // Sequence comes from the session recorder, not the number of
            // user messages or prefix samples. The first request after a
            // restart may not have a previous sample to compare against.
            if measured && applied {
                let (proof, packed, bytes) = evidence.as_ref().map_or(("na", "-", 0), |e| {
                    (e.native.as_str(), e.packed.as_str(), e.bytes)
                });
                log(
                    &self.paths,
                    &format!(
                        "context delivery seq={context_epoch} evidence={proof} packed={packed} bytes={bytes}"
                    ),
                );
            }
            if measured
                && let Some(state) = &state
                && let Some((raw, raw_size)) = working
                    .and_then(super::state::MessagePrefix::measure)
                    .or_else(|| {
                        parse_json()
                            .as_ref()
                            .and_then(super::state::MessagePrefix::measure)
                    })
            {
                let (selected, size) = selected_prefix.unwrap_or_else(|| (raw.clone(), raw_size));
                let current = [raw, selected];
                let previous = state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .measured_prefix
                    .replace(current.clone());
                if let Some(previous) = previous {
                    let raw_common = current[0].common(&previous[0]);
                    let common = current[1].common(&previous[1]);
                    log(
                        &self.paths,
                        &format!(
                            "context prefix raw_bytes={raw_size} sent_bytes={size} raw_common={raw_common} sent_common={common} {} raw_parts={} sent_parts={} evidence={} seq={context_epoch} budget={}",
                            current[0].diagnostic(&previous[0]),
                            current[0].composition(),
                            current[1].composition(),
                            evidence
                                .as_ref()
                                .filter(|e| e.bytes == 0)
                                .map_or("na", |e| e.native.as_str()),
                            current[0].budget()
                        ),
                    );
                }
            }
            if (applied || preserved)
                && let (Some(reg), Some(mut receipt)) = (registration.as_ref(), delivery)
            {
                let phase = if fw.fallback {
                    "fallback"
                } else if sent.is_ok() && fw.complete && (200..300).contains(&fw.status) {
                    if preserved { "preserved" } else { "included" }
                } else {
                    "interrupted"
                };
                receipt["phase"] = serde_json::json!(phase);
                settings::send_receipt(reg, &self.env, &self.home, receipt);
            }
            if fw.fallback
                && let (Some(hex), Some(state)) = (&session_hex, &state)
            {
                {
                    let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(epoch) = st.epoch.as_mut().filter(|epoch| {
                        info.turn_key
                            .as_ref()
                            .is_some_and(|key| epoch.turn_key == *key)
                    }) {
                        epoch.disabled = true;
                    }
                }
                self.save_session(hex, state);
            }
            let job = Job {
                agent,
                head_headers: pipeline::job_headers(&head.headers),
                body,
                info,
                tap: tap.finish(),
                started_at,
                ms: u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
                state,
                root: registration.as_ref().map(|reg| reg.root.clone()),
                mode,
                compaction_reserved,
            };
            self.send_job(job);
            sent?;
            fw
        } else {
            upstream::forward(&ua, &url, &head, &body, out, &mut NullTap, !keep)?
        };
        let mut line = format!(
            "{} {} {}: {}, первый байт {} мс, всего {} мс",
            agent.name(),
            head.method,
            head.masked_target(),
            fw.status,
            fw.ttfb_ms,
            fw.total_ms
        );
        if via_proxy {
            line.push_str(", через прокси агента");
        }
        if let Some(e) = &fw.upstream_error {
            line.push_str(&format!(", ответ посредника ({e})"));
        }
        if !fw.complete {
            line.push_str(", тело сверху оборвалось");
        }
        if fw.upstream_error.is_some() || !fw.complete {
            bump(&self.traffic.upstream_errors);
        }
        log(&self.paths, &line);
        Ok(keep && fw.complete)
    }

    /// Очередь разбора закрывается: поток разбора дорабатывает принятые задания и выходит, за ним
    /// — поток записи (несобранное — в спул без отправки).
    fn close(&self) {
        drop(
            self.pipeline
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

/// Параметры приёма.
pub struct ServeOpts {
    /// Адрес приёма: `127.0.0.1:<порт>` (порт 0 — любой свободный).
    pub bind: SocketAddr,
    pub paths: ProxyPaths,
    /// Домашний каталог пользователя: источники прокси агентов ([`NetCache`]).
    pub home: PathBuf,
    /// Строки `ready <порт>` и `drained` в stdout (их читает надзиратель).
    pub announce: bool,
    /// pid надзирателя для `run.json` (скрытый флаг `--supervisor-pid`, задача 10).
    pub supervisor_pid: Option<u32>,
}

/// Общее состояние приёма и потоков соединений.
struct Shared {
    stats: Stats,
    /// Запросы к модели (`classes`, `upstream_errors` в `/_zam/status`).
    traffic: Arc<Traffic>,
    /// Счётчики потока записи (`record` в `/_zam/status`).
    record: Arc<RecordStats>,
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
    /// Потоки отказа 503 ([`reject`]).
    rejecting: AtomicUsize,
}

impl Shared {
    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Закрыть приём (`drain` — с отметкой `drained`): флаг и соединение потока приёма к себе,
    /// чтобы он вышел из `accept`. Повтор — без действия. С закрытием запись и разбор переходят
    /// в режим передачи ([`RecordStats::closed`], решение контроллера M9.1): новый `serve` может
    /// уже работать с тем же спулом и состоянием сессий.
    fn close(&self, drain: bool) {
        if drain {
            self.drain.store(true, Ordering::SeqCst);
        }
        // [решение контроллера M9.1] до закрытия порта: новый `serve` займёт его сразу
        self.record.closed.store(true, Ordering::SeqCst);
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
        let _ = self.join_accept();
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
        let _ = self.join_accept();
        self.shared.wait_idle(STOP_WAIT);
    }

    /// Дождаться выхода потока приёма (после закрытия приёма); поток упал — ошибка с кодом 1.
    fn join_accept(&self) -> Result<(), CliError> {
        let t = self
            .accept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match t.map(JoinHandle::join) {
            Some(Err(_)) => Err(CliError::new(
                EXIT_CONFIG,
                "поток приёма посредника памяти упал (подробности — в выводе ошибок процесса)",
            )),
            _ => Ok(()),
        }
    }
}

impl Drop for ServeHandle {
    /// Приём не переживает свой `ServeHandle` (паника теста посредника в процессе): закрыть приём
    /// без ожидания соединений; после `drain`, `stop` и [`serve`] — без действия.
    fn drop(&mut self) {
        self.shared.close(false);
        let _ = self.join_accept();
    }
}

/// Занять адрес посредника. Windows: `SO_EXCLUSIVEADDRUSE` до `bind`, чтобы второй сокет не мог
/// перехватить порт через раздельное использование адреса.
#[cfg(not(windows))]
fn bind_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr)
}

#[cfg(windows)]
fn bind_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    use std::mem::MaybeUninit;
    use std::os::windows::io::{FromRawSocket, OwnedSocket};
    use windows::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, IPPROTO_TCP,
        SO_EXCLUSIVEADDRUSE, SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_IN6_0,
        SOCKET_ERROR, SOL_SOCKET, WSADATA, WSAStartup, bind, listen, setsockopt, socket,
    };

    unsafe {
        let mut data = MaybeUninit::<WSADATA>::uninit();
        if WSAStartup(0x202, data.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let family = if addr.is_ipv4() { AF_INET } else { AF_INET6 };
        let raw = socket(family.0.into(), SOCK_STREAM, IPPROTO_TCP.0)
            .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
        let owned = OwnedSocket::from_raw_socket(raw.0 as _);
        let yes = 1i32.to_ne_bytes();
        if setsockopt(raw, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&yes)) == SOCKET_ERROR {
            return Err(std::io::Error::last_os_error());
        }
        let bound = match addr {
            SocketAddr::V4(a) => {
                let address = SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: a.port().to_be(),
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(a.ip().octets()),
                        },
                    },
                    ..Default::default()
                };
                bind(
                    raw,
                    &address as *const SOCKADDR_IN as *const SOCKADDR,
                    size_of_val(&address) as i32,
                )
            }
            SocketAddr::V6(a) => {
                let address = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_port: a.port().to_be(),
                    sin6_flowinfo: a.flowinfo(),
                    sin6_addr: IN6_ADDR {
                        u: IN6_ADDR_0 {
                            Byte: a.ip().octets(),
                        },
                    },
                    Anonymous: SOCKADDR_IN6_0 {
                        sin6_scope_id: a.scope_id(),
                    },
                };
                bind(
                    raw,
                    &address as *const SOCKADDR_IN6 as *const SOCKADDR,
                    size_of_val(&address) as i32,
                )
            }
        };
        if bound == SOCKET_ERROR || listen(raw, 128) == SOCKET_ERROR {
            return Err(std::io::Error::last_os_error());
        }
        Ok(TcpListener::from(owned))
    }
}

/// Запустить приём: `serve.lock`, ключ установки, порт, поток приёма; запросы вне `/_zam/` —
/// маршруты агентов ([`AgentRoutes`]).
pub fn start(opts: ServeOpts) -> Result<ServeHandle, CliError> {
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
    let listener = bind_listener(opts.bind).map_err(|e| {
        CliError::config(format!(
            "посредник памяти не занял порт {} ({e}): порт занят другой программой или закрыт \
             системой — смените [proxy] port в ~/.zeroaimemory/config.toml",
            opts.bind
        ))
    })?;
    let addr = listener
        .local_addr()
        .map_err(|e| CliError::config(format!("адрес приёма посредника: {e}")))?;
    let record = Arc::new(RecordStats::default());
    let traffic = Arc::new(Traffic::default());
    let handler = Box::new(AgentRoutes::new(
        &key,
        &paths,
        &opts.home,
        Arc::clone(&record),
        Arc::clone(&traffic),
    ));
    let shared = Arc::new(Shared {
        stats: Stats::default(),
        traffic,
        record,
        key,
        paths,
        addr,
        announce: opts.announce,
        started_at: crate::cmd::hook::cache::now_rfc3339(),
        handler,
        closing: AtomicBool::new(false),
        drain: AtomicBool::new(false),
        lock: Mutex::new(Some(lock)),
        rejecting: AtomicUsize::new(0),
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
/// (`/_zam/drain`) и потоков соединений ([`wait_closed`]). Сбой записи `run.json` посредник не
/// останавливает — только строка в журнале **[решение исполнителя M9.1]**: агенты важнее
/// сведений для `zam proxy status`.
pub fn serve(opts: ServeOpts) -> Result<(), CliError> {
    let supervisor_pid = opts.supervisor_pid;
    let h = start(opts)?;
    let sh = Arc::clone(&h.shared);
    let port = h.addr().port();
    // время создания (мс; Linux — и тики от загрузки с меткой загрузки) — по нему остановка
    // узнаёт свой процесс (решение контроллера M9.1)
    let mark = |pid: Option<u32>| pid.map(procs::StartMark::of_pid).unwrap_or_default();
    let (me, sup) = (mark(Some(std::process::id())), mark(supervisor_pid));
    let run = RunInfo {
        serve_pid: std::process::id(),
        supervisor_pid,
        port,
        version: VERSION.to_string(),
        started_at: sh.started_at.clone(),
        serve_created: me.ms,
        supervisor_created: sup.ms,
        serve_start_ticks: me.ticks,
        supervisor_start_ticks: sup.ticks,
        host: procs::host_id(),
    };
    if let Err(e) = write_run(&sh.paths, &run) {
        log(&sh.paths, &format!("run.json не записан: {e}"));
    }
    if sh.announce {
        say(&format!("ready {port}"));
    }
    wait_closed(&h)
}

/// Дождаться закрытия приёма, затем потоков соединений (до 10 мин), затем потока записи (до
/// [`RECORD_WAIT`]): несобранные шаги ложатся в спул без отправки (решение контроллера M9.1) и
/// досылаются следующим `serve`, а не теряются с процессом; срок — на отправку, начатую до
/// закрытия **[решение исполнителя M9.1]**. Поток приёма упал — сразу ошибка с кодом 1: приёма
/// больше нет, надзиратель поднимет новый `serve`.
fn wait_closed(h: &ServeHandle) -> Result<(), CliError> {
    let sh = &h.shared;
    if let Err(e) = h.join_accept() {
        log(&sh.paths, "поток приёма упал: выход с кодом 1");
        return Err(e);
    }
    let left = sh.wait_idle(DRAIN_WAIT);
    sh.handler.close();
    let until = Instant::now() + RECORD_WAIT;
    while !sh.record.finished.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(WAIT_STEP);
    }
    let record = if sh.record.finished.load(Ordering::SeqCst) {
        "запись завершена"
    } else {
        "запись не завершилась за 15 с"
    };
    log(
        &sh.paths,
        &format!("остановлен: незавершённых соединений {left}, {record}"),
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
        log(
            &sh.paths,
            &format!("отказ 503: открыто {MAX_CONN} соединений"),
        );
        reject(sh, s);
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

/// Поток отказа 503: убавляет счётчик [`Shared::rejecting`] при выходе (и когда не запустился).
struct Rejecting(Arc<Shared>);

impl Drop for Rejecting {
    fn drop(&mut self) {
        self.0.rejecting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 503 соединению сверх предела и мягкое закрытие — в коротком потоке: поток приёма не ждёт
/// клиента. Таких потоков не больше [`REJECT_THREADS`]; сверх — 503 и дочитывание только уже
/// пришедшего входа, без ожидания.
fn reject(sh: &Arc<Shared>, s: TcpStream) {
    if sh.rejecting.fetch_add(1, Ordering::SeqCst) >= REJECT_THREADS {
        sh.rejecting.fetch_sub(1, Ordering::SeqCst);
        busy(sh, &s, Duration::ZERO);
        return;
    }
    let guard = Rejecting(Arc::clone(sh));
    let spawned = std::thread::Builder::new()
        .name("zam-proxy-reject".into())
        .spawn(move || {
            let g = guard;
            busy(&g.0, &s, LINGER_WAIT);
        });
    if let Err(e) = spawned {
        log(&sh.paths, &format!("поток отказа 503 не запущен: {e}"));
    }
}

/// Ответ 503 с закрытием и мягкое закрытие с ожиданием входа не дольше `wait`. Проверка health
/// получает подпись даже здесь: иначе чужой занятый порт нельзя отличить от перегруженного
/// посредника. При `wait` = 0 читаются только уже пришедшие байты.
fn busy(sh: &Shared, s: &TcpStream, wait: Duration) {
    let proof = s.try_clone().ok().and_then(|clone| {
        if wait.is_zero() {
            clone.set_nonblocking(true).ok()?;
        } else {
            clone.set_read_timeout(Some(REJECT_WRITE)).ok()?;
        }
        let head = http::read_head(&mut BufReader::new(clone)).ok()??;
        if head.path() == "/_zam/health"
            && control::key_matches(head.header(control::KEY_HEADER), &sh.key)
        {
            control::reply_proof(&head, &sh.key)
        } else {
            None
        }
    });
    let proof_header = proof
        .as_deref()
        .map(|p| (control::PROOF_HEADER, p))
        .into_iter()
        .collect::<Vec<_>>();
    let _ = s.set_write_timeout(Some(REJECT_WRITE));
    let body = serde_json::to_vec(&error_json(
        "busy",
        &format!("у посредника памяти открыто {MAX_CONN} соединений — повторите запрос"),
    ))
    .unwrap_or_default();
    let mut w = s;
    let _ = http::write_response(&mut w, 503, "application/json", &proof_header, &body, true);
    close_gently(s, wait);
}

/// Мягкое закрытие (модуль): `shutdown(Write)`, затем вход клиента дочитывается и отбрасывается до
/// его закрытия, не дольше `wait` и не больше [`LINGER_BYTES`]; `wait` = 0 — только уже
/// пришедшее, без ожидания.
fn close_gently(s: &TcpStream, wait: Duration) {
    let _ = s.shutdown(Shutdown::Write);
    let now_only = wait.is_zero();
    if now_only && s.set_nonblocking(true).is_err() {
        return;
    }
    let until = Instant::now() + wait;
    let mut left = LINGER_BYTES;
    let mut buf = [0u8; 8192];
    let mut r = s;
    while left > 0 {
        if !now_only {
            let now = Instant::now();
            if now >= until || s.set_read_timeout(Some(until - now)).is_err() {
                break;
            }
        }
        match r.read(&mut buf[..left.min(8192)]) {
            Ok(0) => break,
            Ok(n) => left -= n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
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

/// Сокет нового соединения: без задержки Нейгла (куски SSE — сразу), срок записи [`WRITE_IDLE`].
fn prepare(s: &TcpStream) {
    let _ = s.set_nodelay(true);
    let _ = s.set_write_timeout(Some(WRITE_IDLE));
}

/// Поток соединения: запросы по порядку, пока соединение живо, допускает keep-alive и приём
/// открыт.
fn conn_loop(sh: &Shared, stream: TcpStream) {
    prepare(&stream);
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
        let _ = r.get_ref().set_read_timeout(Some(IDLE_POLL));
        let head = match http::read_head_while(&mut r, READ_IDLE, || sh.closing()) {
            Ok(Some(h)) => h,
            Ok(None) => return,
            Err(e) => return refuse(sh, &mut out, &e, "заголовки"),
        };
        bump(&sh.stats.requests);
        let _ = r.get_ref().set_read_timeout(Some(IDLE_POLL));
        if head.expects_continue()
            && http::has_body(&head)
            && !http::declared_length(&head).is_some_and(|n| n > BODY_MAX)
            && out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err()
        {
            return;
        }
        let body = match http::read_body_while(&mut r, &head, BODY_MAX, READ_IDLE, || sh.closing())
        {
            Ok(b) => b,
            Err(e) => return refuse(sh, &mut out, &e, &head.masked_target()),
        };
        let _ = r.get_ref().set_read_timeout(None);
        let keep = head.keep_alive() && !sh.closing();
        let what = format!("{} {}", head.method, head.masked_target());
        let sent = if control::is_control(head.path()) {
            control_reply(sh, &head, &mut out, keep)
        } else {
            sh.handler.handle(head, body, &mut out, keep)
        };
        match sent {
            Err(e) => {
                bump(&sh.stats.errors);
                log(
                    &sh.paths,
                    &format!("ответ не отправлен ({what}): {}", e.kind()),
                );
                return;
            }
            // приём мог начать закрываться за время ответа (поток SSE): тогда — закрыть
            Ok(kept) if kept && keep && !sh.closing() => {}
            Ok(_) => {
                close_gently(&out, LINGER_WAIT);
                return;
            }
        }
    }
}

/// Ответ на неверный или неполученный запрос (`what` — что читалось, без значений) и мягкое
/// закрытие.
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
    close_gently(out, LINGER_WAIT);
}

/// Ответ управляющего пути; `/_zam/drain` — после ответа закрытие приёма и этого соединения.
/// Итог — как у [`Handler::handle`]: можно ли держать соединение.
fn control_reply(
    sh: &Shared,
    head: &ReqHead,
    out: &mut TcpStream,
    keep: bool,
) -> std::io::Result<bool> {
    let info = control::Info {
        stats: &sh.stats,
        traffic: Some(&sh.traffic),
        record: Some(&sh.record),
        port: sh.addr.port(),
        started_at: &sh.started_at,
        draining: sh.closing(),
    };
    let reply = control::route(head, &sh.key, &info);
    let body = serde_json::to_vec(&reply.body).unwrap_or_default();
    let proof = control::reply_proof(head, &sh.key);
    let mut headers: Vec<(&str, &str)> = reply.allow.map(|m| ("Allow", m)).into_iter().collect();
    if let Some(proof) = proof.as_deref() {
        headers.push((control::PROOF_HEADER, proof));
    }
    let close = !keep || reply.drain;
    let sent = http::write_response(
        out,
        reply.status,
        "application/json",
        &headers,
        &body,
        close,
    );
    if reply.drain {
        log(&sh.paths, "drain: закрытие приёма по /_zam/drain");
        sh.close(true);
    }
    sent.map(|()| !close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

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

    /// Статус ответа, `Connection: close`, тело (по `Content-Length`) и подпись.
    fn response_proven(r: &mut BufReader<TcpStream>) -> (u16, bool, String, Option<String>) {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        let mut len = 0usize;
        let mut close = false;
        let mut proof = None;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
                if k.eq_ignore_ascii_case("connection") && v.trim().eq_ignore_ascii_case("close") {
                    close = true;
                }
                if k.eq_ignore_ascii_case(control::PROOF_HEADER) {
                    proof = Some(v.trim().to_string());
                }
            }
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).unwrap();
        (status, close, String::from_utf8(body).unwrap(), proof)
    }

    /// Статус ответа, `Connection: close` и тело (по `Content-Length`).
    fn response_full(r: &mut BufReader<TcpStream>) -> (u16, bool, String) {
        let (status, close, body, _) = response_proven(r);
        (status, close, body)
    }

    /// Статус ответа и тело (по `Content-Length`).
    fn response(r: &mut BufReader<TcpStream>) -> (u16, String) {
        let (status, _, body, _) = response_proven(r);
        (status, body)
    }

    #[test]
    fn listener_cannot_be_bound_twice() {
        let first = bind_listener(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let addr = first.local_addr().unwrap();
        assert!(bind_listener(addr).is_err(), "повторный bind {addr}");
    }

    #[test]
    fn health_busy_and_errors_have_response_proof() {
        let home = tmp("proxy-response-proof");
        let a = start(opts(&home, 0)).unwrap();
        let key = std::fs::read_to_string(ProxyPaths::new(&home).key()).unwrap();
        let nonce = "0123456789abcdef0123456789abcdef";
        let s = TcpStream::connect(a.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        write!(
            w,
            "GET /_zam/health HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\nX-Zam-Proxy-Nonce: {nonce}\r\n\r\n"
        )
        .unwrap();
        let (status, _, body, proof) = response_proven(&mut r);
        assert_eq!(status, 200, "{body}");
        assert!(control::proof_matches(
            proof.as_deref().map(str::as_bytes),
            &key,
            nonce
        ));

        write!(
            w,
            "GET /_zam/status HTTP/1.1\r\nX-Zam-Proxy-Key: {}\r\nX-Zam-Proxy-Nonce: {nonce}\r\n\r\n",
            "0".repeat(32)
        )
        .unwrap();
        let (status, _, body, proof) = response_proven(&mut r);
        assert_eq!(status, 403, "{body}");
        assert!(control::proof_matches(
            proof.as_deref().map(str::as_bytes),
            &key,
            nonce
        ));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut cw = c.try_clone().unwrap();
        write!(
            cw,
            "GET /_zam/health HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\nX-Zam-Proxy-Nonce: {nonce}\r\n\r\n"
        )
        .unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        busy(&a.shared, &accepted, LINGER_WAIT);
        let (status, close, body, proof) = response_proven(&mut BufReader::new(c));
        assert_eq!(status, 503, "{body}");
        assert!(close);
        assert!(control::proof_matches(
            proof.as_deref().map(str::as_bytes),
            &key,
            nonce
        ));
        a.stop();
    }

    /// `HEAD` неизвестного пути: длина обычного JSON в заголовке, тела в ответе нет.
    #[test]
    fn head_not_found_has_no_body() {
        let home = tmp("proxy-head-not-found");
        let a = start(opts(&home, 0)).unwrap();
        let s = TcpStream::connect(a.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        (&s).write_all(b"HEAD /unknown HTTP/1.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut raw = Vec::new();
        (&s).read_to_end(&mut raw).unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 404 "), "{text}");
        assert!(head.contains("Content-Length: "), "{text}");
        assert!(body.is_empty(), "{text}");
        a.stop();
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
        // Начатые, но не завершённые следующие заголовки тоже не держат старый процесс.
        w.write_all(b"\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(50));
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

    /// Контракт ответа (рецензия задачи 1, п. 1): ответ на `POST /_zam/drain` несёт
    /// `Connection: close`, и соединение закрывается сразу — запрос, присланный следом в том же
    /// соединении, не обслуживается.
    #[test]
    fn drain_reply_closes_connection() {
        let home = tmp("proxy-drain-close");
        let a = start(opts(&home, 0)).unwrap();
        let key = std::fs::read_to_string(ProxyPaths::new(&home).key()).unwrap();
        let s = TcpStream::connect(a.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        write!(
            w,
            "POST /_zam/drain HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\nContent-Length: 0\r\n\r\n\
             GET /_zam/health HTTP/1.1\r\nX-Zam-Proxy-Key: {key}\r\n\r\n"
        )
        .unwrap();
        let (status, close, body) = response_full(&mut r);
        assert_eq!(status, 202, "{body}");
        assert!(close, "ответ drain — с Connection: close");
        let mut rest = Vec::new();
        let _ = r.read_to_end(&mut rest);
        assert!(rest.is_empty(), "{}", String::from_utf8_lossy(&rest));
        assert_eq!(a.shared.wait_idle(Duration::from_secs(5)), 0);
        a.stop();
    }

    /// Рецензия задачи 1, п. 4: паника потока приёма — ошибка ожидания `serve` с кодом 1, а не
    /// штатный выход.
    #[test]
    fn accept_panic_exits_1() {
        let home = tmp("proxy-accept-panic");
        let h = start(opts(&home, 0)).unwrap();
        h.shared.close(false);
        h.join_accept().expect("поток приёма вышел штатно");
        *h.accept.lock().unwrap() = Some(std::thread::spawn(|| {
            panic!("проба: паника потока приёма");
        }));
        let e = wait_closed(&h).expect_err("паника потока приёма — ошибка");
        assert_eq!(e.code, EXIT_CONFIG);
        assert!(h.join_accept().is_ok(), "поток уже собран");
        h.stop();
    }

    /// Рецензия задачи 1, п. 2: у сокета соединения — срок записи 60 с (клиент перестал читать,
    /// не закрыв сокет, — поток не висит вечно) и выключен алгоритм Нейгла.
    #[test]
    fn conn_socket_write_deadline() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        prepare(&s);
        assert_eq!(WRITE_IDLE, Duration::from_secs(60));
        assert_eq!(s.write_timeout().unwrap(), Some(WRITE_IDLE));
        assert!(s.nodelay().unwrap());
    }

    /// Мягкое закрытие: вход клиента после ответа дочитывается (клиент читает ответ целиком, без
    /// сброса соединения), не больше 1 МиБ; клиент закрыл — закрытие сразу.
    #[test]
    fn close_gently_reads_input() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let mut cw = c.try_clone().unwrap();
        let writer = std::thread::spawn(move || {
            let chunk = vec![b'z'; 64 * 1024];
            for _ in 0..8 {
                if cw.write_all(&chunk).is_err() {
                    break;
                }
            }
        });
        (&s).write_all(b"answer").unwrap();
        let t0 = Instant::now();
        let closer = std::thread::spawn(move || close_gently(&s, LINGER_WAIT));
        writer.join().unwrap();
        let mut got = String::new();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        (&c).read_to_string(&mut got).unwrap();
        assert_eq!(got, "answer");
        drop(c);
        closer.join().unwrap();
        assert!(t0.elapsed() < LINGER_WAIT + Duration::from_secs(1));
    }
}
