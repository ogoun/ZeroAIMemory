//! Управление работающим посредником памяти (M9.1 §9, задача 11): `zam proxy status [--json]`,
//! `zam proxy stop`, `zam proxy restart` и строка «Посредник памяти» в `zam status`.
//!
//! - [`observe`] — состояние посредника, **общее** у `zam status` и `zam proxy status` (решение
//!   контроллера M9.1, рецензия задачи 11). Это файлы `~/.zeroaimemory/proxy/` ([`Local`]:
//!   включённые агенты, `failed.json`, `auto_disabled` агентов) и `serve` из `run.json`
//!   ([`Serve`]):
//!   - свой `serve` ([`supervise::own`]) спрашивается `GET /_zam/status` с ключом управления:
//!     ответил — «работает», нет — «работает, но не ответил: <причина>» (занят, срок, ключ, ответ
//!     не разобран; [`State::NotResponding`]);
//!   - сверить нельзя ([`Owned::Unverified`]) — «не опознан» с pid и причиной, **по сети не
//!     ходим**: порт из `run.json` мог занять чужой процесс, ключ ему не отправляется;
//!   - вышел или pid точно у другого процесса — «не запущен» (агенты включены) или «выключен».
//! - Аварийное состояние ([`Local::alarms`]): `failed.json` — причина, `auto_disabled` —
//!   «переключён на прямой путь». Возврат ни `zam status`, ни `zam proxy status` не делают —
//!   только показывают (решение контроллера M9.1).
//! - [`status`] — `--json` — устойчивый контракт для скриптов ([`report_json`],
//!   `docs/cli-reference.md`; решение контроллера M9.1): ключи верхнего уровня есть всегда,
//!   неизвестное — `null`; `conns` — открытые соединения без соединения самой команды. Код 0 —
//!   только «работает», иначе 2.
//! - [`stop`] — [`supervise::stop_running`] (решение контроллера M9.1: своей копии логики нет);
//!   агенты включены — строка [`STILL_ENABLED`]: ближайший хук поднимет посредник снова.
//! - [`restart`] — `POST /_zam/drain` ([`supervise::drain_serve`], общий с остановкой): `serve`
//!   закрывает приём и дообслуживает идущие ответы, новый поднимает надзиратель (решение
//!   контроллера M9.1); ответ `/_zam/health` нового своего `serve` (другой pid) ждётся до
//!   [`RESTART_WAIT`]. Надзирателя нет — подсказка `zam proxy run` и код 2: без надзирателя drain
//!   только остановил бы посредник.
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::agents::{self, WARN, title};
use super::agents_file::read_agents;
use super::autostart::{self, Autostart};
use super::control::{self, RunInfo, read_run};
use super::paths::{ProxyPaths, try_lock_file};
use super::spool;
use super::supervise::{self, DrainError, Failed, Owned, Role};
use crate::client::{CliError, EXIT_CONFIG, EXIT_UNREACHABLE};
use crate::cmd::emit_json;
use crate::cmd::hook::Agent;

/// Ожидание ответа нового `serve` после `zam proxy restart`: надзиратель поднимает его сразу
/// после `drained`, `serve` отвечает за доли секунды; запас — на медленный диск
/// **[решение исполнителя M9.1]**.
pub const RESTART_WAIT: Duration = Duration::from_secs(10);

/// Журнал посредника для подсказок.
const LOG_HINT: &str = "~/.zeroaimemory/logs/proxy.log";

/// Посредник не запущен — с подсказкой запуска (`zam proxy restart`; одна строка на все случаи —
/// решение контроллера M9.1).
const NOT_RUNNING: &str = "посредник памяти не запущен: запустить — zam proxy run";

/// `zam proxy stop` при включённых агентах (решение контроллера M9.1, рецензия задачи 11).
pub const STILL_ENABLED: &str = "Агенты остаются включёнными — ближайший хук поднимет посредник \
                                 снова; выключить: zam proxy disable";

/// Подсказка в строке `zam status` у состояний, которые надо разобрать.
const MORE: &str = " — подробнее: zam proxy status";

/// Состояние посредника ([`Observed::state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Свой `serve` из `run.json` ответил на `/_zam/status`.
    Running,
    /// Свой `serve` жив, но не ответил: причина без секретов.
    NotResponding(String),
    /// Процесс из `run.json` сверить нельзя ([`Owned::Unverified`]): pid и причина.
    Unverified(u32, String),
    /// Агенты включены, `serve` не работает.
    NotRunning,
    /// Включённых агентов нет.
    Disabled,
}

impl State {
    /// Имя для JSON: `running`, `not_responding`, `unverified`, `not_running`, `disabled`.
    pub fn code(&self) -> &'static str {
        match self {
            State::Running => "running",
            State::NotResponding(_) => "not_responding",
            State::Unverified(..) => "unverified",
            State::NotRunning => "not_running",
            State::Disabled => "disabled",
        }
    }

    /// Причина состояния `not_responding` и `unverified`; у прочих — `None`.
    pub fn reason(&self) -> Option<&str> {
        match self {
            State::NotResponding(why) | State::Unverified(_, why) => Some(why),
            _ => None,
        }
    }
}

/// Состояние посредника по файлам `~/.zeroaimemory/proxy/`, без `run.json` и без сети (модуль).
#[derive(Debug, Clone)]
pub struct Local {
    /// Включённые агенты (`agents.json`; не читается — пусто).
    pub enabled: Vec<Agent>,
    /// Агенты, переключённые на прямой путь аварийным возвратом, и причина (`auto_disabled`).
    pub auto_disabled: Vec<(Agent, String)>,
    /// `failed.json`: `serve` не поднялся, возврат ещё не сделан.
    pub failed: Option<Failed>,
}

impl Local {
    /// Прочитать файлы (модуль); ничего не меняет.
    pub fn read(paths: &ProxyPaths) -> Local {
        let file = read_agents(paths).ok();
        let entry = |a: Agent| file.as_ref().and_then(|f| f.agents.get(a.name()));
        Local {
            enabled: agents::ALL
                .into_iter()
                .filter(|a| entry(*a).is_some_and(|e| e.enabled))
                .collect(),
            auto_disabled: agents::ALL
                .into_iter()
                .filter_map(|a| {
                    let e = entry(a).filter(|e| !e.enabled)?;
                    Some((a, e.auto_disabled.clone()?))
                })
                .collect(),
            failed: supervise::read_failed(paths),
        }
    }

    /// Названия включённых агентов через запятую; нет — «нет».
    fn agents_text(&self) -> String {
        if self.enabled.is_empty() {
            return "нет".to_string();
        }
        self.enabled
            .iter()
            .map(|a| title(*a))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Строки аварийного состояния (решение контроллера M9.1): `failed.json` — причина;
    /// `auto_disabled` — «Агент X переключён на прямой путь: <причина>; включить снова: zam proxy
    /// enable; снять отметку: zam proxy disable <агент>». Нет — пусто.
    pub fn alarms(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(f) = &self.failed {
            out.push(format!(
                "Посредник памяти не запускается ({}, {}): агенты будут переключены на прямой \
                 путь любой другой командой zam (кроме status) или хуком агента; журнал: \
                 {LOG_HINT}",
                f.reason, f.at
            ));
        }
        for (a, why) in &self.auto_disabled {
            out.push(format!(
                "Агент {} переключён на прямой путь: {why}; включить снова: zam proxy enable; \
                 снять отметку: zam proxy disable {}",
                title(*a),
                agents::arg(*a)
            ));
        }
        out
    }

    /// `{агент: причина}` переключённых аварийным возвратом.
    fn auto_json(&self) -> Value {
        Value::Object(
            self.auto_disabled
                .iter()
                .map(|(a, why)| (a.name().to_string(), json!(why)))
                .collect(),
        )
    }
}

/// `serve` из `run.json` ([`observe`]).
#[derive(Debug, Clone)]
pub enum Serve {
    /// `run.json` нет, его `serve` вышел или pid точно у другого процесса ([`Owned::Foreign`]).
    Absent,
    /// Свой `serve` ответил на `/_zam/status`: `run.json` и тело ответа (`"zam":"proxy"`).
    Answered(RunInfo, Value),
    /// Свой `serve` не ответил: `run.json` и причина.
    NoAnswer(RunInfo, String),
    /// Сверить нельзя ([`Owned::Unverified`]): `run.json` и причина; по сети не спрашивали.
    Unverified(RunInfo, String),
}

impl Serve {
    /// `run.json` процесса, который жив (свой или не опознан); вышел или чужой — `None`.
    fn run(&self) -> Option<&RunInfo> {
        match self {
            Serve::Absent => None,
            Serve::Answered(r, _) | Serve::NoAnswer(r, _) | Serve::Unverified(r, _) => Some(r),
        }
    }

    /// Тело ответа `/_zam/status`.
    fn body(&self) -> Option<&Value> {
        match self {
            Serve::Answered(_, v) => Some(v),
            _ => None,
        }
    }
}

/// Состояние посредника — файлы и `serve` из `run.json` ([`observe`]).
#[derive(Debug, Clone)]
pub struct Observed {
    /// Файлы `~/.zeroaimemory/proxy/`.
    pub local: Local,
    /// `serve` из `run.json`.
    pub serve: Serve,
}

impl Observed {
    /// Состояние (общее у `zam status` и `zam proxy status` — решение контроллера M9.1).
    pub fn state(&self) -> State {
        match &self.serve {
            Serve::Answered(..) => State::Running,
            Serve::NoAnswer(_, why) => State::NotResponding(why.clone()),
            Serve::Unverified(r, why) => State::Unverified(r.serve_pid, why.clone()),
            Serve::Absent if self.local.enabled.is_empty() => State::Disabled,
            Serve::Absent => State::NotRunning,
        }
    }

    /// Строка `zam status` (решение контроллера M9.1): «Посредник памяти: работает (агенты: …) |
    /// не запущен | выключен»; не ответил или не опознан — с подсказкой `zam proxy status`.
    pub fn status_line(&self, ru: bool) -> String {
        let state = self.state();
        if !ru {
            return match state {
                State::Running => format!(
                    "Memory proxy: running (agents: {})",
                    self.local.agents_text()
                ),
                State::NotResponding(why) => {
                    format!("Memory proxy: no response ({why}). Run zam proxy status")
                }
                State::Unverified(pid, why) => format!(
                    "Memory proxy: could not verify PID {pid} ({why}). Process left running. Run zam proxy status"
                ),
                State::NotRunning => "Memory proxy: not running".into(),
                State::Disabled => "Memory proxy: disabled".into(),
            };
        }
        let line = state_line(&state, &self.local.agents_text());
        match state {
            State::NotResponding(_) | State::Unverified(..) => format!("{line}{MORE}"),
            _ => line,
        }
    }

    /// Строки аварийного состояния ([`Local::alarms`]).
    pub fn alarms(&self) -> Vec<String> {
        self.local.alarms()
    }

    /// Объект `proxy` в `zam status --json`: `state` (значения — [`State::code`]), `reason`
    /// (причина `not_responding` и `unverified`, иначе `null`), `agents` (имена включённых), `pid`
    /// и `port` из `run.json` (у `running`, `not_responding`, `unverified`; иначе `null`), `failed
    /// {reason, at}` или `null`, `auto_disabled {агент: причина}`.
    pub fn json(&self) -> Value {
        let state = self.state();
        let run = self.serve.run();
        json!({
            "state": state.code(),
            "reason": state.reason(),
            "agents": self.local.enabled.iter().map(|a| a.name()).collect::<Vec<_>>(),
            "pid": run.map(|r| r.serve_pid),
            "port": run.map(|r| r.port),
            "failed": failed_json(self.local.failed.as_ref()),
            "auto_disabled": self.local.auto_json(),
        })
    }
}

/// Состояние посредника домашнего каталога `home` (модуль): файлы и `serve` из `run.json`; свой
/// `serve` спрашивается `GET /_zam/status`, прочие — без сети. Ничего не меняет.
pub fn observe(home: &Path) -> Observed {
    let paths = ProxyPaths::new(home);
    let local = Local::read(&paths);
    let serve = match read_run(&paths) {
        None => Serve::Absent,
        Some(run) => match supervise::own(&run, Role::Serve) {
            Owned::Own => match ask_status(&paths, &run) {
                Ok(v) => Serve::Answered(run, v),
                Err(why) => Serve::NoAnswer(run, why),
            },
            Owned::Unverified(why) => Serve::Unverified(run, why),
            Owned::Gone | Owned::Foreign(_) => Serve::Absent,
        },
    };
    Observed { local, serve }
}

/// Строка состояния `state` с агентами `agents` (текст).
fn state_line(state: &State, agents: &str) -> String {
    match state {
        State::Running => format!("Посредник памяти: работает (агенты: {agents})"),
        State::NotResponding(why) => format!("Посредник памяти: работает, но не ответил: {why}"),
        State::Unverified(pid, why) => {
            format!(
                "Посредник памяти: не опознан (pid {pid} из run.json: {why}); процесс не тронут — \
                 проверьте ~/.zeroaimemory/logs/proxy.log и завершите остаток прошлого запуска \
                 вручную, затем выполните zam proxy run"
            )
        }
        State::NotRunning => "Посредник памяти: не запущен".to_string(),
        State::Disabled => "Посредник памяти: выключен".to_string(),
    }
}

/// `failed.json` для JSON: `{reason, at}` или `null`.
fn failed_json(f: Option<&Failed>) -> Value {
    f.map_or(Value::Null, |f| json!({"reason": f.reason, "at": f.at}))
}

/// `GET /_zam/status` своего `serve` из `run.json` `run` с ключом управления: тело с
/// `"zam":"proxy"`; иначе — причина без секретов ([`no_answer`]).
fn ask_status(paths: &ProxyPaths, run: &RunInfo) -> Result<Value, String> {
    let key = match control::read_key(paths) {
        Ok(Some(k)) => k,
        _ => return Err(supervise::KEY_UNREADABLE.to_string()),
    };
    let reply = supervise::control_request(run.port, &key, "GET", "/_zam/status");
    no_answer(reply, run.port)
}

/// Итог запроса `/_zam/status` к порту `port`: тело с `"zam":"proxy"` или причина, почему
/// `serve` не ответил (решение контроллера M9.1): занят (503), ключ не принят (403), другой
/// статус, ответ не разобран, нет ответа за [`supervise::CONTROL_TIMEOUT`], порт не принимает
/// соединения, закрытие или сброс до полного ответа, ответ без подписи, иной сбой соединения.
fn no_answer(reply: std::io::Result<(u16, Vec<u8>)>, port: u16) -> Result<Value, String> {
    use std::io::ErrorKind as K;
    match reply {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body)
            .ok()
            .filter(|v| v["zam"] == "proxy")
            .ok_or_else(|| "ответ не разобран".to_string()),
        Ok((503, _)) => Err("занят (ответ 503)".to_string()),
        Ok((403, _)) => Err("ключ управления не принят (ответ 403)".to_string()),
        Ok((s, _)) => Err(format!("ответ {s}")),
        Err(e) => Err(match e.kind() {
            K::TimedOut | K::WouldBlock => {
                format!("нет ответа за {} с", supervise::CONTROL_TIMEOUT.as_secs())
            }
            K::ConnectionRefused => format!("порт 127.0.0.1:{port} не принимает соединения"),
            K::UnexpectedEof => "соединение закрыто до полного ответа".to_string(),
            K::ConnectionReset => "соединение сброшено до полного ответа".to_string(),
            K::InvalidData => "ответ без действительной подписи посредника".to_string(),
            _ => "иной сбой соединения".to_string(),
        }),
    }
}

/// Секунды с запуска `serve` по `started_at` (RFC 3339) к `now` (секунды UNIX); не разбирается —
/// `None`.
fn uptime(started_at: &str, now: u64) -> Option<u64> {
    let s = u64::try_from(zam_core::time::unix_secs(started_at)?).ok()?;
    Some(now.saturating_sub(s))
}

/// Длительность `secs` для человека: «45 с», «12 мин», «2 ч 5 мин», «3 дн 4 ч».
fn span(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3_600 % 24, secs / 60 % 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs} с"),
        (0, 0, m) => format!("{m} мин"),
        (0, h, m) => format!("{h} ч {m} мин"),
        (d, h, _) => format!("{d} дн {h} ч"),
    }
}

/// `zam proxy status --json` (модуль; устойчивый контракт — `docs/cli-reference.md`): `obs` —
/// состояние ([`observe`]), `auto` — автозапуск, `port_cfg` — `[proxy] port`, `spool_disk` —
/// объём спула на диске, `now` — секунды UNIX. Поля ответа `/_zam/status` есть только у
/// `running`; у `not_responding` и `unverified` — `pid`, `supervisor_pid`, `port` из `run.json`.
fn report_json(
    obs: &Observed,
    auto: Autostart,
    port_cfg: Option<u16>,
    spool_disk: u64,
    now: u64,
) -> Value {
    let state = obs.state();
    let run = obs.serve.run();
    let s = obs.serve.body();
    let n = |k: &str| s.map_or(Value::Null, |v| v[k].clone());
    let rec = |k: &str| s.map_or(Value::Null, |v| v["record"][k].clone());
    let spool_bytes = match rec("spool_bytes") {
        Value::Null => json!(spool_disk),
        v => v,
    };
    let from_run = |f: fn(&RunInfo) -> Value, k: &str| match (s, run) {
        (Some(v), _) if !v[k].is_null() => v[k].clone(),
        (_, Some(r)) => f(r),
        _ => Value::Null,
    };
    json!({
        "state": state.code(),
        "reason": state.reason(),
        "running": state == State::Running,
        "version": n("version"),
        "pid": from_run(|r| json!(r.serve_pid), "pid"),
        "supervisor_pid": run.and_then(|r| r.supervisor_pid),
        "port": match from_run(|r| json!(r.port), "port") {
            Value::Null => json!(port_cfg),
            v => v,
        },
        "started_at": n("started_at"),
        "uptime_secs": s.and_then(|v| uptime(v["started_at"].as_str()?, now)),
        "draining": n("draining"),
        "agents": obs.local.enabled.iter().map(|a| a.name()).collect::<Vec<_>>(),
        // соединение самой команды — не в счёт
        "conns": s.and_then(|v| v["connections"].as_u64()).map(|c| c.saturating_sub(1)),
        "conns_total": n("connections_total"),
        "rejected": n("rejected"),
        "requests": n("requests"),
        "classes": n("classes"),
        "errors": n("errors"),
        "upstream_errors": n("upstream_errors"),
        "recording": rec("recording"),
        "sent": rec("sent"),
        "dropped": rec("dropped"),
        "record_rejected": rec("rejected"),
        "spool_bytes": spool_bytes,
        "last_error": rec("last_error"),
        "autostart": auto.code(),
        "failed": failed_json(obs.local.failed.as_ref()),
        "auto_disabled": obs.local.auto_json(),
    })
}

/// Строка автозапуска для текста `zam proxy status` (без повтора «нет» — рецензия задачи 11).
fn autostart_line(a: Autostart) -> String {
    match a {
        Autostart::None => "Автозапуск:  нет — посредник поднимают хуки".to_string(),
        a => a.line(),
    }
}

/// Надзиратель из отчёта `r`: «надзиратель pid N» или «без надзирателя».
fn supervisor_text(r: &Value) -> String {
    match r["supervisor_pid"].as_u64() {
        Some(p) => format!("надзиратель pid {p}"),
        None => "без надзирателя".to_string(),
    }
}

/// Текст `zam proxy status` по отчёту `r` ([`report_json`]) и состоянию `obs`.
fn report_text(r: &Value, obs: &Observed) -> Vec<String> {
    let agents = obs.local.agents_text();
    let num = |k: &str| r[k].as_u64().unwrap_or(0);
    let state = obs.state();
    let mut out = vec![state_line(&state, &agents)];
    match state {
        State::Running => {
            out.push(format!(
                "Версия:      {}, pid {}, {}",
                r["version"].as_str().unwrap_or("?"),
                num("pid"),
                supervisor_text(r)
            ));
            out.push(format!("Адрес:       127.0.0.1:{}", num("port")));
            let up = r["uptime_secs"]
                .as_u64()
                .map_or(String::new(), |s| format!(" (работает {})", span(s)));
            out.push(format!(
                "Запущен:     {}{up}",
                r["started_at"].as_str().unwrap_or("?")
            ));
            if r["draining"] == true {
                out.push("Приём закрыт: дообслуживаются идущие ответы".to_string());
            }
            out.push(format!(
                "Соединения:  открыто {}, всего {}, отклонено {}",
                num("conns"),
                num("conns_total"),
                num("rejected")
            ));
            out.push(format!(
                "Запросы:     {}, сбоев {}, ошибок вверх {}",
                num("requests"),
                num("errors"),
                num("upstream_errors")
            ));
            let classes = r["classes"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| format!("{k} {}", v.as_u64().unwrap_or(0)))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "—".to_string());
            out.push(format!("К модели:    {classes}"));
            let recording = if r["recording"] == false {
                "выключена сбоем спула до перезапуска"
            } else {
                "идёт"
            };
            out.push(format!(
                "Запись:      {recording}; отправлено {}, отброшено {}, отказ сервера {}, спул {} \
                 байт",
                num("sent"),
                num("dropped"),
                num("record_rejected"),
                num("spool_bytes")
            ));
            if let Some(e) = r["last_error"].as_str() {
                out.push(format!("Сбой записи: {e}"));
            }
        }
        State::NotResponding(_) => {
            out.push(format!(
                "Процесс:     pid {}, {}, 127.0.0.1:{} (по run.json)",
                num("pid"),
                supervisor_text(r),
                num("port")
            ));
            out.push(format!("Журнал:      {LOG_HINT}"));
        }
        State::Unverified(..) => {
            out.push(format!(
                "Процесс не тронут и не опрошен: сверить его с run.json нельзя; журнал: \
                 {LOG_HINT}"
            ));
        }
        State::Disabled => out.push("Включить: zam proxy enable".to_string()),
        State::NotRunning => {
            out.push(format!("Включены:    {agents}"));
            if num("spool_bytes") > 0 {
                out.push(format!(
                    "Спул:        {} байт — отправит посредник после запуска",
                    num("spool_bytes")
                ));
            }
            out.push("Запустить:   zam proxy run".to_string());
        }
    }
    out.push(autostart_line(autostart_of(r)));
    out.extend(obs.alarms());
    out
}

/// Автозапуск из отчёта (`autostart`).
fn autostart_of(r: &Value) -> Autostart {
    match r["autostart"].as_str() {
        Some("windows_run") => Autostart::WindowsRun,
        Some("systemd_user") => Autostart::SystemdUser,
        _ => Autostart::None,
    }
}

/// `zam proxy status [--json]` (модуль): не «работает» — код 2 (вывод уже напечатан).
pub fn status(home: &Path, as_json: bool) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let obs = observe(home);
    let report = report_json(
        &obs,
        autostart::current(),
        crate::locate::home_proxy_port(home).ok(),
        spool::disk_bytes(&paths.spool_dir()),
        spool::unix_now(),
    );
    if as_json {
        emit_json(&report)?;
    } else {
        for l in report_text(&report, &obs) {
            println!("{l}");
        }
    }
    if obs.state() == State::Running {
        Ok(())
    } else {
        Err(CliError::new(EXIT_UNREACHABLE, String::new()))
    }
}

/// Остановка остановила процесс ([`supervise::STOPPED_DRAIN`], [`supervise::STOPPED`]).
fn stopped_any(lines: &[String]) -> bool {
    lines
        .iter()
        .any(|l| l == supervise::STOPPED_DRAIN || l == supervise::STOPPED)
}

/// `zam proxy stop` (модуль): ничего не работало — «не запущен», код 0; предупреждение — код 1.
/// Что-то остановлено, а агенты включены — [`STILL_ENABLED`] (решение контроллера M9.1).
pub fn stop(home: &Path) -> Result<(), CliError> {
    let lines = supervise::stop_running(home);
    if lines.is_empty() {
        println!("Посредник памяти не запущен");
        return Ok(());
    }
    super::print_lines(&lines);
    if stopped_any(&lines) && !Local::read(&ProxyPaths::new(home)).enabled.is_empty() {
        println!("{STILL_ENABLED}");
    }
    if lines.iter().any(|l| l.starts_with(WARN)) {
        return Err(CliError::new(EXIT_CONFIG, String::new()));
    }
    Ok(())
}

/// Подсказка `zam proxy restart` без надзирателя.
const NO_SUPERVISOR: &str = "надзиратель посредника не запущен: без него перезапуск только \
                             остановил бы посредник — запустить: zam proxy run (или zam proxy \
                             enable)";

/// Надзиратель работает: pid из `run.json` — свой; иначе — `run.lock` занят (его держит только
/// живой надзиратель). Блокировка берётся на миг, только если по `run.json` не решить.
fn supervisor_alive(paths: &ProxyPaths, run: &RunInfo) -> bool {
    if supervise::own(run, Role::Supervisor) == Owned::Own {
        return true;
    }
    matches!(try_lock_file(&paths.run_lock()), Ok(None))
}

/// `zam proxy restart` (модуль): коды — модуль `zam proxy` ([`super`]). Процесс из `run.json`
/// не опознан — без сети и без ключа (решение контроллера M9.1).
pub fn restart(home: &Path) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let Some(run) = read_run(&paths) else {
        return Err(CliError::new(EXIT_UNREACHABLE, NOT_RUNNING));
    };
    match supervise::own(&run, Role::Serve) {
        Owned::Own => {}
        Owned::Gone | Owned::Foreign(_) => {
            return Err(CliError::new(EXIT_UNREACHABLE, NOT_RUNNING));
        }
        Owned::Unverified(why) => {
            return Err(CliError::config(format!(
                "посредник памяти (pid {}) не перезапущен: процесс не опознан ({why}) — см. \
                 {LOG_HINT}",
                run.serve_pid
            )));
        }
    }
    if !supervisor_alive(&paths, &run) {
        return Err(CliError::new(EXIT_UNREACHABLE, NO_SUPERVISOR));
    }
    // общий с остановкой запрос (решение контроллера M9.1)
    supervise::drain_serve(&paths, &run).map_err(|e| {
        let msg = format!("посредник памяти не перезапущен: {}", e.reason());
        match e {
            DrainError::Key => CliError::config(msg),
            DrainError::Request(_) => CliError::new(EXIT_UNREACHABLE, msg),
        }
    })?;
    super::log::log(
        &paths,
        &format!("serve pid {}: перезапуск (drain)", run.serve_pid),
    );
    match wait_new_serve(&paths, run.serve_pid, RESTART_WAIT) {
        Some((pid, port)) => {
            println!(
                "Посредник памяти перезапущен: pid {} → {pid}, 127.0.0.1:{port}; идущие ответы \
                 дообслуживает прежний процесс",
                run.serve_pid
            );
            Ok(())
        }
        None => Err(CliError::new(
            EXIT_UNREACHABLE,
            format!(
                "прежний посредник закрыл приём, а новый не ответил за {} с — журнал: \
                 {LOG_HINT}",
                RESTART_WAIT.as_secs()
            ),
        )),
    }
}

/// Ждать до `wait` ответа `/_zam/health` нового своего `serve` из `run.json` — pid не `old`: его
/// pid и порт; не ответил — `None`. Ключ уходит только своему `serve` ([`supervise::live_run`];
/// решение контроллера M9.1).
fn wait_new_serve(paths: &ProxyPaths, old: u32, wait: Duration) -> Option<(u32, u16)> {
    let until = Instant::now() + wait;
    loop {
        if let Some(run) = supervise::live_run(paths).filter(|r| r.serve_pid != old)
            && let Ok(Some(key)) = control::read_key(paths)
            && let Ok((200, body)) =
                supervise::control_request(run.port, &key, "GET", "/_zam/health")
            && let Ok(v) = serde_json::from_slice::<Value>(&body)
            && v["zam"] == "proxy"
            && v["pid"].as_u64().is_some_and(|p| p != u64::from(old))
        {
            return Some((run.serve_pid, run.port));
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(supervise::TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Сумма запросов по классам отчёта ([`report_json`]).
    fn classes_sum(r: &Value) -> u64 {
        r["classes"]
            .as_object()
            .map_or(0, |m| m.values().filter_map(Value::as_u64).sum())
    }

    fn run_info() -> RunInfo {
        RunInfo {
            serve_pid: 42,
            supervisor_pid: Some(7),
            port: 7811,
            version: "0.0.36".to_string(),
            started_at: "2026-12-08T10:00:00Z".to_string(),
            serve_created: None,
            supervisor_created: None,
            serve_start_ticks: None,
            supervisor_start_ticks: None,
            host: None,
        }
    }

    fn local(enabled: &[Agent]) -> Local {
        Local {
            enabled: enabled.to_vec(),
            auto_disabled: Vec::new(),
            failed: None,
        }
    }

    fn obs(enabled: &[Agent], serve: Serve) -> Observed {
        Observed {
            local: local(enabled),
            serve,
        }
    }

    fn answered(body: Value) -> Serve {
        Serve::Answered(run_info(), body)
    }

    /// Решение контроллера M9.1: строка `zam status` — «работает (агенты: …) | не запущен |
    /// выключен»; не ответил — «работает, но не ответил: <причина>», не сверен — «не опознан» с pid
    /// и причиной; у обоих — подсказка `zam proxy status`.
    #[test]
    fn line_by_state() {
        let on = [Agent::Claude, Agent::Codex];
        let ok = || answered(json!({"zam": "proxy"}));
        assert_eq!(
            obs(&on, ok()).status_line(true),
            "Посредник памяти: работает (агенты: Claude Code, Codex)"
        );
        assert_eq!(
            obs(&[], ok()).status_line(true),
            "Посредник памяти: работает (агенты: нет)"
        );
        assert_eq!(
            obs(&on, Serve::Absent).status_line(true),
            "Посредник памяти: не запущен"
        );
        assert_eq!(
            obs(&[], Serve::Absent).status_line(true),
            "Посредник памяти: выключен"
        );
        let busy = obs(&on, Serve::NoAnswer(run_info(), "занят (ответ 503)".into()));
        assert_eq!(
            busy.state(),
            State::NotResponding("занят (ответ 503)".into())
        );
        assert_eq!(
            busy.status_line(true),
            "Посредник памяти: работает, но не ответил: занят (ответ 503) — подробнее: zam proxy \
             status"
        );
        let u = obs(
            &on,
            Serve::Unverified(run_info(), "имя процесса не читается".into()),
        );
        assert_eq!(
            u.state(),
            State::Unverified(42, "имя процесса не читается".into())
        );
        assert_eq!(
            u.status_line(true),
            "Посредник памяти: не опознан (pid 42 из run.json: имя процесса не читается); процесс \
             не тронут — проверьте ~/.zeroaimemory/logs/proxy.log и завершите остаток прошлого \
             запуска вручную, затем выполните zam proxy run — подробнее: zam proxy status"
        );
        // у не опознанного агентов нет — всё равно «не опознан», не «выключен»
        let u0 = obs(&[], Serve::Unverified(run_info(), "x".into()));
        assert_eq!(u0.state().code(), "unverified");
    }

    /// Решение контроллера M9.1: причина «не ответил» — без секретов, по виду сбоя.
    #[test]
    fn no_answer_reasons() {
        use std::io::{Error, ErrorKind};
        let ok = no_answer(Ok((200, br#"{"zam":"proxy","pid":1}"#.to_vec())), 7811);
        assert_eq!(ok.unwrap()["pid"], 1);
        /// Ответ `/_zam/status`: код и тело или сбой соединения.
        type Reply = std::io::Result<(u16, Vec<u8>)>;
        let cases: [(Reply, &str); 10] = [
            (Ok((200, b"not json".to_vec())), "ответ не разобран"),
            (
                Ok((200, br#"{"zam":"other"}"#.to_vec())),
                "ответ не разобран",
            ),
            (Ok((503, Vec::new())), "занят (ответ 503)"),
            (
                Ok((403, Vec::new())),
                "ключ управления не принят (ответ 403)",
            ),
            (Ok((500, Vec::new())), "ответ 500"),
            (Err(Error::from(ErrorKind::TimedOut)), "нет ответа за 3 с"),
            (
                Err(Error::from(ErrorKind::ConnectionRefused)),
                "порт 127.0.0.1:7811 не принимает соединения",
            ),
            (
                Err(Error::from(ErrorKind::UnexpectedEof)),
                "соединение закрыто до полного ответа",
            ),
            (
                Err(Error::from(ErrorKind::ConnectionReset)),
                "соединение сброшено до полного ответа",
            ),
            (
                Err(Error::from(ErrorKind::InvalidData)),
                "ответ без действительной подписи посредника",
            ),
        ];
        for (reply, want) in cases {
            assert_eq!(no_answer(reply, 7811).unwrap_err(), want);
        }
        let other = no_answer(Err(Error::other("секрет в тексте")), 7811).unwrap_err();
        assert_eq!(other, "иной сбой соединения");
        assert!(!other.contains("секрет"), "{other}");
    }

    /// Решение контроллера M9.1: аварийное состояние — причина `failed.json` («любой другой
    /// командой zam (кроме status) или хуком») и «агент X переключён на прямой путь: <причина>;
    /// включить снова: zam proxy enable»; JSON `zam status` — с `reason`.
    #[test]
    fn alarms_and_json() {
        let mut o = obs(&[Agent::Claude], Serve::Absent);
        assert!(o.alarms().is_empty());
        o.local.failed = Some(Failed {
            reason: "порт 7811 занят".into(),
            at: "2026-12-08T10:00:00Z".into(),
            noted: None,
            shown_in: None,
        });
        o.local.auto_disabled = vec![(Agent::Codex, "порт 7811 занят".into())];
        let a = o.alarms();
        assert_eq!(a.len(), 2, "{a:?}");
        assert!(a[0].contains("порт 7811 занят"), "{}", a[0]);
        assert!(
            a[0].contains("любой другой командой zam (кроме status) или хуком агента"),
            "{}",
            a[0]
        );
        assert_eq!(
            a[1],
            "Агент Codex переключён на прямой путь: порт 7811 занят; включить снова: zam proxy \
             enable; снять отметку: zam proxy disable codex"
        );
        let j = o.json();
        assert_eq!(j["state"], "not_running");
        assert_eq!(j["reason"], Value::Null);
        assert_eq!(j["agents"], json!(["claude-code"]));
        assert_eq!(j["pid"], Value::Null);
        assert_eq!(j["failed"]["reason"], "порт 7811 занят");
        assert_eq!(j["auto_disabled"], json!({"codex": "порт 7811 занят"}));
        let run = obs(&[Agent::Claude], answered(json!({"zam": "proxy"}))).json();
        assert_eq!(
            (
                run["state"].clone(),
                run["pid"].clone(),
                run["port"].clone()
            ),
            (json!("running"), json!(42), json!(7811))
        );
        let busy = obs(&[Agent::Claude], Serve::NoAnswer(run_info(), "срок".into())).json();
        assert_eq!(
            (
                busy["state"].clone(),
                busy["reason"].clone(),
                busy["pid"].clone()
            ),
            (json!("not_responding"), json!("срок"), json!(42))
        );
        let u = obs(&[], Serve::Unverified(run_info(), "тики".into())).json();
        assert_eq!(
            (u["state"].clone(), u["reason"].clone(), u["port"].clone()),
            (json!("unverified"), json!("тики"), json!(7811))
        );
    }

    /// Ключи `zam proxy status --json` (устойчивый контракт).
    const KEYS: [&str; 27] = [
        "state",
        "reason",
        "running",
        "version",
        "pid",
        "supervisor_pid",
        "port",
        "started_at",
        "uptime_secs",
        "draining",
        "agents",
        "conns",
        "conns_total",
        "rejected",
        "requests",
        "classes",
        "errors",
        "upstream_errors",
        "recording",
        "sent",
        "dropped",
        "record_rejected",
        "spool_bytes",
        "last_error",
        "autostart",
        "failed",
        "auto_disabled",
    ];

    /// Задача 11: ключи `--json` есть всегда; у работающего — из `/_zam/status`, `conns` — без
    /// соединения самой команды; у неработающего — `null`, порт — `[proxy] port`, спул — с диска;
    /// не ответил и не опознан — `reason`, `pid`, `supervisor_pid` и `port` из `run.json`.
    #[test]
    fn report_json_contract() {
        let body = json!({
            "zam": "proxy", "version": "0.0.36", "pid": 42, "port": 7811,
            "started_at": "2026-12-08T10:00:00Z", "draining": false,
            "connections": 3, "connections_total": 10, "rejected": 0, "requests": 9,
            "errors": 1, "classes": {"main": 4, "title": 1}, "upstream_errors": 2,
            "record": {"recording": true, "sent": 5, "dropped": 0, "rejected": 0,
                       "spool_bytes": 12, "last_error": null},
        });
        let now = zam_core::time::unix_secs("2026-12-08T12:05:00Z").unwrap() as u64;
        let o = obs(&[Agent::Codex], answered(body));
        let r = report_json(&o, Autostart::None, Some(7811), 999, now);
        for k in KEYS {
            assert!(r.get(k).is_some(), "нет ключа {k}: {r}");
        }
        assert_eq!(r.as_object().unwrap().len(), KEYS.len(), "{r}");
        assert_eq!(r["state"], "running");
        assert_eq!(r["reason"], Value::Null);
        assert_eq!(r["running"], true);
        assert_eq!(r["conns"], 2);
        assert_eq!(r["supervisor_pid"], 7);
        assert_eq!(r["uptime_secs"], 2 * 3600 + 300);
        assert_eq!(r["spool_bytes"], 12);
        assert_eq!(r["record_rejected"], 0);
        assert_eq!(r["agents"], json!(["codex"]));
        assert_eq!(classes_sum(&r), 5);
        let text = report_text(&r, &o).join("\n");
        assert!(text.contains("(работает 2 ч 5 мин)"), "{text}");
        assert!(text.contains("main 4, title 1"), "{text}");
        assert!(
            text.contains("Автозапуск:  нет — посредник поднимают хуки"),
            "{text}"
        );
        assert!(!text.contains("автозапуска нет"), "без повтора: {text}");

        let off_obs = obs(&[Agent::Codex], Serve::Absent);
        let off = report_json(&off_obs, Autostart::None, Some(7811), 999, now);
        assert_eq!(off.as_object().unwrap().len(), KEYS.len());
        assert_eq!(off["state"], "not_running");
        assert_eq!(off["running"], false);
        assert_eq!(off["port"], 7811);
        assert_eq!(off["spool_bytes"], 999);
        for k in [
            "version",
            "pid",
            "supervisor_pid",
            "conns",
            "requests",
            "dropped",
        ] {
            assert_eq!(off[k], Value::Null, "{k}");
        }
        let none = obs(&[], Serve::Absent);
        let off = report_json(&none, Autostart::None, None, 0, now);
        assert_eq!(off["state"], "disabled");
        assert!(report_text(&off, &none)[0].ends_with("выключен"));

        // свой не ответил: состояние, причина, pid и порт — из run.json, счётчиков нет
        let mut ri = run_info();
        ri.port = 7999;
        let busy_obs = obs(
            &[Agent::Codex],
            Serve::NoAnswer(ri, "занят (ответ 503)".into()),
        );
        let busy = report_json(&busy_obs, Autostart::None, Some(7811), 0, now);
        assert_eq!(busy.as_object().unwrap().len(), KEYS.len());
        assert_eq!(busy["state"], "not_responding");
        assert_eq!(busy["reason"], "занят (ответ 503)");
        assert_eq!(busy["running"], false);
        assert_eq!(
            (busy["pid"].clone(), busy["supervisor_pid"].clone()),
            (json!(42), json!(7))
        );
        assert_eq!(busy["port"], 7999);
        for k in ["version", "conns", "requests", "dropped"] {
            assert_eq!(busy[k], Value::Null, "{k}");
        }
        let text = report_text(&busy, &busy_obs).join("\n");
        assert!(
            text.starts_with("Посредник памяти: работает, но не ответил: занят (ответ 503)\n"),
            "{text}"
        );
        assert!(
            text.contains("pid 42, надзиратель pid 7, 127.0.0.1:7999"),
            "{text}"
        );

        let u_obs = obs(
            &[Agent::Codex],
            Serve::Unverified(run_info(), "тики".into()),
        );
        let u = report_json(&u_obs, Autostart::None, Some(7811), 0, now);
        assert_eq!(u["state"], "unverified");
        assert_eq!(u["reason"], "тики");
        assert_eq!(u["pid"], 42);
        let text = report_text(&u, &u_obs).join("\n");
        assert!(
            text.starts_with(
                "Посредник памяти: не опознан (pid 42 из run.json: тики); процесс не тронут"
            ),
            "{text}"
        );
    }

    /// Длительность для человека.
    #[test]
    fn span_units() {
        assert_eq!(span(45), "45 с");
        assert_eq!(span(12 * 60 + 5), "12 мин");
        assert_eq!(span(2 * 3600 + 5 * 60), "2 ч 5 мин");
        assert_eq!(span(3 * 86_400 + 4 * 3600 + 59), "3 дн 4 ч");
        assert_eq!(uptime("не время", 10), None);
        assert_eq!(uptime("1970-01-01T00:00:10Z", 5), Some(0));
    }

    /// Строки остановки, после которых нужна строка [`STILL_ENABLED`].
    #[test]
    fn stopped_lines() {
        assert!(stopped_any(&[supervise::STOPPED_DRAIN.to_string()]));
        assert!(stopped_any(&[supervise::STOPPED.to_string()]));
        assert!(!stopped_any(&[format!(
            "{WARN}посредник памяти не остановлен: x"
        )]));
        assert!(STILL_ENABLED.contains("ближайший хук поднимет посредник снова"));
    }

    /// Неизвестные агенты `agents.json` не мешают: включённые — по порядку агентов, переключённые
    /// аварийно — только выключенные с причиной; без `run.json` — «не запущен», без сети.
    #[test]
    fn local_read_agents() {
        use super::super::agents_file::{AgentEntry, AgentsFile, write_agents};
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join("proxy-manage-local");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ProxyPaths::new(&dir);
        let mut agents = BTreeMap::new();
        let on = AgentEntry {
            enabled: true,
            ..AgentEntry::default()
        };
        let auto = AgentEntry {
            auto_disabled: Some("причина".into()),
            ..AgentEntry::default()
        };
        let manual = AgentEntry::default();
        agents.insert("kimi-code".to_string(), on.clone());
        agents.insert("claude-code".to_string(), on);
        agents.insert("codex".to_string(), auto);
        agents.insert("other".to_string(), manual);
        let af = AgentsFile {
            agents,
            ..AgentsFile::default()
        };
        write_agents(&paths, &af).unwrap();
        let o = observe(&dir);
        assert_eq!(o.local.enabled, vec![Agent::Claude, Agent::Kimi]);
        assert_eq!(
            o.local.auto_disabled,
            vec![(Agent::Codex, "причина".to_string())]
        );
        assert!(o.local.failed.is_none());
        assert!(matches!(o.serve, Serve::Absent));
        assert_eq!(o.state(), State::NotRunning);
    }
}
