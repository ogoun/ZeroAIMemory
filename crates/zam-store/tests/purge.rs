//! Очистка истории администратором (M8.2 §2, задача B): версии заметок, записей журналов и
//! Vault («старше даты» и «N последних»; текущая ревизия остаётся, N — на объект), корзина со всеми
//! зависимыми строками (дерево, вложения и блобы, задания индекса, рёбра, ссылки, показы), журнал
//! аудита, счётчики показов; предпросмотр равен итогу и ничего не меняет; пачки; триггеры «только
//! дописывание» после очистки по-прежнему отклоняют обычный `DELETE`.

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::json;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{
    Attribution, AuthorKind, BlobStore, DataDir, Db, DocIntake, EntryKind, EntryPatch, NewEntry,
    NewNote, NodePath, OpenedEvent, PurgeCond, PurgeCounts, PurgeKind, SpaceKind, StoreError,
    SystemStore, UsageEvent, UsageKind, UsageSource, UserDbs, VaultScope, WriteError, attach,
    create_entry, create_folder, create_note, delete_entry, delete_node, list_spaces, patch_note,
    purge, purge_audit, purge_audit_preview, purge_preview, record_opened, record_usage,
    update_entry, update_note, vault_delete, vault_put, vault_update,
};

struct World {
    dd: DataDir,
    owner: Id,
    db: Db,
    knowledge: Id,
}

async fn world(name: &str) -> World {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("purge-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let dd = DataDir::open(&dir).unwrap();
    let owner = Id::new();
    let db = UserDbs::new(dd.users_dir()).get(owner).await.unwrap();
    let knowledge = list_spaces(&db)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.kind == SpaceKind::Knowledge)
        .unwrap()
        .id;
    World {
        dd,
        owner,
        db,
        knowledge,
    }
}

fn by(user: Option<Id>) -> Attribution {
    Attribution {
        user_id: user,
        ..Attribution::new(AuthorKind::Agent)
    }
}

/// Отметка времени строго между записями (часы хранилища — микросекунды).
async fn mark() -> Timestamp {
    std::thread::sleep(Duration::from_millis(3));
    let t = zam_store::time::now();
    std::thread::sleep(Duration::from_millis(3));
    t
}

async fn note(w: &World, path: &str, text: &str, a: &Attribution) -> Id {
    create_note(
        &w.db,
        NewNote {
            space_id: w.knowledge,
            path: NodePath::parse(path).unwrap(),
            content: text.into(),
            l0: None,
            attrib: a.clone(),
        },
    )
    .await
    .unwrap()
    .id
}

/// Ревизии `2..=n` заметки (текст «v<k>»).
async fn edits(w: &World, id: Id, from: i64, to: i64, a: &Attribution) {
    for k in from..=to {
        update_note(&w.db, id, k - 1, format!("# n\n\nv{k}\n"), None, a.clone())
            .await
            .unwrap();
    }
}

async fn n(db: &Db, sql: &'static str) -> i64 {
    db.read(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .await
        .unwrap()
}

async fn revs_of(db: &Db, id: Id) -> Vec<i64> {
    db.read(move |c| {
        let mut st = c.prepare("SELECT rev FROM revisions WHERE node_id = ?1 ORDER BY rev")?;
        Ok(st
            .query_map([id], |r| r.get(0))?
            .collect::<Result<Vec<i64>, _>>()?)
    })
    .await
    .unwrap()
}

async fn run(w: &World, kinds: &[PurgeKind], cond: PurgeCond) -> PurgeCounts {
    let pre = purge_preview(&w.db, w.owner, kinds, cond).await.unwrap();
    let blobs = BlobStore::new(&w.dd.blobs_dir(), w.owner);
    let mut done = PurgeCounts::default();
    let progress = AtomicU64::new(0);
    purge(&w.db, w.owner, kinds, cond, &blobs, &mut done, &progress)
        .await
        .unwrap();
    assert_eq!(pre, done, "предпросмотр равен итогу");
    // повтор — удалять нечего
    let again = purge_preview(&w.db, w.owner, kinds, cond).await.unwrap();
    assert_eq!(again, PurgeCounts::default(), "{again:?}");
    done
}

/// «Старше даты» и «N последних» по ревизиям заметок: текущая остаётся всегда (и входит в N),
/// N — на каждый узел; `KeepLast(0)` — как 1.
#[tokio::test]
async fn revisions_before_and_keep_last() {
    let w = world("revs").await;
    let a = by(Some(w.owner));
    let x = note(&w, "x", "# n\n\nv1\n", &a).await;
    edits(&w, x, 2, 3, &a).await;
    let t = mark().await;
    edits(&w, x, 4, 5, &a).await;
    let y = note(&w, "y", "# n\n\nv1\n", &a).await;
    // старше t: ревизии 1–3 узла x; у y единственная (текущая) ревизия новее t
    let done = run(&w, &[PurgeKind::Revisions], PurgeCond::Before(t)).await;
    assert_eq!(done.revisions, 3);
    assert_eq!(revs_of(&w.db, x).await, [4, 5]);
    assert_eq!(revs_of(&w.db, y).await, [1]);
    // всё старше «сейчас», кроме текущей
    edits(&w, y, 2, 4, &a).await;
    let done = run(&w, &[PurgeKind::Revisions], PurgeCond::KeepLast(2)).await;
    assert_eq!(done.revisions, 2, "{done:?}");
    assert_eq!(revs_of(&w.db, x).await, [4, 5]);
    assert_eq!(revs_of(&w.db, y).await, [3, 4]);
    let done = run(&w, &[PurgeKind::Revisions], PurgeCond::KeepLast(0)).await;
    assert_eq!(done.revisions, 2);
    assert_eq!(revs_of(&w.db, x).await, [5]);
    assert_eq!(revs_of(&w.db, y).await, [4]);
    // текст узла — текущая ревизия
    let (rev, text) = zam_store::node_content(&w.db, y, None).await.unwrap();
    assert_eq!((rev, text.as_str()), (4, "# n\n\nv4\n"));
    // история и дифф по оставшимся
    let revs = zam_store::list_revisions(&w.db, x).await.unwrap();
    assert_eq!(revs.iter().map(|r| r.rev).collect::<Vec<_>>(), [5]);
}

/// Последняя ревизия другого участника остаётся (по ней работы не отправляют объект модели
/// владельца); остальные его ревизии и ревизии владельца — по условию.
#[tokio::test]
async fn revisions_keep_foreign_witness() {
    let w = world("witness").await;
    let me = by(Some(w.owner));
    let other = by(Some(Id::new()));
    let x = note(&w, "x", "# n\n\nv1\n", &me).await;
    edits(&w, x, 2, 3, &other).await;
    edits(&w, x, 4, 5, &me).await;
    let done = run(&w, &[PurgeKind::Revisions], PurgeCond::KeepLast(1)).await;
    assert_eq!(done.revisions, 3);
    assert_eq!(
        revs_of(&w.db, x).await,
        [3, 5],
        "ревизия 3 — последняя другого участника"
    );
    // запись журнала — так же
    let e = create_entry(&w.db, insight(w.knowledge, "i"), &me)
        .await
        .unwrap()
        .0;
    for (k, who) in [(1, &other), (2, &me)] {
        update_entry(&w.db, e.id, Some(k), patch(&format!("b{k}")), who)
            .await
            .unwrap();
    }
    let done = run(&w, &[PurgeKind::EntryRevisions], PurgeCond::KeepLast(1)).await;
    assert_eq!(done.entry_revisions, 1);
    let revs = zam_store::entry_revisions(&w.db, e.id).await.unwrap();
    assert_eq!(revs.iter().map(|r| r.rev).collect::<Vec<_>>(), [2, 3]);
}

fn insight(space: Id, title: &str) -> NewEntry {
    NewEntry {
        refs: None,
        space_id: space,
        kind: EntryKind::Insight,
        title: title.into(),
        body: "тело".into(),
        data: json!({"kind": "gotcha"}),
        area: None,
        tags: Vec::new(),
        status: None,
        certainty: None,
        idempotency_key: None,
        triggers: Vec::new(),
        links: Vec::new(),
    }
}

fn patch(body: &str) -> EntryPatch {
    EntryPatch {
        body: Some(body.into()),
        ..EntryPatch::default()
    }
}

/// Версии записей журналов и Vault: «старше даты» и «N последних», текущая остаётся.
#[tokio::test]
async fn entry_and_vault_revisions() {
    let w = world("entry-vault").await;
    let a = by(Some(w.owner));
    let e = create_entry(&w.db, insight(w.knowledge, "i"), &a)
        .await
        .unwrap()
        .0;
    update_entry(&w.db, e.id, Some(1), patch("b2"), &a)
        .await
        .unwrap();
    let t = mark().await;
    update_entry(&w.db, e.id, Some(2), patch("b3"), &a)
        .await
        .unwrap();
    let v = Id::new();
    let k = VaultScope::Knowledge;
    vault_put(&w.db, v, &k, "gh", json!({"type": "token"}), vec![1], &a)
        .await
        .unwrap();
    for rev in 1..4 {
        vault_update(&w.db, v, rev, None, None, vec![rev as u8 + 1], &a)
            .await
            .unwrap();
    }
    let done = run(&w, &[PurgeKind::EntryRevisions], PurgeCond::Before(t)).await;
    assert_eq!(done.entry_revisions, 2);
    let revs = zam_store::entry_revisions(&w.db, e.id).await.unwrap();
    assert_eq!(revs.iter().map(|r| r.rev).collect::<Vec<_>>(), [3]);
    let done = run(&w, &[PurgeKind::VaultRevisions], PurgeCond::KeepLast(2)).await;
    assert_eq!(done.vault_revisions, 2);
    let revs = zam_store::vault_revisions(&w.db, v).await.unwrap();
    assert_eq!(revs.iter().map(|r| r.rev).collect::<Vec<_>>(), [3, 4]);
    assert_eq!(zam_store::vault_get(&w.db, v).await.unwrap().1, vec![4]);
    // повтор с тем же Idempotency-Key после очистки первой ревизии — не сбой, а отказ повтора
    let mut keyed = insight(w.knowledge, "k");
    keyed.idempotency_key = Some("key-1".into());
    let (ke, _) = create_entry(&w.db, keyed.clone(), &a).await.unwrap();
    update_entry(&w.db, ke.id, Some(1), patch("b2"), &a)
        .await
        .unwrap();
    run(&w, &[PurgeKind::EntryRevisions], PurgeCond::KeepLast(1)).await;
    let r = create_entry(&w.db, keyed, &a).await;
    assert!(
        matches!(r, Err(StoreError::IdempotencyMismatch(_))),
        "{r:?}"
    );
}

/// PATCH с базой, снятой очисткой, — конфликт ревизии с текущим текстом, а не «не найдено».
#[tokio::test]
async fn patch_with_purged_base_conflicts() {
    let w = world("patch-base").await;
    let a = by(Some(w.owner));
    let x = note(&w, "x", "# n\n\n## A\n\nv1\n", &a).await;
    update_note(&w.db, x, 1, "# n\n\n## A\n\nv2\n".into(), None, a.clone())
        .await
        .unwrap();
    run(&w, &[PurgeKind::Revisions], PurgeCond::KeepLast(1)).await;
    let ops = vec![zam_markdown::PatchOp::Append {
        content: "хвост".into(),
    }];
    match patch_note(&w.db, x, 1, ops.clone(), a.clone()).await {
        Err(WriteError::RevMismatch { current_rev, .. }) => assert_eq!(current_rev, 2),
        r => panic!("{r:?}"),
    }
    // с текущей базой — как обычно
    patch_note(&w.db, x, 2, ops, a).await.unwrap();
}

/// Корзина: узел и поддерево навсегда со всеми зависимыми строками; блоб — без ссылок (дальше —
/// сборщик мусора); точки Qdrant — заданием `delete`; живые узлы не трогаются.
#[tokio::test]
async fn trash_nodes_with_dependents() {
    let w = world("trash-nodes").await;
    let a = by(Some(w.owner));
    let dir = create_folder(&w.db, w.knowledge, NodePath::parse("dir").unwrap())
        .await
        .unwrap()
        .id;
    let child = note(&w, "dir/child", "# child\n\nуникальноеслово [[live]]\n", &a).await;
    edits(&w, child, 2, 3, &a).await;
    let live = note(&w, "live", "# live\n\n[[child]]\n", &a).await;
    // вложение: блоб с файлом
    let blobs = BlobStore::new(&w.dd.blobs_dir(), w.owner);
    let (sha, size) = blobs.put_blocking(&b"file body"[..], 1 << 20).unwrap();
    attach(
        &w.db,
        child,
        &sha,
        size,
        "a.bin",
        "application/octet-stream",
        DocIntake::Unsupported,
        AuthorKind::Agent,
    )
    .await
    .unwrap();
    // показы и открытия узла
    let target = TargetRef {
        kind: TargetKind::Node,
        id: child,
    };
    record_usage(
        &w.db,
        &UsageEvent {
            user_id: w.owner,
            session_id: None,
            target,
            event: UsageKind::RecallShown,
            source: Some(UsageSource::Prompt),
        },
    )
    .await
    .unwrap();
    record_opened(
        &w.db,
        &OpenedEvent {
            ts: zam_store::time::now(),
            user_id: w.owner,
            session_id: "s1".into(),
            target,
            source: UsageSource::Prompt,
        },
    )
    .await
    .unwrap();
    delete_node(&w.db, dir, AuthorKind::Human).await.unwrap();
    // задания мягкого удаления выполнены воркером: очередь пуста
    w.db.write(|t| Ok(t.execute("DELETE FROM index_jobs", [])?))
        .await
        .unwrap();
    let t = mark().await;

    let done = run(&w, &[PurgeKind::Trash], PurgeCond::Before(t)).await;
    assert_eq!(done.trash_nodes, 2, "папка и заметка: {done:?}");
    assert_eq!(
        n(
            &w.db,
            "SELECT count(*) FROM nodes WHERE deleted_at IS NOT NULL"
        )
        .await,
        0
    );
    let gone = child.to_string();
    let left =
        w.db.read(move |c| {
            let q =
                |sql: &str| -> rusqlite::Result<i64> { c.query_row(sql, [&gone], |r| r.get(0)) };
            Ok([
                q("SELECT count(*) FROM revisions WHERE node_id = ?1")?,
                q("SELECT count(*) FROM chunks WHERE node_id = ?1")?,
                q("SELECT count(*) FROM attachments WHERE node_id = ?1")?,
                q("SELECT count(*) FROM attachment_docs WHERE node_id = ?1")?,
                q("SELECT count(*) FROM edges WHERE src_id = ?1 OR dst_id = ?1")?,
                q("SELECT count(*) FROM usage WHERE target_id = ?1")?,
                q("SELECT count(*) FROM usage_opened WHERE target_id = ?1")?,
                q("SELECT count(*) FROM file_refs WHERE owner_id = ?1")?,
            ])
        })
        .await
        .unwrap();
    assert_eq!(left, [0; 8], "зависимые строки узла");
    // блоб без ссылок — его уберёт сборщик мусора
    let sha2 = sha.clone();
    let rc: i64 =
        w.db.read(move |c| {
            Ok(c.query_row(
                "SELECT refcount FROM blobs WHERE sha256 = ?1",
                [&sha2],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(rc, 0);
    // сборщик мусора (через сутки после снятия последней ссылки) удаляет и строку, и файл:
    // ссылок, которые ему мешали бы, очистка не оставила
    let later = zam_store::time::now() + jiff::SignedDuration::from_hours(49);
    let rep = zam_store::blob_gc::sweep(&w.db, blobs.root(), later, 1)
        .await
        .unwrap();
    assert_eq!((rep.rows, rep.files, rep.kept), (1, 1, 0), "{rep:?}");
    assert!(!blobs.path_of(&sha).exists());
    // точки: задания `delete` узлов не Human
    let jobs = n(
        &w.db,
        "SELECT count(*) FROM index_jobs WHERE op = 'delete' AND target_kind = 'node'",
    )
    .await;
    assert_eq!(jobs, 2, "задание delete на папку и заметку");
    // текст удалённого не остался в полнотекстовом индексе
    let fts = n(
        &w.db,
        "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'уникальноеслово'",
    )
    .await;
    assert_eq!(fts, 0);
    // живой узел на месте
    assert!(zam_store::get_node(&w.db, live).await.is_ok());
}

/// «N последних» корзины: узел с потомком, который остаётся, не удаляется (дерево связно);
/// предпросмотр считает так же.
#[tokio::test]
async fn trash_keep_last_keeps_tree_connected() {
    let w = world("trash-tree").await;
    let a = by(Some(w.owner));
    let old = note(&w, "old", "# old\n", &a).await;
    delete_node(&w.db, old, AuthorKind::Human).await.unwrap();
    // папка с ребёнком, ребёнок удалён позже папки быть не может — удаляем ребёнка раньше папки
    let p = create_folder(&w.db, w.knowledge, NodePath::parse("p").unwrap())
        .await
        .unwrap()
        .id;
    let kid = note(&w, "p/kid", "# kid\n", &a).await;
    delete_node(&w.db, kid, AuthorKind::Human).await.unwrap();
    std::thread::sleep(Duration::from_millis(3));
    delete_node(&w.db, p, AuthorKind::Human).await.unwrap();
    // три узла в корзине: old (старый), kid, p (новый); N = 1 — остаётся p, кандидаты old и kid
    let done = run(&w, &[PurgeKind::Trash], PurgeCond::KeepLast(1)).await;
    assert_eq!(done.trash_nodes, 2);
    assert!(zam_store::get_node(&w.db, p).await.is_ok());
    // N = 0: всё
    let done = run(&w, &[PurgeKind::Trash], PurgeCond::KeepLast(0)).await;
    assert_eq!(done.trash_nodes, 1);
    // папка, у которой ребёнок жив: не удаляется
    let q = create_folder(&w.db, w.knowledge, NodePath::parse("q").unwrap())
        .await
        .unwrap()
        .id;
    let alive = note(&w, "q/alive", "# a\n", &a).await;
    // корзина без потомков не бывает — помечаем вручную (испорченное дерево)
    w.db.write(move |t| {
        Ok(t.execute(
            "UPDATE nodes SET deleted_at = '2000-01-01T00:00:00.000000Z' WHERE id = ?1",
            [q],
        )?)
    })
    .await
    .unwrap();
    let done = run(&w, &[PurgeKind::Trash], PurgeCond::KeepLast(0)).await;
    assert_eq!(done.trash_nodes, 0, "папка с живым ребёнком остаётся");
    assert!(zam_store::get_node(&w.db, alive).await.is_ok());
}

/// Корзина записей: ревизии, триггеры, файлы отчёта (refcount), ссылки замещения других записей;
/// Vault — ревизии и строка поиска.
#[tokio::test]
async fn trash_entries_and_vault() {
    let w = world("trash-entries").await;
    let a = by(Some(w.owner));
    let old = create_entry(&w.db, insight(w.knowledge, "old"), &a)
        .await
        .unwrap()
        .0;
    let (new, _) = zam_store::supersede_entry(&w.db, old.id, None, insight(w.knowledge, "new"), &a)
        .await
        .unwrap();
    delete_entry(&w.db, old.id, None, &a).await.unwrap();
    let v = Id::new();
    vault_put(
        &w.db,
        v,
        &VaultScope::Knowledge,
        "gh",
        json!({"type": "token", "notes": "уникальнаязаметка"}),
        vec![1],
        &a,
    )
    .await
    .unwrap();
    vault_delete(&w.db, v, &a).await.unwrap();
    // отчёт с файлом (`entry_attachments` только дописываются — снимает очистка)
    let blobs = BlobStore::new(&w.dd.blobs_dir(), w.owner);
    let (sha, size) = blobs.put_blocking(&b"png bytes"[..], 1 << 20).unwrap();
    let file = zam_store::NewReportFile {
        sha256: sha.clone(),
        filename: "plot.png".into(),
        mime: "image/png".into(),
        size,
    };
    let body = format!(
        "![plot]({})\n",
        zam_store::attachment_link(&sha, "plot.png")
    );
    let (sol, _) = zam_store::create_solution(&w.db, &Id::new().to_string(), "proj")
        .await
        .unwrap();
    let rep = NewEntry {
        kind: EntryKind::Report,
        body,
        data: json!({}),
        ..insight(sol.id, "Отчёт")
    };
    let (rep, _) = zam_store::create_report(&w.db, rep, vec![file], &a)
        .await
        .unwrap();
    delete_entry(&w.db, rep.id, None, &a).await.unwrap();
    let t = mark().await;
    let done = run(&w, &[PurgeKind::Trash], PurgeCond::Before(t)).await;
    assert_eq!((done.trash_entries, done.trash_vault), (2, 1), "{done:?}");
    assert_eq!(n(&w.db, "SELECT count(*) FROM entry_attachments").await, 0);
    assert_eq!(n(&w.db, "SELECT max(refcount) FROM blobs").await, 0);
    assert!(matches!(
        zam_store::get_entry(&w.db, old.id).await,
        Err(StoreError::NotFound)
    ));
    // замещающая запись жива, её ссылка на удалённую снята
    let e = zam_store::get_entry(&w.db, new.id).await.unwrap();
    assert_eq!(e.supersedes_id, None);
    assert!(matches!(
        zam_store::vault_get_any(&w.db, v).await,
        Err(StoreError::NotFound)
    ));
    assert_eq!(n(&w.db, "SELECT count(*) FROM vault_revisions").await, 0);
    let oid = old.id.to_string();
    let er: i64 =
        w.db.read(move |c| {
            Ok(c.query_row(
                "SELECT count(*) FROM entry_revisions WHERE entry_id = ?1",
                [&oid],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(er, 0);
}

/// Счётчики показов: «старше даты» и «N последних» по каждой таблице.
#[tokio::test]
async fn usage_rows() {
    let w = world("usage").await;
    let target = TargetRef {
        kind: TargetKind::Entry,
        id: Id::new(),
    };
    let ev = UsageEvent {
        user_id: w.owner,
        session_id: None,
        target,
        event: UsageKind::RecallShown,
        source: None,
    };
    for _ in 0..3 {
        record_usage(&w.db, &ev).await.unwrap();
    }
    let t = mark().await;
    for _ in 0..2 {
        record_usage(&w.db, &ev).await.unwrap();
    }
    for s in ["s1", "s2", "s3"] {
        record_opened(
            &w.db,
            &OpenedEvent {
                ts: zam_store::time::now(),
                user_id: w.owner,
                session_id: s.into(),
                target,
                source: UsageSource::Prompt,
            },
        )
        .await
        .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let done = run(&w, &[PurgeKind::Usage], PurgeCond::Before(t)).await;
    assert_eq!((done.usage, done.usage_opened), (3, 0));
    let done = run(&w, &[PurgeKind::Usage], PurgeCond::KeepLast(1)).await;
    assert_eq!((done.usage, done.usage_opened), (1, 2));
    assert_eq!(n(&w.db, "SELECT count(*) FROM usage").await, 1);
    let s: String =
        w.db.read(|c| Ok(c.query_row("SELECT session_id FROM usage_opened", [], |r| r.get(0))?))
            .await
            .unwrap();
    assert_eq!(s, "s3", "остаётся самое новое открытие");
}

/// Аудит `system.db`: строки `admin.purge` не удаляются; предпросмотр — то же число.
#[tokio::test]
async fn audit_rows_keep_purge_trail() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("purge-audit");
    let _ = std::fs::remove_dir_all(&dir);
    let sys = SystemStore::open(&DataDir::open(&dir).unwrap()).unwrap();
    for i in 0..5 {
        sys.audit(
            "admin",
            None,
            "user.create",
            Some(&i.to_string()),
            None,
            json!({}),
        )
        .await
        .unwrap();
    }
    sys.audit("admin", None, "admin.purge", None, None, json!({}))
        .await
        .unwrap();
    let t = mark().await;
    sys.audit("admin", None, "user.create", None, None, json!({}))
        .await
        .unwrap();
    let pre = purge_audit_preview(&sys, PurgeCond::Before(t))
        .await
        .unwrap();
    let done = purge_audit(&sys, PurgeCond::Before(t), &AtomicU64::new(0))
        .await
        .unwrap();
    assert_eq!((pre, done), (5, 5));
    let rows = sys.list_audit(50, None).await.unwrap();
    let actions: Vec<&str> = rows.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(actions, ["user.create", "admin.purge"]);
    // N = 0 — всё, кроме следа очисток
    let done = purge_audit(&sys, PurgeCond::KeepLast(0), &AtomicU64::new(0))
        .await
        .unwrap();
    assert_eq!(done, 1);
    let rows = sys.list_audit(50, None).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].action, "admin.purge");
}

/// Предпросмотр ничего не меняет; после очистки обычный `DELETE` ревизий по-прежнему
/// отклоняется триггерами, и их текст в схеме — прежний.
#[tokio::test]
async fn preview_is_read_only_and_triggers_survive() {
    let w = world("triggers").await;
    let a = by(Some(w.owner));
    let x = note(&w, "x", "# n\n\nv1\n", &a).await;
    edits(&w, x, 2, 3, &a).await;
    let e = create_entry(&w.db, insight(w.knowledge, "i"), &a)
        .await
        .unwrap()
        .0;
    update_entry(&w.db, e.id, Some(1), patch("b2"), &a)
        .await
        .unwrap();
    let schema = |db: &Db| {
        let db = db.clone();
        async move {
            db.read(|c| {
                let mut st = c.prepare(
                    "SELECT name || ':' || sql FROM sqlite_master WHERE type = 'trigger'
                     ORDER BY name",
                )?;
                Ok(st
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<Vec<String>, _>>()?)
            })
            .await
            .unwrap()
        }
    };
    let before = schema(&w.db).await;
    let all = [
        PurgeKind::Revisions,
        PurgeKind::EntryRevisions,
        PurgeKind::VaultRevisions,
        PurgeKind::Usage,
        PurgeKind::Trash,
    ];
    let pre = purge_preview(&w.db, w.owner, &all, PurgeCond::KeepLast(1))
        .await
        .unwrap();
    assert_eq!((pre.revisions, pre.entry_revisions), (2, 1));
    assert_eq!(
        revs_of(&w.db, x).await,
        [1, 2, 3],
        "предпросмотр ничего не удалил"
    );
    run(&w, &all, PurgeCond::KeepLast(1)).await;
    assert_eq!(schema(&w.db).await, before, "триггеры те же");
    for sql in [
        "DELETE FROM revisions",
        "DELETE FROM entry_revisions",
        "UPDATE revisions SET message = 'x'",
    ] {
        let r = w.db.write(move |t| Ok(t.execute(sql, [])?)).await;
        let err = format!("{r:?}");
        assert!(r.is_err() && err.contains("append-only"), "{sql}: {err}");
    }
}

/// Пачки: ревизий больше пачки — несколько транзакций, итог тот же; объект корзины с ревизиями
/// сверх пачки сначала теряет их пачками, затем удаляется сам.
#[tokio::test]
async fn batches_over_limit() {
    let w = world("batches").await;
    let a = by(Some(w.owner));
    let big = zam_store::PURGE_BATCH_ROWS as i64 + 120;
    let x = note(&w, "x", "# n\n\nv1\n", &a).await;
    let y = note(&w, "y", "# n\n\nv1\n", &a).await;
    // ревизии пишем напрямую: сотни правок через API в тесте — долго
    w.db.write(move |t| {
        for id in [x, y] {
            for k in 2..=big {
                t.execute(
                    "INSERT INTO revisions (node_id, rev, content, content_hash, size, author_kind, ts)
                     VALUES (?1, ?2, 'v', 'h', 1, 'agent', '2000-01-01T00:00:00.000000Z')",
                    rusqlite::params![id, k],
                )?;
            }
            t.execute("UPDATE nodes SET current_rev = ?2 WHERE id = ?1", rusqlite::params![id, big])?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let done = run(&w, &[PurgeKind::Revisions], PurgeCond::KeepLast(10)).await;
    assert_eq!(done.revisions as i64, 2 * (big - 10));
    assert_eq!(revs_of(&w.db, x).await.len(), 10);
    // корзина: узел с ревизиями сверх пачки
    let z = note(&w, "z", "# n\n\nv1\n", &a).await;
    w.db.write(move |t| {
        for k in 2..=big {
            t.execute(
                "INSERT INTO revisions (node_id, rev, content, content_hash, size, author_kind, ts)
                 VALUES (?1, ?2, 'v', 'h', 1, 'agent', '2000-01-01T00:00:00.000000Z')",
                rusqlite::params![z, k],
            )?;
        }
        t.execute(
            "UPDATE nodes SET current_rev = ?2 WHERE id = ?1",
            rusqlite::params![z, big],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    delete_node(&w.db, z, AuthorKind::Human).await.unwrap();
    let done = run(&w, &[PurgeKind::Trash], PurgeCond::KeepLast(0)).await;
    assert_eq!(done.trash_nodes, 1);
    assert!(revs_of(&w.db, z).await.is_empty());
}
