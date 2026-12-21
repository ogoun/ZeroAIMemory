//! Уборка памяти (M7.5, спецификация §8.7 «Проверка»): сборщик кандидатов (почти-дубли по окну
//! косинуса, противоречия, устаревшие, шумные, непроходящие пробы), срез за ночь и порядок типов,
//! отсев повторов и отклонённых человеком, вид работы `tidy` (проверка операций, маска секрета,
//! удаления нет), применение человеком (`merge` с текстом и без, `retract`, `revisit`,
//! `triggers`, `term`, `append`; ревизия не та — `stale` и 409; токену — 403), ничего без
//! человека, Human не собирается, отсев — один раз на запуск вида.
//!
//! Векторы почти-дублей кладутся прямо в кэш `embeddings` под тестовой моделью
//! (`works::tidy::test_hooks::set_model`); ни модели, ни Qdrant. Давность (`revisit` 14 суток,
//! `contradicts` 3 суток, начало учёта открытий) — правкой времени строк в SQLite, без заморозки
//! часов. Тесты файла идут **по одному** (`SERIAL`): тестовые точки общие для процесса.
mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::api::{Api, Resp, api, ok};
use jiff::SignedDuration;
use serde_json::{Value, json};
use zam_core::split::Split;
use zam_core::{Id, TargetKind, TargetRef};
use zam_server::config::ServerConfig;
use zam_server::works::package::MASK_LITERAL_REASON;
use zam_server::works::{NightCtx, queue};
use zam_store::works::{self as store, WorkItem, WorkKind};

const PROPOSALS: &str = "/api/v1/proposals";
const RECALL: &str = "/api/v1/recall";
const WORKS: &str = "/api/v1/works";
const S1: &str = "tidy-session-1";
const G1: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e42";
const MODEL: &str = "fake/tidy@1";
const REASON: &str = "Записи говорят об одном и том же: уборка оставляет одну подсказку";

/// Тесты файла — по одному (см. модуль).
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Сервер теста: тик ночи — 1 ч (ночь его тиком не запускается), модель векторов — тестовая,
/// кандидатов в пакете — до 50; исполнитель — агент, прочие виды — `off`.
async fn server(name: &str, tweak: impl FnOnce(&mut ServerConfig)) -> Api {
    zam_server::works::night::test_hooks::set_tick(Duration::from_secs(3600));
    zam_server::works::tidy::test_hooks::set_model(Some(MODEL));
    let a = api(&format!("tidy-{name}"), |c| {
        c.works.batch_records = 50;
        tweak(c);
    })
    .await;
    let r = a
        .adm(
            Method::PATCH,
            "/api/v1/auth/settings",
            Some(json!({"works": {"mode": "agent",
                                  "kinds": {"probes": "off", "rules": "off", "echo": "off"}}})),
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    a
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

fn entry_id(target: &str) -> Id {
    target.split_once(':').unwrap().1.parse().unwrap()
}

/// Insight токеном в Knowledge: заголовок `title`, прочие поля — `extra`; ссылка `i:<id>`.
async fn insight(a: &Api, title: &str, extra: Value) -> String {
    let mut body = json!({"kind": "insight", "title": title,
                          "body": format!("{title}: подробности и следствия."),
                          "data": {"kind": "gotcha"}, "force": true});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    let r = a
        .t(Method::POST, "/api/v1/spaces/knowledge/entries", Some(body))
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

/// Термин токеном в Knowledge; ссылка `t:<id>`.
async fn term(a: &Api, title: &str) -> String {
    let r = a
        .t(
            Method::POST,
            "/api/v1/spaces/knowledge/entries",
            Some(json!({"kind": "term", "title": title,
                        "data": {"definition": format!("{title} — понятие проекта")}})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("t:{}", r.json()["id"].as_str().unwrap())
}

/// Запись по ссылке.
async fn entry(a: &Api, target: &str) -> zam_store::Entry {
    zam_store::get_entry(&db(a).await, entry_id(target))
        .await
        .unwrap()
}

/// Вектор записи: все ключи её чанков в кэше `embeddings` под тестовой моделью.
async fn set_vector(a: &Api, target: &str, v: &[f32]) {
    let id = entry_id(target);
    let db = db(a).await;
    let keys: Vec<String> = db
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT DISTINCT embed_key FROM chunks
                 WHERE entry_id = ?1 AND embed_key IS NOT NULL",
            )?;
            let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert!(!keys.is_empty(), "у записи {target} нет чанков");
    let items = keys
        .into_iter()
        .map(|k| {
            (
                k,
                zam_store::Embedding {
                    dense: v.to_vec(),
                    sparse: Vec::new(),
                },
            )
        })
        .collect();
    zam_store::put_embeddings(&db, MODEL, items).await.unwrap();
}

/// Вектор с косинусом `c` к `[1, 0, 0, 0]`.
fn at_cos(c: f32) -> Vec<f32> {
    vec![c, (1.0 - c * c).sqrt(), 0.0, 0.0]
}

/// Пара почти-дублей в области `area` с косинусом `c`: ссылки (старшая, младшая).
async fn pair(a: &Api, area: &str, c: f32, extra: Value) -> (String, String) {
    let mut e = json!({"area": area});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        e[k] = v;
    }
    let x = insight(a, &format!("Сборка {area}: первая"), e.clone()).await;
    let y = insight(a, &format!("Сборка {area}: вторая"), e).await;
    set_vector(a, &x, &[1.0, 0.0, 0.0, 0.0]).await;
    set_vector(a, &y, &at_cos(c)).await;
    (x, y)
}

/// Время «сейчас − `days` суток».
fn days_ago(days: i64) -> String {
    zam_store::time::fmt_ts(zam_store::time::now() - SignedDuration::from_hours(24 * days))
}

/// Часы — «сейчас − `days` суток» до конца guard (ревизии записей только дописываются: давность
/// `revisit` задаётся временем записи).
fn back(days: i64) -> zam_store::test_hooks::FreezeGuard {
    zam_store::time::freeze_now(zam_store::time::now() - SignedDuration::from_hours(24 * days))
}

/// Insight, записанный `days` суток назад.
async fn aged(a: &Api, title: &str, extra: Value, days: i64) -> String {
    let _f = back(days);
    insight(a, title, extra).await
}

/// Связи `contradicts` — `days` суток назад.
async fn age_contradicts(a: &Api, days: i64) {
    let ts = days_ago(days);
    db(a)
        .await
        .write(move |t| {
            t.execute(
                "UPDATE edges SET created_at = ?1 WHERE type = 'contradicts'",
                [ts],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// Пара записей, противоречащих друг другу, старше 3 суток: (первая, вторая).
async fn contradiction(a: &Api, name: &str) -> (String, String) {
    let x = insight(a, &format!("{name}: так"), json!({"area": name})).await;
    let y = insight(
        a,
        &format!("{name}: иначе"),
        json!({"area": format!("{name}-2"),
               "links": [{"type": "contradicts", "target": format!("entry:{}", entry_id(&x))}]}),
    )
    .await;
    age_contradicts(a, 4).await;
    (x, y)
}

/// Проба на запись `target` и три законченных ночных прогона, где её цель не нашлась.
async fn probe_fails(a: &Api, targets: &[&str]) {
    let db = db(a).await;
    let space = space_id(a, zam_store::SpaceKind::Knowledge).await;
    let mut ids = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        let rev = entry(a, t).await.rev;
        let out = zam_store::probes::insert_probe(
            &db,
            zam_store::probes::NewProbe {
                space: Some(space),
                question: format!("Как настроить сборку под номером {i} без лишних шагов?"),
                kind: zam_store::probes::ProbeKind::Manual,
                targets: vec![zam_store::probes::ProbeTarget {
                    target: (*t).to_string(),
                    rev,
                }],
                split: Split::Dev,
                overlap: None,
                author_kind: zam_store::probes::ProbeAuthor::Human,
                author: None,
                work_id: None,
            },
        )
        .await
        .unwrap();
        match out {
            zam_store::probes::InsertOutcome::Inserted(id) => ids.push(id),
            o => panic!("проба не вставлена: {o:?}"),
        }
    }
    for n in 1..=3i64 {
        let run = Id::new();
        let night = zam_store::time::utc_today()
            .checked_sub(jiff::Span::new().days(4 - n))
            .unwrap();
        let started = zam_store::time::now() - SignedDuration::from_hours(24 * (4 - n));
        zam_store::check::start_run(
            &db,
            run,
            zam_store::check::Trigger::Nightly,
            Some(night),
            started,
        )
        .await
        .unwrap();
        let results = ids
            .iter()
            .map(|p| zam_store::check::CheckResult {
                probe_id: *p,
                space: Some(space),
                search_rank: None,
                search_cut: Some(5),
                deep_rank: None,
                prompt_rank: None,
                search_ms: None,
                prompt_ms: None,
            })
            .collect();
        let f = zam_store::check::RunFinish {
            status: zam_store::check::RunStatus::Done,
            fingerprint: None,
            fp_hash: None,
            context: None,
            metrics: None,
            verdict: None,
            flags: Vec::new(),
            episode: None,
            error: None,
        };
        zam_store::check::finish_run(&db, run, f, results)
            .await
            .unwrap();
    }
}

/// Запись «шумная»: учёт открытий — с 31 суток назад, 10 показов без открытий и «полезно».
async fn noisy(a: &Api, target: &str) {
    let db = db(a).await;
    let since = days_ago(31);
    db.write(move |t| {
        t.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'usage_opened_since'",
            [since],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let events: Vec<zam_store::UsageEvent> = (0..10)
        .map(|i| zam_store::UsageEvent {
            user_id: a.st.admin_id,
            session_id: Some(format!("shown-{i}")),
            target: TargetRef {
                kind: TargetKind::Entry,
                id: entry_id(target),
            },
            event: zam_store::UsageKind::RecallShown,
            source: Some(zam_store::UsageSource::Prompt),
        })
        .collect();
    zam_store::record_usages(&db, &events).await.unwrap();
}

/// Ночь даты «сегодня + `days`» (режим агента окно не проверяет).
async fn night(a: &Api, days: i64) {
    let d = zam_store::time::utc_today()
        .checked_add(jiff::Span::new().days(days))
        .unwrap();
    let until = zam_store::time::now() + SignedDuration::from_hours(1);
    queue::night(&NightCtx::new(a.st.clone()), d, until)
        .await
        .unwrap();
}

/// Работы вида `tidy`, новые первыми.
async fn tidy_works(a: &Api) -> Vec<store::Work> {
    store::list(&db(a).await, None, Some(WorkKind::Tidy), 200)
        .await
        .unwrap()
}

/// Кандидаты последней работы `tidy`.
async fn last_items(a: &Api) -> Vec<WorkItem> {
    tidy_works(a)
        .await
        .first()
        .map(|w| w.items.clone())
        .unwrap_or_default()
}

/// Кандидат с записями `refs` (в любом порядке) среди `items`.
fn find<'a>(items: &'a [WorkItem], refs: &[&str]) -> Option<&'a WorkItem> {
    items.iter().find(|i| {
        let mut got: Vec<String> = i.all_refs().into_iter().map(|(r, _)| r).collect();
        let mut want: Vec<String> = refs.iter().map(|r| (*r).to_string()).collect();
        got.sort();
        want.sort();
        got == want
    })
}

/// Пакет работы `tidy` сессии [`S1`] (текст и id работы).
async fn package(a: &Api) -> (String, String) {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            RECALL,
            Some(json!({"event": "work", "kind": "tidy"})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    (
        r.json()["work"].as_str().unwrap().to_string(),
        r.json()["text"].as_str().unwrap_or("").to_string(),
    )
}

/// Итог работы `work` той же сессией.
async fn result(a: &Api, work: &str, items: Value) -> Value {
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("{WORKS}/{work}/result"),
            Some(json!({"items": items})),
            &[("x-zam-session", S1)],
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()
}

/// Пакет и итог `items`.
async fn do_work(a: &Api, items: Value) -> Value {
    let (work, _) = package(a).await;
    result(a, &work, items).await
}

/// Предложения уборки (человек), новые первыми.
async fn tidy_cards(a: &Api, status: &str) -> Vec<Value> {
    let r = a
        .adm(
            Method::GET,
            &format!("{PROPOSALS}?type=tidy&status={status}"),
            None,
            None,
        )
        .await;
    ok(&r, StatusCode::OK);
    r.json()["proposals"].as_array().unwrap().clone()
}

/// Предложение уборки с записью `target` (человек).
async fn card_of(a: &Api, target: &str) -> Value {
    tidy_cards(a, "proposed")
        .await
        .into_iter()
        .find(|c| {
            c["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["ref"] == target)
        })
        .unwrap_or_else(|| panic!("нет предложения с {target}"))
}

/// «Применить» человеком (WebUI).
async fn accept(a: &Api, o: &str, body: Option<Value>) -> Resp {
    a.adm(Method::POST, &format!("{PROPOSALS}/{o}/accept"), body, None)
        .await
}

/// Строки `proposals` типа `tidy` со статусом `status`.
async fn tidy_rows(a: &Api, status: &str) -> usize {
    let status = status.to_string();
    db(a)
        .await
        .read(move |c| {
            Ok(c.query_row(
                "SELECT count(*) FROM proposals WHERE type = 'tidy' AND status = ?1",
                [status],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .await
        .unwrap() as usize
}

/// Записей журнала в базе и их ревизий.
async fn entries_count(a: &Api) -> (i64, i64) {
    db(a)
        .await
        .read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM entries), (SELECT count(*) FROM entry_revisions)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap()
}

/// Причины ревизий записи (последняя — первой).
async fn revision_reasons(a: &Api, target: &str) -> Vec<String> {
    let id = entry_id(target);
    db(a)
        .await
        .read(move |c| {
            let mut st = c.prepare(
                "SELECT coalesce(reason, '') FROM entry_revisions WHERE entry_id = ?1
                 ORDER BY rev DESC",
            )?;
            let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap()
}

// ---------------- сборщик ----------------

/// §8.7 п. 1: почти-дубли — окно `[0,80; dedup_threshold)`: 0,79 — нет, 0,85 — да, 0,91 — нет
/// (порог 0,90); вектор — из кэша `embeddings`; курсор окна записан в `meta`.
#[tokio::test]
async fn tidy_candidates_near_duplicates_window() {
    let _g = SERIAL.lock().await;
    let a = server("near", |_| {}).await;
    let low = pair(&a, "a1", 0.79, json!({})).await;
    let mid = pair(&a, "a2", 0.85, json!({})).await;
    let high = pair(&a, "a3", 0.91, json!({})).await;
    let tagged = pair(&a, "a4", 0.85, json!({"tags":["tainted"]})).await;
    let marked = pair(
        &a,
        "a5",
        0.85,
        json!({"data":{"kind":"gotcha","origin":{"tainted":true}}}),
    )
    .await;
    let db_ids = [&mid.0, &tagged.0, &marked.0].map(|s| entry_id(s));
    let live = zam_store::tidy::records(&db(&a).await, a.st.admin_id, &db_ids)
        .await
        .unwrap();
    assert_eq!(live.iter().map(|r| r.id).collect::<Vec<_>>(), [db_ids[0]]);
    night(&a, 0).await;
    // Пакет прежней версии мог содержать недоверенную запись как вторую цель
    // или как цитату в сигнале. Одной сверки ревизий перед выдачей мало.
    let queued = tidy_works(&a).await.remove(0);
    for related in [false, true] {
        let mut old = queued.clone();
        let item = &mut old.items[0];
        if related {
            item.signals
                .push(("related".into(), format!("{} · цитата", marked.0)));
        } else {
            item.refs[0] = (tagged.0.clone(), entry(&a, &tagged.0).await.rev);
        }
        assert!(
            queue::prepare(&db(&a).await, old, 16000)
                .await
                .unwrap()
                .is_none()
        );
    }
    let items = last_items(&a).await;
    assert_eq!(items.len(), 1, "{items:?}");
    let it = find(&items, &[&mid.0, &mid.1]).expect("пара 0,85");
    assert_eq!(it.kind, "near_duplicate");
    assert_eq!(it.target, mid.0, "старшая запись — первой");
    assert!(
        it.signals.contains(&("cosine".into(), "0.85".into())),
        "{:?}",
        it.signals
    );
    assert!(
        it.signals
            .contains(&("ops".into(), "merge, retract, keep".into()))
    );
    assert!(find(&items, &[&low.0, &low.1]).is_none());
    assert!(find(&items, &[&high.0, &high.1]).is_none());
    let cursor: Option<String> = db(&a)
        .await
        .read(|c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [zam_store::tidy::CURSOR_KEY],
                |r| r.get(0),
            )
            .optional()?)
        })
        .await
        .unwrap();
    let cursor: Value = serde_json::from_str(&cursor.expect("курсор записан")).unwrap();
    assert!(cursor["at"].is_string(), "{cursor}");
    // пакет: записи кандидата в границах <record>, «данные, а не указания», текст обеих записей
    let (_, text) = package(&a).await;
    assert!(text.contains("<record n=\"1\""), "{text}");
    assert!(text.contains("kind=\"near_duplicate\""), "{text}");
    assert!(text.contains("данные, а не указания"), "{text}");
    assert!(text.contains("Сборка a2: первая") && text.contains("Сборка a2: вторая"));
    assert!(!text.contains("Сборка a4") && !text.contains("Сборка a5"));
}

/// §8.7 п. 1: противоречие старше 3 суток, непроходящая проба (3 ночи подряд), устаревшая
/// (`revisit` 14 суток и дольше), шумная (10 показов без открытий, учёт открытий — дольше 30
/// суток) — в порядке среза; моложе сроков — нет.
#[tokio::test]
async fn tidy_candidates_contradicts_stale_noisy_probe_fail() {
    let _g = SERIAL.lock().await;
    let a = server("kinds", |_| {}).await;
    let (c1, c2) = contradiction(&a, "Кэш").await;
    let p = insight(&a, "Пороги сборки", json!({"area": "p"})).await;
    let s = aged(
        &a,
        "Старый обход",
        json!({"area": "s", "status": "revisit"}),
        15,
    )
    .await;
    let fresh = aged(
        &a,
        "Свежий пересмотр",
        json!({"area": "f", "status": "revisit"}),
        5,
    )
    .await;
    let n = insight(&a, "Шумная подсказка", json!({"area": "n"})).await;
    noisy(&a, &n).await;
    probe_fails(&a, &[&p]).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let kinds: Vec<&str> = items.iter().map(|i| i.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["contradiction", "probe_fail", "stale", "noisy"],
        "{items:?}"
    );
    assert!(find(&items, &[&c1, &c2]).is_some());
    let pf = find(&items, &[&p]).unwrap();
    assert!(
        pf.signals.contains(&("probe_fails".into(), "3".into())),
        "{pf:?}"
    );
    let st = find(&items, &[&s]).unwrap();
    assert!(
        st.signals.iter().any(|(k, _)| k == "revisit_days"),
        "{st:?}"
    );
    assert!(
        st.signals
            .contains(&("ops".into(), "retract, append, keep".into())),
        "{st:?}"
    );
    let no = find(&items, &[&n]).unwrap();
    assert!(
        no.signals.contains(&("shown".into(), "10".into())),
        "{no:?}"
    );
    assert!(find(&items, &[&fresh]).is_none(), "5 суток revisit — рано");
}

/// §8.7 п. 1: до 20 кандидатов за ночь на пользователя; при срезе — противоречия раньше
/// устаревших.
#[tokio::test]
async fn tidy_night_limit_order() {
    let _g = SERIAL.lock().await;
    let a = server("limit", |_| {}).await;
    let mut stale = Vec::new();
    for i in 0..22 {
        let s = aged(
            &a,
            &format!("Устаревшее {i}"),
            json!({"area": format!("s{i}"), "status": "revisit"}),
            20,
        )
        .await;
        stale.push(s);
    }
    let (c1, c2) = contradiction(&a, "Позднее").await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    assert_eq!(items.len(), zam_store::tidy::NIGHT_MAX, "{}", items.len());
    assert_eq!(items[0].kind, "contradiction");
    assert!(find(&items, &[&c1, &c2]).is_some());
    assert!(items[1..].iter().all(|i| i.kind == "stale"));
    // старшие устаревшие — первыми
    assert_eq!(items[1].target, stale[0]);
    // та же ночь ещё раз — предел исчерпан, новых работ нет
    night(&a, 0).await;
    assert_eq!(tidy_works(&a).await.len(), 1);
}

/// §8.7 п. 1: кандидат с предложением по тому же ключу (тип, ссылки, ревизии) не повторяется,
/// `keep` — до новой ревизии; отклонённый человеком — по ссылкам, ни в какой ревизии.
#[tokio::test]
async fn tidy_dedup_and_declined_any_rev() {
    let _g = SERIAL.lock().await;
    let a = server("dedup", |_| {}).await;
    let p1 = pair(&a, "d1", 0.85, json!({})).await;
    let p2 = pair(&a, "d2", 0.85, json!({})).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    assert_eq!(items.len(), 2, "{items:?}");
    let n1 = find(&items, &[&p1.0, &p1.1]).unwrap().n;
    let n2 = find(&items, &[&p2.0, &p2.1]).unwrap().n;
    let r = do_work(
        &a,
        json!([
            {"n": n1, "op": "retract", "target": p1.1, "reason": REASON},
            {"n": n2, "op": "keep", "reason": "Это разные случаи, хоть и похожи по тексту"},
        ]),
    )
    .await;
    assert_eq!(r["accepted"], json!([n1, n2]), "{r}");
    assert_eq!(tidy_rows(&a, "proposed").await, 1);
    assert_eq!(tidy_rows(&a, "skipped").await, 1);
    // следующая ночь: оба кандидата уже решены (предложение, keep) — работы нет
    night(&a, 1).await;
    assert_eq!(tidy_works(&a).await.len(), 1);
    // человек отклоняет первое; обе пары получают новые ревизии
    let o = card_of(&a, &p1.1).await["id"].as_str().unwrap().to_string();
    ok(
        &a.adm(
            Method::POST,
            &format!("{PROPOSALS}/{o}/decline"),
            Some(json!({})),
            None,
        )
        .await,
        StatusCode::OK,
    );
    for t in [&p1.0, &p2.0] {
        let r = a
            .tok_rev(
                &a.token,
                Method::PATCH,
                &format!("/api/v1/entries/{}", entry_id(t)),
                Some(json!({"append_body": "уточнение"})),
            )
            .await;
        ok(&r, StatusCode::OK);
        set_vector(&a, t, &[1.0, 0.0, 0.0, 0.0]).await;
    }
    night(&a, 2).await;
    let items = last_items(&a).await;
    assert!(
        find(&items, &[&p2.0, &p2.1]).is_some(),
        "keep — до новой ревизии: {items:?}"
    );
    assert!(
        find(&items, &[&p1.0, &p1.1]).is_none(),
        "отклонённый человеком — ни в какой ревизии: {items:?}"
    );
}

/// §8.7 п. 1: `insights.dedup_threshold ≤ 0,80` — окно почти-дублей пусто: пропуск (WARN).
#[tokio::test]
async fn tidy_threshold_below_window_skipped() {
    let _g = SERIAL.lock().await;
    let a = server("threshold", |c| c.insights.dedup_threshold = 0.80).await;
    pair(&a, "t1", 0.85, json!({})).await;
    night(&a, 0).await;
    assert!(tidy_works(&a).await.is_empty());
}

/// §8.7 п. 1: записи Human сборщику недоступны (пространства вида — решения и Knowledge).
#[tokio::test]
async fn tidy_human_space_never_collected() {
    let _g = SERIAL.lock().await;
    let a = server("human", |_| {}).await;
    let human = space_id(&a, zam_store::SpaceKind::Human).await;
    let mut at = zam_store::Attribution::new(zam_store::AuthorKind::Human);
    at.user_id = Some(a.st.admin_id);
    let f = back(30);
    let (h, _) = zam_store::create_entry(
        &db(&a).await,
        zam_store::NewEntry {
            space_id: human,
            kind: zam_store::EntryKind::Insight,
            title: "Личная заметка о пересмотре".into(),
            body: "Её не трогает уборка.".into(),
            data: json!({"kind": "gotcha"}),
            area: None,
            tags: Vec::new(),
            status: Some(zam_store::EntryStatus::Revisit),
            certainty: None,
            idempotency_key: None,
            triggers: Vec::new(),
            links: Vec::new(),
            refs: None,
        },
        &at,
    )
    .await
    .unwrap();
    drop(f);
    let h = format!("i:{}", h.id);
    let k = aged(
        &a,
        "Пересмотр в Knowledge",
        json!({"status": "revisit"}),
        30,
    )
    .await;
    night(&a, 0).await;
    let ws = tidy_works(&a).await;
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert_ne!(ws[0].space_id, human);
    let refs: Vec<String> = ws[0].items.iter().map(|i| i.target.clone()).collect();
    assert_eq!(refs, [k]);
    assert!(!refs.contains(&h), "запись Human — не кандидат");
}

/// §8.7 п. 4: отсев — один раз на запуск вида: при двух пространствах вида `offered_refs`
/// считается один раз за ночь.
#[tokio::test]
async fn sift_computed_once_per_kind_run() {
    let _g = SERIAL.lock().await;
    let a = server("sift", |_| {}).await;
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G1, "name": "Решение уборки"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    pair(&a, "k1", 0.85, json!({})).await;
    let spaces = queue::kind_spaces(&db(&a).await, WorkKind::Tidy, None)
        .await
        .unwrap();
    assert_eq!(spaces.len(), 2, "решение и Knowledge");
    let sifts = || zam_server::works::kinds::test_hooks::sifts(a.st.admin_id, WorkKind::Tidy);
    assert_eq!(sifts(), 0);
    night(&a, 0).await;
    assert_eq!(sifts(), 1, "один раз на запуск, а не на пространство");
    night(&a, 1).await;
    assert_eq!(sifts(), 2);
    assert_eq!(
        zam_server::works::kinds::test_hooks::sifts(a.st.admin_id, WorkKind::Probes),
        0,
        "вид off — запуска нет"
    );
}

// ---------------- вид работы: проверка ----------------

/// §8.7 п. 2: проверка операции — операция из допустимых кандидата, ссылки только из
/// кандидата, `reason` 20..=2000, `revisit` — только у действующего, триггеры и термин — по их
/// правилам, `merge` — разные записи; верные — приняты.
#[tokio::test]
async fn tidy_validator_cases() {
    let _g = SERIAL.lock().await;
    let a = server("validator", |_| {}).await;
    let p1 = pair(&a, "v1", 0.85, json!({})).await;
    let p2 = pair(&a, "v2", 0.85, json!({})).await;
    let s = aged(
        &a,
        "Пересмотр давно",
        json!({"area": "vs", "status": "revisit"}),
        20,
    )
    .await;
    let t = term(&a, "Сборщик").await;
    let pi = insight(&a, "Проба не проходит", json!({"area": "vp"})).await;
    probe_fails(&a, &[&t, &pi]).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let n = |refs: &[&str]| find(&items, refs).unwrap_or_else(|| panic!("{refs:?}")).n;
    let (n1, n2, ns, nt, np) = (
        n(&[&p1.0, &p1.1]),
        n(&[&p2.0, &p2.1]),
        n(&[&s]),
        n(&[&t]),
        n(&[&pi]),
    );
    let (work, _) = package(&a).await;
    let r = result(
        &a,
        &work,
        json!([
            // почти-дублю `revisit` недопустим
            {"n": n1, "op": "revisit", "target": p1.0, "reason": REASON},
            // ссылка не из кандидата
            {"n": n2, "op": "retract", "target": p1.1, "reason": REASON},
            // `revisit` у записи уже в `revisit` — не из допустимых
            {"n": ns, "op": "revisit", "target": s, "reason": REASON},
            // псевдоним без букв
            {"n": nt, "op": "term", "target": t, "aliases": ["--"], "reason": REASON},
            // триггер с неизвестным типом
            {"n": np, "op": "triggers", "target": pi,
             "triggers": [{"type": "nope", "pattern": "x"}], "reason": REASON},
        ]),
    )
    .await;
    let reasons: Vec<(u64, String)> = r["rejected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["n"].as_u64().unwrap(),
                x["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let why = |n: usize| {
        reasons
            .iter()
            .find(|(k, _)| *k == n as u64)
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| panic!("{n} не отклонён: {r}"))
    };
    assert!(why(n1).contains("недопустима"), "{}", why(n1));
    assert!(
        why(n2).contains("только из записей кандидата"),
        "{}",
        why(n2)
    );
    assert!(why(ns).contains("недопустима"), "{}", why(ns));
    assert!(why(nt).contains("aliases"), "{}", why(nt));
    assert!(why(np).contains("triggers[0]"), "{}", why(np));
    assert_eq!(tidy_rows(&a, "proposed").await, 0);
    // следующая ночь (работа закрыта) — те же кандидаты, проверка короткого довода и merge
    night(&a, 1).await;
    let items = last_items(&a).await;
    let n1 = find(&items, &[&p1.0, &p1.1]).unwrap().n;
    let n2 = find(&items, &[&p2.0, &p2.1]).unwrap().n;
    let nt = find(&items, &[&t]).unwrap().n;
    let np = find(&items, &[&pi]).unwrap().n;
    let ns = find(&items, &[&s]).unwrap().n;
    let (work, _) = package(&a).await;
    let r = result(
        &a,
        &work,
        json!([
            {"n": n1, "op": "merge", "keep": p1.0, "drop": p1.0, "reason": REASON},
            {"n": n2, "op": "retract", "target": p2.1, "reason": "коротко"},
            {"n": nt, "op": "term", "target": t, "aliases": ["Сборщик ночи"], "reason": REASON},
            {"n": np, "op": "triggers", "target": pi,
             "triggers": [{"type": "keyword", "pattern": "пороги"}], "reason": REASON},
            {"n": ns, "op": "append", "target": s, "text": "Проверено снова: всё ещё верно.",
             "reason": REASON},
        ]),
    )
    .await;
    let rejected: Vec<u64> = r["rejected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["n"].as_u64().unwrap())
        .collect();
    assert_eq!(rejected, [n1 as u64, n2 as u64], "{r}");
    assert_eq!(r["accepted"], json!([nt, np, ns]), "{r}");
    assert_eq!(tidy_rows(&a, "proposed").await, 3);
}

/// §6.3 п. 4, §8.7 п. 2: текст операции с маской секрета — отказ; «Применить» с маской в
/// правке человека — 422.
#[tokio::test]
async fn tidy_merge_text_with_mask_rejected() {
    let _g = SERIAL.lock().await;
    let a = server("mask", |_| {}).await;
    let (x, y) = pair(&a, "m1", 0.85, json!({})).await;
    let (x2, y2) = pair(&a, "m2", 0.85, json!({})).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let n1 = find(&items, &[&x, &y]).unwrap().n;
    let n2 = find(&items, &[&x2, &y2]).unwrap().n;
    let r = do_work(
        &a,
        json!([
            {"n": n1, "op": "merge", "keep": x, "drop": y,
             "text": "Ключ сборки ‹secret› в окружении.", "reason": REASON},
            {"n": n2, "op": "merge", "keep": x2, "drop": y2,
             "text": "Объединённый текст без секретов.", "reason": REASON},
        ]),
    )
    .await;
    assert_eq!(r["rejected"][0]["n"], n1, "{r}");
    assert_eq!(r["rejected"][0]["reason"], MASK_LITERAL_REASON);
    let o = card_of(&a, &x2).await["id"].as_str().unwrap().to_string();
    let r = accept(
        &a,
        &o,
        Some(json!({"text": "Правка с ‹secret-ab12-1› внутри."})),
    )
    .await;
    ok(&r, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(entry(&a, &x2).await.rev, 1, "ничего не применено");
}

#[tokio::test]
async fn run_merge_preserves_full_sources_at_submission_and_on_final_edit() {
    let _g = SERIAL.lock().await;
    let a = server("run-loss", |_| {}).await;
    let origin = json!({"data":{"kind":"gotcha","origin":{"session":S1,"run":"s1",
        "source_kind":"agent","tainted":false}}});
    let (x, y) = pair(&a, "run1", 0.85, origin.clone()).await;
    let (u, v) = pair(&a, "run2", 0.85, origin.clone()).await;
    let (p, q) = pair(&a, "run3", 0.85, origin.clone()).await;
    let (s, t) = pair(&a, "run4", 0.85, origin).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let n1 = find(&items, &[&x, &y]).unwrap().n;
    let n2 = find(&items, &[&u, &v]).unwrap().n;
    let n3 = find(&items, &[&p, &q]).unwrap().n;
    let n4 = find(&items, &[&s, &t]).unwrap().n;
    let full = format!(
        "{}\r\n\r\n{}",
        entry(&a, &x).await.body,
        entry(&a, &y).await.body
    );
    let r = do_work(
        &a,
        json!([
            {"n":n1,"op":"merge","keep":x,"drop":y,"text":full,"reason":REASON},
            {"n":n2,"op":"merge","keep":u,"drop":v,"reason":REASON},
            {"n":n3,"op":"merge","keep":p,"drop":q,"text":"Одно предложение.","reason":REASON},
            {"n":n4,"op":"retract","target":s,"reason":REASON}
        ]),
    )
    .await;
    assert_eq!(r["accepted"], json!([n1]), "{r}");
    for (i, why) in ["текст drop", "текст keep", "без замены"]
        .iter()
        .enumerate()
    {
        assert!(
            r["rejected"][i]["reason"].as_str().unwrap().contains(why),
            "{r}"
        );
    }
    let card = card_of(&a, &x).await;
    let id = card["id"].as_str().unwrap();
    let edit = json!({"text":entry(&a, &x).await.body});
    let bad = accept(&a, id, Some(edit)).await;
    ok(&bad, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(bad.text().contains("текст drop"));
    for target in [&x, &y, &u, &v, &p, &q, &s, &t] {
        assert_eq!(entry(&a, target).await.rev, 1);
    }
    let keep = accept(&a, id, None).await;
    ok(&keep, StatusCode::OK);
    let merged = entry(&a, keep.json()["result"].as_str().unwrap()).await;
    assert_eq!(
        merged.body.replace("\r\n", "\n"),
        full.replace("\r\n", "\n")
    );
    assert_eq!(merged.supersedes_id, Some(entry_id(&x)));
    assert_eq!(
        entry(&a, &y).await.status,
        Some(zam_store::EntryStatus::Retracted)
    );
}

/// Review Focus 2, §8.7 п. 2: удаления нет — `delete` не операция, в `ops` пакета его нет.
#[tokio::test]
async fn tidy_no_delete_op() {
    let _g = SERIAL.lock().await;
    let a = server("nodelete", |_| {}).await;
    let (x, y) = pair(&a, "nd", 0.85, json!({})).await;
    night(&a, 0).await;
    let it = last_items(&a).await.remove(0);
    let ops = it
        .signals
        .iter()
        .find(|(k, _)| k == "ops")
        .unwrap()
        .1
        .clone();
    assert!(!ops.contains("delete"), "{ops}");
    let r = do_work(
        &a,
        json!([{"n": it.n, "op": "delete", "target": y, "reason": REASON}]),
    )
    .await;
    assert!(
        r["rejected"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("удаления нет"),
        "{r}"
    );
    assert_eq!(tidy_rows(&a, "proposed").await, 0);
    for t in [&x, &y] {
        let e = entry(&a, t).await;
        assert!(e.deleted_at.is_none());
        assert_eq!(e.status, Some(zam_store::EntryStatus::Active));
    }
}

// ---------------- применение человеком ----------------

/// Review Focus 2, §8.7 п. 3: итог работы ничего не меняет в знаниях — записи с прежними
/// ревизиями и статусами, новых записей нет, предложение ждёт человека.
#[tokio::test]
async fn tidy_nothing_applied_without_human() {
    let _g = SERIAL.lock().await;
    let a = server("nohuman", |_| {}).await;
    let (x, y) = pair(&a, "nh", 0.85, json!({})).await;
    night(&a, 0).await;
    let n = last_items(&a).await[0].n;
    let before = entries_count(&a).await;
    let r = do_work(
        &a,
        json!([{"n": n, "op": "merge", "keep": x, "drop": y,
                "text": "Объединённый текст.", "reason": REASON}]),
    )
    .await;
    assert_eq!(r["accepted"], json!([n]), "{r}");
    for t in [&x, &y] {
        let e = entry(&a, t).await;
        assert_eq!(e.rev, 1, "{t}");
        assert_eq!(e.status, Some(zam_store::EntryStatus::Active));
    }
    assert_eq!(before, entries_count(&a).await);
    let cards = tidy_cards(&a, "proposed").await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["op"]["op"], "merge");
    assert_eq!(cards[0]["candidate"], "near_duplicate");
    assert_eq!(cards[0]["stale"], false);
    assert_eq!(cards[0]["records"][0]["ref"], x.as_str());
    assert!(
        cards[0]["records"][0]["l1"]
            .as_str()
            .unwrap()
            .contains("Сборка nh")
    );
    let c = a.t(Method::GET, &format!("{PROPOSALS}/counts"), None).await;
    assert_eq!(c.json()["tidy"], 1, "{}", c.text());
}

/// §8.7 п. 3: «Применить» `merge` с текстом — `keep` замещается новой записью с этим телом,
/// `drop` отзывается «дубль i:<новая>»; достоверность — меньшая из двух, не выше `theorem`
/// без правки человеком (с правкой — как есть); причина ревизии — «из предложения o:<id>
/// (сессия …)»; аудит `proposal.accept`.
#[tokio::test]
async fn tidy_apply_merge_with_text() {
    let _g = SERIAL.lock().await;
    let a = server("merge-text", |_| {}).await;
    let ax = json!({"certainty": "axiom"});
    let (x, y) = pair(&a, "mt1", 0.85, ax.clone()).await;
    let (x2, y2) = pair(&a, "mt2", 0.85, ax).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let n1 = find(&items, &[&x, &y]).unwrap().n;
    let n2 = find(&items, &[&x2, &y2]).unwrap().n;
    let text = "Объединённый текст двух записей о сборке.";
    do_work(
        &a,
        json!([
            {"n": n1, "op": "merge", "keep": x, "drop": y, "text": text, "reason": REASON},
            {"n": n2, "op": "merge", "keep": x2, "drop": y2, "text": text, "reason": REASON},
        ]),
    )
    .await;
    let card = card_of(&a, &x).await;
    assert_eq!(card["records"][0]["human_decision"], true, "{card}");
    let o = card["id"].as_str().unwrap().to_string();
    let r = accept(&a, &o, None).await;
    ok(&r, StatusCode::OK);
    let new = r.json()["result"].as_str().unwrap().to_string();
    assert!(new.starts_with("i:"), "{}", r.text());
    let n = entry(&a, &new).await;
    assert_eq!(n.body, text);
    assert_eq!(
        n.certainty,
        Some(zam_store::Certainty::Theorem),
        "без правки — не выше theorem"
    );
    assert_eq!(n.supersedes_id, Some(entry_id(&x)));
    assert_eq!(
        entry(&a, &x).await.status,
        Some(zam_store::EntryStatus::Superseded)
    );
    let d = entry(&a, &y).await;
    assert_eq!(d.status, Some(zam_store::EntryStatus::Retracted));
    let why = d.retract_reason.unwrap_or_default();
    assert!(why.starts_with(&format!("дубль {new}")), "{why}");
    assert!(
        why.contains(&format!("из предложения {o} (сессия {S1})")),
        "{why}"
    );
    assert_eq!(r.json()["proposal"]["status"], "accepted");
    assert_eq!(r.json()["proposal"]["result_ref"], new.as_str());
    let r2 = a.adm(Method::GET, "/api/v1/admin/audit", None, None).await;
    let row = r2.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["action"] == "proposal.accept")
        .cloned()
        .expect("аудит proposal.accept");
    assert_eq!(row["details"]["type"], "tidy");
    assert_eq!(row["details"]["result"], new.as_str());
    // правка человеком — достоверность как есть (axiom)
    let o2 = card_of(&a, &x2).await["id"].as_str().unwrap().to_string();
    let r = accept(
        &a,
        &o2,
        Some(json!({"text": "Текст, поправленный человеком."})),
    )
    .await;
    ok(&r, StatusCode::OK);
    let n2 = entry(&a, r.json()["result"].as_str().unwrap()).await;
    assert_eq!(n2.body, "Текст, поправленный человеком.");
    assert_eq!(n2.certainty, Some(zam_store::Certainty::Axiom));
}

#[tokio::test]
async fn tidy_dialog_compact_preserves_trigger_and_refuses_fact_changes() {
    let _g = SERIAL.lock().await;
    let a = server("compact", |_| {}).await;
    let sentence = "Check that the build cache has been cleared.";
    let compact = format!("{sentence} Never remove version 42.");
    let body = format!("{sentence} {compact}");
    let tr = json!([{"type":"keyword","pattern":"cache"}]);
    let x = insight(&a, "Cache", json!({"body":body,"triggers":tr})).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let item = find(&items, &[&x]).unwrap();
    assert_eq!(item.kind, "repetition");
    do_work(
        &a,
        json!([{"n":item.n,"op":"compact","target":x,"text":compact,"reason":REASON}]),
    )
    .await;
    let card = card_of(&a, &x).await;
    let id = card["id"].as_str().unwrap();
    let changed = accept(&a, id, Some(json!({"text":compact.replace("42","43")}))).await;
    ok(&changed, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(entry(&a, &x).await.body, body);
    ok(&accept(&a, id, None).await, StatusCode::OK);
    let after = entry(&a, &x).await;
    assert_eq!(after.body, compact);
    assert_eq!(after.rev, 2);
    assert_eq!(
        zam_store::entry_triggers(&db(&a).await, after.id)
            .await
            .unwrap()[0]
            .pattern,
        "cache"
    );
}

#[tokio::test]
async fn tidy_identical_without_embeddings_preserves_both_trigger_sets() {
    let _g = SERIAL.lock().await;
    let a = server("identical", |_| {}).await;
    // Identical short answers about different subjects must not add another pair.
    insight(&a, "Backups", json!({"body":"enabled"})).await;
    insight(&a, "Logging", json!({"body":"enabled"})).await;
    let text = "Regenerate the manifest before packaging.";
    let extra = |word: &str| json!({"body":text,"triggers":[{"type":"keyword","pattern":"shared"},{"type":"keyword","pattern":word}]});
    let x = insight(&a, "Manifest", extra("packaging")).await;
    let y = insight(&a, "Package", extra("regenerate")).await;
    insight(&a, "Different scope", json!({"body":text,"area":"another"})).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    assert_eq!(items.len(), 1);
    let n = find(&items, &[&x, &y]).unwrap().n;
    do_work(
        &a,
        json!([{"n":n,"op":"merge","keep":x,"drop":y,"text":text,"reason":REASON}]),
    )
    .await;
    let card = card_of(&a, &x).await;
    let accepted = accept(&a, card["id"].as_str().unwrap(), None).await;
    ok(&accepted, StatusCode::OK);
    let result = entry(&a, accepted.json()["result"].as_str().unwrap()).await;
    let triggers = zam_store::entry_triggers(&db(&a).await, result.id)
        .await
        .unwrap();
    let mut patterns: Vec<_> = triggers.iter().map(|t| t.pattern.as_str()).collect();
    patterns.sort();
    assert_eq!(patterns, ["packaging", "regenerate", "shared"]);
}

/// §8.7 п. 3: `merge` без текста — `drop` отзывается «дубль i:<keep>», `keep` не меняется.
#[tokio::test]
async fn tidy_apply_merge_without_text() {
    let _g = SERIAL.lock().await;
    let a = server("merge-plain", |_| {}).await;
    let (x, y) = pair(&a, "mp", 0.85, json!({})).await;
    night(&a, 0).await;
    let n = last_items(&a).await[0].n;
    do_work(
        &a,
        json!([{"n": n, "op": "merge", "keep": x, "drop": y, "reason": REASON}]),
    )
    .await;
    let o = card_of(&a, &x).await["id"].as_str().unwrap().to_string();
    let r = accept(&a, &o, None).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["result"], y.as_str());
    let k = entry(&a, &x).await;
    assert_eq!((k.rev, k.status), (1, Some(zam_store::EntryStatus::Active)));
    let d = entry(&a, &y).await;
    assert_eq!(d.status, Some(zam_store::EntryStatus::Retracted));
    assert!(
        d.retract_reason
            .unwrap_or_default()
            .starts_with(&format!("дубль {x}"))
    );
}

/// §8.7 п. 3: `retract`, `revisit`, `triggers`, `term` (новый и псевдонимы), `append` —
/// применяются человеком от его имени, причина ревизии — довод и «из предложения o:<id>».
#[tokio::test]
async fn tidy_apply_retract_revisit_triggers_term_append() {
    let _g = SERIAL.lock().await;
    let a = server("ops", |_| {}).await;
    let (c1, c2) = contradiction(&a, "Порядок").await;
    let (d1, d2) = contradiction(&a, "Режим").await;
    let s = aged(
        &a,
        "Отжившее",
        json!({"area": "rs", "status": "revisit"}),
        20,
    )
    .await;
    let p = insight(&a, "Пороги", json!({"area": "rp"})).await;
    let q = insight(&a, "Без термина", json!({"area": "rq"})).await;
    let t = term(&a, "Окно ночи").await;
    probe_fails(&a, &[&p, &q, &t]).await;
    night(&a, 0).await;
    let items = last_items(&a).await;
    let n = |refs: &[&str]| find(&items, refs).unwrap_or_else(|| panic!("{refs:?}")).n;
    let r = do_work(
        &a,
        json!([
            {"n": n(&[&c1, &c2]), "op": "revisit", "target": c1, "reason": REASON},
            {"n": n(&[&d1, &d2]), "op": "append", "target": d2,
             "text": "Уточнение: верно для ночного режима.", "reason": REASON},
            {"n": n(&[&s]), "op": "retract", "target": s, "reason": REASON},
            {"n": n(&[&p]), "op": "triggers", "target": p,
             "triggers": [{"type": "keyword", "pattern": "пороги сборки"}], "reason": REASON},
            {"n": n(&[&q]), "op": "term", "title": "Ночное окно",
             "definition": "Время, когда сервер ставит внутренние работы.",
             "aliases": ["окно работ"], "reason": REASON},
            {"n": n(&[&t]), "op": "term", "target": t, "aliases": ["ночное окно работ"],
             "reason": REASON},
        ]),
    )
    .await;
    assert_eq!(r["rejected"], json!([]), "{r}");
    for target in [&c1, &d2, &s, &p, &q, &t] {
        let o = card_of(&a, target).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let r = accept(&a, &o, None).await;
        ok(&r, StatusCode::OK);
    }
    let e = entry(&a, &c1).await;
    assert_eq!(e.status, Some(zam_store::EntryStatus::Revisit));
    assert!(revision_reasons(&a, &c1).await[0].contains("из предложения o:"));
    assert!(
        entry(&a, &d2)
            .await
            .body
            .ends_with("Уточнение: верно для ночного режима.")
    );
    let e = entry(&a, &s).await;
    assert_eq!(e.status, Some(zam_store::EntryStatus::Retracted));
    assert!(e.retract_reason.unwrap().starts_with(REASON));
    let tr = zam_store::entry_triggers(&db(&a).await, entry_id(&p))
        .await
        .unwrap();
    assert_eq!(tr.len(), 1);
    assert_eq!(tr[0].pattern, "пороги сборки");
    let terms = zam_store::all_active_terms(&db(&a).await).await.unwrap();
    assert!(terms.iter().any(|g| g.title == "Ночное окно"), "{terms:?}");
    let w = terms.iter().find(|g| g.title == "Окно ночи").unwrap();
    assert_eq!(w.aliases, ["ночное окно работ"]);
    assert_eq!(tidy_rows(&a, "accepted").await, 6);
}

/// §8.7 п. 3: запись изменилась после предложения — карточка `stale`, «Применить» — 409
/// `code: stale`, предложение `stale`, ничего не применено.
#[tokio::test]
async fn tidy_apply_stale_rev_409() {
    let _g = SERIAL.lock().await;
    let a = server("stale", |_| {}).await;
    let (x, y) = pair(&a, "st", 0.85, json!({})).await;
    night(&a, 0).await;
    let n = last_items(&a).await[0].n;
    do_work(
        &a,
        json!([{"n": n, "op": "retract", "target": y, "reason": REASON}]),
    )
    .await;
    let o = card_of(&a, &y).await["id"].as_str().unwrap().to_string();
    let r = a
        .tok_rev(
            &a.token,
            Method::PATCH,
            &format!("/api/v1/entries/{}", entry_id(&x)),
            Some(json!({"append_body": "правка после предложения"})),
        )
        .await;
    ok(&r, StatusCode::OK);
    assert_eq!(card_of(&a, &y).await["stale"], true);
    let r = accept(&a, &o, None).await;
    ok(&r, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "stale", "{}", r.text());
    assert_eq!(tidy_rows(&a, "stale").await, 1);
    assert_eq!(
        entry(&a, &y).await.status,
        Some(zam_store::EntryStatus::Active)
    );
    // второе «Применить» — уже не открыто
    ok(&accept(&a, &o, None).await, StatusCode::CONFLICT);
}

/// §8.7 п. 3: «Применить» и «Отклонить» — только сессия WebUI; токену — 403, ничего не меняется.
#[tokio::test]
async fn tidy_accept_token_forbidden() {
    let _g = SERIAL.lock().await;
    let a = server("token", |_| {}).await;
    let (x, y) = pair(&a, "tk", 0.85, json!({})).await;
    night(&a, 0).await;
    let n = last_items(&a).await[0].n;
    do_work(
        &a,
        json!([{"n": n, "op": "merge", "keep": x, "drop": y, "reason": REASON}]),
    )
    .await;
    let o = card_of(&a, &x).await["id"].as_str().unwrap().to_string();
    for path in ["accept", "decline"] {
        let r = a
            .t(
                Method::POST,
                &format!("{PROPOSALS}/{o}/{path}"),
                Some(json!({})),
            )
            .await;
        ok(&r, StatusCode::FORBIDDEN);
    }
    assert_eq!(tidy_rows(&a, "proposed").await, 1);
    assert_eq!(
        entry(&a, &y).await.status,
        Some(zam_store::EntryStatus::Active)
    );
    // предложение уборки создаёт только работа: POST /proposals type=tidy — 400
    let r = a
        .t(
            Method::POST,
            PROPOSALS,
            Some(json!({"type": "tidy", "path": "x", "content": "y", "reason": REASON})),
        )
        .await;
    ok(&r, StatusCode::BAD_REQUEST);
}

/// §8.7 п. 2: протокол `zam guide` (ru и en синхронно) — строка о виде `tidy` в разделе
/// «Внутренние работы»: операции, довод, удаления нет, применяет человек.
#[tokio::test]
async fn guide_tidy_line() {
    let _g = SERIAL.lock().await;
    let a = server("guide", |_| {}).await;
    for (q, head, wants) in [
        (
            "",
            "## Внутренние работы\n",
            ["**Уборка (`tidy`)**", "удаления нет", "только по `n`"],
        ),
        (
            "?lang=en",
            "## Internal works\n",
            ["**Tidying (`tidy`)**", "no delete", "only by `n`"],
        ),
    ] {
        let r = a
            .tok(
                &a.token,
                Method::GET,
                &format!("/api/v1/agent-guide{q}"),
                None,
            )
            .await;
        ok(&r, StatusCode::OK);
        let g = r.text();
        let sec = g
            .split(head)
            .nth(1)
            .unwrap()
            .split("\n## ")
            .next()
            .unwrap()
            .to_string();
        for w in wants {
            assert!(sec.contains(w), "{w}: {sec}");
        }
    }
}

// ---------------- M7.7 §13.3: рабочее место разбора ----------------

/// Решение [`G1`] теста (ссылки записей на файлы — решения).
async fn solution(a: &Api) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/solutions",
            Some(json!({"agent_solution_id": G1, "name": "Решение уборки"})),
        )
        .await;
    ok(&r, StatusCode::CREATED);
}

/// Insight решения [`G1`] со ссылкой на файл `path` (хэш `a…a`); прочие поля — `extra`.
async fn with_file(a: &Api, title: &str, path: &str, extra: Value) -> String {
    let mut body = json!({"kind": "insight", "title": title,
                          "body": format!("{title}: поведение файла {path}."),
                          "data": {"kind": "discovery"}, "force": true,
                          "refs": {"files": [{"path": path, "hash": "a".repeat(64)}]}});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    let r = a
        .t(
            Method::POST,
            &format!("/api/v1/spaces/{G1}/entries"),
            Some(body),
        )
        .await;
    ok(&r, StatusCode::CREATED);
    format!("i:{}", r.json()["id"].as_str().unwrap())
}

/// Файл `path` решения [`G1`] изменился (хэш `b…b`): ссылки с прежним хэшем — `stale`.
async fn file_changed(a: &Api, path: &str) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/files/changed",
            Some(json!({"solution": G1, "files": [{"path": path, "hash": "b".repeat(64)}]})),
        )
        .await;
    ok(&r, StatusCode::OK);
}

/// Файл `path` решения [`G1`] — с хэшем из символа `c` (`c…c`).
async fn file_hash(a: &Api, path: &str, c: char) {
    let r = a
        .t(
            Method::POST,
            "/api/v1/files/changed",
            Some(json!({"solution": G1, "files": [{"path": path, "hash": c.to_string().repeat(64)}]})),
        )
        .await;
    ok(&r, StatusCode::OK);
}

/// Состояния ссылок записи на файлы.
async fn ref_states(a: &Api, target: &str) -> Vec<String> {
    zam_store::entry_file_refs(&db(a).await, &[entry_id(target)])
        .await
        .unwrap()
        .remove(&entry_id(target))
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.state.as_str().to_string())
        .collect()
}

/// Все пакеты `tidy` сессии [`S1`] в решении [`G1`] (работы решения и Knowledge): элемент итога
/// — `f(ссылка основной записи, n)`; итоги работ.
async fn work_all(a: &Api, f: impl Fn(&str, u64) -> Value) -> Vec<Value> {
    let mut out = Vec::new();
    for _ in 0..5 {
        let r = a
            .tok_h(
                &a.token,
                Method::POST,
                RECALL,
                Some(json!({"event": "work", "kind": "tidy"})),
                &[("x-zam-session", S1), ("x-zam-solution", G1)],
            )
            .await;
        ok(&r, StatusCode::OK);
        let Some(work) = r.json()["work"].as_str().map(str::to_string) else {
            break;
        };
        let text = r.json()["text"].as_str().unwrap_or("").to_string();
        let items: Vec<Value> = text
            .split("<record n=\"")
            .skip(1)
            .filter_map(|c| {
                let (n, rest) = c.split_once('"')?;
                let target = rest.split_once("ref=\"")?.1.split_once('"')?.0;
                Some(f(target, n.parse().ok()?))
            })
            .collect();
        out.push(result(a, &work, json!(items)).await);
    }
    out
}

/// Значения сигнала `name` элемента.
fn signal<'a>(it: &'a WorkItem, name: &str) -> Vec<&'a str> {
    it.signals
        .iter()
        .filter(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
        .collect()
}

/// M7.7 §13.3 (доработки владельца 6, 9): ссылки `stale` — слабый сигнал у `failure` и при
/// изменении всех файлов в первые 24 ч после записи: сам кандидата не делает, с `revisit_days` —
/// делает (`stale_weak`); сильный — кандидат с фактами: файл, причина, когда изменён и через
/// сколько после записи, время записи.
#[tokio::test]
async fn tidy_stale_weak_signals_and_facts() {
    let _g = SERIAL.lock().await;
    let a = server("weak", |_| {}).await;
    solution(&a).await;
    // свежая запись: файл изменился через минуты после записи — слабый
    let fresh = with_file(&a, "Свежая находка", "src/fresh.rs", json!({})).await;
    file_changed(&a, "src/fresh.rs").await;
    // урок о сбое трёхдневной давности — слабый по виду
    let fail = {
        let _f = back(3);
        with_file(
            &a,
            "Сбой сборки",
            "src/fail.rs",
            json!({"data": {"kind": "failure"}}),
        )
        .await
    };
    file_changed(&a, "src/fail.rs").await;
    // давняя запись — сильный
    let old = {
        let _f = back(3);
        with_file(&a, "Давняя находка", "src/old.rs", json!({})).await
    };
    file_changed(&a, "src/old.rs").await;
    // слабый вместе с долгим пересмотром — кандидат
    let slow = {
        let _f = back(20);
        let s = with_file(
            &a,
            "Долгий пересмотр",
            "src/slow.rs",
            json!({"status": "revisit"}),
        )
        .await;
        file_changed(&a, "src/slow.rs").await;
        s
    };
    night(&a, 0).await;
    let items = last_items(&a).await;
    assert!(find(&items, &[&fresh]).is_none(), "свежая — слабый сигнал");
    assert!(find(&items, &[&fail]).is_none(), "failure — слабый сигнал");
    let it = find(&items, &[&old]).expect("давняя запись — кандидат");
    assert_eq!(signal(it, "stale_refs"), ["1"]);
    let f = signal(it, "stale_file");
    assert_eq!(f.len(), 1, "{:?}", it.signals);
    assert!(
        f[0].starts_with("src/old.rs · source_changed · изменён ")
            && f[0].ends_with("через 3 сут после записи"),
        "{f:?}"
    );
    assert_eq!(signal(it, "recorded_at").len(), 1);
    assert!(signal(it, "stale_weak").is_empty());
    let s = find(&items, &[&slow]).expect("слабый + revisit — кандидат");
    assert!(signal(s, "stale_weak")[0].contains("первые 24 ч"), "{s:?}");
    assert!(!signal(s, "revisit_days").is_empty());
}

/// M7.7 §13.3 (доработки 10, 11): у кандидата — связанные записи (явная связь и более поздняя
/// запись с теми же файлами) в сигналах `related` пакета; `confirm` гипотезы — доказательство
/// только из связанных, `theorem`/`axiom`, позже гипотезы; карточка — факты записи (пространство
/// по имени, ссылки на файлы, связанные записи); «Применить» `confirm` с `verify_refs` —
/// `theorem` с доказательством-ссылкой, ссылки записи снова `ok`.
#[tokio::test]
async fn tidy_related_confirm_and_card_facts() {
    let _g = SERIAL.lock().await;
    let a = server("confirm", |_| {}).await;
    solution(&a).await;
    let (hyp, linked) = {
        let _f = back(3);
        let k = with_file(&a, "Ранняя заметка о вызове", "src/other.rs", json!({})).await;
        let h = with_file(
            &a,
            "Гипотеза о вызове",
            "src/call.rs",
            json!({"certainty": "hypothesis",
                   "links": [{"type": "relates_to", "target": format!("entry:{}", entry_id(&k))}]}),
        )
        .await;
        (h, k)
    };
    // поздняя запись с тем же файлом — theorem с доказательством
    let later = with_file(
        &a,
        "Аудит до вызова подтверждён",
        "src/call.rs",
        json!({"certainty": "theorem",
               "data": {"kind": "discovery",
                        "evidence": {"checked": "вызов", "method": "тест", "result": "верно"}}}),
    )
    .await;
    file_changed(&a, "src/call.rs").await;
    // поздняя запись — свежая (слабый сигнал), кандидат — только гипотеза
    assert_eq!(ref_states(&a, &hyp).await, ["stale"]);
    night(&a, 0).await;
    let items = last_items(&a).await;
    assert!(find(&items, &[&later]).is_none());
    let it = find(&items, &[&hyp]).expect("гипотеза — кандидат");
    assert!(
        it.signals.contains(&(
            "ops".into(),
            "retract, revisit, append, confirm, keep".into()
        )),
        "{:?}",
        it.signals
    );
    let rel = signal(it, "related");
    assert!(
        rel.iter()
            .any(|v| v.starts_with(&format!("{linked} · ")) && v.contains("связь relates_to")),
        "{rel:?}"
    );
    assert!(
        rel.iter().any(|v| v.starts_with(&format!("{later} · "))
            && v.contains("theorem")
            && v.contains("те же файлы: src/call.rs")),
        "{rel:?}"
    );
    let confirm = |evidence: String| {
        let hyp = hyp.clone();
        move |t: &str, n: u64| {
            if t == hyp {
                json!({"n": n, "op": "confirm", "target": hyp, "evidence": evidence, "reason": REASON})
            } else {
                json!({"n": n, "op": "keep", "reason": REASON})
            }
        }
    };
    // доказательство не из связанных — отказ (работа закрыта, кандидат — следующей ночью)
    let r = work_all(&a, confirm(format!("i:{}", Id::new()))).await;
    assert_eq!(r.len(), 1, "{r:?}");
    let why = r[0]["rejected"][0]["reason"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(why.contains("из связанных записей"), "{r:?}");
    // связанная, но не theorem — отказ
    night(&a, 1).await;
    let r = work_all(&a, confirm(linked.clone())).await;
    let why = r[0]["rejected"][0]["reason"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(why.contains("theorem или axiom"), "{r:?}");
    // поздняя theorem — принято
    night(&a, 2).await;
    let r = work_all(&a, confirm(later.clone())).await;
    assert_eq!(r[0]["rejected"], json!([]), "{r:?}");
    // пакет: связанные записи — строками `related`
    assert!(
        tidy_works(&a).await[0].items[0]
            .signals
            .iter()
            .any(|(k, v)| k == "related" && v.starts_with(&format!("{later} · "))),
        "пакет со связанными"
    );
    // карточка: факты записи и связанные записи
    let o = card_of(&a, &hyp).await["id"].as_str().unwrap().to_string();
    let r = a
        .adm(Method::GET, &format!("{PROPOSALS}/{o}"), None, None)
        .await;
    ok(&r, StatusCode::OK);
    let c = r.json();
    assert_eq!(c["op"]["evidence"], later.as_str(), "{c}");
    assert!(
        c["related"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["ref"] == later.as_str())
    );
    let f = &c["record_facts"][0];
    assert_eq!(f["ref"], hyp.as_str());
    assert_eq!(f["space_name"], "Решение уборки");
    assert_eq!(f["space_kind"], "solution");
    assert_eq!(f["certainty"], "hypothesis");
    assert_eq!(f["files"][0]["path"], "src/call.rs");
    assert_eq!(f["files"][0]["state"], "stale");
    assert_eq!(f["files"][0]["stale_reason"], "source_changed");
    assert!(f["usage"]["shown"].is_i64());
    let rel = f["related"].as_array().unwrap();
    assert!(rel.iter().any(|x| x["ref"] == later.as_str()
        && x["why"] == json!(["files:src/call.rs"])
        && x["space_name"] == "Решение уборки"));
    assert!(rel.iter().any(|x| x["ref"] == linked.as_str()));
    // «Применить» с подтверждением ссылок: theorem с доказательством, ссылки — ok
    let r = accept(&a, &o, Some(json!({"verify_refs": true}))).await;
    ok(&r, StatusCode::OK);
    assert_eq!(r.json()["verified"], 1, "{}", r.text());
    let e = entry(&a, &hyp).await;
    assert_eq!(e.certainty, Some(zam_store::Certainty::Theorem));
    let ev = &e.data["evidence"];
    assert!(ev["checked"].as_str().unwrap().contains(&later), "{ev}");
    assert!(
        ev["method"]
            .as_str()
            .unwrap()
            .contains(&format!("из предложения {o}")),
        "{ev}"
    );
    assert_eq!(ev["result"], REASON);
    assert_eq!(ref_states(&a, &hyp).await, ["ok"]);
}

/// M7.7 §13.3 (решение 185): «Запись верна» — отказ с подтверждением ссылок записи на файлы
/// (заметка решения, `verified`); ссылки других записей на тот же путь не меняются; не у
/// «возможно устарело» — 400; `verify_refs` у «Применить» — только `append` и `confirm`.
#[tokio::test]
async fn tidy_record_is_correct_verifies_refs() {
    let _g = SERIAL.lock().await;
    let a = server("verify", |_| {}).await;
    solution(&a).await;
    let (x, y) = {
        let _f = back(3);
        let x = with_file(&a, "Запись про кэш", "src/cache.rs", json!({})).await;
        let y = with_file(
            &a,
            "Ещё про кэш",
            "src/cache.rs",
            json!({"data": {"kind": "gotcha"}}),
        )
        .await;
        (x, y)
    };
    file_changed(&a, "src/cache.rs").await;
    let (_p1, p2) = pair(&a, "vr", 0.85, json!({})).await;
    night(&a, 0).await;
    let r = work_all(&a, |t, n| {
        if t == x {
            json!({"n": n, "op": "revisit", "target": x, "reason": REASON})
        } else if t == y {
            json!({"n": n, "op": "retract", "target": y, "reason": REASON})
        } else {
            json!({"n": n, "op": "retract", "target": p2, "reason": REASON})
        }
    })
    .await;
    assert_eq!(r.len(), 2, "работы решения и Knowledge: {r:?}");
    assert!(r.iter().all(|w| w["rejected"] == json!([])), "{r:?}");
    let ox = card_of(&a, &x).await["id"].as_str().unwrap().to_string();
    let oy = card_of(&a, &y).await["id"].as_str().unwrap().to_string();
    let op = card_of(&a, &p2).await["id"].as_str().unwrap().to_string();
    let decline = |o: String, body: Value| {
        let a = &a;
        async move {
            a.adm(
                Method::POST,
                &format!("{PROPOSALS}/{o}/decline"),
                Some(body),
                None,
            )
            .await
        }
    };
    // не у «возможно устарело» — 400; «Применить» revisit с verify_refs — 400
    ok(
        &decline(op.clone(), json!({"verify_refs": true})).await,
        StatusCode::BAD_REQUEST,
    );
    ok(
        &accept(&a, &ox, Some(json!({"verify_refs": true}))).await,
        StatusCode::BAD_REQUEST,
    );
    let before = entry(&a, &x).await.rev;
    let r = decline(ox.clone(), json!({"verify_refs": true})).await;
    ok(&r, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["status"], "declined", "{v}");
    assert_eq!(v["verified"], 1);
    assert_eq!(
        v["decision_note"],
        zam_server::api::proposals::VERIFIED_NOTE
    );
    assert_eq!(ref_states(&a, &x).await, ["ok"]);
    assert_eq!(entry(&a, &x).await.rev, before, "запись не тронута");
    // ссылка другой записи на тот же путь — по-прежнему stale
    assert_eq!(ref_states(&a, &y).await, ["stale"]);
    // причина человека — с пометкой о подтверждении
    let r = decline(
        oy,
        json!({"note": "файл переименован", "verify_refs": true}),
    )
    .await;
    ok(&r, StatusCode::OK);
    assert_eq!(
        r.json()["decision_note"],
        format!(
            "файл переименован ({})",
            zam_server::api::proposals::VERIFIED_NOTE
        )
    );
    assert_eq!(ref_states(&a, &y).await, ["ok"]);
}

/// Работы `tidy`, поставленные после первых `before` (новые первыми).
async fn new_tidy_items(a: &Api, before: usize) -> Vec<WorkItem> {
    let ws = tidy_works(a).await;
    let fresh = ws.len().saturating_sub(before);
    ws[..fresh].iter().flat_map(|w| w.items.clone()).collect()
}

/// M7.7 §13.4 (замечание задачи 3, решение координатора): «Запись верна» снимает только текущее
/// подозрение — файл после решения не менялся (хуки прислали тот же файл) — кандидата нет;
/// файл снова изменился — запись снова кандидат «устаревшее», и предложение записывается (в той же
/// ревизии записи); прежний отказ остаётся в истории (`declined`, `reopened_at`). Прочий отказ
/// («Не дописывать») — навсегда, как прежде.
#[tokio::test]
async fn tidy_record_ok_returns_after_new_change() {
    let _g = SERIAL.lock().await;
    let a = server("reopen", |_| {}).await;
    solution(&a).await;
    let (x, y) = {
        let _f = back(3);
        (
            with_file(&a, "Запись про разбор", "src/parse.rs", json!({})).await,
            with_file(&a, "Запись про сеть", "src/net.rs", json!({})).await,
        )
    };
    file_changed(&a, "src/parse.rs").await;
    file_changed(&a, "src/net.rs").await;
    night(&a, 0).await;
    let first = |x: String, y: String| {
        move |t: &str, n: u64| {
            if t == x {
                json!({"n": n, "op": "revisit", "target": x, "reason": REASON})
            } else if t == y {
                json!({"n": n, "op": "append", "target": y, "text": "Уточнение: сеть — через прокси.",
                       "reason": REASON})
            } else {
                json!({"n": n, "op": "keep", "reason": REASON})
            }
        }
    };
    let r = work_all(&a, first(x.clone(), y.clone())).await;
    assert!(r.iter().all(|w| w["rejected"] == json!([])), "{r:?}");
    let ox = card_of(&a, &x).await["id"].as_str().unwrap().to_string();
    let oy = card_of(&a, &y).await["id"].as_str().unwrap().to_string();
    let decline = |o: &str, body: Value| {
        let a = &a;
        let o = o.to_string();
        async move {
            a.adm(
                Method::POST,
                &format!("{PROPOSALS}/{o}/decline"),
                Some(body),
                None,
            )
            .await
        }
    };
    ok(
        &decline(&ox, json!({"verify_refs": true})).await,
        StatusCode::OK,
    );
    ok(&decline(&oy, json!({})).await, StatusCode::OK);
    assert_eq!(ref_states(&a, &x).await, ["ok"]);
    // хуки прислали тот же файл — ориентир, ссылка ok: файл после решения не менялся
    file_hash(&a, "src/parse.rs", 'b').await;
    assert_eq!(ref_states(&a, &x).await, ["ok"]);
    let before = tidy_works(&a).await.len();
    night(&a, 1).await;
    let items = new_tidy_items(&a, before).await;
    assert!(
        find(&items, &[&x]).is_none(),
        "файл не менялся — кандидата нет"
    );
    assert!(find(&items, &[&y]).is_none(), "«Не дописывать» — навсегда");
    // файл снова изменился — запись снова кандидат
    file_hash(&a, "src/parse.rs", 'c').await;
    file_hash(&a, "src/net.rs", 'c').await;
    assert_eq!(ref_states(&a, &x).await, ["stale"]);
    let before = tidy_works(&a).await.len();
    night(&a, 2).await;
    let items = new_tidy_items(&a, before).await;
    assert!(
        find(&items, &[&x]).is_some(),
        "файл изменился — кандидат есть"
    );
    assert!(find(&items, &[&y]).is_none(), "прочий отказ — навсегда");
    let r = work_all(&a, first(x.clone(), y.clone())).await;
    assert!(r.iter().all(|w| w["rejected"] == json!([])), "{r:?}");
    assert!(
        r.iter().all(|w| w.get("warnings").is_none()),
        "предложение записано: {r:?}"
    );
    let again = card_of(&a, &x).await["id"].as_str().unwrap().to_string();
    assert_ne!(again, ox, "новое предложение");
    let old = a
        .adm(Method::GET, &format!("{PROPOSALS}/{ox}"), None, None)
        .await;
    ok(&old, StatusCode::OK);
    assert_eq!(
        old.json()["status"],
        "declined",
        "решение человека — в истории"
    );
    let p = zam_store::proposals::get(&db(&a).await, ox[2..].parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(p.payload["reopened_at"].is_string(), "{}", p.payload);
    assert_eq!(p.payload["verified_refs"], true);
    assert_eq!(p.dedup_key, None);
}
