//! Очистка истории из WebUI (M8.2 §2.4): «Администрирование → Очистка». Только сессия
//! администратора WebUI (`AdminOnly`); токену и сессии пользователя — 403.
//!
//! - `POST /admin/purge` `{user: <id> | null, kinds: [...], before?: <дата>, keep_last?: N,
//!   dry_run: bool}`: виды — `revisions`, `entry_revisions`, `vault_revisions`, `trash`, `audit`,
//!   `usage`; условие — ровно одно: `before` (`YYYY-MM-DD` — полночь UTC, или момент RFC 3339) или
//!   `keep_last` (0…1 000 000); `dry_run` обязателен (без него — 400: удаление только явно).
//!   - `dry_run: true` → 200 `{dry_run, user, kinds, before, keep_last, totals, users, system}` —
//!     числа без изменений ([`crate::purge::preview`]);
//!   - `dry_run: false` → 202 `{started_at, request}`: очистка заданием в процессе сервера
//!     ([`crate::purge`]), одна за раз (занято — 409 `/problems/purge-running` с `running`);
//!     сервер останавливается — 503 `/problems/busy`.
//! - `GET /admin/purge` → `{running: {started_at, request, done} | null, last_run: {started_at,
//!   finished_at, ok, error, ms, result} | null}`: опрос страницы до итога; `result` — те же поля,
//!   что у предпросмотра, с `dry_run: false`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use zam_store::time::fmt_ts;
use zam_store::{PurgeCond, PurgeKind};

use super::{parse_body, parse_id};
use crate::app::AppState;
use crate::auth::{AdminOnly, Client};
use crate::error::ApiError;
use crate::purge::{PurgeRequest, preview, run_job};

/// `Retry-After` отказа во время остановки сервера, с.
const STOPPING_RETRY_S: u64 = 5;
/// Предел `keep_last`.
const KEEP_LAST_MAX: i64 = 1_000_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    #[serde(default)]
    user: Option<String>,
    kinds: Vec<String>,
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    keep_last: Option<i64>,
    dry_run: bool,
}

/// Момент «старше»: дата `YYYY-MM-DD` — полночь UTC, иначе метка RFC 3339 со смещением.
fn parse_before(s: &str) -> Result<jiff::Timestamp, ApiError> {
    let s = s.trim();
    // момент — первым: разбор даты jiff принимает и строку со временем (берёт дату)
    if let Ok(t) = s.parse::<jiff::Timestamp>() {
        return Ok(t);
    }
    let date = (s.len() == 10)
        .then(|| s.parse::<jiff::civil::Date>().ok())
        .flatten()
        .and_then(|d| d.to_zoned(jiff::tz::TimeZone::UTC).ok());
    date.map(|z| z.timestamp()).ok_or_else(|| {
        ApiError::BadRequest(
            "before: дата YYYY-MM-DD или момент RFC 3339 (2026-11-30T12:00:00Z)".into(),
        )
    })
}

fn request_of(b: Body) -> Result<(PurgeRequest, bool), ApiError> {
    let user = b.user.as_deref().map(parse_id).transpose()?;
    if b.kinds.is_empty() {
        return Err(ApiError::BadRequest(
            "kinds: выберите хотя бы один вид".into(),
        ));
    }
    let mut kinds = Vec::with_capacity(b.kinds.len());
    for k in &b.kinds {
        let Some(k) = PurgeKind::parse(k) else {
            let all: Vec<&str> = PurgeKind::ALL.iter().map(|k| k.as_str()).collect();
            return Err(ApiError::BadRequest(format!(
                "kinds: неизвестный вид «{k}»; допустимы {}",
                all.join(", ")
            )));
        };
        kinds.push(k);
    }
    kinds.sort();
    kinds.dedup();
    let cond = match (b.before.as_deref(), b.keep_last) {
        (Some(s), None) => PurgeCond::Before(parse_before(s)?),
        (None, Some(n)) if (0..=KEEP_LAST_MAX).contains(&n) => {
            PurgeCond::KeepLast(u32::try_from(n).unwrap_or(u32::MAX))
        }
        (None, Some(_)) => {
            return Err(ApiError::BadRequest(format!(
                "keep_last: целое от 0 до {KEEP_LAST_MAX}"
            )));
        }
        _ => {
            return Err(ApiError::BadRequest(
                "условие — одно: before (старше даты) или keep_last (оставить N последних)".into(),
            ));
        }
    };
    Ok((PurgeRequest { user, kinds, cond }, b.dry_run))
}

/// `POST /admin/purge`.
pub async fn start(
    _: AdminOnly,
    State(st): State<AppState>,
    client: Client,
    body: Bytes,
) -> Result<Response, ApiError> {
    let (req, dry_run) = request_of(parse_body(&body)?)?;
    if dry_run {
        let rep = preview(&st, &req).await?;
        let mut out = rep.to_json(&req);
        out["dry_run"] = json!(true);
        return Ok(Json(out).into_response());
    }
    if st.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(ApiError::ShuttingDown {
            retry_after_s: STOPPING_RETRY_S,
        });
    }
    // пользователь проверяется до задания: 404 — ответом, а не итогом задания
    if let Some(u) = req.user {
        st.system.get_user(u).await?.ok_or(ApiError::NotFound)?;
    }
    let request = req.to_json();
    let guard = st
        .purge
        .try_start(request.clone())
        .map_err(|r| ApiError::PurgeRunning(json!(r)))?;
    let started_at = fmt_ts(guard.started_at());
    let ip = client.ip.to_string();
    tracing::info!(ip = %ip, request = %request, "очистка истории начата");
    let job = st.clone();
    tokio::spawn(async move { run_job(job, guard, req, ip).await });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"started_at": started_at, "request": request})),
    )
        .into_response())
}

/// `GET /admin/purge`.
pub async fn status(_: AdminOnly, State(st): State<AppState>) -> Json<Value> {
    let (running, last) = st.purge.state();
    Json(json!({"running": running, "last_run": last}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(v: Value) -> Result<(PurgeRequest, bool), ApiError> {
        request_of(serde_json::from_value(v).map_err(|e| ApiError::BadRequest(e.to_string()))?)
    }

    #[test]
    fn request_rules() {
        let (r, dry) = body(
            json!({"kinds": ["trash", "revisions", "trash"], "keep_last": 3, "dry_run": true}),
        )
        .unwrap();
        assert!(dry);
        assert_eq!(r.kinds, [PurgeKind::Revisions, PurgeKind::Trash]);
        assert_eq!(r.cond, PurgeCond::KeepLast(3));
        assert_eq!(r.user, None);
        let (r, _) =
            body(json!({"kinds": ["audit"], "before": "2026-11-01", "dry_run": false})).unwrap();
        assert_eq!(
            r.cond,
            PurgeCond::Before("2026-11-01T00:00:00Z".parse().unwrap())
        );
        let (r, _) = body(
            json!({"kinds": ["usage"], "before": "2026-11-01T10:00:00+03:00", "dry_run": true}),
        )
        .unwrap();
        assert_eq!(
            r.cond,
            PurgeCond::Before("2026-11-01T07:00:00Z".parse().unwrap())
        );
        for bad in [
            json!({"kinds": [], "keep_last": 1, "dry_run": true}),
            json!({"kinds": ["nope"], "keep_last": 1, "dry_run": true}),
            json!({"kinds": ["trash"], "dry_run": true}),
            json!({"kinds": ["trash"], "keep_last": 1, "before": "2026-01-01", "dry_run": true}),
            json!({"kinds": ["trash"], "keep_last": -1, "dry_run": true}),
            json!({"kinds": ["trash"], "before": "вчера", "dry_run": true}),
            json!({"kinds": ["trash"], "keep_last": 1, "user": "x", "dry_run": true}),
        ] {
            assert!(
                matches!(body(bad.clone()), Err(ApiError::BadRequest(_))),
                "{bad}"
            );
        }
        // без dry_run — 400 (удаление только явно)
        assert!(
            serde_json::from_value::<Body>(json!({"kinds": ["trash"], "keep_last": 1})).is_err()
        );
    }
}
