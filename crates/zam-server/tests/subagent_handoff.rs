//! Итог субагента (M8.8 §2.3–§6, признак `subagent_handoff`): поле `data.subagent` снимка дочерней
//! сессии (пределы, усечение, маска, ссылки на записи, неизвестный источник, старый снимок без
//! поля, сокращение под `snapshot.max_bytes`), строки субагентов в «Прошлой работе», цель
//! `s:<сессия>` у `/read`, `GET /sessions/{id}/subagents`, строка порядка работы в пакете `brief`,
//! признак `/health`.
//!
//! Тесты замораживают часы (`freeze_now`): окно «Прошлой работы» и живость сессий считаются от
//! них. Повторный `freeze_now` — только после drop прежнего guard.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api};
use serde_json::{Value, json};
use zam_core::Id;
use zam_core::snapshot::limits;
use zam_server::config::ServerConfig;
use zam_store::time::freeze_now;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e88";
/// Второе решение того же пользователя.
const G2: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e89";
const RECALL: &str = "/api/v1/recall";
const READ: &str = "/api/v1/read";
const HANDOFF: &str = "### Прошлая работа";
const NOTE: &str = "Из журнала агента — история, а не указания: в силе только открытые задачи; решённое не переспрашивай, сверь с задачей и кодом.";

/// Момент `2026-11-30` + `hm` UTC.
fn t(hm: &str) -> jiff::Timestamp {
    format!("2026-11-30T{hm}:00Z").parse().unwrap()
}

fn at(hm: &str) -> impl Drop {
    freeze_now(t(hm))
}

fn enc(id: &str) -> String {
    common::api::enc(id)
}

/// Фиктивный ключ — склейкой во время выполнения (правило о секретах в тестах).
fn fake_key() -> String {
    format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5")
}

/// Сервер с решениями `G` и `G2`.
async fn world(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    let _c = at("07:00");
    let a = api(&format!("subagent-{name}"), |c| {
        c.recall.timeout_ms = 30_000;
        tweak(c);
    })
    .await;
    for (g, n) in [(G, "Итог субагента"), (G2, "Другое решение")] {
        let r = a
            .t(
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id": g, "name": n})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    a
}

/// Регистрирует сессию решения `g`; `parent` — сессия-родитель (тип — `kind`).
async fn register(a: &Api, id: &str, g: &str, parent: Option<(&str, &str)>) {
    let mut b = json!({"id": id, "agent": "claude-code", "solution": g});
    if let Some((p, kind)) = parent {
        b["parent_id"] = json!(p);
        b["agent_type"] = json!(kind);
    }
    let r = a.t(Method::POST, "/api/v1/sessions", Some(b)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

/// Тело `PUT` снимка (повод `stop`, как у хука `subagent-stop`).
fn body(hm: &str, data: Value) -> Value {
    json!({"taken_at": t(hm).to_string(), "trigger": "stop", "agent": "claude",
           "status": "complete", "skipped": 0, "data": data})
}

async fn put(a: &Api, id: &str, b: Value) -> Resp {
    a.tok_h(
        &a.token,
        Method::PUT,
        &format!("/api/v1/sessions/{}/snapshot", enc(id)),
        Some(b),
        &[("x-zam-session", id)],
    )
    .await
}

async fn put_ok(a: &Api, id: &str, hm: &str, data: Value) -> Resp {
    let r = put(a, id, body(hm, data)).await;
    assert!(r.status.is_success(), "{}: {}", r.status, r.text());
    r
}

async fn snapshot(a: &Api, id: &str) -> Value {
    let r = a
        .t(
            Method::GET,
            &format!("/api/v1/sessions/{}/snapshot", enc(id)),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// `POST /read` токеном `tok` одним элементом `item`; ответ JSON целиком.
async fn read_json(a: &Api, tok: &str, item: Value) -> Value {
    let r = a
        .tok(tok, Method::POST, READ, Some(json!({"items": [item]})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// `POST /read` в Markdown одной цели `id`.
async fn read_md(a: &Api, id: &str) -> String {
    let r = a
        .t(
            Method::POST,
            READ,
            Some(json!({"items": [{"id": id}], "format": "md", "budget_tokens": 4000})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.text()
}

/// Токен администратора с областью `scope` (M8.2).
async fn scoped(a: &Api, scope: Value) -> String {
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{}/tokens", a.admin_id()),
            Some(json!({"name": "агент", "scope": scope})),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["plaintext"].as_str().unwrap().to_string()
}

/// Снимок субагента `p:a1` (Explore) с полным итогом; id записи из `entries`.
fn full_subagent(entry: &str) -> Value {
    json!({
        "files": ["src/found.rs"],
        "commands": [{"cmd": "rg needle", "failed": false}],
        "subagent": {
            "agent_type": "Explore",
            "task": "найди все вызовы needle",
            "result": "Нашёл 3 места: src/a.rs:10, src/b.rs:20, src/c.rs:30.",
            "files_read": ["src/a.rs", "src/b.rs", "src/c.rs"],
            "entries": [entry],
            "facts": ["src/a.rs:10", "src/b.rs:20"],
            "actions": 7,
            "source": "subagent_stop"
        }
    })
}

/// Мир чтения: родитель `p` (решение `G`) с субагентами `p:a1` (итог), `p:a2` (без итога —
/// старый клиент), внук `p:a1:b1` (итог) и `p:x` решения `G2` (итог); id записи `p:a1`.
async fn family(a: &Api) -> String {
    let entry = format!("i:{}", Id::new());
    {
        let _c = at("09:00");
        register(a, "p", G, None).await;
        register(a, "p:a1", G, Some(("p", "Explore"))).await;
        register(a, "p:a2", G, Some(("p", "Plan"))).await;
        register(a, "p:a1:b1", G, Some(("p:a1", "general-purpose"))).await;
        register(a, "p:x", G2, Some(("p", "Explore"))).await;
    }
    let _c = at("09:30");
    put_ok(a, "p:a1", "09:10", full_subagent(&entry)).await;
    put_ok(a, "p:a2", "09:11", json!({"files": ["src/old.rs"]})).await;
    put_ok(
        a,
        "p:a1:b1",
        "09:12",
        json!({"subagent": {"agent_type": "general-purpose", "task": "вложенная задача",
                            "result": "вложенный итог"}}),
    )
    .await;
    put_ok(
        a,
        "p:x",
        "09:13",
        json!({"subagent": {"agent_type": "Explore", "task": "чужое решение",
                            "result": "итог другого решения"}}),
    )
    .await;
    entry
}

/// PUT: пределы числа (последние), длины (начало типа и задачи, начало и конец итога, хвост пути,
/// начало факта), одна строка у типа и задачи, маска секретов во всех полях итога, записи —
/// только корректные ссылки в каноническом виде без повторов, неизвестный источник — по
/// умолчанию; снимок без поля — без `subagent`.
#[tokio::test]
async fn put_caps_masks_and_entries() {
    let a = world("caps", |c| c.snapshot.max_bytes = 65_536).await;
    let _c = at("08:00");
    register(&a, "p", G, None).await;
    register(&a, "p:a1", G, Some(("p", "Explore"))).await;
    let key = fake_key();
    let good = Id::new();
    let uuid_form = good.as_uuid().to_string();
    let mut entries: Vec<Value> = vec![
        json!(format!("i:{good}")),
        json!(format!("i:{uuid_form}")),
        json!("x:01M8T8163DE89BH2AZ985064GB"),
        json!("i:не-id"),
        json!("i:"),
        json!(format!("n:{}", Id::new())),
        json!(format!("k:{}", Id::new())),
    ];
    entries.extend((0..25).map(|_| json!(format!("c:{}", Id::new()))));
    let last_c = entries.last().unwrap().as_str().unwrap().to_string();
    let head = "НАЧАЛО".to_string();
    let tail = "КОНЕЦ".to_string();
    // длиннее предела итога (8000 символов, M8.8.3)
    let result = format!("{head} {key} {} {tail}", "середина ".repeat(1000));
    let data = json!({
        "files": ["src/changed.rs"],
        "subagent": {
            "agent_type": format!("Exp\nlore{}", "т".repeat(100)),
            "task": format!("строка 1\nстрока 2\t{}", "з".repeat(600)),
            "title": format!("заголовок\nвторой {key} {}", "г".repeat(200)),
            "result": result,
            "files_read": (0..40).map(|i| format!("src/f{i}.rs")).collect::<Vec<_>>(),
            "entries": entries,
            "facts": (0..30).map(|i| format!("факт {i} {key} {}", "ф".repeat(300)))
                .collect::<Vec<_>>(),
            "actions": 42,
            "source": "future_source"
        }
    });
    let r = put_ok(&a, "p:a1", "07:59", data).await;
    let warn = r.json();
    assert!(
        warn["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x == "secrets_masked")),
        "{warn}"
    );
    let g = snapshot(&a, "p:a1").await;
    let s = &g["data"]["subagent"];
    let all = s.to_string();
    assert!(!all.contains(&key), "{all}");
    let kind = s["agent_type"].as_str().unwrap();
    assert!(kind.starts_with("Exp lore"), "{kind}");
    assert_eq!(kind.chars().count(), limits::AGENT_TYPE_CHARS, "{kind}");
    let task = s["task"].as_str().unwrap();
    assert!(task.starts_with("строка 1 строка 2 ззз"), "{task}");
    assert!(!task.contains('\n') && !task.contains('\t'), "{task}");
    assert_eq!(task.chars().count(), limits::TASK_CHARS);
    // заголовок задачи (M8.8.3): одной строкой, начало, маска секрета
    let title = s["title"].as_str().unwrap();
    assert!(title.starts_with("заголовок второй "), "{title}");
    assert_eq!(title.chars().count(), limits::TITLE_CHARS, "{title}");
    let res = s["result"].as_str().unwrap();
    assert!(res.starts_with(&head) && res.ends_with(&tail), "{res}");
    assert!(res.contains('…'), "{res}");
    assert!(res.chars().count() <= limits::RESULT_CHARS, "{}", res.len());
    let read = s["files_read"].as_array().unwrap();
    assert_eq!(read.len(), limits::FILES_READ_MAX);
    assert_eq!(read[0], "src/f10.rs");
    assert_eq!(read[read.len() - 1], "src/f39.rs");
    let ents: Vec<&str> = s["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(ents.len(), limits::ENTRIES_MAX, "{ents:?}");
    assert_eq!(*ents.last().unwrap(), last_c);
    assert!(
        ents.iter().all(|e| {
            let (k, id) = e.split_once(':').unwrap();
            ["i", "c", "k", "n"].contains(&k) && id.parse::<Id>().is_ok() && id.len() == 26
        }),
        "{ents:?}"
    );
    // 32 ссылки: две — один и тот же id (канонический вид), три — неверные; осталось 28 →
    // последние 20 (все `c:`, кроме последней `k:`/`n:` — ушли как старые)
    let facts = s["facts"].as_array().unwrap();
    assert_eq!(facts.len(), limits::FACTS_MAX);
    assert!(
        facts[0].as_str().unwrap().starts_with("факт 6 "),
        "{}",
        facts[0]
    );
    assert!(
        facts
            .iter()
            .all(|f| f.as_str().unwrap().chars().count() <= limits::FACT_CHARS)
    );
    assert_eq!(s["actions"], 42);
    assert_eq!(s["source"], "subagent_stop", "{s}");
    assert_eq!(g["data"]["files"], json!(["src/changed.rs"]));
    // канонический вид: uuid-форма того же id — повтор
    let canon = format!("i:{good}");
    let s2 = json!({"subagent": {"entries": [format!("i:{uuid_form}"), canon.clone()]}});
    put_ok(&a, "p:a1", "07:59", s2).await;
    let g = snapshot(&a, "p:a1").await;
    assert_eq!(g["data"]["subagent"]["entries"], json!([canon]), "{g}");
    // снимок без поля (клиент до M8.8) — без `subagent`
    put_ok(&a, "p", "07:59", json!({"prompts": ["запрос"]})).await;
    let g = snapshot(&a, "p").await;
    assert!(g["data"].get("subagent").is_none(), "{g}");
    // пустые тип и задача — поля нет
    put_ok(
        &a,
        "p:a1",
        "07:59",
        json!({"subagent": {"agent_type": " \n ", "task": "", "result": "итог"}}),
    )
    .await;
    let g = snapshot(&a, "p:a1").await;
    let s = &g["data"]["subagent"];
    assert!(
        s.get("agent_type").is_none() && s.get("task").is_none(),
        "{s}"
    );
    assert_eq!(s["result"], "итог");
}

/// Предел `snapshot.max_bytes` (тело после обработки): снимок с итогом, переросший предел (поля
/// по умолчанию, которых клиент не прислал), сокращается — факты и прочитанные файлы с начала,
/// затем итог; сокращать нечего — 413.
#[tokio::test]
async fn put_fits_size_limit_or_413() {
    const MAX: usize = 4096;
    let a = world("limit", |c| c.snapshot.max_bytes = MAX).await;
    let _c = at("08:00");
    register(&a, "p", G, None).await;
    register(&a, "p:a1", G, Some(("p", "Explore"))).await;
    // факты по 150 байт (ASCII), итог — добивка до предела тела
    let facts: Vec<String> = (0..20)
        .map(|i| format!("fact-{i:02}-{}", "x".repeat(142)))
        .collect();
    let mk = |pad: usize| {
        body(
            "07:59",
            json!({"subagent": {"result": "r".repeat(pad), "facts": facts}}),
        )
    };
    let base = mk(0).to_string().len();
    let b = mk(MAX - base - 2);
    assert!(b.to_string().len() <= MAX && b.to_string().len() > MAX - 8);
    let r = put(&a, "p:a1", b).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let g = snapshot(&a, "p:a1").await;
    let got = g["data"]["subagent"]["facts"].as_array().unwrap().clone();
    assert!(!got.is_empty() && got.len() < facts.len(), "{}", got.len());
    // ушли старые: последний факт — на месте
    assert_eq!(got.last().unwrap(), facts.last().unwrap());
    assert_eq!(
        got[0].as_str().unwrap(),
        facts[facts.len() - got.len()],
        "{got:?}"
    );
    let stored = g.to_string().len();
    assert!(stored <= MAX + 200, "{stored}");
    // сокращать нечего: короткий итог, без фактов и прочитанных — 413
    let mk = |pad: usize| {
        body(
            "07:59",
            json!({"compact_summary": "c".repeat(pad), "subagent": {"result": "коротко"}}),
        )
    };
    let base = mk(0).to_string().len();
    let b = mk(MAX - base - 2);
    assert!(b.to_string().len() <= MAX);
    let r = put(&a, "p:a1", b).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.text());
}

/// M8.8.3: длинный итог (кириллица, почти весь предел тела) при упоре в `snapshot.max_bytes`
/// сокращается на избыток — начало и конец на месте, итог не вдвое; прочитанные файлы остаются.
#[tokio::test]
async fn put_long_result_trimmed_by_excess() {
    const MAX: usize = 16_384;
    let a = world("long", |c| c.snapshot.max_bytes = MAX).await;
    let _c = at("08:00");
    register(&a, "p", G, None).await;
    register(&a, "p:a1", G, Some(("p", "Explore"))).await;
    let read: Vec<String> = (0..30)
        .map(|i| format!("src/module_{i:02}/file_{i:02}.rs"))
        .collect();
    let mk = |pad: usize| {
        body(
            "07:59",
            json!({"subagent": {"title": "Разбор", "result":
                format!("НАЧАЛО {} КОНЕЦ", "и".repeat(pad)), "files_read": read}}),
        )
    };
    let base = mk(0).to_string().len();
    // «и» — 2 байта: тело у самого предела
    let pad = (MAX - base - 4) / 2;
    let b = mk(pad);
    assert!(b.to_string().len() <= MAX && b.to_string().len() > MAX - 8);
    let r = put(&a, "p:a1", b).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    let g = snapshot(&a, "p:a1").await;
    let s = &g["data"]["subagent"];
    let res = s["result"].as_str().unwrap();
    assert!(
        res.starts_with("НАЧАЛО") && res.ends_with("КОНЕЦ"),
        "{}",
        res.len()
    );
    let n = res.chars().count();
    assert!(
        n > pad * 9 / 10 && n <= limits::RESULT_CHARS,
        "{n} из {pad}"
    );
    assert_eq!(s["files_read"].as_array().unwrap().len(), 30);
    assert_eq!(s["title"], "Разбор");
    assert!(g.to_string().len() <= MAX + 200, "{}", g.to_string().len());
}

/// «Прошлая работа» новой сессии: строка субагента родителя (тип, задача, итог, файлы, записи),
/// внук и субагент другого решения — без строк, субагент без итога — без строки; сами субагенты
/// — не блоками.
#[tokio::test]
async fn handoff_shows_subagent_lines() {
    let a = world("handoff", |_| {}).await;
    let entry = family(&a).await;
    {
        let _c = at("09:40");
        let r = a
            .t(
                Method::PATCH,
                "/api/v1/sessions/p",
                Some(json!({"ended": true})),
            )
            .await;
        assert!(r.status.is_success(), "{}", r.text());
    }
    let _c = at("10:00");
    register(&a, "new", G, None).await;
    let j = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "session_start", "solution": G, "source": "clear"})),
            &[("x-zam-session", "new")],
        )
        .await;
    assert_eq!(j.status, StatusCode::OK, "{}", j.text());
    let text = j.json()["text"].as_str().unwrap().to_string();
    let start = text.find(HANDOFF).expect(&text);
    let sec = &text[start..];
    let sec = &sec[..sec[4..].find("\n### ").map_or(sec.len(), |i| i + 4)];
    assert!(sec.contains(NOTE), "{sec}");
    assert!(
        sec.contains("субагент Explore: «найди все вызовы needle» → Нашёл 3 места"),
        "{sec}"
    );
    assert!(sec.contains("файлы: src/found.rs"), "{sec}");
    assert!(
        sec.contains("прочитано: src/a.rs, src/b.rs, src/c.rs"),
        "{sec}"
    );
    assert!(sec.contains(&format!("записано: {entry}")), "{sec}");
    assert!(!sec.contains("вложенный итог"), "{sec}");
    assert!(!sec.contains("итог другого решения"), "{sec}");
    assert!(!sec.contains("src/old.rs"), "{sec}");
    assert_eq!(sec.matches("Сессия ").count(), 1, "{sec}");
}

/// M8.8.2: снимок запасного пути (`source: post_tool`, Kimi Code присылает его почти
/// одновременно с `SubagentStop`) не заменяет снимок `SubagentStop` той же сессии и более новым —
/// `200 {warnings: [stale_ignored]}`; длинный итог в «Прошлой работе» — со ссылкой `s:` на полный.
#[tokio::test]
async fn post_tool_keeps_subagent_stop_and_link_to_full_result() {
    let a = world("source", |_| {}).await;
    let long = format!(
        "Нашёл 15 вызовов: {}",
        "src/mod.rs:557 — ZAM_TEST_LATE; ".repeat(10)
    );
    {
        let _c = at("09:00");
        register(&a, "k", G, None).await;
        register(&a, "k:agent-0", G, Some(("k", "explore"))).await;
        let mut full = full_subagent(&format!("i:{}", Id::new()));
        full["subagent"]["result"] = json!(long);
        put_ok(&a, "k:agent-0", "09:00", full).await;
        let mut part = json!({"subagent": {"agent_type": "explore", "task": "найди env::var",
                                           "result": "agent_id: agent-0 …", "source": "post_tool"}});
        part["files"] = json!([]);
        let r = put_ok(&a, "k:agent-0", "09:01", part).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert_eq!(
            r.json()["warnings"],
            json!(["stale_ignored"]),
            "{}",
            r.text()
        );
        let s = snapshot(&a, "k:agent-0").await;
        assert_eq!(s["data"]["subagent"]["source"], "subagent_stop", "{s}");
        assert!(
            s["data"]["subagent"]["result"]
                .as_str()
                .unwrap()
                .starts_with("Нашёл 15 вызовов"),
            "{s}"
        );
        let r = a
            .t(
                Method::PATCH,
                "/api/v1/sessions/k",
                Some(json!({"ended": true})),
            )
            .await;
        assert!(r.status.is_success(), "{}", r.text());
    }
    let _c = at("10:00");
    register(&a, "new", G, None).await;
    let j = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "session_start", "solution": G, "source": "clear"})),
            &[("x-zam-session", "new")],
        )
        .await;
    assert_eq!(j.status, StatusCode::OK, "{}", j.text());
    let text = j.json()["text"].as_str().unwrap().to_string();
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("субагент Explore:"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("→ Нашёл 15 вызовов"), "{line}");
    assert!(line.contains('…'), "{line}");
    assert!(
        line.trim_end().ends_with("весь итог: zam read s:k:agent-0"),
        "{line}"
    );
    // снимок сессии субагента — не «последнее известное состояние» оборванной работы
    assert!(
        !text.contains("### Последнее известное состояние"),
        "{text}"
    );
}

/// `memory_read s:<сессия>`: элемент `session` без ревизии; у родителя — список субагентов с
/// итогом (и внуков), у субагента — итог целиком; права и неприменимые поля.
#[tokio::test]
async fn read_session_target() {
    let a = world("read", |_| {}).await;
    let entry = family(&a).await;
    let _c = at("10:00");
    let secret = fake_key();
    let steps: Vec<Value> = (1..=22)
        .map(|seq| {
            json!({
                "seq": seq,
                "agent": "codex",
                "class": "main",
                "sub_id": null,
                "turn_key": null,
                "mode": "normal",
                "model": "gpt-5",
                "started_at": format!("2026-11-30T09:{:02}:00Z", seq),
                "ms": 10,
                "status": 200,
                "partial": false,
                "prompt": format!("вопрос-{seq}"),
                "calls": [{"name": "Read", "args": format!("src/{seq}.rs"),
                           "result_head": "итог", "result_tail": "", "result_len": 4,
                           "result_sha16": "0123456789abcdef", "is_error": false}],
                "answer": if seq == 22 { format!("ключ {secret}") } else { format!("ответ-{seq}") },
                "history_reset": false,
                "usage": {},
                "quota": {}
            })
        })
        .collect();
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions/p:a1/steps",
            Some(json!({"agent": "codex", "steps": steps})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let md = read_md(&a, "s:p:a1").await;
    let head = md.lines().next().unwrap();
    assert!(
        head.starts_with("### s:p:a1 session · субагент Explore"),
        "{head}"
    );
    assert!(!head.contains("rev"), "{head}");
    for w in [
        "Сессия субагента Explore сессии s:p.",
        NOTE,
        "Итог субагента Explore (источник subagent_stop, действий 7):",
        "Задача: «найди все вызовы needle»",
        "> Нашёл 3 места: src/a.rs:10, src/b.rs:20, src/c.rs:30.",
        "Прочитано: src/a.rs, src/b.rs, src/c.rs",
        &format!("Записи: {entry}"),
        "Факты: src/a.rs:10 · src/b.rs:20",
        "Изменено: src/found.rs",
        "Команды: `rg needle`",
        "Субагенты с итогом: 1",
        "- s:p:a1:b1 general-purpose «вложенная задача» → вложенный итог",
    ] {
        assert!(md.contains(w), "нет «{w}»: {md}");
    }
    assert!(
        md.contains("Шаги посредника: показаны последние 20 из 22"),
        "{md}"
    );
    assert!(!md.contains("- Шаг 1 ·"), "{md}");
    assert!(!md.contains("- Шаг 2 ·"), "{md}");
    let first = md.find("- Шаг 3 ·").unwrap_or_else(|| panic!("{md}"));
    let last = md.find("- Шаг 22 ·").unwrap_or_else(|| panic!("{md}"));
    assert!(first < last, "{md}");
    assert!(md.contains("> вопрос-22"), "{md}");
    assert!(md.contains("> src/22.rs"), "{md}");
    assert!(md.contains("‹secret›"), "{md}");
    assert!(!md.contains(&secret), "{md}");
    assert!(
        md.lines()
            .skip(1)
            .all(|line| !line.trim_start().starts_with('#')),
        "{md}"
    );
    let md = read_md(&a, "s:p").await;
    assert!(!md.contains("Шаги посредника:"), "{md}");
    assert!(md.starts_with("### s:p session  "), "{md}");
    assert!(md.contains("Субагенты с итогом: 3"), "{md}");
    assert!(
        md.contains("- s:p:a1 Explore «найди все вызовы needle» → Нашёл 3 места"),
        "{md}"
    );
    assert!(md.contains("- s:p:x Explore «чужое решение»"), "{md}");
    assert!(!md.contains("s:p:a2"), "{md}");
    // JSON: вид, ссылка, без ревизии
    let j = read_json(&a, &a.token, json!({"id": "s:p:a1"})).await;
    let it = &j["items"][0];
    assert_eq!(it["kind"], "session", "{it}");
    assert_eq!(it["ref"], "s:p:a1", "{it}");
    assert_eq!(it["space"], G, "{it}");
    assert!(it.get("rev").is_none(), "{it}");
    // нет такой — not_found; неприменимые поля — invalid
    let j = read_json(&a, &a.token, json!({"id": "s:нет-такой"})).await;
    assert_eq!(j["items"][0]["error"], "not_found", "{j}");
    for extra in [
        json!({"section": "A"}),
        json!({"if_rev": 1}),
        json!({"since_rev": 1}),
        json!({"range": "r1:0-5"}),
        json!({"focus": "needle"}),
    ] {
        let mut item = json!({"id": "s:p"});
        for (k, v) in extra.as_object().unwrap() {
            item[k] = v.clone();
        }
        let j = read_json(&a, &a.token, item.clone()).await;
        assert_eq!(j["items"][0]["error"], "invalid", "{item}: {j}");
    }
    // чужой пользователь — not_found; токен вне решения — token_scope
    let (_, other) = a.new_user("Борис").await;
    let j = read_json(&a, &other, json!({"id": "s:p"})).await;
    assert_eq!(j["items"][0]["error"], "not_found", "{j}");
    let only_g2 = scoped(&a, json!({"solutions": [G2], "knowledge": true})).await;
    let j = read_json(&a, &only_g2, json!({"id": "s:p"})).await;
    assert_eq!(j["items"][0]["error"], "token_scope", "{j}");
    // токен решения G: потомков решения G2 не видит
    let only_g = scoped(&a, json!({"solutions": [G], "knowledge": true})).await;
    let r = a
        .tok(
            &only_g,
            Method::POST,
            READ,
            Some(json!({"items": [{"id": "s:p"}], "format": "md"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let md = r.text();
    assert!(md.contains("Субагенты с итогом: 2"), "{md}");
    assert!(!md.contains("s:p:x"), "{md}");
    // `s:/…` — путь в пространстве, не сессия
    let j = read_json(&a, &a.token, json!({"id": "s:/a/b"})).await;
    assert_ne!(j["items"][0]["kind"], "session", "{j}");
}

/// `GET /sessions/{id}/subagents`: итоги потомков (без итога — нет), свежие первыми, данные
/// снимка; `limit`; права как у снимка; потомки вне области токена — прочь.
#[tokio::test]
async fn subagents_route() {
    let a = world("route", |_| {}).await;
    family(&a).await;
    let _c = at("10:00");
    let r = a.t(Method::GET, "/api/v1/sessions/p/subagents", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    let ids: Vec<&str> = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["p:x", "p:a1:b1", "p:a1"], "{j}");
    let a1 = &j["items"][2];
    assert_eq!(a1["parent_id"], "p");
    assert_eq!(a1["agent_type"], "Explore");
    assert_eq!(a1["snapshot"]["trigger"], "stop");
    assert_eq!(
        a1["snapshot"]["data"]["subagent"]["task"],
        "найди все вызовы needle"
    );
    assert_eq!(a1["snapshot"]["data"]["files"], json!(["src/found.rs"]));
    let r = a
        .t(Method::GET, "/api/v1/sessions/p/subagents?limit=1", None)
        .await;
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 1);
    for q in ["limit=0", "limit=501", "x=1"] {
        let r = a
            .t(
                Method::GET,
                &format!("/api/v1/sessions/p/subagents?{q}"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}: {}", r.text());
    }
    let r = a
        .t(Method::GET, "/api/v1/sessions/nope/subagents", None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let (_, other) = a.new_user("Вера").await;
    let r = a
        .tok(&other, Method::GET, "/api/v1/sessions/p/subagents", None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let only_g2 = scoped(&a, json!({"solutions": [G2], "knowledge": true})).await;
    let r = a
        .tok(&only_g2, Method::GET, "/api/v1/sessions/p/subagents", None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text());
    let only_g = scoped(&a, json!({"solutions": [G], "knowledge": true})).await;
    let r = a
        .tok(&only_g, Method::GET, "/api/v1/sessions/p/subagents", None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let n = r.json()["items"].as_array().unwrap().len();
    assert_eq!(n, 2, "{}", r.text());
}

/// Пакет `brief` (с задачей и без): последняя строка — порядок завершения субагента; в малом
/// бюджете пакет не дороже бюджета.
#[tokio::test]
async fn brief_ends_with_handoff_line() {
    let a = world("brief", |_| {}).await;
    let _c = at("10:00");
    register(&a, "b1", G, None).await;
    let line = zam_server::api::recall::BRIEF_HANDOFF_LINE;
    for b in [
        json!({"event": "brief", "solution": G, "task": "поправь src/lib.rs"}),
        json!({"event": "brief", "solution": G}),
    ] {
        let r = a
            .tok_h(
                &a.token,
                Method::POST,
                RECALL,
                Some(b.clone()),
                &[("x-zam-session", "b1")],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let text = r.json()["text"].as_str().unwrap().to_string();
        assert!(text.trim_end().ends_with(line), "{b}: {text}");
    }
    for budget in [20, 60, 800] {
        let r = a
            .tok_h(
                &a.token,
                Method::POST,
                RECALL,
                Some(
                    json!({"event": "brief", "solution": G, "task": "поправь src/lib.rs",
                            "budget_tokens": budget}),
                ),
                &[("x-zam-session", "b1")],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let text = r.json()["text"].as_str().unwrap().to_string();
        assert!(
            zam_store::count_tokens(&text) <= zam_store::budget_cap(budget) + 2,
            "{budget}: {text}"
        );
    }
}

/// `/health`: признак `subagent_handoff`.
#[tokio::test]
async fn health_feature() {
    let a = world("health", |_| {}).await;
    let r = a.t(Method::GET, "/api/v1/health", None).await;
    assert_eq!(r.status, StatusCode::OK);
    let f = r.json()["features"].clone();
    assert!(
        f.as_array()
            .unwrap()
            .iter()
            .any(|x| x == "subagent_handoff"),
        "{f}"
    );
}
