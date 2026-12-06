//! Запись о намерении `pending.json` (M8.10 §9.2.2): помощник обновления пишет её **перед**
//! каждым шагом, после которого файлы установки или базы могут остаться в смешанном состоянии, и
//! удаляет после итогового `status.json`. Нашлась — помощник прерван посреди задачи: доводка
//! (`super::recover`) решает по шагу записи ([`Phase`]) и итогу задачи.
//!
//! - **Где и кто.** Рабочий каталог помощника (`super::work_dir`): Linux —
//!   `<установка>/.update/pending.json` (0600, каталог 0700, root), Windows —
//!   `<data_dir>\update\pending.json` с защищённым DACL с создания
//!   (`vault::acl::create_private_file`). Пишет только помощник.
//! - **Атомарно** ([`write_pending`]): временный файл → `sync_all` → `rename` поверх (Windows —
//!   `MoveFileExW` с `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`, повтор на занятость,
//!   как `zam_core::fsx::rename_retry`; общая `fsx::rename_over` клиента не меняется — M8.10 F20)
//!   → `fsync` каталога.
//! - **Доверие при чтении** ([`read_pending`]). Linux: владелец — root (или сам процесс), нет
//!   записи группе и прочим, обычный файл (ссылка не разыменуется). Windows: владелец — SYSTEM,
//!   администраторы, TrustedInstaller или учётная запись процесса, чужих писателей нет (M8.10
//!   §10.2) **[решение исполнителя M8.10: «или сам процесс» на обеих ОС (бриф — только root и
//!   SY, BA) — без него неповышенные тесты и консоль не прочли бы свою запись; у помощника от
//!   root (`me` = 0) и службы LocalSystem правило то же, что «root» и «SY, BA»]**.
//!   Иначе — [`Read::Untrusted`], запись не используется. Не JSON, `format ≠ 1`, поля не того
//!   вида — [`Read::Bad`]: доводка откладывает её в [`BAD_FILE`] ([`set_aside`]).
//! - **Отложенная запись** [`HELD_FILE`]: защитные строки доводки (новая версия могла работать)
//!   не откатывают и не держат запись в `pending.json` (иначе доводка шла бы при каждом старте
//!   службы) — запись уходит в `pending.json.held`; её берёт только `--recover --force-rollback`
//!   **[решение исполнителя M8.10]**; новая задача её удаляет (опись и копии баз уже другие).

use std::io::{self, Read as _, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::update::job;

/// Имя записи о намерении в рабочем каталоге помощника.
pub const PENDING_FILE: &str = "pending.json";
/// Битая запись (не JSON, чужой `format`) — сюда её откладывает доводка.
pub const BAD_FILE: &str = "pending.json.bad";
/// Запись, оставленная защитными строками доводки — только для `--recover --force-rollback`.
pub const HELD_FILE: &str = "pending.json.held";
/// Формат записи.
pub const PENDING_FORMAT: u32 = 1;

/// Шаг задачи, перед которым записана запись (M8.10 §9.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// До остановки службы.
    Stopping,
    /// До замены файлов (`install::overlay`).
    Replacing,
    /// После замены, до обновления юнитов.
    Units,
    /// До запуска новой версии.
    Starting,
    /// До отката.
    RollingBack,
    /// После `/health` новой версии, до итога `done`.
    Committed,
}

impl Phase {
    /// Имя шага, как в файле.
    pub fn name(self) -> &'static str {
        match self {
            Phase::Stopping => "stopping",
            Phase::Replacing => "replacing",
            Phase::Units => "units",
            Phase::Starting => "starting",
            Phase::RollingBack => "rolling_back",
            Phase::Committed => "committed",
        }
    }
}

/// `pending.json`: задача, версии, шаг, время шага и начала (часы помощника — `since` копий
/// миграции этой задачи), загрузка системы (Linux), каталог копии прежних файлов (имя внутри
/// рабочего каталога), служба и её пользователь (systemd `User=`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub format: u32,
    pub job: String,
    pub from: String,
    pub to: String,
    pub phase: Phase,
    pub phase_at: String,
    pub started_at: String,
    pub boot_id: Option<String>,
    pub rollback_dir: String,
    pub service: Option<String>,
    pub user: Option<String>,
}

/// Итог чтения записи ([`read_pending`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// Записи нет.
    None,
    /// Доверенная запись.
    Trusted(Pending),
    /// Владелец или права не те (или файл не прочитан) — запись не используется; почему.
    Untrusted(String),
    /// Не JSON, чужой `format` или поля не того вида — почему.
    Bad(String),
}

/// Пишет запись `p` в рабочий каталог `work` атомарно (см. модуль); каталог создаётся (Linux —
/// 0700). Старую отложенную запись ([`HELD_FILE`]) первая запись новой задачи (шаг `stopping`)
/// удаляет.
pub fn write_pending(work: &Path, p: &Pending) -> io::Result<()> {
    ensure_dir(work)?;
    let body = serde_json::to_vec_pretty(p).map_err(io::Error::other)?;
    let tmp = work.join(format!(
        ".{PENDING_FILE}.{:016x}.tmp",
        rand::random::<u64>()
    ));
    let path = work.join(PENDING_FILE);
    let res = (|| {
        let mut f = create_private(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        rename_durable(&tmp, &path)?;
        zam_core::fsx::sync_dir(work)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res?;
    if p.phase == Phase::Stopping {
        match std::fs::remove_file(work.join(HELD_FILE)) {
            Ok(()) => zam_core::fsx::sync_dir(work)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Запись о намерении рабочего каталога `work` (см. модуль).
pub fn read_pending(work: &Path) -> Read {
    read_record(&work.join(PENDING_FILE))
}

/// Отложенная запись [`HELD_FILE`] (только `--recover --force-rollback`).
pub fn read_held(work: &Path) -> Read {
    read_record(&work.join(HELD_FILE))
}

/// Удаляет запись (нет — не ошибка) и синхронизирует каталог.
pub fn remove_pending(work: &Path) -> io::Result<()> {
    remove_record(work, PENDING_FILE)
}

/// Удаляет запись `name` рабочего каталога `work` (нет — не ошибка).
pub fn remove_record(work: &Path, name: &str) -> io::Result<()> {
    match std::fs::remove_file(work.join(name)) {
        Ok(()) => zam_core::fsx::sync_dir(work),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Переименовывает `pending.json` в `to` ([`BAD_FILE`], [`HELD_FILE`]) поверх прежнего.
pub fn set_aside(work: &Path, to: &str) -> io::Result<()> {
    rename_durable(&work.join(PENDING_FILE), &work.join(to))?;
    zam_core::fsx::sync_dir(work)
}

/// Возвращает отложенную запись [`HELD_FILE`] на место `pending.json` (`--recover
/// --force-rollback`).
pub fn restore_held(work: &Path) -> io::Result<()> {
    rename_durable(&work.join(HELD_FILE), &work.join(PENDING_FILE))?;
    zam_core::fsx::sync_dir(work)
}

/// Загрузка системы (Linux `/proc/sys/kernel/random/boot_id`) — для строки журнала «прервано
/// перезагрузкой»; прочие ОС — `None`.
pub fn boot_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Чтение и доверие записи `path` (см. модуль).
fn read_record(path: &Path) -> Read {
    let f = match job::open_task_file(std::fs::OpenOptions::new().read(true), path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Read::None,
        Err(e) => return Read::Untrusted(format!("{} не прочитан: {e}", path.display())),
    };
    if let Err(why) = trusted(path, &f) {
        return Read::Untrusted(format!("{}: {why}", path.display()));
    }
    let mut bytes = Vec::new();
    if let Err(e) = f.take(job::FILE_MAX + 1).read_to_end(&mut bytes) {
        return Read::Untrusted(format!("{} не прочитан: {e}", path.display()));
    }
    if bytes.len() as u64 > job::FILE_MAX {
        return Read::Bad(format!("больше {} КиБ", job::FILE_MAX >> 10));
    }
    match parse(&bytes) {
        Ok(p) => Read::Trusted(p),
        Err(why) => Read::Bad(why),
    }
}

/// Разбор и проверка полей: `format` = [`PENDING_FORMAT`], версии `from`/`to`, время
/// `started_at`, `rollback_dir` — имя `rollback-<from>` без разделителей.
fn parse(bytes: &[u8]) -> Result<Pending, String> {
    let v: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("не JSON: {e}"))?;
    let format = v.get("format").and_then(serde_json::Value::as_u64);
    if format != Some(u64::from(PENDING_FORMAT)) {
        return Err(format!(
            "format {} вместо {PENDING_FORMAT}",
            format.map_or_else(|| "нет".to_string(), |f| f.to_string())
        ));
    }
    let p: Pending = serde_json::from_value(v).map_err(|e| format!("поля не разобраны: {e}"))?;
    if zam_core::version::parse(&p.from).is_none() || zam_core::version::parse(&p.to).is_none() {
        return Err(format!(
            "версии «{}» → «{}» не разобраны",
            job::shown(&p.from),
            job::shown(&p.to)
        ));
    }
    if zam_store::time::parse_ts(&p.started_at).is_err() {
        return Err(format!(
            "время начала «{}» не разобрано",
            job::shown(&p.started_at)
        ));
    }
    if p.rollback_dir != format!("rollback-{}", p.from) {
        return Err(format!(
            "каталог копии «{}» — не rollback-{}",
            job::shown(&p.rollback_dir),
            job::shown(&p.from)
        ));
    }
    Ok(p)
}

/// Рабочий каталог есть (создаётся); Linux — 0700.
fn ensure_dir(work: &Path) -> io::Result<()> {
    std::fs::create_dir_all(work)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(work, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Новый временный файл записи: Linux — 0600 с создания, без перехода по ссылке; Windows —
/// защищённый DACL с создания (`vault::acl::create_private_file`).
fn create_private(path: &Path) -> io::Result<std::fs::File> {
    #[cfg(windows)]
    {
        crate::vault::acl::create_private_file(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
}

/// `rename` поверх с записью на диск: Windows — `MoveFileExW(MOVEFILE_REPLACE_EXISTING |
/// MOVEFILE_WRITE_THROUGH)` с повтором на занятость (антивирус держит только что записанный
/// файл: коды 5 и 32, паузы от 50 мс, в сумме до `zam_core::fsx::RENAME_RETRY_TOTAL`); прочие —
/// `rename` (каталог синхронизирует вызывающий).
fn rename_durable(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::time::Duration;
        use windows::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        use windows::core::PCWSTR;
        let wide = |p: &Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let (f, t) = (wide(from), wide(to));
        let (mut pause, mut waited) = (Duration::from_millis(50), Duration::ZERO);
        loop {
            // SAFETY: обе строки завершены нулём и живут до конца вызова
            let r = unsafe {
                MoveFileExW(
                    PCWSTR(f.as_ptr()),
                    PCWSTR(t.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            let e = match r {
                Ok(()) => return Ok(()),
                Err(e) => io::Error::from_raw_os_error((e.code().0 as u32 & 0xFFFF) as i32),
            };
            if !matches!(e.raw_os_error(), Some(5 | 32))
                || waited + pause > zam_core::fsx::RENAME_RETRY_TOTAL
            {
                return Err(e);
            }
            std::thread::sleep(pause);
            waited += pause;
            pause *= 2;
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

/// Доверие записи по открытому файлу `f` (Linux — `fstat`) или пути `path` (Windows — DACL).
fn trusted(path: &Path, f: &std::fs::File) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        let m = f
            .metadata()
            .map_err(|e| format!("права не прочитаны: {e}"))?;
        // SAFETY: geteuid без аргументов и побочных эффектов
        let me = unsafe { libc::geteuid() };
        unix_trust(m.uid(), m.mode(), me)
    }
    #[cfg(windows)]
    {
        let _ = f;
        let s =
            crate::vault::acl::security(path).map_err(|e| format!("права не прочитаны: {e}"))?;
        let aces = s.dacl.unwrap_or_else(|| {
            vec![crate::vault::acl::Ace {
                kind: 0,
                flags: 0,
                mask: crate::vault::acl::WRITE_MASK,
                sid: crate::vault::acl::SID_EVERYONE.to_string(),
            }]
        });
        windows_trust(&s.owner, &aces, crate::vault::acl::process_sid())
    }
}

/// Linux: владелец — root или сам процесс (`me`; у помощника от root `me` = 0 — только root)
/// **[решение исполнителя M8.10]**, нет записи группе и прочим (чистая часть [`read_pending`]).
#[cfg(unix)]
fn unix_trust(uid: u32, mode: u32, me: u32) -> Result<(), String> {
    if uid != 0 && uid != me {
        return Err(format!("владелец uid {uid} — не root"));
    }
    if mode & 0o022 != 0 {
        return Err(format!(
            "права {:o} — запись группе или прочим",
            mode & 0o777
        ));
    }
    Ok(())
}

/// Windows: владелец доверенный (SYSTEM, администраторы, TrustedInstaller) или учётная запись
/// процесса `me`; записи DACL `aces` не дают права записи никому, кроме них же (чистая часть
/// [`read_pending`]; `OWNER RIGHTS` — владелец).
#[cfg(windows)]
fn windows_trust(
    owner: &str,
    aces: &[crate::vault::acl::Ace],
    me: Option<&str>,
) -> Result<(), String> {
    use crate::vault::acl;
    let ok = |sid: &str| acl::trusted_owner(sid) || me == Some(sid);
    if !ok(owner) {
        return Err(format!(
            "владелец {} — не SYSTEM и не администраторы",
            acl::account_name(owner)
        ));
    }
    let writers = acl::untrusted(owner, aces, acl::WRITE_MASK, true, me);
    if !writers.is_empty() {
        let names: Vec<String> = writers.iter().map(|s| acl::account_name(s)).collect();
        return Err(format!("доступен на запись {}", names.join(", ")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(phase: Phase) -> Pending {
        Pending {
            format: PENDING_FORMAT,
            job: "job-1".into(),
            from: "0.0.34-m8.9.1".into(),
            to: "0.0.35-m8.10".into(),
            phase,
            phase_at: "2026-12-05T10:00:01.000000Z".into(),
            started_at: "2026-12-05T10:00:00.000000Z".into(),
            boot_id: Some("b0".into()),
            rollback_dir: "rollback-0.0.34-m8.9.1".into(),
            service: Some("zam-server".into()),
            user: None,
        }
    }

    /// Круг записи и чтения (поля `snake_case`, шаг перезаписывается атомарно); не JSON, чужой
    /// `format`, не те поля — `Bad`, доводка откладывает такую запись в `pending.json.bad`; нет
    /// записи — `None`; новая задача (шаг `stopping`) убирает отложенную `pending.json.held`.
    #[test]
    fn roundtrip_and_bad_format_renamed() {
        let w = crate::test_util::dir_in_target("update-pending-roundtrip");
        assert_eq!(read_pending(&w), Read::None);
        let p = sample(Phase::Stopping);
        write_pending(&w, &p).unwrap();
        assert_eq!(read_pending(&w), Read::Trusted(p.clone()));
        let text = std::fs::read_to_string(w.join(PENDING_FILE)).unwrap();
        assert!(text.contains("\"phase\": \"stopping\""), "{text}");
        let mut q = sample(Phase::RollingBack);
        q.boot_id = None;
        write_pending(&w, &q).unwrap();
        assert_eq!(read_pending(&w), Read::Trusted(q.clone()));
        assert!(
            std::fs::read_to_string(w.join(PENDING_FILE))
                .unwrap()
                .contains("\"phase\": \"rolling_back\"")
        );
        // временных файлов не осталось
        let tmp: Vec<_> = std::fs::read_dir(&w)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(tmp.is_empty(), "{tmp:?}");

        for (body, want) in [
            ("не json", "не JSON"),
            (r#"{"format": 2, "job": "j"}"#, "format 2 вместо 1"),
            (r#"{"job": "j"}"#, "format нет вместо 1"),
            (r#"{"format": 1, "job": "j"}"#, "поля не разобраны"),
        ] {
            remove_pending(&w).unwrap();
            // битую запись пишет не помощник — тем же способом, что и настоящую (права те же)
            let mut f = create_private(&w.join(PENDING_FILE)).unwrap();
            f.write_all(body.as_bytes()).unwrap();
            drop(f);
            match read_pending(&w) {
                Read::Bad(why) => assert!(why.contains(want), "{body}: {why}"),
                other => panic!("{body}: {other:?}"),
            }
            set_aside(&w, BAD_FILE).unwrap();
            assert_eq!(read_pending(&w), Read::None, "{body}");
            assert_eq!(std::fs::read_to_string(w.join(BAD_FILE)).unwrap(), body);
        }
        let mut bad = sample(Phase::Units);
        bad.rollback_dir = "../evil".into();
        write_pending(&w, &bad).unwrap();
        assert!(matches!(read_pending(&w), Read::Bad(ref why) if why.contains("rollback-")));

        // отложенная запись: читается отдельно, новая задача её убирает
        write_pending(&w, &sample(Phase::Starting)).unwrap();
        set_aside(&w, HELD_FILE).unwrap();
        assert_eq!(read_pending(&w), Read::None);
        assert_eq!(read_held(&w), Read::Trusted(sample(Phase::Starting)));
        write_pending(&w, &sample(Phase::Replacing)).unwrap();
        assert!(w.join(HELD_FILE).exists(), "не новая задача — не трогается");
        write_pending(&w, &sample(Phase::Stopping)).unwrap();
        assert_eq!(read_held(&w), Read::None);
        remove_pending(&w).unwrap();
        remove_pending(&w).unwrap();
        assert_eq!(read_pending(&w), Read::None);
    }

    /// Linux: запись 0600, каталог 0700; запись группе или чужой владелец — не доверенная.
    #[cfg(unix)]
    #[test]
    fn mode_0600_dir_0700() {
        use std::os::unix::fs::PermissionsExt;
        let w = crate::test_util::dir_in_target("update-pending-mode").join(".update");
        write_pending(&w, &sample(Phase::Stopping)).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&w.join(PENDING_FILE)), 0o600);
        assert_eq!(mode(&w), 0o700);
        std::fs::set_permissions(w.join(PENDING_FILE), std::fs::Permissions::from_mode(0o620))
            .unwrap();
        assert!(matches!(read_pending(&w), Read::Untrusted(ref w) if w.contains("620")));
        // чистая часть: root или сам процесс, без записи группе и прочим
        assert!(unix_trust(0, 0o100600, 1000).is_ok());
        assert!(unix_trust(1000, 0o100600, 1000).is_ok());
        assert!(unix_trust(1001, 0o100600, 1000).is_err());
        assert!(unix_trust(1001, 0o100600, 0).is_err());
        assert!(unix_trust(0, 0o100602, 0).is_err());
        // ссылка на месте записи не разыменуется
        std::fs::remove_file(w.join(PENDING_FILE)).unwrap();
        let target = w.join("target.json");
        std::fs::write(&target, b"{}").unwrap();
        std::os::unix::fs::symlink(&target, w.join(PENDING_FILE)).unwrap();
        assert!(matches!(read_pending(&w), Read::Untrusted(_)));
    }

    /// Windows: чужой писатель (`(A;;FA;;;BU)`) — запись не доверенная; чистая часть —
    /// недоверенный владелец тоже (M8.10 F18), свой и доверенный — да.
    #[cfg(windows)]
    #[test]
    fn foreign_writer_untrusted() {
        use crate::vault::acl::{self, Ace};
        let w = crate::test_util::dir_in_target("update-pending-acl");
        write_pending(&w, &sample(Phase::Stopping)).unwrap();
        assert!(matches!(read_pending(&w), Read::Trusted(_)));
        acl::set_dacl_for_test(
            &w.join(PENDING_FILE),
            "D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;BU)",
        );
        match read_pending(&w) {
            Read::Untrusted(why) => {
                assert!(why.contains(&acl::account_name("S-1-5-32-545")), "{why}")
            }
            other => panic!("{other:?}"),
        }
        let full = |sid: &str| Ace {
            kind: 0,
            flags: 0,
            mask: 0x001F_01FF,
            sid: sid.to_string(),
        };
        let owner_rights = full("S-1-3-4");
        let key = [
            owner_rights.clone(),
            full(acl::SID_SYSTEM),
            full(acl::SID_ADMINS),
        ];
        let me = "S-1-5-21-1-2-3-1001";
        let stranger = "S-1-5-21-1-2-3-1002";
        assert!(windows_trust(acl::SID_ADMINS, &key, None).is_ok());
        assert!(windows_trust(acl::SID_SYSTEM, &key, None).is_ok());
        assert!(windows_trust(me, &key, Some(me)).is_ok(), "сам процесс");
        let e = windows_trust(stranger, &key, Some(me)).unwrap_err();
        assert!(e.starts_with("владелец"), "{e}");
        let mut open = key.to_vec();
        open.push(full(stranger));
        assert!(windows_trust(acl::SID_ADMINS, &open, Some(me)).is_err());
        let read_only = Ace {
            mask: 0x0012_0089,
            ..full(stranger)
        };
        let mut readable = key.to_vec();
        readable.push(read_only);
        assert!(windows_trust(acl::SID_ADMINS, &readable, Some(me)).is_ok());
    }
}
