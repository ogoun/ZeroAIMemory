//! Регистрация сессии агента у посредника памяти (M9.1 §5.1): хук пишет
//! `~/.zeroaimemory/proxy/reg/<hex16>.json` ([`crate::cmd::proxy::project`]) — по ней посредник
//! узнаёт проект сессии и пишет её шаги на сервер проекта.
//!
//! - Пишет `session-start` после ответа `/recall(session_start)`: режимы проекта —
//!   `hooks.proxy.modes` ответа ([`super::cache::proxy_modes`]), адрес — сервер ответа. Пишет и
//!   `prompt` ([`ensure_registered`]), если файла регистрации нет (`session-start` не дошёл до
//!   сервера, посредник включён посреди сессии): режимы — из кэша `hooks.json`.
//! - Каталог вне подключённого проекта (нет `solution.toml`) или агент не включён в `agents.json`
//!   (нет файла, нет записи, `enabled: false`) — ничего: ни файла, ни строки в журнал. Без
//!   регистрации посредник пишет только расход (§5.3).
//! - Сбой (`agents.json` не читается, файл регистрации не записан) — строка в `hooks.log`; хук не
//!   падает.
//! - Токена в файле нет: сервер и токен посредник находит по `root` тем же поиском настроек, что и
//!   CLI.
use zam_core::proxy::ProjectModes;

use super::{Agent, Env, cache};
use crate::cmd::proxy::agents_file::read_agents;
use crate::cmd::proxy::paths::ProxyPaths;
use crate::cmd::proxy::project::{Registration, reg_path, write_registration};

/// Записать регистрацию сессии `session_id` агента `agent` с режимами проекта `modes`, если
/// проект подключён и агент включён в `agents.json` (модуль); адрес сервера — из настроек
/// проекта.
pub fn register(env: &Env, agent: Agent, session_id: &str, modes: Option<ProjectModes>) {
    register_with(env, agent, session_id, modes, env.server_url());
}

/// [`register`] с адресом сервера `server` (у `session-start` — сервер ответа).
pub fn register_with(
    env: &Env,
    agent: Agent,
    session_id: &str,
    modes: Option<ProjectModes>,
    server: Option<String>,
) {
    // каталог вне проектов zam — без регистрации: посредник пишет только расход (§5.3)
    let Some(solution) = env.solution.as_ref() else {
        return;
    };
    let paths = ProxyPaths::new(&env.home);
    let enabled = match read_agents(&paths) {
        Ok(f) => f.agents.get(agent.name()).is_some_and(|a| a.enabled),
        Err(e) => {
            env.log(&format!(
                "посредник памяти: регистрация сессии пропущена: {e}"
            ));
            return;
        }
    };
    if !enabled {
        return;
    }
    let r = Registration {
        agent: agent.name().to_string(),
        session_id: session_id.to_string(),
        cwd: env.cwd.to_string_lossy().into_owned(),
        root: env.root.to_string_lossy().into_owned(),
        solution: Some(solution.id.clone()),
        server,
        modes,
        at: cache::now_rfc3339(),
    };
    if let Err(e) = write_registration(&paths, &r) {
        env.log(&format!(
            "посредник памяти: регистрация сессии не записана ({:?})",
            e.kind()
        ));
    }
}

/// Регистрация сессии `session_id` агента хука, если её файла нет (хук `prompt`): режимы — из
/// кэша `hooks.json`. Файл есть — ничего (без чтения `agents.json`).
pub fn ensure_registered(env: &Env, session_id: &str) {
    if env.solution.is_none() {
        return;
    }
    let paths = ProxyPaths::new(&env.home);
    if reg_path(&paths, env.agent.name(), session_id).exists() {
        return;
    }
    register(env, env.agent, session_id, cache::read_proxy_modes(env));
}
