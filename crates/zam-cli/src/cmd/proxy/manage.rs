//! Управление работающим посредником памяти (M9.1 §9, задача 11): `zam proxy status [--json]`,
//! `zam proxy stop`, `zam proxy restart` и строка «Посредник памяти» в `zam status`.
//!
//! - [`Local`] — состояние по файлам `~/.zeroaimemory/proxy/`, без сети: включённые агенты
//!   (`agents.json`), `run.json` и сверка его `serve` ([`supervise::own`]), аварийное состояние —
//!   `failed.json` (`serve` не поднялся, возврат ещё не сделан: причина) и `auto_disabled` агентов
//!   (переключены на прямой путь аварийным возвратом). `zam status` печатает [`Local::line`] и
//!   [`Local::alarms`], в `--json` — [`Local::json`]. Аварийный возврат ни `zam status`, ни
//!   `zam proxy status` не делают — только показывают (решение контроллера M9.1).
//! - [`status`] — к [`Local`] ответ `GET /_zam/status` работающего `serve` с ключом управления
//!   (`serve` из `run.json` свой или сверить нельзя: ответ на ключ установки подтверждает, что это
//!   посредник этой установки) и поставленный автозапуск ([`autostart::current`]). `--json` —
//!   устойчивый контракт для скриптов ([`report_json`], `docs/cli-reference.md`; решение
//!   контроллера M9.1): ключи верхнего уровня есть всегда, неизвестное — `null`; `conns` —
//!   открытые соединения без соединения самой команды. Посредник не ответил — код 2.
//! - [`stop`] — [`supervise::stop_running`] (решение контроллера M9.1: своей копии логики нет).
//! - [`restart`] — `POST /_zam/drain` с ключом управления: `serve` закрывает приём и дообслуживает
//!   идущие ответы, новый поднимает надзиратель (решение контроллера M9.1); ответ `/_zam/health`
//!   нового `serve` (другой pid) ждётся до [`RESTART_WAIT`]. Надзирателя нет (`run.lock` свободен)
//!   — подсказка `zam proxy run` и код 2: без надзирателя drain только остановил бы посредник.
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::agents::{self, WARN, title};
use super::agents_file::read_agents;
use super::autostart::{self, Autostart};
use super::control::{self, RunInfo, read_run};
use super::paths::{ProxyPaths, try_lock_file};
use super::spool;
use super::supervise::{self, Failed, Owned, Role};
use crate::client::{CliError, EXIT_CONFIG, EXIT_UNREACHABLE};
use crate::cmd::emit_json;
use crate::cmd::hook::Agent;

/// Ожидание ответа нового `serve` после `zam proxy restart`: надзиратель поднимает его сразу
/// после `drained`, `serve` отвечает за доли секунды; запас — на медленный диск
/// **[решение исполнителя M9.1]**.
pub const RESTART_WAIT: Duration = Duration::from_secs(10);

/// Журнал посредника для подсказок.
const LOG_HINT: &str = "~/.zeroaimemory/logs/proxy.log";

/// Состояние посредника по файлам (модуль).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// `serve` из `run.json` — свой живой процесс.
    Running,
    /// Процесс из `run.json` сверить нельзя ([`Owned::Unverified`]): pid и причина.
    Unverified(u32, String),
    /// Агенты включены, `serve` не работает.
    NotRunning,
    /// Включённых агентов нет.
    Disabled,
}

impl State {
    /// Имя для JSON: `running`, `unverified`, `not_running`, `disabled`.
    pub fn code(&self) -> &'static str {
        match self {
            State::Running => "running",
            State::Unverified(..) => "unverified",
            State::NotRunning => "not_running",
            State::Disabled => "disabled",
        }
    }
}

/// Состояние посредника по файлам `~/.zeroaimemory/proxy/`, без сети (модуль).
#[derive(Debug, Clone)]
pub struct Local {
    /// Включённые агенты (`agents.json`; не читается — пусто).
    pub enabled: Vec<Agent>,
    /// Агенты, переключённые на прямой путь аварийным возвратом, и причина (`auto_disabled`).
    pub auto_disabled: Vec<(Agent, String)>,
    /// `failed.json`: `serve` не поднялся, возврат ещё не сделан.
    pub failed: Option<Failed>,
    /// `run.json` и сверка его `serve`; файла нет — `None`.
    pub run: Option<(RunInfo, Owned)>,
}

impl Local {
    /// Прочитать состояние (модуль); ничего не меняет.
    pub fn read(home: &Path) -> Local {
        let paths = ProxyPaths::new(home);
        let file = read_agents(&paths).ok();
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
            failed: supervise::read_failed(&paths),
            run: read_run(&paths).map(|r| {
                let o = supervise::own(&r, Role::Serve);
                (r, o)
            }),
        }
    }

    /// Состояние без сети: свой живой `serve` — работает; сверить нельзя — не опознан; иначе —
    /// по включённым агентам.
    pub fn state(&self) -> State {
        match &self.run {
            Some((_, Owned::Own)) => State::Running,
            Some((r, Owned::Unverified(why))) => State::Unverified(r.serve_pid, why.clone()),
            _ if self.enabled.is_empty() => State::Disabled,
            _ => State::NotRunning,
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

    /// Строка `zam status` (решение контроллера M9.1): «Посредник памяти: работает (агенты: …) |
    /// не запущен | выключен»; процесс из `run.json` не сверен — «не опознан».
    pub fn line(&self) -> String {
        state_line(&self.state(), &self.agents_text())
    }

    /// Строки аварийного состояния (решение контроллера M9.1): `failed.json` — причина;
    /// `auto_disabled` — «Агент X переключён на прямой путь: <причина>; включить снова: zam proxy
    /// enable». Нет — пусто.
    pub fn alarms(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(f) = &self.failed {
            out.push(format!(
                "Посредник памяти не запускается ({}, {}): агенты будут переключены на прямой \
                 путь ближайшей командой zam или хуком агента; журнал: {LOG_HINT}",
                f.reason, f.at
            ));
        }
        for (a, why) in &self.auto_disabled {
            out.push(format!(
                "Агент {} переключён на прямой путь: {why}; включить снова: zam proxy enable",
                title(*a)
            ));
        }
        out
    }

    /// Объект `proxy` в `zam status --json`: `state`, `agents` (имена включённых), `pid` и `port`
    /// из `run.json` (не работает — `null`), `failed {reason, at}` или `null`, `auto_disabled
    /// {агент: причина}`.
    pub fn json(&self) -> Value {
        let state = self.state();
        let run = self
            .run
            .as_ref()
            .filter(|_| matches!(state, State::Running | State::Unverified(..)))
            .map(|(r, _)| r);
        json!({
            "state": state.code(),
            "agents": self.enabled.iter().map(|a| a.name()).collect::<Vec<_>>(),
            "pid": run.map(|r| r.serve_pid),
            "port": run.map(|r| r.port),
            "failed": failed_json(self.failed.as_ref()),
            "auto_disabled": self.auto_json(),
        })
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

/// Строка состояния `state` с агентами `agents` (текст) — [`Local::line`].
fn state_line(state: &State, agents: &str) -> String {
    match state {
        State::Running => format!("Посредник памяти: работает (агенты: {agents})"),
        State::Unverified(pid, why) => format!(
            "Посредник памяти: не опознан (pid {pid} из run.json: {why}) — подробнее: zam proxy \
             status"
        ),
        State::NotRunning => "Посредник памяти: не запущен".to_string(),
        State::Disabled => "Посредник памяти: выключен".to_string(),
    }
}

/// `failed.json` для JSON: `{reason, at}` или `null`.
fn failed_json(f: Option<&Failed>) -> Value {
    f.map_or(Value::Null, |f| json!({"reason": f.reason, "at": f.at}))
}

/// Ответ `GET /_zam/status` работающего `serve` (модуль): `run.json` (свой `serve` или сверить
/// нельзя) и тело ответа с `"zam":"proxy"`; не работает, ключа нет или не ответил — `None`.
fn ask_status(home: &Path, local: &Local) -> Option<(RunInfo, Value)> {
    let (run, owned) = local.run.as_ref()?;
    if !matches!(owned, Owned::Own | Owned::Unverified(_)) {
        return None;
    }
    let key = control::read_key(&ProxyPaths::new(home)).ok().flatten()?;
    match supervise::control_request(run.port, &key, "GET", "/_zam/status") {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body)
            .ok()
            .filter(|v| v["zam"] == "proxy")
            .map(|v| (run.clone(), v)),
        _ => None,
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

/// `zam proxy status --json` (модуль; устойчивый контракт — `docs/cli-reference.md`): `local` —
/// файлы, `live` — `run.json` и ответ `/_zam/status` (нет — `serve` не работает: его поля
/// `null`), `auto` — автозапуск, `port_cfg` — `[proxy] port`, `spool_disk` — объём спула на диске,
/// `now` — секунды UNIX.
fn report_json(
    local: &Local,
    live: Option<&(RunInfo, Value)>,
    auto: Autostart,
    port_cfg: Option<u16>,
    spool_disk: u64,
    now: u64,
) -> Value {
    let s = live.map(|(_, v)| v);
    let n = |k: &str| s.map_or(Value::Null, |v| v[k].clone());
    let rec = |k: &str| s.map_or(Value::Null, |v| v["record"][k].clone());
    let state = match (live, local.enabled.is_empty()) {
        (Some(_), _) => "running",
        (None, true) => "disabled",
        (None, false) => "not_running",
    };
    let spool_bytes = match rec("spool_bytes") {
        Value::Null => json!(spool_disk),
        v => v,
    };
    json!({
        "state": state,
        "running": live.is_some(),
        "version": n("version"),
        "pid": n("pid"),
        "supervisor_pid": live.and_then(|(r, _)| r.supervisor_pid),
        "port": live.map_or(json!(port_cfg), |(r, v)| {
            v.get("port").cloned().unwrap_or(json!(r.port))
        }),
        "started_at": n("started_at"),
        "uptime_secs": s.and_then(|v| uptime(v["started_at"].as_str()?, now)),
        "draining": n("draining"),
        "agents": local.enabled.iter().map(|a| a.name()).collect::<Vec<_>>(),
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
        "failed": failed_json(local.failed.as_ref()),
        "auto_disabled": local.auto_json(),
    })
}

/// Строка автозапуска для текста `zam proxy status`.
fn autostart_line(a: Autostart) -> String {
    match a {
        Autostart::None => format!("Автозапуск: нет — {}", autostart::NO_AUTOSTART),
        a => a.line(),
    }
}

/// Текст `zam proxy status` по отчёту `r` ([`report_json`]) и агентам `agents` (текст).
fn report_text(r: &Value, local: &Local) -> Vec<String> {
    let agents = local.agents_text();
    let num = |k: &str| r[k].as_u64().unwrap_or(0);
    let mut out = Vec::new();
    match r["state"].as_str() {
        Some("running") => {
            out.push(state_line(&State::Running, &agents));
            let sup = match r["supervisor_pid"].as_u64() {
                Some(p) => format!("надзиратель pid {p}"),
                None => "без надзирателя".to_string(),
            };
            out.push(format!(
                "Версия:      {}, pid {}, {sup}",
                r["version"].as_str().unwrap_or("?"),
                num("pid")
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
        Some("disabled") => {
            out.push(state_line(&State::Disabled, &agents));
            out.push("Включить: zam proxy enable".to_string());
        }
        _ => {
            out.push(state_line(&State::NotRunning, &agents));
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
    out.extend(local.alarms());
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

/// `zam proxy status [--json]` (модуль): посредник не ответил — код 2 (вывод уже напечатан).
pub fn status(home: &Path, as_json: bool) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let local = Local::read(home);
    let live = ask_status(home, &local);
    let report = report_json(
        &local,
        live.as_ref(),
        autostart::current(),
        crate::locate::home_proxy_port(home).ok(),
        spool::disk_bytes(&paths.spool_dir()),
        spool::unix_now(),
    );
    if as_json {
        emit_json(&report)?;
    } else {
        for l in report_text(&report, &local) {
            println!("{l}");
        }
    }
    if live.is_some() {
        Ok(())
    } else {
        Err(CliError::new(EXIT_UNREACHABLE, String::new()))
    }
}

/// `zam proxy stop` (модуль): ничего не работало — «не запущен», код 0; предупреждение — код 1.
pub fn stop(home: &Path) -> Result<(), CliError> {
    let lines = supervise::stop_running(home);
    if lines.is_empty() {
        println!("Посредник памяти не запущен");
        return Ok(());
    }
    super::print_lines(&lines);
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

/// `zam proxy restart` (модуль): коды — модуль `zam proxy` ([`super`]).
pub fn restart(home: &Path) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let Some(run) = read_run(&paths) else {
        return Err(CliError::new(
            EXIT_UNREACHABLE,
            "посредник памяти не запущен: запустить — zam proxy run",
        ));
    };
    match supervise::own(&run, Role::Serve) {
        Owned::Own => {}
        Owned::Gone | Owned::Foreign(_) => {
            return Err(CliError::new(
                EXIT_UNREACHABLE,
                "посредник памяти не запущен: запустить — zam proxy run",
            ));
        }
        Owned::Unverified(_) => {
            return Err(CliError::config(format!(
                "посредник памяти (pid {}) не перезапущен: процесс не опознан — см. {LOG_HINT}",
                run.serve_pid
            )));
        }
    }
    if !supervisor_alive(&paths, &run) {
        return Err(CliError::new(EXIT_UNREACHABLE, NO_SUPERVISOR));
    }
    let key = match control::read_key(&paths) {
        Ok(Some(k)) => k,
        _ => {
            return Err(CliError::config(
                "посредник памяти не перезапущен: ключ ~/.zeroaimemory/proxy/key не читается",
            ));
        }
    };
    match supervise::control_request(run.port, &key, "POST", "/_zam/drain") {
        Ok((202, _)) => {}
        Ok((status, _)) => {
            return Err(CliError::new(
                EXIT_UNREACHABLE,
                format!("посредник памяти не перезапущен: /_zam/drain ответил {status}"),
            ));
        }
        Err(e) => {
            return Err(CliError::new(
                EXIT_UNREACHABLE,
                format!("посредник памяти не перезапущен: {e}"),
            ));
        }
    }
    super::log::log(
        &paths,
        &format!("serve pid {}: перезапуск (drain)", run.serve_pid),
    );
    match wait_new_serve(&paths, &key, run.serve_pid, RESTART_WAIT) {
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

/// Ждать до `wait` ответа `/_zam/health` нового `serve` из `run.json` — pid не `old`: его pid и
/// порт; не ответил — `None`.
fn wait_new_serve(paths: &ProxyPaths, key: &str, old: u32, wait: Duration) -> Option<(u32, u16)> {
    let until = Instant::now() + wait;
    loop {
        if let Some(run) = read_run(paths).filter(|r| r.serve_pid != old)
            && let Ok((200, body)) =
                supervise::control_request(run.port, key, "GET", "/_zam/health")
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

    fn local(enabled: &[Agent], run: Option<Owned>) -> Local {
        Local {
            enabled: enabled.to_vec(),
            auto_disabled: Vec::new(),
            failed: None,
            run: run.map(|o| (run_info(), o)),
        }
    }

    /// Решение контроллера M9.1: строка `zam status` — «работает (агенты: …) | не запущен |
    /// выключен»; не сверен — «не опознан».
    #[test]
    fn line_by_state() {
        let on = [Agent::Claude, Agent::Codex];
        assert_eq!(
            local(&on, Some(Owned::Own)).line(),
            "Посредник памяти: работает (агенты: Claude Code, Codex)"
        );
        assert_eq!(
            local(&[], Some(Owned::Own)).line(),
            "Посредник памяти: работает (агенты: нет)"
        );
        assert_eq!(
            local(&on, Some(Owned::Gone)).line(),
            "Посредник памяти: не запущен"
        );
        assert_eq!(
            local(&on, Some(Owned::Foreign("x".into()))).line(),
            "Посредник памяти: не запущен"
        );
        assert_eq!(local(&on, None).line(), "Посредник памяти: не запущен");
        assert_eq!(local(&[], None).line(), "Посредник памяти: выключен");
        let u = local(&on, Some(Owned::Unverified("имя не читается".into())));
        assert_eq!(u.state(), State::Unverified(42, "имя не читается".into()));
        assert!(u.line().contains("не опознан (pid 42"), "{}", u.line());
    }

    /// Решение контроллера M9.1: аварийное состояние — причина `failed.json` и «агент X
    /// переключён на прямой путь: <причина>; включить снова: zam proxy enable».
    #[test]
    fn alarms_and_json() {
        let mut l = local(&[Agent::Claude], None);
        assert!(l.alarms().is_empty());
        l.failed = Some(Failed {
            reason: "порт 7811 занят".into(),
            at: "2026-12-08T10:00:00Z".into(),
            noted: None,
        });
        l.auto_disabled = vec![(Agent::Codex, "порт 7811 занят".into())];
        let a = l.alarms();
        assert_eq!(a.len(), 2, "{a:?}");
        assert!(a[0].contains("порт 7811 занят"), "{}", a[0]);
        assert_eq!(
            a[1],
            "Агент Codex переключён на прямой путь: порт 7811 занят; включить снова: zam proxy \
             enable"
        );
        let j = l.json();
        assert_eq!(j["state"], "not_running");
        assert_eq!(j["agents"], json!(["claude-code"]));
        assert_eq!(j["pid"], Value::Null);
        assert_eq!(j["failed"]["reason"], "порт 7811 занят");
        assert_eq!(j["auto_disabled"], json!({"codex": "порт 7811 занят"}));
        let run = local(&[Agent::Claude], Some(Owned::Own)).json();
        assert_eq!(
            (run["pid"].clone(), run["port"].clone()),
            (json!(42), json!(7811))
        );
    }

    /// Задача 11: ключи `--json` есть всегда; у работающего — из `/_zam/status`, `conns` — без
    /// соединения самой команды; у неработающего — `null`, порт — `[proxy] port`, спул — с диска.
    #[test]
    fn report_json_contract() {
        let keys = [
            "state",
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
        let l = local(&[Agent::Codex], Some(Owned::Own));
        let body = json!({
            "zam": "proxy", "version": "0.0.36", "pid": 42, "port": 7811,
            "started_at": "2026-12-08T10:00:00Z", "draining": false,
            "connections": 3, "connections_total": 10, "rejected": 0, "requests": 9,
            "errors": 1, "classes": {"main": 4, "title": 1}, "upstream_errors": 2,
            "record": {"recording": true, "sent": 5, "dropped": 0, "rejected": 0,
                       "spool_bytes": 12, "last_error": null},
        });
        let now = zam_core::time::unix_secs("2026-12-08T12:05:00Z").unwrap() as u64;
        let live = (run_info(), body);
        let r = report_json(&l, Some(&live), Autostart::None, Some(7811), 999, now);
        for k in keys {
            assert!(r.get(k).is_some(), "нет ключа {k}: {r}");
        }
        assert_eq!(r.as_object().unwrap().len(), keys.len(), "{r}");
        assert_eq!(r["state"], "running");
        assert_eq!(r["conns"], 2);
        assert_eq!(r["supervisor_pid"], 7);
        assert_eq!(r["uptime_secs"], 2 * 3600 + 300);
        assert_eq!(r["spool_bytes"], 12);
        assert_eq!(r["record_rejected"], 0);
        assert_eq!(r["agents"], json!(["codex"]));
        assert_eq!(classes_sum(&r), 5);
        let text = report_text(&r, &l).join("\n");
        assert!(text.contains("(работает 2 ч 5 мин)"), "{text}");
        assert!(text.contains("main 4, title 1"), "{text}");

        let off = report_json(&l, None, Autostart::None, Some(7811), 999, now);
        assert_eq!(off.as_object().unwrap().len(), keys.len());
        assert_eq!(off["state"], "not_running");
        assert_eq!(off["running"], false);
        assert_eq!(off["port"], 7811);
        assert_eq!(off["spool_bytes"], 999);
        for k in ["version", "pid", "conns", "requests", "dropped"] {
            assert_eq!(off[k], Value::Null, "{k}");
        }
        let none = local(&[], None);
        let off = report_json(&none, None, Autostart::None, None, 0, now);
        assert_eq!(off["state"], "disabled");
        assert!(report_text(&off, &none)[0].ends_with("выключен"));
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

    /// Неизвестные агенты `agents.json` не мешают: включённые — по порядку агентов, переключённые
    /// аварийно — только выключенные с причиной.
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
        let l = Local::read(&dir);
        assert_eq!(l.enabled, vec![Agent::Claude, Agent::Kimi]);
        assert_eq!(l.auto_disabled, vec![(Agent::Codex, "причина".to_string())]);
        assert!(l.failed.is_none() && l.run.is_none());
        assert_eq!(l.state(), State::NotRunning);
    }
}
