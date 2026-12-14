//! `zam docs import` через бинарник (M8.9, волна правок стыков, W4): ожидание ответа `preview` —
//! по числу файлов (`файлов × [docs] timeout_ms сервера + запас`), а не 60 с профиля команд.
//! Сервер — заглушка, отвечающая на `preview` с задержкой; сроки укорочены тестовой точкой
//! отладочной сборки `ZAM_TEST_DOCS_WAIT_UNIT_MS` (минута ожидания → столько мс). Release её не
//! читает (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12): тест на ней в release пропускается (`ignore`,
//! решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z).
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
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

/// `zam docs retry <args>` с адресом заглушки `url` в песочнице `name`.
fn retry_cmd(name: &str, url: &str, args: &[&str]) -> std::process::Output {
    let dir = common::sandbox("cli-docs-retry", name);
    let home = dir.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut c = common::zam_cmd();
    c.env("ZAM_URL", url)
        .env("ZAM_TOKEN", "zam_test_token")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .current_dir(&dir)
        .args(["docs", "retry"])
        .args(args);
    c.output().unwrap()
}

/// M8.10 §5.3: `zam docs retry` — `POST /spaces/{space}/attachments/retry`: без id — пустое
/// тело `{}` в Knowledge (нет `solution.toml`), с id и `--space` — `ids` как даны; печать —
/// итог по причинам и пропущенные с пояснением; `--json` — ответ сервера как есть.
#[test]
fn docs_retry_prints_and_json() {
    const REPORT: &str = r#"{"queued":3,"by_reason":{"parse_timeout":2,"parse_crash":0,
        "parse_oom":0,"blob_missing":0,"partial":1,"parse_error":0,"unsupported":0},
        "skipped":[{"id":"01M8AAAAAAAAAAAAAAAAAAAAAA","reason":"too_large"}]}"#;
    let (url, seen) = common::stub_with(Arc::new(|m: &str, p: &str, _: usize| {
        if m == "POST" && p.ends_with("/attachments/retry") {
            (200, REPORT, Duration::ZERO)
        } else {
            (404, r#"{"status":404}"#, Duration::ZERO)
        }
    }));
    let o = retry_cmd("text", &url, &[]);
    assert!(o.status.success(), "{o:?}");
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        out,
        "снова в очереди: 3 (не уложились в срок: 2, разобраны не полностью: 1)\n\
         пропущен: d:01M8AAAAAAAAAAAAAAAAAAAAAA — файл больше предела разбора — повтор не \
         поможет\n"
    );
    {
        let seen = seen.lock().unwrap();
        let (m, p, b) = seen.last().unwrap();
        assert_eq!(
            (m.as_str(), p.as_str()),
            ("POST", "/api/v1/spaces/knowledge/attachments/retry")
        );
        assert_eq!(b, &serde_json::json!({}));
    }
    let ids = ["d:01M8BBBBBBBBBBBBBBBBBBBBBB", "01M8CCCCCCCCCCCCCCCCCCCCCC"];
    let o = retry_cmd(
        "json",
        &url,
        &[
            ids[0],
            ids[1],
            "--space",
            "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e94",
            "--json",
        ],
    );
    assert!(o.status.success(), "{o:?}");
    let j: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(j, serde_json::from_str::<Value>(REPORT).unwrap());
    {
        let seen = seen.lock().unwrap();
        let (_, p, b) = seen.last().unwrap();
        assert_eq!(
            p,
            "/api/v1/spaces/0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e94/attachments/retry"
        );
        assert_eq!(b, &serde_json::json!({"ids": ids}));
    }
    let o = retry_cmd("ocr", &url, &["--ocr"]);
    assert!(o.status.success(), "{o:?}");
    let seen = seen.lock().unwrap();
    let (_, _, b) = seen.last().unwrap();
    assert_eq!(b, &serde_json::json!({"ocr": true}));
}

/// Сервер до 0.0.35 (маршрута нет — 404, в `/health.features` нет `docs_retry`): код 1 и
/// подсказка обновить `zam-server`.
#[test]
fn docs_retry_old_server_exit_1() {
    let (url, _) = common::stub_with(Arc::new(|_: &str, p: &str, _: usize| {
        if p == "/api/v1/health" {
            (
                200,
                r#"{"status":"ok","version":"0.0.34-m8.9.1","features":["m6","docs_import"]}"#,
                Duration::ZERO,
            )
        } else {
            (
                404,
                r#"{"type":"about:blank","title":"Not Found","status":404}"#,
                Duration::ZERO,
            )
        }
    }));
    let o = retry_cmd("old", &url, &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("обновите zam-server"), "{err}");
    assert!(o.stdout.is_empty(), "{o:?}");
}

/// `zam recognize list|status|cancel|retry` используют REST заданий и печатают ход по страницам.
#[test]
fn recognize_job_commands() {
    const JOB: &str = r#"{"id":"J1","filename":"scan.pdf","state":"running","pages_done":2,"pages_total":5,"reason":null}"#;
    let (url, seen) = common::stub_body(Arc::new(|m: &str, p: &str, _: usize, _: &Value| {
        let body = if m == "GET" && p.ends_with("/recognize") {
            format!("{{\"jobs\":[{JOB}]}}")
        } else if p.ends_with("/retry") {
            r#"{"id":"J1","filename":"scan.pdf","state":"queued","pages_done":0,"pages_total":0}"#
                .into()
        } else if p.ends_with("/J1") {
            JOB.into()
        } else {
            return (404, r#"{"status":404}"#.into(), Duration::ZERO);
        };
        (200, body, Duration::ZERO)
    }));
    for (name, args, want) in [
        (
            "list",
            &["list"][..],
            "J1  running  scan.pdf, страницы 2/5\n",
        ),
        (
            "status",
            &["status", "J1"][..],
            "J1  running  scan.pdf, страницы 2/5\n",
        ),
        (
            "cancel",
            &["cancel", "J1"][..],
            "J1  running  scan.pdf, страницы 2/5\n",
        ),
        ("retry", &["retry", "J1"][..], "J1  queued  scan.pdf\n"),
    ] {
        let dir = common::sandbox("cli-recognize", name);
        let home = dir.parent().unwrap().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let o = common::zam_cmd()
            .env("ZAM_URL", &url)
            .env("ZAM_TOKEN", "zam_test_token")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .current_dir(&dir)
            .arg("recognize")
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{name}: {o:?}");
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{name}");
    }
    let calls = seen.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|(m, p, _)| m == "DELETE" && p.ends_with("/recognize/J1"))
    );
    assert!(
        calls
            .iter()
            .any(|(m, p, _)| m == "POST" && p.ends_with("/recognize/J1/retry"))
    );
}
