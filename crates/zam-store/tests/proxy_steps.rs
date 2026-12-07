//! Шаги сессий посредника памяти, расход моделей по дням и квота агентов (M9.1 §8.3, задача 7):
//! повтор пачки и занятый номер, суммы дня, группа «сессия», последняя квота, уборка шагов вместе
//! с сессией.
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use zam_core::Id;
use zam_core::proxy::{Call, ProxyMode, Quota, RequestClass, Step, StepsBatch, Usage};
use zam_store::{
    DataDir, SessionTouch, StepsInsert, StoreError, UsageGroup, UsageQuery, gc_sessions,
    get_session, insert_steps, list_steps, quotas, touch_session, usage_models,
};

fn datadir(name: &str) -> DataDir {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("proxy-steps-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    DataDir::open(&dir).unwrap()
}

async fn db(name: &str) -> (DataDir, zam_store::Db) {
    let dd = datadir(name);
    let db = zam_store::UserDbs::new(dd.users_dir())
        .get(Id::new())
        .await
        .unwrap();
    (dd, db)
}

/// Сессия `id` (решение `solution`, если задано).
async fn session(db: &zam_store::Db, id: &str, solution: Option<&str>) {
    let s = SessionTouch {
        id: id.into(),
        solution_guid: solution.map(|g| g.parse().unwrap()),
        agent: Some("codex".into()),
        ..SessionTouch::default()
    };
    touch_session(db, &s).await.unwrap();
}

/// Шаг `seq` класса `main` агента `codex`, начало `at`, модель `gpt-5`, расход `out` выходных
/// токенов и 10 свежих входных.
fn step(seq: u64, at: &str, out: u64) -> Step {
    Step {
        seq,
        agent: "codex".into(),
        class: RequestClass::Main,
        sub_id: None,
        turn_key: Some("t1".into()),
        mode: ProxyMode::Normal,
        model: Some("gpt-5".into()),
        started_at: at.into(),
        ms: 1200,
        status: 200,
        partial: false,
        prompt: Some("вопрос".into()),
        calls: vec![Call {
            name: "shell".into(),
            // текст для чтения, не JSON (решение контроллера M9.1)
            args: "ls -la 'папка с пробелом'".into(),
            result_head: "итог".into(),
            result_tail: String::new(),
            result_len: 8,
            result_sha16: "0123456789abcdef".into(),
            is_error: false,
        }],
        answer: Some("ответ".into()),
        history_reset: false,
        usage: Usage {
            input_fresh: 10,
            output: out,
            ..Usage::default()
        },
        quota: Quota::new(),
    }
}

fn batch(steps: Vec<Step>) -> StepsBatch {
    StepsBatch {
        agent: "codex".into(),
        solution: None,
        steps,
    }
}

/// Окно одного дня `day` группы `group` без отборов.
fn window(day: &str, group: UsageGroup) -> UsageQuery {
    UsageQuery {
        from: day.into(),
        to: day.into(),
        agent: None,
        solution: None,
        group,
    }
}

/// Повтор той же пачки (ответ сервера не дошёл до посредника) — все шаги повторы `(0, n)`, ни
/// шаги, ни суммы дня не удваиваются; шаги без сессии не пишутся.
#[tokio::test]
async fn insert_twice_duplicates() {
    let (_dd, db) = db("twice").await;
    let b = batch(vec![
        step(1, "2026-12-07T10:00:00Z", 5),
        step(2, "2026-12-07T10:00:05Z", 6),
        step(3, "2026-12-07T10:00:09Z", 7),
    ]);
    assert!(matches!(
        insert_steps(&db, "s1", None, &b).await,
        Err(StoreError::NotFound)
    ));
    session(&db, "s1", None).await;
    let first = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!(
        first,
        StepsInsert {
            accepted: 3,
            duplicates: 0,
            renumbered: 0
        }
    );
    let again = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!(
        (again.accepted, again.duplicates, again.renumbered),
        (0, 3, 0)
    );
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [1, 2, 3]);
    // время — в формате хранилища (UTC, шесть знаков долей), прочее — как прислано
    assert_eq!(steps[0].started_at, "2026-12-07T10:00:00.000000Z");
    let mut want = b.steps[0].clone();
    want.started_at = steps[0].started_at.clone();
    assert_eq!(steps[0], want);
    assert_eq!(steps[0].calls[0].args, "ls -la 'папка с пробелом'");
    // `since_seq` — строго после номера, `limit` — не больше
    let tail = list_steps(&db, "s1", 1, 1).await.unwrap();
    assert_eq!(tail.iter().map(|s| s.seq).collect::<Vec<_>>(), [2]);
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!(day.len(), 1, "{day:?}");
    assert_eq!((day[0].requests, day[0].usage.output), (3, 18));
}

/// Решение контроллера M9.1: занятый номер с другим шагом (номера начались заново после сбоя
/// состояния посредника) — шаг пишется со следующим номером сессии, а не теряется как повтор.
#[tokio::test]
async fn insert_conflicting_seq_renumbered() {
    let (_dd, db) = db("renumber").await;
    session(&db, "s1", None).await;
    let b = batch(vec![
        step(1, "2026-12-07T10:00:00Z", 5),
        step(2, "2026-12-07T10:00:05Z", 6),
    ]);
    insert_steps(&db, "s1", None, &b).await.unwrap();
    let other = batch(vec![step(1, "2026-12-07T11:30:00Z", 9)]);
    let r = insert_steps(&db, "s1", None, &other).await.unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (1, 0, 1));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(steps[2].started_at, "2026-12-07T11:30:00.000000Z");
    assert_eq!(steps[2].usage.output, 9);
    // прежний шаг 1 не тронут
    assert_eq!(steps[0].started_at, "2026-12-07T10:00:00.000000Z");
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!((day[0].requests, day[0].usage.output), (3, 20));
}

/// Решение исполнителя M9.1: повтор пачки с перенумерованным шагом — повтор (его номер так и занят
/// прежним шагом, узнаётся сам шаг), а шаг той же секунды с тем же номером, но другим запросом —
/// не повтор, а новый номер.
#[tokio::test]
async fn insert_renumbered_retry_and_same_second() {
    let (_dd, db) = db("renumber-retry").await;
    session(&db, "s1", None).await;
    insert_steps(
        &db,
        "s1",
        None,
        &batch(vec![step(1, "2026-12-07T10:00:00Z", 5)]),
    )
    .await
    .unwrap();
    let other = batch(vec![step(1, "2026-12-07T11:30:00Z", 9)]);
    let r = insert_steps(&db, "s1", None, &other).await.unwrap();
    assert_eq!((r.accepted, r.renumbered), (1, 1));
    let retry = insert_steps(&db, "s1", None, &other).await.unwrap();
    assert_eq!(
        (retry.accepted, retry.duplicates, retry.renumbered),
        (0, 1, 0)
    );
    // второй процесс посредника: тот же номер и та же секунда, другой запрос
    let mut twin = step(1, "2026-12-07T10:00:00Z", 5);
    twin.ms = 700;
    twin.turn_key = Some("t2".into());
    let r = insert_steps(&db, "s1", None, &batch(vec![twin]))
        .await
        .unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (1, 0, 1));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(steps[2].ms, 700);
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!(day[0].requests, 3, "повтор не считается");
}

/// Суммы дня: два шага одного дня и модели — `requests 2`, расход сложен; шаг с кодом 529 —
/// `errors 1`; шаг другого дня, другая модель и решение — свои строки; некорректный момент — 400
/// всей пачке.
#[tokio::test]
async fn daily_aggregates() {
    let (_dd, db) = db("daily").await;
    let g = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162";
    session(&db, "s1", Some(g)).await;
    let mut overloaded = step(3, "2026-12-07T23:59:59+00:00", 0);
    overloaded.status = 529;
    let mut other_model = step(4, "2026-12-07T12:00:00Z", 1);
    other_model.model = None;
    let b = batch(vec![
        step(1, "2026-12-07T10:00:00Z", 5),
        step(2, "2026-12-07T11:00:00Z", 6),
        overloaded,
        other_model,
        // 2026-12-08T02:00:00Z — следующий день UTC
        step(5, "2026-12-08T05:00:00+03:00", 100),
    ]);
    let r = insert_steps(&db, "s1", Some(g), &b).await.unwrap();
    assert_eq!(r.accepted, 5);
    let models = usage_models(&db, &window("2026-12-07", UsageGroup::Model))
        .await
        .unwrap();
    let keys: Vec<(&str, u64, u64, u64, u64)> = models
        .iter()
        .map(|a| {
            (
                a.key.as_str(),
                a.requests,
                a.errors,
                a.usage.output,
                a.usage.input_fresh,
            )
        })
        .collect();
    // модель неизвестна — ''
    assert_eq!(keys, [("", 1, 0, 1, 10), ("gpt-5", 3, 1, 11, 30)]);
    assert!(models.iter().all(|a| a.agent == "codex"));
    let days = usage_models(
        &db,
        &UsageQuery {
            from: "2026-12-07".into(),
            to: "2026-12-08".into(),
            agent: Some("codex".into()),
            solution: Some(g.into()),
            group: UsageGroup::Day,
        },
    )
    .await
    .unwrap();
    let keys: Vec<(&str, u64)> = days.iter().map(|a| (a.key.as_str(), a.requests)).collect();
    assert_eq!(keys, [("2026-12-07", 4), ("2026-12-08", 1)]);
    // решение — ключ группы; «вне проекта» здесь нет
    let sol = usage_models(&db, &window("2026-12-07", UsageGroup::Solution))
        .await
        .unwrap();
    assert_eq!(sol.len(), 1);
    assert_eq!(sol[0].key, g);
    let outside = UsageQuery {
        solution: Some(String::new()),
        ..window("2026-12-07", UsageGroup::Day)
    };
    assert!(usage_models(&db, &outside).await.unwrap().is_empty());
    // некорректный момент — пачка не пишется
    let bad = batch(vec![
        step(10, "2026-12-07T10:00:00Z", 1),
        step(11, "вчера", 1),
    ]);
    assert!(matches!(
        insert_steps(&db, "s1", Some(g), &bad).await,
        Err(StoreError::BadInput(_))
    ));
    assert_eq!(list_steps(&db, "s1", 0, 100).await.unwrap().len(), 5);
    // окно наоборот и неверный день
    let reversed = UsageQuery {
        from: "2026-12-08".into(),
        ..window("2026-12-07", UsageGroup::Day)
    };
    assert!(matches!(
        usage_models(&db, &reversed).await,
        Err(StoreError::BadInput(_))
    ));
    assert!(matches!(
        usage_models(&db, &window("2026-12-7", UsageGroup::Day)).await,
        Err(StoreError::BadInput(_))
    ));
}

/// Группа `session` — по шагам: строка на сессию и агента, окно — по дню UTC начала шага, отбор
/// решения — по решению сессии.
#[tokio::test]
async fn usage_group_session() {
    let (_dd, db) = db("group-session").await;
    let g = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162";
    session(&db, "a", Some(g)).await;
    session(&db, "b", None).await;
    let mut failed = step(2, "2026-12-07T10:01:00Z", 0);
    failed.status = 500;
    insert_steps(
        &db,
        "a",
        Some(g),
        &batch(vec![step(1, "2026-12-07T10:00:00Z", 5), failed]),
    )
    .await
    .unwrap();
    insert_steps(
        &db,
        "b",
        None,
        &batch(vec![
            step(1, "2026-12-07T23:59:59Z", 7),
            // следующий день — вне окна
            step(2, "2026-12-08T00:00:00Z", 100),
        ]),
    )
    .await
    .unwrap();
    let all = usage_models(&db, &window("2026-12-07", UsageGroup::Session))
        .await
        .unwrap();
    let rows: Vec<(&str, &str, u64, u64, u64)> = all
        .iter()
        .map(|a| {
            (
                a.key.as_str(),
                a.agent.as_str(),
                a.requests,
                a.errors,
                a.usage.output,
            )
        })
        .collect();
    assert_eq!(rows, [("a", "codex", 2, 1, 5), ("b", "codex", 1, 0, 7)]);
    let only = UsageQuery {
        solution: Some(g.into()),
        ..window("2026-12-07", UsageGroup::Session)
    };
    let only = usage_models(&db, &only).await.unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].key, "a");
    let outside = UsageQuery {
        solution: Some(String::new()),
        ..window("2026-12-07", UsageGroup::Session)
    };
    let outside = usage_models(&db, &outside).await.unwrap();
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0].key, "b");
    let other_agent = UsageQuery {
        agent: Some("claude-code".into()),
        ..window("2026-12-07", UsageGroup::Session)
    };
    assert!(usage_models(&db, &other_agent).await.unwrap().is_empty());
}

/// Квота агента — из последнего по времени шага с непустой квотой; шаг без квоты её не стирает,
/// старый шаг (досылка спула) не заменяет более новое наблюдение.
#[tokio::test]
async fn quota_latest_wins() {
    let (_dd, db) = db("quota").await;
    session(&db, "s1", None).await;
    let with = |seq: u64, at: &str, used: &str| {
        let mut s = step(seq, at, 1);
        s.quota = Quota::from([
            ("x-codex-plan-type".to_string(), "plus".to_string()),
            ("x-codex-primary-used-percent".to_string(), used.to_string()),
        ]);
        s
    };
    assert!(quotas(&db).await.unwrap().is_empty());
    insert_steps(
        &db,
        "s1",
        None,
        &batch(vec![
            with(2, "2026-12-07T10:05:00Z", "20"),
            with(1, "2026-12-07T10:00:00Z", "10"),
            step(3, "2026-12-07T10:10:00Z", 1),
        ]),
    )
    .await
    .unwrap();
    let q = quotas(&db).await.unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].0, "codex");
    assert_eq!(q[0].1, "2026-12-07T10:05:00.000000Z");
    assert_eq!(q[0].2["x-codex-primary-used-percent"], "20");
    // досылка старого шага — наблюдение прежнее; новый шаг — заменяет
    insert_steps(
        &db,
        "s1",
        None,
        &batch(vec![with(4, "2026-12-07T09:00:00Z", "5")]),
    )
    .await
    .unwrap();
    assert_eq!(
        quotas(&db).await.unwrap()[0].2["x-codex-primary-used-percent"],
        "20"
    );
    insert_steps(
        &db,
        "s1",
        None,
        &batch(vec![with(5, "2026-12-07T11:00:00Z", "35")]),
    )
    .await
    .unwrap();
    let q = quotas(&db).await.unwrap();
    assert_eq!(q[0].1, "2026-12-07T11:00:00.000000Z");
    assert_eq!(q[0].2["x-codex-primary-used-percent"], "35");
}

/// `gc_sessions` удаляет шаги вместе с сессией; суммы дня и квота остаются.
#[tokio::test]
async fn gc_deletes_steps() {
    let (_dd, db) = db("gc").await;
    session(&db, "old", None).await;
    let mut s = step(1, "2026-12-07T10:00:00Z", 5);
    s.quota = Quota::from([("x-codex-plan-type".to_string(), "plus".to_string())]);
    insert_steps(&db, "old", None, &batch(vec![s]))
        .await
        .unwrap();
    assert_eq!(list_steps(&db, "old", 0, 10).await.unwrap().len(), 1);
    let later = Timestamp::now() + SignedDuration::from_hours(24 * 31);
    assert_eq!(gc_sessions(&db, later).await.unwrap(), 1);
    assert_eq!(get_session(&db, "old").await.unwrap(), None);
    assert!(list_steps(&db, "old", 0, 10).await.unwrap().is_empty());
    let left: i64 = db
        .read(|c| Ok(c.query_row("SELECT count(*) FROM session_steps", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(left, 0);
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!(day[0].requests, 1);
    assert_eq!(quotas(&db).await.unwrap().len(), 1);
}
