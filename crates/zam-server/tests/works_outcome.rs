//! Понятные итоги внутренних работ (M7.7, задача 2; признак `works_result_reasons`): причины
//! отклонённых элементов в `result` у агента и модели, где записи (имя пространства у работы и у
//! элементов), причина `bad_json` без текста ответа (в работе и в строках журнала отправок), итог
//! ручного запуска — сколько работ и при нуле — причина (`POST /works/run` агента,
//! `GET /works/runs/{run}` модели; [`queue::explain`] — каждая причина).
//!
//! Тесты — на тестовом виде `echo` (решение 73) и подставной модели `common::mock_model` на
//! `127.0.0.1` (`[works] allow_loopback = true`); пределы проб, уборки и кандидатов — прямой
//! записью в базу и [`queue::explain`]. Тесты файла идут по одному (`SERIAL`): тестовые точки
//! исполнения общие для процесса.
mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, ok};
use common::mock_model::{MockModel, MockReply};
use common::models;
use serde_json::{Value, json};
use zam_core::Id;
use zam_server::config::ServerConfig;
use zam_server::works::NightCtx;
use zam_server::works::queue::{self, EmptyReason, Plan};
use zam_store::works::{self as store, NewWork, Origin, WorkItem, WorkKind, WorkMode, WorkState};

const SETTINGS: &str = "/api/v1/auth/settings";
const RECALL: &str = "/api/v1/recall";
const WORKS: &str = "/api/v1/works";
const RUN: &str = "/api/v1/works/run";
const RUNS: &str = "/api/v1/works/runs";
const CALLS: &str = "/api/v1/works/calls";
const S1: &str = "outcome-session-1";
const G1: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e71";
/// Слово ответа модели: его не должно быть ни в работе, ни в журнале отправок.
const REPLY_WORD: &str = "приватное-слово-ответа-5c2e";

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn model_key() -> String {
    format!("{}{}", "sk-", "mockKeyNotReal0123456789")
}

async fn server(name: &str) -> Api {
    zam_server::works::exec::test_hooks::set_call_timeout_ms(20_000);
    zam_server::works::exec::test_hooks::set_retry_delays_ms(10, 20);
    zam_server::works::exec::test_hooks::set_rate_unit_ms(1);
    api(&format!("works-outcome-{name}"), |c: &mut ServerConfig| {
        c.works.allow_loopback = true;
    })
    .await
}

async fn patch(a: &Api, body: Value) {
    ok(
        &a.adm(Method::PATCH, SETTINGS, Some(body), None).await,
        StatusCode::OK,
    );
}

/// Режим всех видов `mode`; настоящие виды (`probes`, `rules`, `tidy`) — `off` или как все
/// (`real`).
async fn set_mode(a: &Api, mode: &str, real: bool) {
    let kinds = if real {
        json!({"probes": mode, "rules": mode, "tidy": mode})
    } else {
        json!({"probes": "off", "rules": "off", "tidy": "off"})
    };
    patch(a, json!({"works": {"mode": mode, "kinds": kinds}})).await;
}

/// Подключение к подставной модели и режим `model` (настоящие виды — `off`).
async fn connect(a: &Api, m: &MockModel) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/vault",
            Some(
                json!({"title": "llm", "data": {"type": "token", "url": m.base_url()},
                        "secret": model_key()}),
            ),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    // M8.10 §17.6г: подключение — в списке `models`, назначено всем задачам
    let conn =
        json!({"protocol": "openai", "vault": "llm", "model": "mock-model", "max_tokens": 4000});
    patch(
        a,
        models::with(
            models::add_all(&conn),
            json!({"works": {"mode": "model",
                   "kinds": {"probes": "off", "rules": "off", "tidy": "off"}}}),
        ),
    )
    .await;
}

async fn insight(a: &Api, space: &str, title: &str) -> String {
    let r = a
        .t(
            Method::POST,
            &format!("/api/v1/spaces/{space}/entries"),
            Some(json!({"kind": "insight", "title": title, "body": "текст",
                        "data": {"kind": "gotcha"}})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

async fn db(a: &Api) -> zam_store::Db {
    a.st.users.get(a.st.admin_id).await.unwrap()
}

/// Ручной запуск вида `echo` (администратор — человек).
async fn run(a: &Api) -> Resp {
    a.adm(Method::POST, RUN, Some(json!({"kind": "echo"})), None)
        .await
}

/// Ручной запуск модели закончен: учтённых запусков раннера нет.
async fn manual_done(a: &Api) {
    let t0 = Instant::now();
    while a.st.night.tracked_running() != 0 {
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "ручной запуск не закончился"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Запуск модели и его состояние после конца.
async fn model_run(a: &Api) -> Value {
    let r = run(a).await;
    ok(&r, StatusCode::ACCEPTED);
    let id = r.json()["run"].as_str().unwrap().to_string();
    manual_done(a).await;
    let r = a
        .adm(Method::GET, &format!("{RUNS}/{id}"), None, None)
        .await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["run"], id.as_str());
    v
}

/// Работы `GET /works` (человек).
async fn works(a: &Api) -> Vec<Value> {
    let r = a.adm(Method::GET, WORKS, None, None).await;
    ok(&r, StatusCode::OK);
    r.json()["works"].as_array().unwrap().clone()
}

/// Пакет работы и итог сессии `S1` по токену.
async fn agent_result(a: &Api, body: Value) -> Value {
    let h = [("x-zam-session", S1)];
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "work"})),
            &h,
        )
        .await;
    ok(&r, StatusCode::OK);
    let work = r.json()["work"].as_str().unwrap().to_string();
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("{WORKS}/{work}/result"),
            Some(body),
            &h,
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

/// M7.7 п. 1: причины отказов — в `result` работы у агента и у модели (`rejected: [{n, target,
/// reason}]`), без текстов записей; у работы — имя пространства, у элемента — пространство его
/// записи (Knowledge, решение по имени).
#[tokio::test]
async fn reject_reasons_and_places_agent_and_model() {
    let _g = SERIAL.lock().await;
    let a = server("reasons").await;
    // агент: элемент с пустым текстом отклонён, причина — в result
    set_mode(&a, "agent", false).await;
    let k1 = insight(&a, "knowledge", "Запись агента").await;
    let r = run(&a).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["packages"], 1, "{}", r.text());
    assert!(r.json()["empty_reason"].is_null());
    let v = agent_result(&a, json!({"items": [{"n": 1, "text": ""}]})).await;
    assert_eq!(v["rejected"][0]["n"], 1, "{v}");
    let ws = works(&a).await;
    let w = &ws[0];
    assert_eq!(w["space_name"], "Knowledge", "{w}");
    assert_eq!(w["space_kind"], "knowledge");
    assert_eq!(w["items"][0]["space_name"], "Knowledge");
    let rej = &w["result"]["rejected"][0];
    assert_eq!(rej["n"], 1, "{w}");
    assert_eq!(rej["target"], k1.as_str());
    assert!(rej["reason"].as_str().unwrap().contains("text"), "{rej}");
    // модель: решение по имени, отказ с причиной и принятый элемент
    let reg = a
        .tok(
            &a.token,
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G1, "name": "Проект Альфа"})),
        )
        .await;
    ok(&reg, StatusCode::CREATED);
    insight(&a, G1, "Первая запись решения").await;
    insight(&a, G1, "Вторая запись решения").await;
    let m = MockModel::start();
    m.set_default(MockReply::chat(
        r#"{"items": [{"n": 1, "text": "принято"}, {"n": 2, "text": ""}]}"#,
    ));
    connect(&a, &m).await;
    let v = model_run(&a).await;
    assert_eq!(v["state"], "done", "{v}");
    assert!(v["packages"].as_u64().unwrap() >= 1, "{v}");
    assert!(v["empty_reason"].is_null(), "{v}");
    let ws = works(&a).await;
    let w = ws
        .iter()
        .find(|w| w["mode"] == "model" && w["space_name"] == "Проект Альфа")
        .unwrap_or_else(|| panic!("работа модели в решении: {ws:?}"));
    assert_eq!(w["space_kind"], "solution");
    assert_eq!(w["items"][0]["space_name"], "Проект Альфа");
    assert_eq!(w["items"][0]["space"], w["space"]);
    let res = &w["result"];
    assert_eq!(res["author_kind"], "model");
    assert_eq!(res["accepted"].as_array().unwrap().len(), 1, "{res}");
    let rej = res["rejected"].as_array().unwrap();
    assert_eq!(rej.len(), 1, "{res}");
    assert_eq!(rej[0]["n"], 2);
    assert!(rej[0]["target"].as_str().unwrap().starts_with("i:"));
    assert!(
        rej[0]["reason"].as_str().unwrap().contains("text"),
        "{rej:?}"
    );
    // состояние запуска: работы — ссылками `j:`
    let wid = w["id"].as_str().unwrap();
    assert!(
        v["works"].as_array().unwrap().iter().any(|x| x == wid),
        "{v}"
    );
}

/// M7.7 п. 2: `bad_json` — причины разбора обеих попыток (категория, строка, столбец) в работе
/// и в строках журнала отправок; текста ответа нет ни там, ни там.
#[tokio::test]
async fn bad_json_reason_with_position_without_reply() {
    let _g = SERIAL.lock().await;
    let a = server("bad-json").await;
    insight(&a, "knowledge", "Запись").await;
    let m = MockModel::start();
    // первая попытка — лишняя запятая на 2-й строке, вторая — текст без JSON
    m.push(MockReply::chat(&format!(
        "{{\"items\": [{{\"n\": 1, \"text\": \"{REPLY_WORD}\"}},\n]}}"
    )));
    m.push(MockReply::chat(&format!("Не могу: {REPLY_WORD}")));
    connect(&a, &m).await;
    let v = model_run(&a).await;
    assert_eq!(v["packages"], 1, "{v}");
    assert_eq!(m.count(), 2);
    let ws = works(&a).await;
    let w = &ws[0];
    assert_eq!(w["state"], "failed", "{w}");
    assert_eq!(w["error_class"], "bad_json");
    let errs = w["result"]["json_errors"].as_array().unwrap();
    assert_eq!(errs.len(), 2, "{w}");
    assert_eq!(errs[0]["attempt"], 1);
    assert_eq!(errs[0]["kind"], "syntax");
    assert_eq!(errs[0]["line"], 2);
    assert_eq!(errs[0]["column"], 1);
    assert_eq!(errs[0]["detail"], "лишняя запятая перед } или ]");
    assert_eq!(errs[1]["attempt"], 2);
    assert_eq!(errs[1]["kind"], "no_object");
    assert!(errs[1]["line"].is_null());
    let r = a.adm(Method::GET, WORKS, None, None).await;
    assert!(!r.text().contains(REPLY_WORD), "{}", r.text());
    // журнал отправок: обе строки ответа — с причиной своей попытки
    let r = a.adm(Method::GET, CALLS, None, None).await;
    ok(&r, StatusCode::OK);
    assert!(!r.text().contains(REPLY_WORD), "{}", r.text());
    let calls = r.json()["calls"].as_array().unwrap().clone();
    let mine: Vec<&Value> = calls.iter().filter(|c| c["work"] == w["id"]).collect();
    assert_eq!(mine.len(), 2, "{calls:?}");
    // новые первыми: вторая попытка — сверху
    assert_eq!(mine[0]["json_error"]["attempt"], 2, "{calls:?}");
    assert_eq!(mine[0]["json_error"]["kind"], "no_object");
    assert_eq!(mine[1]["json_error"]["attempt"], 1);
    assert_eq!(mine[1]["json_error"]["line"], 2);
    assert!(mine[1]["json_error"].get("at").is_none());
}

/// M7.7 п. 3: пустой ручной запуск — причина одной строкой: нет записей, работа ещё открыта
/// (агент), уже отправлено сегодня (агент и модель); состояние запуска — только человеку своего
/// пользователя.
#[tokio::test]
async fn manual_empty_run_reasons_api() {
    let _g = SERIAL.lock().await;
    let a = server("empty").await;
    set_mode(&a, "agent", false).await;
    // записей нет
    let r = run(&a).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["packages"], 0, "{v}");
    assert_eq!(v["empty_reason"], "no_records");
    assert_eq!(v["empty_text"], "нет записей для этого вида");
    // работа поставлена и не закрыта — второй запуск: прежняя работа ещё ждёт агента
    insight(&a, "knowledge", "Запись").await;
    ok(&run(&a).await, StatusCode::OK);
    let v = run(&a).await.json();
    assert_eq!(v["empty_reason"], "work_open", "{v}");
    // агент отклонил элемент — запись в пакете сегодня была: следующая пойдёт ночью
    agent_result(&a, json!({"items": [{"n": 1, "text": ""}]})).await;
    let v = run(&a).await.json();
    assert_eq!(v["empty_reason"], "sent_today", "{v}");
    assert!(
        v["empty_text"]
            .as_str()
            .unwrap()
            .contains("следующие пойдут ночью"),
        "{v}"
    );
    // модель: новая запись без итога (пустой ответ), второй запуск — отправлено сегодня
    insight(&a, "knowledge", "Запись модели").await;
    let m = MockModel::start();
    m.set_default(MockReply::chat(r#"{"items": []}"#));
    connect(&a, &m).await;
    let v = model_run(&a).await;
    assert_eq!(v["packages"], 1, "{v}");
    let v = model_run(&a).await;
    assert_eq!(v["state"], "done", "{v}");
    assert_eq!(v["packages"], 0);
    assert_eq!(v["works"], json!([]));
    assert_eq!(v["empty_reason"], "sent_today", "{v}");
    assert!(v["finished_at"].is_string());
    // токену — 403, чужой и неизвестный запуск — 404, мусор — 400
    let id = v["run"].as_str().unwrap();
    ok(
        &a.t(Method::GET, &format!("{RUNS}/{id}"), None).await,
        StatusCode::FORBIDDEN,
    );
    ok(
        &a.adm(
            Method::GET,
            &format!("{RUNS}/manual:{}", Id::new()),
            None,
            None,
        )
        .await,
        StatusCode::NOT_FOUND,
    );
    ok(
        &a.adm(Method::GET, &format!("{RUNS}/не-id"), None, None)
            .await,
        StatusCode::BAD_REQUEST,
    );
    // признак возможности
    let h = a
        .adm(Method::GET, "/api/v1/health", None, None)
        .await
        .json();
    assert!(
        h["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "works_result_reasons"),
        "{h}"
    );
}

/// Закрытая ручная работа вида `kind` с `n` элементами-заглушками (счёт пакетов и записей).
async fn manual_work(db: &zam_store::Db, kind: WorkKind, space: Id, n: usize) -> Id {
    let items = (1..=n)
        .map(|i| WorkItem {
            n: i,
            target: format!("i:{}", Id::new()),
            rev: 1,
            kind: "insight".into(),
            title: format!("заглушка {i}"),
            text: String::new(),
            signals: Vec::new(),
            refs: Vec::new(),
        })
        .collect();
    let w = store::enqueue(
        db,
        NewWork {
            kind,
            space,
            mode: WorkMode::Agent,
            origin: Origin::Manual,
            night: None,
            items,
        },
    )
    .await
    .unwrap()
    .expect("открытой работы нет");
    store::finish(db, w.id, WorkState::Done, json!({}), None)
        .await
        .unwrap();
    w.id
}

async fn space_of(db: &zam_store::Db, kind: zam_store::SpaceKind) -> Id {
    zam_store::space_of_kind(db, kind).await.unwrap().id
}

/// M7.7 п. 3: причины пределов и остановки — [`queue::explain`]: предел ручных пакетов, проб,
/// уборки, открытых кандидатов в Rules; режим `off` — запуск остановлен.
#[tokio::test]
async fn manual_empty_run_reasons_limits() {
    let _g = SERIAL.lock().await;
    let a = server("limits").await;
    set_mode(&a, "agent", true).await;
    let ctx = NightCtx::new(a.st.clone());
    let db = db(&a).await;
    let user = a.st.admin_id;
    let plan = |kind| Plan::manual(user, kind, None, Id::new());
    let knowledge = space_of(&db, zam_store::SpaceKind::Knowledge).await;
    let rules = space_of(&db, zam_store::SpaceKind::Rules).await;
    // ручных пакетов вида за сутки — предел
    for _ in 0..queue::PACKAGES_PER_RUN {
        manual_work(&db, WorkKind::Echo, knowledge, 1).await;
    }
    assert_eq!(
        queue::explain(&ctx, &db, &plan(WorkKind::Echo))
            .await
            .unwrap(),
        EmptyReason::ManualLimit
    );
    // уборка: кандидатов за сутки — предел
    manual_work(&db, WorkKind::Tidy, knowledge, zam_store::tidy::NIGHT_MAX).await;
    assert_eq!(
        queue::explain(&ctx, &db, &plan(WorkKind::Tidy))
            .await
            .unwrap(),
        EmptyReason::TidyLimit
    );
    // пробы: новых проб ручных запусков за сутки — предел
    let w = manual_work(&db, WorkKind::Probes, knowledge, 0).await;
    for i in 0..zam_server::works::probes::PROBES_PER_DAY_MANUAL {
        let out = zam_store::probes::insert_probe(
            &db,
            zam_store::probes::NewProbe {
                space: Some(knowledge),
                question: format!("Готовая проба номер {i} для счёта пределов"),
                kind: zam_store::probes::ProbeKind::Probe,
                targets: vec![zam_store::probes::ProbeTarget {
                    target: format!("i:{}", Id::new()),
                    rev: 1,
                }],
                split: zam_store::probes::Split::Dev,
                overlap: Some(0.0),
                author_kind: zam_store::probes::ProbeAuthor::Agent,
                author: None,
                work_id: Some(w),
            },
        )
        .await
        .unwrap();
        assert!(matches!(out, zam_store::probes::InsertOutcome::Inserted(_)));
    }
    assert_eq!(
        queue::explain(&ctx, &db, &plan(WorkKind::Probes))
            .await
            .unwrap(),
        EmptyReason::ProbeLimit
    );
    // кандидаты в Rules: открытых — предел
    for i in 0..zam_store::proposals::PROPOSALS_OPEN_MAX {
        let out = zam_store::proposals::insert(
            &db,
            zam_store::proposals::NewProposal {
                space: rules,
                ptype: zam_store::proposals::ProposalType::Rule,
                status: zam_store::proposals::ProposalStatus::Proposed,
                targets: Vec::new(),
                payload: json!({"path": format!("p/{i}"), "content": "Правило."}),
                reason: Some("причина".into()),
                basis: Vec::new(),
                dedup_key: None,
                author_kind: zam_store::proposals::ProposalAuthor::Agent,
                author: None,
                work_id: None,
                session_id: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            out,
            zam_store::proposals::InsertOutcome::Inserted(_)
        ));
    }
    let open = queue::explain(&ctx, &db, &plan(WorkKind::Rules))
        .await
        .unwrap();
    assert_eq!(open, EmptyReason::OpenLimit);
    assert!(open.text(WorkKind::Rules).contains("«Предложения»"));
    // нет решений-аксиом — у Rules своя строка
    assert!(
        EmptyReason::NoRecords
            .text(WorkKind::Rules)
            .contains("решений-аксиом")
    );
    // режим вида выключен — запуск остановлен
    set_mode(&a, "off", true).await;
    assert_eq!(
        queue::explain(&ctx, &db, &plan(WorkKind::Echo))
            .await
            .unwrap(),
        EmptyReason::Stopped
    );
}
