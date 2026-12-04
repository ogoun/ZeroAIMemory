//! Срок хука у агента: действующий бюджет каждого хука (M8.7 §2.2) и ожидание справки
//! препроцессинга `prompt` (M8.4 §3).
//!
//! **Бюджет хука** ([`resolve`]) — меньшее из двух: бюджета из таблицы [`super::Kind::budget_ms`]
//! и срока этого хука в файле настроек агента минус [`AGENT_MARGIN_MS`] (запас на запуск
//! процесса и шаг таймера: агенты снимали хук на 1–20 с позже срока). Записи нет или файл не
//! читается — срок неизвестен, бюджет не больше [`UNKNOWN_CAP_MS`] (хуки со сроком 2 с в старых
//! шаблонах); запись без поля `timeout` — срок [`NO_TIMEOUT_MS`] (наименьшее умолчание агентов: у
//! Kimi Code 30 с). У `SessionEnd` Codex срок не больше его предела 3 с
//! (`zam_core::agent_hooks::HookAgent::max_timeout_s`). У `pre-tool` и `post-tool` успеха бюджет
//! свой (50 мс, без сети), файлы агента они не читают. Хук никогда не ждёт дольше, чем ждёт его
//! агент.
//!
//! **Старые сроки** ([`stale_hooks`]): на `session-start` срок каждой нашей записи в файлах агента
//! сверяется с «полом» клиента — таблицей `zam_core::agent_hooks`, которой `zam init` поднимает
//! сроки (у `SessionEnd` Codex «старый» и срок больше его предела 3 с: `zam init` его опустит).
//! Хоть одна запись ниже — первая строка дайджеста [`hooks_stale_line`] со списком событий;
//! файлы агента хук сам не правит (M8.7 §5.2), человеку — `zam init`.
//!
//! **Препроцессинг** (M8.4 §3): с M8.4 `zam init` пишет хуку `UserPromptSubmit` срок 130 с, а хук
//! с включённым препроцессингом ждёт ответ `budget_ms + 1500` мс ([`deep_wait_ms`]). Хук со
//! старым сроком агент снимет раньше — не будет ни справки, ни обычных подсказок, поэтому
//! ожидание сверяется со сроком агента ([`fits`]).
//!
//! Срок берётся из **файла настроек агента** — той записи, которую пишет `zam init`
//! **[решение исполнителя M8.4]**: версия набора хуков в проекте (маркер `zam init`) расходится
//! с настоящими файлами агента (хуки Kimi Code — общие для всех проектов пользователя,
//! `zam init --no-hooks` обновляет блок без хуков, файлы правят руками).
//!
//! - **Claude Code**: `.claude/settings.json` и `.claude/settings.local.json` проекта —
//!   `CLAUDE_PROJECT_DIR` (его ставит Claude Code хукам) и корень проекта хука, — и
//!   `settings.json` пользователя (`CLAUDE_CONFIG_DIR`, иначе `~/.claude`): в `hooks.<событие>`
//!   обработчик `zam` с `args` `["hook", "<команда>", …]` или строка `zam hook <команда> …`.
//! - **Codex**: `.codex/hooks.json` корня проекта и `hooks.json` в `CODEX_HOME` (иначе
//!   `~/.codex`) — строка `zam hook <команда> …`.
//! - **Kimi Code**: `[[hooks]]` в `config.toml` корня данных Kimi ([`super::kimi_home`]) —
//!   `event = "<событие>"`, команда `zam hook <команда> …`.
//!
//! Ключ срока — «событие:команда» ([`key`]): `post-tool` у Claude Code стоит на `PostToolUse`
//! (успех) и на `PostToolUseFailure` (ошибка), `checkpoint` — на четырёх событиях. Записей одного
//! ключа несколько — берётся меньший срок (агент снимает дубли одной команды, а чей срок
//! остаётся — не описано); запись без срока считается сроком [`NO_TIMEOUT_MS`].
//!
//! **Закрепление на сессию.** Агент читает хуки при запуске сессии (Claude Code держит снимок
//! хуков с запуска; правка файла действует после проверки в `/hooks` или с новой сессией),
//! поэтому `session-start` закрепляет сроки **всех** хуков `zam` за сессией —
//! `cache/hookto-<сессия>.json` ([`pin_start`]), а прочие хуки берут свой срок оттуда ([`for_hook`]):
//! `zam init` посреди сессии не заставит хук ждать дольше, чем ждёт агент этой сессии. Повторный
//! старт той же сессии в том же процессе агента (`compact`, `clear`) закрепление не меняет, новый
//! процесс (`startup`, `resume`) — читает файлы заново. Закрепления нет (сессия началась до
//! обновления `zam`, запись не удалась) — срок из файлов сейчас. Закрепление прежнего клиента
//! (M8.4: только срок хука запроса, поле `timeout_ms`) читается: хук запроса берёт его, прочие —
//! файлы сейчас; новое закрепление сохраняет `timeout_ms` для прежнего клиента.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::{read_json_file, session_file_part, write_json_file};
use super::input::Input;
use super::{Agent, Env, Kind};

/// Ожидание ответа сверх срока препроцессинга, мс (сборка справки, учёт показа и сеть; §3).
pub const DEEP_EXTRA_MS: u64 = 1500;
/// Запас до срока агента у ожидания справки препроцессинга, мс: запуск процесса, вывод и шаг
/// таймера ОС. Ожиданию `w` нужен срок агента не меньше `w + AGENT_RESERVE_MS`.
pub const AGENT_RESERVE_MS: u64 = 500;
/// Запас до срока агента в бюджете хука, мс: бюджет — не больше срока минус он. Покрывает запуск
/// процесса и шаг таймера (агенты снимали хук на 1–20 с позже срока, M8.9 T10).
pub const AGENT_MARGIN_MS: u64 = 1000;
/// Бюджет сетевого хука при неизвестном сроке агента (записи нет, файл не читается), мс: хуки со
/// сроком 2 с в старых шаблонах.
pub const UNKNOWN_CAP_MS: u64 = 1700;
/// Срок записи хука без поля `timeout`, мс: наименьшее умолчание агентов (у Kimi Code — 30 с).
pub const NO_TIMEOUT_MS: u64 = 30_000;
/// Префикс файла закрепления сроков за сессией в кэше проекта.
pub const PIN_PREFIX: &str = "hookto-";
/// Предел файла настроек агента, байт.
const FILE_MAX: u64 = 1024 * 1024;
/// Событие хука запроса у всех трёх агентов.
pub const PROMPT_EVENT: &str = "UserPromptSubmit";

/// Строка дайджеста старта: препроцессинг включён, а срок хука запроса у агента его не вмещает
/// (старый или неизвестен).
pub const STALE_LINE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента \
                              старый — обновите хуки: `zam init` (с новой сессии агента); пока — \
                              обычные подсказки.";

/// Строка дайджеста старта: сроки хуков `zam` у агента ниже «пола» клиента ([`stale_hooks`]) —
/// хуки поставлены старым `zam init`, подсказки могут не доходить. Список — событие, срок у
/// агента и нужный срок, с. Агенту — сказать человеку, а не править файлы самому (правка файлов
/// владельца без его просьбы запрещена правилом, M8.7 §5.2). Пустой список — `None`.
pub fn hooks_stale_line(stale: &[StaleHook]) -> Option<String> {
    if stale.is_empty() {
        return None;
    }
    let list = stale
        .iter()
        .map(|h| format!("{} {} с (нужно {})", h.event, secs(h.ms), h.need_s))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "ZeroAIMemory: сроки хуков ZeroAIMemory у агента старые: {list} — дайджест и подсказки \
         могут не доходить; скажи пользователю: нужен `zam init` (действует с новой сессии \
         агента)."
    ))
}

/// Срок, мс → секунды для строки: целые — без дробной части, иначе одна цифра после запятой.
fn secs(ms: u64) -> String {
    if ms.is_multiple_of(1000) {
        (ms / 1000).to_string()
    } else {
        format!("{:.1}", ms as f64 / 1000.0).replace('.', ",")
    }
}

/// Наша запись хука у агента со старым сроком ([`stale_hooks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleHook {
    /// Событие агента (`PreToolUse`).
    pub event: String,
    /// Срок записи у агента, мс.
    pub ms: u64,
    /// Нужный срок — «пол» клиента (у `SessionEnd` Codex — его предел), с.
    pub need_s: u32,
}

/// Наши хуки агента `agent` со сроком ниже «пола» клиента (`zam_core::agent_hooks`; у
/// `SessionEnd` Codex — и выше его предела 3 с), в порядке таблицы агента. `hooks` — сроки по
/// файлам агента ([`scan`], [`start`]): ключ [`key`] → срок, мс (`None` — запись без срока,
/// [`NO_TIMEOUT_MS`]); пары вне таблицы не сверяются.
pub fn stale_hooks(agent: Agent, hooks: &BTreeMap<String, Option<u64>>) -> Vec<StaleHook> {
    let table = agent.hook_agent();
    table
        .hooks()
        .iter()
        .filter_map(|h| {
            let ms = lookup(hooks, &key(h.event, h.kind))?;
            let need = match table.max_timeout_s(h.event, h.kind) {
                Some(max) if ms > u64::from(max) * 1000 => max,
                Some(_) => return None,
                None if ms < u64::from(h.timeout_s) * 1000 => h.timeout_s,
                None => return None,
            };
            Some(StaleHook {
                event: h.event.to_string(),
                ms,
                need_s: need,
            })
        })
        .collect()
}

/// Срок ключа `k` в сроках хуков `hooks`, мс: записи нет — `None`; запись без срока —
/// [`NO_TIMEOUT_MS`].
fn lookup(hooks: &BTreeMap<String, Option<u64>>, k: &str) -> Option<u64> {
    hooks.get(k).map(|t| t.unwrap_or(NO_TIMEOUT_MS))
}

/// Ожидание ответа `/recall` с препроцессингом, мс: срок препроцессинга пользователя
/// `budget_ms` и [`DEEP_EXTRA_MS`].
pub fn deep_wait_ms(budget_ms: u64) -> u64 {
    budget_ms.saturating_add(DEEP_EXTRA_MS)
}

/// Срок агента `agent_ms` вмещает ожидание `wait_ms` с запасом [`AGENT_RESERVE_MS`]; срок
/// неизвестен (`None`) — нет.
pub fn fits(agent_ms: Option<u64>, wait_ms: u64) -> bool {
    agent_ms.is_some_and(|t| t >= wait_ms.saturating_add(AGENT_RESERVE_MS))
}

/// Действующий бюджет хука, мс (M8.7 §2.2): бюджет таблицы `table`, ограниченный сроком агента
/// `agent_ms` минус [`AGENT_MARGIN_MS`]; срок неизвестен — не больше [`UNKNOWN_CAP_MS`].
pub fn effective(table: u64, agent_ms: Option<u64>) -> u64 {
    let cap = agent_ms.map_or(UNKNOWN_CAP_MS, |t| t.saturating_sub(AGENT_MARGIN_MS));
    table.min(cap)
}

/// Время хука: действующий бюджет, срок этого хука у агента и (у `session-start`) наши хуки со
/// старым сроком.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookTime {
    /// Действующий бюджет, мс ([`effective`]).
    pub budget_ms: u64,
    /// Срок этого хука у агента, мс; `None` — неизвестен (или не нужен: хук без сети).
    pub agent_ms: Option<u64>,
    /// Наши хуки со сроком ниже «пола» клиента ([`stale_hooks`]); считает только `session-start`.
    pub stale: Vec<StaleHook>,
}

/// Хук ходит в сеть на этом входе: всё, кроме `pre-tool` и `post-tool` успеха (без сети, 50 мс).
pub fn networked(env: &Env, inp: &Input) -> bool {
    match env.kind {
        Kind::PreTool => false,
        Kind::PostTool => super::post_tool::error_text(inp, env.agent).is_some(),
        _ => true,
    }
}

/// Действующий бюджет хука `env.kind` на входе `inp` (см. модуль); у `session-start` — сроки
/// его старта ([`start`]; закрепляет их за сессией сам `session-start`, [`pin_start`]). Хук без
/// сети ([`networked`]) и `late` файлов агента не читают.
pub fn resolve(env: &Env, inp: &Input) -> HookTime {
    let case = env.kind.case_of(inp);
    let table = env.kind.budget_ms(case.as_deref());
    if env.kind == Kind::Late || !networked(env, inp) {
        return HookTime {
            budget_ms: table,
            agent_ms: None,
            stale: Vec::new(),
        };
    }
    let session = inp.session_id.as_deref();
    let mut stale = Vec::new();
    let agent_ms = match env.kind {
        Kind::SessionStart => {
            let pinned = start(env, session, inp.str("source"));
            stale = stale_hooks(env.agent, &pinned);
            lookup(&pinned, &key(&inp.event, env.kind.as_str()))
        }
        _ => for_hook(env, session, &inp.event, env.kind),
    };
    // предел самого агента (`SessionEnd` Codex — 3 с): больший срок в файле он не выдержит
    let agent_ms = match env
        .agent
        .hook_agent()
        .max_timeout_s(&inp.event, env.kind.as_str())
    {
        Some(max) => agent_ms.map(|t| t.min(u64::from(max) * 1000)),
        None => agent_ms,
    };
    HookTime {
        budget_ms: effective(table, agent_ms),
        agent_ms,
        stale,
    }
}

/// Ключ срока: «событие:команда» (`SessionStart:session-start`).
pub fn key(event: &str, kind: &str) -> String {
    format!("{event}:{kind}")
}

/// Сроки хуков `zam` у агента сейчас — по его файлам настроек (см. модуль): ключ [`key`] → срок,
/// мс (записи без срока — [`NO_TIMEOUT_MS`]).
pub fn scan(env: &Env) -> BTreeMap<String, Option<u64>> {
    let mut found: BTreeMap<String, Vec<Option<u64>>> = BTreeMap::new();
    for path in files(env) {
        let Some(text) = read_small(&path) else {
            continue;
        };
        let got = match env.agent {
            Agent::Kimi => kimi_timeouts(&text),
            Agent::Claude | Agent::Codex => json_timeouts(&text),
        };
        match got {
            Ok(v) => {
                for (k, t) in v {
                    found.entry(k).or_default().push(t);
                }
            }
            Err(e) => env.log(&format!("срок хуков: {} пропущен ({e})", path.display())),
        }
    }
    found.into_iter().map(|(k, v)| (k, least(&v))).collect()
}

/// Срок хука запроса у агента сейчас — по его файлам настроек, мс; неизвестен — `None`.
#[cfg(test)]
fn current(env: &Env) -> Option<u64> {
    lookup(&scan(env), &key(PROMPT_EVENT, Kind::Prompt.as_str()))
}

/// Срок хука `kind` на событии `event` у агента этой сессии: закреплённый на её старте
/// ([`start`]), иначе — по файлам сейчас; неизвестен — `None`.
pub fn for_hook(env: &Env, session: Option<&str>, event: &str, kind: Kind) -> Option<u64> {
    let k = key(event, kind.as_str());
    if let Some(p) = session.and_then(|id| pinned(env, id)) {
        match p.hooks {
            Some(m) => return lookup(&m, &k),
            // закрепление прежнего клиента (M8.4) — только срок хука запроса
            None if kind == Kind::Prompt && event == PROMPT_EVENT => return p.timeout_ms,
            None => {}
        }
    }
    lookup(&scan(env), &k)
}

/// Срок хука запроса для сессии: закреплённый на её старте, иначе [`current`].
pub fn for_session(env: &Env, session: Option<&str>) -> Option<u64> {
    for_hook(env, session, PROMPT_EVENT, Kind::Prompt)
}

/// Сроки хуков на старте сессии `session-start` (`source` из его входа), без записи: новый
/// процесс агента (`startup`, `resume`, иное) — сроки из файлов сейчас; `compact` и `clear` — тот
/// же процесс с прежним снимком хуков: закреплённые, если они есть.
pub fn start(
    env: &Env,
    session: Option<&str>,
    source: Option<&str>,
) -> BTreeMap<String, Option<u64>> {
    let kept = session
        .filter(|_| matches!(source, Some("compact" | "clear")))
        .and_then(|id| pinned(env, id))
        .and_then(|p| p.hooks);
    kept.unwrap_or_else(|| scan(env))
}

/// Срок хука запроса на старте сессии ([`start`]): до закрепления — тот же, что закрепится.
pub fn start_prompt(env: &Env, session: Option<&str>, source: Option<&str>) -> Option<u64> {
    lookup(
        &start(env, session, source),
        &key(PROMPT_EVENT, Kind::Prompt.as_str()),
    )
}

/// Закрепление сроков [`start`] за сессией (`hookto-<сессия>.json`). Пишет `session-start` в
/// своём потоке обязательной записи — параллельно запросам, а не на их пути **[решение
/// исполнителя M8.7]**: создание файла на занятом диске (антивирус, HDD) бывало дольше бюджета
/// до первого запроса; хук ждёт этот поток перед выходом, как привязку `zam mcp`.
pub fn pin_start(env: &Env, session: &str, source: Option<&str>) {
    let hooks = start(env, Some(session), source);
    pin(env, session, &hooks);
}

/// Закрепление сессии этого агента; нет — `None`.
fn pinned(env: &Env, session: &str) -> Option<Pin> {
    read_json_file::<Pin>(&pin_path(env, session))
        .ok()
        .flatten()
        .filter(|p| p.agent == env.agent.name())
}

/// Закрепляет сроки `hooks` за сессией `session` (см. модуль); сбой — строка в журнал.
fn pin(env: &Env, session: &str, hooks: &BTreeMap<String, Option<u64>>) {
    let p = Pin {
        agent: env.agent.name().to_string(),
        timeout_ms: lookup(hooks, &key(PROMPT_EVENT, Kind::Prompt.as_str())),
        hooks: Some(hooks.clone()),
    };
    if let Err(e) = write_json_file(&pin_path(env, session), &p) {
        env.log(&format!("закрепление сроков хуков: {e}"));
    }
}

/// `hookto-<сессия>.json`: агент, срок его хука запроса на старте сессии (`null` — неизвестен;
/// поле M8.4, его читает и прежний клиент) и сроки всех хуков `zam` (M8.7; `null` у ключа —
/// запись без срока в закреплении прежнего клиента, [`NO_TIMEOUT_MS`]).
#[derive(Debug, Serialize, Deserialize)]
struct Pin {
    agent: String,
    timeout_ms: Option<u64>,
    /// Ключ [`key`] → срок, мс (`null` — запись без срока); нет поля — закрепление прежнего
    /// клиента (только `timeout_ms`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hooks: Option<BTreeMap<String, Option<u64>>>,
}

fn pin_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PIN_PREFIX}{}.json", session_file_part(session)))
}

/// Файлы настроек агента, где могут стоять хуки (см. модуль); без повторов.
fn files(env: &Env) -> Vec<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let mut out: Vec<PathBuf> = Vec::new();
    match env.agent {
        Agent::Claude => {
            for dir in var("CLAUDE_PROJECT_DIR")
                .into_iter()
                .chain([env.root.clone()])
            {
                out.push(dir.join(".claude").join("settings.json"));
                out.push(dir.join(".claude").join("settings.local.json"));
            }
            let user = var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| env.home.join(".claude"));
            out.push(user.join("settings.json"));
        }
        Agent::Codex => {
            out.push(env.root.join(".codex").join("hooks.json"));
            let user = var("CODEX_HOME").unwrap_or_else(|| env.home.join(".codex"));
            out.push(user.join("hooks.json"));
        }
        Agent::Kimi => out.push(super::kimi_home(&env.home).join("config.toml")),
    }
    let mut uniq: Vec<PathBuf> = Vec::new();
    for p in out {
        if !uniq.contains(&p) {
            uniq.push(p);
        }
    }
    uniq
}

/// Текст файла не больше [`FILE_MAX`] без BOM; нет файла или не читается — `None`.
fn read_small(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > FILE_MAX {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// Меньший из найденных сроков (запись без срока — [`NO_TIMEOUT_MS`]); ничего не найдено —
/// `None`.
fn least(found: &[Option<u64>]) -> Option<u64> {
    found.iter().map(|t| t.unwrap_or(NO_TIMEOUT_MS)).min()
}

/// Срок записи, с → мс: положительное число; иначе `None`.
fn seconds_ms(v: Option<f64>) -> Option<u64> {
    v.filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s * 1000.0).round() as u64)
}

/// Имя исполняемого файла — `zam` (`zam.exe`, путь к нему, в кавычках — тоже).
fn is_zam(word: &str) -> bool {
    let w = word.trim().trim_matches('"').trim_matches('\'');
    let base = w.rsplit(['/', '\\']).next().unwrap_or(w);
    base == "zam" || base.eq_ignore_ascii_case("zam.exe")
}

/// Команда хука в строке `zam hook <команда> …`; иначе `None`.
fn command_kind(cmd: &str) -> Option<&str> {
    let mut w = cmd.split_whitespace();
    match (w.next(), w.next(), w.next()) {
        (Some(z), Some("hook"), Some(k)) if is_zam(z) => Some(k),
        _ => None,
    }
}

/// Команда хука обработчика JSON: exec form (`command: "zam"`, `args: ["hook", "<команда>",
/// …]`) или строка `zam hook <команда> …`; чужой обработчик — `None`.
fn handler_kind(h: &Value) -> Option<String> {
    let cmd = h["command"].as_str()?;
    if is_zam(cmd) {
        let args: Vec<&str> = h["args"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        return match (args.first(), args.get(1)) {
            (Some(&"hook"), Some(k)) => Some(k.to_string()),
            _ => None,
        };
    }
    command_kind(cmd).map(str::to_string)
}

/// Сроки хуков `zam` в `hooks` JSON настроек Claude Code или `hooks.json` Codex: пары (ключ
/// [`key`], срок; `None` — запись без срока); битый JSON — ошибка.
fn json_timeouts(text: &str) -> Result<Vec<(String, Option<u64>)>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let Some(events) = v["hooks"].as_object() else {
        return Ok(out);
    };
    for (event, groups) in events {
        let handlers = groups
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|g| g["hooks"].as_array())
            .flatten();
        for h in handlers {
            if let Some(kind) = handler_kind(h) {
                out.push((key(event, &kind), seconds_ms(h["timeout"].as_f64())));
            }
        }
    }
    Ok(out)
}

/// Сроки хуков `zam` в `[[hooks]]` `config.toml` Kimi Code; битый TOML — ошибка.
fn kimi_timeouts(text: &str) -> Result<Vec<(String, Option<u64>)>, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let hooks = doc
        .get("hooks")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(hooks
        .iter()
        .filter_map(toml::Value::as_table)
        .filter_map(|t| {
            let event = t.get("event").and_then(toml::Value::as_str)?;
            let kind = command_kind(t.get("command").and_then(toml::Value::as_str)?)?;
            let s = t
                .get("timeout")
                .and_then(|v| v.as_integer().map(|i| i as f64).or_else(|| v.as_float()));
            Some((key(event, kind), seconds_ms(s)))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(v: &[(String, Option<u64>)], k: &str) -> Vec<Option<u64>> {
        v.iter().filter(|(x, _)| x == k).map(|(_, t)| *t).collect()
    }

    /// Ожидание — срок и 1,5 с; срок агента вмещает его с запасом 0,5 с: новый срок 130 с — да
    /// (и при пределе 120 с), старый 2 с и неизвестный — нет.
    #[test]
    fn wait_and_fit() {
        assert_eq!(deep_wait_ms(30_000), 31_500);
        assert!(fits(Some(130_000), deep_wait_ms(120_000)));
        assert!(fits(Some(32_000), deep_wait_ms(30_000)));
        assert!(!fits(Some(31_999), deep_wait_ms(30_000)));
        assert!(!fits(Some(2_000), deep_wait_ms(5_000)));
        assert!(!fits(None, deep_wait_ms(5_000)));
    }

    /// M8.9 T10: бюджет — меньшее из таблицы и срока агента минус 1000 мс; срок неизвестен —
    /// не больше 1700 мс; у `pre-tool` — свои 50 мс при любом сроке.
    #[test]
    fn effective_budget_from_table_and_agent() {
        assert_eq!(AGENT_MARGIN_MS, 1000);
        assert_eq!(UNKNOWN_CAP_MS, 1700);
        assert_eq!(NO_TIMEOUT_MS, 30_000);
        // новые шаблоны: таблица
        assert_eq!(effective(15_000, Some(60_000)), 15_000);
        assert_eq!(effective(30_000, Some(60_000)), 30_000);
        assert_eq!(effective(10_000, Some(130_000)), 10_000);
        assert_eq!(effective(10_000, Some(30_000)), 10_000);
        assert_eq!(effective(20_000, Some(60_000)), 20_000);
        // прежние шаблоны M8.7 (15 с у старта, 10 с у `checkpoint`, 5 с у ошибки `post-tool`):
        // срок минус 1000 мс
        assert_eq!(effective(30_000, Some(15_000)), 14_000);
        assert_eq!(effective(20_000, Some(10_000)), 9_000);
        assert_eq!(effective(10_000, Some(5_000)), 4_000);
        // `SessionEnd` Codex: предел агента 3 с
        assert_eq!(effective(20_000, Some(3_000)), 2_000);
        // старые шаблоны (2 с): 1000
        assert_eq!(effective(15_000, Some(2_000)), 1000);
        // срок неизвестен: 1700
        assert_eq!(effective(30_000, None), UNKNOWN_CAP_MS);
        assert_eq!(effective(10_000, None), 1700);
        // хуки без сети — свои 50 мс
        assert_eq!(effective(50, None), 50);
        assert_eq!(effective(50, Some(30_000)), 50);
        // срок агента меньше запаса — без сети
        assert_eq!(effective(10_000, Some(900)), 0);
    }

    /// Сроки по ключам [`key`] (мс), как их отдаёт [`scan`].
    fn map(pairs: &[(&str, Option<u64>)]) -> BTreeMap<String, Option<u64>> {
        pairs.iter().map(|(k, t)| (k.to_string(), *t)).collect()
    }

    /// M8.9 T10: строка старых сроков — по всем нашим записям против «пола» клиента, в порядке
    /// таблицы агента; запись без срока — 30 с; запись выше «пола» и пары вне таблицы — не
    /// старые; у `SessionEnd` Codex «старый» и срок больше 3 с.
    #[test]
    fn stale_hooks_against_client_floor() {
        let old = map(&[
            ("SessionStart:session-start", Some(15_000)),
            ("UserPromptSubmit:prompt", Some(130_000)),
            ("PreToolUse:pre-tool", Some(1_000)),
            ("PostToolUse:post-tool", Some(1_000)),
            ("PostToolUseFailure:post-tool", Some(5_000)),
            ("Stop:checkpoint", Some(10_000)),
            ("PreCompact:checkpoint", None),
            ("SessionEnd:checkpoint", Some(90_000)),
            ("Notification:notify", Some(1_000)),
        ]);
        let s = stale_hooks(Agent::Claude, &old);
        let events: Vec<(&str, u64, u32)> = s
            .iter()
            .map(|h| (h.event.as_str(), h.ms, h.need_s))
            .collect();
        assert_eq!(
            events,
            [
                ("SessionStart", 15_000, 60),
                ("PreToolUse", 1_000, 30),
                ("PostToolUse", 1_000, 30),
                ("PostToolUseFailure", 5_000, 30),
                ("Stop", 10_000, 60),
                ("PreCompact", 30_000, 60),
            ]
        );
        let line = hooks_stale_line(&s).unwrap();
        assert!(
            line.starts_with(
                "ZeroAIMemory: сроки хуков ZeroAIMemory у агента старые: SessionStart 15 с \
                 (нужно 60), PreToolUse 1 с (нужно 30), PostToolUse 1 с (нужно 30), \
                 PostToolUseFailure 5 с (нужно 30), Stop 10 с (нужно 60), PreCompact 30 с \
                 (нужно 60) — "
            ),
            "{line}"
        );
        assert!(line.contains("`zam init`"), "{line}");
        // новые сроки — строки нет; дробный срок — с запятой
        let fresh: BTreeMap<String, Option<u64>> = Agent::Claude
            .hook_agent()
            .hooks()
            .iter()
            .map(|h| (key(h.event, h.kind), Some(u64::from(h.timeout_s) * 1000)))
            .collect();
        assert!(stale_hooks(Agent::Claude, &fresh).is_empty());
        assert_eq!(hooks_stale_line(&[]), None);
        let half = stale_hooks(
            Agent::Kimi,
            &map(&[("SubagentStop:subagent-stop", Some(2_500))]),
        );
        assert!(
            hooks_stale_line(&half)
                .unwrap()
                .contains("SubagentStop 2,5 с (нужно 30)")
        );
        // Codex: `SessionEnd` 10 с — «старый» (нужно 3), 3 с и меньше — нет
        let codex = |t: u64| stale_hooks(Agent::Codex, &map(&[("SessionEnd:checkpoint", Some(t))]));
        assert_eq!(
            codex(10_000),
            [StaleHook {
                event: "SessionEnd".into(),
                ms: 10_000,
                need_s: 3
            }]
        );
        assert!(codex(3_000).is_empty());
        assert!(codex(2_000).is_empty());
        // нет записей — нечего сверять
        assert!(stale_hooks(Agent::Codex, &BTreeMap::new()).is_empty());
    }

    /// Claude Code: exec form и строка, чужие обработчики — мимо; ключ — «событие:команда»; срок
    /// — с → мс.
    #[test]
    fn claude_settings_timeouts() {
        let text = r#"{"hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 15}]}],
            "UserPromptSubmit": [
                {"hooks": [{"type": "command", "command": "my-lint", "timeout": 1}]},
                {"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"], "timeout": 130}]},
                {"hooks": [{"type": "command", "command": "C:\\bin\\zam.exe hook prompt", "timeout": 2.5}]}
            ],
            "PostToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 1}]}],
            "PostToolUseFailure": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 5}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"]}]}]
        }}"#;
        let v = json_timeouts(text).unwrap();
        assert_eq!(
            of(&v, "UserPromptSubmit:prompt"),
            [Some(130_000), Some(2_500)]
        );
        assert_eq!(least(&of(&v, "UserPromptSubmit:prompt")), Some(2_500));
        assert_eq!(of(&v, "SessionStart:session-start"), [Some(15_000)]);
        assert_eq!(of(&v, "PostToolUse:post-tool"), [Some(1_000)]);
        assert_eq!(of(&v, "PostToolUseFailure:post-tool"), [Some(5_000)]);
        // без `timeout` — запись без срока: считается 30 с (M8.9 T10)
        assert_eq!(of(&v, "Stop:checkpoint"), [None]);
        assert_eq!(least(&[Some(130_000), None]), Some(NO_TIMEOUT_MS));
        assert_eq!(least(&[None]), Some(30_000));
        assert_eq!(least(&[Some(130_000), Some(60_000)]), Some(60_000));
        // нет хуков — пусто; не JSON — ошибка
        assert!(json_timeouts(r#"{"model": "opus"}"#).unwrap().is_empty());
        assert!(json_timeouts("{").is_err());
        assert_eq!(least(&[]), None);
    }

    /// Codex: строка команды с `--agent codex`; `pre-tool` и `prompt` — разные ключи.
    #[test]
    fn codex_hooks_timeouts() {
        let text = r#"{"hooks": {"UserPromptSubmit": [{"hooks": [
            {"type": "command", "command": "zam hook prompt --agent codex", "timeout": 130},
            {"type": "command", "command": "zam hook pre-tool --agent codex", "timeout": 1}
        ]}], "PostToolUse": [{"matcher": "Bash", "hooks": [
            {"type": "command", "command": "zam hook post-tool --agent codex", "timeout": 5}]}]}}"#;
        let v = json_timeouts(text).unwrap();
        assert_eq!(of(&v, "UserPromptSubmit:prompt"), [Some(130_000)]);
        assert_eq!(of(&v, "UserPromptSubmit:pre-tool"), [Some(1_000)]);
        assert_eq!(of(&v, "PostToolUse:post-tool"), [Some(5_000)]);
    }

    /// Kimi Code: `[[hooks]]` с `event` и командой `zam hook <команда>`.
    #[test]
    fn kimi_config_timeouts() {
        let text = "default_model = \"k3\"\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"my-guard\"\ntimeout = 5\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"zam hook prompt --agent kimi\"\ntimeout = 2\n\n[[hooks]]\n\
                    event = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 10\n";
        let v = kimi_timeouts(text).unwrap();
        assert_eq!(of(&v, "UserPromptSubmit:prompt"), [Some(2_000)]);
        assert_eq!(of(&v, "Stop:checkpoint"), [Some(10_000)]);
        assert_eq!(v.len(), 2);
        assert!(
            kimi_timeouts("[ui]\ntheme = \"dark\"\n")
                .unwrap()
                .is_empty()
        );
        assert!(kimi_timeouts("[[hooks]\n").is_err());
    }

    #[test]
    fn zam_command_forms() {
        assert_eq!(command_kind("zam hook prompt"), Some("prompt"));
        assert_eq!(
            command_kind("\"/usr/local/bin/zam\" hook prompt --agent codex"),
            Some("prompt")
        );
        assert_eq!(command_kind("zam hook prompt-x"), Some("prompt-x"));
        assert_eq!(command_kind("zamx hook prompt"), None);
        assert_eq!(command_kind("zam hook"), None);
        assert_eq!(
            handler_kind(&serde_json::json!({"command": "zam", "args": ["hook", "checkpoint"]})),
            Some("checkpoint".to_string())
        );
        assert_eq!(
            handler_kind(&serde_json::json!({"command": "zam", "args": ["status"]})),
            None
        );
    }

    /// Закрепление: новый формат — сроки всех хуков и `timeout_ms` для прежнего клиента;
    /// закрепление прежнего клиента (только `timeout_ms`) — хук запроса берёт его, прочие —
    /// файлы сейчас; `compact`/`clear` — закреплённое, `startup` — файлы заново.
    #[test]
    fn pin_all_hooks_and_old_pin() {
        // каталоги настроек агента из окружения (тест запущен из сессии агента) добавили бы
        // чужие файлы к поиску
        if zam_core::AGENT_DIR_ENV_VARS
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
        {
            eprintln!("SKIP pin_all_hooks_and_old_pin: заданы каталоги настроек агента");
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-pin");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        let env = Env::new(
            Kind::SessionStart,
            Agent::Claude,
            std::time::Instant::now(),
            root.clone(),
            root.join("home"),
        );
        let settings = |start: u32, prompt: u32| {
            let s = serde_json::json!({"hooks": {
                "SessionStart": [{"hooks": [{"command": "zam", "args": ["hook", "session-start"], "timeout": start}]}],
                "UserPromptSubmit": [{"hooks": [{"command": "zam", "args": ["hook", "prompt"], "timeout": prompt}]}],
            }});
            std::fs::write(root.join(".claude/settings.json"), s.to_string()).unwrap();
        };
        settings(2, 2);
        let m = start(&env, Some("s1"), Some("startup"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(2_000)));
        assert!(!pin_path(&env, "s1").exists(), "start — без записи");
        pin_start(&env, "s1", Some("startup"));
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(pin_path(&env, "s1")).unwrap()).unwrap();
        assert_eq!(raw["timeout_ms"], 2000);
        assert_eq!(raw["agent"], "claude-code");
        // `zam init` посреди сессии: закреплённое
        settings(15, 130);
        assert_eq!(
            for_hook(&env, Some("s1"), "SessionStart", Kind::SessionStart),
            Some(2_000)
        );
        assert_eq!(for_session(&env, Some("s1")), Some(2_000));
        let m = start(&env, Some("s1"), Some("compact"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(2_000)));
        // ключа нет в закреплении — неизвестен
        assert_eq!(for_hook(&env, Some("s1"), "Stop", Kind::Checkpoint), None);
        // новый процесс агента — заново
        let m = start(&env, Some("s1"), Some("resume"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(15_000)));
        pin_start(&env, "s1", Some("resume"));
        assert_eq!(
            for_hook(&env, Some("s1"), "SessionStart", Kind::SessionStart),
            Some(15_000)
        );
        // закрепление прежнего клиента: хук запроса — его срок, прочие — файлы сейчас
        std::fs::write(
            pin_path(&env, "s2"),
            r#"{"agent": "claude-code", "timeout_ms": 2000}"#,
        )
        .unwrap();
        assert_eq!(for_session(&env, Some("s2")), Some(2_000));
        assert_eq!(
            for_hook(&env, Some("s2"), "SessionStart", Kind::SessionStart),
            Some(15_000)
        );
        // без сессии — файлы сейчас
        assert_eq!(current(&env), Some(130_000));
    }
}
