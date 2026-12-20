//! An owner's explicit handoff does not turn a token into a Human principal.
mod common;
use axum::http::{Method, StatusCode as Code};
use common::api::{Api, Resp, api};
use serde_json::{Value, json};

const URI: &str = "/api/v1/human/assignments";
const SESSION: &str = "test-order-01";

async fn setup(name: &str) -> (Api, Value) {
    let a = api(name, |_| {}).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id":SESSION,"agent":"bfg"})),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let note = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space":"human","kind":"note","path":"Test","content":"blue notebook"})),
            None,
        )
        .await;
    assert_eq!(note.status, Code::CREATED, "{}", note.text());
    let issue = json!({"action":"issue","sources":[{"id":note.json()["id"],"rev":1}],"session":SESSION,
        "instruction":"Describe only the colour","destination":"knowledge","path":"Notes/Colour"});
    (a, issue)
}

async fn owner(a: &Api, data: Value) -> Resp {
    a.adm(Method::POST, URI, Some(data), None).await
}
async fn issue(a: &Api, data: Value) -> Value {
    let r = owner(a, data).await;
    assert_eq!(r.status, Code::OK, "{}", r.text());
    assert_eq!(r.json()["expires_in"], 600);
    r.json()["id"].clone()
}
async fn agent(a: &Api, data: Value) -> Resp {
    a.tok_h(
        &a.token,
        Method::POST,
        URI,
        Some(data),
        &[("x-zam-session", SESSION)],
    )
    .await
}

#[tokio::test]
async fn one_read_and_one_new_note_exact_path_only() {
    let (a, form) = setup("human-once").await;
    let source = format!(
        "/api/v1/nodes/{}",
        form["sources"][0]["id"].as_str().unwrap()
    );
    assert_eq!(agent(&a, form.clone()).await.status, Code::NOT_FOUND);
    assert_eq!(
        agent(&a, json!({"action":"list"})).await.status,
        Code::NOT_FOUND
    );
    let id = issue(&a, form).await;
    let read = json!({"action":"read","id":id});
    let complete = json!({"action":"complete","id":id,"content":"The colour is blue."});
    assert_eq!(agent(&a, complete.clone()).await.status, Code::NOT_FOUND);
    assert_eq!(
        a.t(Method::GET, &source, None).await.status,
        Code::NOT_FOUND
    );
    assert_eq!(
        a.t(Method::POST, URI, Some(read.clone())).await.status,
        Code::NOT_FOUND
    );
    let other = a
        .tok_h(
            &a.token,
            Method::POST,
            URI,
            Some(read.clone()),
            &[("x-zam-session", "another")],
        )
        .await;
    assert_eq!(other.status, Code::NOT_FOUND);
    let (_, foreign) = a.new_user("other").await;
    let wrong = a
        .tok_h(
            &foreign,
            Method::POST,
            URI,
            Some(read.clone()),
            &[("x-zam-session", SESSION)],
        )
        .await;
    assert_eq!(wrong.status, Code::NOT_FOUND);
    let (first, second) = tokio::join!(agent(&a, read.clone()), agent(&a, read));
    let (ok, bad) = if first.status == Code::OK {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(ok.status, Code::OK, "{}", ok.text());
    assert_eq!(ok.headers["cache-control"], "no-store");
    assert_eq!(
        ok.json(),
        json!({"instruction":"Describe only the colour","notes":["blue notebook"]})
    );
    assert_eq!(bad.status, Code::NOT_FOUND);
    let mut redirect = complete.clone();
    redirect["path"] = json!("Rules/another");
    assert_eq!(agent(&a, redirect).await.status, Code::BAD_REQUEST);
    let result = agent(&a, complete.clone()).await;
    assert_eq!(result.status, Code::OK, "{}", result.text());
    assert_eq!(agent(&a, complete).await.status, Code::NOT_FOUND);
    let note = a
        .t(
            Method::GET,
            &format!("/api/v1/nodes/{}", result.json()["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(note.status, Code::OK);
    assert_eq!(note.json()["node"]["path"], "Notes/Colour");
    assert_eq!(note.json()["content"], "The colour is blue.");
    assert_eq!(
        a.t(Method::GET, &source, None).await.status,
        Code::NOT_FOUND
    );
    assert_eq!(
        owner(&a, json!({"action":"list"})).await.json()["assignments"],
        json!([])
    );
}

#[tokio::test]
async fn no_redirect_or_stale_revision_and_revoke_after_read() {
    let (a, form) = setup("human-revoke").await;
    for target in ["human", "team", "rules"] {
        let mut bad = form.clone();
        bad["destination"] = json!(target);
        assert!(!owner(&a, bad).await.status.is_success());
    }
    let mut wrong = form.clone();
    wrong["sources"][0]["rev"] = json!(2);
    assert_eq!(owner(&a, wrong).await.status, Code::NOT_FOUND);
    let id = issue(&a, form.clone()).await;
    assert_eq!(
        agent(&a, json!({"action":"read","id":id})).await.status,
        Code::OK
    );
    let revoke = json!({"action":"revoke","id":id});
    assert_eq!(agent(&a, revoke.clone()).await.status, Code::NOT_FOUND);
    assert_eq!(owner(&a, revoke).await.status, Code::OK);
    assert_eq!(
        agent(&a, json!({"action":"complete","id":id,"content":"discard"}))
            .await
            .status,
        Code::NOT_FOUND
    );
    let id = issue(&a, form.clone()).await;
    let path = format!(
        "/api/v1/nodes/{}",
        form["sources"][0]["id"].as_str().unwrap()
    );
    let res = a
        .adm_h(
            Method::PUT,
            &path,
            Some(json!({"content":"new version"})),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(res.status, Code::OK, "{}", res.text());
    assert_eq!(
        agent(&a, json!({"action":"read","id":id})).await.status,
        Code::NOT_FOUND
    );
}

#[tokio::test]
async fn session_end_and_same_owner_second_token() {
    let (a, form) = setup("human-session").await;
    let id = issue(&a, form.clone()).await;
    let read = json!({"action":"read","id":id});
    let token = a.issue(&a.admin_id(), "rw").await;
    let wrong = a
        .tok_h(
            &token,
            Method::POST,
            URI,
            Some(read.clone()),
            &[("x-zam-session", SESSION)],
        )
        .await;
    assert_eq!(wrong.status, Code::NOT_FOUND);
    let list = owner(&a, json!({"action":"list"})).await;
    assert_eq!(list.json()["assignments"][0]["read"], false);
    assert!(!list.text().contains("blue notebook"));
    let end = a
        .t(
            Method::PATCH,
            &format!("/api/v1/sessions/{SESSION}"),
            Some(json!({"ended":true})),
        )
        .await;
    assert_eq!(end.status, Code::NO_CONTENT);
    assert_eq!(agent(&a, read).await.status, Code::NOT_FOUND);
    assert_eq!(owner(&a, form).await.status, Code::NOT_FOUND);
}

#[tokio::test]
async fn only_self_owned_project_and_no_rule_path() {
    let (a, mut form) = setup("human-project").await;
    let guid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e52";
    let project = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id":guid,"name":"Test"})),
        )
        .await;
    assert!(project.status.is_success(), "{}", project.text());
    form["destination"] = json!(guid);
    assert_eq!(owner(&a, form.clone()).await.status, Code::NOT_FOUND);
    let sess = "bfg-private";
    let opened = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id":sess,"agent":"bfg","solution":guid})),
        )
        .await;
    assert!(opened.status.is_success(), "{}", opened.text());
    form["session"] = json!(sess);
    form["path"] = json!("rules/Test");
    assert_eq!(owner(&a, form.clone()).await.status, Code::BAD_REQUEST);
    form["path"] = json!("Report");
    let id = issue(&a, form).await;
    for req in [
        json!({"action":"read","id":id}),
        json!({"action":"complete","id":id,"content":"The colour is blue."}),
    ] {
        let r = a
            .tok_h(
                &a.token,
                Method::POST,
                URI,
                Some(req),
                &[("x-zam-session", sess)],
            )
            .await;
        assert_eq!(r.status, Code::OK, "{}", r.text());
    }
}
