//! Маршруты посредника (M9.1 §7.1): путь запроса → агент и вид вышестоящего адреса.
//!
//! | Путь у посредника | Куда |
//! |---|---|
//! | `/k/<ключ>/claude/<rest>` | `https://api.anthropic.com/<rest>` |
//! | `/k/<ключ>/codex/backend-api/codex/<rest>` | `https://chatgpt.com/backend-api/codex/<rest>` |
//! | `/k/<ключ>/codex/v1/<rest>` | `https://api.openai.com/v1/<rest>` |
//! | `/k/<ключ>/kimi/<хост>/<rest>` | `https://<хост>/<rest>`; хост — только из `agents.json` |
//! | `/_zam/…` | управление ([`super::control`]) |
//!
//! - [`parse_route`]: неверный ключ — [`RouteError::Forbidden`] (403), неизвестный префикс —
//!   [`RouteError::NotFound`] (404). Ключ сравнивается за постоянное время.
//! - [`upstream_base`]: сохранённый вышестоящий адрес пользователя из `agents.json` (поле
//!   `upstream`) сильнее умолчания; хост Kimi не из `kimi_hosts` — 403: посредник не пересылает
//!   запросы на произвольные хосты.
//! - Остаток пути `rest` (с запросом `?…`) передаётся как пришёл, без раскодирования: неизвестный
//!   путь внутри маршрута агента тоже идёт вверх (у Claude — `count_tokens`, `HEAD /api/hello`).
//! - [`upstream_url`] — вышестоящий адрес и остаток: префикс маршрута Codex
//!   (`codex/backend-api/codex`, `codex/v1`) отрезан целиком, поэтому сегмент не удваивается и
//!   при своём адресе пользователя с тем же окончанием (рецензия задачи 9).
use super::agents_file::AgentsFile;
use super::control;
use crate::cmd::hook::Agent;

/// Вышестоящий адрес Claude Code по умолчанию.
pub const CLAUDE_UPSTREAM: &str = "https://api.anthropic.com";
/// Вышестоящий адрес Codex при входе ChatGPT по умолчанию.
pub const CODEX_BACKEND_UPSTREAM: &str = "https://chatgpt.com/backend-api/codex";
/// Вышестоящий адрес Codex при входе по ключу API по умолчанию.
pub const CODEX_V1_UPSTREAM: &str = "https://api.openai.com/v1";

/// Вид вышестоящего адреса маршрута агента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamKind {
    Claude,
    /// Codex, вход ChatGPT (`…/codex/backend-api/codex`).
    CodexBackend,
    /// Codex, вход по ключу API (`…/codex/v1`).
    CodexV1,
    /// Kimi Code: хост из пути (сверяется с `agents.json`).
    Kimi {
        host: String,
    },
}

/// Разобранный путь запроса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Маршрут агента: `rest` — остаток пути после префикса агента (пусто или с `/`, `?` в
    /// начале) вместе с запросом `?…`.
    Agent {
        agent: Agent,
        upstream_path: UpstreamKind,
        rest: String,
    },
    /// Управляющий путь `/_zam/…` (без запроса).
    Control(String),
}

/// Отказ маршрута.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    /// Неверный ключ установки или хост Kimi не из `agents.json` — 403.
    Forbidden,
    /// Неизвестный префикс — 404.
    NotFound,
    /// Неверный путь, присланный клиентом, — 400.
    BadRequest,
    /// Неверный сохранённый вышестоящий адрес — 502.
    BadUpstream,
}

impl RouteError {
    /// Статус ответа.
    pub fn status(self) -> u16 {
        match self {
            RouteError::Forbidden => 403,
            RouteError::NotFound => 404,
            RouteError::BadRequest => 400,
            RouteError::BadUpstream => 502,
        }
    }
}

/// Остаток `s` после сегмента(ов) `seg`: `s == seg` — пусто; `s` начинается с `seg/` — остаток с
/// `/` в начале; иначе `None`.
fn after_seg<'a>(s: &'a str, seg: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(seg)?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

/// Маршрут цели запроса `target` (путь с запросом) при ключе установки `key` (см. модуль).
pub fn parse_route(target: &str, key: &str) -> Result<Route, RouteError> {
    let (path, query) = target.split_at(target.find('?').unwrap_or(target.len()));
    if control::is_control(path) {
        return Ok(Route::Control(path.to_string()));
    }
    let Some(after) = path.strip_prefix("/k/") else {
        return Err(RouteError::NotFound);
    };
    let (sent, tail) = after.split_once('/').unwrap_or((after, ""));
    if !control::key_matches(Some(sent.as_bytes()), key) {
        return Err(RouteError::Forbidden);
    }
    let agent_route = |agent, upstream_path, rest: &str| {
        Ok(Route::Agent {
            agent,
            upstream_path,
            rest: format!("{rest}{query}"),
        })
    };
    if let Some(rest) = after_seg(tail, "claude") {
        return agent_route(Agent::Claude, UpstreamKind::Claude, rest);
    }
    if let Some(rest) = after_seg(tail, "codex/backend-api/codex") {
        return agent_route(Agent::Codex, UpstreamKind::CodexBackend, rest);
    }
    if let Some(rest) = after_seg(tail, "codex/v1") {
        return agent_route(Agent::Codex, UpstreamKind::CodexV1, rest);
    }
    if let Some(hosted) = tail.strip_prefix("kimi/") {
        let (host, rest) = hosted.split_at(hosted.find('/').unwrap_or(hosted.len()));
        if !host.is_empty() {
            let host = host.to_string();
            return agent_route(Agent::Kimi, UpstreamKind::Kimi { host }, rest);
        }
    }
    Err(RouteError::NotFound)
}

/// Вышестоящий адрес маршрута вида `k` без `/` в конце (см. модуль): сохранённый адрес
/// пользователя (`upstream` в `agents.json`) или умолчание; Kimi — базовый адрес хоста из
/// `kimi_hosts` (пустой — `https://<хост>`), хоста там нет — [`RouteError::Forbidden`].
pub fn upstream_base(af: &AgentsFile, k: &UpstreamKind) -> Result<String, RouteError> {
    let entry = |a: Agent| af.agents.get(a.name());
    let saved = |a: Agent, default: &str| {
        entry(a)
            .and_then(|e| e.upstream.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
            .trim_end_matches('/')
            .to_string()
    };
    match k {
        UpstreamKind::Claude => Ok(saved(Agent::Claude, CLAUDE_UPSTREAM)),
        UpstreamKind::CodexBackend => Ok(saved(Agent::Codex, CODEX_BACKEND_UPSTREAM)),
        UpstreamKind::CodexV1 => Ok(saved(Agent::Codex, CODEX_V1_UPSTREAM)),
        UpstreamKind::Kimi { host } => {
            let (known, base) = entry(Agent::Kimi)
                .and_then(|e| {
                    e.kimi_hosts
                        .iter()
                        .find(|(h, _)| h.eq_ignore_ascii_case(host))
                })
                .ok_or(RouteError::Forbidden)?;
            let base = base.trim().trim_end_matches('/');
            Ok(if base.is_empty() {
                format!("https://{known}")
            } else {
                base.to_string()
            })
        }
    }
}

/// Вышестоящий адрес запроса: [`upstream_base`] маршрута вида `k` и остаток пути `rest` (см.
/// модуль).
pub fn upstream_url(af: &AgentsFile, k: &UpstreamKind, rest: &str) -> Result<String, RouteError> {
    let base = upstream_base(af, k)?;
    base.parse::<ureq::http::Uri>()
        .map_err(|_| RouteError::BadUpstream)?;
    rest.parse::<ureq::http::Uri>()
        .map_err(|_| RouteError::BadRequest)?;
    Ok(format!("{base}{rest}"))
}

#[cfg(test)]
mod tests {
    use super::super::agents_file::AgentEntry;
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn agent(path: &str) -> (Agent, UpstreamKind, String) {
        match parse_route(path, KEY) {
            Ok(Route::Agent {
                agent,
                upstream_path,
                rest,
            }) => (agent, upstream_path, rest),
            other => panic!("{path}: {other:?}"),
        }
    }

    /// §7.1: пути трёх агентов — агент, вид адреса и остаток пути с запросом как есть.
    #[test]
    fn routes_of_three_agents() {
        assert_eq!(
            agent(&format!("/k/{KEY}/claude/v1/messages?beta=true")),
            (
                Agent::Claude,
                UpstreamKind::Claude,
                "/v1/messages?beta=true".into()
            )
        );
        assert_eq!(
            agent(&format!("/k/{KEY}/claude")),
            (Agent::Claude, UpstreamKind::Claude, String::new())
        );
        assert_eq!(
            agent(&format!("/k/{KEY}/codex/backend-api/codex/responses")),
            (
                Agent::Codex,
                UpstreamKind::CodexBackend,
                "/responses".into()
            )
        );
        assert_eq!(
            agent(&format!("/k/{KEY}/codex/v1/responses/compact")),
            (
                Agent::Codex,
                UpstreamKind::CodexV1,
                "/responses/compact".into()
            )
        );
        assert_eq!(
            agent(&format!(
                "/k/{KEY}/kimi/api.kimi.com/coding/v1/chat%2Fx?a=1"
            )),
            (
                Agent::Kimi,
                UpstreamKind::Kimi {
                    host: "api.kimi.com".into()
                },
                "/coding/v1/chat%2Fx?a=1".into()
            )
        );
        assert_eq!(
            parse_route("/_zam/status?x=1", KEY),
            Ok(Route::Control("/_zam/status".into()))
        );
    }

    /// §7.1: неверный, короткий, пустой ключ — 403; неизвестный префикс и сегмент — 404.
    #[test]
    fn route_refusals() {
        let other = format!("1{}", &KEY[1..]);
        for bad in [
            format!("/k/{other}/claude/v1/messages"),
            format!("/k/{}/claude/v1/messages", &KEY[..31]),
            "/k//claude/v1/messages".to_string(),
            "/k/".to_string(),
        ] {
            assert_eq!(parse_route(&bad, KEY), Err(RouteError::Forbidden), "{bad}");
        }
        for unknown in [
            "/v1/messages".to_string(),
            "/k".to_string(),
            format!("/k/{KEY}"),
            format!("/k/{KEY}/claudeX/v1/messages"),
            format!("/k/{KEY}/codex/backend-api/v1"),
            format!("/k/{KEY}/codex/v2/responses"),
            format!("/k/{KEY}/kimi/"),
            format!("/k/{KEY}/gemini/v1"),
            format!("http://example.com/k/{KEY}/claude/v1/messages"),
        ] {
            assert_eq!(
                parse_route(&unknown, KEY),
                Err(RouteError::NotFound),
                "{unknown}"
            );
        }
        assert_eq!(RouteError::Forbidden.status(), 403);
        assert_eq!(RouteError::NotFound.status(), 404);
        assert_eq!(RouteError::BadRequest.status(), 400);
        assert_eq!(RouteError::BadUpstream.status(), 502);
    }

    /// §7.1: умолчания; сохранённый адрес пользователя сильнее (без `/` в конце); Kimi — только
    /// хост из `kimi_hosts` (регистр не важен, пустой адрес — `https://<хост>`), иначе 403.
    #[test]
    fn upstream_base_defaults_and_saved() {
        let empty = AgentsFile::default();
        assert_eq!(
            upstream_base(&empty, &UpstreamKind::Claude).unwrap(),
            CLAUDE_UPSTREAM
        );
        assert_eq!(
            upstream_base(&empty, &UpstreamKind::CodexBackend).unwrap(),
            CODEX_BACKEND_UPSTREAM
        );
        assert_eq!(
            upstream_base(&empty, &UpstreamKind::CodexV1).unwrap(),
            CODEX_V1_UPSTREAM
        );
        let kimi = UpstreamKind::Kimi {
            host: "API.kimi.com".into(),
        };
        assert_eq!(upstream_base(&empty, &kimi), Err(RouteError::Forbidden));
        let mut af = AgentsFile::default();
        af.agents.insert(
            "claude-code".into(),
            AgentEntry {
                upstream: Some("https://gw.example/anthropic/".into()),
                ..AgentEntry::default()
            },
        );
        af.agents.insert(
            "codex".into(),
            AgentEntry {
                upstream: Some("  ".into()),
                ..AgentEntry::default()
            },
        );
        let mut hosts = std::collections::BTreeMap::new();
        hosts.insert("api.kimi.com".to_string(), String::new());
        hosts.insert("kimi.local".to_string(), "http://127.0.0.1:9/".to_string());
        af.agents.insert(
            "kimi-code".into(),
            AgentEntry {
                kimi_hosts: hosts,
                ..AgentEntry::default()
            },
        );
        assert_eq!(
            upstream_base(&af, &UpstreamKind::Claude).unwrap(),
            "https://gw.example/anthropic"
        );
        assert_eq!(
            upstream_base(&af, &UpstreamKind::CodexV1).unwrap(),
            CODEX_V1_UPSTREAM,
            "пустой сохранённый адрес — умолчание"
        );
        assert_eq!(upstream_base(&af, &kimi).unwrap(), "https://api.kimi.com");
        assert_eq!(
            upstream_base(
                &af,
                &UpstreamKind::Kimi {
                    host: "kimi.local".into()
                }
            )
            .unwrap(),
            "http://127.0.0.1:9"
        );
        assert_eq!(
            upstream_base(
                &af,
                &UpstreamKind::Kimi {
                    host: "evil.example".into()
                }
            ),
            Err(RouteError::Forbidden)
        );
    }

    /// Ошибка пути клиента отличается от неверного сохранённого адреса.
    #[test]
    fn upstream_url_separates_client_path_and_saved_base() {
        let empty = AgentsFile::default();
        assert_eq!(
            upstream_url(&empty, &UpstreamKind::Claude, "/bad path"),
            Err(RouteError::BadRequest)
        );
        let mut af = AgentsFile::default();
        af.agents.insert(
            "claude-code".into(),
            AgentEntry {
                upstream: Some("not a uri".into()),
                ..AgentEntry::default()
            },
        );
        assert_eq!(
            upstream_url(&af, &UpstreamKind::Claude, "/v1/messages"),
            Err(RouteError::BadUpstream)
        );
    }

    /// Рецензия задачи 9: адрес Codex `…/codex/backend-api/codex` и `…/codex/v1` — запрос
    /// `…/responses` уходит на `<вышестоящий>/responses` без удвоения сегмента: по умолчанию и со
    /// своим адресом пользователя того же окончания (`…/backend-api/codex`, `…/v1`).
    #[test]
    fn codex_upstream_url_no_doubled_segment() {
        let url = |af: &AgentsFile, path: &str| {
            let (_, kind, rest) = agent(path);
            upstream_url(af, &kind, &rest).unwrap()
        };
        let backend = format!("/k/{KEY}/codex/backend-api/codex/responses");
        let v1 = format!("/k/{KEY}/codex/v1/responses?x=1");
        let empty = AgentsFile::default();
        assert_eq!(
            url(&empty, &backend),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(url(&empty, &v1), "https://api.openai.com/v1/responses?x=1");
        for (own, path, want) in [
            (
                "https://gw.example/backend-api/codex/",
                &backend,
                "https://gw.example/backend-api/codex/responses",
            ),
            (
                "https://gw.example/v1",
                &v1,
                "https://gw.example/v1/responses?x=1",
            ),
        ] {
            let mut af = AgentsFile::default();
            af.agents.insert(
                "codex".into(),
                AgentEntry {
                    upstream: Some(own.into()),
                    ..AgentEntry::default()
                },
            );
            assert_eq!(url(&af, path), want, "{own}");
        }
    }

    /// Список агентов посредника задан в двух местах — `zam_core::proxy::AGENTS` (сервер, проверка
    /// режимов) и `cmd::hook::Agent::name` (маршруты, хуки): имена всех вариантов `Agent` по
    /// порядку совпадают с `AGENTS`.
    #[test]
    fn agent_names_match_core_agents() {
        use clap::ValueEnum;
        let names: Vec<&str> = Agent::value_variants().iter().map(|a| a.name()).collect();
        assert_eq!(names, zam_core::proxy::AGENTS);
    }
}
