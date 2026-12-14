//! Общая память команды: предложение, подтверждение владельца, публикация и доступ.

mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api, ok, problem};
use serde_json::json;
use zam_store::{TeamRole, TeamSettings};

const PROPOSALS: &str = "/api/v1/proposals";
const REASON: &str = "Это проверенное поведение полезно другим участникам команды";

async fn server(name: &str) -> Api {
    api(&format!("team-{name}"), |_| {}).await
}

async fn enable(a: &Api) {
    a.st.system
        .update_setting("team", |_| {
            (
                Some(json!(TeamSettings {
                    enabled: true,
                    ..TeamSettings::default()
                })),
                (),
            )
        })
        .await
        .unwrap();
}

async fn insight(a: &Api, title: &str, tags: &[&str]) -> String {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({
                "kind": "insight", "title": title,
                "body": "Проверка выполнена на локальном стенде; секретов нет.",
                "data": {"kind": "gotcha"}, "tags": tags, "force": true
            })),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

async fn propose(a: &Api, source: &str) -> common::api::Resp {
    a.t(
        Method::POST,
        PROPOSALS,
        Some(json!({"type": "team", "source": source, "reason": REASON})),
    )
    .await
}

#[tokio::test]
async fn proposal_accept_publish_and_member_read() {
    let a = server("publish").await;
    let source = insight(&a, "Полезная запись", &[]).await;
    let r = propose(&a, &source).await;
    problem(&r, StatusCode::CONFLICT, "team-disabled");
    enable(&a).await;

    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    assert_eq!(r.json()["confirm_by"]["user"], a.admin_id());
    let r = a
        .t(Method::GET, &format!("{PROPOSALS}/{proposal}"), None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["team_state"], "proposed");
    assert_eq!(
        r.json()["checks"],
        json!({"private": true, "secrets": true})
    );
    assert_eq!(r.json()["share_max_bytes"], 1_073_741_824u64);
    assert_eq!(r.json()["files"], json!([]));

    let r = a
        .t(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);

    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["state"], "published");
    let copy = v["result_ref"].as_str().unwrap().to_string();
    assert!(copy.starts_with("i:"), "{copy}");
    let copy_id: zam_core::Id = copy.split_once(':').unwrap().1.parse().unwrap();

    let (_, member_token) = a.new_user("member").await;
    let r = a
        .tok(
            &member_token,
            Method::GET,
            &format!("/api/v1/entries/{copy_id}"),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["title"], "Полезная запись");

    let r = a
        .t(
            Method::POST,
            "/api/v1/cache",
            Some(json!({
                "query": "Полезная запись команды", "summary": "Краткая выжимка без секретов.",
                "sources": [{"id": copy}]
            })),
        )
        .await;
    problem(&r, StatusCode::UNPROCESSABLE_ENTITY, "cache-team-source");

    let r = a
        .tok(
            &member_token,
            Method::POST,
            "/api/v1/spaces/team/entries",
            Some(json!({
                "kind": "insight", "title": "Прямая запись", "body": "Не должна публиковаться.",
                "data": {"kind": "gotcha"}
            })),
        )
        .await;
    problem(&r, StatusCode::FORBIDDEN, "team-write");

    let r = a
        .adm(
            Method::POST,
            "/api/v1/team/return",
            Some(json!({"ref": copy, "reason": "возврат источнику"})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "returned");
    let source_id = source.split_once(':').unwrap().1;
    let r = a
        .t(Method::GET, &format!("/api/v1/entries/{source_id}"), None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["status"], "active");
    let r = a
        .t(
            Method::POST,
            "/api/v1/search",
            Some(json!({"query": "Полезная запись", "top_k": 20})),
        )
        .await;
    ok(&r, StatusCode::OK);
    let items = r.json()["items"].as_array().unwrap().clone();
    assert_eq!(
        items.len(),
        1,
        "{}",
        serde_json::Value::Array(items.clone())
    );
    assert_eq!(items[0]["entry_id"], source_id);
    assert!(items[0].get("team").is_none());
    let team = a.st.system.team_user().await.unwrap().unwrap();
    let db = a.st.users.get(team.id).await.unwrap();
    let returned = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT returned_at IS NOT NULL FROM team_sources WHERE target_id = ?1",
                [copy_id],
                |r| r.get::<_, bool>(0),
            )?)
        })
        .await
        .unwrap();
    assert!(returned);
}

#[tokio::test]
async fn private_and_stale_source_are_rejected() {
    let a = server("checks").await;
    enable(&a).await;
    let private = insight(&a, "Личная запись", &["PRIVATE"]).await;
    let r = propose(&a, &private).await;
    problem(&r, StatusCode::UNPROCESSABLE_ENTITY, "team-private");

    let source = insight(&a, "Изменится", &[]).await;
    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let source_id = source.split_once(':').unwrap().1;
    let r = a
        .tok_rev(
            &a.token,
            Method::PATCH,
            &format!("/api/v1/entries/{source_id}"),
            Some(json!({"body": "Новая ревизия исходной записи.", "reason": "уточнение"})),
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "stale");
}

#[tokio::test]
async fn human_can_confirm_note_in_one_step() {
    let a = server("note-confirm").await;
    enable(&a).await;
    let note = a.note(
        "knowledge",
        "shared/note",
        "---\nprivate: false\ncertainty: axiom\nrefs:\n  - file: src/main.rs\n---\n# Общая заметка\n\nТекст без секретов.",
    ).await;
    let source = format!("n:{}", note["id"].as_str().unwrap());
    let r = a
        .adm(
            Method::POST,
            PROPOSALS,
            Some(json!({
                "type": "team", "source": source, "reason": REASON, "confirm": true
            })),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    assert_eq!(r.json()["state"], "published");
    assert!(r.json()["result_ref"].as_str().unwrap().starts_with("n:"));
    let copy = r.json()["result_ref"].as_str().unwrap().to_string();
    let copy_id = copy.split_once(':').unwrap().1.parse().unwrap();
    let team = a.st.system.team_user().await.unwrap().unwrap();
    let db = a.st.users.get(team.id).await.unwrap();
    let (_, text) = zam_store::node_content(&db, copy_id, None).await.unwrap();
    assert!(text.contains("certainty: theorem"), "{text}");
    assert!(
        !text.contains("private:") && !text.contains("refs:"),
        "{text}"
    );
    assert!(text.contains("# Общая заметка"), "{text}");
}

#[tokio::test]
async fn explicit_none_hides_team() {
    let a = server("none-role").await;
    enable(&a).await;
    let (user, token) = a.new_user("reader-none").await;
    a.st.system
        .set_team_role(user.parse().unwrap(), TeamRole::None, a.st.admin_id)
        .await
        .unwrap();
    let r = a
        .tok(&token, Method::GET, "/api/v1/spaces/team/entries", None)
        .await;
    ok(&r, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unverified_attachment_requires_ack_and_is_copied() {
    let a = server("attachment").await;
    enable(&a).await;
    let note = a
        .note("knowledge", "shared/binary", "# Заметка с файлом")
        .await;
    let node = note["id"].as_str().unwrap();
    let upload = common::attach::upload(&a, &a.token, node, "image.png", &[0, 1, 2, 3, 255]).await;
    let sha = upload["sha256"].as_str().unwrap().to_string();
    let source = format!("n:{node}");
    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["code"], "unverified_ack");
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({"ack_unverified": [sha]})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let copy = r.json()["result_ref"].as_str().unwrap().to_string();
    let copy_id = copy.split_once(':').unwrap().1.parse().unwrap();
    let team = a.st.system.team_user().await.unwrap().unwrap();
    let db = a.st.users.get(team.id).await.unwrap();
    let files = zam_store::list_attachments(&db, copy_id).await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].blob_sha256, sha);
    let path = zam_store::BlobStore::new(&a.st.data_dir.blobs_dir(), team.id)
        .path_of(&files[0].blob_sha256);
    assert_eq!(std::fs::read(path).unwrap(), [0, 1, 2, 3, 255]);
}

#[tokio::test]
async fn review_all_creates_moderator_review() {
    let a = server("review").await;
    a.st.system
        .update_setting("team", |_| {
            (
                Some(json!(TeamSettings {
                    enabled: true,
                    review_all: true,
                    ..TeamSettings::default()
                })),
                (),
            )
        })
        .await
        .unwrap();
    let existing = a
        .adm(
            Method::POST,
            "/api/v1/spaces/team/entries",
            Some(json!({
                "kind": "insight", "title": "Прежнее знание команды", "body": "Другой вывод.",
                "data": {"kind": "gotcha"}
            })),
            None,
        )
        .await;
    ok(&existing, StatusCode::CREATED);
    let existing_id = existing.json()["id"].as_str().unwrap().to_string();
    let source = insight(&a, "Требует рассмотрения", &[]).await;
    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "review");
    assert!(r.json()["result_ref"].as_str().unwrap().starts_with("o:"));
    let review = r.json()["result_ref"].as_str().unwrap().to_string();
    let r = a.adm(Method::GET, "/api/v1/team/reviews", None, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["reviews"].as_array().unwrap().len(), 1);
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/team/reviews/{review}/decide"),
            Some(json!({
                "action": "publish", "link": "contradicts",
                "target": format!("i:{existing_id}")
            })),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "accepted");
    let copy = r.json()["result_ref"].as_str().unwrap().to_string();
    let copy_id = copy.split_once(':').unwrap().1;
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/entries/{copy_id}"),
            None,
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["title"], "Требует рассмотрения");
    let team = a.st.system.team_user().await.unwrap().unwrap();
    let db = a.st.users.get(team.id).await.unwrap();
    let src: zam_core::Id = copy_id.parse().unwrap();
    let dst: zam_core::Id = existing_id.parse().unwrap();
    let linked = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM edges
                 WHERE src_id = ?1 AND dst_id = ?2 AND type = 'contradicts' AND deleted_at IS NULL)",
                rusqlite::params![src, dst],
                |r| r.get::<_, bool>(0),
            )?)
        })
        .await
        .unwrap();
    assert!(linked);
}

#[tokio::test]
async fn similar_team_entry_requires_moderator() {
    let a = server("similar").await;
    enable(&a).await;
    let first = insight(&a, "Одинаковый заголовок команды", &[]).await;
    let r = propose(&a, &first).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "published");

    let second = insight(&a, "Одинаковый заголовок команды", &[]).await;
    let r = propose(&a, &second).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["state"], "review");
    let review = r.json()["result_ref"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/team/reviews/{review}"),
            None,
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["similar"].as_array().unwrap().len(), 1);
    assert_eq!(r.json()["similar"][0]["verdict"], "duplicate");
    assert_eq!(r.json()["dedup"], "degraded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn purge_preview_includes_team_base() {
    let a = server("purge-team").await;
    enable(&a).await;
    let team = a.st.system.ensure_team().await.unwrap().id;
    let report = zam_server::purge::preview(
        &a.st,
        &zam_server::purge::PurgeRequest {
            user: None,
            kinds: vec![zam_store::PurgeKind::Usage],
            cond: zam_store::PurgeCond::KeepLast(10),
        },
    )
    .await
    .unwrap();
    assert!(report.users.iter().any(|u| u.user == team));
    assert!(report.ok(), "{:?}", report.first_error());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_and_restore_preserve_team_copy_and_origin() {
    let a = server("backup").await;
    enable(&a).await;
    let source = insight(&a, "Переносится с резервной копией", &[]).await;
    let source_id = source.split_once(':').unwrap().1.to_string();
    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let copy_id = r.json()["result_ref"]
        .as_str()
        .unwrap()
        .split_once(':')
        .unwrap()
        .1
        .to_string();
    let team = a.st.system.team_user().await.unwrap().unwrap().id;
    let cfg = (*a.st.cfg).clone();
    let report = {
        let cfg = cfg.clone();
        tokio::task::spawn_blocking(move || {
            zam_server::backup::backup(&cfg, &zam_server::backup::BackupOpts::default())
        })
        .await
        .unwrap()
        .unwrap()
    };
    a.st.shutdown().await;
    drop(a);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let restored = common::cfg_in(common::tmp("team-backup-restored").join("data"));
    zam_server::backup::restore(
        &restored,
        &report.path,
        &zam_server::backup::RestoreOpts::default(),
    )
    .await
    .unwrap();
    let db = rusqlite::Connection::open(restored.data_dir.join("users").join(format!("{team}.db")))
        .unwrap();
    let title: String = db
        .query_row("SELECT title FROM entries WHERE id = ?1", [&copy_id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(title, "Переносится с резервной копией");
    let origin: String = db
        .query_row(
            "SELECT source_id FROM team_sources WHERE target_id = ?1 AND returned_at IS NULL",
            [&copy_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(origin, source_id);
}

#[tokio::test]
async fn search_selects_team_and_marks_copies() {
    let a = server("search").await;
    enable(&a).await;
    let source = insight(&a, "Коллективныймаяк личный", &[]).await;
    let source_id = source.split_once(':').unwrap().1.to_string();
    let r = propose(&a, &source).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let copy = r.json()["result_ref"].as_str().unwrap().to_string();
    let copy_id = copy.split_once(':').unwrap().1.to_string();

    let api = &a;
    let search = move |scope| async move {
        let r = api
            .t(
                Method::POST,
                "/api/v1/search",
                Some(json!({"query": "коллективныймаяк", "top_k": 20, "scope": scope})),
            )
            .await;
        ok(&r, StatusCode::OK);
        r.json()
    };
    let only = search(json!({"team_only": true})).await;
    let items = only["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{only}");
    assert_eq!(items[0]["entry_id"], copy_id, "{only}");
    assert_eq!(items[0]["team"], true, "{only}");

    let without = search(json!({"include_team": false})).await;
    let items = without["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{without}");
    assert_eq!(items[0]["entry_id"], source_id, "{without}");
    assert!(items[0].get("team").is_none(), "{without}");

    let both = search(json!({})).await;
    let items = both["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "источник затенён общей копией: {both}");
    assert_eq!(items[0]["entry_id"], copy_id, "{both}");
    assert_eq!(items[0]["team"], true, "{both}");
    assert_eq!(items[0]["path"], "team/", "{both}");
}

#[tokio::test]
async fn admin_settings_and_member_roles() {
    let a = server("admin").await;
    let r = a.adm(Method::GET, "/api/v1/admin/team", None, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["enabled"], false);
    assert_eq!(r.json()["rev"], 0);
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/team",
            Some(json!({"rev": 0, "enabled": true, "name": "Разработка"})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["rev"], 1);
    assert_eq!(r.json()["default_role"], "write");

    let (user, token) = a.new_user("role-user").await;
    let r = a.tok(&token, Method::GET, "/api/v1/team", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["name"], "Разработка");
    assert_eq!(r.json()["role"], "write");
    assert_eq!(r.json()["can_propose"], true);

    let r = a
        .adm(
            Method::PUT,
            &format!("/api/v1/admin/team/members/{user}"),
            Some(json!({"role": "read"})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = a.tok(&token, Method::GET, "/api/v1/team", None).await;
    assert_eq!(r.json()["role"], "read");
    assert_eq!(r.json()["can_propose"], false);
    let r = a
        .adm(Method::GET, "/api/v1/admin/team/members", None, None)
        .await;
    let member = r.json()["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user"] == user)
        .cloned()
        .unwrap();
    assert_eq!(member["role"], "read");
    assert_eq!(member["explicit"], true);

    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/team",
            Some(json!({"rev": 0, "review_all": true})),
            None,
        )
        .await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "settings_changed");
    assert_eq!(r.json()["rev"], 1);
    let r = a.t(Method::GET, "/api/v1/admin/team", None).await;
    ok(&r, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn triggers_include_team_and_shadow_personal_source() {
    let a = server("triggers").await;
    enable(&a).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({
                "kind": "insight", "title": "Общий триггер",
                "body": "Проверенная реакция на ошибку без секретов.",
                "data": {"kind": "gotcha"},
                "triggers": [{"type": "error_regex", "pattern": "TEAM_TRIGGER_[0-9]+"}],
                "force": true
            })),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let source = format!("i:{}", r.json()["id"].as_str().unwrap());
    let r = a
        .adm(
            Method::POST,
            PROPOSALS,
            Some(json!({"type": "team", "source": source, "reason": REASON, "confirm": true})),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let copy = r.json()["result_ref"].as_str().unwrap().to_string();
    let copy_id = copy.split_once(':').unwrap().1;

    let r = a.t(Method::GET, "/api/v1/triggers", None).await;
    ok(&r, StatusCode::OK);
    let rows = r.json()["triggers"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["entry_id"], copy_id);
    assert_eq!(rows[0]["space"], "team");
    assert_eq!(rows[0]["pattern"], "TEAM_TRIGGER_[0-9]+");

    for body in [
        json!({"event": "session_start"}),
        json!({"event": "prompt", "prompt": "Напомни про общий триггер"}),
        json!({"event": "post_tool", "error": "failed TEAM_TRIGGER_42"}),
        json!({"event": "brief", "task": "Разобрать общий триггер TEAM_TRIGGER_42"}),
    ] {
        let r = a
            .t(Method::POST, "/api/v1/recall", Some(body.clone()))
            .await;
        ok(&r, StatusCode::OK);
        let text = r.json()["text"].as_str().unwrap().to_string();
        assert!(text.contains("[команда]"), "{body}: {text}");
        assert!(text.contains(copy_id), "{body}: {text}");
        assert!(
            !text.contains(source.trim_start_matches("i:")),
            "источник не скрыт копией: {body}: {text}"
        );
    }
    let r = a
        .t(
            Method::POST,
            "/api/v1/recall",
            Some(json!({"event": "recovery"})),
        )
        .await;
    ok(&r, StatusCode::OK);
    assert!(!r.json()["text"].as_str().unwrap().contains("[команда]"));
}

#[tokio::test]
async fn review_file_is_moderator_only_and_supports_http_cache() {
    let a = server("review-file").await;
    a.st.system
        .update_setting("team", |_| {
            (
                Some(json!(TeamSettings {
                    enabled: true,
                    review_all: true,
                    ..TeamSettings::default()
                })),
                (),
            )
        })
        .await
        .unwrap();
    let note = a
        .note("knowledge", "shared/review-file", "# Файл на рассмотрении")
        .await;
    let node = note["id"].as_str().unwrap();
    let upload = common::attach::upload(&a, &a.token, node, "image.png", &[0, 1, 2, 3, 255]).await;
    let sha = upload["sha256"].as_str().unwrap();
    let r = propose(&a, &format!("n:{node}")).await;
    ok(&r, StatusCode::CREATED);
    let proposal = r.json()["proposal"].as_str().unwrap().to_string();
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{proposal}/accept"),
            Some(json!({"ack_unverified": [sha]})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let review = r.json()["result_ref"].as_str().unwrap().to_string();
    let uri = format!("/api/v1/team/reviews/{review}/files/{sha}/image.png");

    let r = a.t(Method::GET, &uri, None).await;
    problem(&r, StatusCode::FORBIDDEN, "team-write");
    let r = a.adm(Method::GET, &uri, None, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.body.as_ref(), [0, 1, 2, 3, 255]);
    assert_eq!(r.header("etag"), format!("\"{sha}\""));
    assert!(r.header("content-security-policy").contains("sandbox"));
    let etag = r.header("etag").to_string();
    let r = a
        .adm_h(Method::GET, &uri, None, &[("range", "bytes=1-3")])
        .await;
    ok(&r, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body.as_ref(), [1, 2, 3]);
    let r = a
        .adm_h(Method::GET, &uri, None, &[("if-none-match", &etag)])
        .await;
    ok(&r, StatusCode::NOT_MODIFIED);
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/team/reviews/{review}/files/{sha}/other.png"),
            None,
            None,
        )
        .await;
    ok(&r, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn admin_settings_team_share_max_bytes_is_live() {
    let a = server("share-limit").await;
    enable(&a).await;
    let uri = "/api/v1/admin/settings";
    let r = a.adm(Method::GET, uri, None, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["team"]["rev"], 0);
    assert_eq!(
        r.json()["team"]["fields"]["share_max_bytes"],
        json!({"value": 1_073_741_824u64, "file": 1_073_741_824u64, "source": "config",
            "applies": "next_call", "min": 0, "max": 68_719_476_736u64})
    );
    let r = a
        .t(
            Method::PATCH,
            uri,
            Some(json!({"team": {"rev": 0, "values": {"share_max_bytes": 0}}})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    for values in [
        json!({"share_max_bytes": -1}),
        json!({"share_max_bytes": 68_719_476_737u64}),
        json!({"share_max_bytes": "0"}),
        json!({"unknown": 1}),
        json!({}),
    ] {
        let r = a
            .adm(
                Method::PATCH,
                uri,
                Some(json!({"team": {"rev": 0, "values": values}})),
                None,
            )
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    let r = a
        .adm(
            Method::PATCH,
            uri,
            Some(json!({"team": {"rev": 0, "values": {"share_max_bytes": 0}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["team"]["rev"], 1);
    assert_eq!(r.json()["team"]["fields"]["share_max_bytes"]["value"], 0);
    assert_eq!(
        r.json()["team"]["fields"]["share_max_bytes"]["source"],
        "webui"
    );

    let note = a
        .note("knowledge", "shared/limited", "# Файл не переносится")
        .await;
    let node = note["id"].as_str().unwrap();
    common::attach::upload(&a, &a.token, node, "image.png", &[0, 1, 2, 3, 255]).await;
    let r = propose(&a, &format!("n:{node}")).await;
    ok(&r, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.json()["code"], "share_too_large");

    let r = a
        .adm(
            Method::PATCH,
            uri,
            Some(json!({"team": {"rev": 0, "values": {"share_max_bytes": 1}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "settings_changed");
    let r = a
        .adm(
            Method::PATCH,
            uri,
            Some(json!({"team": {"rev": 1, "values": {"share_max_bytes": null}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["team"]["rev"], 2);
    assert_eq!(
        r.json()["team"]["fields"]["share_max_bytes"]["source"],
        "config"
    );
    let r = propose(&a, &format!("n:{node}")).await;
    ok(&r, StatusCode::CREATED);
}
