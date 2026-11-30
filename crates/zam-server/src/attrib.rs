//! Атрибуция ревизий (§11.3, §12): кто пишет, с какой машины и в какой сессии.
//!
//! - `author_kind`: любой токен — `agent`, сессия WebUI (администратор или пользователь) —
//!   `human` (§7.5, §11.4: человеческие токены M3 упразднены решением владельца 2026-10-26,
//!   `tokens.human` не читается);
//! - `token_id` — id токена запроса, `user_id` — его пользователь или пользователь сессии WebUI
//!   (автор ревизии в базе владельца общего решения, §11.6); у администратора — нет;
//! - `X-Zam-Session`, `X-Zam-Machine` — до 128 символов UTF-8 без управляющих,
//!   иначе 400; пустое значение равно отсутствию заголовка;
//! - `X-Zam-Area` (§11.2) — область по умолчанию для новых узлов и записей журналов, те же
//!   правила;
//! - `X-Zam-Solution` — решение ссылок на файлы вне пространства решения (M4.5 §6.1);
//!   некорректный GUID игнорируется;
//! - `message` — из тела запроса.
//!
//! Те же заголовки описывают сессию агента ([`session_touch`], §6.3): `X-Zam-Session` — её id,
//! `X-Zam-Machine`, `X-Zam-Area` и `X-Zam-Solution` — её машина, область и решение.
use axum::http::HeaderMap;
use zam_store::{Attribution, AuthorKind, SessionTouch};

use crate::auth::Principal;
use crate::error::ApiError;

/// Заголовок id сессии агента.
pub const SESSION_HEADER: &str = "x-zam-session";
/// Заголовок имени машины.
pub const MACHINE_HEADER: &str = "x-zam-machine";
/// Заголовок текущей области (монорепозиторий, §11.2).
pub const AREA_HEADER: &str = "x-zam-area";
/// Предел длины значений заголовков атрибуции, символов.
pub const ATTRIB_MAX_CHARS: usize = 128;
/// Предел длины сообщения ревизии, символов.
pub const MESSAGE_MAX_CHARS: usize = 1000;

/// Атрибуция записи по принципалу, заголовкам и сообщению из тела.
pub fn attribution(
    p: &Principal,
    headers: &HeaderMap,
    message: Option<String>,
) -> Result<Attribution, ApiError> {
    let (author_kind, token_id, user_id) = match p {
        Principal::Token(t) => (AuthorKind::Agent, Some(t.token_id), Some(t.user_id)),
        Principal::User { user_id, .. } => (AuthorKind::Human, None, Some(*user_id)),
        Principal::Admin { .. } => (AuthorKind::Human, None, None),
    };
    let message = message.filter(|m| !m.trim().is_empty());
    if message
        .as_ref()
        .is_some_and(|m| m.chars().count() > MESSAGE_MAX_CHARS)
    {
        return Err(ApiError::BadRequest(format!(
            "message длиннее {MESSAGE_MAX_CHARS} символов"
        )));
    }
    Ok(Attribution {
        author_kind,
        token_id,
        session_id: header_value(headers, SESSION_HEADER)?,
        machine: header_value(headers, MACHINE_HEADER)?,
        message,
        user_id,
        area: header_value(headers, AREA_HEADER)?,
        // решение ссылок на файлы вне пространства решения (M4.5 §6.1); не GUID — нет
        solution: header_value(headers, crate::api::search::SOLUTION_HEADER)
            .ok()
            .flatten()
            .and_then(|g| g.parse::<zam_core::SolutionGuid>().ok())
            .map(|g| g.as_str().to_string()),
    })
}

/// Касание сессии агента по запросу: id — `session_id` из тела (`body_id`, сильнее; края
/// обрезаются, как у заголовка) или `X-Zam-Session`; `None` — запрос без сессии. Некорректный `X-Zam-Solution` сессии не мешает
/// (решение остаётся прежним).
pub fn session_touch(
    p: &Principal,
    headers: &HeaderMap,
    body_id: Option<&str>,
) -> Result<Option<SessionTouch>, ApiError> {
    let header_id = header_value(headers, SESSION_HEADER)?;
    let Some(id) = body_id.map(|s| s.trim().to_string()).or(header_id) else {
        return Ok(None);
    };
    zam_store::check_session_id(&id)?;
    Ok(Some(SessionTouch {
        id,
        token_id: p.token_id(),
        solution_guid: header_value(headers, crate::api::search::SOLUTION_HEADER)
            .ok()
            .flatten()
            .and_then(|g| g.parse().ok()),
        area: header_value(headers, AREA_HEADER)?,
        machine: header_value(headers, MACHINE_HEADER)?,
        agent: None,
        parent_id: None,
        agent_type: None,
        // эпоха `session_seen` (M6 §7.2) — из базы сессии: её читает `request_session`
        epoch: 0,
    }))
}

/// Значение заголовка атрибуции: UTF-8, ≤ 128 символов, только печатные.
pub fn header_value(headers: &HeaderMap, name: &str) -> Result<Option<String>, ApiError> {
    let Some(v) = headers.get(name) else {
        return Ok(None);
    };
    let bad = || {
        ApiError::BadRequest(format!(
            "заголовок {name}: до {ATTRIB_MAX_CHARS} печатных символов UTF-8"
        ))
    };
    let s = std::str::from_utf8(v.as_bytes()).map_err(|_| bad())?.trim();
    if s.chars().count() > ATTRIB_MAX_CHARS || s.chars().any(char::is_control) {
        return Err(bad());
    }
    Ok((!s.is_empty()).then(|| s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn admin() -> Principal {
        Principal::Admin {
            session_id: "s".into(),
        }
    }

    #[test]
    fn admin_is_human_and_headers_parsed() {
        let mut h = HeaderMap::new();
        h.insert(MACHINE_HEADER, HeaderValue::from_static(" box "));
        h.insert(
            SESSION_HEADER,
            HeaderValue::from_bytes("сессия".as_bytes()).unwrap(),
        );
        let a = attribution(&admin(), &h, Some("m".into())).unwrap();
        assert_eq!(a.author_kind, AuthorKind::Human);
        assert_eq!(a.token_id, None);
        assert_eq!(a.machine.as_deref(), Some("box"));
        assert_eq!(a.session_id.as_deref(), Some("сессия"));
        assert_eq!(a.message.as_deref(), Some("m"));
        assert_eq!(a.area, None);
        h.insert(AREA_HEADER, HeaderValue::from_static(" services/parser "));
        let a = attribution(&admin(), &h, None).unwrap();
        assert_eq!(a.area.as_deref(), Some("services/parser"));
    }

    #[test]
    fn user_session_is_human_with_user_id() {
        let uid = zam_core::Id::new();
        let p = Principal::User {
            session_id: "s".into(),
            user_id: uid,
        };
        let a = attribution(&p, &HeaderMap::new(), None).unwrap();
        assert_eq!(a.author_kind, AuthorKind::Human);
        assert_eq!((a.token_id, a.user_id), (None, Some(uid)));
    }

    #[test]
    fn token_is_always_agent() {
        let tok = Principal::Token(zam_store::AuthToken {
            token_id: zam_core::Id::new(),
            user_id: zam_core::Id::new(),
            access: zam_store::Access::Rw,
            scope: None,
        });
        let a = attribution(&tok, &HeaderMap::new(), None).unwrap();
        assert_eq!(a.author_kind, AuthorKind::Agent);
        assert!(a.token_id.is_some() && a.user_id.is_some());
    }

    #[test]
    fn session_touch_from_headers() {
        assert_eq!(
            session_touch(&admin(), &HeaderMap::new(), None).unwrap(),
            None
        );
        let mut h = HeaderMap::new();
        h.insert(SESSION_HEADER, HeaderValue::from_static(" s-1 "));
        h.insert(MACHINE_HEADER, HeaderValue::from_static("box"));
        h.insert(AREA_HEADER, HeaderValue::from_static("svc"));
        h.insert(
            crate::api::search::SOLUTION_HEADER,
            HeaderValue::from_static("0192F1C4-7A1E-7C3B-9A55-2B1F6F0D9E11"),
        );
        let s = session_touch(&admin(), &h, None).unwrap().unwrap();
        assert_eq!(s.id, "s-1");
        assert_eq!(s.token_id, None);
        assert_eq!(
            s.solution_guid.as_ref().map(|g| g.as_str()),
            Some("0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11")
        );
        assert_eq!(
            (s.machine.as_deref(), s.area.as_deref()),
            (Some("box"), Some("svc"))
        );
        h.insert(
            crate::api::search::SOLUTION_HEADER,
            HeaderValue::from_static("not-a-guid"),
        );
        assert_eq!(
            session_touch(&admin(), &h, None)
                .unwrap()
                .unwrap()
                .solution_guid,
            None
        );
        // id из тела сильнее заголовка; пустой — отказ
        let s = session_touch(&admin(), &h, Some("body")).unwrap().unwrap();
        assert_eq!((s.id.as_str(), s.machine.as_deref()), ("body", Some("box")));
        let s = session_touch(&admin(), &HeaderMap::new(), Some(" b "))
            .unwrap()
            .unwrap();
        assert_eq!(s.id, "b");
        assert!(session_touch(&admin(), &HeaderMap::new(), Some("")).is_err());
    }

    #[test]
    fn bad_headers_rejected() {
        for bad in ["a\tb".to_string(), "x".repeat(129)] {
            for name in [MACHINE_HEADER, AREA_HEADER] {
                let mut h = HeaderMap::new();
                h.insert(name, HeaderValue::from_str(&bad).unwrap());
                assert!(attribution(&admin(), &h, None).is_err(), "{name}: {bad}");
            }
        }
        let mut h = HeaderMap::new();
        h.insert(
            MACHINE_HEADER,
            HeaderValue::from_str(&"я".repeat(128)).unwrap(),
        );
        assert!(attribution(&admin(), &h, None).is_ok());
        let mut h = HeaderMap::new();
        h.insert(
            SESSION_HEADER,
            HeaderValue::from_bytes(&[0xff, 0x41]).unwrap(),
        );
        assert!(attribution(&admin(), &h, None).is_err());
        assert!(attribution(&admin(), &HeaderMap::new(), Some("я".repeat(1001))).is_err());
    }
}
