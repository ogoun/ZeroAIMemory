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
//!
//! **Нормализация известных полей** (§7.4 «нормализуются в проценты и время сброса только
//! известные поля», **[решение контроллера M9.1]**): сырые пары остаются как есть, к ним
//! добавляются производные с префиксом [`DERIVED`] (`zam.`), который не совпадает ни с одним
//! заголовком:
//! - `zam.<окно>.used_percent` — проценты строкой, округление до одного знака после точки, `.0`
//!   не пишется (`0.41` → `41`, `0.415` → `41.5`) **[решение исполнителя M9.1]**;
//! - `zam.<окно>.reset_at` — момент сброса, RFC 3339 UTC (`2025-12-06T05:46:40Z`);
//! - `zam.<окно>.window_minutes` — длина окна в минутах (только Codex).
//!
//! Известные поля:
//! - Codex (проверено по исходнику Codex): окно — `primary` или `secondary`;
//!   `x-codex-<окно>-used-percent` — уже проценты; `x-codex-<окно>-reset-at` — секунды Unix
//!   (момент RFC 3339 тоже принимается); `x-codex-<окно>-window-minutes`.
//! - Claude Code: окно — любой сегмент имени без `-` (`5h`, `7d`, …);
//!   `anthropic-ratelimit-unified-<окно>-utilization` — доля 0..1, ×100;
//!   `anthropic-ratelimit-unified-<окно>-reset` — секунды Unix (момент RFC 3339 тоже
//!   принимается). **Имена заголовков Anthropic проверит живая проба в задаче 14.**
//!
//! Значение не разбирается (не число, отрицательное, не конечное, момент вне 1970–9999) —
//! производной пары нет, сырая остаётся.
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
/// Префикс производных пар квоты (модуль).
const DERIVED: &str = "zam.";
/// Наибольшие проценты производной пары: больше — не число квоты **[решение исполнителя M9.1]**.
const PERCENT_MAX: f64 = 1_000_000.0;
/// Последняя секунда 9999-12-31 UTC — предел момента сброса.
const SECS_MAX: i64 = 253_402_300_799;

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
        if !allowed || value.len() > VALUE_MAX || value.chars().any(char::is_control) {
            continue;
        }
        if let Some((window, field, v)) = derived(agent, &name[prefix.len()..], value) {
            q.insert(format!("{DERIVED}{window}.{field}"), v);
        }
        q.insert(name, value.to_string());
    }
    q
}

/// Производная пара известного поля (модуль): окно, поле, значение. `rest` — имя заголовка без
/// префикса агента, в нижнем регистре.
fn derived<'a>(
    agent: Agent,
    rest: &'a str,
    value: &str,
) -> Option<(&'a str, &'static str, String)> {
    match agent {
        Agent::Claude => {
            if let Some(w) = rest.strip_suffix("-utilization") {
                let p = percent(value.parse::<f64>().ok()? * 100.0)?;
                return Some((window(w)?, "used_percent", p));
            }
            let w = rest.strip_suffix("-reset")?;
            Some((window(w)?, "reset_at", reset_at(value)?))
        }
        Agent::Codex => {
            let (w, field) = rest.split_once('-')?;
            if !matches!(w, "primary" | "secondary") {
                return None;
            }
            match field {
                "used-percent" => Some((w, "used_percent", percent(value.parse().ok()?)?)),
                "reset-at" => Some((w, "reset_at", reset_at(value)?)),
                "window-minutes" => {
                    let m: u64 = value.parse().ok()?;
                    Some((w, "window_minutes", m.to_string()))
                }
                _ => None,
            }
        }
        Agent::Kimi => None,
    }
}

/// Окно Anthropic — один непустой сегмент имени: ASCII-буквы, цифры, `_`.
fn window(w: &str) -> Option<&str> {
    let ok = !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ok.then_some(w)
}

/// Проценты строкой (модуль); отрицательные, не конечные и больше [`PERCENT_MAX`] — `None`.
fn percent(x: f64) -> Option<String> {
    if !x.is_finite() || !(0.0..=PERCENT_MAX).contains(&x) {
        return None;
    }
    // `abs` — без «-0» у значения `-0`
    let r = ((x * 10.0).round() / 10.0).abs();
    Some(if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r:.1}")
    })
}

/// Момент сброса RFC 3339 UTC из секунд Unix или из момента RFC 3339 (модуль).
fn reset_at(value: &str) -> Option<String> {
    let secs = value
        .parse::<i64>()
        .ok()
        .or_else(|| zam_core::time::unix_secs(value))?;
    (0..=SECS_MAX)
        .contains(&secs)
        .then(|| zam_core::time::rfc3339_from_secs(secs))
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

    /// Сырые пары квоты, без производных `zam.*`.
    fn raw(q: &Quota) -> Vec<&str> {
        q.keys()
            .map(String::as_str)
            .filter(|k| !k.starts_with(DERIVED))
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
            raw(&claude),
            [
                "anthropic-ratelimit-unified-5h-utilization",
                "anthropic-ratelimit-unified-7d-reset",
                "anthropic-ratelimit-unified-status",
            ]
        );
        let codex = quota_from_headers(Agent::Codex, &headers);
        assert_eq!(codex["x-codex-primary-used-percent"].as_str(), "12");
        assert_eq!(
            raw(&codex),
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

    /// §7.4, решение контроллера M9.1: известные поля дают производные пары `zam.<окно>.*` —
    /// проценты (`.0` не пишется, один знак после точки), момент сброса RFC 3339 UTC, длина окна
    /// Codex; сырые пары остаются; мусорное значение — без производной пары, без паники.
    #[test]
    fn quota_normalized() {
        let claude = quota_from_headers(
            Agent::Claude,
            &h(&[
                ("anthropic-ratelimit-unified-5h-utilization", "0.41"),
                ("anthropic-ratelimit-unified-5h-reset", "1765000000"),
                ("anthropic-ratelimit-unified-7d-utilization", "0.415"),
                (
                    "anthropic-ratelimit-unified-7d-reset",
                    "2025-12-06T15:46:40+05:00",
                ),
                ("anthropic-ratelimit-unified-7d_opus-utilization", "n/a"),
                ("anthropic-ratelimit-unified-7d_opus-reset", "soon"),
                ("anthropic-ratelimit-unified-overage-utilization", "-0.5"),
                ("anthropic-ratelimit-unified-reset", "1765000000"),
                ("anthropic-ratelimit-unified-status", "allowed"),
            ]),
        );
        assert_eq!(claude["zam.5h.used_percent"].as_str(), "41");
        assert_eq!(claude["zam.5h.reset_at"].as_str(), "2025-12-06T05:46:40Z");
        assert_eq!(claude["zam.7d.used_percent"].as_str(), "41.5");
        assert_eq!(claude["zam.7d.reset_at"].as_str(), "2025-12-06T10:46:40Z");
        assert_eq!(
            claude["anthropic-ratelimit-unified-5h-utilization"].as_str(),
            "0.41"
        );
        assert_eq!(
            claude["anthropic-ratelimit-unified-7d_opus-reset"].as_str(),
            "soon"
        );
        let derived: Vec<&str> = claude
            .keys()
            .map(String::as_str)
            .filter(|k| k.starts_with(DERIVED))
            .collect();
        assert_eq!(
            derived,
            [
                "zam.5h.reset_at",
                "zam.5h.used_percent",
                "zam.7d.reset_at",
                "zam.7d.used_percent",
            ]
        );
        assert_eq!(raw(&claude).len(), 9);
        let codex = quota_from_headers(
            Agent::Codex,
            &h(&[
                ("x-codex-primary-used-percent", "12"),
                ("x-codex-primary-reset-at", "1765018000"),
                ("x-codex-primary-window-minutes", "300"),
                ("x-codex-secondary-used-percent", "3.14"),
                ("x-codex-secondary-window-minutes", "week"),
                ("x-codex-secondary-reset-at", "inf"),
                ("x-codex-tertiary-used-percent", "5"),
                ("x-codex-primary-used-percent-extra", "5"),
            ]),
        );
        assert_eq!(codex["zam.primary.used_percent"].as_str(), "12");
        assert_eq!(
            codex["zam.primary.reset_at"].as_str(),
            "2025-12-06T10:46:40Z"
        );
        assert_eq!(codex["zam.primary.window_minutes"].as_str(), "300");
        assert_eq!(codex["zam.secondary.used_percent"].as_str(), "3.1");
        for k in [
            "zam.secondary.window_minutes",
            "zam.secondary.reset_at",
            "zam.tertiary.used_percent",
        ] {
            assert!(!codex.contains_key(k), "{k}");
        }
        assert_eq!(codex.len(), 8 + 4);
        assert_eq!(percent(f64::NAN), None);
        assert_eq!(percent(2e6), None);
        assert_eq!(percent(99.96).as_deref(), Some("100"));
        assert_eq!(percent(-0.0).as_deref(), Some("0"));
        assert_eq!(reset_at("-1"), None);
    }
}
