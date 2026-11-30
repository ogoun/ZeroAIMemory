//! Срок хука запроса у агента (M8.4 §3): ждать ли хуку `prompt` справку препроцессинга.
//!
//! С M8.4 `zam init` пишет хуку `UserPromptSubmit` срок 130 с (раньше — 2 с), а хук с включённым
//! препроцессингом ждёт ответ `budget_ms + 1500` мс ([`deep_wait_ms`]). Хук со старым сроком
//! агент снимет раньше — не будет ни справки, ни обычных подсказок. Поэтому хук сверяет своё
//! ожидание со **сроком из файла настроек агента** — той записью, которую пишет `zam init`
//! ([`current`]) **[решение исполнителя M8.4]**: версия набора хуков в проекте (маркер
//! `zam init`) расходится с настоящими файлами агента (хуки Kimi Code — общие для всех проектов
//! пользователя, `zam init --no-hooks` обновляет блок без хуков, файлы правят руками), а флаг
//! версии в самой команде хука старый `zam` не разберёт — и хук запроса замолчит совсем.
//!
//! - **Claude Code**: `.claude/settings.json` и `.claude/settings.local.json` проекта —
//!   `CLAUDE_PROJECT_DIR` (его ставит Claude Code хукам) и корень проекта хука, — и
//!   `settings.json` пользователя (`CLAUDE_CONFIG_DIR`, иначе `~/.claude`): в
//!   `hooks.UserPromptSubmit` обработчик `zam` с `args` `["hook", "prompt", …]` или строка
//!   `zam hook prompt …`.
//! - **Codex**: `.codex/hooks.json` корня проекта и `hooks.json` в `CODEX_HOME` (иначе
//!   `~/.codex`) — строка `zam hook prompt …`.
//! - **Kimi Code**: `[[hooks]]` в `config.toml` корня данных Kimi ([`super::kimi_home`]) —
//!   `event = "UserPromptSubmit"`, команда `zam hook prompt …`.
//!
//! Записей несколько — берётся меньший срок (агент снимает дубли одной команды, а чей срок
//! остаётся — не описано). Запись без `timeout` (умолчание агента неизвестно), записи нет или
//! файл не читается — срок неизвестен: препроцессинга нет, как при старом сроке. Ошибка в эту
//! сторону безопасна — обычные подсказки и строка дайджеста [`STALE_LINE`] «обновите хуки».
//!
//! **Закрепление на сессию.** Агент читает хуки при запуске сессии (Claude Code держит снимок
//! хуков с запуска; правка файла действует после проверки в `/hooks` или с новой сессией),
//! поэтому `session-start` при включённом препроцессинге закрепляет найденный срок за сессией —
//! `cache/hookto-<сессия>.json` ([`start`]), а `prompt` берёт его ([`for_session`]): `zam init`
//! посреди сессии не заставит хук ждать дольше, чем ждёт агент этой сессии. Повторный старт
//! той же сессии в том же процессе агента (`compact`, `clear`) закрепление не меняет, новый
//! процесс (`startup`, `resume`) — читает файлы заново. Закрепления нет (сессия началась до
//! обновления `zam`, запись не удалась) — срок из файлов сейчас.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::{read_json_file, session_file_part, write_json_file};
use super::{Agent, Env};

/// Ожидание ответа сверх срока препроцессинга, мс (сборка справки, учёт показа и сеть; §3).
pub const DEEP_EXTRA_MS: u64 = 1500;
/// Запас до срока агента, мс: запуск процесса, вывод и шаг таймера ОС. Ожиданию `w` нужен срок
/// агента не меньше `w + AGENT_RESERVE_MS`; старому сроку 2 с — ожидание не дольше 1,5 с.
pub const AGENT_RESERVE_MS: u64 = 500;
/// Префикс файла закрепления срока за сессией в кэше проекта.
pub const PIN_PREFIX: &str = "hookto-";
/// Предел файла настроек агента, байт.
const FILE_MAX: u64 = 1024 * 1024;
/// Событие хука запроса у всех трёх агентов.
const EVENT: &str = "UserPromptSubmit";

/// Строка дайджеста старта: препроцессинг включён, а срок хука запроса у агента его не вмещает
/// (старый или неизвестен).
pub const STALE_LINE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента \
                              старый — обновите хуки: `zam init` (с новой сессии агента); пока — \
                              обычные подсказки.";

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

/// Срок хука запроса у агента сейчас — по его файлам настроек (см. модуль), мс; неизвестен —
/// `None`.
pub fn current(env: &Env) -> Option<u64> {
    let mut found: Vec<Option<u64>> = Vec::new();
    for path in files(env) {
        let Some(text) = read_small(&path) else {
            continue;
        };
        let got = match env.agent {
            Agent::Kimi => kimi_timeouts(&text),
            Agent::Claude | Agent::Codex => json_timeouts(&text),
        };
        match got {
            Ok(v) => found.extend(v),
            Err(e) => env.log(&format!(
                "срок хука запроса: {} пропущен ({e})",
                path.display()
            )),
        }
    }
    least(&found)
}

/// Срок для сессии: закреплённый на её старте ([`start`]), иначе [`current`].
pub fn for_session(env: &Env, session: Option<&str>) -> Option<u64> {
    session
        .and_then(|id| pinned(env, id))
        .unwrap_or_else(|| current(env))
}

/// Срок на старте сессии `session-start` (`source` из его входа) и его закрепление за сессией:
/// новый процесс агента (`startup`, `resume`, иное) — срок из файлов сейчас; `compact` и
/// `clear` — тот же процесс с прежним снимком хуков: закреплённый, если он есть.
pub fn start(env: &Env, session: Option<&str>, source: Option<&str>) -> Option<u64> {
    let kept = session
        .filter(|_| matches!(source, Some("compact" | "clear")))
        .and_then(|id| pinned(env, id));
    let ms = kept.unwrap_or_else(|| current(env));
    if let Some(id) = session {
        pin(env, id, ms);
    }
    ms
}

/// Закреплённый за сессией срок этого агента (`Some(None)` — закреплён «неизвестен»); нет
/// закрепления — `None`.
fn pinned(env: &Env, session: &str) -> Option<Option<u64>> {
    read_json_file::<Pin>(&pin_path(env, session))
        .ok()
        .flatten()
        .filter(|p| p.agent == env.agent.name())
        .map(|p| p.timeout_ms)
}

/// Закрепляет срок `ms` хука запроса за сессией `session` (см. модуль); сбой — строка в журнал.
fn pin(env: &Env, session: &str, ms: Option<u64>) {
    let p = Pin {
        agent: env.agent.name().to_string(),
        timeout_ms: ms,
    };
    if let Err(e) = write_json_file(&pin_path(env, session), &p) {
        env.log(&format!("закрепление срока хука запроса: {e}"));
    }
}

/// `hookto-<сессия>.json`: агент и срок его хука запроса на старте сессии (`null` — неизвестен).
#[derive(Debug, Serialize, Deserialize)]
struct Pin {
    agent: String,
    timeout_ms: Option<u64>,
}

fn pin_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PIN_PREFIX}{}.json", session_file_part(session)))
}

/// Файлы настроек агента, где может стоять хук запроса (см. модуль); без повторов.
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

/// Меньший из найденных сроков; ничего не найдено или у записи нет срока — `None`.
fn least(found: &[Option<u64>]) -> Option<u64> {
    if found.is_empty() || found.iter().any(Option::is_none) {
        return None;
    }
    found.iter().flatten().copied().min()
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

/// Строка команды — `zam hook prompt …`.
fn is_prompt_command(cmd: &str) -> bool {
    let mut w = cmd.split_whitespace();
    matches!((w.next(), w.next(), w.next()), (Some(z), Some("hook"), Some("prompt")) if is_zam(z))
}

/// Обработчик JSON — наш хук запроса: exec form (`command: "zam"`, `args: ["hook", "prompt",
/// …]`) или строка `zam hook prompt …`.
fn is_prompt_handler(h: &Value) -> bool {
    let Some(cmd) = h["command"].as_str() else {
        return false;
    };
    if is_zam(cmd) {
        let args: Vec<&str> = h["args"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        return args.first() == Some(&"hook") && args.get(1) == Some(&"prompt");
    }
    is_prompt_command(cmd)
}

/// Сроки нашего хука запроса в `hooks.UserPromptSubmit` JSON настроек Claude Code или
/// `hooks.json` Codex (`None` — запись без срока); битый JSON — ошибка.
fn json_timeouts(text: &str) -> Result<Vec<Option<u64>>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let groups = v["hooks"][EVENT].as_array().cloned().unwrap_or_default();
    Ok(groups
        .iter()
        .filter_map(|g| g["hooks"].as_array())
        .flatten()
        .filter(|h| is_prompt_handler(h))
        .map(|h| seconds_ms(h["timeout"].as_f64()))
        .collect())
}

/// Сроки нашего хука запроса в `[[hooks]]` `config.toml` Kimi Code; битый TOML — ошибка.
fn kimi_timeouts(text: &str) -> Result<Vec<Option<u64>>, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let hooks = doc
        .get("hooks")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(hooks
        .iter()
        .filter_map(toml::Value::as_table)
        .filter(|t| t.get("event").and_then(toml::Value::as_str) == Some(EVENT))
        .filter(|t| {
            t.get("command")
                .and_then(toml::Value::as_str)
                .is_some_and(is_prompt_command)
        })
        .map(|t| {
            let s = t
                .get("timeout")
                .and_then(|v| v.as_integer().map(|i| i as f64).or_else(|| v.as_float()));
            seconds_ms(s)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Claude Code: exec form и строка, чужие обработчики и другие события — мимо; срок — с → мс.
    #[test]
    fn claude_settings_timeouts() {
        let text = r#"{"hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}],
            "UserPromptSubmit": [
                {"hooks": [{"type": "command", "command": "my-lint", "timeout": 1}]},
                {"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"], "timeout": 130}]},
                {"hooks": [{"type": "command", "command": "C:\\bin\\zam.exe hook prompt", "timeout": 2.5}]}
            ]
        }}"#;
        assert_eq!(json_timeouts(text).unwrap(), [Some(130_000), Some(2_500)]);
        assert_eq!(least(&json_timeouts(text).unwrap()), Some(2_500));
        // без `timeout` — срок неизвестен
        let bare = r#"{"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"]}]}]}}"#;
        assert_eq!(json_timeouts(bare).unwrap(), [None]);
        assert_eq!(least(&[Some(130_000), None]), None);
        // нет хуков — пусто; не JSON — ошибка
        assert!(json_timeouts(r#"{"model": "opus"}"#).unwrap().is_empty());
        assert!(json_timeouts("{").is_err());
        assert_eq!(least(&[]), None);
    }

    /// Codex: строка команды с `--agent codex`; `zam hook pre-tool` — не хук запроса.
    #[test]
    fn codex_hooks_timeouts() {
        let text = r#"{"hooks": {"UserPromptSubmit": [{"hooks": [
            {"type": "command", "command": "zam hook prompt --agent codex", "timeout": 130},
            {"type": "command", "command": "zam hook pre-tool --agent codex", "timeout": 1}
        ]}]}}"#;
        assert_eq!(json_timeouts(text).unwrap(), [Some(130_000)]);
    }

    /// Kimi Code: `[[hooks]]` с `event = "UserPromptSubmit"` и командой `zam hook prompt`.
    #[test]
    fn kimi_config_timeouts() {
        let text = "default_model = \"k3\"\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"my-guard\"\ntimeout = 5\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"zam hook prompt --agent kimi\"\ntimeout = 2\n\n[[hooks]]\n\
                    event = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 2\n";
        assert_eq!(kimi_timeouts(text).unwrap(), [Some(2_000)]);
        assert!(
            kimi_timeouts("[ui]\ntheme = \"dark\"\n")
                .unwrap()
                .is_empty()
        );
        assert!(kimi_timeouts("[[hooks]\n").is_err());
    }

    #[test]
    fn zam_command_forms() {
        assert!(is_prompt_command("zam hook prompt"));
        assert!(is_prompt_command(
            "\"/usr/local/bin/zam\" hook prompt --agent codex"
        ));
        assert!(!is_prompt_command("zam hook prompt-x"));
        assert!(!is_prompt_command("zamx hook prompt"));
        assert!(!is_prompt_command("zam hook"));
    }
}
