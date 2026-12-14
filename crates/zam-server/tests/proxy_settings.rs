//! Режим контекста проекта посредника памяти и умолчание администратора (M9.1 §6.1, §11; задача
//! 8): `GET /proxy/settings`, `PUT /solutions/{guid}/proxy`, `hooks.proxy` у
//! `/recall(session_start)`, `proxy.default_enabled` в `/admin/settings` и `/agent-setup`; строки
//! `proxy.project.*` не мешают прежним настройкам пользователя (Review Focus 4).
mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use common::api::{Api, Resp, api, ok, problem, req};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;

/// Решение администратора.
const G: &str = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405170";
/// Ключ общей настройки режимов решения [`G`].
const KEY: &str = "proxy.project.0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405170";
const SETTINGS: &str = "/api/v1/proxy/settings";
const ADMIN_SETTINGS: &str = "/api/v1/admin/settings";

/// Срок сбора `/recall` с запасом (как у тестов `recall.rs`).
fn roomy(c: &mut ServerConfig) {
    c.recall.timeout_ms = 30_000;
}

/// Сервер с решением [`G`] администратора (первым токеном).
async fn server(name: &str) -> Api {
    let a = api(&format!("proxy-settings-{name}"), roomy).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Посредник"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    a
}

/// `PUT /solutions/{G}/proxy` с сессией администратора WebUI.
fn put_uri() -> String {
    format!("/api/v1/solutions/{G}/proxy")
}

/// `GET /proxy/settings?solution=<guid>` токеном `tok`.
async fn get_settings(a: &Api, tok: &str, guid: &str) -> Resp {
    a.tok(
        tok,
        Method::GET,
        &format!("{SETTINGS}?solution={guid}"),
        None,
    )
    .await
}

/// Аудит `solution.proxy.update` ключа [`KEY`].
async fn audits(a: &Api) -> Vec<Value> {
    a.st.system
        .list_audit(200, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "solution.proxy.update" && r.details["key"] == KEY)
        .map(|r| r.details)
        .collect()
}

/// Пользователь `name` с паролем после обязательной смены — cookie и CSRF сессии WebUI и id.
async fn user_session(a: &Api, name: &str) -> (String, String, String) {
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
    (cookie, csrf, uid)
}

/// Запрос с сессией пользователя WebUI `(cookie, csrf)`.
async fn as_user(
    a: &Api,
    s: &(String, String, String),
    m: Method,
    uri: &str,
    body: Option<Value>,
) -> Resp {
    let b = req(m, uri, body.as_ref())
        .header(header::COOKIE, &s.0)
        .header("x-csrf-token", &s.1);
    let body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
    a.send(b.body(body).unwrap()).await
}

/// `GET /agent-setup?agent=claude` первым токеном — ответ.
async fn agent_setup(a: &Api) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::GET,
            "/api/v1/agent-setup?agent=claude",
            None,
            &[("host", "memory.lan:7700")],
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

/// Аудит `settings.update` ключа `proxy.default_enabled` — `details`, новые первыми.
async fn default_audits(a: &Api) -> Vec<Value> {
    a.st.system
        .list_audit(200, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "settings.update" && r.details["key"] == "proxy.default_enabled")
        .map(|r| r.details)
        .collect()
}

/// `/recall(session_start)` токеном администратора; `solution` — решение тела.
async fn session_start(a: &Api, solution: Option<&str>) -> Value {
    let mut body = json!({"event": "session_start"});
    if let Some(g) = solution {
        body["solution"] = json!(g);
    }
    let r = a.t(Method::POST, "/api/v1/recall", Some(body)).await;
    ok(&r, StatusCode::OK);
    r.json()
}

/// §6.1: нет строки — «Обычный» у всех трёх агентов, `rev` 0, доступны все режимы этапа 2; без
/// `solution` и с не-GUID — 400, незнакомый параметр — 400; решения нет в реестре — 404.
#[tokio::test]
async fn get_default_normal() {
    let a = server("get-default").await;
    let r = get_settings(&a, &a.token, G).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({
            "solution": G,
            "default": "normal",
            "agents": {},
            "modes": {"claude-code": "normal", "codex": "normal", "kimi-code": "normal"},
            "limit_tokens": {},
            "available": ["normal", "limit", "memory"],
            "rev": 0
        })
    );
    // GUID в верхнем регистре — то же решение
    let r = get_settings(&a, &a.token, &G.to_uppercase()).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["solution"], G);
    for bad in [
        SETTINGS.to_string(),
        format!("{SETTINGS}?solution=rules"),
        format!("{SETTINGS}?solution={G}&agent=codex"),
    ] {
        let r = a.t(Method::GET, &bad, None).await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    let r = get_settings(&a, &a.token, "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f4051ff").await;
    ok(&r, StatusCode::NOT_FOUND);
}

/// Сессия WebUI сохраняет общие режимы — 200 с действующими режимами и `rev` 1; токен агента их
/// читает; аудит `solution.proxy.update {key, from, to}`; тот же выбор — без записи и аудита,
/// `rev` прежний; новый выбор — `rev` 2.
#[tokio::test]
async fn put_normal_ok_then_get() {
    let a = server("put-normal").await;
    let want = json!({"default": "normal", "agents": {"codex": "normal"},
                      "limit_tokens": {"claude-code": 120000}});
    let r = a
        .adm(Method::PUT, &put_uri(), Some(want.clone()), None)
        .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["rev"], 1, "{j}");
    assert_eq!(j["agents"], json!({"codex": "normal"}), "{j}");
    assert_eq!(j["limit_tokens"], json!({"claude-code": 120000}), "{j}");
    let r = get_settings(&a, &a.token, G).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), j);
    assert_eq!(
        r.json()["modes"],
        json!({"claude-code": "normal", "codex": "normal", "kimi-code": "normal"})
    );
    let log = audits(&a).await;
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["from"], Value::Null, "{log:?}");
    assert_eq!(
        log[0]["to"]["agents"],
        json!({"codex": "normal"}),
        "{log:?}"
    );
    assert_eq!(log[0]["to"]["rev"], 1, "{log:?}");
    // тот же выбор — без записи
    let r = a.adm(Method::PUT, &put_uri(), Some(want), None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["rev"], 1);
    assert_eq!(audits(&a).await.len(), 1);
    // новый выбор (замены сняты) — `rev` 2, аудит с прежним значением
    let r = a
        .adm(
            Method::PUT,
            &put_uri(),
            Some(json!({"default": "normal"})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["rev"], 2);
    assert_eq!(r.json()["agents"], json!({}));
    let log = audits(&a).await;
    assert_eq!(log.len(), 2, "{log:?}");
    let row = a.st.system.get_setting::<Value>(KEY).await.unwrap();
    assert_eq!(
        row,
        Some(json!({"default": "normal", "agents": {}, "limit_tokens": {}, "rev": 2}))
    );
    assert!(
        a.st.system
            .user_settings(a.st.admin_id)
            .await
            .unwrap()
            .iter()
            .all(|(k, _)| k != KEY)
    );
}

/// Прежние персональные строки консолидируются одной транзакцией: наибольший `rev`, при равенстве —
/// наименьший id пользователя. После переноса личных строк нет, а повторное чтение не меняет выбор.
#[tokio::test]
async fn legacy_user_modes_consolidate_deterministically() {
    let a = server("migrate-shared").await;
    let first = user_session(&a, "pervyy").await;
    let second = user_session(&a, "vtoroy").await;
    for (user, rev, mode) in [
        (a.st.admin_id.to_string(), 3, "normal"),
        (first.2.clone(), 7, "limit"),
        (second.2.clone(), 7, "memory"),
    ] {
        a.st.system
            .set_user_settings(
                user.parse().unwrap(),
                vec![(
                    KEY.to_string(),
                    json!({"default": mode, "agents": {}, "limit_tokens": {}, "rev": rev}),
                )],
            )
            .await
            .unwrap();
    }
    let j = get_settings(&a, &a.token, G).await.json();
    assert_eq!(j["default"], "limit", "{j}");
    assert_eq!(j["rev"], 7, "{j}");
    for user in [a.st.admin_id.to_string(), first.2, second.2] {
        let rows =
            a.st.system
                .user_settings(user.parse().unwrap())
                .await
                .unwrap();
        assert!(rows.iter().all(|(k, _)| k != KEY), "{rows:?}");
    }
    assert_eq!(
        a.st.system
            .get_setting::<Value>(KEY)
            .await
            .unwrap()
            .unwrap()["default"],
        "limit"
    );
    let again = get_settings(&a, &a.token, G).await.json();
    assert_eq!(again, j);
}

/// Выбор принадлежит решению: участник с одобренным доступом читает то же значение, что владелец.
#[tokio::test]
async fn shared_choice_visible_to_solution_member() {
    let a = server("shared-member").await;
    let member = user_session(&a, "uchastnik").await;
    let tok = a.issue(&member.2, "rw").await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Посредник"})),
        )
        .await;
    ok(&r, StatusCode::ACCEPTED);
    a.set_access(&a.token, G, &member.2, "ro").await;
    let r = a
        .adm(
            Method::PUT,
            &put_uri(),
            Some(json!({"default": "limit", "agents": {"kimi-code": "memory"}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let owner = r.json();
    let member_view = get_settings(&a, &tok, G).await.json();
    assert_eq!(member_view, owner);
    let web_view = as_user(
        &a,
        &member,
        Method::GET,
        &format!("{SETTINGS}?solution={G}"),
        None,
    )
    .await
    .json();
    assert_eq!(web_view, owner);
}

/// §6.1: `limit` и `memory` (в том числе в замене агента) сохраняются и попадают в аудит;
/// незнакомый агент и незнакомый режим — 400 без изменения выбора, ревизии и аудита.
#[tokio::test]
async fn put_stage2_modes_ok_unknown_400() {
    let a = server("put-limit").await;
    for (rev, body) in [
        (1, json!({"default": "limit"})),
        (2, json!({"agents": {"codex": "memory"}})),
    ] {
        let r = a.adm(Method::PUT, &put_uri(), Some(body), None).await;
        ok(&r, StatusCode::OK);
        assert_eq!(r.json()["rev"], rev);
    }
    for (body, text) in [
        (json!({"agents": {"gemini": "normal"}}), "незнакомый агент"),
        (json!({"default": "turbo"}), "некорректное тело"),
    ] {
        let r = a
            .adm(Method::PUT, &put_uri(), Some(body.clone()), None)
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
        assert!(r.text().contains(text), "{body}: {}", r.text());
    }
    let j = get_settings(&a, &a.token, G).await.json();
    assert_eq!(j["rev"], 2);
    assert_eq!(j["default"], "normal");
    assert_eq!(j["agents"], json!({"codex": "memory"}));
    assert_eq!(
        j["modes"],
        json!({"claude-code": "normal", "codex": "memory", "kimi-code": "normal"})
    );
    assert_eq!(audits(&a).await.len(), 2);
}

/// Решение контроллера M9.1: тело `PUT` — весь выбор, разбор строгий. Незнакомое поле (опечатка
/// `agent` вместо `agents`, поля ответа `GET` вроде `rev` и `modes`) — 400 с именем поля, выбор и
/// `rev` прежние, аудита нет.
#[tokio::test]
async fn put_unknown_field_400_keeps_choice() {
    let a = server("put-strict").await;
    let want = json!({"default": "normal", "agents": {"codex": "normal"}});
    let r = a
        .adm(Method::PUT, &put_uri(), Some(want.clone()), None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["rev"], 1);
    for (body, field) in [
        (json!({"agent": {"codex": "normal"}}), "agent"),
        (json!({"default": "normal", "rev": 1}), "rev"),
        (
            json!({"default": "normal", "modes": {"codex": "normal"}}),
            "modes",
        ),
    ] {
        let r = a
            .adm(Method::PUT, &put_uri(), Some(body.clone()), None)
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
        let text = r.text();
        assert!(text.contains("некорректное тело"), "{body}: {text}");
        assert!(text.contains(&format!("`{field}`")), "{body}: {text}");
    }
    let j = get_settings(&a, &a.token, G).await.json();
    assert_eq!(j["rev"], 1, "{j}");
    assert_eq!(j["agents"], json!({"codex": "normal"}), "{j}");
    assert_eq!(audits(&a).await.len(), 1);
}

/// Решение исполнителя M9.1 (§11.4: любой токен — агентский): `PUT` токеном — 403 с советом
/// про WebUI, значение не меняется.
#[tokio::test]
async fn put_agent_token_403() {
    let a = server("put-token").await;
    let r = a
        .t(
            Method::PUT,
            &put_uri(),
            Some(json!({"default": "normal", "agents": {"codex": "normal"}})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    assert!(r.text().contains("Контекст агентов"), "{}", r.text());
    let j = get_settings(&a, &a.token, G).await.json();
    assert_eq!(j["rev"], 0, "{j}");
    assert_eq!(j["agents"], json!({}), "{j}");
    assert!(audits(&a).await.is_empty());
}

/// Доступ — как `space_scope` для чужого решения: у пользователя без запроса доступа к решению
/// администратора `PUT` сессией WebUI и `GET` — 404, с неодобренным запросом — 403
/// `solution-access`; его строка режимов не появилась.
#[tokio::test]
async fn put_no_access_404_or_403() {
    let a = server("put-no-access").await;
    let s = user_session(&a, "chuzhoi").await;
    let r = as_user(
        &a,
        &s,
        Method::PUT,
        &put_uri(),
        Some(json!({"default": "normal"})),
    )
    .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = as_user(
        &a,
        &s,
        Method::GET,
        &format!("{SETTINGS}?solution={G}"),
        None,
    )
    .await;
    ok(&r, StatusCode::NOT_FOUND);
    let tok = a.issue(&s.2, "rw").await;
    let r = get_settings(&a, &tok, G).await;
    ok(&r, StatusCode::NOT_FOUND);
    // запрос доступа ещё не одобрен — 403 `solution-access` и токену, и сессии
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Посредник"})),
        )
        .await;
    ok(&r, StatusCode::ACCEPTED);
    let r = get_settings(&a, &tok, G).await;
    problem(&r, StatusCode::FORBIDDEN, "solution-access");
    let r = as_user(
        &a,
        &s,
        Method::PUT,
        &put_uri(),
        Some(json!({"default": "normal"})),
    )
    .await;
    problem(&r, StatusCode::FORBIDDEN, "solution-access");
    let uid: zam_core::Id = s.2.parse().unwrap();
    let rows = a.st.system.user_settings(uid).await.unwrap();
    assert!(
        rows.iter().all(|(k, _)| !k.starts_with("proxy.")),
        "{rows:?}"
    );
    // не GUID в пути — 404, а не личное пространство
    let r = a
        .adm(
            Method::PUT,
            "/api/v1/solutions/rules/proxy",
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::NOT_FOUND);
}

/// `/recall(session_start)` с решением — `hooks.proxy {modes, available}` с общим режимом решения;
/// без решения поля нет.
#[tokio::test]
async fn recall_session_start_has_hooks_proxy() {
    let a = server("recall-hooks").await;
    let j = session_start(&a, Some(G)).await;
    assert_eq!(
        j["hooks"]["proxy"],
        json!({"modes": {"default": "normal", "agents": {}, "limit_tokens": {}},
               "available": ["normal", "limit", "memory"]}),
        "{j}"
    );
    let r = a
        .adm(
            Method::PUT,
            &put_uri(),
            Some(json!({"agents": {"kimi-code": "normal"}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let j = session_start(&a, Some(G)).await;
    assert_eq!(
        j["hooks"]["proxy"]["modes"]["agents"],
        json!({"kimi-code": "normal"}),
        "{j}"
    );
    let j = session_start(&a, None).await;
    assert!(j["hooks"].is_object(), "{j}");
    assert!(j["hooks"].get("proxy").is_none(), "{j}");
}

/// §6.1: умолчание администратора `proxy.default_enabled` — нет строки `false`; `PATCH` пишет
/// строку `settings`, значение действует сразу, аудит `settings.update {key, from, to}` (то же
/// значение — без аудита); `GET /agent-setup` отдаёт `proxy.default_enabled`; незнакомое поле —
/// 400; токену — 403.
#[tokio::test]
async fn admin_proxy_default_patch_audit() {
    let a = server("admin-default").await;
    let r = a.adm(Method::GET, ADMIN_SETTINGS, None, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["proxy"], json!({"default_enabled": false}));
    assert!(!a.st.proxy_default());
    assert_eq!(
        agent_setup(&a).await["proxy"],
        json!({"default_enabled": false})
    );
    let patch = json!({"proxy": {"default_enabled": true}});
    let r = a
        .adm(Method::PATCH, ADMIN_SETTINGS, Some(patch.clone()), None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["proxy"]["default_enabled"], true);
    assert!(a.st.proxy_default());
    assert_eq!(
        a.st.system
            .get_setting::<bool>(zam_core::proxy::DEFAULT_ENABLED_KEY)
            .await
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        default_audits(&a).await,
        [json!({"key": "proxy.default_enabled", "from": false, "to": true})]
    );
    // то же значение — без аудита
    let r = a
        .adm(Method::PATCH, ADMIN_SETTINGS, Some(patch), None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(default_audits(&a).await.len(), 1);
    assert_eq!(
        agent_setup(&a).await["proxy"],
        json!({"default_enabled": true})
    );
    for bad in [
        json!({"proxy": {"default": true}}),
        json!({"proxy": {"default_enabled": "yes"}}),
        json!({"proxy": {}}),
    ] {
        let r = a
            .adm(Method::PATCH, ADMIN_SETTINGS, Some(bad.clone()), None)
            .await;
        ok(&r, StatusCode::BAD_REQUEST);
    }
    let r = a
        .t(
            Method::PATCH,
            ADMIN_SETTINGS,
            Some(json!({"proxy": {"default_enabled": false}})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    assert!(a.st.proxy_default());
}

/// Review Focus 4: строки `proxy.project.*` в `user_settings` (и нечитаемая) не меняют прежних
/// ответов: `GET /auth/settings` — 200 с теми же полями, `/recall(session_start)` — 200 с теми же
/// `hooks.<тип>`; нечитаемое значение режимов — «Обычный».
#[tokio::test]
async fn proxy_project_rows_do_not_break_user_flags() {
    let a = server("rows-flags").await;
    let r = a
        .adm(Method::GET, "/api/v1/auth/settings", None, None)
        .await;
    ok(&r, StatusCode::OK);
    let settings_before = r.json();
    let hooks_before = session_start(&a, None).await["hooks"].clone();
    let r = a
        .adm(
            Method::PUT,
            &put_uri(),
            Some(json!({"agents": {"codex": "normal"}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    // строка другого решения в форме, которую эта версия не разбирает (откат с будущей версии)
    a.st.system
        .set_user_settings(
            a.st.admin_id,
            vec![(
                "proxy.project.0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405171".to_string(),
                json!({"default": "turbo", "rev": 9}),
            )],
        )
        .await
        .unwrap();
    a.st.user_flags.invalidate(a.st.admin_id);
    let r = a
        .adm(Method::GET, "/api/v1/auth/settings", None, None)
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json(), settings_before);
    let j = session_start(&a, None).await;
    assert_eq!(j["hooks"], hooks_before, "{j}");
    let j = session_start(&a, Some(G)).await;
    assert_eq!(
        j["hooks"]["proxy"]["modes"]["agents"],
        json!({"codex": "normal"}),
        "{j}"
    );
    for (k, v) in hooks_before.as_object().unwrap() {
        assert_eq!(&j["hooks"][k], v, "{k}: {j}");
    }
    // `PATCH /auth/settings` прежних ключей — как раньше
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/auth/settings",
            Some(json!({"ideas": {"mode": "propose"}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = a
        .adm(Method::GET, "/api/v1/auth/settings", None, None)
        .await;
    assert_eq!(r.json()["ideas"]["mode"], "propose");
}
