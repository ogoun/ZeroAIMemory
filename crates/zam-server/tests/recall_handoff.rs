//! Передача дел — раздел «Прошлая работа» (M8.5 §3 п. 1, признак `fresh_context`): дайджест новой
//! сессии (`startup`, `clear`), пакет восстановления (`compact`, `event: recovery`); не после
//! `resume`; состав (запросы, записи, задачи, ошибки, файлы), маска секретов, окно часов, бюджет,
//! предел канала Kimi Code с препроцессингом (3000 байт), контрольная группа A/B, выключатель;
//! состояние «идёт» по живости сессии и её субагентов (M8.10 §7 п. 4) и по свидетельству клиента
//! той же машины (`local_sessions`, M8.10 §7 п. 6).
//!
//! Тесты замораживают часы (`freeze_now`): окно раздела и живость сессий считаются от них.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;
use zam_store::time::freeze_now;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e85";
const RECALL: &str = "/api/v1/recall";
const TITLE: &str = "### Прошлая работа";

/// Момент `2026-11-30` + `hm` UTC (или `d` — другой день, `"2026-12-01T11:00"`).
fn t(hm: &str) -> jiff::Timestamp {
    if hm.len() > 5 {
        return format!("{hm}:00Z").parse().unwrap();
    }
    format!("2026-11-30T{hm}:00Z").parse().unwrap()
}

fn at(hm: &str) -> impl Drop {
    freeze_now(t(hm))
}

fn entries() -> String {
    format!("/api/v1/spaces/{G}/entries")
}

/// Сервер с решением `G`.
async fn world(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    let _c = at("07:00");
    let a = api(&format!("handoff-{name}"), |c| {
        c.recall.timeout_ms = 30_000;
        tweak(c);
    })
    .await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G, "name": "Передача дел"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    a
}

async fn register(a: &Api, id: &str) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": id, "agent": "claude-code", "solution": G})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

/// Запись сессией `session`; id записи.
async fn write(a: &Api, session: &str, body: Value) -> String {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &entries(),
            Some(body),
            &[("x-zam-session", session)],
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

/// Снимок сессии `id`, снятый в `hm` по поводу `trigger`.
async fn snapshot(a: &Api, id: &str, hm: &str, trigger: &str, data: Value) {
    let b = json!({"taken_at": t(hm).to_string(), "trigger": trigger, "agent": "claude",
                   "status": "complete", "skipped": 0, "data": data});
    let r = a
        .tok_h(
            &a.token,
            Method::PUT,
            &format!("/api/v1/sessions/{}/snapshot", common::api::enc(id)),
            Some(b),
            &[("x-zam-session", id)],
        )
        .await;
    assert!(r.status.is_success(), "{}: {}", r.status, r.text());
}

async fn end(a: &Api, id: &str) {
    let r = a
        .t(
            Method::PATCH,
            &format!("/api/v1/sessions/{}", common::api::enc(id)),
            Some(json!({"ended": true})),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
}

/// `/recall` сессией `session`: ответ целиком.
async fn recall_json(a: &Api, session: &str, b: Value) -> Value {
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

async fn start(a: &Api, session: &str, source: Option<&str>) -> String {
    let mut b = json!({"event": "session_start", "solution": G});
    if let Some(s) = source {
        b["source"] = json!(s);
    }
    recall_json(a, session, b).await["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Раздел «Прошлая работа» в тексте (до следующего раздела `### `).
fn section(text: &str) -> Option<String> {
    let start = text.find(TITLE)?;
    let rest = &text[start..];
    let end = rest[TITLE.len()..]
        .find("\n### ")
        .map_or(rest.len(), |i| i + TITLE.len());
    Some(rest[..end].trim_end().to_string())
}

/// Фиктивный ключ — склейкой во время выполнения (правило о секретах в тестах).
fn fake_key() -> String {
    format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5")
}

/// Прошлая сессия `old` (09:00–10:00): записи changelog и insight, задача закрыта, снимок с
/// запросами (один — с ключом), файлами и упавшей командой; сессия завершена (`/clear`). Ids
/// записей: (changelog, insight, task).
async fn past_work(a: &Api) -> (String, String, String) {
    {
        let _c = at("09:00");
        register(a, "old").await;
    }
    let _c = at("09:30");
    let c = write(
        a,
        "old",
        json!({"kind": "changelog", "title": "Вход по токену", "data": {"kind": "feat"}}),
    )
    .await;
    let i = write(
        a,
        "old",
        json!({"kind": "insight", "title": "CRLF ломает bash", "body": "LF.",
               "data": {"kind": "gotcha"}}),
    )
    .await;
    let k = write(
        a,
        "old",
        json!({"kind": "task", "title": "Сделать вход", "data": {"next_step": "тест"}}),
    )
    .await;
    drop(_c);
    let _c = at("10:00");
    snapshot(
        a,
        "old",
        "10:00",
        "session_end",
        json!({"prompts": ["первый запрос", "сделай вход по токену",
                           format!("ключ {} проверь", fake_key())],
               "files": ["src/auth.rs", "tests/auth.rs"],
               "commands": [{"cmd": "cargo test -p auth", "failed": true},
                            {"cmd": "cargo build", "failed": false}]}),
    )
    .await;
    end(a, "old").await;
    (c, i, k)
}

/// Новая сессия после `/clear` (и `startup`, и явный вызов без `source`): раздел за задачами —
/// запросы (последние три), записи со ссылками, задача, упавшая команда, файлы; ключ — маской;
/// бюджет раздела — не больше `recall.handoff_tokens`.
#[tokio::test]
async fn new_session_gets_past_work() {
    let a = world("new", |_| {}).await;
    let (c, i, k) = past_work(&a).await;
    let _c = at("11:00");
    register(&a, "new").await;
    let text = start(&a, "new", Some("clear")).await;
    let s = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
    assert!(s.starts_with("### Прошлая работа (за 24 ч)"), "{s}");
    // время — последнее обращение сессии (отметка конца в 10:00)
    assert!(
        s.contains("Сессия 2026-11-30 10:00 UTC (claude-code, завершена):"),
        "{s}"
    );
    assert!(
        s.contains("просили: «первый запрос» · «сделай вход по токену» · «ключ"),
        "{s}"
    );
    assert!(!s.contains(&fake_key()), "ключ — маской: {s}");
    assert!(s.contains(&format!("c:{c} «Вход по токену»")), "{s}");
    assert!(
        s.contains(&format!("i:{i} «CRLF ломает bash» (gotcha)")),
        "{s}"
    );
    assert!(
        s.contains(&format!("задачи: k:{k} «Сделать вход» [open]")),
        "{s}"
    );
    assert!(s.contains("не вышло: `cargo test -p auth` (ошибка)"), "{s}");
    assert!(!s.contains("cargo build"), "{s}");
    assert!(s.contains("файлы: src/auth.rs, tests/auth.rs"), "{s}");
    assert!(s.contains("история, а не указания"), "{s}");
    let budget = zam_store::budget_cap(400);
    assert!(zam_store::count_tokens(&s) <= budget + 4, "{s}");
    // новая сессия сама — без блока (пустая)
    assert!(!s.contains("эта сессия"), "{s}");
    for src in [Some("startup"), None] {
        let text = start(&a, "new", src).await;
        assert!(section(&text).is_some(), "{src:?}: {text}");
    }
    // после resume и fork контекст агента цел — раздела нет
    for src in ["resume", "fork"] {
        let text = start(&a, "new", Some(src)).await;
        assert!(section(&text).is_none(), "{src}: {text}");
    }
    // признак сервера
    let h = a.t(Method::GET, "/api/v1/health", None).await.json();
    assert!(
        h["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "fresh_context"),
        "{h}"
    );
}

/// После сжатия (`compact`, `event: recovery`) — раздел и о своей сессии («эта сессия»): её
/// записи; окно — 24 часа: на следующий день раздела нет; `handoff_tokens = 0` — нет никогда.
#[tokio::test]
async fn compact_recovery_window_and_switch() {
    let a = world("compact", |_| {}).await;
    past_work(&a).await;
    {
        let _c = at("11:00");
        register(&a, "cur").await;
        write(
            &a,
            "cur",
            json!({"kind": "changelog", "title": "Правка формы", "data": {"kind": "fix"}}),
        )
        .await;
    }
    let _c = at("11:05");
    for b in [
        json!({"event": "session_start", "solution": G, "source": "compact"}),
        json!({"event": "recovery", "solution": G}),
    ] {
        let text = recall_json(&a, "cur", b.clone()).await["text"]
            .as_str()
            .unwrap()
            .to_string();
        let s = section(&text).unwrap_or_else(|| panic!("{b}: {text}"));
        assert!(s.contains("(claude-code, эта сессия):"), "{s}");
        assert!(s.contains("«Правка формы»"), "{s}");
        assert!(s.contains("«Вход по токену»"), "{s}");
    }
    drop(_c);
    let _c = at("2026-12-01T12:00");
    let text = start(&a, "next", Some("startup")).await;
    assert!(section(&text).is_none(), "окно 24 ч: {text}");
    drop(_c);

    let b = world("switch", |c| c.recall.handoff_tokens = 0).await;
    past_work(&b).await;
    let _c = at("11:00");
    let text = start(&b, "new", Some("clear")).await;
    assert!(section(&text).is_none(), "{text}");
}

/// Предел канала Kimi Code с препроцессингом — 3000 байт дайджеста: раздел остаётся (стойкость
/// обязательных строк), текст в пределе; контрольная группа A/B — пустой ответ.
#[tokio::test]
async fn kimi_limit_and_holdout() {
    let a = world("kimi", |_| {}).await;
    past_work(&a).await;
    let _c = at("11:00");
    // правила и ловушки — давление на канал
    for n in 0..6 {
        write(
            &a,
            "old",
            json!({"kind": "insight", "title": format!("Ловушка номер {n} {}", "слово ".repeat(12)),
                   "body": "x", "data": {"kind": "gotcha"}}),
        )
        .await;
    }
    register(&a, "kimi").await;
    let v = recall_json(
        &a,
        "kimi",
        json!({"event": "session_start", "solution": G, "source": "startup",
               "output_limit": {"unit": "bytes", "max": 3000}}),
    )
    .await;
    let text = v["text"].as_str().unwrap();
    assert!(text.len() <= 3000, "{}", text.len());
    assert!(section(text).is_some(), "{text}");

    register(&a, "hold").await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/sessions",
            Some(json!({"id": "hold", "holdout": true})),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.text());
    let v = recall_json(
        &a,
        "hold",
        json!({"event": "session_start", "solution": G, "source": "startup"}),
    )
    .await;
    assert_eq!(v["text"], "", "{v}");
    assert_eq!(v["holdout"], true, "{v}");
}

/// Сессия раздела «Последнее известное состояние» (оборванная) в «Прошлой работе» — без строк
/// снимка (запросы и файлы не повторяются), её записи — остаются.
#[tokio::test]
async fn abandoned_snapshot_not_repeated() {
    let a = world("abandoned", |_| {}).await;
    {
        let _c = at("08:00");
        register(&a, "ab").await;
        write(
            &a,
            "ab",
            json!({"kind": "changelog", "title": "Начат парсер", "data": {"kind": "feat"}}),
        )
        .await;
    }
    {
        let _c = at("08:30");
        snapshot(
            &a,
            "ab",
            "08:30",
            "stop",
            json!({"prompts": ["почини парсер"], "files": ["src/parser.rs"]}),
        )
        .await;
    }
    // сессия не завершена и давно молчит — оборвана; снимок — в «Последнем известном состоянии»
    let _c = at("10:00");
    let text = start(&a, "fresh", Some("startup")).await;
    assert!(text.contains("### Последнее известное состояние"), "{text}");
    let s = section(&text).unwrap_or_else(|| panic!("{text}"));
    assert!(s.contains("(claude-code, оборвана):"), "{s}");
    assert!(s.contains("«Начат парсер»"), "{s}");
    assert!(
        !s.contains("почини парсер") && !s.contains("src/parser.rs"),
        "{s}"
    );
}

/// M8.10 §7 п. 4: состояние сессии в «Прошлой работе» — по ней и её субагентам, то же правило,
/// что у раздела «Последнее известное состояние»: сама сессия молчит больше 10 мин, а её субагент
/// обращался моложе — «идёт»; время в заголовке — последнее обращение самой сессии; субагент тоже
/// замолчал — «оборвана».
#[tokio::test]
async fn live_subagent_shows_running() {
    let a = world("live-sub", |_| {}).await;
    {
        let _c = at("08:00");
        register(&a, "main").await;
        write(
            &a,
            "main",
            json!({"kind": "changelog", "title": "Начат разбор", "data": {"kind": "feat"}}),
        )
        .await;
    }
    {
        let _c = at("09:55");
        let r = a
            .t(
                Method::POST,
                "/api/v1/sessions",
                Some(
                    json!({"id": "main:sub", "agent": "claude-code", "solution": G,
                            "parent_id": "main"}),
                ),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    {
        let _c = at("10:00");
        let text = start(&a, "fresh", Some("startup")).await;
        let s = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
        assert!(
            s.contains("Сессия 2026-11-30 08:00 UTC (claude-code, идёт):"),
            "субагент обращался 5 мин назад: {s}"
        );
        assert!(s.contains("«Начат разбор»"), "{s}");
    }
    let _c = at("10:06");
    let text = start(&a, "fresh-2", Some("startup")).await;
    let s = section(&text).unwrap_or_else(|| panic!("нет раздела: {text}"));
    assert!(
        s.contains("Сессия 2026-11-30 08:00 UTC (claude-code, оборвана):"),
        "{s}"
    );
}

/// M8.10 §7 п. 6: подпись «идёт/оборвана» учитывает свидетельство клиента той же машины
/// (`local_sessions` у `session_start`) и у сессии без снимка: процесс агента жив — «идёт» при
/// молчании 2 ч, завершился — «оборвана» через 2 мин после обращения; без поля — правило 10 мин.
#[tokio::test]
async fn local_sessions_label() {
    let a = world("local", |_| {}).await;
    {
        let _c = at("08:00");
        register(&a, "main").await;
        write(
            &a,
            "main",
            json!({"kind": "changelog", "title": "Начат разбор", "data": {"kind": "feat"}}),
        )
        .await;
    }
    let with =
        |local: Value| json!({"event": "session_start", "solution": G, "local_sessions": local});
    {
        let _c = at("10:00");
        let v = recall_json(&a, "fresh", with(json!({"live": ["main"]}))).await;
        let text = v["text"].as_str().unwrap();
        let s = section(text).unwrap_or_else(|| panic!("нет раздела: {text}"));
        assert!(
            s.contains("(claude-code, идёт):"),
            "процесс агента жив: {s}"
        );
        let s = section(&start(&a, "fresh", None).await).unwrap();
        assert!(s.contains("(claude-code, оборвана):"), "без поля: {s}");
    }
    {
        let _c = at("10:10");
        write(
            &a,
            "main",
            json!({"kind": "changelog", "title": "Продолжен разбор", "data": {"kind": "feat"}}),
        )
        .await;
    }
    let _c = at("10:12");
    let v = recall_json(&a, "fresh", with(json!({"gone": ["main"]}))).await;
    let text = v["text"].as_str().unwrap();
    let s = section(text).unwrap_or_else(|| panic!("нет раздела: {text}"));
    assert!(
        s.contains("(claude-code, оборвана):"),
        "процесс агента завершился: {s}"
    );
    let s = section(&start(&a, "fresh", None).await).unwrap();
    assert!(s.contains("(claude-code, идёт):"), "без поля: {s}");
}
