//! Режим контекста проекта у посредника памяти (M9.1 §6.1, §6.2, §11): откуда посредник берёт
//! режимы проекта ([`ModeSource`]), когда новый режим вступает в силу ([`mode_at_turn`]), получение
//! пакета памяти ([`fetch_context`]) и команда `zam proxy mode` ([`run_mode`]).
//!
//! - **Источник режимов** ([`ModeSource`], §6.2) отвечает сразу, без сети: последний ответ
//!   сервера, его нет — режимы регистрации сессии (`modes`, их пишет хук по ответу
//!   `/recall(session_start)`), их нет — «Обычный». Ответ сервера новее регистрации: она записана
//!   в начале сессии, а выбор в WebUI мог смениться **[решение исполнителя M9.1]**.
//! - **Обновление с сервера — вне потока разбора** **[решение контроллера M9.1]**: поток разбора
//!   сети не ждёт (его очередь — [`super::pipeline::QUEUE_JOBS`] заданий, лишние отбрасываются).
//!   Обновлением занят свой поток с очередью запросов ([`REFRESH_QUEUE`]): `GET /proxy/settings`
//!   не чаще раза в [`MODES_TTL`] (60 с) на корень и решение, на корень — не больше одного запроса
//!   в полёте. Сервер и токен — как у записи шагов ([`super::record::session_client`]): настройки
//!   корня регистрации с проверкой сервера сессии, напрямую, без прокси агента, без повторов;
//!   срок — [`MODES_DEADLINE`] (10 с) на всё обновление: зависший сервер одного корня не держит
//!   остальные **[решение контроллера M9.1]**. Сбой — прежнее значение и строка в журнал одна на
//!   череду сбоев корня. Сессия контрольной группы (`holdout`) — всегда «Обычный» без запроса
//!   **[решение контроллера M9.1]**.
//! - **Сервер без режимов** **[решение контроллера M9.1]**: перед запросом — признак
//!   `memory_proxy` тем же кэшем, что у записи ([`super::record::Features`], 10 мин). Нет признака —
//!   старый сервер: молча «Обычный», без строки в журнал, повтор — через
//!   [`super::record::FEATURE_TTL`]. Если признак есть, а запрос режимов ответил 404, решение
//!   исчезло или доступ потерян: это сбой, последний известный режим сохраняется.
//! - **Заказ — на любом запросе и в фоне, применение — на границе хода**: поток разбора спрашивает
//!   [`ModeSource`] у каждого запроса сессии с регистрацией, а поток обновления сам заказывает
//!   просроченные активные корни. Новый режим принимается только у
//!   запроса, который открывает ход ([`super::step::new_turn`]). Так к ближайшей границе хода
//!   ответ сервера обычно уже свежий: смена в WebUI действует со следующего хода (П10).
//! - **Граница хода** ([`mode_at_turn`]) — та же, что у шагов **[решение контроллера M9.1]**:
//!   запрос главной ветки с новым ключом хода или с признаком начала хода (Kimi Code
//!   `step_reason=turn_start` и при прежнем `user_input_id`). Посреди хода и у субагентов режим
//!   прежний: смена посреди эпохи теряет рассуждения модели (§6.2). Незнакомый этой версии режим
//!   вне [`AVAILABLE`] — «Обычный» и одна строка в журнал на сессию
//!   (§6.1).
//! - **Пакет памяти** ([`fetch_context`]) получает перехват при создании эпохи: короткий общий
//!   срок, без повторов и вне замка состояния сессии. При сбое перехват использует локальную
//!   выжимку исходного запроса.
//! - **`zam proxy mode [агент режим]`** ([`run_mode`]) — режимы проекта текущего каталога
//!   (`GET /proxy/settings`); с агентом и режимом — правка замены агента (`PUT
//!   /solutions/{guid}/proxy` со всем выбором). Менять режим — только в WebUI: правку сервер
//!   принимает лишь из сессии WebUI, токену отвечает 403 — команда печатает подсказку, код 3.
use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use zam_core::proxy::{AGENTS, AVAILABLE, FEATURE, ProjectModes, ProxyMode, SessionContext};

use super::classify::ReqInfo;
use super::log::log;
use super::paths::ProxyPaths;
use super::project::Registration;
use super::record;
use super::state::SessionState;
use super::step::new_turn;
use crate::client::{CliError, EXIT_TOKEN, EXIT_UNREACHABLE, Retry, Timeouts, read_json};
use crate::cmd::{Common, Ctx, connect, emit_json, old_server_code, solution_guid};

/// Срок свежести режимов проекта с сервера (§6.2).
pub const MODES_TTL: Duration = Duration::from_secs(60);
/// Срок обновления режимов одного корня — признак сервера и `GET /proxy/settings` вместе
/// **[решение контроллера M9.1]**: зависший сервер одного корня не держит остальные дольше.
pub const MODES_DEADLINE: Duration = Duration::from_secs(10);
/// Срок получения пакета памяти новой эпохи: сбой сервера не должен задерживать запрос агента.
const CONTEXT_DEADLINE: Duration = Duration::from_secs(2);
/// Предел числа запомненных корней **[решение исполнителя M9.1]**: сверх — забываются все, кроме
/// корней с запросом в полёте.
const KNOWN_MAX: usize = 1024;
/// Предел очереди запросов обновления **[решение исполнителя M9.1]**: полна — запрос не ставится,
/// следующий запрос сессии закажет его снова.
pub const REFRESH_QUEUE: usize = 64;
/// Совет на отказ `PUT` токену (тот же текст отдаёт сервер).
pub const PUT_HINT: &str = "менять режим — в WebUI: Решения → Контекст агентов";

/// Запрос режимов проекта с сервера для сессии с регистрацией (работает в потоке обновления, не
/// в потоке разбора): `Ok(Some)` — режимы; `Ok(None)` — старый сервер без признака
/// `memory_proxy`; `Err` — сбой или потерянный доступ к решению, текст для журнала.
pub type Fetch = Box<dyn FnMut(&Registration) -> Result<Option<ProjectModes>, String> + Send>;

/// Ключ режимов — корень и решение регистрации **[решение исполнителя M9.1]**: у корней одного
/// решения могут быть разные настройки сервера и токена.
type Key = (String, Option<String>);

/// Что известно о режимах корня.
#[derive(Default)]
struct Known {
    /// Следующее обновление не раньше; не было — `None`.
    next: Option<Instant>,
    /// Последний ответ сервера; у сервера без режимов — «Обычный».
    modes: Option<ProjectModes>,
    /// Идёт череда сбоев: строка о ней в журнале уже есть.
    failing: bool,
    /// Запрос в очереди или в полёте: второй не заказывается.
    in_flight: bool,
    /// Последняя регистрация активного корня для фонового обновления.
    registration: Option<Registration>,
}

/// Известное о режимах всех корней: пишет поток обновления, читает поток разбора.
type KnownMap = Arc<Mutex<HashMap<Key, Known>>>;

/// Источник режимов проекта посредника (модуль): ответ — сразу из памяти, обновление — потоком
/// `zam-proxy-modes`. Поток выходит, когда источник удалён (очередь закрыта) и текущий запрос
/// закончен; выхода `serve` он не держит.
pub struct ModeSource {
    known: KnownMap,
    /// Очередь потока обновления.
    tx: Arc<SyncSender<(Key, Registration)>>,
}

impl ModeSource {
    /// Источник с запросом `fetch` (в своём потоке) и сроком свежести `ttl`; поток не запущен —
    /// строка в журнал `paths`, режимы — из регистрации.
    pub fn new(paths: ProxyPaths, fetch: Fetch, ttl: Duration) -> ModeSource {
        let known: KnownMap = Arc::default();
        let (tx, rx) = sync_channel(REFRESH_QUEUE);
        let tx = Arc::new(tx);
        let (k2, p2, t2) = (Arc::clone(&known), paths.clone(), Arc::downgrade(&tx));
        let spawned = std::thread::Builder::new()
            .name("zam-proxy-modes".into())
            .spawn(move || refresh_loop(&p2, fetch, ttl, &t2, &rx, &k2));
        if let Err(e) = spawned {
            log(
                &paths,
                &format!("поток обновления режимов проекта не запущен: {e}"),
            );
        }
        ModeSource { known, tx }
    }

    /// Источник `serve`: запрос к серверу — [`fetch_modes`] с окружением процесса, домашним
    /// каталогом `home` и кэшем признака серверов `features` (общим с записью); срок —
    /// [`MODES_TTL`] (в отладочной сборке и с фичей `test-hooks` его подменяет
    /// `ZAM_TEST_PROXY_MODES_TTL_MS`).
    pub fn for_serve(paths: ProxyPaths, home: PathBuf, features: record::Features) -> ModeSource {
        let env = crate::cmd::zam_env();
        let fetch: Fetch =
            Box::new(move |reg: &Registration| fetch_modes(reg, &env, &home, &features));
        ModeSource::new(paths, fetch, test_ttl().unwrap_or(MODES_TTL))
    }

    /// Режимы проекта сессии с регистрацией `reg` (модуль) — сразу, без сети: последний ответ
    /// сервера, режимы регистрации, «Обычный». Срок обновления пришёл и запроса в полёте нет —
    /// обновление ставится в очередь потока без ожидания.
    pub fn modes(&self, reg: &Registration) -> ProjectModes {
        // [решение контроллера M9.1] контрольная группа A/B — всегда «Обычный», без запроса
        if reg.holdout {
            return ProjectModes::default();
        }
        let key = (reg.root.clone(), reg.solution.clone());
        let now = Instant::now();
        let mut g = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if g.len() >= KNOWN_MAX && !g.contains_key(&key) {
            g.retain(|_, k| k.in_flight);
        }
        let k = g.entry(key.clone()).or_default();
        k.registration = Some(reg.clone());
        let out = k
            .modes
            .clone()
            .or_else(|| reg.modes.clone())
            .unwrap_or_default();
        if !k.in_flight && k.next.is_none_or(|t| now >= t) {
            // [решение контроллера M9.1] поток разбора не ждёт: очередь полна или поток
            // обновления не работает — запрос не ставится, следующий запрос сессии закажет его
            k.in_flight = self.tx.try_send((key, reg.clone())).is_ok();
        }
        out
    }
}

/// Поток обновления режимов: запросы очереди `rx` по порядку, а по таймеру — просроченные
/// активные корни. Итог — в `known` (следующее обновление — через `ttl`, у сервера без режимов —
/// через [`record::FEATURE_TTL`]), строки о сбоях и восстановлении — в журнал `paths` вне замка.
/// Паника запроса — сбой, поток работает дальше.
fn refresh_loop(
    paths: &ProxyPaths,
    mut fetch: Fetch,
    ttl: Duration,
    tx: &Weak<SyncSender<(Key, Registration)>>,
    rx: &Receiver<(Key, Registration)>,
    known: &Mutex<HashMap<Key, Known>>,
) {
    loop {
        let wait = if ttl.is_zero() {
            Duration::from_secs(3600)
        } else {
            let g = known.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            g.values()
                .filter(|k| !k.in_flight && k.registration.is_some())
                .filter_map(|k| k.next)
                .map(|next| next.saturating_duration_since(now))
                .min()
                .unwrap_or(Duration::from_secs(3600))
                .max(Duration::from_millis(1))
        };
        let (key, reg) = match rx.recv_timeout(wait) {
            Ok(job) => job,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let Some(tx) = tx.upgrade() else {
                    break;
                };
                let now = Instant::now();
                let mut g = known.lock().unwrap_or_else(PoisonError::into_inner);
                for (key, k) in g.iter_mut() {
                    if k.in_flight || k.next.is_none_or(|next| next > now) {
                        continue;
                    }
                    let Some(reg) = k.registration.clone() else {
                        continue;
                    };
                    match tx.try_send((key.clone(), reg)) {
                        Ok(()) => k.in_flight = true,
                        Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return,
                    }
                }
                continue;
            }
        };
        let got = std::panic::catch_unwind(AssertUnwindSafe(|| fetch(&reg)))
            .unwrap_or_else(|_| Err("запрос режимов упал".into()));
        let now = Instant::now();
        let line = {
            let mut g = known.lock().unwrap_or_else(PoisonError::into_inner);
            let k = g.entry(key).or_default();
            // [решение контроллера M9.1] итог и снятие отметки «в полёте» — одной критической
            // секцией
            k.in_flight = false;
            k.next = Some(now + ttl);
            match got {
                Ok(Some(m)) => {
                    let back = std::mem::replace(&mut k.failing, false);
                    k.modes = Some(m);
                    back.then(|| format!("режимы проекта {} снова получены с сервера", reg.root))
                }
                // Старый сервер без признака — молча «Обычный», редкий повтор.
                Ok(None) => {
                    k.failing = false;
                    k.modes = Some(ProjectModes::default());
                    k.next = Some(now + record::FEATURE_TTL.max(ttl));
                    None
                }
                Err(why) if why.contains("(HTTP 404)") => {
                    k.next = Some(now + ttl.max(record::FEATURE_TTL));
                    None
                }
                Err(why) => {
                    k.next = Some(now + ttl.max(record::FEATURE_TTL));
                    if k.failing {
                        None
                    } else {
                        k.failing = true;
                        Some(format!(
                            "режимы проекта {} не получены с сервера ({why}): действует последний \
                             известный режим",
                            reg.root
                        ))
                    }
                }
            }
        };
        if let Some(l) = line {
            log(paths, &l);
        }
    }
}

/// Тестовая подмена срока свежести режимов ([`ModeSource::for_serve`]).
fn test_ttl() -> Option<Duration> {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_PROXY_MODES_TTL_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
    {
        return Some(Duration::from_millis(ms));
    }
    None
}

/// Режимы проекта сессии `reg` с сервера (модуль, поток обновления): клиент
/// [`record::session_client`] (окружение `env` — пара `ZAM_URL` + `ZAM_TOKEN` для своего адреса,
/// домашний каталог `home`), срок — [`MODES_DEADLINE`] на всё, без повторов. Признак
/// `memory_proxy` — кэш `features`; нет признака — `Ok(None)` без запроса режимов. Если признак
/// есть, ответ 404 от `GET /proxy/settings?solution=<guid>` означает потерю решения или доступа —
/// `Err`, чтобы не сбрасывать последний известный режим.
pub fn fetch_modes(
    reg: &Registration,
    env: &[(String, String)],
    home: &Path,
    features: &record::Features,
) -> Result<Option<ProjectModes>, String> {
    let (mut client, solution) = record::session_client(reg, env, home)?;
    let guid = solution.ok_or("у сессии нет решения")?;
    // [решение контроллера M9.1] короткий общий срок; повторов нет, как у записи
    client.set_timeouts(Timeouts::Deadline(Instant::now() + MODES_DEADLINE));
    client.set_retry(Retry::Off);
    // [решение контроллера M9.1] тот же признак и тот же кэш, что у записи
    if !features
        .check(&client, Instant::now())
        .map_err(|e| record::clean(&e.msg))?
    {
        return Ok(None);
    }
    match client
        .get("/proxy/settings", &[("solution", &guid)])
        .and_then(read_json)
    {
        Ok(v) => modes_of(&v).map(Some),
        Err(e) if e.http_status() == Some(404) => Err(format!(
            "сервер поддерживает режимы посредника, но решение {guid} недоступно (HTTP 404)"
        )),
        Err(e) => Err(record::clean(&e.msg)),
    }
}

/// Режимы проекта из ответа `GET /proxy/settings` (модуль): `modes` — действующий режим каждого
/// агента (замены `agents`), `default` — режим прочих, `limit_tokens`. Незнакомое этой версии
/// имя режима пропускается (агент идёт за `default`); нет `modes` — ошибка.
pub fn modes_of(v: &Value) -> Result<ProjectModes, String> {
    let Some(modes) = v.get("modes").and_then(Value::as_object) else {
        return Err("в ответе сервера нет modes".into());
    };
    let agents = modes
        .iter()
        .filter_map(|(a, m)| Some((a.clone(), ProxyMode::parse(m.as_str()?)?)))
        .collect();
    let default = v
        .get("default")
        .and_then(Value::as_str)
        .and_then(ProxyMode::parse)
        .unwrap_or_default();
    let limit_tokens: BTreeMap<String, u64> = v
        .get("limit_tokens")
        .and_then(|l| serde_json::from_value(l.clone()).ok())
        .unwrap_or_default();
    Ok(ProjectModes {
        default,
        agents,
        limit_tokens,
    })
}

/// Действующий режим сессии `st` у запроса `info` с режимами проекта `modes` (модуль): новый
/// режим принимается только на границе хода ([`new_turn`]: главная ветка, новый ключ хода или
/// признак начала хода), иначе — прежний `st.mode`. Режим вне [`AVAILABLE`] — «Обычный»; первый
/// такой режим сессии отмечается в `st.mode_unsupported` (строку в журнал пишет перехват).
pub fn mode_at_turn(st: &mut SessionState, info: &ReqInfo, modes: &ProjectModes) -> ProxyMode {
    // [решение контроллера M9.1] граница хода — общая с шагами (`step::new_turn`)
    if !new_turn(st, info) {
        return st.mode;
    }
    let want = modes.effective(info.agent.name());
    st.mode = if AVAILABLE.contains(&want) {
        want
    } else {
        if st.mode_unsupported.is_none() {
            st.mode_unsupported = Some(want);
        }
        ProxyMode::Normal
    };
    st.mode
}

/// Пакет памяти сессии для новой эпохи. Сеть выполняет вызывающий вне замка состояния;
/// сбой сервера обрабатывается локальной выжимкой запроса.
pub struct ServerBlocks {
    pub blocks: Vec<zam_core::dialogue::Block>,
    pub revoked_pairs: Vec<String>,
    pub projection_sha256: Option<String>,
    pub through_seq: u64,
    pub overflow: bool,
    pub path: &'static str,
    pub receipt: Option<(String, usize)>,
    pub shadow: Option<(usize, usize, u64)>,
}

// The proxy cannot clarify or fetch additional evidence. Only a diagnostic
// about the v1 page boundary is compatible with replacing the original history.
fn needs_original(missing: &[String]) -> bool {
    missing.iter().any(|reason| reason != "earlier_page")
}

fn fresh_files(root: &Path, block: &zam_core::dialogue::Block, left: &mut u64) -> bool {
    if block.files.is_empty() {
        return true;
    }
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    block.files.iter().all(|(rel, hash)| {
        let Some(expected) = hash else {
            return false;
        };
        if rel.is_empty()
            || rel.contains(':')
            || !Path::new(rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return false;
        }
        let Ok(file) = root.join(rel).canonicalize() else {
            return false;
        };
        if !file.starts_with(&root) {
            return false;
        }
        let Ok(meta) = file.metadata() else {
            return false;
        };
        if !meta.is_file() || meta.len() > *left {
            return false;
        }
        *left -= meta.len();
        crate::cmd::refs::hash_file(&file)
            .as_ref()
            .is_ok_and(|hash| hash == expected)
    })
}

pub(super) fn context_variant(reg: &Registration) -> Option<&'static str> {
    let choice = std::env::var("ZAM_CONTEXT_V2").ok()?;
    let scope = format!("{}/{}", reg.solution.as_deref()?, reg.agent);
    if choice == format!("clean/{scope}") && matches!(reg.agent.as_str(), "codex" | "kimi-code") {
        Some("clean")
    } else if choice == scope {
        Some("v2")
    } else if choice == format!("shadow/{scope}") {
        Some("shadow")
    } else {
        None
    }
}

pub fn fetch_context(
    reg: &Registration,
    session_id: &str,
    env: &[(String, String)],
    home: &Path,
    turn: &str,
    query: &str,
    epoch: u64,
) -> Result<ServerBlocks, String> {
    use zam_core::dialogue::{ContextResponse, FEATURE as BLOCKS, MAX_INSERT};
    let (mut client, _) = record::session_client(reg, env, home)?;
    client.set_timeouts(Timeouts::Deadline(Instant::now() + CONTEXT_DEADLINE));
    client.set_retry(Retry::Off);
    let path = format!("/sessions/{session_id}/context");
    let clean = |e: CliError| record::clean(&e.msg);
    let variant = context_variant(reg);
    let load_v1 = |client: &mut crate::client::Client| -> Result<SessionContext, String> {
        let value = client.get(&path, &[]).and_then(read_json).map_err(clean)?;
        let pack: SessionContext =
            serde_json::from_value(value).map_err(|_| "неверный пакет v1")?;
        if pack.version != 1 {
            return Err("неизвестная версия".into());
        }
        Ok(pack)
    };
    // A shadow failure must never remove the v1 response.
    let baseline = if variant == Some("shadow") {
        Some(load_v1(&mut client)?)
    } else {
        None
    };
    let mut shadow = None;
    if let Some(variant) = variant
        && !turn.is_empty()
        && client
            .get("/health", &[])
            .and_then(read_json)
            .is_ok_and(|v| {
                v["features"].as_array().is_some_and(|f| {
                    f.iter().any(|k| k == BLOCKS)
                        && (variant != "clean"
                            || f.iter().any(|k| k == zam_core::dialogue::clean::FEATURE))
                })
            })
    {
        let mut req = json!({"version":2,"turn":turn,"agent":reg.agent,"epoch":epoch,
            "query":query,"budget_tokens":MAX_INSERT,"timeout_ms":1500});
        if variant == "clean" {
            req["clean"] = json!(true);
            req["known"] = json!([zam_core::dialogue::clean::PROJECTION_V1]);
        }
        let result = client
            .post_json(&path, &req)
            .and_then(read_json)
            .ok()
            .and_then(|v| serde_json::from_value::<ContextResponse>(v).ok())
            .filter(|r| r.version == 2 && r.epoch == epoch);
        if let Some(mut result) = result {
            if matches!(variant, "v2" | "clean") {
                let mut left = 4 * 1024 * 1024;
                let mut unsafe_required = false;
                result.blocks.retain(|b| {
                    let valid = !b.stale && fresh_files(Path::new(&reg.root), b, &mut left);
                    unsafe_required |= b.required && !valid;
                    valid
                });
                return Ok(ServerBlocks {
                    blocks: result.blocks,
                    revoked_pairs: result.revoked_pairs,
                    projection_sha256: result.projection_sha256,
                    through_seq: result.coverage.latest,
                    overflow: unsafe_required
                        || result.cost.required_overflow
                        || needs_original(&result.missing),
                    path: variant,
                    receipt: Some((result.receipt, result.coverage.gaps.len())),
                    shadow: None,
                });
            }
            shadow = Some((
                result.cost.total,
                result.coverage.gaps.len(),
                result.elapsed_ms,
            ));
        }
    }
    if variant == Some("clean") {
        return Err("clean context unavailable".into());
    }
    let strategy = if baseline.is_some() { "shadow" } else { "v1" };
    let pack = match baseline {
        Some(pack) => pack,
        None => load_v1(&mut client)?,
    };
    let block = super::context::opaque(&pack.pack).ok_or("повреждённая обёртка")?;
    Ok(ServerBlocks {
        blocks: vec![block],
        revoked_pairs: Vec::new(),
        projection_sha256: None,
        through_seq: pack.through_seq,
        overflow: false,
        path: strategy,
        receipt: None,
        shadow,
    })
}

/// Best effort only. Never delays forwarding and never stores source text on the server.
pub fn send_receipt(reg: &Registration, env: &[(String, String)], home: &Path, receipt: Value) {
    type Delivery = (Registration, Vec<(String, String)>, PathBuf, Value);
    static QUEUE: std::sync::OnceLock<SyncSender<Delivery>> = std::sync::OnceLock::new();
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = sync_channel::<Delivery>(32);
        let _ = std::thread::Builder::new()
            .name("context-receipts".into())
            .spawn(move || {
                for (reg, env, home, receipt) in rx {
                    if let Ok((mut client, _)) = record::session_client(&reg, &env, &home) {
                        client.set_timeouts(Timeouts::Deadline(Instant::now() + CONTEXT_DEADLINE));
                        client.set_retry(Retry::Off);
                        let _ = client.post_json(
                            &format!("/sessions/{}/context/receipts", reg.session_id),
                            &receipt,
                        );
                    }
                }
            });
        tx
    });
    let _ = tx.try_send((reg.clone(), env.to_vec(), home.to_owned(), receipt));
}

/// Строка журнала о режиме `m` вне [`AVAILABLE`] у сессии `hex` (§6.1).
pub fn unsupported_line(hex: &str, m: ProxyMode) -> String {
    format!(
        "сессия {hex}: режим «{}» не поддерживается этой версией посредника — работает «Обычный»",
        m.as_str()
    )
}

/// Имя агента посредника по аргументу `zam proxy mode`: полные имена ([`AGENTS`]) и короткие
/// `claude`, `kimi` — как у `zam proxy enable` **[решение исполнителя M9.1]**.
pub(crate) fn agent_arg(a: &str) -> Result<&'static str, CliError> {
    let a = a.trim().to_ascii_lowercase();
    let full = match a.as_str() {
        "claude" => "claude-code",
        "kimi" => "kimi-code",
        other => other,
    };
    AGENTS
        .iter()
        .copied()
        .find(|x| *x == full)
        .ok_or_else(|| CliError::input(format!("незнакомый агент «{a}»: {}", AGENTS.join(", "))))
}

/// `GET /proxy/settings` решения `guid`; сервер без маршрута — совет обновить сервер.
fn get_settings(ctx: &Ctx, guid: &str) -> Result<Value, CliError> {
    ctx.client
        .get("/proxy/settings", &[("solution", guid)])
        .and_then(read_json)
        .map_err(|e| old_server_code(ctx, e, &[404], FEATURE, OLD_SERVER, EXIT_UNREACHABLE))
}

/// Сервер без режимов посредника: код 2, как у `zam usage` (решение контроллера M9.1).
const OLD_SERVER: &str =
    "сервер не поддерживает режимы посредника памяти (нужна версия с memory_proxy)";

/// `PUT /solutions/{guid}/proxy` с выбором `body`; 403 без особого вида (токен — не человек) —
/// совет про WebUI, код 3.
fn put_settings(ctx: &Ctx, guid: &str, body: &Value) -> Result<Value, CliError> {
    let bytes = serde_json::to_vec(body).map_err(|e| CliError::input(e.to_string()))?;
    let path = format!("/solutions/{guid}/proxy");
    ctx.client
        .put_json_body(&path, bytes)
        .and_then(read_json)
        .map_err(|e| {
            let kind = e
                .problem
                .as_ref()
                .and_then(|p| p.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("about:blank");
            if e.http_status() == Some(403) && kind == "about:blank" {
                return CliError::new(EXIT_TOKEN, PUT_HINT);
            }
            old_server_code(ctx, e, &[404, 405], FEATURE, OLD_SERVER, EXIT_UNREACHABLE)
        })
}

/// Выбор из ответа сервера `v` для `PUT` (тело `PUT` — весь выбор): `default`, замены `agents`,
/// `limit_tokens` — по полям и по агентам, значения как пришли **[решение контроллера M9.1]**:
/// незнакомый клиенту режим одного агента не сбрасывает выбор остальных и сам не теряется (решает
/// сервер). Значения не той формы (не строка режима, не целое лимита) пропускаются.
fn choice_of(v: &Value) -> Value {
    let pick = |k: &str, keep: fn(&Value) -> bool| -> Map<String, Value> {
        v.get(k)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(_, x)| keep(x))
            .map(|(a, x)| (a.clone(), x.clone()))
            .collect()
    };
    let mut out = Map::new();
    if let Some(d) = v.get("default").filter(|d| d.is_string()) {
        out.insert("default".into(), d.clone());
    }
    out.insert(
        "agents".into(),
        Value::Object(pick("agents", Value::is_string)),
    );
    out.insert(
        "limit_tokens".into(),
        Value::Object(pick("limit_tokens", Value::is_u64)),
    );
    Value::Object(out)
}

/// Текст ответа для человека: режим каждого агента, доступные режимы.
fn print_settings(v: &Value) {
    let modes = &v["modes"];
    let overridden = v["agents"].as_object();
    for a in AGENTS {
        let m = modes[a].as_str().unwrap_or("normal");
        let own = overridden.is_some_and(|o| o.contains_key(a));
        let mark = if own {
            ""
        } else {
            " (режим проекта)"
        };
        println!("{a}: {m}{mark}");
    }
    let avail: Vec<&str> = v["available"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    println!("доступны: {}", avail.join(", "));
}

/// `zam proxy mode [агент режим]` (модуль): без аргументов — режимы проекта текущего каталога;
/// с агентом и режимом — правка его замены (весь выбор — `PUT`); один аргумент — код 6.
pub fn run_mode(
    agent: Option<String>,
    mode: Option<String>,
    common: &Common,
) -> Result<(), CliError> {
    let change = match (agent, mode) {
        (None, None) => None,
        (Some(a), Some(m)) => {
            let a = agent_arg(&a)?;
            let m = m.trim().to_ascii_lowercase();
            let m = ProxyMode::parse(&m).ok_or_else(|| {
                CliError::input(format!("незнакомый режим «{m}»: normal, limit, memory"))
            })?;
            Some((a, m))
        }
        _ => {
            return Err(CliError::input(
                "нужны агент и режим: zam proxy mode <агент> <режим>",
            ));
        }
    };
    let ctx = connect(common)?;
    let guid = solution_guid(&ctx, None)?;
    let mut v = get_settings(&ctx, &guid)?;
    if let Some((a, m)) = change {
        let mut body = choice_of(&v);
        body["agents"][a] = json!(m.as_str());
        v = put_settings(&ctx, &guid, &body)?;
    }
    if ctx.json {
        return emit_json(&v);
    }
    print_settings(&v);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hook::Agent;
    use crate::cmd::proxy::classify::{classify_body, classify_headers};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unresolved_read_and_unknown_omissions_keep_original_messages() {
        assert!(!needs_original(&[]));
        assert!(!needs_original(&["earlier_page".into()]));
        for reason in [
            "state_changed",
            "read_required",
            "ambiguous_target",
            "unknown",
        ] {
            assert!(needs_original(&["earlier_page".into(), reason.into()]));
        }
    }

    #[test]
    fn working_copy_must_match_evidence_before_insertion() {
        use zam_core::dialogue::{Block, Kind};
        let dir = tmp("context-proof");
        let file = dir.join("schema.rs");
        std::fs::write(&file, b"one").unwrap();
        let mut b = Block::new("s".into(), Kind::Decision, "ok".into());
        let digest = Some(crate::cmd::refs::hash_file(&file).unwrap());
        b.files.insert("schema.rs".into(), digest.clone());
        assert!(fresh_files(&dir, &b, &mut 3));
        assert!(!fresh_files(&dir, &b, &mut 2));
        std::fs::write(&file, b"two").unwrap();
        assert!(!fresh_files(&dir, &b, &mut 10));
        b.files.clear();
        b.files.insert("../schema.rs".into(), digest);
        assert!(!fresh_files(&dir, &b, &mut 10));
    }

    /// Регистрация сессии Codex корня `root` с режимами `modes`.
    fn reg(root: &str, modes: Option<ProjectModes>, holdout: bool) -> Registration {
        Registration {
            agent: "codex".into(),
            session_id: "sess-fx".into(),
            cwd: root.into(),
            root: root.into(),
            solution: Some("0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e61".into()),
            server: None,
            modes,
            holdout,
            at: String::new(),
        }
    }

    /// Режимы: замена у Codex.
    fn codex_mode(m: ProxyMode) -> ProjectModes {
        ProjectModes {
            agents: [("codex".to_string(), m)].into(),
            ..ProjectModes::default()
        }
    }

    /// Сведения запроса агента `agent` по заголовкам `h` и телу `body`.
    fn info(agent: Agent, h: &[(&str, String)], body: &Value) -> ReqInfo {
        let h: Vec<(String, Vec<u8>)> = h
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone().into_bytes()))
            .collect();
        let mut i = classify_headers(agent, &h);
        classify_body(&mut i, &h, body);
        i
    }

    /// Запрос Codex хода `turn`; `sub` — субагент.
    fn codex(turn: &str, sub: bool) -> ReqInfo {
        let meta = json!({"session_id": "sess-fx", "turn_id": turn});
        let mut h = vec![("x-codex-turn-metadata", meta.to_string())];
        if sub {
            h.push(("x-openai-subagent", "review".to_string()));
        }
        info(Agent::Codex, &h, &json!({}))
    }

    /// Запрос Kimi Code с `step_reason` `step` и ходом `input`.
    fn kimi(step: &str, input: &str) -> ReqInfo {
        let meta = json!({"agent_role": "main", "step_reason": step, "user_input_id": input});
        info(
            Agent::Kimi,
            &[("x-msh-client-metadata", meta.to_string())],
            &json!({"prompt_cache_key": "sess-kimi-fx"}),
        )
    }

    /// Шаг сессии `st` по запросу `i` (как поток разбора): режим, затем ход.
    fn step(st: &mut SessionState, i: &ReqInfo, modes: &ProjectModes) -> ProxyMode {
        let m = mode_at_turn(st, i, modes);
        if new_turn(st, i)
            && let Some(k) = &i.turn_key
        {
            st.turn_key = Some(k.clone());
        }
        m
    }

    /// Решение контроллера M9.1 (П10): новый режим — только на границе хода. Codex: посреди хода
    /// (тот же `turn_id`) и у субагента режим прежний; новый ход — новый режим. Режим вне
    /// [`AVAILABLE`] — «Обычный» и одна отметка на сессию. Kimi Code: `turn_start` при том же
    /// `user_input_id` — граница хода, `tool_results` — нет.
    #[test]
    fn mode_only_at_turn_boundary() {
        let mut st = SessionState::default();
        let normal = ProjectModes::default();
        let limit = codex_mode(ProxyMode::Limit);
        assert_eq!(
            step(&mut st, &codex("t1", false), &normal),
            ProxyMode::Normal
        );
        // посреди хода смена выбора не действует и не отмечается
        assert_eq!(
            step(&mut st, &codex("t1", false), &limit),
            ProxyMode::Normal
        );
        assert_eq!(step(&mut st, &codex("t2", true), &limit), ProxyMode::Normal);
        assert_eq!(st.mode_unsupported, None);
        assert_eq!(step(&mut st, &codex("t2", false), &limit), ProxyMode::Limit);
        let memory = codex_mode(ProxyMode::Memory);
        assert_eq!(
            step(&mut st, &codex("t3", false), &memory),
            ProxyMode::Memory
        );
        assert_eq!(st.mode_unsupported, None);
        assert_eq!(st.mode, ProxyMode::Memory);

        let mut st = SessionState::default();
        assert!(new_turn(&st, &kimi("turn_start", "in-1")));
        assert_eq!(
            step(&mut st, &kimi("turn_start", "in-1"), &normal),
            ProxyMode::Normal
        );
        let kimi_limit = ProjectModes {
            default: ProxyMode::Limit,
            ..ProjectModes::default()
        };
        assert!(!new_turn(&st, &kimi("tool_results", "in-1")));
        assert_eq!(
            step(&mut st, &kimi("tool_results", "in-1"), &kimi_limit),
            ProxyMode::Normal
        );
        assert_eq!(st.mode_unsupported, None);
        assert!(new_turn(&st, &kimi("turn_start", "in-1")), "тот же ключ");
        assert_eq!(
            step(&mut st, &kimi("turn_start", "in-1"), &kimi_limit),
            ProxyMode::Limit
        );
        assert_eq!(st.mode_unsupported, None);
    }

    /// Ждать конца обновлений источника `src` (не дольше 10 с).
    fn wait_idle(src: &ModeSource) {
        let t0 = Instant::now();
        while src.known.lock().unwrap().values().any(|k| k.in_flight) {
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "обновление не закончилось"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ждать, пока счётчик `n` дойдёт до `want` (не дольше 10 с).
    fn wait_calls(n: &AtomicUsize, want: usize) {
        let t0 = Instant::now();
        while n.load(Ordering::SeqCst) < want {
            assert!(t0.elapsed() < Duration::from_secs(10), "нет запроса {want}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Сделать кэш корня просроченным, не дожидаясь длинного рабочего TTL.
    fn expire(src: &ModeSource, root: &str) {
        let mut g = src.known.lock().unwrap();
        let k = g
            .iter_mut()
            .find(|((r, _), _)| r == root)
            .map(|(_, k)| k)
            .unwrap();
        k.next = Some(Instant::now() - Duration::from_millis(1));
    }

    /// Журнал `paths`, когда в нём `n` строк с `what` (не дольше 10 с): строку поток обновления
    /// пишет после снятия отметки «в полёте».
    fn wait_log(paths: &ProxyPaths, what: &str, n: usize) -> String {
        let t0 = Instant::now();
        loop {
            let log = std::fs::read_to_string(paths.log()).unwrap_or_default();
            if log.matches(what).count() >= n {
                return log;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "нет «{what}»: {log}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Решение контроллера M9.1: источник отвечает сразу, пока запрос к серверу висит, — режимы
    /// регистрации, на корень один запрос в полёте; пришёл ответ — он новее регистрации и живёт
    /// срок кэша без новых запросов. Регистрации без режимов — «Обычный»; контрольная группа —
    /// «Обычный» без запроса.
    #[test]
    fn mode_source_never_waits_for_server() {
        let paths = ProxyPaths::new(&tmp("proxy-settings-nowait"));
        let (go, wait) = std::sync::mpsc::channel::<Result<Option<ProjectModes>, String>>();
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&calls);
        let fetch: Fetch = Box::new(move |_: &Registration| {
            c2.fetch_add(1, Ordering::SeqCst);
            wait.recv().unwrap_or_else(|_| Err("закрыто".into()))
        });
        let src = ModeSource::new(paths, fetch, Duration::from_secs(3600));
        let from_reg = codex_mode(ProxyMode::Memory);
        let r = reg("/repo-a", Some(from_reg.clone()), false);
        let t0 = Instant::now();
        for _ in 0..100 {
            assert_eq!(src.modes(&r), from_reg);
        }
        assert!(t0.elapsed() < Duration::from_secs(2), "без ожидания сети");
        wait_calls(&calls, 1);
        assert_eq!(src.modes(&r), from_reg);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "один запрос в полёте");
        go.send(Ok(Some(codex_mode(ProxyMode::Limit)))).unwrap();
        wait_idle(&src);
        assert_eq!(src.modes(&r), codex_mode(ProxyMode::Limit));
        let held = reg("/repo-c", Some(from_reg.clone()), true);
        assert_eq!(src.modes(&held), ProjectModes::default());
        let bare = reg("/repo-b", None, false);
        assert_eq!(src.modes(&bare), ProjectModes::default());
        wait_calls(&calls, 2);
        go.send(Err("сервер молчит".into())).unwrap();
        wait_idle(&src);
        assert_eq!(src.modes(&bare), ProjectModes::default());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "срок не прошёл, контрольная группа — без запроса"
        );
    }

    /// Активный корень обновляется по таймеру без новых запросов агента; новый ответ применяется
    /// к общему источнику, а сетевой вызов остаётся в потоке обновления.
    #[test]
    fn mode_source_refreshes_active_key_in_background() {
        let paths = ProxyPaths::new(&tmp("proxy-settings-background"));
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&calls);
        let fetch: Fetch = Box::new(move |_: &Registration| {
            Ok(Some(codex_mode(
                if c2.fetch_add(1, Ordering::SeqCst) == 0 {
                    ProxyMode::Limit
                } else {
                    ProxyMode::Memory
                },
            )))
        });
        let src = ModeSource::new(paths, fetch, Duration::from_millis(20));
        let r = reg("/repo-background", Some(ProjectModes::default()), false);
        assert_eq!(src.modes(&r), ProjectModes::default());
        wait_calls(&calls, 1);
        wait_idle(&src);
        assert_eq!(src.modes(&r), codex_mode(ProxyMode::Limit));
        wait_calls(&calls, 2);
        wait_idle(&src);
        assert_eq!(src.modes(&r), codex_mode(ProxyMode::Memory));
    }

    /// Удаление источника закрывает очередь: текущий запрос завершается, затем поток выходит и
    /// освобождает замыкание запроса, а не ждёт следующего таймера.
    #[test]
    fn mode_source_drop_stops_refresh_thread() {
        struct Finish(Option<std::sync::mpsc::Sender<()>>);
        impl Drop for Finish {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }

        let paths = ProxyPaths::new(&tmp("proxy-settings-drop"));
        let (go, wait) = std::sync::mpsc::channel();
        let (finished, stopped) = std::sync::mpsc::channel();
        let finish = Finish(Some(finished));
        let fetch: Fetch = Box::new(move |_: &Registration| {
            let _keep_until_thread_exit = &finish;
            wait.recv().unwrap_or_else(|_| Err("закрыто".into()))
        });
        let src = ModeSource::new(paths, fetch, Duration::from_secs(3600));
        assert_eq!(
            src.modes(&reg("/repo-drop", None, false)),
            ProjectModes::default()
        );
        drop(src);
        go.send(Ok(Some(ProjectModes::default()))).unwrap();
        stopped
            .recv_timeout(Duration::from_secs(2))
            .expect("поток обновления не завершился");
    }

    /// §6.2: сбой сервера — последний ответ; строка в журнал одна на череду сбоев и одна о
    /// восстановлении. В рабочем длинном TTL следующий запрос заказан на просроченном кэше.
    #[test]
    fn mode_source_failure_streak() {
        let paths = ProxyPaths::new(&tmp("proxy-settings-streak"));
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&calls);
        let fetch: Fetch =
            Box::new(
                move |_: &Registration| match c2.fetch_add(1, Ordering::SeqCst) + 1 {
                    1 => Ok(Some(codex_mode(ProxyMode::Limit))),
                    2 | 3 => Err("сервер молчит".into()),
                    _ => Ok(Some(ProjectModes::default())),
                },
            );
        let src = ModeSource::new(paths.clone(), fetch, Duration::from_secs(3600));
        let from_reg = codex_mode(ProxyMode::Memory);
        let r = reg("/repo-d", Some(from_reg.clone()), false);
        // ответа ещё нет — режимы регистрации
        assert_eq!(src.modes(&r), from_reg);
        let limit = codex_mode(ProxyMode::Limit);
        for (i, want) in [&limit, &limit, &limit, &ProjectModes::default()]
            .into_iter()
            .enumerate()
        {
            wait_idle(&src);
            expire(&src, "/repo-d");
            assert_eq!(&src.modes(&r), want, "вызов {}", i + 2);
        }
        wait_idle(&src);
        let log = wait_log(&paths, "/repo-d снова получены", 1);
        assert_eq!(log.matches("/repo-d не получены").count(), 1, "{log}");
        assert_eq!(log.matches("/repo-d снова получены").count(), 1, "{log}");
    }

    /// У старого сервера без признака `memory_proxy` — молча «Обычный», и режимы регистрации
    /// тоже не действуют; строки в журнал нет, следующий запрос — не раньше срока признака.
    /// После череды сбоев — без строки о восстановлении.
    #[test]
    fn mode_source_server_without_modes_quiet() {
        let paths = ProxyPaths::new(&tmp("proxy-settings-quiet"));
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&calls);
        let fetch: Fetch = Box::new(move |reg: &Registration| {
            c2.fetch_add(1, Ordering::SeqCst);
            if reg.root == "/repo-f" && c2.load(Ordering::SeqCst) == 2 {
                return Err("сервер молчит".into());
            }
            Ok(None)
        });
        let src = ModeSource::new(paths.clone(), fetch, Duration::from_secs(3600));
        let from_reg = codex_mode(ProxyMode::Memory);
        let r = reg("/repo-e", Some(from_reg.clone()), false);
        assert_eq!(src.modes(&r), from_reg, "ответа ещё нет — регистрация");
        wait_idle(&src);
        for _ in 0..20 {
            assert_eq!(src.modes(&r), ProjectModes::default());
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "повтор — не раньше срока признака"
        );
        // сбой, затем сервер без режимов: строка о сбое одна, о восстановлении — нет
        let f = reg("/repo-f", Some(from_reg.clone()), false);
        assert_eq!(src.modes(&f), from_reg);
        wait_idle(&src);
        assert_eq!(src.modes(&f), from_reg, "сбой — режимы регистрации");
        expire(&src, "/repo-f");
        assert_eq!(src.modes(&f), from_reg);
        wait_idle(&src);
        assert_eq!(src.modes(&f), ProjectModes::default());
        wait_log(&paths, "/repo-f не получены", 1);
        let log = std::fs::read_to_string(paths.log()).unwrap_or_default();
        assert!(!log.contains("/repo-e"), "{log}");
        assert!(!log.contains("снова получены"), "{log}");
    }

    /// У сервера с признаком `memory_proxy` ответ 404 — потеря решения или доступа, а не признак
    /// старого сервера: `fetch_modes` возвращает ошибку, чтобы последний режим остался в силе.
    #[test]
    fn fetch_modes_404_is_not_an_old_server() {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let (status, body) = if request.starts_with("GET /api/v1/health") {
                    (200, json!({"features": [FEATURE]}).to_string())
                } else {
                    assert!(
                        request.starts_with("GET /api/v1/proxy/settings?"),
                        "{request}"
                    );
                    (404, json!({"title": "решение не найдено"}).to_string())
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let home = tmp("proxy-settings-404-home");
        let env = vec![
            ("ZAM_URL".into(), url.clone()),
            ("ZAM_TOKEN".into(), "zam_test_token".into()),
        ];
        let mut registration = reg("/repo-404", Some(codex_mode(ProxyMode::Limit)), false);
        registration.server = Some(url);
        let error =
            fetch_modes(&registration, &env, &home, &record::Features::default()).unwrap_err();
        assert!(error.contains("HTTP 404"), "{error}");
        server.join().unwrap();
    }

    /// Ответ `GET /proxy/settings` → режимы: `modes` — замены по агентам, `default`,
    /// `limit_tokens`; незнакомое имя режима пропускается; нет `modes` — ошибка.
    #[test]
    fn modes_of_response() {
        let v = json!({"solution": "g", "default": "normal",
                       "agents": {"codex": "limit"},
                       "modes": {"claude-code": "normal", "codex": "limit", "kimi-code": "turbo"},
                       "limit_tokens": {"codex": 120000}, "available": ["normal"], "rev": 3});
        let m = modes_of(&v).unwrap();
        assert_eq!(m.effective("codex"), ProxyMode::Limit);
        assert_eq!(m.effective("claude-code"), ProxyMode::Normal);
        assert_eq!(m.effective("kimi-code"), ProxyMode::Normal);
        assert_eq!(m.limit_tokens.get("codex"), Some(&120_000));
        assert!(modes_of(&json!({"rev": 1})).is_err());
    }

    /// Выбор для `PUT` из ответа сервера: `default`, `agents`, `limit_tokens`; действующие
    /// `modes`, `rev` и прочее не входят. Решение контроллера M9.1: незнакомый клиенту режим
    /// одного агента не сбрасывает остальных и передаётся как есть; значения не той формы
    /// пропускаются. Аргументы агента — полные и короткие имена.
    #[test]
    fn choice_and_agent_args() {
        let v = json!({"solution": "g", "default": "normal", "agents": {"codex": "normal"},
                       "modes": {"codex": "normal"}, "limit_tokens": {}, "rev": 2});
        assert_eq!(
            choice_of(&v),
            json!({"default": "normal", "agents": {"codex": "normal"}, "limit_tokens": {}})
        );
        let v = json!({"default": "turbo", "agents": {"codex": "normal", "kimi-code": "turbo",
                                                      "claude-code": 5},
                       "limit_tokens": {"codex": 120000, "kimi-code": "много"}});
        assert_eq!(
            choice_of(&v),
            json!({"default": "turbo",
                   "agents": {"codex": "normal", "kimi-code": "turbo"},
                   "limit_tokens": {"codex": 120000}})
        );
        assert_eq!(
            choice_of(&json!({})),
            json!({"agents": {}, "limit_tokens": {}})
        );
        assert_eq!(agent_arg("claude").unwrap(), "claude-code");
        assert_eq!(agent_arg("Kimi-Code").unwrap(), "kimi-code");
        assert_eq!(agent_arg("codex").unwrap(), "codex");
        assert!(agent_arg("gemini").is_err());
        assert!(unsupported_line("abcd", ProxyMode::Limit).contains("«limit»"));
    }
}
