//! Импорт документов в заметки (M8.6 §4): анализ пакета → запись, вложение исходника, конфликт
//! имени, просроченный и чужой токен, 403 без права записи, отказы с причинами, PDF.
//!
//! Документы собираются в тесте кодом (zip/XML, писатель PDF `zam_docs::test_pdf`). PDF — с
//! pdfium из `cargo xtask fetch-deps`; без него шаг PDF пропускается с сообщением, как в
//! соседних тестах вложений.
mod common;

use std::io::Write as _;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, api, enc, ok, problem};
use serde_json::{Value, json};
use zam_docs::test_pdf::{Line, Page, build, pdfium_path};

const BOUNDARY: &str = "zam-doc-import-7d1f";

/// Тело multipart из файлов (имя, байты), поле `file` повторяется.
fn multipart(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, data) in files {
        b.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        b.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    b
}

async fn preview_as(a: &Api, token: &str, space: &str, files: &[(&str, Vec<u8>)]) -> Resp {
    let r = Request::post(format!("/api/v1/spaces/{space}/docs/import/preview"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(multipart(files)))
        .unwrap();
    a.send(r).await
}

async fn preview(a: &Api, files: &[(&str, Vec<u8>)]) -> Value {
    let r = preview_as(a, &a.token, "knowledge", files).await;
    ok(&r, StatusCode::OK);
    r.json()
}

async fn commit_as(a: &Api, token: &str, space: &str, body: Value) -> Resp {
    a.tok(
        token,
        Method::POST,
        &format!("/api/v1/spaces/{space}/docs/import/commit"),
        Some(body),
    )
    .await
}

async fn read_note(a: &Api, path: &str) -> Value {
    let r = a
        .t(
            Method::GET,
            &format!(
                "/api/v1/nodes/by-path?space=knowledge&path={}&format=json",
                enc(path)
            ),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// DOCX с заголовком в свойствах и заголовком 1, абзацем и таблицей.
fn docx() -> Vec<u8> {
    let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let pkg = "http://schemas.openxmlformats.org/package/2006/relationships";
    let doc = format!(
        r#"<w:document {w}><w:body><w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:t>Итоги</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Выручка выросла </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>вдвое</w:t></w:r><w:r><w:t>.</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Год</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Сумма</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>2025</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#
    );
    zip_of(&[
        (
            "[Content_Types].xml",
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            format!(r#"<Relationships xmlns="{pkg}"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="{pkg}/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#).as_bytes(),
        ),
        ("word/document.xml", doc.as_bytes()),
        (
            "word/_rels/document.xml.rels",
            format!(r#"<Relationships xmlns="{pkg}"><Relationship Id="rId1" Type="{rel}/styles" Target="styles.xml"/></Relationships>"#).as_bytes(),
        ),
        (
            "word/styles.xml",
            format!(r#"<w:styles {w}><w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/></w:style></w:styles>"#).as_bytes(),
        ),
        (
            "docProps/core.xml",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Годовой отчёт</dc:title></cp:coreProperties>"#.as_bytes(),
        ),
    ])
}

fn png() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend((0..64u8).collect::<Vec<_>>());
    v
}

#[tokio::test]
async fn preview_then_commit_with_original_attached() {
    let a = api("doc-import-main", |_| {}).await;
    let files = vec![
        ("отчёт.docx", docx()),
        (
            "notes.txt",
            "Первая строка\n\nВторой абзац".as_bytes().to_vec(),
        ),
        ("photo.png", png()),
        ("data.csv", b"a;b\n1;2\n".to_vec()),
    ];
    let pv = preview(&a, &files).await;
    let token = pv["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 32);
    assert!(pv["expires_at"].as_str().unwrap().ends_with('Z'), "{pv}");
    let f = pv["files"].as_array().unwrap();
    assert_eq!(f.len(), 4);
    assert_eq!(f[0]["i"], 0);
    assert_eq!(f[0]["name"], "отчёт.docx");
    assert_eq!(f[0]["kind"], "docx");
    assert_eq!(f[0]["ok"], true);
    assert_eq!(f[0]["title"], "Годовой отчёт");
    assert_eq!(f[0]["title_source"], "document");
    assert!(
        f[0]["preview"]
            .as_str()
            .unwrap()
            .starts_with("# Годовой отчёт\n\n## Итоги")
    );
    assert!(f[0]["chars"].as_u64().unwrap() > 20);
    assert_eq!(f[0]["warnings"], json!([]));
    assert_eq!(f[1]["title"], "notes");
    assert_eq!(f[1]["title_source"], "filename");
    assert_eq!(f[2]["ok"], false);
    assert_eq!(f[2]["kind"], "image");
    assert_eq!(f[2]["reason_code"], "image");
    assert!(f[2]["reason"].as_str().unwrap().contains("OCR"), "{}", f[2]);
    assert!(f[2].get("title").is_none());
    // каталог анализа — во временном каталоге данных
    let dir = a.st.data_dir.root().join("tmp/import").join(&token);
    assert!(dir.join("meta.json").is_file());

    let r = commit_as(
        &a,
        &a.token,
        "knowledge",
        json!({
            "token": token,
            "folder": "/Импорт/",
            "attach_original": true,
            "items": [
                {"i": 0, "title": "Отчёт 2025/26"},
                {"i": 1},
                {"i": 2, "title": "картинка"},
                {"i": 3, "title": "Данные"},
            ],
        }),
    )
    .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    let created = j["created"].as_array().unwrap();
    assert_eq!(created.len(), 3, "{j}");
    assert_eq!(created[0]["i"], 0);
    assert_eq!(created[0]["path"], "Импорт/Отчёт 2025-26");
    assert_eq!(created[1]["path"], "Импорт/notes");
    assert_eq!(j["errors"].as_array().unwrap().len(), 1);
    assert_eq!(j["errors"][0]["i"], 2);
    assert!(j["errors"][0]["reason"].as_str().unwrap().contains("OCR"));
    assert!(!dir.exists(), "каталог анализа удалён после записи");

    // заметка: заголовок сменён, тело, ссылка на исходник в конце
    let n = read_note(&a, "Импорт/Отчёт 2025-26").await;
    let text = n["content"].as_str().unwrap();
    assert!(
        text.starts_with("# Отчёт 2025/26\n\n## Итоги\n\nВыручка выросла **вдвое**."),
        "{text}"
    );
    assert!(text.contains("| Год | Сумма |"), "{text}");
    let last = text.trim_end().lines().last().unwrap();
    assert!(
        last.starts_with("Исходный файл: [отчёт.docx](_attachments/")
            && last.ends_with("/отчёт.docx)"),
        "{last}"
    );
    // L0 — штатный авто-L0 (первый абзац)
    assert!(
        n["node"]["l0"]
            .as_str()
            .is_some_and(|l| l.contains("Выручка")),
        "{}",
        n["node"]
    );
    let id = created[0]["id"].as_str().unwrap();
    let att = a
        .t(
            Method::GET,
            &format!("/api/v1/nodes/{id}/attachments"),
            None,
        )
        .await;
    ok(&att, StatusCode::OK);
    let att = att.json();
    assert_eq!(att.as_array().unwrap().len(), 1, "{att}");
    assert_eq!(att[0]["filename"], "отчёт.docx");
    assert!(
        last.contains(att[0]["link"].as_str().unwrap()),
        "{last} / {att}"
    );
    // CSV — таблица, текст — абзацы
    let csv = read_note(&a, "Импорт/Данные").await;
    assert!(
        csv["content"]
            .as_str()
            .unwrap()
            .starts_with("# Данные\n\n| a | b |")
    );
    let txt = read_note(&a, "Импорт/notes").await;
    assert!(
        txt["content"]
            .as_str()
            .unwrap()
            .starts_with("# notes\n\nПервая строка\n\nВторой абзац")
    );

    // повтор того же токена — анализ уже записан
    let again = commit_as(
        &a,
        &a.token,
        "knowledge",
        json!({"token": pv["token"], "folder": "", "attach_original": false, "items": [{"i": 0}]}),
    )
    .await;
    problem(&again, StatusCode::NOT_FOUND, "import-expired");
    assert_eq!(
        again.json()["detail"],
        "анализ устарел — добавьте файлы снова"
    );
}

#[tokio::test]
async fn name_conflict_is_file_error_without_overwrite() {
    let a = api("doc-import-conflict", |_| {}).await;
    a.note("knowledge", "Папка/Заметка", "# Заметка\n\nстарый текст\n")
        .await;
    let pv = preview(
        &a,
        &[
            (
                "Заметка.md",
                "# Заметка\n\nновый текст\n".as_bytes().to_vec(),
            ),
            ("other.md", "# Заметка\n\nещё\n".as_bytes().to_vec()),
        ],
    )
    .await;
    assert_eq!(pv["files"][0]["title"], "Заметка");
    let r = commit_as(
        &a,
        &a.token,
        "knowledge",
        json!({
            "token": pv["token"],
            "folder": "Папка",
            "attach_original": false,
            "items": [{"i": 0}, {"i": 1, "title": "Заметка 2"}],
        }),
    )
    .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(
        j["errors"],
        json!([{"i": 0, "reason": "заметка с таким именем уже есть — измените заголовок"}])
    );
    assert_eq!(j["created"][0]["path"], "Папка/Заметка 2");
    // прежняя заметка не тронута; новая — Markdown как есть, без ссылки на исходник
    let old = read_note(&a, "Папка/Заметка").await;
    assert!(old["content"].as_str().unwrap().contains("старый текст"));
    let new = read_note(&a, "Папка/Заметка 2").await;
    let t = new["content"].as_str().unwrap();
    assert!(t.starts_with("# Заметка 2\n\nещё"), "{t}");
    assert!(!t.contains("Исходный файл"));
}

#[tokio::test]
async fn expired_foreign_and_unknown_tokens_are_404() {
    let a = api("doc-import-expired", |_| {}).await;
    let body = |token: &Value| json!({"token": token, "items": [{"i": 0}]});
    // неизвестный и негодный токены
    for t in [
        json!("0123456789abcdef0123456789abcdef"),
        json!("../../etc"),
    ] {
        let r = commit_as(&a, &a.token, "knowledge", body(&t)).await;
        problem(&r, StatusCode::NOT_FOUND, "import-expired");
    }
    // другое пространство того же пользователя — 404, а анализ остаётся у владельца
    let guid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11";
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": guid, "name": "S"})),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let pv = preview(&a, &[("a.txt", b"text".to_vec())]).await;
    let r = commit_as(&a, &a.token, guid, body(&pv["token"])).await;
    problem(&r, StatusCode::NOT_FOUND, "import-expired");
    // чужой пользователь — тоже
    let (_, bob) = a.new_user("bob").await;
    let r = commit_as(&a, &bob, "knowledge", body(&pv["token"])).await;
    problem(&r, StatusCode::NOT_FOUND, "import-expired");
    let r = commit_as(&a, &a.token, "knowledge", body(&pv["token"])).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["created"][0]["path"], "a");
    // истёкший срок
    let pv = preview(&a, &[("b.txt", b"text".to_vec())]).await;
    let token = pv["token"].as_str().unwrap();
    let meta =
        a.st.data_dir
            .root()
            .join("tmp/import")
            .join(token)
            .join("meta.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&meta).unwrap()).unwrap();
    m["expires"] = json!(1);
    std::fs::write(&meta, serde_json::to_vec(&m).unwrap()).unwrap();
    let r = commit_as(&a, &a.token, "knowledge", body(&pv["token"])).await;
    problem(&r, StatusCode::NOT_FOUND, "import-expired");
    assert!(!meta.parent().unwrap().exists(), "истёкший анализ убран");
}

#[tokio::test]
async fn write_access_required() {
    let a = api("doc-import-ro", |_| {}).await;
    let ro = a.issue(&a.admin_id(), "ro").await;
    let r = preview_as(&a, &ro, "knowledge", &[("a.txt", b"x".to_vec())]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let pv = preview(&a, &[("a.txt", b"x".to_vec())]).await;
    let r = commit_as(
        &a,
        &ro,
        "knowledge",
        json!({"token": pv["token"], "items": [{"i": 0}]}),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    // анализ не тронут отказом: владелец записывает
    let r = commit_as(
        &a,
        &a.token,
        "knowledge",
        json!({"token": pv["token"], "items": [{"i": 0}]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    // не multipart и без файлов — 400
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/docs/import/preview",
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = preview_as(&a, &a.token, "knowledge", &[]).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
}

#[tokio::test]
async fn limits_size_and_batch() {
    let a = api("doc-import-limits", |c| c.limits.blob_max_bytes = 1000).await;
    let mut files: Vec<(String, Vec<u8>)> = vec![("big.txt".into(), vec![b'x'; 2000])];
    for k in 0..50 {
        files.push((format!("f{k}.txt"), format!("файл {k}").into_bytes()));
    }
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
    let pv = preview(&a, &refs).await;
    let f = pv["files"].as_array().unwrap();
    assert_eq!(f.len(), 51);
    assert_eq!(f[0]["reason_code"], "too_large");
    assert!(
        f[0]["reason"]
            .as_str()
            .unwrap()
            .contains("предела вложения")
    );
    assert_eq!(f[0]["size"], 2000);
    assert!(f[1..50].iter().all(|x| x["ok"] == true));
    assert_eq!(f[50]["reason_code"], "batch");
    assert!(f[50]["reason"].as_str().unwrap().contains("50"));
}

#[tokio::test]
async fn pdf_preview_and_scan_refusal() {
    let Some(pdfium) = pdfium_path(env!("CARGO_MANIFEST_DIR")) else {
        assert!(
            std::env::var_os("ZAM_REQUIRE_ML").is_none(),
            "нет pdfium: cargo xtask fetch-deps"
        );
        eprintln!("pdfium не найден (cargo xtask fetch-deps) — PDF в тесте пропущен");
        return;
    };
    let a = api("doc-import-pdf", |c| c.docs.pdfium_dylib = Some(pdfium)).await;
    let mut page = Page::default();
    page.lines.push(Line {
        x: 72.0,
        y: 720.0,
        size: 22.0,
        text: "Quarterly Report".into(),
    });
    let page = page
        .line(72.0, 680.0, "Revenue grew and the first paragraph")
        .line(72.0, 666.0, "continues on the next line.");
    let pdf = build(&[page]);
    let scan = build(&[Page::default().image()]);
    let pv = preview(&a, &[("r.pdf", pdf), ("scan.pdf", scan)]).await;
    let f = &pv["files"];
    assert_eq!(f[0]["kind"], "pdf");
    assert_eq!(f[0]["ok"], true, "{}", f[0]);
    assert_eq!(f[0]["title"], "Quarterly Report");
    assert_eq!(
        f[0]["preview"],
        "# Quarterly Report\n\nRevenue grew and the first paragraph continues on the next line.\n"
    );
    assert_eq!(f[1]["ok"], false);
    assert_eq!(f[1]["kind"], "pdf");
    assert_eq!(f[1]["reason_code"], "scan");
    let r = commit_as(
        &a,
        &a.token,
        "knowledge",
        json!({"token": pv["token"], "folder": "Отчёты", "attach_original": true, "items": [{"i": 0}]}),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["created"][0]["path"], "Отчёты/Quarterly Report");
    let n = read_note(&a, "Отчёты/Quarterly Report").await;
    assert!(
        n["content"]
            .as_str()
            .unwrap()
            .contains("Исходный файл: [r.pdf](_attachments/")
    );
}
