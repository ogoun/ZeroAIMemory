//! Классификация запроса агента (M9.1 §5.2, §7.3): сессия, ход, класс запроса, субагент, модель.
//!
//! - **Claude Code** — заголовки: сессия `x-claude-code-session-id`, ход
//!   `x-claude-code-prompt-id`, класс `x-claude-code-request-class` (сжатие — `compaction`),
//!   субагент `x-claude-code-agent-id`.
//! - **Codex** — JSON заголовка `x-codex-turn-metadata`: сессия `session_id`, ход `turn_id`, класс
//!   `request_kind` (сжатие — `compaction`), родитель `parent_thread_id`; субагент —
//!   `x-openai-subagent`; сжатие — ещё и `{"type": "compaction_trigger"}` последним в `input` тела.
//! - **Kimi Code** — сессия `prompt_cache_key` тела; JSON заголовка `x-msh-client-metadata`: ход
//!   `user_input_id`, сжатие `step_reason=compact`, субагент — `agent_role` не основного агента.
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
//! - Ход Kimi Code — `user_input_id`: один у всех шагов хода, новый ход начинается с
//!   `step_reason=turn_start`.
//! - Значения длиннее [`ID_MAX`] байт или с управляющими символами отбрасываются
//!   **[решение исполнителя M9.1]**: id уходят в шаги на сервер и в ключ файлов сессии.
//!   Заголовки авторизации не читаются.
use serde_json::Value;
use zam_core::proxy::RequestClass;

use crate::cmd::hook::Agent;

/// Наибольшая длина id и имени класса, байт (модуль).
const ID_MAX: usize = 256;
/// `agent_role` основного агента Kimi Code; другая роль — субагент **[решение исполнителя M9.1:
/// значение проверить живой пробой — §7.3 «проверить при реализации»]**.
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
            class: RequestClass::Main,
            sub_id: None,
            model: None,
            compaction: false,
            parent_session: None,
        }
    }
}

/// Значение заголовка `name` (регистр имени не важен) как текст UTF-8.
fn header<'a>(headers: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| std::str::from_utf8(v).ok())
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
            info.class = match id(header(headers, "x-claude-code-request-class")) {
                Some(c) => RequestClass::from_wire(&c),
                None if info.sub_id.is_some() => RequestClass::Subagent,
                None => RequestClass::Main,
            };
        }
        Agent::Codex => {
            let meta = json_header(headers, "x-codex-turn-metadata");
            let meta = meta.as_ref();
            info.session_id = field(meta, "session_id");
            info.turn_key = field(meta, "turn_id");
            info.parent_session = field(meta, "parent_thread_id");
            info.sub_id = id(header(headers, "x-openai-subagent"));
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
    info.compaction = info.class == RequestClass::Compaction;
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
            info.class = if field(meta, "step_reason").as_deref() == Some("compact") {
                RequestClass::Compaction
            } else if sub.is_some() {
                RequestClass::Subagent
            } else {
                RequestClass::Main
            };
            info.sub_id = sub;
        }
    }
    info.compaction = info.class == RequestClass::Compaction;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §5.2, §7.3: заголовки и тела трёх агентов из `headers_*.json` → сессия, ход, класс,
    /// субагент, родитель, модель, признак сжатия: `compaction` у Claude Code,
    /// `request_kind: "compaction"` и `compaction_trigger` у Codex, `step_reason: "compact"` у
    /// Kimi Code. Регистр имён заголовков не важен; `authorization` в сведения не попадает.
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
}
