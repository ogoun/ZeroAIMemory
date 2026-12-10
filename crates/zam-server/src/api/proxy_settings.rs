//! Режим контекста проекта у посредника памяти (M9.1 §6.1, §6.2, §11; признак `memory_proxy`):
//! выбор пользователя для проекта и агента, хранение, выдача посреднику и хуку.
//!
//! - **Хранение** — строка `user_settings` `proxy.project.<guid>` пользователя запроса
//!   ([`PROJECT_KEY_PREFIX`]): [`ProjectModes`] `{default, agents, limit_tokens}` и число
//!   изменений `rev`. У каждого участника решения свой выбор (§6.1): расход и подписка у каждого
//!   свои. Нет строки — «Обычный» у всех агентов, `rev` 0; значение не разбирается — так же, с
//!   WARN **[решение исполнителя M9.1]** (как у прочих настроек пользователя: нечитаемое — как без
//!   строки).
//! - `GET /proxy/settings?solution=<guid>` → `{solution, default, agents, modes, limit_tokens,
//!   available, rev}`: любой принципал с доступом к решению на чтение ([`space_scope`]), в том
//!   числе токен агента и ограниченный токен с этим решением. `modes` — действующий режим каждого
//!   агента ([`AGENTS`]); `available` — режимы этой версии ([`AVAILABLE`]). `default` и `agents` —
//!   сохранённый выбор **[решение исполнителя M9.1]**: `PUT` пишет значение целиком, и правка
//!   одного агента (`zam proxy mode`, WebUI) без них стёрла бы замены остальных.
//! - `PUT /solutions/{guid}/proxy {default, agents, limit_tokens}` → 200, тело — как у `GET`:
//!   - только человек — сессия WebUI ([`Principal::is_human`]); токен — 403: с M4 (§11.4) любой
//!     токен — агентский, столбец `tokens.human` не читается **[решение исполнителя M9.1]**;
//!   - доступ к решению — как у `GET` (чужое решение — 404, запрос доступа не одобрен — 403);
//!   - тело — весь выбор, разбор строгий ([`PutBody`]) **[решение контроллера M9.1]**: незнакомое
//!     поле — 400 (опечатка `{"agent": …}` иначе молча стёрла бы замены); затем
//!     [`ProjectModes::validate`]: режим вне [`AVAILABLE`] или незнакомый агент — 400 с текстом;
//!   - запись — чтение прежнего значения и запись с `rev` + 1 одной транзакцией
//!     (`update_user_setting`, а не `set_user_settings`) **[решение исполнителя M9.1]**: два
//!     одновременных `PUT` не получат один `rev`. Тот же выбор — без записи и аудита (нечитаемая
//!     строка перезаписывается и им). Затем сброс кэша настроек пользователя (`user_flags`) и
//!     аудит `user.settings.update {key, from, to}`.
//! - `/recall(session_start)` с решением — поле `hooks.proxy {modes, available}` ([`hooks_json`]):
//!   хук пишет `modes` в регистрацию сессии у посредника (§5.1).
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use zam_core::proxy::{AGENTS, AVAILABLE, PROJECT_KEY_PREFIX, ProjectModes, ProxyMode};
use zam_core::{Id, SolutionGuid};

use super::scope::{Mode, space_scope};
use super::{parse_body, query};
use crate::app::AppState;
use crate::auth::{Client, Principal};
use crate::error::ApiError;

/// Поле числа изменений в значении строки.
const REV: &str = "rev";
/// Отказ токену в `PUT` (текст для человека; тот же совет печатает `zam proxy mode`).
pub const PUT_HUMAN_ONLY: &str = "менять режим — в WebUI: Решения → Контекст агентов";

/// Ключ `user_settings` режимов решения `guid`.
fn key(guid: &SolutionGuid) -> String {
    format!("{PROJECT_KEY_PREFIX}{guid}")
}

/// Режимы и `rev` из значения строки `v`; не разбирается — `None` (WARN) и `rev` значения.
fn parse_row(v: &Value) -> (Option<ProjectModes>, u64) {
    let rev = v.get(REV).and_then(Value::as_u64).unwrap_or(0);
    match serde_json::from_value::<ProjectModes>(v.clone()) {
        Ok(m) => (Some(m), rev),
        Err(e) => {
            tracing::warn!(error = %e, "режимы проекта посредника не разбираются: «Обычный»");
            (None, rev)
        }
    }
}

/// Режимы и `rev` из значения строки `v`; нет строки — умолчание и 0; не разбирается — умолчание
/// (WARN) и `rev` значения.
fn stored(v: Option<&Value>) -> (ProjectModes, u64) {
    match v {
        None => (ProjectModes::default(), 0),
        Some(v) => {
            let (m, rev) = parse_row(v);
            (m.unwrap_or_default(), rev)
        }
    }
}

/// Значение строки: режимы `m` и число изменений `rev`.
fn row(m: &ProjectModes, rev: u64) -> Value {
    let mut v = match serde_json::to_value(m) {
        Ok(Value::Object(o)) => o,
        _ => Map::new(),
    };
    v.insert(REV.to_string(), json!(rev));
    Value::Object(v)
}

/// Режимы и `rev` пользователя `user` для решения `guid`.
async fn read(
    st: &AppState,
    user: Id,
    guid: &SolutionGuid,
) -> Result<(ProjectModes, u64), ApiError> {
    let k = key(guid);
    let rows = st.system.user_settings(user).await?;
    Ok(stored(rows.iter().find(|(r, _)| *r == k).map(|(_, v)| v)))
}

/// Режимы проекта `guid` у пользователя `user` (строка `proxy.project.<guid>`); нет строки —
/// [`ProjectModes::default`].
pub(crate) async fn project_modes(
    st: &AppState,
    user: Id,
    guid: &SolutionGuid,
) -> Result<ProjectModes, ApiError> {
    Ok(read(st, user, guid).await?.0)
}

/// Имена режимов этой версии.
fn available() -> Vec<&'static str> {
    AVAILABLE.iter().map(|m| m.as_str()).collect()
}

/// Поле `hooks.proxy` ответа `/recall(session_start)`: `{modes: ProjectModes, available}`; сбой
/// чтения — `None` (WARN, поле не ставится: хук оставляет регистрацию без режимов).
pub(crate) async fn hooks_json(st: &AppState, user: Id, guid: &SolutionGuid) -> Option<Value> {
    match project_modes(st, user, guid).await {
        Ok(m) => Some(json!({ "modes": m, "available": available() })),
        Err(e) => {
            tracing::warn!(error = %e, "recall: режимы проекта посредника не прочитаны");
            None
        }
    }
}

/// Ответ `GET /proxy/settings` и `PUT /solutions/{guid}/proxy`.
fn settings_json(guid: &SolutionGuid, m: &ProjectModes, rev: u64) -> Value {
    let modes: Map<String, Value> = AGENTS
        .iter()
        .map(|a| (a.to_string(), json!(m.effective(a))))
        .collect();
    json!({
        "solution": guid,
        "default": m.default,
        "agents": m.agents,
        "modes": modes,
        "limit_tokens": m.limit_tokens,
        "available": available(),
        "rev": rev,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsQuery {
    solution: Option<String>,
}

/// `GET /proxy/settings?solution=<guid>`.
pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<SettingsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let guid: SolutionGuid = q
        .solution
        .as_deref()
        .and_then(|g| g.trim().parse().ok())
        .ok_or_else(|| ApiError::BadRequest("solution: GUID решения".into()))?;
    let scope = space_scope(&st, &p, &headers, guid.as_str(), Mode::Read).await?;
    let (m, rev) = read(&st, scope.user.id, &guid).await?;
    Ok(Json(settings_json(&guid, &m, rev)))
}

/// Тело `PUT /solutions/{guid}/proxy` — весь выбор, поля строго **[решение контроллера M9.1]**:
/// тело заменяет выбор целиком, и незнакомое поле (опечатка) — 400, а не молча пустой выбор.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutBody {
    #[serde(default)]
    default: ProxyMode,
    #[serde(default)]
    agents: BTreeMap<String, ProxyMode>,
    #[serde(default)]
    limit_tokens: BTreeMap<String, u64>,
}

impl From<PutBody> for ProjectModes {
    fn from(b: PutBody) -> ProjectModes {
        ProjectModes {
            default: b.default,
            agents: b.agents,
            limit_tokens: b.limit_tokens,
        }
    }
}

/// Исход записи: действующие режимы, `rev` и, если строка изменилась, прежнее и новое значения
/// для аудита.
type Written = (ProjectModes, u64, Option<(Option<Value>, Value)>);

/// `PUT /solutions/{guid}/proxy`.
pub async fn put(
    State(st): State<AppState>,
    p: Principal,
    client: Client,
    headers: HeaderMap,
    Path(guid): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if !p.is_human() {
        return Err(ApiError::Denied(PUT_HUMAN_ONLY.into()));
    }
    // GUID пути — как у прочих маршрутов решения: не GUID — 404 (а не личное пространство)
    let guid: SolutionGuid = guid.trim().parse().map_err(|_| ApiError::NotFound)?;
    let scope = space_scope(&st, &p, &headers, guid.as_str(), Mode::Read).await?;
    let user = scope.user.id;
    let want: ProjectModes = parse_body::<PutBody>(&body)?.into();
    want.validate(AVAILABLE).map_err(ApiError::BadRequest)?;
    let k = key(&guid);
    let kk = k.clone();
    let written = st
        .system
        .update_user_setting(user, &k, move |rows| -> (Option<Value>, Written) {
            let old = rows.iter().find(|(r, _)| *r == kk).map(|(_, v)| v.clone());
            // нечитаемая строка перезаписывается и тем же выбором: иначе она осталась бы навсегда
            let (cur, rev) = match &old {
                None => (Some(ProjectModes::default()), 0),
                Some(v) => parse_row(v),
            };
            if cur.as_ref() == Some(&want) {
                return (None, (want, rev, None));
            }
            let next = rev + 1;
            let to = row(&want, next);
            (Some(to.clone()), (want, next, Some((old, to))))
        })
        .await;
    // как у `PATCH /auth/settings`: и при ошибке — дошла ли правка до базы, неизвестно
    st.user_flags.invalidate(user);
    let (m, rev, change) = written?;
    if let Some((from, to)) = change {
        st.system
            .audit(
                &p.actor(),
                Some(user),
                "user.settings.update",
                Some(&user.to_string()),
                Some(&client.ip.to_string()),
                json!({ "key": k, "from": from.unwrap_or(Value::Null), "to": to }),
            )
            .await?;
    }
    Ok(Json(settings_json(&guid, &m, rev)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zam_core::proxy::ProxyMode;

    /// Значение строки: режимы и `rev` туда и обратно; нет строки — умолчание и 0; чужая форма —
    /// умолчание с `rev` значения; незнакомое поле пропускается.
    #[test]
    fn stored_roundtrip() {
        let m = ProjectModes {
            default: ProxyMode::Normal,
            agents: [("codex".to_string(), ProxyMode::Limit)].into(),
            limit_tokens: [("claude-code".to_string(), 120_000)].into(),
        };
        let v = row(&m, 3);
        assert_eq!(v["rev"], 3, "{v}");
        assert_eq!(stored(Some(&v)), (m, 3));
        assert_eq!(stored(None), (ProjectModes::default(), 0));
        let bad = json!({"default": "turbo", "rev": 5});
        assert_eq!(stored(Some(&bad)), (ProjectModes::default(), 5));
        let future = json!({"default": "normal", "epoch_hint": true});
        assert_eq!(stored(Some(&future)), (ProjectModes::default(), 0));
    }

    /// Ответ: действующий режим каждого агента, сохранённый выбор, режимы этой версии.
    #[test]
    fn settings_json_effective_modes() {
        let g: SolutionGuid = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162".parse().unwrap();
        let m = ProjectModes {
            default: ProxyMode::Normal,
            agents: [("codex".to_string(), ProxyMode::Memory)].into(),
            limit_tokens: Default::default(),
        };
        let v = settings_json(&g, &m, 2);
        assert_eq!(
            v["modes"],
            json!({"claude-code": "normal", "codex": "memory", "kimi-code": "normal"})
        );
        assert_eq!(v["default"], "normal");
        assert_eq!(v["agents"], json!({"codex": "memory"}));
        assert_eq!(v["available"], json!(["normal", "limit", "memory"]));
        assert_eq!(v["rev"], 2);
        assert_eq!(v["solution"], g.as_str());
    }
}
