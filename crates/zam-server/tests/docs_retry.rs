//! «Разобрать снова» (M8.10 §5.3, признак `docs_retry`): `POST /spaces/{space}/attachments/retry`
//! и поле `extract_partial` у `GET /nodes/{id}/attachments`.
//!
//! Неудачи, которые на тестовом сервере не воспроизвести быстро (сбой процесса, срок), ставятся
//! SQL поверх извлечённого документа; ошибка разбора — настоящая (DOCX с DTD), её исправление —
//! подмена файла блоба на диске; частичный по сроку итог — мягкий срок 0 пула разбора.

mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, ok};
use common::attach::{LIMIT, db, docx, docx_raw, files, search, upload, wait_done};
use common::ml::until;
use serde_json::{Value, json};
use zam_core::Id;
use zam_store::{AttachmentDoc, BlobStore, ExtractState, list_attachments};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e93";

/// `POST /spaces/{space}/attachments/retry` токеном `token` с телом `body`.
async fn retry(a: &Api, token: &str, space: &str, body: Value) -> Resp {
    a.tok(
        token,
        Method::POST,
        &format!("/api/v1/spaces/{space}/attachments/retry"),
        Some(body),
    )
    .await
}

/// [`retry`] первым токеном с ответом 200.
async fn retry_ok(a: &Api, space: &str, body: Value) -> Value {
    let r = retry(a, &a.token, space, body).await;
    ok(&r, StatusCode::OK);
    r.json()
}

async fn docs_of(a: &Api, user: Id, node: &str) -> Vec<AttachmentDoc> {
    list_attachments(&db(a, user).await, node.parse().unwrap())
        .await
        .unwrap()
}

async fn doc(a: &Api, user: Id, node: &str, file: &str) -> AttachmentDoc {
    docs_of(a, user, node)
        .await
        .into_iter()
        .find(|d| d.filename == file)
        .unwrap_or_else(|| panic!("нет {file}"))
}

/// SQL в базе пользователя (состояния, которые API быстро не создаёт).
async fn exec(a: &Api, user: Id, sql: String) {
    db(a, user)
        .await
        .write(move |t| {
            t.execute_batch(&sql)?;
            Ok(())
        })
        .await
        .unwrap();
}

/// Документ `d` — `failed` с причиной `reason` без чанков (как после неудачи разбора).
async fn fail_doc(a: &Api, user: Id, d: &AttachmentDoc, reason: &str) {
    exec(
        a,
        user,
        format!(
            "UPDATE attachment_docs SET extract_state = 'failed', extract_error = '{reason}'
             WHERE id = '{id}';
             DELETE FROM chunks WHERE attachment_id = '{id}';",
            id = d.id
        ),
    )
    .await;
}

async fn note(a: &Api, space: &str, path: &str) -> String {
    let r = a
        .t(
            Method::POST,
            "/api/v1/nodes",
            Some(
                json!({"space": space, "path": path, "kind": "note", "content": "# Н\n\nТекст.\n"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

fn csv(word: &str) -> Vec<u8> {
    format!("Имя;Слово\nстрока;{word}\n").into_bytes()
}

/// `by_reason` ответа: все ключи, ненулевые — из `want`.
fn reasons(want: &[(&str, u64)]) -> Value {
    let mut m = serde_json::Map::new();
    for k in [
        "blob_missing",
        "parse_crash",
        "parse_error",
        "parse_oom",
        "parse_timeout",
        "partial",
        "unsupported",
        "ocr_failed",
    ] {
        let n = want.iter().find(|(r, _)| *r == k).map_or(0, |(_, n)| *n);
        m.insert(k.into(), json!(n));
    }
    Value::Object(m)
}

/// Без `ids` — все сбои процесса пространства (`parse_timeout`, `parse_crash`, `parse_oom`):
/// снова `pending`, затем `done`; документ другого пространства и `parse_error` не трогаются;
/// аудит `docs.retry {space, queued}`; признак `docs_retry` в `/health`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_all_failures_of_space() {
    let a = api("retry-all", |_| {}).await;
    let user = a.st.admin_id;
    let h = a.t(Method::GET, "/api/v1/health", None).await;
    assert!(
        h.json()["features"]
            .as_array()
            .unwrap()
            .contains(&json!("docs_retry"))
    );
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Другое"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let n = note(&a, "knowledge", "повтор/все").await;
    let s = note(&a, G, "повтор/решение").await;
    let docs = [
        ("t.csv", "parse_timeout", "квазар"),
        ("c.csv", "parse_crash", "пульсар"),
        ("o.csv", "parse_oom", "магнетар"),
        ("e.csv", "parse_error: csv", "блазар"),
    ];
    for (f, _, w) in docs {
        upload(&a, &a.token, &n, f, &csv(w)).await;
    }
    upload(&a, &a.token, &s, "g.csv", &csv("нейтрино")).await;
    for (f, reason, _) in docs {
        let d = wait_done(&a, user, &n, f).await;
        fail_doc(&a, user, &d, reason).await;
    }
    let g = wait_done(&a, user, &s, "g.csv").await;
    fail_doc(&a, user, &g, "parse_timeout").await;

    let j = retry_ok(&a, "knowledge", json!({})).await;
    assert_eq!(j["queued"], 3, "{j}");
    assert_eq!(
        j["by_reason"],
        reasons(&[("parse_timeout", 1), ("parse_crash", 1), ("parse_oom", 1)])
    );
    assert_eq!(j["skipped"], json!([]));
    a.st.docs.notify();
    for (f, _, w) in &docs[..3] {
        let d = wait_done(&a, user, &n, f).await;
        assert_eq!(d.extract_error, None, "{f}");
        let found = search(&a, &a.token, json!({"query": w})).await;
        assert!(files(&found).contains(&f.to_string()), "{f}: {found}");
    }
    let e = doc(&a, user, &n, "e.csv").await;
    assert_eq!(
        (e.extract_state, e.extract_error.as_deref()),
        (ExtractState::Failed, Some("parse_error: csv"))
    );
    let g = doc(&a, user, &s, "g.csv").await;
    assert_eq!(g.extract_state, ExtractState::Failed, "другое пространство");
    // аудит
    let audit = a.st.system.list_audit(20, None).await.unwrap();
    let row = audit
        .iter()
        .find(|r| r.action == "docs.retry")
        .expect("аудит docs.retry");
    assert_eq!(row.user_id, Some(user));
    assert_eq!(row.details["queued"], 3);
    assert!(row.details["space"].is_string(), "{}", row.details);
    assert!(row.details.get("ids").is_none(), "{}", row.details);
    // пустое тело — как `{}`: ставить больше нечего
    let r = a
        .send(
            common::api::req(
                Method::POST,
                "/api/v1/spaces/knowledge/attachments/retry",
                None,
            )
            .header("authorization", format!("Bearer {}", a.token))
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["queued"], 0);
    a.st.shutdown().await;
}

/// `parse_error` повторяется только по `ids`: кэш неудачи блоба снимается, файл разбирается
/// заново (здесь он исправлен на диске) — `done`; без `ids` такой документ не ставится.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_parse_error_by_id_clears_blob_failure() {
    let a = api("retry-parse-error", |_| {}).await;
    let user = a.st.admin_id;
    let n = note(&a, "knowledge", "повтор/ошибка").await;
    let broken = docx_raw(
        br#"<?xml version="1.0"?><!DOCTYPE w [<!ENTITY x "x">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>&x;</w:t></w:r></w:p></w:body></w:document>"#,
    );
    let sha = upload(&a, &a.token, &n, "bad.docx", &broken).await["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    until("parse_error", LIMIT, async || {
        doc(&a, user, &n, "bad.docx").await.extract_state == ExtractState::Failed
    })
    .await;
    let d = doc(&a, user, &n, "bad.docx").await;
    assert!(
        d.extract_error
            .as_deref()
            .is_some_and(|e| e.starts_with("parse_error")),
        "{d:?}"
    );
    let cached_failures = async || -> i64 {
        let sha = sha.clone();
        db(&a, user)
            .await
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM blob_extract WHERE blob_sha256 = ?1 AND kind = 'failed'",
                    [sha],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap()
    };
    assert_eq!(cached_failures().await, 1);
    // без `ids` — не повторяется
    let j = retry_ok(&a, "knowledge", json!({})).await;
    assert_eq!(j["queued"], 0, "{j}");
    // файл исправлен на месте (тот же sha — содержимое сервером не перепроверяется)
    let path = BlobStore::new(&a.st.data_dir.blobs_dir(), user).path_of(&sha);
    std::fs::write(&path, docx(&["Исправленный документ сверхновая"])).unwrap();
    let j = retry_ok(&a, "knowledge", json!({"ids": [format!("d:{}", d.id)]})).await;
    assert_eq!(j["queued"], 1, "{j}");
    assert_eq!(j["by_reason"], reasons(&[("parse_error", 1)]));
    assert_eq!(cached_failures().await, 0, "кэш неудачи снят");
    let d = wait_done(&a, user, &n, "bad.docx").await;
    assert_eq!(d.extract_error, None);
    let found = search(&a, &a.token, json!({"query": "сверхновая"})).await;
    assert!(files(&found).contains(&"bad.docx".to_string()), "{found}");
    a.st.shutdown().await;
}

/// `too_large` не повторяется никогда: по `ids` — `skipped: too_large`, без `ids` — не ставится;
/// неизвестный id и документ чужого пользователя — `skipped: not_found`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_too_large_skipped() {
    let a = api("retry-too-large", |c| c.docs.max_bytes = 64).await;
    let user = a.st.admin_id;
    let n = note(&a, "knowledge", "повтор/большой").await;
    upload(
        &a,
        &a.token,
        &n,
        "big.csv",
        &csv(&"длинная строка ".repeat(20)),
    )
    .await;
    let d = doc(&a, user, &n, "big.csv").await;
    assert_eq!(
        (d.extract_state, d.extract_error.as_deref()),
        (ExtractState::Failed, Some("too_large"))
    );
    // документ другого пользователя
    let (b_id, b_tok) = a.new_user("Борис").await;
    let r = a
        .tok(
            &b_tok,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "б/н", "kind": "note", "content": "# Б\n"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let bn = r.json()["id"].as_str().unwrap().to_string();
    upload(&a, &b_tok, &bn, "b.csv", &csv("чужое")).await;
    let foreign = doc(&a, b_id.parse().unwrap(), &bn, "b.csv").await;
    let unknown = Id::new();
    let j = retry_ok(&a, "knowledge", json!({"ids": [d.id, unknown, foreign.id]})).await;
    assert_eq!(j["queued"], 0, "{j}");
    assert_eq!(
        j["skipped"],
        json!([
            {"id": d.id, "reason": "too_large"},
            {"id": unknown, "reason": "not_found"},
            {"id": foreign.id, "reason": "not_found"},
        ])
    );
    let j = retry_ok(&a, "knowledge", json!({})).await;
    assert_eq!(j["queued"], 0, "{j}");
    let d = doc(&a, user, &n, "big.csv").await;
    assert_eq!(d.extract_error.as_deref(), Some("too_large"));
    a.st.shutdown().await;
}

/// Право — запись в пространство: токен только для чтения — 403; тело строгое (лишнее поле —
/// 400), неверный id и больше 1000 `ids` — 400; Human по токену — 404.
#[tokio::test]
async fn retry_read_only_token_403() {
    let a = api("retry-ro", |_| {}).await;
    let ro = a.issue(&a.admin_id(), "ro").await;
    let r = retry(&a, &ro, "knowledge", json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let r = retry(&a, &a.token, "knowledge", json!({"ids": [], "all": true})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    assert!(r.text().contains("all"), "{}", r.text());
    let r = retry(&a, &a.token, "knowledge", json!({"ids": ["n:нет"]})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let many: Vec<String> = (0..1001).map(|_| Id::new().to_string()).collect();
    let r = retry(&a, &a.token, "knowledge", json!({"ids": many})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = retry(&a, &a.token, "human", json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    // `ids: []` — явно пустой список: ставить нечего
    let j = retry_ok(&a, "knowledge", json!({"ids": []})).await;
    assert_eq!(j["queued"], 0);
}

/// Повтор идемпотентен: пока документ ждёт разбора (блоб занят), второй запрос его не ставит
/// снова — по `ids` `skipped: pending`, без `ids` — ничего; задание у документа одно.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_is_idempotent() {
    let a = api("retry-idem", |_| {}).await;
    let user = a.st.admin_id;
    let n = note(&a, "knowledge", "повтор/дважды").await;
    upload(&a, &a.token, &n, "t.csv", &csv("гравитон")).await;
    let d = wait_done(&a, user, &n, "t.csv").await;
    // wait_done видит коммит раньше, чем обработчик отпускает блоб.
    // Сначала займём его сами, затем воспроизведём ошибку разбора.
    let hold = tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(guard) = a.st.docs.hold_blob(user, &d.blob_sha256) {
                break guard;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("после разбора обработчик должен освободить блоб");
    fail_doc(&a, user, &d, "parse_timeout").await;
    let body = json!({"ids": [d.id]});
    let j = retry_ok(&a, "knowledge", body.clone()).await;
    assert_eq!(j["queued"], 1, "{j}");
    assert_eq!(j["by_reason"], reasons(&[("parse_timeout", 1)]));
    for b in [body, json!({})] {
        let j = retry_ok(&a, "knowledge", b.clone()).await;
        assert_eq!(j["queued"], 0, "{b}: {j}");
        if b.get("ids").is_some() {
            assert_eq!(j["skipped"], json!([{"id": d.id, "reason": "pending"}]));
        } else {
            assert_eq!(j["skipped"], json!([]));
        }
    }
    let jobs: i64 = db(&a, user)
        .await
        .read(move |c| {
            Ok(c.query_row(
                "SELECT count(*) FROM index_jobs
                 WHERE target_kind = 'attachment' AND target_id = ?1
                   AND state IN ('queued', 'running')",
                [d.id.to_string()],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(jobs, 1);
    assert_eq!(
        doc(&a, user, &n, "t.csv").await.extract_state,
        ExtractState::Pending
    );
    drop(hold);
    a.st.docs.notify();
    wait_done(&a, user, &n, "t.csv").await;
    a.st.shutdown().await;
}

/// `GET /nodes/{id}/attachments` — `extract_partial`: разобранный не полностью по сроку (мягкий
/// срок 0) — `true`, полностью — `false`; «Разобрать снова» без `ids` ставит частичный
/// (`partial`), после полного разбора поле — `false`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachments_list_extract_partial() {
    let a = api("retry-partial", |_| {}).await;
    let user = a.st.admin_id;
    let n = note(&a, "knowledge", "повтор/частичный").await;
    let list = async || -> Vec<Value> {
        let r = a
            .t(Method::GET, &format!("/api/v1/nodes/{n}/attachments"), None)
            .await;
        ok(&r, StatusCode::OK);
        r.json().as_array().unwrap().clone()
    };
    let partial_of = async |f: &str| -> Value {
        list()
            .await
            .into_iter()
            .find(|d| d["filename"] == f)
            .unwrap()["extract_partial"]
            .clone()
    };
    upload(&a, &a.token, &n, "full.csv", &csv("фотон")).await;
    wait_done(&a, user, &n, "full.csv").await;
    let rows: String = (0..5000).map(|i| format!("П{i};строка {i}\n")).collect();
    a.st.docs.pool().set_soft_ms(Some(0));
    upload(
        &a,
        &a.token,
        &n,
        "part.csv",
        format!("Имя;Слово\n{rows}").as_bytes(),
    )
    .await;
    wait_done(&a, user, &n, "part.csv").await;
    a.st.docs.pool().set_soft_ms(None);
    assert_eq!(partial_of("full.csv").await, json!(false));
    assert_eq!(partial_of("part.csv").await, json!(true));
    let j = retry_ok(&a, "knowledge", json!({})).await;
    assert_eq!(j["queued"], 1, "{j}");
    assert_eq!(j["by_reason"], reasons(&[("partial", 1)]));
    // сразу после постановки документ `pending` — у него `extract_partial` тоже `false`:
    // ждать итога разбора, а не поля (рецензия T10, Important 1)
    a.st.docs.notify();
    until("разобран полностью", LIMIT, async || {
        let d = doc(&a, user, &n, "part.csv").await;
        d.extract_state == ExtractState::Done && !d.extract_partial
    })
    .await;
    assert_eq!(partial_of("part.csv").await, json!(false));
    let tail = doc(&a, user, &n, "part.csv").await;
    assert_eq!(
        db(&a, user)
            .await
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM chunks_fts f JOIN chunks c ON c.seq = f.rowid
                     WHERE chunks_fts MATCH 'П4999' AND c.attachment_id = ?1",
                    [tail.id.to_string()],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap(),
        1,
        "хвост извлечён"
    );
    a.st.shutdown().await;
}
