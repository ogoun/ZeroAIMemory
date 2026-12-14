//! Шаги сессий посредника памяти, расход моделей по дням и квота агентов (M9.1 §8.3, задача 7):
//! проверка пачки, повтор пачки и занятый номер, пределы текстов, решение сессии, суммы дня и
//! ключ пачки расхода, группа «сессия», последняя квота, уборка шагов вместе с сессией; момент
//! последнего шага сессии и кандидаты раздела снимка по нему (M9.1 §8.4).
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use zam_core::Id;
use zam_core::proxy::{
    Call, ProxyMode, Quota, RequestClass, Step, StepsBatch, Usage, UsageBatch, UsageRow, limits,
};
use zam_core::snapshot::{SnapStatus, SnapTrigger, SnapshotData};
use zam_store::{
    DataDir, SessionTouch, SnapshotRow, StepsInsert, StoreError, UsageGroup, UsageInsert,
    UsageQuery, add_usage_rows, check_steps, digest_candidates, end_session, gc_sessions,
    get_session, insert_steps, latest_steps, list_steps, put_snapshot, quotas, session_usage,
    steps_for_snapshot, touch_session, usage_models,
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
        step_id: None,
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
        parent: None,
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

/// Ключ шага узнаёт повтор после перемаскирования и отличает запросы-близнецы после сброса seq.
#[tokio::test]
async fn insert_step_id_deduplicates_masked_retry_not_twin() {
    let (_dd, db) = db("step-id").await;
    session(&db, "s1", None).await;
    let mut original = step(1, "2026-12-07T10:00:00Z", 5);
    original.step_id = Some("a".repeat(32));
    insert_steps(&db, "s1", None, &batch(vec![original.clone()]))
        .await
        .unwrap();

    let mut retry = original.clone();
    retry.seq = 9;
    retry.prompt = Some("другое маскированное содержимое".into());
    retry.usage.output = 99;
    let r = insert_steps(&db, "s1", None, &batch(vec![retry]))
        .await
        .unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (0, 1, 0));

    let mut twin = original;
    twin.step_id = Some("b".repeat(32));
    let r = insert_steps(&db, "s1", None, &batch(vec![twin]))
        .await
        .unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (1, 0, 1));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].step_id, Some("a".repeat(32)));
    assert_eq!(steps[1].step_id, Some("b".repeat(32)));
    assert_eq!(steps[0].prompt.as_deref(), Some("вопрос"));
    assert_eq!(steps[1].seq, 2);

    let mut bad = step(3, "2026-12-07T10:01:00Z", 1);
    bad.step_id = Some("короткий".into());
    assert!(matches!(
        check_steps(&batch(vec![bad])),
        Err(StoreError::BadInput(_))
    ));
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

/// Итог открытой сессии — по всем её шагам без окна по датам, по модели и агенту; последние полные
/// шаги возвращаются по возрастанию номера вместе с общим числом.
#[tokio::test]
async fn exact_session_usage_and_latest_steps() {
    let (_dd, db) = db("session-usage").await;
    session(&db, "s1", None).await;
    session(&db, "empty", None).await;
    let mut recent = step(2, "2026-12-08T10:00:00Z", 7);
    recent.model = Some("gpt-6".into());
    recent.usage.cache_read = 100;
    let mut failed = step(3, "2026-12-09T10:00:00Z", 11);
    failed.model = None;
    failed.status = 500;
    let b = batch(vec![
        step(1, "2026-12-07T10:00:00Z", 5),
        recent,
        failed,
        step(4, "2026-12-10T10:00:00Z", 13),
    ]);
    insert_steps(&db, "s1", None, &b).await.unwrap();
    let rows = session_usage(&db, "s1").await.unwrap();
    let got: Vec<(&str, u64, u64, u64, u64, u64)> = rows
        .iter()
        .map(|r| {
            (
                r.key.as_str(),
                r.requests,
                r.errors,
                r.usage.input_fresh,
                r.usage.cache_read,
                r.usage.output,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("", 1, 1, 10, 0, 11),
            ("gpt-5", 2, 0, 20, 0, 18),
            ("gpt-6", 1, 0, 10, 100, 7),
        ]
    );
    assert!(rows.iter().all(|r| r.agent == "codex"));
    assert!(session_usage(&db, "empty").await.unwrap().is_empty());

    let (latest, total) = latest_steps(&db, "s1", 2).await.unwrap();
    assert_eq!(total, 4);
    assert_eq!(latest.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4]);
    assert_eq!(latest[1].answer.as_deref(), Some("ответ"));
    assert_eq!(latest[1].usage.output, 13);
    let (none, total) = latest_steps(&db, "empty", 20).await.unwrap();
    assert!(none.is_empty());
    assert_eq!(total, 0);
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

/// Раунд исправлений 1 (решение контроллера M9.1): свободный номер — новый шаг. Два одинаковых по
/// полям шага одной секунды (быстрые повторы 5xx у Codex) с номерами 5 и 6 — оба записаны; повтор
/// пачки — повторы. Двойники на занятых номерах — оба с новыми номерами (номер, записанный этой
/// же пачкой, повтором не считается), повтор такой пачки — тоже повторы.
#[tokio::test]
async fn insert_same_second_twins_accepted() {
    let (_dd, db) = db("twins").await;
    session(&db, "s1", None).await;
    let twin = |seq: u64| {
        let mut s = step(seq, "2026-12-07T10:00:00Z", 0);
        s.status = 529;
        s.usage = Usage::default();
        s
    };
    let b = batch(vec![twin(5), twin(6)]);
    let r = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (2, 0, 0));
    let r = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (0, 2, 0));
    // номера 5 и 6 заняты прежними шагами, двойники — другой секунды
    let later = |seq: u64| {
        let mut s = twin(seq);
        s.started_at = "2026-12-07T10:00:07Z".into();
        s
    };
    let b = batch(vec![later(5), later(6)]);
    let r = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (2, 0, 2));
    let r = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (0, 2, 0));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(
        steps.iter().map(|s| s.seq).collect::<Vec<_>>(),
        [5, 6, 7, 8]
    );
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!((day[0].requests, day[0].errors), (4, 4));
}

/// Проверка пачки до записи (решение контроллера M9.1): `seq = 0`, больше 64 шагов, пустой агент,
/// неверный момент — 400 ([`StoreError::BadInput`]), шаги не пишутся.
#[tokio::test]
async fn check_steps_rejects() {
    let (_dd, db) = db("check").await;
    session(&db, "s1", None).await;
    assert!(check_steps(&batch(vec![step(1, "2026-12-07T10:00:00Z", 1)])).is_ok());
    let mut no_agent = step(2, "2026-12-07T10:00:00Z", 1);
    no_agent.agent = " ".into();
    let many: Vec<Step> = (1..=65)
        .map(|i| step(i, "2026-12-07T10:00:00Z", 1))
        .collect();
    for bad in [
        batch(vec![step(0, "2026-12-07T10:00:00Z", 1)]),
        batch(many),
        batch(vec![no_agent]),
        batch(vec![step(3, "вчера", 1)]),
    ] {
        assert!(
            matches!(check_steps(&bad), Err(StoreError::BadInput(_))),
            "{:?}",
            bad.steps.first().map(|s| s.seq)
        );
        assert!(matches!(
            insert_steps(&db, "s1", None, &bad).await,
            Err(StoreError::BadInput(_))
        ));
    }
    assert!(list_steps(&db, "s1", 0, 100).await.unwrap().is_empty());
}

/// Пределы текстов на сервере (решение контроллера M9.1): `prompt` 100 КиБ хранится не длиннее
/// `PROMPT_MAX`, `answer`, аргументы и начало результата — свои пределы с начала, конец
/// результата — с конца; режется по границе символа. Повтор той же пачки — повтор.
#[tokio::test]
async fn insert_truncates_texts() {
    let (_dd, db) = db("limits").await;
    session(&db, "s1", None).await;
    let mut s = step(1, "2026-12-07T10:00:00Z", 1);
    s.prompt = Some("ж".repeat(51_200));
    s.answer = Some(format!("a{}", "я".repeat(20_000)));
    s.calls[0].args = format!("b{}", "ё".repeat(2_000));
    s.calls[0].result_head = "h".repeat(3_000);
    s.calls[0].result_tail = format!("{}end", "щ".repeat(1_500));
    let b = batch(vec![s]);
    assert_eq!(b.steps[0].prompt.as_ref().unwrap().len(), 100 * 1024);
    insert_steps(&db, "s1", None, &b).await.unwrap();
    let got = &list_steps(&db, "s1", 0, 10).await.unwrap()[0];
    let prompt = got.prompt.as_deref().unwrap();
    assert_eq!(prompt.len(), limits::PROMPT_MAX);
    assert!(prompt.chars().all(|c| c == 'ж'));
    let answer = got.answer.as_deref().unwrap();
    assert!(answer.len() <= limits::ANSWER_MAX && answer.len() > limits::ANSWER_MAX - 2);
    assert!(answer.starts_with('a'));
    let c = &got.calls[0];
    assert!(c.args.len() <= limits::ARGS_MAX && c.args.len() > limits::ARGS_MAX - 2);
    assert!(c.args.starts_with('b'));
    assert_eq!(c.result_head.len(), limits::RESULT_EDGE);
    assert!(c.result_tail.len() <= limits::RESULT_EDGE);
    assert!(c.result_tail.len() > limits::RESULT_EDGE - 2);
    assert!(c.result_tail.ends_with("end"));
    let r = insert_steps(&db, "s1", None, &b).await.unwrap();
    assert_eq!((r.accepted, r.duplicates), (0, 1));
}

/// Решение сессии (решение контроллера M9.1): сессия без решения получает решение пачки, пачка
/// без решения пишется в решение сессии, другое решение — [`StoreError::Conflict`] без записи.
#[tokio::test]
async fn session_solution_bound() {
    let (_dd, db) = db("bind").await;
    let g = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162";
    let other = "0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405163";
    session(&db, "s1", None).await;
    insert_steps(
        &db,
        "s1",
        Some(g),
        &batch(vec![step(1, "2026-12-07T10:00:00Z", 1)]),
    )
    .await
    .unwrap();
    let s = get_session(&db, "s1").await.unwrap().unwrap();
    assert_eq!(s.solution_guid.as_deref(), Some(g));
    insert_steps(
        &db,
        "s1",
        None,
        &batch(vec![step(2, "2026-12-07T10:00:05Z", 1)]),
    )
    .await
    .unwrap();
    assert!(matches!(
        insert_steps(
            &db,
            "s1",
            Some(other),
            &batch(vec![step(3, "2026-12-07T10:00:09Z", 1)]),
        )
        .await,
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(list_steps(&db, "s1", 0, 10).await.unwrap().len(), 2);
    let sol = usage_models(&db, &window("2026-12-07", UsageGroup::Solution))
        .await
        .unwrap();
    assert_eq!(sol.len(), 1, "{sol:?}");
    assert_eq!((sol[0].key.as_str(), sol[0].requests), (g, 2));
}

/// Строка расхода «вне проекта» дня `day` агента `codex`.
fn usage_row(day: &str) -> UsageRow {
    UsageRow {
        day: day.into(),
        agent: "codex".into(),
        model: "gpt-5".into(),
        class: RequestClass::Auxiliary,
        requests: 2,
        errors: 1,
        usage: Usage {
            output: 10,
            ..Usage::default()
        },
    }
}

/// Ключ пачки расхода (решение контроллера M9.1): повтор пачки с тем же `batch_id` — `{accepted:
/// 0, duplicate: true}`, суммы не меняются; без ключа каждая пачка прибавляется; ключ старше 7
/// дней удаляется при приёме следующей пачки и снова принимается; пустой ключ — 400.
#[tokio::test]
async fn usage_batch_retry_not_doubled() {
    let (_dd, db) = db("usage-batch").await;
    let keyed = UsageBatch {
        rows: vec![usage_row("2026-12-01")],
        batch_id: Some("b-1".into()),
    };
    assert_eq!(
        add_usage_rows(&db, &keyed).await.unwrap(),
        UsageInsert {
            accepted: 1,
            duplicate: false
        }
    );
    assert_eq!(
        add_usage_rows(&db, &keyed).await.unwrap(),
        UsageInsert {
            accepted: 0,
            duplicate: true
        }
    );
    let day = |d: &'static str| {
        let db = db.clone();
        async move {
            let rows = usage_models(&db, &window(d, UsageGroup::Day))
                .await
                .unwrap();
            rows.iter()
                .map(|a| (a.requests, a.errors, a.usage.output))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(day("2026-12-01").await, [(2, 1, 10)]);
    // без ключа — прибавляется каждый раз
    let plain = UsageBatch {
        rows: vec![usage_row("2026-12-02")],
        batch_id: None,
    };
    for _ in 0..2 {
        let r = add_usage_rows(&db, &plain).await.unwrap();
        assert_eq!((r.accepted, r.duplicate), (1, false));
    }
    assert_eq!(day("2026-12-02").await, [(4, 2, 20)]);
    // ключ старше 7 дней уходит при приёме следующей пачки
    db.write(|t| {
        t.execute(
            "INSERT INTO usage_batches (id, at) VALUES ('old', '2026-01-01T00:00:00.000000Z')",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let next = UsageBatch {
        rows: vec![usage_row("2026-12-03")],
        batch_id: Some("b-2".into()),
    };
    add_usage_rows(&db, &next).await.unwrap();
    let keys: Vec<String> = db
        .read(|c| {
            let mut st = c.prepare("SELECT id FROM usage_batches ORDER BY id")?;
            let rows = st.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(keys, ["b-1", "b-2"]);
    let again = UsageBatch {
        rows: vec![usage_row("2026-12-03")],
        batch_id: Some("old".into()),
    };
    assert!(!add_usage_rows(&db, &again).await.unwrap().duplicate);
    for bad in ["", "  ", "a\u{7}b"] {
        let b = UsageBatch {
            rows: vec![usage_row("2026-12-04")],
            batch_id: Some(bad.into()),
        };
        assert!(matches!(
            add_usage_rows(&db, &b).await,
            Err(StoreError::BadInput(_))
        ));
    }
    assert!(day("2026-12-04").await.is_empty());
}

/// Раунд исправлений 2 (решение контроллера M9.1): точный дубль внутри одной пачки (спул слил
/// одну запись дважды) — повтор, а не второй шаг: `[A(3), A(3)]` даёт `(1, 1, 0)` и один шаг в
/// суммах дня; так же, когда номер 3 занят другим шагом, — `(1, 1, 1)`.
#[tokio::test]
async fn insert_exact_duplicate_in_batch() {
    let (_dd, db) = db("dup-in-batch").await;
    session(&db, "s1", None).await;
    let a = step(3, "2026-12-07T10:00:00Z", 5);
    let r = insert_steps(&db, "s1", None, &batch(vec![a.clone(), a]))
        .await
        .unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (1, 1, 0));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [3]);
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!((day[0].requests, day[0].usage.output), (1, 5));
    // номер 3 занят другим шагом: первая копия — новый номер, вторая — повтор
    let b = step(3, "2026-12-07T11:00:00Z", 7);
    let r = insert_steps(&db, "s1", None, &batch(vec![b.clone(), b]))
        .await
        .unwrap();
    assert_eq!((r.accepted, r.duplicates, r.renumbered), (1, 1, 1));
    let steps = list_steps(&db, "s1", 0, 100).await.unwrap();
    assert_eq!(steps.iter().map(|s| s.seq).collect::<Vec<_>>(), [3, 4]);
    let day = usage_models(&db, &window("2026-12-07", UsageGroup::Day))
        .await
        .unwrap();
    assert_eq!((day[0].requests, day[0].usage.output), (2, 12));
}

/// Для снимка читаются только нужные поля вызовов; `limit + 1` отличает ровно полное окно от
/// обрезанного: два шага при пределе два — полные, три при том же пределе — последние два и срез.
#[tokio::test]
async fn snapshot_steps_light_calls_and_exact_cutoff() {
    let (_dd, db) = db("snapshot-light").await;
    session(&db, "s", None).await;
    let steps: Vec<Step> = (1..=3)
        .map(|seq| {
            let mut s = step(seq, &format!("2026-12-07T10:0{seq}:00Z"), 1);
            s.calls[0].result_head = format!("начало {seq}");
            s.calls[0].result_tail = "большой хвост".repeat(1000);
            s
        })
        .collect();
    insert_steps(&db, "s", None, &batch(steps)).await.unwrap();

    let (got, cut) = steps_for_snapshot(&db, "s", 2).await.unwrap();
    assert!(cut);
    assert_eq!(got.iter().map(|s| s.seq).collect::<Vec<_>>(), [2, 3]);
    assert_eq!(got[0].calls[0].args, "ls -la 'папка с пробелом'");
    assert_eq!(got[0].calls[0].result_head, "начало 2");
    assert!(got[0].calls[0].result_tail.is_empty());
    assert_eq!(got[0].answer, None);

    let (got, cut) = steps_for_snapshot(&db, "s", 3).await.unwrap();
    assert!(!cut);
    assert_eq!(got.iter().map(|s| s.seq).collect::<Vec<_>>(), [1, 2, 3]);
}

/// Снимок хука сессии `id`, снятый в `at`, повода `trigger`.
fn snap(id: &str, at: &str, trigger: SnapTrigger) -> SnapshotRow {
    SnapshotRow {
        session_id: id.into(),
        taken_at: at.parse().unwrap(),
        trigger,
        agent: Some("codex".into()),
        status: SnapStatus::Complete,
        skipped: 0,
        bytes: 10,
        data: SnapshotData::default(),
    }
}

/// [решение контроллера M9.1] (рецензия T13, раунд исправлений 1, M1): `sessions.last_step_at` —
/// начало самого позднего записанного шага `main`/`subagent`: досланный спулом старый шаг его не
/// уменьшает, шаг `auxiliary` не ставит, повтор шага не меняет.
#[tokio::test]
async fn last_step_at_tracks_content_steps() {
    let (_dd, db) = db("last-step").await;
    session(&db, "s", None).await;
    session(&db, "aux", None).await;
    let at = |id: &'static str| {
        let db = db.clone();
        async move { get_session(&db, id).await.unwrap().unwrap().last_step_at }
    };
    assert_eq!(at("s").await, None);
    let b = batch(vec![
        step(1, "2026-12-07T10:00:00Z", 1),
        step(2, "2026-12-07T10:05:00Z", 1),
    ]);
    insert_steps(&db, "s", None, &b).await.unwrap();
    let t = |s: &str| s.parse::<Timestamp>().unwrap();
    assert_eq!(at("s").await, Some(t("2026-12-07T10:05:00Z")));
    // досланный старый шаг и повтор пачки — момент прежний
    let old = batch(vec![step(3, "2026-12-07T09:00:00Z", 1)]);
    insert_steps(&db, "s", None, &old).await.unwrap();
    insert_steps(&db, "s", None, &b).await.unwrap();
    assert_eq!(at("s").await, Some(t("2026-12-07T10:05:00Z")));
    // субагент — тоже шаг с содержимым
    let mut sub = step(4, "2026-12-07T10:20:00Z", 1);
    sub.class = RequestClass::Subagent;
    insert_steps(&db, "s", None, &batch(vec![sub]))
        .await
        .unwrap();
    assert_eq!(at("s").await, Some(t("2026-12-07T10:20:00Z")));
    let mut aux = step(1, "2026-12-07T11:00:00Z", 1);
    aux.class = RequestClass::Auxiliary;
    insert_steps(&db, "aux", None, &batch(vec![aux]))
        .await
        .unwrap();
    assert_eq!(at("aux").await, None);

    // Часы клиента в будущем не делают сессию живой дольше серверного «сейчас»; сам момент шага
    // сохраняется для расхода и журнала.
    let before = Timestamp::now();
    insert_steps(
        &db,
        "s",
        None,
        &batch(vec![step(5, "2999-01-01T00:00:00Z", 1)]),
    )
    .await
    .unwrap();
    let last = at("s").await.unwrap();
    assert!(before <= last && last <= Timestamp::now(), "{last}");
    let stored = list_steps(&db, "s", 4, 1).await.unwrap();
    assert_eq!(stored[0].started_at, "2999-01-01T00:00:00.000000Z");
}

/// [решение контроллера M9.1] (рецензия T13, раунд исправлений 1, M5): кандидаты раздела
/// «Последнее известное состояние» — и сессии только с шагами; сессия только с `auxiliary`,
/// сессия с шагами и снимком `session_end`, субагент с шагами и сессия с концом — не кандидаты;
/// порядок — по позднему из снимка и последнего шага; окно `since` — по любому из двух.
#[tokio::test]
async fn digest_candidates_with_steps() {
    let (_dd, db) = db("digest-candidates").await;
    let g = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e27";
    for id in ["steps", "aux", "ended", "closed", "both", "snap"] {
        session(&db, id, Some(g)).await;
    }
    let sub = SessionTouch {
        id: "steps:sub".into(),
        solution_guid: Some(g.parse().unwrap()),
        parent_id: Some("steps".into()),
        ..SessionTouch::default()
    };
    touch_session(&db, &sub).await.unwrap();
    let one = |at: &str| batch(vec![step(1, at, 1)]);
    insert_steps(&db, "steps", None, &one("2026-12-07T10:05:00Z"))
        .await
        .unwrap();
    let mut aux = step(1, "2026-12-07T12:00:00Z", 1);
    aux.class = RequestClass::Auxiliary;
    insert_steps(&db, "aux", None, &batch(vec![aux]))
        .await
        .unwrap();
    insert_steps(&db, "ended", None, &one("2026-12-07T11:30:00Z"))
        .await
        .unwrap();
    put_snapshot(
        &db,
        &snap("ended", "2026-12-07T11:40:00Z", SnapTrigger::SessionEnd),
    )
    .await
    .unwrap();
    insert_steps(&db, "closed", None, &one("2026-12-07T11:50:00Z"))
        .await
        .unwrap();
    assert!(end_session(&db, "closed", true, None).await.unwrap());
    let mut sub_step = step(1, "2026-12-07T12:30:00Z", 1);
    sub_step.class = RequestClass::Subagent;
    insert_steps(&db, "steps:sub", None, &batch(vec![sub_step]))
        .await
        .unwrap();
    put_snapshot(
        &db,
        &snap("both", "2026-12-07T09:30:00Z", SnapTrigger::Stop),
    )
    .await
    .unwrap();
    insert_steps(&db, "both", None, &one("2026-12-07T10:30:00Z"))
        .await
        .unwrap();
    put_snapshot(
        &db,
        &snap("snap", "2026-12-07T10:10:00Z", SnapTrigger::Stop),
    )
    .await
    .unwrap();
    let t = |s: &str| s.parse::<Timestamp>().unwrap();
    let pick = |since: &'static str| {
        let db = db.clone();
        async move {
            digest_candidates(&db, g, None, since.parse().unwrap(), 10)
                .await
                .unwrap()
        }
    };
    let c = pick("2026-12-07T00:00:00Z").await;
    let ids: Vec<&str> = c.iter().map(|c| c.session_id.as_str()).collect();
    assert_eq!(ids, ["both", "snap", "steps"]);
    assert_eq!(c[0].last_step_at, Some(t("2026-12-07T10:30:00Z")));
    assert_eq!(
        c[0].snapshot.as_ref().map(|s| s.taken_at),
        Some(t("2026-12-07T09:30:00Z"))
    );
    assert_eq!(c[1].last_step_at, None);
    assert!(c[2].snapshot.is_none());
    // окно: снимок `both` раньше окна, шаг — нет; `snap` и `steps` — раньше окна
    let c = pick("2026-12-07T10:20:00Z").await;
    let ids: Vec<&str> = c.iter().map(|c| c.session_id.as_str()).collect();
    assert_eq!(ids, ["both"]);
    // своя сессия не кандидат
    let c = digest_candidates(&db, g, Some("both"), t("2026-12-07T00:00:00Z"), 1)
        .await
        .unwrap();
    assert_eq!(c[0].session_id, "snap");
}
