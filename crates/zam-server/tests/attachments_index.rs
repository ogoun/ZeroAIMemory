//! Конвейер индексации вложений (M5, задача 5): извлечение в рабочем процессе
//! `zam-server doc-worker`, кэш `blob_extract`, нарезка, чанки FTS, точки Qdrant, Human, сканер
//! секретов, отпечаток нарезки вложений, неудачи в `/index/status`.
//!
//! Тесты без модели (FTS) идут всегда; с моделью и Qdrant — только если они скачаны
//! (`common::ml::have`, в CI с `ZAM_REQUIRE_ML=1` — обязательны). PDF — с pdfium из
//! `target/deps` (`cargo xtask fetch-deps`), без него тест PDF пропускается.

mod common;

use std::io::Write as _;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, api, api_with, vector_base};
use common::ml::{MINILM, external, have, ml, until, vector_ready};
use common::qdrant::TestQdrant;
use serde_json::{Value, json};
use zam_core::Id;
use zam_docs::test_pdf::{Page, assemble, build, pdfium_path};
use zam_index::VectorFilter;
use zam_server::config::ServerConfig;
use zam_store::{AttachmentDoc, ExtractState, SpaceKind, list_attachments, list_spaces};

const BOUNDARY: &str = "zam-attach-boundary-5c2e";
const LIMIT: Duration = Duration::from_secs(60);

fn multipart(node: &str, file: &str, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\n{node}\r\n")
            .as_bytes(),
    );
    b.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    b.extend_from_slice(data);
    b.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    b
}

/// Загружает файл к заметке `node` токеном `token`; ответ `POST /blobs`.
async fn upload(a: &Api, token: &str, node: &str, file: &str, data: &[u8]) -> Value {
    let r = Request::post("/api/v1/blobs").header(header::AUTHORIZATION, format!("Bearer {token}"));
    send_upload(a, r, node, file, data).await
}

/// Загрузка администратором по cookie (Human токену недоступен).
async fn upload_adm(a: &Api, node: &str, file: &str, data: &[u8]) -> Value {
    let r = Request::post("/api/v1/blobs")
        .header(header::COOKIE, &a.cookie)
        .header("x-csrf-token", &a.csrf);
    send_upload(a, r, node, file, data).await
}

async fn send_upload(
    a: &Api,
    r: axum::http::request::Builder,
    node: &str,
    file: &str,
    data: &[u8],
) -> Value {
    let r = r
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(multipart(node, file, data)))
        .unwrap();
    let r = a.send(r).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()
}

/// Заметка администратором по cookie.
async fn note_adm(a: &Api, space: &str, path: &str, content: &str) -> String {
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": space, "path": path, "kind": "note", "content": content})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

/// Заметка токеном `token` в пространстве `space`.
async fn note_as(a: &Api, token: &str, space: &str, path: &str, content: &str) -> String {
    let r = a
        .tok(
            token,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": space, "path": path, "kind": "note", "content": content})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

async fn db(a: &Api, user: Id) -> zam_store::Db {
    a.st.users.get(user).await.unwrap()
}

async fn docs(a: &Api, user: Id, node: &str) -> Vec<AttachmentDoc> {
    list_attachments(&db(a, user).await, node.parse().unwrap())
        .await
        .unwrap()
}

/// Ждёт, пока документ `file` заметки `node` не перейдёт в `want`; возвращает документ.
async fn wait_doc(a: &Api, user: Id, node: &str, file: &str, want: ExtractState) -> AttachmentDoc {
    until(&format!("{file}: {want:?}"), LIMIT, async || {
        docs(a, user, node)
            .await
            .iter()
            .any(|d| d.filename == file && d.extract_state == want)
    })
    .await;
    docs(a, user, node)
        .await
        .into_iter()
        .find(|d| d.filename == file)
        .unwrap()
}

/// Чанки документа: `(level, locator, heading_path, text, context_prefix)` по порядку.
async fn chunks(
    a: &Api,
    user: Id,
    att: Id,
) -> Vec<(String, Option<String>, String, String, String)> {
    db(a, user)
        .await
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT level, locator, heading_path, text, context_prefix FROM chunks
                 WHERE attachment_id = ?1 ORDER BY ordinal",
            )?;
            let rows = st.query_map([att.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap()
}

/// Число чанков документа `att`, найденных FTS по слову `word`.
async fn fts(a: &Api, user: Id, att: Id, word: &str) -> i64 {
    let word = word.to_string();
    db(a, user)
        .await
        .read(move |c| {
            Ok(c.query_row(
                "SELECT count(*) FROM chunks_fts f JOIN chunks c ON c.seq = f.rowid
                 WHERE chunks_fts MATCH ?1 AND c.attachment_id = ?2",
                [word, att.to_string()],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
}

/// Выполняет SQL в базе пользователя (подготовка состояний, которые API не создаёт).
async fn exec(a: &Api, user: Id, sql: &str) {
    let sql = sql.to_string();
    db(a, user)
        .await
        .write(move |t| {
            t.execute_batch(&sql)?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn scalar(a: &Api, user: Id, sql: &str) -> i64 {
    let sql = sql.to_string();
    db(a, user)
        .await
        .read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?))
        .await
        .unwrap()
}

async fn status(a: &Api) -> Value {
    let r = a.adm(Method::GET, "/api/v1/index/status", None, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Точки вложений (`kind = attachment`) пользователя, пространства `space` (`None` — все).
async fn att_points(a: &Api, user: Id, space: Option<Id>) -> u64 {
    let base = match space {
        Some(s) => VectorFilter::scope(user, vec![s]),
        None => vector_base(a, user).await,
    };
    let f = VectorFilter {
        kinds: vec!["attachment".into()],
        ..base
    };
    a.st.index.vector.as_ref().unwrap().count(&f).await.unwrap()
}

/// Точки самой заметки (уровни заметок, без вложений).
async fn note_points(a: &Api, user: Id, path: &str) -> u64 {
    let f = VectorFilter {
        path_prefix: Some(path.into()),
        levels: ["chunk", "section", "note"].map(String::from).to_vec(),
        kinds: vec!["note".into()],
        ..vector_base(a, user).await
    };
    a.st.index.vector.as_ref().unwrap().count(&f).await.unwrap()
}

async fn space_id(a: &Api, user: Id, kind: SpaceKind) -> Id {
    list_spaces(&db(a, user).await)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.kind == kind)
        .unwrap()
        .id
}

/// Заданий извлечения в очереди (документ `pending`). Без модели задания точек остаются в
/// очереди до появления векторного индекса — как у заметок.
async fn extract_jobs(a: &Api, user: Id) -> i64 {
    scalar(
        a,
        user,
        "SELECT count(*) FROM index_jobs j JOIN attachment_docs d ON d.id = j.target_id
         WHERE j.target_kind = 'attachment' AND j.state IN ('queued', 'running')
           AND d.extract_state = 'pending'",
    )
    .await
}

/// Заданий цели вложения в очереди (`queued` | `running`).
async fn active_jobs(a: &Api, user: Id) -> i64 {
    scalar(
        a,
        user,
        "SELECT count(*) FROM index_jobs
         WHERE target_kind = 'attachment' AND state IN ('queued', 'running')",
    )
    .await
}

fn csv(rows: &[&str]) -> Vec<u8> {
    let mut s = String::from("Имя;Описание\n");
    for r in rows {
        s.push_str(r);
        s.push('\n');
    }
    s.into_bytes()
}

/// DOCX из `document.xml` с телом `body` (минимальный пакет OOXML).
fn docx(document: &str) -> Vec<u8> {
    let ct = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (name, data) in [
        ("[Content_Types].xml", ct),
        ("_rels/.rels", rels),
        ("word/document.xml", document),
    ] {
        w.start_file(name, o).unwrap();
        w.write_all(data.as_bytes()).unwrap();
    }
    w.finish().unwrap().into_inner()
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

fn docx_text(paras: &[&str]) -> Vec<u8> {
    let body: String = paras
        .iter()
        .map(|p| format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"))
        .collect();
    docx(&format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {W}><w:body>{body}</w:body></w:document>"#
    ))
}

/// Конфигурация с моделью и внешним Qdrant теста.
fn with_vector(q: &TestQdrant) -> impl FnOnce(&mut ServerConfig) + '_ {
    move |c| {
        ml(c, MINILM);
        external(c, q);
    }
}

/// CSV-вложение заметки Knowledge: извлечение, чанки `level = attachment` с `locator` и
/// префиксом `[<space>/<путь>] <файл>`, FTS по тексту, точки `kind = attachment` в Qdrant;
/// reindex из кэша и полный возвращают точки вложения.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachment_indexed_fts_and_vector() {
    if !have(MINILM) {
        return;
    }
    let q = TestQdrant::start("att-fts-vec");
    let a = api("att-fts-vec", with_vector(&q)).await;
    vector_ready(&a).await;
    let user = a.st.admin_id;
    let node = note_as(
        &a,
        &a.token,
        "knowledge",
        "ops/отчёт",
        "# Отчёт\n\nКратко.\n",
    )
    .await;
    let data = csv(&[
        "Альфа;гиперкуб вращается медленно",
        "Бета;квазикристалл растёт",
    ]);
    upload(&a, &a.token, &node, "итоги.csv", &data).await;
    let d = wait_doc(&a, user, &node, "итоги.csv", ExtractState::Done).await;
    assert!(d.extract_error.is_none(), "{d:?}");
    let ch = chunks(&a, user, d.id).await;
    assert!(!ch.is_empty());
    for (level, locator, _, _, prefix) in &ch {
        assert_eq!(level, "attachment");
        assert!(
            locator.as_deref().is_some_and(|l| l.starts_with("sheet:")),
            "{locator:?}"
        );
        assert!(
            prefix.contains("/ops/отчёт] итоги.csv"),
            "префикс вложения: {prefix}"
        );
    }
    assert!(fts(&a, user, d.id, "гиперкуб").await >= 1);
    assert!(fts(&a, user, d.id, "квазикристалл").await >= 1);
    until("точки вложения", LIMIT, async || {
        att_points(&a, user, None).await == ch.len() as u64
    })
    .await;
    until(
        "задания вложения закрыты",
        LIMIT,
        async || active_jobs(&a, user).await == 0,
    )
    .await;
    // reindex из кэша удаляет точки области и возвращает их — вложения тоже
    for full in [false, true] {
        let r = a
            .adm(
                Method::POST,
                "/api/v1/admin/reindex",
                Some(json!({ "full": full })),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
        until(&format!("reindex full={full}"), LIMIT, async || {
            let s = status(&a).await;
            s["reindex"]["running"] == false
                && s["reindex"]["queued"] == 0
                && s["reindex"]["last"]["full"] == full
                && active_jobs(&a, user).await == 0
                && att_points(&a, user, None).await == ch.len() as u64
        })
        .await;
    }
    a.st.shutdown().await;
}

/// PDF разбирается в рабочем процессе (pdfium): чанк на страницу, `locator = page:N`, FTS по
/// тексту страниц; причина недоступности pdfium в `/index/status` пуста.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pdf_attachment_via_worker() {
    let Some(pdfium) = pdfium_path(env!("CARGO_MANIFEST_DIR")) else {
        eprintln!("pdfium не найден (cargo xtask fetch-deps) — тест PDF пропущен");
        return;
    };
    let a = api("att-pdf", |c| c.docs.pdfium_dylib = Some(pdfium)).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "lib/книга", "# Книга\n").await;
    let pdf = build(&[
        Page::default()
            .line(72.0, 700.0, "Zeppelin harbour schedule")
            .line(72.0, 680.0, "first page body"),
        Page::default().line(72.0, 700.0, "Quasar telemetry appendix"),
    ]);
    upload(&a, &a.token, &node, "book.pdf", &pdf).await;
    let d = wait_doc(&a, user, &node, "book.pdf", ExtractState::Done).await;
    let ch = chunks(&a, user, d.id).await;
    let locs: Vec<&str> = ch.iter().filter_map(|c| c.1.as_deref()).collect();
    assert_eq!(locs, ["page:1", "page:2"], "{ch:?}");
    assert_eq!(fts(&a, user, d.id, "zeppelin").await, 1);
    assert_eq!(fts(&a, user, d.id, "quasar").await, 1);
    assert_eq!(a.st.docs.extracted(), 1);
    let s = status(&a).await;
    assert!(s["docs"]["pdfium_error"].is_null(), "{}", s["docs"]);
    a.st.shutdown().await;
}

/// Review Focus 3: один файл в двух заметках — извлечение один раз (кэш `blob_extract`), чанки и
/// документы — у каждого вложения свои; у другого пользователя — своё извлечение в его базе, его
/// чанки не видны в базе первого и наоборот.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn extract_cache_shared_by_sha() {
    let a = api("att-cache", |_| {}).await;
    let alice = a.st.admin_id;
    let data = docx_text(&["Общий файл про тахион и мезон."]);
    let n1 = note_as(&a, &a.token, "knowledge", "a/один", "# Один\n").await;
    let n2 = note_as(&a, &a.token, "knowledge", "b/два", "# Два\n").await;
    upload(&a, &a.token, &n1, "общий.docx", &data).await;
    let d1 = wait_doc(&a, alice, &n1, "общий.docx", ExtractState::Done).await;
    upload(&a, &a.token, &n2, "копия.docx", &data).await;
    let d2 = wait_doc(&a, alice, &n2, "копия.docx", ExtractState::Done).await;
    assert_ne!(d1.id, d2.id);
    assert_eq!(d1.blob_sha256, d2.blob_sha256);
    assert_eq!(a.st.docs.extracted(), 1, "второе вложение — из кэша");
    let (c1, c2) = (
        chunks(&a, alice, d1.id).await,
        chunks(&a, alice, d2.id).await,
    );
    assert_eq!(c1.len(), c2.len());
    assert!(c1[0].4.contains("/a/один] общий.docx"), "{}", c1[0].4);
    assert!(c2[0].4.contains("/b/два] копия.docx"), "{}", c2[0].4);
    assert_eq!(
        scalar(&a, alice, "SELECT count(*) FROM blob_extract").await,
        1
    );

    let (bob, bob_token) = a.new_user("bob").await;
    let bob: Id = bob.parse().unwrap();
    let nb = note_as(&a, &bob_token, "knowledge", "c/три", "# Три\n").await;
    upload(&a, &bob_token, &nb, "чужой.docx", &data).await;
    let db_ = wait_doc(&a, bob, &nb, "чужой.docx", ExtractState::Done).await;
    assert_eq!(
        a.st.docs.extracted(),
        2,
        "у другого пользователя — своя база и свой кэш"
    );
    assert_eq!(fts(&a, bob, db_.id, "тахион").await, 1);
    // чужие документы в базе не появляются
    assert_eq!(
        scalar(&a, bob, "SELECT count(*) FROM attachment_docs").await,
        1
    );
    assert_eq!(fts(&a, bob, d1.id, "тахион").await, 0);
    assert_eq!(fts(&a, alice, db_.id, "тахион").await, 0);
    a.st.shutdown().await;
}

/// Финальное ревью M5, M-2: кэш извлечения годится только тому же виду разбора — один файл как
/// `a.csv` (таблица) и `a.txt` (текст) разбирается дважды, у документов свои единицы.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn image_ocr_is_indexed_through_separate_worker() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let models = root.join(".tmp/ocr/models/ppocr-ru/models");
    let platform = if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    };
    let library = if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    };
    let ort = root
        .join("target/deps")
        .join(platform)
        .join("onnxruntime")
        .join(library);
    let sample = root.join(".tmp/ocr/samples/ru_clean.png");
    if !models.join("ppocr-ru/model.toml").is_file() || !ort.is_file() || !sample.is_file() {
        eprintln!("локальный набор OCR, ONNX Runtime или образец не найден — живой тест пропущен");
        return;
    }
    let bytes = std::fs::read(sample).unwrap();
    let a = api("att-ocr-image", |c| {
        c.ml.models_dir = Some(models);
        c.ml.ort_dylib = Some(ort);
        c.ocr.budget_ms = 60_000;
        c.ocr.page_timeout_ms = 60_000;
    })
    .await;
    assert!(
        a.st.docs.ocr_available(),
        "пул OCR не создан: {:?}",
        a.st.docs.ocr_reason()
    );
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "ocr/image", "# Скан\n").await;
    upload(&a, &a.token, &node, "page.png", &bytes).await;
    wait_doc(&a, user, &node, "page.png", ExtractState::Done).await;
    until("OCR page.png", Duration::from_secs(120), async || {
        docs(&a, user, &node)
            .await
            .iter()
            .any(|doc| doc.filename == "page.png" && doc.ocr_state.as_deref() == Some("done"))
    })
    .await;
    let doc = wait_doc(&a, user, &node, "page.png", ExtractState::Done).await;
    assert!(!doc.ocr_needed, "{doc:?}");
    until(
        "чанки OCR page.png",
        Duration::from_secs(30),
        async || {
            chunks(&a, user, doc.id)
                .await
                .iter()
                .any(|row| row.3.contains("PaddleOCR"))
        },
    )
    .await;
    let rows = chunks(&a, user, doc.id).await;
    assert!(fts(&a, user, doc.id, "PaddleOCR").await > 0, "{rows:?}");

    let r = a
        .t(
            Method::GET,
            &format!("/api/v1/nodes/{node}/attachments"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let listed = r.json();
    assert_eq!(listed[0]["ocr_state"], "done");
    assert_eq!(
        listed[0]["ocr_pages"],
        json!({"total": 1, "done": 1, "empty": 0, "failed": 0})
    );
    let base = format!("/api/v1/spaces/knowledge/attachments/{}/pages", doc.id);
    let r = a.t(Method::GET, &base, None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let pages = r.json();
    assert_eq!(pages["total"], 1);
    assert_eq!(pages["pages"][0]["page"], 1);
    assert_eq!(pages["pages"][0]["source"], "ocr");
    assert_eq!(pages["pages"][0]["state"], "done");
    assert!(pages["pages"][0].get("text").is_none());
    let r = a.t(Method::GET, &format!("{base}/1"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(r.json()["text"].as_str().unwrap().contains("PaddleOCR"));
    let r = a.t(Method::GET, &format!("{base}?limit=0"), None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    db(&a, user)
        .await
        .write(move |tx| {
            tx.execute(
                "UPDATE blob_ocr_pages SET state = 'failed', reason = 'ocr_timeout', attempts = 2",
                [],
            )?;
            tx.execute(
                "UPDATE attachment_docs SET ocr_state = 'partial', ocr_needed = 1,
                 ocr_error = 'ocr_pages_failed'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/attachments/retry",
            Some(json!({"ids": [doc.id], "ocr": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let retried = r.json();
    assert_eq!(retried["queued"], 1, "{retried}");
    assert_eq!(retried["by_reason"]["ocr_failed"], 1, "{retried}");
    until(
        "повтор OCR page.png",
        Duration::from_secs(120),
        async || {
            docs(&a, user, &node)
                .await
                .iter()
                .any(|doc| doc.filename == "page.png" && doc.ocr_state.as_deref() == Some("done"))
        },
    )
    .await;

    let recognized = note_as(
        &a,
        &a.token,
        "knowledge",
        "ocr/recognize",
        "# Результат OCR\n",
    )
    .await;
    let boundary = "zam-recognize-live";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"page.png\"\r\n\
         Content-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let r = a
        .send(
            Request::post(format!("/api/v1/nodes/{recognized}/recognize?append=true"))
                .header(header::AUTHORIZATION, format!("Bearer {}", a.token))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let job = r.json()["id"].as_str().unwrap().to_string();
    until(
        "задание вставки OCR",
        Duration::from_secs(120),
        async || {
            let r = a
                .t(
                    Method::GET,
                    &format!("/api/v1/spaces/knowledge/recognize/{job}"),
                    None,
                )
                .await;
            r.status == StatusCode::OK && r.json()["state"] == "inserted"
        },
    )
    .await;
    let r = a
        .t(Method::GET, &format!("/api/v1/nodes/{recognized}"), None)
        .await;
    assert!(r.json()["content"].as_str().unwrap().contains("PaddleOCR"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scanned_pdf_ocr_is_indexed() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let models = root.join(".tmp/ocr/models/ppocr-ru/models");
    let platform = if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    };
    let library = if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    };
    let ort = root
        .join("target/deps")
        .join(platform)
        .join("onnxruntime")
        .join(library);
    let sample = root.join(".tmp/ocr/samples/ru_clean.png");
    let Some(pdfium) = pdfium_path(env!("CARGO_MANIFEST_DIR")) else {
        return;
    };
    if !models.join("ppocr-ru/model.toml").is_file() || !ort.is_file() || !sample.is_file() {
        return;
    }
    let image = image::open(&sample).unwrap().to_rgb8();
    let (width, height) = image.dimensions();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode(&image, width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    let content = b"q 612 0 0 792 0 0 cm /Im1 Do Q".to_vec();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
        format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", jpeg.len()).into_bytes(),
    ];
    objects[3].extend_from_slice(&content);
    objects[3].extend_from_slice(b"\nendstream");
    objects[4].extend_from_slice(&jpeg);
    objects[4].extend_from_slice(b"\nendstream");
    let pdf = assemble(&objects);
    let a = api("att-ocr-pdf", |c| {
        c.ml.models_dir = Some(models);
        c.ml.ort_dylib = Some(ort);
        c.docs.pdfium_dylib = Some(pdfium);
        c.ocr.budget_ms = 60_000;
        c.ocr.page_timeout_ms = 60_000;
    })
    .await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "ocr/pdf", "# Скан PDF\n").await;
    upload(&a, &a.token, &node, "scan.pdf", &pdf).await;
    let doc = wait_doc(&a, user, &node, "scan.pdf", ExtractState::Done).await;
    let scan_pages: String = db(&a, user)
        .await
        .read(|c| Ok(c.query_row("SELECT scan_pages FROM blob_extract", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert!(
        doc.ocr_state.is_some(),
        "после извлечения: {doc:?}; scan_pages={scan_pages}"
    );
    for _ in 0..300 {
        if docs(&a, user, &node)
            .await
            .iter()
            .any(|doc| doc.filename == "scan.pdf" && doc.ocr_state.as_deref() == Some("done"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let current = docs(&a, user, &node)
        .await
        .into_iter()
        .find(|doc| doc.filename == "scan.pdf")
        .unwrap();
    if current.ocr_state.as_deref() != Some("done") {
        let debug: Vec<(Option<String>, Option<String>)> = db(&a, user)
            .await
            .read(|c| {
                Ok(c.prepare(
                    "SELECT reason, NULL FROM blob_ocr_pages
                     UNION ALL SELECT NULL, last_error FROM index_jobs WHERE target_kind = 'ocr'",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?)
            })
            .await
            .unwrap();
        panic!("OCR PDF: {current:?}; подробности: {debug:?}");
    }
    let mut rows = Vec::new();
    for _ in 0..100 {
        rows = chunks(&a, user, doc.id).await;
        if rows.iter().any(|row| row.3.contains("PaddleOCR")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !rows.iter().any(|row| row.3.contains("PaddleOCR")) {
        let encoded: Vec<u8> = db(&a, user)
            .await
            .read(|c| Ok(c.query_row("SELECT glyphs FROM blob_ocr_pages", [], |r| r.get(0))?))
            .await
            .unwrap();
        let stored: Value = serde_json::from_slice(&encoded).unwrap();
        panic!("чанки PDF: {rows:?}; текст OCR: {}", stored["text"]);
    }
    assert!(rows.iter().any(|row| row.1.as_deref() == Some("page:1")));
    assert!(fts(&a, user, doc.id, "PaddleOCR").await > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multipage_tiff_ocr_is_indexed() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let models = root.join(".tmp/ocr/models/ppocr-ru/models");
    let platform = if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    };
    let library = if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    };
    let ort = root
        .join("target/deps")
        .join(platform)
        .join("onnxruntime")
        .join(library);
    let sample = root.join(".tmp/ocr/samples/ru_clean.png");
    if !models.join("ppocr-ru/model.toml").is_file() || !ort.is_file() || !sample.is_file() {
        return;
    }
    let gray = image::open(&sample).unwrap().to_luma8();
    let mut encoded = std::io::Cursor::new(Vec::new());
    {
        let mut encoder = tiff::encoder::TiffEncoder::new(&mut encoded).unwrap();
        for _ in 0..2 {
            encoder
                .new_image::<tiff::encoder::colortype::Gray8>(gray.width(), gray.height())
                .unwrap()
                .write_data(gray.as_raw())
                .unwrap();
        }
    }
    let tiff = encoded.into_inner();
    let a = api("att-ocr-tiff", |c| {
        c.ml.models_dir = Some(models);
        c.ml.ort_dylib = Some(ort);
        c.ocr.budget_ms = 120_000;
        c.ocr.page_timeout_ms = 60_000;
    })
    .await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "ocr/tiff", "# Скан TIFF\n").await;
    upload(&a, &a.token, &node, "scan.tiff", &tiff).await;
    let doc = wait_doc(&a, user, &node, "scan.tiff", ExtractState::Done).await;
    until("OCR scan.tiff", Duration::from_secs(180), async || {
        docs(&a, user, &node)
            .await
            .iter()
            .any(|doc| doc.filename == "scan.tiff" && doc.ocr_state.as_deref() == Some("done"))
    })
    .await;
    until(
        "чанки OCR scan.tiff",
        Duration::from_secs(30),
        async || {
            let rows = chunks(&a, user, doc.id).await;
            ["page:1", "page:2"].iter().all(|page| {
                rows.iter()
                    .any(|row| row.1.as_deref() == Some(*page) && row.3.contains("PaddleOCR"))
            })
        },
    )
    .await;
    assert!(fts(&a, user, doc.id, "PaddleOCR").await > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn extract_cache_respects_kind() {
    let a = api("att-cache-kind", |_| {}).await;
    let user = a.st.admin_id;
    let data = csv(&["К;тахион мезон"]);
    let node = note_as(&a, &a.token, "knowledge", "kind/n", "# N\n").await;
    upload(&a, &a.token, &node, "a.csv", &data).await;
    let dc = wait_doc(&a, user, &node, "a.csv", ExtractState::Done).await;
    upload(&a, &a.token, &node, "a.txt", &data).await;
    let dt = wait_doc(&a, user, &node, "a.txt", ExtractState::Done).await;
    assert_eq!(dc.blob_sha256, dt.blob_sha256);
    assert_eq!(a.st.docs.extracted(), 2, "другой вид — не из кэша");
    let loc = |c: &[(String, Option<String>, String, String, String)]| {
        c.iter()
            .map(|r| r.1.clone().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    let (lc, lt) = (
        loc(&chunks(&a, user, dc.id).await),
        loc(&chunks(&a, user, dt.id).await),
    );
    assert!(lc.iter().all(|l| l.starts_with("sheet:")), "{lc:?}");
    assert!(lt.iter().all(|l| !l.starts_with("sheet:")), "{lt:?}");
    a.st.shutdown().await;
}

/// Финальное ревью M5 (ТЗ §5.2/§8.2): CSV в Windows-1251 и UTF-16 (LE и BE с BOM) — вид CSV при
/// загрузке, конвейер извлекает текст в UTF-8, FTS его находит.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn csv_cp1251_and_utf16_extracted() {
    let a = api("att-csv-enc", |_| {}).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "enc/n", "# N\n").await;
    let src = "Имя;Город\r\nИван;Кострома\r\n";
    // Windows-1251: ASCII как есть, А–я — 0xC0–0xFF подряд
    let cp: Vec<u8> = src
        .chars()
        .map(|c| match c {
            'А'..='я' => (c as u32 - 'А' as u32 + 0xC0) as u8,
            c => u8::try_from(c).unwrap(),
        })
        .collect();
    let mut le = vec![0xFF, 0xFE];
    le.extend(src.encode_utf16().flat_map(u16::to_le_bytes));
    let mut be = vec![0xFE, 0xFF];
    be.extend(src.encode_utf16().flat_map(u16::to_be_bytes));
    for (file, data) in [("cp.csv", cp), ("le.csv", le), ("be.tsv", be)] {
        upload(&a, &a.token, &node, file, &data).await;
        let d = wait_doc(&a, user, &node, file, ExtractState::Done).await;
        assert_eq!(fts(&a, user, d.id, "Кострома").await, 1, "{file}");
    }
    a.st.shutdown().await;
}

/// Финальное ревью M5, I-2: частичный по сроку результат (`truncated: timeout_ms`) не кэшируется
/// навсегда — reindex извлекает файл заново, при запасе времени — целиком.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timeout_partial_extract_not_cached() {
    let a = api("att-soft-timeout", |_| {}).await;
    let user = a.st.admin_id;
    let rows: Vec<String> = (0..5000).map(|i| format!("К{i};строка {i}")).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let node = note_as(&a, &a.token, "knowledge", "slow/n", "# N\n").await;
    // мягкий срок 0: разбор останавливается на первой проверке срока
    a.st.docs.pool().set_soft_ms(Some(0));
    upload(&a, &a.token, &node, "big.csv", &csv(&rows)).await;
    let d = wait_doc(&a, user, &node, "big.csv", ExtractState::Done).await;
    let partial = chunks(&a, user, d.id).await.len();
    assert_eq!(
        scalar(&a, user, "SELECT count(*) FROM blob_extract").await,
        0,
        "частичный по сроку — не в кэше"
    );
    assert_eq!(fts(&a, user, d.id, "К4999").await, 0, "хвост не извлечён");
    a.st.docs.pool().set_soft_ms(None);
    zam_store::enqueue_reindex(&db(&a, user).await, None)
        .await
        .unwrap();
    a.st.docs.notify();
    wait_doc(&a, user, &node, "big.csv", ExtractState::Done).await;
    until(
        "извлечено заново целиком",
        LIMIT,
        async || fts(&a, user, d.id, "К4999").await == 1,
    )
    .await;
    assert_eq!(a.st.docs.extracted(), 2);
    assert!(chunks(&a, user, d.id).await.len() > partial);
    assert_eq!(
        scalar(
            &a,
            user,
            "SELECT count(*) FROM blob_extract WHERE warnings NOT LIKE '%timeout_ms%'"
        )
        .await,
        1
    );
    a.st.shutdown().await;
}

/// Human — только FTS: чанки вложения пишутся, точек нет и задание ради точек не ставится;
/// вложение Knowledge рядом получает точки (векторный путь работает).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn human_attachment_fts_only() {
    if !have(MINILM) {
        return;
    }
    let q = TestQdrant::start("att-human");
    let a = api("att-human", with_vector(&q)).await;
    vector_ready(&a).await;
    let user = a.st.admin_id;
    let h = note_adm(&a, "human", "дневник", "# Дневник\n").await;
    let k = note_as(&a, &a.token, "knowledge", "открыто", "# Открыто\n").await;
    upload_adm(&a, &h, "личное.csv", &csv(&["Пароль;фотонный двигатель"])).await;
    upload(
        &a,
        &a.token,
        &k,
        "общее.csv",
        &csv(&["Тема;нейтринный детектор"]),
    )
    .await;
    let dh = wait_doc(&a, user, &h, "личное.csv", ExtractState::Done).await;
    let dk = wait_doc(&a, user, &k, "общее.csv", ExtractState::Done).await;
    assert_eq!(fts(&a, user, dh.id, "фотонный").await, 1);
    let human = space_id(&a, user, SpaceKind::Human).await;
    let knowledge = space_id(&a, user, SpaceKind::Knowledge).await;
    until("точки Knowledge-вложения", LIMIT, async || {
        att_points(&a, user, Some(knowledge)).await == chunks(&a, user, dk.id).await.len() as u64
            && active_jobs(&a, user).await == 0
    })
    .await;
    assert_eq!(att_points(&a, user, Some(human)).await, 0);
    a.st.shutdown().await;
}

/// Сканер секретов (§7.6) — к тексту вложения и его префиксу: значение токена в чанке и в
/// имени файла заменено меткой.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn secrets_masked_in_attachment_chunks() {
    let a = api("att-secrets", |_| {}).await;
    let user = a.st.admin_id;
    let secret = format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5");
    let node = note_as(&a, &a.token, "knowledge", "ops/доступ", "# Доступ\n").await;
    let data = docx_text(&[&format!("Ключ деплоя: {secret} для сервера сборки.")]);
    let file = format!("ключ {secret}.docx");
    upload(&a, &a.token, &node, &file, &data).await;
    let d = wait_doc(&a, user, &node, &file, ExtractState::Done).await;
    let ch = chunks(&a, user, d.id).await;
    assert!(!ch.is_empty());
    for (_, _, heading, text, prefix) in &ch {
        for s in [heading, text, prefix] {
            assert!(!s.contains(&secret), "секрет в чанке: {s}");
        }
        assert!(text.contains(zam_markdown::SECRET_MARK), "{text}");
        assert!(prefix.contains(zam_markdown::SECRET_MARK), "{prefix}");
    }
    assert!(fts(&a, user, d.id, "деплоя").await >= 1);
    a.st.shutdown().await;
}

/// Правка текста заметки переиндексирует только её точки: точки вложения остаются, извлечения
/// нет; удаление заметки убирает точки вложения, восстановление возвращает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn node_upsert_keeps_attachment_points() {
    if !have(MINILM) {
        return;
    }
    let q = TestQdrant::start("att-keep");
    let a = api("att-keep", with_vector(&q)).await;
    vector_ready(&a).await;
    let user = a.st.admin_id;
    let node = note_as(
        &a,
        &a.token,
        "knowledge",
        "keep/n",
        "# Заметка\n\nПервый текст.\n",
    )
    .await;
    upload(
        &a,
        &a.token,
        &node,
        "data.csv",
        &csv(&["К;ортогональный базис"]),
    )
    .await;
    let d = wait_doc(&a, user, &node, "data.csv", ExtractState::Done).await;
    let n = chunks(&a, user, d.id).await.len() as u64;
    until(
        "точки заметки и вложения",
        LIMIT,
        async || {
            att_points(&a, user, None).await == n
                && note_points(&a, user, "keep/n").await > 0
                && active_jobs(&a, user).await == 0
        },
    )
    .await;
    let parsed = a.st.docs.extracted();
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/nodes/{node}"),
            Some(json!({"content": "# Заметка\n\nСовсем другой текст про выпуск релиза.\n"})),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    until(
        "правка проиндексирована",
        LIMIT,
        async || {
            let db = db(&a, user).await;
            zam_store::get_node(&db, node.parse().unwrap())
                .await
                .unwrap()
                .index_state
                == "indexed"
        },
    )
    .await;
    assert_eq!(
        att_points(&a, user, None).await,
        n,
        "точки вложения на месте"
    );
    assert_eq!(
        a.st.docs.extracted(),
        parsed,
        "правка заметки не извлекает вложение"
    );

    let r = a
        .t(Method::DELETE, &format!("/api/v1/nodes/{node}"), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    until(
        "точки вложения удалены",
        LIMIT,
        async || att_points(&a, user, None).await == 0,
    )
    .await;
    let r = a
        .t(Method::POST, &format!("/api/v1/nodes/{node}/restore"), None)
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    until(
        "точки вложения вернулись",
        LIMIT,
        async || att_points(&a, user, None).await == n,
    )
    .await;
    assert_eq!(
        a.st.docs.extracted(),
        parsed,
        "восстановление — без извлечения"
    );
    a.st.shutdown().await;
}

/// Финальное ревью M5, I-1: `index: false` у заметки убирает из Qdrant и точки её вложений
/// (ТЗ §6.4), FTS вложения остаётся (как у самой заметки); снова индексируемая — точки
/// возвращаются из чанков без повторного извлечения.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn index_false_note_drops_attachment_points() {
    if !have(MINILM) {
        return;
    }
    let q = TestQdrant::start("att-index-false");
    let a = api("att-index-false", with_vector(&q)).await;
    vector_ready(&a).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "nofx/n", "# Заметка\n\nТекст.\n").await;
    upload(
        &a,
        &a.token,
        &node,
        "data.csv",
        &csv(&["К;ортогональный базис"]),
    )
    .await;
    let d = wait_doc(&a, user, &node, "data.csv", ExtractState::Done).await;
    let n = chunks(&a, user, d.id).await.len() as u64;
    assert!(n > 0);
    until("точки вложения", LIMIT, async || {
        att_points(&a, user, None).await == n && active_jobs(&a, user).await == 0
    })
    .await;
    let parsed = a.st.docs.extracted();
    let put = async |rev: &str, content: &str| {
        let r = a
            .tok_h(
                &a.token,
                Method::PUT,
                &format!("/api/v1/nodes/{node}"),
                Some(json!({ "content": content })),
                &[("if-match", rev)],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    };
    put("1", "---\nindex: false\n---\n# Заметка\n\nТекст.\n").await;
    until(
        "точки вложения убраны",
        LIMIT,
        async || att_points(&a, user, None).await == 0 && active_jobs(&a, user).await == 0,
    )
    .await;
    assert_eq!(
        fts(&a, user, d.id, "ортогональный").await,
        1,
        "FTS остаётся"
    );
    put("2", "# Заметка\n\nТекст.\n").await;
    until(
        "точки вложения вернулись",
        LIMIT,
        async || att_points(&a, user, None).await == n && active_jobs(&a, user).await == 0,
    )
    .await;
    assert_eq!(a.st.docs.extracted(), parsed, "без повторного извлечения");
    a.st.shutdown().await;
}

/// Отпечаток нарезки вложений (`meta.chunker_attachments`, включает `EXTRACTOR_VERSION`): при
/// расхождении документы перенарезаются при открытии базы. Другие настройки нарезки — из кэша
/// извлечения без разбора; другая версия извлечения — кэш не подходит, файл разбирается заново.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn extractor_version_bump_rechunks() {
    let c = common::cfg_in(common::tmp("att-rechunk"));
    let a = api_with(c.clone()).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "v/n", "# N\n").await;
    upload(
        &a,
        &a.token,
        &node,
        "v.docx",
        &docx_text(&["Версия извлечения и пульсар."]),
    )
    .await;
    let d = wait_doc(&a, user, &node, "v.docx", ExtractState::Done).await;
    let n = chunks(&a, user, d.id).await.len();
    const V: u32 = zam_docs::EXTRACTOR_VERSION;
    let fp = scalar(
        &a,
        user,
        &format!(
            "SELECT count(*) FROM meta WHERE key = 'chunker_attachments'
                AND value LIKE '%;ext={V};%'"
        ),
    )
    .await;
    assert_eq!(fp, 1, "отпечаток с версией извлечения записан");
    // настройки нарезки «другие»: перенарезка из кэша (чанки стёрты — их вернёт перенарезка)
    exec(
        &a,
        user,
        "UPDATE meta SET value = 'v0;1/2/3/4/5;' || value WHERE key = 'chunker_attachments';
         DELETE FROM chunks WHERE attachment_id IS NOT NULL;",
    )
    .await;
    a.st.shutdown().await;
    drop(a);

    let b = api_with(c.clone()).await;
    until("перенарезка из кэша", LIMIT, async || {
        chunks(&b, user, d.id).await.len() == n && extract_jobs(&b, user).await == 0
    })
    .await;
    assert_eq!(b.st.docs.extracted(), 0, "кэш подходит: разбора нет");
    assert_eq!(
        docs(&b, user, &node).await[0].extract_state,
        ExtractState::Done
    );
    // версия извлечения «старая»: кэш той версии не годится, файл разбирается заново
    exec(
        &b,
        user,
        &format!(
            "UPDATE meta SET value = replace(value, ';ext={V};', ';ext=0;')
              WHERE key = 'chunker_attachments';
             UPDATE blob_extract SET extractor_version = 0;"
        ),
    )
    .await;
    b.st.shutdown().await;
    drop(b);

    let c2 = api_with(c).await;
    until(
        "перенарезка с разбором",
        LIMIT,
        async || {
            scalar(
                &c2,
                user,
                &format!("SELECT count(*) FROM blob_extract WHERE extractor_version = {V}"),
            )
            .await
                == 1
                && extract_jobs(&c2, user).await == 0
                && docs(&c2, user, &node).await[0].extract_state == ExtractState::Done
        },
    )
    .await;
    assert_eq!(c2.st.docs.extracted(), 1);
    assert_eq!(chunks(&c2, user, d.id).await.len(), n);
    c2.st.shutdown().await;
}

/// Неудачи разбора: PDF без pdfium — `failed` с причиной `pdfium_unavailable`, причина
/// pdfium — в `/index/status` (`docs.pdfium_error`); DOCX с DTD — `parse_error`. Обе — в
/// `failed_items` с `attachment_id`, `reason` и `node_id` заметки-владельца (рецензия T10:
/// ссылка строки вложения на странице «Индекс»). Изображение без OCR — `done` с состоянием
/// `ocr_unavailable`, не неудача извлечения.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_extract_reported_in_index_status() {
    let missing = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("no-such-dir")
        .join("pdfium-missing.dll");
    let a = api("att-failed", |c| c.docs.pdfium_dylib = Some(missing)).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "f/n", "# N\n").await;
    let pdf = build(&[Page::default().line(72.0, 700.0, "never read")]);
    upload(&a, &a.token, &node, "scan.pdf", &pdf).await;
    let bad = docx(&format!(
        r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY e "x">]><w:document {W}><w:body/></w:document>"#
    ));
    upload(&a, &a.token, &node, "broken.docx", &bad).await;
    upload(
        &a,
        &a.token,
        &node,
        "photo.png",
        b"\x89PNG\r\n\x1a\n0000000000",
    )
    .await;
    let p = wait_doc(&a, user, &node, "scan.pdf", ExtractState::Failed).await;
    let x = wait_doc(&a, user, &node, "broken.docx", ExtractState::Failed).await;
    wait_doc(&a, user, &node, "photo.png", ExtractState::Done).await;
    until("OCR photo.png недоступен", LIMIT, async || {
        docs(&a, user, &node).await.iter().any(|doc| {
            doc.filename == "photo.png" && doc.ocr_state.as_deref() == Some("unavailable")
        })
    })
    .await;
    let png = wait_doc(&a, user, &node, "photo.png", ExtractState::Done).await;
    assert!(png.ocr_needed);
    assert_eq!(png.ocr_error.as_deref(), Some("ocr_unavailable"));
    assert!(
        p.extract_error
            .as_deref()
            .is_some_and(|e| e.starts_with("pdfium_unavailable")),
        "{p:?}"
    );
    assert!(
        x.extract_error
            .as_deref()
            .is_some_and(|e| e.starts_with("parse_error")),
        "{x:?}"
    );
    assert!(png.extract_error.is_none());
    assert!(chunks(&a, user, p.id).await.is_empty());
    let s = status(&a).await;
    assert!(
        s["docs"]["pdfium_error"]
            .as_str()
            .is_some_and(|e| e.contains("pdfium")),
        "{}",
        s["docs"]
    );
    let items = s["failed_items"].as_array().unwrap();
    let reason = |id: Id| {
        items
            .iter()
            .find(|i| i["attachment_id"] == id.to_string())
            .map(|i| i["reason"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(reason(p.id).as_deref(), Some("pdfium_unavailable"), "{s}");
    assert_eq!(reason(x.id).as_deref(), Some("parse_error"), "{s}");
    assert_eq!(reason(png.id), None, "неподдерживаемый вид — не неудача");
    assert!(
        items
            .iter()
            .all(|i| i["path"] == "f/n" || i["attachment_id"].is_null())
    );
    for d in [&p, &x] {
        let it = items
            .iter()
            .find(|i| i["attachment_id"] == d.id.to_string())
            .unwrap();
        assert_eq!(it["node_id"], node.as_str(), "{it}");
        assert!(it.get("entry_id").is_none(), "{it}");
    }
    a.st.shutdown().await;
}

/// Документы `pending` без задания (дозаполнение миграции 0019, задания, закрытые воркером до
/// задачи 5) получают задание при запуске конвейера; вид — по содержимому: PNG под именем
/// `.pdf` — изображение для OCR, DOCX без расширения — извлекается, файл больше `docs.max_bytes` —
/// `failed`/`too_large`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_without_job_sniffed_by_content() {
    let c = common::cfg_in(common::tmp("att-backfill"));
    let a = api_with(c.clone()).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "b/n", "# N\n").await;
    upload(
        &a,
        &a.token,
        &node,
        "fake.pdf",
        b"\x89PNG\r\n\x1a\nxxxxxxxxxxxx",
    )
    .await;
    upload(
        &a,
        &a.token,
        &node,
        "report",
        &docx_text(&["Отчёт про магнетар."]),
    )
    .await;
    let big = csv(&[&"строка;большой файл ".repeat(200)]);
    upload(&a, &a.token, &node, "big.csv", &big).await;
    for f in ["report", "big.csv"] {
        wait_doc(&a, user, &node, f, ExtractState::Done).await;
    }
    until(
        "извлечение закончено",
        LIMIT,
        async || extract_jobs(&a, user).await == 0,
    )
    .await;
    // состояние базы M4.5 после миграции 0019: все `pending`, заданий и чанков нет
    exec(
        &a,
        user,
        "UPDATE attachment_docs SET extract_state = 'pending', extract_error = NULL;
         DELETE FROM chunks WHERE attachment_id IS NOT NULL;
         DELETE FROM blob_extract;
         DELETE FROM index_jobs WHERE target_kind = 'attachment';",
    )
    .await;
    a.st.shutdown().await;
    drop(a);

    let mut c = c;
    c.docs.max_bytes = 1000;
    let b = api_with(c).await;
    wait_doc(&b, user, &node, "fake.pdf", ExtractState::Done).await;
    until("OCR fake.pdf недоступен", LIMIT, async || {
        docs(&b, user, &node).await.iter().any(|doc| {
            doc.filename == "fake.pdf" && doc.ocr_state.as_deref() == Some("unavailable")
        })
    })
    .await;
    let r = wait_doc(&b, user, &node, "report", ExtractState::Done).await;
    let big = wait_doc(&b, user, &node, "big.csv", ExtractState::Failed).await;
    assert_eq!(big.extract_error.as_deref(), Some("too_large"));
    assert_eq!(fts(&b, user, r.id, "магнетар").await, 1);
    until(
        "извлечение закончено",
        LIMIT,
        async || extract_jobs(&b, user).await == 0,
    )
    .await;
    b.st.shutdown().await;
}

/// Reindex по запросу администратора и ожидание его итога.
async fn reindex(a: &Api, full: bool) {
    let r = a
        .adm(
            Method::POST,
            "/api/v1/admin/reindex",
            Some(json!({ "full": full })),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    until(&format!("reindex full={full}"), LIMIT, async || {
        let s = status(a).await;
        s["reindex"]["running"] == false
            && s["reindex"]["queued"] == 0
            && s["reindex"]["last"]["full"] == full
    })
    .await;
}

/// Задания вложений: срок `not_before` (`far` — отложить, иначе — сейчас).
async fn delay_attachment_jobs(a: &Api, user: Id, far: bool) {
    let sql = if far {
        "UPDATE index_jobs SET not_before = '2999-01-01T00:00:00.000000Z'
         WHERE target_kind = 'attachment' AND state = 'queued'"
    } else {
        "UPDATE index_jobs SET not_before = '2000-01-01T00:00:00.000000Z'
         WHERE target_kind = 'attachment' AND state = 'queued'"
    };
    exec(a, user, sql).await;
}

/// Ревью задачи 5, I-1: документ снова `pending` с прежними чанками (перенарезка при открытии
/// базы), пока он ждёт извлечения, его точки удаляются — reindex из кэша (страница — только
/// `done`) или удаление узла; повторное извлечение даёт ту же нарезку и всё равно ставит задание
/// точек: точки возвращаются.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn points_restored_after_pending_with_same_chunks() {
    if !have(MINILM) {
        return;
    }
    let q = TestQdrant::start("att-same-chunks");
    let a = api("att-same-chunks", with_vector(&q)).await;
    vector_ready(&a).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "same/n", "# N\n").await;
    upload(&a, &a.token, &node, "t.csv", &csv(&["альфа;бета гамма"])).await;
    let d = wait_doc(&a, user, &node, "t.csv", ExtractState::Done).await;
    let n = chunks(&a, user, d.id).await.len() as u64;
    until("точки", LIMIT, async || {
        att_points(&a, user, None).await == n && active_jobs(&a, user).await == 0
    })
    .await;
    let dbh = db(&a, user).await;

    // 1) перенарезка → reindex из кэша, пока документ `pending` → извлечение
    exec(
        &a,
        user,
        "UPDATE meta SET value = 'bogus' WHERE key = 'chunker_attachments'",
    )
    .await;
    assert_eq!(zam_store::rechunk_docs_if_stale(&dbh).await.unwrap(), 1);
    delay_attachment_jobs(&a, user, true).await;
    reindex(&a, false).await;
    assert_eq!(
        att_points(&a, user, None).await,
        0,
        "pending: reindex точки не вернул"
    );
    delay_attachment_jobs(&a, user, false).await;
    a.st.docs.notify();
    until(
        "точки после извлечения той же нарезки",
        LIMIT,
        async || att_points(&a, user, None).await == n && active_jobs(&a, user).await == 0,
    )
    .await;

    // 2) перенарезка → удаление узла и восстановление, пока документ `pending` → извлечение
    exec(
        &a,
        user,
        "UPDATE meta SET value = 'bogus' WHERE key = 'chunker_attachments'",
    )
    .await;
    assert_eq!(zam_store::rechunk_docs_if_stale(&dbh).await.unwrap(), 1);
    delay_attachment_jobs(&a, user, true).await;
    let r = a
        .t(Method::DELETE, &format!("/api/v1/nodes/{node}"), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    until("точки удалены", LIMIT, async || {
        att_points(&a, user, None).await == 0
    })
    .await;
    let r = a
        .t(Method::POST, &format!("/api/v1/nodes/{node}/restore"), None)
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    delay_attachment_jobs(&a, user, false).await;
    a.st.docs.notify();
    until(
        "точки после восстановления",
        LIMIT,
        async || {
            att_points(&a, user, None).await == n
                && active_jobs(&a, user).await == 0
                && docs(&a, user, &node).await[0].extract_state == ExtractState::Done
        },
    )
    .await;
    assert_eq!(chunks(&a, user, d.id).await.len() as u64, n);
    a.st.shutdown().await;
}

/// Ревью задачи 5, M-3 и M-4: путь установки сервера не виден токену — секция `docs`
/// `/index/status` только администратору, `extract_error` и `failed_items` — код без пути;
/// причина `parse_error` — код и область (часть), без имени сущности документа.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failure_reasons_without_paths_or_document_text() {
    let bogus = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("секрет-путь")
        .join("pdfium.dll");
    let a = api("att-reasons", move |c| c.docs.pdfium_dylib = Some(bogus)).await;
    let user = a.st.admin_id;
    let node = note_as(&a, &a.token, "knowledge", "r/n", "# N\n").await;
    let pdf = build(&[Page::default().line(72.0, 700.0, "hello")]);
    upload(&a, &a.token, &node, "x.pdf", &pdf).await;
    let ent = docx(&format!(
        r#"<?xml version="1.0"?><w:document {W}><w:body><w:p><w:r><w:t>&тайнаимени;</w:t></w:r></w:p></w:body></w:document>"#
    ));
    upload(&a, &a.token, &node, "ent.docx", &ent).await;
    let p = wait_doc(&a, user, &node, "x.pdf", ExtractState::Failed).await;
    let e = wait_doc(&a, user, &node, "ent.docx", ExtractState::Failed).await;
    assert_eq!(p.extract_error.as_deref(), Some("pdfium_unavailable"));
    assert_eq!(
        e.extract_error.as_deref(),
        Some("parse_error: xml (word/document.xml)")
    );
    // токен: секции `docs` нет, путей нет нигде
    let s = a.t(Method::GET, "/api/v1/index/status", None).await;
    assert_eq!(s.status, StatusCode::OK);
    let text = s.text();
    assert!(s.json()["docs"].is_null(), "{}", s.json()["docs"]);
    assert!(
        !text.contains("секрет-путь") && !text.contains("тайнаимени"),
        "{text}"
    );
    let l = a
        .t(
            Method::GET,
            &format!("/api/v1/nodes/{node}/attachments"),
            None,
        )
        .await;
    assert!(!l.text().contains("секрет-путь"), "{}", l.text());
    // администратор: причина pdfium с путём — в `docs.pdfium_error`
    let s = status(&a).await;
    assert!(
        s["docs"]["pdfium_error"]
            .as_str()
            .is_some_and(|e| e.contains("секрет-путь")),
        "{}",
        s["docs"]
    );
    let items = s["failed_items"].as_array().unwrap();
    assert!(
        items.iter().all(|i| !i.to_string().contains("секрет-путь")),
        "{items:?}"
    );
    a.st.shutdown().await;
}

/// Ревью задачи 5, M-5: падающий файл в N заметках разбирается один раз (неудача `parse_error`
/// кэшируется по sha и версии извлечения); у каждого документа своя строка `failed_items`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failing_file_parsed_once_for_many_attachments() {
    let a = api("att-fail-once", |_| {}).await;
    let user = a.st.admin_id;
    let bad = docx(&format!(
        r#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY e "x">]><w:document {W}><w:body/></w:document>"#
    ));
    let mut nodes = Vec::new();
    for i in 0..4 {
        let node = note_as(&a, &a.token, "knowledge", &format!("f/n{i}"), "# N\n").await;
        upload(&a, &a.token, &node, "bad.docx", &bad).await;
        nodes.push(node);
    }
    for node in &nodes {
        let d = wait_doc(&a, user, node, "bad.docx", ExtractState::Failed).await;
        assert_eq!(
            d.extract_error.as_deref(),
            Some("parse_error: xml (word/document.xml)")
        );
    }
    assert_eq!(
        a.st.docs.extracted(),
        1,
        "разбор один, остальные — из кэша неудачи"
    );
    let s = status(&a).await;
    let failed = s["failed_items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["reason"] == "parse_error")
        .count();
    assert_eq!(failed, 4, "{}", s["failed_items"]);
    a.st.shutdown().await;
}

/// Ревью задачи 5, раунд 2 (m-1): документ, блоб которого уже разбирается, не занимает слот
/// разбора в ожидании: при единственном слоте и захваченном блобе одного пользователя
/// маленький файл другого пользователя извлекается сразу.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_blob_does_not_hold_parse_slot() {
    let a = api("att-busy-blob", |c| c.docs.workers = 1).await;
    let alice = a.st.admin_id;
    let (bob, bob_token) = a.new_user("bob").await;
    let bob: Id = bob.parse().unwrap();
    let data = csv(&["Альфа;занятый блоб"]);
    let sha = {
        use sha2::Digest as _;
        sha2::Sha256::digest(&data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let hold = a.st.docs.hold_blob(alice, &sha).expect("блоб свободен");
    let na = note_as(&a, &a.token, "knowledge", "busy/a", "# A\n").await;
    upload(&a, &a.token, &na, "a.csv", &data).await;
    // задание Алисы выдано и отложено (блоб занят), слот свободен
    tokio::time::sleep(Duration::from_millis(500)).await;
    let nb = note_as(&a, &bob_token, "knowledge", "busy/b", "# B\n").await;
    upload(&a, &bob_token, &nb, "b.csv", &csv(&["Бета;малый файл"])).await;
    wait_doc(&a, bob, &nb, "b.csv", ExtractState::Done).await;
    assert_eq!(
        docs(&a, alice, &na).await[0].extract_state,
        ExtractState::Pending,
        "блоб Алисы занят — документ ждёт в очереди"
    );
    assert_eq!(a.st.docs.status().running, 0, "слот не занят ожиданием");
    drop(hold);
    a.st.docs.notify();
    wait_doc(&a, alice, &na, "a.csv", ExtractState::Done).await;
    a.st.shutdown().await;
}

// ---- M8.10 §5.1–§5.2: срок разбора ----

/// Значение `meta.docs_timeout_ms` базы пользователя (нет — пусто).
async fn docs_timeout_key(a: &Api, user: Id) -> String {
    db(a, user)
        .await
        .read(|c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT value FROM meta WHERE key = 'docs_timeout_ms'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default())
        })
        .await
        .unwrap()
}

/// Ждёт итога `want` документа `file`, запоминая все увиденные по пути состояния.
async fn states_until(
    a: &Api,
    user: Id,
    node: &str,
    file: &str,
    want: ExtractState,
) -> (AttachmentDoc, Vec<ExtractState>) {
    let mut seen = Vec::new();
    let t = std::time::Instant::now();
    loop {
        let d = docs(a, user, node)
            .await
            .into_iter()
            .find(|d| d.filename == file)
            .unwrap();
        if seen.last() != Some(&d.extract_state) {
            seen.push(d.extract_state);
        }
        if d.extract_state == want {
            return (d, seen);
        }
        assert!(
            t.elapsed() < LIMIT,
            "{file}: не дождались {want:?}, были {seen:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// M8.10 §5.1: сервер перезапущен с большим `[docs] timeout_ms` — документ, упавший по сроку,
/// и разобранный не полностью по сроку разбираются заново сами, без reindex; новый срок записан
/// в базе. Частичный — разбором (кэша у него нет), упавший — из кэша блоба.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reparse_after_restart_with_bigger_timeout() {
    let mut c = common::cfg_in(common::tmp("att-timeout-raise"));
    c.docs.timeout_ms = 60_000;
    let a = api_with(c.clone()).await;
    let user = a.st.admin_id;
    // первый запуск записал свой срок (ключа не было — подъём с 0, ставить нечего)
    until("срок записан", LIMIT, async || {
        docs_timeout_key(&a, user).await == "60000"
    })
    .await;
    let node = note_as(&a, &a.token, "knowledge", "срок/n", "# N\n").await;
    let rows: Vec<String> = (0..5000).map(|i| format!("Т{i};строка {i}")).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    // частичный по сроку: мягкий срок 0
    a.st.docs.pool().set_soft_ms(Some(0));
    upload(&a, &a.token, &node, "part.csv", &csv(&rows)).await;
    let part = wait_doc(&a, user, &node, "part.csv", ExtractState::Done).await;
    assert!(part.extract_partial, "{part:?}");
    assert_eq!(
        fts(&a, user, part.id, "Т4999").await,
        0,
        "хвост не извлечён"
    );
    a.st.docs.pool().set_soft_ms(None);
    // упавший по сроку: извлечён, затем помечен `failed: parse_timeout` (как после трёх попыток)
    upload(&a, &a.token, &node, "slow.csv", &csv(&["Медленный;кварц"])).await;
    let slow = wait_doc(&a, user, &node, "slow.csv", ExtractState::Done).await;
    exec(
        &a,
        user,
        &format!(
            "UPDATE attachment_docs SET extract_state = 'failed', extract_error = 'parse_timeout'
             WHERE id = '{}';
             DELETE FROM chunks WHERE attachment_id = '{}';",
            slow.id, slow.id
        ),
    )
    .await;
    a.st.shutdown().await;
    drop(a);

    c.docs.timeout_ms = 600_000;
    let b = api_with(c).await;
    until(
        "переразобраны после подъёма срока",
        LIMIT,
        async || {
            let d = docs(&b, user, &node).await;
            d.iter()
                .all(|d| d.extract_state == ExtractState::Done && !d.extract_partial)
                && fts(&b, user, part.id, "Т4999").await == 1
                && fts(&b, user, slow.id, "кварц").await == 1
        },
    )
    .await;
    assert_eq!(docs_timeout_key(&b, user).await, "600000");
    assert_eq!(
        b.st.docs.extracted(),
        1,
        "частичный — разбором, упавший — из кэша"
    );
    assert!(
        docs(&b, user, &node)
            .await
            .iter()
            .all(|d| d.extract_error.is_none())
    );
    b.st.shutdown().await;
}

/// M8.10 §5.2: срок 2 с, процесс стоит 2,5 с перед разбором — первая попытка (срок ×1 = 2 с)
/// убита сроком, документ не уходит в `failed`, а ждёт повтора; вторая (×2 = 4 с) успевает —
/// `done` без причины. Два разбора, два процесса (первый убит), неудач в `/index/status` нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timeout_retry_x1_x2_then_done() {
    let a = api("att-timeout-x2", |c| {
        c.docs.timeout_ms = 2000;
        c.docs.workers = 1;
    })
    .await;
    let user = a.st.admin_id;
    let pool = a.st.docs.pool();
    pool.set_extract_stall_ms(Some(2500));
    let node = note_as(&a, &a.token, "knowledge", "x2/n", "# N\n").await;
    let t = std::time::Instant::now();
    upload(&a, &a.token, &node, "x2.csv", &csv(&["Повтор;галактика"])).await;
    let (d, seen) = states_until(&a, user, &node, "x2.csv", ExtractState::Done).await;
    pool.set_extract_stall_ms(None);
    assert!(!seen.contains(&ExtractState::Failed), "{seen:?}");
    assert_eq!(d.extract_error, None);
    assert_eq!(a.st.docs.extracted(), 2, "две попытки разбора");
    assert_eq!(pool.spawned(), 2, "процесс первой попытки убит сроком");
    // ×1 (2 с) + отсрочка 2 с + ×2 (стоит 2,5 с) — не меньше 6,5 с
    assert!(
        t.elapsed() >= Duration::from_millis(6500),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(fts(&a, user, d.id, "галактика").await, 1);
    let s = status(&a).await;
    assert!(
        !s["failed_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["attachment_id"] == d.id.to_string()),
        "{s}"
    );
    a.st.shutdown().await;
}

/// M8.10 §5.2: срок 1 с, процесс стоит 4,5 с — все три попытки (×1 = 1 с, ×2 = 2 с, ×4 = 4 с)
/// кончаются сроком; итог — `failed: parse_timeout` после третьей, четвёртой нет. Сроки
/// растут: три попытки и две отсрочки (2 с, 4 с) — не меньше 13 с (с одним сроком было бы 9 с).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn timeout_three_attempts_failed() {
    let a = api("att-timeout-x4", |c| {
        c.docs.timeout_ms = 1000;
        c.docs.workers = 1;
    })
    .await;
    let user = a.st.admin_id;
    let pool = a.st.docs.pool();
    pool.set_extract_stall_ms(Some(4500));
    let node = note_as(&a, &a.token, "knowledge", "x4/n", "# N\n").await;
    let t = std::time::Instant::now();
    upload(&a, &a.token, &node, "x4.csv", &csv(&["Срок;туманность"])).await;
    let (d, seen) = states_until(&a, user, &node, "x4.csv", ExtractState::Failed).await;
    let took = t.elapsed();
    pool.set_extract_stall_ms(None);
    assert_eq!(seen, vec![ExtractState::Pending, ExtractState::Failed]);
    assert_eq!(d.extract_error.as_deref(), Some("parse_timeout"));
    assert_eq!(a.st.docs.extracted(), 3, "три попытки");
    assert_eq!(pool.spawned(), 3, "каждая попытка убита сроком");
    assert!(took >= Duration::from_secs(12), "сроки не росли: {took:?}");
    // четвёртой попытки нет: задание закрыто неудачей
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(a.st.docs.extracted(), 3);
    assert_eq!(active_jobs(&a, user).await, 0);
    let s = status(&a).await;
    assert!(
        s["failed_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["attachment_id"] == d.id.to_string() && i["reason"] == "parse_timeout"),
        "{s}"
    );
    a.st.shutdown().await;
}
