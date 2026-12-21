use super::*;
use zam_store::nodes::reflection::checkpoint;
use zam_store::nodes::reflection::{Decision, Mode, Schedule, claim, due, finish, get, set};

fn local() -> Schedule {
    Schedule {
        mode: Mode::Local,
        period_days: 7,
        iterations: 2,
        token_id: None,
    }
}
fn apply() -> Decision {
    Decision::Apply {
        content: "short".into(),
        reason: "duplicate".into(),
    }
}

#[tokio::test]
async fn local_progress_belongs_to_revision_and_current_lease_only() {
    let (db, space) = setup("reflection-progress").await;
    let id = create_note(&db, note(space, "a", "initial"))
        .await
        .unwrap()
        .id;
    set(&db, id, space, 1, Some(local())).await.unwrap();
    let job = claim(&db, id, None, None).await.unwrap().unwrap();
    let save = |pass| checkpoint(&db, id, job.lease, pass, "draft".into());
    assert!(save(2).await.is_err());
    save(1).await.unwrap();
    assert!(save(1).await.is_err());
    assert!(save(2).await.is_err());
    let status = get(&db, id).await.unwrap().unwrap();
    assert_eq!(status.completed, 1);
    assert!(!status.awaiting_review);
    finish(&db, id, job.lease, None, Decision::Unavailable)
        .await
        .unwrap();
    assert!(due(&db, None, None).await.unwrap().is_empty());
    assert!(save(1).await.is_err());
    db.write(|c| {
        c.execute(
            "UPDATE reflection_jobs SET next_at='2001-01-01T00:00:00.000000000Z'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let retry = claim(&db, id, None, None).await.unwrap().unwrap();
    assert_eq!(retry.progress, Some((1, "draft".into())));
    assert_ne!(retry.lease, job.lease);
    update_note(&db, id, 1, "owner".into(), None, agent())
        .await
        .unwrap();
    assert_eq!(get(&db, id).await.unwrap().unwrap().completed, 0);
    assert!(
        checkpoint(&db, id, retry.lease, 1, "late".into())
            .await
            .is_err()
    );
    assert_eq!(
        finish(&db, id, retry.lease, None, apply()).await.unwrap(),
        "stale"
    );
    let fresh = claim(&db, id, None, None).await.unwrap().unwrap();
    assert_eq!(fresh.progress, None);
    checkpoint(&db, id, fresh.lease, 1, "new".into())
        .await
        .unwrap();
    set(&db, id, space, 2, Some(local())).await.unwrap();
    assert_eq!(
        claim(&db, id, None, None).await.unwrap().unwrap().progress,
        None
    );
}

#[tokio::test]
async fn atomic_and_reversible() {
    let (db, space) = setup("reflection-local").await;
    let id = create_note(&db, note(space, "a", "short short"))
        .await
        .unwrap()
        .id;
    set(&db, id, space, 1, Some(local())).await.unwrap();
    let (a, b) = tokio::join!(claim(&db, id, None, None), claim(&db, id, None, None));
    let jobs: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(jobs.len(), 1);
    let lease = jobs[0].lease;
    assert_eq!(
        finish(&db, id, lease, None, apply()).await.unwrap(),
        "applied"
    );
    assert!(finish(&db, id, lease, None, apply()).await.is_err());
    assert_eq!(node_content(&db, id, None).await.unwrap().1, "short");
    assert!(due(&db, None, None).await.unwrap().is_empty());
    assert_eq!(get(&db, id).await.unwrap().unwrap().outcome, "applied");
    revert_note(&db, id, 1, agent()).await.unwrap();
    assert_eq!(node_content(&db, id, None).await.unwrap().1, "short short");
}

#[tokio::test]
async fn stale_and_overridden_assignment_cannot_commit() {
    let (db, space) = setup("reflection-stale").await;
    let id = create_note(&db, note(space, "a", "old")).await.unwrap().id;
    set(&db, id, space, 1, Some(local())).await.unwrap();
    let job = claim(&db, id, None, None).await.unwrap().unwrap();
    update_note(&db, id, 1, "owner".into(), None, agent())
        .await
        .unwrap();
    assert_eq!(
        finish(&db, id, job.lease, None, apply()).await.unwrap(),
        "stale"
    );
    let job = claim(&db, id, None, None).await.unwrap().unwrap();
    set(&db, id, space, 2, None).await.unwrap();
    assert!(finish(&db, id, job.lease, None, apply()).await.is_err());
    assert_eq!(node_content(&db, id, None).await.unwrap().1, "owner");
    set(&db, id, space, 2, Some(local())).await.unwrap();
    move_node(&db, id, p("b"), AuthorKind::System)
        .await
        .unwrap();
    assert!(get(&db, id).await.unwrap().is_none());
    let rev = get_node(&db, id).await.unwrap().current_rev;
    set(&db, id, space, rev, Some(local())).await.unwrap();
    delete_node(&db, id, AuthorKind::System).await.unwrap();
    restore_node(&db, id, AuthorKind::System).await.unwrap();
    assert!(get(&db, id).await.unwrap().is_none());
}

#[tokio::test]
async fn independent_reviewer_and_scope() {
    let (db, space) = setup("reflection-review").await;
    let id = create_note(&db, note(space, "a", "short short"))
        .await
        .unwrap()
        .id;
    let token = Some(Id::new());
    let plan = Schedule {
        mode: Mode::Review,
        token_id: token,
        ..local()
    };
    set(&db, id, space, 1, Some(plan)).await.unwrap();
    assert!(due(&db, token, None).await.unwrap().is_empty());
    let job = claim(&db, id, None, None).await.unwrap().unwrap();
    assert!(finish(&db, id, job.lease, None, apply()).await.is_err());
    assert_eq!(
        finish(&db, id, job.lease, None, Decision::Review("draft".into()))
            .await
            .unwrap(),
        "review"
    );
    assert!(due(&db, None, None).await.unwrap().is_empty());
    assert_eq!(due(&db, token, Some(space)).await.unwrap(), vec![id]);
    assert!(
        claim(&db, id, None, Some(Id::new()))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        claim(&db, id, Some(Id::new()), token)
            .await
            .unwrap()
            .is_none()
    );
    let job = claim(&db, id, Some(space), token).await.unwrap().unwrap();
    assert_eq!(job.plan.as_deref(), Some("draft"));
    assert!(finish(&db, id, job.lease, None, apply()).await.is_err());
    assert_eq!(
        finish(&db, id, job.lease, token, Decision::Rejected)
            .await
            .unwrap(),
        "rejected"
    );
    assert_eq!(get_node(&db, id).await.unwrap().current_rev, 1);
}

#[tokio::test]
async fn untrusted_lease_from_an_older_server_cannot_commit() {
    use zam_store::nodes::reflection::current;
    let (db, space) = setup("reflection-upgrade").await;
    let src = "---\ntags: [agent-import, TAINTED]\n---\n\n    short short";
    let id = create_note(&db, note(space, "a", src)).await.unwrap().id;
    assert!(set(&db, id, space, 1, Some(local())).await.is_err());
    let lease = Id::new();
    db.write(move |c| {
        // Simulate the schedule and live lease already present at upgrade.
        c.execute(
            "INSERT INTO reflection_jobs(node_id,space_id,path,mode,period_days,iterations,
                next_at,lease,lease_until,base_rev)
             VALUES(?1,?2,'a','local',7,2,'2001-01-01T00:00:00.000000000Z',
                ?3,'2099-01-01T00:00:00.000000000Z',1)",
            [id, space, lease],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    assert!(current(&db, id, lease, None).await.is_err());
    assert!(checkpoint(&db, id, lease, 1, "draft".into()).await.is_err());
    assert_eq!(
        finish(&db, id, lease, None, apply()).await.unwrap(),
        "invalid"
    );
    assert_eq!(node_content(&db, id, None).await.unwrap(), (1, src.into()));
    assert!(due(&db, None, None).await.unwrap().is_empty());
    set(&db, id, space, 1, None).await.unwrap();
    assert!(get(&db, id).await.unwrap().is_none());
}

#[tokio::test]
async fn human_never_eligible_and_lease_expires() {
    let (db, space) = setup("reflection-expiry").await;
    let human = zam_store::space_of_kind(&db, SpaceKind::Human)
        .await
        .unwrap();
    let mut n = note(human.id, "a", "private");
    n.attrib = Attribution::new(AuthorKind::Human);
    let hidden = create_note(&db, n).await.unwrap();
    assert!(
        set(&db, hidden.id, human.id, 1, Some(local()))
            .await
            .is_err()
    );
    let id = create_note(&db, note(space, "b", "old")).await.unwrap().id;
    let token = Some(Id::new());
    let s = Schedule {
        mode: Mode::Agent,
        token_id: token,
        ..local()
    };
    set(&db, id, space, 1, Some(s)).await.unwrap();
    assert_eq!(due(&db, token, None).await.unwrap(), vec![id]);
    let first = claim(&db, id, None, token).await.unwrap().unwrap();
    assert!(
        checkpoint(&db, id, first.lease, 1, "draft".into())
            .await
            .is_err()
    );
    db.write(move |c| {
        c.execute(
            "UPDATE reflection_jobs SET lease_until='2001-01-01T00:00:00.000000000Z'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    assert!(finish(&db, id, first.lease, token, apply()).await.is_err());
    let second = claim(&db, id, None, token).await.unwrap().unwrap();
    assert_ne!(second.lease, first.lease);
    assert_eq!(
        finish(&db, id, second.lease, token, Decision::Unavailable)
            .await
            .unwrap(),
        "unavailable"
    );
}
