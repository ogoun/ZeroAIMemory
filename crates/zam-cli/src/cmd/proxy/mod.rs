//! `zam proxy …` — посредник памяти между агентами (Claude Code, Codex, Kimi Code) и API модели
//! (спецификация M9.1 §3, §9.1, §10).
//!
//! - [`paths`] — каталог `~/.zeroaimemory/proxy/` и журнал `proxy.log`; [`http`] — разбор запроса
//!   HTTP/1.1 и ответы; [`listen`] — приём на `127.0.0.1`, пределы, keep-alive, закрытие приёма,
//!   маршруты агентов; [`control`] — ключ установки, `run.json`, `/_zam/*`; [`route`] — путь →
//!   агент и вышестоящий адрес; [`agents_file`] — `agents.json`; [`upstream`] — передача к API
//!   модели потоком; [`net`] — прокси агентов и `NO_PROXY`; [`log`] — журнал.
//! - [`classify`] — сессия, ход и класс запроса; [`tap`] — разбор копии ответа трёх протоколов
//!   (текст, вызовы, usage, квота); [`decode`] — распаковка копии тела для разбора.
//! - [`pipeline`] — поток разбора шагов после передачи: [`history`] — дельта истории, [`step`] —
//!   шаг сессии с маскировкой и пределами, [`state`] — состояние сессии на диске.
//! - [`project`] — регистрации сессий (пишет хук `session-start`, читает посредник); [`record`] —
//!   запись шагов и расхода на сервер zam со спулом на диске ([`spool`]); [`settings`] — режим
//!   контекста проекта (смена на границе хода) и `zam proxy mode`.
//! - Посредник работает на потоках, без tokio: холодный старт остальных команд `zam` не меняется.
//! - Порт — `[proxy] port` в `~/.zeroaimemory/config.toml` ([`crate::locate::home_proxy_port`],
//!   7811), флаг `--port` сильнее.
//! - Коды выхода `zam proxy serve`: 0 — приём закрыт (`/_zam/drain`) и соединения дообслужены;
//!   1 — порт занят или не читаются настройки; 4 — посредник уже запущен (`serve.lock`).
//!   `zam proxy mode` — коды команд сервера; 3 — менять режим только в WebUI (с подсказкой).
//!   Остальные подкоманды появятся в следующих задачах M9.1, пока — код 6 «ещё не реализовано».
pub mod agents_file;
pub mod classify;
pub mod control;
pub mod decode;
pub mod history;
pub mod http;
pub mod listen;
pub mod log;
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
pub mod tap;
pub mod upstream;

use std::net::{Ipv4Addr, SocketAddr};

use clap::Subcommand;

use super::{Common, home_dir};
use crate::client::CliError;

/// Подкоманды `zam proxy`.
#[derive(Subcommand, Debug)]
pub enum ProxyCmd {
    /// Надзиратель: держит `zam proxy serve` запущенным (перезапуск при сбое, проверка
    /// /_zam/health)
    Run {
        /// Служебный режим автозапуска: без окна и вывода
        #[arg(long)]
        background: bool,
    },
    /// Посредник памяти: приём запросов агентов на 127.0.0.1 (порт — [proxy] port в
    /// ~/.zeroaimemory/config.toml, по умолчанию 7811); в stdout — строки ready <порт> и drained
    Serve {
        /// Порт приёма (0 — любой свободный; иначе [proxy] port)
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
    /// (этап 1: normal; менять — только в WebUI: токену сервер отвечает 403, будет подсказка)
    Mode {
        /// Агент: claude-code (claude), codex, kimi-code (kimi)
        agent: Option<String>,
        /// Режим: normal (limit и memory — с этапа 2)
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
        // подкоманды следующих задач M9.1 (9 — enable, disable; 10 — run; 11 — stop, restart,
        // status)
        ProxyCmd::Run { .. }
        | ProxyCmd::Stop
        | ProxyCmd::Restart
        | ProxyCmd::Status { .. }
        | ProxyCmd::Enable { .. }
        | ProxyCmd::Disable { .. } => Err(CliError::input("ещё не реализовано")),
    }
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
