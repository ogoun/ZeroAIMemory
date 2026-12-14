use std::path::PathBuf;

use zam_core::{Id, hash_token, mask_token};
use zam_store::{Access, DataDir, StoreError, SystemStore};

async fn store(name: &str) -> (DataDir, SystemStore) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("system-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let dd = DataDir::open(&dir).unwrap();
    let s = SystemStore::open(&dd).unwrap();
    (dd, s)
}

fn raw(dd: &DataDir) -> rusqlite::Connection {
    rusqlite::Connection::open(dd.system_db()).unwrap()
}

#[tokio::test]
async fn issue_and_verify_token() {
    let (dd, s) = store("issue").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let (info, plain) = s.issue_token(u.id, "laptop", Access::Rw).await.unwrap();
    let a = s
        .verify_token(&plain, Some("10.0.0.5"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (a.user_id, a.access, a.token_id),
        (u.id, Access::Rw, info.id)
    );
    let stored: String = raw(&dd)
        .query_row("SELECT secret_hash FROM tokens", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, hash_token(&plain));
    assert!(!stored.contains(&plain));
    assert_eq!(info.prefix.len(), 8);
    assert!(s.verify_token("zam_wrong", None).await.unwrap().is_none());
    let t = &s.list_tokens(u.id).await.unwrap()[0];
    assert_eq!(t.last_ip.as_deref(), Some("10.0.0.5"));
    assert!(t.last_used_at.is_some());
}

#[tokio::test]
async fn last_used_throttled_to_once_per_minute() {
    let (dd, s) = store("throttle").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let (_, plain) = s.issue_token(u.id, "t", Access::Ro).await.unwrap();
    s.verify_token(&plain, Some("1.1.1.1"))
        .await
        .unwrap()
        .unwrap();
    s.verify_token(&plain, Some("2.2.2.2"))
        .await
        .unwrap()
        .unwrap();
    let t = &s.list_tokens(u.id).await.unwrap()[0];
    assert_eq!(t.last_ip.as_deref(), Some("1.1.1.1"));
    // состарить last_used_at: обновление снова разрешено
    raw(&dd)
        .execute("UPDATE tokens SET last_used_at='2000-01-01T00:00:00Z'", [])
        .unwrap();
    s.verify_token(&plain, Some("3.3.3.3"))
        .await
        .unwrap()
        .unwrap();
    let t = &s.list_tokens(u.id).await.unwrap()[0];
    assert_eq!(t.last_ip.as_deref(), Some("3.3.3.3"));
}

#[tokio::test]
async fn revoked_token_rejected_immediately() {
    let (_dd, s) = store("revoke").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let (info, plain) = s.issue_token(u.id, "t", Access::Rw).await.unwrap();
    assert!(s.verify_token(&plain, None).await.unwrap().is_some());
    s.revoke_token(info.id).await.unwrap();
    assert!(s.verify_token(&plain, None).await.unwrap().is_none());
    assert!(s.list_tokens(u.id).await.unwrap()[0].revoked_at.is_some());
}

#[tokio::test]
async fn disabled_user_token_rejected() {
    let (_dd, s) = store("disabled").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let (_, plain) = s.issue_token(u.id, "t", Access::Rw).await.unwrap();
    s.set_user_disabled(u.id, true).await.unwrap();
    assert!(s.verify_token(&plain, None).await.unwrap().is_none());
    assert!(
        s.get_user(u.id)
            .await
            .unwrap()
            .unwrap()
            .disabled_at
            .is_some()
    );
    s.set_user_disabled(u.id, false).await.unwrap();
    assert!(s.verify_token(&plain, None).await.unwrap().is_some());
}

#[tokio::test]
async fn users_conflict_notfound_and_admin() {
    let (_dd, s) = store("users").await;
    assert!(s.admin_user().await.unwrap().is_none());
    let a = s.create_user("root", true).await.unwrap();
    s.create_user("ivan", false).await.unwrap();
    let err = s.create_user("ivan", false).await.unwrap_err();
    assert!(matches!(err, StoreError::Conflict(_)), "{err:?}");
    assert_eq!(s.list_users().await.unwrap().len(), 2);
    assert_eq!(s.admin_user().await.unwrap().unwrap().id, a.id);
    let err = s.issue_token(Id::new(), "t", Access::Rw).await.unwrap_err();
    assert!(matches!(err, StoreError::NotFound), "{err:?}");
    assert!(s.get_user(Id::new()).await.unwrap().is_none());
}

#[tokio::test]
async fn web_session_lifecycle() {
    let (dd, s) = store("sessions").await;
    let (id, csrf) = s.create_web_session(Some("10.0.0.1")).await.unwrap();
    assert!(id.len() >= 43 && csrf.len() >= 43);
    let ws = s.get_web_session(&id).await.unwrap().unwrap();
    assert_eq!(ws.csrf_token, csrf);
    assert!(ws.expires_at > ws.created_at);
    // в таблице нет открытого id
    let stored: String = raw(&dd)
        .query_row("SELECT id FROM web_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, hash_token(&id));
    s.delete_web_session(&id).await.unwrap();
    assert!(s.get_web_session(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn expired_session_not_returned_and_removed() {
    let (dd, s) = store("expired").await;
    let (id, _) = s.create_web_session(None).await.unwrap();
    raw(&dd)
        .execute(
            "UPDATE web_sessions SET expires_at='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    assert!(s.get_web_session(&id).await.unwrap().is_none());
    let n: i64 = raw(&dd)
        .query_row("SELECT count(*) FROM web_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn audit_has_no_secrets() {
    let (dd, s) = store("audit").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let (info, plain) = s.issue_token(u.id, "t", Access::Rw).await.unwrap();
    s.audit(
        &info.id.to_string(),
        Some(u.id),
        "token.use",
        Some("x"),
        Some("10.0.0.1"),
        serde_json::json!({"token": mask_token(&plain)}),
    )
    .await
    .unwrap();
    let conn = raw(&dd);
    let mut st = conn
        .prepare("SELECT id, ts, actor, user_id, action, target, ip, details FROM audit")
        .unwrap();
    let rows: Vec<Vec<String>> = st
        .query_map([], |r| {
            (0..8)
                .map(|i| {
                    r.get::<_, rusqlite::types::Value>(i)
                        .map(|v| format!("{v:?}"))
                })
                .collect()
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 1);
    assert!(rows.iter().flatten().all(|c| !c.contains(&plain)));
    let l = s.list_audit(10, None).await.unwrap();
    assert_eq!(l[0].details["token"], mask_token(&plain));
    assert_eq!(l[0].user_id, Some(u.id));
}

#[tokio::test]
async fn audit_pagination_newest_first() {
    let (_dd, s) = store("auditpage").await;
    for i in 0..5 {
        s.audit(
            "admin",
            None,
            &format!("a{i}"),
            None,
            None,
            serde_json::json!({}),
        )
        .await
        .unwrap();
    }
    let p1 = s.list_audit(2, None).await.unwrap();
    let a1: Vec<_> = p1.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(a1, ["a4", "a3"]);
    let p2 = s.list_audit(10, Some(p1[1].id)).await.unwrap();
    let a2: Vec<_> = p2.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(a2, ["a2", "a1", "a0"]);
}

#[tokio::test]
async fn settings_roundtrip() {
    let (_dd, s) = store("settings").await;
    assert_eq!(s.get_setting::<Vec<u32>>("k").await.unwrap(), None);
    s.set_setting("k", &vec![1u32, 2]).await.unwrap();
    assert_eq!(
        s.get_setting::<Vec<u32>>("k").await.unwrap(),
        Some(vec![1, 2])
    );
    s.set_setting("k", &"v").await.unwrap();
    assert_eq!(
        s.get_setting::<String>("k").await.unwrap().as_deref(),
        Some("v")
    );
}

/// M7.6 (решение 171): запись с проверкой прежнего значения — пишет только поверх ожидаемого
/// (нет строки — `None`), иначе `false` и ничего не меняет; `None` в значении удаляет строку.
#[tokio::test]
async fn swap_setting_checks_previous() {
    use serde_json::json;
    let (_dd, s) = store("swap").await;
    let v1 = json!({"rev": 1, "values": {"max_parallel": 2}});
    assert!(s.swap_setting("w", None, Some(v1.clone())).await.unwrap());
    // ожидали «нет строки», а она уже есть — отказ, значение прежнее
    assert!(!s.swap_setting("w", None, Some(json!({}))).await.unwrap());
    assert_eq!(
        s.get_setting::<serde_json::Value>("w").await.unwrap(),
        Some(v1.clone())
    );
    let v2 = json!({"rev": 2, "values": {}});
    assert!(
        !s.swap_setting("w", Some(v2.clone()), Some(v2.clone()))
            .await
            .unwrap()
    );
    assert!(
        s.swap_setting("w", Some(v1), Some(v2.clone()))
            .await
            .unwrap()
    );
    assert_eq!(
        s.get_setting::<serde_json::Value>("w").await.unwrap(),
        Some(v2.clone())
    );
    assert!(s.swap_setting("w", Some(v2), None).await.unwrap());
    assert_eq!(s.get_setting::<serde_json::Value>("w").await.unwrap(), None);
}

#[tokio::test]
async fn create_session_purges_expired() {
    let (dd, s) = store("purge").await;
    let (old, _) = s.create_web_session(None).await.unwrap();
    raw(&dd)
        .execute(
            "UPDATE web_sessions SET expires_at='2000-01-01T00:00:00.000000Z'",
            [],
        )
        .unwrap();
    let (fresh, _) = s.create_web_session(None).await.unwrap();
    let n: i64 = raw(&dd)
        .query_row("SELECT count(*) FROM web_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    assert!(s.get_web_session(&old).await.unwrap().is_none());
    assert!(s.get_web_session(&fresh).await.unwrap().is_some());
}

#[tokio::test]
async fn times_use_fixed_format() {
    let (dd, s) = store("timefmt").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let stored: String = raw(&dd)
        .query_row("SELECT created_at FROM users WHERE id=?1", [u.id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored.len(), "2026-10-18T12:00:00.000000Z".len());
    assert!(stored.ends_with('Z'));
}

#[tokio::test]
async fn broken_json_is_corrupt() {
    let (dd, s) = store("corrupt").await;
    raw(&dd)
        .execute(
            "INSERT INTO settings (key, value) VALUES ('k', '{не json')",
            [],
        )
        .unwrap();
    let err = s.get_setting::<serde_json::Value>("k").await.unwrap_err();
    assert!(matches!(err, StoreError::Corrupt(_)), "{err:?}");
}

#[tokio::test]
async fn rename_user_and_get_token() {
    let (_dd, s) = store("rename").await;
    let a = s.create_user("ann", false).await.unwrap();
    let b = s.create_user("bob", false).await.unwrap();
    s.rename_user(a.id, "anna").await.unwrap();
    assert_eq!(s.get_user(a.id).await.unwrap().unwrap().name, "anna");
    assert!(matches!(
        s.rename_user(a.id, "bob").await,
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        s.rename_user(Id::new(), "zed").await,
        Err(StoreError::NotFound)
    ));
    let (info, _) = s.issue_token(b.id, "t", Access::Ro).await.unwrap();
    let got = s.get_token(info.id).await.unwrap().unwrap();
    assert_eq!(
        (got.id, got.user_id, got.access),
        (info.id, b.id, Access::Ro)
    );
    assert_eq!(got.prefix, info.prefix);
    assert!(s.get_token(Id::new()).await.unwrap().is_none());
}

#[tokio::test]
async fn user_password_and_sessions() {
    let (_dd, s) = store("passwords").await;
    let u = s.create_user("Ёжик", false).await.unwrap();
    let other = s.create_user("ёжик-2", false).await.unwrap();
    assert!(!u.has_password && !u.must_change_password);
    assert!(s.login_candidates("ёжик").await.unwrap().is_empty());
    let (admin_sid, _) = s.create_web_session(None).await.unwrap();
    let (a, _) = s.create_user_session(None, u.id).await.unwrap();
    let (b, _) = s.create_user_session(None, u.id).await.unwrap();
    let (c, _) = s.create_user_session(None, other.id).await.unwrap();
    assert_eq!(
        s.get_web_session(&a).await.unwrap().unwrap().user_id,
        Some(u.id)
    );
    assert_eq!(
        s.get_web_session(&admin_sid)
            .await
            .unwrap()
            .unwrap()
            .user_id,
        None
    );
    // задание пароля закрывает сессии пользователя, кроме сохранённой
    s.set_password(u.id, Some("h1".into()), true, Some(&a))
        .await
        .unwrap();
    assert!(s.get_web_session(&a).await.unwrap().is_some());
    assert!(s.get_web_session(&b).await.unwrap().is_none());
    assert!(s.get_web_session(&c).await.unwrap().is_some());
    assert!(s.get_web_session(&admin_sid).await.unwrap().is_some());
    let got = s.get_user(u.id).await.unwrap().unwrap();
    assert!(got.has_password && got.must_change_password);
    assert_eq!(s.password_hash(u.id).await.unwrap().as_deref(), Some("h1"));
    // имя без учёта регистра (Unicode), хэш наружу — только здесь
    let found = s.login_candidates("ЁЖИК").await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0.id, found[0].1.as_str()), (u.id, "h1"));
    // стирание: вход закрыт, сессии закрыты, признак смены снят
    s.set_password(u.id, None, true, None).await.unwrap();
    assert!(s.get_web_session(&a).await.unwrap().is_none());
    let got = s.get_user(u.id).await.unwrap().unwrap();
    assert!(!got.has_password && !got.must_change_password);
    assert_eq!(s.password_hash(u.id).await.unwrap(), None);
    let err = s
        .set_password(Id::new(), None, false, None)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound), "{err:?}");
}

#[tokio::test]
async fn disabling_user_closes_sessions() {
    let (_dd, s) = store("disable-sessions").await;
    let u = s.create_user("vera", false).await.unwrap();
    let other = s.create_user("gleb", false).await.unwrap();
    let (a, _) = s.create_user_session(None, u.id).await.unwrap();
    let (b, _) = s.create_user_session(None, other.id).await.unwrap();
    let (adm, _) = s.create_web_session(None).await.unwrap();
    s.set_user_disabled(u.id, true).await.unwrap();
    s.set_user_disabled(u.id, false).await.unwrap();
    assert!(s.get_web_session(&a).await.unwrap().is_none());
    assert!(s.get_web_session(&b).await.unwrap().is_some());
    assert!(s.get_web_session(&adm).await.unwrap().is_some());
    // включение сессии не закрывает
    let (c, _) = s.create_user_session(None, u.id).await.unwrap();
    s.set_user_disabled(u.id, false).await.unwrap();
    assert!(s.get_web_session(&c).await.unwrap().is_some());
}

#[tokio::test]
async fn user_settings_roundtrip() {
    use serde_json::json;
    let (_dd, s) = store("user-settings").await;
    let u = s.create_user("lida", false).await.unwrap();
    let other = s.create_user("oleg", false).await.unwrap();
    assert!(s.user_settings(u.id).await.unwrap().is_empty());
    let changed = s
        .set_user_settings(
            u.id,
            vec![
                ("hooks.prompt".into(), json!(false)),
                ("hooks.checkpoint".into(), json!(true)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        changed,
        vec![
            ("hooks.prompt".to_string(), None),
            ("hooks.checkpoint".to_string(), None)
        ]
    );
    // то же значение не пишется и не возвращается; изменённое — с прежним значением
    let changed = s
        .set_user_settings(
            u.id,
            vec![
                ("hooks.prompt".into(), json!(true)),
                ("hooks.checkpoint".into(), json!(true)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        changed,
        vec![("hooks.prompt".to_string(), Some(json!(false)))]
    );
    assert_eq!(
        s.user_settings(u.id).await.unwrap(),
        vec![
            ("hooks.checkpoint".to_string(), json!(true)),
            ("hooks.prompt".to_string(), json!(true))
        ]
    );
    // `null` удаляет строку (ключ снова идёт за умолчанием, финальное ревью M6.5, M3): прежнее
    // значение — в ответе; строки нет — ничего не изменилось
    let changed = s
        .set_user_settings(
            u.id,
            vec![
                ("hooks.prompt".into(), json!(null)),
                ("ideas.mode".into(), json!(null)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        changed,
        vec![("hooks.prompt".to_string(), Some(json!(true)))]
    );
    assert_eq!(
        s.user_settings(u.id).await.unwrap(),
        vec![("hooks.checkpoint".to_string(), json!(true))]
    );
    // настройки одного пользователя не видны другому
    assert!(s.user_settings(other.id).await.unwrap().is_empty());
    let err = s
        .set_user_settings(Id::new(), vec![("hooks.prompt".into(), json!(false))])
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound), "{err:?}");
}

/// Область токена (M8.2 §1.1): выпуск с областью хранит JSON `tokens.scope` и отдаёт её в
/// списке и при проверке; выпуск без области — `NULL` («всё»).
#[tokio::test]
async fn token_scope_round_trip() {
    use zam_core::SolutionGuid;
    use zam_store::TokenScope;
    let (dd, s) = store("token-scope").await;
    let u = s.create_user("ivan", false).await.unwrap();
    let g = SolutionGuid::new_v7();
    let scope = TokenScope {
        solutions: vec![g.clone()],
        knowledge: false,
        team: false,
    };
    let (info, plain) = s
        .issue_token_scoped(u.id, "scoped", Access::Rw, Some(scope.clone()))
        .await
        .unwrap();
    assert_eq!(info.scope.as_ref(), Some(&scope));
    let a = s.verify_token(&plain, None).await.unwrap().unwrap();
    assert_eq!(a.scope.as_deref(), Some(&scope));
    assert!(a.scope.as_ref().unwrap().allows_solution(g.as_str()));
    assert!(!scope.allows_solution(SolutionGuid::new_v7().as_str()));
    assert!(!scope.allows_solution("не-guid"));
    let (_, all) = s.issue_token(u.id, "all", Access::Rw).await.unwrap();
    assert!(
        s.verify_token(&all, None)
            .await
            .unwrap()
            .unwrap()
            .scope
            .is_none()
    );
    let list = s.list_tokens(u.id).await.unwrap();
    assert_eq!(list[0].scope.as_ref(), Some(&scope));
    assert!(list[1].scope.is_none());
    let stored: Option<String> = raw(&dd)
        .query_row(
            "SELECT scope FROM tokens WHERE id = ?1",
            [info.id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&stored.unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"solutions": [g.as_str()], "knowledge": false, "team": false})
    );
    // колонка принимает только JSON
    let bad = raw(&dd).execute(
        "UPDATE tokens SET scope = 'не json' WHERE id = ?1",
        [info.id.to_string()],
    );
    assert!(bad.is_err());
    assert!(
        TokenScope {
            solutions: vec![],
            knowledge: false,
            team: false,
        }
        .is_empty()
    );
}

/// Миграция 0008 (M8.2): токены базы прежней схемы (версия 7) — «всё», проверка и список
/// работают как раньше; новые токены с областью выпускаются в той же базе.
#[tokio::test]
async fn token_scope_migration_keeps_old_tokens() {
    use zam_store::{Db, SYSTEM_MIGRATIONS};
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("system-token-scope-mig");
    let _ = std::fs::remove_dir_all(&dir);
    let dd = DataDir::open(&dir).unwrap();
    let user = Id::new();
    let nt = zam_core::generate_token();
    let plain = nt.plaintext.clone();
    {
        let db = Db::open(&dd.system_db(), &SYSTEM_MIGRATIONS[..7]).unwrap();
        db.write(move |tx| {
            tx.execute(
                "INSERT INTO users (id, name, created_at) VALUES (?1, 'ivan', ?2)",
                rusqlite::params![user, "2026-11-01T00:00:00.000000Z"],
            )?;
            tx.execute(
                "INSERT INTO tokens (id, user_id, name, prefix, secret_hash, access, created_at)
                 VALUES (?1, ?2, 'old', ?3, ?4, 'ro', ?5)",
                rusqlite::params![
                    Id::new(),
                    user,
                    nt.prefix,
                    nt.secret_hash,
                    "2026-11-01T00:00:00.000000Z"
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }
    let s = SystemStore::open(&dd).unwrap();
    let ver: u32 = raw(&dd)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, SYSTEM_MIGRATIONS.len() as u32);
    let a = s.verify_token(&plain, None).await.unwrap().unwrap();
    assert_eq!((a.user_id, a.access, a.scope), (user, Access::Ro, None));
    let list = s.list_tokens(user).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].scope.is_none());
    let scope = zam_store::TokenScope {
        solutions: vec![],
        knowledge: true,
        team: false,
    };
    let (info, _) = s
        .issue_token_scoped(user, "k", Access::Rw, Some(scope.clone()))
        .await
        .unwrap();
    assert_eq!(
        s.get_token(info.id).await.unwrap().unwrap().scope,
        Some(scope)
    );
}
