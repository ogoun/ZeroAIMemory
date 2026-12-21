//! Локальный препроцессинг запроса (M8.4, спецификация
//! `docs/specs/2026-11-30-m8.4-prompt-preprocess.md` §9 п. 2): подставная OpenAI-совместимая
//! модель (`common::mock_model`, `127.0.0.1`, `[works] allow_loopback = true`), поиск FTS-only.
//!
//! - настройки `preprocess.*`: `GET/PATCH /auth/settings` (типы, диапазоны, 403 по токену, 422
//!   без модели задачи `preprocess`, умолчание не хранится), `POST /models/test {task:
//!   preprocess}` (M8.10 §17.6г: подключение справки — модель задачи `preprocess` списка
//!   `models`);
//! - `POST /recall {event: "prompt", deep: true}`: ключи и подзапросы без модели, выдержки,
//!   вердикт модели — справка дословна, поле `preprocess`, `items`, `session_seen`, журнал работ
//!   (`GET /works/calls`), тело запроса к модели (`response_format`, выключение размышлений,
//!   подсветка ключей); трасса `trace`; страховка `fallback` (модель не по схеме, упала, медленная
//!   — детерминированный выбор в срок); уверенный первый не снимается; ничего не найдено —
//!   модель не спрашивается; `output_limit`; holdout — пустая справка, отбор идёт; `off`,
//!   `skipped`, `deep` у другого события — 400;
//! - `hooks.preprocess` в ответе `session_start`; MCP `memory_recall deep`.
mod common;

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::api::{Api, Resp, api, ok};
use common::mock_model::{MockModel, MockReply};
use common::models;
use serde_json::{Value, json};
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{RECALL_PART, SeenKey, SeenTarget};

const SETTINGS: &str = "/api/v1/auth/settings";
const RECALL: &str = "/api/v1/recall";
const TEST: &str = models::TEST;
/// Имя своего подключения справки (только задача `preprocess`).
const PRE_NAME: &str = "Справка";
const PROMPT: &str = "квазарус сборкарус кэшрус каталогус";
const NOTE: &str = "# Квазарус\n\nСборкарус квазарус идёт в каталоге target/q1. Кэшрус квазарус \
                    чистить раз в сутки.\n";
const UNIT_NOTE: &str = "Сборкарус квазарус идёт в каталоге target/q1.";
const INSIGHT_BODY: &str = "Пульсарус слушает порт 7700 рядом с квазарус. Порт пульсарус не \
                            менять без перезапуска.";
const UNIT_INSIGHT: &str = "Пульсарус слушает порт 7700 рядом с квазарус.";

async fn server(name: &str) -> Api {
    api(&format!("preprocess-{name}"), |c| {
        c.works.allow_loopback = true;
        c.recall.timeout_ms = 30_000;
    })
    .await
}

/// Фиктивный ключ поставщика — склейкой (push protection).
fn key() -> String {
    format!("{}{}", "sk-", "mockKeyNotReal0123456789")
}

async fn vault_item(a: &Api, title: &str, url: &str) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/vault",
            Some(json!({"title": title, "data": {"type": "token", "url": url}, "secret": key()})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
}

async fn patch(a: &Api, body: Value) -> Resp {
    a.adm(Method::PATCH, SETTINGS, Some(body), None).await
}

/// Своё подключение препроцессинга к подставной модели (M8.10 §17.6г: подключение списка
/// `models` «Справка», назначенное только задаче `preprocess`) и выключатель (`extra` поверх:
/// `enabled: null` — «как на сервере»); ответ `PATCH` — справка действует (id подключения —
/// `preprocess.effective.conn`).
async fn connect(a: &Api, m: &MockModel, extra: Value) -> Value {
    vault_item(a, "llm-pre", &m.base_url()).await;
    let mut pre = json!({"enabled": true});
    if let (Some(p), Some(e)) = (pre.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    let conn = json!({"name": PRE_NAME, "protocol": "openai", "vault": "llm-pre",
                      "model": "mock-model"});
    let r = patch(
        a,
        json!({"models": {"add": conn, "for": {"preprocess": "new"}}, "preprocess": pre}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["preprocess"]["effective"]["on"], true, "{j}");
    j
}

/// Память теста: заметка Knowledge (находит затравка) и ловушка (находит поиск модели).
async fn memory(a: &Api) -> (String, String) {
    let note = a.note("knowledge", "сборка/квазарус", NOTE).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(
                json!({"kind": "insight", "title": "Пульсарус порт", "body": INSIGHT_BODY,
                        "data": {"kind": "gotcha"}}),
            ),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    (note, r.json()["id"].as_str().unwrap().to_string())
}

async fn recall(a: &Api, session: &str, body: Value) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(body),
            &[("x-zam-session", session)],
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

fn deep(prompt: &str) -> Value {
    json!({"event": "prompt", "deep": true, "prompt": prompt})
}

fn step(v: Value) -> MockReply {
    MockReply::chat(&v.to_string())
}

/// Вердикт модели: обе выдержки, заметка первой.
fn verdict_reply(m: &MockModel) {
    m.push(step(json!({"relevant": [1, 2]})))
}

async fn admin_db(a: &Api) -> zam_store::Db {
    a.st.users.get(a.st.admin_id).await.unwrap()
}

/// §11: `GET` — умолчания; `PATCH` — типы (400), диапазоны (422), неизвестное поле (400), по
/// токену — 403, `enabled: true` без подключения — 422; с одним подключением у всех задач —
/// действует, `conn` — его id; умолчание не хранится; проверка подключения (M8.10 §17.6г:
/// `POST /models/test {id, task: preprocess}`).
#[tokio::test]
async fn settings_and_model_test() {
    let a = server("settings").await;
    let m = MockModel::start();
    let r = a.adm(Method::GET, SETTINGS, None, None).await;
    ok(&r, StatusCode::OK);
    let p = &r.json()["preprocess"];
    assert_eq!(
        (
            &p["enabled"],
            &p["budget_ms"],
            &p["max_steps"],
            &p["out_tokens"],
            &p["min_prompt_chars"],
        ),
        (
            &json!(true),
            &json!(30000),
            &json!(1),
            &json!(1200),
            &json!(24)
        ),
        "{p}"
    );
    // M8.10 §17.6г: подключения — поле `models`, у `preprocess` поля `model` нет
    assert!(p.get("model").is_none(), "{p}");
    assert_eq!(r.json()["models"]["list"], json!([]));
    // M8.10 §17.5: без своей строки — «как на сервере» (умолчание — включена); без подключения
    // модели не действует с прежней причиной
    assert_eq!(
        (&p["enabled_source"], &p["server_default"]),
        (&json!("server"), &json!(true)),
        "{p}"
    );
    assert_eq!(
        p["effective"],
        json!({"on": false, "reason": "no_model", "conn": null})
    );
    // «выключена» — своя строка `false`; `null` — снова «как на сервере», строка снята
    let r = patch(&a, json!({"preprocess": {"enabled": false}})).await;
    ok(&r, StatusCode::OK);
    let p = &r.json()["preprocess"];
    assert_eq!(
        (
            &p["enabled"],
            &p["enabled_source"],
            &p["effective"]["reason"]
        ),
        (&json!(false), &json!("own"), &json!("off")),
        "{p}"
    );
    let rows = a.st.system.user_settings(a.st.admin_id).await.unwrap();
    assert!(
        rows.iter()
            .any(|(k, v)| k == "preprocess.enabled" && *v == json!(false)),
        "{rows:?}"
    );
    let r = patch(&a, json!({"preprocess": {"enabled": null}})).await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json()["preprocess"]["enabled_source"],
        "server",
        "{}",
        r.text()
    );
    let rows = a.st.system.user_settings(a.st.admin_id).await.unwrap();
    assert!(
        !rows.iter().any(|(k, _)| k == "preprocess.enabled"),
        "{rows:?}"
    );
    // «как на сервере» без подключения — правка порога без 422
    let r = patch(&a, json!({"preprocess": {"min_prompt_chars": 30}})).await;
    ok(&r, StatusCode::OK);
    for (body, status) in [
        (
            json!({"preprocess": {"budget_ms": "x"}}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"preprocess": {"enabled": 1}}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"preprocess": {"bogus": 1}}), StatusCode::BAD_REQUEST),
        (json!({"preprocess": {"model": 5}}), StatusCode::BAD_REQUEST),
        // срок — от 30 до 300 с
        (
            json!({"preprocess": {"budget_ms": 29999}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"preprocess": {"budget_ms": 300001}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"preprocess": {"max_steps": 13}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"preprocess": {"out_tokens": 299}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"preprocess": {"min_prompt_chars": 2001}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"preprocess": {"enabled": true}}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let r = patch(&a, body.clone()).await;
        assert_eq!(r.status, status, "{body}: {}", r.text());
    }
    // верх срока — 300 с (M8.9 T11): локальной модели на слабом железе нужен запас
    for ms in [120_001, 300_000] {
        let r = patch(&a, json!({"preprocess": {"budget_ms": ms}})).await;
        ok(&r, StatusCode::OK);
        assert_eq!(
            r.json()["preprocess"]["budget_ms"],
            json!(ms),
            "{}",
            r.text()
        );
    }
    // по токену — 403 (агент настройки не правит и не читает)
    let r = a
        .t(
            Method::PATCH,
            SETTINGS,
            Some(json!({"preprocess": {"max_steps": 2}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let unknown = models::test_id(&Id::new().to_string(), "preprocess");
    let r = a.t(Method::POST, TEST, Some(unknown.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // без подключения (неизвестный id) — 422
    let r = a.adm(Method::POST, TEST, Some(unknown), None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.text());
    // одно подключение у всех задач (как прежний `works.model`) — справка действует через него
    vault_item(&a, "llm", &m.base_url()).await;
    let r = patch(
        &a,
        models::add_all(&json!({"protocol": "openai", "vault": "llm", "model": "mock-model"})),
    )
    .await;
    ok(&r, StatusCode::OK);
    let works_id = models::first_id(&r.json()).unwrap();
    let r = patch(
        &a,
        json!({"preprocess": {"enabled": true, "max_steps": 5, "budget_ms": 30000}}),
    )
    .await;
    ok(&r, StatusCode::OK);
    let p = &r.json()["preprocess"];
    assert_eq!(
        p["effective"],
        json!({"on": true, "reason": null, "conn": works_id}),
        "{p}"
    );
    assert_eq!(p["max_steps"], 5);
    assert_eq!(p["budget_ms"], 30000);
    let rows = a.st.system.user_settings(a.st.admin_id).await.unwrap();
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert!(keys.contains(&"preprocess.max_steps"), "{keys:?}");
    assert!(
        !keys.contains(&"preprocess.budget_ms"),
        "умолчание не хранится: {keys:?}"
    );
    // аудит правки
    let audit = a.st.system.list_audit(100, None).await.unwrap();
    assert!(
        audit
            .iter()
            .any(|r| r.action == "user.settings.update" && r.details["key"] == "preprocess.enabled"),
        "аудит"
    );
    // своё подключение справки: проверка — запрос к модели, строка журнала `test`
    connect(&a, &m, json!({})).await;
    let r = a.adm(Method::GET, SETTINGS, None, None).await;
    let j = r.json();
    let pre_id = j["models"]["for"]["preprocess"].clone();
    assert!(pre_id.is_string() && pre_id != json!(works_id), "{j}");
    assert_eq!(j["preprocess"]["effective"]["conn"], pre_id, "{j}");
    let own = j["models"]["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == pre_id)
        .cloned()
        .unwrap();
    assert!(
        own["host"].is_string() && own.get("body_extra").is_some() && own["name"] == PRE_NAME,
        "{own}"
    );
    assert_eq!(own["tasks"], json!(["preprocess"]), "{own}");
    let r = models::test(&a, "preprocess", None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["ok"], true, "{}", r.text());
    assert_eq!(m.count(), 1);
    // подключение с неверным именем записи — 422 с полем models.new.vault
    let r = patch(
        &a,
        json!({"models": {"add": {"name": "Ещё", "protocol": "openai", "vault": "нет",
                                  "model": "x"}}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.text().contains("models.new.vault"), "{}", r.text());
    // прежнее поле `preprocess.model` — 400 «поле заменено на models»
    let r = patch(&a, json!({"preprocess": {"model": null}})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.text().contains("поле заменено на models"), "{}", r.text());
}

/// §9 п. 2: ключи и подзапросы без модели находят оба фрагмента, вердикт модели выбирает;
/// справка из дословных выдержек, поле `preprocess`, `items`, отметка показа в `session_seen`
/// (повторный запрос сессии выданные фрагменты не предлагает и модель не спрашивает), журнал
/// работ, тело запроса к модели.
#[tokio::test]
async fn dialog_local_markdown_and_fallback() {
    let a = server("dialog").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    let path = "/api/v1/search/dialog";
    let q = json!({"query":"квазарус"});
    let r = a.adm(Method::POST, path, Some(q.clone()), None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["items"], json!([]));
    assert_eq!(m.count(), 0);
    memory(&a).await;
    m.push(MockReply::chat("**Build** [1]\n\n- target/q1\n- cache\n\n<script>bad()</script>\n\n![test](https://invalid.example/a)"));
    let r = a.adm(Method::POST, path, Some(q.clone()), None).await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["model"], "answered", "{j}");
    let html = j["answer_html"].as_str().unwrap();
    assert!(
        html.contains("<strong>Build</strong>") && html.contains("<li>"),
        "{html}"
    );
    assert!(
        !html.contains("<script") && !html.contains("<img"),
        "{html}"
    );
    let request = m.requests()[0].json();
    let prompt = request["messages"][1]["content"].as_str().unwrap();
    assert!(
        prompt.contains("квазарус") && prompt.contains("target/q1"),
        "{prompt}"
    );
    assert!(request.get("response_format").is_none());
    m.set_default(MockReply::raw(500, "{}"));
    let r = a.adm(Method::POST, path, Some(q), None).await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["model"], "unavailable");
    assert!(j["answer_html"].is_null());
    assert!(j["items"][0]["node_id"].is_string() || j["items"][0]["entry_id"].is_string());
}

#[tokio::test]
async fn deep_select_verbatim() {
    let a = server("loop").await;
    let m = MockModel::start();
    let pre_id = connect(&a, &m, json!({})).await["preprocess"]["effective"]["conn"].clone();
    let (note, insight) = memory(&a).await;
    verdict_reply(&m);
    let j = recall(&a, "s-deep", deep(PROMPT)).await;
    let pre = &j["preprocess"];
    assert_eq!(pre["outcome"], "ok", "{j}");
    assert_eq!(
        (
            pre["steps"].as_u64(),
            pre["selected"].as_u64(),
            pre["sources"].as_u64()
        ),
        (Some(1), Some(2), Some(2)),
        "{j}"
    );
    assert_eq!(pre["model_tokens"], 18, "один вызов 11 + 7: {j}");
    let text = j["text"].as_str().unwrap();
    assert!(
        text.starts_with(
            "ZeroAIMemory: к запросу — локальный препроцессинг (1 вызов модели, 2 фрагмента, \
             выбрано 2).\n"
        ),
        "{text}"
    );
    for u in [UNIT_NOTE, UNIT_INSIGHT] {
        assert!(text.contains(u), "дословно «{u}»: {text}");
    }
    assert!(NOTE.contains(UNIT_NOTE) && INSIGHT_BODY.contains(UNIT_INSIGHT));
    assert!(
        text.contains(&format!("- n:{note} сборка/квазарус")),
        "{text}"
    );
    // у insight без явной достоверности — hypothesis; v2 также выносит его во «Внимание»
    assert!(
        text.contains(&format!("- Пульсарус порт — i:{insight} [gotcha·hyp]")),
        "{text}"
    );
    let items: Vec<(&str, &str)> = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].as_str().unwrap(), i["reason"].as_str().unwrap()))
        .collect();
    let (n_ref, i_ref) = (format!("n:{note}"), format!("i:{insight}"));
    assert_eq!(
        items,
        vec![
            (i_ref.as_str(), "preprocess"),
            (n_ref.as_str(), "preprocess")
        ]
    );
    // показ отмечен в сессии
    let db = admin_db(&a).await;
    let key = |kind, id: &str| SeenKey {
        owner_id: a.st.admin_id,
        target: SeenTarget::Ref(TargetRef {
            kind,
            id: id.parse::<Id>().unwrap(),
        }),
        part: RECALL_PART.to_string(),
    };
    let keys = [
        key(TargetKind::Node, &note),
        key(TargetKind::Entry, &insight),
    ];
    let seen = zam_store::seen_revs_any_epoch(&db, "s-deep", &keys)
        .await
        .unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    // запрос к модели: схема ответа, выключенные размышления, выдержки с подсветкой ключей
    let reqs = m.requests();
    assert_eq!(reqs.len(), 1);
    let b = reqs[0].json();
    assert_eq!(b["response_format"]["type"], "json_schema", "{b}");
    assert_eq!(b["chat_template_kwargs"], json!({"enable_thinking": false}));
    assert!(
        b["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("You check which memory excerpts")
    );
    let msg = b["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(msg.contains("EXCERPTS:\n[1] сборка/квазарус"), "{msg}");
    assert!(msg.contains("**квазарус**"), "{msg}");
    // журнал работ: одна строка `preprocess` со сводкой
    let calls = zam_store::work_calls::list_calls(&db, jiff::Timestamp::UNIX_EPOCH, 100)
        .await
        .unwrap();
    let row = calls
        .iter()
        .find(|c| c.kind == "preprocess")
        .expect("строка журнала");
    assert_eq!((row.outcome.as_str(), row.items), ("ok", Some(2)));
    assert_eq!((row.input_tokens, row.output_tokens), (11, 7));
    let r = a.adm(Method::GET, "/api/v1/works/calls", None, None).await;
    ok(&r, StatusCode::OK);
    let c = r.json()["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "preprocess")
        .cloned()
        .unwrap();
    assert_eq!(c["preprocess"]["steps"], 1, "{c}");
    assert_eq!(c["preprocess"]["prompt"], PROMPT, "{c}");
    // M8.10 §17.6г: в сводке — id подключения задачи `preprocess`, в строке — его id и имя
    assert_eq!(c["preprocess"]["conn"], pre_id, "{c}");
    assert_eq!(
        (&c["model_id"], &c["model_name"]),
        (&pre_id, &json!(PRE_NAME)),
        "{c}"
    );
    assert!(c["run"].is_null(), "{c}");
    // та же сессия: выданные фрагменты не предлагаются — порог не пройден, модель не спрошена
    let j = recall(&a, "s-deep", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "empty", "{j}");
    assert_eq!(m.count(), 1);
}

/// Трасса отбора (`trace: true`): ключи, кандидаты, списки подзапросов, выдержки, порог,
/// вердикт; без `deep` — 400.
#[tokio::test]
async fn deep_trace() {
    let a = server("trace").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    memory(&a).await;
    verdict_reply(&m);
    let mut body = deep(PROMPT);
    body["trace"] = json!(true);
    let j = recall(&a, "s-trace", body).await;
    let t = &j["preprocess"]["trace"];
    assert!(
        t["keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["text"] == "кваза"),
        "{t}"
    );
    assert_eq!(t["candidates"].as_array().unwrap().len(), 2, "{t}");
    assert!(
        t["lists"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "prompt"),
        "{t}"
    );
    assert_eq!(t["gate"], true);
    assert_eq!(t["verdict"], "selected");
    assert_eq!(t["variant"], "v2");
    assert_eq!(t["metrics_version"], 2);
    let request = m.requests()[0].json();
    let helper = request["messages"][1]["content"].as_str().unwrap();
    let agent = j["text"].as_str().unwrap();
    for (field, delivered) in [("previews", helper), ("visible", agent)] {
        let items = t[field].as_array().unwrap();
        assert!(!items.is_empty(), "{t}");
        for item in items {
            let text = item["text"].as_str().unwrap();
            assert!(!text.is_empty() && delivered.contains(text), "{item}");
        }
    }
    assert_eq!(t["label"], t["label_round"]);
    assert!(t["features"]["cov1"].is_number(), "{t}");
    assert!(t["stages"]["rank_ms"].is_number(), "{t}");
    assert!(t["round"]["ran"].is_boolean(), "{t}");
    assert!(t["model"]["shown"].as_u64().unwrap() >= 1, "{t}");
    assert!(t["brief"]["tokens"].as_u64().unwrap() > 0, "{t}");
    assert!(
        t["ranked"][0]["excerpt"]
            .as_str()
            .unwrap()
            .contains(UNIT_NOTE),
        "{t}"
    );
    let r = a
        .tok(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "prompt", "prompt": PROMPT, "trace": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    let r = a.adm(Method::GET, "/api/v1/works/calls", None, None).await;
    ok(&r, StatusCode::OK);
    let c = r.json()["calls"][0].clone();
    assert_eq!(c["preprocess"]["variant"], "v2", "{c}");
    assert_eq!(c["preprocess"]["label"], c["preprocess"]["label_round"]);
    assert_eq!(c["preprocess"]["brief"], t["brief"], "{c}");
}

#[tokio::test]
async fn deep_variant_validation_and_m84() {
    let a = server("variant").await;
    for body in [
        json!({"event": "prompt", "deep": true, "prompt": PROMPT, "variant": "v2"}),
        json!({"event": "prompt", "deep": true, "trace": true, "prompt": PROMPT,
               "variant": "other"}),
    ] {
        let r = a.tok(&a.token, Method::POST, RECALL, Some(body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    }

    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    memory(&a).await;
    verdict_reply(&m);
    let j = recall(
        &a,
        "s-m84",
        json!({"event": "prompt", "deep": true, "trace": true, "prompt": PROMPT,
               "variant": "m8.4"}),
    )
    .await;
    let pre = &j["preprocess"];
    assert_eq!(pre["trace"]["variant"], "m8.4", "{j}");
    assert_eq!(pre["trace"]["round"]["ran"], false, "{j}");
    assert_eq!((&pre["attention"], &pre["more"]), (&json!(0), &json!(0)));
    assert!(!j["text"].as_str().unwrap().contains("Внимание:"), "{j}");
}

/// Слияние вердикта: модель ответила не по схеме — детерминированный выбор, итог `fallback`
/// (причина — в первой строке и в журнале); модель сняла всё — уверенный первый остаётся.
#[tokio::test]
async fn deep_fallback_and_protected() {
    let a = server("fallback").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    let (note, _) = memory(&a).await;
    m.push(MockReply::chat("не JSON"));
    m.push(MockReply::chat("снова не JSON"));
    let j = recall(&a, "s-fb", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "fallback", "{j}");
    let text = j["text"].as_str().unwrap();
    assert!(
        text.starts_with(
            "ZeroAIMemory: к запросу — лучшие совпадения поиска (ответ модели не по схеме; 2 \
             фрагмента, показано"
        ),
        "{text}"
    );
    assert!(text.contains(UNIT_NOTE), "{text}");
    assert_eq!(j["items"][0]["id"], format!("n:{note}"));
    let r = a.adm(Method::GET, "/api/v1/works/calls", None, None).await;
    let c = r.json()["calls"][0].clone();
    assert_eq!(c["outcome"], "fallback", "{c}");
    assert_eq!(c["preprocess"]["reason"], "bad_json", "{c}");
    // модель сняла всё: первый — уверенный (покрытие и отрыв), он остаётся, итог `ok`
    m.push(step(json!({"relevant": []})));
    let j = recall(&a, "s-prot", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "ok", "{j}");
    assert!(j["preprocess"]["selected"].as_u64().unwrap() >= 1, "{j}");
    assert!(j["text"].as_str().unwrap().contains(UNIT_NOTE), "{j}");
}

/// Справка укладывается в место канала агента — `output_limit` запроса хука (канал минус
/// отложенный вывод): на байт меньше полной — первая находка модели остаётся вместе со строкой
/// «Внимание», защищённый лист следом вытесняется; справка — целыми строками. Места нет и на один
/// фрагмент — итог `empty`, обычные подсказки — в том же пределе.
#[tokio::test]
async fn deep_brief_fits_output_limit() {
    let a = server("room").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    let (_, insight) = memory(&a).await;
    verdict_reply(&m);
    let full = recall(&a, "s-full", deep(PROMPT)).await["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(full.contains(UNIT_INSIGHT), "{full}");
    verdict_reply(&m);
    let mut body = deep(PROMPT);
    body["output_limit"] = json!({"unit": "bytes", "max": full.len() - 1});
    let j = recall(&a, "s-room", body).await;
    assert_eq!(j["preprocess"]["outcome"], "ok", "{j}");
    assert_eq!(j["preprocess"]["selected"], 1, "{j}");
    let text = j["text"].as_str().unwrap();
    assert!(text.len() < full.len(), "{text}");
    assert!(
        text.contains(UNIT_INSIGHT) && !text.contains(UNIT_NOTE),
        "{text}"
    );
    assert!(
        text.contains(&format!("- Пульсарус порт — i:{insight} [gotcha·hyp]")),
        "{text}"
    );
    // символы (Claude Code): на символ меньше полной — так же без второго фрагмента
    verdict_reply(&m);
    let mut body = deep(PROMPT);
    let chars = full.chars().count() - 1;
    body["output_limit"] = json!({"unit": "chars", "max": chars});
    let j = recall(&a, "s-chars", body).await;
    let text = j["text"].as_str().unwrap();
    assert!(text.chars().count() <= chars, "{text}");
    assert_eq!(j["preprocess"]["selected"], 1, "{j}");
    // места нет и на один фрагмент — `empty`, обычные подсказки в том же пределе
    verdict_reply(&m);
    let mut body = deep(PROMPT);
    body["output_limit"] = json!({"unit": "bytes", "max": 100});
    let j = recall(&a, "s-tiny", body).await;
    assert_eq!(j["preprocess"]["outcome"], "empty", "{j}");
    assert!(j["text"].as_str().unwrap().len() <= 100, "{j}");
}

#[tokio::test]
async fn deep_v2_miss_has_no_attention_or_more() {
    let a = server("v2-miss").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    memory(&a).await;
    let mut body = deep("Как настроить zzunseenprotocol в совсем чужом компоненте?");
    body["trace"] = json!(true);
    body["variant"] = json!("v2");
    let j = recall(&a, "s-v2-miss", body).await;
    assert_eq!(j["preprocess"]["outcome"], "empty", "{j}");
    assert_eq!(j["preprocess"]["trace"]["label_round"], "miss", "{j}");
    assert!(j["text"].as_str().unwrap().is_empty(), "{j}");
    assert_eq!(j["items"], json!([]), "{j}");
    assert_eq!(m.count(), 0, "при miss модель не вызывается");
}

/// Контрольная группа A/B (M6 §12): отбор и вердикт идут, выдача пустая.
#[tokio::test]
async fn deep_holdout_empty() {
    let a = server("holdout").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    memory(&a).await;
    // сессия создаётся первым вызовом
    recall(&a, "s-hold", json!({"event": "prompt", "prompt": "привет"})).await;
    zam_store::set_holdout(&admin_db(&a).await, "s-hold", true)
        .await
        .unwrap();
    verdict_reply(&m);
    let j = recall(&a, "s-hold", deep(PROMPT)).await;
    assert_eq!(j["holdout"], true, "{j}");
    assert_eq!(j["text"], "", "{j}");
    assert!(j["items"].as_array().unwrap().is_empty());
    assert_eq!(j["preprocess"]["outcome"], "ok", "{j}");
    assert_eq!(m.count(), 1);
}

/// §6: модель упала или медленная — справка-страховка из детерминированного отбора в срок
/// (причина — в первой строке); ничего не найдено — обычные подсказки без обращения к модели.
/// Срок — наименьший (30 с): медленная модель держит тест около 30 с.
#[tokio::test]
async fn deep_model_down_and_slow() {
    let a = server("down").await;
    let m = MockModel::start();
    connect(&a, &m, json!({"budget_ms": 30000})).await;
    memory(&a).await;
    m.set_default(MockReply::raw(500, "{}"));
    let j = recall(&a, "s-down", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "fallback", "{j}");
    let text = j["text"].as_str().unwrap();
    assert!(
        text.starts_with("ZeroAIMemory: к запросу — лучшие совпадения поиска (модель не отвечает;"),
        "{text}"
    );
    assert!(text.contains(UNIT_NOTE), "{text}");
    // ничего не найдено — порог не пройден, модель не спрашивается
    let before = m.count();
    let j = recall(&a, "s-down", deep("зюзябрус фрымбрус глокрус куздрус")).await;
    assert_eq!(j["preprocess"]["outcome"], "empty", "{j}");
    assert_eq!(m.count(), before);
    // медленная модель: срок жёсткий, справка-страховка
    m.set_default(MockReply::chat("{}").delay(Duration::from_secs(60)));
    let started = Instant::now();
    let j = recall(&a, "s-slow", deep(PROMPT)).await;
    let took = started.elapsed();
    assert_eq!(j["preprocess"]["outcome"], "fallback", "{j}");
    // D66 (M8.10): срок `budget_ms` от приёма запроса, 1,5 с — сборка ответа и учёт после срока,
    // и запас на медленную машину CI
    let (budget_ms, after_ms, slack_ms) = (30_000, 1_500, 2_000);
    assert!(
        took < Duration::from_millis(budget_ms + after_ms + slack_ms),
        "{took:?}"
    );
    assert!(
        j["text"]
            .as_str()
            .unwrap()
            .contains("(модель не уложилась в срок;"),
        "{j}"
    );
    let db = admin_db(&a).await;
    let calls = zam_store::work_calls::list_calls(&db, jiff::Timestamp::UNIX_EPOCH, 100)
        .await
        .unwrap();
    let outcomes: Vec<&str> = calls
        .iter()
        .filter(|c| c.kind == "preprocess")
        .map(|c| c.outcome.as_str())
        .collect();
    assert_eq!(outcomes.len(), 3, "{outcomes:?}");
    assert!(outcomes.contains(&"fallback") && outcomes.contains(&"empty"));
}

/// M8.9, волна правок стыков, W1: поле `timeout_ms` меньше срока препроцессинга (8 с при
/// `budget_ms` 30 000; хук шлёт остаток своего ожидания, у повтора после сбоя сети — меньший) —
/// препроцессинг заканчивается по нему: медленная модель не уложилась, справка-страховка — через
/// ~8 с, а не через 29 с.
#[tokio::test]
async fn deep_timeout_field_limits_preprocess() {
    let a = server("deep-field").await;
    let m = MockModel::start();
    connect(&a, &m, json!({"budget_ms": 30000})).await;
    memory(&a).await;
    m.set_default(MockReply::chat("{}").delay(Duration::from_secs(60)));
    let mut body = deep(PROMPT);
    body["timeout_ms"] = json!(8000);
    let started = Instant::now();
    let j = recall(&a, "s-field", body).await;
    let took = started.elapsed();
    assert_eq!(j["preprocess"]["outcome"], "fallback", "{j}");
    assert!(
        j["text"]
            .as_str()
            .unwrap()
            .contains("(модель не уложилась в срок;"),
        "{j}"
    );
    assert!(took >= Duration::from_millis(7_500), "{took:?}");
    // по полю (8 с и резерв на сборку), а не по сроку препроцессинга (29 с)
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// M8.9 T11, раунд правок 2 (n3): векторный канал отвечает дольше срока затравки (30 с при
/// затравке 10 с — треть `budget_ms` 30 000 — и `search.vector_timeout_ms` 15 с). Поиск затравки
/// получает её срок: векторы ждутся не дольше остатка за вычетом запаса, выдержки FTS приходят
/// в срок — справка-страховка с заметкой, а не «ничего не найдено».
#[tokio::test]
async fn deep_seed_slow_vectors_answer_from_fts() {
    let a = api("preprocess-slow-vectors", |c| {
        c.works.allow_loopback = true;
        c.recall.timeout_ms = 30_000;
        c.search.vector_timeout_ms = 15_000;
    })
    .await;
    let m = MockModel::start();
    connect(&a, &m, json!({"budget_ms": 30000})).await;
    memory(&a).await;
    m.set_default(MockReply::raw(500, "{}"));
    a.st.vector_delay_ms
        .store(30_000, std::sync::atomic::Ordering::SeqCst);
    let j = recall(&a, "s-slow-vec", deep(PROMPT)).await;
    a.st.vector_delay_ms
        .store(0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(j["preprocess"]["outcome"], "fallback", "{j}");
    let text = j["text"].as_str().unwrap();
    assert!(text.contains(UNIT_NOTE), "выдержки FTS затравки: {text}");
    // затравка — не дольше 10 с, векторы (30 с) ждались не дольше 80 % её остатка (~8 с): мерится
    // сама затравка, а не весь прогон (M8.9, волна правок стыков, W6.3: прежний порог «прогон
    // < 25 с» стоял впритык — 23,4 с в зелёном прогоне под нагрузкой)
    let seed_ms = j["preprocess"]["seed_ms"].as_u64().unwrap();
    assert!(seed_ms < 9_500, "seed_ms {seed_ms}: {j}");
}

/// `off` (настройка выключена — своё «выключена», M8.10 §17.5) — обычный `prompt` с
/// предупреждением; короткий запрос и пересланное сообщение — `skipped` без обращения к модели;
/// `deep` у другого события — 400; `hooks.preprocess` в ответе `session_start`.
#[tokio::test]
async fn deep_off_skipped_and_hooks() {
    let a = server("off").await;
    let m = MockModel::start();
    ok(
        &patch(&a, json!({"preprocess": {"enabled": false}})).await,
        StatusCode::OK,
    );
    let j = recall(&a, "s-off", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "off", "{j}");
    assert!(
        j["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("preprocess off: off")),
        "{j}"
    );
    let j = recall(&a, "s-off", json!({"event": "session_start"})).await;
    assert_eq!(
        j["hooks"]["preprocess"],
        json!({"on": false, "budget_ms": 30000}),
        "{j}"
    );
    connect(&a, &m, json!({"budget_ms": 120000})).await;
    let j = recall(&a, "s-off", json!({"event": "session_start"})).await;
    assert_eq!(
        j["hooks"]["preprocess"],
        json!({"on": true, "budget_ms": 120000}),
        "{j}"
    );
    assert_eq!(j["hooks"]["prompt"], true, "прежние ключи на месте: {j}");
    for p in [
        "да, продолжай",
        "<task-notification> отчёт субагента о сборке квазарус",
    ] {
        let j = recall(&a, "s-off", deep(p)).await;
        assert_eq!(j["preprocess"]["outcome"], "skipped", "{p}: {j}");
    }
    assert_eq!(m.count(), 0);
    let r = a
        .tok(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "post_tool", "deep": true, "error": "x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text());
    // без `deep` — прежний ответ без поля
    let j = recall(&a, "s-off", json!({"event": "prompt", "prompt": PROMPT})).await;
    assert!(j.get("preprocess").is_none(), "{j}");
}

/// MCP `memory_recall {event: "prompt", deep: true}` — справка тем же кодом.
#[tokio::test]
async fn mcp_recall_deep() {
    let a = server("mcp").await;
    let m = MockModel::start();
    connect(&a, &m, json!({})).await;
    memory(&a).await;
    verdict_reply(&m);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "memory_recall",
        "arguments": {"event": "prompt", "deep": true, "prompt": PROMPT}}});
    let r = a
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(header::HOST, "memory.lan:7700")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::AUTHORIZATION, format!("Bearer {}", a.token))
                .header("x-zam-session", "s-mcp")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    ok(&r, StatusCode::OK);
    let j = r.json();
    let text = j["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.starts_with("ZeroAIMemory: к запросу — локальный препроцессинг"),
        "{j}"
    );
    assert!(
        text.contains(UNIT_NOTE) && text.contains(UNIT_INSIGHT),
        "{text}"
    );
    assert_eq!(m.count(), 1);
}

// ---- M8.10 §17.5: справка по умолчанию сервера ----

const ADMIN_SETTINGS: &str = "/api/v1/admin/settings";

/// [`connect`] без своего выключателя: положение — «как на сервере» (умолчание сервера —
/// включена), строки `preprocess.enabled` нет.
async fn connect_inherited(a: &Api, m: &MockModel) {
    let j = connect(a, m, json!({"enabled": null})).await;
    assert_eq!(j["preprocess"]["enabled_source"], "server", "{j}");
    let rows = a.st.system.user_settings(a.st.admin_id).await.unwrap();
    assert!(
        !rows.iter().any(|(k, _)| k == "preprocess.enabled"),
        "{rows:?}"
    );
}

/// Пользователь без своей строки выключателя и с подключением модели — справка по умолчанию
/// сервера (включена): `outcome` не `off`, модель спрошена.
#[tokio::test]
async fn deep_uses_server_default() {
    let a = server("server-default").await;
    let m = MockModel::start();
    connect_inherited(&a, &m).await;
    memory(&a).await;
    verdict_reply(&m);
    let j = recall(&a, "s-inh", deep(PROMPT)).await;
    assert_ne!(j["preprocess"]["outcome"], "off", "{j}");
    assert_eq!(j["preprocess"]["outcome"], "ok", "{j}");
    assert!(m.count() >= 1, "модель спрошена");
}

/// Умолчание сервера «выключена» (`PATCH /admin/settings`) — у пользователя без своей строки
/// справки нет (`off`), действует сразу; своё «включена» сильнее умолчания.
#[tokio::test]
async fn server_default_off_user_on() {
    let a = server("server-default-off").await;
    let m = MockModel::start();
    connect_inherited(&a, &m).await;
    memory(&a).await;
    let r = a
        .adm(
            Method::PATCH,
            ADMIN_SETTINGS,
            Some(json!({"preprocess": {"default_enabled": false}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json()["preprocess"]["default_enabled"],
        false,
        "{}",
        r.text()
    );
    let j = recall(&a, "s-def-off", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "off", "{j}");
    assert!(
        j["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("preprocess off: off")),
        "{j}"
    );
    let j = recall(&a, "s-def-off", json!({"event": "session_start"})).await;
    assert_eq!(j["hooks"]["preprocess"]["on"], false, "{j}");
    assert_eq!(m.count(), 0);
    let r = a.adm(Method::GET, SETTINGS, None, None).await;
    let p = &r.json()["preprocess"];
    assert_eq!(
        (&p["enabled"], &p["enabled_source"], &p["server_default"]),
        (&json!(false), &json!("server"), &json!(false)),
        "{p}"
    );
    // своё «включена» — сильнее умолчания сервера
    ok(
        &patch(&a, json!({"preprocess": {"enabled": true}})).await,
        StatusCode::OK,
    );
    verdict_reply(&m);
    let j = recall(&a, "s-def-off-2", deep(PROMPT)).await;
    assert_eq!(j["preprocess"]["outcome"], "ok", "{j}");
}

/// `hooks.preprocess` ответа `session_start` у пользователя «как на сервере» с подключением —
/// `on: true` и его срок.
#[tokio::test]
async fn hooks_preprocess_on_inherited() {
    let a = server("hooks-inherited").await;
    let m = MockModel::start();
    let j = recall(&a, "s-h", json!({"event": "session_start"})).await;
    assert_eq!(
        j["hooks"]["preprocess"],
        json!({"on": false, "budget_ms": 30000}),
        "без подключения: {j}"
    );
    connect_inherited(&a, &m).await;
    ok(
        &patch(&a, json!({"preprocess": {"budget_ms": 60000}})).await,
        StatusCode::OK,
    );
    let j = recall(&a, "s-h", json!({"event": "session_start"})).await;
    assert_eq!(
        j["hooks"]["preprocess"],
        json!({"on": true, "budget_ms": 60000}),
        "{j}"
    );
}
