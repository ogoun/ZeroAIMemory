//! Режим контекста проекта у посредника памяти (M9.1 §6.1, §6.2, §11): откуда посредник берёт
//! режимы проекта ([`ModeSource`]), когда новый режим вступает в силу ([`mode_at_turn`]), подмена
//! запроса режимом ([`intercept`]) и команда `zam proxy mode` ([`run_mode`]).
//!
//! - **Источник режимов** ([`ModeSource`], §6.2): режимы из регистрации сессии (`modes`, их
//!   пишет хук по ответу `/recall(session_start)`), затем свежие — `GET /proxy/settings` с кэшем
//!   [`MODES_TTL`] (60 с) на корень и решение. К серверу — тем же путём, что запись шагов
//!   ([`super::record::session_client`]) **[решение контроллера M9.1]**: сервер и токен —
//!   настройками корня регистрации с проверкой сервера сессии, напрямую, без прокси агента.
//!   Сервер не ответил — последний известный ответ, его нет — режимы регистрации, их нет —
//!   «Обычный»; строка в журнал одна на череду сбоев корня. Сессия контрольной группы
//!   (`holdout`) — всегда «Обычный» без запроса **[решение контроллера M9.1]**.
//! - **Запрос режимов — только на границе хода**: поток разбора спрашивает [`ModeSource`] лишь у
//!   запроса, который открывает ход ([`super::step::new_turn`]), — посреди хода к серверу не
//!   ходит.
//! - **Граница хода** ([`mode_at_turn`]) — та же, что у шагов **[решение контроллера M9.1]**:
//!   запрос главной ветки с новым ключом хода или с признаком начала хода (Kimi Code
//!   `step_reason=turn_start` и при прежнем `user_input_id`). Посреди хода и у субагентов режим
//!   прежний: смена посреди эпохи теряет рассуждения модели (§6.2). Режим вне [`AVAILABLE`]
//!   (значение пришло после отката с этапа 2) — «Обычный» и одна строка в журнал на сессию
//!   (§6.1).
//! - **Подмена запроса** ([`intercept`]) — место режимов `limit` и `memory` этапа 2: на этапе 1
//!   ([`AVAILABLE`] — только «Обычный») состояние сессии не читается ([`intercept_state`]), тело
//!   уходит вверх как пришло.
//! - **`zam proxy mode [агент режим]`** ([`run_mode`]) — режимы проекта текущего каталога
//!   (`GET /proxy/settings`); с агентом и режимом — правка замены агента (`PUT
//!   /solutions/{guid}/proxy` со всем выбором). Менять режим может только человек: токену сервер
//!   отвечает 403 — совет про WebUI и код 3.
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zam_core::proxy::{AGENTS, AVAILABLE, FEATURE, ProjectModes, ProxyMode};

use super::classify::ReqInfo;
use super::http::ReqHead;
use super::log::log;
use super::paths::{ProxyPaths, hex16};
use super::project::{Projects, Registration};
use super::record;
use super::state::SessionState;
use super::step::new_turn;
use crate::client::{CliError, EXIT_TOKEN, Retry, Timeouts, read_json};
use crate::cmd::{Common, Ctx, connect, emit_json, old_server, solution_guid};

/// Срок свежести режимов проекта с сервера (§6.2).
pub const MODES_TTL: Duration = Duration::from_secs(60);
/// Предел числа запомненных корней **[решение исполнителя M9.1]**: сверх — память очищается.
const KNOWN_MAX: usize = 1024;
/// Совет на отказ `PUT` токену (тот же текст отдаёт сервер).
pub const PUT_HINT: &str = "менять режим — в WebUI: Решения → Контекст агентов";

/// Запрос режимов проекта с сервера для сессии с регистрацией; сбой — текст для журнала.
pub type Fetch = Box<dyn FnMut(&Registration) -> Result<ProjectModes, String> + Send>;

/// Режимы проекта запроса для потока разбора ([`super::pipeline::spawn_pipeline`]).
pub type ModesFn = Box<dyn FnMut(&ReqInfo) -> ProjectModes + Send>;

/// Что известно о режимах корня.
struct Known {
    /// Момент последнего запроса к серверу.
    at: Instant,
    /// Последний ответ сервера.
    modes: Option<ProjectModes>,
    /// Идёт череда сбоев: строка о ней в журнале уже есть.
    failing: bool,
}

/// Источник режимов проекта посредника (модуль).
pub struct ModeSource {
    paths: ProxyPaths,
    fetch: Fetch,
    ttl: Duration,
    /// Ключ — корень и решение регистрации **[решение исполнителя M9.1]**: у корней одного решения
    /// могут быть разные настройки сервера и токена.
    known: HashMap<(String, Option<String>), Known>,
}

impl ModeSource {
    /// Источник с запросом `fetch` и сроком свежести `ttl`.
    pub fn new(paths: ProxyPaths, fetch: Fetch, ttl: Duration) -> ModeSource {
        ModeSource {
            paths,
            fetch,
            ttl,
            known: HashMap::new(),
        }
    }

    /// Источник `serve`: запрос к серверу — [`fetch_modes`] с окружением процесса и домашним
    /// каталогом `home`; срок — [`MODES_TTL`] (в отладочной сборке и с фичей `test-hooks` его
    /// подменяет `ZAM_TEST_PROXY_MODES_TTL_MS`).
    pub fn for_serve(paths: ProxyPaths, home: PathBuf) -> ModeSource {
        let env = crate::cmd::zam_env();
        let fetch: Fetch = Box::new(move |reg: &Registration| fetch_modes(reg, &env, &home));
        ModeSource::new(paths, fetch, test_ttl().unwrap_or(MODES_TTL))
    }

    /// Режимы проекта сессии с регистрацией `reg` (модуль).
    pub fn modes(&mut self, reg: &Registration) -> ProjectModes {
        // [решение контроллера M9.1] контрольная группа A/B — всегда «Обычный», без запроса
        if reg.holdout {
            return ProjectModes::default();
        }
        let key = (reg.root.clone(), reg.solution.clone());
        let now = Instant::now();
        let fresh = self
            .known
            .get(&key)
            .is_some_and(|k| now.duration_since(k.at) < self.ttl);
        if !fresh {
            let got = (self.fetch)(reg);
            if self.known.len() >= KNOWN_MAX && !self.known.contains_key(&key) {
                self.known.clear();
            }
            let k = self.known.entry(key.clone()).or_insert(Known {
                at: now,
                modes: None,
                failing: false,
            });
            k.at = now;
            match got {
                Ok(m) => {
                    if k.failing {
                        log(
                            &self.paths,
                            &format!("режимы проекта {} снова получены с сервера", reg.root),
                        );
                    }
                    k.failing = false;
                    k.modes = Some(m);
                }
                Err(why) if !k.failing => {
                    k.failing = true;
                    log(
                        &self.paths,
                        &format!(
                            "режимы проекта {} не получены с сервера ({why}): действует последний \
                             известный режим",
                            reg.root
                        ),
                    );
                }
                Err(_) => {}
            }
        }
        self.known
            .get(&key)
            .and_then(|k| k.modes.clone())
            .or_else(|| reg.modes.clone())
            .unwrap_or_default()
    }

    /// Режимы проекта запроса `info` (модуль): регистрация сессии из `projects`; её нет —
    /// «Обычный».
    pub fn modes_for(&mut self, projects: &Projects, info: &ReqInfo) -> ProjectModes {
        match projects.lookup_for(info) {
            Some(reg) => self.modes(&reg),
            None => ProjectModes::default(),
        }
    }
}

/// Режимы проекта для потока разбора `serve`: источник [`ModeSource::for_serve`], регистрации —
/// общие с получателем итогов.
pub fn modes_fn(paths: ProxyPaths, projects: Arc<Projects>, home: PathBuf) -> ModesFn {
    let mut src = ModeSource::for_serve(paths, home);
    Box::new(move |info: &ReqInfo| src.modes_for(&projects, info))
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

/// Режимы проекта сессии `reg` с сервера (модуль): `GET /proxy/settings?solution=<guid>` клиентом
/// [`record::session_client`] (окружение `env` — пара `ZAM_URL` + `ZAM_TOKEN` для своего адреса,
/// домашний каталог `home`), срок запроса — как у `zam status` (10 с), без повторов.
pub fn fetch_modes(
    reg: &Registration,
    env: &[(String, String)],
    home: &Path,
) -> Result<ProjectModes, String> {
    let (mut client, solution) = record::session_client(reg, env, home)?;
    let guid = solution.ok_or("у сессии нет решения")?;
    client.set_timeouts(Timeouts::Probe);
    client.set_retry(Retry::Off);
    let v = client
        .get("/proxy/settings", &[("solution", &guid)])
        .and_then(read_json)
        .map_err(|e| record::clean(&e.msg))?;
    modes_of(&v)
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
/// такой режим сессии отмечается в `st.mode_unsupported` (строку в журнал пишет поток разбора).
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

/// Строка журнала о режиме `m` вне [`AVAILABLE`] у сессии `hex` (§6.1).
pub fn unsupported_line(hex: &str, m: ProxyMode) -> String {
    format!(
        "сессия {hex}: режим «{}» не поддерживается этой версией посредника — работает «Обычный»",
        m.as_str()
    )
}

/// Состояние и режим сессии запроса `info` для подмены (модуль): только «Обычный» в
/// [`AVAILABLE`] (этап 1) — `None` без чтения файла состояния; режим сессии «Обычный» — `None`.
/// Id сессии — из заголовков: у Kimi Code он только в теле, и подмене этапа 2 нужен разбор тела
/// до передачи.
pub fn intercept_state(paths: &ProxyPaths, info: &ReqInfo) -> Option<(SessionState, ProxyMode)> {
    if AVAILABLE.iter().all(|m| *m == ProxyMode::Normal) {
        return None;
    }
    let id = info.session_id.as_deref()?;
    let st = SessionState::load(paths, &hex16(info.agent.name(), id));
    let mode = st.mode;
    (mode != ProxyMode::Normal).then_some((st, mode))
}

/// Подмена запроса режимом `mode` сессии `st` (модуль, этап 2): `Some(тело)` — уйдёт вверх
/// вместо `body` (в кодировке исходного: `Content-Encoding` запроса сохраняется, длину считает
/// передача); `None` — тело как пришло. Вызывается до передачи только при режиме не «Обычный»
/// ([`intercept_state`]); на этапе 1 — всегда `None`.
pub(crate) fn intercept(
    _head: &ReqHead,
    _body: &[u8],
    _st: &SessionState,
    _mode: ProxyMode,
) -> Option<Vec<u8>> {
    None
}

/// Имя агента посредника по аргументу `zam proxy mode`: полные имена ([`AGENTS`]) и короткие
/// `claude`, `kimi` — как у `zam proxy enable` **[решение исполнителя M9.1]**.
fn agent_arg(a: &str) -> Result<&'static str, CliError> {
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
        .map_err(|e| old_server(ctx, e, &[404], FEATURE, OLD_SERVER))
}

/// Сервер без режимов посредника.
const OLD_SERVER: &str =
    "сервер без режимов посредника памяти (признак memory_proxy): обновите сервер zam";

/// `PUT /solutions/{guid}/proxy` с выбором `body`; 403 без особого вида (токен — не человек) —
/// совет про WebUI, код 3.
fn put_settings(ctx: &Ctx, guid: &str, body: &ProjectModes) -> Result<Value, CliError> {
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
            old_server(ctx, e, &[404, 405], FEATURE, OLD_SERVER)
        })
}

/// Выбор из ответа сервера `v` для `PUT`: `default`, замены `agents`, `limit_tokens`.
fn choice_of(v: &Value) -> ProjectModes {
    let pick = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    let raw = json!({"default": pick("default"), "agents": pick("agents"),
                     "limit_tokens": pick("limit_tokens")});
    let clean = |x: &Value| if x.is_null() { None } else { Some(x.clone()) };
    let obj: serde_json::Map<String, Value> = raw
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, x)| Some((k.clone(), clean(x)?)))
        .collect();
    serde_json::from_value(Value::Object(obj)).unwrap_or_default()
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
        body.agents.insert(a.to_string(), m);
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
    use std::sync::Mutex;

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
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
        // новый ход: `limit` недоступен на этапе 1 — «Обычный» и отметка
        assert_eq!(
            step(&mut st, &codex("t2", false), &limit),
            ProxyMode::Normal
        );
        assert_eq!(st.mode_unsupported, Some(ProxyMode::Limit));
        let memory = codex_mode(ProxyMode::Memory);
        assert_eq!(
            step(&mut st, &codex("t3", false), &memory),
            ProxyMode::Normal
        );
        assert_eq!(st.mode_unsupported, Some(ProxyMode::Limit), "отметка одна");
        assert_eq!(st.mode, ProxyMode::Normal);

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
            ProxyMode::Normal
        );
        assert_eq!(st.mode_unsupported, Some(ProxyMode::Limit));
    }

    /// Источник режимов (§6.2): свежий ответ сервера живёт срок кэша; сервер не ответил —
    /// последний ответ, его нет — режимы регистрации, их нет — «Обычный»; строка в журнал одна на
    /// череду сбоев и одна о восстановлении. Решение контроллера M9.1: контрольная группа — всегда
    /// «Обычный» без запроса.
    #[test]
    fn mode_source_cache_and_fallbacks() {
        let home = tmp("proxy-settings-source");
        let paths = ProxyPaths::new(&home);
        let calls = Arc::new(Mutex::new(0usize));
        let c2 = Arc::clone(&calls);
        let fetch: Fetch = Box::new(move |_: &Registration| {
            *c2.lock().unwrap() += 1;
            Err("сервер молчит".into())
        });
        let mut src = ModeSource::new(paths.clone(), fetch, Duration::from_secs(3600));
        let from_reg = codex_mode(ProxyMode::Memory);
        let r = reg("/repo-a", Some(from_reg.clone()), false);
        // сервер не ответил — режимы регистрации; второй раз — из кэша, без запроса
        assert_eq!(src.modes(&r), from_reg);
        assert_eq!(src.modes(&r), from_reg);
        assert_eq!(*calls.lock().unwrap(), 1);
        // без регистрационных режимов — «Обычный»
        let bare = reg("/repo-b", None, false);
        assert_eq!(src.modes(&bare), ProjectModes::default());
        // контрольная группа — без запроса
        let held = reg("/repo-c", Some(from_reg.clone()), true);
        assert_eq!(src.modes(&held), ProjectModes::default());
        assert_eq!(*calls.lock().unwrap(), 2);

        // срок 0: каждый раз — запрос; ответ, затем сбой — последний ответ
        let never: Fetch = Box::new(|_: &Registration| Err("нет".into()));
        let mut src = ModeSource::new(paths.clone(), never, Duration::ZERO);
        assert_eq!(src.modes(&bare), ProjectModes::default());
        let calls = Arc::new(Mutex::new(0usize));
        let c3 = Arc::clone(&calls);
        let fetch: Fetch = Box::new(move |_: &Registration| {
            let mut n = c3.lock().unwrap();
            *n += 1;
            match *n {
                1 => Ok(codex_mode(ProxyMode::Limit)),
                2 | 3 => Err("сервер молчит".into()),
                _ => Ok(ProjectModes::default()),
            }
        });
        let mut src = ModeSource::new(paths.clone(), fetch, Duration::ZERO);
        let r = reg("/repo-d", Some(from_reg), false);
        assert_eq!(src.modes(&r), codex_mode(ProxyMode::Limit));
        assert_eq!(
            src.modes(&r),
            codex_mode(ProxyMode::Limit),
            "последний известный"
        );
        assert_eq!(src.modes(&r), codex_mode(ProxyMode::Limit));
        assert_eq!(src.modes(&r), ProjectModes::default());
        let log = std::fs::read_to_string(paths.log()).unwrap();
        let fails = log.matches("/repo-d не получены").count();
        assert_eq!(fails, 1, "{log}");
        assert!(log.contains("/repo-d снова получены"), "{log}");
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

    /// Этап 1: подмены нет — состояние сессии не читается, тело уходит как пришло.
    #[test]
    fn intercept_stage1_none() {
        let home = tmp("proxy-settings-intercept");
        let paths = ProxyPaths::new(&home);
        let i = codex("t1", false);
        assert!(intercept_state(&paths, &i).is_none());
        let head = ReqHead {
            method: "POST".into(),
            target: "/responses".into(),
            version_minor: 1,
            headers: Vec::new(),
        };
        let st = SessionState::default();
        assert_eq!(intercept(&head, b"{}", &st, ProxyMode::Limit), None);
        assert!(!paths.log().exists());
    }

    /// Выбор для `PUT` из ответа сервера: `default`, `agents`, `limit_tokens`; действующие
    /// `modes`, `rev` и прочее не входят; аргументы агента — полные и короткие имена.
    #[test]
    fn choice_and_agent_args() {
        let v = json!({"solution": "g", "default": "normal", "agents": {"codex": "normal"},
                       "modes": {"codex": "normal"}, "limit_tokens": {}, "rev": 2});
        let c = choice_of(&v);
        assert_eq!(c, codex_mode(ProxyMode::Normal));
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"default": "normal", "agents": {"codex": "normal"}, "limit_tokens": {}})
        );
        assert_eq!(choice_of(&json!({})), ProjectModes::default());
        assert_eq!(agent_arg("claude").unwrap(), "claude-code");
        assert_eq!(agent_arg("Kimi-Code").unwrap(), "kimi-code");
        assert_eq!(agent_arg("codex").unwrap(), "codex");
        assert!(agent_arg("gemini").is_err());
        assert!(unsupported_line("abcd", ProxyMode::Limit).contains("«limit»"));
    }
}
