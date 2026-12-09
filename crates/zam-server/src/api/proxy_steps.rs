//! Посредник памяти на сервере (M9.1 §8.3, признак `memory_proxy`): шаги сессий от локального
//! посредника `zam proxy`, расход моделей агентов по дням и последняя квота агентов.
//!
//! - `POST /sessions/{id}/steps {agent, solution?, parent?, steps: [Step]}` → 200 `{accepted,
//!   duplicates, renumbered, warnings?}` — пачка шагов ([`zam_core::proxy::StepsBatch`]); тело до
//!   [`STEPS_BODY_MAX`], иначе 413; незнакомые поля пропускаются (посредник бывает новее
//!   сервера). Пачка проверяется ([`zam_store::check_steps`]: до 64 шагов, `seq` от 1, имена,
//!   моменты; иначе 400) **до** регистрации сессии — неверная пачка сессию не создаёт
//!   **[решение контроллера M9.1]**. Сессии нет в базе пользователя запроса — она
//!   регистрируется, как `POST /sessions` (агент пачки, решение, машина `X-Zam-Machine`, токен,
//!   родитель `parent` — `parent_of`: сессия субагента Codex со своим id дочерняя и в
//!   «Последнее известное состояние» дайджеста не попадает; итоговая рецензия M9.1, I1); есть —
//!   её поля касания и родитель не меняются: хвост шагов после `SessionEnd` её не «оживляет»
//!   **[решение исполнителя M9.1]**. Сессия без решения получает решение пачки, у сессии другое
//!   решение — 409 ([`zam_store::insert_steps`]). Повтор шага, занятый номер, пределы текстов —
//!   правило хранилища; в той же транзакции — суммы дня и квота агента. Токен `ro` — 403, решение
//!   пачки или сессии вне области токена — 403 `/problems/token-scope`;
//! - `GET /sessions/{id}/steps?since_seq=&limit=` → `{items: [Step]}` — шаги с `seq > since_seq`
//!   (по умолчанию 0) по возрастанию номера, `limit` 1..=[`STEPS_MAX`] (по умолчанию
//!   [`STEPS_DEFAULT`]); `started_at` — в формате хранилища (UTC, шесть знаков долей). Сессии нет —
//!   404, сессия проекта вне области токена — 403;
//! - `POST /usage/models {rows: [{day, agent, model, class, requests, errors, usage}], batch_id?}`
//!   → 200 `{accepted, duplicate}` — расход сессий «вне проекта» (решение `''`) прибавляется к
//!   суммам дня; пачка с уже принятым `batch_id` — `{accepted: 0, duplicate: true}`, суммы не
//!   меняются ([`zam_store::add_usage_rows`]); токен `ro` — 403;
//! - `GET /usage/models?from=&to=&agent=&solution=&group=` → `{from, to, group, items: [{key,
//!   agent, requests, errors, usage}]}` — суммы по группе `day | model | solution | session` (по
//!   умолчанию `day` **[решение исполнителя M9.1]**) и агенту, по возрастанию ключа и агента.
//!   `from`, `to` — дни UTC `yyyy-MM-dd` включительно; без `to` — сегодня, без `from` —
//!   [`USAGE_DAYS_DEFAULT`] дней по `to`; `solution=` (пусто) — «вне проекта», GUID — это решение
//!   (вне области токена — 403). Ограниченный токен без `solution` видит суммы «вне проекта» и
//!   решений своей области (M8.2 §1.2) **[решение исполнителя M9.1]**;
//! - `GET /usage/quota` → `[{agent, at, quota}]` — последнее наблюдение квоты каждого агента.
//!
//! **Маскировка** **[решение контроллера M9.1]** — как у снимка сессии ([`super::snapshot`]):
//! сервер повторяет `scan_secrets_ext` для текстов шага (`prompt`, `answer`, у вызовов — `args`,
//! `result_head`, `result_tail`) при записи и при выдаче; находку маскирует сам, отвечает
//! `warnings: ["secrets_masked"]` (упор сканера в предел повторов — ещё `secrets_scan_depth`) и
//! пишет WARN без текста и без id сессии. Тексты пачки больше [`BLOCKING_FROM`] — в
//! `spawn_blocking`. Маска — до пределов хранилища: обрезка не оставляет половину секрета.
//!
//! Всё — в базе пользователя запроса (у администратора — `X-Zam-User`). Маршруты — вне
//! `memory_routes`: это служебный учёт, а не запись в память (`memory_writes` не растёт).
//! Параметры query разбираются строго: незнакомый — 400.
use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use jiff::Span;
use jiff::civil::Date;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::SolutionGuid;
use zam_core::proxy::{Step, StepsBatch, UsageBatch};
use zam_store::{
    SessionTouch, UsageAgg, UsageGroup, UsageQuery, add_usage_rows, check_steps, get_session,
    insert_steps, list_steps, quotas, register_session, usage_models,
};

use super::agent_view::{BLOCKING_FROM, blocking};
use super::scope::{require_rw, require_solution_in_scope, token_scope};
use super::sessions::{requester_db, session_in_scope};
use super::snapshot::{WARN_SCAN_DEPTH, WARN_SECRETS_MASKED};
use super::{json_body, query};
use crate::app::AppState;
use crate::attrib::{MACHINE_HEADER, header_value};
use crate::auth::Principal;
use crate::error::ApiError;

/// Предел тела `POST /sessions/{id}/steps`, байт.
pub const STEPS_BODY_MAX: usize = 16 * 1024 * 1024;
/// Шагов в ответе `GET /sessions/{id}/steps` по умолчанию.
pub const STEPS_DEFAULT: u32 = 200;
/// Предел шагов в ответе `GET /sessions/{id}/steps`.
pub const STEPS_MAX: u32 = 500;
/// Окно `GET /usage/models` по умолчанию, дней (по `to` включительно).
pub const USAGE_DAYS_DEFAULT: i64 = 7;

/// Тексты шага, которые маскирует сервер: `prompt`, `answer`, у вызовов — `args`, `result_head`,
/// `result_tail`.
fn step_texts(s: &mut Step) -> impl Iterator<Item = &mut String> {
    let calls = s
        .calls
        .iter_mut()
        .flat_map(|c| [&mut c.args, &mut c.result_head, &mut c.result_tail]);
    s.prompt.iter_mut().chain(s.answer.iter_mut()).chain(calls)
}

/// Объём текстов шагов ([`step_texts`]), байт.
fn texts_len(steps: &[Step]) -> usize {
    steps
        .iter()
        .map(|s| {
            let calls: usize = s
                .calls
                .iter()
                .map(|c| c.args.len() + c.result_head.len() + c.result_tail.len())
                .sum();
            s.prompt.as_ref().map_or(0, String::len)
                + s.answer.as_ref().map_or(0, String::len)
                + calls
        })
        .sum()
}

/// Повторная маскировка текстов шагов (как полей снимка): число полей с находками и признак
/// упора сканера в предел повторов.
fn remask_steps(steps: &mut [Step]) -> (usize, bool) {
    let (mut n, mut capped) = (0, false);
    for s in steps {
        for t in step_texts(s) {
            let scan = zam_markdown::scan_secrets_ext(t);
            if scan.hits.is_empty() {
                continue;
            }
            *t = zam_markdown::mask_secrets(t, &scan.hits);
            n += 1;
            capped |= scan.depth_capped;
        }
    }
    (n, capped)
}

/// [`remask_steps`] над своими шагами: тексты больше [`BLOCKING_FROM`] — в `spawn_blocking` (пул
/// снят — 503).
async fn remask_owned(mut steps: Vec<Step>) -> Result<(Vec<Step>, usize, bool), ApiError> {
    if texts_len(&steps) <= BLOCKING_FROM {
        let (n, capped) = remask_steps(&mut steps);
        return Ok((steps, n, capped));
    }
    blocking(move || {
        let (n, capped) = remask_steps(&mut steps);
        (steps, n, capped)
    })
    .await
}

/// Родитель новой сессии `id` — поле `parent` пачки (итоговая рецензия M9.1, I1): без пробелов по
/// краям, годный как id сессии ([`zam_store::check_session_id`]) и не равный `id`; иначе `None` без
/// отказа — пачка пишется и без родителя.
fn parent_of(parent: Option<&str>, id: &str) -> Option<String> {
    let p = parent?.trim();
    (zam_store::check_session_id(p).is_ok() && p != id).then(|| p.to_string())
}

/// `POST /sessions/{id}/steps`.
pub async fn add(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    require_rw(&p)?;
    let b: StepsBatch = json_body(body)?;
    zam_store::check_session_id(&id)?;
    // [решение контроллера M9.1] пачка проверяется до регистрации сессии: неверная пачка сессию
    // не создаёт
    check_steps(&b)?;
    let solution = b
        .solution
        .as_deref()
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(|g| {
            g.parse::<SolutionGuid>()
                .map_err(|_| ApiError::BadRequest("solution: GUID решения".into()))
        })
        .transpose()?;
    if let Some(g) = &solution {
        require_solution_in_scope(&st, &p, g.as_str()).await?;
    }
    // [решение контроллера M9.1] маска — до записи и до пределов хранилища
    let StepsBatch {
        agent,
        steps,
        parent,
        ..
    } = b;
    let (steps, masked, depth_capped) = remask_owned(steps).await?;
    let db = requester_db(&st, &p, &headers).await?;
    match get_session(&db, &id).await? {
        // родитель существующей сессии не меняется
        Some(s) => session_in_scope(&st, &p, &s).await?,
        None => {
            let agent = agent.trim();
            let touch = SessionTouch {
                id: id.clone(),
                token_id: p.token_id(),
                solution_guid: solution.clone(),
                area: None,
                machine: header_value(&headers, MACHINE_HEADER)?,
                agent: (!agent.is_empty()).then(|| agent.to_string()),
                parent_id: parent_of(parent.as_deref(), &id),
                agent_type: None,
                epoch: 0,
            };
            register_session(&db, &touch).await?;
        }
    }
    let solution = solution.map(|g| g.as_str().to_string());
    let b = StepsBatch {
        agent,
        solution: solution.clone(),
        parent: None,
        steps,
    };
    let r = insert_steps(&db, &id, solution.as_deref(), &b).await?;
    let mut out = json!(r);
    if masked > 0 {
        // без текста находок и без id сессии
        tracing::warn!(
            fields = masked,
            depth_capped,
            "шаги сессии: сервер замаскировал секреты (secrets_masked)"
        );
        let mut warnings = vec![WARN_SECRETS_MASKED];
        if depth_capped {
            warnings.push(WARN_SCAN_DEPTH);
        }
        out["warnings"] = json!(warnings);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepsQuery {
    since_seq: Option<u64>,
    limit: Option<u32>,
}

/// `GET /sessions/{id}/steps`.
pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    q: Result<Query<StepsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let limit = q.limit.unwrap_or(STEPS_DEFAULT);
    if !(1..=STEPS_MAX).contains(&limit) {
        return Err(ApiError::BadRequest(format!("limit: от 1 до {STEPS_MAX}")));
    }
    let db = requester_db(&st, &p, &headers).await?;
    let s = get_session(&db, &id).await?.ok_or(ApiError::NotFound)?;
    session_in_scope(&st, &p, &s).await?;
    let items = list_steps(&db, &id, q.since_seq.unwrap_or(0), limit).await?;
    // [решение контроллера M9.1] перемаскировка при выдаче, как у снимка: шаги, записанные
    // прежними правилами сканера, — по нынешним
    let (items, _, _) = remask_owned(items).await?;
    Ok(Json(json!({ "items": items })))
}

/// `POST /usage/models`.
pub async fn add_usage(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    require_rw(&p)?;
    let b: UsageBatch = json_body(body)?;
    let db = requester_db(&st, &p, &headers).await?;
    let r = add_usage_rows(&db, &b).await?;
    Ok(Json(json!(r)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageModelsQuery {
    from: Option<String>,
    to: Option<String>,
    agent: Option<String>,
    solution: Option<String>,
    group: Option<UsageGroup>,
}

/// День `yyyy-MM-dd` параметра `what`; иначе 400.
fn day(what: &str, s: &str) -> Result<Date, ApiError> {
    let s = s.trim();
    match s.parse::<Date>() {
        Ok(d) if d.to_string() == s => Ok(d),
        _ => Err(ApiError::BadRequest(format!("{what}: день yyyy-MM-dd"))),
    }
}

/// `GET /usage/models`.
pub async fn usage(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<UsageModelsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let to = match q.to.as_deref() {
        Some(s) => day("to", s)?,
        None => zam_store::time::utc_today(),
    };
    let from = match q.from.as_deref() {
        Some(s) => day("from", s)?,
        None => to
            .checked_sub(Span::new().days(USAGE_DAYS_DEFAULT - 1))
            .map_err(|e| ApiError::BadRequest(format!("to: {e}")))?,
    };
    if from > to {
        return Err(ApiError::BadRequest("from: не позже to".into()));
    }
    let solution = match q.solution.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(String::new()),
        Some(g) => {
            let g = g.parse::<SolutionGuid>().map_err(|_| {
                ApiError::BadRequest("solution: GUID решения или пусто — «вне проекта»".into())
            })?;
            require_solution_in_scope(&st, &p, g.as_str()).await?;
            Some(g.as_str().to_string())
        }
    };
    let group = q.group.unwrap_or_default();
    let base = UsageQuery {
        from: from.to_string(),
        to: to.to_string(),
        agent: q
            .agent
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty()),
        solution,
        group,
    };
    let db = requester_db(&st, &p, &headers).await?;
    let items = match token_scope(&p) {
        // ограниченный токен без решения (M8.2 §1.2): «вне проекта» и решения его области —
        // запросом на каждое, суммы сводятся по ключу и агенту
        Some(sc) if base.solution.is_none() => {
            let parts = std::iter::once(String::new())
                .chain(sc.solutions.iter().map(|g| g.as_str().to_string()));
            let mut merged: BTreeMap<(String, String), UsageAgg> = BTreeMap::new();
            for s in parts {
                let part = UsageQuery {
                    solution: Some(s),
                    ..base.clone()
                };
                for a in usage_models(&db, &part).await? {
                    match merged.get_mut(&(a.key.clone(), a.agent.clone())) {
                        Some(m) => {
                            m.requests = m.requests.saturating_add(a.requests);
                            m.errors = m.errors.saturating_add(a.errors);
                            m.usage.add(&a.usage);
                        }
                        None => {
                            merged.insert((a.key.clone(), a.agent.clone()), a);
                        }
                    }
                }
            }
            merged.into_values().collect()
        }
        _ => usage_models(&db, &base).await?,
    };
    Ok(Json(json!({
        "from": base.from,
        "to": base.to,
        "group": group.as_str(),
        "items": items,
    })))
}

/// `GET /usage/quota`.
pub async fn quota(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let db = requester_db(&st, &p, &headers).await?;
    let items: Vec<Value> = quotas(&db)
        .await?
        .into_iter()
        .map(|(agent, at, quota)| json!({ "agent": agent, "at": at, "quota": quota }))
        .collect();
    Ok(Json(Value::Array(items)))
}
