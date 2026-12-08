//! Снимок сессии (`session_snapshots`, спецификация M6 §8а, миграция 0025): запись с
//! перезаписью, чтение, срок хранения и удаление вместе с сессией.
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use zam_core::Id;
use zam_core::snapshot::{SnapCommand, SnapStatus, SnapTrigger, SnapshotData};
use zam_store::{
    DataDir, Db, SessionTouch, SnapshotRow, StoreError, UserDbs, digest_candidates, end_session,
    gc_sessions, gc_snapshots, get_session, get_snapshot, put_snapshot, touch_session,
};

async fn db(name: &str) -> (DataDir, Db) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("snapshots-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let dd = DataDir::open(&dir).unwrap();
    let db = UserDbs::new(dd.users_dir()).get(Id::new()).await.unwrap();
    (dd, db)
}

async fn session(db: &Db, id: &str) {
    let s = SessionTouch {
        id: id.into(),
        ..SessionTouch::default()
    };
    touch_session(db, &s).await.unwrap();
}

/// Время с точностью хранения (микросекунды).
fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn row(session: &str, taken_at: &str, trigger: SnapTrigger) -> SnapshotRow {
    SnapshotRow {
        session_id: session.into(),
        taken_at: ts(taken_at),
        trigger,
        agent: Some("claude".into()),
        status: SnapStatus::Complete,
        skipped: 0,
        bytes: 120,
        data: SnapshotData {
            compact_summary: Some("## Current Work\nМиграция 0025.".into()),
            prompts: vec!["сделай миграцию".into()],
            files: vec!["crates/zam-store/src/sessions.rs".into()],
            commands: vec![
                SnapCommand {
                    cmd: "cargo test".into(),
                    failed: Some(true),
                },
                SnapCommand {
                    cmd: "git status".into(),
                    failed: None,
                },
            ],
            ..SnapshotData::default()
        },
    }
}

/// Итог субагента (M8.8): снимок запасного пути (`source: post_tool` — только ответ инструмента
/// делегирования) не заменяет снимок `SubagentStop` той же сессии даже более новый (у Kimi Code
/// оба приходят почти одновременно, и частичный мог затереть полный); наоборот — заменяет, как
/// обычно; повтор `SubagentStop` — тоже.
#[tokio::test]
async fn subagent_post_tool_never_replaces_subagent_stop() {
    use zam_core::snapshot::{SubagentData, SubagentSource};
    let (_dd, db) = db("sub-source").await;
    let sub = |at: &str, source: SubagentSource, result: &str| SnapshotRow {
        data: SnapshotData {
            subagent: Some(SubagentData {
                result: Some(result.into()),
                source,
                ..SubagentData::default()
            }),
            ..SnapshotData::default()
        },
        ..row("p:agent-0", at, SnapTrigger::Stop)
    };
    session(&db, "p:agent-0").await;
    let full = sub(
        "2026-12-02T12:41:36.490Z",
        SubagentSource::SubagentStop,
        "полный",
    );
    assert!(put_snapshot(&db, &full).await.unwrap());
    let late = sub(
        "2026-12-02T12:41:36.501Z",
        SubagentSource::PostTool,
        "частичный",
    );
    assert!(!put_snapshot(&db, &late).await.unwrap());
    assert_eq!(get_snapshot(&db, "p:agent-0").await.unwrap(), Some(full));
    let again = sub(
        "2026-12-02T12:45:00Z",
        SubagentSource::SubagentStop,
        "повтор",
    );
    assert!(put_snapshot(&db, &again).await.unwrap());
    // обратный порядок: снимок запасного пути, затем `SubagentStop` — заменяет
    session(&db, "q:agent-1").await;
    let first = SnapshotRow {
        session_id: "q:agent-1".into(),
        ..sub(
            "2026-12-02T12:41:36Z",
            SubagentSource::PostTool,
            "частичный",
        )
    };
    assert!(put_snapshot(&db, &first).await.unwrap());
    let then = SnapshotRow {
        session_id: "q:agent-1".into(),
        ..sub(
            "2026-12-02T12:41:37Z",
            SubagentSource::SubagentStop,
            "полный",
        )
    };
    assert!(put_snapshot(&db, &then).await.unwrap());
    assert_eq!(get_snapshot(&db, "q:agent-1").await.unwrap(), Some(then));
}

/// Снимок сессии один: повторная запись заменяет прежний целиком; чтение возвращает то, что
/// записано; снимка нет — `None`; сессии нет — `NotFound`, ничего не записано.
#[tokio::test]
async fn snapshot_put_overwrites() {
    let (_dd, db) = db("put").await;
    session(&db, "s1").await;
    assert_eq!(get_snapshot(&db, "s1").await.unwrap(), None);
    let first = row("s1", "2026-11-05T10:00:00.123456Z", SnapTrigger::Stop);
    put_snapshot(&db, &first).await.unwrap();
    assert_eq!(get_snapshot(&db, "s1").await.unwrap(), Some(first));
    let second = SnapshotRow {
        trigger: SnapTrigger::PostCompact,
        agent: None,
        status: SnapStatus::Partial,
        skipped: 3,
        bytes: 40,
        data: SnapshotData {
            prompts: vec!["дальше".into()],
            ..SnapshotData::default()
        },
        ..row("s1", "2026-11-05T11:00:00.000001Z", SnapTrigger::Stop)
    };
    assert!(put_snapshot(&db, &second).await.unwrap());
    assert_eq!(get_snapshot(&db, "s1").await.unwrap(), Some(second.clone()));
    // снимок старше хранимого (опоздавшая очередь клиента) новый не затирает
    let older = row("s1", "2026-11-05T10:59:59.999999Z", SnapTrigger::Stop);
    assert!(!put_snapshot(&db, &older).await.unwrap());
    assert_eq!(get_snapshot(&db, "s1").await.unwrap(), Some(second));
    let n: i64 = db
        .read(|c| Ok(c.query_row("SELECT count(*) FROM session_snapshots", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(n, 1);
    // `data` — JSON нейтрального снимка (§8а): без `compact_summary`, `failed` — только где есть
    let data: String = db
        .read(|c| Ok(c.query_row("SELECT data FROM session_snapshots", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(data, r#"{"prompts":["дальше"],"files":[],"commands":[]}"#);
    let r = put_snapshot(
        &db,
        &row("нет", "2026-11-05T10:00:00Z", SnapTrigger::Manual),
    )
    .await;
    assert!(matches!(r, Err(StoreError::NotFound)), "{r:?}");
    assert_eq!(get_snapshot(&db, "нет").await.unwrap(), None);
    assert!(get_session(&db, "нет").await.unwrap().is_none());
}

/// Срок хранения снимков (`snapshot.keep_days`): удаляются снятые раньше `cutoff`, сессии
/// остаются.
#[tokio::test]
async fn gc_snapshots_by_cutoff() {
    let (_dd, db) = db("gc").await;
    session(&db, "old").await;
    session(&db, "new").await;
    put_snapshot(&db, &row("old", "2026-10-01T00:00:00Z", SnapTrigger::Stop))
        .await
        .unwrap();
    put_snapshot(
        &db,
        &row("new", "2026-11-01T00:00:00Z", SnapTrigger::SessionEnd),
    )
    .await
    .unwrap();
    assert_eq!(
        gc_snapshots(&db, ts("2026-09-01T00:00:00Z")).await.unwrap(),
        0
    );
    assert_eq!(
        gc_snapshots(&db, ts("2026-10-15T00:00:00Z")).await.unwrap(),
        1
    );
    assert_eq!(get_snapshot(&db, "old").await.unwrap(), None);
    assert!(get_snapshot(&db, "new").await.unwrap().is_some());
    assert!(get_session(&db, "old").await.unwrap().is_some());
}

/// `gc_sessions` удаляет снимок вместе с сессией (каскада по внешнему ключу нет, таблица — в
/// явном списке §8а); снимок свежей сессии остаётся.
#[tokio::test]
async fn gc_sessions_drops_snapshots() {
    let (_dd, db) = db("gc-sessions").await;
    session(&db, "old").await;
    session(&db, "fresh").await;
    for s in ["old", "fresh"] {
        put_snapshot(&db, &row(s, "2026-11-05T00:00:00Z", SnapTrigger::Stop))
            .await
            .unwrap();
    }
    let later = Timestamp::now() + SignedDuration::from_hours(24 * 31);
    db.write(move |t| {
        t.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE id = 'fresh'",
            [zam_store::time::fmt_ts(later)],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let cutoff = later - SignedDuration::from_hours(24 * 30);
    assert_eq!(gc_sessions(&db, cutoff).await.unwrap(), 1);
    assert_eq!(get_snapshot(&db, "old").await.unwrap(), None);
    assert!(get_session(&db, "old").await.unwrap().is_none());
    assert!(get_snapshot(&db, "fresh").await.unwrap().is_some());
}

/// §8а (решение владельца 2026-11-10): в дайджест идёт только снимок незавершённой сессии.
/// «Оборванная A, затем завершённая B» — завершённые не выбираются в самом запросе, остаётся
/// снимок A, а не пусто. Завершена — `ended_at` (E: отметка снята — снимок выбирается) или снимок
/// повода `session_end` без `ended_at` (D: следующий снимок другого повода — выбирается). Своя
/// сессия (`except`), другое решение и снимки раньше `since` не выбираются.
#[tokio::test]
async fn digest_snapshot_skips_ended_sessions() {
    let (_dd, db) = db("digest-ended").await;
    let guid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e17";
    for id in ["A", "B", "C", "D", "E"] {
        let s = SessionTouch {
            id: id.into(),
            solution_guid: Some(guid.parse().unwrap()),
            ..SessionTouch::default()
        };
        touch_session(&db, &s).await.unwrap();
    }
    session(&db, "other").await;
    for (id, at, trigger) in [
        ("A", "2026-11-05T09:00:00Z", SnapTrigger::Stop),
        ("B", "2026-11-05T10:00:00Z", SnapTrigger::SessionEnd),
        ("D", "2026-11-05T10:30:00Z", SnapTrigger::SessionEnd),
        ("E", "2026-11-05T10:45:00Z", SnapTrigger::Stop),
        ("other", "2026-11-05T11:00:00Z", SnapTrigger::Stop),
    ] {
        put_snapshot(&db, &row(id, at, trigger)).await.unwrap();
    }
    for id in ["B", "E"] {
        assert!(end_session(&db, id, true, None).await.unwrap());
    }
    let since = ts("2026-11-04T00:00:00Z");
    let pick = |except: Option<&'static str>| {
        let db = db.clone();
        async move {
            digest_candidates(&db, guid, except, since, 1)
                .await
                .unwrap()
                .into_iter()
                .next()
                .map(|c| c.session_id)
        }
    };
    // B и E завершены (`ended_at`), D — снимок `session_end`: остаётся оборванная A
    assert_eq!(pick(Some("C")).await.as_deref(), Some("A"));
    assert_eq!(pick(None).await.as_deref(), Some("A"));
    assert_eq!(pick(Some("A")).await, None);
    // окно: снимки раньше `since` не выбираются
    let late = ts("2026-11-05T09:30:00Z");
    assert!(
        digest_candidates(&db, guid, None, late, 1)
            .await
            .unwrap()
            .is_empty()
    );
    // отметка конца снята (сессию продолжили): E — обычная незавершённая, её снимок последний
    assert!(end_session(&db, "E", false, None).await.unwrap());
    assert_eq!(pick(Some("C")).await.as_deref(), Some("E"));
    // у B отметка снята, но последний снимок — `session_end`: по-прежнему завершённая
    assert!(end_session(&db, "B", false, None).await.unwrap());
    assert_eq!(pick(Some("E")).await.as_deref(), Some("A"));
    // D сняла снимок другого повода (работа продолжилась и оборвалась) — выбирается
    put_snapshot(&db, &row("D", "2026-11-05T11:30:00Z", SnapTrigger::Stop))
        .await
        .unwrap();
    assert_eq!(pick(Some("C")).await.as_deref(), Some("D"));
    // M8.8.2: сессия субагента (её снимок — итог субагента, без отметки конца) — не оборванная
    // работа человека: её итог — в «Прошлой работе» под родителем
    let s = SessionTouch {
        id: "D:agent-0".into(),
        solution_guid: Some(guid.parse().unwrap()),
        parent_id: Some("D".into()),
        ..SessionTouch::default()
    };
    touch_session(&db, &s).await.unwrap();
    put_snapshot(
        &db,
        &row("D:agent-0", "2026-11-05T11:40:00Z", SnapTrigger::Stop),
    )
    .await
    .unwrap();
    assert_eq!(pick(Some("C")).await.as_deref(), Some("D"));
}

/// Сессия субагента `id` родителя `parent`.
async fn child(db: &Db, id: &str, parent: &str) {
    let s = SessionTouch {
        id: id.into(),
        parent_id: Some(parent.into()),
        agent_type: Some("Explore".into()),
        ..SessionTouch::default()
    };
    touch_session(db, &s).await.unwrap();
}

/// Снимок сессии `id` в `at`; `result` — итог субагента (`None` — снимок без итога).
async fn sub_snap(db: &Db, id: &str, at: &str, result: Option<&str>) {
    let mut r = row(id, at, SnapTrigger::Stop);
    r.data.subagent = result.map(|t| zam_core::snapshot::SubagentData {
        result: Some(t.into()),
        ..Default::default()
    });
    put_snapshot(db, &r).await.unwrap();
}

/// Итоги субагентов (M8.8): прямые дети нескольких родителей — по квоте на родителя, свежие
/// первыми, только снимки с `subagent`; все потомки одной сессии — с внуками, без самой сессии и
/// без зацикливания; предел.
#[tokio::test]
async fn subagent_snapshots_by_parent_and_tree() {
    use zam_store::{subagent_handoff, subagent_snapshots};
    let (_dd, db) = db("subagents").await;
    for p in ["p1", "p2", "p3"] {
        session(&db, p).await;
    }
    for (id, parent, at, res) in [
        ("p1:a", "p1", "2026-11-05T10:00:00Z", Some("a")),
        ("p1:b", "p1", "2026-11-05T10:02:00Z", Some("b")),
        ("p1:c", "p1", "2026-11-05T10:01:00Z", Some("c")),
        ("p1:d", "p1", "2026-11-05T10:03:00Z", None),
        ("p2:a", "p2", "2026-11-05T09:00:00Z", Some("p2a")),
        ("p1:b:x", "p1:b", "2026-11-05T10:05:00Z", Some("внук")),
    ] {
        child(&db, id, parent).await;
        sub_snap(&db, id, at, res).await;
    }
    child(&db, "p1:e", "p1").await; // без снимка
    let got = subagent_handoff(&db, &["p1".into(), "p2".into(), "p3".into()], 2)
        .await
        .unwrap();
    let ids: Vec<&str> = got.iter().map(|s| s.session.id.as_str()).collect();
    assert_eq!(ids, ["p1:b", "p1:c", "p2:a"]);
    assert_eq!(got[0].session.parent_id.as_deref(), Some("p1"));
    assert_eq!(got[0].session.agent_type.as_deref(), Some("Explore"));
    let res = got[0]
        .snapshot
        .data
        .subagent
        .as_ref()
        .unwrap()
        .result
        .as_deref();
    assert_eq!(res, Some("b"));
    assert!(subagent_handoff(&db, &[], 2).await.unwrap().is_empty());
    assert!(
        subagent_handoff(&db, &["p1".into()], 0)
            .await
            .unwrap()
            .is_empty()
    );
    let tree = subagent_snapshots(&db, "p1", 10).await.unwrap();
    let ids: Vec<&str> = tree.iter().map(|s| s.session.id.as_str()).collect();
    assert_eq!(ids, ["p1:b:x", "p1:b", "p1:c", "p1:a"]);
    let ids: Vec<String> = subagent_snapshots(&db, "p1", 2)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.session.id)
        .collect();
    assert_eq!(ids, ["p1:b:x", "p1:b"]);
    // цикл родителей не зацикливает обход; сама сессия — не свой потомок
    child(&db, "c1", "c2").await;
    child(&db, "c2", "c1").await;
    sub_snap(&db, "c1", "2026-11-05T11:00:00Z", Some("c1")).await;
    sub_snap(&db, "c2", "2026-11-05T11:01:00Z", Some("c2")).await;
    let ids: Vec<String> = subagent_snapshots(&db, "c1", 10)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.session.id)
        .collect();
    assert_eq!(ids, ["c2"]);
}

/// Признак (а) раздела снимка (§8а) — запись в память после снимка другой сессией решения — не
/// считает записей потомков сессии снимка любой глубины (субагент субагента; M8.10, наблюдение
/// рецензии T11: живость — по всему дереву, `writes_after` — тоже); чужая сессия решения — считает;
/// сессия другого решения и запись раньше момента — нет.
#[tokio::test]
async fn writes_after_skips_whole_subagent_tree() {
    use zam_store::{add_memory_write, writes_after};
    let (_dd, db) = db("writes-after-tree").await;
    let guid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e18";
    let touch = |id: &str, parent: Option<&str>, sol: Option<&str>| SessionTouch {
        id: id.into(),
        parent_id: parent.map(str::to_string),
        solution_guid: sol.map(|g| g.parse().unwrap()),
        ..SessionTouch::default()
    };
    let before = Timestamp::now() - SignedDuration::from_hours(1);
    touch_session(&db, &touch("P", None, Some(guid)))
        .await
        .unwrap();
    // субагент и его субагент пишут в память после момента снимка
    add_memory_write(&db, &touch("P:c", Some("P"), Some(guid)))
        .await
        .unwrap();
    add_memory_write(&db, &touch("P:g", Some("P:c"), Some(guid)))
        .await
        .unwrap();
    assert!(!writes_after(&db, guid, "P", before).await.unwrap());
    // сессия другого решения — не в счёт
    add_memory_write(
        &db,
        &touch("Y", None, Some("0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e19")),
    )
    .await
    .unwrap();
    assert!(!writes_after(&db, guid, "P", before).await.unwrap());
    // другая сессия решения — признак есть; запись раньше момента — нет
    add_memory_write(&db, &touch("X", None, Some(guid)))
        .await
        .unwrap();
    assert!(writes_after(&db, guid, "P", before).await.unwrap());
    let later = Timestamp::now() + SignedDuration::from_hours(1);
    assert!(!writes_after(&db, guid, "P", later).await.unwrap());
    // для сессии X внук P — чужая работа
    assert!(writes_after(&db, guid, "X", before).await.unwrap());
}
