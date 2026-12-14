//! Снимок сессии из шагов посредника памяти на сервере (M9.1 §8.4, задача 13 — линия отсечения):
//! сессия только с шагами — в разделе «Последнее известное состояние» дайджеста и пакета
//! восстановления и в `GET …/snapshot` (повод `proxy`, 200); `PUT` с поводом `proxy` — 422;
//! снимок хука дополняется шагами той же сессии; шаги не видны другому пользователю и другой
//! сессии; команды шагов — под правилами флагов `zam_secrets::mask_flags`.
//!
//! Часы заморожены (`freeze_now`), как в `snapshot.rs`: сроки живости (10 мин) задаются ими.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;
use zam_store::time::freeze_now;

/// Решение тестов.
const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e27";
const TITLE: &str = "### Последнее известное состояние";

/// Момент `2026-11-10` + `hm` (`"08:00"`) UTC.
fn t(hm: &str) -> jiff::Timestamp {
    format!("2026-11-10T{hm}:00Z").parse().unwrap()
}

/// Часы на `hm` до drop результата.
fn at(hm: &str) -> impl Drop {
    freeze_now(t(hm))
}

fn snap_uri(id: &str) -> String {
    format!("/api/v1/sessions/{}/snapshot", common::api::enc(id))
}

/// Сервер и пользователь «Анна» с решением `G`; её токен.
async fn world(name: &str) -> (Api, String) {
    let _c = at("07:00");
    let a = api(&format!("proxy-snapshot-{name}"), |c: &mut ServerConfig| {
        c.recall.timeout_ms = 30_000;
    })
    .await;
    let (_, tok) = a.new_user("Анна").await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Посредник"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    (a, tok)
}

/// Вызов инструмента `name` с аргументами `args` (JSON-текстом, как пишет посредник).
fn call(name: &str, args: Value) -> Value {
    json!({"name": name, "args": args.to_string(), "result_head": "ok", "result_tail": "",
           "result_len": 2, "result_sha16": "0123456789abcdef", "is_error": false})
}

/// Шаг `seq` Claude Code класса `main`, начатый в `hm`.
fn step(seq: u64, hm: &str, prompt: Option<&str>, calls: Value) -> Value {
    json!({
        "seq": seq, "agent": "claude-code", "class": "main", "sub_id": null, "turn_key": "t1",
        "mode": "normal", "model": "claude-x", "started_at": t(hm).to_string(), "ms": 1000,
        "status": 200, "partial": false, "prompt": prompt, "calls": calls, "answer": "ответ",
        "history_reset": false, "usage": {"input_fresh": 10, "output": 5}, "quota": {}
    })
}

/// Пачка шагов сессии `session` решения `G` от токена `tok`; ожидается 200.
async fn post_steps(a: &Api, tok: &str, session: &str, steps: Value) {
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("/api/v1/sessions/{session}/steps"),
            Some(json!({"agent": "claude-code", "solution": G, "steps": steps})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
}

/// Ответ `/recall` сессии `session` пользователя `tok`: текст.
async fn recall(a: &Api, tok: &str, session: &str, b: Value) -> String {
    let r = a
        .tok_h(
            tok,
            Method::POST,
            "/api/v1/recall",
            Some(b),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()["text"].as_str().unwrap().to_string()
}

/// Дайджест старта сессии `session` в решении `G`.
async fn digest(a: &Api, tok: &str, session: &str) -> String {
    recall(
        a,
        tok,
        session,
        json!({"event": "session_start", "solution": G}),
    )
    .await
}

/// Раздел снимка в тексте (до пустой строки перед следующим разделом).
fn section(text: &str) -> Option<&str> {
    let start = text.find(TITLE)?;
    Some(text[start..].split("\n\n").next().unwrap())
}

/// Сессия `id` (`GET /sessions/{id}`) — JSON.
async fn session_json(a: &Api, tok: &str, id: &str) -> Value {
    let r = a
        .tok(tok, Method::GET, &format!("/api/v1/sessions/{id}"), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// `snapshot_at` сессии `id` в списке `GET /sessions` (0.0.37-m9.1.1, Д4); поля нет — `None`.
async fn list_snapshot_at(a: &Api, tok: &str, id: &str) -> Option<String> {
    let r = a
        .tok(tok, Method::GET, "/api/v1/sessions?limit=500", None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    let s = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("нет сессии {id}: {v}"))
        .clone();
    s["snapshot_at"].as_str().map(str::to_string)
}

/// Регистрирует сессию `id` решения `G`.
async fn register(a: &Api, tok: &str, id: &str) {
    let r = a
        .tok(
            tok,
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": id, "agent": "claude-code", "solution": G})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

/// Шаги сессии `P` двумя пачками: 08:00–08:01 — запрос, правка `parser.rs` и чтение `lib.rs`;
/// 08:12 — команда.
async fn steps_only(a: &Api, tok: &str) {
    {
        // первая пачка регистрирует сессию: `last_seen_at` — 08:00
        let _c = at("08:00");
        let edit = json!({"file_path": "/home/u/proj/src/parser.rs", "old_string": "a",
                          "new_string": "b"});
        post_steps(
            a,
            tok,
            "P",
            json!([
                step(1, "08:00", Some("почини парсер"), json!([])),
                step(
                    2,
                    "08:01",
                    None,
                    json!([
                        call("Edit", edit),
                        call("Read", json!({"file_path": "/home/u/proj/src/lib.rs"}))
                    ])
                ),
            ]),
        )
        .await;
    }
    // вторая пачка поля касания сессии не меняет: живость держит только шаг 08:12
    let _c = at("08:12");
    post_steps(
        a,
        tok,
        "P",
        json!([step(
            3,
            "08:12",
            None,
            json!([call("Bash", json!({"command": "cargo test -p parser"}))])
        )]),
    )
    .await;
}

/// Бриф T13 `digest_uses_steps_when_no_hook_snapshot`: сессия только с шагами посредника
/// (снимка хука нет) — в разделе дайджеста другой сессии: момент — начало последнего шага,
/// запрос, изменённый файл (чтение — не изменение; корня у шагов нет — путь как есть), команда.
/// Пакет восстановления своей сессии — тот же раздел без проверок живости. Рецензия T13 (M7):
/// живой сессию держит именно шаг — обращение (`last_seen_at`, 08:00) к 08:15 старше 10 мин.
#[tokio::test]
async fn digest_uses_steps_when_no_hook_snapshot() {
    let (a, tok) = world("digest").await;
    steps_only(&a, &tok).await;
    let p = session_json(&a, &tok, "P").await;
    assert!(
        p["last_seen_at"]
            .as_str()
            .unwrap()
            .starts_with("2026-11-10T08:00"),
        "{p}"
    );
    {
        // шаг 08:12 моложе 10 мин — сессия жива, раздела нет
        let _c = at("08:15");
        let text = digest(&a, &tok, "B").await;
        assert!(section(&text).is_none(), "{text}");
    }
    {
        let _c = at("08:40");
        let text = digest(&a, &tok, "B").await;
        let sec = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
        assert!(
            sec.starts_with(
                "### Последнее известное состояние (снимок 2026-11-10 08:12:00, извлечено автоматически)"
            ),
            "{sec}"
        );
        assert!(sec.contains("почини парсер"), "{sec}");
        assert!(sec.contains("Файлы: /home/u/proj/src/parser.rs"), "{sec}");
        assert!(sec.contains("cargo test -p parser"), "{sec}");
        assert!(!sec.contains("lib.rs"), "чтение — не изменение: {sec}");
    }
    let _c = at("08:41");
    let text = recall(&a, &tok, "P", json!({"event": "recovery", "solution": G})).await;
    let sec = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
    assert!(sec.contains("Файлы: /home/u/proj/src/parser.rs"), "{sec}");
}

/// Итоговая рецензия M9.1, I1: шаги субагента со своим id сессии (пачка с `parent`, как у
/// субагента Codex с регистрацией родителя) заводят сессию дочерней — `parent_id` родителя; её нет
/// в «Последнем известном состоянии» дайджеста, хотя её шаги свежее и отметки конца нет. Корневая
/// сессия с шагами без `parent` — в разделе, как прежде (раздел — при изменённых файлах).
#[tokio::test]
async fn subagent_steps_session_not_in_digest() {
    let (a, tok) = world("subagent").await;
    let edit = |path: &str| {
        call(
            "Edit",
            json!({"file_path": path, "old_string": "a", "new_string": "b"}),
        )
    };
    {
        let _c = at("08:00");
        register(&a, &tok, "C").await;
        post_steps(
            &a,
            &tok,
            "R",
            json!([step(
                1,
                "08:00",
                Some("корневой запрос"),
                json!([edit("/home/u/proj/src/root.rs")])
            )]),
        )
        .await;
    }
    {
        let _c = at("08:12");
        let mut s = step(1, "08:12", None, json!([edit("/home/u/proj/src/child.rs")]));
        s["class"] = json!("subagent");
        s["sub_id"] = json!("explorer");
        let r = a
            .tok(
                &tok,
                Method::POST,
                "/api/v1/sessions/C-sub/steps",
                Some(json!({"agent": "claude-code", "solution": G, "parent": "C",
                            "steps": [s]})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let sub = session_json(&a, &tok, "C-sub").await;
    assert_eq!(sub["parent_id"], "C", "{sub}");
    assert!(sub["ended_at"].is_null(), "{sub}");
    assert!(session_json(&a, &tok, "R").await["parent_id"].is_null());
    let _c = at("08:40");
    let text = digest(&a, &tok, "B").await;
    let sec = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
    assert!(sec.contains("Файлы: /home/u/proj/src/root.rs"), "{sec}");
    assert!(!sec.contains("child.rs"), "сессия субагента: {sec}");
}

/// [решение контроллера M9.1] Сессия только с шагами: `GET …/snapshot` — 200, снимок из шагов с
/// поводом `proxy` (не хранится); `PUT` с поводом `proxy` — 422, снимок не меняется. Сессия
/// без шагов и снимка — 404, как прежде.
#[tokio::test]
async fn get_steps_only_snapshot_proxy_trigger() {
    let (a, tok) = world("get").await;
    {
        let _c = at("08:05");
        post_steps(
            &a,
            &tok,
            "P",
            json!([
                step(
                    1,
                    "08:00",
                    Some("вопрос"),
                    json!([call(
                        "Write",
                        json!({"file_path": "src/a.rs", "content": "x"})
                    )])
                ),
                step(
                    2,
                    "08:05",
                    None,
                    json!([call("Bash", json!({"command": "cargo build"}))])
                ),
            ]),
        )
        .await;
    }
    let _c = at("08:10");
    let r = a.tok(&tok, Method::GET, &snap_uri("P"), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let g = r.json();
    assert_eq!(g["trigger"], "proxy", "{g}");
    assert_eq!(g["agent"], "claude", "{g}");
    assert_eq!(g["status"], "complete", "{g}");
    assert!(
        g["taken_at"]
            .as_str()
            .unwrap()
            .starts_with("2026-11-10T08:05:00"),
        "{g}"
    );
    assert!(g["bytes"].as_u64().unwrap() > 0, "{g}");
    // список сессий несёт момент снимка из шагов (Д4 живой проверки)
    let listed = list_snapshot_at(&a, &tok, "P").await;
    assert!(
        listed
            .as_deref()
            .is_some_and(|t| t.starts_with("2026-11-10T08:05:00")),
        "{listed:?}"
    );
    assert_eq!(g["data"]["prompts"], json!(["вопрос"]), "{g}");
    assert_eq!(g["data"]["files"], json!(["src/a.rs"]), "{g}");
    assert_eq!(
        g["data"]["commands"],
        json!([{"cmd": "cargo build", "failed": false}]),
        "{g}"
    );
    let b = json!({"taken_at": t("08:10").to_string(), "trigger": "proxy", "agent": "claude",
                   "status": "complete", "skipped": 0, "data": {"prompts": ["подмена"]}});
    let r = a
        .tok_h(
            &tok,
            Method::PUT,
            &snap_uri("P"),
            Some(b),
            &[("x-zam-session", "P")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    let g = a.tok(&tok, Method::GET, &snap_uri("P"), None).await.json();
    assert_eq!(g["trigger"], "proxy", "{g}");
    assert_eq!(g["data"]["prompts"], json!(["вопрос"]), "{g}");
    register(&a, &tok, "Q").await;
    let r = a.tok(&tok, Method::GET, &snap_uri("Q"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    assert_eq!(list_snapshot_at(&a, &tok, "Q").await, None);
}

/// Снимок хука дополняется шагами той же сессии: повод и конспект — хука, момент — поздний,
/// пути шагов — относительно корня, выведенного из путей хука, запросы и команды — без повторов.
#[tokio::test]
async fn get_merges_hook_snapshot_and_steps() {
    let (a, tok) = world("merge").await;
    {
        let _c = at("08:00");
        register(&a, &tok, "P").await;
    }
    {
        let _c = at("08:03");
        let b = json!({"taken_at": t("08:03").to_string(), "trigger": "stop", "agent": "claude",
                       "status": "complete", "skipped": 0,
                       "data": {"compact_summary": "КОНСПЕКТ-МАРКЕР",
                                "prompts": ["почини парсер"], "files": ["src/lib.rs"],
                                "commands": [{"cmd": "cargo check", "failed": false}],
                                "ended_at": t("08:03").to_string()}});
        let r = a
            .tok_h(
                &tok,
                Method::PUT,
                &snap_uri("P"),
                Some(b),
                &[("x-zam-session", "P")],
            )
            .await;
        assert!(r.status.is_success(), "{}: {}", r.status, r.text());
        drop(_c);
        let _c = at("08:05");
        post_steps(
            &a,
            &tok,
            "P",
            json!([
                step(
                    1,
                    "08:00",
                    Some("почини парсер"),
                    json!([call(
                        "Edit",
                        json!({"file_path": "/home/u/proj/src/lib.rs"})
                    )])
                ),
                step(
                    2,
                    "08:05",
                    Some("и тесты"),
                    json!([
                        call("Write", json!({"file_path": "/home/u/proj/src/new.rs"})),
                        call("Bash", json!({"command": "cargo test"}))
                    ])
                ),
            ]),
        )
        .await;
    }
    let _c = at("08:10");
    let g = a.tok(&tok, Method::GET, &snap_uri("P"), None).await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text());
    let g = g.json();
    assert_eq!(g["trigger"], "stop", "{g}");
    assert!(
        g["taken_at"]
            .as_str()
            .unwrap()
            .starts_with("2026-11-10T08:05:00"),
        "{g}"
    );
    // в списке — тот же поздний момент, что `taken_at` снимка
    assert_eq!(
        list_snapshot_at(&a, &tok, "P").await.as_deref(),
        g["taken_at"].as_str()
    );
    let d = &g["data"];
    assert_eq!(d["compact_summary"], "КОНСПЕКТ-МАРКЕР", "{g}");
    assert_eq!(d["prompts"], json!(["почини парсер", "и тесты"]), "{g}");
    assert_eq!(d["files"], json!(["src/lib.rs", "src/new.rs"]), "{g}");
    assert_eq!(
        d["commands"],
        json!([{"cmd": "cargo check", "failed": false}, {"cmd": "cargo test", "failed": false}]),
        "{g}"
    );
}

/// [решение контроллера M9.1] Шаги читаются только для той же сессии в базе пользователя
/// запроса: участник общего решения (другой пользователь) снимка сессии не видит (404), в его
/// дайджесте раздела о ней нет; другая сессия владельца шагов чужой сессии не получает.
#[tokio::test]
async fn steps_not_visible_to_other_user_or_session() {
    let (a, owner) = world("foreign").await;
    let (member_id, member) = {
        let _c = at("07:30");
        let (member_id, member) = a.new_user("Борис").await;
        let r = a
            .tok(
                &member,
                Method::POST,
                "/api/v1/solutions",
                Some(json!({"agent_solution_id": G, "name": "Посредник"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
        let r = a
            .tok(
                &owner,
                Method::POST,
                &format!("/api/v1/solutions/{G}/access/{member_id}/approve"),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        (member_id, member)
    };
    assert!(!member_id.is_empty());
    steps_only(&a, &owner).await;
    {
        let _c = at("08:30");
        register(&a, &owner, "Q").await;
    }
    let _c = at("08:40");
    let r = a.tok(&member, Method::GET, &snap_uri("P"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    let text = digest(&a, &member, "M").await;
    assert!(section(&text).is_none(), "{text}");
    let r = a.tok(&owner, Method::GET, &snap_uri("Q"), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.text());
    // владелец свой раздел видит (проверка опоры теста)
    let text = digest(&a, &owner, "B").await;
    assert!(section(&text).is_some(), "{text}");
}

/// [решение контроллера M9.1] Команды шагов в выдаче — и под правилами флагов командной строки
/// (`-p<пароль>` у mysql), как команды снимка хука у клиента.
#[tokio::test]
async fn steps_commands_masked_by_flag_rules() {
    let (a, tok) = world("flags").await;
    // фиктивный пароль — склейкой во время выполнения
    let pass = format!("{}{}", "letmein", "2024");
    let command = format!("mysql -u root -p{pass} shop");
    {
        let _c = at("08:00");
        post_steps(
            &a,
            &tok,
            "P",
            json!([step(
                1,
                "08:00",
                None,
                json!([call("Bash", json!({ "command": command }))])
            )]),
        )
        .await;
    }
    let _c = at("08:10");
    let g = a.tok(&tok, Method::GET, &snap_uri("P"), None).await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text());
    let cmd = g.json()["data"]["commands"][0]["cmd"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(cmd.starts_with("mysql -u root"), "{cmd}");
    assert!(cmd.contains(zam_secrets::SECRET_MARK), "{cmd}");
    assert!(!cmd.contains(&pass), "значение пароля в выдаче");
}
