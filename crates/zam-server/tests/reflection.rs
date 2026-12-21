//! Per-file reflection is opt-in. Test immutable plans, single delivery,
//! exact revision writes and real loopback transport against a fixture.
mod common;
use axum::http::{Method, StatusCode as Code};
use common::{
    api::{Api, Resp, api, ok},
    mock_model::{MockModel, MockReply},
    models,
};
use serde_json::{Value, json};

const URI: &str = "/api/v1/reflection";
async fn rule(a: &Api, space: &str, path: &str, text: &str) -> Value {
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space":space,"kind":"note","path":path,"content":text})),
            None,
        )
        .await;
    ok(&r, Code::CREATED);
    r.json()["id"].clone()
}

#[tokio::test]
async fn audit_is_personal_and_does_not_override_rules_policy() {
    let a = api("reflection-audit", |_| {}).await;
    let projects = [
        "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e71",
        "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e72",
    ];
    let mut ids = Vec::new();
    for (guid, name) in projects.iter().zip(["Orchid", "Mint"]) {
        ok(
            &a.t(
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id":guid,"name":name})),
            )
            .await,
            Code::CREATED,
        );
        ids.push(
            rule(
                &a,
                guid,
                "rules/files",
                "Сохраняй исходные файлы в проекте.",
            )
            .await,
        );
    }
    let untrusted = rule(
        &a,
        "rules",
        "Imported",
        "---\ntags: [tainted]\n---\nСохраняй исходные файлы в проекте.",
    )
    .await;
    let blocked = owner(&a, json!({"action":"status","id":untrusted}))
        .await
        .json();
    assert_eq!(blocked["untrusted"], true);
    assert!(blocked["audit"].is_null());
    let id = &ids[0];
    let status = json!({"action":"status","id":id});
    let r = owner(&a, status.clone()).await;
    ok(&r, Code::OK);
    let audit = &r.json()["audit"];
    assert_eq!(audit["promote"], true, "{audit}");
    assert_eq!(audit["duplicates"], 1);
    assert_eq!(audit["projects"], 2);
    assert_eq!(audit["matches"][0]["id"], ids[1]);
    assert_eq!(audit["matches"][0]["space"], projects[1]);
    assert_eq!(audit["matches"][0]["kind"], "duplicate");
    // The global note still occupies space but cannot influence suggestions.
    assert_eq!(audit["count"], 2);
    assert_eq!(audit["matches"].as_array().unwrap().len(), 1);
    assert_eq!(r.json()["allowed"], false);
    assert!(
        !owner(&a, schedule(&a, id, "local").await)
            .await
            .status
            .is_success()
    );
    assert_eq!(agent(&a, status.clone()).await.status, Code::NOT_FOUND);
    let g = rule(&a, "rules", "build", "В Orchid сохраняй отчёт о сборке.").await;
    let r = owner(&a, json!({"action":"status","id":g})).await;
    assert_eq!(r.json()["audit"]["narrow"], true);
    rule(
        &a,
        "rules",
        "files",
        "Не сохраняй исходные файлы в проекте.",
    )
    .await;
    let r = owner(&a, status).await;
    let audit = &r.json()["audit"];
    assert_eq!(audit["promote"], false);
    assert!(audit["conflicts"].as_u64().unwrap() >= 1);
    assert_eq!(audit["count"], 4);
    assert_eq!(audit["matches"][0]["kind"], "conflict");
    assert_eq!(audit["matches"][0]["space"], "rules");
    assert!(!r.text().contains("Orchid"));
    ok(
        &a.adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules":{"agent_write":true}})),
            None,
        )
        .await,
        Code::OK,
    );
    ok(&owner(&a, schedule(&a, id, "agent").await).await, Code::OK);
    let j = take(&a).await;
    assert_eq!(j["rule"], true);
    assert!(j.get("audit").is_none());
    ok(
        &a.adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules":{"agent_write":false}})),
            None,
        )
        .await,
        Code::OK,
    );
    let r = agent(
        &a,
        json!({"action":"submit","id":id,"lease":j["lease"],"result":{"edits":[]}}),
    )
    .await;
    assert_eq!(r.status, Code::FORBIDDEN);
    assert_eq!(content(&a, id).await, "Сохраняй исходные файлы в проекте.");
}
const SOURCE: &str = "Один один. Два два.";

async fn owner(a: &Api, data: Value) -> Resp {
    a.adm(Method::POST, URI, Some(data), None).await
}
async fn agent(a: &Api, data: Value) -> Resp {
    a.t(Method::POST, URI, Some(data)).await
}
async fn create(a: &Api, space: &str) -> Value {
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"kind":"note","space":space,"path":"Reflection","content":SOURCE})),
            None,
        )
        .await;
    ok(&r, Code::CREATED);
    r.json()["id"].clone()
}
async fn schedule(a: &Api, id: &Value, mode: &str) -> Value {
    let token =
        a.st.system
            .list_tokens(a.admin_id().parse().unwrap())
            .await
            .unwrap()[0]
            .id;
    json!({"action":"set","id":id,"rev":1,"schedule":{"mode":mode,"period_days":7,"iterations":2,
        "token_id":if mode=="local"{None}else{Some(token)}}})
}
fn plan() -> Value {
    json!({"edits":[
        {"kind":"compress","before":"Один один","after":"Один","reason":"повтор","evidence":"Один один"},
        {"kind":"compress","before":"Два два","after":"Два","reason":"повтор","evidence":"Два два"}
    ]})
}
async fn take(a: &Api) -> Value {
    let r = agent(a, json!({"action":"next"})).await;
    ok(&r, Code::OK);
    assert_eq!(r.header("cache-control"), "no-store");
    r.json()["job"].clone()
}
async fn content(a: &Api, id: &Value) -> String {
    let db = a.st.users.get(a.admin_id().parse().unwrap()).await.unwrap();
    zam_store::node_content(&db, id.as_str().unwrap().parse().unwrap(), None)
        .await
        .unwrap()
        .1
}
#[tokio::test]
async fn only_the_owner_assigns_a_token_and_only_once() {
    let a = api("reflection-grant", |_| {}).await;
    let id = create(&a, "knowledge").await;
    let form = schedule(&a, &id, "agent").await;
    assert_eq!(agent(&a, form.clone()).await.status, Code::NOT_FOUND);
    assert_eq!(
        owner(&a, schedule(&a, &create(&a, "human").await, "local").await)
            .await
            .status,
        Code::NOT_FOUND
    );
    assert!(take(&a).await.is_null());
    ok(&owner(&a, form).await, Code::OK);
    let (_, other) = a.new_user("other").await;
    let foreign = a
        .tok_h(
            &other,
            Method::POST,
            URI,
            Some(json!({"action":"next"})),
            &[],
        )
        .await;
    ok(&foreign, Code::OK);
    assert!(foreign.json()["job"].is_null());
    let job = take(&a).await;
    assert_eq!(job["source"], SOURCE);
    assert!(take(&a).await.is_null());
    let data = json!({"action":"submit","id":id,"lease":job["lease"],"result":plan()});
    assert_eq!(agent(&a, data.clone()).await.json()["outcome"], "applied");
    assert_eq!(agent(&a, data).await.status, Code::NOT_FOUND);
    assert_eq!(content(&a, &id).await, "Один. Два.");
    assert!(take(&a).await.is_null());
}

#[tokio::test]
async fn cannot_write_after_revocation_or_change_unverified_facts() {
    let a = api("reflection-revoke", |_| {}).await;
    let id = create(&a, "knowledge").await;
    let form = schedule(&a, &id, "agent").await;
    ok(&owner(&a, form.clone()).await, Code::OK);
    let job = take(&a).await;
    ok(
        &owner(&a, json!({"action":"disable","id":id,"rev":1})).await,
        Code::OK,
    );
    assert_eq!(
        agent(
            &a,
            json!({"action":"submit","id":id,"lease":job["lease"],"result":plan()})
        )
        .await
        .status,
        Code::NOT_FOUND
    );
    ok(&owner(&a, form).await, Code::OK);
    let job = take(&a).await;
    let mut bad = plan();
    bad["edits"][0]["evidence"] = json!("выдумано");
    let r = agent(
        &a,
        json!({"action":"submit","id":id,"lease":job["lease"],"result":bad}),
    )
    .await;
    assert_eq!(r.json()["outcome"], "missing_evidence");
    assert_eq!(content(&a, &id).await, SOURCE);
}

#[tokio::test]
async fn imported_notes_can_be_read_but_not_scheduled() {
    let a = api("reflection-import", |_| {}).await;
    let source = "---\ntags: [tainted, agent-import]\n---\n\n    Один один.\n";
    let id = rule(&a, "knowledge", "Imported", source).await;
    let status = owner(&a, json!({"action":"status","id":id})).await.json();
    assert_eq!(status["allowed"], false);
    assert_eq!(status["untrusted"], true);
    for mode in ["agent", "review", "local"] {
        let r = owner(&a, schedule(&a, &id, mode).await).await;
        assert_eq!(r.status, Code::BAD_REQUEST);
    }
    assert!(take(&a).await.is_null());
    let path = format!("/api/v1/nodes/{}", id.as_str().unwrap());
    let read = a.t(Method::GET, &path, None).await;
    ok(&read, Code::OK);
    assert!(read.text().contains("Один один"));
    assert_eq!(content(&a, &id).await, source);
    let plain = rule(&a, "knowledge", "Plain", "Text about tainted notes.").await;
    ok(
        &owner(&a, schedule(&a, &plain, "agent").await).await,
        Code::OK,
    );
    assert_eq!(take(&a).await["id"], plain);
}

#[tokio::test]
async fn retagging_blocks_old_schedules_for_both_executors() {
    use zam_store::nodes::reflection::claim;
    let a = api("reflection-retag", |_| {}).await;
    let db = a.st.users.get(a.admin_id().parse().unwrap()).await.unwrap();
    let source = "\u{feff}---\r\ntags:\r\n  - 'TaInTeD'\r\n---\r\nОдин один.";
    for mode in ["agent", "review", "local"] {
        let id = rule(&a, "knowledge", mode, SOURCE).await;
        ok(&owner(&a, schedule(&a, &id, mode).await).await, Code::OK);
        let path = format!("/api/v1/nodes/{}", id.as_str().unwrap());
        ok(
            &a.tok_h(
                &a.token,
                Method::PUT,
                &path,
                Some(json!({"content":source})),
                &[("if-match", "1")],
            )
            .await,
            Code::OK,
        );
        if mode == "agent" {
            assert!(take(&a).await.is_null());
        } else {
            let node = id.as_str().unwrap().parse().unwrap();
            assert!(claim(&db, node, None, None).await.unwrap().is_none());
        }
        let status = owner(&a, json!({"action":"status","id":id})).await.json();
        assert_eq!(status["allowed"], false, "{status}");
        assert_eq!(status["status"]["outcome"], "invalid");
        assert_eq!(status["status"]["running"], false);
        assert_eq!(status["rev"], 2);
        ok(
            &owner(&a, json!({"action":"disable","id":id,"rev":2})).await,
            Code::OK,
        );
    }
}

async fn local(name: &str, mode: &str) -> (Api, Value, MockModel) {
    local_from(name, mode, false).await
}

async fn local_from(name: &str, mode: &str, resume: bool) -> (Api, Value, MockModel) {
    let a = api(name, |c| c.works.allow_loopback = true).await;
    let m = MockModel::start();
    let secret = ["mock", "test"].join("-");
    ok(
        &a.t(
            Method::POST,
            "/api/v1/spaces/knowledge/vault",
            Some(
                json!({"title":"local","data":{"type":"token","url":m.base_url()},"secret":secret}),
            ),
        )
        .await,
        Code::CREATED,
    );
    let conn = json!({"protocol":"openai","vault":"local","model":"mock-model","max_tokens":4000});
    ok(
        &models::save(&a, &conn, json!({"works":{"mode":"model"}})).await,
        Code::OK,
    );
    let id = create(&a, "knowledge").await;
    ok(&owner(&a, schedule(&a, &id, mode).await).await, Code::OK);
    assert!(take(&a).await.is_null());
    if resume {
        use zam_store::nodes::reflection::{checkpoint, claim};
        let db = a.st.users.get(a.admin_id().parse().unwrap()).await.unwrap();
        let node = id.as_str().unwrap().parse().unwrap();
        let job = claim(&db, node, None, None).await.unwrap().unwrap();
        checkpoint(&db, node, job.lease, 1, plan().to_string())
            .await
            .unwrap();
        db.write(|c| {
            c.execute(
                "UPDATE reflection_jobs SET lease_until='2001-01-01T00:00:00.000000000Z'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        let state = owner(&a, json!({"action":"status","id":id})).await.json();
        assert_eq!(state["status"]["completed"], 1);
        assert!(!state.to_string().contains("Один один"));
        assert!(take(&a).await.is_null());
    } else {
        m.push(MockReply::chat(&json!({"edits":[]}).to_string()));
    }
    m.push(MockReply::chat(&plan().to_string()));
    ok(&owner(&a, json!({"action":"run","id":id})).await, Code::OK);
    let status = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let s = owner(&a, json!({"action":"status","id":id})).await.json();
            if s["status"]["running"] == false {
                break s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(m.count(), if resume { 1 } else { 2 }, "{status}");
    assert_eq!(status["status"]["completed"], 0);
    if resume {
        assert!(
            m.last().json()["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("повтор")
        );
    }
    assert!(
        m.last().json()["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("edits")
    );
    (a, id, m)
}

#[tokio::test]
async fn expired_local_run_continues_at_second_pass_and_then_allows_a_vote() {
    let (a, id, _m) = local_from("reflection-resume", "review", true).await;
    assert_eq!(content(&a, &id).await, SOURCE);
    let job = take(&a).await;
    assert_eq!(job["plan"], plan());
    let vote = agent(
        &a,
        json!({"action":"submit","id":id,"lease":job["lease"],
          "result":{"approve":[false,true]}}),
    )
    .await;
    assert_eq!(vote.json()["outcome"], "applied");
    assert_eq!(content(&a, &id).await, "Один один. Два.");
}

#[tokio::test]
async fn local_drafts_can_only_be_voted_on_per_item() {
    let (a, id, _m) = local("reflection-review", "review").await;
    assert_eq!(content(&a, &id).await, SOURCE);
    let job = take(&a).await;
    assert_eq!(job["plan"], plan());
    let r = agent(
        &a,
        json!({"action":"submit","id":id,"lease":job["lease"],"result":{"approve":[true,false]}}),
    )
    .await;
    assert_eq!(r.json()["outcome"], "applied");
    assert_eq!(content(&a, &id).await, "Один. Два два.");
}

#[tokio::test]
async fn review_cannot_redirect_or_replace_the_plan() {
    let (a, id, _m) = local("reflection-substitute", "review").await;
    let job = take(&a).await;
    let r = agent(
        &a,
        json!({"action":"submit","id":id,"lease":job["lease"],"result":plan()}),
    )
    .await;
    assert_eq!(r.json()["outcome"], "invalid");
    assert_eq!(content(&a, &id).await, SOURCE);
}

#[tokio::test]
async fn local_only_two_passes_no_agent() {
    let (a, id, _m) = local("reflection-local", "local").await;
    assert_eq!(content(&a, &id).await, "Один. Два.");
    assert!(take(&a).await.is_null());
}
#[tokio::test]
async fn rule_draft_allows_only_a_literal_merge_without_other_project_data() {
    let a = api("reflection-bullets", |_| {}).await;
    ok(
        &a.adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules":{"agent_write":true}})),
            None,
        )
        .await,
        Code::OK,
    );
    let s = "- Сохраняй отчёт\n- Не удаляй файлы\n- Сохраняй отчёт";
    let id = rule(&a, "rules", "files", s).await;
    let other = rule(&a, "rules", "other", s).await;
    let audit = owner(&a, json!({"action":"status","id":id})).await.json();
    assert_eq!(audit["audit"]["merges"], 1);
    ok(&owner(&a, schedule(&a, &id, "agent").await).await, Code::OK);
    let j = take(&a).await;
    assert!(j["plan"].is_null());
    assert_eq!(j["draft"]["edits"].as_array().unwrap().len(), 1);
    assert!(!j.to_string().contains(other.as_str().unwrap()));
    let response = agent(
        &a,
        json!({"action":"submit","id":id,"lease":j["lease"],"result":j["draft"]}),
    )
    .await;
    assert_eq!(response.json()["outcome"], "applied");
    assert_eq!(
        content(&a, &id).await,
        "- Сохраняй отчёт\n- Не удаляй файлы"
    );
    assert_eq!(content(&a, &other).await, s);
    let audit = owner(&a, json!({"action":"status","id":id})).await.json();
    assert_eq!(audit["audit"]["merges"], 0);
}
