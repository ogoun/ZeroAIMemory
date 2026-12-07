//! Обновление сервера: API и заголовки (M8.9 §5.3, §5.4, §6.1, §9): `X-Zam-Version` у каждого
//! ответа, версии клиентов `zam` по машинам (`X-Zam-Client`, `X-Zam-Machine`), `X-Zam-Sha256` у
//! `/downloads`, `GET /admin/update` (поддельный API выпусков `common::fake_github`),
//! «Проверить сейчас» (429, 409), `POST /admin/update/apply` (409 режимов и идущей задачи, 400
//! версии; копия, файл запроса и `status.json`), аудит итога задачи при старте — один раз и при
//! снятом опросе — тоже.
//!
//! Режим запуска в тестах задаётся явно — тестовой подменой `AppState::update_mode_override`
//! (фича `test-hooks`, не ключ конфигурации): консоль ([`console_mode`]) или «кнопка доступна»
//! ([`can_apply_mode`]). Настоящий режим процесса зависит от окружения (тест под службой systemd
//! видит её юнит), поэтому его проверяют юнит-тесты `update::job`. Зависшая задача (помощник не
//! взял запрос за 10 мин) снимается сама — 409 не держится вечно.
mod common;

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, api, api_with, ok, problem, req};
use common::fake_github::{FakeGithub, FakeRelease, sha256_hex};
use common::{cfg_in, tmp};
use serde_json::{Value, json};
use zam_core::version::PLATFORM;
use zam_server::backup::runner::RunBy;
use zam_server::update::job::{self, JobState, JobStatus, Mode, ModeKind};
use zam_server::update::update_dir;

/// Версия доступного выпуска в тестах: новее любой своей.
const NEXT: &str = "99.0.0";

/// Время в формате API: UTC с микросекундами.
fn is_api_ts(s: &str) -> bool {
    let b = s.as_bytes();
    s.len() == 27
        && b[4] == b'-'
        && b[10] == b'T'
        && b[19] == b'.'
        && s.ends_with('Z')
        && s[20..26].bytes().all(|c| c.is_ascii_digit())
}

/// Поддельный API с выпуском [`NEXT`] (комплект платформы сборки, `cpu`).
fn github_with_next() -> FakeGithub {
    let gh = FakeGithub::start();
    gh.set_releases(vec![
        FakeRelease::new(&format!("v{NEXT}"))
            .body(Some("## Что нового"))
            .bundle(PLATFORM, "cpu", b"bundle".to_vec())
            .with_sums(),
    ]);
    gh
}

/// Сервер с проверкой выпусков через поддельный API и включённой копией перед обновлением.
async fn api_gh(name: &str, gh: &FakeGithub) -> Api {
    let url = gh.api_url();
    api(name, move |c| {
        c.update.check = true;
        c.update.api_url = url;
        c.update.backup = true;
    })
    .await
}

/// `POST /admin/update/check` → 200 с доступным [`NEXT`].
async fn check_next(a: &Api) -> Value {
    let r = a
        .adm(Method::POST, "/api/v1/admin/update/check", None, None)
        .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["available"]["version"], NEXT, "{j}");
    j
}

/// Режим консоли — тестовая подмена (не зависит от того, запущен ли тест службой).
fn console_mode() -> Mode {
    Mode {
        kind: ModeKind::Console,
        service: None,
        can_apply: false,
        reason: Some(job::CONSOLE_REASON.into()),
    }
}

/// Режим «кнопка доступна» (служба systemd с помощником) — тестовая подмена.
fn can_apply_mode() -> Mode {
    Mode {
        kind: ModeKind::Systemd,
        service: Some("zam-server".into()),
        can_apply: true,
        reason: None,
    }
}

fn set_mode(a: &Api, m: Option<Mode>) {
    *a.st.update_mode_override.lock().unwrap() = m;
}

async fn apply(a: &Api, version: &str) -> Resp {
    a.adm(
        Method::POST,
        "/api/v1/admin/update/apply",
        Some(json!({ "version": version })),
        None,
    )
    .await
}

async fn audit(a: &Api, action: &str) -> Vec<zam_store::AuditRow> {
    a.st.system
        .list_audit(500, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.action == action)
        .collect()
}

/// Запрос без аутентификации.
async fn anon(a: &Api, uri: &str) -> Resp {
    a.send(Request::get(uri).body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn version_header_on_every_response() {
    let a = api("upd-ver-header", |_| {}).await;
    let want = a.st.version;
    assert!(!want.is_empty());
    let mut seen = 0;
    for (uri, status) in [
        ("/api/v1/health", StatusCode::OK),
        ("/api/v1/nope", StatusCode::NOT_FOUND),
        // без токена — 401, ответ тоже с версией
        ("/api/v1/spaces", StatusCode::UNAUTHORIZED),
        // страница WebUI (index.html, SPA)
        ("/", StatusCode::OK),
        ("/users", StatusCode::OK),
    ] {
        let r = anon(&a, uri).await;
        assert_eq!(r.status, status, "{uri}: {}", r.text());
        assert_eq!(r.header("x-zam-version"), want, "{uri}");
        seen += 1;
    }
    // запрос с токеном
    let r = a.t(Method::GET, "/api/v1/spaces", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.header("x-zam-version"), want);
    assert_eq!(seen, 5);
}

/// M8.10 §11, D18 (в): статический ресурс WebUI — тоже с `X-Zam-Version`. Без собранного WebUI
/// (`web/dist` не было при сборке сервера) ресурса нет: пропуск — явный, с сообщением, а не
/// молча; иной ответ — ошибка.
#[tokio::test]
async fn static_webui_or_explicit_skip() {
    let a = api("upd-ver-static", |_| {}).await;
    let r = anon(&a, "/favicon.ico").await;
    match r.status {
        StatusCode::OK => {
            assert_eq!(r.header("x-zam-version"), a.st.version);
            assert!(
                r.header("content-type").starts_with("image/"),
                "{}",
                r.header("content-type")
            );
        }
        StatusCode::NOT_FOUND => {
            eprintln!(
                "ПРОПУСК static_webui_or_explicit_skip: WebUI не встроен в сервер (web/dist не было \
                 при сборке) — X-Zam-Version статики не проверен; соберите WebUI: cd web && npm \
                 run build"
            );
            // и у 404 версия есть
            assert_eq!(r.header("x-zam-version"), a.st.version);
        }
        s => panic!("/favicon.ico: {s} {}", r.text()),
    }
}

#[tokio::test]
async fn client_versions_by_machine() {
    let a = api("upd-clients", |_| {}).await;
    let send = async |token: &str, uri: &str, h: &[(&str, &str)]| {
        a.tok_h(token, Method::GET, uri, None, h).await
    };
    let r = send(
        &a.token,
        "/api/v1/spaces",
        &[
            ("x-zam-client", "zam/0.0.33-m8.9 (windows-x64)"),
            ("x-zam-machine", "WS-A"),
        ],
    )
    .await;
    ok(&r, StatusCode::OK);
    let r = send(
        &a.token,
        "/api/v1/health",
        &[
            ("x-zam-client", "zam/0.0.32-m8.8.3 (linux-x64)"),
            ("x-zam-machine", "box-b"),
        ],
    )
    .await;
    ok(&r, StatusCode::OK);
    // без имени машины — «без имени»
    let r = send(
        &a.token,
        "/api/v1/health",
        &[("x-zam-client", "zam/0.0.31 (linux-x64)")],
    )
    .await;
    ok(&r, StatusCode::OK);
    // 401 (неверный токен) и 403 (токену — страница администратора) не учитываются
    let bad = ["zam_", "neverissued", "0123456789abcdef"].concat();
    let r = send(
        &bad,
        "/api/v1/spaces",
        &[
            ("x-zam-client", "zam/0.0.40 (linux-x64)"),
            ("x-zam-machine", "intruder"),
        ],
    )
    .await;
    ok(&r, StatusCode::UNAUTHORIZED);
    let r = send(
        &a.token,
        "/api/v1/admin/update",
        &[
            ("x-zam-client", "zam/0.0.40 (linux-x64)"),
            ("x-zam-machine", "token-403"),
        ],
    )
    .await;
    ok(&r, StatusCode::FORBIDDEN);
    // неверный заголовок клиента — не учитывается
    let r = send(
        &a.token,
        "/api/v1/health",
        &[("x-zam-client", "curl/8.0"), ("x-zam-machine", "curl-box")],
    )
    .await;
    ok(&r, StatusCode::OK);
    // повтор машины: новая версия заменяет прежнюю
    let r = send(
        &a.token,
        "/api/v1/health",
        &[
            ("x-zam-client", "zam/0.0.34 (windows-x64)"),
            ("x-zam-machine", "WS-A"),
        ],
    )
    .await;
    ok(&r, StatusCode::OK);

    let r = a.adm(Method::GET, "/api/v1/admin/update", None, None).await;
    ok(&r, StatusCode::OK);
    let clients = r.json()["clients"].as_array().unwrap().clone();
    let by = |m: &str| clients.iter().find(|c| c["machine"] == m).cloned();
    assert_eq!(clients.len(), 3, "{clients:?}");
    let ws = by("WS-A").expect("WS-A");
    assert_eq!(
        (&ws["version"], &ws["platform"]),
        (&json!("0.0.34"), &json!("windows-x64"))
    );
    assert!(is_api_ts(ws["last_seen"].as_str().unwrap()), "{ws}");
    let b = by("box-b").expect("box-b");
    assert_eq!(
        (&b["version"], &b["platform"]),
        (&json!("0.0.32-m8.8.3"), &json!("linux-x64"))
    );
    assert_eq!(by("без имени").expect("без имени")["version"], "0.0.31");
    for m in ["intruder", "token-403", "curl-box"] {
        assert!(by(m).is_none(), "{m}: {clients:?}");
    }
    // недавние — первыми
    assert_eq!(clients[0]["machine"], "WS-A");

    // 513 машин — в списке 512, вытеснена давняя
    let reg = &a.st.clients;
    for i in 0..513 {
        reg.note(Some(&format!("m{i:03}")), "zam/0.0.33 (linux-x64)");
    }
    let list = reg.list();
    assert_eq!(list.len(), 512);
    assert!(
        list.iter()
            .all(|c| c.machine != "m000" && c.machine != "WS-A")
    );
    assert_eq!(list[0].machine, "m512");
    assert!(list.iter().any(|c| c.machine == "m001"));
}

#[tokio::test]
async fn downloads_sha256_header() {
    let dir = tmp("upd-downloads-files");
    let file = dir.join("downloads").join("linux-x64").join("zam");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"zam-linux-binary-v1").unwrap();
    let d = dir.clone();
    let a = api("upd-downloads", move |c| c.server.downloads_dir = Some(d)).await;
    let r = anon(&a, "/downloads/zam/linux-x64").await;
    ok(&r, StatusCode::OK);
    assert_eq!(&r.body[..], b"zam-linux-binary-v1");
    assert_eq!(r.header("x-zam-sha256"), sha256_hex(b"zam-linux-binary-v1"));
    assert!(!r.header("x-zam-version").is_empty());
    // файл заменён (другой размер) — новая сумма, не из кэша
    std::fs::write(&file, b"zam-linux-binary-v2-longer").unwrap();
    let r = anon(&a, "/downloads/zam/linux-x64").await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.header("x-zam-sha256"),
        sha256_hex(b"zam-linux-binary-v2-longer")
    );
    // нет файла — 404 без суммы
    let r = anon(&a, "/downloads/zam/windows-x64").await;
    if r.status == StatusCode::NOT_FOUND {
        assert!(r.headers.get("x-zam-sha256").is_none());
    }
}

/// Пользователь с паролем после обязательной смены — cookie и CSRF сессии WebUI.
async fn user_session(a: &Api, name: &str) -> (String, String) {
    let pass = ["first-", "pass-", "123"].concat();
    let new_pass = ["second-", "pass-", "456"].concat();
    let (uid, _) = a.new_user(name).await;
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{uid}/password"),
            Some(json!({ "password": pass })),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let body = json!({ "login": name, "password": pass });
    let r = a
        .send(
            req(Method::POST, "/api/v1/auth/login", Some(&body))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    ok(&r, StatusCode::OK);
    let cookie = r
        .header("set-cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let csrf = r.json()["csrf"].as_str().unwrap().to_string();
    let body = json!({ "old": pass, "new": new_pass });
    let r = a
        .send(
            req(Method::POST, "/api/v1/auth/password", Some(&body))
                .header(header::COOKIE, &cookie)
                .header("x-csrf-token", &csrf)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    ok(&r, StatusCode::NO_CONTENT);
    (cookie, csrf)
}

#[tokio::test]
async fn admin_update_forbidden_for_token_and_user() {
    let a = api("upd-forbidden", |_| {}).await;
    let (cookie, csrf) = user_session(&a, "updater").await;
    let routes = [
        (Method::GET, "/api/v1/admin/update", None),
        (Method::POST, "/api/v1/admin/update/check", None),
        (
            Method::POST,
            "/api/v1/admin/update/apply",
            Some(json!({ "version": NEXT })),
        ),
    ];
    for (m, uri, body) in routes {
        let r = a.t(m.clone(), uri, body.clone()).await;
        ok(&r, StatusCode::FORBIDDEN);
        let b = req(m.clone(), uri, body.as_ref())
            .header(header::COOKIE, &cookie)
            .header("x-csrf-token", &csrf)
            .body(
                body.as_ref()
                    .map_or_else(Body::empty, |v| Body::from(v.to_string())),
            )
            .unwrap();
        let r = a.send(b).await;
        ok(&r, StatusCode::FORBIDDEN);
    }
    // без аутентификации — 401
    let r = anon(&a, "/api/v1/admin/update").await;
    ok(&r, StatusCode::UNAUTHORIZED);
    assert!(audit(&a, "server.update.apply").await.is_empty());
}

#[tokio::test]
async fn admin_update_view_shape() {
    let gh = github_with_next();
    let a = api_gh("upd-view", &gh).await;
    let r = a.adm(Method::GET, "/api/v1/admin/update", None, None).await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "available",
            "check",
            "clients",
            "current",
            "flavor",
            "job",
            "mode",
            "newer_missing",
            "newer_without_asset",
            "platform"
        ]
    );
    assert_eq!(j["current"], a.st.version);
    assert_eq!(j["platform"], PLATFORM);
    assert_eq!(j["flavor"], "cpu");
    assert!(j["available"].is_null() && j["job"].is_null(), "{j}");
    assert_eq!(j["check"]["enabled"], true);
    assert!(j["check"]["checked_at"].is_null());
    let mut ck: Vec<&str> = j["check"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    ck.sort_unstable();
    assert_eq!(ck, ["checked_at", "enabled", "error", "next_at"]);
    assert_eq!(
        j["mode"].as_object().unwrap().len(),
        4,
        "{{kind, service, can_apply, reason}}: {j}"
    );
    // режим консоли (подмена): кнопки нет, причина с командой
    set_mode(&a, Some(console_mode()));
    let j = a
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(
        j["mode"],
        json!({"kind": "console", "service": null, "can_apply": false,
               "reason": job::CONSOLE_REASON})
    );

    // «Проверить сейчас» — тот же вид после проверки
    let j = check_next(&a).await;
    assert_eq!(j["mode"]["kind"], "console");
    let checked = j["check"]["checked_at"].as_str().unwrap();
    assert!(is_api_ts(checked), "{checked}");
    let av = &j["available"];
    // время публикации — в формате API, как checked_at
    assert_eq!(av["published_at"], "2026-12-01T10:00:00.000000Z");
    assert_eq!(av["notes"], "## Что нового");
    assert_eq!(av["asset"]["size"], 6);
    assert!(j["newer_without_asset"].is_null() && j["newer_missing"].is_null());
    // GET видит итог
    let g = a
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(g["available"]["version"], NEXT);
    assert_eq!(g["check"]["checked_at"], checked);

    // повтор раньше минуты — 429
    let r = a
        .adm(Method::POST, "/api/v1/admin/update/check", None, None)
        .await;
    problem(&r, StatusCode::TOO_MANY_REQUESTS, "rate-limited");
    // M8.10 §11, D65: `Retry-After` — остаток секунд до разрешённой проверки, не всегда 60
    let after: u64 = r.header("retry-after").parse().unwrap();
    assert!((1..=60).contains(&after), "{after}");
    // причина — машинным кодом: «была меньше минуты назад», а не «идёт другая проверка»
    assert_eq!(r.json()["code"], "update_check_recent");
    assert_eq!(gh.count(), 1);

    // проверка выключена — 409
    let b = api("upd-view-off", |_| {}).await;
    let r = b
        .adm(Method::POST, "/api/v1/admin/update/check", None, None)
        .await;
    problem(&r, StatusCode::CONFLICT, "update-check-disabled");
    assert!(r.json()["detail"].as_str().unwrap().contains("check"));
    let g = b
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(g["check"]["enabled"], false);
}

#[tokio::test]
async fn apply_conflicts() {
    let gh = github_with_next();
    let a = api_gh("upd-apply-409", &gh).await;
    // доступного выпуска ещё нет — 400
    ok(&apply(&a, NEXT).await, StatusCode::BAD_REQUEST);
    check_next(&a).await;
    // режим консоли (подмена) — 409 с причиной
    set_mode(&a, Some(console_mode()));
    let r = apply(&a, NEXT).await;
    problem(&r, StatusCode::CONFLICT, "update-unavailable");
    assert!(
        r.json()["detail"]
            .as_str()
            .unwrap()
            .contains("zam-server update apply"),
        "{}",
        r.text()
    );
    // не та версия — 400
    set_mode(&a, Some(can_apply_mode()));
    let r = apply(&a, "98.0.0").await;
    ok(&r, StatusCode::BAD_REQUEST);
    assert!(r.json()["detail"].as_str().unwrap().contains(NEXT));
    ok(
        &a.adm(
            Method::POST,
            "/api/v1/admin/update/apply",
            Some(json!({})),
            None,
        )
        .await,
        StatusCode::BAD_REQUEST,
    );
    // копия уже идёт — 409 backup-running, задача не начата
    let guard = a.st.backups.try_start(RunBy::WebUi).unwrap();
    let r = apply(&a, NEXT).await;
    problem(&r, StatusCode::CONFLICT, "backup-running");
    drop(guard);
    let dir = update_dir(a.st.data_dir.root());
    assert!(job::read_status(&dir).is_none());
    assert!(!dir.join(job::REQUEST_FILE).exists());
    // задача идёт (`downloading`) — 409 update-running
    let now = zam_store::time::fmt_ts(zam_store::time::now());
    let running = JobStatus {
        job: "job-1".into(),
        from: a.st.version.to_string(),
        to: NEXT.into(),
        state: JobState::Downloading,
        started_at: now.clone(),
        updated_at: now,
        message: None,
        error: None,
        backup: None,
    };
    job::write_status(&dir, &running).unwrap();
    let r = apply(&a, NEXT).await;
    problem(&r, StatusCode::CONFLICT, "update-running");
    assert_eq!(r.json()["job"]["state"], "downloading");
    // в `detail` — что идёт и когда задачу сочтут зависшей (`start_timeout_s` + 3 ч)
    let detail = r.json()["detail"].as_str().unwrap().to_string();
    assert!(
        detail.contains("«downloading»") && detail.contains("job-1") && detail.contains(NEXT),
        "{detail}"
    );
    let after = job::stale_after(&running, false, a.st.cfg.update.start_timeout_s).unwrap();
    assert!(detail.contains(&zam_store::time::fmt_ts(after)), "{detail}");
    // в виде — тот же `status.json`
    let g = a
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(g["job"]["job"], "job-1");
    assert_eq!(g["job"]["state"], "downloading");
    assert_eq!(g["mode"]["can_apply"], true);
    assert!(audit(&a, "server.update.apply").await.is_empty());
}

#[tokio::test]
async fn apply_writes_request_after_backup() {
    let gh = github_with_next();
    let a = api_gh("upd-apply-ok", &gh).await;
    check_next(&a).await;
    set_mode(&a, Some(can_apply_mode()));
    let r = apply(&a, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
    let j = r.json();
    let job_id = j["job"]["job"].as_str().unwrap().to_string();
    assert!(!job_id.is_empty());
    assert_eq!(j["job"]["from"], a.st.version);
    assert_eq!(j["job"]["to"], NEXT);
    assert!(
        ["backup", "requested"].contains(&j["job"]["state"].as_str().unwrap()),
        "{j}"
    );
    // копия идёт в фоне: опрос до последнего шага — аудита запроса (`status.json` становится
    // `requested` раньше файла запроса) или итога задачи
    let t0 = Instant::now();
    let view = loop {
        let g = a
            .adm(Method::GET, "/api/v1/admin/update", None, None)
            .await
            .json();
        let state = g["job"]["state"].as_str().unwrap_or_default();
        if ["done", "rolled_back", "failed"].contains(&state)
            || !audit(&a, "server.update.apply").await.is_empty()
        {
            break g;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(120),
            "копия не кончилась"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let st = &view["job"];
    assert_eq!(st["state"], "requested", "{view}");
    assert_eq!(st["job"], job_id.as_str());
    assert!(is_api_ts(st["started_at"].as_str().unwrap()));
    assert!(is_api_ts(st["updated_at"].as_str().unwrap()));
    // имя копии — в поле `backup` (и в сообщении шага), копия есть в каталоге копий
    let name = st["backup"].as_str().expect("имя копии").to_string();
    assert_eq!(st["message"], name.as_str());
    let backups = a.st.cfg.backup.dir(&a.st.cfg.data_dir);
    assert!(backups.join(&name).is_dir(), "{name}");
    let b = audit(&a, "server.backup").await;
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].details["by"], "update");
    assert_eq!(b[0].details["ok"], true);
    // файл запроса: версия, время, кто
    let dir = update_dir(a.st.data_dir.root());
    let raw: Value =
        serde_json::from_slice(&std::fs::read(dir.join(job::REQUEST_FILE)).unwrap()).unwrap();
    assert_eq!(raw["version"], NEXT);
    assert!(is_api_ts(raw["requested_at"].as_str().unwrap()));
    assert!(!raw["by"].as_str().unwrap().is_empty());
    // аудит запроса
    let ap = audit(&a, "server.update.apply").await;
    assert_eq!(ap.len(), 1);
    assert_eq!(ap[0].details["from"], a.st.version);
    assert_eq!(ap[0].details["to"], NEXT);
    assert_eq!(ap[0].target.as_deref(), Some(job_id.as_str()));
    // задача идёт — второй запрос 409
    let r = apply(&a, NEXT).await;
    problem(&r, StatusCode::CONFLICT, "update-running");
    // помощник берёт запрос: прочитан и удалён
    let taken = job::take_request(&dir).unwrap().expect("запрос");
    assert_eq!(taken.version, NEXT);
    assert!(!dir.join(job::REQUEST_FILE).exists());
    assert!(job::take_request(&dir).unwrap().is_none());
    // помощник довёл задачу до итога при работающем сервере (новый сервер стартует ещё в
    // `starting`): итог записывает опрос страницы — один раз на несколько опросов
    let mut fin = job::read_status(&dir).unwrap();
    fin.state = JobState::RolledBack;
    fin.error = Some("новая версия не ответила".into());
    job::write_status(&dir, &fin).unwrap();
    assert!(audit(&a, "server.update.result").await.is_empty());
    let polls = (0..3).map(|_| a.adm(Method::GET, "/api/v1/admin/update", None, None));
    for r in futures_util::future::join_all(polls).await {
        ok(&r, StatusCode::OK);
        assert_eq!(r.json()["job"]["state"], "rolled_back");
    }
    let res = audit(&a, "server.update.result").await;
    assert_eq!(res.len(), 1);
    assert_eq!(
        res[0].details,
        json!({"from": a.st.version, "to": NEXT, "state": "rolled_back",
               "error": "новая версия не ответила", "backup": name})
    );
    // итоговая задача следующему обновлению не мешает
    let r = apply(&a, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
}

/// `[update] backup = false`: запрос сразу (202 с `requested`), без копии. Служба Windows без
/// файла конфигурации: помощник не запускается (до запуска процесса) — запрос удалён, задача
/// `failed` с причиной и `server.update.result`; итоговая задача следующему запросу не мешает.
#[tokio::test]
async fn apply_without_backup_and_helper_failure() {
    let gh = github_with_next();
    let url = gh.api_url();
    let a = api("upd-apply-nobackup", move |c| {
        c.update.check = true;
        c.update.api_url = url;
        c.update.backup = false;
    })
    .await;
    check_next(&a).await;
    let dir = update_dir(a.st.data_dir.root());
    set_mode(
        &a,
        Some(Mode {
            kind: ModeKind::Windows,
            service: Some("zam-test".into()),
            can_apply: true,
            reason: None,
        }),
    );
    let r = apply(&a, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
    let j = r.json()["job"].clone();
    assert_eq!(j["state"], "failed", "{j}");
    let err = j["error"].as_str().unwrap();
    assert!(err.contains("помощник обновления не запущен"), "{err}");
    assert!(!dir.join(job::REQUEST_FILE).exists());
    assert_eq!(job::read_status(&dir).unwrap().state, JobState::Failed);
    let res = audit(&a, "server.update.result").await;
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].details["state"], "failed");
    assert!(audit(&a, "server.update.apply").await.is_empty());

    // без копии — запрос сразу
    set_mode(&a, Some(can_apply_mode()));
    let r = apply(&a, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
    let j = r.json()["job"].clone();
    assert_eq!(j["state"], "requested", "{j}");
    assert!(j["message"].is_null());
    assert!(j.get("backup").is_none(), "без копии — поля нет: {j}");
    assert_eq!(
        job::take_request(&dir).unwrap().expect("запрос").version,
        NEXT
    );
    assert_eq!(audit(&a, "server.update.apply").await.len(), 1);
    assert!(audit(&a, "server.backup").await.is_empty());
    // перезапуск не пишет итог прошлой (уже записанной) задачи ещё раз
    a.st.shutdown().await;
    let cfg = (*a.st.cfg).clone();
    drop(a);
    job::write_status(
        &dir,
        &JobStatus {
            state: JobState::Done,
            ..job::read_status(&dir).unwrap()
        },
    )
    .unwrap();
    let b = api_with(cfg).await;
    let res = audit(&b, "server.update.result").await;
    assert_eq!(res.len(), 2, "итог failed и итог done");
    assert_eq!(
        res.iter().filter(|r| r.details["state"] == "done").count(),
        1
    );
}

/// Зависшая задача снимается сама (ревью T3). `requested` с файлом запроса моложе 10 мин — 409
/// с `detail`, когда задачу снимут; старше — `POST /admin/update/apply` не отвечает 409, а
/// снимает её (`failed` с подсказкой по режиму, итог в аудите один раз) и начинает новую. Шаг
/// помощника без хода дольше `start_timeout_s` + 3 ч снимает опрос `GET /admin/update`.
#[tokio::test]
async fn stale_job_lifts_update_running() {
    use jiff::SignedDuration;
    let gh = github_with_next();
    let url = gh.api_url();
    let a = api("upd-stale", move |c| {
        c.update.check = true;
        c.update.api_url = url;
        c.update.backup = false;
    })
    .await;
    check_next(&a).await;
    set_mode(&a, Some(can_apply_mode()));
    let dir = update_dir(a.st.data_dir.root());
    let ago = |d: SignedDuration| zam_store::time::fmt_ts(zam_store::time::now() - d);
    let requested = |job: &str, mins: i64| JobStatus {
        job: job.into(),
        from: a.st.version.to_string(),
        to: NEXT.into(),
        state: JobState::Requested,
        started_at: ago(SignedDuration::from_mins(mins + 1)),
        updated_at: ago(SignedDuration::from_mins(mins)),
        message: None,
        error: None,
        backup: None,
    };
    let place = |s: &JobStatus| {
        job::write_status(&dir, s).unwrap();
        job::write_request(
            &dir,
            &job::Request {
                version: NEXT.into(),
                requested_at: s.updated_at.clone(),
                by: "webui".into(),
            },
        )
        .unwrap();
    };
    let results = async |job: &str| -> Vec<zam_store::AuditRow> {
        audit(&a, "server.update.result")
            .await
            .into_iter()
            .filter(|r| r.target.as_deref() == Some(job))
            .collect()
    };

    // помощник не брал запрос 9 мин — ещё 409; в `detail` — когда задачу снимут
    let fresh = requested("job-fresh", 9);
    place(&fresh);
    let r = apply(&a, NEXT).await;
    problem(&r, StatusCode::CONFLICT, "update-running");
    let detail = r.json()["detail"].as_str().unwrap().to_string();
    let after = job::stale_after(&fresh, true, a.st.cfg.update.start_timeout_s).unwrap();
    assert!(
        detail.contains("ждёт помощника") && detail.contains(&zam_store::time::fmt_ts(after)),
        "{detail}"
    );
    assert_eq!(job::read_status(&dir).unwrap(), fresh);

    // 11 мин — задача снята, новая начата (202), а не 409
    place(&requested("job-stale", 11));
    let r = apply(&a, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
    let new = r.json()["job"].clone();
    assert_eq!(new["state"], "requested", "{new}");
    assert_ne!(new["job"], "job-stale");
    let res = results("job-stale").await;
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].details["state"], "failed");
    let err = res[0].details["error"].as_str().unwrap();
    assert!(
        err.starts_with("помощник обновления не взял запрос за 10 мин: ")
            && err.contains("systemctl status zam-server-update.path"),
        "{err}"
    );
    assert_eq!(audit(&a, "server.update.apply").await.len(), 1);
    // файл запроса — уже новой задачи
    assert_eq!(job::read_status(&dir).unwrap().job, new["job"]);
    assert!(dir.join(job::REQUEST_FILE).exists());

    // шаг помощника без хода дольше `start_timeout_s` + 3 ч — снимает опрос страницы
    let silent_for = SignedDuration::from_secs(
        i64::try_from(a.st.cfg.update.start_timeout_s).unwrap() + 3 * 3600 + 60,
    );
    let silent = JobStatus {
        job: "job-silent".into(),
        state: JobState::Downloading,
        updated_at: ago(silent_for),
        ..requested("job-silent", 0)
    };
    job::write_status(&dir, &silent).unwrap();
    for _ in 0..2 {
        let g = a
            .adm(Method::GET, "/api/v1/admin/update", None, None)
            .await
            .json();
        assert_eq!(g["job"]["job"], "job-silent");
        assert_eq!(g["job"]["state"], "failed", "{g}");
        let err = g["job"]["error"].as_str().unwrap();
        assert!(
            err.starts_with(&format!(
                "задача обновления прервана: помощник не сообщал о ходе с {}; ",
                silent.updated_at
            )) && err.contains("update.log"),
            "{err}"
        );
    }
    let res = results("job-silent").await;
    assert_eq!(res.len(), 1, "итог снятой задачи — один раз");
    assert_eq!(res[0].details["state"], "failed");
    // кнопка снова доступна
    ok(&apply(&a, NEXT).await, StatusCode::ACCEPTED);
}

/// M8.10 §11, D23: задача в `backup`, а копия в этом процессе не идёт (замок копий свободен)
/// дольше минуты — копию бросила упавшая задача сервера: `GET` и `POST /admin/update/apply`
/// снимают её (`failed` «копия перед обновлением прервана», итог в аудите один раз), кнопка снова
/// доступна; пока замок копий занят — задача не трогается.
#[tokio::test]
async fn apply_fails_stuck_backup() {
    use jiff::SignedDuration;
    let gh = github_with_next();
    let stuck = |a: &Api, job: &str| {
        let at = zam_store::time::fmt_ts(zam_store::time::now() - SignedDuration::from_mins(2));
        let s = JobStatus {
            job: job.into(),
            from: a.st.version.to_string(),
            to: NEXT.into(),
            state: JobState::Backup,
            started_at: at.clone(),
            updated_at: at,
            message: None,
            error: None,
            backup: None,
        };
        job::write_status(&update_dir(a.st.data_dir.root()), &s).unwrap();
        s
    };
    // копия идёт (замок занят) — задача `backup` остаётся, кнопка — 409
    let a = api_gh("upd-stuck-busy", &gh).await;
    check_next(&a).await;
    set_mode(&a, Some(can_apply_mode()));
    let guard = a.st.backups.try_start(RunBy::WebUi).unwrap();
    let s = stuck(&a, "job-busy");
    let g = a
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(g["job"]["state"], "backup", "{g}");
    assert_eq!(job::read_status(&update_dir(a.st.data_dir.root())), Some(s));
    problem(
        &apply(&a, NEXT).await,
        StatusCode::CONFLICT,
        "update-running",
    );
    drop(guard);

    // копий в этом процессе нет: опрос снимает задачу
    let b = api_gh("upd-stuck-idle", &gh).await;
    check_next(&b).await;
    set_mode(&b, Some(can_apply_mode()));
    stuck(&b, "job-stuck");
    let g = b
        .adm(Method::GET, "/api/v1/admin/update", None, None)
        .await
        .json();
    assert_eq!(g["job"]["state"], "failed", "{g}");
    let err = g["job"]["error"].as_str().unwrap();
    assert!(err.starts_with("копия перед обновлением прервана"), "{err}");
    let res: Vec<_> = audit(&b, "server.update.result")
        .await
        .into_iter()
        .filter(|r| r.target.as_deref() == Some("job-stuck"))
        .collect();
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].details["state"], "failed");
    // кнопка снимает такую же задачу сама и начинает новую
    stuck(&b, "job-stuck-2");
    let r = apply(&b, NEXT).await;
    ok(&r, StatusCode::ACCEPTED);
    assert_ne!(r.json()["job"]["job"], "job-stuck-2");
    let res = audit(&b, "server.update.result").await;
    assert!(
        res.iter()
            .any(|r| r.target.as_deref() == Some("job-stuck-2") && r.details["state"] == "failed"),
        "{res:?}"
    );
}

/// M8.10 §11, D88: «Проверить сейчас», пока идёт другая проверка (медленный GitHub держит её
/// дольше 5 с), — 429 с `code` `update_check_running` и `Retry-After`; первая проверка
/// заканчивается своим итогом.
#[tokio::test]
async fn check_429_running_with_slow_github() {
    let gh = github_with_next();
    gh.set_delay(Duration::from_secs(7));
    let a = api_gh("upd-check-running", &gh).await;
    let post = || a.adm(Method::POST, "/api/v1/admin/update/check", None, None);
    let t0 = Instant::now();
    let (first, second) = tokio::join!(post(), async {
        // вторая — когда первая уже держит замок проверок
        while gh.count() == 0 {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "первая проверка не пошла"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        post().await
    });
    problem(&second, StatusCode::TOO_MANY_REQUESTS, "rate-limited");
    assert_eq!(second.json()["code"], "update_check_running");
    assert!(second.headers.get(header::RETRY_AFTER).is_some());
    ok(&first, StatusCode::OK);
    assert_eq!(first.json()["available"]["version"], NEXT);
    assert_eq!(gh.count(), 1, "вторая в сеть не ходила");
}

/// Готовый `status.json` (`done`) — одна запись `server.update.result` после двух перезапусков;
/// брошенная копия перед обновлением (`backup` при старте) — `failed` и тоже одна запись.
#[tokio::test]
async fn boot_audits_finished_job_once() {
    let data = tmp("upd-boot-audit");
    let cfg = cfg_in(data.clone());
    let dir = update_dir(&data);
    let done = JobStatus {
        job: "job-done".into(),
        from: "0.0.33".into(),
        to: "0.0.34".into(),
        state: JobState::Done,
        started_at: "2026-12-03T10:00:00.000000Z".into(),
        updated_at: "2026-12-03T10:03:00.000000Z".into(),
        message: None,
        error: None,
        backup: None,
    };
    job::write_status(&dir, &done).unwrap();
    let results = async |a: &Api| audit(a, "server.update.result").await;
    for round in 0..3 {
        let a = api_with(cfg.clone()).await;
        let r = results(&a).await;
        assert_eq!(r.len(), 1, "перезапуск {round}");
        assert_eq!(r[0].target.as_deref(), Some("job-done"));
        assert_eq!(
            r[0].details,
            json!({"from": "0.0.33", "to": "0.0.34", "state": "done", "error": null,
                   "backup": null})
        );
        a.st.shutdown().await;
        drop(a);
    }
    // копия перед обновлением прервана перезапуском сервера — `failed` с причиной
    let stale = JobStatus {
        job: "job-stale".into(),
        state: JobState::Backup,
        ..done.clone()
    };
    job::write_status(&dir, &stale).unwrap();
    for _ in 0..2 {
        let a = api_with(cfg.clone()).await;
        let st = job::read_status(&dir).unwrap();
        assert_eq!(st.state, JobState::Failed);
        assert!(st.error.as_deref().is_some_and(|e| !e.is_empty()));
        let r = results(&a).await;
        let stale: Vec<_> = r
            .iter()
            .filter(|x| x.target.as_deref() == Some("job-stale"))
            .collect();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].details["state"], "failed");
        a.st.shutdown().await;
        drop(a);
    }
}

/// Раунд 1 рецензии T3, Minor 1: опрос `GET /admin/update` снят (обрыв соединения: WebUI
/// опрашивает с `AbortSignal`), когда он уже ждёт `status.json` под замком начала задачи, — итог
/// задачи всё равно попадает в аудит один раз, метка — `done`, а не `pending` до перезапуска.
/// Замок держит поток теста; опрос, снятый раньше, чем дошёл до замка (метки нет), — повтор с
/// паузой дольше.
#[tokio::test]
async fn cancelled_poll_still_audits_result() {
    use tower::ServiceExt;
    let a = api("upd-poll-cancel", |_| {}).await;
    let dir = update_dir(a.st.data_dir.root());
    let marker = dir.join("audited-job-poll-cancel");
    let done = JobStatus {
        job: "job-poll-cancel".into(),
        from: "0.0.33".into(),
        to: "0.0.34".into(),
        state: JobState::Done,
        started_at: "2026-12-03T10:00:00.000000Z".into(),
        updated_at: "2026-12-03T10:03:00.000000Z".into(),
        message: None,
        error: None,
        backup: None,
    };
    job::write_status(&dir, &done).unwrap();
    let mut pause = Duration::from_millis(100);
    loop {
        // замок начала задачи — в отдельном потоке (не через `.await` теста)
        let lock = a.st.update_apply.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _one = lock.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();
        let poll = tokio::spawn(
            a.app.clone().oneshot(
                req(Method::GET, "/api/v1/admin/update", None)
                    .header(header::COOKIE, &a.cookie)
                    .header("x-csrf-token", &a.csrf)
                    .body(Body::empty())
                    .unwrap(),
            ),
        );
        tokio::time::sleep(pause).await;
        poll.abort();
        assert!(poll.await.unwrap_err().is_cancelled(), "опрос ждал замка");
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        // метка появляется, как только опрос, дошедший до замка, его получает
        let until = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if marker.exists() {
            break;
        }
        assert!(pause < Duration::from_secs(3), "опрос не дошёл до замка");
        pause *= 2;
    }
    // запись итога — в задаче, пережившей обработчик: метка `done`, в аудите одна запись
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let m = std::fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        if m.as_ref().is_some_and(|m| m["state"] == "done") {
            break;
        }
        assert!(Instant::now() < until, "метка не стала done: {m:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let r: Vec<_> = audit(&a, "server.update.result")
        .await
        .into_iter()
        .filter(|x| x.target.as_deref() == Some("job-poll-cancel"))
        .collect();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].details["state"], "done");
}

/// Файлы задачи: запись атомарна (без временных файлов), лишние поля запроса не мешают,
/// состояния — `snake_case`, итоговые — `done`, `rolled_back`, `failed`.
#[test]
fn job_files_roundtrip() {
    let dir = tmp("upd-job-files").join("update");
    assert!(job::read_status(&dir).is_none());
    assert!(job::take_request(&dir).unwrap().is_none());
    let req = job::Request {
        version: NEXT.into(),
        requested_at: "2026-12-03T10:00:00.000000Z".into(),
        by: "webui".into(),
    };
    job::write_request(&dir, &req).unwrap();
    // лишнее поле в файле запроса — не ошибка (помощник берёт только версию)
    let mut raw: Value =
        serde_json::from_slice(&std::fs::read(dir.join(job::REQUEST_FILE)).unwrap()).unwrap();
    raw["extra"] = json!("x");
    std::fs::write(dir.join(job::REQUEST_FILE), raw.to_string()).unwrap();
    let got = job::take_request(&dir).unwrap().unwrap();
    assert_eq!(got.version, NEXT);
    // неразборный запрос — ошибка, файл всё равно удалён
    std::fs::write(dir.join(job::REQUEST_FILE), "{не json").unwrap();
    assert!(job::take_request(&dir).is_err());
    assert!(!dir.join(job::REQUEST_FILE).exists());

    let all = [
        (JobState::Backup, "backup", false),
        (JobState::Requested, "requested", false),
        (JobState::Downloading, "downloading", false),
        (JobState::Verifying, "verifying", false),
        (JobState::Stopping, "stopping", false),
        (JobState::Installing, "installing", false),
        (JobState::Starting, "starting", false),
        (JobState::Done, "done", true),
        (JobState::RollingBack, "rolling_back", false),
        (JobState::RolledBack, "rolled_back", true),
        (JobState::Failed, "failed", true),
    ];
    for (s, name, term) in all {
        assert_eq!(serde_json::to_value(s).unwrap(), json!(name));
        assert_eq!(s.terminal(), term, "{name}");
    }
    let st = JobStatus {
        job: "j".into(),
        from: "1.0.0".into(),
        to: "1.0.1".into(),
        state: JobState::RollingBack,
        started_at: "2026-12-03T10:00:00.000000Z".into(),
        updated_at: "2026-12-03T10:00:01.000000Z".into(),
        message: Some("остановка".into()),
        error: None,
        backup: None,
    };
    job::write_status(&dir, &st).unwrap();
    job::write_status(&dir, &st).unwrap();
    assert_eq!(job::read_status(&dir).unwrap(), st);
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != job::STATUS_LOCK_FILE)
        .collect();
    assert_eq!(names, [job::STATUS_FILE], "{names:?}");
    // испорченный `status.json` — как нет задачи
    std::fs::write(dir.join(job::STATUS_FILE), "мусор").unwrap();
    assert!(job::read_status(&dir).is_none());
}

/// Режим процесса вне службы — консоль с командой обновления; служба Windows с `--config` —
/// кнопка, без него — причина с полной командой `service install` (помощнику нужен `--config`).
#[test]
fn detect_mode_console_and_windows() {
    let cfg = zam_server::config::ServerConfig::default();
    // под systemd (стенд Linux, `INVOCATION_ID`) консольный режим теста не проверить
    if std::env::var_os("INVOCATION_ID").is_none() {
        let m = job::detect_mode(&zam_server::RunMode::Console, &job::Setup::default(), &cfg);
        assert_eq!(m.kind, ModeKind::Console);
        assert!(!m.can_apply && m.service.is_none());
        assert!(m.reason.unwrap().contains("zam-server update apply"));
    }
    let svc = zam_server::RunMode::WindowsService {
        name: "zam-test".into(),
    };
    let with_config = job::Setup {
        config: Some(r"C:\ZeroAIMemory\config.toml".into()),
        ..job::Setup::default()
    };
    let m = job::detect_mode(&svc, &with_config, &cfg);
    assert_eq!(m.kind, ModeKind::Windows);
    assert_eq!(m.service.as_deref(), Some("zam-test"));
    assert!(m.can_apply && m.reason.is_none());
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        json!({"kind": "windows", "service": "zam-test", "can_apply": true, "reason": null})
    );
    // служба Windows без --config: кнопки нет, причина — с полной командой service install
    let exe = std::path::PathBuf::from(r"C:\ZeroAIMemory\zam-server.exe");
    let m = job::detect_mode(
        &svc,
        &job::Setup {
            exe: Some(exe),
            ..job::Setup::default()
        },
        &cfg,
    );
    assert_eq!(m.kind, ModeKind::Windows);
    assert_eq!(m.service.as_deref(), Some("zam-test"));
    assert!(!m.can_apply);
    let why = m.reason.expect("причина");
    assert!(
        why.starts_with("служба запущена без --config: выполните "),
        "{why}"
    );
    assert!(
        why.contains("service install") && why.contains("--name zam-test"),
        "{why}"
    );
}
