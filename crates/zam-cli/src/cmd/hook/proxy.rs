//! Регистрация сессии агента у посредника памяти (M9.1 §5.1): хук пишет
//! `~/.zeroaimemory/proxy/reg/<hex16>.json` ([`crate::cmd::proxy::project`]) — по ней посредник
//! узнаёт проект сессии и пишет её шаги на сервер проекта.
//!
//! - Пишет `session-start` после ответа `/recall(session_start)` ([`register`]): режимы проекта —
//!   `hooks.proxy.modes` ответа ([`super::cache::proxy_modes`]), адрес — сервер ответа, признак
//!   контрольной группы A/B — как у маркера сессии. Пишет и `prompt` ([`ensure_registered`]), если
//!   файла регистрации нет (`session-start` не дошёл до сервера, посредник включён посреди
//!   сессии): режимы — из кэша `hooks.json`, признак — маркер сессии в кэше.
//! - Каталог вне подключённого проекта (нет `solution.toml`) или агент не включён в `agents.json`
//!   (нет файла, нет записи, `enabled: false`) — ничего: ни файла, ни строки в журнал. Без
//!   регистрации посредник пишет только расход (§5.3).
//! - `prompt`: файл регистрации есть — ничего; нет — `agents.json`, и только у включённого агента
//!   — кэш `hooks.json`, маркер и адрес сервера **[решение контроллера M9.1]**: по умолчанию
//!   посредник выключен, холодный старт хука запроса не растёт (П13).
//! - Сбой (`agents.json` не читается, файл регистрации не записан) — строка в `hooks.log` (у
//!   `prompt` сбой чтения `agents.json` — молча: строку пишет `session-start`, а не каждый
//!   запрос); хук не падает.
//! - Токена в файле нет: сервер и токен посредник находит по `root` поиском настроек проекта, а
//!   адрес регистрации лишь сверяет с найденным ([`crate::cmd::proxy::record`]).
//! - Claude Code, первая удачная регистрация сессии (§4.1; решения контроллера M9.1
//!   i:01M9B5DQ71EPKADBGVHSW6BCAN, i:01M9BM7MK4EZHS44K8J039758T): проект со своим (и пустым)
//!   `ANTHROPIC_BASE_URL` в `.claude/settings*.json` — строка в `hooks.log` без адреса
//!   ([`own_base_url`]); его сессии идут мимо посредника. Один раз на сессию: повторный
//!   `session-start` той же сессии и `prompt` с готовой регистрацией файлы проекта не читают, а
//!   регистрация не записалась — строки нет (её даст следующая удачная).
//!
//! Проверка надзирателя (M9.1 §9.3, §9.4; [`ensure`]) — хуки `session-start` и `prompt` (вызов —
//! в `handle`, до работы хука; у Kimi Code — и вне проектов памяти, решение контроллера M9.1):
//! нет включённых агентов — только отложенная заметка о прежнем возврате (её оставила команда без
//! терминала: `failed.handled.json` с `noted: false`, показывается один раз); есть `failed.json`
//! — аварийный возврат агентов на прямой путь (`agents.lock` — не дольше 200 мс, не взят — в
//! следующий раз) и заметка человеку ([`with_note`]: у Claude Code — `systemMessage`, у Codex и
//! Kimi — первой строкой вывода; в контрольной группе — только `systemMessage` Claude Code, а у
//! Codex и Kimi — журнал, и заметка снова отложенная, [`unnote`]; решение контроллера M9.1;
//! сессия Codex и Kimi, уже отмеченная контрольной группой (маркер в кэше до хука), заметку не
//! берёт вовсе — `can_note: false`, без пары «взять — снять»: решение контроллера M9.1, рецензия
//! задачи 10);
//! включённых агентов до возврата не было — заметки нет; иначе `run.lock` без ожидания —
//! свободен: надзиратель запускается отсоединённо, хук его не ждёт. Без сети и без подключения к
//! порту.
use std::path::{Path, PathBuf};

use zam_core::proxy::ProjectModes;

use super::output::Output;
use super::{Agent, Env, agent_timeout, cache};
use crate::cmd::proxy::agents::claude;
use crate::cmd::proxy::agents_file::{AgentEntry, read_agents};
use crate::cmd::proxy::paths::ProxyPaths;
use crate::cmd::proxy::project::{Registration, reg_path, write_registration};
use crate::cmd::proxy::supervise;

/// Сведения регистрации сверх сведений проекта.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    /// Режимы проекта (`hooks.proxy.modes`).
    pub modes: Option<ProjectModes>,
    /// Адрес сервера (без токена).
    pub server: Option<String>,
    /// Сессия в контрольной группе A/B (M6 §12).
    pub holdout: bool,
}

/// Записать регистрацию сессии `session_id` агента `agent` со сведениями `extra`, если проект
/// подключён и агент включён в `agents.json` (модуль). Первая удачная регистрация сессии (файла
/// не было, записан) Claude Code — и проверка своего `ANTHROPIC_BASE_URL` проекта
/// ([`own_base_url`]).
pub fn register(env: &Env, agent: Agent, session_id: &str, extra: Extra) {
    let Some(solution) = env.solution.as_ref() else {
        return;
    };
    let paths = ProxyPaths::new(&env.home);
    let Some(entry) = enabled(env, &paths, agent, true) else {
        return;
    };
    // повторный старт той же сессии (`resume`, `compact`) строку проекта не повторяет
    let first = !reg_path(&paths, agent.name(), session_id).exists();
    if write(env, &paths, agent, session_id, &solution.id, extra) && first {
        own_base_url(env, agent, &entry);
    }
}

/// Регистрация сессии `session_id` агента хука, если проект подключён, файла регистрации нет и
/// агент включён (хук `prompt`): режимы — из кэша `hooks.json`, адрес — из настроек проекта,
/// признак контрольной группы — маркер сессии в кэше. Это первая регистрация сессии: записана —
/// и проверка своего `ANTHROPIC_BASE_URL` проекта ([`own_base_url`]).
pub fn ensure_registered(env: &Env, session_id: &str) {
    let Some(solution) = env.solution.as_ref() else {
        return;
    };
    let paths = ProxyPaths::new(&env.home);
    if reg_path(&paths, env.agent.name(), session_id).exists() {
        return;
    }
    let Some(entry) = enabled(env, &paths, env.agent, false) else {
        return;
    };
    let extra = Extra {
        modes: cache::read_proxy_modes(env),
        server: env.server_url(),
        holdout: cache::is_holdout(env, session_id),
    };
    if write(env, &paths, env.agent, session_id, &solution.id, extra) {
        own_base_url(env, env.agent, &entry);
    }
}

/// Запись агента `agent` в `agents.json`, если он включён; сбой чтения — `None` и строка в
/// `hooks.log`, если `loud`.
fn enabled(env: &Env, paths: &ProxyPaths, agent: Agent, loud: bool) -> Option<AgentEntry> {
    match read_agents(paths) {
        Ok(mut f) => f.agents.remove(agent.name()).filter(|a| a.enabled),
        Err(e) => {
            if loud {
                env.log(&format!(
                    "посредник памяти: регистрация сессии пропущена: {e}"
                ));
            }
            None
        }
    }
}

/// Файлы настроек проекта Claude Code с `env`: сильнее первый (как у Claude Code).
const PROJECT_SETTINGS: [&str; 2] = ["settings.local.json", "settings.json"];

/// Свой `ANTHROPIC_BASE_URL` проекта Claude Code (M9.1 §4.1; решения контроллера M9.1
/// i:01M9B5DQ71EPKADBGVHSW6BCAN, i:01M9BM7MK4EZHS44K8J039758T): в каталоге настроек проекта
/// ([`claude_project_dir`]) действующий `env.ANTHROPIC_BASE_URL` — из
/// `.claude/settings.local.json`, нет там ключа — из `.claude/settings.json`. Оно не ведёт на
/// посредник по записи агента `e` ([`claude::leads_here`]) — строка в `hooks.log` проекта без
/// адреса: сессии проекта идут мимо посредника. Пустое значение — тоже строка (с пометкой
/// «пустой»): ключ проекта перекрывает адрес посредника в настройках пользователя, а пустой адрес
/// у Claude Code — адрес API по умолчанию. Нет файла, JSON не разбирается, ключа нет — ничего. У
/// прочих агентов — ничего.
fn own_base_url(env: &Env, agent: Agent, e: &AgentEntry) {
    if agent != Agent::Claude {
        return;
    }
    let dir = claude_project_dir(env);
    let found = PROJECT_SETTINGS.iter().find_map(|name| {
        let v = settings_base_url(&dir.join(".claude").join(name))?;
        Some((*name, v))
    });
    let Some((name, v)) = found else {
        return;
    };
    let empty = v.trim().is_empty();
    if !empty && claude::leads_here(e, &v) {
        return;
    }
    let file = if dir == env.root {
        format!(".claude/{name}")
    } else {
        dir.join(".claude").join(name).display().to_string()
    };
    env.log(&format!(
        "посредник памяти: проект задаёт свой{} {} в {file} — сессии Claude Code идут мимо \
         посредника",
        if empty { " пустой" } else { "" },
        claude::BASE_URL
    ));
}

/// Каталог настроек проекта Claude Code: `CLAUDE_PROJECT_DIR` (задан агентом — основной рабочий
/// каталог сессии: его `.claude/settings*.json` и берёт Claude Code), не задан — корень проекта.
/// Корень решения при заданном каталоге не смотрится: его настроек Claude Code не читает (решение
/// контроллера M9.1 i:01M9BM7MK4EZHS44K8J039758T; `settings.local.json` из корня git на Linux и
/// macOS, Claude Code ≥ 2.1.211, — задача 0.0.37).
fn claude_project_dir(env: &Env) -> PathBuf {
    std::env::var_os("CLAUDE_PROJECT_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| env.root.clone(), PathBuf::from)
}

/// Строковое `env.ANTHROPIC_BASE_URL` файла настроек Claude Code `path`; нет файла, не
/// разбирается, ключа нет или он не строка — `None`.
fn settings_base_url(path: &Path) -> Option<String> {
    let text = agent_timeout::read_raw(path)?;
    let v: serde_json::Value = serde_json::from_str(agent_timeout::strip_bom(&text)).ok()?;
    v.get("env")?
        .get(claude::BASE_URL)?
        .as_str()
        .map(str::to_string)
}

/// Файл регистрации: записан — `true`; сбой — строка в `hooks.log` и `false`.
fn write(
    env: &Env,
    paths: &ProxyPaths,
    agent: Agent,
    session_id: &str,
    solution: &str,
    x: Extra,
) -> bool {
    let r = Registration {
        agent: agent.name().to_string(),
        session_id: session_id.to_string(),
        cwd: env.cwd.to_string_lossy().into_owned(),
        root: env.root.to_string_lossy().into_owned(),
        solution: Some(solution.to_string()),
        server: x.server,
        modes: x.modes,
        holdout: x.holdout,
        at: cache::now_rfc3339(),
    };
    match write_registration(paths, &r) {
        Ok(()) => true,
        Err(e) => {
            env.log(&format!(
                "посредник памяти: регистрация сессии не записана ({:?})",
                e.kind()
            ));
            false
        }
    }
}

/// Заметка человеку о возврате агентов на прямой путь ([`ensure`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// Этот хук отметил её показанной (`noted: true` в `failed.handled.json`): не дошла до
    /// человека (контрольная группа Codex и Kimi Code) — отметку снимает [`unnote`].
    pub marked: bool,
}

/// Проверка надзирателя посредника хуком (см. модуль): заметка человеку после аварийного возврата
/// или `None`. `can_note` — вывод этого хука дойдёт до человека: нет (`session-start` Kimi Code
/// вне проектов памяти) — отложенная заметка не берётся, а новый возврат оставляет её отложенной
/// (`noted: false`); текст всё равно возвращается — для журнала. `session` — сессия хука: заметка
/// в её выводе становится показанной со следующим хуком той же сессии (поправка 0.0.37-m9.1.1: хук
/// упавшей сессии заметку не теряет); id нет — показанной сразу. Сбой запуска — строка в журнал
/// посредника.
pub fn ensure(home: &Path, can_note: bool, session: Option<&str>) -> Option<Note> {
    let paths = ProxyPaths::new(home);
    let to = match session {
        _ if !can_note => supervise::NoteTo::Nobody,
        Some(id) => supervise::NoteTo::Session(id),
        None => supervise::NoteTo::Terminal,
    };
    // `agents.json` читается и в тестах с запретом надзирателя: замеры П13 — с ним (решение
    // контроллера M9.1)
    if !supervise::any_enabled(&paths) {
        // заметка, отложенная командой без терминала или не подтверждённая сессией (решение
        // контроллера M9.1)
        return supervise::run_allowed()
            .then(|| supervise::take_note(home, supervise::HOOK_LOCK_WAIT, to))
            .flatten()
            .map(|text| Note { text, marked: true });
    }
    if !supervise::run_allowed() {
        return None;
    }
    if paths.failed().exists() {
        // `agents.lock` — не дольше 200 мс: хук быстрый (решение контроллера M9.1)
        let fb = supervise::handle_failed(home, supervise::HOOK_LOCK_WAIT, to)?;
        return fb.note().map(|text| Note {
            text,
            marked: fb.noted,
        });
    }
    if let Err(e) = supervise::start_detached(home) {
        crate::cmd::proxy::log::log(
            &paths,
            &format!("хук: надзиратель посредника не запущен ({e})"),
        );
    }
    None
}

/// Заметка о возврате, отмеченная этим хуком показанной, до человека не дошла (контрольная
/// группа Codex и Kimi Code — только журнал, решение контроллера M9.1): снова отложенная — её
/// покажет команда человека в терминале или хук вне контрольной группы (`agents.lock` — не
/// дольше 200 мс).
pub fn unnote(home: &Path) {
    supervise::unnote(home, supervise::HOOK_LOCK_WAIT);
}

/// Заметка `note` человеку в выводе хука `out` (событие `event`): у Claude Code — `systemMessage`
/// ([`Output::ContextNote`]), у Codex и Kimi Code — первой строкой контекста; вид вывода без
/// контекста — как был.
pub fn with_note(agent: Agent, event: &str, out: Output, note: &str) -> Output {
    match super::session_start::add_note(agent, event, out, note) {
        Ok(out) | Err(out) => out,
    }
}
