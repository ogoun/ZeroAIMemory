//! «Объяснить» в «Предложениях» (M7.7 §13.4, решение 187): объяснение предложения подключённой
//! моделью (подставная модель на `127.0.0.1`) — успех и повтор без обращения, «Объяснить заново»,
//! `bad_json` с причинами, ответ не по схеме, предел токенов и предел объяснений за сутки,
//! «Отмена»; режим агента — работа `explain` в очереди, пакет и приём итога сервером с проверкой;
//! отказы (токен, режим `off`, решённое предложение, ручной запуск вида). Тесты файла — по одному
//! (`SERIAL`): тестовые точки сроков общие для процесса.
mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, ok};
use common::mock_model::{Gate, MockModel, MockReply};
use common::models;
use serde_json::{Value, json};
use zam_core::Id;
use zam_server::config::ServerConfig;
use zam_server::works::exec;
use zam_store::proposals::{self as pr, NewProposal, ProposalAuthor, ProposalStatus, SourceRef};
use zam_store::works::ProposalType;

const PROPOSALS: &str = "/api/v1/proposals";
const SETTINGS: &str = "/api/v1/auth/settings";
const S1: &str = "explain-session-1";

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Фиктивный ключ поставщика — склейкой во время выполнения (push protection).
fn key() -> String {
    format!("{}{}", "sk-", "explainKeyNotReal0123456789")
}

/// Сервер теста с петлёй (подставная модель — на `127.0.0.1`), короткие сроки.
async fn server(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    exec::test_hooks::set_call_timeout_ms(20_000);
    exec::test_hooks::set_retry_delays_ms(10, 20);
    exec::test_hooks::set_rate_unit_ms(1);
    zam_server::works::night::test_hooks::set_tick(Duration::from_secs(3600));
    api(&format!("explain-{name}"), |c| {
        c.works.allow_loopback = true;
        tweak(c);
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
            SETTINGS,
            // M8.10 §17.6г: подключение — в списке `models`, назначено всем задачам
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

/// Insight в Knowledge токеном; ссылка `i:<id>`.
async fn insight(a: &Api, title: &str) -> String {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({"kind": "insight", "title": title,
                        "body": format!("{title}: кэш разобранных правил хранится в памяти."),
                        "data": {"kind": "gotcha"}, "force": true})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

/// Предложение уборки «возможно устарело» с `revisit` записи `target` (как от модели ночи).
async fn tidy_proposal(a: &Api, target: &str) -> String {
    let db = db(a).await;
    let space = space_id(a, zam_store::SpaceKind::Knowledge).await;
    let out = pr::insert(
        &db,
        NewProposal {
            space,
            ptype: ProposalType::Tidy,
            status: ProposalStatus::Proposed,
            targets: vec![SourceRef {
                target: target.into(),
                rev: 1,
            }],
            payload: json!({"candidate": "stale",
                            "signals": [{"name": "stale_refs", "value": "1"}],
                            "records": [], "related": [], "ops": ["retract", "revisit", "append"],
                            "op": {"op": "revisit", "target": target}}),
            reason: Some("Файл записи изменился через час после записи — проверить кэш".into()),
            basis: vec![target.into()],
            dedup_key: Some(format!("explain-test-{target}")),
            author_kind: ProposalAuthor::Model,
            author: Some("model:night".into()),
            work_id: None,
            session_id: None,
        },
    )
    .await
    .unwrap();
    match out {
        pr::InsertOutcome::Inserted(id) => format!("o:{id}"),
        o => panic!("предложение не вставлено: {o:?}"),
    }
}

/// Кандидат в Rules из источника `source`.
async fn rule_proposal(a: &Api, source: &str) -> String {
    let db = db(a).await;
    let space = space_id(a, zam_store::SpaceKind::Rules).await;
    let out = pr::insert(
        &db,
        NewProposal {
            space,
            ptype: ProposalType::Rule,
            status: ProposalStatus::Proposed,
            targets: vec![SourceRef {
                target: source.into(),
                rev: 1,
            }],
            payload: json!({"path": "agents/explain-cache",
                            "content": "# Кэш правил\n\nПеред правкой разбора проверяй кэш правил."}),
            reason: Some("Урок повторялся в двух проектах".into()),
            basis: vec![source.into()],
            dedup_key: Some(format!("explain-rule-{source}")),
            author_kind: ProposalAuthor::Model,
            author: Some("model:night".into()),
            work_id: None,
            session_id: None,
        },
    )
    .await
    .unwrap();
    match out {
        pr::InsertOutcome::Inserted(id) => format!("o:{id}"),
        o => panic!("кандидат не вставлен: {o:?}"),
    }
}

/// Объяснение по схеме (`n = 1`).
fn explanation() -> Value {
    json!({"n": 1,
           "about": "Запись о том, что кэш правил хранится в памяти и ускоряет разбор.",
           "why": "Файл записи изменился через час после того, как запись сделана.",
           "actions": [{"button": "Отправить ловушку на пересмотр", "effect": "агент увидит пометку и проверит запись"},
                       {"button": "Запись верна", "effect": "подозрение снимется, ссылки подтвердятся"}],
           "advice": "Нажмите «Запись верна»: изменение — то самое исправление.",
           "confidence": "средняя",
           "check": ["Есть ли в файле кэш разобранных правил"]})
}

/// Ответ модели — итог с объяснением.
fn reply() -> MockReply {
    MockReply::chat(&json!({"items": [explanation()]}).to_string())
}

/// Кнопки карточки, как их шлёт WebUI.
fn buttons() -> Value {
    json!([{"label": "Отправить ловушку на пересмотр", "consequence": "статус «на пересмотре»"},
           {"label": "Запись верна", "consequence": "ссылки на файлы подтверждаются"}])
}

async fn explain(a: &Api, o: &str, body: Value) -> Resp {
    a.adm(
        Method::POST,
        &format!("{PROPOSALS}/{o}/explain"),
        Some(body),
        None,
    )
    .await
}

async fn card(a: &Api, o: &str) -> Value {
    let r = a
        .adm(Method::GET, &format!("{PROPOSALS}/{o}"), None, None)
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

async fn journal(a: &Api) -> Vec<zam_store::work_calls::CallRow> {
    zam_store::work_calls::list_calls(&db(a).await, jiff::Timestamp::UNIX_EPOCH, 1000)
        .await
        .unwrap()
}

/// Подставная модель — успех: объяснение в карточке с автором и моделью, пакет — записи,
/// кнопки и довод; повтор — без обращения (`cached`); «Объяснить заново» — новое обращение; у
/// кандидата в Rules — текст правила и источник; журнал отправок — вид `explain`.
#[tokio::test]
async fn explain_model_success_cached_and_again() {
    let _g = SERIAL.lock().await;
    let m = MockModel::start();
    let a = server("success", |_| {}).await;
    connect(&a, &m).await;
    let target = insight(&a, "Кэш правил robots.txt").await;
    let o = tidy_proposal(&a, &target).await;
    let c = card(&a, &o).await;
    assert_eq!(c["explain"]["mode"], "model", "{c}");
    assert_eq!(c["explain"]["model"], "mock-model");
    assert_eq!(c["explain"]["explanation"], Value::Null);
    assert_eq!(c["explain"]["daily"], json!({"used": 0, "limit": 20}));
    m.push(reply());
    let r = explain(&a, &o, json!({"buttons": buttons()})).await;
    ok(&r, StatusCode::OK);
    let e = &r.json()["explain"];
    assert_eq!(r.json()["cached"], false);
    assert_eq!(e["work"]["state"], "done", "{e}");
    let x = &e["explanation"];
    assert_eq!(x["confidence"], "средняя");
    assert_eq!(x["author_kind"], "model");
    assert_eq!(x["author"], "model:mock-model");
    assert_eq!(x["model"], "mock-model");
    assert_eq!(x["actions"][1]["button"], "Запись верна");
    assert!(x["at"].is_string() && x["work"].as_str().unwrap().starts_with("j:"));
    // пакет: запись, довод, кнопки; системное — инструкция и схема вида
    let body = m.last().json();
    let system = body["messages"][0]["content"].as_str().unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        system.contains("about") && system.contains("250"),
        "{system}"
    );
    assert!(
        user.contains(&o) && user.contains("Кэш правил robots.txt"),
        "{user}"
    );
    assert!(
        user.contains("«Запись верна» — ссылки на файлы подтверждаются"),
        "{user}"
    );
    assert!(
        user.contains("Довод исполнителя: Файл записи изменился"),
        "{user}"
    );
    assert!(user.contains("показано подсказкой 0"), "{user}");
    // повтор — без обращения
    let n = m.count();
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["cached"], true);
    assert_eq!(m.count(), n, "повтор показа — без обращения");
    assert_eq!(
        card(&a, &o).await["explain"]["explanation"]["about"],
        explanation()["about"]
    );
    // заново — новое обращение, объяснение заменено
    let mut other = explanation();
    other["advice"] = json!("Отправьте на пересмотр: файл переписан целиком.");
    m.push(MockReply::chat(&json!({"items": [other]}).to_string()));
    let r = explain(&a, &o, json!({"again": true})).await;
    ok(&r, StatusCode::OK);
    assert_eq!(m.count(), n + 1);
    assert_eq!(
        r.json()["explain"]["explanation"]["advice"],
        "Отправьте на пересмотр: файл переписан целиком."
    );
    assert_eq!(r.json()["explain"]["daily"]["used"], 2);
    // журнал отправок — вид explain
    let rows = journal(&a).await;
    assert!(
        rows.iter()
            .filter(|r| r.kind == "explain" && r.outcome == "ok")
            .count()
            >= 2,
        "{rows:?}"
    );
    // кандидат в Rules: ответ без обёртки items тоже принят
    let ro = rule_proposal(&a, &target).await;
    m.push(MockReply::chat(&{
        let mut v = explanation();
        v.as_object_mut().unwrap().remove("n");
        v.to_string()
    }));
    let r = explain(&a, &ro, json!({})).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["explain"]["work"]["state"], "done", "{}", r.text());
    let user = m.last().json()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(user.contains("rules:/agents/explain-cache"), "{user}");
    assert!(
        user.contains("Перед правкой разбора проверяй кэш"),
        "{user}"
    );
    assert!(user.contains(&format!("Источник {target}")), "{user}");
    assert!(
        user.contains("«Добавить в Rules»"),
        "кнопки по умолчанию: {user}"
    );
    // признак
    let h = a.t(Method::GET, "/api/v1/health", None).await;
    assert!(
        h.json()["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "proposals_explain")
    );
}

/// Ответ не JSON дважды — `bad_json` с причинами обеих попыток (без текста ответа); JSON не по
/// схеме — `bad_json` с причиной; объяснения нет.
#[tokio::test]
async fn explain_model_bad_json_and_schema() {
    let _g = SERIAL.lock().await;
    let m = MockModel::start();
    let a = server("badjson", |_| {}).await;
    connect(&a, &m).await;
    let target = insight(&a, "Кэш разбора").await;
    let o = tidy_proposal(&a, &target).await;
    m.push(MockReply::chat("Сейчас объясню словами, без JSON."));
    m.push(MockReply::chat("{\"items\": [ {\"n\": 1,, } ]"));
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::OK);
    let w = &r.json()["explain"]["work"];
    assert_eq!(w["state"], "failed", "{w}");
    assert_eq!(w["error_class"], "bad_json");
    let errs = w["json_errors"].as_array().unwrap();
    assert_eq!(errs.len(), 2, "{w}");
    assert!(
        !w.to_string().contains("без JSON"),
        "текста ответа нет: {w}"
    );
    assert_eq!(r.json()["explain"]["explanation"], Value::Null);
    // не по схеме: нет about
    let mut bad = explanation();
    bad.as_object_mut().unwrap().remove("about");
    m.push(MockReply::chat(&json!({"items": [bad]}).to_string()));
    let r = explain(&a, &o, json!({})).await;
    let w = &r.json()["explain"]["work"];
    assert_eq!(w["state"], "failed", "{w}");
    assert_eq!(w["error_class"], "bad_json");
    assert!(w["error"].as_str().unwrap().contains("нет about"), "{w}");
    // длиннее 250 слов
    let mut long = explanation();
    long["about"] = json!("слово ".repeat(260));
    m.push(MockReply::chat(&json!({"items": [long]}).to_string()));
    let r = explain(&a, &o, json!({})).await;
    let w = &r.json()["explain"]["work"];
    assert!(
        w["error"].as_str().unwrap().contains("длиннее 250 слов"),
        "{w}"
    );
    assert_eq!(r.json()["explain"]["explanation"], Value::Null);
}

/// Пределы: токенов в сутки не хватает — обращения нет, работа `failed` (`limit`), строка
/// журнала `limit`; объяснений за сутки — `explain_daily`: сверх — 409 `explain_limit`;
/// `explain_daily = 0` — режим `off` (`explain_off`).
#[tokio::test]
async fn explain_limits() {
    let _g = SERIAL.lock().await;
    let m = MockModel::start();
    let a = server("limits", |c| {
        c.works.max_daily_tokens = 50;
        c.works.explain_daily = 1;
    })
    .await;
    connect(&a, &m).await;
    let target = insight(&a, "Кэш правил").await;
    let o = tidy_proposal(&a, &target).await;
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::OK);
    let w = &r.json()["explain"]["work"];
    assert_eq!(w["state"], "failed", "{w}");
    assert_eq!(w["error_class"], "limit");
    assert_eq!(m.count(), 0, "сверх предела токенов — обращения нет");
    assert!(
        journal(&a)
            .await
            .iter()
            .any(|r| r.kind == "explain" && r.outcome == "limit")
    );
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "explain_limit", "{}", r.text());
    // администратор выключил объяснения
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/admin/works/settings",
            Some(json!({"rev": 0, "values": {"explain_daily": 0}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let c = card(&a, &o).await;
    assert_eq!(c["explain"]["mode"], "off", "{c}");
    assert_eq!(c["explain"]["reason"], "explain_off");
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "explain_off");
}

/// «Отмена»: ответ модели задержан — отмена бросает обращение (строка журнала `aborted`),
/// работа `cancelled` (`user_cancel`), объяснения нет; ждущий ответ запрос получает то же.
#[tokio::test]
async fn explain_model_cancel() {
    let _g = SERIAL.lock().await;
    let m = MockModel::start();
    let a = server("cancel", |_| {}).await;
    connect(&a, &m).await;
    let target = insight(&a, "Кэш правил").await;
    let o = tidy_proposal(&a, &target).await;
    let gate = Gate::new();
    m.push(reply().held(&gate));
    let (r, c) = tokio::join!(explain(&a, &o, json!({})), async {
        for _ in 0..400 {
            if m.count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(m.count(), 1, "обращение ушло");
        a.adm(
            Method::POST,
            &format!("{PROPOSALS}/{o}/explain/cancel"),
            None,
            None,
        )
        .await
    });
    gate.open();
    ok(&c, StatusCode::OK);
    ok(&r, StatusCode::OK);
    for v in [r.json(), c.json()] {
        let w = &v["explain"]["work"];
        assert_eq!(w["state"], "cancelled", "{v}");
        assert_eq!(w["error_class"], "user_cancel");
        assert_eq!(v["explain"]["explanation"], Value::Null);
    }
    assert!(
        journal(&a)
            .await
            .iter()
            .any(|r| r.kind == "explain" && r.outcome == "aborted"),
        "строка aborted"
    );
}

/// Режим агента: работа `explain` в очереди (202), пакет агенту — предложение с кнопками, итог
/// проверяет сервер (не по схеме — отказ с причиной; по схеме — объяснение агента в карточке);
/// ручной запуск вида `explain` — 400; отказы: токену — 403, решённое — 409, режим `off` — 409.
#[tokio::test]
async fn explain_agent_mode_and_refusals() {
    let _g = SERIAL.lock().await;
    let a = server("agent", |_| {}).await;
    let target = insight(&a, "Кэш правил агента").await;
    let o = tidy_proposal(&a, &target).await;
    // режим off — кнопка неактивна
    let c = card(&a, &o).await;
    assert_eq!(c["explain"]["mode"], "off");
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "explain_off");
    let r = a
        .adm(
            Method::PATCH,
            SETTINGS,
            Some(json!({"works": {"mode": "agent",
                                  "kinds": {"probes": "off", "rules": "off", "tidy": "off"}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    // токену — 403
    let r = a
        .t(
            Method::POST,
            &format!("{PROPOSALS}/{o}/explain"),
            Some(json!({})),
        )
        .await;
    ok(&r, StatusCode::FORBIDDEN);
    // ручной запуск вида explain — 400
    let r = a
        .adm(
            Method::POST,
            "/api/v1/works/run",
            Some(json!({"kind": "explain"})),
            None,
        )
        .await;
    ok(&r, StatusCode::BAD_REQUEST);
    let r = explain(&a, &o, json!({"buttons": buttons()})).await;
    ok(&r, StatusCode::ACCEPTED);
    let w = r.json()["explain"]["work"].clone();
    assert_eq!(w["state"], "queued", "{w}");
    assert_eq!(w["mode"], "agent");
    // вторая — пока первая не закрыта — 409
    let r2 = explain(&a, &o, json!({})).await;
    ok(&r2, StatusCode::CONFLICT);
    assert_eq!(r2.json()["code"], "explain_running");
    // пакет агенту
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/recall",
            Some(json!({"event": "work"})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    let work = r.json()["work"].as_str().unwrap().to_string();
    assert_eq!(work, w["id"].as_str().unwrap());
    let text = r.json()["text"].as_str().unwrap().to_string();
    assert!(
        text.contains("· explain") && text.contains(&format!("ref=\"{o}\"")),
        "{text}"
    );
    assert!(
        text.contains("«Запись верна»") && text.contains("about"),
        "{text}"
    );
    let put = |items: Value| {
        let a = &a;
        let work = work.clone();
        async move {
            a.tok_h(
                &a.token,
                Method::POST,
                &format!("/api/v1/works/{work}/result"),
                Some(json!({"items": items})),
                &[("x-zam-session", S1)],
            )
            .await
        }
    };
    // не по схеме — отказ с причиной, работа закрыта без объяснения
    let mut bad = explanation();
    bad["confidence"] = json!("наверняка");
    let r = put(json!([bad])).await;
    ok(&r, StatusCode::OK);
    assert!(
        r.json()["rejected"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("confidence"),
        "{}",
        r.text()
    );
    assert_eq!(card(&a, &o).await["explain"]["explanation"], Value::Null);
    // снова — и по схеме
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::ACCEPTED);
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/recall",
            Some(json!({"event": "work"})),
            &[("x-zam-session", S1)],
        )
        .await;
    let work2 = r.json()["work"].as_str().unwrap().to_string();
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/works/{work2}/result"),
            Some(json!({"items": [explanation()]})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["accepted"], json!([1]), "{}", r.text());
    let c = card(&a, &o).await;
    let x = &c["explain"]["explanation"];
    assert_eq!(x["author_kind"], "agent", "{c}");
    assert_eq!(x["author"], S1);
    assert_eq!(x["model"], Value::Null);
    // «Отмена» у агента — работа снята из очереди
    let r = explain(&a, &o, json!({"again": true})).await;
    ok(&r, StatusCode::ACCEPTED);
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{o}/explain/cancel"),
            None,
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["explain"]["work"]["error_class"], "user_cancel");
    assert_eq!(
        r.json()["explain"]["explanation"]["author"],
        S1,
        "прежнее объяснение цело"
    );
    // решённое — 409 not_open; сохранённое объяснение показывается и после решения
    let r = a
        .adm(
            Method::POST,
            &format!("{PROPOSALS}/{o}/decline"),
            Some(json!({})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    let r = explain(&a, &o, json!({"again": true})).await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "not_open");
    let r = explain(&a, &o, json!({})).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["cached"], true);
}
