//! Ядро ZeroAIMemory: общие типы и логика.

pub mod agent_hooks;
pub mod dialogue;
pub mod fsx;
pub mod id;
pub mod link;
pub mod probe;
pub mod proxy;
pub mod shell;
pub mod snapshot;
pub mod solution;
pub mod space;
pub mod split;
pub mod target;
pub mod text;
pub mod time;
pub mod token;
pub mod toolpath;
pub mod version;

pub use id::{Id, ParseIdError};
pub use link::REPORT_LINK_SCHEMES;
pub use solution::SolutionGuid;
pub use target::{TargetKind, TargetRef};
pub use token::{NewToken, generate_token, hash_token, looks_like_token, mask_token};

/// Текущая версия блока инструкции агента ZeroAIMemory в CLAUDE.md/AGENTS.md (§14.2, §15.5;
/// v3 — M4.5 §11, v4 — M5.5: строка об отчётах, v5 — M5.6: карта кода и `путь#Тип::метод`,
/// v6 — M5.7: строка об идеях, четыре фразы — в протокол; v7 — M6 §13: `focus` в строке поиска,
/// «`certainty` меняй с `reason`» и «функция — `путь#Тип::метод`» — в протокол; v8 — M6.5 §8:
/// строка идей — новые идеи человека агент разбирает сам (action=review), «без ответа «начать»
/// не начинай» — в протокол, для режима `propose`); v9 — M8.3: облегчённый протокол (опора на
/// подсказки хуков, поиск по нужде, запись в конце задачи и только суть, без `memory_cache_put` в
/// блоке); v10 — M8.5: буфер изменений (изменение — `changelog` в память, CHANGELOG.md и
/// документы — в ключевых точках, `zam changes flush`); v11 — M8.7: строки «событие → действие»
/// (веха → сразу `status` и `next_step`, замер → `insight` experiment, ловушка → `command_regex`
/// до команды, одна память, без хуков — `memory_recall`); v12 — M9.1: записываются только новые
/// повторно полезные ловушки, триггер выбирается по пользе, разовый сбой записи не требует:
/// маркер `<!-- zeroaimemory:begin vN -->`.
/// Нижняя граница версии сервера: действующая версия — `max(AGENT_BLOCK_VERSION, версия шаблонов в
/// settings)` (`zam_server::agent_setup`), с ней сравнивают `/recall(session_start)` и
/// `zam status`, её пишет в маркер `GET /agent-setup`.
pub const AGENT_BLOCK_VERSION: u32 = 12;

/// Предел длины имени решения, символов (§11.6): регистрация (`POST /solutions`), переименование
/// (`PATCH /solutions/{guid}`), `GET /agent-setup?name=`, однострочник `zam init` и `zam init
/// --name`. Одно число на все пути (финальное ревью M4, M-2): 128 — предел регистрации с M3,
/// поэтому ни одно зарегистрированное имя ему не противоречит; переименование до 200 символов
/// было только в невыпущенной ветке M4.
pub const SOLUTION_NAME_MAX_CHARS: usize = 128;

/// Переменная с именем машины для `X-Zam-Machine` — одна для CLI и хуков и для `.mcp.json`
/// (`"X-Zam-Machine": "${ZAM_MACHINE:-}"`): Claude Code подставляет в `.mcp.json` только одну
/// переменную без вложенных умолчаний, а `.mcp.json` бывает общим для машин в репозитории, поэтому
/// имя самой машины в файл не пишется (финальное ревью M4, M-4). Задаёт её команда установки `zam`.
pub const MACHINE_ENV: &str = "ZAM_MACHINE";

/// Предел длины `X-Zam-Machine`, символов (как на сервере).
pub const MACHINE_MAX_CHARS: usize = 128;

/// Имя машины для `X-Zam-Machine` из окружения: [`MACHINE_ENV`], затем `COMPUTERNAME` (Windows),
/// затем `HOSTNAME` (если экспортирована); без внешних вызовов. Пустое, длиннее
/// [`MACHINE_MAX_CHARS`] или с управляющими символами — `None`.
pub fn machine_name(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    [MACHINE_ENV, "COMPUTERNAME", "HOSTNAME"]
        .iter()
        .filter_map(|k| get(k))
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
        .and_then(valid_machine)
}

/// Имя машины годится для `X-Zam-Machine`: непустое, до [`MACHINE_MAX_CHARS`], без управляющих.
pub fn valid_machine(v: String) -> Option<String> {
    let v = v.trim().to_string();
    (!v.is_empty() && v.chars().count() <= MACHINE_MAX_CHARS && !v.chars().any(char::is_control))
        .then_some(v)
}

/// Id сессии Kimi Code в окружении команд его инструмента `Bash` (M8.3): Kimi Code 2.8.1 ставит
/// `KIMI_CODE_SESSION_ID` (тот же id, что `session_id` во входе его хуков) и
/// `KIMI_CODE_WORKSPACE_ID` подпроцессам `Bash`, но не хукам (сверено на живом агенте). Для `zam`
/// — признак запуска агентом Kimi Code и сессия записи (`zam-cli`, `agent_session_from`).
pub const KIMI_SESSION_ENV: &str = "KIMI_CODE_SESSION_ID";

/// Переменные окружения, которые ставит агент (Claude Code, Codex, Kimi Code) своим подпроцессам
/// и по которым `zam` понимает, что его запустил агент, и берёт сессию хуков (§10.3, задача 10
/// M4). Тесты и smoke, запускающие `zam` изнутри сессии агента, убирают их из окружения дочернего
/// процесса — иначе окружение самого разработчика утекает в проверку (задача 16 M4, M-5).
///
/// Переменные Codex (префикс `CODEX_`) здесь же — признак запуска `zam` агентом Codex
/// (`zam-cli`, `launched_by_agent`), список один; Kimi Code — [`KIMI_SESSION_ENV`].
pub const AGENT_ENV_VARS: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_THREAD_ID",
    CODEX_SESSION_ENV,
    CODEX_TOOL_CALL_ENV,
    KIMI_SESSION_ENV,
];

/// Id корневой сессии Codex в окружении команд модели (Codex 0.174.0 `inject_session_env`; у
/// корневого потока — тот же id, что `session_id` во входе его хуков, у субагента — id корня):
/// сессия записи команд `zam` из Codex (поправка 0.0.37-m9.1.1, `agent_session_from`).
pub const CODEX_SESSION_ENV: &str = "CODEX_SESSION_ID";

/// Id вызова инструмента в окружении команды модели Codex (Codex 0.174.0
/// `set_tool_call_id_env_var`); хукам Codex её не ставит. Есть — `zam hook … --agent codex`
/// запустила модель командой, а не Codex хуком (поправка 0.0.37-m9.1.1).
pub const CODEX_TOOL_CALL_ENV: &str = "CODEX_TOOL_CALL_ID";

/// Заголовок ответа Markdown `POST /search` с числами усечения выдачи `budget=N; weak=M` (M6.6
/// §9, замечание 11): сервер его ставит, `zam search` читает (в JSON те же числа — поле
/// `omitted`). Имя — в нижнем регистре, как его хранит `http::HeaderMap`.
pub const SEARCH_OMITTED_HEADER: &str = "x-zam-omitted";

/// Сокращение надёжности `certainty` в тексте агенту (M6 §4.1, §4.3): `ax`, `th`, `hyp`;
/// прочее — как есть. Одна функция для карточек поиска, подсказок сервера и клиента, ответов MCP.
pub fn certainty_short(c: &str) -> &str {
    match c {
        "axiom" => "ax",
        "theorem" => "th",
        "hypothesis" => "hyp",
        other => other,
    }
}

/// Строка `hooks.log`: у хука кончился бюджет до запроса к серверу. Общая для клиента `zam` и
/// замера ТС-2 (xtask считает такие строки промахами бюджета хука).
pub const HOOK_BUDGET_SPENT: &str = "бюджет исчерпан до запроса к серверу";

/// Явная сессия `zam mcp` (M6 §7.1): сильнее `CLAUDE_CODE_SESSION_ID` и файла привязки.
pub const MCP_SESSION_ENV: &str = "ZAM_SESSION_ID";

/// Предел простоя тела `zam export`, с (M6 §12б.5).
pub const EXPORT_IDLE_ENV: &str = "ZAM_EXPORT_IDLE_SECS";

/// Предел отсутствия хода задания `zam import`, с (M6 §12б.5).
pub const IMPORT_IDLE_ENV: &str = "ZAM_IMPORT_IDLE_SECS";

/// Явная сессия команд `zam` (`X-Zam-Session`; `-` — без сессии).
pub const SESSION_ENV: &str = "ZAM_SESSION";

/// Явный признак «команду запустил агент» (`ZAM_AGENT=1`).
pub const AGENT_FLAG_ENV: &str = "ZAM_AGENT";

/// Каталоги-потолки поиска файлов проекта вверх от cwd (`CLAUDE.md`, `.zeroaimemory/`), как
/// `GIT_CEILING_DIRECTORIES` у git (M6.5, обкатка).
pub const CEILING_ENV: &str = "ZAM_CEILING_DIRECTORIES";

/// Выключатель автообновления `zam` при старте сессии агента (M8.9 §6.3): `0`, `false`, `no`,
/// `off` (без учёта регистра) — выключено; иное или нет — решает `[update] auto` домашнего
/// конфига.
pub const AUTO_UPDATE_ENV: &str = "ZAM_AUTO_UPDATE";

/// Выключатель доставки подсказок Kimi Code с результатом инструмента и дайджеста старта полем
/// `additionalContext` (M8.10 §4.3): `0`, `false`, `no`, `off` (без учёта регистра) — выключено,
/// подсказки идут со следующим запросом, как у Kimi 2.8.1; иное или нет — решает версия Kimi.
pub const KIMI_INJECT_ENV: &str = "ZAM_KIMI_INJECT";

/// Путь к исполняемому `codex` для `zam proxy enable codex` (M9.1 §4.1: вид входа по
/// `codex login status`): непустая — она, иначе `codex` из `PATH`. Задают тесты (заглушка) и
/// пользователь с нестандартной установкой Codex.
pub const CODEX_BIN_ENV: &str = "ZAM_CODEX_BIN";

/// Корень данных Kimi Code (M8): `KIMI_CODE_HOME`, иначе `~/.kimi-code`. Там пользовательский
/// `config.toml` с хуками (`zam init --agent kimi`) и журналы сессий (снимок сессии хуков).
pub const KIMI_HOME_ENV: &str = "KIMI_CODE_HOME";

/// Каталоги настроек агентов, где хук `zam hook prompt` находит срок своего `UserPromptSubmit`
/// (M8.4 §3): проект Claude Code (`CLAUDE_PROJECT_DIR` — его ставит Claude Code хукам), каталог
/// пользователя Claude Code (`CLAUDE_CONFIG_DIR`, иначе `~/.claude`) и Codex (`CODEX_HOME`, иначе
/// `~/.codex`); Kimi Code — [`KIMI_HOME_ENV`]. Тесты убирают их из окружения дочернего `zam`, как
/// [`AGENT_ENV_VARS`]: иначе настройки агента разработчика утекают в проверку.
pub const AGENT_DIR_ENV_VARS: [&str; 3] = ["CLAUDE_PROJECT_DIR", "CLAUDE_CONFIG_DIR", "CODEX_HOME"];

/// Переменные, по которым `zam` находит встроенную память агентов (M8.7 §7, `zam agent-memory`,
/// `zam init`) — кроме [`AGENT_DIR_ENV_VARS`]: имя каталога проекта Claude Code, корни Qwen Code и
/// режим памяти в проекте, домашний каталог Gemini CLI, данные XDG (OpenCode). Тесты убирают их
/// из окружения дочернего `zam`: иначе перенос читал бы память агентов разработчика.
pub const AGENT_MEMORY_ENV_VARS: [&str; 7] = [
    "CLAUDE_CODE_PROJECT_DIR_NAME",
    "QWEN_CODE_MEMORY_BASE_DIR",
    "QWEN_CODE_MEMORY_LOCAL",
    "QWEN_RUNTIME_DIR",
    "QWEN_HOME",
    "GEMINI_CLI_HOME",
    "XDG_DATA_HOME",
];

/// Клиентские переменные `zam` (не агента): явная сессия хуков, признак агента, имя машины,
/// сессия `zam mcp`, пределы ожидания `zam export`/`zam import`, потолки поиска, выключатель
/// автообновления (M8.9 §6.3), выключатель доставки Kimi Code (M8.10 §4.3), путь к `codex` для
/// `zam proxy enable` (M9.1 §4.1). Сервер не читает их как ключи конфигурации (иначе такая
/// переменная в окружении пользователя — неизвестный ключ, и сервер не стартует), тесты убирают
/// их из окружения дочернего `zam`. Новая переменная, которую читает `zam`, добавляется сюда.
/// `ZAM_URL` и `ZAM_TOKEN` `zam` тоже читает, но они не здесь: это адрес и секрет, сервер
/// пропускает их своим списком (`RESERVED_ENV` в `zam-server`).
pub const CLIENT_ENV_VARS: [&str; 14] = [
    SESSION_ENV,
    AGENT_FLAG_ENV,
    MACHINE_ENV,
    MCP_SESSION_ENV,
    EXPORT_IDLE_ENV,
    IMPORT_IDLE_ENV,
    CEILING_ENV,
    AUTO_UPDATE_ENV,
    KIMI_INJECT_ENV,
    CODEX_BIN_ENV,
    "ZAM_CONTEXT_V2",
    "ZAM_CONTEXT_CAP",
    "ZAM_CONTEXT_WINDOW",
    "ZAM_MEASURE_PREFIX",
];

#[cfg(test)]
mod machine_tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn machine_name_order_and_rules() {
        let both = &[
            ("ZAM_MACHINE", "m"),
            ("COMPUTERNAME", "WIN"),
            ("HOSTNAME", "lin"),
        ];
        assert_eq!(machine_name(env(both)).as_deref(), Some("m"));
        let win = &[
            ("ZAM_MACHINE", " "),
            ("COMPUTERNAME", "WIN"),
            ("HOSTNAME", "lin"),
        ];
        assert_eq!(machine_name(env(win)).as_deref(), Some("WIN"));
        assert_eq!(
            machine_name(env(&[("COMPUTERNAME", " "), ("HOSTNAME", "lin")])).as_deref(),
            Some("lin")
        );
        assert_eq!(machine_name(env(&[])), None);
        assert_eq!(machine_name(env(&[("HOSTNAME", "a\tb")])), None);
        assert_eq!(valid_machine("x".repeat(MACHINE_MAX_CHARS + 1)), None);
    }
}
