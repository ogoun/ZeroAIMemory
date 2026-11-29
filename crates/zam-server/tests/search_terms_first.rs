//! Термины словаря первыми при совпадении (M7.7 §13.7, `search.terms_first`): имя, псевдоним или
//! аббревиатура (заглавными) действующего термина в запросе — карточка термина из найденных идёт
//! первой; не больше двух терминов, между ними — по баллу; отозванный и замещённый термин не
//! поднимается; `top_k` и бюджет не растут. Сервер без моделей (FTS-only): каждый сценарий
//! снимается на двух серверах с одинаковыми данными — с флагом и без; без флага термин не первый
//! (предусловие сценария), с флагом — первый, остальной порядок — прежний.
mod common;

use axum::http::{Method, StatusCode};
use common::api::{Api, api};
use serde_json::{Value, json};

const KN: &str = "/api/v1/spaces/knowledge/entries";

async fn term(a: &Api, title: &str, aliases: &[&str], definition: &str) -> String {
    let r = a
        .t(
            Method::POST,
            KN,
            Some(json!({"kind": "term", "title": title, "body": "",
                "data": {"definition": definition, "aliases": aliases}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_string()
}

async fn search(a: &Api, body: Value) -> Value {
    let r = a.t(Method::POST, "/api/v1/search", Some(body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Цели выдачи по порядку: `e:<заголовок>` у записи, `n:<путь>` у заметки.
fn order(j: &Value) -> Vec<String> {
    j["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| match i["entry_id"].as_str() {
            Some(_) => format!("e:{}", i["title"].as_str().unwrap_or_default()),
            None => format!("n:{}", i["path"].as_str().unwrap_or_default()),
        })
        .collect()
}

/// Два сервера с одинаковыми данными: без флага и с ним.
async fn pair(name: &str) -> (Api, Api) {
    let off = api(&format!("{name}-off"), |c| c.search.terms_first = false).await;
    let on = api(&format!("{name}-on"), |c| c.search.terms_first = true).await;
    (off, on)
}

/// Заметки, где слова терминов повторяются (bm25 ставит их выше карточек терминов), и термины.
async fn corpus(a: &Api) {
    for i in 0..3 {
        a.note(
            "knowledge",
            &format!("Кэш/Выжимки{i}"),
            &format!(
                "# Выжимка и summary {i}\n\nВыжимка выжимка выжимка: summary summary, кэш \
                 выжимок. ZAM ZAM zam.\n"
            ),
        )
        .await;
    }
    term(
        a,
        "Выжимка",
        &["summary"],
        "Сводка агента по найденному с источниками; сервер следит за её актуальностью.",
    )
    .await;
    term(
        a,
        "ZeroAIMemory",
        &["ZAM"],
        "Продукт: самодостаточный сервер памяти агентов, клиент и веб-интерфейс.",
    )
    .await;
}

/// Термин поднят: с флагом — первым, остальные — в порядке выдачи без флага.
fn assert_lifted(off: &[String], on: &[String], term: &str) {
    let pos = off.iter().position(|x| x == term);
    assert!(
        pos.is_some_and(|p| p > 0),
        "предусловие: без флага {term} найден и не первый: {off:?}"
    );
    assert_eq!(on.first().map(String::as_str), Some(term), "{on:?}");
    let rest: Vec<&String> = off.iter().filter(|x| *x != term).collect();
    let on_rest: Vec<&String> = on.iter().skip(1).collect();
    assert_eq!(on_rest, rest, "остальной порядок прежний");
}

/// Имя, псевдоним и аббревиатура заглавными поднимают термин во всех режимах выдачи; та же
/// аббревиатура строчными («zam») — нет: порядок как без флага. Балл карточки не меняется.
#[tokio::test]
async fn terms_first_name_alias_acronym() {
    let (off, on) = pair("tf-match").await;
    corpus(&off).await;
    corpus(&on).await;
    for mode in ["brief", "notes", "chunks"] {
        for (q, t) in [
            ("выжимка", "e:Выжимка"),
            ("Summary", "e:Выжимка"),
            ("ZAM", "e:ZeroAIMemory"),
        ] {
            let body = json!({"query": q, "mode": mode});
            let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
            assert_lifted(&order(&a), &order(&b), t);
            let score = |j: &Value| {
                j["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|i| i["title"] == t.trim_start_matches("e:"))
                    .and_then(|i| i["score"].as_f64())
            };
            // баллы двух независимых серверов: округление до 4 знаков на границе (0,96875) даёт
            // разницу в последний знак от порядка сложения с плавающей точкой (CI Windows,
            // 0,9687 и 0,9688) — сравнение с допуском в этот знак
            let (sa, sb) = (score(&a), score(&b));
            assert!(
                matches!((sa, sb), (Some(x), Some(y)) if (x - y).abs() <= 1.5e-4),
                "{mode} {q}: балл прежний: {sa:?} и {sb:?}"
            );
            assert_eq!(b["expanded"], a["expanded"], "{mode} {q}");
        }
    }
    // аббревиатура — с учётом регистра: «zam» её не называет
    let body = json!({"query": "zam"});
    let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
    assert!(order(&a).contains(&"e:ZeroAIMemory".to_string()), "{a}");
    assert_eq!(order(&b), order(&a));
    // в Markdown — первой карточкой, без нового формата
    let body = json!({"query": "summary", "format": "md"});
    let r = on.t(Method::POST, "/api/v1/search", Some(body)).await;
    let md = r.text();
    let first = md.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("1. ") && first.contains("«Выжимка»"),
        "{md}"
    );
}

/// Не больше двух терминов, между ними — по баллу; третий остаётся на своём месте.
#[tokio::test]
async fn terms_first_at_most_two_by_score() {
    let (off, on) = pair("tf-two").await;
    for a in [&off, &on] {
        for w in ["альфа", "бета", "гамма"] {
            a.note(
                "knowledge",
                &format!("Слова/{w}"),
                &format!("# {w} {w}\n\n{w} {w} {w} {w}.\n"),
            )
            .await;
        }
        // разная длина определения — разный bm25: баллы терминов не равны
        term(a, "Альфа", &[], "Первый термин.").await;
        term(
            a,
            "Бета",
            &[],
            "Второй термин с определением длиннее первого.",
        )
        .await;
        term(
            a,
            "Гамма",
            &[],
            "Третий термин с самым длинным определением из трёх, чтобы балл был ниже.",
        )
        .await;
    }
    let body = json!({"query": "альфа бета гамма", "top_k": 10});
    let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
    let terms_by_score = |j: &Value| {
        let mut t: Vec<(String, f64)> = j["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "term")
            .map(|i| {
                (
                    format!("e:{}", i["title"].as_str().unwrap()),
                    i["score"].as_f64().unwrap(),
                )
            })
            .collect();
        t.sort_by(|x, y| y.1.total_cmp(&x.1));
        t
    };
    let ta = terms_by_score(&a);
    assert_eq!(ta.len(), 3, "предусловие: найдены все три термина: {a}");
    let ob = order(&b);
    assert_eq!(ob[..2], [ta[0].0.clone(), ta[1].0.clone()], "{b}");
    // третий — на месте выдачи без флага среди остальных
    let rest_a: Vec<String> = order(&a)
        .into_iter()
        .filter(|x| *x != ta[0].0 && *x != ta[1].0)
        .collect();
    assert_eq!(ob[2..], rest_a[..], "{b}");
    assert_eq!(ob.len(), order(&a).len());
}

/// Отозванный и замещённый термин не поднимается (в выдаче с историей он есть — на прежнем
/// месте); замещающий — поднимается.
#[tokio::test]
async fn terms_first_skips_retracted_and_superseded() {
    let (off, on) = pair("tf-status").await;
    for a in [&off, &on] {
        corpus(a).await;
        let glossary = a
            .t(Method::GET, "/api/v1/spaces/knowledge/glossary", None)
            .await
            .json();
        for t in glossary["items"].as_array().unwrap() {
            let id = t["id"].as_str().unwrap();
            match t["title"].as_str().unwrap() {
                "Выжимка" => {
                    let r = a
                        .t(
                            Method::POST,
                            &format!("/api/v1/entries/{id}/retract"),
                            Some(json!({"reason": "термин устарел"})),
                        )
                        .await;
                    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
                }
                _ => {
                    let r = a
                        .t(
                            Method::POST,
                            &format!("/api/v1/entries/{id}/supersede"),
                            Some(json!({"kind": "term", "title": "ZeroAIMemory", "body": "",
                                "data": {"definition": "Новое определение продукта памяти.",
                                         "aliases": ["ZAM"]}})),
                        )
                        .await;
                    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
                }
            }
        }
    }
    // отозванный: с историей найден, но не поднят
    let body = json!({"query": "выжимка", "include_history": true});
    let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
    assert!(order(&a).contains(&"e:Выжимка".to_string()), "{a}");
    assert_eq!(order(&b), order(&a));
    // замещённый — не поднят, замещающий (тот же заголовок, статус active) — первым
    let body = json!({"query": "ZAM", "include_history": true});
    let b = search(&on, body).await;
    let first = &b["items"][0];
    assert_eq!(first["title"], "ZeroAIMemory", "{b}");
    assert_eq!(first["status"], "active", "{b}");
    let superseded = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .position(|i| i["kind"] == "term" && i["status"] == "superseded");
    assert!(superseded.is_some_and(|p| p > 0), "{b}");
}

/// Поднятый термин занимает место в `top_k` и в бюджете: выдача не длиннее `top_k`, Markdown — в
/// `budget_tokens`.
#[tokio::test]
async fn terms_first_keeps_top_k_and_budget() {
    let (off, on) = pair("tf-limits").await;
    corpus(&off).await;
    corpus(&on).await;
    let body = json!({"query": "выжимка", "top_k": 2});
    let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
    let full = order(&search(&off, json!({"query": "выжимка"})).await);
    assert!(
        full.iter()
            .position(|x| x == "e:Выжимка")
            .is_some_and(|p| p >= 2),
        "предусловие: без флага термин за пределами top_k 2: {full:?}"
    );
    assert_eq!(order(&a).len(), 2);
    assert_eq!(order(&b), ["e:Выжимка".to_string(), full[0].clone()]);
    // отсечка слабых (`brief_min_rel`) поднятый термин не снимает: запрос его назвал
    let body = json!({"query": "выжимка", "brief_min_rel": 0.99});
    let (a, b) = (search(&off, body.clone()).await, search(&on, body).await);
    assert!(!order(&a).contains(&"e:Выжимка".to_string()), "{a}");
    assert_eq!(order(&b)[0], "e:Выжимка", "{b}");
    assert_eq!(order(&b)[1..], order(&a)[..], "{b}");
    // бюджет: Markdown укладывается, термин — первая карточка
    for budget in [150, 300] {
        let body = json!({"query": "выжимка", "format": "md", "budget_tokens": budget});
        let r = on.t(Method::POST, "/api/v1/search", Some(body)).await;
        assert_eq!(r.status, StatusCode::OK);
        let md = r.text();
        assert!(
            md.lines().next().unwrap_or_default().contains("«Выжимка»"),
            "{md}"
        );
        assert!(
            zam_store::count_tokens(&md) <= budget,
            "{budget}: {} токенов\n{md}",
            zam_store::count_tokens(&md)
        );
    }
}
