//! Посредник памяти на сервере (M9.1 §8.3, задача 7): шаги сессии по токену агента, отказы токену
//! `ro` и большой пачке, регистрация сессии первой пачкой, расход «вне проекта», квота, признак
//! `memory_proxy` в `/health`.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api, ok, problem};
use serde_json::{Value, json};

/// Решения тестов.
const G: &str = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162";
const G2: &str = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405163";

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
    // некорректный момент и `seq = 0` — 400; неверная пачка сессию не создаёт (решение
    // контроллера M9.1: проверка до регистрации)
    for bad in [step(9, "вчера"), step(0, "2026-12-07T12:00:00Z")] {
        for session in ["s-agent", "s-bad"] {
            let r = post_steps(
                &a,
                &tok,
                session,
                json!({"agent": "codex", "steps": [bad.clone()]}),
            )
            .await;
            ok(&r, StatusCode::BAD_REQUEST);
        }
    }
    let r = a
        .tok(&tok, Method::GET, "/api/v1/sessions/s-bad/steps", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = a
        .tok(&tok, Method::GET, "/api/v1/sessions/s-bad", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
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
/// по номеру; `limit` вне 1–64 — 400; чужой токен сессию не видит.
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
    assert!(items[0].get("answer_html").is_none());
    let html = a
        .t(
            Method::GET,
            "/api/v1/sessions/s-new/steps?markdown=true",
            None,
        )
        .await;
    ok(&html, StatusCode::OK);
    let rich = html.json();
    assert!(
        rich["items"][0]["answer_html"]
            .as_str()
            .unwrap()
            .contains("<p>ответ</p>")
    );
    let preview = a
        .t(
            Method::GET,
            "/api/v1/sessions/s-new/steps?preview=true&markdown=true",
            None,
        )
        .await;
    ok(&preview, StatusCode::OK);
    assert_eq!(rich, preview.json());
    let excess = a
        .t(
            Method::GET,
            "/api/v1/sessions/s-new/steps?markdown=true&limit=21",
            None,
        )
        .await;
    assert_eq!(excess.status, StatusCode::BAD_REQUEST);
    let r = a.t(Method::GET, "/api/v1/sessions/s-new/usage", None).await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["key"], "gpt-5");
    assert_eq!(items[0]["agent"], "codex");
    assert_eq!(items[0]["requests"], 2);
    assert_eq!(items[0]["errors"], 0);
    assert_eq!(items[0]["usage"]["input_fresh"], 20);
    assert_eq!(items[0]["usage"]["output"], 10);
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
    for bad in ["limit=0", "limit=65", "since=1"] {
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
    let r = a
        .tok(&other, Method::GET, "/api/v1/sessions/s-new/usage", None)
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

/// Первая пачка дочерней сессии наследует контрольную группу родителя, как `POST /sessions`.
#[tokio::test]
async fn steps_child_session_inherits_holdout() {
    let a = api("proxy-steps-holdout", |_| {}).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "s-parent", "holdout": true})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let r = post_steps(
        &a,
        &a.token,
        "s-child",
        json!({
            "agent": "codex",
            "parent": "s-parent",
            "steps": [step(1, "2026-12-07T10:00:00Z")]
        }),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = a.t(Method::GET, "/api/v1/sessions/s-child", None).await;
    ok(&r, StatusCode::OK);
    let s = r.json();
    assert_eq!(s["parent_id"], "s-parent", "{s}");
    assert_eq!(s["holdout"], true, "{s}");
}

/// Расход сессий «вне проекта»: строки прибавляются к суммам дня с решением `""` — без
/// `batch_id` каждая пачка, с ним один раз (решение контроллера M9.1: повтор после потерянного
/// ответа — `{accepted: 0, duplicate: true}`); читаются по группам и отборам; неверный день, окно
/// наоборот и незнакомая группа — 400.
#[tokio::test]
async fn usage_outside_project_rows() {
    let a = api("proxy-usage-outside", |_| {}).await;
    let mut rows = json!({"rows": [
        {"day": "2026-12-01", "agent": "claude-code", "model": "claude-x", "class": "main",
         "requests": 3, "errors": 1, "usage": {"input_fresh": 100, "output": 10}},
        {"day": "2026-12-02", "agent": "codex", "model": "gpt-5", "class": "auxiliary",
         "requests": 1, "errors": 0, "usage": {}}
    ]});
    let r = a
        .t(Method::POST, "/api/v1/usage/models", Some(rows.clone()))
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!({"accepted": 2, "duplicate": false}));
    // без ключа повтор строк прибавляется
    let r = a
        .t(Method::POST, "/api/v1/usage/models", Some(rows.clone()))
        .await;
    ok(&r, StatusCode::OK);
    // с ключом — один раз
    rows["batch_id"] = json!("k-1");
    let r = a
        .t(Method::POST, "/api/v1/usage/models", Some(rows.clone()))
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!({"accepted": 2, "duplicate": false}));
    let r = a.t(Method::POST, "/api/v1/usage/models", Some(rows)).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!({"accepted": 0, "duplicate": true}));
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
            (String::new(), "claude-code".to_string(), 9, 3, 300),
            (String::new(), "codex".to_string(), 3, 0, 0),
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

/// Маскировка на сервере (решение контроллера M9.1), как у снимка: приманка в начале результата
/// вызова маскируется при записи, ответ — `warnings: ["secrets_masked"]`; повтор той же пачки —
/// повтор; в выдаче и в файлах каталога данных приманки нет.
#[tokio::test]
async fn steps_secrets_masked() {
    let a = api("proxy-secrets", |_| {}).await;
    // приманка собирается конкатенацией (push protection)
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let mut s = step(1, "2026-12-07T10:00:00Z");
    s["calls"][0]["result_head"] = json!(format!("вывод: {key}"));
    let body = json!({"agent": "codex", "steps": [s]});
    let r = post_steps(&a, &a.token, "s-secret", body.clone()).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({"accepted": 1, "duplicates": 0, "renumbered": 0, "warnings": ["secrets_masked"]})
    );
    let r = post_steps(&a, &a.token, "s-secret", body).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["duplicates"], 1, "{}", r.text());
    let g = a
        .t(Method::GET, "/api/v1/sessions/s-secret/steps", None)
        .await;
    ok(&g, StatusCode::OK);
    let text = g.text();
    assert!(!text.contains(&key), "{text}");
    assert!(text.contains("‹secret›"), "{text}");
    let leaked = common::files_containing(&a.st.cfg.data_dir, key.as_bytes());
    assert!(leaked.is_empty(), "{leaked:?}");
}

/// Область токена (решение контроллера M9.1, M8.2 §1.2): токен проекта X не пишет шаги с
/// решением Y и в сессию Y (403 `token-scope`, сессия не создаётся), не читает шаги сессии Y и
/// расход решения Y; без `solution` видит суммы «вне проекта» и решения X, но не Y.
#[tokio::test]
async fn steps_scope_forbidden() {
    const GX: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a11";
    const GY: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a12";
    let a = api("proxy-scope", |_| {}).await;
    let (uid, full) = a.new_user("Анна").await;
    for (g, n) in [(GX, "Икс"), (GY, "Игрек")] {
        let r = a
            .tok(
                &full,
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id": g, "name": n})),
            )
            .await;
        ok(&r, StatusCode::CREATED);
    }
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{uid}/tokens"),
            Some(json!({"name": "агент", "access": "rw",
                        "scope": {"solutions": [GX], "knowledge": false}})),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let scoped = r.json()["plaintext"].as_str().unwrap().to_string();
    // полный токен: шаги проектов X и Y, расход «вне проекта»
    for (sid, g, out) in [("s-x", GX, 5), ("s-y", GY, 7)] {
        let mut s = step(1, "2026-12-07T10:00:00Z");
        s["usage"]["output"] = json!(out);
        let r = post_steps(
            &a,
            &full,
            sid,
            json!({"agent": "codex", "solution": g, "steps": [s]}),
        )
        .await;
        ok(&r, StatusCode::OK);
    }
    let r = a
        .tok(
            &full,
            Method::POST,
            "/api/v1/usage/models",
            Some(
                json!({"rows": [{"day": "2026-12-07", "agent": "codex", "model": "gpt-5",
                "class": "main", "requests": 1, "errors": 0, "usage": {"output": 100}}]}),
            ),
        )
        .await;
    ok(&r, StatusCode::OK);
    // запись: решение пачки и сессия вне области — 403, сессия не создаётся
    let r = post_steps(
        &a,
        &scoped,
        "s-y2",
        json!({"agent": "codex", "solution": GY, "steps": [step(1, "2026-12-07T11:00:00Z")]}),
    )
    .await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    let r = a
        .tok(&full, Method::GET, "/api/v1/sessions/s-y2", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = post_steps(
        &a,
        &scoped,
        "s-y",
        json!({"agent": "codex", "steps": [step(2, "2026-12-07T11:00:00Z")]}),
    )
    .await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    // чтение шагов: сессия Y — 403, сессия X — 200
    let r = a
        .tok(&scoped, Method::GET, "/api/v1/sessions/s-y/steps", None)
        .await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    let r = a
        .tok(&scoped, Method::GET, "/api/v1/sessions/s-y/usage", None)
        .await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    let r = a
        .tok(&scoped, Method::GET, "/api/v1/sessions/s-x/steps", None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);
    // расход: решение Y — 403; без решения — «вне проекта» и X, без Y
    let a = &a;
    let usage = |tok: &str, q: &str| {
        let uri = format!("/api/v1/usage/models?from=2026-12-07&to=2026-12-07{q}");
        let tok = tok.to_string();
        async move { a.tok(&tok, Method::GET, &uri, None).await }
    };
    let r = usage(&scoped, &format!("&solution={GY}")).await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    let keys = |r: &common::api::Resp| -> Vec<(String, u64)> {
        r.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["key"].as_str().unwrap().to_string(),
                    i["usage"]["output"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let r = usage(&scoped, "&group=solution").await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        keys(&r),
        [(String::new(), 100), (GX.to_string(), 5)],
        "{}",
        r.text()
    );
    let r = usage(&scoped, "&group=day").await;
    ok(&r, StatusCode::OK);
    assert_eq!(keys(&r), [("2026-12-07".to_string(), 105)], "{}", r.text());
    assert_eq!(r.json()["items"][0]["requests"], 2);
    let r = usage(&full, "&group=solution").await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        keys(&r),
        [
            (String::new(), 100),
            (GX.to_string(), 5),
            (GY.to_string(), 7)
        ]
    );
}

/// Решение сессии (решение контроллера M9.1): сессия без решения получает решение пачки; пачка
/// с другим решением при решении у сессии — 409, шаги не пишутся.
#[tokio::test]
async fn steps_bind_session_solution() {
    let a = api("proxy-bind", |_| {}).await;
    for (g, n) in [(G, "Первое"), (G2, "Второе")] {
        let r = a
            .t(
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id": g, "name": n})),
            )
            .await;
        assert!(r.status.is_success(), "{}", r.text());
    }
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "s-bind", "agent": "codex"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let r = post_steps(
        &a,
        &a.token,
        "s-bind",
        json!({"agent": "codex", "solution": G, "steps": [step(1, "2026-12-07T10:00:00Z")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = a.t(Method::GET, "/api/v1/sessions/s-bind", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["solution"], G, "{}", r.text());
    let r = post_steps(
        &a,
        &a.token,
        "s-bind",
        json!({"agent": "codex", "solution": G2, "steps": [step(2, "2026-12-07T10:00:05Z")]}),
    )
    .await;
    ok(&r, StatusCode::CONFLICT);
    let r = a
        .t(Method::GET, "/api/v1/sessions/s-bind/steps", None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);
}

/// `parent_id` сессии `id` (`GET /sessions/{id}`).
async fn parent_of(a: &Api, id: &str) -> Value {
    let r = a
        .t(Method::GET, &format!("/api/v1/sessions/{id}"), None)
        .await;
    ok(&r, StatusCode::OK);
    r.json()["parent_id"].clone()
}

/// Итоговая рецензия M9.1, I1: `parent` пачки — родитель новой сессии (`parent_id`), даже если
/// сессии родителя на сервере ещё нет; пачка без `parent` — сессия корневая, как прежде.
/// Родитель, который не годится как id сессии (пустой, длиннее 128 символов, с управляющим
/// символом, зарезервированный, сама сессия), пропускается без отказа. У существующей сессии
/// родитель не меняется.
#[tokio::test]
async fn steps_parent_registers_child_session() {
    let a = api("proxy-steps-parent", |_| {}).await;
    let batch = |parent: Value, seq: u64| {
        json!({"agent": "codex", "parent": parent,
               "steps": [step(seq, "2026-12-07T10:00:00Z")]})
    };
    // родителя на сервере нет — сессия всё равно дочерняя
    let r = post_steps(&a, &a.token, "s-child", batch(json!("s-parent"), 1)).await;
    ok(&r, StatusCode::OK);
    assert_eq!(parent_of(&a, "s-child").await, "s-parent");
    let r = post_steps(
        &a,
        &a.token,
        "s-root",
        json!({"agent": "codex", "steps": [step(1, "2026-12-07T10:00:00Z")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert!(parent_of(&a, "s-root").await.is_null());
    // неверный родитель — сессия без родителя, шаги записаны
    let long = "p".repeat(129);
    for (i, bad) in [
        json!(""),
        json!("   "),
        json!(long),
        json!("p\u{7}"),
        json!("unattributed"),
        // сама сессия
        json!("s-bad-5"),
        Value::Null,
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("s-bad-{i}");
        let r = post_steps(&a, &a.token, &id, batch(bad.clone(), 1)).await;
        ok(&r, StatusCode::OK);
        assert!(parent_of(&a, &id).await.is_null(), "{bad}");
    }
    // родитель с пробелами по краям — без них
    let r = post_steps(&a, &a.token, "s-trim", batch(json!(" s-parent "), 1)).await;
    ok(&r, StatusCode::OK);
    assert_eq!(parent_of(&a, "s-trim").await, "s-parent");
    // существующая сессия: родитель не появляется и не меняется
    let r = post_steps(&a, &a.token, "s-root", batch(json!("s-other"), 2)).await;
    ok(&r, StatusCode::OK);
    assert!(parent_of(&a, "s-root").await.is_null());
    let r = post_steps(&a, &a.token, "s-child", batch(json!("s-other"), 2)).await;
    ok(&r, StatusCode::OK);
    assert_eq!(parent_of(&a, "s-child").await, "s-parent");
}

async fn get_context(a: &Api, token: &str, session: &str) -> common::api::Resp {
    a.tok(
        token,
        Method::GET,
        &format!("/api/v1/sessions/{session}/context"),
        None,
    )
    .await
}

async fn create_project(a: &Api, guid: &str) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": guid, "name": "Пакет памяти"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
}

#[test]
fn context_closes_pending_only_with_a_final_answer_in_the_same_turn() {
    let events: Vec<zam_core::proxy::Step> = [
        (1, "a", false),
        (2, "b", false),
        (3, "a", true),
        (4, "c", true),
    ]
    .into_iter()
    .map(|(seq, turn, done)| {
        let mut s = step(seq, "2026-12-07T10:00:00Z");
        s["turn_key"] = json!(turn);
        if !done {
            s["answer"] = Value::Null;
        }
        serde_json::from_value(s).unwrap()
    })
    .collect();
    let state = zam_core::dialogue::TurnState::from_steps(events.iter().rev());
    assert_eq!(state.pending.into_iter().collect::<Vec<_>>(), [2]);
}

#[tokio::test]
async fn context_tracks_latest_page_and_sparse_steps() {
    let a = api("proxy-context-tail", |_| {}).await;
    let mut previous = 0;
    for end in [1, 499, 500, 501, 1200, 1203] {
        let start = if end == 1203 { 1203 } else { previous + 1 };
        for chunk in (start..=end).collect::<Vec<_>>().chunks(60) {
            let batch: Vec<_> = chunk
                .iter()
                .map(|seq| {
                    let mut s = step(*seq, "2026-12-07T10:00:00Z");
                    s["calls"] = json!([]);
                    s["prompt"] = json!(format!("anchor-{seq}!"));
                    s
                })
                .collect();
            let body = json!({"agent":"codex","steps":batch});
            ok(
                &post_steps(&a, &a.token, "tail", body.clone()).await,
                StatusCode::OK,
            );
            if end == 501 {
                ok(
                    &post_steps(&a, &a.token, "tail", body).await,
                    StatusCode::OK,
                );
            }
        }
        let value = get_context(&a, &a.token, "tail").await.json();
        assert_eq!(value["through_seq"], end);
        assert!(
            value["pack"]
                .as_str()
                .unwrap()
                .contains(&format!("anchor-{end}!"))
        );
        if end > 500 {
            assert_eq!(value["truncated"], true);
            assert_eq!(value, get_context(&a, &a.token, "tail").await.json());
        }
        previous = end;
    }
}

#[tokio::test]
async fn clean_split_turn_ignores_redirect_before_final_answer() {
    let a = api("proxy-clean-split", |_| {}).await;
    let mut rows = Vec::new();
    for (seq, turn, status, prompt, answer) in [
        (1, "a", 200, Some("Only preview."), None),
        (2, "b", 200, Some("What color?"), Some("blue")),
        (3, "a", 302, None, Some("redirect")),
        (4, "a", 200, None, Some("OK")),
        (5, "c", 200, Some("/zam cancel step:1"), Some("OK")),
    ] {
        let mut s = step(seq, "2026-12-07T10:00:00Z");
        s["turn_key"] = json!(turn);
        s["status"] = json!(status);
        s["prompt"] = json!(prompt);
        s["answer"] = json!(answer);
        s["calls"] = json!([]);
        rows.push(s);
    }
    let events: Vec<zam_core::proxy::Step> = serde_json::from_value(json!(rows)).unwrap();
    let state = zam_core::dialogue::TurnState::from_steps(events[..3].iter());
    assert!(state.pending.contains(&1));
    let body = json!({"agent":"codex","steps":rows});
    ok(
        &post_steps(&a, &a.token, "split", body).await,
        StatusCode::OK,
    );
    let request = json!({"version":2,"clean":true,"agent":"codex","turn":"u6","epoch":6,
        "query":"11 + 42?","budget_tokens":8192,"timeout_ms":2000});
    let path = "/api/v1/sessions/split/context";
    let reply = a.t(Method::POST, path, Some(request)).await;
    ok(&reply, StatusCode::OK);
    assert_eq!(
        reply.json()["revoked_pairs"],
        json!([zam_core::dialogue::pair_sha256("Only preview.", "OK")])
    );
}

#[tokio::test]
async fn clean_context_switches_and_does_not_restore_revoked_pairs() {
    let a = api("proxy-clean", |_| {}).await;
    let prompts = [
        "Only preview.",
        "Correction: use port 8127.",
        "What color?",
        "/zam cancel step:1",
    ];
    let rows = prompts
        .iter()
        .enumerate()
        .map(|(i, prompt)| {
            let mut s = step((i + 1) as u64, "2026-12-07T10:00:00Z");
            s["prompt"] = json!(prompt);
            s["answer"] = json!("OK");
            s["calls"] = json!([]);
            s["turn_key"] = json!(format!("turn-{i}"));
            s
        })
        .collect::<Vec<_>>();
    ok(
        &post_steps(&a, &a.token, "clean", json!({"agent":"codex","steps":rows})).await,
        StatusCode::OK,
    );
    let path = "/api/v1/sessions/clean/context";
    for (query, expected) in [("11 + 42?", 0), ("Which port?", 1)] {
        let request = json!({"version":2,"clean":true,"agent":"codex","turn":"u5","epoch":5,
            "known":["clean:projection:v1"],
            "query":query,"budget_tokens":8192,"timeout_ms":2000});
        let reply = a.t(Method::POST, path, Some(request)).await;
        ok(&reply, StatusCode::OK);
        let value = reply.json();
        assert!(value.get("projection_sha256").is_none());
        assert_eq!(
            value["blocks"].as_array().unwrap().len(),
            expected,
            "{value}"
        );
        assert_eq!(
            value["revoked_pairs"],
            json!([zam_core::dialogue::pair_sha256("Only preview.", "OK")])
        );
        if expected == 0 {
            assert_eq!(value["cost"]["total"], 0);
        } else {
            assert_eq!(value["blocks"][0]["seq"], 2);
            assert!(
                value["blocks"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("8127")
            );
        }
    }
}

#[tokio::test]
async fn clean_proof_accepts_late_registration_but_never_skips_an_internal_gap() {
    let a = api("proxy-late-registration", |_| {}).await;
    for (name, numbers, tools, valid) in [
        ("late", [2, 3], false, true),
        ("gap", [2, 4], false, false),
        ("lost", [3, 4], false, false),
        ("tool", [2, 3], true, false),
    ] {
        let steps = numbers.map(|seq| {
            let mut s = step(seq, "2026-12-07T10:00:00Z");
            s["turn_key"] = json!(format!("t{seq}"));
            if !tools {
                s["calls"] = json!([]);
            }
            s
        });
        ok(
            &post_steps(&a, &a.token, name, json!({"agent":"codex","steps":steps})).await,
            StatusCode::OK,
        );
        let request = json!({"version":2,"clean":true,"agent":"codex","turn":"u5","epoch":5,
            "known":["clean:projection:v1"],"query":"вопрос","budget_tokens":8192,"timeout_ms":2000});
        let path = format!("/api/v1/sessions/{name}/context");
        let reply = a.t(Method::POST, &path, Some(request)).await;
        ok(&reply, StatusCode::OK);
        assert_eq!(
            reply.json()["projection_sha256"].is_string(),
            valid,
            "{name}"
        );
    }
}

#[tokio::test]
async fn context_proves_only_completed_pairs_without_tools() {
    let a = api("proxy-pair", |_| {}).await;
    let mut s = step(1, "2026-12-07T10:00:00Z");
    s["calls"] = json!([]);
    let request = json!({"version":2,"agent":"codex","turn":"u2","epoch":2,
        "query":"continue","budget_tokens":8192,"timeout_ms":2000});
    let path = "/api/v1/sessions/pair/context";
    ok(
        &post_steps(&a, &a.token, "pair", json!({"agent":"codex","steps":[s]})).await,
        StatusCode::OK,
    );
    for _ in 0..2 {
        let reply = a.t(Method::POST, path, Some(request.clone())).await;
        ok(&reply, StatusCode::OK);
        assert_eq!(
            reply.json()["blocks"][0]["pair_sha256"],
            zam_core::dialogue::pair_sha256("вопрос", "ответ")
        );
    }
    let mut opt = request.clone();
    opt["clean"] = json!(true);
    opt["query"] = json!("вопрос");
    let reply = a.t(Method::POST, path, Some(opt.clone())).await;
    ok(&reply, StatusCode::OK);
    assert!(reply.json().get("projection_sha256").is_none());
    opt["known"] = json!(["clean:projection:v1"]);
    let reply = a.t(Method::POST, path, Some(opt.clone())).await;
    ok(&reply, StatusCode::OK);
    use zam_core::dialogue::clean::{Pair, projection_sha256};
    let pair = Pair {
        prompt: "вопрос",
        answer: "ответ",
    };
    assert_eq!(
        reply.json()["projection_sha256"],
        projection_sha256("вопрос", [pair].into_iter())
    );
    opt["query"] = json!("continue");
    let reply = a.t(Method::POST, path, Some(opt)).await;
    ok(&reply, StatusCode::OK);
    assert!(reply.json().get("projection_sha256").is_none());
    let record = json!({"phase":"preserved","receipt":"b".repeat(64),"epoch":2,"attempt":1,
        "gaps":0,"elapsed_ms":1,"cost":zam_core::dialogue::Cost::default()});
    ok(
        &a.t(Method::POST, &format!("{path}/receipts"), Some(record))
            .await,
        StatusCode::OK,
    );
}

#[tokio::test]
async fn context_blocks_version_access_and_delivery() {
    let a = api("proxy-block-contract", |_| {}).await;
    create_project(&a, G).await;
    let mut first = step(1, "2026-12-07T10:00:00Z");
    first["prompt"] = json!("Только замер, базу не менять");
    let mut last = step(3, "2026-12-07T10:00:03Z");
    last["answer"] = Value::Null;
    let r = post_steps(
        &a,
        &a.token,
        "contract",
        json!({"agent":"codex","solution":G,"steps":[first,last]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let path = "/api/v1/sessions/contract/context";
    let mut req = json!({"version":2,"agent":"codex","turn":"u4","epoch":7,"query":"Продолжай","budget_tokens":8192,"timeout_ms":2000});
    let r = a.t(Method::POST, path, Some(req.clone())).await;
    ok(&r, StatusCode::OK);
    let data = r.json();
    let reply: zam_core::dialogue::ContextResponse = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(reply.coverage.gaps, vec![[2, 2]]);
    assert_eq!(reply.blocks.len(), 2);
    assert!(reply.blocks.iter().all(|b| b.required));
    assert!(reply.blocks.iter().all(|b| b.pair_sha256.is_none()));
    assert!(reply.blocks[0].text.contains("не менять"));
    assert_eq!(reply.blocks[1].status.as_deref(), Some("pending"));
    assert_eq!(
        reply.cost.total,
        zam_core::dialogue::render(&reply.blocks).len()
    );
    let ack = format!("{path}/receipts");
    let record = json!({"phase":"included","receipt":reply.receipt,"epoch":7,"attempt":1,"gaps":1,"elapsed_ms":2,"cost":reply.cost});
    for _ in 0..2 {
        ok(
            &a.t(Method::POST, &ack, Some(record.clone())).await,
            StatusCode::OK,
        );
    }
    let report = a.t(Method::GET, &ack, None).await.json();
    assert_eq!(report["count"], 1);
    assert!(!report.to_string().contains("замер"));
    let (_, other) = a.new_user("otherctx").await;
    for (m, url, payload) in [
        (Method::POST, path, Some(req.clone())),
        (Method::GET, &*ack, None),
    ] {
        let r = a.tok(&other, m, url, payload).await;
        assert!(matches!(
            r.status,
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ));
        assert!(!r.text().contains("замер"));
    }
    req["budget_tokens"] = json!(0);
    let small = a.t(Method::POST, path, Some(req.clone())).await.json();
    assert_eq!(small["cost"]["required_overflow"], true);
    assert_eq!(small["blocks"], json!([]));
    req["agent"] = json!("kimi-code");
    ok(
        &a.t(Method::POST, path, Some(req)).await,
        StatusCode::NOT_FOUND,
    );
}

#[tokio::test]
async fn top_level_file_refs_feed_change_buffer() {
    let a = api("proxy-change-projection", |_| {}).await;
    create_project(&a, G).await;
    let path = format!("/api/v1/spaces/{G}/entries");
    for variant in 0..3 {
        let mut data =
            json!({"kind":"changelog","title":format!("source-{variant}"),"data":{"kind":"fix"}});
        if variant != 0 {
            data["data"]["refs"] = json!({"files":["src/a.rs#test"]});
        }
        if variant != 1 {
            data["refs"] = json!({"files":[{"path":"src/a.rs","symbol":"test","commit":"abcd"}]});
        }
        ok(
            &a.t(Method::POST, &path, Some(data)).await,
            StatusCode::CREATED,
        );
    }
    let result = a
        .t(Method::GET, &format!("{path}?kind=changelog"), None)
        .await
        .json();
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for e in items {
        assert_eq!(e["data"]["refs"]["files"], json!(["src/a.rs#test"]));
    }
}

/// Пакет содержит полные шаги, незавершённый ответ, задачи и записи проекта; повтор детерминирован.
#[tokio::test]
async fn context_pack_complete_and_stable() {
    let a = api("proxy-context-complete", |_| {}).await;
    create_project(&a, G).await;
    let mut first = step(1, "2026-12-07T10:00:00Z");
    first["prompt"] = json!("Полный вопрос с деталями");
    first["answer"] = json!("Полный ответ с деталями");
    first["calls"][0]["result_tail"] = json!("хвост результата");
    let mut pending = step(2, "2026-12-07T10:00:05Z");
    pending["prompt"] = json!("Продолжи работу");
    pending["answer"] = Value::Null;
    let r = post_steps(
        &a,
        &a.token,
        "s-context",
        json!({"agent": "codex", "solution": G, "steps": [first, pending]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    for kind in ["decision", "gotcha"] {
        let r = a
            .t(
                Method::POST,
                &format!("/api/v1/spaces/{G}/entries"),
                Some(json!({"kind": "insight", "title": format!("Запись {kind}"),
                            "body": format!("Подробности {kind}"), "data": {"kind": kind}})),
            )
            .await;
        ok(&r, StatusCode::CREATED);
    }
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/spaces/{G}/entries"),
            Some(json!({"kind": "task", "title": "Завершить посредник",
                        "data": {"next_step": "проверить на Kimi"}})),
            &[("x-zam-session", "s-context")],
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let task = r.json()["id"].as_str().unwrap().to_string();
    let r = a
        .tok_h(
            &a.token,
            Method::PATCH,
            &format!("/api/v1/entries/{task}"),
            Some(json!({"status": "in_progress"})),
            &[("x-zam-session", "s-context"), ("if-match", "1")],
        )
        .await;
    ok(&r, StatusCode::OK);

    let query = format!("Сверь `k:{task}`, n:{}", zam_core::Id::new());
    let request = json!({"version":2,"agent":"codex","turn":"t3","epoch":7,
        "query":query,"budget_tokens":8192,"timeout_ms":2000});
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions/s-context/context",
            Some(request),
        )
        .await;
    ok(&r, StatusCode::OK);
    let shown: zam_core::dialogue::ContextResponse = serde_json::from_value(r.json()).unwrap();
    let selected = shown
        .blocks
        .iter()
        .find(|b| b.source == format!("k:{task}"))
        .unwrap();
    assert!(selected.required);
    assert_eq!(selected.rev, 2);
    assert!(shown.missing.iter().any(|m| m == "read_required"));

    let first = get_context(&a, &a.token, "s-context").await;
    ok(&first, StatusCode::OK);
    let one = first.json();
    assert_eq!(one["version"], 1);
    assert_eq!(one["through_seq"], 2);
    assert_eq!(one["truncated"], false);
    assert_eq!(one["sha256"].as_str().unwrap().len(), 64);
    let pack = one["pack"].as_str().unwrap();
    for text in [
        "Полный вопрос с деталями",
        "Полный ответ с деталями",
        "ls -la 'папка с пробелом'",
        "хвост результата",
        "ответ ещё не получен",
        "Завершить посредник",
        "проверить на Kimi",
        "Запись decision",
        "Подробности gotcha",
    ] {
        assert!(pack.contains(text), "нет {text:?} в {pack}");
    }
    let repeat = get_context(&a, &a.token, "s-context").await;
    ok(&repeat, StatusCode::OK);
    assert_eq!(repeat.json(), one);

    let r = post_steps(
        &a,
        &a.token,
        "s-context",
        json!({"agent": "codex", "steps": [step(3, "2026-12-07T10:00:10Z")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let next = get_context(&a, &a.token, "s-context").await;
    ok(&next, StatusCode::OK);
    assert_eq!(next.json()["through_seq"], 3);
    assert_ne!(next.json()["sha256"], one["sha256"]);
}

/// Секреты повторно маскируются и в шагах, и в задачах, и в записях проекта.
#[tokio::test]
async fn context_pack_masks_every_source() {
    let a = api("proxy-context-secrets", |_| {}).await;
    create_project(&a, G).await;
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let mut s = step(1, "2026-12-07T10:00:00Z");
    s["prompt"] = json!(format!("шаг {key}"));
    let r = post_steps(
        &a,
        &a.token,
        "s-context-secret",
        json!({"agent": "codex", "solution": G, "steps": [s]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/spaces/{G}/entries"),
            Some(json!({"kind": "task", "title": format!("Задача {key}"),
                        "data": {"next_step": format!("проверить {key}")}})),
            &[("x-zam-session", "s-context-secret")],
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let task = r.json()["id"].as_str().unwrap().to_string();
    let r = a
        .tok_h(
            &a.token,
            Method::PATCH,
            &format!("/api/v1/entries/{task}"),
            Some(json!({"status": "in_progress"})),
            &[("x-zam-session", "s-context-secret"), ("if-match", "1")],
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = a
        .t(
            Method::POST,
            &format!("/api/v1/spaces/{G}/entries"),
            Some(json!({"kind": "insight", "title": format!("Решение {key}"),
                        "body": "тело", "data": {"kind": "decision"}})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let r = get_context(&a, &a.token, "s-context-secret").await;
    ok(&r, StatusCode::OK);
    let text = r.text();
    assert!(!text.contains(&key), "{text}");
    assert!(text.contains("‹secret"), "{text}");
}

/// Жёсткий предел не разрывает UTF-8 и оставляет незавершённый последний шаг.
#[tokio::test]
async fn context_pack_hard_token_limit() {
    let a = api("proxy-context-limit", |_| {}).await;
    let steps: Vec<Value> = (1..=5)
        .map(|i| {
            let mut s = step(i, &format!("2026-12-07T10:00:0{i}Z"));
            s["prompt"] = json!(format!("шаг {i}: {}", "я".repeat(20_000)));
            s["answer"] = if i < 5 {
                json!("длинный ответ ".repeat(1000))
            } else {
                Value::Null
            };
            s
        })
        .collect();
    let r = post_steps(
        &a,
        &a.token,
        "s-context-long",
        json!({"agent": "codex", "steps": steps}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = get_context(&a, &a.token, "s-context-long").await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert!(j["tokens"].as_u64().unwrap() <= 6000, "{j}");
    assert_eq!(j["truncated"], true);
    let pack = j["pack"].as_str().unwrap();
    assert!(pack.contains("Шаг 5"), "{pack}");
    assert!(pack.contains("ответ ещё не получен"), "{pack}");
    assert!(pack.contains("более старые не включены"), "{pack}");
}

/// Чужой пользователь получает 404, ограниченный токен другого проекта — 403.
#[tokio::test]
async fn context_pack_scope() {
    let a = api("proxy-context-scope", |_| {}).await;
    let (uid, full) = a.new_user("владелец").await;
    for (guid, name) in [(G, "Икс"), (G2, "Игрек")] {
        let r = a
            .tok(
                &full,
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id": guid, "name": name})),
            )
            .await;
        ok(&r, StatusCode::CREATED);
    }
    let r = post_steps(
        &a,
        &full,
        "s-context-scope",
        json!({"agent": "codex", "solution": G2,
               "steps": [step(1, "2026-12-07T10:00:00Z")]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{uid}/tokens"),
            Some(json!({"name": "только Икс", "access": "rw",
                        "scope": {"solutions": [G], "knowledge": false}})),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let scoped = r.json()["plaintext"].as_str().unwrap().to_string();
    let r = get_context(&a, &scoped, "s-context-scope").await;
    problem(&r, StatusCode::FORBIDDEN, "token-scope");
    let (_, other) = a.new_user("другой").await;
    let r = get_context(&a, &other, "s-context-scope").await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = get_context(&a, &full, "s-context-scope").await;
    ok(&r, StatusCode::OK);
}
