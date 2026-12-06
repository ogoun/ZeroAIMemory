//! Локальные модели пользователя (M7.3 §6.2 пп. 8, 9; с M8.10 — §17.6г): проверка подключения и
//! журнал отправок — только человеку (сессия WebUI пользователя или администратор; по токену —
//! 403: агент не проверяет и не читает подключения владельца).
//!
//! - `POST /models/test[?user=<id>]` с телом `{id | conn, task}` (M8.10 §17.6г п. 6) → `{ok, ms,
//!   class?, hint?, thinking?, url?, models?, total_slots, host, external}` (`host`, `external` —
//!   куда идёт запрос: хост закреплённого адреса и «вне LAN», у несохранённого — по адресу
//!   записи Vault сейчас; раунд правок 1 T13г): фиксированный запрос без данных памяти
//!   протоколом подключения ([`crate::works::conn::test_with`]; неудача после отправки — с полным
//!   адресом запроса `url`, у `not_found` — имена моделей сервера `models`, M7.6 решение 169);
//!   строка журнала `kind = test`. `id` — сохранённое подключение списка `models`; `conn` —
//!   несохранённое (вход как у `models.add`, имя не нужно; ошибки входа — 422 с полем
//!   `models.new.<поле>`, как у `PATCH`); ровно одно из них, иначе 400 (форма тела проверяется
//!   раньше задачи). `task` — задача перечня (обязательна; неизвестная — 422): у `preprocess` —
//!   слот интерактивной полосы (`[works] preprocess_parallel`, путь справки), у прочих — фоновой
//!   (`[works] max_parallel`, §3.1).
//!   У подключения исполнителя (назначено видам работ) успешная проверка снимает его паузу
//!   (`model_id` паузы; кроме `vault_changed`); на паузе `vault_changed` этого подключения (и при
//!   адресе записи Vault, изменённом после сохранения) — 409 «адрес изменён: был <хост> → стал
//!   <хост> — подтвердите» `{code: vault_changed, was, now}` **без обращения** (подтверждение —
//!   `PATCH models.update {id, confirm_url}`). У прочих (только справка, несохранённое) пауза не
//!   читается и не ставится (изменённый адрес — тот же 409 без паузы). Неизвестный `id` — 422;
//!   `[works] enabled = false` и `model_access = "off"` — 409 `/problems/works-disabled` (один
//!   вид, как у ручных запусков, решение 76; причина — в `detail`); у пользователя уже идёт
//!   обращение — 409 `code: model_busy`. `total_slots` — слотов у сервера модели (`/props`
//!   llama-server; `null` — неизвестно или не спрашивали, [`crate::works::props`]). Прежние `POST
//!   /works/model/test` и `/preprocess/model/test` убраны (их звал только WebUI).
//! - `GET /works/calls?days=&user=` → `{days, calls: […]}`: метаданные обращений за `days`
//!   суток (1..=180, по умолчанию 7; не больше [`CALLS_LIMIT`] строк, новые первыми) — без
//!   текста пакета и ответа; у строки ответа, не разобранного как JSON (работа `bad_json`), —
//!   `json_error`: причина этой попытки без текста ответа (M7.7, признак `works_result_reasons`).
//!   С M8.10 (§17.6г п. 6) у строки — подключение `model_id`, `model_name` ([`call_model`];
//!   `null` — не найдено в списке).
//! - Строки журнала `kind = preprocess` несут поле `preprocess` — сводку запуска
//!   ([`crate::preprocess::client::RunSummary`]: `prompt` — первые 80 символов запроса, `steps`,
//!   `sources`, `selected`, `reason?`, `note_dropped`, `total_ms`, `conn` — id подключения; до
//!   M8.10 — `own | works`), `run` у них — `null`.
//!
//! Пользователь запроса — как у очереди ([`super::works::works_user`]: `?user=` чужого — только
//! администратору, без него — пользователь запроса, у администратора — `X-Zam-User` или он сам),
//! но только человеку: по токену — 403.
use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::Id;
use zam_store::work_calls::{self, CallRow};

use super::{parse_body, parse_id, query};
use crate::app::AppState;
use crate::auth::{Client, Principal};
use crate::error::ApiError;
use crate::preprocess::client::RunSummary;
use crate::works::NightCtx;
use crate::works::conn::{self, TestConn, TestRefusal};
use crate::works::models::{ModelTask, UserModel, UserModels};
use crate::works::slots::Lane;

/// Строк журнала в ответе `GET /works/calls` — не больше.
pub const CALLS_LIMIT: usize = 1000;
/// Окно журнала по умолчанию и наибольшее, суток (хранение — 180 суток).
pub const CALLS_DAYS_DEFAULT: u32 = 7;
pub const CALLS_DAYS_MAX: u32 = 180;

#[derive(Deserialize)]
pub struct UserQuery {
    user: Option<String>,
}

#[derive(Deserialize)]
pub struct CallsQuery {
    user: Option<String>,
    days: Option<u32>,
}

/// Пользователь запроса — только человеку (токен — 403), выбор пользователя — тот же, что у
/// очереди ([`super::works::works_user`]; финальное ревью M7.3, Minor 6: одна политика).
async fn target_user(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    user: Option<&str>,
) -> Result<Id, ApiError> {
    if !p.is_human() {
        return Err(ApiError::Forbidden);
    }
    super::works::works_user(st, p, headers, user).await
}

/// Тело `POST /models/test`: сохранённое подключение `id` или несохранённое `conn` и задача.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelTestBody {
    id: Option<String>,
    conn: Option<Value>,
    task: String,
}

/// `POST /models/test[?user=]` `{id | conn, task}` → `{ok, ms, class?, hint?, thinking?, url?,
/// models?, total_slots}` (см. модуль).
pub async fn test(
    State(st): State<AppState>,
    client: Client,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<UserQuery>, QueryRejection>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let user = target_user(&st, &p, &headers, q.user.as_deref()).await?;
    let req: ModelTestBody = parse_body(&body)?;
    // форма тела — раньше задачи: `{task}` без `id` и `conn` — 400, а не 422 (раунд правок 1
    // T13г, Minor 1)
    let target = match (req.id, req.conn) {
        (Some(raw), None) => Ok(raw),
        (None, Some(raw)) => Err(raw),
        _ => {
            return Err(ApiError::BadRequest(
                "нужно одно из полей: id — сохранённое подключение или conn — несохранённое".into(),
            ));
        }
    };
    let Some(task) = ModelTask::parse(req.task.trim()) else {
        return Err(ApiError::Unprocessable(format!(
            "task: неизвестная задача «{}» — {}",
            req.task,
            ModelTask::names()
        )));
    };
    // общий выключатель — тот же ответ, что у ручных запусков (решение координатора 76)
    if !st.works().enabled {
        return Err(ApiError::WorksDisabled(
            crate::api::works::WORKS_DISABLED_DETAIL.into(),
        ));
    }
    let actor = p.actor();
    let ip = client.ip.to_string();
    let t = match target {
        Ok(raw) => {
            let works = crate::works::settings::load(&st.system, user).await?;
            let m = raw
                .trim()
                .parse::<Id>()
                .ok()
                .and_then(|id| works.models.get(id))
                .ok_or_else(|| {
                    ApiError::Unprocessable(format!("id: нет подключения «{raw}» в списке models"))
                })?;
            TestConn {
                conn: m.conn.clone(),
                id: Some(m.id),
                executor: works.models.executor(m.id),
            }
        }
        Err(raw) => TestConn {
            conn: super::user_settings::resolve_unsaved(&st, user, raw, (&actor, &ip)).await?,
            id: None,
            executor: false,
        },
    };
    // полоса — по задаче (§3.1): справка — интерактивная, виды работ — фоновая
    let lane = if task == ModelTask::Preprocess {
        Lane::Interactive
    } else {
        Lane::Background
    };
    // куда ушёл запрос: хост закреплённого адреса и «вне LAN» (у несохранённого — по адресу
    // записи Vault сейчас; раунд правок 1 T13г, Minor 7: плашка WebUI и для проверки)
    let (host, external) = crate::works::settings::conn_reach(&t.conn, None);
    let ctx = NightCtx::new(st.clone());
    let Json(mut out) = refusal(conn::test_with(&ctx, user, t, lane, &actor, Some(&ip)).await)?;
    out["host"] = json!(host);
    out["external"] = json!(external);
    Ok(Json(out))
}

/// Ответ проверки подключения: итог — 200, отказ — код по виду отказа.
fn refusal(r: Result<conn::TestOutcome, TestRefusal>) -> Result<Json<Value>, ApiError> {
    match r {
        Ok(out) => Ok(Json(out.to_json())),
        // `model_access = "off"` — тот же вид, что `enabled = false` (финальное ревью M7.3,
        // Minor 5): клиент разбирает один тип проблемы, причина — в `detail`
        Err(TestRefusal::Disabled(why)) => Err(ApiError::WorksDisabled(why.into())),
        Err(TestRefusal::Busy) => Err(ApiError::conflict_code(
            "model_busy",
            "у пользователя уже идёт обращение к модели — повторите позже",
            &[],
        )),
        Err(TestRefusal::VaultChanged { was, now }) => Err(ApiError::conflict_code(
            "vault_changed",
            format!(
                "адрес изменён: был {was} → стал {now} — подтвердите: сохраните подключение с \
                 confirm_url = \"{now}\""
            ),
            &[("was", json!(was)), ("now", json!(now))],
        )),
    }
}

/// Подключение строки журнала (M8.10 §17.6г п. 6): у справки — id подключения из сводки запуска
/// (до M8.10 там `own | works` — тогда как у прочих), у прочих — запись списка с тем же хостом и
/// моделью ([`UserModels::of_call`]; в журнале нет id подключения — без миграции схемы
/// **[решение исполнителя M8.10]**).
fn call_model<'a>(
    c: &CallRow,
    summary: Option<&RunSummary>,
    models: &'a UserModels,
) -> Option<&'a UserModel> {
    summary
        .and_then(|s| parse_id(&s.conn).ok())
        .and_then(|id| models.get(id))
        .or_else(|| models.of_call(&c.kind, &c.host, &c.model))
}

/// Строка журнала в ответе: работа — `j:<id>`, время — формат хранилища; `json_error` — у ответа,
/// не разобранного как JSON (работа `bad_json`), причина этой попытки без текста ответа (M7.7,
/// признак `works_result_reasons`): `{attempt, kind, line, column, detail}`; иначе `null`;
/// `model_id`, `model_name` — подключение строки ([`call_model`]).
fn call_json(c: &CallRow, bad: &HashMap<Id, Value>, models: &UserModels) -> Value {
    let ts = zam_store::time::fmt_ts(c.ts);
    let json_error = c
        .work_id
        .and_then(|w| bad.get(&w))
        .and_then(|r| r["json_errors"].as_array())
        .and_then(|a| a.iter().find(|f| f["at"].as_str() == Some(ts.as_str())))
        .map(|f| {
            let mut f = f.clone();
            if let Value::Object(o) = &mut f {
                o.remove("at");
            }
            f
        });
    // строка препроцессинга (M8.4): сводка запуска — полем `preprocess`, `run` — `null`
    let summary = (c.kind == crate::preprocess::JOURNAL_KIND)
        .then(|| c.run.as_deref().and_then(RunSummary::parse))
        .flatten();
    let run = if summary.is_some() {
        None
    } else {
        c.run.clone()
    };
    let model = call_model(c, summary.as_ref(), models);
    json!({
        "json_error": json_error,
        "preprocess": summary,
        "model_id": model.map(|m| m.id),
        "model_name": model.map(|m| m.name.as_str()),
        "ts": zam_store::time::fmt_ts(c.ts),
        "work": c.work_id.map(|id| format!("j:{id}")),
        "kind": c.kind,
        "host": c.host,
        "model": c.model,
        "input_tokens": c.input_tokens,
        "output_tokens": c.output_tokens,
        "estimated": c.estimated,
        "ms": c.ms,
        "outcome": c.outcome,
        "http_status": c.http_status,
        "external": c.external,
        "items": c.items,
        "run": run,
    })
}

/// `GET /works/calls?days=&user=` → `{days, calls}`.
pub async fn calls(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<CallsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let user = target_user(&st, &p, &headers, q.user.as_deref()).await?;
    let days = q.days.unwrap_or(CALLS_DAYS_DEFAULT);
    if !(1..=CALLS_DAYS_MAX).contains(&days) {
        return Err(ApiError::BadRequest(format!(
            "days: от 1 до {CALLS_DAYS_MAX}"
        )));
    }
    let since = zam_store::time::now() - jiff::SignedDuration::from_hours(24 * i64::from(days));
    let db = st.users.get(user).await?;
    let rows = work_calls::list_calls(&db, since, CALLS_LIMIT).await?;
    // работа закрывается позже своих строк: окно итогов — с начала окна журнала
    let bad = zam_store::works::bad_json_results(&db, since).await?;
    let models = crate::works::settings::load(&st.system, user).await?.models;
    Ok(Json(json!({
        "days": days,
        "calls": rows.iter().map(|c| call_json(c, &bad, &models)).collect::<Vec<_>>(),
    })))
}
