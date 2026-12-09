//! `zam rules` (M7.3 §6.7 п. 2, задача 7): спонтанный кандидат в Rules из файла и список своих
//! кандидатов; сервер без признака `proposals` — код 1 с подсказкой обновить `zam-server`.
mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use zam_server::build;
use zam_server::config::ServerConfig;
use zam_store::Access;

fn tmp(name: &str) -> PathBuf {
    common::sandbox("cli-rules", name)
}

/// Сервер в фоновом потоке: пользователь с токеном `rw`; адрес и токен.
fn start(name: &str) -> (String, String) {
    let data = tmp(&format!("{name}-data"));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let cfg = ServerConfig {
                data_dir: data,
                ..common::server_defaults()
            };
            let (app, st, _) = build(cfg, Some("pw".into())).await.unwrap();
            let u = st.system.create_user("Анна", false).await.unwrap();
            let (_, t) = st.system.issue_token(u.id, "t", Access::Rw).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tx.send((url, t)).unwrap();
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    rx.recv().unwrap()
}

fn zam(url: &str, token: &str, cwd: &Path, args: &[&str]) -> Output {
    let mut c = common::zam_cmd();
    c.env("ZAM_URL", url)
        .env("ZAM_TOKEN", token)
        .env("ZAM_SESSION", "cli-rules-session")
        .env("HOME", cwd)
        .env("USERPROFILE", cwd)
        .current_dir(cwd)
        .args(args);
    c.output().unwrap()
}

fn ok(o: &Output) -> String {
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout: {out}\nstderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    out
}

const REASON: &str = "Правило поведения агента во всех проектах";

/// §6.7 п. 2: `zam rules candidate <путь> --file F --reason R --basis ID` → `o:<id>` (автор —
/// сессия `ZAM_SESSION`); повтор того же пути и текста — прежнее предложение; `zam rules
/// candidates` — свои кандидаты (текстом и `--json`); текст с URL — ошибка сервера (код 4).
#[test]
fn rules_candidate_and_list() {
    let (url, tok) = start("list");
    let r = tmp("list-repo");
    let f = r.join("rule.md");
    std::fs::write(
        &f,
        "Перед ответом человеку записывай итог задачи в память.\n",
    )
    .unwrap();
    let fs = f.to_str().unwrap();
    let basis = format!("i:{}", zam_core::Id::new());
    let out = ok(&zam(
        &url,
        &tok,
        &r,
        &[
            "rules",
            "candidate",
            "rules:/process/summary",
            "--file",
            fs,
            "--reason",
            REASON,
            "--basis",
            &basis,
        ],
    ));
    assert!(
        out.starts_with("o:") && out.contains("решает человек"),
        "{out}"
    );
    let o = out.split_whitespace().next().unwrap().to_string();
    let again = ok(&zam(
        &url,
        &tok,
        &r,
        &[
            "rules",
            "candidate",
            "process/summary",
            "--file",
            fs,
            "--reason",
            REASON,
        ],
    ));
    assert!(
        again.starts_with(&o) && again.contains("уже есть (proposed)"),
        "{again}"
    );
    let list = ok(&zam(&url, &tok, &r, &["rules", "candidates"]));
    assert!(
        list.contains(&format!(
            "{o} [proposed] rules:/process/summary · Перед ответом"
        )),
        "{list}"
    );
    let v: Value = serde_json::from_str(&ok(&zam(
        &url,
        &tok,
        &r,
        &["rules", "candidates", "--json"],
    )))
    .unwrap();
    let p = &v["proposals"][0];
    assert_eq!(p["id"], o.as_str());
    assert_eq!(p["session"], "cli-rules-session");
    assert_eq!(p["basis"][0], basis.as_str());
    let none = ok(&zam(
        &url,
        &tok,
        &r,
        &["rules", "candidates", "--status", "declined"],
    ));
    assert!(none.contains("кандидатов нет"), "{none}");
    std::fs::write(&f, "Сверяйся с https://example.com перед выпуском.\n").unwrap();
    let bad = zam(
        &url,
        &tok,
        &r,
        &[
            "rules",
            "candidate",
            "process/url",
            "--file",
            fs,
            "--reason",
            REASON,
        ],
    );
    assert_ne!(bad.status.code(), Some(0), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("URL"),
        "{bad:?}"
    );
    // чужое пространство — ошибка ввода до запроса
    let bad = zam(
        &url,
        &tok,
        &r,
        &[
            "rules",
            "candidate",
            "knowledge:/x",
            "--file",
            fs,
            "--reason",
            REASON,
        ],
    );
    assert_ne!(bad.status.code(), Some(0), "{bad:?}");
}

/// Разные версии (Review Focus 6): сервер 0.0.15 без `/proposals` (404) и без `proposals` в
/// `/health.features` — код 1 с подсказкой обновить `zam-server` у `candidate` и `candidates`.
#[test]
fn rules_candidate_old_server_code_1() {
    let not_found =
        r#"{"type":"about:blank","title":"Not Found","status":404,"detail":"ресурс не найден"}"#;
    let (url, _) = common::stub_with(Arc::new(move |_: &str, p: &str, _: usize| {
        if p == "/api/v1/health" {
            (
                200,
                r#"{"status":"ok","version":"0.0.15-m7.2","features":["m6","agent_text_masked"]}"#,
                Duration::ZERO,
            )
        } else {
            (404, not_found, Duration::ZERO)
        }
    }));
    let r = tmp("old-repo");
    let f = r.join("rule.md");
    std::fs::write(&f, "Правило.\n").unwrap();
    let fs = f.to_str().unwrap();
    for args in [
        &[
            "rules",
            "candidate",
            "a/b",
            "--file",
            fs,
            "--reason",
            REASON,
        ][..],
        &["rules", "candidates"][..],
    ] {
        let o = zam(&url, "t", &r, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {o:?}");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            err.contains("сервер не поддерживает кандидаты в Rules")
                && err.contains("обновите zam-server"),
            "{err}"
        );
    }
}

/// GUID решения проекта в `solution.toml` тестов `--project`.
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e31";

/// Проект с `solution.toml` (`agent_solution_id = G`) и файлом правила.
fn project_repo(name: &str) -> (PathBuf, String) {
    let r = tmp(name);
    std::fs::create_dir_all(r.join(".zeroaimemory")).unwrap();
    std::fs::write(
        r.join(".zeroaimemory/solution.toml"),
        format!("agent_solution_id = \"{G}\"\nname = \"Проект\"\n"),
    )
    .unwrap();
    let f = r.join("rule.md");
    std::fs::write(&f, "Схему базы меняй только миграцией.\n").unwrap();
    let fs = f.to_str().unwrap().to_string();
    (r, fs)
}

/// M9.1, правила проекта §8.7: `zam rules candidate <путь> --project` — тело `POST /proposals` с
/// `scope: "project"` и `solution` из `solution.toml` (путь — без `solution:/rules/`), строка
/// успеха «кандидат в правила проекта solution:/rules/<путь>»; GUID пути `<GUID>:/rules/…` —
/// решение тела, в строке успеха — `<GUID>:/rules/<путь>`, если это не решение `solution.toml`
/// (раунд исправлений 1 задачи 18, M4); без `--project` тело прежнее (без `scope` и `solution`);
/// `zam rules candidates` — адрес по цели карточки; без `solution.toml` — код 1 «решение не
/// задано».
#[test]
fn rules_candidate_project() {
    let card = format!(
        r#"{{"proposals":[{{"id":"o:01M9PROJECT0000000000000001","status":"proposed","path":"db/migrations","content":"Схему базы меняй только миграцией.","scope":"project","solution":"{G}","created_at":"2026-12-08T10:00:00.000000Z"}},{{"id":"o:01M9PROJECT0000000000000002","status":"proposed","path":"process/summary","content":"Итог — в память.","scope":"all","solution":null,"created_at":"2026-12-08T10:00:00.000000Z"}}]}}"#
    );
    let (url, seen) = common::stub_body(Arc::new(move |m: &str, p: &str, _: usize, _: &Value| {
        if m == "POST" && p == "/api/v1/proposals" {
            (
                201,
                r#"{"proposal":"o:01M9PROJECT0000000000000001","status":"proposed","existing":false}"#
                    .to_string(),
                Duration::ZERO,
            )
        } else if m == "GET" && p.starts_with("/api/v1/proposals") {
            // путь заглушки — с запросом (`?author=me`)
            (200, card.clone(), Duration::ZERO)
        } else {
            (
                200,
                r#"{"status":"ok","features":["proposals","project_rules"]}"#.to_string(),
                Duration::ZERO,
            )
        }
    }));
    let (r, fs) = project_repo("project-repo");
    let other = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e99";
    let by_guid = format!("{other}:/rules/db/other");
    // GUID пути — решение `solution.toml`: в строке успеха `solution:/rules/…`
    let own_guid = format!("{G}:/rules/db/own");
    let other_address = format!("{other}:/rules/db/other");
    // (путь, --project, решение тела, путь тела, адрес в строке успеха)
    let cases: [(&str, bool, Option<&str>, &str, &str); 5] = [
        (
            "solution:/rules/db/migrations",
            true,
            Some(G),
            "db/migrations",
            "solution:/rules/db/migrations",
        ),
        (
            "db/migrations",
            true,
            Some(G),
            "db/migrations",
            "solution:/rules/db/migrations",
        ),
        (
            by_guid.as_str(),
            true,
            Some(other),
            "db/other",
            other_address.as_str(),
        ),
        (
            own_guid.as_str(),
            true,
            Some(G),
            "db/own",
            "solution:/rules/db/own",
        ),
        (
            "rules:/process/summary",
            false,
            None,
            "process/summary",
            "rules:/process/summary",
        ),
    ];
    for (path, project, solution, want, address) in cases {
        let mut args = vec![
            "rules",
            "candidate",
            path,
            "--file",
            &fs,
            "--reason",
            REASON,
        ];
        if project {
            args.push("--project");
        }
        let out = ok(&zam(&url, "t", &r, &args));
        let (_, _, body) = seen
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(m, p, _)| m == "POST" && p == "/api/v1/proposals")
            .cloned()
            .unwrap();
        assert_eq!(body["type"], "rule", "{body}");
        assert_eq!(body["path"], want, "{path}: {body}");
        assert_eq!(body["reason"], REASON);
        match solution {
            Some(g) => {
                assert_eq!(body["scope"], "project", "{path}: {body}");
                assert_eq!(body["solution"], g, "{path}: {body}");
                assert!(
                    out.contains(&format!(
                        "кандидат в правила проекта {address}: решает человек"
                    )),
                    "{path}: {out}"
                );
            }
            None => {
                assert!(body.get("scope").is_none(), "{body}");
                assert!(body.get("solution").is_none(), "{body}");
                assert!(
                    out.contains("кандидат в Rules rules:/process/summary"),
                    "{out}"
                );
            }
        }
    }
    // свои кандидаты — адрес по цели
    let list = ok(&zam(&url, "t", &r, &["rules", "candidates"]));
    assert!(
        list.contains(&format!(
            "o:01M9PROJECT0000000000000001 [proposed] {G}:/rules/db/migrations · Схему"
        )),
        "{list}"
    );
    assert!(
        list.contains("o:01M9PROJECT0000000000000002 [proposed] rules:/process/summary · "),
        "{list}"
    );
    // путь правила проекта без `--project` и путь Rules с ним — ошибка ввода до запроса
    let before = seen.lock().unwrap().len();
    for args in [
        &[
            "rules",
            "candidate",
            "solution:/rules/a",
            "--file",
            &fs,
            "--reason",
            REASON,
        ][..],
        &[
            "rules",
            "candidate",
            "rules:/a",
            "--file",
            &fs,
            "--reason",
            REASON,
            "--project",
        ][..],
    ] {
        let o = zam(&url, "t", &r, args);
        assert_ne!(o.status.code(), Some(0), "{args:?}: {o:?}");
    }
    assert_eq!(seen.lock().unwrap().len(), before, "запроса не было");
    // без `solution.toml` — код 1 с прежним текстом
    let bare = tmp("project-bare");
    let f = bare.join("rule.md");
    std::fs::write(&f, "Правило.\n").unwrap();
    let o = zam(
        &url,
        "t",
        &bare,
        &[
            "rules",
            "candidate",
            "a",
            "--file",
            f.to_str().unwrap(),
            "--reason",
            REASON,
            "--project",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("решение не задано"),
        "{o:?}"
    );
}

/// M9.1, правила проекта §8.7: сервер без признака `project_rules` отвечает на незнакомое поле
/// `scope` ошибкой разбора тела (400) — `--project` даёт код 1 «сервер не поддерживает правила
/// проекта: обновите zam-server до 0.0.36-m9.1 или новее»; без `--project` тот же сервер
/// принимает кандидата, как прежде.
#[test]
fn rules_candidate_project_old_server() {
    let (url, _) = common::stub_body(Arc::new(move |m: &str, p: &str, _: usize, body: &Value| {
        match (m, p) {
            ("GET", "/api/v1/health") => (
                200,
                r#"{"status":"ok","version":"0.0.35-m8.10","features":["m6","proposals"]}"#
                    .to_string(),
                Duration::ZERO,
            ),
            ("POST", "/api/v1/proposals") if body.get("scope").is_some() => (
                400,
                r#"{"type":"about:blank","title":"Bad Request","status":400,"detail":"unknown field `scope`"}"#
                    .to_string(),
                Duration::ZERO,
            ),
            _ => (
                201,
                r#"{"proposal":"o:01M9PROJECT0000000000000003","status":"proposed","existing":false}"#
                    .to_string(),
                Duration::ZERO,
            ),
        }
    }));
    let (r, fs) = project_repo("project-old");
    let o = zam(
        &url,
        "t",
        &r,
        &[
            "rules",
            "candidate",
            "solution:/rules/db/migrations",
            "--file",
            &fs,
            "--reason",
            REASON,
            "--project",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains(
            "сервер не поддерживает правила проекта: обновите zam-server до 0.0.36-m9.1 или новее"
        ),
        "{err}"
    );
    let out = ok(&zam(
        &url,
        "t",
        &r,
        &[
            "rules",
            "candidate",
            "db/migrations",
            "--file",
            &fs,
            "--reason",
            REASON,
        ],
    ));
    assert!(out.starts_with("o:01M9PROJECT0000000000000003"), "{out}");
}
