//! `zam-server backup`/`restore` и автокопии (M6 §12б.2–§12б.4, задача 18a).
//!
//! Копия снимается тем же кодом, что команда (`zam_server::backup::backup`), в блокирующем
//! потоке теста — при работающем в процессе сервере или после его остановки. Тесты с моделью
//! и Qdrant (`restore_external_qdrant_*`, `restore_then_serve_*`) без ORT, MiniLM или Qdrant
//! пропускаются; в CI (`ZAM_REQUIRE_ML=1`) — падают.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::api::{Api, api, api_with};
use serde_json::{Value, json};
use zam_core::Id;
use zam_server::backup::schedule::{Action, tick};
use zam_server::backup::{
    BackupError, BackupOpts, BackupReport, MANIFEST_FILE, Manifest, RestoreOpts, VectorPlan,
    backup, restore, test_hooks,
};
use zam_server::config::{BackupSchedule, BackupSection, ServerConfig};
use zam_store::{DataDir, Db, SystemStore, USER_MIGRATIONS};

/// Отпечаток нарезки процесса глобален: `setup_chunker` (старт сервера, `restore`) ставит
/// пороги под окно модели конфигурации — у MiniLM оно меньше, чем без модели. Тесты, сверяющие
/// отпечаток (`write`), идут одни; остальные (`read`) — параллельно друг с другом, но не с ними:
/// иначе сервер без модели в соседнем тесте сменил бы пороги посреди сверки.
static CHUNKER: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn cfg_of(a: &Api) -> ServerConfig {
    (*a.st.cfg).clone()
}

fn uid(a: &Api) -> Id {
    a.st.admin_id
}

async fn run_backup(cfg: &ServerConfig, opts: BackupOpts) -> Result<BackupReport, BackupError> {
    let c = cfg.clone();
    tokio::task::spawn_blocking(move || backup(&c, &opts))
        .await
        .unwrap()
}

/// Остановка сервера теста: после неё лок каталога свободен, базы закрыты.
async fn stop(a: Api) {
    a.st.shutdown().await;
    drop(a);
    // фоновые задачи открытия баз отпускают `Db` чуть позже
    tokio::time::sleep(Duration::from_millis(300)).await;
}

const NOTE: &str = "# Сборка\n\nПроект собирается командой cargo build.\n";

/// Сервер с заметками и двумя вложениями (блобы) у пользователя администратора.
async fn seeded(name: &str) -> (Api, Vec<String>) {
    let a = api(name, |_| {}).await;
    let n = a.note("knowledge", "docs/a", NOTE).await;
    a.note("knowledge", "docs/b", "# Б\n\nВторая заметка.\n")
        .await;
    let node = n["id"].as_str().unwrap().to_string();
    let mut shas = Vec::new();
    for (f, len) in [("a.bin", 3000usize), ("b.bin", 5000)] {
        let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
        let j = common::attach::upload(&a, &a.token, &node, f, &data).await;
        shas.push(j["sha256"].as_str().unwrap().to_string());
    }
    (a, shas)
}

fn read_manifest(dir: &Path) -> Manifest {
    serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_FILE)).unwrap()).unwrap()
}

fn sqlite(p: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn count(p: &Path, sql: &str) -> i64 {
    sqlite(p).query_row(sql, [], |r| r.get(0)).unwrap()
}

fn sha_hex(p: &Path) -> String {
    use sha2::Digest;
    let b = std::fs::read(p).unwrap();
    sha2::Sha256::digest(&b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Число жёстких ссылок файла: unix `st_nlink`, Windows `nNumberOfLinks`.
fn nlink(p: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).unwrap().nlink()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let f = std::fs::File::open(p).unwrap();
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: дескриптор открытого файла и указатель на локальную структуру.
        unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.unwrap();
        u64::from(info.nNumberOfLinks)
    }
}

/// Все файлы каталога (рекурсивно), пути относительно `root` через `/`.
fn tree(root: &Path) -> Vec<String> {
    fn walk(d: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(rel);
            }
        }
    }
    let mut v = Vec::new();
    if root.exists() {
        walk(root, root, &mut v);
    }
    v.sort();
    v
}

fn zam_server(args: &[&str]) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_zam-server"));
    c.args(args);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("ZAM_")) {
        c.env_remove(k);
    }
    c.output().expect("запуск zam-server")
}

fn write_conf(dir: &Path, c: &ServerConfig) -> String {
    let conf = dir.join("zam.toml");
    std::fs::write(&conf, toml::to_string(c).unwrap()).unwrap();
    conf.to_string_lossy().into_owned()
}

// ---------------------------------------------------------------- копия

/// Писатель вставляет и правит заметки во время копии: копия проходит `integrity_check` и
/// `foreign_key_check`, число заметок — между числом до и после копии, ревизии каждой полны.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_while_writing_invariants() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-writing").await;
    let a = Arc::new(a);
    let db = a.st.users.get(uid(&a)).await.unwrap();
    let notes = async |db: &Db| -> i64 {
        db.read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM nodes WHERE kind = 'note' AND deleted_at IS NULL",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
    };
    let stop_w = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (a, stop_w) = (a.clone(), stop_w.clone());
        tokio::spawn(async move {
            let mut k = 0;
            while !stop_w.load(std::sync::atomic::Ordering::SeqCst) {
                let n = a
                    .note(
                        "knowledge",
                        &format!("w/n{k}"),
                        &format!("# N{k}\n\nтекст {k}\n"),
                    )
                    .await;
                let id = n["id"].as_str().unwrap();
                let r = a
                    .tok_h(
                        &a.token,
                        Method::PUT,
                        &format!("/api/v1/nodes/{id}"),
                        Some(json!({"content": format!("# N{k}\n\nправка {k}\n")})),
                        &[("if-match", "1")],
                    )
                    .await;
                assert_eq!(r.status, StatusCode::OK, "{}", r.text());
                k += 1;
            }
            k
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = notes(&db).await;
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let after = notes(&db).await;
    stop_w.store(true, std::sync::atomic::Ordering::SeqCst);
    let written = writer.await.unwrap();
    assert!(written > 0);
    let copy = rep.path.join("users").join(format!("{}.db", uid(&a)));
    let c = sqlite(&copy);
    let ic: String = c
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ic, "ok");
    assert!(
        c.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query([])
            .unwrap()
            .next()
            .unwrap()
            .is_none()
    );
    let n = count(
        &copy,
        "SELECT count(*) FROM nodes WHERE kind = 'note' AND deleted_at IS NULL",
    );
    assert!((before..=after).contains(&n), "{before} ≤ {n} ≤ {after}");
    let broken = count(
        &copy,
        "SELECT count(*) FROM nodes n WHERE kind = 'note' AND current_rev <>
           (SELECT count(*) FROM revisions r WHERE r.node_id = n.id)
           OR current_rev <> (SELECT coalesce(max(rev), 0) FROM revisions r WHERE r.node_id = n.id)",
    );
    assert_eq!(broken, 0, "ревизии неполны");
    drop(c);
    if let Ok(a) = Arc::try_unwrap(a) {
        stop(a).await;
    }
}

/// Параллельная запись во время копии не получает `SQLITE_BUSY` (каждая запись проходит, и
/// быстрее `busy_timeout` писателя); рост `-wal` ≤ записанного × 1,5 + 4 МиБ; после снятия
/// признака WAL снова начинается сначала (кадров не больше `wal_restart_bytes`).
///
/// WAL начинает сначала не сам `RESTART`, а следующая транзакция, которая **пишет кадры**
/// (`walRestartLog` в `sqlite3WalFrames`). Поэтому каждая запись хвоста меняет данные: запись
/// того же значения не меняет ни одной страницы (SQLite не пишет неизменённую ячейку,
/// коммит без грязных страниц не пишет кадров), и WAL выше порога не перезапустился бы
/// никогда — так тест падал на Linux CI.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_writer_no_busy_and_wal_bound() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-wal").await;
    let db = a.st.users.get(uid(&a)).await.unwrap();
    // база побольше — `VACUUM INTO` держит снимок заметное время
    let fill = "x".repeat(64 * 1024);
    for i in 0..300 {
        let v = fill.clone();
        db.write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                rusqlite::params![format!("t18a-fill-{i}"), v],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let wal = db.path().with_file_name(format!("{}.db-wal", uid(&a)));
    let wal_len = || std::fs::metadata(&wal).map_or(0, |m| m.len());
    let base = wal_len();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let max_wal = Arc::new(std::sync::atomic::AtomicU64::new(base));
    let writer = {
        let (db, done, max_wal, wal) = (db.clone(), done.clone(), max_wal.clone(), wal.clone());
        tokio::spawn(async move {
            let (mut bytes, mut worst) = (0u64, Duration::ZERO);
            let mut i = 0;
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let v = "y".repeat(32 * 1024);
                bytes += v.len() as u64;
                let t = Instant::now();
                db.write(move |tx| {
                    tx.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                        rusqlite::params![format!("t18a-w-{i}"), v],
                    )?;
                    Ok(())
                })
                .await
                .expect("запись во время копии");
                worst = worst.max(t.elapsed());
                let l = std::fs::metadata(&wal).map_or(0, |m| m.len());
                max_wal.fetch_max(l, std::sync::atomic::Ordering::SeqCst);
                i += 1;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            (bytes, worst)
        })
    };
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let (bytes, worst) = writer.await.unwrap();
    assert!(rep.dbs >= 2);
    assert!(
        worst < zam_store::db::WRITER_BUSY_TIMEOUT,
        "запись ждала {worst:?}"
    );
    let grown = max_wal
        .load(std::sync::atomic::Ordering::SeqCst)
        .saturating_sub(base);
    assert!(
        grown <= bytes * 3 / 2 + 4 * 1024 * 1024,
        "WAL вырос на {grown} при записанных {bytes}"
    );
    // признак снят: фоновый поток снова делает RESTART, WAL начинается сначала
    assert!(!zam_store::backup_flag_path(&a.st.cfg.data_dir).exists());
    // WAL заведомо выше порога `wal_restart_bytes` (2048 кадров): без этого проверка ниже
    // проходила вхолостую, если за время копии накопилось мало кадров (так на Windows). Снимок
    // чтения `hold` не даёт перенести кадры пачки, и WAL не начнётся сначала посреди неё
    let wal_frames = |p: &Path| -> (i64, i64, i64) {
        rusqlite::Connection::open(p)
            .unwrap()
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap()
    };
    let hold = rusqlite::Connection::open(db.path()).unwrap();
    hold.execute_batch("BEGIN").unwrap();
    let _: i64 = hold
        .query_row("SELECT count(*) FROM meta", [], |r| r.get(0))
        .unwrap();
    for i in 0..250 {
        let v = fill.clone();
        db.write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                rusqlite::params![format!("t18a-burst-{i}"), v],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }
    // (1, -1, -1) — блокировку на миг держит фоновый RESTART с переносом остатка: повтор
    let mut burst = wal_frames(db.path());
    for _ in 0..100 {
        if burst.0 == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        burst = wal_frames(db.path());
    }
    assert!(
        burst.1 * 4096 > 8 * 1024 * 1024,
        "пачка не подняла WAL выше порога: {burst:?}"
    );
    hold.execute_batch("COMMIT").unwrap();
    drop(hold);
    let restarts0 = db.restart_count();
    let t = Instant::now();
    let mut n = 0u64;
    loop {
        // каждое значение новое: запись пишет кадры (см. doc-комментарий теста)
        let v = format!("{n:08}{}", "z".repeat(4088));
        n += 1;
        db.write(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('t18a-tail', ?1)",
                [v],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        // кадров в WAL — отдельным соединением (читатели пула только для чтения);
        // (busy, кадров, перенесено) — для диагностики редкого падения на Linux CI
        let (busy, frames, moved): (i64, i64, i64) = rusqlite::Connection::open(db.path())
            .unwrap()
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        if frames * 4096 <= 8 * 1024 * 1024 && !db.backup_active() {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "WAL не вернулся к норме: {frames} кадров (перенесено {moved}, busy {busy}, \
             backup_active {}, long_readers {}, restarts {restarts0}→{})",
            db.backup_active(),
            db.long_readers(),
            db.restart_count()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop(a).await;
}

/// Брошенный признак копии — файл без удерживающего процесса (`backup` убит: лок снят ОС) или
/// старше `flag_max_hours` — игнорируется с WARN «брошенный признак копии»; удерживаемый и
/// свежий — действует.
#[test]
fn stale_backup_flag_ignored_with_warn() {
    let root = common::tmp("bk-stale-flag");
    let flag = zam_store::backup_flag_path(&root);
    let age = |f: &Path, h: u64| {
        std::fs::File::options()
            .write(true)
            .open(f)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(h * 3600))
            .unwrap();
    };
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || Capture(sink.clone()))
        .with_ansi(false)
        .finish();
    let six = Duration::from_secs(6 * 3600);
    tracing::subscriber::with_default(sub, || {
        assert!(!zam_store::backup_flag_active(&root, six), "признака нет");
        let hold = zam_store::hold_backup_flag(&root).unwrap();
        assert!(
            zam_store::backup_flag_active(&root, six),
            "удерживаемый свежий признак"
        );
        age(&flag, 1);
        assert!(
            zam_store::backup_flag_active(&root, six),
            "удерживается, 1 ч"
        );
        age(&flag, 7);
        assert!(!zam_store::backup_flag_active(&root, six), "старше 6 ч");
        drop(hold);
        // копию убили: файл остался, лок снят ОС
        std::fs::write(&flag, br#"{"pid":1,"started_at":"2026-11-08T00:00:00Z"}"#).unwrap();
        age(&flag, 1);
        assert!(
            !zam_store::backup_flag_active(&root, six),
            "не удерживается"
        );
    });
    let log = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert_eq!(log.matches("брошенный признак копии").count(), 2, "{log}");
}

struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Закрытые базы без `-wal`/`-shm`, лок занят (сервер «запущен», баз не открывал): копия
/// открывает их `READ_WRITE` + `query_only` и проходит.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_reads_closed_db_without_wal_shm() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-closed").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    stop(a).await;
    let root = cfg.data_dir.clone();
    let udb = root.join("users").join(format!("{user}.db"));
    for p in [root.join("system.db"), udb.clone()] {
        for s in ["-wal", "-shm"] {
            let mut x = p.as_os_str().to_owned();
            x.push(s);
            assert!(!PathBuf::from(x).exists(), "{} остался", p.display());
        }
    }
    let lock = DataDir::open(&root).unwrap();
    let rep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert_eq!(rep.dbs, 2);
    assert_eq!(rep.blobs, 2);
    drop(lock);
}

/// Каталог без права создавать файлы (Windows — запрет ACL `WD,AD` для «Все», Linux — 0555).
struct NoCreate(Vec<PathBuf>);

impl NoCreate {
    fn apply(dirs: &[PathBuf]) -> Option<NoCreate> {
        // guard — до первого icacls: паника посреди цикла снимет уже наложенные запреты
        let mut guard = NoCreate(Vec::new());
        for d in dirs {
            guard.0.push(d.clone());
            #[cfg(windows)]
            {
                let st = Command::new("icacls")
                    .arg(d)
                    .args(["/deny", "*S-1-1-0:(WD,AD)"])
                    .output()
                    .unwrap();
                assert!(
                    st.status.success(),
                    "{}",
                    String::from_utf8_lossy(&st.stdout)
                );
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o555)).unwrap();
            }
        }
        // root на Linux права каталога не ограничивают — проверку пропускаем
        let probe = dirs[0].join("probe.tmp");
        if std::fs::write(&probe, b"x").is_ok() {
            let _ = std::fs::remove_file(&probe);
            eprintln!("пропуск: каталог только для чтения не получился (root?)");
            return None;
        }
        Some(guard)
    }
}

impl Drop for NoCreate {
    fn drop(&mut self) {
        for d in &self.0 {
            #[cfg(windows)]
            {
                let _ = Command::new("icacls")
                    .arg(d)
                    .args(["/remove:d", "*S-1-1-0"])
                    .output();
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755));
            }
        }
    }
}

/// `immutable=1` — только под своим локом: при занятом локе в каталоге только для чтения
/// копия невозможна (код 1), при свободном — `backup` берёт лок сам и читает базы
/// `immutable=1` (без `-shm`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_immutable_only_under_own_lock() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-immutable").await;
    let cfg = cfg_of(&a);
    stop(a).await;
    let root = cfg.data_dir.clone();
    let out_dir = common::tmp("bk-immutable-out");
    let conf = write_conf(&out_dir, &cfg);
    let lock = DataDir::open(&root).unwrap();
    let Some(ro) = NoCreate::apply(&[root.clone(), root.join("users")]) else {
        return;
    };
    let dir_arg = out_dir.join("copies").to_string_lossy().into_owned();
    let out = zam_server(&["backup", "--config", &conf, "--dir", &dir_arg]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("только для чтения"), "{err}");
    let opts = BackupOpts {
        dir: Some(out_dir.join("copies")),
        zip: None,
        ..BackupOpts::default()
    };
    assert!(matches!(
        run_backup(&cfg, opts.clone()).await,
        Err(BackupError::ReadOnly { .. })
    ));
    // лок свободен: копия под своим локом, immutable
    drop(lock);
    let rep = run_backup(&cfg, opts).await.unwrap();
    assert_eq!(rep.dbs, 2);
    drop(ro);
    assert!(!root.join("system.db-shm").exists());
}

/// Пользователь, которого нет в снимке `system.db` (его база появилась позже), — в `drift`, а
/// не ошибка; пользователь без базы — пропуск с отметкой.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_order_users_from_system_copy() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-order").await;
    let late = Id::new();
    let users = a.st.cfg.data_dir.join("users");
    std::fs::copy(
        users.join(format!("{}.db", uid(&a))),
        users.join(format!("{late}.db")),
    )
    .unwrap();
    let nofile = a.st.system.create_user("без-базы", false).await.unwrap().id;
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let m = read_manifest(&rep.path);
    assert!(
        rep.drift.iter().any(|d| d.contains(&late.to_string())),
        "{:?}",
        rep.drift
    );
    assert_eq!(m.drift, rep.drift);
    assert!(!m.files.iter().any(|f| f.path.contains(&late.to_string())));
    // база пользователя ещё не создана (воркер работающего сервера открыл бы её сам —
    // проверка на остановленном): пропуск с отметкой
    let cfg = cfg_of(&a);
    stop(a).await;
    let _ = std::fs::remove_file(users.join(format!("{nofile}.db")));
    let rep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert!(
        rep.drift
            .iter()
            .any(|d| d.contains(&nofile.to_string()) && d.contains("базы ещё нет")),
        "{:?}",
        rep.drift
    );
}

/// Мало места (тестовая точка) — отказ до записи: каталог копии не создан.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_checks_free_space() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-space").await;
    let cfg = cfg_of(&a);
    test_hooks::set_free_space(&cfg.data_dir, Some(1000));
    let r = run_backup(&cfg, BackupOpts::default()).await;
    test_hooks::set_free_space(&cfg.data_dir, None);
    match r {
        Err(BackupError::NoSpace { need, free }) => {
            assert_eq!(free, 1000);
            assert!(need > 1000);
        }
        other => panic!("ожидался NoSpace: {other:?}"),
    }
    assert!(tree(&cfg.data_dir.join("backups")).is_empty());
    assert!(!zam_store::backup_flag_path(&cfg.data_dir).exists());
    stop(a).await;
}

/// Во время `restore` (`.zam.lock` с меткой `restore`) копия отказывает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_refuses_during_restore() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-during-restore").await;
    let cfg = cfg_of(&a);
    stop(a).await;
    let lock = DataDir::open_for_restore(&cfg.data_dir).unwrap();
    assert_eq!(
        zam_store::lock_mark(&cfg.data_dir),
        Some(zam_store::LockMark::Restore)
    );
    assert!(matches!(
        run_backup(&cfg, BackupOpts::default()).await,
        Err(BackupError::RestoreInProgress)
    ));
    drop(lock);
    assert_eq!(zam_store::lock_mark(&cfg.data_dir), None);
    let lock = DataDir::open(&cfg.data_dir).unwrap();
    assert_eq!(
        zam_store::lock_mark(&cfg.data_dir),
        Some(zam_store::LockMark::Serve)
    );
    drop(lock);
}

/// Опись: формат, суммы и размеры всех файлов, версии схем, модели кэша и отпечатки нарезки,
/// мастер-ключ не входит.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_manifest_sums_schemas_chunkers() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-manifest").await;
    let user = uid(&a);
    let db = a.st.users.get(user).await.unwrap();
    db.write(|tx| {
        tx.execute(
            "INSERT INTO embeddings (text_hash, model_id, dense, sparse, created_at)
             VALUES ('h1', 'm-test@00000000', x'00', x'', '2026-01-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let m = read_manifest(&rep.path);
    assert_eq!(m.format, 1);
    assert!(!m.master_key_included);
    assert!(m.created_at.parse::<jiff::Timestamp>().is_ok());
    assert_eq!(m.server_version, env!("CARGO_PKG_VERSION"));
    let urel = format!("users/{user}.db");
    assert_eq!(
        m.schemas.get("system.db"),
        Some(&(zam_store::SYSTEM_MIGRATIONS.len() as u32))
    );
    assert_eq!(m.schemas.get(&urel), Some(&(USER_MIGRATIONS.len() as u32)));
    assert_eq!(
        m.embedding_models[&urel],
        vec!["m-test@00000000".to_string()]
    );
    let ch = &m.chunkers[&urel];
    assert!(
        ch.chunker.is_some() && ch.chunker_entries.is_some(),
        "{ch:?}"
    );
    for f in &m.files {
        let p = rep.path.join(&f.path);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), f.size, "{}", f.path);
        assert_eq!(sha_hex(&p), f.sha256, "{}", f.path);
    }
    for s in &shas {
        assert!(m.files.iter().any(|f| f.path.ends_with(s.as_str())), "{s}");
    }
    assert_eq!(rep.dbs, 2);
    assert_eq!((rep.blobs, rep.copied, rep.linked), (2, 2, 0));
    stop(a).await;
}

/// В копию не входят мастер-ключ, Qdrant, превью, модели и журналы.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_excludes_key_qdrant_previews_models_logs() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-excl").await;
    let root = a.st.cfg.data_dir.clone();
    for d in ["qdrant/storage", "previews/u", "models/m", "logs"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        std::fs::write(root.join(d).join("x.bin"), b"derived").unwrap();
    }
    assert!(
        root.join("master.key").is_file(),
        "мастер-ключ создан при старте"
    );
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    for f in tree(&rep.path) {
        assert!(
            f == MANIFEST_FILE
                || f == "system.db"
                || f.starts_with("users/")
                || f.starts_with("blobs/"),
            "лишний файл в копии: {f}"
        );
    }
    stop(a).await;
}

// ---------------------------------------------------------------- блобы

/// Вторая копия связывает блобы жёсткими ссылками с первой.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_second_run_hardlinks_blobs() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-links").await;
    let cfg = cfg_of(&a);
    let r1 = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    let r2 = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert_ne!(r1.path, r2.path);
    assert_eq!((r2.linked, r2.copied), (2, 0));
    let user = uid(&a);
    let b = r2
        .path
        .join("blobs")
        .join(user.to_string())
        .join(&shas[0][..2])
        .join(&shas[0]);
    assert!(nlink(&b) >= 2, "ссылок {}", nlink(&b));
    stop(a).await;
}

/// Жёсткая ссылка не создаётся (тестовая точка) — блоб копируется: `linked: 0, copied: N`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_blob_fallback_copy() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-nolink").await;
    let cfg = cfg_of(&a);
    test_hooks::set_link_fails(&cfg.data_dir, true);
    run_backup(&cfg, BackupOpts::default()).await.unwrap();
    let r2 = run_backup(&cfg, BackupOpts::default()).await;
    test_hooks::set_link_fails(&cfg.data_dir, false);
    let r2 = r2.unwrap();
    assert_eq!((r2.linked, r2.copied), (0, shas.len()));
    stop(a).await;
}

/// Блоб прежней копии испорчен при том же размере — ссылка на него не создаётся, файл
/// копируется из хранилища: порча не переходит в новое поколение (аудит A02).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_corrupt_prev_blob_copied_not_linked() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-rot").await;
    let cfg = cfg_of(&a);
    let r1 = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    let user = uid(&a);
    let rel = |root: &Path| {
        root.join("blobs")
            .join(user.to_string())
            .join(&shas[0][..2])
            .join(&shas[0])
    };
    let old = rel(&r1.path);
    let mut bytes = std::fs::read(&old).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&old, &bytes).unwrap();
    let r2 = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert_eq!((r2.linked, r2.copied), (shas.len() - 1, 1));
    assert_eq!(
        std::fs::read(rel(&r2.path)).unwrap(),
        std::fs::read(rel(&cfg.data_dir)).unwrap()
    );
    stop(a).await;
}

/// Файла блоба нет — копия не проходит, отсутствующие перечислены в описи `.failed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_missing_blob_fails_listed() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-missing").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    let p = cfg
        .data_dir
        .join("blobs")
        .join(user.to_string())
        .join(&shas[1][..2])
        .join(&shas[1]);
    std::fs::remove_file(&p).unwrap();
    match run_backup(&cfg, BackupOpts::default()).await {
        Err(BackupError::MissingBlob { user: u, sha }) => {
            assert_eq!((u, sha), (user.to_string(), shas[1].clone()));
        }
        other => panic!("ожидался MissingBlob: {other:?}"),
    }
    let backups = cfg.data_dir.join("backups");
    let failed: Vec<PathBuf> = std::fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".failed"))
        .collect();
    assert_eq!(failed.len(), 1, "{:?}", tree(&backups));
    let m: Value =
        serde_json::from_str(&std::fs::read_to_string(failed[0].join(MANIFEST_FILE)).unwrap())
            .unwrap();
    assert_eq!(m["missing_blobs"], json!([format!("{user}/{}", shas[1])]));
    assert!(zam_server::backup::list_copies(&backups).is_empty());
    stop(a).await;
}

/// Копия и её опись берут только блобы со ссылками (M7.4 §7.4 п. 5): откреплённый блоб
/// (`refcount = 0`) в копию не идёт, а его пропавший файл копию не роняет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_lists_only_referenced_blobs() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-referenced").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    let node = a.note("knowledge", "docs/c", "# В\n").await;
    let node = node["id"].as_str().unwrap();
    let data: Vec<u8> = (0..1700usize).map(|i| (i * 13 % 241) as u8).collect();
    let j = common::attach::upload(&a, &a.token, node, "c.bin", &data).await;
    let gone = j["sha256"].as_str().unwrap().to_string();
    let r = a
        .t(
            Method::DELETE,
            &format!("/api/v1/nodes/{node}/attachments/{gone}/c.bin"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    // файл мусора пропал (сборщик или руками) — копия всё равно снимается
    std::fs::remove_file(
        cfg.data_dir
            .join("blobs")
            .join(user.to_string())
            .join(&gone[..2])
            .join(&gone),
    )
    .unwrap();
    let rep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    let m = read_manifest(&rep.path);
    let blobs: Vec<String> = m
        .files
        .iter()
        .filter(|f| f.path.starts_with("blobs/"))
        .map(|f| f.sha256.clone())
        .collect();
    let mut want = shas.clone();
    want.sort();
    let mut got = blobs.clone();
    got.sort();
    assert_eq!(got, want, "только блобы со ссылками");
    assert!(m.missing_blobs.is_empty(), "{:?}", m.missing_blobs);
    // строка мусора в копии базы осталась (её уберёт сборщик после восстановления)
    let copy_db = rep.path.join("users").join(format!("{user}.db"));
    assert_eq!(
        count(
            &copy_db,
            &format!("SELECT count(*) FROM blobs WHERE sha256 = '{gone}' AND refcount = 0")
        ),
        1
    );
    stop(a).await;
}

// ---------------------------------------------------------------- отказы restore

/// Готовая копия остановленного сервера и её конфигурация.
async fn copy_of(name: &str) -> (PathBuf, ServerConfig, Id, Vec<String>) {
    let (a, shas) = seeded(name).await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    let rep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    stop(a).await;
    (rep.path, cfg, user, shas)
}

fn dst_cfg(name: &str) -> ServerConfig {
    common::cfg_in(common::tmp(name).join("d"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_refuses_nonempty() {
    let _g = CHUNKER.read().await;
    let (copy, src_cfg, _, _) = copy_of("rs-nonempty").await;
    // каталог-источник не пуст
    let r = restore(&src_cfg, &copy, &RestoreOpts::default()).await;
    assert!(matches!(r, Err(BackupError::NotEmpty)), "{r:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_replace_moves_old() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, _) = copy_of("rs-replace").await;
    let dst = dst_cfg("rs-replace-dst");
    let old = api_with(dst.clone()).await;
    let old_admin = uid(&old);
    stop(old).await;
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let rep = restore(&dst, &copy, &opts).await.unwrap();
    let moved = rep.moved_to.clone().expect("перенос прежних данных");
    assert!(moved.starts_with(dst.data_dir.join("backups")));
    assert!(moved.join("system.db").is_file());
    assert!(
        moved
            .join("users")
            .join(format!("{old_admin}.db"))
            .is_file()
    );
    assert!(
        dst.data_dir
            .join("users")
            .join(format!("{user}.db"))
            .is_file()
    );
    assert!(
        !dst.data_dir
            .join("users")
            .join(format!("{old_admin}.db"))
            .exists()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_refuses_locked() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-locked").await;
    let dst = dst_cfg("rs-locked-dst");
    let lock = DataDir::open(&dst.data_dir).unwrap();
    let r = restore(&dst, &copy, &RestoreOpts::default()).await;
    assert!(matches!(r, Err(BackupError::Locked)), "{r:?}");
    drop(lock);
}

/// Пересчитывает сумму и размер файла `rel` в описи копии `copy`.
fn reseal(copy: &Path, rel: &str) {
    let mut m = read_manifest(copy);
    let p = copy.join(rel);
    let f = m.files.iter_mut().find(|f| f.path == rel).unwrap();
    f.sha256 = sha_hex(&p);
    f.size = std::fs::metadata(&p).unwrap().len();
    std::fs::write(
        copy.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&m).unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_schema_too_new() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, _) = copy_of("rs-too-new").await;
    let rel = format!("users/{user}.db");
    rusqlite::Connection::open(copy.join(&rel))
        .unwrap()
        .pragma_update(None, "user_version", 999)
        .unwrap();
    reseal(&copy, &rel);
    let dst = dst_cfg("rs-too-new-dst");
    match restore(&dst, &copy, &RestoreOpts::default()).await {
        Err(BackupError::SchemaTooNew { file, have, max }) => {
            assert_eq!((file, have, max), (rel, 999, USER_MIGRATIONS.len() as u32));
        }
        other => panic!("ожидался SchemaTooNew: {other:?}"),
    }
    assert!(!dst.data_dir.join("system.db").exists());
}

/// Испорченный блоб копии — отказ до записи хоть одного файла.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_bad_sum_before_any_write() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, shas) = copy_of("rs-badsum").await;
    let rel = format!("blobs/{user}/{}/{}", &shas[1][..2], shas[1]);
    let mut b = std::fs::read(copy.join(&rel)).unwrap();
    b[0] ^= 0xff;
    std::fs::write(copy.join(&rel), b).unwrap();
    let dst = dst_cfg("rs-badsum-dst");
    match restore(&dst, &copy, &RestoreOpts::default()).await {
        Err(BackupError::BadSum { path }) => assert_eq!(path, rel),
        other => panic!("ожидался BadSum: {other:?}"),
    }
    let root = &dst.data_dir;
    assert!(!root.join("system.db").exists());
    assert!(tree(&root.join("users")).is_empty());
    assert!(tree(&root.join("blobs")).is_empty());
}

/// Файл копии длиннее описи (подмена, испорченный архив): копирование в каталог сборки
/// останавливается на размере из описи + 1 байт, ответ — `Oversize`, сборка убрана, каталог
/// данных не тронут (без предела подложенный файл заполнял бы диск до сверки суммы).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_oversize_file_bounded_by_manifest() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, shas) = copy_of("rs-oversize").await;
    let rel = format!("blobs/{user}/{}/{}", &shas[1][..2], shas[1]);
    let declared = read_manifest(&copy)
        .files
        .iter()
        .find(|f| f.path == rel)
        .unwrap()
        .size;
    {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(copy.join(&rel))
            .unwrap();
        f.write_all(&vec![7u8; 4 << 20]).unwrap();
    }
    let dst = dst_cfg("rs-oversize-dst");
    match restore(&dst, &copy, &RestoreOpts::default()).await {
        Err(BackupError::Oversize { path, max }) => assert_eq!((path, max), (rel, declared)),
        other => panic!("ожидался Oversize: {other:?}"),
    }
    let root = &dst.data_dir;
    assert!(
        !root.join(".restore-staging").exists(),
        "каталог сборки не убран"
    );
    assert!(!root.join("system.db").exists());
    assert!(tree(&root.join("users")).is_empty());
    assert!(tree(&root.join("blobs")).is_empty());

    // сам предел: из «бесконечного» источника записано ровно размер описи + 1 байт
    let probe = common::tmp("rs-oversize-probe").join("f");
    let mut src = std::io::Read::take(std::io::repeat(7), 4 << 20);
    let r = zam_server::backup::restore::copy_bounded(&mut src, &probe, "x", 10);
    assert!(
        matches!(r, Err(BackupError::Oversize { max: 10, .. })),
        "{r:?}"
    );
    assert_eq!(std::fs::metadata(&probe).unwrap().len(), 11);
}

/// Опись с огромными размерами (две записи по 2^63 байт): сумма места не переполняется (в release
/// — ноль, и проверка места проходила бы), отказ «мало места» — до записи в каталог данных.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_huge_manifest_sizes_no_space() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-huge-sizes").await;
    let mut m = read_manifest(&copy);
    for f in m.files.iter_mut().take(2) {
        f.size = 1 << 63;
    }
    std::fs::write(
        copy.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&m).unwrap(),
    )
    .unwrap();
    let dst = dst_cfg("rs-huge-sizes-dst");
    match restore(&dst, &copy, &RestoreOpts::default()).await {
        Err(BackupError::NoSpace { need, .. }) => assert_eq!(need, u64::MAX),
        other => panic!("ожидался NoSpace: {other:?}"),
    }
    let root = &dst.data_dir;
    assert!(!root.join(".restore-staging").exists());
    assert!(!root.join("system.db").exists());
}

/// Срок признака копии у `restore` — из конфигурации (`backup.flag_max_hours`), как у `backup`:
/// удерживаемый признак старше срока считается брошенным, и восстановление идёт.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_flag_age_from_config() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-flag-age").await;
    let mut dst = dst_cfg("rs-flag-age-dst");
    dst.backup.flag_max_hours = 1;
    std::fs::create_dir_all(&dst.data_dir).unwrap();
    let hold = zam_store::hold_backup_flag(&dst.data_dir).unwrap();
    // признак удерживается, но старше срока конфигурации (и моложе умолчания 6 ч)
    age_file(&zam_store::backup_flag_path(&dst.data_dir), 2);
    restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
    drop(hold);
}

// ---------------------------------------------------------------- восстановление

/// Копия базы 0024 (M5.7) восстанавливается и при открытии мигрирует до 0025 с `bak-v24`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_older_schema_migrates() {
    let _g = CHUNKER.read().await;
    let src = common::cfg_in(common::tmp("rs-v24").join("d"));
    let user = {
        let dd = DataDir::open(&src.data_dir).unwrap();
        let sys = SystemStore::open(&dd).unwrap();
        let u = sys.create_user("старый", true).await.unwrap().id;
        let db = Db::open(&dd.user_db(&u), &USER_MIGRATIONS[..24]).unwrap();
        drop(db);
        drop(sys);
        u
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // сервер не запущен: копия под своим локом
    let rep = run_backup(&src, BackupOpts::default()).await.unwrap();
    let rel = format!("users/{user}.db");
    assert_eq!(read_manifest(&rep.path).schemas[&rel], 24);
    let dst = dst_cfg("rs-v24-dst");
    let r = restore(&dst, &rep.path, &RestoreOpts::default())
        .await
        .unwrap();
    assert_eq!(r.schemas[&rel], 24);
    let p = dst.data_dir.join("users").join(format!("{user}.db"));
    assert_eq!(
        count(&p, "PRAGMA user_version"),
        USER_MIGRATIONS.len() as i64
    );
    assert!(p.with_file_name(format!("{user}.db.bak-v24")).is_file());
}

/// Восстановленные блобы — копии, а не жёсткие ссылки на файлы копии.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_copies_blobs_not_links() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, shas) = copy_of("rs-blobs").await;
    let dst = dst_cfg("rs-blobs-dst");
    let r = restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
    assert_eq!((r.dbs, r.blobs), (2, 2));
    for s in &shas {
        let p = dst
            .data_dir
            .join("blobs")
            .join(user.to_string())
            .join(&s[..2])
            .join(s);
        assert_eq!(sha_hex(&p), *s);
        assert_eq!(nlink(&p), 1, "{}", p.display());
    }
}

/// `web_sessions` после восстановления пусты: cookie старой машины не действуют.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_clears_web_sessions() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-web").await;
    assert!(count(&copy.join("system.db"), "SELECT count(*) FROM web_sessions") > 0);
    let dst = dst_cfg("rs-web-dst");
    restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        count(
            &dst.data_dir.join("system.db"),
            "SELECT count(*) FROM web_sessions"
        ),
        0
    );
}

fn reindex_mark(p: &Path) -> Option<String> {
    sqlite(p)
        .query_row(
            "SELECT value FROM meta WHERE key = 'reindex_pending'",
            [],
            |r| r.get(0),
        )
        .ok()
}

/// В каждой восстановленной базе — отметка «пересобрать индекс из кэша», в `qdrant/` —
/// `.zam-reindex`; с `--no-reindex` отметок нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_sets_reindex_pending_each_db() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("rs-reindex").await;
    let (second, tok) = a.new_user("второй").await;
    let r = a
        .tok(
            &tok,
            Method::POST,
            "/api/v1/nodes",
            Some(json!({"space": "knowledge", "path": "x", "kind": "note", "content": "# X\n"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let user = uid(&a);
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    stop(a).await;
    let dst = dst_cfg("rs-reindex-dst");
    restore(&dst, &rep.path, &RestoreOpts::default())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    for u in [user.to_string(), second.clone()] {
        let p = dst.data_dir.join("users").join(format!("{u}.db"));
        let v: Value = serde_json::from_str(&reindex_mark(&p).expect("отметка")).unwrap();
        assert_eq!(v, json!({"full": false, "space": null}), "{u}");
    }
    assert!(dst.data_dir.join("qdrant").join(".zam-reindex").is_file());

    let dst2 = dst_cfg("rs-reindex-dst2");
    let opts = RestoreOpts {
        reindex: false,
        ..RestoreOpts::default()
    };
    restore(&dst2, &rep.path, &opts).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let p = dst2.data_dir.join("users").join(format!("{user}.db"));
    assert_eq!(reindex_mark(&p), None);
    assert!(!dst2.data_dir.join("qdrant").join(".zam-reindex").exists());
}

/// Ключа Vault нет на новой машине — восстановление проходит, `vault_ok: false`; прежний
/// `master.key` на месте — `true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_without_key_vault_unavailable() {
    let _g = CHUNKER.read().await;
    let (copy, src_cfg, _, _) = copy_of("rs-vault").await;
    let dst = dst_cfg("rs-vault-dst");
    let r = restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
    assert!(!r.vault_ok);
    std::fs::copy(
        src_cfg.data_dir.join("master.key"),
        dst.data_dir.join("master.key"),
    )
    .unwrap();
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let r = restore(&dst, &copy, &opts).await.unwrap();
    assert!(r.vault_ok);
}

// ---------------------------------------------------------------- M7.4 §7.3: restore и долги

/// Ключ Vault — три состояния (M7.4 §7.3 п. 1): ключа нет — `Missing` со строкой «мастер-ключа
/// нет (ни ZAM_MASTER_KEY, ни <путь>)», чужой ключ — `Mismatch` с прежним `VAULT_WARNING`,
/// прежний — `Fits` без строки; базы без ключей Vault — `NoKeys`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_vault_key_missing_vs_mismatch() {
    use base64::Engine as _;
    use zam_server::vault::keys::{VaultKeyState, key_state};
    let _g = CHUNKER.read().await;
    let (copy, src_cfg, _, _) = copy_of("rs-vault3").await;
    let dst = dst_cfg("rs-vault3-dst");
    let key_path = dst.data_dir.join("master.key");
    let r = restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
    assert_eq!(r.vault, VaultKeyState::Missing);
    let w = r.vault_warning.clone().expect("строка о ключе");
    assert!(w.contains("мастер-ключа нет"), "{w}");
    assert!(w.contains("ZAM_MASTER_KEY"), "{w}");
    assert!(w.contains(&key_path.display().to_string()), "{w}");

    // чужой ключ того же формата: первый байт прежнего ключа изменён
    let b64 = base64::engine::general_purpose::STANDARD;
    let own = std::fs::read_to_string(src_cfg.data_dir.join("master.key")).unwrap();
    let mut raw = b64.decode(own.trim()).unwrap();
    raw[0] ^= 0x5a;
    std::fs::write(&key_path, b64.encode(&raw)).unwrap();
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let r = restore(&dst, &copy, &opts).await.unwrap();
    assert_eq!(r.vault, VaultKeyState::Mismatch);
    assert_eq!(
        r.vault_warning.as_deref(),
        Some(zam_server::backup::restore::VAULT_WARNING)
    );
    assert!(!r.vault_ok);

    std::fs::write(&key_path, own).unwrap();
    let r = restore(&dst, &copy, &opts).await.unwrap();
    assert_eq!(
        (r.vault, r.vault_warning.as_deref()),
        (VaultKeyState::Fits, None)
    );
    assert!(r.vault_ok);

    // ключей Vault нет — раскрывать нечего
    let empty = common::cfg_in(common::tmp("rs-vault3-empty").join("d"));
    let dd = DataDir::open(&empty.data_dir).unwrap();
    let sys = SystemStore::open(&dd).unwrap();
    assert_eq!(
        key_state(&empty, &sys, None).await.unwrap(),
        VaultKeyState::NoKeys
    );
}

/// `--replace` переносит `first-admin-token.txt` прежних данных в `backups/pre-restore-…`
/// вместе с базами (M7.4 §7.3 п. 2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_replace_moves_first_admin_token() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-token").await;
    let dst = dst_cfg("rs-token-dst");
    let old = api_with(dst.clone()).await;
    stop(old).await;
    let token = dst.data_dir.join(zam_server::INITIAL_TOKEN_FILE);
    std::fs::write(&token, "прежний первый токен").unwrap();
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let rep = restore(&dst, &copy, &opts).await.unwrap();
    let moved = rep.moved_to.expect("перенос прежних данных");
    assert!(!token.exists(), "прежний токен остался в каталоге данных");
    assert_eq!(
        std::fs::read_to_string(moved.join(zam_server::INITIAL_TOKEN_FILE)).unwrap(),
        "прежний первый токен"
    );
}

/// Управляемый Qdrant, `--replace --no-reindex` — строка итога о прежнем хранилище; с
/// пересборкой (хранилище стирается при старте) и в пустой каталог — без неё.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_replace_no_reindex_qdrant_note() {
    const NOTE: &str = "хранилище Qdrant прежних данных остаётся: zam-server qdrant reset --yes \
                        или reindex";
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-qnote").await;
    let dst = dst_cfg("rs-qnote-dst");
    assert_eq!(dst.qdrant.mode, zam_server::config::QdrantMode::Managed);
    let no_reindex = RestoreOpts {
        reindex: false,
        ..RestoreOpts::default()
    };
    let r = restore(&dst, &copy, &no_reindex).await.unwrap();
    assert!(!r.notes.iter().any(|n| n == NOTE), "{:?}", r.notes);
    let replace = RestoreOpts {
        replace: true,
        reindex: false,
        ..RestoreOpts::default()
    };
    let r = restore(&dst, &copy, &replace).await.unwrap();
    assert!(r.notes.iter().any(|n| n == NOTE), "{:?}", r.notes);
    assert!(r.text().contains(NOTE));
    let reindex = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let r = restore(&dst, &copy, &reindex).await.unwrap();
    assert!(!r.notes.iter().any(|n| n == NOTE), "{:?}", r.notes);
}

/// Срок признака копии — одна функция `BackupSection::flag_max_age()` (M7.4 §7.3 п. 3): её берут
/// `serve`, `backup` и `restore`, своей арифметики часов у них нет.
#[test]
fn flag_max_age_single_source() {
    let b = BackupSection {
        flag_max_hours: 3,
        ..BackupSection::default()
    };
    assert_eq!(b.flag_max_age(), Duration::from_secs(3 * 3600));
    assert_eq!(
        BackupSection::default().flag_max_age(),
        Duration::from_secs(6 * 3600)
    );
    for (name, src) in [
        ("app.rs", include_str!("../src/app.rs")),
        ("backup/mod.rs", include_str!("../src/backup/mod.rs")),
        (
            "backup/restore.rs",
            include_str!("../src/backup/restore.rs"),
        ),
    ] {
        assert!(src.contains("backup.flag_max_age()"), "{name}");
        assert!(
            !src.contains("flag_max_hours) * 3600"),
            "{name}: свой расчёт срока признака"
        );
    }
}

/// Размер из описи — параметр `with_reader` (M7.4 §7.3 п. 4): источник длиннее заявленного —
/// `Oversize` до чтения потока (замыкание не вызывается) — и у каталога, и у архива; поток
/// заявленного размера читается целиком.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_oversize_stream_early() {
    use zam_server::backup::restore::Source;
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("rs-early").await;
    let cfg = cfg_of(&a);
    let zip = common::tmp("rs-early-zip").join("copy.zip");
    let zrep = run_backup(
        &cfg,
        BackupOpts {
            zip: Some(zip.clone()),
            ..BackupOpts::default()
        },
    )
    .await
    .unwrap();
    let drep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    stop(a).await;
    let m = read_manifest(&drep.path);
    let f = m.files.iter().find(|f| f.path == "system.db").unwrap();
    for src in [drep.path.clone(), zrep.path.clone()] {
        let mut s = Source::open(&src).unwrap();
        let mut called = false;
        let r = s.with_reader(&f.path, f.size - 1, |_r| {
            called = true;
            Ok(())
        });
        match r {
            Err(BackupError::Oversize { path, max }) => {
                assert_eq!((path.as_str(), max), ("system.db", f.size - 1));
            }
            other => panic!("ожидался Oversize: {other:?}"),
        }
        assert!(
            !called,
            "{}: поток читался до проверки размера",
            src.display()
        );
        let n = s
            .with_reader(&f.path, f.size, |r| {
                let mut buf = Vec::new();
                r.read_to_end(&mut buf)?;
                Ok(buf.len() as u64)
            })
            .unwrap();
        assert_eq!(n, f.size, "{}", src.display());
    }
}

/// Прогноз векторов: другой `model_id` — пересчёт по модели, другой `meta.chunker` —
/// перенарезка; совпали оба — из кэша.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_vector_plan_model_and_chunker() {
    let _g = CHUNKER.write().await;
    let (a, _) = seeded("rs-plan").await;
    let user = uid(&a);
    let db = a.st.users.get(user).await.unwrap();
    db.write(|tx| {
        tx.execute(
            "INSERT INTO embeddings (text_hash, model_id, dense, sparse, created_at)
             VALUES ('h1', 'm1@11111111', x'00', x'', '2026-01-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let cfg = cfg_of(&a);
    let same = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    db.write(|tx| {
        tx.execute(
            "UPDATE meta SET value = 'v0;bogus' WHERE key = 'chunker'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    let other_chunker = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    stop(a).await;
    let with_model = |m: &str| RestoreOpts {
        model_id: Some(m.to_string()),
        ..RestoreOpts::default()
    };
    let r = restore(
        &dst_cfg("rs-plan-1"),
        &same.path,
        &with_model("m2@22222222"),
    )
    .await
    .unwrap();
    match r.vectors {
        VectorPlan::Recompute { reason, chunks } => {
            assert_eq!(reason, "model");
            assert!(chunks > 0);
        }
        other => panic!("{other:?}"),
    }
    assert!(r.vectors.text().contains("другая модель") && r.text().contains("другая модель"));
    let r = restore(
        &dst_cfg("rs-plan-2"),
        &same.path,
        &with_model("m1@11111111"),
    )
    .await
    .unwrap();
    assert_eq!(r.vectors, VectorPlan::FromCache);
    let r = restore(
        &dst_cfg("rs-plan-3"),
        &other_chunker.path,
        &with_model("m1@11111111"),
    )
    .await
    .unwrap();
    match r.vectors {
        VectorPlan::Recompute { reason, chunks } => {
            assert_eq!(reason, "chunker");
            assert!(chunks > 0);
        }
        other => panic!("{other:?}"),
    }
}

/// Копия архивом zip восстанавливается так же, как каталог.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_zip_and_restore_from_zip() {
    let _g = CHUNKER.read().await;
    let (a, shas) = seeded("bk-zip").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    let zip = common::tmp("bk-zip-out").join("copy.zip");
    let rep = run_backup(
        &cfg,
        BackupOpts {
            dir: None,
            zip: Some(zip.clone()),
            ..BackupOpts::default()
        },
    )
    .await
    .unwrap();
    stop(a).await;
    assert_eq!(rep.path, zip);
    assert!(zip.is_file());
    let dst = dst_cfg("bk-zip-dst");
    let r = restore(&dst, &zip, &RestoreOpts::default()).await.unwrap();
    assert_eq!((r.dbs, r.blobs), (2, 2));
    let p = dst
        .data_dir
        .join("blobs")
        .join(user.to_string())
        .join(&shas[0][..2])
        .join(&shas[0]);
    assert_eq!(sha_hex(&p), shas[0]);
}

// ---------------------------------------------------------------- с моделью и Qdrant

const ML_NOTES: [(&str, &str); 12] = [
    (
        "kb/build",
        "# Сборка\n\nПроект собирается командой cargo build, тесты — cargo test.\n",
    ),
    (
        "kb/deploy",
        "# Развёртывание\n\nСервер ставится службой systemd или Windows.\n",
    ),
    (
        "kb/backup",
        "# Копии\n\nКопия базы снимается командой backup без остановки.\n",
    ),
    (
        "kb/qdrant",
        "# Векторный индекс\n\nQdrant хранит точки, пересобирается из кэша.\n",
    ),
    (
        "kb/vault",
        "# Секреты\n\nVault шифрует значения мастер-ключом сервера.\n",
    ),
    (
        "kb/tokens",
        "# Токены\n\nАгент получает токен доступа и адрес сервера.\n",
    ),
    (
        "kb/search",
        "# Поиск\n\nГибридный поиск: полнотекстовый и векторный каналы.\n",
    ),
    (
        "kb/chunks",
        "# Нарезка\n\nЗаметка делится на чанки по заголовкам и абзацам.\n",
    ),
    (
        "kb/hooks",
        "# Хуки\n\nХук сессии вызывает recall в начале работы агента.\n",
    ),
    (
        "kb/cache",
        "# Кэш\n\nВыжимки агентов хранятся в кэше с оценкой свежести.\n",
    ),
    (
        "kb/linux",
        "# Linux\n\nСтенд Debian с двумя ядрами CPU и двумя гигабайтами памяти.\n",
    ),
    (
        "kb/gpu",
        "# GPU\n\nМодель fp16 работает на CUDA, int8 — на процессоре.\n",
    ),
];

const ML_QUERIES: [&str; 10] = [
    "как собрать проект",
    "служба systemd",
    "копия без остановки",
    "пересборка индекса",
    "шифрование секретов",
    "токен агента",
    "гибридный поиск",
    "чанки заметки",
    "recall в начале сессии",
    "стенд Debian",
];

/// Выдача на [`ML_QUERIES`] токеном `token` (токены переезжают с копией `system.db`) в новой
/// сессии `session` (выданное сессии понижается, а сессии тоже переезжают): по запросу —
/// `(путь, балл)` первых шести (шестой — только чтобы увидеть ничью на пятом месте).
async fn top6(a: &Api, token: &str, session: &str) -> Vec<Vec<(String, f64)>> {
    let mut out = Vec::new();
    for q in ML_QUERIES {
        let r = a
            .tok_h(
                token,
                Method::POST,
                "/api/v1/search",
                Some(json!({"query": q, "top_k": 6})),
                &[("x-zam-session", session)],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let j = r.json();
        out.push(
            common::attach::items(&j)
                .iter()
                .map(|i| {
                    (
                        i["path"].as_str().unwrap_or_default().to_string(),
                        i["score"].as_f64().unwrap_or_default(),
                    )
                })
                .collect(),
        );
    }
    out
}

/// Топ-5 совпадают: баллы первых пяти равны, пути — на каждом месте, где балл не делит ничью
/// с соседом (порядок равных баллов от Qdrant не зависит от содержимого).
fn same_top5(before: &[Vec<(String, f64)>], after: &[Vec<(String, f64)>]) {
    const EPS: f64 = 1e-4;
    for (k, (x, y)) in before.iter().zip(after).enumerate() {
        let n = x.len().min(5);
        assert_eq!(n, y.len().min(5), "запрос {k}: {x:?} / {y:?}");
        for i in 0..n {
            assert!(
                (x[i].1 - y[i].1).abs() < EPS,
                "запрос {k}, место {i}: {x:?} / {y:?}"
            );
            let tied = x
                .iter()
                .enumerate()
                .any(|(j, (_, s))| j != i && (s - x[i].1).abs() < EPS);
            if !tied {
                assert_eq!(x[i].0, y[i].0, "запрос {k}, место {i}: {x:?} / {y:?}");
            }
        }
    }
}

async fn index_all(a: &Api) {
    for (p, t) in ML_NOTES {
        a.note("knowledge", p, t).await;
    }
    let db = a.st.users.get(uid(a)).await.unwrap();
    common::ml::until(
        "все заметки проиндексированы",
        common::ml::READY,
        async || {
            db.read(|c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM nodes WHERE kind = 'note' AND index_state <> 'indexed'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap()
                == 0
        },
    )
    .await;
}

async fn points(a: &Api) -> u64 {
    let f = common::api::vector_base(a, uid(a)).await;
    a.st.index.vector.as_ref().unwrap().count(&f).await.unwrap()
}

/// Точки после затихания воркера (пачки и свёртки L0 папок закончены, число не меняется).
async fn settled_points(a: &Api) -> u64 {
    let mut last = u64::MAX;
    let t = Instant::now();
    loop {
        let w = a.st.index.worker.status();
        let n = points(a).await;
        if !w.batch_running && w.rollups_pending == 0 && !w.reindex_running && n == last {
            return n;
        }
        assert!(t.elapsed() < common::ml::READY, "воркер не затих: {w:?}");
        last = n;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Внешний Qdrant (без супервизора, флаг `.zam-reindex` не читается): первая же пересборка по
/// `meta.reindex_pending` пишет точки из кэша.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_external_qdrant_rebuilds_from_cache() {
    use common::ml::{MINILM, external, have, ml};
    if !have(MINILM) {
        return;
    }
    let _g = CHUNKER.write().await;
    let qa = common::qdrant::TestQdrant::start("rs-ext-a");
    let a = api("rs-ext-a", |c| {
        ml(c, MINILM);
        external(c, &qa);
    })
    .await;
    common::ml::vector_ready(&a).await;
    index_all(&a).await;
    let want = settled_points(&a).await;
    assert!(want > 0);
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    stop(a).await;
    drop(qa);

    let qb = common::qdrant::TestQdrant::start("rs-ext-b");
    let mut dst = dst_cfg("rs-ext-b");
    ml(&mut dst, MINILM);
    external(&mut dst, &qb);
    let r = restore(&dst, &rep.path, &RestoreOpts::default())
        .await
        .unwrap();
    assert_eq!(r.vectors, VectorPlan::FromCache, "{}", r.text());
    let b = api_with(dst.clone()).await;
    common::ml::until_diag(
        "точки из кэша",
        common::ml::READY,
        async || b.st.index.vector_available().is_ok() && points(&b).await == want,
        async || format!("ожидалось {want}; {}", common::ml::vector_diag(&b)),
    )
    .await;
    let db = b.st.users.get(uid(&b)).await.unwrap();
    common::ml::until(
        "отметка reindex снята",
        common::ml::READY,
        async || zam_store::pending_reindex(&db).await.unwrap().is_none(),
    )
    .await;
    assert_eq!(b.st.index.worker.embedded_texts(), 0, "без инференса");
    stop(b).await;
}

/// Совпали `model_id` и `meta.chunker`: первый `serve` (управляемый Qdrant) пересобирает
/// индекс из кэша — модель не вызывается, перенарезки нет, топ-5 на 10 запросах совпадает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_then_serve_rebuilds_from_cache_no_inference() {
    use common::ml::{MINILM, external, have, ml};
    use common::qdrant::{free_port, qdrant_bin};
    if !have(MINILM) {
        return;
    }
    let _g = CHUNKER.write().await;
    let qa = common::qdrant::TestQdrant::start("rs-serve-a");
    let a = api("rs-serve-a", |c| {
        ml(c, MINILM);
        external(c, &qa);
    })
    .await;
    common::ml::vector_ready(&a).await;
    index_all(&a).await;
    let want = settled_points(&a).await;
    let token = a.token.clone();
    let before = top6(&a, &token, "t18a-before").await;
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    stop(a).await;
    drop(qa);

    let mut dst = dst_cfg("rs-serve-b");
    ml(&mut dst, MINILM);
    dst.qdrant.mode = zam_server::config::QdrantMode::Managed;
    dst.qdrant.binary = Some(qdrant_bin());
    dst.qdrant.http_port = free_port();
    dst.qdrant.grpc_port = free_port();
    let r = restore(&dst, &rep.path, &RestoreOpts::default())
        .await
        .unwrap();
    assert_eq!(r.vectors, VectorPlan::FromCache, "{}", r.text());
    let restored = dst
        .data_dir
        .join("users")
        .join(format!("{}.db", r_user(&rep.path)));
    let seq_before = count(&restored, "SELECT coalesce(max(seq), 0) FROM chunks");
    let b = api_with(dst.clone()).await;
    common::ml::until_diag(
        "точки из кэша",
        common::ml::READY,
        async || b.st.index.vector_available().is_ok() && points(&b).await == want,
        async || {
            format!(
                "ожидалось {want}, есть {}; {}",
                points(&b).await,
                common::ml::vector_diag(&b)
            )
        },
    )
    .await;
    let db = b.st.users.get(uid(&b)).await.unwrap();
    common::ml::until(
        "отметка reindex снята",
        common::ml::READY,
        async || zam_store::pending_reindex(&db).await.unwrap().is_none(),
    )
    .await;
    // стёртое хранилище и новая коллекция не перенарезают базу с отметкой reindex: ни
    // новых чанков, ни заданий
    assert_eq!(settled_points(&b).await, want);
    let (seq, jobs) = db
        .read(|c| {
            Ok((
                c.query_row("SELECT coalesce(max(seq), 0) FROM chunks", [], |r| {
                    r.get::<_, i64>(0)
                })?,
                c.query_row(
                    "SELECT count(*) FROM nodes WHERE kind = 'note' AND index_state <> 'indexed'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(seq, seq_before, "чанки не перенарезаны");
    assert_eq!(jobs, 0, "заметки не ставились в очередь заново");
    assert_eq!(
        b.st.index.worker.embedded_texts(),
        0,
        "модель не вызывалась"
    );
    assert!(
        b.st.users.rechunk_progress(uid(&b)).await.is_none(),
        "перенарезки нет"
    );
    same_top5(&before, &top6(&b, &token, "t18a-after").await);
    stop(b).await;
}

/// Пользователь единственной базы копии.
fn r_user(copy: &Path) -> String {
    let m = read_manifest(copy);
    m.files
        .iter()
        .find_map(|f| {
            f.path
                .strip_prefix("users/")
                .and_then(|x| x.strip_suffix(".db"))
                .map(str::to_string)
        })
        .unwrap()
}

// ---------------------------------------------------------------- расписание

fn at(s: &str) -> jiff::Timestamp {
    s.parse().unwrap()
}

#[test]
fn schedule_tick_cases() {
    let daily = BackupSection {
        schedule: BackupSchedule::Daily,
        ..BackupSection::default()
    };
    let off = BackupSection::default();
    let copies = |days: &[u32]| -> Vec<PathBuf> {
        days.iter()
            .map(|d| PathBuf::from(format!("b/2026-11-{d:02}_033000")))
            .collect()
    };
    // выключено — всегда пропуск
    assert_eq!(
        tick(at("2026-11-08T04:00:00Z"), None, &[], &off),
        vec![Action::Skip]
    );
    // до at — пропуск, после — копия
    assert_eq!(
        tick(
            at("2026-11-08T03:29:59Z"),
            Some(at("2026-11-07T03:30:00Z")),
            &copies(&[7]),
            &daily
        ),
        vec![Action::Skip]
    );
    assert_eq!(
        tick(
            at("2026-11-08T03:30:00Z"),
            Some(at("2026-11-07T03:30:00Z")),
            &copies(&[7]),
            &daily
        ),
        vec![Action::Backup]
    );
    // первая копия — только с сегодняшнего at
    assert_eq!(
        tick(at("2026-11-08T01:00:00Z"), None, &[], &daily),
        vec![Action::Skip]
    );
    assert_eq!(
        tick(at("2026-11-08T05:00:00Z"), None, &[], &daily),
        vec![Action::Backup]
    );
    // сегодня копия уже была
    assert_eq!(
        tick(
            at("2026-11-08T23:00:00Z"),
            Some(at("2026-11-08T03:30:05Z")),
            &copies(&[8]),
            &daily
        ),
        vec![Action::Skip]
    );
    // 9 суток копий при keep = 7 — удаление двух старших
    let nine = copies(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(
        tick(
            at("2026-11-09T05:00:00Z"),
            Some(at("2026-11-09T03:30:00Z")),
            &nine,
            &daily
        ),
        vec![Action::Prune(nine[..2].to_vec())]
    );
    // срок копии — только копия: лишние удаляются следующим шагом после успешной копии
    let eight = copies(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        tick(
            at("2026-11-09T03:31:00Z"),
            Some(at("2026-11-08T03:30:00Z")),
            &eight,
            &daily
        ),
        vec![Action::Backup]
    );
}

/// `GET /index/status` → `backup`: копии нет — `no_recent_backup`; после копии — время и без
/// предупреждения.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn index_status_no_recent_backup() {
    let _g = CHUNKER.read().await;
    let a = api("bk-status", |_| {}).await;
    let s = a.t(Method::GET, "/api/v1/index/status", None).await;
    assert_eq!(s.status, StatusCode::OK, "{}", s.text());
    assert_eq!(
        s.json()["backup"],
        json!({"last_at": null, "schedule": "off", "warning": "no_recent_backup"})
    );
    run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let b = a.t(Method::GET, "/api/v1/index/status", None).await.json()["backup"].clone();
    assert!(b["last_at"].is_string(), "{b}");
    assert_eq!(b["warning"], Value::Null);
    // старая копия (больше warn_days) — снова предупреждение
    let cfg = cfg_of(&a);
    let later = zam_store::time::now() + jiff::SignedDuration::from_hours(24 * 8);
    assert_eq!(
        zam_server::backup::status_json(&cfg, later)["warning"],
        "no_recent_backup"
    );
    stop(a).await;
}

// ---------------------------------------------------------------- правки ревью 18a

/// Копирует дерево каталога (без лока) — «снимок диска» в момент аварии.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        let name = e.file_name();
        if name == ".zam.lock" {
            continue;
        }
        if p.is_dir() {
            copy_tree(&p, &to.join(&name));
        } else {
            std::fs::copy(&p, to.join(&name)).unwrap();
        }
    }
}

/// C1: сервер убит — у базы `-wal` с закоммиченными кадрами, лок свободен. Копия под своим
/// локом читает базу с восстановлением WAL (не `immutable=1`): в копии все записи.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_crashed_wal_under_own_lock_keeps_commits() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-crash-wal").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    stop(a).await;
    let udb = cfg.data_dir.join("users").join(format!("{user}.db"));
    // писатель «падает» с кадрами в WAL: контрольных точек нет, соединение живо, пока
    // делается снимок диска
    let c = rusqlite::Connection::open(&udb).unwrap();
    c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let mode: String = c
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    for i in 0..100 {
        c.execute(
            "INSERT INTO meta (key, value) VALUES (?1, 'x')",
            [format!("t18a-crash-{i}")],
        )
        .unwrap();
    }
    let crashed = common::tmp("bk-crash-wal-disk").join("d");
    copy_tree(&cfg.data_dir, &crashed);
    drop(c);
    let cudb = crashed.join("users").join(format!("{user}.db"));
    assert!(
        zam_store::backup::wal_size(&cudb) > 0,
        "в снимке диска нет WAL"
    );
    let mut c2 = cfg.clone();
    c2.data_dir = crashed.clone();
    let rep = run_backup(&c2, BackupOpts::default()).await.unwrap();
    let copy = rep.path.join("users").join(format!("{user}.db"));
    assert_eq!(
        count(
            &copy,
            "SELECT count(*) FROM meta WHERE key LIKE 't18a-crash-%'"
        ),
        100
    );
}

/// I2: секрет Vault первого пользователя, созданный во время копии (ключ `user_keys` — после
/// первого снимка `system.db`): в копию идёт второй снимок `system.db`, ключ в нём есть.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_system_snapshot_after_user_dbs() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-sys-second").await;
    let cfg = cfg_of(&a);
    let user = uid(&a);
    let sys = cfg.data_dir.join("system.db");
    let uid_s = user.to_string();
    test_hooks::set_after_first_snapshot(
        &cfg.data_dir,
        Some(Arc::new(move || {
            let c = rusqlite::Connection::open(&sys).unwrap();
            c.busy_timeout(Duration::from_secs(10)).unwrap();
            c.execute(
                "INSERT OR IGNORE INTO user_keys (user_id, wrapped, created_at)
                 VALUES (?1, x'00', '2026-11-08T00:00:00Z')",
                [&uid_s],
            )
            .unwrap();
        })),
    );
    let r = run_backup(&cfg, BackupOpts::default()).await;
    test_hooks::set_after_first_snapshot(&cfg.data_dir, None);
    let rep = r.unwrap();
    assert_eq!(
        count(
            &rep.path.join("system.db"),
            &format!("SELECT count(*) FROM user_keys WHERE user_id = '{user}'")
        ),
        1,
        "ключ Vault, записанный во время копии, в копии system.db"
    );
    stop(a).await;
}

/// I5: архив — место с запасом на сборку и zip; сбой записи архива не оставляет `.tmp` и
/// сборки.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_zip_space_and_tmp_cleanup() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-zip-fail").await;
    let cfg = cfg_of(&a);
    let out = common::tmp("bk-zip-fail-out");
    let zip = out.join("copy.zip");
    let opts = BackupOpts {
        dir: None,
        zip: Some(zip.clone()),
        ..BackupOpts::default()
    };
    // места хватает каталогу, но не сборке и архиву вместе
    test_hooks::set_free_space(&cfg.data_dir, Some(1));
    let r = run_backup(&cfg, BackupOpts::default()).await;
    test_hooks::set_free_space(&cfg.data_dir, None);
    let dir_need = match r {
        Err(BackupError::NoSpace { need, .. }) => need,
        other => panic!("{other:?}"),
    };
    test_hooks::set_free_space(&cfg.data_dir, Some(dir_need + dir_need / 2));
    let r = run_backup(&cfg, opts.clone()).await;
    test_hooks::set_free_space(&cfg.data_dir, None);
    assert!(matches!(r, Err(BackupError::NoSpace { .. })), "{r:?}");
    test_hooks::set_fail_point(&cfg.data_dir, Some("zip"));
    let r = run_backup(&cfg, opts.clone()).await;
    test_hooks::set_fail_point(&cfg.data_dir, None);
    assert!(r.is_err());
    assert_eq!(tree(&out), Vec::<String>::new(), "остатки архива");
    run_backup(&cfg, opts).await.unwrap();
    assert_eq!(tree(&out), vec!["copy.zip".to_string()]);
    stop(a).await;
}

/// I6: остаток `system.db-wal` без `system.db` — каталог не пуст; с `--replace` он уходит в
/// `pre-restore-…`, а не применяется к восстановленной базе.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_leftover_wal_is_nonempty() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-leftover").await;
    let dst = dst_cfg("rs-leftover-dst");
    std::fs::create_dir_all(&dst.data_dir).unwrap();
    std::fs::write(dst.data_dir.join("system.db-wal"), b"stale wal").unwrap();
    let r = restore(&dst, &copy, &RestoreOpts::default()).await;
    assert!(matches!(r, Err(BackupError::NotEmpty)), "{r:?}");
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let rep = restore(&dst, &copy, &opts).await.unwrap();
    let moved = rep.moved_to.unwrap();
    assert!(moved.join("system.db-wal").is_file());
    assert!(
        !dst.data_dir.join("system.db-wal").exists() || {
            // открытие восстановленной базы создаёт свой WAL — не прежний
            std::fs::read(dst.data_dir.join("system.db-wal")).unwrap() != b"stale wal"
        }
    );
}

/// I1: сбой посередине переноса на место (тестовая точка) — каталог помечен незавершённым:
/// сервер и копия отказывают; повтор `restore --replace` восстанавливает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_crash_mid_place_refused_until_replace() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, _) = copy_of("rs-crash").await;
    let dst = dst_cfg("rs-crash-dst");
    test_hooks::set_fail_point(&dst.data_dir, Some("restore_place"));
    let r = restore(&dst, &copy, &RestoreOpts::default()).await;
    test_hooks::set_fail_point(&dst.data_dir, None);
    match &r {
        Err(e @ BackupError::RestoreFailed { .. }) => {
            assert!(e.to_string().contains("--replace"), "{e}");
        }
        other => panic!("ожидался RestoreFailed: {other:?}"),
    }
    assert!(zam_store::restore_incomplete(&dst.data_dir));
    // сервер не принимает полувосстановленный каталог
    let Err(e) = zam_server::build(dst.clone(), Some("pw".into())).await else {
        panic!("сервер принял полувосстановленный каталог");
    };
    assert!(e.to_string().contains("не завершено"), "{e}");
    assert!(matches!(
        run_backup(&dst, BackupOpts::default()).await,
        Err(BackupError::Store(
            zam_store::StoreError::RestoreIncomplete(_)
        ))
    ));
    // без --replace — «не пуст»
    assert!(matches!(
        restore(&dst, &copy, &RestoreOpts::default()).await,
        Err(BackupError::NotEmpty)
    ));
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let rep = restore(&dst, &copy, &opts).await.unwrap();
    assert!(rep.moved_to.is_some());
    assert!(!zam_store::restore_incomplete(&dst.data_dir));
    assert!(
        dst.data_dir
            .join("users")
            .join(format!("{user}.db"))
            .is_file()
    );
    let b = api_with(dst).await;
    assert_eq!(uid(&b), user, "прежний администратор, не новый");
    stop(b).await;
}

/// M7: во время копии (признак `.zam-backup` удерживается) restore отказывает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_refuses_during_backup() {
    let _g = CHUNKER.read().await;
    let (copy, _, _, _) = copy_of("rs-during-backup").await;
    let dst = dst_cfg("rs-during-backup-dst");
    std::fs::create_dir_all(&dst.data_dir).unwrap();
    let hold = zam_store::hold_backup_flag(&dst.data_dir).unwrap();
    let r = restore(&dst, &copy, &RestoreOpts::default()).await;
    assert!(matches!(r, Err(BackupError::BackupInProgress)), "{r:?}");
    drop(hold);
    restore(&dst, &copy, &RestoreOpts::default()).await.unwrap();
}

/// I3, I4: неудачная автокопия не удаляет хорошие копии (`keep = 1`) и не повторяется каждую
/// минуту — следующая попытка в следующий срок; удачная — ротация по новому списку.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_tick_failure_keeps_copies_and_waits_slot() {
    let _g = CHUNKER.read().await;
    use zam_server::maintenance::{BackupState, backup_tick};
    let (a, _) = seeded("bk-tick").await;
    let mut cfg = cfg_of(&a);
    cfg.backup.schedule = BackupSchedule::Daily;
    cfg.backup.keep = 1;
    let dir = cfg.backup.dir(&cfg.data_dir);
    let good = run_backup(&cfg, BackupOpts::default()).await.unwrap().path;
    // копия «вчерашняя»: срок сегодняшнего at наступил
    let yesterday = dir.join("2000-01-01_033000");
    std::fs::rename(&good, &yesterday).unwrap();
    let now = at("2026-11-08T04:00:00Z");
    let mut st = BackupState::default();
    let (lock, system) = (&a.st.backups, &a.st.system);
    test_hooks::set_free_space(&cfg.data_dir, Some(1));
    let o = backup_tick(&cfg, now, &mut st, lock, system).await;
    assert_eq!((o.backup, o.pruned), (Some(false), 0));
    assert!(
        yesterday.join(MANIFEST_FILE).is_file(),
        "хорошая копия цела"
    );
    // минута спустя — без новой попытки
    let o = backup_tick(
        &cfg,
        now + jiff::SignedDuration::from_mins(1),
        &mut st,
        lock,
        system,
    )
    .await;
    assert_eq!((o.backup, o.pruned), (None, 0));
    assert_eq!(st.failures, 1);
    test_hooks::set_free_space(&cfg.data_dir, None);
    // следующий срок — копия и ротация по фактическому списку
    let o = backup_tick(
        &cfg,
        now + jiff::SignedDuration::from_hours(24),
        &mut st,
        lock,
        system,
    )
    .await;
    assert_eq!((o.backup, o.pruned), (Some(true), 1));
    let left = zam_server::backup::list_copies(&dir);
    assert_eq!(left.len(), 1);
    assert_ne!(left[0], yesterday);
    stop(a).await;
}

/// M11: на Linux копия доступна только владельцу.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_owner_only_permissions() {
    let _g = CHUNKER.read().await;
    use std::os::unix::fs::PermissionsExt;
    let (a, _) = seeded("bk-perms").await;
    let rep = run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&rep.path), 0o700);
    assert_eq!(mode(&rep.path.join("system.db")), 0o600);
    assert_eq!(mode(&rep.path.join(MANIFEST_FILE)), 0o600);
    stop(a).await;
}

// ---------------------------------------------------------------- повторное ревью 18a

/// Делает файл «старым» (время изменения — `h` часов назад).
fn age_file(p: &Path, h: u64) {
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(h * 3600))
        .unwrap();
}

/// N2: удаляются только свои брошенные сборки — `yyyy-MM-dd_HHmmss.partial` каталога копий и
/// `<архив>.partial`/`<архив>.tmp` (любое расширение архива); чужие `*.partial`/`*.tmp` остаются.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_cleans_only_own_partials() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-own-partials").await;
    let mut cfg = cfg_of(&a);
    cfg.backup.flag_max_hours = 1;
    let copies = cfg.backup.dir(&cfg.data_dir);
    let out = common::tmp("bk-own-partials-out");
    std::fs::create_dir_all(&copies).unwrap();
    let mine = [
        copies.join("2026-01-01_000000.partial"),
        out.join("copy.bin.tmp"),
        out.join("copy.bin.partial"),
    ];
    let foreign = [
        copies.join("notes.partial"),
        copies.join("x.zip.tmp"),
        out.join("other.zip.tmp"),
        out.join("my.partial"),
        out.join("copy.tmp"),
    ];
    for p in mine.iter().chain(&foreign) {
        std::fs::write(p, b"x").unwrap();
        age_file(p, 2);
    }
    run_backup(&cfg, BackupOpts::default()).await.unwrap();
    run_backup(
        &cfg,
        BackupOpts {
            dir: None,
            zip: Some(out.join("copy.bin")),
            ..BackupOpts::default()
        },
    )
    .await
    .unwrap();
    for p in &mine {
        assert!(!p.exists(), "своя сборка осталась: {}", p.display());
    }
    for p in &foreign {
        assert!(p.exists(), "чужой файл удалён: {}", p.display());
    }
    stop(a).await;
}

/// N3: повторные сбои восстановления складывают прежние данные в один `pre-restore-…`
/// (из признака незавершённого восстановления), остатки прерванного переноса — в его
/// `restore-remnants-…`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_repeated_failures_single_pre_restore() {
    let _g = CHUNKER.read().await;
    let (copy, _, user, _) = copy_of("rs-repeat").await;
    let dst = dst_cfg("rs-repeat-dst");
    let old = api_with(dst.clone()).await;
    let old_admin = uid(&old);
    stop(old).await;
    let opts = RestoreOpts {
        replace: true,
        ..RestoreOpts::default()
    };
    let mut first = None;
    for _ in 0..2 {
        test_hooks::set_fail_point(&dst.data_dir, Some("restore_place"));
        let r = restore(&dst, &copy, &opts).await;
        test_hooks::set_fail_point(&dst.data_dir, None);
        match r {
            Err(BackupError::RestoreFailed {
                moved_to: Some(m), ..
            }) => {
                assert_eq!(
                    first.get_or_insert(m.clone()),
                    &m,
                    "один каталог прежних данных"
                );
            }
            other => panic!("ожидался RestoreFailed с moved_to: {other:?}"),
        }
    }
    let rep = restore(&dst, &copy, &opts).await.unwrap();
    let pre = first.unwrap();
    assert_eq!(rep.moved_to.as_ref(), Some(&pre));
    let pres: Vec<_> = std::fs::read_dir(dst.data_dir.join("backups"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-restore-"))
        .collect();
    assert_eq!(pres.len(), 1, "{:?}", tree(&dst.data_dir.join("backups")));
    // прежние данные целы и на месте в одном каталоге
    assert!(pre.join("users").join(format!("{old_admin}.db")).is_file());
    let sys = pre.join("system.db");
    assert_eq!(
        count(
            &sys,
            &format!("SELECT count(*) FROM users WHERE id = '{old_admin}'")
        ),
        1
    );
    assert!(
        dst.data_dir
            .join("users")
            .join(format!("{user}.db"))
            .is_file()
    );
}

/// P4: сборку, лок которой держит живой процесс копии, чистильщик не трогает даже старой; с
/// освобождённым локом (копия умерла) — удаляет сразу.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_keeps_live_stage_removes_dead() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-live-stage").await;
    let cfg = cfg_of(&a);
    let copies = cfg.backup.dir(&cfg.data_dir);
    let live = copies.join("2026-01-02_000000.partial");
    let dead = copies.join("2026-01-03_000000.partial");
    for d in [&live, &dead] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join(".zam-building"), b"").unwrap();
    }
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(live.join(".zam-building"))
        .unwrap();
    fs4::FileExt::lock(&lock).unwrap();
    // живая сборка старше flag_max_hours: решает лок, а не возраст
    age_dir(&live, cfg.backup.flag_max_hours as u64 + 2);
    run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert!(live.is_dir(), "живая сборка удалена");
    assert!(!dead.exists(), "брошенная сборка осталась");
    fs4::FileExt::unlock(&lock).unwrap();
    drop(lock);
    run_backup(&cfg, BackupOpts::default()).await.unwrap();
    assert!(!live.exists(), "сборка с освобождённым локом осталась");
    stop(a).await;
}

/// Делает каталог «старым» (время изменения — `h` часов назад).
fn age_dir(p: &Path, h: u64) {
    let t = std::time::SystemTime::now() - Duration::from_secs(h * 3600);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES (SetFileTime) и FILE_FLAG_BACKUP_SEMANTICS (открыть каталог)
        std::fs::File::options()
            .access_mode(0x0100)
            .custom_flags(0x0200_0000)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
    #[cfg(unix)]
    {
        let secs = t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let st = Command::new("touch")
            .arg("-m")
            .arg("-d")
            .arg(format!("@{secs}"))
            .arg(p)
            .status()
            .unwrap();
        assert!(st.success());
    }
    let age = std::fs::metadata(p)
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap();
    assert!(
        age > Duration::from_secs((h - 1) * 3600),
        "каталог не состарен"
    );
}

/// Q2: сборку того же архива держит живая копия — вторая копия отказывает, сборку не трогает.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_zip_refuses_when_stage_busy() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-zip-busy").await;
    let cfg = cfg_of(&a);
    let zip = common::tmp("bk-zip-busy-out").join("copy.zip");
    let mut s = zip.as_os_str().to_owned();
    s.push(".partial");
    let stage = PathBuf::from(s);
    std::fs::create_dir_all(&stage).unwrap();
    let lock = std::fs::File::create(stage.join(".zam-building")).unwrap();
    fs4::FileExt::lock(&lock).unwrap();
    let opts = BackupOpts {
        dir: None,
        zip: Some(zip.clone()),
        ..BackupOpts::default()
    };
    let r = run_backup(&cfg, opts.clone()).await;
    assert!(matches!(r, Err(BackupError::StageBusy(_))), "{r:?}");
    assert!(
        stage.join(".zam-building").is_file(),
        "чужую сборку тронули"
    );
    fs4::FileExt::unlock(&lock).unwrap();
    drop(lock);
    run_backup(&cfg, opts).await.unwrap();
    assert!(zip.is_file());
    stop(a).await;
}

// ---------------------------------------------------------------- привязки к машине (18c)

/// Имя «старой машины» в заголовках атрибуции корпуса привязок.
const OLD_MACHINE: &str = "win-old-box-18c";

/// Проверка привязок — общий исходник с `cargo xtask transfer-check bindings` (формы пути,
/// границы имени машины, поля `machine`, BLOB zstd — см. описание модуля): тест и команда не
/// расходятся. Зависимости модуля есть у обоих крейтов.
#[path = "../../../xtask/src/transfer_check/bindings.rs"]
mod bindings;

/// §12б.1, §17 п. 24 (задача 18c): копия сервера с корпусом всех видов (заметки, вложения PDF и
/// DOCX, Vault с раскрытием, идеи, задачи, вопросы, словарь, insight, отчёт с картинкой, карта
/// кода, сессия, запросы доступа других пользователей), снятая при работающем сервере, после
/// `restore` в другой каталог не содержит ни в одной текстовой ячейке баз, кроме атрибуции
/// `machine`, абсолютного пути `data_dir` старой машины и её имени; базы — `integrity_check` ok.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_has_no_machine_bindings() {
    let _g = CHUNKER.read().await;
    let pdfium = common::attach::pdfium();
    let with_pdf = pdfium.is_some();
    let a = api("bind-src", |c| c.docs.pdfium_dylib = pdfium).await;
    common::heavy::load(&a, &common::heavy::spec("sh-01")).await;
    let sol = common::heavy::SOL;
    let h = [
        ("x-zam-session", "bind-sess-1"),
        ("x-zam-machine", OLD_MACHINE),
    ];
    // заметка с вложениями PDF и DOCX
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/nodes",
            Some(
                json!({"space": "knowledge", "path": "docs/handbook", "kind": "note",
                        "content": "# Справочник\n\nСборка — cargo build.\n"}),
            ),
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let node = r.json()["id"].as_str().unwrap().to_string();
    let pdf = zam_docs::test_pdf::build(&[zam_docs::test_pdf::Page::default().line(
        72.0,
        700.0,
        "The obsidian heron delivered copper kettles.",
    )]);
    common::attach::upload(&a, &a.token, &node, "handbook.pdf", &pdf).await;
    let docx = common::attach::docx(&["The vermilion otter archived glass marbles."]);
    common::attach::upload(&a, &a.token, &node, "handbook.docx", &docx).await;
    // секрет Vault решения и его раскрытие (аудит `vault.reveal` с машиной)
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            &format!("/api/v1/spaces/{sol}/vault"),
            Some(json!({"title": "deploy-key", "data": {"type": "token"},
                        "secret": "zv-bind-c2VjcmV0-k9"})),
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    let vid = r.json()["id"].as_str().unwrap().to_string();
    let r = a
        .tok_h(
            &a.token,
            Method::GET,
            &format!("/api/v1/vault/{vid}?reveal=1"),
            None,
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // идея и insight с машиной в атрибуции
    for body in [
        json!({"kind": "idea", "title": "Перенос памяти", "body": "Проверить переезд.",
               "data": {"origin": "agent"}}),
        json!({"kind": "insight", "title": "Переезд", "body": "Ключ — отдельно.",
               "data": {"kind": "gotcha"}, "force": true}),
    ] {
        let r = a
            .tok_h(
                &a.token,
                Method::POST,
                &format!("/api/v1/spaces/{sol}/entries"),
                Some(body),
                &h,
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    }
    // отчёт с картинкой (multipart, как `zam report`)
    let meta = json!({"title": "Отчёт переезда", "body": "# Итог\n\n![loss](figs/loss.png)\n"});
    let png = common::reports::png(3, 300);
    let mut rb = axum::http::Request::post(format!("/api/v1/spaces/{sol}/entries"))
        .header("authorization", format!("Bearer {}", a.token))
        .header(
            "content-type",
            format!(
                "multipart/form-data; boundary={}",
                common::reports::BOUNDARY
            ),
        );
    for (k, v) in h {
        rb = rb.header(k, v);
    }
    let body = common::reports::multipart(&meta, &[("figs/loss.png", &png)]);
    let r = a.send(rb.body(axum::body::Body::from(body)).unwrap()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    // поиск в сессии (сессия с машиной)
    let r = a
        .tok_h(
            &a.token,
            Method::POST,
            "/api/v1/search",
            Some(json!({"query": "сборка"})),
            &h,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // разбор вложений — до копии (ошибки разбора — тоже текст базы)
    let user = uid(&a);
    let mut files = vec!["handbook.docx"];
    if with_pdf {
        files.push("handbook.pdf");
    }
    let nid: Id = node.parse().unwrap();
    let t0 = Instant::now();
    loop {
        let docs = zam_store::list_attachments(&common::attach::db(&a, user).await, nid)
            .await
            .unwrap();
        let state = |f: &str| {
            docs.iter()
                .find(|d| d.filename == f)
                .map(|d| (d.extract_state, d.extract_error.clone()))
        };
        if files
            .iter()
            .all(|f| state(f).is_some_and(|s| s.0 == zam_store::ExtractState::Done))
        {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(180),
            "вложения не разобраны: {:?}",
            files.iter().map(|f| (f, state(f))).collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let cfg = cfg_of(&a);
    let rep = run_backup(&cfg, BackupOpts::default()).await.unwrap();
    stop(a).await;
    let m = read_manifest(&rep.path);
    let dst = dst_cfg("bind-dst");
    restore(&dst, &rep.path, &RestoreOpts::default())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Иглы. Пути старой машины: каталог данных и его родитель, каталог моделей, библиотека
    // pdfium, каталог исполняемых файлов (тест и `zam-server` рабочего процесса) — как есть и
    // канонические; слишком общие (корень диска) пропускаются. Имена: заголовок атрибуции и
    // имя машины-источника из описи — если оно приметное (от 4 символов и не из одних букв):
    // имя-слово раннера (`dev`, `runner`) совпало бы с текстом корпуса — ложный красный.
    let lossy = |p: &Path| p.to_string_lossy().into_owned();
    let mut needles = bindings::Needles::new(&[lossy(&cfg.data_dir)], &[OLD_MACHINE]).unwrap();
    let mut paths = vec![cfg.data_dir.clone(), cfg.ml.models_dir(&cfg.data_dir)];
    paths.extend(cfg.data_dir.parent().map(Path::to_path_buf));
    paths.extend(cfg.docs.pdfium_dylib.clone());
    let exe_dir = |p: PathBuf| p.parent().map(Path::to_path_buf);
    paths.extend(std::env::current_exe().ok().and_then(exe_dir));
    paths.extend(cfg.docs.worker_program.clone().and_then(exe_dir));
    for p in paths.clone() {
        paths.extend(p.canonicalize().ok());
    }
    for p in &paths {
        needles.add_path_if_specific(&lossy(p));
    }
    assert!(needles.paths().len() >= 3, "{needles:?}");
    if let Some(src) = &m.source_machine {
        needles.add_machine_if_distinct(src);
    }
    let scan = bindings::scan(&dst.data_dir, &needles).unwrap();
    assert!(
        scan.hits.is_empty(),
        "привязки к старой машине ({needles:?}):\n{}",
        scan.hits.join("\n")
    );
    // проверка не пустая: system.db и базы пользователей мира (владелец и участники), текст и
    // распакованные BLOB zstd (`blob_extract.units`)
    assert!(scan.dbs >= 2, "{scan:?}");
    assert!(scan.text_cells > 100, "{scan:?}");
    assert!(scan.blob_cells > 0, "{scan:?}");
    // атрибуция `machine` при этом сохранена — проверка не пустая
    let udb = dst.data_dir.join("users").join(format!("{user}.db"));
    assert!(
        count(
            &udb,
            &format!("SELECT count(*) FROM revisions WHERE machine = '{OLD_MACHINE}'")
        ) > 0
    );
    assert!(
        count(
            &udb,
            &format!("SELECT count(*) FROM entry_revisions WHERE machine = '{OLD_MACHINE}'")
        ) > 0
    );
    for p in tree(&dst.data_dir.join("users"))
        .iter()
        .filter(|p| p.ends_with(".db"))
    {
        let ok: String = sqlite(&dst.data_dir.join("users").join(p))
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ok, "ok", "{p}");
    }
    // Контроль проверки: каждая форма записи пути старой машины и её имя вне поля `machine`
    // подкладываются в восстановленную базу по одной — и каждая находится (ровно одна
    // находка), а после удаления база снова чиста.
    let back = lossy(&cfg.data_dir).replace('/', "\\");
    let zst = |t: &str| zstd::bulk::compress(t.as_bytes(), 3).unwrap();
    let text = |t: String| rusqlite::types::Value::Text(t);
    let controls = [
        ("путь через `\\`", text(format!("см. {back}\\blobs"))),
        (
            "путь через `\\\\` (JSON)",
            text(format!("см. {}", back.replace('\\', "\\\\"))),
        ),
        (
            "путь через `\\\\\\\\` (JSON в JSON)",
            text(json!({"log": json!({"p": back}).to_string()}).to_string()),
        ),
        ("путь через `/`", text(back.replace('\\', "/"))),
        (
            "путь в другом регистре",
            text(format!("{} и {}", back.to_uppercase(), back.to_lowercase())),
        ),
        (
            "путь в file:// с %20",
            text(format!(
                "file:///{}/a%20b.md",
                back.replace('\\', "/").replace(' ', "%20")
            )),
        ),
        ("имя машины в тексте", text(format!("писал {OLD_MACHINE}."))),
        (
            "имя машины в другом регистре",
            text(OLD_MACHINE.to_uppercase()),
        ),
        (
            "имя машины в JSON вне поля machine",
            text(json!({"machine": OLD_MACHINE, "host": OLD_MACHINE}).to_string()),
        ),
        (
            "путь в BLOB zstd",
            rusqlite::types::Value::Blob(zst(&json!([{"text": back}]).to_string())),
        ),
    ];
    let c = rusqlite::Connection::open(&udb).unwrap();
    c.execute_batch("CREATE TABLE tc_18c_control(v)").unwrap();
    for (what, v) in controls {
        c.execute("INSERT INTO tc_18c_control(v) VALUES (?1)", [v])
            .unwrap();
        let hits = bindings::scan(&dst.data_dir, &needles).unwrap().hits;
        assert_eq!(hits.len(), 1, "{what}: {hits:?}");
        assert!(hits[0].contains("tc_18c_control.v"), "{what}: {hits:?}");
        c.execute("DELETE FROM tc_18c_control", []).unwrap();
    }
    // атрибуция в поле `machine` JSON и в столбце `machine` — не находка
    c.execute_batch("ALTER TABLE tc_18c_control ADD COLUMN machine")
        .unwrap();
    c.execute(
        "INSERT INTO tc_18c_control(v, machine) VALUES (?1, ?2)",
        [
            json!({"machine": OLD_MACHINE}).to_string(),
            OLD_MACHINE.into(),
        ],
    )
    .unwrap();
    // и путь в теле настоящей записи — находка с окрестностью, а не началом ячейки
    c.execute(
        "UPDATE entries SET body = body || ?1 WHERE rowid = (SELECT min(rowid) FROM entries)",
        [format!(" см. {back}")],
    )
    .unwrap();
    drop(c);
    let hits = bindings::scan(&dst.data_dir, &needles).unwrap().hits;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(
        hits[0].contains("entries.body") && hits[0].contains(" см. "),
        "{hits:?}"
    );
}

// ---------------------------------------------------------------- M7.2 задача 7: копии из WebUI

/// `GET /admin/backups` сессией администратора.
async fn backups(a: &Api) -> Value {
    let r = a
        .adm(Method::GET, "/api/v1/admin/backups", None, None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    r.json()
}

/// Ждёт итога копии в процессе, начатой в `started`: `running = null` и `last_run` не раньше
/// начала (строки времени одного формата сравниваются как строки).
async fn wait_run(a: &Api, started: &str) -> Value {
    let t0 = Instant::now();
    loop {
        let b = backups(a).await;
        let done = b["running"].is_null()
            && b["last_run"]["finished_at"]
                .as_str()
                .is_some_and(|f| f >= started);
        if done {
            // ревью r1 (m1): итог пишется после переименования каталога копии, а `GET` читает
            // состояние раньше каталога — ответ с итогом `ok` несёт и эту копию
            if b["last_run"]["ok"] == true {
                let name = &b["last_run"]["report"]["name"];
                assert!(
                    b["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|i| &i["name"] == name),
                    "итог без копии в списке: {b}"
                );
            }
            return b;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(120),
            "копия не закончилась: {b}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `POST /admin/backups` → 202 (занято автокопией — повтор) и итог копии.
async fn copy_via_api(a: &Api) -> Value {
    let t0 = Instant::now();
    let started = loop {
        let r = a
            .adm(Method::POST, "/api/v1/admin/backups", None, None)
            .await;
        if r.status == StatusCode::ACCEPTED {
            break r.json()["started_at"].as_str().unwrap().to_string();
        }
        common::api::problem(&r, StatusCode::CONFLICT, "backup-running");
        assert!(
            t0.elapsed() < Duration::from_secs(120),
            "замок не освободился"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    wait_run(a, &started).await
}

/// Копия держится в тестовой точке после первого снимка `system.db`, пока тест не отпустит.
struct Hold {
    data_dir: PathBuf,
    entered: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
}

impl Hold {
    fn new(data_dir: &Path) -> Hold {
        let (etx, erx) = std::sync::mpsc::channel();
        let (rtx, rrx) = std::sync::mpsc::channel::<()>();
        let (etx, rrx) = (Mutex::new(etx), Mutex::new(rrx));
        test_hooks::set_after_first_snapshot(
            data_dir,
            Some(Arc::new(move || {
                let _ = etx.lock().unwrap().send(());
                let _ = rrx.lock().unwrap().recv_timeout(Duration::from_secs(120));
            })),
        );
        Hold {
            data_dir: data_dir.to_path_buf(),
            entered: erx,
            release: rtx,
        }
    }

    /// Копия дошла до точки и ждёт.
    async fn entered(&self) {
        let t0 = Instant::now();
        while self.entered.try_recv().is_err() {
            assert!(t0.elapsed() < Duration::from_secs(60), "копия не началась");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Отпустить копию; следующие копии каталога точку не проходят.
    fn release(self) {
        test_hooks::set_after_first_snapshot(&self.data_dir, None);
        let _ = self.release.send(());
    }
}

/// Срок `at` (03:30 UTC) послезавтра, 04:00: позже любой копии теста — шаг расписания снимает
/// копию.
fn slot_after_tomorrow() -> jiff::Timestamp {
    let utc = jiff::tz::TimeZone::UTC;
    let day = (zam_store::time::now() + jiff::SignedDuration::from_hours(48))
        .to_zoned(utc.clone())
        .date();
    day.at(4, 0, 0, 0).to_zoned(utc).unwrap().timestamp()
}

/// Сумма размеров файлов описи и самой описи — `bytes` копии.
fn manifest_bytes(copy: &Path) -> u64 {
    read_manifest(copy)
        .files
        .iter()
        .map(|f| f.size)
        .sum::<u64>()
        + std::fs::metadata(copy.join(MANIFEST_FILE)).unwrap().len()
}

/// M7 §5.6 п. 1: `POST /admin/backups` → 202, копия — в процессе сервера; опрос `GET` до итога:
/// копия в списке с числами описи, итог — без пути, путь каталога копий — только в `dir`;
/// аудит `server.backup {by: "webui", ok: true}`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_run_and_list() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-api-run").await;
    let cfg = cfg_of(&a);
    let dir = cfg.backup.dir(&cfg.data_dir);
    let b = backups(&a).await;
    assert_eq!(b["items"], json!([]), "{b}");
    assert_eq!(b["running"], Value::Null);
    assert_eq!(b["last_run"], Value::Null);
    assert_eq!(b["last_at"], Value::Null);
    assert_eq!(b["warning"], "no_recent_backup");
    assert_eq!(
        (&b["schedule"], &b["at"], &b["keep"], &b["warn_days"]),
        (&json!("off"), &json!("03:30"), &json!(7), &json!(7))
    );
    assert_eq!(b["dir"], dir.display().to_string());

    let b = copy_via_api(&a).await;
    let run = &b["last_run"];
    assert_eq!(run["ok"], true, "{b}");
    assert_eq!(run["error"], Value::Null);
    let items = b["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{b}");
    let it = &items[0];
    let name = it["name"].as_str().unwrap();
    assert!(zam_server::backup::copy_time(name).is_some(), "{name}");
    let copy = dir.join(name);
    let m = read_manifest(&copy);
    assert_eq!(it["dbs"], 2, "system.db и база администратора: {it}");
    assert_eq!(it["blobs"], 2, "два вложения: {it}");
    assert_eq!(it["files"], m.files.len());
    assert_eq!(it["bytes"], manifest_bytes(&copy));
    assert_eq!(it["server_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(it["created_at"], m.created_at);
    assert_eq!(it["drift"], json!([]));
    // итог — строка отчёта без пути
    let rep = &run["report"];
    assert_eq!(rep["name"], name, "{rep}");
    assert_eq!((&rep["dbs"], &rep["blobs"]), (&json!(2), &json!(2)));
    assert_eq!(rep["bytes"], it["bytes"]);
    assert!(rep.get("path").is_none(), "{rep}");
    assert!(b["last_at"].is_string());
    assert_eq!(b["warning"], Value::Null);
    // путь каталога данных — только в `dir`
    let mut no_dir = b.clone();
    no_dir.as_object_mut().unwrap().remove("dir");
    assert!(!no_dir.to_string().contains("api-bk-api-run"), "{no_dir}");

    let rows = a.st.system.list_audit(50, None).await.unwrap();
    let r = rows
        .iter()
        .find(|r| r.action == "server.backup")
        .expect("аудит server.backup");
    assert_eq!(r.actor, "admin");
    assert_eq!(r.target.as_deref(), Some(name));
    let d = &r.details;
    assert_eq!(
        (&d["by"], &d["ok"], &d["name"]),
        (&json!("webui"), &json!(true), &json!(name))
    );
    assert_eq!(d["bytes"], it["bytes"]);
    assert!(d["ms"].is_u64(), "{d}");
    assert_eq!(d["error"], Value::Null);
    assert!(!d.to_string().contains("api-bk-api-run"), "{d}");
    stop(a).await;
}

/// M7 §5.6 п. 1: копия одна за раз — второй `POST`, пока первая держится тестовой точкой, —
/// 409 `/problems/backup-running` с `running`; опрос `GET` во время копии её не ждёт.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_busy_409() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-api-busy").await;
    let cfg = cfg_of(&a);
    let hold = Hold::new(&cfg.data_dir);
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let started = r.json()["started_at"].as_str().unwrap().to_string();
    hold.entered().await;
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    common::api::problem(&r, StatusCode::CONFLICT, "backup-running");
    let j = r.json();
    assert_eq!(j["running"]["started_at"], started.as_str(), "{j}");
    assert_eq!(j["running"]["by"], "webui");
    let t0 = Instant::now();
    let b = backups(&a).await;
    assert!(t0.elapsed() < Duration::from_secs(5), "опрос ждал копию");
    assert_eq!(b["running"]["started_at"], started.as_str(), "{b}");
    assert_eq!(b["last_run"], Value::Null);
    hold.release();
    let b = wait_run(&a, &started).await;
    assert_eq!(b["last_run"]["ok"], true, "{b}");
    assert_eq!(
        b["items"].as_array().unwrap().len(),
        1,
        "вторая копия не снималась"
    );
    stop(a).await;
}

/// M7 §5.6 п. 1: один замок у страницы и расписания. Пока копия из WebUI держит замок, шаг
/// расписания в срок `at` копию не начинает, попытку не отмечает и лишних копий не удаляет;
/// после её конца — снимает копию и удаляет лишние; аудит автокопии — `by: "schedule"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_schedule_shares_lock() {
    let _g = CHUNKER.read().await;
    use zam_server::maintenance::{BackupState, backup_tick};
    let (a, _) = seeded("bk-api-lock").await;
    let mut cfg = cfg_of(&a);
    cfg.backup.schedule = BackupSchedule::Daily;
    cfg.backup.keep = 1;
    let dir = cfg.backup.dir(&cfg.data_dir);
    let old = ["2000-01-01_033000", "2000-01-02_033000"];
    for o in old {
        let p = run_backup(&cfg, BackupOpts::default()).await.unwrap().path;
        std::fs::rename(&p, dir.join(o)).unwrap();
    }
    let now = slot_after_tomorrow();
    let (lock, system) = (&a.st.backups, &a.st.system);

    let hold = Hold::new(&cfg.data_dir);
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let started = r.json()["started_at"].as_str().unwrap().to_string();
    hold.entered().await;
    let mut st = BackupState::default();
    let o = backup_tick(&cfg, now, &mut st, lock, system).await;
    assert_eq!(
        (o.backup, o.pruned),
        (None, 0),
        "замок занят — шаг пропущен"
    );
    assert_eq!(st.last_attempt, None, "слот не занят");
    for o in old {
        assert!(dir.join(o).join(MANIFEST_FILE).is_file(), "{o} удалена");
    }
    assert_eq!(backups(&a).await["running"]["by"], "webui");
    hold.release();
    let b = wait_run(&a, &started).await;
    assert_eq!(b["last_run"]["ok"], true, "{b}");
    assert_eq!(
        zam_server::backup::list_copies(&dir).len(),
        3,
        "при schedule = off у сервера копия из WebUI ротации не делает"
    );

    // замок свободен — копия по расписанию и удаление лишних (keep = 1)
    let o = backup_tick(&cfg, now, &mut st, lock, system).await;
    assert_eq!((o.backup, o.pruned), (Some(true), 3), "{o:?}");
    assert_eq!(st.last_attempt, Some(now));
    let left = zam_server::backup::list_copies(&dir);
    assert_eq!(left.len(), 1, "{left:?}");
    let auto = left[0].file_name().unwrap().to_str().unwrap().to_string();
    let rows = a.st.system.list_audit(50, None).await.unwrap();
    let runs: Vec<&zam_store::AuditRow> = rows
        .iter()
        .filter(|r| r.action == "server.backup")
        .collect();
    let by: Vec<&str> = runs
        .iter()
        .map(|r| r.details["by"].as_str().unwrap())
        .collect();
    assert_eq!(by, ["schedule", "webui"], "новые первыми");
    assert_eq!(runs[0].actor, "system");
    assert_eq!(runs[0].ip, None);
    assert_eq!(runs[0].details["name"], auto.as_str());
    assert_eq!(runs[0].details["ok"], true);
    // итог автокопии виден странице
    let b = backups(&a).await;
    assert_eq!(b["running"], Value::Null);
    assert_eq!(b["last_run"]["report"]["name"], auto.as_str(), "{b}");
    stop(a).await;
}

/// M7 §5.6 п. 1, решение 24: ротация `keep` после копии из WebUI — только при
/// `schedule = "daily"`; при `off` копии копятся до ручного удаления.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_rotation_only_daily() {
    let _g = CHUNKER.read().await;
    for (sched, want) in [(BackupSchedule::Daily, 2usize), (BackupSchedule::Off, 3)] {
        let a = api(&format!("bk-api-rot-{sched:?}"), |c| {
            c.backup.schedule = sched;
            c.backup.keep = 2;
        })
        .await;
        let mut names = Vec::new();
        for _ in 0..3 {
            let b = copy_via_api(&a).await;
            assert_eq!(b["last_run"]["ok"], true, "{b}");
            names.push(
                b["last_run"]["report"]["name"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        let b = backups(&a).await;
        let items: Vec<&str> = b["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap())
            .collect();
        // новые первыми; при daily удалены старшие (и автокопия старта, если была)
        let expect: Vec<&str> = names.iter().rev().take(want).map(String::as_str).collect();
        assert_eq!(items, expect, "{sched:?}");
        stop(a).await;
    }
}

/// M7 §5.6 п. 1: `DELETE /admin/backups/{name}` удаляет только готовую копию каталога копий по
/// имени-шаблону с описью; `..`, разделители, `*.partial`, `*.failed`, архив `--zip`, каталог
/// без описи, файл, копия в другом каталоге и идущая сборка — 404, файлы целы; аудит
/// `server.backup.delete {name}`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_delete_only_ready_copies() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-api-del").await;
    let cfg = cfg_of(&a);
    let dir = cfg.backup.dir(&cfg.data_dir);
    let ready = run_backup(&cfg, BackupOpts::default()).await.unwrap().path;
    let name = ready.file_name().unwrap().to_str().unwrap().to_string();
    // не готовые копии каталога копий
    let partial = dir.join("2026-01-01_000000.partial");
    let failed = dir.join("2026-01-02_000000.failed");
    let no_manifest = dir.join("2026-01-03_000000");
    let file_named = dir.join("2026-01-04_000000");
    for d in [&partial, &failed] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join(MANIFEST_FILE), "{}").unwrap();
    }
    std::fs::create_dir_all(&no_manifest).unwrap();
    std::fs::write(no_manifest.join("system.db"), b"x").unwrap();
    std::fs::write(&file_named, b"x").unwrap();
    // архивы `--zip` в каталоге копий: с именем копии и с расширением
    let zip_named = dir.join("2026-01-05_000000");
    let zip = dir.join("2026-01-05_000001.zip");
    for z in [&zip_named, &zip] {
        run_backup(
            &cfg,
            BackupOpts {
                dir: None,
                zip: Some(z.clone()),
                ..BackupOpts::default()
            },
        )
        .await
        .unwrap();
    }
    // готовая копия в другом каталоге
    let other = common::tmp("bk-api-del-other");
    let outside = run_backup(
        &cfg,
        BackupOpts {
            dir: Some(other.clone()),
            zip: None,
            ..BackupOpts::default()
        },
    )
    .await
    .unwrap()
    .path;
    let outside_name = "2026-01-06_000000";
    std::fs::rename(&outside, other.join(outside_name)).unwrap();
    let outside = other.join(outside_name);
    // ссылка с именем копии на готовую копию в другом каталоге: Linux — symlink, Windows —
    // junction (`mklink /J` — без прав администратора, в отличие от symlink)
    let link = dir.join("2026-01-07_000000");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    {
        let win = |p: &Path| {
            let full = match (p.parent().map(std::fs::canonicalize), p.file_name()) {
                (Some(Ok(dir)), Some(name)) => dir.join(name),
                _ => p.to_path_buf(),
            };
            let s = full.to_string_lossy().replace('/', "\\");
            s.strip_prefix(r"\\?\").map_or(s.clone(), str::to_string)
        };
        let out = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(win(&link))
            .arg(win(&outside))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink /J: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(link.join(MANIFEST_FILE).is_file(), "ссылка ведёт на копию");
    // ревью r1 (m6): ссылка — не копия и в списке (а значит, и в ротации)
    assert_eq!(
        zam_server::backup::list_copies(&dir),
        vec![ready.clone()],
        "в списке — только готовая копия"
    );
    let listed: Vec<String> = backups(&a).await["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(listed, std::slice::from_ref(&name));
    // идущая сборка
    let hold = Hold::new(&cfg.data_dir);
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text());
    let started = r.json()["started_at"].as_str().unwrap().to_string();
    hold.entered().await;
    let building = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".partial").map(str::to_string))
        .find(|n| n != "2026-01-01_000000")
        .expect("сборка идущей копии");

    let mut bad: Vec<String> = [
        "..",
        "%2E%2E",
        ".",
        "a%2Fb",
        "..%2F..%2Fsystem.db",
        "..%5Csystem.db",
        "2026-01-01_000000.partial",
        "2026-01-02_000000.failed",
        "2026-01-03_000000",
        "2026-01-04_000000",
        "2026-01-05_000000",
        "2026-01-05_000001.zip",
        "2026-01-06_000000",
        "2026-01-07_000000",
        "2026-13-01_000000",
        "backups",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    bad.push(building.clone());
    bad.push(format!("{building}.partial"));
    bad.push(format!("{name}%2F..%2F.."));
    bad.push(format!("..%2F{name}"));
    bad.push(format!("{name}%20"));
    for n in &bad {
        let r = a
            .adm(
                Method::DELETE,
                &format!("/api/v1/admin/backups/{n}"),
                None,
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{n}: {}", r.text());
    }
    hold.release();
    wait_run(&a, &started).await;
    for p in [&partial, &failed] {
        assert!(p.join(MANIFEST_FILE).is_file(), "{}", p.display());
    }
    assert!(no_manifest.join("system.db").is_file());
    assert!(file_named.is_file() && zip_named.is_file() && zip.is_file());
    assert!(outside.join(MANIFEST_FILE).is_file());
    assert!(link.join(MANIFEST_FILE).is_file(), "ссылка и её цель целы");
    assert!(ready.join(MANIFEST_FILE).is_file());
    assert!(cfg.data_dir.join("system.db").is_file());
    assert!(
        !a.st
            .system
            .list_audit(50, None)
            .await
            .unwrap()
            .iter()
            .any(|r| r.action == "server.backup.delete"),
        "отказ — без аудита"
    );

    let del = format!("/api/v1/admin/backups/{name}");
    let r = a.adm(Method::DELETE, &del, None, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    assert!(!ready.exists());
    let rows = a.st.system.list_audit(50, None).await.unwrap();
    let row = rows
        .iter()
        .find(|r| r.action == "server.backup.delete")
        .expect("аудит server.backup.delete");
    assert_eq!(row.details, json!({ "name": name }));
    assert_eq!(row.target.as_deref(), Some(name.as_str()));
    assert_eq!(row.actor, "admin");
    let r = a.adm(Method::DELETE, &del, None, None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "уже удалена");
    let left: Vec<String> = backups(&a).await["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!left.contains(&name), "{left:?}");
    stop(a).await;
}

/// Запрос сессии WebUI `w` (cookie и CSRF) без тела.
async fn web(a: &Api, w: &(String, String), m: Method, uri: &str) -> common::api::Resp {
    let r = common::api::req(m, uri, None)
        .header(axum::http::header::COOKIE, &w.0)
        .header("x-csrf-token", &w.1)
        .body(axum::body::Body::empty())
        .unwrap();
    a.send(r).await
}

/// Сессия пользователя WebUI (не администратора) после обязательной смены пароля:
/// (cookie, CSRF). Пароли — склейкой (правило фиктивных секретов в тестах).
async fn user_web(a: &Api, uid: &str, name: &str) -> (String, String) {
    let first = format!("{}{}", "first-", "pass-123");
    let next = format!("{}{}", "second-", "pass-456");
    let r = a
        .adm(
            Method::POST,
            &format!("/api/v1/admin/users/{uid}/password"),
            Some(json!({ "password": first })),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let body = json!({ "login": name, "password": first });
    let r = a
        .send(
            common::api::req(Method::POST, "/api/v1/auth/login", Some(&body))
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let cookie = r
        .header("set-cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let w = (cookie, r.json()["csrf"].as_str().unwrap().to_string());
    let change = json!({ "old": first, "new": next });
    let r = a
        .send(
            common::api::req(Method::POST, "/api/v1/auth/password", Some(&change))
                .header(axum::http::header::COOKIE, &w.0)
                .header("x-csrf-token", &w.1)
                .body(axum::body::Body::from(change.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text());
    w
}

/// M7 §5.6 п. 1: API копий — только сессия администратора WebUI; пользователь WebUI и токены
/// (в том числе первый токен администратора) — 403, копия не начинается и не удаляется.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_admin_only() {
    let _g = CHUNKER.read().await;
    let a = api("bk-api-admin", |_| {}).await;
    let cfg = cfg_of(&a);
    let ready = run_backup(&cfg, BackupOpts::default()).await.unwrap().path;
    let name = ready.file_name().unwrap().to_str().unwrap().to_string();
    let (uid, tok) = a.new_user("bob").await;
    let w = user_web(&a, &uid, "bob").await;
    let del = format!("/api/v1/admin/backups/{name}");
    for (m, uri) in [
        (Method::GET, "/api/v1/admin/backups"),
        (Method::POST, "/api/v1/admin/backups"),
        (Method::DELETE, del.as_str()),
    ] {
        for t in [&tok, &a.token] {
            let r = a.tok(t, m.clone(), uri, None).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri}: {}", r.text());
        }
        let r = web(&a, &w, m.clone(), uri).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri}: {}", r.text());
        assert_eq!(r.json()["detail"], "только администратору");
    }
    assert!(ready.join(MANIFEST_FILE).is_file(), "копия не удалена");
    let b = backups(&a).await;
    assert_eq!(
        (&b["running"], &b["last_run"]),
        (&Value::Null, &Value::Null),
        "{b}"
    );
    assert_eq!(b["items"].as_array().unwrap().len(), 1);
    stop(a).await;
}

/// M7 §5.6 п. 1: `GET /index/status?only=backup` → только `{backup}` (лёгкий ответ плашки,
/// как `only=rules`), то же значение, что у полного статуса; путей нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn index_status_only_backup() {
    let _g = CHUNKER.read().await;
    let a = api("bk-only-backup", |_| {}).await;
    let empty = json!({"last_at": null, "schedule": "off", "warning": "no_recent_backup"});
    let only = "/api/v1/index/status?only=backup";
    for r in [
        a.adm(Method::GET, only, None, None).await,
        a.t(Method::GET, only, None).await,
    ] {
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        assert_eq!(r.json(), json!({ "backup": empty }));
    }
    run_backup(&cfg_of(&a), BackupOpts::default())
        .await
        .unwrap();
    let j = a.adm(Method::GET, only, None, None).await.json();
    let full = a
        .adm(Method::GET, "/api/v1/index/status", None, None)
        .await
        .json();
    assert_eq!(j.as_object().unwrap().len(), 1, "{j}");
    assert!(j["backup"]["last_at"].is_string(), "{j}");
    assert_eq!(j["backup"]["warning"], Value::Null);
    assert_eq!(j["backup"], full["backup"]);
    assert!(!j.to_string().contains("bk-only-backup"), "{j}");
    let r = a.t(Method::GET, "/api/v1/index/status?only=x", None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.json()["detail"].as_str().unwrap().contains("backup"),
        "{}",
        r.text()
    );
    stop(a).await;
}

/// Ревью r1 (m3): удаления копий идут по одному — два одновременных `DELETE` одной копии дают
/// 204 и 404 (не 500), аудит удаления — один на копию.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_delete_concurrent_once() {
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-api-del-twice").await;
    let cfg = cfg_of(&a);
    for _ in 0..3 {
        let copy = run_backup(&cfg, BackupOpts::default()).await.unwrap().path;
        let name = copy.file_name().unwrap().to_str().unwrap().to_string();
        let uri = format!("/api/v1/admin/backups/{name}");
        let (r1, r2) = tokio::join!(
            a.adm(Method::DELETE, &uri, None, None),
            a.adm(Method::DELETE, &uri, None, None)
        );
        let mut got = [r1.status.as_u16(), r2.status.as_u16()];
        got.sort();
        assert_eq!(got, [204, 404], "{} / {}", r1.text(), r2.text());
        assert!(!copy.exists());
    }
    let deletes =
        a.st.system
            .list_audit(50, None)
            .await
            .unwrap()
            .iter()
            .filter(|r| r.action == "server.backup.delete")
            .count();
    assert_eq!(deletes, 3);
    stop(a).await;
}

/// Ревью r1 (m5): копия по расписанию держит замок — `POST /admin/backups` получает 409 с
/// `running.by = "schedule"`; сервер останавливается — `POST` 503 `/problems/busy` с
/// `Retry-After`, копия не начинается.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_api_busy_by_schedule_and_stopping() {
    let _g = CHUNKER.read().await;
    use zam_server::maintenance::{BackupState, backup_tick};
    let (a, _) = seeded("bk-api-busy-sched").await;
    let mut cfg = cfg_of(&a);
    cfg.backup.schedule = BackupSchedule::Daily;
    let dir = cfg.backup.dir(&cfg.data_dir);
    let now = slot_after_tomorrow();
    let hold = Hold::new(&cfg.data_dir);
    let (runner, system) = ((*a.st.backups).clone(), a.st.system.clone());
    let tick = tokio::spawn(async move {
        let mut st = BackupState::default();
        backup_tick(&cfg, now, &mut st, &runner, &system).await
    });
    hold.entered().await;
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    common::api::problem(&r, StatusCode::CONFLICT, "backup-running");
    let j = r.json();
    assert_eq!(j["running"]["by"], "schedule", "{j}");
    assert!(j["running"]["started_at"].is_string(), "{j}");
    assert!(
        j["detail"].as_str().unwrap().contains("по расписанию"),
        "{j}"
    );
    hold.release();
    let o = tick.await.unwrap();
    assert_eq!(o.backup, Some(true), "{o:?}");
    assert_eq!(zam_server::backup::list_copies(&dir).len(), 1);

    a.st.begin_stop();
    let r = a
        .adm(Method::POST, "/api/v1/admin/backups", None, None)
        .await;
    common::api::problem(&r, StatusCode::SERVICE_UNAVAILABLE, "busy");
    assert_eq!(r.header("retry-after"), "5");
    let b = backups(&a).await;
    assert_eq!(b["running"], Value::Null, "{b}");
    assert_eq!(b["last_run"]["by"], "schedule", "копия не начиналась: {b}");
    assert_eq!(zam_server::backup::list_copies(&dir).len(), 1);
    stop(a).await;
}

// ---------------------------------------------------------------- M8.10 §11 M7: кто снял копию

/// M8.10 §11 M7: опись копии пишет, кто её снял (`by`): копия в процессе сервера — кто держит
/// замок (`webui` — страница «Копии», `schedule` и `update` — тот же `RunGuard::run`), `zam-server
/// backup` из консоли — `console`; `GET /admin/backups` отдаёт `by` каждой копии. Опись без поля
/// (копии до 0.0.35-m8.10) читается — `Manifest::parse` и список копий, `by` — `null` (в WebUI —
/// «—»).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manifest_by_recorded_and_old_manifest_dash() {
    use zam_server::backup::runner::RunBy;
    let _g = CHUNKER.read().await;
    let (a, _) = seeded("bk-by").await;
    let cfg = cfg_of(&a);
    let dir = cfg.backup.dir(&cfg.data_dir);
    let name_of = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_string();
    let raw = |name: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(name).join(MANIFEST_FILE)).unwrap())
            .unwrap()
    };
    // страница «Копии»
    let b = copy_via_api(&a).await;
    let mut want = vec![(
        b["last_run"]["report"]["name"]
            .as_str()
            .unwrap()
            .to_string(),
        "webui",
    )];
    // автокопия по расписанию и копия перед обновлением — тот же замок и `RunGuard::run`
    for by in [RunBy::Schedule, RunBy::Update] {
        let guard = a.st.backups.try_start(by).unwrap();
        let run = guard.run(&cfg, &a.st.system, None).await;
        want.push((name_of(&run.result.unwrap().path), by.as_str()));
    }
    // `zam-server backup` из консоли: сервер работает — копия без его остановки
    let conf = write_conf(&common::tmp("bk-by-conf"), &cfg);
    let out = zam_server(&["backup", "--config", &conf, "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    want.push((name_of(Path::new(rep["path"].as_str().unwrap())), "console"));
    for (name, by) in &want {
        assert_eq!(
            read_manifest(&dir.join(name)).by.as_deref(),
            Some(*by),
            "{name}"
        );
        assert_eq!(raw(name)["by"], *by, "{name}");
    }

    // копия без `by` в параметрах — опись без поля, как у копий до 0.0.35-m8.10: читается
    let old = name_of(&run_backup(&cfg, BackupOpts::default()).await.unwrap().path);
    let text = std::fs::read_to_string(dir.join(&old).join(MANIFEST_FILE)).unwrap();
    assert!(raw(&old).get("by").is_none(), "{text}");
    assert_eq!(Manifest::parse(&text).unwrap().by, None);

    let b = backups(&a).await;
    let items = b["items"].as_array().unwrap();
    assert_eq!(items.len(), want.len() + 1, "{b}");
    let item = |n: &str| {
        items
            .iter()
            .find(|i| i["name"] == n)
            .unwrap_or_else(|| panic!("копии {n} нет в списке: {b}"))
    };
    for (name, by) in &want {
        assert_eq!(item(name)["by"], *by, "{name}");
    }
    assert_eq!(item(&old)["by"], Value::Null, "{b}");
    stop(a).await;
}
