//! Сессии агентов, `session_seen` в поиске и оценки полезности (§6.3, §9.3, §10.5, §12;
//! задача 5 M4); момент конца `at` у `PATCH /sessions/{id}` (M8.10 §7 п. 2). Сервер без моделей
//! (поиск — FTS).
//!
//! Пользователи общего решения: A — владелец, B — участник, C — посторонний.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use zam_core::{Id, TargetKind, TargetRef};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e52";
const SEARCH: &str = "/api/v1/search";

fn sess(id: &str) -> [(&str, &str); 1] {
    [("x-zam-session", id)]
}

async fn session(a: &Api, tok: &str, id: &str) -> Resp {
    a.tok(tok, Method::GET, &format!("/api/v1/sessions/{id}"), None)
        .await
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

/// Первый поиск с `X-Zam-Session` создаёт сессию; записи в память с заголовком (узел, запись
/// журнала, связь) увеличивают `memory_writes`, неудачная запись и чтение — нет; явные
/// `POST`/`PATCH`/`GET /sessions`; чужая сессия — 404.
#[tokio::test]
async fn implicit_session_on_header() {
    let a = api("sessions-implicit", |_| {}).await;
    let (_, other) = a.new_user("Пётр").await;
    let h = sess("agent-1");
    assert_eq!(
        session(&a, &a.token, "agent-1").await.status,
        StatusCode::NOT_FOUND
    );
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            SEARCH,
            Some(json!({"query": "ничего"})),
            &[("x-zam-session", "agent-1"), ("x-zam-machine", "box")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let s = session(&a, &a.token, "agent-1").await;
    assert_eq!(s.status, StatusCode::OK, "{}", s.text());
    let j = s.json();
    assert_eq!(j["id"], "agent-1");
    assert_eq!(j["machine"], "box");
    assert_eq!(j["memory_writes"], 0);
    assert!(j["ended_at"].is_null());
    for k in ["agent", "solution", "area", "started_at", "last_seen_at"] {
        assert!(j.get(k).is_some(), "{k}: {j}");
    }

    // записи в память
    let n = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "a", "kind": "note", "content": "# A\n"})),
            &h,
        )
        .await;
    assert_eq!(n.status, StatusCode::CREATED, "{}", n.text());
    let n2 = a.note("knowledge", "b", "# B\n").await;
    let e = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(
                json!({"kind": "insight", "title": "LF в скриптах", "body": "x",
                        "data": {"kind": "gotcha"}, "scope": "global"}),
            ),
            &h,
        )
        .await;
    assert_eq!(e.status, StatusCode::CREATED, "{}", e.text());
    let edge = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/edges",
            Some(json!({"src": format!("n:{}", id(&n.json())),
                        "dst": format!("n:{}", id(&n2)), "type": "relates_to"})),
            &h,
        )
        .await;
    assert_eq!(edge.status, StatusCode::CREATED, "{}", edge.text());
    // неудачная запись и чтение не считаются
    let bad = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "a", "kind": "note", "content": "# A\n"})),
            &h,
        )
        .await;
    assert!(!bad.status.is_success());
    let read = a
        .tok_h(
            &a.token,
            Method::GET,
            &format!("/api/v1/nodes/{}", id(&n2)),
            None,
            &h,
        )
        .await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(
        session(&a, &a.token, "agent-1").await.json()["memory_writes"],
        3
    );
    // запись с новой сессией создаёт её
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "c", "kind": "note", "content": "# C\n"})),
            &sess("agent-2"),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(
        session(&a, &a.token, "agent-2").await.json()["memory_writes"],
        1
    );

    // чужая сессия не видна
    assert_eq!(
        session(&a, &other, "agent-1").await.status,
        StatusCode::NOT_FOUND
    );

    // явное создание: без id — UUIDv7
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"agent": "codex", "solution": G, "area": "svc"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let new_id = r.json()["id"].as_str().unwrap().to_string();
    assert_eq!(uuid::Uuid::parse_str(&new_id).unwrap().get_version_num(), 7);
    let j = session(&a, &a.token, &new_id).await.json();
    assert_eq!(
        (j["agent"].as_str(), j["solution"].as_str()),
        (Some("codex"), Some(G))
    );
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "agent-3"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(r.json()["id"], "agent-3");
    for bad in [
        json!({"id": "x".repeat(129)}),
        json!({"solution": "не-guid"}),
    ] {
        let r = a.t(Method::POST, "/api/v1/sessions", Some(bad)).await;
        assert!(r.status.is_client_error(), "{}", r.text());
    }

    // конец сессии
    let r = a
        .t(
            Method::PATCH,
            "/api/v1/sessions/agent-1",
            Some(json!({"ended": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    assert!(session(&a, &a.token, "agent-1").await.json()["ended_at"].is_string());
    let r = a
        .tok(
            &other,
            Method::PATCH,
            "/api/v1/sessions/agent-1",
            Some(json!({"ended": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // список своих: фильтр по решению и предел
    let r = a.t(Method::GET, "/api/v1/sessions?limit=10", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 4);
    let r = a
        .t(Method::GET, &format!("/api/v1/sessions?solution={G}"), None)
        .await;
    let items = r.json()["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], new_id.as_str());
    let r = a.tok(&other, Method::GET, "/api/v1/sessions", None).await;
    assert!(r.json()["items"].as_array().unwrap().is_empty());
}

async fn search_as(a: &Api, session: &str, mode: &str, format: &str) -> Resp {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            SEARCH,
            Some(json!({"query": "квазар", "mode": mode, "format": format})),
            &sess(session),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r
}

/// Выдача `mode=chunks` отмечает текст выданным сессии; та же ревизия в следующем поиске —
/// `seen: true` и `(seen)` вместо фрагмента; после правки узла — снова фрагмент.
#[tokio::test]
async fn skip_seen_marks_same_rev_only() {
    let a = api("sessions-seen-rev", |_| {}).await;
    let n = a
        .note("knowledge", "Астро", "# Астро\n\nКвазар светит ярко.\n")
        .await;
    // brief не отмечает: выдана только карточка
    let j = search_as(&a, "s", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], false, "{j}");
    let j = search_as(&a, "s", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], false, "{j}");
    // chunks — текст выдан
    let j = search_as(&a, "s", "chunks", "json").await.json();
    assert!(
        j["items"][0]["text"].as_str().unwrap().contains("Квазар"),
        "{j}"
    );
    let j = search_as(&a, "s", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], true, "{j}");
    assert!(j["items"][0].get("text").is_none());
    let md = search_as(&a, "s", "brief", "md").await.text();
    assert!(md.contains("(seen)"), "{md}");
    assert!(!md.contains("Квазар"), "{md}");
    // повтор chunks той же ревизии: текста нет
    let j = search_as(&a, "s", "chunks", "json").await.json();
    assert_eq!(j["items"][0]["seen"], true, "{j}");
    assert!(j["items"][0].get("text").is_none(), "{j}");
    // skip_seen: false — текст снова отдаётся, пометка остаётся
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            SEARCH,
            Some(json!({"query": "квазар", "mode": "chunks", "skip_seen": false})),
            &sess("s"),
        )
        .await;
    let j = r.json();
    assert!(
        j["items"][0]["text"].as_str().unwrap().contains("Квазар"),
        "{j}"
    );
    assert_eq!(j["items"][0]["seen"], false, "{j}");

    // новая ревизия — снова фрагмент
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/nodes/{}", id(&n)),
            Some(json!({"content": "# Астро\n\nКвазар светит ещё ярче.\n"})),
            &[("if-match", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = search_as(&a, "s", "brief", "json").await.json();
    assert_eq!(j["items"][0]["rev"], 2);
    assert_eq!(j["items"][0]["seen"], false, "{j}");
    let md = search_as(&a, "s", "brief", "md").await.text();
    assert!(!md.contains("(seen)") && md.contains("Квазар"), "{md}");
    // `session_id` из тела равносилен заголовку
    let r = a
        .t(
            Method::POST,
            SEARCH,
            Some(json!({"query": "квазар", "mode": "chunks", "session_id": "body-s"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = search_as(&a, "body-s", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], true, "{j}");
}

/// Выданное одной сессии не помечается в другой.
#[tokio::test]
async fn seen_isolated_between_sessions() {
    let a = api("sessions-seen-iso", |_| {}).await;
    a.note("knowledge", "Астро", "# Астро\n\nКвазар светит ярко.\n")
        .await;
    search_as(&a, "a", "chunks", "json").await;
    let j = search_as(&a, "a", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], true, "{j}");
    let j = search_as(&a, "b", "brief", "json").await.json();
    assert_eq!(j["items"][0]["seen"], false, "{j}");
    // без сессии — без пометок
    let r = a
        .t(Method::POST, SEARCH, Some(json!({"query": "квазар"})))
        .await;
    assert_eq!(r.json()["items"][0]["seen"], false);
}

struct W {
    a: Api,
    a_id: String,
    a_tok: String,
    b_id: String,
    b_tok: String,
    c_tok: String,
}

/// A регистрирует решение, B запрашивает доступ; одобрение — `approve`.
async fn world(name: &str, approve: Option<&str>) -> W {
    let a = api(&format!("sessions-{name}"), |_| {}).await;
    let (a_id, a_tok) = a.new_user("Анна").await;
    let (b_id, b_tok) = a.new_user("Борис").await;
    let (_, c_tok) = a.new_user("Вера").await;
    let reg = json!({ "agent_solution_id": G, "name": "Общее" });
    let r = a
        .tok(&a_tok, Method::POST, "/api/v1/solutions", Some(reg.clone()))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let r = a
        .tok(&b_tok, Method::POST, "/api/v1/solutions", Some(reg))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    if let Some(access) = approve {
        let r = a
            .tok(
                &a_tok,
                Method::POST,
                &format!("/api/v1/solutions/{G}/access/{b_id}/approve"),
                Some(json!({ "access": access })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    W {
        a,
        a_id,
        a_tok,
        b_id,
        b_tok,
        c_tok,
    }
}

impl W {
    /// Insight владельца в общем решении.
    async fn insight(&self) -> String {
        let r = self
            .a
            .tok(
                &self.a_tok,
                Method::POST,
                &format!("/api/v1/spaces/{G}/entries"),
                Some(json!({"kind": "insight", "title": "LF в bash", "body": "x",
                            "data": {"kind": "gotcha"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        id(&r.json())
    }
    async fn feedback(&self, tok: &str, entry: &str, body: Value) -> Resp {
        self.a
            .tok_h(
                tok,
                Method::POST,
                &format!("/api/v1/entries/{entry}/feedback"),
                Some(body),
                &sess("fb-session"),
            )
            .await
    }
}

/// Участник решения (даже с `ro`) оценивает запись владельца: событие ложится в базу
/// владельца, `GET /entries/{id}` отдаёт счётчики; в базе участника событий нет.
#[tokio::test]
async fn feedback_records_usage_in_owner_db() {
    let w = world("fb-owner", Some("ro")).await;
    let e = w.insight().await;
    let r = w.feedback(&w.b_tok, &e, json!({"value": "useful"})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let r = w
        .feedback(
            &w.a_tok,
            &e,
            json!({"value": "useless", "session_id": "own"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let r = w.feedback(&w.b_tok, &e, json!({"value": "useful"})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    for tok in [&w.a_tok, &w.b_tok] {
        let j =
            w.a.tok(tok, Method::GET, &format!("/api/v1/entries/{e}"), None)
                .await
                .json();
        assert_eq!(
            j["usage"],
            json!({"shown": 0, "opened": 0, "useful": 2, "useless": 1}),
            "{j}"
        );
    }
    // список Insights — те же счётчики у каждой записи (задача 13)
    let l =
        w.a.tok(
            &w.a_tok,
            Method::GET,
            &format!("/api/v1/spaces/{G}/entries?kind=insight"),
            None,
        )
        .await
        .json();
    let it = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == e.as_str())
        .unwrap();
    assert_eq!(
        it["usage"],
        json!({"shown": 0, "opened": 0, "useful": 2, "useless": 1}),
        "{l}"
    );
    let target = TargetRef {
        kind: TargetKind::Entry,
        id: e.parse().unwrap(),
    };
    let owner_db =
        w.a.st
            .users
            .get(w.a_id.parse::<Id>().unwrap())
            .await
            .unwrap();
    let c = zam_store::usage_counts(&owner_db, target).await.unwrap();
    assert_eq!((c.useful, c.useless), (2, 1));
    let member_db =
        w.a.st
            .users
            .get(w.b_id.parse::<Id>().unwrap())
            .await
            .unwrap();
    let c = zam_store::usage_counts(&member_db, target).await.unwrap();
    assert_eq!((c.useful, c.useless), (0, 0));
    // кто и в какой сессии оценил — в строках базы владельца
    let rows: Vec<(String, Option<String>, String)> = owner_db
        .read(|c| {
            let mut st = c.prepare(
                "SELECT user_id, session_id, source FROM usage WHERE event = 'useful' ORDER BY id",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|r| r.0 == w.b_id && r.1.as_deref() == Some("fb-session") && r.2 == "agent")
    );
}

/// Оценка требует права чтения цели: посторонний — 404, участник без одобрения — 403;
/// неверное значение — 400, удалённая запись — 404.
#[tokio::test]
async fn feedback_requires_read_access() {
    let w = world("fb-access", None).await;
    let e = w.insight().await;
    let r = w.feedback(&w.c_tok, &e, json!({"value": "useful"})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let r = w.feedback(&w.b_tok, &e, json!({"value": "useful"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    for bad in [
        json!({"value": "meh"}),
        json!({}),
        json!({"value": "useful", "session_id": ""}),
    ] {
        let r = w.feedback(&w.a_tok, &e, bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.text());
    }
    let r =
        w.a.tok_rev(
            &w.a_tok,
            Method::DELETE,
            &format!("/api/v1/entries/{e}"),
            None,
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let r = w.feedback(&w.a_tok, &e, json!({"value": "useful"})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let target = TargetRef {
        kind: TargetKind::Entry,
        id: e.parse().unwrap(),
    };
    let owner_db =
        w.a.st
            .users
            .get(w.a_id.parse::<Id>().unwrap())
            .await
            .unwrap();
    let c = zam_store::usage_counts(&owner_db, target).await.unwrap();
    assert_eq!((c.useful, c.useless), (0, 0));
}

/// Обслуживание удаляет сессии без обращений дольше 30 дней (во всех базах), свежие остаются.
#[tokio::test]
async fn sessions_gc_after_30_days() {
    let a = api("sessions-gc", |_| {}).await;
    let (_, other) = a.new_user("Пётр").await;
    for tok in [&a.token, &other] {
        let r = a
            .tok(
                tok,
                Method::POST,
                "/api/v1/sessions",
                Some(json!({"id": "old"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED);
    }
    let day = SignedDuration::from_hours(24);
    let n = zam_server::maintenance::gc_sessions(&a.st, Timestamp::now() + day * 29).await;
    assert_eq!(n, 0);
    assert_eq!(session(&a, &a.token, "old").await.status, StatusCode::OK);
    let n = zam_server::maintenance::gc_sessions(&a.st, Timestamp::now() + day * 31).await;
    assert_eq!(n, 2);
    for tok in [&a.token, &other] {
        assert_eq!(session(&a, tok, "old").await.status, StatusCode::NOT_FOUND);
    }
}

/// Заметка из двух листов: секция «Альфа» со словом «квазар», «Бета» — со словом «пульсар».
async fn two_chunk_note(a: &Api) -> Value {
    let filler = |m: &str| {
        (0..150)
            .map(|i| format!("{m}{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let content = format!(
        "# Небо\n\n## Альфа\n\nКвазар светит ярко. {}\n\n## Бета\n\nПульсар мигает. {}\n",
        filler("альфа"),
        filler("бета")
    );
    a.note("knowledge", "Небо", &content).await
}

async fn find(a: &Api, session: &str, query: &str, mode: &str) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            SEARCH,
            Some(json!({"query": query, "mode": mode, "top_k": 1, "budget_tokens": 20000})),
            &sess(session),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["items"][0].clone()
}

/// Выданный чанк A не скрывает чанк B того же узла той же ревизии (решение контроллера R11).
#[tokio::test]
async fn seen_chunk_does_not_hide_other_chunks() {
    let a = api("sessions-seen-chunk", |_| {}).await;
    two_chunk_note(&a).await;
    let first = find(&a, "s", "квазар", "chunks").await;
    assert!(
        first["text"].as_str().unwrap().contains("Квазар"),
        "{first}"
    );
    let other = find(&a, "s", "пульсар", "brief").await;
    assert_ne!(other["chunk_ids"], first["chunk_ids"], "{other}");
    assert_eq!(other["seen"], false, "{other}");
    assert!(
        other["snippet"].as_str().unwrap().contains("ульсар"),
        "{other}"
    );
    let other = find(&a, "s", "пульсар", "chunks").await;
    assert!(
        other["text"].as_str().unwrap().contains("Пульсар"),
        "{other}"
    );
    // оба чанка выданы — оба помечены
    assert_eq!(find(&a, "s", "квазар", "brief").await["seen"], true);
    assert_eq!(find(&a, "s", "пульсар", "brief").await["seen"], true);
}

/// Цель, выданная целиком (`part = ''`, полный текст `/read`), скрывает все её чанки.
#[tokio::test]
async fn seen_whole_target_hides_all_chunks() {
    let a = api("sessions-seen-whole", |_| {}).await;
    let n = two_chunk_note(&a).await;
    let owner = a.st.admin_id;
    let db = a.st.users.get(owner).await.unwrap();
    let item = zam_store::SeenItem {
        key: zam_store::SeenKey {
            owner_id: owner,
            target: TargetRef {
                kind: TargetKind::Node,
                id: id(&n).parse().unwrap(),
            }
            .into(),
            part: zam_store::WHOLE_TARGET.into(),
        },
        rev: 1,
    };
    let touch = zam_store::SessionTouch {
        id: "s".into(),
        ..Default::default()
    };
    zam_store::mark_seen(&db, &touch, &[item]).await.unwrap();
    for q in ["квазар", "пульсар"] {
        let it = find(&a, "s", q, "chunks").await;
        assert_eq!(it["seen"], true, "{it}");
        assert!(it.get("text").is_none(), "{it}");
        // другой сессии — с текстом
        let it = find(&a, "другая", q, "chunks").await;
        assert_eq!(it["seen"], false, "{it}");
    }
}

/// Участник пишет в решение владельца с `X-Zam-Session`: `memory_writes` растёт в базе
/// участника (у владельца такой сессии нет); выданное в общем решении несёт `owner_id`
/// владельца и лежит в базе участника.
#[tokio::test]
async fn member_session_lives_in_member_db() {
    let w = world("member", Some("rw")).await;
    let r =
        w.a.tok_h(
            &w.b_tok,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": G, "path": "Звёзды", "kind": "note",
                        "content": "# Звёзды\n\nКвазар светит ярко.\n"})),
            &sess("b-s"),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = session(&w.a, &w.b_tok, "b-s").await.json();
    assert_eq!(j["memory_writes"], 1, "{j}");
    assert_eq!(
        session(&w.a, &w.a_tok, "b-s").await.status,
        StatusCode::NOT_FOUND
    );
    let r =
        w.a.tok_h(
            &w.b_tok,
            Method::POST,
            SEARCH,
            Some(json!({"query": "квазар", "mode": "chunks", "scope": {"solution": G}})),
            &sess("b-s"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(r.json()["items"][0]["text"].is_string(), "{}", r.text());
    let rows = |user: &str| {
        let users = w.a.st.users.clone();
        let user: Id = user.parse().unwrap();
        async move {
            let db = users.get(user).await.unwrap();
            db.read(|c| {
                let mut st = c.prepare("SELECT session_id, owner_id FROM session_seen")?;
                let rows =
                    st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await
            .unwrap()
        }
    };
    let member = rows(&w.b_id).await;
    assert!(!member.is_empty());
    assert!(
        member.iter().all(|(s, o)| s == "b-s" && *o == w.a_id),
        "{member:?}"
    );
    assert!(rows(&w.a_id).await.is_empty());
}

/// Счётчик считает и Vault, и вложение, и удаление узла.
#[tokio::test]
async fn memory_writes_vault_blob_delete() {
    let a = api("sessions-writes-kinds", |_| {}).await;
    let h = sess("w");
    let n = a.note("knowledge", "Вложения", "# Вложения\n").await;
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/spaces/knowledge/vault",
            Some(json!({"title": "токен", "data": {"type": "token"}, "secret": "s3cr3t-value"})),
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(session(&a, &a.token, "w").await.json()["memory_writes"], 1);
    const B: &str = "zam-sessions-boundary-5e2a";
    let body = format!(
        "--{B}\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\n{}\r\n\
         --{B}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\n\
         Content-Type: application/octet-stream\r\n\r\nданные\r\n--{B}--\r\n",
        id(&n)
    );
    let req = axum::http::Request::post("/api/v1/blobs")
        .header("authorization", format!("Bearer {}", a.token))
        .header("content-type", format!("multipart/form-data; boundary={B}"))
        .header("x-zam-session", "w")
        .body(axum::body::Body::from(body))
        .unwrap();
    let r = a.send(req).await;
    assert!(r.status.is_success(), "{}", r.text());
    assert_eq!(session(&a, &a.token, "w").await.json()["memory_writes"], 2);
    let r = a
        .tok_h(
            &a.token,
            Method::DELETE,
            &format!("/api/v1/nodes/{}", id(&n)),
            None,
            &[("x-zam-session", "w"), ("if-match", "1")],
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    assert_eq!(session(&a, &a.token, "w").await.json()["memory_writes"], 3);
}

/// Оценка с сессией создаёт или отмечает её в базе пользователя запроса.
#[tokio::test]
async fn feedback_touches_session() {
    let w = world("fb-session", Some("ro")).await;
    let e = w.insight().await;
    let r = w
        .feedback(
            &w.b_tok,
            &e,
            json!({"value": "useful", "session_id": " fb-body "}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let j = session(&w.a, &w.b_tok, "fb-body").await.json();
    assert_eq!(
        (j["id"].as_str(), j["memory_writes"].as_i64()),
        (Some("fb-body"), Some(0))
    );
    assert_eq!(
        session(&w.a, &w.a_tok, "fb-body").await.status,
        StatusCode::NOT_FOUND
    );
}

/// Финальное ревью M4, M-3: администратор с `X-Zam-User` несуществующего пользователя и
/// `X-Zam-Session` — 404 на маршрутах сессии, а база `users/<id>.db` не создаётся (раньше
/// учёт сессии в `/search`, `/read`, `/recall` и счётчике записей открывал пустую базу).
#[tokio::test]
async fn admin_unknown_user_with_session_creates_no_db() {
    let a = api("sessions-ghost-user", |_| {}).await;
    let ghost = Id::new().to_string();
    let db = a.st.cfg.data_dir.join("users").join(format!("{ghost}.db"));
    let h = [("x-zam-user", ghost.as_str()), ("x-zam-session", "ghost-1")];
    for (m, uri, body) in [
        (Method::POST, SEARCH, json!({"query": "что угодно"})),
        (
            Method::POST,
            "/api/v1/read",
            json!({"items": [{"id": "knowledge:/x"}]}),
        ),
        (
            Method::POST,
            "/api/v1/recall",
            json!({"event": "session_start"}),
        ),
        (
            Method::POST,
            "/api/v1/nodes",
            json!({"space": "knowledge", "path": "x", "kind": "note", "content": "# x
"}),
        ),
        (Method::POST, "/api/v1/sessions", json!({"id": "ghost-1"})),
    ] {
        let r = a.adm_h(m.clone(), uri, Some(body), &h).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {uri}: {}", r.text());
        assert!(!db.exists(), "{m} {uri}: создана база {}", db.display());
    }
}

/// Сессия субагента (M4.5 §9.4): `POST /sessions` принимает `parent_id` и `agent_type`
/// (до 128 печатных символов), `GET /sessions/{id}` их отдаёт; повторный `POST` без полей их
/// не стирает; у обычной сессии — `null`.
#[tokio::test]
async fn session_parent_and_agent_type() {
    let a = api("sessions-subagent", |_| {}).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(
                json!({"id": "s1:ag-7", "parent_id": "s1", "agent_type": "Explore",
                        "agent": "claude"}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = session(&a, &a.token, "s1:ag-7").await.json();
    assert_eq!(j["parent_id"], "s1", "{j}");
    assert_eq!(j["agent_type"], "Explore", "{j}");
    assert_eq!(j["agent"], "claude", "{j}");
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "s1:ag-7"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = session(&a, &a.token, "s1:ag-7").await.json();
    assert_eq!(j["parent_id"], "s1", "{j}");
    assert_eq!(j["agent_type"], "Explore", "{j}");
    let r = a
        .t(Method::POST, "/api/v1/sessions", Some(json!({"id": "s1"})))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = session(&a, &a.token, "s1").await.json();
    assert!(j["parent_id"].is_null() && j["agent_type"].is_null(), "{j}");
    for bad in [
        json!({"id": "x", "agent_type": "a".repeat(129)}),
        json!({"id": "x", "agent_type": "Exp\u{7}lore"}),
        json!({"id": "x", "parent_id": "p".repeat(129)}),
    ] {
        let r = a
            .t(Method::POST, "/api/v1/sessions", Some(bad.clone()))
            .await;
        assert!(
            r.status.is_client_error(),
            "{bad}: {} {}",
            r.status,
            r.text()
        );
    }
    // в списке — те же поля
    let r = a.t(Method::GET, "/api/v1/sessions", None).await.json();
    let it = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "s1:ag-7")
        .cloned()
        .unwrap();
    assert_eq!(it["agent_type"], "Explore", "{r}");
}

// ---- эпохи `session_seen` и «уже выдавалось» (M6 §7.2–§7.3, задача 7a) ----

/// Пометка `/read` о повторной выдаче (§7.3).
const REREAD: &str = "· уже выдавалось в этой сессии";

/// `POST /sessions {id, new_epoch: true}` → 201 `{id, epoch}`.
async fn new_epoch(a: &Api, id: &str) -> u64 {
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": id, "new_epoch": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = r.json();
    assert_eq!(j["id"], id, "{j}");
    j["epoch"]
        .as_u64()
        .unwrap_or_else(|| panic!("нет epoch: {j}"))
}

/// `/read` заметки целиком в сессии `s` (md): текст ответа.
async fn read_md(a: &Api, s: &str, nid: &str) -> String {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/read",
            Some(json!({"items": [{"id": nid}], "format": "md"})),
            &sess(s),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.text()
}

/// `brief`-поиск «квазар» в сессии `s`: `seen` первой карточки.
async fn first_seen(a: &Api, s: &str) -> bool {
    let j = search_as(a, s, "brief", "json").await.json();
    j["items"][0]["seen"].as_bool().unwrap()
}

/// `/recall` в сессии `s`.
async fn recall_in(a: &Api, s: &str, body: Value) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/recall",
            Some(body),
            &sess(s),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// §17 п. 7 по REST: поиск → чтение → `PreCompact` (`new_epoch`) и `session_start
/// source=compact` → поиск → чтение. До compact повторное чтение — полный текст с пометкой,
/// после — без пометки, и `brief` не помечает `(seen)` выданное до compact.
#[tokio::test]
async fn compact_resets_seen() {
    let a = api("sessions-compact-seen", |_| {}).await;
    let n = a
        .note("knowledge", "Астро", "# Астро\n\nКвазар светит ярко.\n")
        .await;
    let nid = format!("n:{}", id(&n));
    let s = "cs-1";
    assert!(!first_seen(&a, s).await);
    let first = read_md(&a, s, &nid).await;
    assert!(!first.contains(REREAD), "{first}");
    assert!(first_seen(&a, s).await);
    // до compact: повторное чтение — полный текст с пометкой
    let again = read_md(&a, s, &nid).await;
    assert!(again.contains(REREAD), "{again}");
    assert!(again.contains("Квазар светит ярко."), "{again}");
    // PreCompact и SessionStart compact
    assert_eq!(new_epoch(&a, s).await, 1);
    recall_in(
        &a,
        s,
        json!({"event": "session_start", "source": "compact"}),
    )
    .await;
    let j = session(&a, &a.token, s).await.json();
    assert_eq!(j["seen_epoch"], 2, "{j}");
    // после compact: карточка без `(seen)`, чтение без пометки
    assert!(!first_seen(&a, s).await);
    let after = read_md(&a, s, &nid).await;
    assert!(!after.contains(REREAD), "{after}");
    // и снова: в новой эпохе повтор — с пометкой
    assert!(first_seen(&a, s).await);
    assert!(read_md(&a, s, &nid).await.contains(REREAD));
}

/// Эпоха растёт и без `session_start` (`new_epoch` до первого касания, Review Focus 2):
/// сессия создаётся с эпохой 1, отметки пишутся в неё; `new_epoch` без `id` — 400.
#[tokio::test]
async fn epoch_bump_without_session_start() {
    let a = api("sessions-epoch-first", |_| {}).await;
    let n = a
        .note("knowledge", "Астро", "# Астро\n\nКвазар светит ярко.\n")
        .await;
    let nid = format!("n:{}", id(&n));
    assert_eq!(new_epoch(&a, "eb-1").await, 1);
    let j = session(&a, &a.token, "eb-1").await.json();
    assert_eq!(j["seen_epoch"], 1, "{j}");
    // отметка — в текущую эпоху 1: поиск и повторное чтение её видят
    read_md(&a, "eb-1", &nid).await;
    assert!(first_seen(&a, "eb-1").await);
    assert!(read_md(&a, "eb-1", &nid).await.contains(REREAD));
    // `event: recovery` — тоже новая эпоха
    recall_in(&a, "eb-1", json!({"event": "recovery"})).await;
    assert_eq!(session(&a, &a.token, "eb-1").await.json()["seen_epoch"], 2);
    assert!(!first_seen(&a, "eb-1").await);
    // без id — 400; `new_epoch: false` — обычная регистрация без `epoch`
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"new_epoch": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "eb-1", "new_epoch": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert!(r.json().get("epoch").is_none(), "{}", r.text());
    assert_eq!(session(&a, &a.token, "eb-1").await.json()["seen_epoch"], 2);
}

/// Две эпохи подряд (`PreCompact` и `session_start compact`, `resume`, `clear`): каждая +1,
/// выданное в прежних эпохах выданным не считается; обычный `startup` эпоху не меняет.
#[tokio::test]
async fn double_epoch_bump() {
    let a = api("sessions-epoch-double", |_| {}).await;
    let n = a
        .note("knowledge", "Астро", "# Астро\n\nКвазар светит ярко.\n")
        .await;
    let nid = format!("n:{}", id(&n));
    let s = "db-1";
    read_md(&a, s, &nid).await;
    assert!(first_seen(&a, s).await);
    assert_eq!(new_epoch(&a, s).await, 1);
    assert_eq!(new_epoch(&a, s).await, 2);
    assert!(!first_seen(&a, s).await);
    read_md(&a, s, &nid).await;
    assert!(first_seen(&a, s).await);
    let mut want = 2;
    for source in ["startup", "compact", "resume", "clear", "fork"] {
        recall_in(&a, s, json!({"event": "session_start", "source": source})).await;
        if matches!(source, "compact" | "resume" | "clear") {
            want += 1;
        }
        let j = session(&a, &a.token, s).await.json();
        assert_eq!(j["seen_epoch"], want, "{source}: {j}");
    }
    assert!(!first_seen(&a, s).await);
    // другая сессия эпохой не задета
    read_md(&a, "db-2", &nid).await;
    assert!(first_seen(&a, "db-2").await);
}

// ---- контрольная группа агентного A/B `holdout` (M6 §12, задача 12) ----

/// `POST /sessions {id, holdout}` → 201 `{id, holdout}`.
async fn set_holdout(a: &Api, body: Value) -> Value {
    let r = a.t(Method::POST, "/api/v1/sessions", Some(body)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()
}

/// `tokens.<event>` сессии: `(calls, tokens)`.
async fn event_tokens(a: &Api, s: &str, event: &str) -> (u64, u64) {
    let j = session(a, &a.token, s).await.json();
    let t = &j["tokens"][event];
    (
        t["calls"].as_u64().unwrap_or(0),
        t["tokens"].as_u64().unwrap_or(0),
    )
}

/// `memory_recall` через `POST /mcp` в сессии `s`: текст ответа инструмента.
async fn mcp_recall(a: &Api, s: &str, args: Value) -> String {
    use axum::body::Body;
    use axum::http::{Request, header};
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "memory_recall", "arguments": args}});
    let r = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "memory.lan:7700")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::AUTHORIZATION, format!("Bearer {}", a.token))
        .header("x-zam-session", s)
        .body(Body::from(body.to_string()))
        .unwrap();
    let r = a.send(r).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// §12: `POST /sessions {id, holdout: true}` ставит «тихий» режим — `GET` отдаёт `holdout`,
/// `/recall` хуков в сессии отдаёт пустой `text` (учёт: вызов есть, токенов 0, `holdout: true`
/// в ответе); метку наследует субагент (`parent_id`: и зарегистрированный, и тот, чей `brief`
/// пришёл раньше регистрации), после compact она сохраняется (та же сессия); MCP-инструменты
/// работают; `holdout: false` снимает метку; без `id` — 400.
#[tokio::test]
async fn holdout_empty_text_and_inherited() {
    let a = api("sessions-holdout", |_| {}).await;
    let e = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(
                json!({"kind": "insight", "title": "LF в скриптах оболочки", "body": "CRLF ломает shebang",
                        "data": {"kind": "gotcha"}, "scope": "global"}),
            ),
        )
        .await;
    assert_eq!(e.status, StatusCode::CREATED, "{}", e.text());
    let digest = json!({"event": "session_start", "source": "startup"});
    // контроль: обычная сессия получает дайджест
    let c = recall_in(&a, "ho-ctl", digest.clone()).await;
    assert!(!c["text"].as_str().unwrap().is_empty(), "{c}");
    assert!(c.get("holdout").is_none(), "{c}");
    assert_eq!(
        session(&a, &a.token, "ho-ctl").await.json()["holdout"],
        false
    );

    let j = set_holdout(&a, json!({"id": "ho-1", "holdout": true})).await;
    assert_eq!(j, json!({"id": "ho-1", "holdout": true}));
    assert_eq!(session(&a, &a.token, "ho-1").await.json()["holdout"], true);
    let r = recall_in(&a, "ho-1", digest.clone()).await;
    assert_eq!(r["text"], "", "{r}");
    assert_eq!(r["items"], json!([]), "{r}");
    assert_eq!(r["tokens"], 0, "{r}");
    assert_eq!(r["holdout"], true, "{r}");
    assert!(r["hooks"].is_object(), "настройки хуков — как обычно: {r}");
    // учёт ведётся: вызов есть, выдано 0
    assert_eq!(event_tokens(&a, "ho-1", "session_start").await, (1, 0));
    let p = recall_in(
        &a,
        "ho-1",
        json!({"event": "prompt", "prompt": "почему ломается shebang LF в скриптах оболочки"}),
    )
    .await;
    assert_eq!(p["text"], "", "{p}");
    let pt = recall_in(
        &a,
        "ho-1",
        json!({"event": "post_tool", "error": "bad interpreter: /bin/sh^M", "tool": "Bash"}),
    )
    .await;
    assert_eq!(pt["text"], "", "{pt}");

    // субагент: зарегистрирован с `parent_id` — метка наследуется
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "ho-1:a1", "parent_id": "ho-1", "agent_type": "Explore"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    assert_eq!(
        session(&a, &a.token, "ho-1:a1").await.json()["holdout"],
        true
    );
    // наследование — только в сторону `true` (ревью задачи 12, M6): `holdout: false` у
    // субагента метку не снимает — ни с тем же `parent_id`, ни без него
    for body in [
        json!({"id": "ho-1:a1", "holdout": false}),
        json!({"id": "ho-1:a1", "parent_id": "ho-1", "holdout": false}),
    ] {
        let j = set_holdout(&a, body).await;
        assert_eq!(j["holdout"], true, "{j}");
        assert_eq!(
            session(&a, &a.token, "ho-1:a1").await.json()["holdout"],
            true
        );
    }
    let b = recall_in(
        &a,
        "ho-1:a1",
        json!({"event": "brief", "parent_id": "ho-1"}),
    )
    .await;
    assert_eq!(b["text"], "", "{b}");
    // `brief` раньше регистрации (хук шлёт их параллельно) — тоже тихо, по `parent_id`
    let b2 = recall_in(
        &a,
        "ho-1:a2",
        json!({"event": "brief", "parent_id": "ho-1"}),
    )
    .await;
    assert_eq!(b2["text"], "", "{b2}");
    // субагент обычной сессии — не тихий
    let b3 = recall_in(
        &a,
        "ho-ctl:a1",
        json!({"event": "brief", "parent_id": "ho-ctl"}),
    )
    .await;
    assert!(!b3["text"].as_str().unwrap().is_empty(), "{b3}");

    // после compact — та же сессия, метка сохраняется
    assert_eq!(new_epoch(&a, "ho-1").await, 1);
    let r = recall_in(
        &a,
        "ho-1",
        json!({"event": "session_start", "source": "compact"}),
    )
    .await;
    assert_eq!(r["text"], "", "{r}");
    let j = session(&a, &a.token, "ho-1").await.json();
    assert_eq!(j["holdout"], true, "{j}");
    assert_eq!(j["seen_epoch"], 2, "{j}");

    // MCP-инструменты работают: агент зовёт их сам
    let m = mcp_recall(&a, "ho-1", json!({"event": "session_start"})).await;
    assert!(m.contains("LF в скриптах оболочки"), "{m}");

    // снятие метки и ошибки
    let j = set_holdout(&a, json!({"id": "ho-1", "holdout": false})).await;
    assert_eq!(j["holdout"], false, "{j}");
    let r = recall_in(&a, "ho-1", digest).await;
    assert!(!r["text"].as_str().unwrap().is_empty(), "{r}");
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"holdout": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
}

/// Момент поля `k` ответа сессии.
fn ts_of(v: &Value, k: &str) -> Timestamp {
    v[k].as_str()
        .unwrap_or_else(|| panic!("{k}: {v}"))
        .parse()
        .unwrap()
}

/// `PATCH /sessions/{id}` с телом `b`; статус ответа.
async fn patch_end(a: &Api, id: &str, b: Value) -> StatusCode {
    let r = a
        .t(Method::PATCH, &format!("/api/v1/sessions/{id}"), Some(b))
        .await;
    r.status
}

/// M8.10 §7 п. 2: `PATCH /sessions/{id} {ended: true, at}` — отметка конца моментом клиента,
/// сведённым к `[started_at, сейчас]`: раньше начала — начало, позже «сейчас» — «сейчас», внутри —
/// сам момент; `last_seen_at` не убывает (момент раньше последнего обращения его не двигает);
/// отметка уже стоит — не меняется; без `at` — как было («сейчас»); `ended: false` с `at` —
/// отметка снята; `at` не RFC 3339 — 400, отметки нет. Часы не замораживаются (прочие тесты файла
/// идут на настоящем времени) — моменты считаются от `started_at` сессии.
#[tokio::test]
async fn patch_end_at_clamped() {
    let a = api("sessions-end-at", |_| {}).await;
    for id in ["e-early", "e-late", "e-mid", "e-none", "e-bad"] {
        let r = a
            .t(Method::POST, "/api/v1/sessions", Some(json!({"id": id})))
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    // запас 1 мс — только на усечение момента до микросекунд при хранении (`fmt_ts`, `%6f`), а не
    // на время ответа: «сейчас» сервера лежит между `before` и `after` по часам теста
    let ms = SignedDuration::from_millis(1);
    let day = SignedDuration::from_hours(24);

    // раньше начала — начало; last_seen_at не меняется
    let s = session(&a, &a.token, "e-early").await.json();
    let started = ts_of(&s, "started_at");
    let at = (started - day).to_string();
    assert_eq!(
        patch_end(&a, "e-early", json!({"ended": true, "at": at})).await,
        StatusCode::NO_CONTENT
    );
    let j = session(&a, &a.token, "e-early").await.json();
    assert_eq!(ts_of(&j, "ended_at"), started, "{j}");
    assert_eq!(ts_of(&j, "last_seen_at"), ts_of(&s, "last_seen_at"), "{j}");
    // отметка уже стоит — новый момент её не двигает
    let now = Timestamp::now().to_string();
    assert_eq!(
        patch_end(&a, "e-early", json!({"ended": true, "at": now})).await,
        StatusCode::NO_CONTENT
    );
    let j = session(&a, &a.token, "e-early").await.json();
    assert_eq!(ts_of(&j, "ended_at"), started, "{j}");

    // позже «сейчас» — «сейчас»; last_seen_at — тот же момент
    let before = Timestamp::now();
    let at = (before + day).to_string();
    assert_eq!(
        patch_end(&a, "e-late", json!({"ended": true, "at": at})).await,
        StatusCode::NO_CONTENT
    );
    let after = Timestamp::now();
    let j = session(&a, &a.token, "e-late").await.json();
    let end = ts_of(&j, "ended_at");
    assert!(end >= before - ms && end <= after + ms, "{j}");
    assert_eq!(ts_of(&j, "last_seen_at"), end, "{j}");
    // `ended: false` с `at` — отметка снята, last_seen_at не убывает
    assert_eq!(
        patch_end(
            &a,
            "e-late",
            json!({"ended": false, "at": started.to_string()})
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let j = session(&a, &a.token, "e-late").await.json();
    assert!(j["ended_at"].is_null(), "{j}");
    assert_eq!(ts_of(&j, "last_seen_at"), end, "{j}");

    // внутри [started_at, сейчас] — сам момент; позднее обращение сессии не откатывается
    let s = session(&a, &a.token, "e-mid").await.json();
    let mid_start = ts_of(&s, "started_at");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            SEARCH,
            Some(json!({"query": "ничего"})),
            &sess("e-mid"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let seen = ts_of(&session(&a, &a.token, "e-mid").await.json(), "last_seen_at");
    let at = mid_start + SignedDuration::from_millis(10);
    assert!(seen > at, "обращение после момента конца: {seen} > {at}");
    assert_eq!(
        patch_end(&a, "e-mid", json!({"ended": true, "at": at.to_string()})).await,
        StatusCode::NO_CONTENT
    );
    let j = session(&a, &a.token, "e-mid").await.json();
    assert_eq!(ts_of(&j, "ended_at"), at, "{j}");
    assert_eq!(ts_of(&j, "last_seen_at"), seen, "{j}");

    // без `at` — «сейчас», как было
    let before = Timestamp::now();
    assert_eq!(
        patch_end(&a, "e-none", json!({"ended": true})).await,
        StatusCode::NO_CONTENT
    );
    let after = Timestamp::now();
    let j = session(&a, &a.token, "e-none").await.json();
    let end = ts_of(&j, "ended_at");
    assert!(end >= before - ms && end <= after + ms, "{j}");
    assert_eq!(ts_of(&j, "last_seen_at"), end, "{j}");

    // не RFC 3339 — 400, отметки нет
    for bad in ["вчера", "2026-12-01", ""] {
        assert_eq!(
            patch_end(&a, "e-bad", json!({"ended": true, "at": bad})).await,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let j = session(&a, &a.token, "e-bad").await.json();
    assert!(j["ended_at"].is_null(), "{j}");
}
