//! Квота агента из заголовков ответа API (M9.1 §7.4): пары «имя — значение» без секретов.
//!
//! - Claude Code — `anthropic-ratelimit-unified-*` (доля использования окон, сброс, статус);
//! - Codex — `x-codex-*` (`x-codex-primary-used-percent`, `x-codex-secondary-used-percent`,
//!   `x-codex-plan-type`, окна и сбросы), кроме `x-codex-turn-state` (непрозрачное состояние хода
//!   учётной записи) и `x-codex-turn-metadata`;
//! - Kimi Code — нет (квота идёт через `/usages` мимо посредника).
//!
//! Берутся только имена с разрешённым префиксом — `authorization`, `x-api-key`, `cookie`,
//! `chatgpt-account-id` в квоту не попадают ни при каком агенте. Сверх того
//! **[решение исполнителя M9.1]** отбрасываются имена с признаками учётных данных и
//! идентификаторов ([`DENY_PARTS`], окончание `-id`) и значения длиннее [`VALUE_MAX`] байт или с
//! управляющими символами: квота уходит на сервер, а новый заголовок провайдера с таким префиксом
//! не должен утечь в неё сам собой. Ключи — в нижнем регистре, значения — без пробелов по краям.
use zam_core::proxy::Quota;

use crate::cmd::hook::Agent;

/// Префикс квоты Claude Code.
const CLAUDE_PREFIX: &str = "anthropic-ratelimit-unified-";
/// Префикс квоты Codex.
const CODEX_PREFIX: &str = "x-codex-";
/// Заголовки Codex с префиксом квоты, которые квотой не являются.
const CODEX_DENY: [&str; 2] = ["x-codex-turn-state", "x-codex-turn-metadata"];
/// Части имени с признаком учётных данных или идентификатора — не квота (модуль).
const DENY_PARTS: [&str; 9] = [
    "account", "auth", "cookie", "key", "secret", "session", "state", "token", "user",
];
/// Наибольшая длина значения квоты, байт (модуль).
const VALUE_MAX: usize = 256;

/// Квота агента `agent` из заголовков ответа `headers` (модуль).
pub fn quota_from_headers(agent: Agent, headers: &[(String, String)]) -> Quota {
    let prefix = match agent {
        Agent::Claude => CLAUDE_PREFIX,
        Agent::Codex => CODEX_PREFIX,
        Agent::Kimi => return Quota::new(),
    };
    let mut q = Quota::new();
    for (name, value) in headers {
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        let allowed = name.len() > prefix.len()
            && name.starts_with(prefix)
            && !CODEX_DENY.contains(&name.as_str())
            && !name.ends_with("-id")
            && !DENY_PARTS.iter().any(|p| name.contains(p));
        if allowed && value.len() <= VALUE_MAX && !value.chars().any(char::is_control) {
            q.insert(name, value.to_string());
        }
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    /// §7.4: `anthropic-ratelimit-unified-*` у Claude и `x-codex-*` у Codex — ключи в нижнем
    /// регистре; `authorization`, `x-api-key`, `cookie`, `chatgpt-account-id`, `x-codex-turn-state`
    /// и чужой префикс в квоту не попадают; у Kimi квоты нет.
    #[test]
    fn quota_headers() {
        // фиктивные секреты — склейкой во время выполнения
        let bearer = ["Bearer ", "sk-", "ant-", "oat01-", "fixture"].concat();
        let state = ["opaque-", "turn-", "state"].concat();
        let headers = h(&[
            ("Anthropic-Ratelimit-Unified-5h-Utilization", " 0.41 "),
            ("anthropic-ratelimit-unified-status", "allowed"),
            ("anthropic-ratelimit-unified-7d-reset", "1765000000"),
            ("authorization", &bearer),
            ("x-api-key", &bearer),
            ("cookie", &bearer),
            ("chatgpt-account-id", &bearer),
            ("anthropic-organization-id", "org-fixture"),
            ("X-Codex-Primary-Used-Percent", "12"),
            ("x-codex-secondary-used-percent", "3"),
            ("x-codex-plan-type", "plus"),
            ("x-codex-primary-reset-after-seconds", "3600"),
            ("x-codex-turn-state", &state),
            ("x-codex-account-id", "acct-fixture"),
        ]);
        let claude = quota_from_headers(Agent::Claude, &headers);
        assert_eq!(
            claude["anthropic-ratelimit-unified-5h-utilization"].as_str(),
            "0.41"
        );
        assert_eq!(
            claude.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "anthropic-ratelimit-unified-5h-utilization",
                "anthropic-ratelimit-unified-7d-reset",
                "anthropic-ratelimit-unified-status",
            ]
        );
        let codex = quota_from_headers(Agent::Codex, &headers);
        assert_eq!(codex["x-codex-primary-used-percent"].as_str(), "12");
        assert_eq!(
            codex.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "x-codex-plan-type",
                "x-codex-primary-reset-after-seconds",
                "x-codex-primary-used-percent",
                "x-codex-secondary-used-percent",
            ]
        );
        assert!(quota_from_headers(Agent::Kimi, &headers).is_empty());
        for q in [&claude, &codex] {
            assert!(!q.contains_key("authorization"));
            let all = format!("{q:?}");
            assert!(!all.contains(&bearer) && !all.contains(&state), "{all}");
        }
    }
}
