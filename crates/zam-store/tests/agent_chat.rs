use zam_core::Id;
use zam_store::{
    Db, USER_MIGRATIONS,
    chat::{self, Access, Member},
};

#[tokio::test]
async fn long_chat_survives_reopen_until_explicit_deletion() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(Id::new().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chat.sqlite");
    let (token, project) = (Id::new(), Id::new());
    let owner = || Member {
        token,
        project,
        handle_hash: "owner".into(),
    };
    {
        let db = Db::open(&path, USER_MIGRATIONS).unwrap();
        chat::join(&db, owner(), "invitation".into(), true)
            .await
            .unwrap();
        for n in 1..=270 {
            assert_eq!(
                chat::send(&db, owner(), n.to_string(), Some(n.to_string()))
                    .await
                    .unwrap(),
                n
            );
        }
        db.write(|c| {
            c.execute(
                "UPDATE agent_chats SET updated_at='2000-01-01T00:00:00Z'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }
    let db = Db::open(&path, USER_MIGRATIONS).unwrap();
    let guest = || Member {
        token,
        project,
        handle_hash: "guest".into(),
    };
    chat::join(&db, guest(), "invitation".into(), false)
        .await
        .unwrap();
    assert_eq!(
        chat::send(&db, owner(), "1".into(), Some("1".into()))
            .await
            .unwrap(),
        1
    );
    let mut cursor = 0;
    loop {
        let page = chat::history(&db, Access::Participant(guest()), Some(cursor))
            .await
            .unwrap();
        for msg in page["messages"].as_array().unwrap() {
            cursor += 1;
            assert_eq!(msg["text"], cursor.to_string());
        }
        assert_eq!(page["next"], cursor);
        if page["more"] == false {
            break;
        }
    }
    assert_eq!(cursor, 270);
    let rooms = chat::list(&db, None).await.unwrap();
    let id: Id = rooms["rooms"][0]["id"].as_str().unwrap().parse().unwrap();
    let tail = chat::history(&db, Access::Owner(id), None).await.unwrap();
    assert_eq!(tail["messages"][0]["seq"], 257);
    assert_eq!(tail["before"], 224);
    chat::remove(&db, Access::Owner(id), true).await.unwrap();
    assert!(
        chat::history(&db, Access::Participant(guest()), Some(0))
            .await
            .is_err()
    );
    db.read(|c| {
        for table in ["agent_chats", "agent_chat_members", "agent_chat_messages"] {
            let count: i64 =
                c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, 0);
        }
        Ok(())
    })
    .await
    .unwrap();
}
