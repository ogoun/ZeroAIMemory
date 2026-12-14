mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, api, ok};
use serde_json::{Value, json};
use zam_core::Id;

async fn upload(a: &Api, node: &str, name: &str, text: &str, query: &str) -> Value {
    let boundary = "zam-recognize-test";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
         Content-Type: text/plain\r\n\r\n{text}\r\n--{boundary}--\r\n"
    );
    let r = a
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/nodes/{node}/recognize?{query}"))
                .header(header::AUTHORIZATION, format!("Bearer {}", a.token))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
    ok(&r, StatusCode::ACCEPTED);
    r.json()
}

async fn current(a: &Api, space: &str, id: &str) -> Value {
    let r = a
        .t(
            Method::GET,
            &format!("/api/v1/spaces/{space}/recognize/{id}"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recognize_text_inserts_markdown_without_original() {
    let a = api("recognize-text", |_| {}).await;
    let node = a.note("knowledge", "recognize/text", "# Заметка\n").await;
    let node = node["id"].as_str().unwrap();
    let job = upload(
        &a,
        node,
        "sample.txt",
        "Строка распознанного документа.",
        "append=true",
    )
    .await;
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["state"], "queued");
    let mut state = job;
    for _ in 0..200 {
        if state["state"] == "inserted" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        state = current(&a, "knowledge", &id).await;
    }
    assert_eq!(state["state"], "inserted", "{state}");
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{node}"), None)
        .await;
    ok(&r, StatusCode::OK);
    let note = r.json();
    assert!(
        note["content"]
            .as_str()
            .unwrap()
            .contains("Строка распознанного документа.")
    );
    assert!(!note["content"].as_str().unwrap().contains("zam-recognize"));
    let r = a
        .t(
            Method::GET,
            &format!("/api/v1/nodes/{node}/attachments"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), json!([]));
    let r = a
        .t(
            Method::GET,
            &format!("/api/v1/spaces/knowledge/recognize/{id}/markdown"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert!(
        r.json()["markdown"]
            .as_str()
            .unwrap()
            .contains("Строка распознанного документа.")
    );
    let r = a
        .t(Method::GET, "/api/v1/spaces/knowledge/recognize", None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["jobs"].as_array().unwrap().len(), 1);
    let r = a
        .t(
            Method::DELETE,
            &format!("/api/v1/spaces/knowledge/recognize/{id}"),
            None,
        )
        .await;
    ok(&r, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recognize_can_keep_original_without_editing_note() {
    let a = api("recognize-keep", |_| {}).await;
    let node = a
        .note("knowledge", "recognize/keep", "# Без правки\n")
        .await;
    let node_id = node["id"].as_str().unwrap();
    let before = "# Без правки\n";
    let job = upload(
        &a,
        node_id,
        "original.txt",
        "Текст для результата.",
        "keep_original=true&append=false&insert=false",
    )
    .await;
    let id = job["id"].as_str().unwrap().to_string();
    let mut state = job;
    for _ in 0..200 {
        if state["state"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        state = current(&a, "knowledge", &id).await;
    }
    assert_eq!(state["state"], "ready", "{state}");
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{node_id}"), None)
        .await;
    assert_eq!(r.json()["content"].as_str().unwrap(), before);
    let doc_id: Id = state["id"].as_str().unwrap().parse().unwrap();
    let db = a.st.users.get(a.st.admin_id).await.unwrap();
    let attachments = zam_store::list_attachments(&db, node_id.parse().unwrap())
        .await
        .unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].filename, "original.txt");
    assert_eq!(state["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(doc_id.to_string(), id);

    let (_, other) = a.new_user("other").await;
    let r = a
        .tok(
            &other,
            Method::GET,
            &format!("/api/v1/spaces/knowledge/recognize/{id}"),
            None,
        )
        .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = a
        .t(
            Method::DELETE,
            &format!("/api/v1/spaces/knowledge/recognize/{id}"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "cancelled");

    db.write(|tx| {
        tx.execute(
            "UPDATE recognize_jobs SET expires_at = '2000-01-01T00:00:00.000000Z' WHERE id = ?1",
            [id],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let removed = zam_store::recognize::cleanup_recognize_jobs(&db)
        .await
        .unwrap();
    assert_eq!(removed, vec![doc_id]);
    assert!(
        zam_store::recognize::recognize_job(&db, doc_id)
            .await
            .unwrap()
            .is_none()
    );
}
