//! `zam hook subagent-start` (`SubagentStart` Claude Code и Codex; бюджет — 15 000 мс, не больше
//! срока хука у агента минус 1000 мс; M4.5 §9.4).
//!
//! - stdin: `session_id` (сессия родителя), `agent_id`, `agent_type` (поля — как у
//!   `subagent-stop`: у Kimi Code тип — `agent_name`);
//! - задача — старейшая запись очереди `spawn-<сессия>.json` с тем же `agent_type` (её пишет
//!   `pre-tool` на `Agent`/`Task`, [`cache::take_spawn`]); нет — пакет без `task`
//!   (мини-дайджест сервера);
//! - параллельно в общем бюджете: `POST /sessions {id: "<session>:<agent_id>", parent_id,
//!   agent_type, agent, solution}` и `POST /recall {event: "brief", session_id, parent_id,
//!   solution, task}`. Id длиннее 128 символов — `sub-<32 hex blake3>`; без `agent_id` — разовый
//!   `anon-<hex>` (M6 §16 п. 19, наблюдение zero-agent): показ пакета не отмечается в сессии
//!   родителя и не гасит его подсказки к тем же записям;
//! - журнал сессии родителя — `subagent {agent_type, agent_id}` (ключ `session_journal`);
//! - вывод — `additionalContext` с `hookEventName: SubagentStart`. У Claude текст попадает в
//!   контекст субагента (документировано); у Codex адресат не подтверждён — ⚠️ проверить на
//!   машине владельца. У Kimi Code (M8) — только журнал сессии: текст `SubagentStart` Kimi
//!   2.7.3 до модели не доводит.
//!
//! Ключ `subagent_start` выключен — тишина и без сети (запись очереди берётся всё равно, чтобы
//! не досталась следующему субагенту). Сервер недоступен, тайм-аут, нет сессии — тишина.
//!
//! M8.8: взятая задача — и в `subtask-<сессия субагента>.json` для `subagent-stop` (итог
//! субагента с его задачей, [`super::subagent_stop::save_task`]); у Kimi Code — тоже, если во
//! входе есть `agent_id` (без него задачу возьмёт из очереди сам `subagent-stop`).
use serde_json::{Value, json};

use super::cache;
use super::input::Input;
use super::journal::{self, Ev};
use super::output::Output;
use super::{Env, Flag, Kind, Settings};

/// Предел id сессии на сервере, символов.
const SESSION_ID_MAX: usize = 128;

/// Id сессии субагента: `<session>:<agent_id>`, длиннее предела — `sub-<32 hex blake3>`.
pub fn subagent_session_id(session: &str, agent_id: &str) -> String {
    let id = format!("{session}:{agent_id}");
    if id.chars().count() <= SESSION_ID_MAX {
        return id;
    }
    let h = blake3::hash(id.as_bytes()).to_hex();
    format!("sub-{}", &h[..32])
}

/// Разовый `agent_id` субагента, когда агент его не прислал: `anon-<время нс><pid>` в hex —
/// своя сессия на каждый запуск.
fn anon_agent_id() -> String {
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("anon-{ns:x}{:x}", std::process::id())
}

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    let Some(session) = inp.session_id.as_deref() else {
        return Output::Empty;
    };
    // те же поля, что у `subagent-stop` (Kimi Code присылает тип в `agent_name`)
    let agent_type = super::subagent_stop::field(inp, &super::subagent_stop::AGENT_TYPE_KEYS)
        .unwrap_or_default();
    let agent_id = super::subagent_stop::field(inp, &super::subagent_stop::AGENT_ID_KEYS);
    if s.flag_on(Flag::SessionJournal) {
        let ev = Ev::Subagent {
            agent_type: agent_type.clone(),
            agent_id: agent_id.clone().unwrap_or_default(),
        };
        if let Err(e) = journal::append(&env.root, session, &ev) {
            env.log(&format!("журнал сессии: {e}"));
        }
    }
    // Kimi Code (M8): текст `SubagentStart` до субагента не доходит (2.7.3 берёт текст хука только
    // у `UserPromptSubmit`) — только журнал сессии; без пакета, сессии субагента и учёта
    // **[решение исполнителя M8]**
    if env.agent == super::Agent::Kimi {
        if let Some(id) = agent_id.as_deref()
            && let Some(sp) = cache::take_spawn(env, session, &agent_type)
        {
            let sub = subagent_session_id(session, id);
            super::subagent_stop::save_task(env, &sub, &agent_type, &sp.task, sp.title.as_deref());
        }
        return Output::Empty;
    }
    let spawn = cache::take_spawn(env, session, &agent_type);
    // задача — и для `subagent-stop` (M8.8): итог субагента с его задачей
    if let (Some(id), Some(sp)) = (agent_id.as_deref(), spawn.as_ref()) {
        super::subagent_stop::save_task(
            env,
            &subagent_session_id(session, id),
            &agent_type,
            &sp.task,
            sp.title.as_deref(),
        );
    }
    if !s.on(Kind::SubagentStart) {
        return Output::Empty;
    }
    let Some(client) = env.client() else {
        return Output::Empty;
    };
    let solution = env.solution.as_ref().map(|x| x.id.clone());
    // без `agent_id` — своя разовая сессия субагента (M6 §16 п. 19): показ пакета в сессии
    // родителя погасил бы его подсказки к тем же записям, хотя пакет ушёл в контекст субагента
    let agent_id = agent_id.unwrap_or_else(anon_agent_id);
    let sub = subagent_session_id(session, &agent_id);
    let agent_type = (!agent_type.is_empty()).then_some(agent_type);
    let (reg, recall) = std::thread::scope(|sc| {
        let reg = {
            let body = json!({"id": sub, "parent_id": session, "agent_type": agent_type,
                              "agent": env.agent.name(), "solution": solution});
            let c = &client;
            sc.spawn(move || c.post_json("/sessions", &body).map(|_| ()))
        };
        let body = json!({
            "event": "brief",
            // показ пакета — в сессии субагента, не родителя
            "session_id": sub,
            "parent_id": session,
            "solution": solution,
            "task": spawn.as_ref().map(|x| x.task.as_str()).filter(|t| !t.trim().is_empty()),
            // раздел `### Код` — по `[hooks] code_map` клиента (сервер добавит свой ключ)
            "code_map": s.client.get(Flag::CodeMap) != Some(false),
            // предел канала агента: текст укладывает сервер (ревью 8a M6, C1)
            "output_limit": super::output::output_limit(env.agent, ""),
        });
        let c = &client;
        // `timeout_ms` по остатку срока хука (M8.7 §2.3)
        let recall = sc.spawn(move || super::post_recall(env, c, &body));
        // очередь учёта локального вывода сессии родителя (M4.5 §9.5)
        if cache::tokens_queued(env, Some(session)) {
            let flushed = sc.spawn(|| cache::flush_tokens(env, &client, session));
            if flushed.join().is_err() {
                env.log("sessions(tokens): паника");
            }
        }
        (reg.join(), recall.join())
    });
    match reg {
        Ok(Err(e)) => env.log(&format!("регистрация сессии субагента: {e}")),
        Err(_) => env.log("регистрация сессии субагента: паника"),
        _ => {}
    }
    let v: Value = match recall {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            env.log(&format!("recall(brief): {e}"));
            return Output::Empty;
        }
        Err(_) => {
            env.log("recall(brief): паника");
            return Output::Empty;
        }
    };
    for w in cache::strings(&v["warnings"]) {
        env.log(&format!("recall(brief): предупреждение сервера: {w}"));
    }
    let text = v["text"].as_str().unwrap_or_default();
    let parts = super::output::Parts {
        server: super::output::size_in(text.trim_end(), env.agent),
        ..Default::default()
    };
    if let Some(m) = super::output::overflow(text, env.agent, parts) {
        env.log(&format!("subagent-start: {m}"));
    }
    Output::context(&inp.event, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_id_within_limit() {
        assert_eq!(subagent_session_id("s1", "a7"), "s1:a7");
        let long = "x".repeat(128);
        let id = subagent_session_id(&long, "a7");
        assert!(id.starts_with("sub-") && id.len() == 36, "{id}");
        assert_eq!(id, subagent_session_id(&long, "a7"));
        assert_ne!(id, subagent_session_id(&long, "a8"));
    }
}
