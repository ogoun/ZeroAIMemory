//! `zam proxy …` — посредник памяти между агентами (Claude Code, Codex, Kimi Code) и API модели
//! (спецификация M9.1 §3, §9.1, §10).
//!
//! - [`paths`] — каталог `~/.zeroaimemory/proxy/` и журнал `proxy.log`; [`http`] — разбор запроса
//!   HTTP/1.1 и ответы; [`listen`] — приём на `127.0.0.1`, пределы, keep-alive, закрытие приёма,
//!   маршруты агентов; [`control`] — ключ установки, `run.json`, `/_zam/*`; [`route`] — путь →
//!   агент и вышестоящий адрес; [`agents_file`] — `agents.json`; [`upstream`] — передача к API
//!   модели потоком; [`net`] — прокси агентов и `NO_PROXY`; [`log`] — журнал.
//! - [`agents`] — `zam proxy enable|disable`: адрес посредника в настройках агентов и возврат
//!   прежних значений (§4.1, §4.2; `zam init --proxy` — тоже через него).
//! - [`classify`] — сессия, ход и класс запроса; [`tap`] — разбор копии ответа трёх протоколов
//!   (текст, вызовы, usage, квота); [`decode`] — распаковка копии тела для разбора.
//! - [`pipeline`] — поток разбора шагов после передачи: [`history`] — дельта истории, [`step`] —
//!   шаг сессии с маскировкой и пределами, [`state`] — состояние сессии на диске.
//! - [`project`] — регистрации сессий (пишет хук `session-start`, читает посредник); [`record`] —
//!   запись шагов и расхода на сервер zam со спулом на диске ([`spool`]); [`settings`] — режим
//!   контекста проекта (смена на границе хода) и `zam proxy mode`.
//! - [`supervise`] — надзиратель `zam proxy run` (перезапуск `serve`, проверка `/_zam/health`,
//!   аварийный возврат по `failed.json`), запуск хуками и включением, остановка, передача после
//!   `zam update`; [`autostart`] — автозапуск надзирателя при входе в систему (§9); [`manage`] —
//!   `zam proxy status|stop|restart` и строка посредника в `zam status`.
//! - Посредник работает на потоках, без tokio: холодный старт остальных команд `zam` не меняется.
//! - Порт — `[proxy] port` в `~/.zeroaimemory/config.toml` ([`crate::locate::home_proxy_port`],
//!   7811), флаг `--port` сильнее.
//! - Коды выхода `zam proxy serve`: 0 — приём закрыт (`/_zam/drain`) и соединения дообслужены;
//!   1 — порт занят, не читаются настройки или упал поток приёма; 4 — посредник уже запущен
//!   (`serve.lock`).
//!   `zam proxy run`: 0 — посредник остановлен (код 0 у `serve`) или надзиратель уже работает; 1 —
//!   аварийный возврат (`serve` не поднялся 5 раз за 2 мин, `failed.json`). `zam proxy mode` —
//!   коды команд сервера; 2 — сервер не поддерживает режимы (нет признака `memory_proxy`, как у
//!   `zam usage`); 3 — менять режим только в WebUI (с подсказкой). `zam proxy
//!   enable|disable`: 1 — агент не найден, файл настроек не читается или не проходит проверку
//!   (прокси Codex без петли в `NO_PROXY`), названный агент не включён из-за прокси SOCKS (после
//!   включения остальных; без агента — 1, только если включать нечего), `disable` не вернул файл
//!   какого-то агента. `zam proxy
//!   status`: 2 — посредник не работает: не запущен, выключен, не ответил или не опознан. `zam
//!   proxy stop`: 0 — остановлен или не был запущен; 1 — какой-то процесс не остановлен
//!   (предупреждение). `zam proxy restart`: 2 — надзирателя нет (подсказка `zam proxy run`),
//!   `serve` не работает, не принял `/_zam/drain` или новый не ответил за 10 с
//!   ([`manage::RESTART_WAIT`]); 1 — процесс не опознан, ключ не читается.
//! - `zam proxy enable` после включения снимает аварийную отметку, ставит автозапуск и поднимает
//!   надзирателя (ждёт ответа до 2 с); `zam proxy disable`, когда включённых агентов не осталось,
//!   снимает автозапуск и останавливает надзирателя и `serve` (решение контроллера M9.1).
//! - `zam proxy status` ([`manage::status`], задача 11, §9) — состояние [`manage::observe`],
//!   общее с `zam status` (решение контроллера M9.1): `run.json` и `GET /_zam/status` своего
//!   `serve` (не ответил — «работает, но не ответил», не опознан — «не опознан», без сети),
//!   включённые агенты, автозапуск и аварийное состояние ([`manage::Local`]: `failed.json` —
//!   причина, `auto_disabled` агентов — «переключён на прямой путь»). `--json` — устойчивый
//!   контракт для скриптов (`docs/cli-reference.md`). `zam status` — строка
//!   [`manage::Observed::status_line`] и те же аварийные строки.
//! - `zam proxy stop` — [`supervise::stop_running`] (решение контроллера M9.1: без своей копии
//!   логики); агенты включены — строка, что ближайший хук поднимет посредник снова. `zam proxy
//!   restart` — `POST /_zam/drain` ([`supervise::drain_serve`], общий с остановкой), новый `serve`
//!   поднимает надзиратель (решение контроллера M9.1).
//! - Аварийный возврат (§9.4, [`emergency_note`]) — перед командой человека, не служебным
//!   запуском (решение контроллера M9.1); `zam status` и `zam proxy status` его не делают — только
//!   показывают состояние (решение контроллера M9.1).
pub mod agents;
pub mod agents_file;
pub mod autostart;
pub mod classify;
pub mod context;
pub mod control;
pub mod decode;
pub mod history;
pub mod http;
pub mod listen;
pub mod log;
pub mod manage;
pub mod net;
pub mod paths;
pub mod pipeline;
pub mod project;
pub mod record;
pub mod route;
pub mod settings;
pub mod spool;
pub mod state;
pub mod step;
pub mod supervise;
pub mod tap;
pub mod upstream;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;

use clap::Subcommand;

use super::{Common, home_dir};
use crate::client::CliError;
use crate::cmd::hook::Agent;

/// Подкоманды `zam proxy`.
#[derive(Subcommand, Debug)]
pub enum ProxyCmd {
    /// Надзиратель: держит `zam proxy serve` запущенным (перезапуск при сбое, проверка
    /// /_zam/health)
    Run {
        /// Служебный режим автозапуска и хуков: без вывода, блокировку надзирателя ждёт до 2 с,
        /// без включённых агентов не запускается
        #[arg(long)]
        background: bool,
    },
    /// Посредник памяти: приём запросов агентов на 127.0.0.1 (порт — `[proxy]` port в
    /// ~/.zeroaimemory/config.toml, по умолчанию 7811); в stdout — строки ready <порт> и drained
    Serve {
        /// Порт приёма (0 — любой свободный; иначе `[proxy]` port)
        #[arg(long)]
        port: Option<u16>,
        /// pid надзирателя для run.json (передаёт `zam proxy run`)
        #[arg(long, hide = true)]
        supervisor_pid: Option<u32>,
    },
    /// Остановить посредник и надзирателя
    Stop,
    /// Перезапустить посредник без обрыва идущих ответов
    Restart,
    /// Состояние посредника: версия, порт, агенты, соединения, запросы
    Status {
        /// Вывод в JSON
        #[arg(long)]
        json: bool,
    },
    /// Направить агента через посредник (без агента — все установленные)
    Enable {
        #[arg(value_enum)]
        agent: Option<AgentArg>,
    },
    /// Вернуть агента на прямой путь к API модели (без агента — всех)
    Disable {
        #[arg(value_enum)]
        agent: Option<AgentArg>,
    },
    /// Режимы контекста проекта текущего каталога; с агентом и режимом — сменить замену агента
    /// (менять — только в WebUI: токену сервер отвечает 403, будет подсказка)
    Mode {
        /// Агент: claude-code (claude), codex, kimi-code (kimi)
        agent: Option<String>,
        /// Режим: normal, limit или memory
        mode: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

/// Агент подкоманд `enable` и `disable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum AgentArg {
    /// Claude Code
    Claude,
    /// Codex
    Codex,
    /// Kimi Code
    Kimi,
    /// Все три
    All,
}

impl AgentArg {
    /// Агенты значения.
    fn agents(self) -> Vec<Agent> {
        match self {
            AgentArg::Claude => vec![Agent::Claude],
            AgentArg::Codex => vec![Agent::Codex],
            AgentArg::Kimi => vec![Agent::Kimi],
            AgentArg::All => agents::ALL.to_vec(),
        }
    }
}

/// Выполнить подкоманду `zam proxy`.
pub fn run(c: ProxyCmd) -> Result<(), CliError> {
    match c {
        ProxyCmd::Serve {
            port,
            supervisor_pid,
        } => serve(port, supervisor_pid),
        ProxyCmd::Mode {
            agent,
            mode,
            common,
        } => settings::run_mode(agent, mode, &common),
        ProxyCmd::Enable { agent } => enable(agent),
        ProxyCmd::Disable { agent } => disable(agent),
        ProxyCmd::Run { background } => supervise::run_supervisor(&home_dir(), background),
        ProxyCmd::Status { json } => manage::status(&home_dir(), json),
        ProxyCmd::Stop => manage::stop(&home_dir()),
        ProxyCmd::Restart => manage::restart(&home_dir()),
    }
}

/// Строки отчёта `agents::enable|disable`: предупреждения — в stderr, прочие — в stdout.
pub fn print_lines(lines: &[String]) {
    for l in lines {
        if l.starts_with(agents::WARN) {
            eprintln!("{l}");
        } else {
            println!("{l}");
        }
    }
}

/// Порт и ключ установки для адресов посредника в настройках агентов: `[proxy] port`
/// домашнего конфига и `~/.zeroaimemory/proxy/key` (создаётся при первом включении).
pub fn port_and_key(home: &Path) -> Result<(u16, String), CliError> {
    let port = crate::locate::home_proxy_port(home).map_err(CliError::config)?;
    let p = paths::ProxyPaths::new(home);
    let key = control::ensure_key(&p)
        .map_err(|e| CliError::config(format!("ключ посредника {}: {e}", p.key().display())))?;
    Ok((port, key))
}

/// `zam proxy enable [агент]`: без агента — установленные на машине (`agents::installed`), Kimi
/// Code без провайдера подписки пропускается с предупреждением (рецензия задачи 9, M3);
/// названный агент должен быть установлен и годиться.
fn enable(arg: Option<AgentArg>) -> Result<(), CliError> {
    let home = home_dir();
    let env = net::process_env();
    let found = |a: Agent| agents::installed(a, &home, &env);
    let list: Vec<Agent> = match arg {
        None => agents::ALL.into_iter().filter(|a| found(*a)).collect(),
        Some(a) => a.agents(),
    };
    if list.is_empty() {
        return Err(CliError::config(format!(
            "не найден ни один агент: нет {}, {} и {}",
            net::agent_dir(Agent::Claude, &home, &env).display(),
            net::agent_dir(Agent::Codex, &home, &env).display(),
            agents::settings_path(Agent::Kimi, &home, &env).display()
        )));
    }
    // названный включённый агент правится в записанном файле (`e.file`), даже если каталога по
    // текущему окружению нет (рецензия задачи 9, раунд 2, B)
    let on = agents_file::read_agents(&paths::ProxyPaths::new(&home)).unwrap_or_default();
    let enabled = |a: Agent| on.agents.get(a.name()).is_some_and(|e| e.enabled);
    if let Some(a) = list.iter().find(|a| !found(**a) && !enabled(**a)) {
        let path = match a {
            Agent::Kimi => agents::settings_path(*a, &home, &env),
            _ => net::agent_dir(*a, &home, &env),
        };
        return Err(CliError::config(format!(
            "{} не найден: нет {}",
            agents::title(*a),
            path.display()
        )));
    }
    let (port, key) = port_and_key(&home)?;
    let done = agents::enable(&home, &list, port, &key, arg.is_none())?;
    print_lines(&done.lines);
    // автозапуск и надзиратель (решение контроллера M9.1): не поднялся — предупреждение; ни
    // одного включённого (названные не включены: прокси SOCKS) — не ставятся
    if supervise::any_enabled(&paths::ProxyPaths::new(&home)) {
        print_lines(&supervise::bring_up(&home));
    }
    // названный агент не включён (прокси SOCKS, §4.3) — код 1, как у названного агента, которого
    // нет; без агента — пропуск, как у не найденного **[решение исполнителя M9.1]**
    if arg.is_some() && !done.refused.is_empty() {
        return Err(CliError::new(crate::client::EXIT_CONFIG, String::new()));
    }
    Ok(())
}

/// `zam proxy disable [агент]`: без агента — все; включённых не осталось — автозапуск снят,
/// надзиратель и `serve` остановлены (решение контроллера M9.1).
fn disable(arg: Option<AgentArg>) -> Result<(), CliError> {
    let home = home_dir();
    let list = arg.map_or_else(|| agents::ALL.to_vec(), AgentArg::agents);
    print_lines(&agents::disable(&home, &list, None)?);
    print_lines(&supervise::wind_down(&home));
    Ok(())
}

/// Аварийный возврат перед командой человека (§9.4: без хуков — каталог вне проектов, агент без
/// хуков; служебные запуски его не делают — решение контроллера M9.1): есть `failed.json` —
/// агенты на прямой путь, строка-заметка; заметка показана (`noted: true`), только если stderr —
/// терминал, иначе её покажет ближайший хук; включённых агентов не было — заметки нет.
/// `failed.json` нет, а stderr — терминал — заметка, отложенная прежней командой без терминала
/// или хуком контрольной группы ([`supervise::take_note`]). Иначе — `None`.
pub fn emergency_note(home: &Path) -> Option<String> {
    use std::io::IsTerminal;
    if !supervise::run_allowed() {
        return None;
    }
    let to = if std::io::stderr().is_terminal() {
        supervise::NoteTo::Terminal
    } else {
        supervise::NoteTo::Nobody
    };
    if paths::ProxyPaths::new(home).failed().exists() {
        return supervise::handle_failed(home, agents::files::LOCK_WAIT, to).and_then(|f| f.note());
    }
    supervise::take_note(home, agents::files::LOCK_WAIT, to)
}

/// После замены файла `zam update` (§9.5): работающий посредник закрывает приём, надзиратель
/// запускает новый `serve` из нового файла; сбои — в журнал посредника.
pub fn after_update(home: &Path) {
    supervise::after_update(home);
}

/// `zam proxy serve`: порт — флаг или `[proxy] port`, приём только на `127.0.0.1`.
fn serve(port: Option<u16>, supervisor_pid: Option<u32>) -> Result<(), CliError> {
    let home = home_dir();
    let port = match port {
        Some(p) => p,
        None => crate::locate::home_proxy_port(&home).map_err(CliError::config)?,
    };
    listen::serve(listen::ServeOpts {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        paths: paths::ProxyPaths::new(&home),
        home,
        announce: true,
        supervisor_pid,
    })
}
