//! Подключение агента (§14, §15.5): блок инструкции для CLAUDE.md / AGENTS.md, фрагменты
//! `.mcp.json`, `.claude/settings.json`, `.codex/hooks.json`, `.kimi-code/mcp.json` и `[[hooks]]`
//! пользовательского `~/.kimi-code/config.toml` (Kimi Code, M8), команды установки `zam`.
//!
//! - **Kimi Code** (`kimi`, M8): блок — шаблон Codex ([`AgentKind::template_agent`]: тот же
//!   `AGENTS.md`, иначе два агента спорили бы о блоке одного файла); своего шаблона у Kimi нет.
//!
//! - **Шаблоны** хранятся в `settings` (`agent_setup.template.<agent>.<lang>`, строка; `null` или
//!   нет ключа — шаблон по умолчанию из [`templates`]); их правит администратор
//!   (`PATCH /admin/settings`, WebUI — задача 13).
//! - **Версия блока** — одна на сервер **[решение контроллера T11-a]**:
//!   `max(AGENT_BLOCK_VERSION, agent_setup.version)`; каждое сохранение шаблона, которое меняет
//!   его текст, увеличивает её на 1 ([`save_templates`]). Её отдаёт `GET /agent-setup`
//!   (`version`), с ней сравнивают `/recall(session_start)` и `zam status`.
//! - Токен не попадает ни в блок, ни в `.mcp.json` (stdio `zam mcp` берёт его сам), ни в задание
//!   на перенос проекта ([`migrate`], M7.6 §9.1).
pub mod migrate;
pub mod templates;

use serde_json::{Value, json};
use zam_core::AGENT_BLOCK_VERSION;
use zam_store::SystemStore;

use crate::error::ApiError;

/// Ключ сохранённой версии шаблонов.
pub const VERSION_KEY: &str = "agent_setup.version";
/// Префикс ключей шаблонов: `agent_setup.template.<agent>.<lang>`.
pub const TEMPLATE_PREFIX: &str = "agent_setup.template.";
/// Предел размера шаблона, байт.
pub const TEMPLATE_MAX_BYTES: usize = 16 * 1024;
/// Маркеры блока (§14.1).
pub const BEGIN: &str = "<!-- zeroaimemory:begin";
pub const END: &str = "<!-- zeroaimemory:end -->";

/// Для кого блок: Claude Code (CLAUDE.md), AGENTS.md (Codex, Cursor и др.), Codex (AGENTS.md и
/// хуки Codex) или Kimi Code (AGENTS.md, `.kimi-code/mcp.json` и хуки Kimi, M8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Agents,
    Codex,
    Kimi,
}

impl AgentKind {
    pub const ALL: [AgentKind; 4] = [
        AgentKind::Claude,
        AgentKind::Agents,
        AgentKind::Codex,
        AgentKind::Kimi,
    ];
    /// Агенты со своим шаблоном блока (`agent_setup.template.<agent>.<lang>`, «Настройки →
    /// Шаблон инструкции»): Kimi Code берёт шаблон Codex.
    pub const TEMPLATED: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Agents, AgentKind::Codex];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Agents => "agents",
            AgentKind::Codex => "codex",
            AgentKind::Kimi => "kimi",
        }
    }

    pub fn parse(s: &str) -> Option<AgentKind> {
        AgentKind::ALL.into_iter().find(|a| a.as_str() == s)
    }

    /// Чей шаблон блока берёт агент: у Kimi Code — Codex (общий `AGENTS.md`, M8).
    pub fn template_agent(self) -> AgentKind {
        match self {
            AgentKind::Kimi => AgentKind::Codex,
            a => a,
        }
    }
}

/// Язык инструкции.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Ru, Lang::En];

    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.as_str() == s)
    }
}

/// Ключ шаблона в `settings` (Kimi Code — ключ Codex, [`AgentKind::template_agent`]).
pub fn template_key(agent: AgentKind, lang: Lang) -> String {
    format!(
        "{TEMPLATE_PREFIX}{}.{}",
        agent.template_agent().as_str(),
        lang.as_str()
    )
}

/// Шаблон по умолчанию.
pub fn default_template(lang: Lang) -> &'static str {
    match lang {
        Lang::Ru => templates::BLOCK_RU,
        Lang::En => templates::BLOCK_EN,
    }
}

/// Текущая версия блока: `max(AGENT_BLOCK_VERSION, сохранённая)`.
pub async fn current_version(system: &SystemStore) -> Result<u32, ApiError> {
    let saved = system.get_setting::<u32>(VERSION_KEY).await?.unwrap_or(0);
    Ok(saved.max(AGENT_BLOCK_VERSION))
}

/// Сохранение шаблонов (`None` — сброс к шаблону по умолчанию) и рост версии — одной
/// транзакцией (fix round 1, M-4): версия растёт на 1, только если действующий текст хотя бы
/// одного шаблона изменился. Возвращает новую версию и изменённые ключи с признаком сброса.
pub async fn save_templates(
    system: &SystemStore,
    edits: Vec<(AgentKind, Lang, Option<String>)>,
) -> Result<Option<(u32, Vec<(String, bool)>)>, ApiError> {
    let edits = edits
        .into_iter()
        .map(|(a, l, t)| (template_key(a, l), t, default_template(l).to_string()))
        .collect();
    Ok(system
        .set_settings_versioned(edits, VERSION_KEY, AGENT_BLOCK_VERSION)
        .await?)
}

/// Шаблон агента и языка: `(текст, свой ли)`.
pub async fn template(
    system: &SystemStore,
    agent: AgentKind,
    lang: Lang,
) -> Result<(String, bool), ApiError> {
    let saved = system
        .get_setting::<Option<String>>(&template_key(agent, lang))
        .await?
        .flatten();
    Ok(match saved {
        Some(t) => (t, true),
        None => (default_template(lang).to_string(), false),
    })
}

/// Проверка шаблона перед сохранением; возвращает нормализованный текст (LF, без
/// хвостовых пустых строк, с переводом строки в конце).
pub fn validate_template(raw: &str) -> Result<String, String> {
    let t = raw.replace("\r\n", "\n");
    let t = t.trim_end();
    if t.trim().is_empty() {
        return Err("шаблон пуст".into());
    }
    if t.len() > TEMPLATE_MAX_BYTES {
        return Err(format!("шаблон больше {TEMPLATE_MAX_BYTES} байт"));
    }
    if t.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err("в шаблоне управляющие символы".into());
    }
    if t.contains("<!-- zeroaimemory:") {
        return Err("маркеры блока добавляет сервер: уберите <!-- zeroaimemory:… -->".into());
    }
    if !t.contains("{url}") {
        return Err("в шаблоне нет {url}: без адреса сервера zam и агент не найдут память".into());
    }
    Ok(format!("{t}\n"))
}

/// Решение для блока и фрагментов.
#[derive(Debug, Clone)]
pub struct SolutionRef {
    pub guid: String,
    pub name: String,
}

/// Что подставить в шаблон.
pub struct BlockCtx<'a> {
    pub url: &'a str,
    pub solution: Option<&'a SolutionRef>,
    pub rules_write: bool,
    pub lang: Lang,
}

/// Предел длины имени решения в блоке, символов (fix round 1, I-2): длиннее — обрезка с «…»;
/// решение однозначно задаёт GUID рядом.
pub const BLOCK_NAME_MAX_CHARS: usize = 40;

/// Имя решения для блока: не длиннее [`BLOCK_NAME_MAX_CHARS`] символов.
pub fn block_name(name: &str) -> String {
    if name.chars().count() <= BLOCK_NAME_MAX_CHARS {
        return name.to_string();
    }
    let mut s: String = name.chars().take(BLOCK_NAME_MAX_CHARS).collect();
    s.push('…');
    s
}

/// Блок с маркерами версии `version`.
pub fn render_block(template: &str, version: u32, c: &BlockCtx<'_>) -> String {
    let solution = match (c.solution, c.lang) {
        (Some(s), Lang::Ru) => format!("«{}» (`{}`)", block_name(&s.name), s.guid),
        (Some(s), Lang::En) => format!("\"{}\" (`{}`)", block_name(&s.name), s.guid),
        (None, Lang::Ru) => templates::SOLUTION_AUTO_RU.into(),
        (None, Lang::En) => templates::SOLUTION_AUTO_EN.into(),
    };
    let rules = match (c.rules_write, c.lang) {
        (true, Lang::Ru) => templates::RULES_WRITE_RU,
        (false, Lang::Ru) => templates::RULES_READONLY_RU,
        (true, Lang::En) => templates::RULES_WRITE_EN,
        (false, Lang::En) => templates::RULES_READONLY_EN,
    };
    let body = template
        .replace("{url}", c.url)
        .replace("{solution}", &solution)
        .replace("{rules}", rules);
    // пустая подстановка не оставляет пробелов в конце строк
    let body: Vec<&str> = body.trim_end().lines().map(str::trim_end).collect();
    format!("{BEGIN} v{version} -->\n{}\n{END}\n", body.join("\n"))
}

/// Агент сессии по её полю `agent` (хук `session-start` пишет `claude-code`, `codex`,
/// `kimi-code`): шаблон действующего протокола дайджеста ([`protocol_text`], M8.7 §5.2).
/// Неизвестный или пустой — Claude Code (шаблон по умолчанию у всех один).
pub fn agent_of_session(agent: Option<&str>) -> AgentKind {
    let a = agent.unwrap_or_default().to_ascii_lowercase();
    if a.contains("codex") {
        AgentKind::Codex
    } else if a.contains("kimi") {
        AgentKind::Kimi
    } else {
        AgentKind::Claude
    }
}

/// Текст действующего блока без заголовка, адреса и решения (M8.7 §5.2, раздел дайджеста
/// `### Действующий протокол (vN)`): строки шаблона `template` — без заголовков Markdown (`#…`) и
/// без строк с подстановками `{url}` и `{solution}` (у своего шаблона администратора — так же);
/// `{rules}` — как в [`render_block`]; пробелы в конце строк и пустые строки сняты: пустая строка
/// в дайджесте разделяет разделы.
pub fn protocol_body(template: &str, rules_write: bool, lang: Lang) -> String {
    let rules = match (rules_write, lang) {
        (true, Lang::Ru) => templates::RULES_WRITE_RU,
        (false, Lang::Ru) => templates::RULES_READONLY_RU,
        (true, Lang::En) => templates::RULES_WRITE_EN,
        (false, Lang::En) => templates::RULES_READONLY_EN,
    };
    template
        .lines()
        .filter(|l| {
            !(l.trim_start().starts_with('#') || l.contains("{url}") || l.contains("{solution}"))
        })
        .map(|l| l.replace("{rules}", rules).trim_end().to_string())
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Действующий протокол для дайджеста (M8.7 §5.2): шаблон агента `agent` языка `lang` (свой —
/// администратора, иначе по умолчанию) и право агента писать в Rules — как у `GET /agent-setup`.
pub async fn protocol_text(
    system: &SystemStore,
    agent: AgentKind,
    lang: Lang,
) -> Result<String, ApiError> {
    let (t, _) = template(system, agent, lang).await?;
    let rules_write = system
        .get_setting::<bool>(crate::api::scope::RULES_AGENT_WRITE)
        .await?
        .unwrap_or(false);
    Ok(protocol_body(&t, rules_write, lang))
}

/// Обработчик хука в exec form Claude Code: `command: "zam"` + `args` (без shell).
fn claude_hook(kind: &str, timeout: u32) -> Value {
    json!({"type": "command", "command": "zam", "args": ["hook", kind], "timeout": timeout})
}

/// Обработчик хука Codex: у Codex нет `args` — команда одной строкой (через shell).
fn codex_hook(kind: &str, timeout: u32) -> Value {
    json!({"type": "command", "command": format!("zam hook {kind} --agent codex"), "timeout": timeout})
}

/// Группа хуков события.
fn group(matcher: Option<&str>, hook: Value) -> Value {
    match matcher {
        Some(m) => json!([{"matcher": m, "hooks": [hook]}]),
        None => json!([{"hooks": [hook]}]),
    }
}

/// Matcher `PreToolUse` Claude Code: правки и команды (триггеры, знание о файле) и запуск
/// субагента `Agent`/`Task` (очередь заданий для `subagent-start`, M4.5 §9.4).
pub const CLAUDE_PRE_TOOL: &str = "Write|Edit|MultiEdit|NotebookEdit|Bash|Agent|Task";
/// Matcher `PostToolUse` Claude Code (режим успеха `post-tool`, M4.5 §9.1, §6.3): чтение и
/// правки файлов, команды и запись в память через MCP (`memory_write` журнала сессии); с M8.7
/// (§4.2) — и правка задачи (`memory_update_entry`) и заметки (`memory_write`): журнал клиента
/// видит обновление задачи (`Ev::MemoryWrite{kind}`), и напоминание `Stop` о застое шага считает
/// работу после него.
pub const CLAUDE_POST_TOOL: &str = "Read|Write|Edit|MultiEdit|NotebookEdit|Bash|\
mcp__zeroaimemory__memory_log|mcp__zeroaimemory__memory_update_entry|\
mcp__zeroaimemory__memory_write";
/// Matcher `PreToolUse` и `PostToolUse` Codex: команды и правки (`apply_patch`).
pub const CODEX_TOOLS: &str = "Bash|apply_patch";
/// Matcher `PreToolUse` Kimi Code (M8; regex без якорей у Kimi — якоря в шаблоне): правки и
/// команды, как у Claude Code; запуска субагента нет — пакет `SubagentStart` до субагента Kimi не
/// доходит.
pub const KIMI_PRE_TOOL: &str = "^(Write|Edit|Bash)$";
/// Matcher `PostToolUse` Kimi Code: чтение и правки файлов, команды и запись в память через MCP
/// (имена MCP у Kimi — `mcp__<сервер>__<инструмент>`, как у Claude Code); с M8.7 (§4.2) — и
/// `memory_update_entry`, `memory_write`, как у Claude Code.
pub const KIMI_POST_TOOL: &str = "^(Read|Write|Edit|Bash|mcp__zeroaimemory__memory_log|\
mcp__zeroaimemory__memory_update_entry|mcp__zeroaimemory__memory_write)$";
/// Matcher `PostToolUseFailure` Kimi Code — как у Claude Code: ошибки команд.
pub const KIMI_POST_TOOL_FAILURE: &str = "^Bash$";

/// Срок хука запроса `UserPromptSubmit` у агента, с (M8.4 §3): хук с локальным препроцессингом
/// ждёт справку `budget_ms + 1500` мс (`budget_ms` — до 120 с), агент — не дольше, чем хук сам
/// себя ограничивает; без препроцессинга хук укладывается в прежние 250 мс, и агент ждёт
/// столько, сколько хук работает. До M8.4 — 2 с: такой срок хук находит в файле агента и
/// препроцессинг не запрашивает (`zam-cli`, `hook::agent_timeout`).
pub const PROMPT_HOOK_TIMEOUT_S: u32 = 130;

/// Сроки хуков у агента, с (M8.7 §2.1; одинаковы для Claude Code, Codex и Kimi Code): хук сам
/// ограничивает свой бюджет сроком агента минус 300 мс (§2.2), поэтому срок у агента — запас, а
/// не ожидание. `session-start` — 15 (бюджет до 3 с, после `compact`/`resume` — до 8 с),
/// `subagent-start` — 10 (3 с), ошибка `post-tool` — 5 (2 с), `checkpoint` — 10 (2–3 с); до M8.7 —
/// по 2 с, и хуки с сервером в LAN теряли подсказки по сроку.
pub const SESSION_START_HOOK_TIMEOUT_S: u32 = 15;
pub const SUBAGENT_START_HOOK_TIMEOUT_S: u32 = 10;
pub const POST_TOOL_FAILURE_HOOK_TIMEOUT_S: u32 = 5;
pub const CHECKPOINT_HOOK_TIMEOUT_S: u32 = 10;
/// `pre-tool` и `post-tool` успеха — локально, без сети (бюджет 50 мс), как было.
pub const LOCAL_HOOK_TIMEOUT_S: u32 = 1;

/// Фрагмент `.claude/settings.json` (§15.5, M4.5 §11): exec form, `timeout` в секундах — по
/// таблице M8.7 §2.1: [`LOCAL_HOOK_TIMEOUT_S`] у `pre-tool` и `post-tool` успеха (бюджет 50 мс,
/// без сети), [`PROMPT_HOOK_TIMEOUT_S`] у `prompt` (M8.4 §3), [`SESSION_START_HOOK_TIMEOUT_S`],
/// [`SUBAGENT_START_HOOK_TIMEOUT_S`], [`POST_TOOL_FAILURE_HOOK_TIMEOUT_S`] у ошибки `post-tool`,
/// [`CHECKPOINT_HOOK_TIMEOUT_S`] у `checkpoint`. Ошибка инструмента — `PostToolUseFailure`,
/// успех — `PostToolUse`; обе — одна команда `post-tool`. Снимок сессии (M6 §8а): `PostCompact`
/// (конспект сжатия) и `SessionEnd` (снимок и `ended_at`) — тоже `checkpoint`, без вывода.
pub fn claude_settings() -> Value {
    let h = claude_hook;
    json!({"hooks": {
        "SessionStart": group(None, h("session-start", SESSION_START_HOOK_TIMEOUT_S)),
        "UserPromptSubmit": group(None, h("prompt", PROMPT_HOOK_TIMEOUT_S)),
        "PreToolUse": group(Some(CLAUDE_PRE_TOOL), h("pre-tool", LOCAL_HOOK_TIMEOUT_S)),
        "PostToolUse": group(Some(CLAUDE_POST_TOOL), h("post-tool", LOCAL_HOOK_TIMEOUT_S)),
        "PostToolUseFailure": group(
            Some("Bash"),
            h("post-tool", POST_TOOL_FAILURE_HOOK_TIMEOUT_S)
        ),
        "SubagentStart": group(None, h("subagent-start", SUBAGENT_START_HOOK_TIMEOUT_S)),
        "Stop": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
        "PreCompact": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
        "PostCompact": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
        "SessionEnd": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
    }})
}

/// Фрагмент `.codex/hooks.json`: тот же состав и сроки с `--agent codex`; `post-tool` — на
/// `PostToolUse` (у Codex нет `PostToolUseFailure`: ошибка и успех различаются по
/// `tool_response`), правки файлов Codex — инструмент `apply_patch` (matcher — regex)
/// **[решение контроллера T11-b]**; `SubagentStart` — пакет под задачу (M4.5 §9.4); `SessionEnd`
/// — снимок сессии и `ended_at` (M6 §8а; `PostCompact` у Codex конспекта не несёт). Срок
/// `PostToolUse` — как у ошибки, [`POST_TOOL_FAILURE_HOOK_TIMEOUT_S`]: тот же обработчик
/// принимает и ошибку (сетевой вызов) **[решение исполнителя M8.7]**.
pub fn codex_hooks() -> Value {
    let h = codex_hook;
    json!({"hooks": {
        "SessionStart": group(None, h("session-start", SESSION_START_HOOK_TIMEOUT_S)),
        "UserPromptSubmit": group(None, h("prompt", PROMPT_HOOK_TIMEOUT_S)),
        "PreToolUse": group(Some(CODEX_TOOLS), h("pre-tool", LOCAL_HOOK_TIMEOUT_S)),
        "PostToolUse": group(
            Some(CODEX_TOOLS),
            h("post-tool", POST_TOOL_FAILURE_HOOK_TIMEOUT_S)
        ),
        "SubagentStart": group(None, h("subagent-start", SUBAGENT_START_HOOK_TIMEOUT_S)),
        "Stop": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
        "PreCompact": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
        "SessionEnd": group(None, h("checkpoint", CHECKPOINT_HOOK_TIMEOUT_S)),
    }})
}

/// Записи `[[hooks]]` Kimi Code (M8): событие, matcher, команда `zam hook <kind> --agent kimi` и
/// тайм-аут, с — как у Claude Code (M8.7 §2.1: [`LOCAL_HOOK_TIMEOUT_S`] у `pre-tool` и
/// `post-tool` успеха, [`PROMPT_HOOK_TIMEOUT_S`] у `prompt`, прочие — константы сроков выше).
pub fn kimi_hooks() -> Vec<(&'static str, Option<&'static str>, &'static str, u32)> {
    vec![
        (
            "SessionStart",
            None,
            "session-start",
            SESSION_START_HOOK_TIMEOUT_S,
        ),
        ("UserPromptSubmit", None, "prompt", PROMPT_HOOK_TIMEOUT_S),
        (
            "PreToolUse",
            Some(KIMI_PRE_TOOL),
            "pre-tool",
            LOCAL_HOOK_TIMEOUT_S,
        ),
        (
            "PostToolUse",
            Some(KIMI_POST_TOOL),
            "post-tool",
            LOCAL_HOOK_TIMEOUT_S,
        ),
        (
            "PostToolUseFailure",
            Some(KIMI_POST_TOOL_FAILURE),
            "post-tool",
            POST_TOOL_FAILURE_HOOK_TIMEOUT_S,
        ),
        (
            "SubagentStart",
            None,
            "subagent-start",
            SUBAGENT_START_HOOK_TIMEOUT_S,
        ),
        ("Stop", None, "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
        ("PreCompact", None, "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
        ("PostCompact", None, "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
        ("SessionEnd", None, "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    ]
}

/// Фрагмент пользовательского `~/.kimi-code/config.toml` (M8): `[[hooks]]` только с полями,
/// которые принимает Kimi (`event`, `matcher`, `command`, `timeout`; схема строгая — лишнее поле
/// ломает загрузку файла). Хуки Kimi общие для всех проектов пользователя: в проекте без памяти
/// `zam hook` молчит. Его сливает с файлом `zam init --agent kimi`.
pub fn kimi_config() -> String {
    let mut s = String::new();
    for (i, (event, matcher, kind, timeout)) in kimi_hooks().into_iter().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        s.push_str(&format!("[[hooks]]\nevent = \"{event}\"\n"));
        if let Some(m) = matcher {
            s.push_str(&format!("matcher = \"{m}\"\n"));
        }
        s.push_str(&format!(
            "command = \"zam hook {kind} --agent kimi\"\ntimeout = {timeout}\n"
        ));
    }
    s
}

/// Фрагмент `.kimi-code/mcp.json` проекта (M8): stdio-сервер `zam mcp` в форме документации Kimi
/// (`command`, `args`, без `type`). Kimi читает файл проекта после доверия проекту.
pub fn kimi_mcp_json() -> Value {
    json!({"mcpServers": {"zeroaimemory": {"command": "zam", "args": ["mcp"]}}})
}

/// Фрагмент `.mcp.json` (Claude Code): stdio-сервер `zam mcp` (M6 §7.1, ревью задачи 3, I4).
/// Подпроцесс агента — общий предок с хуками, поэтому `zam mcp` находит привязку к сессии,
/// которую пишет `session-start`; у HTTP-транспорта сессии нет (MCP-процессу и в заголовки
/// Claude Code id сессии не передаёт). Адрес, токен (`~/.zeroaimemory/config.toml` или `ZAM_TOKEN`),
/// решение (`solution.toml`) и машину `zam` берёт сам, как остальные команды: в файле нет ни
/// токена, ни имени машины — `.mcp.json` бывает общим для машин в репозитории.
pub fn mcp_json() -> Value {
    json!({"mcpServers": {"zeroaimemory": {
        "type": "stdio",
        "command": "zam",
        "args": ["mcp"],
    }}})
}

/// Строка TOML в кавычках (имя проверено: без управляющих символов).
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `.zeroaimemory/solution.toml` (§11.1).
pub fn solution_toml(s: &SolutionRef) -> String {
    format!(
        "agent_solution_id = {}\nname = {}\n",
        toml_str(&s.guid),
        toml_str(&s.name)
    )
}

/// Аргумент в одинарных кавычках POSIX shell: `'` → `'\''` (fix round 1, I-3).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Аргумент в одинарных кавычках PowerShell: каждая одинарная кавычка удваивается — `'` и
/// типографские U+2018, U+2019, U+201A, U+201B, которые PowerShell тоже считает кавычками
/// (fix round 1, I-3; fix round 3).
pub fn ps_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// Имя решения годится для `--name` однострочника (fix round 3): 1–128 символов из букв,
/// цифр, пробела, `.`, `_`, `-` (`^[\p{L}\p{N} ._-]{1,128}$`), не с `-` (иначе `zam` прочтёт
/// его как флаг; fix round 4, F5). Иное имя в однострочник не
/// попадает — `zam init` возьмёт имя каталога, переименование — `zam solution rename`;
/// экранирование остаётся второй защитой.
pub fn safe_cli_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=zam_core::SOLUTION_NAME_MAX_CHARS).contains(&n)
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphabetic() || c.is_numeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

/// Заглушка токена в `install` (и в `init_cmd` с `token_placeholder=true`): WebUI заменяет её
/// в браузере (в кавычках оболочки — `'<токен>'`) открытым текстом нового токена, не передавая
/// его серверу в адресе (задача 13 fix round 1, I-1).
pub const TOKEN_PLACEHOLDER: &str = "<токен>";

/// Команды установки `zam` с сервера (`GET /downloads/zam/{os}-{arch}`) (fix round 1, M-1, M-2):
/// каталог в `Path` пользователя Windows добавляется один раз; на Linux — подсказка, если
/// `~/.local/bin` нет в `PATH`. Токен `zam` и хуки берут из `~/.zeroaimemory/config.toml`
/// (его пишет `zam init --token`, права 0600), их же — `zam mcp` (`.mcp.json` M6); `ZAM_TOKEN`
/// нужна только MCP по HTTP (Codex `config.toml`, старый `.mcp.json`) — на Windows она задаётся
/// в окружении пользователя (`token` — открытый текст только при выпуске
/// токена администратором, иначе заглушка).
pub fn install(url: &str, token: Option<&str>) -> Value {
    let t = ps_quote(token.unwrap_or(TOKEN_PLACEHOLDER));
    let win_url = ps_quote(&format!("{url}/downloads/zam/windows-x64"));
    let windows = format!(
        "$d = \"$env:LOCALAPPDATA\\Programs\\zam\"; New-Item -ItemType Directory -Force $d | Out-Null\n\
         Invoke-WebRequest {win_url} -OutFile \"$d\\zam.exe\"\n\
         $p = [Environment]::GetEnvironmentVariable('Path', 'User'); if (($p -split ';') -notcontains $d) {{ [Environment]::SetEnvironmentVariable('Path', $(if ($p) {{ \"$p;$d\" }} else {{ $d }}), 'User') }}\n\
         # zam, хуки и zam mcp (.mcp.json) берут токен из ~/.zeroaimemory/config.toml (zam init --token); ZAM_TOKEN — для MCP по HTTP\n\
         [Environment]::SetEnvironmentVariable('ZAM_TOKEN', {t}, 'User')\n\
         # имя машины для X-Zam-Machine — одно для zam, хуков и MCP\n\
         [Environment]::SetEnvironmentVariable('ZAM_MACHINE', $env:COMPUTERNAME, 'User')\n"
    );
    let lin_url = sh_quote(&format!("{url}/downloads/zam/linux-x64"));
    let linux = format!(
        "mkdir -p ~/.local/bin && curl -fsSL {lin_url} -o ~/.local/bin/zam && chmod +x ~/.local/bin/zam\n\
         case \":$PATH:\" in *\":$HOME/.local/bin:\"*) ;; *) echo 'Добавьте ~/.local/bin в PATH' ;; esac\n\
         # токен: zam init --token сохранит его в ~/.zeroaimemory/config.toml (права 0600) — для zam,\n\
         # хуков и zam mcp; MCP по HTTP берёт его из ZAM_TOKEN — задайте её в файле, доступном только вам\n\
         # имя машины для X-Zam-Machine — одно для zam, хуков и MCP\n\
         [ -n \"$ZAM_MACHINE\" ] || echo \"Добавьте в профиль оболочки: export ZAM_MACHINE=$(uname -n)\"\n"
    );
    json!({"windows": windows, "linux": linux})
}

/// Параметры однострочника `zam init`.
pub struct InitCmd<'a> {
    pub url: &'a str,
    pub token: Option<&'a str>,
    pub agent: AgentKind,
    pub solution: Option<&'a SolutionRef>,
    /// Решение уже есть в реестре: только `--id` (имя берётся с сервера и из `solution.toml`).
    pub registered: bool,
    pub hooks: bool,
    pub mcp: bool,
    pub lang: Lang,
    /// «Подключить локально» (M7.6 §9.5 п. 3): у Claude Code — `--block-to local
    /// --exclude-local`, у прочих — `--url-to home --exclude-local`.
    pub local: bool,
    /// Порог сжатия контекста агента (M8.5 §3 п. 2): `--compact <значение>` (`auto` или число
    /// токенов, проверено [`compact_value`]); `None` — без флага (пороги не трогаются).
    pub compact: Option<&'a str>,
}

/// Значение `compact=` «Подключения агента» (M8.5 §3 п. 2) — то же, что принимает
/// `zam init --compact`: `auto` или число токенов 100000–1000000 (с `k` — тысячи); иное — `None`.
pub fn compact_value(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_lowercase();
    if t == "auto" {
        return Some(t);
    }
    let (digits, mul) = match t.strip_suffix('k') {
        Some(d) => (d, 1000u64),
        None => (t.as_str(), 1),
    };
    let n = digits.parse::<u64>().ok()?.checked_mul(mul)?;
    (100_000..=1_000_000).contains(&n).then(|| n.to_string())
}

/// Флаги «Подключить локально» в `zam init` агента (M7.6 §9.5 п. 3).
fn local_flags(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => " --block-to local --exclude-local",
        AgentKind::Agents | AgentKind::Codex | AgentKind::Kimi => " --url-to home --exclude-local",
    }
}

/// Блок без строк адреса `ZeroAIMemoryUrl=` (M7.6 §9.5 п. 3, «Подключить локально» у `agents`
/// и `codex`: адрес — в `~/.zeroaimemory/config.toml`); строка адреса — по правилу клиента
/// (`locate::md_setting`: пробелы, маркеры списка и обратные кавычки по краям).
pub fn block_without_url(block: &str) -> String {
    block
        .split_inclusive('\n')
        .filter(|l| {
            let k = l
                .trim()
                .trim_start_matches(['-', '*', ' '])
                .trim_matches('`');
            !k.split_once('=')
                .is_some_and(|(k, _)| k.trim() == "ZeroAIMemoryUrl")
        })
        .collect()
}

/// Однострочник `zam init …` (§15.5, п. 6) для оболочки с правилом кавычек `quote`.
/// AGENTS.md без хуков — `--agent codex --no-hooks`.
fn init_line(c: &InitCmd<'_>, quote: fn(&str) -> String) -> String {
    let mut s = format!("zam init --url {}", quote(c.url));
    if let Some(t) = c.token {
        s.push_str(&format!(" --token {}", quote(t)));
    }
    let agent = match c.agent {
        AgentKind::Claude => "claude",
        AgentKind::Agents | AgentKind::Codex => "codex",
        AgentKind::Kimi => "kimi",
    };
    s.push_str(&format!(" --agent {agent}"));
    if let Some(sol) = c.solution {
        s.push_str(&format!(" --id {}", sol.guid));
        if !c.registered && safe_cli_name(&sol.name) {
            s.push_str(&format!(" --name {}", quote(&sol.name)));
        }
    }
    if !c.hooks || c.agent == AgentKind::Agents {
        s.push_str(" --no-hooks");
    }
    if !c.mcp {
        s.push_str(" --no-mcp");
    }
    if c.lang != Lang::Ru {
        s.push_str(&format!(" --lang {}", c.lang.as_str()));
    }
    if c.local {
        s.push_str(local_flags(c.agent));
    }
    // порог сжатия (M8.5): у AGENTS.md без хуков агента нет — флаг ни к чему
    if let Some(v) = c.compact.filter(|_| c.agent != AgentKind::Agents) {
        s.push_str(&format!(" --compact {v}"));
    }
    s.push_str(" --yes");
    s
}

/// Однострочник `zam init` без токена в POSIX-кавычках — для задания на перенос ([`migrate`]):
/// `c.token` не берётся.
pub fn init_sh(c: &InitCmd<'_>) -> String {
    let plain = InitCmd { token: None, ..*c };
    init_line(&plain, sh_quote)
}

/// Однострочники `zam init` для Linux (POSIX shell) и Windows (PowerShell).
pub fn init_cmd(c: &InitCmd<'_>) -> Value {
    json!({"linux": init_line(c, sh_quote), "windows": init_line(c, ps_quote)})
}

/// Полный протокол (`GET /agent-guide`).
pub fn guide(lang: Lang) -> &'static str {
    match lang {
        Lang::Ru => templates::GUIDE_RU,
        Lang::En => templates::GUIDE_EN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sol() -> SolutionRef {
        SolutionRef {
            guid: "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11".into(),
            name: "Trading \"X\"".into(),
        }
    }

    #[test]
    fn block_substitutes_and_wraps_markers() {
        let s = sol();
        for lang in Lang::ALL {
            let b = render_block(
                default_template(lang),
                7,
                &BlockCtx {
                    url: "http://h:1",
                    solution: Some(&s),
                    rules_write: false,
                    lang,
                },
            );
            assert!(b.starts_with("<!-- zeroaimemory:begin v7 -->\n"), "{b}");
            assert!(b.ends_with("\n<!-- zeroaimemory:end -->\n"), "{b}");
            assert!(b.contains("ZeroAIMemoryUrl=http://h:1\n"), "{b}");
            assert!(b.contains(&s.guid), "{b}");
            assert!(!b.contains('{'), "подстановки не остались: {b}");
        }
    }

    #[test]
    fn template_validation() {
        assert!(validate_template("  \n").is_err());
        assert!(validate_template("без адреса").is_err());
        assert!(validate_template("{url}\n<!-- zeroaimemory:end -->").is_err());
        assert!(validate_template("{url}\u{7}").is_err());
        assert_eq!(
            validate_template("a {url}\r\nb\r\n\r\n").unwrap(),
            "a {url}\nb\n"
        );
    }

    #[test]
    fn solution_toml_escapes() {
        let t = solution_toml(&sol());
        let v: toml::Table = toml::from_str(&t).unwrap();
        assert_eq!(v["name"].as_str(), Some("Trading \"X\""));
    }

    #[test]
    fn init_cmd_maps_agents_to_codex_without_hooks() {
        let s = sol();
        let c = init_cmd(&InitCmd {
            url: "http://h:1",
            token: None,
            agent: AgentKind::Agents,
            solution: Some(&s),
            registered: false,
            hooks: true,
            mcp: false,
            lang: Lang::En,
            local: false,
            compact: None,
        });
        assert_eq!(
            c["linux"],
            "zam init --url 'http://h:1' --agent codex --id 0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11 \
             --no-hooks --no-mcp --lang en --yes",
            "имя с кавычками в однострочник не попадает"
        );
        let s = SolutionRef {
            name: "Trading X".into(),
            ..sol()
        };
        let c = init_cmd(&InitCmd {
            url: "http://h:1",
            token: None,
            agent: AgentKind::Claude,
            solution: Some(&s),
            registered: false,
            hooks: true,
            mcp: true,
            lang: Lang::Ru,
            local: false,
            compact: None,
        });
        assert!(
            c["windows"]
                .as_str()
                .unwrap()
                .contains(" --name 'Trading X' --yes"),
            "{c}"
        );
    }

    /// Однострочник задания на перенос — без токена, даже если он передан (§15.5).
    #[test]
    fn init_sh_never_has_token() {
        let s = SolutionRef {
            name: "Trading X".into(),
            ..sol()
        };
        let c = init_sh(&InitCmd {
            url: "http://h:1",
            token: Some("zam_abc"),
            agent: AgentKind::Codex,
            solution: Some(&s),
            registered: false,
            hooks: true,
            mcp: true,
            lang: Lang::Ru,
            local: false,
            compact: None,
        });
        assert_eq!(
            c,
            "zam init --url 'http://h:1' --agent codex --id 0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11 \
             --name 'Trading X' --yes"
        );
    }

    #[test]
    fn shell_quoting() {
        let n = "x$(id)`whoami`'\"";
        assert_eq!(sh_quote(n), r#"'x$(id)`whoami`'\''"'"#);
        assert_eq!(ps_quote(n), r#"'x$(id)`whoami`''"'"#);
        assert_eq!(
            ps_quote("a\u{2019}b\u{2018}"),
            "'a\u{2019}\u{2019}b\u{2018}\u{2018}'"
        );
        assert!(safe_cli_name("Платформа v2.0 core_x-1"));
        for bad in [
            "",
            "-",
            "-x",
            "--yes",
            "a'b",
            "a;b",
            "x$(id)",
            "a\"b",
            "a`b",
            &"я".repeat(129),
        ] {
            assert!(!safe_cli_name(bad), "{bad}");
        }
    }

    /// Строка в кавычках POSIX shell доходит до команды байт в байт (настоящий `sh`).
    #[cfg(unix)]
    #[test]
    fn sh_quote_roundtrip_real_shell() {
        for v in [
            "a'; rm -rf ~; '",
            "x$(id)`whoami`'\"",
            "''",
            "'",
            "пробел и \\ обратная черта",
            "$HOME ${PATH} !! *",
        ] {
            let o = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("printf %s {}", sh_quote(v)))
                .output()
                .unwrap();
            assert!(o.status.success(), "{v}");
            assert_eq!(String::from_utf8(o.stdout).unwrap(), v);
        }
    }

    /// M8: Kimi Code берёт шаблон Codex; фрагмент `config.toml` — TOML с одними полями схемы Kimi.
    #[test]
    fn kimi_template_and_config() {
        for lang in Lang::ALL {
            assert_eq!(
                template_key(AgentKind::Kimi, lang),
                template_key(AgentKind::Codex, lang)
            );
        }
        assert_eq!(AgentKind::parse("kimi"), Some(AgentKind::Kimi));
        assert!(!AgentKind::TEMPLATED.contains(&AgentKind::Kimi));
        let doc: toml::Table = toml::from_str(&kimi_config()).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), kimi_hooks().len());
        for h in hooks {
            let keys: Vec<&str> = h.as_table().unwrap().keys().map(String::as_str).collect();
            assert!(
                keys.iter()
                    .all(|k| ["event", "matcher", "command", "timeout"].contains(k)),
                "{keys:?}"
            );
        }
        let c = init_cmd(&InitCmd {
            url: "http://h:1",
            token: None,
            agent: AgentKind::Kimi,
            solution: None,
            registered: false,
            hooks: true,
            mcp: true,
            lang: Lang::Ru,
            local: true,
            compact: None,
        });
        assert_eq!(
            c["linux"],
            "zam init --url 'http://h:1' --agent kimi --url-to home --exclude-local --yes"
        );
    }

    /// M8.5: порог сжатия в однострочнике — `--compact <значение>` перед `--yes`; у AGENTS.md без
    /// хуков — нет; значение — как у `zam init --compact`.
    #[test]
    fn init_cmd_compact_flag() {
        let base = InitCmd {
            url: "http://h:1",
            token: None,
            agent: AgentKind::Codex,
            solution: None,
            registered: false,
            hooks: true,
            mcp: true,
            lang: Lang::Ru,
            local: false,
            compact: Some("auto"),
        };
        assert_eq!(
            init_cmd(&base)["linux"],
            "zam init --url 'http://h:1' --agent codex --compact auto --yes"
        );
        let agents = InitCmd {
            agent: AgentKind::Agents,
            ..base
        };
        assert!(
            !init_cmd(&agents)["linux"]
                .as_str()
                .unwrap()
                .contains("--compact")
        );
        assert_eq!(compact_value(" AUTO ").as_deref(), Some("auto"));
        assert_eq!(compact_value("150k").as_deref(), Some("150000"));
        assert_eq!(compact_value("200000").as_deref(), Some("200000"));
        for bad in ["", "99999", "x", "1000001", "auto; rm -rf ~"] {
            assert_eq!(compact_value(bad), None, "{bad}");
        }
    }

    #[test]
    fn long_name_truncated() {
        let n = "я".repeat(128);
        let b = block_name(&n);
        assert_eq!(b.chars().count(), BLOCK_NAME_MAX_CHARS + 1);
        assert!(b.ends_with('…'));
        assert_eq!(block_name("короткое"), "короткое");
    }
}
