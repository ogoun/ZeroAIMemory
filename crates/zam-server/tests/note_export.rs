//! Экспорт заметки в файл (M8.6 §4, §5; признак `note_export`): `GET /nodes/{id}/export`,
//! `/nodes/by-path/export`, синоним `/notes/{id}/export`; Markdown — байты ревизии как сохранены,
//! PDF — `%PDF`, заголовок в метаданных, текст (если есть pdfium из `cargo xtask fetch-deps`);
//! имя файла по RFC 8187; маска секретов агенту; 400/403/404/413.
mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::api::{Api, api, enc, id, problem};
use common::attach::upload;
use serde_json::json;

const NOTE: &str = "---\r\ntags: [экспорт, pdf]\r\ndescription: Проверка выгрузки\r\n---\r\n\
# План работ\r\n\r\nАбзац с **жирным** и `кодом`.\r\n\r\n- пункт один\r\n- пункт два\r\n";

/// PNG 2×2 (RGB).
const PNG_2X2: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xFD, 0xD4, 0x9A,
    0x73, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xCF, 0xC0, 0xC0,
    0xF0, 0x1F, 0x8C, 0x80, 0x18, 0x00, 0x1D, 0xF0, 0x03, 0xFD, 0xAE, 0x3F, 0xE2, 0x38, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// RFC 8187: `attr-char` как есть, остальное — `%XX` байтов UTF-8.
fn rfc8187(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

async fn get(a: &Api, uri: &str) -> common::api::Resp {
    a.t(Method::GET, uri, None).await
}

#[tokio::test]
async fn md_export_is_stored_text_with_attachment_name() {
    let a = api("export-md", |_| {}).await;
    assert!(
        get(&a, "/api/v1/health").await.json()["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "note_export")
    );
    let n = a.note("knowledge", "Проекты/План: этап 1", NOTE).await;
    let nid = id(&n);
    let want_cd = format!(
        "attachment; filename*=UTF-8''{}",
        rfc8187("План_ этап 1.md")
    );
    assert!(
        want_cd.contains("%D0%9F%D0%BB%D0%B0%D0%BD_%20"),
        "{want_cd}"
    );
    for uri in [
        format!("/api/v1/nodes/{nid}/export?format=md"),
        format!("/api/v1/notes/{nid}/export?format=md"),
        format!(
            "/api/v1/nodes/by-path/export?space=knowledge&path={}&format=md",
            enc("Проекты/План: этап 1")
        ),
    ] {
        let r = get(&a, &uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.text());
        assert_eq!(&r.body[..], NOTE.as_bytes(), "{uri}");
        assert_eq!(r.header("content-type"), "text/markdown; charset=utf-8");
        assert_eq!(r.header("content-disposition"), want_cd, "{uri}");
        assert_eq!(r.header("cache-control"), "no-store");
        assert_eq!(r.header("x-content-type-options"), "nosniff");
        assert_eq!(r.header("etag"), "\"1\"");
    }
    // человек в WebUI — тот же исходник
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/nodes/{nid}/export?format=md"),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(&r.body[..], NOTE.as_bytes());
}

#[tokio::test]
async fn md_export_masks_secret_for_agent_only() {
    let a = api("export-secret", |_| {}).await;
    let pw = ["S3c", "ret", "7x"].concat();
    let text = format!("# Доступ\n\nПодключение: `mysql -uroot -p{pw} prod`.\n");
    let nid = id(&a.note("knowledge", "ops/доступ", &text).await);
    let uri = format!("/api/v1/nodes/{nid}/export?format=md");
    let agent = get(&a, &uri).await;
    assert_eq!(agent.status, StatusCode::OK, "{}", agent.text());
    assert!(!agent.text().contains(&pw), "{}", agent.text());
    assert!(agent.text().contains("‹secret›"), "{}", agent.text());
    let human = a.adm(Method::GET, &uri, None, None).await;
    assert_eq!(human.text(), text);
    // PDF агенту — тоже без значения (текст до сборки — с маской)
    let pdf = get(&a, &format!("/api/v1/nodes/{nid}/export?format=pdf")).await;
    assert_eq!(pdf.status, StatusCode::OK, "{}", pdf.text());
    assert!(!contains(&pdf.body, pw.as_bytes()));
}

#[tokio::test]
async fn pdf_export_has_title_text_and_image() {
    let a = api("export-pdf", |_| {}).await;
    let n = a.note("knowledge", "Отчёты/План работ", NOTE).await;
    let nid = id(&n);
    let up = upload(&a, &a.token, &nid, "схема.png", PNG_2X2).await;
    let link = up["link"].as_str().unwrap().to_string();
    let text = format!(
        "{NOTE}\r\n| Колонка | Число |\r\n|---|---:|\r\n| ёж | 1 000 |\r\n\r\n\
         ```rust\r\nfn main() {{}}\r\n```\r\n\r\n![Схема]({link})\r\n"
    );
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/nodes/{nid}"),
            Some(json!({ "content": text })),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let started = Instant::now();
    let r = get(&a, &format!("/api/v1/nodes/{nid}/export?format=pdf")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(r.header("content-type"), "application/pdf");
    assert_eq!(
        r.header("content-disposition"),
        format!("attachment; filename*=UTF-8''{}", rfc8187("План работ.pdf"))
    );
    let pdf = &r.body[..];
    assert!(pdf.starts_with(b"%PDF-"), "{:?}", &pdf[..pdf.len().min(16)]);
    // заголовок: XMP (UTF-8) и /Title (UTF-16BE)
    assert!(contains(pdf, "План работ".as_bytes()));
    let hex: String = "План работ"
        .encode_utf16()
        .map(|u| format!("{u:04X}"))
        .collect();
    assert!(contains(pdf, format!("/Title<FEFF{hex}>").as_bytes()));
    // картинка встроена (поток XObject Image)
    assert!(contains(pdf, b"/Subtype/Image") || contains(pdf, b"/Subtype /Image"));

    // текст выделяется и ищется: извлечение pdfium (если есть)
    if let Some(lib) = common::attach::pdfium() {
        let lib = zam_docs::pdf::bind(&lib).unwrap();
        let ex = zam_docs::pdf::extract_pdf(
            &lib,
            pdf,
            &zam_docs::Limits::default(),
            Instant::now() + Duration::from_secs(30),
        )
        .unwrap();
        // пробелы и переводы строк — как разложил pdfium (лексемы подсветки кода — отдельными
        // кусками): сравнение по словам
        let all: String = ex
            .units
            .iter()
            .map(|u| u.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let all = all.split_whitespace().collect::<Vec<_>>().join(" ");
        for want in ["План работ", "Абзац с жирным", "пункт два", "ёж", "fn main"]
        {
            assert!(all.contains(want), "нет «{want}» в тексте PDF: {all}");
        }
    }
}

#[tokio::test]
async fn export_errors() {
    let a = api("export-errors", |_| {}).await;
    let nid = id(&a.note("knowledge", "Папка/Заметка", "# Заметка\n").await);
    let base = format!("/api/v1/nodes/{nid}/export");
    for q in [
        "",
        "?format=docx",
        "?format=PDF",
        "?format=md&x=1",
        "?format=md&space=knowledge",
    ] {
        let r = get(&a, &format!("{base}{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}: {}", r.text());
    }
    let r = get(&a, "/api/v1/nodes/by-path/export?space=knowledge&format=md").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    // нет узла, папка, корзина
    let missing = format!("/api/v1/nodes/{}/export?format=md", zam_core::Id::new());
    assert_eq!(get(&a, &missing).await.status, StatusCode::NOT_FOUND);
    let r = get(
        &a,
        &format!(
            "/api/v1/nodes/by-path/export?space=knowledge&path={}&format=md",
            enc("Нет/такой")
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let folder = get(
        &a,
        &format!(
            "/api/v1/nodes/by-path?space=knowledge&path={}",
            enc("Папка")
        ),
    )
    .await
    .json();
    let fid = folder["node"]["id"].as_str().unwrap();
    let r = get(&a, &format!("/api/v1/nodes/{fid}/export?format=pdf")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    // Human по токену не виден — 404, как чтение
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space":"human","path":"дневник","kind":"note","content":"тайна"})),
            None,
        )
        .await;
    let hid = id(&r.json());
    let r = get(&a, &format!("/api/v1/nodes/{hid}/export?format=md")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(!r.text().contains("тайна"));
    // токен с областью без Knowledge — 403
    let guid = "a3c2a8e0-6f1d-4c5e-9a7b-1d2e3f405162";
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"id": guid, "name": "Проект"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{}/tokens", a.admin_id()),
            Some(json!({"name": "узкий", "scope": {"solutions": [guid], "knowledge": false}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let narrow = r.json()["plaintext"].as_str().unwrap().to_string();
    for f in ["md", "pdf"] {
        let r = a
            .tok(&narrow, Method::GET, &format!("{base}?format={f}"), None)
            .await;
        problem(&r, StatusCode::FORBIDDEN, "token-scope");
    }
    // в корзине — 404
    let r = a
        .t(Method::DELETE, &format!("/api/v1/nodes/{nid}"), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    assert_eq!(
        get(&a, &format!("{base}?format=md")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn pdf_limits_size_and_busy() {
    let a = api("export-limits", |c| {
        c.limits.note_max_bytes = 3 * 1024 * 1024;
    })
    .await;
    // больше 1 МиБ — 413 для PDF, Markdown — без предела
    let big = format!("# Большая\n\n{}\n", "слово ".repeat(200_000));
    let nid = id(&a.note("knowledge", "Большая", &big).await);
    let r = get(&a, &format!("/api/v1/nodes/{nid}/export?format=pdf")).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
    let r = get(&a, &format!("/api/v1/nodes/{nid}/export?format=md")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body.len(), big.len());
    // слот занят — 503 с Retry-After
    let small = id(&a.note("knowledge", "Малая", "# Малая\n").await);
    let held = a.st.pdf_slots.clone().try_acquire_owned().unwrap();
    let r = get(&a, &format!("/api/v1/nodes/{small}/export?format=pdf")).await;
    problem(&r, StatusCode::SERVICE_UNAVAILABLE, "busy");
    assert_eq!(r.header("retry-after"), "5");
    drop(held);
    let r = get(&a, &format!("/api/v1/nodes/{small}/export?format=pdf")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}
