//! Хуки `zam` у агентов и их сроки (M8.7 §2.1): событие агента → команда `zam hook <вид>` → срок
//! у агента, с. Одна таблица на сервер и клиент:
//!
//! - сервер строит из неё фрагменты `GET /agent-setup` (`claude_settings`, `codex_hooks`,
//!   `kimi_config`; `zam_server::agent_setup`) — состав событий, их порядок и сроки;
//! - `zam init` поднимает до неё срок каждого нашего хука из ответа сервера — «пол» клиента
//!   ([`HookAgent::timeout_s`]): клиент новее сервера не пишет агенту сроки, которых не дождутся
//!   его хуки (найдено 2026-12-02: клиент 0.0.28 с бюджетом старта 3 с и сервер 0.0.27 записали
//!   старт 2 с — хук ограничен сроком агента минус 300 мс).
//!
//! Хук сам ограничивает свой бюджет сроком агента минус 300 мс (§2.2), поэтому срок у агента —
//! запас, а не ожидание: `session-start` — 15 (бюджет до 3 с, после `compact`/`resume` — до 8 с),
//! `subagent-start` и `subagent-stop` (M8.8) — 10 (3 с), ошибка `post-tool` — 5 (2 с),
//! `checkpoint` — 10 (2–3 с), `prompt` —
//! 130 (справка препроцессинга, M8.4 §3), `pre-tool` и `post-tool` успеха — 1 (без сети, 50 мс).
//! До M8.7 — по 2 с, и хуки с сервером в LAN теряли подсказки по сроку.

/// Срок хука запроса `UserPromptSubmit` у агента, с (M8.4 §3): хук с локальным препроцессингом
/// ждёт справку `budget_ms + 1500` мс (`budget_ms` — до 120 с), агент — не дольше, чем хук сам
/// себя ограничивает; без препроцессинга хук укладывается в свой бюджет, и агент ждёт столько,
/// сколько хук работает. До M8.4 — 2 с: такой срок хук находит в файле агента и препроцессинг не
/// запрашивает (`zam-cli`, `hook::agent_timeout`).
pub const PROMPT_HOOK_TIMEOUT_S: u32 = 130;
/// Срок `session-start`, с (бюджет до 3 с, после `compact`/`resume` — до 8 с).
pub const SESSION_START_HOOK_TIMEOUT_S: u32 = 15;
/// Срок `subagent-start`, с (бюджет 3 с).
pub const SUBAGENT_START_HOOK_TIMEOUT_S: u32 = 10;
/// Срок `subagent-stop`, с (бюджет 3 с: разбор журнала субагента и снимок его сессии, M8.8 §2.3).
pub const SUBAGENT_STOP_HOOK_TIMEOUT_S: u32 = 10;
/// Срок `post-tool` с ошибкой инструмента, с (бюджет 2 с); у Codex — и `PostToolUse`: тот же
/// обработчик принимает и ошибку (сетевой вызов).
pub const POST_TOOL_FAILURE_HOOK_TIMEOUT_S: u32 = 5;
/// Срок `checkpoint`, с (бюджет 2–3 с).
pub const CHECKPOINT_HOOK_TIMEOUT_S: u32 = 10;
/// `pre-tool` и `post-tool` успеха — локально, без сети (бюджет 50 мс), с.
pub const LOCAL_HOOK_TIMEOUT_S: u32 = 1;

/// Хук `zam` у агента: событие агента, команда `zam hook <kind>` и срок у агента, с.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentHook {
    pub event: &'static str,
    pub kind: &'static str,
    pub timeout_s: u32,
}

const fn hook(event: &'static str, kind: &'static str, timeout_s: u32) -> AgentHook {
    AgentHook {
        event,
        kind,
        timeout_s,
    }
}

/// Хуки Claude Code (`.claude/settings.json`): ошибка инструмента — `PostToolUseFailure`, успех —
/// `PostToolUse`, обе — одна команда `post-tool`; снимок сессии (M6 §8а) — `checkpoint` и на
/// `PostCompact` (конспект сжатия) и `SessionEnd`; итог субагента (M8.8) — `subagent-stop` на
/// `SubagentStop`.
pub const CLAUDE_HOOKS: [AgentHook; 11] = [
    hook(
        "SessionStart",
        "session-start",
        SESSION_START_HOOK_TIMEOUT_S,
    ),
    hook("UserPromptSubmit", "prompt", PROMPT_HOOK_TIMEOUT_S),
    hook("PreToolUse", "pre-tool", LOCAL_HOOK_TIMEOUT_S),
    hook("PostToolUse", "post-tool", LOCAL_HOOK_TIMEOUT_S),
    hook(
        "PostToolUseFailure",
        "post-tool",
        POST_TOOL_FAILURE_HOOK_TIMEOUT_S,
    ),
    hook(
        "SubagentStart",
        "subagent-start",
        SUBAGENT_START_HOOK_TIMEOUT_S,
    ),
    hook(
        "SubagentStop",
        "subagent-stop",
        SUBAGENT_STOP_HOOK_TIMEOUT_S,
    ),
    hook("Stop", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    hook("PreCompact", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    hook("PostCompact", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    hook("SessionEnd", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
];

/// Хуки Codex (`.codex/hooks.json`): у Codex нет `PostToolUseFailure` — `post-tool` на
/// `PostToolUse` принимает и ошибку (различается по `tool_response`), поэтому его срок — как у
/// ошибки, [`POST_TOOL_FAILURE_HOOK_TIMEOUT_S`] **[решение исполнителя M8.7]**; `PostCompact` у
/// Codex конспекта не несёт — не подключается.
pub const CODEX_HOOKS: [AgentHook; 9] = [
    hook(
        "SessionStart",
        "session-start",
        SESSION_START_HOOK_TIMEOUT_S,
    ),
    hook("UserPromptSubmit", "prompt", PROMPT_HOOK_TIMEOUT_S),
    hook("PreToolUse", "pre-tool", LOCAL_HOOK_TIMEOUT_S),
    hook("PostToolUse", "post-tool", POST_TOOL_FAILURE_HOOK_TIMEOUT_S),
    hook(
        "SubagentStart",
        "subagent-start",
        SUBAGENT_START_HOOK_TIMEOUT_S,
    ),
    hook(
        "SubagentStop",
        "subagent-stop",
        SUBAGENT_STOP_HOOK_TIMEOUT_S,
    ),
    hook("Stop", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    hook("PreCompact", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
    hook("SessionEnd", "checkpoint", CHECKPOINT_HOOK_TIMEOUT_S),
];

/// Хуки Kimi Code (`[[hooks]]` пользовательского `config.toml`, M8) — как у Claude Code; срок —
/// целое 1–600 по схеме Kimi.
pub const KIMI_HOOKS: [AgentHook; 11] = CLAUDE_HOOKS;

/// Агент с хуками `zam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookAgent {
    Claude,
    Codex,
    Kimi,
}

impl HookAgent {
    pub const ALL: [HookAgent; 3] = [HookAgent::Claude, HookAgent::Codex, HookAgent::Kimi];

    /// Хуки агента в порядке фрагмента сервера; событие — не больше одного раза.
    pub fn hooks(self) -> &'static [AgentHook] {
        match self {
            HookAgent::Claude => &CLAUDE_HOOKS,
            HookAgent::Codex => &CODEX_HOOKS,
            HookAgent::Kimi => &KIMI_HOOKS,
        }
    }

    /// Срок хука `zam hook <kind>` на событии `event` агента по таблице, с; такого хука в таблице
    /// нет — `None`.
    pub fn timeout_s(self, event: &str, kind: &str) -> Option<u32> {
        self.hooks()
            .iter()
            .find(|h| h.event == event && h.kind == kind)
            .map(|h| h.timeout_s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Событие у агента — один раз (фрагмент сервера — объект по событиям); сроки — в пределах
    /// схемы Kimi (1–600); наибольший бюджет сетевого хука (M8.7 §2.1, `zam-cli`
    /// `Kind::budget_ms`) вмещается в срок с запасом 300 мс (§2.2); хуки без сети — 1 с.
    #[test]
    fn table_is_consistent() {
        for agent in HookAgent::ALL {
            let hooks = agent.hooks();
            for (i, h) in hooks.iter().enumerate() {
                assert!(
                    hooks[..i].iter().all(|x| x.event != h.event),
                    "{agent:?}: {} дважды",
                    h.event
                );
                assert!((1..=600).contains(&h.timeout_s), "{agent:?}: {h:?}");
                let local = h.kind == "pre-tool"
                    || (h.kind == "post-tool"
                        && h.event == "PostToolUse"
                        && agent != HookAgent::Codex);
                let budget_ms = match h.kind {
                    _ if local => 0,
                    "session-start" => 8000,
                    "subagent-start" | "subagent-stop" | "checkpoint" => 3000,
                    _ => 2000,
                };
                if local {
                    assert_eq!(h.timeout_s, LOCAL_HOOK_TIMEOUT_S, "{agent:?}: {h:?}");
                } else {
                    assert!(h.timeout_s * 1000 >= budget_ms + 300, "{agent:?}: {h:?}");
                }
            }
        }
    }

    /// Пол клиента: срок по событию и команде; `post-tool` на `PostToolUse` — 1 с у Claude Code и
    /// Kimi (успех, без сети), 5 с у Codex (принимает и ошибку); чужая пара — `None`.
    #[test]
    fn timeout_by_event_and_kind() {
        let c = HookAgent::Claude;
        assert_eq!(c.timeout_s("SessionStart", "session-start"), Some(15));
        assert_eq!(c.timeout_s("UserPromptSubmit", "prompt"), Some(130));
        assert_eq!(c.timeout_s("PostToolUse", "post-tool"), Some(1));
        assert_eq!(c.timeout_s("PostToolUseFailure", "post-tool"), Some(5));
        assert_eq!(c.timeout_s("PostCompact", "checkpoint"), Some(10));
        assert_eq!(
            HookAgent::Codex.timeout_s("PostToolUse", "post-tool"),
            Some(5)
        );
        assert_eq!(
            HookAgent::Codex.timeout_s("PostToolUseFailure", "post-tool"),
            None
        );
        assert_eq!(
            HookAgent::Codex.timeout_s("PostCompact", "checkpoint"),
            None
        );
        assert_eq!(
            HookAgent::Kimi.timeout_s("PostToolUse", "post-tool"),
            Some(1)
        );
        assert_eq!(
            HookAgent::Kimi.timeout_s("SubagentStart", "subagent-start"),
            Some(10)
        );
        for a in HookAgent::ALL {
            assert_eq!(
                a.timeout_s("SubagentStop", "subagent-stop"),
                Some(10),
                "{a:?}"
            );
        }
        assert_eq!(c.timeout_s("SessionStart", "prompt"), None);
        assert_eq!(c.timeout_s("Notification", "checkpoint"), None);
    }
}
