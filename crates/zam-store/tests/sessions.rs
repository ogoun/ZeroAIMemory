//! Сессии агентов, выданное сессии (`session_seen`) и показы/оценки (`usage`) — §6.3, §9.3,
//! §10.5 (задача 5 M4).
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{
    DataDir, SeenItem, SeenKey, SeenTarget, SessionFilter, SessionTouch, UsageEvent, UsageKind,
    UsageSource, UserDbs, WHOLE_TARGET, add_memory_write, end_session, gc_sessions, get_session,
    latest_session, list_sessions, mark_seen, record_usage, register_session, seen_revs,
    touch_session, tree_last_seen, usage_counts,
};

fn datadir(name: &str) -> DataDir {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("sessions-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    DataDir::open(&dir).unwrap()
}

async fn db(name: &str) -> (DataDir, zam_store::Db) {
    let dd = datadir(name);
    let db = UserDbs::new(dd.users_dir()).get(Id::new()).await.unwrap();
    (dd, db)
}

fn touch(id: &str) -> SessionTouch {
    SessionTouch {
        id: id.into(),
        ..SessionTouch::default()
    }
}

fn node(id: Id) -> TargetRef {
    TargetRef {
        kind: TargetKind::Node,
        id,
    }
}

/// Первое касание создаёт сессию, следующие обновляют `last_seen_at` и дописывают известные
/// поля, не стирая прежние; запись в память увеличивает `memory_writes` и тоже создаёт сессию.
#[tokio::test]
async fn touch_session_upsert() {
    let (_dd, db) = db("upsert").await;
    let tok = Id::new();
    touch_session(
        &db,
        &SessionTouch {
            id: "s1".into(),
            token_id: Some(tok),
            agent: Some("claude-code".into()),
            machine: Some("box".into()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    let first = get_session(&db, "s1").await.unwrap().unwrap();
    assert_eq!(first.started_at, first.last_seen_at);
    assert_eq!(first.memory_writes, 0);
    assert_eq!(first.ended_at, None);
    touch_session(
        &db,
        &SessionTouch {
            id: "s1".into(),
            area: Some("services/parser".into()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    let s = get_session(&db, "s1").await.unwrap().unwrap();
    assert_eq!(s.started_at, first.started_at);
    assert!(s.last_seen_at >= first.last_seen_at);
    assert_eq!(s.token_id, Some(tok));
    assert_eq!(s.agent.as_deref(), Some("claude-code"));
    assert_eq!(s.machine.as_deref(), Some("box"));
    assert_eq!(s.area.as_deref(), Some("services/parser"));

    add_memory_write(&db, &touch("s1")).await.unwrap();
    add_memory_write(&db, &touch("s1")).await.unwrap();
    assert_eq!(
        get_session(&db, "s1").await.unwrap().unwrap().memory_writes,
        2
    );
    // сессии ещё нет — запись в память создаёт её с счётчиком 1
    add_memory_write(&db, &touch("s2")).await.unwrap();
    assert_eq!(
        get_session(&db, "s2").await.unwrap().unwrap().memory_writes,
        1
    );

    assert!(end_session(&db, "s1", true, None).await.unwrap());
    assert!(
        get_session(&db, "s1")
            .await
            .unwrap()
            .unwrap()
            .ended_at
            .is_some()
    );
    assert!(!end_session(&db, "нет", true, None).await.unwrap());
    assert_eq!(get_session(&db, "нет").await.unwrap(), None);

    // свежие — первыми (конец сессии — тоже обращение к ней)
    let ids: Vec<String> = list_sessions(&db, SessionFilter::default(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, ["s1", "s2"]);
    let g: zam_core::SolutionGuid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e51".parse().unwrap();
    touch_session(
        &db,
        &SessionTouch {
            id: "s3".into(),
            solution_guid: Some(g.clone()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    let by_solution = SessionFilter {
        solution: Some(&g),
        ..SessionFilter::default()
    };
    let only: Vec<String> = list_sessions(&db, by_solution, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(only, ["s3"]);
    assert_eq!(
        list_sessions(&db, SessionFilter::default(), 2)
            .await
            .unwrap()
            .len(),
        2
    );

    // пустой и слишком длинный id — отказ
    for bad in [String::new(), "я".repeat(129)] {
        assert!(touch_session(&db, &touch(&bad)).await.is_err());
    }
}

/// Отбор по родителю (M7 §5.8 п. 1): сессии субагентов этой сессии и их субагентов (потомки по
/// `parent_id`, круг правок 1 задачи 9 M7.2), свежие первыми; сама сессия и субагенты другой сессии
/// в ответ не входят; самоссылка (`parent_id = id`) и цикл не прибавляют сессию к самой себе и не
/// зацикливают; вместе с решением — оба условия.
#[tokio::test]
async fn list_sessions_parent_filter() {
    let (_dd, db) = db("parent").await;
    let g: zam_core::SolutionGuid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e51".parse().unwrap();
    let sub = |id: &str, parent: &str, solution: Option<&zam_core::SolutionGuid>| SessionTouch {
        id: id.into(),
        parent_id: Some(parent.into()),
        agent_type: Some("Explore".into()),
        solution_guid: solution.cloned(),
        ..SessionTouch::default()
    };
    touch_session(&db, &touch("s")).await.unwrap();
    touch_session(&db, &sub("s:a1", "s", Some(&g)))
        .await
        .unwrap();
    touch_session(&db, &sub("t:b1", "t", None)).await.unwrap();
    touch_session(&db, &sub("s:a1:c1", "s:a1", None))
        .await
        .unwrap();
    // обращение позже — первым
    std::thread::sleep(std::time::Duration::from_millis(5));
    touch_session(&db, &sub("s:a2", "s", None)).await.unwrap();
    async fn ids(db: &zam_store::Db, f: SessionFilter<'_>) -> Vec<String> {
        let list = list_sessions(db, f, 10).await.unwrap();
        list.into_iter().map(|s| s.id).collect()
    }
    let of = |parent| SessionFilter {
        parent: Some(parent),
        ..SessionFilter::default()
    };
    // свежий — первым; внук `s:a1:c1` — среди потомков `s`
    let all = ids(&db, of("s")).await;
    assert_eq!(all[0], "s:a2", "{all:?}");
    let mut set = all.clone();
    set.sort_unstable();
    assert_eq!(set, ["s:a1", "s:a1:c1", "s:a2"]);
    assert_eq!(ids(&db, of("s:a1")).await, ["s:a1:c1"]);
    assert!(ids(&db, of("нет")).await.is_empty());
    // без отбора — все пять, как раньше
    assert_eq!(ids(&db, SessionFilter::default()).await.len(), 5);
    let both = SessionFilter {
        solution: Some(&g),
        parent: Some("s"),
    };
    assert_eq!(ids(&db, both).await, ["s:a1"]);
    // самоссылка: сессия — не свой субагент; цикл `x` ↔ `y` — конечен, без самой сессии
    touch_session(&db, &sub("loop", "loop", None))
        .await
        .unwrap();
    assert!(ids(&db, of("loop")).await.is_empty());
    touch_session(&db, &sub("x", "y", None)).await.unwrap();
    touch_session(&db, &sub("y", "x", None)).await.unwrap();
    touch_session(&db, &sub("x:k", "x", None)).await.unwrap();
    let mut x = ids(&db, of("x")).await;
    x.sort_unstable();
    assert_eq!(x, ["x:k", "y"]);
}

/// `mark_seen` сохраняет большую ревизию части цели; части (чанк, цель целиком), сессии и
/// владельцы баз различаются (решение контроллера R11).
#[tokio::test]
async fn mark_seen_keeps_latest_rev() {
    let (_dd, db) = db("seen").await;
    let (owner, other_owner, n) = (Id::new(), Id::new(), Id::new());
    let key = |owner_id, target: TargetRef, part: &str| SeenKey {
        owner_id,
        target: target.into(),
        part: part.into(),
    };
    let chunk = key(owner, node(n), "c1");
    let item = |k: &SeenKey, rev| SeenItem {
        key: k.clone(),
        rev,
    };
    // сессии нет — создаётся (вместе с полями касания)
    let s = SessionTouch {
        id: "a".into(),
        machine: Some("box".into()),
        ..SessionTouch::default()
    };
    mark_seen(&db, &s, &[item(&chunk, 3)]).await.unwrap();
    let got = get_session(&db, "a").await.unwrap().unwrap();
    assert_eq!(got.machine.as_deref(), Some("box"));
    mark_seen(&db, &s, &[item(&chunk, 5)]).await.unwrap();
    // старая ревизия позже не откатывает отметку
    mark_seen(&db, &s, &[item(&chunk, 4)]).await.unwrap();
    // пустой список только касается сессии
    mark_seen(&db, &touch("пустая"), &[]).await.unwrap();
    assert!(get_session(&db, "пустая").await.unwrap().is_some());
    let other_chunk = key(owner, node(n), "c2");
    let whole = key(owner, node(n), WHOLE_TARGET);
    let foreign = key(other_owner, node(n), "c1");
    let entry = key(
        owner,
        TargetRef {
            kind: TargetKind::Entry,
            id: n,
        },
        "c1",
    );
    let all = [
        chunk.clone(),
        other_chunk.clone(),
        whole.clone(),
        foreign,
        entry,
    ];
    let got = seen_revs(&db, "a", 0, &all).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[&chunk], 5);
    // цель целиком — своя часть
    mark_seen(&db, &s, &[item(&whole, 6)]).await.unwrap();
    let got = seen_revs(&db, "a", 0, &all).await.unwrap();
    assert_eq!((got[&chunk], got[&whole], got.len()), (5, 6, 2));
    assert!(seen_revs(&db, "b", 0, &[chunk]).await.unwrap().is_empty());
    assert!(seen_revs(&db, "a", 0, &[]).await.unwrap().is_empty());
}

/// Показ вложения (M5, задача 7) — ключ `blob` с sha256 и частью (`locator` или `chunk_id`):
/// пишется и читается, части и блобы различаются; sha256 не из 64 hex и документ вложения
/// (`TargetKind::Attachment`) — `BadInput`.
#[tokio::test]
async fn mark_seen_blob_parts() {
    let (_dd, db) = db("seen-blob").await;
    let owner = Id::new();
    let sha = "ab".repeat(32);
    let key = |sha: &str, part: &str| SeenKey {
        owner_id: owner,
        target: SeenTarget::Blob(sha.into()),
        part: part.into(),
    };
    let (p1, p2) = (key(&sha, "page:1"), key(&sha, "page:2"));
    let other = key(&"cd".repeat(32), "page:1");
    let s = touch("blob");
    mark_seen(
        &db,
        &s,
        &[SeenItem {
            key: p1.clone(),
            rev: 0,
        }],
    )
    .await
    .unwrap();
    let got = seen_revs(&db, "blob", 0, &[p1.clone(), p2, other])
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[&p1], 0);
    let kind: String = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT target_kind || '/' || target_id || '/' || part FROM session_seen",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(kind, format!("blob/{sha}/page:1"));
    for bad in [
        key("xyz", "page:1"),
        key(&"AB".repeat(32), "page:1"),
        SeenKey {
            owner_id: owner,
            target: TargetRef {
                kind: TargetKind::Attachment,
                id: Id::new(),
            }
            .into(),
            part: String::new(),
        },
    ] {
        let r = mark_seen(&db, &s, &[SeenItem { key: bad, rev: 0 }]).await;
        assert!(
            matches!(r, Err(zam_store::StoreError::BadInput(_))),
            "{r:?}"
        );
    }
}

/// Счётчики по событиям одной цели; события других целей не смешиваются.
#[tokio::test]
async fn usage_counts_by_event() {
    let (_dd, db) = db("usage").await;
    let (user, e1, e2) = (Id::new(), Id::new(), Id::new());
    let t1 = TargetRef {
        kind: TargetKind::Entry,
        id: e1,
    };
    let ev = |target, event, source| UsageEvent {
        user_id: user,
        session_id: Some("s".into()),
        target,
        event,
        source: Some(source),
    };
    for (event, source) in [
        (UsageKind::RecallShown, UsageSource::PreTool),
        (UsageKind::RecallShown, UsageSource::SessionStart),
        (UsageKind::RecallShown, UsageSource::Prompt),
        (UsageKind::Useful, UsageSource::Agent),
        (UsageKind::Useless, UsageSource::Webui),
        (UsageKind::Useless, UsageSource::Agent),
    ] {
        record_usage(&db, &ev(t1, event, source)).await.unwrap();
    }
    let t2 = TargetRef {
        kind: TargetKind::Entry,
        id: e2,
    };
    record_usage(&db, &ev(t2, UsageKind::Useful, UsageSource::Agent))
        .await
        .unwrap();
    let c = usage_counts(&db, t1).await.unwrap();
    assert_eq!((c.shown, c.useful, c.useless), (3, 1, 2));
    let c = usage_counts(&db, t2).await.unwrap();
    assert_eq!((c.shown, c.useful, c.useless), (0, 1, 0));
    let none = usage_counts(&db, node(Id::new())).await.unwrap();
    assert_eq!((none.shown, none.useful, none.useless), (0, 0, 0));
}

/// Сессии без обращений дольше срока удаляются вместе с выданным им; свежие остаются.
#[tokio::test]
async fn gc_sessions_by_last_seen() {
    let (_dd, db) = db("gc").await;
    let key = SeenKey {
        owner_id: Id::new(),
        target: node(Id::new()).into(),
        part: WHOLE_TARGET.into(),
    };
    let item = SeenItem {
        key: key.clone(),
        rev: 1,
    };
    mark_seen(&db, &touch("old"), &[item]).await.unwrap();
    touch_session(&db, &touch("fresh")).await.unwrap();
    let ttl = SignedDuration::from_hours(24 * 30);
    // через 29 дней никто не удаляется
    let soon = Timestamp::now() + SignedDuration::from_hours(24 * 29);
    assert_eq!(gc_sessions(&db, soon - ttl).await.unwrap(), 0);
    // «fresh» трогают позже — через 31 день от прежнего касания уходит только «old»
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
    assert_eq!(gc_sessions(&db, later - ttl).await.unwrap(), 1);
    assert_eq!(get_session(&db, "old").await.unwrap(), None);
    assert!(get_session(&db, "fresh").await.unwrap().is_some());
    assert!(seen_revs(&db, "old", 0, &[key]).await.unwrap().is_empty());
}

/// Переход схемы v12 → v13 на базе с данными: копия `bak-v12`, новые таблицы пусты и
/// работают, прежние данные на месте.
#[tokio::test]
async fn migrate_v12_to_v13() {
    const TS: &str = "2026-10-27T00:00:00.000000Z";
    let dd = datadir("mig-v13");
    let user = Id::new();
    let path = dd.user_db(&user);
    let space = Id::new();
    {
        let mut c = rusqlite::Connection::open(&path).unwrap();
        let v =
            zam_store::migrate::apply(&mut c, &path, &zam_store::USER_MIGRATIONS[..12]).unwrap();
        assert_eq!(v, 12);
        c.execute(
            "INSERT INTO spaces (id, kind, solution_guid, name, created_at)
             VALUES (?1, 'solution', 'g-m4-5', 'sol', ?2)",
            rusqlite::params![space, TS],
        )
        .unwrap();
    }
    let db = UserDbs::new(dd.users_dir()).get(user).await.unwrap();
    assert!(path.with_file_name(format!("{user}.db.bak-v12")).exists());
    let (ver, tables): (u32, i64) = db
        .read(|c| {
            Ok((
                c.query_row("PRAGMA user_version", [], |r| r.get(0))?,
                c.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                     AND name IN ('sessions', 'session_seen', 'usage')",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(ver, zam_store::USER_MIGRATIONS.len() as u32);
    assert_eq!(tables, 3);
    assert!(zam_store::get_space(&db, space).await.unwrap().is_some());
    assert!(
        list_sessions(&db, SessionFilter::default(), 10)
            .await
            .unwrap()
            .is_empty()
    );
    touch_session(&db, &touch("после-миграции")).await.unwrap();
    assert_eq!(
        list_sessions(&db, SessionFilter::default(), 10)
            .await
            .unwrap()
            .len(),
        1
    );
}

/// Последняя незавершённая сессия с обращением не раньше срока; с машиной — только этой
/// машины (R13: MCP без `X-Zam-Session`, задача 10 M4).
#[tokio::test]
async fn latest_session_by_machine_and_age() {
    let (_dd, db) = db("latest").await;
    let since = || Timestamp::now() - SignedDuration::from_hours(12);
    assert_eq!(
        latest_session(&db, None, None, since()).await.unwrap(),
        None
    );
    let on = |id: &str, m: &str| SessionTouch {
        id: id.into(),
        machine: Some(m.into()),
        ..SessionTouch::default()
    };
    touch_session(&db, &on("a", "box-1")).await.unwrap();
    touch_session(&db, &on("b", "box-2")).await.unwrap();
    let id = |s: Option<zam_store::Session>| s.map(|s| s.id);
    assert_eq!(
        id(latest_session(&db, None, None, since()).await.unwrap()).as_deref(),
        Some("b")
    );
    assert_eq!(
        id(latest_session(&db, Some("box-1"), None, since())
            .await
            .unwrap())
        .as_deref(),
        Some("a")
    );
    assert_eq!(
        latest_session(&db, Some("box-3"), None, since())
            .await
            .unwrap(),
        None
    );
    // с решением — только сессии этого решения
    let g1: zam_core::SolutionGuid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e71".parse().unwrap();
    let g2: zam_core::SolutionGuid = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e72".parse().unwrap();
    touch_session(
        &db,
        &SessionTouch {
            solution_guid: Some(g1.clone()),
            ..on("a", "box-1")
        },
    )
    .await
    .unwrap();
    assert_eq!(
        id(latest_session(&db, None, Some(&g1), since()).await.unwrap()).as_deref(),
        Some("a")
    );
    assert_eq!(
        latest_session(&db, None, Some(&g2), since()).await.unwrap(),
        None
    );
    assert_eq!(
        id(latest_session(&db, None, None, since()).await.unwrap()).as_deref(),
        Some("a")
    );
    touch_session(&db, &on("b", "box-2")).await.unwrap();
    // завершённая сессия не подходит
    assert!(end_session(&db, "b", true, None).await.unwrap());
    assert_eq!(
        id(latest_session(&db, None, None, since()).await.unwrap()).as_deref(),
        Some("a")
    );
    // старше срока — тоже
    let old = Timestamp::now() - SignedDuration::from_hours(13);
    db.write(move |t| {
        t.execute(
            "UPDATE sessions SET last_seen_at = ?1 WHERE id = 'a'",
            [zam_store::time::fmt_ts(old)],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(
        latest_session(&db, None, None, since()).await.unwrap(),
        None
    );
}

/// Сессия субагента (M4.5 §9.4, миграция 0017): `parent_id` и `agent_type` пишутся, повторное
/// касание без них их не стирает; длинный или с управляющими символами тип — ошибка ввода.
/// `session_tokens` удаляется вместе с сессией сроком хранения.
#[tokio::test]
async fn subagent_session_fields_and_tokens_gc() {
    let (_dd, db) = db("subagent").await;
    let sub = SessionTouch {
        id: "s1:a7".into(),
        parent_id: Some("s1".into()),
        agent_type: Some("Explore".into()),
        ..SessionTouch::default()
    };
    touch_session(&db, &sub).await.unwrap();
    touch_session(&db, &touch("s1:a7")).await.unwrap();
    let s = get_session(&db, "s1:a7").await.unwrap().unwrap();
    assert_eq!(s.parent_id.as_deref(), Some("s1"));
    assert_eq!(s.agent_type.as_deref(), Some("Explore"));
    let s = serde_json::to_value(&s).unwrap();
    assert_eq!(s["parent_id"], "s1");
    assert_eq!(s["agent_type"], "Explore");
    for bad in ["x".repeat(129), "a\u{7}b".to_string()] {
        let t = SessionTouch {
            agent_type: Some(bad),
            ..touch("s2")
        };
        assert!(touch_session(&db, &t).await.is_err());
    }
    db.write(|t| {
        t.execute(
            "INSERT INTO session_tokens (session_id, event, calls, tokens)
             VALUES ('s1:a7', 'brief', 1, 120)",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let later = Timestamp::now() + SignedDuration::from_hours(1);
    assert_eq!(gc_sessions(&db, later).await.unwrap(), 1);
    let n: i64 = db
        .read(|c| Ok(c.query_row("SELECT count(*) FROM session_tokens", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(n, 0);
}

/// Учёт выданного (M4.5 §9.5): `add_tokens` — одна выдача, `add_token_counts` — пачка, оба
/// прибавляются к прежнему и создают сессию; `mark_seen_with_tokens` пишет показ и учёт одной
/// транзакцией; некорректное имя события — ошибка ввода, ничего не записано.
#[tokio::test]
async fn session_tokens_accumulate() {
    let (_dd, db) = db("tokens").await;
    let s = touch("s-t");
    zam_store::add_tokens(&db, &s, "prompt", 30).await.unwrap();
    zam_store::add_tokens(&db, &s, "prompt", 12).await.unwrap();
    let c = |e: &str, calls, tokens| zam_store::TokenCount {
        event: e.into(),
        calls,
        tokens,
        reread_calls: 0,
    };
    zam_store::add_token_counts(&db, &s, &[c("pre_tool", 4, 50), c("brief", 0, 0)])
        .await
        .unwrap();
    let item = SeenItem {
        key: SeenKey {
            owner_id: Id::new(),
            target: node(Id::new()).into(),
            part: WHOLE_TARGET.into(),
        },
        rev: 1,
    };
    zam_store::mark_seen_with_tokens(&db, &s, &[item], &[c("session_start", 1, 900)])
        .await
        .unwrap();
    for bad in ["", "Prompt", "a-b", &"x".repeat(33)] {
        assert!(
            zam_store::add_tokens(&db, &s, bad, 1).await.is_err(),
            "{bad}"
        );
    }
    let t = zam_store::session_tokens(&db, "s-t").await.unwrap();
    let got: Vec<(&str, i64, i64)> = t
        .iter()
        .map(|(e, v)| (e.as_str(), v.calls, v.tokens))
        .collect();
    // пустая прибавка (`brief` 0/0) строки не заводит
    assert_eq!(
        got,
        [
            ("pre_tool", 4, 50),
            ("prompt", 2, 42),
            ("session_start", 1, 900)
        ]
    );
    assert!(get_session(&db, "s-t").await.unwrap().is_some());
    assert!(
        zam_store::session_tokens(&db, "нет")
            .await
            .unwrap()
            .is_empty()
    );
}

// ---------- M6, миграция 0025: эпохи `session_seen`, holdout, учёт без сессии ----------

/// Отметка цели целиком `n` владельца `owner` в эпохе `epoch` (ревизия `rev`).
async fn seen_in_epoch(db: &zam_store::Db, session: &str, epoch: u32, key: &SeenKey, rev: i64) {
    let s = SessionTouch {
        id: session.into(),
        epoch,
        ..SessionTouch::default()
    };
    let item = SeenItem {
        key: key.clone(),
        rev,
    };
    mark_seen(db, &s, &[item]).await.unwrap();
}

async fn seen_rows(db: &zam_store::Db, session: &'static str) -> Vec<(u32, i64)> {
    db.read(move |c| {
        let mut st =
            c.prepare("SELECT epoch, rev FROM session_seen WHERE session_id = ?1 ORDER BY epoch")?;
        let rows = st.query_map([session], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .await
    .unwrap()
}

/// Спецификация M6 §7.2: новая эпоха (`bump_epoch`) скрывает отметки прежних от `seen_revs`, но
/// они хранятся (аналитика); отметка в новой эпохе — своя строка; эпоха растёт на 1 за вызов,
/// сессия без касаний создаётся; `session_epoch` неизвестной сессии — 0.
#[tokio::test]
async fn bump_epoch_hides_old_marks() {
    let (_dd, db) = db("epoch").await;
    let key = SeenKey {
        owner_id: Id::new(),
        target: node(Id::new()).into(),
        part: WHOLE_TARGET.into(),
    };
    assert_eq!(zam_store::session_epoch(&db, "e").await.unwrap(), 0);
    seen_in_epoch(&db, "e", 0, &key, 3).await;
    let k = std::slice::from_ref(&key);
    assert_eq!(seen_revs(&db, "e", 0, k).await.unwrap()[&key], 3);
    assert_eq!(zam_store::bump_epoch(&db, "e").await.unwrap(), 1);
    assert_eq!(zam_store::session_epoch(&db, "e").await.unwrap(), 1);
    assert!(seen_revs(&db, "e", 1, k).await.unwrap().is_empty());
    // прежняя эпоха хранится
    assert_eq!(seen_revs(&db, "e", 0, k).await.unwrap()[&key], 3);
    seen_in_epoch(&db, "e", 1, &key, 2).await;
    assert_eq!(seen_revs(&db, "e", 1, k).await.unwrap()[&key], 2);
    // повтор в той же эпохе — та же строка, большая ревизия
    seen_in_epoch(&db, "e", 1, &key, 1).await;
    assert_eq!(seen_rows(&db, "e").await, [(0, 3), (1, 2)]);
    // эпоха касанием не меняется и не откатывается
    touch_session(&db, &touch("e")).await.unwrap();
    assert_eq!(zam_store::session_epoch(&db, "e").await.unwrap(), 1);
    assert_eq!(zam_store::bump_epoch(&db, "e").await.unwrap(), 2);
    // сессии нет — создаётся с эпохой 1
    assert_eq!(zam_store::bump_epoch(&db, "new").await.unwrap(), 1);
    assert!(get_session(&db, "new").await.unwrap().is_some());
    assert!(zam_store::bump_epoch(&db, " ").await.is_err());
}

/// §7.2, исключение — показ идей: `seen_entry_ids` (а за ним `any_idea`) видит отметку любой
/// эпохи сессии, одна запись в двух эпохах — один id.
#[tokio::test]
async fn seen_ideas_ignore_epoch() {
    let (_dd, db) = db("ideas-epoch").await;
    let owner = Id::new();
    let (idea, other) = (Id::new(), Id::new());
    let key = |id| SeenKey {
        owner_id: owner,
        target: TargetRef {
            kind: TargetKind::Entry,
            id,
        }
        .into(),
        part: zam_store::RECALL_PART.into(),
    };
    seen_in_epoch(&db, "i", 0, &key(idea), 1).await;
    zam_store::bump_epoch(&db, "i").await.unwrap();
    let ids = zam_store::seen_entry_ids(&db, "i", owner, zam_store::RECALL_PART)
        .await
        .unwrap();
    assert_eq!(ids, [idea]);
    seen_in_epoch(&db, "i", 1, &key(idea), 1).await;
    seen_in_epoch(&db, "i", 1, &key(other), 1).await;
    let mut ids = zam_store::seen_entry_ids(&db, "i", owner, zam_store::RECALL_PART)
        .await
        .unwrap();
    ids.sort();
    let mut want = vec![idea, other];
    want.sort();
    assert_eq!(ids, want);
}

/// M7.1 §4.5 п. 1: показ очереди разбора сессии в эпоху — отметки части `REVIEW_QUEUE_PART`
/// (цель — первая идея очереди, ревизия — число идей очереди при показе): число и время
/// **последнего** показа (ревью задачи 4, Minor 1), в том числе меньшее прежнего и с той же первой
/// идеей; подсказки (`RECALL_PART`), чужой владелец и прежние эпохи не видны.
#[tokio::test]
async fn review_queue_shown_by_epoch() {
    let (_dd, db) = db("queue-shown").await;
    let owner = Id::new();
    let (first, next) = (Id::new(), Id::new());
    let key = |owner, id, part: &str| SeenKey {
        owner_id: owner,
        target: TargetRef {
            kind: TargetKind::Entry,
            id,
        }
        .into(),
        part: part.into(),
    };
    let queue = zam_store::REVIEW_QUEUE_PART;
    let shown = |epoch| zam_store::review_queue_shown(&db, "q", owner, epoch);
    assert_eq!(shown(0).await.unwrap(), None);
    seen_in_epoch(&db, "q", 0, &key(owner, first, zam_store::RECALL_PART), 7).await;
    seen_in_epoch(&db, "q", 0, &key(Id::new(), first, queue), 9).await;
    assert_eq!(shown(0).await.unwrap(), None);
    seen_in_epoch(&db, "q", 0, &key(owner, first, queue), 20).await;
    let a = shown(0).await.unwrap().unwrap();
    assert_eq!(a.total, 20);
    // показ с той же первой идеей и меньшей очередью — число последнего показа, не большее
    seen_in_epoch(&db, "q", 0, &key(owner, first, queue), 5).await;
    let b = shown(0).await.unwrap().unwrap();
    assert_eq!(b.total, 5);
    assert!(b.at > a.at, "{b:?} {a:?}");
    // показ с другой первой идеей — тоже последний
    seen_in_epoch(&db, "q", 0, &key(owner, next, queue), 3).await;
    let c = shown(0).await.unwrap().unwrap();
    assert_eq!(c.total, 3);
    assert!(c.at > b.at, "{c:?} {b:?}");
    // отметка подсказки по-прежнему хранит большую ревизию
    seen_in_epoch(&db, "q", 0, &key(owner, first, zam_store::RECALL_PART), 2).await;
    let recall = key(owner, first, zam_store::RECALL_PART);
    let revs = seen_revs(&db, "q", 0, std::slice::from_ref(&recall)).await;
    assert_eq!(revs.unwrap()[&recall], 7);
    zam_store::bump_epoch(&db, "q").await.unwrap();
    assert_eq!(shown(1).await.unwrap(), None);
    seen_in_epoch(&db, "q", 1, &key(owner, next, queue), 2).await;
    assert_eq!(shown(1).await.unwrap().unwrap().total, 2);
    assert_eq!(shown(0).await.unwrap().unwrap().total, 3);
}

/// `holdout` сессии (§12): ставится и снимается, сессии нет — создаётся.
#[tokio::test]
async fn set_holdout_flag() {
    let (_dd, db) = db("holdout").await;
    let holdout = |db: &zam_store::Db| {
        let db = db.clone();
        async move {
            db.read(|c| {
                Ok(
                    c.query_row("SELECT holdout FROM sessions WHERE id = 'h'", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                )
            })
            .await
            .unwrap()
        }
    };
    zam_store::set_holdout(&db, "h", true).await.unwrap();
    assert_eq!(holdout(&db).await, 1);
    touch_session(&db, &touch("h")).await.unwrap();
    assert_eq!(holdout(&db).await, 1);
    zam_store::set_holdout(&db, "h", false).await.unwrap();
    assert_eq!(holdout(&db).await, 0);
    assert!(zam_store::set_holdout(&db, "", true).await.is_err());
}

/// Учёт без сессии (`tokens_unattributed`, §7.1): UPSERT прибавляет к строке `(day, event)`,
/// другие день и событие — свои строки; некорректное событие — ошибка ввода.
#[tokio::test]
async fn unattributed_upsert_adds() {
    let (_dd, db) = db("unattributed").await;
    let d1 = jiff::civil::date(2026, 11, 5);
    let d2 = jiff::civil::date(2026, 11, 6);
    zam_store::add_unattributed(&db, d1, "mcp", 1, 100)
        .await
        .unwrap();
    zam_store::add_unattributed(&db, d1, "mcp", 2, 50)
        .await
        .unwrap();
    zam_store::add_unattributed(&db, d1, "search", 1, 7)
        .await
        .unwrap();
    zam_store::add_unattributed(&db, d2, "mcp", 1, 1)
        .await
        .unwrap();
    assert!(
        zam_store::add_unattributed(&db, d1, "Bad-Event", 1, 1)
            .await
            .is_err()
    );
    let rows: Vec<(String, String, i64, i64)> = db
        .read(|c| {
            let mut st = c.prepare(
                "SELECT day, event, calls, tokens FROM tokens_unattributed ORDER BY day, event",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    let s = |v: &str| v.to_string();
    assert_eq!(
        rows,
        [
            (s("2026-11-05"), s("mcp"), 3, 150),
            (s("2026-11-05"), s("search"), 1, 7),
            (s("2026-11-06"), s("mcp"), 1, 1),
        ]
    );
    // чтение с суток (M6 задача 3): свежие первыми, внутри суток — по событию
    let row = |d: &str, e: &str, calls, tokens| zam_store::UnattributedRow {
        day: s(d),
        event: s(e),
        calls,
        tokens,
    };
    assert_eq!(
        zam_store::unattributed_tokens(&db, d1).await.unwrap(),
        [
            row("2026-11-06", "mcp", 1, 1),
            row("2026-11-05", "mcp", 3, 150),
            row("2026-11-05", "search", 1, 7),
        ]
    );
    assert_eq!(
        zam_store::unattributed_tokens(&db, d2).await.unwrap(),
        [row("2026-11-06", "mcp", 1, 1)]
    );
    // id `unattributed` занят путём `GET /sessions/unattributed` (ревью задачи 3, M3)
    assert!(zam_store::check_session_id("unattributed").is_err());
    assert!(zam_store::check_session_id(" unattributed ").is_err());
    assert!(zam_store::check_session_id("unattributed-1").is_ok());
}

// ---------- M6, задача 7a: показ без эпохи, счётчик повторной выдачи ----------

/// `seen_revs_any_epoch` (подсказки-идеи `prompt`, M6 §7.2): отметка любой эпохи сессии —
/// большая ревизия; чужая сессия и неотмеченное — нет в ответе.
#[tokio::test]
async fn seen_revs_any_epoch_takes_max() {
    let (_dd, db) = db("any-epoch").await;
    let key = SeenKey {
        owner_id: Id::new(),
        target: node(Id::new()).into(),
        part: WHOLE_TARGET.into(),
    };
    let other = SeenKey {
        part: "chunk".into(),
        ..key.clone()
    };
    seen_in_epoch(&db, "a", 0, &key, 2).await;
    seen_in_epoch(&db, "a", 3, &key, 5).await;
    seen_in_epoch(&db, "b", 0, &other, 1).await;
    let keys = [key.clone(), other.clone()];
    let m = zam_store::seen_revs_any_epoch(&db, "a", &keys)
        .await
        .unwrap();
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[&key], 5);
    assert!(seen_revs(&db, "a", 1, &keys).await.unwrap().is_empty());
    assert_eq!(seen_revs(&db, "a", 0, &keys).await.unwrap()[&key], 2);
    assert!(
        zam_store::seen_revs_any_epoch(&db, "a", &[])
            .await
            .unwrap()
            .is_empty()
    );
}

/// `reread_calls` (M6 §7.3): прибавка без выдач заводит строку события, суммируется и
/// отдаётся в `TokenStat`; `Session.seen_epoch` — текущая эпоха.
#[tokio::test]
async fn reread_calls_accumulate() {
    let (_dd, db) = db("reread").await;
    let s = touch("s-r");
    let c = |calls, tokens, reread_calls| zam_store::TokenCount {
        event: "read".into(),
        calls,
        tokens,
        reread_calls,
    };
    zam_store::add_token_counts(&db, &s, &[c(0, 0, 1)])
        .await
        .unwrap();
    zam_store::add_token_counts(&db, &s, &[c(2, 30, 1)])
        .await
        .unwrap();
    let t = zam_store::session_tokens(&db, "s-r").await.unwrap();
    assert_eq!(
        t["read"],
        zam_store::TokenStat {
            calls: 2,
            tokens: 30,
            reread_calls: 2
        }
    );
    let v = serde_json::to_value(t["read"]).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"calls": 2, "tokens": 30, "reread_calls": 2})
    );
    // без повторов поле не выводится
    let v = serde_json::to_value(zam_store::TokenStat {
        calls: 1,
        tokens: 5,
        reread_calls: 0,
    })
    .unwrap();
    assert_eq!(v, serde_json::json!({"calls": 1, "tokens": 5}));
    assert_eq!(
        get_session(&db, "s-r").await.unwrap().unwrap().seen_epoch,
        0
    );
    zam_store::bump_epoch(&db, "s-r").await.unwrap();
    assert_eq!(
        get_session(&db, "s-r").await.unwrap().unwrap().seen_epoch,
        1
    );
}

/// M6 §8а (ревью решения М11): отметку конца снимает только регистрация сессии
/// ([`register_session`], `resume`) — обращение и запись в память завершённую сессию не
/// «оживляют». Регистрация создаёт сессию, если её нет, и дописывает поля, как обращение.
#[tokio::test]
async fn register_session_reopens_ended() {
    let (_dd, db) = db("register").await;
    let ended_at = |id: &'static str| {
        let db = db.clone();
        async move { get_session(&db, id).await.unwrap().unwrap().ended_at }
    };
    // новой сессии снимать нечего
    assert!(!register_session(&db, &touch("s1")).await.unwrap());
    assert_eq!(ended_at("s1").await, None);
    assert!(end_session(&db, "s1", true, None).await.unwrap());
    let ended = ended_at("s1").await;
    assert!(ended.is_some());
    // хвост запросов после `SessionEnd`: отметка на месте
    touch_session(&db, &touch("s1")).await.unwrap();
    add_memory_write(&db, &touch("s1")).await.unwrap();
    assert_eq!(ended_at("s1").await, ended);
    // регистрация (сессию продолжили): отметка снята, поля дописаны, счётчик цел
    let again = SessionTouch {
        agent: Some("claude-code".into()),
        ..touch("s1")
    };
    assert!(register_session(&db, &again).await.unwrap());
    let s = get_session(&db, "s1").await.unwrap().unwrap();
    assert_eq!(s.ended_at, None);
    assert_eq!(s.agent.as_deref(), Some("claude-code"));
    assert_eq!(s.memory_writes, 1);
    assert_eq!(
        latest_session(&db, None, None, s.last_seen_at)
            .await
            .unwrap()
            .map(|x| x.id)
            .as_deref(),
        Some("s1"),
        "возобновлённая сессия — снова в выборке незавершённых"
    );
    assert!(!register_session(&db, &touch("s1")).await.unwrap());
    // чужую отметку регистрация не трогает
    touch_session(&db, &touch("s2")).await.unwrap();
    assert!(end_session(&db, "s2", true, None).await.unwrap());
    assert!(!register_session(&db, &touch("s1")).await.unwrap());
    assert!(ended_at("s2").await.is_some());
    assert!(register_session(&db, &touch("")).await.is_err());
}

/// Ревью задачи 19, M-5: неявная сессия R13 — только сессия верхнего уровня; субагент, который
/// обращался последним (`parent_id` задан), не выбирается.
#[tokio::test]
async fn latest_session_skips_subagent_sessions() {
    let (_dd, d1) = db("latest-sub").await;
    let since = Timestamp::now() - SignedDuration::from_hours(12);
    touch_session(
        &d1,
        &SessionTouch {
            id: "parent".into(),
            machine: Some("box".into()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    touch_session(
        &d1,
        &SessionTouch {
            id: "parent:anon-1".into(),
            machine: Some("box".into()),
            parent_id: Some("parent".into()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    let got = latest_session(&d1, Some("box"), None, since).await.unwrap();
    assert_eq!(got.map(|s| s.id).as_deref(), Some("parent"));
    // только субагенты — неявной сессии нет
    let (_dd2, db2) = db("latest-sub-only").await;
    touch_session(
        &db2,
        &SessionTouch {
            id: "p:a".into(),
            parent_id: Some("p".into()),
            ..SessionTouch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(latest_session(&db2, None, None, since).await.unwrap(), None);
}

/// M8.10 §7 п. 4 (рецензия C, T11 Minor 3а): последнее обращение дерева — максимум самой сессии
/// и потомков любой глубины (внук — глубина 2); самоссылка и цикл `x` ↔ `y` не зацикливают и не
/// теряют сессию; сессии, которой нет, в ответе нет; пустой список — пустой ответ.
#[tokio::test]
async fn tree_last_seen_depth_loops() {
    let (_dd, db) = db("tree-seen").await;
    let sub = |id: &str, parent: &str| SessionTouch {
        id: id.into(),
        parent_id: Some(parent.into()),
        ..SessionTouch::default()
    };
    for t in [
        touch("s"),
        sub("s:a1", "s"),
        sub("s:a1:c1", "s:a1"),
        sub("loop", "loop"),
        sub("x", "y"),
        sub("y", "x"),
    ] {
        touch_session(&db, &t).await.unwrap();
    }
    // обращения — заданные моменты: внук позже всех в дереве `s`, `y` позже `x`
    let at = |m: i64| Timestamp::from_second(1_800_000_000 + m * 60).unwrap();
    for (id, m) in [
        ("s", 0),
        ("s:a1", 1),
        ("s:a1:c1", 5),
        ("loop", 2),
        ("x", 3),
        ("y", 4),
    ] {
        let ts = zam_store::time::fmt_ts(at(m));
        db.write(move |t| {
            t.execute(
                "UPDATE sessions SET last_seen_at = ?2 WHERE id = ?1",
                rusqlite::params![id, ts],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let got = tree_last_seen(&db, &ids(&["s", "s:a1", "loop", "x", "нет"]))
        .await
        .unwrap();
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got["s"], at(5), "внук — глубина 2");
    assert_eq!(got["s:a1"], at(5));
    assert_eq!(got["loop"], at(2), "самоссылка");
    assert_eq!(got["x"], at(4), "цикл: потомок y позже");
    assert!(!got.contains_key("нет"));
    assert!(tree_last_seen(&db, &[]).await.unwrap().is_empty());
}
