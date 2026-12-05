//! `zam docs import` через бинарник (M8.9, волна правок стыков, W4): ожидание ответа `preview` —
//! по числу файлов (`файлов × [docs] timeout_ms сервера + запас`), а не 60 с профиля команд.
//! Сервер — заглушка, отвечающая на `preview` с задержкой; сроки укорочены тестовой точкой
//! отладочной сборки `ZAM_TEST_DOCS_WAIT_UNIT_MS` (минута ожидания → столько мс).
mod common;

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

/// Минута ожидания клиента в тесте, мс: срок разбора файла (10 мин) — 3 с, запас (1 мин) —
/// 0,3 с. Один файл ждётся 3,3 с, два — 6,3 с.
const UNIT_MS: &str = "300";
/// Задержка ответа `preview` заглушки: дольше ожидания одного файла (3,3 с) и запаса «минуты
/// профиля» (0,3 с), короче ожидания двух файлов (6,3 с).
const PREVIEW_DELAY: Duration = Duration::from_millis(4500);

/// `zam docs import <файлы> --to knowledge:docs` с адресом заглушки `url` в песочнице `name`.
fn import(name: &str, url: &str, files: &[&str]) -> std::process::Output {
    let dir = common::sandbox("cli-docs-import", name);
    let home = dir.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    for f in files {
        std::fs::write(dir.join(f), "текст документа").unwrap();
    }
    let mut c = common::zam_cmd();
    c.env("ZAM_URL", url)
        .env("ZAM_TOKEN", "zam_test_token")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("ZAM_TEST_DOCS_WAIT_UNIT_MS", UNIT_MS)
        .current_dir(&dir)
        .args(["docs", "import"])
        .args(files)
        .args(["--to", "knowledge:docs"]);
    c.output().unwrap()
}

/// Заглушка: `preview` — через [`PREVIEW_DELAY`], все файлы прошли анализ; `commit` — сразу,
/// заметка на файл.
fn stub() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, path: &str, _: usize, b: &Value| {
        if path.ends_with("/docs/import/preview") {
            let files = r#"{"token":"t","files":[
                {"i":0,"name":"a.txt","ok":true},{"i":1,"name":"b.txt","ok":true}]}"#;
            (200, files.to_string(), PREVIEW_DELAY)
        } else if path.ends_with("/docs/import/commit") {
            let created: Vec<String> = b["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|it| format!(r#"{{"id":"N{}","path":"docs/{}"}}"#, it["i"], it["i"]))
                .collect();
            (
                200,
                format!(r#"{{"created":[{}],"errors":[]}}"#, created.join(",")),
                Duration::ZERO,
            )
        } else {
            (404, r#"{"status":404}"#.to_string(), Duration::ZERO)
        }
    }))
}

/// Два файла: ответ `preview` через 4,5 с — дольше минуты профиля в масштабе теста, но в
/// ожидании двух файлов (6,3 с) — импорт проходит. Один файл с той же задержкой — ожидание 3,3 с
/// вышло, код ошибки сети и без `commit`.
#[test]
fn preview_wait_scales_with_files() {
    let (url, seen) = stub();
    let o = import("two", &url, &["a.txt", "b.txt"]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{o:?}");
    assert!(
        out.contains("создано: n:N0 docs/0") && out.contains("создано: n:N1 docs/1"),
        "{out}"
    );
    let paths: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(_, p, _)| p.clone())
        .collect();
    assert!(paths.iter().any(|p| p.ends_with("/commit")), "{paths:?}");

    let (url, seen) = stub();
    let o = import("one", &url, &["a.txt"]);
    assert!(!o.status.success(), "{o:?}");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.trim().is_empty(), "{o:?}");
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p, _)| p.ends_with("/commit")),
        "без ответа preview commit не идёт"
    );
}
