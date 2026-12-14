//! Кандидаты в правила проекта и перенос правила (M9.1, правила проекта §8, §9): `POST /proposals`
//! с `scope: "project"` — цель, формы пути, отказы (нет решения, неизвестное, участник чужого
//! решения), проверки в пределах цели, карточка, принятие в цель и смена цели, `append_to` правила
//! другой цели, `rules_tokens` и `overlap` по цели; MCP `candidate.scope`; ночная работа `rules` с
//! целью `project`; кнопки и текст «Объяснить»; `POST /nodes/{id}/rule-move` — строки таблицы §9.
//!
//! Подставная модель — `common::mock_model` на `127.0.0.1` с `[works] allow_loopback = true`; ни
//! одного обращения к настоящей модели и сети. Тесты файла идут **по одному** (`SERIAL`): тестовые
//! точки ночи и исполнения общие для процесса.
mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, api, id, ok};
use common::mock_model::{MockModel, MockReply};
use common::models;
use common::reports::{G, web, world};
use jiff::SignedDuration;
use serde_json::{Value, json};
use zam_core::Id;
use zam_server::api::nodes::write::{RULE_MOVE_FOREIGN, RULE_MOVE_HUMAN_ONLY, RULE_MOVE_NOT_RULE};
use zam_server::config::ServerConfig;
use zam_server::works::rules::FOREIGN_SOLUTION_DETAIL;
use zam_server::works::{NightCtx, queue};
use zam_store::works::{self as store, WorkKind};

const PROPOSALS: &str = "/api/v1/proposals";
const RECALL: &str = "/api/v1/recall";
const WORKS: &str = "/api/v1/works";
const S1: &str = "project-rules-session-1";
/// Своё решение администратора.
const G1: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e51";
/// Второе своё решение администратора.
const G2: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e52";
/// Решения нет нигде.
const G_UNKNOWN: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e5f";
const SOLUTION_NAME: &str = "Решение";
const REASON: &str = "Правило поведения агента в этом проекте, а не факт продукта";

/// Тесты файла — по одному (см. модуль).
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Фиктивный ключ поставщика — склейкой во время выполнения (push protection).
fn key() -> String {
    format!("{}{}", "sk-", "projectRulesKeyNotReal0123")
}

/// Сервер теста: тик ночи — 1 ч (ночь его тиком не запускается), короткие сроки исполнения,
/// петля разрешена.
async fn server(name: &str) -> Api {
    zam_server::works::night::test_hooks::set_tick(Duration::from_secs(3600));
    zam_server::works::exec::test_hooks::set_call_timeout_ms(20_000);
    zam_server::works::exec::test_hooks::set_retry_delays_ms(10, 20);
    zam_server::works::exec::test_hooks::set_rate_unit_ms(1);
    api(&format!("project-rules-{name}"), |c: &mut ServerConfig| {
        c.works.allow_loopback = true;
    })
    .await
}

async fn db(a: &Api) -> zam_store::Db {
    a.st.users.get(a.st.admin_id).await.unwrap()
}

async fn space_id(a: &Api, kind: zam_store::SpaceKind) -> Id {
    zam_store::list_spaces(&db(a).await)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.kind == kind)
        .unwrap()
        .id
}

/// Решение `guid` администратора (токеном): id его пространства.
async fn solution(a: &Api, guid: &str, name: &str) -> Id {
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": guid, "name": name})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    zam_store::list_spaces(&db(a).await)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.solution_guid.as_deref() == Some(guid))
        .unwrap()
        .id
}

/// Режим исполнителя администратора; прочие виды (`probes`, тестовый `echo`) — `off`.
async fn set_mode(a: &Api, mode: &str) {
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/auth/settings",
            Some(json!({"works": {"mode": mode, "kinds": {"probes": "off", "echo": "off"}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
}

/// Кандидат токеном `tok` в сессии [`S1`]: тело — `{type: rule, path, content, reason}` и поля
/// `extra`; `h` — заголовки сверх сессии.
async fn propose(
    a: &Api,
    tok: &str,
    path: &str,
    content: &str,
    extra: Value,
    h: &[(&str, &str)],
) -> Resp {
    let mut body = json!({"type": "rule", "path": path, "content": content, "reason": REASON});
    if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    let mut headers = vec![("x-zam-session", S1)];
    headers.extend_from_slice(h);
    a.tok_h(tok, Method::POST, PROPOSALS, Some(body), &headers)
        .await
}

/// Кандидат в правила проекта [`G1`] первым токеном (`X-Zam-Solution`): 201, ссылка `o:<id>`.
async fn proposed_project(a: &Api, path: &str, content: &str) -> String {
    let r = propose(
        a,
        &a.token,
        path,
        content,
        json!({"scope": "project"}),
        &[("x-zam-solution", G1)],
    )
    .await;
    ok(&r, StatusCode::CREATED);
    r.json()["proposal"].as_str().unwrap().to_string()
}

/// Кандидат в Rules первым токеном: 201, ссылка `o:<id>`.
async fn proposed_all(a: &Api, path: &str, content: &str) -> String {
    let r = propose(a, &a.token, path, content, json!({}), &[]).await;
    ok(&r, StatusCode::CREATED);
    r.json()["proposal"].as_str().unwrap().to_string()
}

/// Карточка предложения человеку.
async fn card(a: &Api, o: &str) -> Value {
    let r = a
        .adm(Method::GET, &format!("{PROPOSALS}/{o}"), None, None)
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

/// «Принять» человеком с телом `body`.
async fn accept(a: &Api, o: &str, body: Value) -> Resp {
    a.adm(
        Method::POST,
        &format!("{PROPOSALS}/{o}/accept"),
        Some(body),
        None,
    )
    .await
}

/// Заметка человека (WebUI) в пространстве `space`: узел.
async fn human_note(a: &Api, space: &str, path: &str, content: &str) -> Value {
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": space, "path": path, "kind": "note", "content": content})),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    r.json()
}

/// Перенос правила человеком (администратор WebUI).
async fn rule_move(a: &Api, node: &str, body: Value) -> Resp {
    a.adm(
        Method::POST,
        &format!("/api/v1/nodes/{node}/rule-move"),
        Some(body),
        None,
    )
    .await
}

/// Узел базы администратора (и удалённый).
async fn node(a: &Api, id: &str) -> zam_store::Node {
    zam_store::get_node(&db(a).await, id.parse().unwrap())
        .await
        .unwrap()
}

/// Ответ 422 с текстом `detail`.
fn unprocessable(r: &Resp, detail: &str) {
    ok(r, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["detail"], detail, "{}", r.text());
}

/// Insight-аксиома (решение владельца) первым токеном в пространстве `space`: ссылка `i:<id>`.
async fn axiom(a: &Api, space: &str, title: &str) -> String {
    let r = a
        .t(
            Method::POST,
            &format!("/api/v1/spaces/{space}/entries"),
            Some(json!({"kind": "insight", "title": title,
                        "body": format!("{title}: подробности и следствия."),
                        "data": {"kind": "decision"}, "certainty": "axiom", "force": true})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

/// Ночь даты «сегодня» всех пользователей (режим агента окно не проверяет).
async fn night(a: &Api) {
    let d = zam_store::time::utc_today();
    let until = zam_store::time::now() + SignedDuration::from_hours(1);
    queue::night(&NightCtx::new(a.st.clone()), d, until)
        .await
        .unwrap();
}

/// JSON-RPC к `/mcp` первым токеном; `h` — заголовки; ответ — `result`.
async fn mcp(a: &Api, h: &[(&str, &str)], method: &str, params: Value) -> Value {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "memory.lan:7700")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::AUTHORIZATION, format!("Bearer {}", a.token));
    for (k, v) in h {
        b = b.header(*k, *v);
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let r = a.send(b.body(Body::from(body.to_string())).unwrap()).await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert!(j.get("error").is_none(), "ошибка JSON-RPC: {j}");
    j["result"].clone()
}

/// Вызов инструмента MCP: текст и `isError`.
async fn mcp_tool(a: &Api, h: &[(&str, &str)], name: &str, args: Value) -> (String, bool) {
    let r = mcp(a, h, "tools/call", json!({"name": name, "arguments": args})).await;
    (
        r["content"][0]["text"].as_str().unwrap_or("").to_string(),
        r["isError"].as_bool() == Some(true),
    )
}

/// Подключение администратора к подставной модели и режим `model`.
async fn connect(a: &Api, m: &MockModel) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/vault",
            Some(
                json!({"title": "llm", "data": {"type": "token", "url": m.base_url()},
                        "secret": key()}),
            ),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/auth/settings",
            Some(models::with(
                models::add_all(&json!({"protocol": "openai", "vault": "llm",
                                        "model": "mock-model", "max_tokens": 4000})),
                json!({"works": {"mode": "model"}}),
            )),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
}

/// Загрузка файла `a.txt` к заметке `node` сессией WebUI администратора (`POST /blobs`).
async fn upload(a: &Api, node: &str) -> Resp {
    const BOUNDARY: &str = "zam-rule-move-5c21";
    let mut b = Vec::new();
    b.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\n{node}\r\n")
            .as_bytes(),
    );
    b.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"a.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    b.extend_from_slice(b"data");
    b.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let r = Request::post("/api/v1/blobs")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .header(header::COOKIE, &a.cookie)
        .header("x-csrf-token", &a.csrf)
        .body(Body::from(b))
        .unwrap();
    a.send(r).await
}

// ---------------- §8.2: `POST /proposals` с целью ----------------

/// §8.2, §8.4: `POST /proposals {scope: "project"}` с `X-Zam-Solution` → 201; карточка — `scope:
/// "project"`, `solution`, `space` — пространство решения, `rules_tokens`; свои — тоже с целью;
/// счётчик `rules` — общий; кандидат без `scope` — как прежде, карточка `scope: "all"`.
#[tokio::test]
async fn project_candidate_rest() {
    let _g = SERIAL.lock().await;
    let a = server("rest").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    let o = proposed_project(
        &a,
        "solution:/rules/db/migrations",
        "Схему базы меняй только миграцией.",
    )
    .await;
    let c = card(&a, &o).await;
    assert_eq!(c["type"], "rule", "{c}");
    assert_eq!(c["scope"], "project", "{c}");
    assert_eq!(c["solution"], G1, "{c}");
    assert_eq!(c["space"], sol.to_string(), "{c}");
    assert_eq!(c["path"], "db/migrations", "{c}");
    assert_eq!(c["rules_tokens"]["now"], 0, "правил проекта ещё нет: {c}");
    assert!(c["rules_tokens"]["after"].as_u64().unwrap() > 0, "{c}");
    let r = a
        .t(Method::GET, &format!("{PROPOSALS}?author=me"), None)
        .await;
    ok(&r, StatusCode::OK);
    let mine = r.json()["proposals"][0].clone();
    assert_eq!(mine["id"], o.as_str());
    assert_eq!(mine["scope"], "project", "{mine}");
    assert_eq!(mine["solution"], G1, "{mine}");
    // прежний кандидат — без `scope`, карточка `all`
    let all = proposed_all(&a, "rules:/process/summary", "Итог задачи пиши в память.").await;
    let c = card(&a, &all).await;
    assert_eq!(c["scope"], "all", "{c}");
    assert_eq!(c["solution"], Value::Null, "{c}");
    assert_eq!(
        c["space"],
        space_id(&a, zam_store::SpaceKind::Rules).await.to_string()
    );
    let r = a.t(Method::GET, &format!("{PROPOSALS}/counts"), None).await;
    assert_eq!(r.json()["rules"], 2, "{}", r.text());
    // человек кандидата не предлагает
    let r = a
        .adm(
            Method::POST,
            PROPOSALS,
            Some(
                json!({"type": "rule", "path": "a", "content": "Текст правила.",
                        "reason": REASON, "scope": "project", "solution": G1}),
            ),
            None,
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    assert_eq!(
        r.json()["detail"],
        "кандидата предлагает агент; человек пишет правило сам"
    );
}

/// §8.2: формы пути цели `project` — `solution:/rules/a`, `<GUID>:/rules/a` и `a` — один путь `a`
/// (тот же текст — прежнее предложение); `rules:/a` и путь не под `rules/` — 400; GUID пути не
/// решение цели — 400.
#[tokio::test]
async fn project_candidate_path_forms() {
    let _g = SERIAL.lock().await;
    let a = server("path-forms").await;
    solution(&a, G1, SOLUTION_NAME).await;
    solution(&a, G2, "Второе").await;
    let text = "Перед правкой схемы смотри журнал миграций.";
    let first = proposed_project(&a, "solution:/rules/a", text).await;
    let by_guid = format!("{G1}:/rules/a");
    for (path, extra, h) in [
        (
            by_guid.as_str(),
            json!({"scope": "project", "solution": G1}),
            &[][..],
        ),
        (
            "a",
            json!({"scope": "project"}),
            &[("x-zam-solution", G1)][..],
        ),
    ] {
        let r = propose(&a, &a.token, path, text, extra, h).await;
        ok(&r, StatusCode::OK);
        assert_eq!(r.json()["proposal"], first.as_str(), "{path}");
        assert_eq!(r.json()["existing"], true, "{path}");
    }
    assert_eq!(card(&a, &first).await["path"], "a");
    let wrong_guid = format!("{G2}:/rules/a");
    for path in [
        "rules:/a",
        "solution:/a",
        "solution:/Rules/a",
        wrong_guid.as_str(),
    ] {
        let r = propose(
            &a,
            &a.token,
            path,
            text,
            json!({"scope": "project", "solution": G1}),
            &[],
        )
        .await;
        ok(&r, StatusCode::BAD_REQUEST);
        assert!(
            r.json()["detail"].as_str().unwrap().contains("path"),
            "{path}: {}",
            r.text()
        );
    }
    // неизвестное значение цели — ошибка разбора тела
    let r = propose(&a, &a.token, "a", text, json!({"scope": "everywhere"}), &[]).await;
    assert!(r.status.is_client_error(), "{}", r.text());
}

/// §8.2: цель `project` без `solution` и без `X-Zam-Solution` — 400 с подсказкой.
#[tokio::test]
async fn project_candidate_no_solution_400() {
    let _g = SERIAL.lock().await;
    let a = server("no-solution").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let r = propose(
        &a,
        &a.token,
        "a",
        "Текст правила проекта.",
        json!({"scope": "project"}),
        &[],
    )
    .await;
    ok(&r, StatusCode::BAD_REQUEST);
    assert_eq!(
        r.json()["detail"],
        "scope: project — укажите solution (GUID решения) или заголовок X-Zam-Solution"
    );
}

/// §8.2: решения нет в реестре — 404; ничего не записано.
#[tokio::test]
async fn project_candidate_unknown_404() {
    let _g = SERIAL.lock().await;
    let a = server("unknown").await;
    let r = propose(
        &a,
        &a.token,
        "a",
        "Текст правила проекта.",
        json!({"scope": "project", "solution": G_UNKNOWN}),
        &[],
    )
    .await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = a.t(Method::GET, &format!("{PROPOSALS}/counts"), None).await;
    assert_eq!(r.json()["rules"], 0, "{}", r.text());
}

/// §8.2 (Review Focus 8): участник чужого решения (`rw`) — 422 «правило проекта чужого решения
/// пишет человек в WebUI»; кандидат в Rules — своей базы, как прежде.
#[tokio::test]
async fn project_rules_member_candidate_422() {
    let _g = SERIAL.lock().await;
    let w = world("project-rules-member").await;
    let r = propose(
        &w.a,
        &w.rw.tok,
        "solution:/rules/a",
        "Текст правила чужого проекта.",
        json!({"scope": "project"}),
        &[("x-zam-solution", G)],
    )
    .await;
    unprocessable(&r, FOREIGN_SOLUTION_DETAIL);
    let r = propose(
        &w.a,
        &w.rw.tok,
        "a",
        "Текст правила чужого проекта.",
        json!({"scope": "project", "solution": G}),
        &[],
    )
    .await;
    unprocessable(&r, FOREIGN_SOLUTION_DETAIL);
    let r = propose(
        &w.a,
        &w.rw.tok,
        "rules:/a",
        "Текст общего правила.",
        json!({}),
        &[],
    )
    .await;
    ok(&r, StatusCode::CREATED);
}

/// §8.3: проверки — в пределах цели: путь занят в `rules/` решения — 409 `path_taken` с адресом
/// цели; тот же путь в Rules не мешает; почти-дубль правила проекта — 409 `rule_duplicate`, а в
/// Rules тот же текст — не дубль; одинаковый текст в `all` и `project` — два предложения.
#[tokio::test]
async fn project_candidate_checks_within_target() {
    let _g = SERIAL.lock().await;
    let a = server("checks").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let taken = human_note(
        &a,
        G1,
        "rules/db/migrations",
        "# Миграции\n\nСхему базы меняй только миграцией.",
    )
    .await;
    let review = human_note(
        &a,
        G1,
        "rules/review/code",
        "# Ревью кода\n\nСмотри только изменённые строки.",
    )
    .await;
    let r = propose(
        &a,
        &a.token,
        "db/migrations",
        "Новое правило о миграциях.",
        json!({"scope": "project"}),
        &[("x-zam-solution", G1)],
    )
    .await;
    ok(&r, StatusCode::CONFLICT);
    let v = r.json();
    assert_eq!(v["code"], "path_taken", "{v}");
    assert_eq!(v["node"], format!("n:{}", id(&taken)), "{v}");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("solution:/rules/db/migrations"),
        "{v}"
    );
    // тот же путь в Rules свободен
    proposed_all(&a, "db/migrations", "Новое правило о миграциях.").await;
    let dup = "# ревью  КОДА\n\nСмотри только изменённые строки.";
    let r = propose(
        &a,
        &a.token,
        "other/review",
        dup,
        json!({"scope": "project"}),
        &[("x-zam-solution", G1)],
    )
    .await;
    ok(&r, StatusCode::CONFLICT);
    let v = r.json();
    assert_eq!(v["code"], "rule_duplicate", "{v}");
    assert_eq!(v["similar"][0]["ref"], format!("n:{}", id(&review)), "{v}");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("похоже на правило проекта"),
        "{v}"
    );
    // общее правило и правило проекта друг другу не дубли
    proposed_all(&a, "other/review", dup).await;
    let same = "Сообщение коммита пиши в повелительном виде.";
    let o_all = proposed_all(&a, "same/rule", same).await;
    let o_project = proposed_project(&a, "same/rule", same).await;
    assert_ne!(o_all, o_project);
}

// ---------------- §8.5: принятие ----------------

/// §8.5: человек принимает кандидата проекта — заметка `rules/<путь>` в решении (ревизия
/// человека с сообщением «из предложения o:<id>»), предложение `accepted` с целью `project`;
/// токену — 403.
#[tokio::test]
async fn project_candidate_accept() {
    let _g = SERIAL.lock().await;
    let a = server("accept").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    let o = proposed_project(
        &a,
        "db/backups",
        "Перед миграцией делай резервную копию базы.",
    )
    .await;
    let r = a
        .t(
            Method::POST,
            &format!("{PROPOSALS}/{o}/accept"),
            Some(json!({})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    let r = accept(&a, &o, json!({})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["note"]["path"], "rules/db/backups", "{v}");
    assert_eq!(v["note"]["space_id"], sol.to_string(), "{v}");
    let p = &v["proposal"];
    assert_eq!(p["status"], "accepted", "{v}");
    assert_eq!(p["scope"], "project", "{v}");
    assert_eq!(p["solution"], G1, "{v}");
    assert_eq!(p["result_ref"], format!("n:{}", id(&v["note"])));
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/nodes/{}/revisions", id(&v["note"])),
            None,
            None,
        )
        .await;
    let rev = r.json()[0].clone();
    assert_eq!(rev["author_kind"], "human", "{rev}");
    assert!(
        rev["message"]
            .as_str()
            .unwrap()
            .contains(&format!("из предложения {o}")),
        "{rev}"
    );
}

/// §8.5: смена цели при принятии — предложение `all` с `{scope: "project", solution}` → заметка в
/// `rules/` решения, у карточки `scope: "project"` и пространство решения; обратно (`{scope:
/// "all"}`) — в Rules; `scope: project` без `solution` у предложения `all` — 400; чужого и
/// неизвестного решения — 404.
#[tokio::test]
async fn project_candidate_accept_change_target() {
    let _g = SERIAL.lock().await;
    let a = server("accept-change").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    let rules = space_id(&a, zam_store::SpaceKind::Rules).await;
    let o = proposed_all(&a, "change/one", "Тесты крейта запускай до коммита.").await;
    let r = accept(&a, &o, json!({"scope": "project"})).await;
    ok(&r, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["detail"], "solution: укажите GUID своего решения");
    let r = accept(&a, &o, json!({"scope": "all", "solution": G1})).await;
    ok(&r, StatusCode::BAD_REQUEST);
    let r = accept(&a, &o, json!({"scope": "project", "solution": G_UNKNOWN})).await;
    ok(&r, StatusCode::NOT_FOUND);
    let r = accept(&a, &o, json!({"scope": "project", "solution": G1})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["note"]["path"], "rules/change/one", "{v}");
    assert_eq!(v["note"]["space_id"], sol.to_string(), "{v}");
    assert_eq!(v["proposal"]["scope"], "project", "{v}");
    assert_eq!(v["proposal"]["solution"], G1, "{v}");
    assert_eq!(v["proposal"]["space"], sol.to_string(), "{v}");
    let o = proposed_project(&a, "change/two", "Логи прогонов храни в каталоге проекта.").await;
    let r = accept(&a, &o, json!({"scope": "all"})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["note"]["path"], "change/two", "{v}");
    assert_eq!(v["note"]["space_id"], rules.to_string(), "{v}");
    assert_eq!(v["proposal"]["scope"], "all", "{v}");
    assert_eq!(v["proposal"]["solution"], Value::Null, "{v}");
}

/// §8.5: `append_to` — правило выбранной цели: заметка Rules у кандидата проекта — 422 с
/// подсказкой; правило проекта — дописано, `decision_note` с адресом цели.
#[tokio::test]
async fn project_candidate_append_to_target() {
    let _g = SERIAL.lock().await;
    let a = server("append").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let general = human_note(
        &a,
        "rules",
        "db/style",
        "# Стиль SQL\n\nКлючевые слова — прописью.",
    )
    .await;
    let project = human_note(
        &a,
        G1,
        "rules/db/style",
        "# Стиль SQL проекта\n\nИмена таблиц — во множественном числе.",
    )
    .await;
    let o = proposed_project(&a, "db/naming", "Имена столбцов пиши в snake_case.").await;
    let r = accept(&a, &o, json!({"append_to": format!("n:{}", id(&general))})).await;
    unprocessable(
        &r,
        "append_to: такого правила нет в выбранной цели — выберите действующее правило",
    );
    let r = accept(&a, &o, json!({"append_to": format!("n:{}", id(&project))})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["proposal"]["status"], "accepted", "{v}");
    assert_eq!(v["proposal"]["result_ref"], format!("n:{}", id(&project)));
    assert_eq!(
        v["proposal"]["decision_note"],
        "дописано в solution:/rules/db/style"
    );
    let (_, text) = zam_store::node_content(&db(&a).await, id(&project).parse().unwrap(), None)
        .await
        .unwrap();
    assert!(
        text.trim_end()
            .ends_with("Имена столбцов пиши в snake_case."),
        "{text}"
    );
}

/// §8.4: `rules_tokens` и `overlap` карточки — по цели: у кандидата проекта заметка Rules не
/// считается и не пересекается; правило проекта — считается и пересекается (`path` — путь
/// правила); у кандидата в Rules с тем же текстом — наоборот.
#[tokio::test]
async fn project_candidate_get_tokens_overlap() {
    let _g = SERIAL.lock().await;
    let a = server("tokens-overlap").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let text = "# Процессы владельца\n\nПроцессы владельца (игры, редакторы) не завершай: \
                занятый файл обходи, а не убивай процесс.";
    let general = human_note(&a, "rules", "process/os", text).await;
    let content = "Свои процессы: не завершай чужие процессы владельца; занятый файл обходи.";
    let o = proposed_project(&a, "process/own", content).await;
    let c = card(&a, &o).await;
    assert_eq!(c["rules_tokens"]["now"], 0, "{c}");
    assert_eq!(c["overlap"], json!([]), "{c}");
    let project = human_note(&a, G1, "rules/process/os", text).await;
    let c = card(&a, &o).await;
    let now = c["rules_tokens"]["now"].as_u64().unwrap();
    assert!(now > 0, "{c}");
    assert!(c["rules_tokens"]["after"].as_u64().unwrap() > now, "{c}");
    let ov = c["overlap"].as_array().unwrap();
    assert_eq!(ov.len(), 1, "{c}");
    assert_eq!(ov[0]["node"], format!("n:{}", id(&project)));
    assert_eq!(ov[0]["path"], "process/os");
    let o = proposed_all(&a, "process/own", content).await;
    let c = card(&a, &o).await;
    let ov = c["overlap"].as_array().unwrap();
    assert_eq!(ov.len(), 1, "{c}");
    assert_eq!(ov[0]["node"], format!("n:{}", id(&general)));
}

// ---------------- §8.6: MCP ----------------

/// §8.6: `memory_write {path: "solution:/rules/a", candidate: {reason}}` — кандидат в правила
/// проекта решения из `X-Zam-Solution`; `<GUID>:/rules/…` — того решения; `scope: "all"` с путём
/// `solution:/…` и `scope: "project"` с `rules:/…` — ошибка аргумента; описание `candidate` — до
/// 300 символов, `scope` — в схеме.
#[tokio::test]
async fn mcp_candidate_scope() {
    let _g = SERIAL.lock().await;
    let a = server("mcp").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    let h = [
        ("x-zam-session", S1),
        ("x-zam-machine", "project-rules-box"),
        ("x-zam-solution", G1),
    ];
    let list = mcp(&a, &h, "tools/list", json!({})).await;
    let write = list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "memory_write")
        .unwrap()
        .clone();
    let cand = &write["inputSchema"]["properties"]["candidate"];
    let d = cand["description"].as_str().unwrap();
    assert!(d.chars().count() <= 300, "{} символов", d.chars().count());
    assert!(d.contains("solution:/rules/"), "{d}");
    assert_eq!(
        cand["properties"]["scope"],
        json!({"type": "string", "enum": ["all", "project"]})
    );
    let reason = json!({"reason": REASON});
    let (text, err) = mcp_tool(
        &a,
        &h,
        "memory_write",
        json!({"path": "solution:/rules/db/migrations",
               "content": "Схему базы меняй только миграцией.", "candidate": reason}),
    )
    .await;
    assert!(!err, "{text}");
    assert!(
        text.starts_with("Кандидат в правила проекта o:")
            && text.contains("solution:/rules/db/migrations — решает человек"),
        "{text}"
    );
    let o = text.split_whitespace().nth(4).unwrap().to_string();
    let c = card(&a, &o).await;
    assert_eq!(c["scope"], "project", "{c}");
    assert_eq!(c["solution"], G1, "{c}");
    assert_eq!(c["space"], sol.to_string(), "{c}");
    assert_eq!(c["session"], S1, "{c}");
    // GUID пути — без заголовка решения
    let (text, err) = mcp_tool(
        &a,
        &h[..2],
        "memory_write",
        json!({"path": format!("{G1}:/rules/db/backups"),
               "content": "Перед миграцией делай резервную копию.",
               "candidate": {"reason": REASON, "scope": "project"}}),
    )
    .await;
    assert!(
        !err && text.starts_with("Кандидат в правила проекта o:"),
        "{text}"
    );
    for bad in [
        json!({"path": "solution:/rules/x", "content": "т",
               "candidate": {"reason": REASON, "scope": "all"}}),
        json!({"path": "rules:/x", "content": "т",
               "candidate": {"reason": REASON, "scope": "project"}}),
    ] {
        let (text, err) = mcp_tool(&a, &h, "memory_write", bad.clone()).await;
        assert!(
            err && text.contains(
                "candidate.scope: project — путь solution:/rules/<путь>; all — rules:/<путь>"
            ),
            "{bad}: {text}"
        );
    }
    // путь решения не под `rules/` — не кандидат
    let (text, err) = mcp_tool(
        &a,
        &h,
        "memory_write",
        json!({"path": "solution:/notes/x", "content": "т", "candidate": reason}),
    )
    .await;
    assert!(err && text.contains("candidate"), "{text}");
    // Rules — как прежде
    let (text, err) = mcp_tool(
        &a,
        &h,
        "memory_write",
        json!({"path": "rules:/process/summary", "content": "Итог задачи пиши в память.",
               "candidate": {"reason": REASON}}),
    )
    .await;
    assert!(!err && text.starts_with("Кандидат в Rules o:"), "{text}");
}

// ---------------- §8.8: ночная работа `rules` ----------------

/// §8.8: источник — аксиома решения: в пакете строка `project: <имя>`, контекст `n="0"` перечисляет
/// правила проекта; итог `scope: "project"` — предложение в пространстве решения; `project` у
/// источника Knowledge — отказ элемента; итог элемента в журнале работы — со `scope`.
#[tokio::test]
async fn rules_work_project_scope() {
    let _g = SERIAL.lock().await;
    let a = server("work").await;
    set_mode(&a, "agent").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    human_note(
        &a,
        G1,
        "rules/db/migrations",
        "# Миграции\n\nСхему базы меняй только миграцией.",
    )
    .await;
    let k_axiom = axiom(&a, "knowledge", "Решение владельца о проверках").await;
    let s_axiom = axiom(&a, G1, "Решение проекта о резервных копиях").await;
    night(&a).await;
    let w = store::list(&db(&a).await, None, Some(WorkKind::Rules), 10)
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("работа rules");
    let n_of = |t: &str| {
        w.items
            .iter()
            .find(|i| i.target == t)
            .unwrap_or_else(|| panic!("{t} не в пакете: {:?}", w.items))
            .n
    };
    let (n_k, n_s) = (n_of(&k_axiom), n_of(&s_axiom));
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "work", "kind": "rules"})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    let text = r.json()["text"].as_str().unwrap().to_string();
    assert_eq!(
        text.matches(&format!("\nproject: {SOLUTION_NAME}")).count(),
        1,
        "строка project: — только у записи решения: {text}"
    );
    let ctx = text
        .split("<record n=\"0\"")
        .nth(1)
        .and_then(|s| s.split("</record>").next())
        .unwrap_or_else(|| panic!("нет записи n=0: {text}"));
    assert!(
        ctx.contains(&format!("- проект «{SOLUTION_NAME}»: db/migrations")),
        "{ctx}"
    );
    assert!(ctx.contains("Rules и правила проектов"), "{ctx}");
    let work = r.json()["work"].as_str().unwrap().to_string();
    let item = |n: usize, path: &str, content: &str| {
        json!({"n": n, "rule": {"path": path, "title": format!("Правило {path}"),
                                "content": content, "scope": "project"},
               "reason": REASON})
    };
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("{WORKS}/{work}/result"),
            Some(json!({"items": [
                item(n_s, "db/backups", "Перед миграцией делай резервную копию базы."),
                item(n_k, "process/checks", "Перед выпуском сверяйся со списком проверок."),
            ]})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["accepted"], json!([n_s]), "{v}");
    assert_eq!(v["rejected"][0]["n"], n_k, "{v}");
    assert!(
        v["rejected"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("scope project — только у записи решения (строка project:)"),
        "{v}"
    );
    let r = a
        .adm(Method::GET, &format!("{PROPOSALS}?type=rule"), None, None)
        .await;
    ok(&r, StatusCode::OK);
    let list = r.json()["proposals"].as_array().unwrap().clone();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["path"], "db/backups");
    assert_eq!(list[0]["scope"], "project");
    assert_eq!(list[0]["solution"], G1);
    assert_eq!(list[0]["space"], sol.to_string());
    let done = store::list(&db(&a).await, None, Some(WorkKind::Rules), 10)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.id == w.id)
        .unwrap();
    let res = done.result.unwrap();
    assert_eq!(
        res["accepted"][0]["item"]["rule"]["scope"], "project",
        "{res}"
    );
}

/// Раунд исправлений 1 задачи 18, M1: заметок Rules больше предела списка контекста — правила
/// проекта всё равно в записи `n="0"` (своя доля), Rules — остаток, не вошедшие — в хвосте «ещё
/// правил: N».
#[tokio::test]
async fn rules_context_project_share() {
    let _g = SERIAL.lock().await;
    let a = server("context-share").await;
    set_mode(&a, "agent").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let max = zam_server::works::rules::RULES_TITLES_MAX;
    for i in 0..=max {
        human_note(
            &a,
            "rules",
            &format!("r{i:02}/rule"),
            &format!("Правило номер {i}: поведение агента во всех проектах."),
        )
        .await;
    }
    human_note(
        &a,
        G1,
        "rules/db/migrations",
        "# Миграции\n\nСхему базы меняй только миграцией.",
    )
    .await;
    axiom(&a, G1, "Решение проекта о резервных копиях").await;
    night(&a).await;
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "work", "kind": "rules"})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    let text = r.json()["text"].as_str().unwrap().to_string();
    let ctx = text
        .split("<record n=\"0\"")
        .nth(1)
        .and_then(|s| s.split("</record>").next())
        .unwrap_or_else(|| panic!("нет записи n=0: {text}"));
    assert!(
        ctx.contains(&format!("- проект «{SOLUTION_NAME}»: db/migrations")),
        "{ctx}"
    );
    // Rules — без двух последних (одно место — правилу проекта), они — в хвосте
    assert!(ctx.contains(&format!("r{:02}/rule", max - 2)), "{ctx}");
    for i in [max - 1, max] {
        assert!(!ctx.contains(&format!("r{i:02}/rule")), "{i}: {ctx}");
    }
    assert!(ctx.contains("- ещё правил: 2"), "{ctx}");
}

/// При тесном токеновом пределе длинные общие Rules не вытесняют правило проекта: его доля
/// резервируется по токенам записи, а не только по числу строк; итог всё равно в пределе.
#[tokio::test]
async fn rules_context_project_token_share() {
    let _g = SERIAL.lock().await;
    let a = server("context-token-share").await;
    let rules = space_id(&a, zam_store::SpaceKind::Rules).await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    for i in 0..8 {
        human_note(
            &a,
            "rules",
            &format!("r{i:02}/{}", "длинное-имя-".repeat(8)),
            &format!(
                "---\nl0: {}\n---\n# Правило {i}",
                "Очень длинное пояснение. ".repeat(30)
            ),
        )
        .await;
    }
    human_note(
        &a,
        G1,
        "rules/db/migrations",
        "# Миграции\n\nСхему базы меняй только миграцией.",
    )
    .await;
    let budget = 400;
    let cap = budget / zam_server::works::rules::CONTEXT_BUDGET_SHARE;
    let candidate = zam_server::works::rules::context(
        &db(&a).await,
        rules,
        &[(sol, SOLUTION_NAME.into())],
        budget,
    )
    .await
    .unwrap()
    .expect("контекст правил");
    assert!(
        candidate
            .text
            .contains(&format!("проект «{SOLUTION_NAME}»: db/migrations")),
        "{}",
        candidate.text
    );
    let record = zam_server::works::package::record(0, &candidate);
    assert!(
        zam_store::count_tokens(&record) <= cap,
        "{} > {cap}: {record}",
        zam_store::count_tokens(&record)
    );
}

// ---------------- §8.9: «Объяснить» ----------------

/// §8.9: объяснение кандидата проекта — заголовок и строка токенов правил проекта, кнопки по
/// умолчанию «Добавить в правила проекта» и «Не добавлять» с именем проекта.
#[tokio::test]
async fn explain_project_rule_buttons() {
    let _g = SERIAL.lock().await;
    let m = MockModel::start();
    let a = server("explain").await;
    solution(&a, G1, SOLUTION_NAME).await;
    connect(&a, &m).await;
    let o = proposed_project(
        &a,
        "db/backups",
        "Перед миграцией делай резервную копию базы.",
    )
    .await;
    m.push(MockReply::chat(
        &json!({"items": [{"n": 1,
            "about": "Правило проекта о резервной копии базы перед миграцией.",
            "why": "Агент предложил его из решения проекта.",
            "actions": [{"button": "Добавить в правила проекта",
                         "effect": "правило будет в каждой сессии проекта"},
                        {"button": "Не добавлять", "effect": "правила проекта не меняются"}],
            "advice": "Добавьте: правило верно только для этого проекта.",
            "confidence": "высокая",
            "check": ["Есть ли в проекте миграции"]}]})
        .to_string(),
    ));
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{o}/explain"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["explain"]["work"]["state"], "done", "{}", r.text());
    let user = m.last().json()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    for want in [
        format!(
            "Объяснение кандидата в правила проекта «{SOLUTION_NAME}»: solution:/rules/db/backups"
        ),
        format!("кандидат в правила проекта «{SOLUTION_NAME}» solution:/rules/db/backups"),
        "Правила проекта в каждой сессии проекта: сейчас ~0 токенов, с правилом ~".to_string(),
        format!(
            "«Добавить в правила проекта» — правило будет в каждой сессии проекта «{SOLUTION_NAME}»"
        ),
        "«Не добавлять» — правила проекта не меняются; источник больше не предлагается".to_string(),
    ] {
        assert!(user.contains(&want), "нет «{want}»: {user}");
    }
    assert!(!user.contains("«Добавить в Rules»"), "{user}");
}

// ---------------- §9: перенос правила ----------------

/// §9: успех в обе стороны — Rules → правила проекта, проект → другое своё решение, проект →
/// Rules (тот же путь, источник которого в корзине): новая заметка ревизии 1 от человека с
/// сообщением «перенесено из <адрес> (n:<id>)», тот же текст; источник в корзине; аудит
/// `rule.move` без текста.
#[tokio::test]
async fn rule_move_both_ways() {
    let _g = SERIAL.lock().await;
    let a = server("move").await;
    let sol = solution(&a, G1, SOLUTION_NAME).await;
    let sol2 = solution(&a, G2, "Второе").await;
    let rules = space_id(&a, zam_store::SpaceKind::Rules).await;
    let text = "# Коммиты\n\nКоммить только явными путями.";
    let src = id(&human_note(&a, "rules", "process/commits", text).await);
    let (_, src_text) = zam_store::node_content(&db(&a).await, src.parse().unwrap(), None)
        .await
        .unwrap();
    let r = rule_move(&a, &src, json!({"to": "project", "solution": G1})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["from"], format!("n:{src}"), "{v}");
    let moved = id(&v["node"]);
    assert_eq!(v["node"]["path"], "rules/process/commits", "{v}");
    assert_eq!(v["node"]["space_id"], sol.to_string(), "{v}");
    assert_eq!(v["node"]["current_rev"], 1, "{v}");
    assert!(
        node(&a, &src).await.deleted_at.is_some(),
        "источник — в корзине"
    );
    let (_, moved_text) = zam_store::node_content(&db(&a).await, moved.parse().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(moved_text, src_text, "текст текущей ревизии источника");
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/nodes/{moved}/revisions"),
            None,
            None,
        )
        .await;
    let rev = r.json()[0].clone();
    assert_eq!(rev["author_kind"], "human", "{rev}");
    assert_eq!(
        rev["message"],
        format!("перенесено из rules:/process/commits (n:{src})"),
        "{rev}"
    );
    let r = a.adm(Method::GET, "/api/v1/admin/audit", None, None).await;
    let row = r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["action"] == "rule.move")
        .cloned()
        .expect("аудит rule.move");
    assert_eq!(row["details"]["from"], format!("n:{src}"), "{row}");
    assert_eq!(row["details"]["to"], format!("n:{moved}"), "{row}");
    assert_eq!(row["details"]["from_space"], rules.to_string(), "{row}");
    assert_eq!(row["details"]["to_space"], sol.to_string(), "{row}");
    assert!(!row.to_string().contains("явными путями"), "{row}");
    // проект → другое своё решение, с новым путём
    let r = rule_move(
        &a,
        &moved,
        json!({"to": "project", "solution": G2, "path": "git/commits"}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    let second = id(&v["node"]);
    assert_eq!(v["node"]["path"], "rules/git/commits", "{v}");
    assert_eq!(v["node"]["space_id"], sol2.to_string(), "{v}");
    assert!(node(&a, &moved).await.deleted_at.is_some());
    // проект → Rules по прежнему пути (источник прежнего переноса — в корзине)
    let r = rule_move(&a, &second, json!({"to": "all", "path": "process/commits"})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    let back = id(&v["node"]);
    assert_eq!(v["node"]["path"], "process/commits", "{v}");
    assert_eq!(v["node"]["space_id"], rules.to_string(), "{v}");
    let r = a
        .adm(
            Method::GET,
            &format!("/api/v1/nodes/{back}/revisions"),
            None,
            None,
        )
        .await;
    assert_eq!(
        r.json()[0]["message"],
        format!("перенесено из solution:/rules/git/commits (n:{second})")
    );
}

/// §9: путь занят в цели — 409 `{code: path_taken, path: <адрес>, node}`, обе стороны без
/// изменений; с другим `path` — перенос.
#[tokio::test]
async fn rule_move_path_taken_409() {
    let _g = SERIAL.lock().await;
    let a = server("move-taken").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let src = id(&human_note(&a, "rules", "x/taken", "Общее правило о проверках.").await);
    let busy = id(&human_note(&a, G1, "rules/x/taken", "Правило проекта о проверках.").await);
    let r = rule_move(&a, &src, json!({"to": "project", "solution": G1})).await;
    ok(&r, StatusCode::CONFLICT);
    let v = r.json();
    assert_eq!(v["code"], "path_taken", "{v}");
    assert_eq!(v["path"], "solution:/rules/x/taken", "{v}");
    assert_eq!(v["node"], format!("n:{busy}"), "{v}");
    assert_eq!(
        v["detail"],
        format!("путь solution:/rules/x/taken уже занят заметкой n:{busy} — передайте другой path")
    );
    let s = node(&a, &src).await;
    assert!(
        s.deleted_at.is_none() && s.current_rev == 1,
        "источник не тронут"
    );
    let b = node(&a, &busy).await;
    assert!(
        b.deleted_at.is_none() && b.current_rev == 1,
        "цель не тронута"
    );
    let r = rule_move(
        &a,
        &src,
        json!({"to": "project", "solution": G1, "path": "solution:/rules/x/general"}),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["node"]["path"], "rules/x/general");
}

/// §9: отказы 422 и 400 — папка, удалённая заметка, заметка не правило (Knowledge, решение не под
/// `rules/`), та же цель, вложения; `to: project` без `solution` — 400; неизвестное поле — 400.
#[tokio::test]
async fn rule_move_refusals() {
    let _g = SERIAL.lock().await;
    let a = server("move-refusals").await;
    solution(&a, G1, SOLUTION_NAME).await;
    let r = a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "rules", "path": "folder", "kind": "folder"})),
            None,
        )
        .await;
    ok(&r, StatusCode::CREATED);
    let folder = id(&r.json());
    let gone = id(&human_note(&a, "rules", "gone/rule", "Удалённое правило.").await);
    let r = a
        .adm(Method::DELETE, &format!("/api/v1/nodes/{gone}"), None, None)
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let knowledge = id(&human_note(&a, "knowledge", "notes/x", "Заметка знаний.").await);
    let plain = id(&human_note(&a, G1, "notes/x", "Заметка решения.").await);
    for n in [&folder, &gone, &knowledge, &plain] {
        let r = rule_move(&a, n, json!({"to": "project", "solution": G1})).await;
        unprocessable(&r, RULE_MOVE_NOT_RULE);
    }
    let general = id(&human_note(&a, "rules", "same/rule", "Общее правило.").await);
    let r = rule_move(&a, &general, json!({"to": "all"})).await;
    unprocessable(&r, "правило уже в этой цели");
    let project = id(&human_note(&a, G1, "rules/same/rule", "Правило проекта.").await);
    let r = rule_move(&a, &project, json!({"to": "project", "solution": G1})).await;
    unprocessable(&r, "правило уже в этой цели");
    let r = rule_move(&a, &general, json!({"to": "project"})).await;
    ok(&r, StatusCode::BAD_REQUEST);
    assert_eq!(r.json()["detail"], "solution: GUID своего решения");
    let r = rule_move(
        &a,
        &general,
        json!({"to": "project", "solution": G1, "x": 1}),
    )
    .await;
    ok(&r, StatusCode::BAD_REQUEST);
    let r = rule_move(
        &a,
        &general,
        json!({"to": "project", "solution": G_UNKNOWN}),
    )
    .await;
    ok(&r, StatusCode::NOT_FOUND);
    let with_file = id(&human_note(&a, "rules", "files/rule", "Правило с файлом.").await);
    let r = upload(&a, &with_file).await;
    assert!(r.status.is_success(), "{}", r.text());
    let r = rule_move(&a, &with_file, json!({"to": "project", "solution": G1})).await;
    unprocessable(&r, "у правила есть вложения — перенесите их вручную");
    assert!(node(&a, &with_file).await.deleted_at.is_none());
}

/// §9: только человек в своей базе — токену 403 (и владельцу); участник чужого решения не
/// переносит его правило и не переносит своё в чужое решение — 422.
#[tokio::test]
async fn rule_move_token_and_foreign() {
    let _g = SERIAL.lock().await;
    let w = world("project-rules-move-foreign").await;
    let r = web(
        &w.a,
        &w.o.web,
        Method::POST,
        "/api/v1/nodes",
        Some(json!({"space": G, "path": "rules/a", "kind": "note",
                    "content": "Правило проекта владельца."})),
    )
    .await;
    ok(&r, StatusCode::CREATED);
    let owners = id(&r.json());
    let body = json!({"to": "all"});
    let r =
        w.a.tok(
            &w.o.tok,
            Method::POST,
            &format!("/api/v1/nodes/{owners}/rule-move"),
            Some(body.clone()),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["detail"], RULE_MOVE_HUMAN_ONLY);
    let r = web(
        &w.a,
        &w.rw.web,
        Method::POST,
        &format!("/api/v1/nodes/{owners}/rule-move"),
        Some(body),
    )
    .await;
    unprocessable(&r, RULE_MOVE_FOREIGN);
    let r = web(
        &w.a,
        &w.rw.web,
        Method::POST,
        "/api/v1/nodes",
        Some(json!({"space": "rules", "path": "own/rule", "kind": "note",
                    "content": "Своё общее правило участника."})),
    )
    .await;
    ok(&r, StatusCode::CREATED);
    let own = id(&r.json());
    let r = web(
        &w.a,
        &w.rw.web,
        Method::POST,
        &format!("/api/v1/nodes/{own}/rule-move"),
        Some(json!({"to": "project", "solution": G})),
    )
    .await;
    unprocessable(&r, RULE_MOVE_FOREIGN);
    // владелец своей сессией — переносит
    let r = web(
        &w.a,
        &w.o.web,
        Method::POST,
        &format!("/api/v1/nodes/{owners}/rule-move"),
        Some(json!({"to": "all"})),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["node"]["path"], "a");
}
