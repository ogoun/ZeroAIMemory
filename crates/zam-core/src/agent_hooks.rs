//! Хуки `zam` у агентов и их сроки (M8.7 §2.1): событие агента → команда `zam hook <вид>` → срок
//! у агента, с. Одна таблица на сервер и клиент:
//!
//! - сервер строит из неё фрагменты `GET /agent-setup` (`claude_settings`, `codex_hooks`,
//!   `kimi_config`; `zam_server::agent_setup`) — состав событий, их порядок и сроки;
//! - `zam init` поднимает до неё срок каждого нашего хука из ответа сервера — «пол» клиента
//!   ([`HookAgent::timeout_s`]): клиент новее сервера не пишет агенту сроки, которых не дождутся
//!   его хуки (старый сервер писал короткий срок, и хук упирался в срок агента минус запас).
//!
//! **Принцип** (решение владельца 2026-12-04, M8.9 T10): срок у агента — щедрый верхний предел
//! ожидания, а не цель. Хук сам ограничивает свой бюджет сроком агента минус 1000 мс (запас на
//! запуск процесса и шаг таймера, `zam-cli` `hook::agent_timeout`) и выходит, как только готов:
//! быстрый путь не замедляется, а подсказка, дайджест или снимок не теряются только потому, что
//! агент снял хук по сроку (медленное железо, занятая машина, повторы при сбое сети). Сроки и
//! бюджеты (`zam-cli` `Kind::budget_ms`):
//!
//! | Хук | Срок у агента, с | Бюджет хука |
//! |---|---|---|
//! | `session-start` | 60 | 15 с, после `compact`/`resume` — 30 с |
//! | `prompt` | 330 | [`PROMPT_HOOK_BUDGET_MS`] без препроцессинга; справка — `budget_ms + 1500` мс |
//! | ошибка `post-tool` (у Codex — весь `PostToolUse`) | 30 | 10 с |
//! | `subagent-start`, `subagent-stop` | 30 | 15 с |
//! | `checkpoint` (`Stop`, `PreCompact`, `PostCompact`, `SessionEnd`) | 60 | 10 с на `Stop`, 20 с на прочих |
//! | `checkpoint` на `SessionEnd` у Codex | 3 ([`CODEX_SESSION_END_HOOK_TIMEOUT_S`]) | до 2 с |
//! | `pre-tool`, успех `post-tool` | 30 | 50 мс, без сети |
//!
//! У `pre-tool` и успеха `post-tool` бюджет 50 мс — инвариант: срок 30 с покрывает только запуск
//! процесса на занятой машине (агент снимал хук со сроком 1 с, а сам `zam` укладывался в 10–80 мс).
//! Kimi Code принимает целое 1–600: все сроки в этих пределах.

/// Срок хука запроса `UserPromptSubmit` у агента, с (M8.4 §3, M8.9 T11): хук с локальным
/// препроцессингом ждёт справку `budget_ms + 1500` мс (`budget_ms` — до 300 с, итого до 301,5 с),
/// плюс запас хука на ожидание 0,5 с и на запуск 1 с (`zam-cli` `hook::agent_timeout`); 330 с
/// вмещают это с запасом, Kimi Code принимает до 600. Агент ждёт не дольше, чем хук сам себя
/// ограничивает; без препроцессинга хук укладывается в свой бюджет [`PROMPT_HOOK_BUDGET_MS`], и
/// агент ждёт столько, сколько хук работает. Срок, меньший нужного справке, хук находит в файле
/// агента и препроцессинг не запрашивает (`zam-cli`, `hook::agent_timeout`).
pub const PROMPT_HOOK_TIMEOUT_S: u32 = 330;
/// Бюджет хука запроса без препроцессинга, мс: его берёт клиент (`zam-cli` `Kind::budget_ms`) и
/// сервер (пробы ночной проверки).
pub const PROMPT_HOOK_BUDGET_MS: u64 = 10_000;
/// Срок `session-start`, с (бюджет 15 с, после `compact`/`resume` — 30 с).
pub const SESSION_START_HOOK_TIMEOUT_S: u32 = 60;
/// Срок `subagent-start`, с (бюджет 15 с).
pub const SUBAGENT_START_HOOK_TIMEOUT_S: u32 = 30;
/// Срок `subagent-stop`, с (бюджет 15 с: разбор журнала субагента и снимок его сессии, M8.8 §2.3).
pub const SUBAGENT_STOP_HOOK_TIMEOUT_S: u32 = 30;
/// Срок `post-tool` с ошибкой инструмента, с (бюджет 10 с); у Codex — и `PostToolUse`: тот же
/// обработчик принимает и ошибку (сетевой вызов).
pub const POST_TOOL_FAILURE_HOOK_TIMEOUT_S: u32 = 30;
/// Срок `checkpoint`, с (бюджет 10 с на `Stop`, 20 с на `PreCompact`, `PostCompact`,
/// `SessionEnd`).
pub const CHECKPOINT_HOOK_TIMEOUT_S: u32 = 60;
/// Срок `checkpoint` на `SessionEnd` у Codex, с: по документации Codex срок этого события не
/// больше 3 с — больший агент не примет. Единственный срок, который `zam init` опускает
/// ([`HookAgent::max_timeout_s`]), а не только поднимает.
pub const CODEX_SESSION_END_HOOK_TIMEOUT_S: u32 = 3;
/// `pre-tool` и `post-tool` успеха — локально, без сети (бюджет 50 мс), с: срок — запас на
/// запуск процесса на занятой машине.
pub const LOCAL_HOOK_TIMEOUT_S: u32 = 30;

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
/// Codex конспекта не несёт — не подключается; `SessionEnd` — не больше 3 с
/// ([`CODEX_SESSION_END_HOOK_TIMEOUT_S`]).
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
    hook("SessionEnd", "checkpoint", CODEX_SESSION_END_HOOK_TIMEOUT_S),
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

    /// Наибольший срок, который агент принимает у хука `zam hook <kind>` на событии `event`, с:
    /// `SessionEnd` у Codex — [`CODEX_SESSION_END_HOOK_TIMEOUT_S`] (предел самого агента; `zam
    /// init` опускает до него и прежнюю запись больше); у прочих — `None` (предела нет, сроки
    /// только поднимаются).
    pub fn max_timeout_s(self, event: &str, kind: &str) -> Option<u32> {
        (self == HookAgent::Codex && event == "SessionEnd" && kind == "checkpoint")
            .then_some(CODEX_SESSION_END_HOOK_TIMEOUT_S)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Событие у агента — один раз (фрагмент сервера — объект по событиям); сроки — в пределах
    /// схемы Kimi (1–600); наибольший бюджет сетевого хука (`zam-cli` `Kind::budget_ms`)
    /// вмещается в срок с запасом 1000 мс (`AGENT_MARGIN_MS`); хуки без сети — 30 с; `SessionEnd`
    /// у Codex — не больше его предела 3 с.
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
                let budget_ms: u64 = match (h.kind, h.event) {
                    _ if local => 0,
                    ("session-start", _) => 30_000,
                    ("subagent-start" | "subagent-stop", _) => 15_000,
                    ("checkpoint", "Stop") => 10_000,
                    // `SessionEnd` у Codex — его предел 3 с, бюджет ограничит срок агента
                    ("checkpoint", _) if agent.max_timeout_s(h.event, h.kind).is_some() => 2_000,
                    ("checkpoint", _) => 20_000,
                    ("prompt", _) => PROMPT_HOOK_BUDGET_MS,
                    _ => 10_000,
                };
                if local {
                    assert_eq!(h.timeout_s, LOCAL_HOOK_TIMEOUT_S, "{agent:?}: {h:?}");
                } else {
                    assert!(
                        u64::from(h.timeout_s) * 1000 >= budget_ms + 1000,
                        "{agent:?}: {h:?}"
                    );
                }
                if let Some(max) = agent.max_timeout_s(h.event, h.kind) {
                    assert!(h.timeout_s <= max, "{agent:?}: {h:?}");
                }
            }
        }
    }

    /// M8.9 T10: сроки таблицы — щедрые пределы; `SessionEnd` у Codex — 3 с и предел 3 с; бюджет
    /// хука запроса без препроцессинга — 10 с.
    #[test]
    fn generous_timeouts_t10() {
        assert_eq!(LOCAL_HOOK_TIMEOUT_S, 30);
        assert_eq!(POST_TOOL_FAILURE_HOOK_TIMEOUT_S, 30);
        assert_eq!(SESSION_START_HOOK_TIMEOUT_S, 60);
        assert_eq!(SUBAGENT_START_HOOK_TIMEOUT_S, 30);
        assert_eq!(SUBAGENT_STOP_HOOK_TIMEOUT_S, 30);
        assert_eq!(CHECKPOINT_HOOK_TIMEOUT_S, 60);
        // M8.9 T11: справка препроцессинга — до 300 с (`budget_ms`) + 1,5 с + запасы хука
        assert_eq!(PROMPT_HOOK_TIMEOUT_S, 330);
        assert_eq!(CODEX_SESSION_END_HOOK_TIMEOUT_S, 3);
        assert_eq!(PROMPT_HOOK_BUDGET_MS, 10_000);
        let x = HookAgent::Codex;
        assert_eq!(x.timeout_s("SessionEnd", "checkpoint"), Some(3));
        assert_eq!(x.max_timeout_s("SessionEnd", "checkpoint"), Some(3));
        assert_eq!(x.max_timeout_s("Stop", "checkpoint"), None);
        for a in [HookAgent::Claude, HookAgent::Kimi] {
            assert_eq!(a.timeout_s("SessionEnd", "checkpoint"), Some(60), "{a:?}");
            assert_eq!(a.max_timeout_s("SessionEnd", "checkpoint"), None, "{a:?}");
        }
    }

    /// Пол клиента: срок по событию и команде; `post-tool` на `PostToolUse` — 30 с у всех (у
    /// Claude Code и Kimi — успех без сети, у Codex — и ошибка); чужая пара — `None`.
    #[test]
    fn timeout_by_event_and_kind() {
        let c = HookAgent::Claude;
        assert_eq!(c.timeout_s("SessionStart", "session-start"), Some(60));
        assert_eq!(c.timeout_s("UserPromptSubmit", "prompt"), Some(330));
        assert_eq!(c.timeout_s("PreToolUse", "pre-tool"), Some(30));
        assert_eq!(c.timeout_s("PostToolUse", "post-tool"), Some(30));
        assert_eq!(c.timeout_s("PostToolUseFailure", "post-tool"), Some(30));
        assert_eq!(c.timeout_s("PostCompact", "checkpoint"), Some(60));
        assert_eq!(
            HookAgent::Codex.timeout_s("PostToolUse", "post-tool"),
            Some(30)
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
            Some(30)
        );
        assert_eq!(
            HookAgent::Kimi.timeout_s("SubagentStart", "subagent-start"),
            Some(30)
        );
        for a in HookAgent::ALL {
            assert_eq!(
                a.timeout_s("SubagentStop", "subagent-stop"),
                Some(30),
                "{a:?}"
            );
        }
        assert_eq!(c.timeout_s("SessionStart", "prompt"), None);
        assert_eq!(c.timeout_s("Notification", "checkpoint"), None);
    }
}
