//! Порог подсказки `prompt` на гибриде (M6 §9, ревью задачи 9, M-1): векторный канал жив —
//! действует `recall.prompt_min_score`, а не порог FTS-only. Отдельный файл: модель ставит
//! счётчик токенов процесса. Без ORT/модели/Qdrant — пропуск, в CI (`ZAM_REQUIRE_ML=1`) —
//! падение.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api};
use serde_json::{Value, json};
use zam_server::config::ServerConfig;

fn roomy(c: &mut ServerConfig) {
    c.recall.timeout_ms = 30_000;
}

async fn ok(a: &Api, tok: &str, _session: Option<&str>, body: Value) -> Value {
    let r: Resp = a
        .tok_h(tok, Method::POST, "/api/v1/recall", Some(body), &[])
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

async fn insight(a: &Api, tok: &str, space: &str, title: &str, body: &str, kind: &str) -> String {
    let r = a
        .tok(
            tok,
            Method::POST,
            &format!("/api/v1/spaces/{space}/entries"),
            Some(json!({"kind": "insight", "title": title, "body": body, "data": {"kind": kind}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

fn ids(j: &Value) -> Vec<String> {
    j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

/// Ревью задачи 9, M-1 (ML, MiniLM): векторный канал жив (`degraded: false`) — порог
/// подсказки `prompt` — `recall.prompt_min_score`, а `prompt_min_score_fts` не действует.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prompt_hybrid_uses_main_threshold() {
    use common::ml::{MINILM, external, have, ml, until, vector_ready};
    if !have(MINILM) {
        return;
    }
    let mut counts = Vec::new();
    for (name, min, fts) in [("hyb-low", 0.0, 1.0), ("hyb-high", 1.0, 0.0)] {
        let q = common::qdrant::TestQdrant::start(&format!("recall-{name}"));
        let a = api(&format!("recall-prompt-{name}"), |c| {
            roomy(c);
            ml(c, MINILM);
            external(c, &q);
            c.recall.prompt_min_score = min;
            c.recall.prompt_min_score_fts = Some(fts);
        })
        .await;
        vector_ready(&a).await;
        let mut ids_all = Vec::new();
        for (t, b) in [
            ("Quasar brightness", "A quasar outshines its host galaxy."),
            (
                "Pulsar timing",
                "Pulsar timing arrays detect waves; a quasar is far.",
            ),
            (
                "Telescope notes",
                "Telescope calibration before observing a quasar field.",
            ),
            (
                "Observatory log",
                "Long notes about instruments and the dome; quasar seen.",
            ),
        ] {
            ids_all.push(insight(&a, &a.token, "knowledge", t, b, "discovery").await);
        }
        let db = a.st.users.get(a.st.admin_id).await.unwrap();
        until(
            "записи проиндексированы",
            std::time::Duration::from_secs(240),
            async || {
                a.st.index.worker.notify();
                let mut all = true;
                for id in &ids_all {
                    let e = zam_store::get_entry(&db, id.parse().unwrap())
                        .await
                        .unwrap();
                    all &= e.index_state == zam_store::IndexState::Indexed;
                }
                all
            },
        )
        .await;
        let j = ok(
            &a,
            &a.token,
            None,
            json!({"event": "prompt", "prompt": "how bright is a quasar"}),
        )
        .await;
        counts.push((ids(&j).len(), j));
    }
    // порог 0 — все 3 места; порог 1 — только лучшие (балл 1,0)
    assert_eq!(counts[0].0, 3, "{}", counts[0].1);
    assert!(counts[1].0 < 3, "{}", counts[1].1);
}

/// Записи проиндексированы (векторный канал их видит).
async fn wait_indexed(a: &Api, ids: &[String]) {
    let db = a.st.users.get(a.st.admin_id).await.unwrap();
    common::ml::until(
        "записи проиндексированы",
        std::time::Duration::from_secs(240),
        async || {
            a.st.index.worker.notify();
            let mut all = true;
            for id in ids {
                let e = zam_store::get_entry(&db, id.parse().unwrap())
                    .await
                    .unwrap();
                all &= e.index_state == zam_store::IndexState::Indexed;
            }
            all
        },
    )
    .await;
}

/// M6.6 §3.2 (замечание 17, ML, MiniLM): короткий запрос (≤ 2 предметных слов) без
/// лексического совпадения — тишина: балл гибрида нормирован по непустым каналам, и без правила
/// ближайшая по вектору запись получала бы 1,0 при пороге 0,6 на любое слово. То же слово в
/// записи (канал `fts`) — подсказка. Длинный запрос без общих слов должен отличить
/// содержательный пересказ от формального лидера по рангу.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prompt_short_vector_only_silent() {
    use common::ml::{MINILM, external, have, ml, vector_ready};
    if !have(MINILM) {
        return;
    }
    let q = common::qdrant::TestQdrant::start("recall-short-vec");
    let a = api("recall-prompt-short-vec", |c| {
        roomy(c);
        ml(c, MINILM);
        external(c, &q);
    })
    .await;
    vector_ready(&a).await;
    let mut all = Vec::new();
    for (t, b) in [
        ("Quasar brightness", "A quasar outshines its host galaxy."),
        (
            "Pulsar timing",
            "Pulsar timing arrays detect waves; a quasar is far.",
        ),
        (
            "Telescope notes",
            "Telescope calibration before observing a quasar field.",
        ),
    ] {
        all.push(insight(&a, &a.token, "knowledge", t, b, "discovery").await);
    }
    wait_indexed(&a, &all).await;
    for prompt in ["nebula", "stellar nursery"] {
        let j = ok(
            &a,
            &a.token,
            None,
            json!({"event": "prompt", "prompt": prompt}),
        )
        .await;
        assert_eq!(j["text"], "", "{prompt}: только вектор — тишина: {j}");
        assert!(j["items"].as_array().unwrap().is_empty(), "{prompt}: {j}");
    }
    // Длинный запрос не обязан получить ответ. Ранее лидер по вектору
    // получал 1.0 даже при слабом сходстве с любой из трёх карточек.
    let j = ok(
        &a,
        &a.token,
        None,
        json!({"event": "prompt", "prompt": "stellar nursery clouds collapse"}),
    )
    .await;
    assert!(
        ids(&j).is_empty(),
        "формальный лидер без подтверждения: {j}"
    );

    // Сильная переформулировка без общих предметных слов: для длинного
    // запроса не требуем FTS, но проверяем, *какая* карточка пришла.
    let car = insight(
        &a,
        &a.token,
        "knowledge",
        "Car crash victims",
        "People injured in a car crash.",
        "discovery",
    )
    .await;
    wait_indexed(&a, std::slice::from_ref(&car)).await;
    let j = ok(
        &a,
        &a.token,
        None,
        json!({"event": "prompt", "prompt": "automobile collision casualties"}),
    )
    .await;
    assert_eq!(ids(&j), [format!("i:{car}")], "сильный пересказ: {j}");
    assert_eq!(j["items"][0]["reason"], "search", "{j}");
    let nebula = insight(
        &a,
        &a.token,
        "knowledge",
        "Nebula survey",
        "The nebula glows in the infrared.",
        "discovery",
    )
    .await;
    wait_indexed(&a, std::slice::from_ref(&nebula)).await;
    let j = ok(
        &a,
        &a.token,
        None,
        json!({"event": "prompt", "prompt": "nebula"}),
    )
    .await;
    assert!(ids(&j).contains(&format!("i:{nebula}")), "{j}");
    let item = j["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == format!("i:{nebula}"))
        .cloned()
        .unwrap();
    assert_eq!(item["reason"], "search", "{j}");
}

/// M7.5 §8.3 п. 1 (ML, MiniLM): `recall.prompt_fts_coverage` действует только
/// при `degraded`. При одном совпадении из трёх гибрид оставляет сильный
/// пересказ и пропускает слабое совпадение (см. также тест без модели
/// `recall::prompt_fts_coverage_gates_degraded_only`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prompt_fts_coverage_ignored_on_hybrid() {
    use common::ml::{MINILM, external, have, ml, vector_ready};
    use zam_search::recall::CoverageRule;
    if !have(MINILM) {
        return;
    }
    let q = common::qdrant::TestQdrant::start("recall-cov-hybrid");
    let a = api("recall-prompt-cov-hybrid", |c| {
        roomy(c);
        ml(c, MINILM);
        external(c, &q);
        c.recall.prompt_min_score = 0.0;
        c.recall.prompt_fts_coverage = Some(CoverageRule {
            common_pct: 100,
            ..CoverageRule::M6
        });
    })
    .await;
    vector_ready(&a).await;
    let mut entries = Vec::new();
    for (title, body) in [
        ("Car crash injuries", "Injuries after a serious car crash."),
        ("Car accident trauma", "People hurt in a car accident."),
        ("Car radio", "How to install a car radio and tune it."),
    ] {
        entries.push(insight(&a, &a.token, "knowledge", title, body, "discovery").await);
    }
    wait_indexed(&a, &entries).await;
    let j = ok(
        &a,
        &a.token,
        None,
        json!({"event": "prompt", "prompt": "car crash injuries"}),
    )
    .await;
    let got = ids(&j);
    assert!(got.contains(&format!("i:{}", entries[0])), "{j}");
    assert!(
        got.contains(&format!("i:{}", entries[1])),
        "гибрид — правило покрытия FTS не действует: {j}"
    );
    assert!(
        !got.contains(&format!("i:{}", entries[2])),
        "одного общего слова без сходства недостаточно: {j}"
    );
}
