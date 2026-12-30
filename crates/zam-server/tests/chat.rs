mod common;
use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api};
use serde_json::{Value, json};
const A: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11";
const B: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e12";
async fn call(a: &Api, t: &str, g: &str, v: Value) -> Resp {
    a.tok_h(
        t,
        Method::POST,
        "/api/v1/chat",
        Some(v),
        &[("x-zam-solution", g)],
    )
    .await
}
#[tokio::test]
async fn invitation_fanout_replay_and_close() {
    let a = api("chat", |_| {}).await;
    let (_, b) = a.new_user("Bob").await;
    for (t, g) in [(&a.token, A), (&b, B)] {
        let r = a
            .tok(
                t,
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id":g,"name":g})),
            )
            .await;
        assert!(r.status.is_success(), "{}", r.text());
    }
    let r = call(&a, &a.token, A, json!({"action":"create"})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.header("cache-control"), "no-store");
    let room = r.json();
    let host = &room["handle"];
    let join = json!({"action":"join","link":room["link"]});
    let guest = call(&a, &b, B, join.clone()).await.json()["handle"].clone();
    let other = call(&a, &b, B, join).await.json()["handle"].clone();
    assert_ne!(guest, other);
    let send = json!({"action":"send","handle":host,"text":"Question?","key":"first"});
    for _ in 0..2 {
        assert_eq!(call(&a, &a.token, A, send.clone()).await.json()["seq"], 1);
    }
    let read = |h: &Value| json!({"action":"read","handle":h,"after":0});
    assert_eq!(
        call(&a, &b, B, read(host)).await.status,
        StatusCode::NOT_FOUND
    );
    for h in [&guest, &other, &guest] {
        let page = call(&a, &b, B, read(h)).await.json();
        assert_eq!(page["messages"][0]["text"], "Question?");
        assert_eq!(page["next"], 1);
    }
    assert_eq!(
        call(
            &a,
            &b,
            B,
            json!({"action":"send","handle":guest,"text":"Yes"})
        )
        .await
        .json()["seq"],
        2
    );
    let page = call(
        &a,
        &a.token,
        A,
        json!({"action":"read","handle":host,"after":1}),
    )
    .await
    .json();
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["text"], "Yes");
    let mut conflict = send.clone();
    conflict["text"] = json!("Changed");
    assert_eq!(
        call(&a, &a.token, A, conflict).await.status,
        StatusCode::CONFLICT
    );
    for text in [" ".to_string(), "a".repeat(4097)] {
        assert_eq!(
            call(
                &a,
                &b,
                B,
                json!({"action":"send","handle":guest,"text":text})
            )
            .await
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        call(&a, &b, B, json!({"action":"leave","handle":other}))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        call(&a, &b, B, read(&other)).await.status,
        StatusCode::NOT_FOUND
    );
    for (t, g, h, status) in [
        (&b, B, &guest, StatusCode::NOT_FOUND),
        (&a.token, A, host, StatusCode::OK),
    ] {
        assert_eq!(
            call(&a, t, g, json!({"action":"close","handle":h}))
                .await
                .status,
            status
        );
    }
    assert_eq!(
        call(&a, &b, B, read(&guest)).await.status,
        StatusCode::NOT_FOUND
    );
}
