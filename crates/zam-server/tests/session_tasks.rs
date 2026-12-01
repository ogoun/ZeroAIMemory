//! Дисциплина задачи в долгой сессии (M8.7 §3, §5.2): `session_tasks`, `task_stale_min` и
//! `updated_at` в `GET /sessions/{id}` (признак `session_tasks`); захват без отдельного шага при
//! смене статуса явной сессией (REST, MCP; неявная сессия MCP — без захвата; аудит
//! `entry.claim` с `auto`); строка-действие о застое в дайджесте и пакете восстановления (есть /
//! нет / порог / не больше 2), «(шаг от …)» в пакете восстановления, без повтора в разделе снимка;
//! раздел действующего протокола и поле `agent_block` при устаревшем блоке.
//!
//! Все тесты файла замораживают часы (`freeze_now` держит блокировку тестовых точек): часы общие
//! для процесса, и давность шага, последнее обращение сессии и сроки захвата задаются ими.
mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, api, enc};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;
use zam_store::time::freeze_now;

const KN: &str = "/api/v1/spaces/knowledge/entries";
const RECALL: &str = "/api/v1/recall";
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e87";

fn roomy(c: &mut ServerConfig) {
    c.recall.timeout_ms = 30_000;
}

/// Момент `2026-11-10` + `hm` (`"08:00"`) UTC.
fn t(hm: &str) -> jiff::Timestamp {
    format!("2026-11-10T{hm}:00Z").parse().unwrap()
}

/// Часы на `hm` до drop результата.
fn at(hm: &str) -> impl Drop + use<> {
    freeze_now(t(hm))
}

async fn world(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    let _c = at("07:00");
    let a = api(&format!("session-tasks-{name}"), |c| {
        roomy(c);
        tweak(c);
    })
    .await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Задачи сессии"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    a
}

fn id(v: &Value) -> String {
    v["id"]
        .as_str()
        .unwrap_or_else(|| panic!("нет id: {v}"))
        .to_string()
}

/// Задача в Knowledge от сессии `session` (`None` — без сессии); id.
async fn new_task(a: &Api, session: Option<&str>, title: &str) -> String {
    let h: Vec<(&str, &str)> = session.map(|s| ("x-zam-session", s)).into_iter().collect();
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            KN,
            Some(json!({"kind": "task", "title": title, "body": "план",
                        "data": {"next_step": "начать"}})),
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    id(&r.json())
}

async fn entry(a: &Api, id: &str) -> Value {
    let r = a
        .t(Method::GET, &format!("/api/v1/entries/{id}"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// `PATCH` с `If-Match` текущей ревизии от сессии `session` (`None` — без заголовка).
async fn patch(a: &Api, session: Option<&str>, id: &str, b: Value) -> Resp {
    let uri = format!("/api/v1/entries/{id}");
    let rev = entry(a, id).await["rev"].to_string();
    let mut h = vec![("if-match", rev.as_str())];
    if let Some(s) = session {
        h.push(("x-zam-session", s));
    }
    a.tok_h(&a.token, Method::PATCH, &uri, Some(b), &h).await
}

async fn patch_ok(a: &Api, session: Option<&str>, id: &str, b: Value) -> Value {
    let r = patch(a, session, id, b).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

async fn claim(a: &Api, session: &str, id: &str, ttl: u32) {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/entries/{id}/claim"),
            Some(json!({"ttl_min": ttl})),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

async fn release(a: &Api, session: &str, id: &str) {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/entries/{id}/release"),
            None,
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

/// Обращение сессии (поиск с `X-Zam-Session`): `last_seen_at` — сейчас.
async fn touch(a: &Api, session: &str) {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/search",
            Some(json!({"query": "ничего"})),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

async fn session_json(a: &Api, s: &str) -> Value {
    let r = a
        .t(Method::GET, &format!("/api/v1/sessions/{}", enc(s)), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Ответ `/recall` сессии `session`.
async fn recall(a: &Api, session: &str, b: Value) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(b),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

async fn digest(a: &Api, session: &str) -> String {
    recall(a, session, json!({"event": "session_start"})).await["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Строка-действие о застое задачи `id` с заголовком `title` и шагом от `step` (`HH:MM`).
fn stale_line(id: &str, title: &str, step: &str) -> String {
    format!(
        "ZeroAIMemory: ⚠ задача k:{id} «{title}» — шаг не обновлялся с 2026-11-10 {step} UTC, а \
         сессия работала после — обнови status и next_step (memory_update_entry action=status; \
         без MCP — zam task status)."
    )
}

/// Раздел `### Задачи` текста: от заголовка до пустой строки.
fn tasks_section(text: &str) -> &str {
    let start = text
        .find("### Задачи\n")
        .unwrap_or_else(|| panic!("нет раздела задач: {text}"));
    text[start..].split("\n\n").next().unwrap()
}

/// §3.1: `session_tasks` — задачи `in_progress`/`blocked`, захваченные сессией, с её последней
/// ревизией или созданные ею; чужой живой захват, закрытые, `open` и чужие задачи — нет; недавно
/// менявшиеся первыми, до 5; `claimed` — живой захват этой сессией; у `claimed_tasks` —
/// `updated_at`; `task_stale_min` — ключ конфигурации.
#[tokio::test]
async fn session_tasks_in_get_session() {
    let a = world("get", |c| c.recall.task_stale_min = 45).await;
    // создана S и взята ею в работу (захват — сам, §3.2)
    let created = {
        let _c = at("08:00");
        let k = new_task(&a, Some("S"), "Создана S").await;
        patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
        k
    };
    // создана без сессии, последняя ревизия — S, захват снят
    let revised = {
        let _c = at("08:01");
        let k = new_task(&a, None, "Правлена S").await;
        patch_ok(
            &a,
            Some("S"),
            &k,
            json!({"status": "blocked", "blocked_by": "ревью"}),
        )
        .await;
        release(&a, "S", &k).await;
        k
    };
    // создана S, но в работе у O (живой чужой захват) — не задача S
    let foreign = {
        let _c = at("08:02");
        let k = new_task(&a, Some("S"), "У другой сессии").await;
        patch_ok(&a, Some("O"), &k, json!({"status": "in_progress"})).await;
        k
    };
    // чужая задача и закрытая задача S
    {
        let _c = at("08:03");
        let k = new_task(&a, Some("O"), "Чужая").await;
        patch_ok(&a, Some("O"), &k, json!({"status": "in_progress"})).await;
        let d = new_task(&a, Some("S"), "Закрыта").await;
        patch_ok(&a, Some("S"), &d, json!({"status": "done"})).await;
        // open, созданная S, — не в работе
        new_task(&a, Some("S"), "Открыта").await;
    }
    let _c = at("08:10");
    let j = session_json(&a, "S").await;
    assert_eq!(j["task_stale_min"], 45, "{j}");
    let st = j["session_tasks"].as_array().unwrap();
    let ids: Vec<&str> = st.iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [revised.as_str(), created.as_str()], "{j}");
    assert!(!ids.contains(&foreign.as_str()));
    assert_eq!(st[0]["status"], "blocked");
    assert_eq!(st[0]["claimed"], false);
    assert_eq!(st[0]["title"], "Правлена S");
    assert_eq!(st[0]["next_step"], "начать");
    assert_eq!(st[1]["claimed"], true);
    let ts = |v: &Value| -> jiff::Timestamp { v["updated_at"].as_str().unwrap().parse().unwrap() };
    assert_eq!(ts(&st[1]), t("08:00"), "{j}");
    assert_eq!(ts(&st[0]), t("08:01"), "{j}");
    // claimed_tasks — прежний состав и `updated_at`
    let ct = j["claimed_tasks"].as_array().unwrap();
    assert_eq!(ct.len(), 1, "{j}");
    assert_eq!(ct[0]["id"], created.as_str());
    assert_eq!(ts(&ct[0]), t("08:00"));
    // не больше 5, недавно менявшиеся первыми
    drop(_c);
    let mut more = Vec::new();
    for i in 0..5 {
        let _c = at(&format!("09:0{i}"));
        let k = new_task(&a, Some("S"), &format!("Ещё {i}")).await;
        patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
        more.push(k);
    }
    let _c = at("09:30");
    let j = session_json(&a, "S").await;
    let ids: Vec<String> = j["session_tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    let want: Vec<String> = more.iter().rev().cloned().collect();
    assert_eq!(ids, want, "{j}");
    // признак возможности
    let h = a.t(Method::GET, "/api/v1/health", None).await.json();
    assert!(
        h["features"]
            .as_array()
            .unwrap()
            .contains(&json!("session_tasks")),
        "{h}"
    );
}

/// §3.2: статус `in_progress`/`blocked` явной сессией захватывает свободную задачу на 120 мин, свой
/// захват продлевает и не укорачивает, чужой живой не трогает (правка проходит); без сессии и
/// `open` — без захвата; `done` снимает; изменение одного захвата ревизии не создаёт; аудит
/// `entry.claim` с `auto: true`.
#[tokio::test]
async fn status_autoclaims_and_extends() {
    let a = world("claim", |_| {}).await;
    let claimed_by = |e: &Value| e["data"]["claimed_by"].clone();
    let until = |e: &Value| -> jiff::Timestamp {
        e["data"]["claimed_by"]["until"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    let _c = at("08:00");
    let k = new_task(&a, None, "Захват").await;
    // без сессии — без захвата
    let e = patch_ok(&a, None, &k, json!({"status": "in_progress"})).await;
    assert!(e["data"].get("claimed_by").is_none(), "{e}");
    // open — без захвата
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "open"})).await;
    assert!(e["data"].get("claimed_by").is_none(), "{e}");
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
    assert_eq!(claimed_by(&e)["session"], "S", "{e}");
    assert_eq!(until(&e), t("10:00"));
    drop(_c);
    // свой захват продлевается; повтор статуса без изменений — без ревизии
    let _c = at("09:00");
    let rev = entry(&a, &k).await["rev"].clone();
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
    assert_eq!(until(&e), t("11:00"));
    assert_eq!(e["rev"], rev, "только захват — без ревизии");
    // длинный свой захват блокировкой не укорачивается
    claim(&a, "S", &k, 600).await;
    let e = patch_ok(
        &a,
        Some("S"),
        &k,
        json!({"status": "blocked", "blocked_by": "ждём"}),
    )
    .await;
    assert_eq!(until(&e), t("19:00"), "{e}");
    release(&a, "S", &k).await;
    // чужой живой захват — правка проходит, захват прежний
    claim(&a, "O", &k, 30).await;
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
    assert_eq!(e["status"], "in_progress");
    assert_eq!(claimed_by(&e)["session"], "O", "{e}");
    drop(_c);
    // чужой истёк — захват этой сессией
    let _c = at("09:40");
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "blocked"})).await;
    assert_eq!(claimed_by(&e)["session"], "S", "{e}");
    // done снимает
    let e = patch_ok(&a, Some("S"), &k, json!({"status": "done"})).await;
    assert!(e["data"].get("claimed_by").is_none(), "{e}");
    // аудит: захваты правкой статуса — `entry.claim` с `auto`
    let audit = a
        .adm(Method::GET, "/api/v1/admin/audit?limit=100", None, None)
        .await
        .json();
    let auto: Vec<&Value> = audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["target"] == k.as_str()
                && r["action"] == "entry.claim"
                && r["details"]["auto"] == true
        })
        .collect();
    // 08:00 (захват), 09:00 (продление), 09:40 (после чужого); 09:00 blocked при длинном захвате —
    // срок прежний, записи нет
    assert_eq!(auto.len(), 3, "{audit}");
    assert!(
        auto.iter().all(|r| r["details"]["session"] == "S"),
        "{audit}"
    );
}

/// JSON-RPC `tools/call` к `/mcp` (`session` — заголовок `X-Zam-Session` или без него).
async fn mcp_call(a: &Api, session: Option<&str>, name: &str, args: Value) -> Value {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::HOST, "memory.lan:7700")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::AUTHORIZATION, format!("Bearer {}", a.token));
    if let Some(s) = session {
        b = b.header("x-zam-session", s);
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": name, "arguments": args}});
    let r = a.send(b.body(Body::from(body.to_string())).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert_ne!(j["result"]["isError"], true, "{j}");
    j
}

/// §3.2: MCP `memory_update_entry action=status` с явной сессией захватывает; без заголовка —
/// неявная сессия (R13, последняя сессия хуков) захвата не ставит.
#[tokio::test]
async fn mcp_status_autoclaim_only_explicit() {
    let a = world("mcp", |_| {}).await;
    let _c = at("08:00");
    // сессия хуков — кандидат неявной сессии MCP
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "hooks-1", "agent": "claude-code"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let k = new_task(&a, None, "Через MCP").await;
    let rev = entry(&a, &k).await["rev"].clone();
    mcp_call(
        &a,
        None,
        "memory_update_entry",
        json!({"id": format!("k:{k}"), "action": "status", "rev": rev, "status": "in_progress"}),
    )
    .await;
    let e = entry(&a, &k).await;
    assert_eq!(e["status"], "in_progress");
    assert!(e["data"].get("claimed_by").is_none(), "неявная сессия: {e}");
    mcp_call(
        &a,
        Some("mcp-s"),
        "memory_update_entry",
        json!({"id": format!("k:{k}"), "action": "status", "rev": e["rev"], "status": "blocked"}),
    )
    .await;
    let e = entry(&a, &k).await;
    assert_eq!(e["data"]["claimed_by"]["session"], "mcp-s", "{e}");
}

/// §3.3: строка-действие о застое — задача сессии `in_progress`, шаг старше последнего обращения
/// сессии больше чем на `recall.task_stale_min`; первой в `### Задачи` дайджеста и пакета
/// восстановления; ровно порог — нет; другая сессия, `blocked` и обновлённая задача — нет; не
/// больше двух строк; строка задачи сессии в пакете восстановления — «(шаг от …)».
#[tokio::test]
async fn stale_action_lines() {
    let a = world("stale", |_| {}).await;
    let k = {
        let _c = at("08:00");
        let k = new_task(&a, Some("S"), "Долгая работа").await;
        patch_ok(
            &a,
            Some("S"),
            &k,
            json!({"status": "in_progress", "next_step": "прогон"}),
        )
        .await;
        k
    };
    // сессия работала до 08:30 — ровно порог: строки нет
    {
        let _c = at("08:30");
        touch(&a, "S").await;
    }
    {
        let _c = at("08:31");
        let text = digest(&a, "S").await;
        assert!(!text.contains("⚠ задача"), "{text}");
    }
    // работа после порога (последнее обращение — 08:40)
    {
        let _c = at("08:40");
        touch(&a, "S").await;
    }
    let line = stale_line(&k, "Долгая работа", "08:00");
    {
        let _c = at("08:41");
        let text = digest(&a, "S").await;
        let sec = tasks_section(&text);
        assert!(
            sec.starts_with(&format!("### Задачи\n{line}\n")),
            "первой в разделе: {text}"
        );
        // строка задачи дайджеста — без времени шага (только пакет восстановления)
        assert!(!text.contains("(шаг от"), "{text}");
        // другая сессия — без строки
        let other = digest(&a, "O").await;
        assert!(!other.contains("⚠ задача"), "{other}");
    }
    {
        let _c = at("08:42");
        let j = recall(&a, "S", json!({"event": "recovery"})).await;
        let text = j["text"].as_str().unwrap();
        let sec = tasks_section(text);
        assert!(sec.starts_with(&format!("### Задачи\n{line}\n")), "{text}");
        assert!(
            sec.contains(&format!(
                "ZeroAIMemory: [in_progress] Долгая работа — далее: прогон (шаг от 2026-11-10 \
                 08:00 UTC) — k:{k}"
            )),
            "{text}"
        );
        // session_start после сжатия — тот же пакет
        let j = recall(
            &a,
            "S",
            json!({"event": "session_start", "source": "compact"}),
        )
        .await;
        assert!(j["text"].as_str().unwrap().contains(&line), "{j}");
    }
    // шаг обновлён — строки о задаче нет
    {
        let _c = at("09:00");
        patch_ok(
            &a,
            Some("S"),
            &k,
            json!({"status": "in_progress", "next_step": "отчёт"}),
        )
        .await;
    }
    {
        let _c = at("09:01");
        let text = digest(&a, "S").await;
        assert!(!text.contains(&format!("⚠ задача k:{k}")), "{text}");
    }
}

/// §3.3: строк-действий не больше двух — по порядку задач сессии (недавно менявшиеся первыми);
/// `blocked` строки не даёт.
#[tokio::test]
async fn stale_lines_at_most_two() {
    let a = world("stale-two", |_| {}).await;
    let mut ks = Vec::new();
    for (hm, title) in [
        ("08:00", "Первая"),
        ("08:01", "Вторая"),
        ("08:02", "Третья"),
    ] {
        let _c = at(hm);
        let k = new_task(&a, Some("S"), title).await;
        patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
        ks.push(k);
    }
    {
        let _c = at("08:03");
        let b = new_task(&a, Some("S"), "Ждёт ревью").await;
        patch_ok(&a, Some("S"), &b, json!({"status": "blocked"})).await;
    }
    {
        let _c = at("08:50");
        touch(&a, "S").await;
    }
    let _c = at("08:51");
    let text = digest(&a, "S").await;
    assert_eq!(text.matches("ZeroAIMemory: ⚠ задача").count(), 2, "{text}");
    let sec = tasks_section(&text);
    let want = format!(
        "### Задачи\n{}\n{}\n",
        stale_line(&ks[2], "Третья", "08:02"),
        stale_line(&ks[1], "Вторая", "08:01")
    );
    assert!(sec.starts_with(&want), "{text}");
    assert!(!text.contains("«Ждёт ревью» — шаг"), "{text}");
}

/// §3.3: порог — ключ `recall.task_stale_min`: та же история при 45 мин строки не даёт.
#[tokio::test]
async fn stale_threshold_from_config() {
    let a = world("stale-45", |c| c.recall.task_stale_min = 45).await;
    {
        let _c = at("08:00");
        let k = new_task(&a, Some("S"), "Порог").await;
        patch_ok(&a, Some("S"), &k, json!({"status": "in_progress"})).await;
    }
    {
        let _c = at("08:40");
        touch(&a, "S").await;
    }
    let _c = at("08:41");
    assert!(!digest(&a, "S").await.contains("⚠ задача"));
}

/// §3.3: раздел снимка пакета восстановления не повторяет строку `задача k:… не обновлялась с …`
/// для задачи со строкой-действием; без строки-действия — строка снимка на месте.
#[tokio::test]
async fn snapshot_does_not_repeat_stale_task() {
    let a = world("snapshot", |_| {}).await;
    let sol = [("x-zam-solution", G)];
    let reg = |id: &'static str| {
        let a = &a;
        async move {
            let r = a
                .t(
                    Method::POST,
                    "/api/v1/sessions",
                    Some(json!({"id": id, "agent": "claude-code", "solution": G})),
                )
                .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
        }
    };
    let task_in_g = |session: &'static str, title: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok_h(
                    &a.token,
                    Method::POST,
                    &format!("/api/v1/spaces/{G}/entries"),
                    Some(json!({"kind": "task", "title": title})),
                    &[("x-zam-session", session)],
                )
                .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
            let k = id(&r.json());
            patch_ok(a, Some(session), &k, json!({"status": "in_progress"})).await;
            k
        }
    };
    let put = |session: &'static str| {
        let a = &a;
        async move {
            let b = json!({"taken_at": t("09:00").to_string(), "trigger": "stop",
                           "agent": "claude", "status": "complete", "skipped": 0,
                           "data": {"prompts": ["почини сборку"], "files": ["src/lib.rs"]}});
            let r = a
                .tok_h(
                    &a.token,
                    Method::PUT,
                    &format!("/api/v1/sessions/{session}/snapshot"),
                    Some(b),
                    &[("x-zam-session", session)],
                )
                .await;
            assert!(r.status.is_success(), "{}", r.text());
        }
    };
    let (ka, kb) = {
        let _c = at("08:00");
        reg("A").await;
        reg("B").await;
        (
            task_in_g("A", "Задача A").await,
            task_in_g("B", "Задача B").await,
        )
    };
    // A работала после шага (08:50), B — нет
    {
        let _c = at("08:50");
        touch(&a, "A").await;
    }
    {
        let _c = at("09:00");
        put("A").await;
        put("B").await;
    }
    let _c = at("09:10");
    let rec = |s: &'static str| {
        let a = &a;
        async move {
            let r = a
                .tok_h(
                    &a.token,
                    Method::POST,
                    RECALL,
                    Some(json!({"event": "recovery", "solution": G})),
                    &[("x-zam-session", s), sol[0]],
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text());
            r.json()["text"].as_str().unwrap().to_string()
        }
    };
    let text = rec("A").await;
    assert!(
        text.contains(&stale_line(&ka, "Задача A", "08:00")),
        "{text}"
    );
    assert!(
        text.contains("### Последнее известное состояние"),
        "раздел снимка остаётся: {text}"
    );
    assert!(
        !text.contains(&format!("задача k:{ka} не обновлялась")),
        "без повтора: {text}"
    );
    let text = rec("B").await;
    assert!(!text.contains("⚠ задача"), "{text}");
    assert!(
        text.contains(&format!(
            "задача k:{kb} не обновлялась с 2026-11-10 08:00:00"
        )),
        "{text}"
    );
}

/// §5.2: устаревший блок — напоминание «скажи пользователю — нужен `zam init`» и раздел
/// `### Действующий протокол (v11)` (текст блока без заголовка, адреса и решения) — вне бюджета,
/// как Rules (резерв Rules в `rules_tokens` прежний); `agent_block {current, outdated}` у
/// `session_start` и `recovery`; актуальный блок и `prompt` — без раздела.
#[tokio::test]
async fn outdated_block_carries_protocol() {
    let a = world("protocol", |_| {}).await;
    let _c = at("08:00");
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/settings",
            Some(json!({"rules": {"agent_write": true}})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    a.note("rules", "правило.md", "# Правило\n\nВсегда пиши тесты.")
        .await;
    let cur = zam_core::AGENT_BLOCK_VERSION;
    let old = recall(
        &a,
        "S",
        json!({"event": "session_start", "agent_block_version": cur - 1}),
    )
    .await;
    let text = old["text"].as_str().unwrap();
    assert_eq!(
        old["agent_block"],
        json!({"current": cur, "outdated": true})
    );
    assert!(
        text.contains(&format!(
            "ZeroAIMemory: Блок ZeroAIMemory устарел (v{} → v{cur}): скажи пользователю — нужен \
             `zam init` (или WebUI); до обновления работай по разделу «Действующий протокол».",
            cur - 1
        )),
        "{text}"
    );
    let head = format!("### Действующий протокол (v{cur})\n");
    let sec = text
        .split(&head)
        .nth(1)
        .unwrap_or_else(|| panic!("нет раздела: {text}"));
    let sec = sec.split("\n\n").next().unwrap();
    assert!(
        sec.starts_with("Без MCP — `zam`; неясно — протокол `zam guide`.\n- Опора"),
        "{sec}"
    );
    for want in [
        "веха (этап сделан, прогон начат или завершён, ждёшь человека) → сразу `status` и \
         `next_step`",
        "Общие правила — в Rules.",
        "Нет строк `ZeroAIMemory:`",
    ] {
        assert!(sec.contains(want), "{want}: {sec}");
    }
    for no in ["## Память", "ZeroAIMemoryUrl", "Решение:", "{rules}"] {
        assert!(!sec.contains(no), "{no}: {sec}");
    }
    // напоминание — сразу перед разделом
    let notice = text.find("устарел (v").unwrap();
    assert!(notice < text.find(&head).unwrap(), "{text}");
    // актуальный блок: ни напоминания, ни раздела; резерв Rules — тот же
    let fresh = recall(
        &a,
        "S",
        json!({"event": "session_start", "agent_block_version": cur}),
    )
    .await;
    assert_eq!(
        fresh["agent_block"],
        json!({"current": cur, "outdated": false})
    );
    let ft = fresh["text"].as_str().unwrap();
    assert!(
        !ft.contains("Действующий протокол") && !ft.contains("устарел"),
        "{ft}"
    );
    assert!(old["rules_tokens"].as_u64().unwrap() > 0, "{old}");
    assert_eq!(old["rules_tokens"], fresh["rules_tokens"]);
    // без версии — не устарел
    let none = recall(&a, "S", json!({"event": "session_start"})).await;
    assert_eq!(none["agent_block"]["outdated"], false, "{none}");
    // пакет восстановления — тоже
    let rec = recall(
        &a,
        "S",
        json!({"event": "recovery", "agent_block_version": 1}),
    )
    .await;
    assert_eq!(rec["agent_block"]["outdated"], true, "{rec}");
    assert!(rec["text"].as_str().unwrap().contains(&head), "{rec}");
    // предел канала хука — раздел вне бюджета остаётся (снимаются правила)
    let lim = recall(
        &a,
        "S",
        json!({"event": "session_start", "agent_block_version": 1, "source": "startup",
               "output_limit": {"unit": "bytes", "max": 4000}}),
    )
    .await;
    let lt = lim["text"].as_str().unwrap();
    assert!(lt.contains(&head) && lt.len() <= 4000, "{lt}");
    // prompt — без поля
    let p = recall(
        &a,
        "S",
        json!({"event": "prompt", "prompt": "почини сборку"}),
    )
    .await;
    assert!(p.get("agent_block").is_none(), "{p}");
}
