//! Пакет под задачу (M4.5 §9.4, задача 10): `POST /recall {event: "brief", task}` — правила
//! L0, действующие решения `axiom`/`theorem` по поиску `task` (до 3), термины словаря из
//! `task` (до 5), ловушки `gotcha`/`failure` (до 3), записи о файлах из `task` (до 3) в бюджете
//! `recall.brief_tokens`; без `task` — мини-дайджест; `task` длиннее 2000 символов
//! обрезается; участник общего решения не получает Knowledge владельца; MCP
//! `memory_recall {event: "brief"}`. Сервер без моделей (поиск — FTS).
//!
//! Пользователи общего решения: A — владелец, B — участник.
mod common;

use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use common::api::{Api, Resp, api};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e10";
const RECALL: &str = "/api/v1/recall";

/// Срок сбора с запасом (отладочная сборка на HDD); порог балла снят: поиск — только FTS.
fn roomy(c: &mut ServerConfig) {
    c.recall.timeout_ms = 30_000;
    c.recall.prompt_min_score = 0.0;
}

fn sol() -> String {
    format!("/api/v1/spaces/{G}/entries")
}

async fn created(r: Resp) -> String {
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"]
        .as_str()
        .unwrap_or_else(|| panic!("нет id: {}", r.text()))
        .to_string()
}

/// Запись токеном `tok` в пространство `space` (заголовок `X-Zam-Solution` — решение `G`).
async fn entry(a: &Api, tok: &str, space_uri: &str, body: Value) -> String {
    created(
        a.tok_h(
            tok,
            Method::POST,
            space_uri,
            Some(body),
            &[("x-zam-solution", G)],
        )
        .await,
    )
    .await
}

async fn register(a: &Api, tok: &str) -> Resp {
    a.tok(
        tok,
        Method::POST,
        "/api/v1/solutions",
        Some(json!({"agent_solution_id": G, "name": "Пакет"})),
    )
    .await
}

async fn allow_rules(a: &Api) {
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules": {"agent_write": true}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

/// Ид записей мира пакета.
struct World {
    a: Api,
    axiom: String,
    hypothesis: String,
    gotcha: String,
    term: String,
    file_note: String,
    task: String,
}

/// Правило, решение `G` с аксиомой, гипотезой, ловушкой (ссылка на `crates/cache/src/lib.rs`),
/// записью со ссылкой на `docs/plan.md`, термином «Квазикэш» и задачей, захваченной `p1`.
async fn world(name: &str) -> World {
    let a = api(&format!("brief-{name}"), roomy).await;
    allow_rules(&a).await;
    a.note(
        "rules",
        "правило.md",
        "# Правило\n\nВсегда пиши тесты к кэшу.",
    )
    .await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let tok = a.token.clone();
    let axiom = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "insight", "title": "Кэш только в SQLite", "body": "кэш кэш",
               "certainty": "axiom", "data": {"kind": "decision"}, "force": true}),
    )
    .await;
    let hypothesis = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "insight", "title": "Кэш в Redis возможно", "body": "кэш",
               "certainty": "hypothesis", "data": {"kind": "decision"}, "force": true}),
    )
    .await;
    let gotcha = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "insight", "title": "Кэш сбрасывается при миграции", "body": "кэш",
               "data": {"kind": "gotcha"}, "refs": {"files": [{"path": "crates/cache/src/lib.rs"}]},
               "force": true}),
    )
    .await;
    let file_note = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "insight", "title": "Схема плана", "body": "раскладка",
               "data": {"kind": "pattern"}, "refs": {"files": [{"path": "docs/plan.md"}]},
               "force": true}),
    )
    .await;
    let term = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "term", "title": "Квазикэш", "body": "",
               "data": {"definition": "Кэш выжимок поиска"}}),
    )
    .await;
    let task = entry(
        &a,
        &tok,
        &sol(),
        json!({"kind": "task", "title": "Починить кэш", "data": {"next_step": "тест"}}),
    )
    .await;
    let r = a
        .tok_rev(
            &tok,
            Method::PATCH,
            &format!("/api/v1/entries/{task}"),
            Some(json!({"status": "in_progress"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = a
        .tok_h(
            &tok,
            Method::POST,
            &format!("/api/v1/entries/{task}/claim"),
            Some(json!({})),
            &[("x-zam-session", "p1")],
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    World {
        a,
        axiom,
        hypothesis,
        gotcha,
        term,
        file_note,
        task,
    }
}

async fn brief(a: &Api, tok: &str, session: &str, body: Value) -> Value {
    let r = a
        .tok_h(
            tok,
            Method::POST,
            RECALL,
            Some(body),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

fn text(j: &Value) -> &str {
    j["text"].as_str().unwrap()
}

fn pos(t: &str, needle: &str) -> usize {
    t.find(needle)
        .unwrap_or_else(|| panic!("нет «{needle}» в\n{t}"))
}

const TASK: &str = "Разбери кэш: квазикэш в `crates/cache/src/lib.rs:12` и docs/plan.md";

/// Разделы по порядку (правила → решения → термины → ловушки → файлы), только `axiom`/`theorem`,
/// бюджет `recall.brief_tokens` и меньший бюджет запроса; показ — `usage.source = brief`.
#[tokio::test]
async fn brief_sections_and_budget() {
    let w = world("sections").await;
    let a = &w.a;
    let j = brief(
        a,
        &a.token,
        "p1:ag1",
        json!({"event": "brief", "solution": G, "task": TASK}),
    )
    .await;
    let t = text(&j);
    let order = [
        "### Правила",
        "### Решения",
        "### Термины",
        "### Ловушки",
        "### Файлы",
    ];
    for w2 in order.windows(2) {
        assert!(pos(t, w2[0]) < pos(t, w2[1]), "{w2:?}: {t}");
    }
    assert!(t.contains("Всегда пиши тесты"), "{t}");
    assert!(t.contains(&format!("i:{}", w.axiom)), "{t}");
    assert!(!t.contains(&format!("i:{}", w.hypothesis)), "{t}");
    assert!(t.contains("«Квазикэш» — Кэш выжимок поиска"), "{t}");
    assert!(t.contains(&format!("t:{}", w.term)), "{t}");
    assert!(
        pos(t, "### Ловушки") < pos(t, &format!("i:{}", w.gotcha)),
        "{t}"
    );
    // файл ловушки уже показан выше — в «Файлах» только запись о docs/plan.md
    let files = &t[pos(t, "### Файлы")..];
    assert!(
        files.contains(&format!(
            "файл docs/plan.md: Схема плана [insight] i:{}",
            w.file_note
        )),
        "{t}"
    );
    assert!(!files.contains(&w.gotcha), "{t}");
    // запись о файле (ревизия неизвестна) в session_seen не отмечается, решение — отмечается
    let db = a.st.users.get(a.st.admin_id).await.unwrap();
    let seen = |id: String| {
        let db = db.clone();
        async move {
            db.read(move |c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM session_seen WHERE session_id = 'p1:ag1'
                     AND target_id = ?1",
                    [id],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(seen(w.file_note.clone()).await, 0);
    assert_eq!(seen(w.axiom.clone()).await, 1);
    assert!(!t.contains("### Задачи"), "{t}");
    assert!(!t.contains(&w.task), "{t}");
    assert!(j.get("hooks").is_none(), "{j}");
    let tokens = j["tokens"].as_u64().unwrap();
    assert!(tokens > 0 && tokens <= 800, "{tokens}");
    let reasons: Vec<&str> = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["reason"].as_str().unwrap())
        .collect();
    for r in ["rules", "decision", "glossary", "gotcha", "file"] {
        assert!(reasons.contains(&r), "{r}: {j}");
    }

    // повтор той же сессии — пакет тот же (повторы не отсекаются)
    let j2 = brief(
        a,
        &a.token,
        "p1:ag1",
        json!({"event": "brief", "solution": G, "task": TASK}),
    )
    .await;
    assert_eq!(text(&j2), t);

    // меньший бюджет: первыми остаются правила
    let j = brief(
        a,
        &a.token,
        "p1:ag2",
        json!({"event": "brief", "solution": G, "task": TASK, "budget_tokens": 70}),
    )
    .await;
    let t = text(&j);
    assert!(j["tokens"].as_u64().unwrap() <= 70, "{t}");
    assert!(t.starts_with("### Правила\n"), "{t}");
    assert!(!t.contains("### Файлы"), "{t}");

    // показы — в usage с источником brief
    let db = a.st.users.get(a.st.admin_id).await.unwrap();
    let n: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM usage WHERE event = 'recall_shown' AND source = 'brief'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert!(n > 0, "{n}");

    // бюджет по умолчанию — `recall.brief_tokens`
    let small = api("brief-small-budget", |c| {
        roomy(c);
        c.recall.brief_tokens = 100;
    })
    .await;
    allow_rules(&small).await;
    for i in 0..10 {
        small
            .note(
                "rules",
                &format!("правило-{i}.md"),
                &format!("# Правило {i}\n\nДлинное правило номер {i} про кэш и тесты."),
            )
            .await;
    }
    let j = brief(
        &small,
        &small.token,
        "s",
        json!({"event": "brief", "task": "кэш"}),
    )
    .await;
    let tokens = j["tokens"].as_u64().unwrap();
    assert!(tokens > 0 && tokens <= 100, "{tokens}: {j}");
    // строка правила пакета — `<путь> — <L0> n:<id>` без метки (ревью 8c, п. 13)
    let shown = text(&j)
        .lines()
        .filter(|l| l.starts_with("правило-"))
        .count();
    assert!(shown < 10, "{j}");
}

/// Без `task` — мини-дайджест: правила L0, ловушки, задачи (захваченная родителем — первой);
/// без разделов решений, терминов и файлов. `hooks.subagent_start: false` пакет не гасит:
/// гейт хука — на клиенте (ревью задачи 10, I-1).
#[tokio::test]
async fn brief_without_task_minidigest() {
    let w = world("mini").await;
    let a = &w.a;
    for body in [
        json!({"event": "brief", "solution": G, "parent_id": "p1"}),
        json!({"event": "brief", "solution": G, "parent_id": "p1", "task": "   "}),
    ] {
        let j = brief(a, &a.token, "p1:ag1", body).await;
        let t = text(&j);
        assert!(pos(t, "### Правила") < pos(t, "### Ловушки"), "{t}");
        assert!(pos(t, "### Ловушки") < pos(t, "### Задачи"), "{t}");
        assert!(t.contains(&format!("i:{}", w.gotcha)), "{t}");
        assert!(t.contains(&format!("k:{}", w.task)), "{t}");
        for s in ["### Решения", "### Термины", "### Файлы"] {
            assert!(!t.contains(s), "{s}: {t}");
        }
    }
    let uri = format!("/api/v1/admin/users/{}/settings", a.admin_id());
    let r = a
        .adm(
            Method::PATCH,
            &uri,
            Some(json!({"hooks": {"subagent_start": false}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = brief(
        a,
        &a.token,
        "p1:ag1",
        json!({"event": "brief", "solution": G, "task": TASK}),
    )
    .await;
    assert!(text(&j).contains("### Решения"), "{j}");
}

/// `task` длиннее 2000 символов обрезается (не 400): термин после предела не находится,
/// `warnings: ["task truncated"]`; ровно 2000 — без предупреждения.
#[tokio::test]
async fn brief_long_task_truncated() {
    let w = world("long").await;
    let a = &w.a;
    entry(
        a,
        &a.token,
        &sol(),
        json!({"kind": "term", "title": "Мегатерм", "body": "",
               "data": {"definition": "Термин в хвосте"}}),
    )
    .await;
    let head = "квазикэш ";
    let pad = "я".repeat(2000 - head.chars().count());
    let long = format!("{head}{pad} мегатерм");
    let j = brief(
        a,
        &a.token,
        "s",
        json!({"event": "brief", "solution": G, "task": long}),
    )
    .await;
    let t = text(&j);
    assert!(t.contains("«Квазикэш»"), "{t}");
    assert!(!t.contains("Мегатерм"), "{t}");
    let warnings: Vec<&str> = j["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(warnings.contains(&"task truncated"), "{j}");
    let exact = format!("{head}{pad}");
    assert_eq!(exact.chars().count(), 2000);
    let j = brief(
        a,
        &a.token,
        "s",
        json!({"event": "brief", "solution": G, "task": exact}),
    )
    .await;
    assert!(!j["warnings"].to_string().contains("task truncated"), "{j}");
}

/// Ревью задачи 5, M1 (край 2000): инлайн-код, открытый до 2000-го символа задания и закрытый
/// после него, — код: термин внутри него подсказкой не приходит (маска — по всему заданию, а
/// не по обрезанному); обрезка задания для поиска и предупреждение — как прежде.
#[tokio::test]
async fn brief_task_code_open_at_cut_is_code() {
    let w = world("code-cut").await;
    let a = &w.a;
    entry(
        a,
        &a.token,
        &sol(),
        json!({"kind": "term", "title": "Мегатерм", "body": "",
               "data": {"definition": "Термин в коде на краю"}}),
    )
    .await;
    let head = "квазикэш ";
    let open = " `мегатерм ";
    let pad = "я".repeat(1995 - head.chars().count() - open.chars().count());
    let before = format!("{head}{pad}{open}");
    assert_eq!(before.chars().count(), 1995);
    let task = format!("{before}ещё код` хвост");
    // обратная кавычка открывает код до края 2000, закрывает — после
    let ticks: Vec<usize> = task
        .chars()
        .enumerate()
        .filter(|&(_, c)| c == '`')
        .map(|(i, _)| i)
        .collect();
    assert!(
        ticks.len() == 2 && ticks[0] < 2000 && ticks[1] >= 2000,
        "{ticks:?}"
    );
    let j = brief(
        a,
        &a.token,
        "s",
        json!({"event": "brief", "solution": G, "task": task}),
    )
    .await;
    let t = text(&j);
    assert!(t.contains("«Квазикэш»"), "{t}");
    assert!(!t.contains("Мегатерм"), "{t}");
    assert!(j["warnings"].to_string().contains("task truncated"), "{j}");
}

/// Участник общего решения получает решение, термины и файлы пространства решения, но не
/// Knowledge владельца (ловушку, термин и ссылку на файл с `X-Zam-Solution` этого решения).
#[tokio::test]
async fn brief_participant_scope() {
    let a = api("brief-member", roomy).await;
    let (_, a_tok) = a.new_user("Анна").await;
    let (b_id, b_tok) = a.new_user("Борис").await;
    assert_eq!(register(&a, &a_tok).await.status, StatusCode::CREATED);
    assert_eq!(register(&a, &b_tok).await.status, StatusCode::ACCEPTED);
    let r = a
        .tok(
            &a_tok,
            Method::POST,
            &format!("/api/v1/solutions/{G}/access/{b_id}/approve"),
            Some(json!({"access": "ro"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let kn = "/api/v1/spaces/knowledge/entries";
    let shared = entry(
        &a,
        &a_tok,
        &sol(),
        json!({"kind": "insight", "title": "Кэш решения ломается", "body": "кэш",
               "data": {"kind": "gotcha"}, "refs": {"files": [{"path": "src/shared.rs"}]},
               "force": true}),
    )
    .await;
    let private = entry(
        &a,
        &a_tok,
        kn,
        json!({"kind": "insight", "title": "Кэш Анны ломается", "body": "кэш",
               "data": {"kind": "gotcha"}, "refs": {"files": [{"path": "src/secret.rs"}]},
               "force": true}),
    )
    .await;
    let private_term = entry(
        &a,
        &a_tok,
        kn,
        json!({"kind": "term", "title": "Анникэш", "body": "",
               "data": {"definition": "Личный термин"}}),
    )
    .await;
    let task = "кэш анникэш src/secret.rs src/shared.rs";
    let j = brief(
        &a,
        &b_tok,
        "b1",
        json!({"event": "brief", "solution": G, "task": task}),
    )
    .await;
    let t = text(&j);
    assert!(t.contains(&format!("i:{shared}")), "{t}");
    assert!(!t.contains(&private), "{t}");
    assert!(!t.contains(&private_term), "{t}");
    assert!(!t.contains("Анникэш"), "{t}");
    // у владельца те же записи видны
    let j = brief(
        &a,
        &a_tok,
        "a1",
        json!({"event": "brief", "solution": G, "task": task}),
    )
    .await;
    let t = text(&j);
    assert!(t.contains(&format!("i:{private}")), "{t}");
    assert!(t.contains(&format!("t:{private_term}")), "{t}");
}

/// Файлы `brief` — только решения в области (I-1 финального ревью M4.5): участник с действующим
/// доступом видит свою запись Knowledge со ссылкой на файл решения, после отзыва — нет.
#[tokio::test]
async fn brief_files_excluded_after_revoke() {
    let a = api("brief-revoked", roomy).await;
    let (_, a_tok) = a.new_user("Анна").await;
    let (b_id, b_tok) = a.new_user("Борис").await;
    assert_eq!(register(&a, &a_tok).await.status, StatusCode::CREATED);
    assert_eq!(register(&a, &b_tok).await.status, StatusCode::ACCEPTED);
    let r = a
        .tok(
            &a_tok,
            Method::POST,
            &format!("/api/v1/solutions/{G}/access/{b_id}/approve"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let own = entry(
        &a,
        &b_tok,
        "/api/v1/spaces/knowledge/entries",
        json!({"kind": "insight", "title": "Разбор модуля Бориса", "body": "разбор",
               "data": {"kind": "pattern"}, "refs": {"files": [{"path": "src/boris.rs"}]},
               "force": true}),
    )
    .await;
    let body = json!({"event": "brief", "solution": G, "task": "правка src/boris.rs"});
    let j = brief(&a, &b_tok, "b1", body.clone()).await;
    let t = text(&j);
    assert!(
        t[pos(t, "### Файлы")..].contains(&format!("i:{own}")),
        "{t}"
    );
    let r = a
        .tok(
            &a_tok,
            Method::POST,
            &format!("/api/v1/solutions/{G}/access/{b_id}/revoke"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = brief(&a, &b_tok, "b2", body).await;
    let t = text(&j);
    assert!(!t.contains("### Файлы") && !t.contains(&own), "{t}");
    assert!(
        j["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w == "solution access revoked"),
        "{j}"
    );
}

/// MCP `memory_recall` (сессия `m1`, решение `G`); текст результата.
async fn mcp_recall(a: &Api, args: Value) -> String {
    let b = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "memory.lan:7700")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::AUTHORIZATION, format!("Bearer {}", a.token))
        .header("x-zam-session", "m1")
        .header("x-zam-solution", G);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "memory_recall", "arguments": args}});
    let r = a.send(b.body(Body::from(body.to_string())).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert_ne!(j["result"]["isError"], true, "{j}");
    j["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// MCP `memory_recall {event: "brief", task}` — тот же пакет. Выключенные у пользователя
/// `hooks.subagent_start` и `hooks.session_start` не гасят ни `brief`, ни `recovery`:
/// MCP-вызов от настроек подсказок хуков не зависит (§0, §10; ревью задачи 10, I-1).
#[tokio::test]
async fn mcp_recall_brief() {
    let w = world("mcp").await;
    let a = &w.a;
    let t = mcp_recall(a, json!({"event": "brief", "task": TASK})).await;
    assert!(pos(&t, "### Решения") < pos(&t, "### Термины"), "{t}");
    assert!(t.contains(&format!("i:{}", w.axiom)), "{t}");
    assert!(t.contains(&format!("i:{}", w.file_note)), "{t}");
    let uri = format!("/api/v1/admin/users/{}/settings", a.admin_id());
    let r = a
        .adm(
            Method::PATCH,
            &uri,
            Some(json!({"hooks": {"subagent_start": false, "session_start": false}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let t = mcp_recall(a, json!({"event": "brief", "task": TASK})).await;
    assert!(t.contains(&format!("i:{}", w.axiom)), "{t}");
    let t = mcp_recall(a, json!({"event": "recovery"})).await;
    assert!(t.contains("### Задачи"), "{t}");
    assert!(t.contains(&format!("k:{}", w.task)), "{t}");
}

// ---- M5.6 задача 6: раздел `### Код` пакета под задачу (§10, §17 п. 5) ----

/// Символ карты теста: `(имя, qual, строка, sig)`.
type MapSym = (String, String, u32, String);

/// Карта решения `G` первым токеном: файлы `(путь, [символ])`.
async fn load_map(a: &Api, files: &[(&str, Vec<MapSym>)]) {
    let h = |n: usize| format!("{n:064x}");
    let manifest: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(i, (p, _))| json!({"path": p, "hash": h(i + 1)}))
        .collect();
    let r = a
        .t(
            Method::POST,
            "/api/v1/code/sync",
            Some(json!({"solution": G, "branch": "main", "manifest": manifest})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let up: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(i, (p, syms))| {
            let symbols: Vec<Value> = syms
                .iter()
                .map(|(name, qual, line, sig)| {
                    json!({"name": name, "qual": qual, "kind": "function", "line": line,
                           "end_line": line + 2, "sig": sig,
                           "body_hash": format!("{line:016x}"), "exported": true})
                })
                .collect();
            json!({"path": p, "lang": "rust", "hash": h(i + 1), "size": 10,
                   "parse_state": "ok", "symbols": symbols, "refs": []})
        })
        .collect();
    let r = a
        .t(
            Method::PUT,
            "/api/v1/code/files",
            Some(json!({"solution": G, "branch": "main", "files": up})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

fn fsym(name: &str, line: u32, sig: &str) -> MapSym {
    (name.into(), name.into(), line, sig.into())
}

/// Сервер с решением `G` и картой: `open_store` в `src/store.rs`, шум в `src/other.rs`.
async fn code_world(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    let a = api(&format!("brief-code-{name}"), |c| {
        roomy(c);
        tweak(c);
    })
    .await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    load_map(
        &a,
        &[
            (
                "src/store.rs",
                vec![
                    fsym(
                        "open_store",
                        12,
                        "pub fn open_store(path: &Path) -> Result<Store>",
                    ),
                    fsym("close_store", 40, "pub fn close_store(s: Store)"),
                ],
            ),
            ("src/other.rs", vec![fsym("unrelated", 3, "fn unrelated()")]),
        ],
    )
    .await;
    a
}

/// Текст раздела `### Код` (до следующего заголовка) или `None`.
fn code_section(t: &str) -> Option<String> {
    let start = t.find("### Код\n")?;
    let rest = &t[start..];
    let end = rest[1..].find("\n### ").map_or(rest.len(), |i| i + 1);
    // раздел кончается и пустой строкой: за ней — строка порядка работы субагента (M8.8 §5)
    let sec = &rest[..end];
    let sec = sec.find("\n\n").map_or(sec, |i| &sec[..i]);
    Some(sec.trim_end().to_string())
}

#[tokio::test]
async fn brief_code_section_existing_function_sig_and_path() {
    let a = code_world("sig", |_| {}).await;
    let j = brief(
        &a,
        &a.token,
        "c1:ag",
        json!({"event": "brief", "solution": G, "task": "Почини open_store: падает на пустом пути"}),
    )
    .await;
    let t = text(&j);
    let sec = code_section(t).unwrap_or_else(|| panic!("нет раздела:\n{t}"));
    let lines: Vec<&str> = sec.lines().skip(1).collect();
    assert_eq!(
        lines[0], "src/store.rs:12 function pub fn open_store(path: &Path) -> Result<Store>",
        "{sec}"
    );
    assert!(!sec.contains("unrelated"), "{sec}");
    assert!(
        j["tokens"].as_u64().unwrap() <= 800,
        "пакет ≤ recall.brief_tokens: {j}"
    );
    // символы файла из `task` — после точных имён
    let j = brief(
        &a,
        &a.token,
        "c2:ag",
        json!({"event": "brief", "solution": G, "task": "Перепиши src/store.rs целиком"}),
    )
    .await;
    let sec = code_section(text(&j)).unwrap_or_else(|| panic!("нет раздела: {j}"));
    assert!(sec.contains("src/store.rs:12 function"), "{sec}");
    assert!(sec.contains("src/store.rs:40 function"), "{sec}");
    // задача без имён и путей карты — раздела нет
    let j = brief(
        &a,
        &a.token,
        "c3:ag",
        json!({"event": "brief", "solution": G, "task": "Обнови документацию"}),
    )
    .await;
    assert_eq!(code_section(text(&j)), None, "{j}");
}

#[tokio::test]
async fn brief_code_off_no_section() {
    let a = code_world("off", |_| {}).await;
    let uri = format!("/api/v1/admin/users/{}/settings", a.admin_id());
    let r = a
        .adm(
            Method::PATCH,
            &uri,
            Some(json!({"hooks": {"code_map": false}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // хук `subagent-start` (поле `code_map`) — раздела нет
    let j = brief(
        &a,
        &a.token,
        "off:ag",
        json!({"event": "brief", "solution": G, "task": "Почини open_store", "code_map": true}),
    )
    .await;
    assert_eq!(code_section(text(&j)), None, "{j}");
    // ревью задачи 6, M2: явный вызов (MCP, REST без `code_map`) — раздел есть
    let j = brief(
        &a,
        &a.token,
        "off2:ag",
        json!({"event": "brief", "solution": G, "task": "Почини open_store"}),
    )
    .await;
    assert!(code_section(text(&j)).is_some(), "{j}");
    // `[hooks] code_map = false` клиента — раздела нет и при включённом сервере
    let c = code_world("off-client", |_| {}).await;
    let j = brief(
        &c,
        &c.token,
        "off3:ag",
        json!({"event": "brief", "solution": G, "task": "Почини open_store", "code_map": false}),
    )
    .await;
    assert_eq!(code_section(text(&j)), None, "{j}");
    // `code.brief_tokens = 0` — тоже без раздела
    let b = code_world("zero", |c| c.code.brief_tokens = 0).await;
    let j = brief(
        &b,
        &b.token,
        "zero:ag",
        json!({"event": "brief", "solution": G, "task": "Почини open_store"}),
    )
    .await;
    assert_eq!(code_section(text(&j)), None, "{j}");
}

#[tokio::test]
async fn brief_code_section_budget_150() {
    let a = api("brief-code-budget", roomy).await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let long = "x".repeat(110);
    let syms: Vec<MapSym> = (0..20)
        .map(|k| {
            let name = format!("handler_{k}");
            let sig = format!("pub fn handler_{k}(arg: Value) -> {long}");
            (name.clone(), name, k + 1, sig)
        })
        .collect();
    load_map(&a, &[("src/handlers.rs", syms)]).await;
    let names: Vec<String> = (0..20).map(|k| format!("handler_{k}")).collect();
    let j = brief(
        &a,
        &a.token,
        "b:ag",
        json!({"event": "brief", "solution": G,
               "task": format!("Проверь {} в src/handlers.rs", names.join(", "))}),
    )
    .await;
    let sec = code_section(text(&j)).unwrap_or_else(|| panic!("нет раздела: {j}"));
    assert!(sec.lines().count() - 1 <= 5, "до 5 строк: {sec}");
    assert!(sec.lines().count() > 1, "{sec}");
    assert!(
        zam_store::count_tokens(&format!("\n{sec}\n")) <= 150,
        "раздел ≤ code.brief_tokens: {}",
        zam_store::count_tokens(&sec)
    );
    assert!(j["tokens"].as_u64().unwrap() <= 800, "{j}");
}

// ---- M7.5 §8.9 п. 2: ловушки по триггерам в пакете под задачу ----

/// Строки раздела `### Ловушки` (до пустой строки).
fn traps(t: &str) -> Vec<String> {
    let Some(rest) = t.split("### Ловушки\n").nth(1) else {
        return Vec::new();
    };
    rest.split("\n\n")
        .next()
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Ловушка `kind` в пространстве `space_uri` с триггерами `[(вид, шаблон)]`; id.
async fn trap(
    a: &Api,
    space_uri: &str,
    title: &str,
    kind: &str,
    triggers: &[(&str, &str)],
) -> String {
    let tok = a.token.clone();
    let triggers: Vec<Value> = triggers
        .iter()
        .map(|(t, p)| json!({"type": t, "pattern": p}))
        .collect();
    entry(
        a,
        &tok,
        space_uri,
        json!({"kind": "insight", "title": title, "body": "ровно один раз",
               "data": {"kind": kind}, "triggers": triggers, "force": true}),
    )
    .await
}

fn knowledge() -> String {
    "/api/v1/spaces/knowledge/entries".to_string()
}

/// M7.5 §8.9 п. 2: `file_glob` ловушки — с путём из текста задания (слово с `/` или `\` и
/// расширением; регистр не учитывается) и с путём раздела «Код» (задание без пути, имя символа
/// карты); чужая маска — нет. Слов ловушки в задании нет: её нашёл не поиск.
#[tokio::test]
async fn brief_task_matches_file_glob_from_text() {
    let a = api("brief-trig-glob", roomy).await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let runner = trap(
        &a,
        &sol(),
        "Повтор вызова недопустим",
        "gotcha",
        &[("file_glob", "services/strategyrunner/**")],
    )
    .await;
    let py = trap(
        &a,
        &sol(),
        "Кодировка вывода",
        "gotcha",
        &[("file_glob", "**/*.py")],
    )
    .await;
    let code = trap(
        &a,
        &sol(),
        "Порядок блокировок",
        "failure",
        &[("file_glob", "src/engine/**")],
    )
    .await;
    load_map(
        &a,
        &[(
            "src/engine/core.rs",
            vec![fsym("DemoStrategy", 7, "pub struct DemoStrategy")],
        )],
    )
    .await;
    let j = brief(
        &a,
        &a.token,
        "tg1:ag",
        json!({"event": "brief", "solution": G,
        "task": r"Доработай Services\StrategyRunner\Strategy\DemoStrategy.cs: итоги дня"}),
    )
    .await;
    let t = text(&j);
    let tr = traps(t);
    assert!(
        tr.iter().any(|l| l.ends_with(&format!("i:{runner}"))),
        "{t}"
    );
    assert!(!t.contains(&format!("i:{py}")), "{t}");
    let item = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == format!("i:{runner}"))
        .unwrap_or_else(|| panic!("{j}"));
    assert_eq!(item["reason"], "gotcha", "{j}");
    // путь из раздела «Код»: в задании только имя символа
    let j = brief(
        &a,
        &a.token,
        "tg2:ag",
        json!({"event": "brief", "solution": G,
        "task": "Перепиши DemoStrategy под новый формат"}),
    )
    .await;
    let t = text(&j);
    assert!(
        code_section(t).is_some_and(|s| s.contains("src/engine/core.rs:7")),
        "{t}"
    );
    assert!(
        traps(t).iter().any(|l| l.ends_with(&format!("i:{code}"))),
        "{t}"
    );
    assert!(!t.contains(&format!("i:{runner}")), "{t}");
    // без карты (`code_map: false` хука) — путь кода не вход триггеров
    let j = brief(
        &a,
        &a.token,
        "tg3:ag",
        json!({"event": "brief", "solution": G,
        "task": "Перепиши DemoStrategy под новый формат", "code_map": false}),
    )
    .await;
    assert!(!text(&j).contains(&format!("i:{code}")), "{j}");
}

/// M7.5 §8.9 п. 2: `keyword` — с текстом задания без учёта регистра, целым словом или фразой
/// (пробелы фразы — любые); часть слова не совпадает.
#[tokio::test]
async fn brief_task_matches_keyword() {
    let a = api("brief-trig-kw", roomy).await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let fee = trap(
        &a,
        &knowledge(),
        "Ставка 4.5 вместо 10",
        "gotcha",
        &[("keyword", "комиссия")],
    )
    .await;
    let lots = trap(
        &a,
        &sol(),
        "Округление объёма",
        "failure",
        &[("keyword", "дробные лоты")],
    )
    .await;
    let ask = |s: &'static str, task: &'static str| {
        let a = &a;
        async move {
            let j = brief(
                a,
                &a.token,
                s,
                json!({"event": "brief", "solution": G, "task": task}),
            )
            .await;
            text(&j).to_string()
        }
    };
    let t = ask("kw1:ag", "Проверь КОМИССИЯ ES и ДРОБНЫЕ   лоты в бэктесте").await;
    let tr = traps(&t);
    assert!(tr.iter().any(|l| l.ends_with(&format!("i:{fee}"))), "{t}");
    assert!(tr.iter().any(|l| l.ends_with(&format!("i:{lots}"))), "{t}");
    let t = ask("kw2:ag", "Проверь комиссионные и дробные лотки").await;
    assert!(
        !t.contains(&format!("i:{fee}")) && !t.contains(&format!("i:{lots}")),
        "{t}"
    );
}

/// M7.5 §8.9 п. 2: в «Ловушках» сначала ловушки решения по триггерам, затем Knowledge по
/// триггерам (даже более новые), затем найденные поиском; повторов нет.
#[tokio::test]
async fn brief_solution_traps_before_knowledge() {
    let a = api("brief-trig-order", roomy).await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let own = trap(
        &a,
        &sol(),
        "Сначала копия базы",
        "gotcha",
        &[("keyword", "миграции")],
    )
    .await;
    let kn = trap(
        &a,
        &knowledge(),
        "Остановить воркеры",
        "gotcha",
        &[("keyword", "миграции")],
    )
    .await;
    let found = trap(&a, &sol(), "Перед миграции проверь место", "failure", &[]).await;
    let j = brief(
        &a,
        &a.token,
        "ord:ag",
        json!({"event": "brief", "solution": G,
        "task": "Проведи миграции базы"}),
    )
    .await;
    let t = text(&j);
    let tr = traps(t);
    let at = |id: &str| {
        tr.iter()
            .position(|l| l.ends_with(&format!("i:{id}")))
            .unwrap_or_else(|| panic!("нет i:{id}: {t}"))
    };
    assert!(at(&own) < at(&kn) && at(&kn) < at(&found), "{t}");
    assert_eq!(tr.len(), 3, "{t}");
}

/// M7.5 §8.9 п. 2: предел раздела прежний (`BRIEF_ENTRIES_MAX`): совпавших по триггерам больше —
/// новые первыми, найденная поиском не вошла; ловушка, которую нашли и триггер, и поиск, —
/// одной строкой.
#[tokio::test]
async fn brief_trigger_traps_respect_limit() {
    let a = api("brief-trig-limit", roomy).await;
    assert_eq!(register(&a, &a.token).await.status, StatusCode::CREATED);
    let max = zam_server::api::recall::BRIEF_ENTRIES_MAX;
    let mut ids = Vec::new();
    for i in 0..max + 2 {
        ids.push(
            trap(
                &a,
                &sol(),
                &format!("Шаг выпуска {i}"),
                "gotcha",
                &[("keyword", "релиз")],
            )
            .await,
        );
    }
    // и триггер, и поиск («релиз» в заголовке) — самая новая
    let both = trap(
        &a,
        &sol(),
        "Релиз только с тегом",
        "gotcha",
        &[("keyword", "релиз")],
    )
    .await;
    let search_only = trap(&a, &sol(), "Релиз без записи changelog", "failure", &[]).await;
    let j = brief(
        &a,
        &a.token,
        "lim:ag",
        json!({"event": "brief", "solution": G,
        "task": "Готовим релиз 0.0.18"}),
    )
    .await;
    let t = text(&j);
    let tr = traps(t);
    assert_eq!(tr.len(), max, "{t}");
    assert!(tr[0].ends_with(&format!("i:{both}")), "{t}");
    assert_eq!(t.matches(&format!("i:{both}")).count(), 1, "{t}");
    assert!(
        tr[1].ends_with(&format!("i:{}", ids[max + 1])),
        "новые первыми: {t}"
    );
    assert!(!t.contains(&format!("i:{search_only}")), "{t}");
    assert!(!t.contains(&format!("i:{}", ids[0])), "{t}");
}

// ---- связь потомка в `brief` (M7.6 §9.3 п. 3, CR-23, признак `recall_m76`) ----

/// `parent_id` строки сессии (`GET /sessions/{id}`).
async fn parent_of(a: &Api, id: &str) -> Value {
    let r = a
        .t(Method::GET, &format!("/api/v1/sessions/{id}"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["parent_id"].clone()
}

/// `brief` с явной сессией и `parent_id`: сессия создаётся касанием, пустой родитель
/// записывается; без явной сессии (только тело без `session_id`) — как раньше.
#[tokio::test]
async fn brief_parent_id_links_session() {
    let a = api("brief-parent-link", roomy).await;
    let before = brief(&a, &a.token, "kid-1", json!({"event": "brief"})).await;
    assert_eq!(parent_of(&a, "kid-1").await, Value::Null);
    let j = brief(
        &a,
        &a.token,
        "kid-1",
        json!({"event": "brief", "parent_id": "boss-1"}),
    )
    .await;
    assert_eq!(parent_of(&a, "kid-1").await, "boss-1");
    assert_eq!(j["text"], before["text"], "ответ прежний");
    // сессия, которой ещё не было, — тоже (касание создаёт её)
    brief(
        &a,
        &a.token,
        "kid-2",
        json!({"event": "brief", "parent_id": "boss-1"}),
    )
    .await;
    assert_eq!(parent_of(&a, "kid-2").await, "boss-1");
    // `session_id` тела — тоже явная сессия
    let r = a
        .t(
            Method::POST,
            RECALL,
            Some(json!({"event": "brief", "session_id": "kid-3", "parent_id": "boss-1"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(parent_of(&a, "kid-3").await, "boss-1");
    // прочие события родителя не задают
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "session_start", "parent_id": "boss-1"})),
            &[("x-zam-session", "kid-4")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(parent_of(&a, "kid-4").await, Value::Null);
}

/// Другой уже записанный родитель не меняется, ответ прежний.
#[tokio::test]
async fn brief_parent_id_keeps_existing() {
    let a = api("brief-parent-keep", roomy).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "kid-k", "parent_id": "boss-a"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let j = brief(
        &a,
        &a.token,
        "kid-k",
        json!({"event": "brief", "parent_id": "boss-b"}),
    )
    .await;
    assert!(j["text"].is_string(), "{j}");
    assert_eq!(parent_of(&a, "kid-k").await, "boss-a");
    // тот же родитель — без изменений
    brief(
        &a,
        &a.token,
        "kid-k",
        json!({"event": "brief", "parent_id": "boss-a"}),
    )
    .await;
    assert_eq!(parent_of(&a, "kid-k").await, "boss-a");
}

/// Самоссылка (`parent_id` = сессия запроса) не пишется.
#[tokio::test]
async fn brief_parent_id_self_ignored() {
    let a = api("brief-parent-self", roomy).await;
    brief(
        &a,
        &a.token,
        "kid-s",
        json!({"event": "brief", "parent_id": "kid-s"}),
    )
    .await;
    assert_eq!(parent_of(&a, "kid-s").await, Value::Null);
    // после самоссылки настоящий родитель записывается
    brief(
        &a,
        &a.token,
        "kid-s",
        json!({"event": "brief", "parent_id": "boss-s"}),
    )
    .await;
    assert_eq!(parent_of(&a, "kid-s").await, "boss-s");
}
