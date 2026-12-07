//! Посредник памяти на сервере (M9.1 §8.3, задача 7): шаги сессии по токену агента, отказы токену
//! `ro` и большой пачке, регистрация сессии первой пачкой, расход «вне проекта», квота, признак
//! `memory_proxy` в `/health`.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api, ok};
use serde_json::{Value, json};

/// Решение тестов.
const G: &str = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162";

/// Шаг `seq` агента `codex` (класс `main`, модель `gpt-5`), начало `at`.
fn step(seq: u64, at: &str) -> Value {
    json!({
        "seq": seq,
        "agent": "codex",
        "class": "main",
        "sub_id": null,
        "turn_key": "t1",
        "mode": "normal",
        "model": "gpt-5",
        "started_at": at,
        "ms": 1200,
        "status": 200,
        "partial": false,
        "prompt": "вопрос",
        "calls": [{
            "name": "shell",
            "args": "ls -la 'папка с пробелом'",
            "result_head": "итог",
            "result_tail": "",
            "result_len": 8,
            "result_sha16": "0123456789abcdef",
            "is_error": false
        }],
        "answer": "ответ",
        "history_reset": false,
        "usage": {"input_fresh": 10, "output": 5},
        "quota": {}
    })
}

async fn post_steps(a: &Api, token: &str, session: &str, body: Value) -> common::api::Resp {
    a.tok(
        token,
        Method::POST,
        &format!("/api/v1/sessions/{session}/steps"),
        Some(body),
    )
    .await
}

/// Новый пользователь с токеном `rw` пишет шаги: 200 `{accepted, duplicates, renumbered}`;
/// повтор пачки — повторы.
#[tokio::test]
async fn steps_agent_token_ok() {
    let a = api("proxy-steps-agent", |_| {}).await;
    let (_, tok) = a.new_user("агент").await;
    let body = json!({
        "agent": "codex",
        "steps": [step(1, "2026-12-07T10:00:00Z"), step(2, "2026-12-07T10:00:05Z")],
        // поле будущей версии посредника пропускается
        "future_field": 1
    });
    let r = post_steps(&a, &tok, "s-agent", body.clone()).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({"accepted": 2, "duplicates": 0, "renumbered": 0})
    );
    let r = post_steps(&a, &tok, "s-agent", body).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({"accepted": 0, "duplicates": 2, "renumbered": 0})
    );
    // занятый номер с другим шагом — следующий номер сессии
    let r = post_steps(
        &a,
        &tok,
        "s-agent",
        json!({"agent": "codex", "steps": [step(1, "2026-12-07T11:00:00Z")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({"accepted": 1, "duplicates": 0, "renumbered": 1})
    );
    // некорректный момент — 400
    let r = post_steps(
        &a,
        &tok,
        "s-agent",
        json!({"agent": "codex", "steps": [step(9, "вчера")]}),
    )
    .await;
    ok(&r, StatusCode::BAD_REQUEST);
}

/// Токен только для чтения шаги и расход не пишет (403), а читать может.
#[tokio::test]
async fn steps_ro_token_403() {
    let a = api("proxy-steps-ro", |_| {}).await;
    let (uid, _) = a.new_user("читатель").await;
    let ro = a.issue(&uid, "ro").await;
    let r = post_steps(
        &a,
        &ro,
        "s-ro",
        json!({"agent": "codex", "steps": [step(1, "2026-12-07T10:00:00Z")]}),
    )
    .await;
    ok(&r, StatusCode::FORBIDDEN);
    let r = a
        .tok(
            &ro,
            Method::POST,
            "/api/v1/usage/models",
            Some(json!({"rows": []})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    // сессия не создана
    let r = a
        .tok(&ro, Method::GET, "/api/v1/sessions/s-ro/steps", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = a.tok(&ro, Method::GET, "/api/v1/usage/quota", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!([]));
}

/// Пачка больше 64 шагов — 400, ничего не пишется.
#[tokio::test]
async fn steps_over_64_400() {
    let a = api("proxy-steps-64", |_| {}).await;
    let steps: Vec<Value> = (1..=65)
        .map(|i| step(i, &format!("2026-12-07T10:{:02}:{:02}Z", i / 60, i % 60)))
        .collect();
    let r = post_steps(
        &a,
        &a.token,
        "s-big",
        json!({"agent": "codex", "steps": steps}),
    )
    .await;
    ok(&r, StatusCode::BAD_REQUEST);
    assert!(r.text().contains("64"), "{}", r.text());
    let r = a.t(Method::GET, "/api/v1/sessions/s-big/steps", None).await;
    ok(&r, StatusCode::NOT_FOUND);
}

/// Первая пачка регистрирует сессию, как `POST /sessions` (агент, решение, машина); шаги читаются
/// по номеру; `limit` вне 1–500 — 400; чужой токен сессию не видит.
#[tokio::test]
async fn steps_creates_session() {
    let a = api("proxy-steps-session", |_| {}).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Посредник"})),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/sessions/s-new/steps",
            Some(json!({
                "agent": "codex",
                "solution": G,
                "steps": [step(1, "2026-12-07T10:00:00Z"), step(2, "2026-12-07T10:00:05Z")]
            })),
            &[("x-zam-machine", "box")],
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = a.t(Method::GET, "/api/v1/sessions/s-new", None).await;
    ok(&r, StatusCode::OK);
    let s = r.json();
    assert_eq!(s["agent"], "codex", "{s}");
    assert_eq!(s["solution"], G, "{s}");
    assert_eq!(s["machine"], "box", "{s}");
    assert!(s["ended_at"].is_null(), "{s}");
    let r = a.t(Method::GET, "/api/v1/sessions/s-new/steps", None).await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 2, "{items}");
    assert_eq!(items[0]["seq"], 1);
    assert_eq!(items[0]["started_at"], "2026-12-07T10:00:00.000000Z");
    // аргументы вызова — текст как есть
    assert_eq!(items[0]["calls"][0]["args"], "ls -la 'папка с пробелом'");
    assert_eq!(items[0]["usage"]["output"], 5);
    let r = a
        .t(
            Method::GET,
            "/api/v1/sessions/s-new/steps?since_seq=1&limit=1",
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["seq"], 2);
    for bad in ["limit=0", "limit=501", "since=1"] {
        let r = a
            .t(
                Method::GET,
                &format!("/api/v1/sessions/s-new/steps?{bad}"),
                None,
            )
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    // шаги — в базе пользователя запроса: у другого пользователя сессии нет
    let (_, other) = a.new_user("другой").await;
    let r = a
        .tok(&other, Method::GET, "/api/v1/sessions/s-new/steps", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    // расход сессии — в группе `session`, решение — решение сессии
    let r = a
        .t(
            Method::GET,
            &format!(
                "/api/v1/usage/models?from=2026-12-07&to=2026-12-07&group=session&solution={G}"
            ),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["key"], "s-new");
    assert_eq!(items[0]["requests"], 2);
}

/// Расход сессий «вне проекта»: строки прибавляются к суммам дня с решением `""`, читаются по
/// группам и отборам; неверный день, окно наоборот и незнакомая группа — 400.
#[tokio::test]
async fn usage_outside_project_rows() {
    let a = api("proxy-usage-outside", |_| {}).await;
    let rows = json!({"rows": [
        {"day": "2026-12-01", "agent": "claude-code", "model": "claude-x", "class": "main",
         "requests": 3, "errors": 1, "usage": {"input_fresh": 100, "output": 10}},
        {"day": "2026-12-02", "agent": "codex", "model": "gpt-5", "class": "auxiliary",
         "requests": 1, "errors": 0, "usage": {}}
    ]});
    let r = a
        .t(Method::POST, "/api/v1/usage/models", Some(rows.clone()))
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!({"accepted": 2}));
    // повтор строк прибавляется
    let r = a.t(Method::POST, "/api/v1/usage/models", Some(rows)).await;
    ok(&r, StatusCode::OK);
    let a = &a;
    let get = |q: &str| {
        let uri = format!("/api/v1/usage/models?from=2026-12-01&to=2026-12-02{q}");
        async move { a.t(Method::GET, &uri, None).await }
    };
    let r = get("&group=solution").await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["from"], "2026-12-01");
    assert_eq!(j["to"], "2026-12-02");
    assert_eq!(j["group"], "solution");
    let got: Vec<(String, String, u64, u64, u64)> = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["key"].as_str().unwrap().to_string(),
                i["agent"].as_str().unwrap().to_string(),
                i["requests"].as_u64().unwrap(),
                i["errors"].as_u64().unwrap(),
                i["usage"]["input_fresh"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (String::new(), "claude-code".to_string(), 6, 2, 200),
            (String::new(), "codex".to_string(), 2, 0, 0),
        ]
    );
    // день и агент; «вне проекта» отбором `solution=`
    let r = get("&group=day&agent=codex&solution=").await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["key"], "2026-12-02");
    // по умолчанию — группа `day`
    let r = get("").await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["group"], "day");
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 2);
    // решения с расходом нет — пусто
    let r = get(&format!("&group=model&solution={G}")).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["items"], json!([]));
    // без окна — последние 7 дней по сегодня
    let r = a.t(Method::GET, "/api/v1/usage/models", None).await;
    ok(&r, StatusCode::OK);
    let today = zam_store::time::utc_today();
    assert_eq!(r.json()["to"], today.to_string());
    let week = today
        .checked_sub(jiff::Span::new().days(6))
        .unwrap()
        .to_string();
    assert_eq!(r.json()["from"], week);
    for bad in ["&group=bogus", "&solution=not-a-guid", "&unknown=1"] {
        let r = get(bad).await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    // неверный день и окно наоборот
    for q in [
        "from=2026-12-1&to=2026-12-02",
        "to=2026-13-01",
        "from=2026-12-03&to=2026-12-01",
    ] {
        let r = a
            .t(Method::GET, &format!("/api/v1/usage/models?{q}"), None)
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    let bad_day = json!({"rows": [{"day": "1 декабря", "agent": "codex", "model": "m",
        "class": "main", "requests": 1, "errors": 0, "usage": {}}]});
    let r = a
        .t(Method::POST, "/api/v1/usage/models", Some(bad_day))
        .await;
    ok(&r, StatusCode::BAD_REQUEST);
}

/// Квота: последнее по времени наблюдение агента; шаг без квоты его не стирает.
#[tokio::test]
async fn quota_endpoint() {
    let a = api("proxy-quota", |_| {}).await;
    let r = a.t(Method::GET, "/api/v1/usage/quota", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!([]));
    let with = |seq: u64, at: &str, used: &str| {
        let mut s = step(seq, at);
        s["quota"] = json!({"x-codex-plan-type": "plus", "x-codex-primary-used-percent": used});
        s
    };
    let r = post_steps(
        &a,
        &a.token,
        "s-quota",
        json!({"agent": "codex", "steps": [
            with(1, "2026-12-07T10:00:00Z", "10"),
            with(2, "2026-12-07T10:05:00Z", "20"),
            step(3, "2026-12-07T10:10:00Z")
        ]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    // досылка старого шага другой сессии — наблюдение прежнее
    let r = post_steps(
        &a,
        &a.token,
        "s-quota-old",
        json!({"agent": "codex", "steps": [with(1, "2026-12-07T09:00:00Z", "5")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = a.t(Method::GET, "/api/v1/usage/quota", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!([{
            "agent": "codex",
            "at": "2026-12-07T10:05:00.000000Z",
            "quota": {"x-codex-plan-type": "plus", "x-codex-primary-used-percent": "20"}
        }])
    );
}

/// `/health.features` несёт `memory_proxy`.
#[tokio::test]
async fn features_has_memory_proxy() {
    let a = api("proxy-features", |_| {}).await;
    let h = a.t(Method::GET, "/api/v1/health", None).await;
    ok(&h, StatusCode::OK);
    let feats = h.json()["features"].clone();
    assert!(
        feats
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == zam_core::proxy::FEATURE),
        "{feats}"
    );
    assert_eq!(zam_core::proxy::FEATURE, "memory_proxy");
}
