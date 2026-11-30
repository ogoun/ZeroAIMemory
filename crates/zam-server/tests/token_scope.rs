//! Токены по проектам (M8.2 §1, спецификация `docs/specs/2026-11-30-m8.2-tokens-cleanup.md`):
//! выпуск с областью и проверки 400, списки токенов, 403 `/problems/token-scope` по адресу,
//! молчаливое исключение в списках и поиске, Rules любому токену, Knowledge и Vault по признаку,
//! `POST /solutions`, `/recall`, сессии; токены «всё» — без изменений.
//!
//! Пользователи: A — владелец решений X и Y, участник решения Z; B — владелец Z; C —
//! посторонний; администратор — cookie.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, problem};
use serde_json::{Value, json};
use zam_core::SolutionGuid;

const GX: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a01";
const GY: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a02";
const GZ: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9a03";
/// Слово во всех пространствах A.
const WORD: &str = "броненосцезавр";
const SCOPE_HINT: &str = "«Аккаунт» → «Мои токены»";

struct W {
    a: Api,
    a_id: String,
    a_tok: String,
    b_tok: String,
    c_id: String,
}

/// Узлы мира.
struct Nodes {
    x: String,
    y: String,
    z: String,
    knowledge: String,
    rules: String,
}

fn sid(r: &Resp) -> String {
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

impl W {
    async fn req(&self, tok: &str, m: Method, uri: &str, body: Option<Value>) -> Resp {
        self.a.tok(tok, m, uri, body).await
    }
    async fn get(&self, tok: &str, uri: &str) -> Resp {
        self.req(tok, Method::GET, uri, None).await
    }
    async fn register(&self, tok: &str, guid: &str, name: &str) -> Resp {
        self.req(
            tok,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({ "agent_solution_id": guid, "name": name })),
        )
        .await
    }
    async fn note(&self, tok: &str, space: &str, path: &str) -> String {
        let content = format!("# {path}\n\nЗаметка про {WORD}.\n");
        sid(&self
            .req(
                tok,
                Method::POST,
                "/api/v1/nodes",
                Some(json!({"space": space, "path": path, "kind": "note", "content": content})),
            )
            .await)
    }
    /// Выпуск администратором токена пользователя `user` с телом `body` (имя добавляется).
    async fn issue_raw(&self, user: &str, mut body: Value) -> Resp {
        body["name"] = json!("агент");
        self.a
            .adm(
                Method::POST,
                &format!("/api/v1/admin/users/{user}/tokens"),
                Some(body),
                None,
            )
            .await
    }
    /// Токен пользователя A с областью `scope`.
    async fn scoped(&self, scope: Value) -> String {
        let r = self.issue_raw(&self.a_id, json!({ "scope": scope })).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        r.json()["plaintext"].as_str().unwrap().to_string()
    }
    async fn search(&self, tok: &str, scope: Value) -> Value {
        let r = self
            .req(
                tok,
                Method::POST,
                "/api/v1/search",
                Some(json!({"query": WORD, "scope": scope})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        r.json()
    }
}

/// A — владелец X и Y, участник Z (владелец B); заметки со словом [`WORD`] в X, Y, Z,
/// Knowledge и Rules A.
async fn world(name: &str) -> (W, Nodes) {
    let a = api(&format!("token-scope-{name}"), |_| {}).await;
    let (a_id, a_tok) = a.new_user("Анна").await;
    let (b_id, b_tok) = a.new_user("Борис").await;
    let (c_id, _) = a.new_user("Вера").await;
    let _ = b_id;
    let w = W {
        a,
        a_id,
        a_tok,
        b_tok,
        c_id,
    };
    for (g, n) in [(GX, "Икс"), (GY, "Игрек")] {
        let r = w.register(&w.a_tok, g, n).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    let r = w.register(&w.b_tok, GZ, "Зет").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(
        w.register(&w.a_tok, GZ, "Зет").await.status,
        StatusCode::ACCEPTED
    );
    w.a.set_access(&w.b_tok, GZ, &w.a_id, "rw").await;
    let rules = sid(&w
        .a
        .adm(
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "rules", "path": "правило", "kind": "note",
                        "content": format!("# Правило\n\nПро {WORD}.\n")})),
            Some(&w.a_id),
        )
        .await);
    let n = Nodes {
        x: w.note(&w.a_tok, GX, "икс").await,
        y: w.note(&w.a_tok, GY, "игрек").await,
        z: w.note(&w.b_tok, GZ, "зет").await,
        knowledge: w.note(&w.a_tok, "knowledge", "знание").await,
        rules,
    };
    (w, n)
}

fn node_ids(j: &Value) -> Vec<String> {
    let mut v: Vec<String> = j["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{j}"))
        .iter()
        .filter_map(|i| i["node_id"].as_str().map(str::to_string))
        .collect();
    v.sort();
    v.dedup();
    v
}

fn sorted(v: &[&String]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

/// Отказ области токена: 403 `/problems/token-scope`, `detail` с советом.
#[track_caller]
fn denied(r: &Resp) -> Value {
    problem(r, StatusCode::FORBIDDEN, "token-scope");
    let j = r.json();
    assert!(
        j["detail"].as_str().unwrap().contains(SCOPE_HINT)
            || j["detail"]
                .as_str()
                .unwrap()
                .starts_with("ограниченный токен не подключает новые проекты"),
        "{j}"
    );
    j
}

/// Выпуск (M8.2 §1.3): нет поля и `null` — «всё»; повторы GUID убираются; пустая область,
/// не GUID, неизвестное решение, решение без доступа, лишнее поле — 400; списки — `scope` с
/// именами; `/health.features` — `token_scope`.
#[tokio::test]
async fn issue_scope_validation_and_lists() {
    let (w, _) = world("issue").await;
    for body in [json!({}), json!({"scope": null})] {
        let r = w.issue_raw(&w.a_id, body).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        assert_eq!(r.json()["info"]["scope"], Value::Null);
    }
    let r = w
        .issue_raw(
            &w.a_id,
            json!({"scope": {"solutions": [GX, GX.to_uppercase(), GZ], "knowledge": false}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(
        r.json()["info"]["scope"],
        json!({"solutions": [{"guid": GX, "name": "Икс"}, {"guid": GZ, "name": "Зет"}],
               "knowledge": false})
    );
    let unknown = SolutionGuid::new_v7().to_string();
    for (body, needle) in [
        (json!({"solutions": [], "knowledge": false}), "ни к чему"),
        (json!({}), "ни к чему"),
        (json!({"solutions": ["не-guid"]}), "не GUID"),
        (
            json!({"solutions": [unknown.clone()], "knowledge": true}),
            unknown.as_str(),
        ),
        (json!({"solution": [GX]}), "unknown field"),
    ] {
        let r = w.issue_raw(&w.a_id, json!({ "scope": body })).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.text());
        assert!(
            r.json()["detail"].as_str().unwrap().contains(needle),
            "{}",
            r.text()
        );
    }
    // решение без доступа пользователя (C не участник X) — 400 с перечнем
    let r = w
        .issue_raw(
            &w.c_id,
            json!({"scope": {"solutions": [GX], "knowledge": true}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    assert!(
        r.json()["detail"].as_str().unwrap().contains(GX),
        "{}",
        r.text()
    );
    // список администратора: `scope` у ограниченного, `null` у прочих
    let r =
        w.a.adm(
            Method::GET,
            &format!("/api/v1/admin/users/{}/tokens", w.a_id),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let list = r.json();
    let scopes: Vec<&Value> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["scope"])
        .collect();
    assert_eq!(scopes.iter().filter(|s| s.is_null()).count(), 3, "{list}");
    assert!(
        scopes.iter().any(|s| s["solutions"][0]["name"] == "Икс"),
        "{list}"
    );
    // свой выпуск сессии WebUI (`POST /auth/tokens`): решение пользователя администратора
    let g = SolutionGuid::new_v7().to_string();
    let r = w.register(&w.a.token, &g, "Своё").await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r =
        w.a.adm(
            Method::POST,
            "/api/v1/auth/tokens",
            Some(json!({"name": "своё", "scope": {"solutions": [g], "knowledge": true}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r =
        w.a.adm(Method::GET, "/api/v1/auth/tokens", None, None)
            .await;
    let own = r.json();
    assert!(
        own.as_array().unwrap().iter().any(|t| t["scope"]
            == json!({"solutions": [{"guid": g, "name": "Своё"}],
                                          "knowledge": true})),
        "{own}"
    );
    // чужое решение в своём выпуске — 400
    let r =
        w.a.adm(
            Method::POST,
            "/api/v1/auth/tokens",
            Some(json!({"name": "чужое", "scope": {"solutions": [GX]}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let h = w.a.t(Method::GET, "/api/v1/health", None).await;
    assert!(
        h.json()["features"]
            .as_array()
            .unwrap()
            .contains(&json!("token_scope")),
        "{}",
        h.text()
    );
}

/// Прямой адрес вне области — 403 `token-scope` с именем проекта; Rules — любому токену;
/// Human — 404; Knowledge — по признаку; токен «всё» — как раньше.
#[tokio::test]
async fn direct_address_outside_scope_is_403() {
    let (w, n) = world("direct").await;
    let lx = w
        .scoped(json!({"solutions": [GX], "knowledge": false}))
        .await;
    let lk = w.scoped(json!({"solutions": [], "knowledge": true})).await;
    let j = denied(&w.get(&lx, &format!("/api/v1/spaces/{GY}/tree")).await);
    assert!(j["detail"].as_str().unwrap().contains("«Игрек»"), "{j}");
    assert_eq!(j["agent_solution_id"], GY, "{j}");
    let j = denied(&w.get(&lx, "/api/v1/spaces/knowledge/tree").await);
    assert!(
        j["detail"]
            .as_str()
            .unwrap()
            .starts_with("токен без глобальной области"),
        "{j}"
    );
    assert_eq!(
        w.get(&lx, "/api/v1/spaces/rules/tree").await.status,
        StatusCode::OK
    );
    assert_eq!(
        w.get(&lx, "/api/v1/spaces/human/tree").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.get(&lx, &format!("/api/v1/spaces/{GX}/tree"))
            .await
            .status,
        StatusCode::OK
    );
    // узел по id: свой проект вне области, Knowledge, чужое решение вне области — 403
    for id in [&n.y, &n.knowledge, &n.z] {
        denied(&w.get(&lx, &format!("/api/v1/nodes/{id}")).await);
    }
    for id in [&n.x, &n.rules] {
        let r = w.get(&lx, &format!("/api/v1/nodes/{id}")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    // запись в проект вне области — тоже 403 области (раньше режима)
    let r = w
        .req(
            &lx,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": GY, "path": "новое", "kind": "note", "content": "x"})),
        )
        .await;
    denied(&r);
    // Knowledge по признаку
    assert_eq!(
        w.get(&lk, "/api/v1/spaces/knowledge/tree").await.status,
        StatusCode::OK
    );
    denied(&w.get(&lk, &format!("/api/v1/spaces/{GX}/tree")).await);
    // экспорт по токену — то же правило
    denied(&w.get(&lx, &format!("/api/v1/spaces/{GY}/export")).await);
    // `POST /read` — ошибка элемента `token_scope`, ответ 200
    let r = w
        .req(
            &lx,
            Method::POST,
            "/api/v1/read",
            Some(json!({"items": [{"id": n.y}, {"id": n.x}], "format": "json"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    let items = j["items"].as_array().unwrap_or_else(|| panic!("{j}"));
    assert_eq!(items[0]["error"], "token_scope", "{j}");
    assert_eq!(items[0]["agent_solution_id"], GY, "{j}");
    assert!(items[1]["error"].is_null(), "{j}");
    // токен «всё» — без изменений
    for uri in [
        format!("/api/v1/spaces/{GY}/tree"),
        "/api/v1/spaces/knowledge/tree".to_string(),
        format!("/api/v1/nodes/{}", n.z),
    ] {
        let r = w.get(&w.a_tok, &uri).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.text());
    }
}

/// Списки и поиск молча исключают пространства вне области (без 403): `GET /spaces`,
/// `GET /solutions`, `POST /search` (решение запроса вне области — ещё предупреждение),
/// `GET /triggers`; участник чужого решения — по списку.
#[tokio::test]
async fn lists_and_search_exclude_silently() {
    let (w, n) = world("lists").await;
    let lx = w
        .scoped(json!({"solutions": [GX], "knowledge": false}))
        .await;
    let lz = w
        .scoped(json!({"solutions": [GZ], "knowledge": false}))
        .await;
    let spaces = |j: Value| -> Vec<String> {
        let mut v: Vec<String> = j["spaces"]
            .as_array()
            .unwrap_or_else(|| panic!("{j}"))
            .iter()
            .map(|s| {
                s["agent_solution_id"]
                    .as_str()
                    .map_or_else(|| s["kind"].as_str().unwrap().to_string(), str::to_string)
            })
            .collect();
        v.sort();
        v
    };
    let r = w.get(&lx, "/api/v1/spaces").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(spaces(r.json()), vec![GX.to_string(), "rules".to_string()]);
    let r = w.get(&lz, "/api/v1/spaces").await;
    assert_eq!(spaces(r.json()), vec![GZ.to_string(), "rules".to_string()]);
    let all = spaces(w.get(&w.a_tok, "/api/v1/spaces").await.json());
    assert_eq!(
        all,
        vec![
            GX.to_string(),
            GY.to_string(),
            GZ.to_string(),
            "knowledge".to_string(),
            "rules".to_string()
        ]
    );
    let sols = |j: Value| -> Vec<String> {
        j.as_array()
            .unwrap_or_else(|| panic!("{j}"))
            .iter()
            .map(|s| s["agent_solution_id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(sols(w.get(&lx, "/api/v1/solutions").await.json()), vec![GX]);
    assert_eq!(sols(w.get(&lz, "/api/v1/solutions").await.json()), vec![GZ]);
    // поиск по всем решениям: только X (Z — у lz) и Rules; Knowledge, Y — нет
    let j = w.search(&lx, json!({"all_solutions": true})).await;
    assert_eq!(node_ids(&j), sorted(&[&n.x, &n.rules]), "{j}");
    assert_eq!(j["warnings"], json!([]), "{j}");
    let j = w.search(&lz, json!({"all_solutions": true})).await;
    assert_eq!(node_ids(&j), sorted(&[&n.z, &n.rules]), "{j}");
    // решение запроса вне области — исключено с предупреждением, без 403
    let j = w.search(&lx, json!({"solution": GY})).await;
    assert_eq!(node_ids(&j), sorted(&[&n.rules]), "{j}");
    assert_eq!(
        j["warnings"],
        json!(["solution outside token scope"]),
        "{j}"
    );
    // явный список пространств — вне области пропускаются
    let j = w
        .search(&lx, json!({"spaces": [GX, GY, GZ, "knowledge"]}))
        .await;
    assert_eq!(node_ids(&j), sorted(&[&n.x]), "{j}");
    // токен «всё» — всё, как раньше
    let j = w.search(&w.a_tok, json!({"all_solutions": true})).await;
    assert_eq!(
        node_ids(&j),
        sorted(&[&n.x, &n.y, &n.z, &n.knowledge, &n.rules]),
        "{j}"
    );
    // триггеры: решение вне области — предупреждение
    let r = w.get(&lx, &format!("/api/v1/triggers?solution={GY}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(
        r.json()["warnings"],
        json!(["solution outside token scope"]),
        "{}",
        r.text()
    );
    // граф: связи узла X с Y и Knowledge токен «всё» видит, ограниченный — нет
    for dst in [&n.y, &n.knowledge] {
        let r = w
            .req(
                &w.a_tok,
                Method::POST,
                "/api/v1/edges",
                Some(json!({"src": format!("n:{}", n.x), "type": "mentions",
                            "dst": format!("n:{dst}")})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    let uri = format!("/api/v1/graph?node={}&depth=2", n.x);
    let r = w.get(&lx, &uri).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let text = r.text();
    for id in [&n.y, &n.knowledge] {
        assert!(!text.contains(id.as_str()), "{text}");
    }
    let text = w.get(&w.a_tok, &uri).await.text();
    for id in [&n.y, &n.knowledge] {
        assert!(text.contains(id.as_str()), "{text}");
    }
}

/// `POST /solutions` ограниченным токеном: новый проект и запрос доступа — 403
/// `token-scope`, повтор регистрации своего решения из области — 200, вне области — 403 с
/// именем; `/recall` с проектом вне области — 403; сессии и Vault — по области.
#[tokio::test]
async fn solutions_recall_sessions_vault() {
    let (w, _) = world("solutions").await;
    let lx = w
        .scoped(json!({"solutions": [GX], "knowledge": false}))
        .await;
    let lk = w.scoped(json!({"solutions": [], "knowledge": true})).await;
    let fresh = SolutionGuid::new_v7().to_string();
    let j = denied(&w.register(&lx, &fresh, "Новый").await);
    assert_eq!(
        j["detail"],
        "ограниченный токен не подключает новые проекты: нужен токен на все проекты"
    );
    assert_eq!(w.register(&lx, GX, "Икс").await.status, StatusCode::OK);
    let j = denied(&w.register(&lx, GY, "Игрек").await);
    assert!(j["detail"].as_str().unwrap().contains("«Игрек»"), "{j}");
    // токен «всё» регистрирует новый проект, как раньше
    assert_eq!(
        w.register(&w.a_tok, &fresh, "Новый").await.status,
        StatusCode::CREATED
    );
    // `/recall`: проект запроса вне области — 403, в области — 200
    let recall = |tok: String, g: &'static str| {
        let w = &w;
        async move {
            w.req(
                &tok,
                Method::POST,
                "/api/v1/recall",
                Some(json!({"event": "session_start", "solution": g, "record": false})),
            )
            .await
        }
    };
    let j = denied(&recall(lx.clone(), GY).await);
    assert_eq!(j["agent_solution_id"], GY, "{j}");
    let r = recall(lx.clone(), GX).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = recall(w.a_tok.clone(), GY).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // сессии: регистрация с проектом вне области — 403; список — сессии области
    let session = |tok: &str, id: &str, g: &str| {
        let body = json!({"id": id, "agent": "claude", "solution": g});
        let tok = tok.to_string();
        let w = &w;
        async move {
            w.req(&tok, Method::POST, "/api/v1/sessions", Some(body))
                .await
        }
    };
    denied(&session(&lx, "s-y", GY).await);
    assert_eq!(session(&lx, "s-x", GX).await.status, StatusCode::CREATED);
    assert_eq!(
        session(&w.a_tok, "s-y2", GY).await.status,
        StatusCode::CREATED
    );
    let r = w.get(&lx, "/api/v1/sessions").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let ids: Vec<String> = r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, vec!["s-x".to_string()], "{}", r.text());
    denied(&w.get(&lx, "/api/v1/sessions/s-y2").await);
    assert_eq!(
        w.get(&w.a_tok, "/api/v1/sessions").await.json()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Vault: `knowledge` — по признаку, `solution` — по списку решений
    let vault = |space: &str, title: &str| {
        let uri = format!("/api/v1/spaces/{space}/vault");
        let body =
            json!({"title": title, "data": {"type": "host", "address": "build.example.com"}});
        let w = &w;
        async move { sid(&w.req(&w.a_tok, Method::POST, &uri, Some(body)).await) }
    };
    let vk = vault("knowledge", "хост личный").await;
    let vx = vault(GX, "хост проекта").await;
    denied(&w.get(&lx, "/api/v1/spaces/knowledge/vault").await);
    denied(&w.get(&lx, &format!("/api/v1/vault/{vk}")).await);
    let r = w.get(&lx, &format!("/api/v1/spaces/{GX}/vault")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        w.get(&lx, &format!("/api/v1/vault/{vx}")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        w.get(&lk, &format!("/api/v1/vault/{vk}")).await.status,
        StatusCode::OK
    );
    denied(&w.get(&lk, &format!("/api/v1/vault/{vx}")).await);
    assert_eq!(
        w.get(&w.a_tok, &format!("/api/v1/vault/{vk}")).await.status,
        StatusCode::OK
    );
}

/// Списки, читающие базу целиком, — по области: корзина и кэш выжимок (и выжимка по id вне
/// области — 403); источник выжимки вне области — 403.
#[tokio::test]
async fn whole_db_lists_filtered() {
    let (w, n) = world("whole").await;
    let lx = w
        .scoped(json!({"solutions": [GX], "knowledge": false}))
        .await;
    for id in [&n.y, &n.x] {
        let r = w
            .req(
                &w.a_tok,
                Method::DELETE,
                &format!("/api/v1/nodes/{id}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    }
    let trash = |tok: String| {
        let w = &w;
        async move {
            let j = w.get(&tok, "/api/v1/trash").await.json();
            let mut v: Vec<String> = j["items"]
                .as_array()
                .unwrap_or_else(|| panic!("{j}"))
                .iter()
                .map(|i| i["id"].as_str().unwrap().to_string())
                .collect();
            v.sort();
            v
        }
    };
    assert_eq!(trash(lx.clone()).await, sorted(&[&n.x]));
    assert_eq!(trash(w.a_tok.clone()).await, sorted(&[&n.x, &n.y]));
    // кэш выжимок: X и Knowledge
    let put = |solution: Option<&str>, src: &str| {
        let mut body = json!({"query": format!("вопрос {src}"), "summary": "ответ",
                              "sources": [{"id": src}]});
        if let Some(g) = solution {
            body["solution"] = json!(g);
        }
        let w = &w;
        async move {
            let r = w
                .req(&w.a_tok, Method::POST, "/api/v1/cache", Some(body))
                .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
            r.json()["id"].as_str().unwrap().to_string()
        }
    };
    let x2 = w.note(&w.a_tok, GX, "икс-2").await;
    put(Some(GX), &format!("n:{x2}")).await;
    let ck = put(None, &format!("n:{}", n.knowledge)).await;
    let list = |tok: String| {
        let w = &w;
        async move {
            let j = w.get(&tok, "/api/v1/cache").await.json();
            j["items"].as_array().unwrap_or_else(|| panic!("{j}")).len()
        }
    };
    assert_eq!(list(lx.clone()).await, 1);
    assert_eq!(list(w.a_tok.clone()).await, 2);
    denied(&w.get(&lx, &format!("/api/v1/cache/{ck}")).await);
    // источник выжимки вне области — 403
    let r = w
        .req(
            &lx,
            Method::POST,
            "/api/v1/cache",
            Some(json!({"query": "чужое", "summary": "s", "solution": GX,
                        "sources": [{"id": format!("n:{}", n.knowledge)}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
}

/// Дайджест (`brief` без задачи — мини-дайджест: правила, ловушки решения и Knowledge): у токена
/// без глобальной области ловушки Knowledge нет, ловушка проекта и Rules — есть; у токена «всё» —
/// и ловушка Knowledge.
#[tokio::test]
async fn digest_excludes_outside_scope() {
    let (w, _) = world("digest").await;
    let lx = w
        .scoped(json!({"solutions": [GX], "knowledge": false}))
        .await;
    let gotcha = |space: &str, title: &str| {
        let uri = format!("/api/v1/spaces/{space}/entries");
        let body = json!({"kind": "insight", "title": title, "body": "ловушка",
                          "data": {"kind": "gotcha"}});
        let w = &w;
        async move { sid(&w.req(&w.a_tok, Method::POST, &uri, Some(body)).await) }
    };
    let gx = gotcha(GX, "Ловушка проекта Икс").await;
    let gk = gotcha("knowledge", "Ловушка общая").await;
    let gy = gotcha(GY, "Ловушка проекта Игрек").await;
    let brief = |tok: String| {
        let w = &w;
        async move {
            let r = w
                .req(
                    &tok,
                    Method::POST,
                    "/api/v1/recall",
                    Some(json!({"event": "brief", "solution": GX, "record": false})),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text());
            r.json()["text"].as_str().unwrap_or_default().to_string()
        }
    };
    let t = brief(lx.clone()).await;
    assert!(t.contains("### Правила"), "{t}");
    assert!(t.contains(&format!("i:{gx}")), "{t}");
    for id in [&gk, &gy] {
        assert!(!t.contains(id.as_str()), "{t}");
    }
    let t = brief(w.a_tok.clone()).await;
    assert!(
        t.contains(&format!("i:{gx}")) && t.contains(&format!("i:{gk}")),
        "{t}"
    );
}
