//! Классификация запроса агента (M9.1 §5.2, §7.3): сессия, ход, класс запроса, субагент, модель.
//!
//! - **Claude Code** — заголовки (документация протокола шлюза Claude Code): сессия
//!   `x-claude-code-session-id`, ход `x-claude-code-prompt-id`, класс
//!   `x-claude-code-request-class`, субагент `x-claude-code-agent-id`.
//!   - Класс `workflow` (агент внутри workflow) — `subagent` **[решение контроллера M9.1]**: его
//!     содержимое пишется, как у субагента (§8.1 пишет только `main` и `subagent`).
//!   - Сжатие — класс `compaction` или заголовок `x-claude-code-compaction` (`auto`, `manual`,
//!     `reactive`): он ставит признак сжатия всегда, а класс `compaction` — если заголовка класса
//!     нет **[решение контроллера M9.1]**.
//! - **Codex** — JSON заголовка `x-codex-turn-metadata`: сессия `session_id`, ход `turn_id`, класс
//!   `request_kind` (сжатие — `compaction`), родитель `parent_thread_id`; субагент —
//!   `x-openai-subagent` плюс стабильный `thread-id`, если его шлёт текущая версия Codex; сжатие —
//!   ещё и `{"type": "compaction_trigger"}` последним в `input` тела.
//! - **Kimi Code** — сессия `prompt_cache_key` тела; JSON заголовка `x-msh-client-metadata`
//!   (исходник Kimi Code `requestMetadata.ts`, i:01M98RECAGEQK94NSX25T87CFB):
//!   - `step_reason` — `turn_start | tool_results | compact`; есть только у шагов хода и у сжатия;
//!   - `agent_role` — `main | btw | tower_worker | swarm_member | subagent | other`; `main` —
//!     только у главного агента;
//!   - ход — `user_input_id`.
//!
//!   Класс: `step_reason=compact` — `compaction`; метаданные есть, `step_reason` нет (служебная
//!   операция, например подсказка следующего запроса) — `auxiliary`; роль не `main` — `subagent`
//!   (`sub_id` — роль); иначе `main`. Метаданных нет совсем — `main`
//!   **[решение исполнителя M9.1]**.
//!
//! - [`classify_headers`] — всё, что видно по заголовкам до передачи (Claude Code, Codex). У Kimi
//!   Code id сессии есть только в теле, поэтому его метаданные (`x-msh-client-metadata`) разбирает
//!   [`classify_body`] вместе с телом.
//! - [`classify_body`] — модель, у Codex — `compaction_trigger` и id сессии из `prompt_cache_key`,
//!   если метаданных хода нет **[решение исполнителя M9.1]**.
//! - Класс: незнакомое имя хранится как есть ([`RequestClass::Other`]); у Codex `request_kind`
//!   `turn` — `main` (с `x-openai-subagent` — `subagent`), `compaction` — `compaction`, прочие
//!   (`prewarm`, `memory`) — исходной строкой **[решение исполнителя M9.1]**. Нет сведений о
//!   классе — `main` (у Claude Code с `x-claude-code-agent-id` — `subagent`).
//! - **Новый ход** **[решение контроллера M9.1]**: у Claude Code и Codex — смена `turn_key`
//!   ([`ReqInfo::turn_start`] всегда `false`). У Kimi Code — [`ReqInfo::turn_start`]
//!   (`step_reason=turn_start`), даже при прежнем `turn_key`: ход, начатый системой
//!   (`goal_continuation`, `cron`, `background_task`), несёт `user_input_id` прошлого хода.
//! - Значения длиннее [`ID_MAX`] байт или с управляющими символами отбрасываются
//!   **[решение исполнителя M9.1]**: id уходят в шаги на сервер и в ключ файлов сессии.
//!   Заголовки авторизации не читаются.
use serde_json::Value;
use zam_core::proxy::RequestClass;

use super::http::header;
use crate::cmd::hook::Agent;

/// Наибольшая длина id и имени класса, байт (модуль).
const ID_MAX: usize = 256;
/// `agent_role` главного агента Kimi Code (`agentId === MAIN_AGENT_ID`); другая роль — субагент.
const KIMI_MAIN_ROLE: &str = "main";

/// Сведения о запросе агента (§7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReqInfo {
    /// Агент маршрута.
    pub agent: Agent,
    /// Id сессии агента.
    pub session_id: Option<String>,
    /// Ключ хода: новый — новый запрос пользователя.
    pub turn_key: Option<String>,
    /// Запрос открывает новый ход и при прежнем `turn_key` (Kimi Code: `step_reason=turn_start`);
    /// у Claude Code и Codex — всегда `false` (модуль).
    pub turn_start: bool,
    /// Класс запроса.
    pub class: RequestClass,
    /// Субагент: id (Claude Code), вид (Codex) или роль (Kimi Code).
    pub sub_id: Option<String>,
    /// Модель из тела.
    pub model: Option<String>,
    /// Запрос сжатия истории.
    pub compaction: bool,
    /// Id сессии родителя (Codex: `parent_thread_id`).
    pub parent_session: Option<String>,
}

impl ReqInfo {
    /// Запрос агента без сведений: класс `main`.
    fn new(agent: Agent) -> ReqInfo {
        ReqInfo {
            agent,
            session_id: None,
            turn_key: None,
            turn_start: false,
            class: RequestClass::Main,
            sub_id: None,
            model: None,
            compaction: false,
            parent_session: None,
        }
    }
}

/// Заголовок `name` с объектом JSON.
fn json_header(headers: &[(String, Vec<u8>)], name: &str) -> Option<Value> {
    header(headers, name)
        .and_then(|v| serde_json::from_str::<Value>(v).ok())
        .filter(Value::is_object)
}

/// Id или имя без пробелов по краям; пустое, длиннее [`ID_MAX`] или с управляющими символами —
/// `None` (модуль).
fn id(v: Option<&str>) -> Option<String> {
    let v = v?.trim();
    let ok = !v.is_empty() && v.len() <= ID_MAX && !v.chars().any(char::is_control);
    ok.then(|| v.to_string())
}

/// Строковое поле `key` объекта метаданных как id.
fn field(meta: Option<&Value>, key: &str) -> Option<String> {
    id(meta.and_then(|m| m.get(key)).and_then(Value::as_str))
}

/// Сведения о запросе агента `agent` по заголовкам `headers` (модуль).
pub fn classify_headers(agent: Agent, headers: &[(String, Vec<u8>)]) -> ReqInfo {
    let mut info = ReqInfo::new(agent);
    match agent {
        Agent::Claude => {
            info.session_id = id(header(headers, "x-claude-code-session-id"));
            info.turn_key = id(header(headers, "x-claude-code-prompt-id"));
            info.sub_id = id(header(headers, "x-claude-code-agent-id"));
            info.compaction = id(header(headers, "x-claude-code-compaction")).is_some();
            info.class = match id(header(headers, "x-claude-code-request-class")).as_deref() {
                Some("workflow") => RequestClass::Subagent,
                Some(c) => RequestClass::from_wire(c),
                None if info.compaction => RequestClass::Compaction,
                None if info.sub_id.is_some() => RequestClass::Subagent,
                None => RequestClass::Main,
            };
        }
        Agent::Codex => {
            let meta = json_header(headers, "x-codex-turn-metadata");
            let meta = meta.as_ref();
            info.session_id = field(meta, "session_id");
            info.turn_key = field(meta, "turn_id");
            info.parent_session = field(meta, "parent_thread_id")
                .or_else(|| id(header(headers, "x-codex-parent-thread-id")));
            info.sub_id = id(header(headers, "x-openai-subagent"));
            if let Some(kind) = info.sub_id.take() {
                let thread = id(header(headers, "thread-id"))
                    .filter(|thread| Some(thread) != info.session_id.as_ref());
                info.sub_id = Some(match thread {
                    Some(thread) => format!("{kind}:{thread}"),
                    None => kind,
                });
            }
            info.class = match field(meta, "request_kind").as_deref() {
                Some("compaction") => RequestClass::Compaction,
                Some("turn") | None if info.sub_id.is_some() => RequestClass::Subagent,
                Some("turn") | None => RequestClass::Main,
                Some(kind) => RequestClass::Other(kind.to_string()),
            };
        }
        // id сессии — только в теле: метаданные разбирает `classify_body` (модуль)
        Agent::Kimi => {}
    }
    info.compaction |= info.class == RequestClass::Compaction;
    info
}

/// Дополняет `info` по телу запроса `body` (JSON; не JSON — `Value::Null`) и заголовкам
/// `headers` (метаданные Kimi Code) (модуль).
pub fn classify_body(info: &mut ReqInfo, headers: &[(String, Vec<u8>)], body: &Value) {
    if let Some(m) = id(body.get("model").and_then(Value::as_str)) {
        info.model = Some(m);
    }
    let cache_key = || id(body.get("prompt_cache_key").and_then(Value::as_str));
    match info.agent {
        Agent::Claude => {}
        Agent::Codex => {
            if info.session_id.is_none() {
                info.session_id = cache_key();
            }
            let last = body
                .get("input")
                .and_then(Value::as_array)
                .and_then(|a| a.last());
            if last.and_then(|i| i.get("type")).and_then(Value::as_str)
                == Some("compaction_trigger")
            {
                info.class = RequestClass::Compaction;
            }
        }
        Agent::Kimi => {
            if let Some(s) = cache_key() {
                info.session_id = Some(s);
            }
            let meta = json_header(headers, "x-msh-client-metadata");
            let meta = meta.as_ref();
            if let Some(t) = field(meta, "user_input_id") {
                info.turn_key = Some(t);
            }
            let sub = field(meta, "agent_role").filter(|r| r != KIMI_MAIN_ROLE);
            let step = field(meta, "step_reason");
            info.turn_start = step.as_deref() == Some("turn_start");
            info.class = match step.as_deref() {
                Some("compact") => RequestClass::Compaction,
                // метаданные есть, а шага нет — служебная операция (модуль)
                None if meta.is_some() => RequestClass::Auxiliary,
                _ if sub.is_some() => RequestClass::Subagent,
                _ => RequestClass::Main,
            };
            info.sub_id = sub;
        }
    }
    info.compaction |= info.class == RequestClass::Compaction;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §5.2, §7.3: заголовки и тела трёх агентов из `headers_*.json` → сессия, ход, начало хода,
    /// класс, субагент, родитель, модель, признак сжатия: класс `compaction` и заголовок
    /// `x-claude-code-compaction` у Claude Code (класс `workflow` — `subagent`),
    /// `request_kind: "compaction"` и `compaction_trigger` у Codex, `step_reason: "compact"` у
    /// Kimi Code (метаданные без `step_reason` — `auxiliary`). Регистр имён заголовков не важен;
    /// `authorization` в сведения не попадает. Нет `turn_start` в ожидании — `false`.
    #[test]
    fn classify_tables() {
        let tables = [
            (
                Agent::Claude,
                include_str!("../../../tests/fixtures/proxy/headers_claude.json"),
            ),
            (
                Agent::Codex,
                include_str!("../../../tests/fixtures/proxy/headers_codex.json"),
            ),
            (
                Agent::Kimi,
                include_str!("../../../tests/fixtures/proxy/headers_kimi.json"),
            ),
        ];
        // фиктивный секрет — склейкой во время выполнения
        let secret = ["Bearer ", "sk-", "fixture-", "secret"].concat();
        for (agent, json) in tables {
            let cases: Vec<Value> = serde_json::from_str(json).unwrap();
            assert!(cases.len() >= 4, "{}", agent.name());
            for c in &cases {
                let name = format!("{}: {}", agent.name(), c["case"].as_str().unwrap());
                let mut h: Vec<(String, Vec<u8>)> = c["headers"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().as_bytes().to_vec()))
                    .collect();
                h.push(("Authorization".to_string(), secret.clone().into_bytes()));
                let mut info = classify_headers(agent, &h);
                classify_body(&mut info, &h, &c["body"]);
                let e = &c["expect"];
                let s = |k: &str| e[k].as_str().map(str::to_string);
                assert_eq!(info.agent, agent, "{name}");
                assert_eq!(info.session_id, s("session_id"), "{name}");
                assert_eq!(info.turn_key, s("turn_key"), "{name}");
                let turn_start = e["turn_start"].as_bool().unwrap_or(false);
                assert_eq!(info.turn_start, turn_start, "{name}");
                let class = RequestClass::from_wire(e["class"].as_str().unwrap());
                assert_eq!(info.class, class, "{name}");
                assert_eq!(info.sub_id, s("sub_id"), "{name}");
                assert_eq!(info.parent_session, s("parent_session"), "{name}");
                assert_eq!(info.model, s("model"), "{name}");
                assert_eq!(
                    info.compaction,
                    e["compaction"].as_bool().unwrap(),
                    "{name}"
                );
                assert!(!format!("{info:?}").contains(&secret), "{name}");
            }
        }
        // негодные значения не становятся id; тело не JSON ничего не меняет
        let h = vec![(
            "x-claude-code-session-id".to_string(),
            format!(" {} ", "a".repeat(ID_MAX + 1)).into_bytes(),
        )];
        let mut info = classify_headers(Agent::Claude, &h);
        assert_eq!(info.session_id, None);
        let before = info.clone();
        classify_body(&mut info, &h, &Value::Null);
        assert_eq!(info, before);
        assert_eq!(id(Some(" s\u{7}x ")), None);
        assert_eq!(id(Some("  ")), None);
        assert_eq!(id(Some(" sess-1 ")).as_deref(), Some("sess-1"));
    }

    #[test]
    fn codex_thread_id_distinguishes_subagents() {
        let headers = |thread: &str, with_parent_header: bool| {
            let mut h = vec![
                (
                    "x-codex-turn-metadata".to_string(),
                    serde_json::json!({"session_id": "parent-fx", "turn_id": "turn-fx"})
                        .to_string()
                        .into_bytes(),
                ),
                ("x-openai-subagent".to_string(), b"collab_spawn".to_vec()),
                ("thread-id".to_string(), thread.as_bytes().to_vec()),
            ];
            if with_parent_header {
                h.push((
                    "x-codex-parent-thread-id".to_string(),
                    b"parent-fx".to_vec(),
                ));
            }
            h
        };
        let a = classify_headers(Agent::Codex, &headers("child-a", true));
        let b = classify_headers(Agent::Codex, &headers("child-b", false));
        assert_eq!(a.sub_id.as_deref(), Some("collab_spawn:child-a"));
        assert_eq!(b.sub_id.as_deref(), Some("collab_spawn:child-b"));
        assert_eq!(a.parent_session.as_deref(), Some("parent-fx"));
        assert_eq!(a.class, RequestClass::Subagent);
    }

    /// Решение контроллера M9.1: новый ход Kimi Code — по `step_reason=turn_start`, а не по смене
    /// `user_input_id`. Два хода с одним `user_input_id` (второй начат системой —
    /// `goal_continuation`) — оба `turn_start`; шаг `tool_results` — нет; ключ хода — тот же.
    #[test]
    fn kimi_turn_start_by_step_reason() {
        let req = |trigger: &str, step: &str| {
            let meta = serde_json::json!({
                "agent_role": "main",
                "turn_trigger": trigger,
                "step_reason": step,
                "user_input_id": "input-fx-1"
            });
            let h = vec![(
                "x-msh-client-metadata".to_string(),
                meta.to_string().into_bytes(),
            )];
            let body = serde_json::json!({"prompt_cache_key": "sess-kimi-fx-1"});
            let mut info = classify_headers(Agent::Kimi, &h);
            classify_body(&mut info, &h, &body);
            info
        };
        let first = req("user", "turn_start");
        let second = req("goal_continuation", "turn_start");
        let tools = req("user", "tool_results");
        for (info, start) in [(&first, true), (&second, true), (&tools, false)] {
            assert_eq!(info.turn_start, start, "{info:?}");
            assert_eq!(info.turn_key.as_deref(), Some("input-fx-1"));
            assert_eq!(info.class, RequestClass::Main);
        }
        for agent in [Agent::Claude, Agent::Codex] {
            assert!(!classify_headers(agent, &[]).turn_start);
        }
    }
}
