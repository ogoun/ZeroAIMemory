//! Очистка истории из WebUI (M8.2 §2.4, задача B): `POST /admin/purge` — только сессия
//! администратора; предпросмотр без изменений и равный итогу задания; аудит `admin.purge` с
//! видами, условием и числами; удалённое из корзины не находится поиском и не читается; правка с
//! базовой ревизией, снятой очисткой, — конфликт (409), а не 500; дифф истории — по оставшимся.

mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::api::{Api, api, id, ok, problem};
use serde_json::{Value, json};

const PURGE: &str = "/api/v1/admin/purge";

/// Новая ревизия заметки по токену администратора (`If-Match` текущей).
async fn put(a: &Api, nid: &str, rev: i64, content: &str) {
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/nodes/{nid}"),
            Some(json!({ "content": content })),
            &[("if-match", &rev.to_string())],
        )
        .await;
    ok(&r, StatusCode::OK);
}

async fn preview(a: &Api, body: Value) -> Value {
    let r = a.adm(Method::POST, PURGE, Some(body), None).await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["dry_run"], true, "{j}");
    j
}

/// Запуск и опрос `GET` до итога.
async fn run(a: &Api, body: Value) -> Value {
    let r = a.adm(Method::POST, PURGE, Some(body), None).await;
    ok(&r, StatusCode::ACCEPTED);
    let started = r.json()["started_at"].as_str().unwrap().to_string();
    let t0 = Instant::now();
    loop {
        let r = a.adm(Method::GET, PURGE, None, None).await;
        ok(&r, StatusCode::OK);
        let j = r.json();
        if j["running"].is_null() && j["last_run"]["started_at"] == started.as_str() {
            assert_eq!(j["last_run"]["ok"], true, "{j}");
            return j["last_run"]["result"].clone();
        }
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "очистка не закончилась: {j}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Только сессия администратора: токену (в том числе первому токену администратора) — 403, без
/// входа — 401; признак `purge` в `/health`.
#[tokio::test]
async fn purge_admin_only() {
    let a = api("purge-admin-only", |_| {}).await;
    let body = json!({"kinds": ["trash"], "keep_last": 0, "dry_run": true});
    let r = a.t(Method::POST, PURGE, Some(body.clone())).await;
    ok(&r, StatusCode::FORBIDDEN);
    let r = a.t(Method::GET, PURGE, None).await;
    ok(&r, StatusCode::FORBIDDEN);
    let (_, tok) = a.new_user("bob").await;
    let r = a.tok(&tok, Method::POST, PURGE, Some(body.clone())).await;
    ok(&r, StatusCode::FORBIDDEN);
    let r = a
        .send(
            common::api::req(Method::POST, PURGE, Some(&body))
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    ok(&r, StatusCode::UNAUTHORIZED);
    let h = a.t(Method::GET, "/api/v1/health", None).await;
    let features = h.json()["features"].clone();
    assert!(
        features.as_array().unwrap().iter().any(|f| f == "purge"),
        "{features}"
    );
    // разбор: без dry_run, два условия, неизвестный вид — 400; неизвестный пользователь — 404
    for bad in [
        json!({"kinds": ["trash"], "keep_last": 0}),
        json!({"kinds": ["trash"], "keep_last": 0, "before": "2026-01-01", "dry_run": true}),
        json!({"kinds": ["что-то"], "keep_last": 0, "dry_run": true}),
        json!({"kinds": ["trash"], "dry_run": true}),
    ] {
        let r = a.adm(Method::POST, PURGE, Some(bad.clone()), None).await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    let r = a
        .adm(
            Method::POST,
            PURGE,
            Some(
                json!({"user": zam_core::Id::new().to_string(), "kinds": ["trash"],
                        "keep_last": 0, "dry_run": false}),
            ),
            None,
        )
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    // ничего не запущено
    let j = a.adm(Method::GET, PURGE, None, None).await.json();
    assert_eq!(
        (&j["running"], &j["last_run"]),
        (&Value::Null, &Value::Null)
    );
}

/// Предпросмотр по всем пользователям = итог задания; аудит `admin.purge`; удалённое из корзины
/// не находится поиском и не читается; история — только оставшиеся ревизии.
#[tokio::test]
async fn purge_preview_equals_result_and_audit() {
    let a = api("purge-run", |_| {}).await;
    let n = a.note("knowledge", "x", "# x\n\nпервая\n").await;
    let x = id(&n);
    put(&a, &x, 1, "# x\n\nвторая\n").await;
    put(&a, &x, 2, "# x\n\nтретья\n").await;
    // в корзине двое: старый удаляется (N = 1), новый остаётся
    let gone = id(&a
        .note("knowledge", "gone", "# g\n\nредкоеслововкорзине\n")
        .await);
    let kept = id(&a.note("knowledge", "kept", "# k\n").await);
    for nid in [&gone, &kept] {
        let r = a
            .t(Method::DELETE, &format!("/api/v1/nodes/{nid}"), None)
            .await;
        ok(&r, StatusCode::NO_CONTENT);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // второй пользователь со своей историей
    let (uid, tok) = a.new_user("bob").await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "b", "kind": "note", "content": "# b\n"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let b = id(&r.json());
    let r = a
        .tok_h(
            &tok,
            Method::PUT,
            &format!("/api/v1/nodes/{b}"),
            Some(json!({"content": "# b\n\n2\n"})),
            &[("if-match", "1")],
        )
        .await;
    ok(&r, StatusCode::OK);
    let body = json!({"user": null, "kinds": ["revisions", "trash", "audit"], "keep_last": 1,
                      "dry_run": true});
    let pre = preview(&a, body.clone()).await;
    assert_eq!(pre["totals"]["revisions"], 3, "{pre}");
    assert_eq!(pre["totals"]["trash"], 1, "{pre}");
    assert!(pre["totals"]["audit"].as_u64().unwrap() > 0, "{pre}");
    let users = pre["users"].as_array().unwrap();
    assert_eq!(users.len(), 2, "{pre}");
    let bob = users.iter().find(|u| u["user"] == uid.as_str()).unwrap();
    assert_eq!(bob["counts"], json!({"revisions": 1, "trash": 0}), "{bob}");
    assert_eq!(bob["login"], "bob");
    // предпросмотр ничего не удалил
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{x}/revisions"), None)
        .await;
    assert_eq!(r.json().as_array().unwrap().len(), 3);

    let mut run_body = body.clone();
    run_body["dry_run"] = json!(false);
    let res = run(&a, run_body).await;
    assert_eq!(res["dry_run"], false);
    // строка аудита о предпросмотре не пишется, но аудит растёт входом и выпуском токенов —
    // сравнение по видам корзины и версий; аудит — не меньше предпросмотра
    assert_eq!(
        res["totals"]["revisions"], pre["totals"]["revisions"],
        "{res}"
    );
    assert_eq!(res["totals"]["trash"], pre["totals"]["trash"], "{res}");
    assert_eq!(res["users"], pre["users"], "{res}");
    // история — только текущая ревизия; дифф по умолчанию — от пустого текста, не 404
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{x}/revisions"), None)
        .await;
    let revs: Vec<i64> = r
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["rev"].as_i64().unwrap())
        .collect();
    assert_eq!(revs, [3]);
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{x}/diff"), None)
        .await;
    ok(&r, StatusCode::OK);
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{x}/revisions/1"), None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    // удалённое из корзины: не читается, не в корзине, не находится
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{gone}"), None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = a.t(Method::GET, "/api/v1/trash", None).await;
    ok(&r, StatusCode::OK);
    assert!(!r.text().contains(&gone), "{}", r.text());
    assert!(r.text().contains(&kept), "{}", r.text());
    let r = a
        .t(
            Method::POST,
            "/api/v1/search",
            Some(json!({"query": "редкоеслововкорзине"})),
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["items"], json!([]), "{}", r.text());
    // аудит: одна строка admin.purge с видами, условием и числами
    let rows = a.st.system.list_audit(200, None).await.unwrap();
    let p: Vec<_> = rows.iter().filter(|r| r.action == "admin.purge").collect();
    assert_eq!(p.len(), 1, "строка очистки остаётся после очистки аудита");
    let d = &p[0].details;
    assert_eq!(p[0].actor, "admin");
    assert_eq!(d["kinds"], json!(["revisions", "trash", "audit"]), "{d}");
    assert_eq!((&d["keep_last"], &d["before"]), (&json!(1), &Value::Null));
    assert_eq!(d["ok"], true);
    assert_eq!(d["totals"]["revisions"], 3);
    assert_eq!(d["totals"]["trash"], 1);
    assert!(d["users"][0].get("detail").is_none(), "{d}");
    // после очистки аудита с N = 1 — строка очистки и не больше одной другой
    assert!(rows.len() <= 3, "{rows:?}");
    // повтор — удалять нечего
    let again = preview(&a, body).await;
    assert_eq!(again["totals"]["revisions"], 0);
    assert_eq!(again["totals"]["trash"], 0);
}

/// Правка с базой, снятой очисткой: PATCH человека и агента — 409 с текущей ревизией, PUT со
/// старым `If-Match` — 409; ни одного 500. Предпросмотр одного пользователя — только его числа.
#[tokio::test]
async fn purge_merge_base_conflict() {
    let a = api("purge-merge", |_| {}).await;
    let x = id(&a
        .note("knowledge", "m", "# m\n\n## A\n\nодин\n\n## B\n\nдва\n")
        .await);
    put(&a, &x, 1, "# m\n\n## A\n\nодин\n\n## B\n\nдва и три\n").await;
    let me = a.admin_id();
    let res = run(
        &a,
        json!({"user": me, "kinds": ["revisions"], "keep_last": 1, "dry_run": false}),
    )
    .await;
    assert_eq!(res["totals"]["revisions"], 1, "{res}");
    let patch = json!({"base_rev": 1, "ops": [{"op": "append_to_section", "section": "A",
                                               "content": "дописано"}]});
    // агент по токену
    let r = a
        .t(
            Method::PATCH,
            &format!("/api/v1/nodes/{x}"),
            Some(patch.clone()),
        )
        .await;
    problem(&r, StatusCode::CONFLICT, "conflict");
    assert_eq!(r.json()["current_rev"], 2, "{}", r.text());
    // человек в WebUI
    let r = a
        .adm(
            Method::PATCH,
            &format!("/api/v1/nodes/{x}"),
            Some(patch),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    assert_eq!(r.json()["current_rev"], 2, "{}", r.text());
    // PUT со старым If-Match
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/nodes/{x}"),
            Some(json!({"content": "# m\n"})),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text());
    // с текущей базой — правка проходит
    let r = a
        .t(
            Method::PATCH,
            &format!("/api/v1/nodes/{x}"),
            Some(json!({"base_rev": 2, "ops": [{"op": "append", "content": "хвост"}]})),
        )
        .await;
    ok(&r, StatusCode::OK);
    // предпросмотр одного пользователя — одна строка
    let pre = preview(
        &a,
        json!({"user": me, "kinds": ["revisions", "usage"], "before": "2999-01-01",
               "dry_run": true}),
    )
    .await;
    assert_eq!(pre["users"].as_array().unwrap().len(), 1, "{pre}");
    assert_eq!(pre["users"][0]["counts"]["revisions"], 1, "{pre}");
    assert_eq!(pre["system"], Value::Null);
}
