//! Помощник обновления от root и файлы пользователя службы (M8.9 §5.2; ревью T4, Critical 1 и
//! Important 2).
//!
//! **Каталог данных — чужой.** `<data_dir>/update/` принадлежит пользователю службы (`zam`), и
//! всё, что помощник от root в нём делает (создание каталога, чтение и запись `status.json` через
//! временный файл, журнал `update.log`, чтение и удаление `request.json`, метки и замок каталога
//! данных), идёт с правами файловой системы владельца каталога данных: поток переключается
//! `setfsgid` → `setfsuid` на время операции ([`AsOwner`], [`as_owner`]). Ссылка, подложенная
//! пользователем службы (`update.log` → `/etc/shadow`, `update` → `/etc`), ведёт туда, куда ему
//! самому нельзя: запись от root по ней невозможна (при `fsuid` ≠ 0 ядро снимает с потока
//! `CAP_DAC_OVERRIDE`, `CAP_CHOWN`, `CAP_FOWNER`). `fsuid` — атрибут потока Linux (`setfsuid` не
//! рассылается другим потокам), поэтому переключение действует только на вызывающий поток;
//! смена проверяется повторным вызовом, не удалась — операция не выполняется. Владелец — root
//! (uid или gid 0) или не определён — помощник от root не работает ([`data_owner`]). Не root
//! (тесты, `--no-service` от владельца) — без переключения. Вторая линия — сами операции
//! (`update::job`): последний компонент открывается с `O_NOFOLLOW`, файлы задачи читаются с
//! пределом.
//!
//! **Конфигурация и каталог установки — только root** ([`check_root_owned`]): помощник от root
//! берёт из конфигурации `api_url`, `repo` и `data_dir` и запускает исполняемые файлы каталога
//! установки, поэтому файл конфигурации, каталог установки, сам `zam-server` в нём и каждый
//! каталог на пути к ним (и до разрешения ссылок, и после, и на пути к цели каждой
//! промежуточной ссылки — M8.10 §11, D36) принадлежат root и закрыты на запись группе и прочим;
//! иначе — отказ до любого действия. Перед заменой файлов то же проверяется для
//! каталогов комплекта внутри каталога установки ([`check_install_dirs`]: настоящий каталог, не
//! ссылка).
//!
//! **Финальный обзор M8.9.** Под `sudo` у root остаются дополнительные группы (0, wheel, adm,
//! disk…), а `setfsgid` меняет только основную группу файловой системы: помощник первым делом
//! сбрасывает их ([`drop_supplementary_groups`]), иначе «права владельца» каталога данных шли бы
//! с группами root. Владелец каталога данных должен быть пользователем службы
//! ([`check_service_owner`]): помощник действует в каталоге данных его правами.

use std::io;
use std::path::{Path, PathBuf};

/// Владелец каталога данных (Linux): с его правами файловой системы помощник от root трогает
/// файлы каталога данных.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
}

/// Процесс работает от root (Unix, `euid` 0).
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid без аргументов и побочных эффектов
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Помощник от root: сбросить дополнительные группы процесса (`setgroups(0, NULL)`) — в начале
/// `update apply`, до запуска потоков. Под `sudo` у root остаются группы 0, wheel, adm, disk…;
/// `setfsuid`/`setfsgid` их не меняют, и операции «правами владельца» каталога данных шли бы с
/// ними. Не root — ничего. Не удалось — причина отказа (помощник не продолжает).
pub fn drop_supplementary_groups() -> Result<(), String> {
    drop_groups_with(is_root(), clear_groups)
}

/// [`drop_supplementary_groups`] с условием `root` и сбросом `clear` (шов тестов).
fn drop_groups_with(root: bool, clear: impl FnOnce() -> io::Result<()>) -> Result<(), String> {
    if !root {
        return Ok(());
    }
    clear().map_err(|e| {
        format!(
            "дополнительные группы root не сброшены (setgroups): {e} — помощник обновления не \
             работает с группами root; запустите его службой (путь-юнит) или от root с правом \
             CAP_SETGID (в контейнере и под урезанным sudo его может не быть)"
        )
    })
}

/// `setgroups(0, NULL)` и проверка `getgroups` — групп не осталось (Linux); прочие ОС — ничего
/// (помощник от root там не работает: [`data_owner`]).
fn clear_groups() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: setgroups с размером 0 указатель не читает; getgroups с размером 0 только
        // возвращает число групп процесса
        unsafe {
            if libc::setgroups(0, std::ptr::null()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let left = libc::getgroups(0, std::ptr::null_mut());
            if left != 0 {
                return Err(io::Error::other(format!(
                    "после сброса осталось групп: {left}"
                )));
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

/// Учётная запись пользователя `name` из базы пользователей (`getpwnam_r`): `(uid, gid)`; нет
/// такого или не Linux — `None`.
pub fn user_account(name: &str) -> Option<(u32, u32)> {
    #[cfg(target_os = "linux")]
    {
        let c = std::ffi::CString::new(name).ok()?;
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: passwd — простая структура C, нули допустимы; getpwnam_r пишет только в pwd и
        // buf (размер передан), в res — указатель на pwd или NULL
        unsafe {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut res: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwnam_r(c.as_ptr(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut res);
            (rc == 0 && !res.is_null()).then_some((pwd.pw_uid, pwd.pw_gid))
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        None
    }
}

/// Имя пользователя процесса (`euid`, `getpwuid_r`) — для подсказки `service install --user`;
/// не Linux или не найдено — `None`.
pub fn own_user() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: как в user_account; pw_name указывает в buf, строка копируется до его
        // освобождения
        unsafe {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut res: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwuid_r(
                libc::geteuid(),
                &mut pwd,
                buf.as_mut_ptr(),
                buf.len(),
                &mut res,
            );
            if rc != 0 || res.is_null() || pwd.pw_name.is_null() {
                return None;
            }
            std::ffi::CStr::from_ptr(pwd.pw_name)
                .to_str()
                .ok()
                .map(str::to_owned)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Владелец каталога данных `data_dir` (`owner`) — пользователь службы `user` с учётной записью
/// `account` (`(uid, gid)`, [`user_account`]): совпал uid — `Ok`; нет такого пользователя или
/// uid другой — причина отказа с командой, которая передаёт каталог пользователю службы.
pub fn check_service_owner(
    data_dir: &Path,
    owner: Owner,
    user: &str,
    account: Option<(u32, u32)>,
) -> Result<(), String> {
    let Some((uid, gid)) = account else {
        return Err(format!(
            "пользователь службы «{user}» не найден в системе: помощник обновления не может \
             сверить с ним владельца каталога данных {}",
            data_dir.display()
        ));
    };
    if uid == owner.uid {
        return Ok(());
    }
    Err(format!(
        "каталог данных {} принадлежит uid {}, а служба работает от {user} (uid {uid}): помощник \
         обновления действует в каталоге данных правами его владельца — передайте каталог \
         пользователю службы вместе с содержимым: sudo chown -R {user}:{gid} {}",
        data_dir.display(),
        owner.uid,
        super::job::quote_arg(&data_dir.display().to_string(), false)
    ))
}

/// Отказ «каталог данных принадлежит root» (uid `uid`, gid `gid`) с командой, которая передаёт
/// его пользователю службы `user` (M8.10 §11, D39): группа — основная группа его учётной записи
/// `account` (`(uid, gid)`, [`user_account`]), нет такой — `user:user`.
pub fn root_data_dir_hint(
    data_dir: &Path,
    uid: u32,
    gid: u32,
    user: &str,
    account: Option<(u32, u32)>,
) -> String {
    let group = account.map_or_else(|| user.to_string(), |(_, g)| g.to_string());
    format!(
        "каталог данных {} принадлежит root (uid {uid}, gid {gid}): помощник обновления от root \
         работает с файлами каталога данных только правами его владельца — передайте каталог \
         пользователю службы (sudo chown -R {user}:{group} {})",
        data_dir.display(),
        super::job::quote_arg(&data_dir.display().to_string(), false)
    )
}

/// Владелец каталога данных, с правами которого помощник от root трогает его файлы. Не root —
/// `Ok(None)` (переключать нечего). От root: каталог не найден, его владелец или группа — root,
/// система не Linux — отказ (помощник не работает). `service_user` — пользователь службы для
/// подсказки отказа (из юнита; `None` — по умолчанию `service install`); спрашивается только при
/// отказе «каталог root».
pub fn data_owner(
    data_dir: &Path,
    service_user: impl FnOnce() -> Option<String>,
) -> Result<Option<Owner>, String> {
    if !is_root() {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(data_dir)
            .map_err(|e| format!("каталог данных {}: {e}", data_dir.display()))?;
        if !m.is_dir() {
            return Err(format!("{} — не каталог", data_dir.display()));
        }
        // gid 0 дал бы потоку права группы root — тоже отказ [решение исполнителя M8.9]
        if m.uid() == 0 || m.gid() == 0 {
            let user = service_user().unwrap_or_else(|| crate::service::DEFAULT_USER.to_string());
            return Err(root_data_dir_hint(
                data_dir,
                m.uid(),
                m.gid(),
                &user,
                user_account(&user),
            ));
        }
        Ok(Some(Owner {
            uid: m.uid(),
            gid: m.gid(),
        }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (data_dir, service_user);
        Err("помощник обновления от root работает только на Linux".into())
    }
}

/// Владелец каталога данных — та же проверка, что у помощника от root (M8.10 §10.2, `doctor
/// perm:data` **[решение исполнителя M8.10]**): не root ([`data_owner`]) и пользователь службы
/// `user` ([`check_service_owner`]; `None` — пользователь по умолчанию `service install`). Не
/// root — проверять нечего (`Ok`).
pub fn check_data_dir_owner(data_dir: &Path, user: Option<String>) -> Result<(), String> {
    let hint = user.clone();
    let Some(owner) = data_owner(data_dir, move || hint)? else {
        return Ok(());
    };
    let user = user.unwrap_or_else(|| crate::service::DEFAULT_USER.to_string());
    check_service_owner(data_dir, owner, &user, user_account(&user))
}

/// Права файловой системы владельца каталога данных у вызывающего потока до сброса guard'а
/// (Linux от root); без владельца — ничего не меняется.
#[must_use = "права владельца действуют, пока guard жив"]
pub struct AsOwner {
    /// Прежние `fsuid` и `fsgid` потока (переключение было).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    prev: Option<(u32, u32)>,
}

/// Переключает поток на права файловой системы `owner` (`setfsgid`, затем `setfsuid`, каждое —
/// с проверкой повторным вызовом). `None` — ничего не меняется. Не удалось — ошибка, права
/// потока возвращены.
pub fn as_owner(owner: Option<Owner>) -> io::Result<AsOwner> {
    let Some(o) = owner else {
        return Ok(AsOwner { prev: None });
    };
    #[cfg(target_os = "linux")]
    {
        // SAFETY: setfsgid/setfsuid меняют только права файловой системы вызывающего потока и
        // возвращают прежнее значение; повторный вызов с тем же значением возвращает текущее.
        unsafe {
            let prev_gid = libc::setfsgid(o.gid) as u32;
            if libc::setfsgid(o.gid) as u32 != o.gid {
                libc::setfsgid(prev_gid);
                return Err(io::Error::other(format!(
                    "права группы {} для файлов каталога данных не получены (setfsgid)",
                    o.gid
                )));
            }
            let prev_uid = libc::setfsuid(o.uid) as u32;
            if libc::setfsuid(o.uid) as u32 != o.uid {
                libc::setfsuid(prev_uid);
                libc::setfsgid(prev_gid);
                return Err(io::Error::other(format!(
                    "права пользователя {} для файлов каталога данных не получены (setfsuid)",
                    o.uid
                )));
            }
            Ok(AsOwner {
                prev: Some((prev_uid, prev_gid)),
            })
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = o;
        Err(io::Error::other(
            "права владельца каталога данных переключаются только на Linux",
        ))
    }
}

impl Drop for AsOwner {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some((uid, gid)) = self.prev.take() {
            // SAFETY: как в as_owner; возврат прежних прав потока
            unsafe {
                libc::setfsuid(uid);
                libc::setfsgid(gid);
                if libc::setfsuid(uid) as u32 != uid || libc::setfsgid(gid) as u32 != gid {
                    // поток остался с правами владельца — меньшими, чем у root: дальнейшие
                    // операции root (замена файлов) не удадутся и уйдут в откат
                    eprintln!("права файловой системы потока не возвращены (setfsuid {uid})");
                }
            }
        }
    }
}

/// Операция `f` с правами владельца каталога данных (см. [`as_owner`]); переключение не
/// удалось — `f` не выполняется.
pub fn run_as<T>(owner: Option<Owner>, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _g = as_owner(owner)?;
    f()
}

/// Linux от root: `path` (файл или каталог) и каждый каталог на пути к нему — и как записано, и
/// после разрешения ссылок, и на пути к цели каждой промежуточной ссылки ([`root_owned_chain`])
/// — принадлежат root и закрыты на запись группе и прочим (ссылки — только владелец root). Иначе
/// — причина отказа. Путь — абсолютный.
#[cfg(unix)]
pub fn check_root_owned(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    for (p, follow) in root_owned_chain(path)? {
        let m = if follow {
            std::fs::metadata(&p)
        } else {
            std::fs::symlink_metadata(&p)
        }
        .map_err(|e| format!("{}: {e}", p.display()))?;
        let why = if m.uid() != 0 {
            Some(format!("принадлежит uid {}", m.uid()))
        } else if !m.file_type().is_symlink() && m.mode() & 0o022 != 0 {
            Some(format!(
                "доступен на запись группе или прочим (права {:o})",
                m.mode() & 0o7777
            ))
        } else {
            None
        };
        if let Some(why) = why {
            return Err(format!(
                "{} {why}: помощник обновления от root доверяет конфигурации и каталогу установки, \
                 только если они и все каталоги пути принадлежат root и закрыты на запись группе и \
                 прочим (sudo chown root:root …, sudo chmod go-w …)",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Что проверяет [`check_root_owned`]: `(путь, по ссылке)` без повторов — каждый предок `path`
/// как записан (без перехода по ссылке), затем для каждого такого предка P — предки
/// `canonicalize(P)` (по ссылке). Ссылка в середине пути (`/opt/a` → `/srv/x`, дальше
/// `/srv/x/b` → `/etc/zam`) ведёт через каталог `/srv/x`, которого нет ни на записанном пути, ни
/// на полностью разрешённом (`/etc/zam/…`): с записью в него ссылку `b` подменили бы (M8.10 §11,
/// D36). Предок, который не разрешается, — отказ.
#[cfg(unix)]
pub fn root_owned_chain(path: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut push = |p: &Path, follow: bool| {
        if !p.as_os_str().is_empty() && seen.insert((p.to_path_buf(), follow)) {
            out.push((p.to_path_buf(), follow));
        }
    };
    for p in path.ancestors() {
        push(p, false);
    }
    for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        let canon = std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))?;
        for c in canon.ancestors() {
            push(c, true);
        }
    }
    Ok(out)
}

/// Вид каталога для [`trusted_dir`] (без перехода по ссылке): шов тестов без root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirMeta {
    pub is_dir: bool,
    pub is_symlink: bool,
    pub uid: u32,
    /// Права (`st_mode`).
    pub mode: u32,
}

/// Каталог `path` с видом `m` годится, чтобы root заменял в нём файлы: настоящий каталог (не
/// ссылка), владелец root, без записи группе и прочим. Иначе — причина отказа.
pub fn trusted_dir(path: &Path, m: DirMeta) -> Result<(), String> {
    let why = if m.is_symlink {
        "ссылка, а не каталог".to_string()
    } else if !m.is_dir {
        "не каталог".to_string()
    } else if m.uid != 0 {
        format!("принадлежит uid {}", m.uid)
    } else if m.mode & 0o022 != 0 {
        format!(
            "доступен на запись группе или прочим (права {:o})",
            m.mode & 0o7777
        )
    } else {
        return Ok(());
    };
    Err(format!(
        "{} — {why}: помощник обновления от root заменяет файлы только в каталогах root, закрытых \
         на запись группе и прочим (sudo chown root:root …, sudo chmod go-w …)",
        path.display()
    ))
}

/// Каталоги внутри `install_dir`, в которые ложатся файлы комплекта `files` (относительные
/// пути): каждый промежуточный каталог пути, по возрастанию.
pub fn install_subdirs(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = std::collections::BTreeSet::new();
    for rel in files {
        let mut acc = PathBuf::new();
        for c in rel.parent().into_iter().flat_map(Path::components) {
            acc.push(c);
            dirs.insert(acc.clone());
        }
    }
    dirs.into_iter().collect()
}

/// Linux от root, перед заменой файлов (до остановки службы): каждый существующий каталог между
/// `install_dir` и файлами комплекта `files` — [`trusted_dir`]. Ссылка на месте `lib/` увела бы
/// замену от root за пределы каталога установки, каталог с записью для пользователя службы дал
/// бы подменить файл, который root потом исполнит. Каталога ещё нет — его создаст root.
#[cfg(unix)]
pub fn check_install_dirs(install_dir: &Path, files: &[PathBuf]) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    for rel in install_subdirs(files) {
        let p = install_dir.join(&rel);
        match std::fs::symlink_metadata(&p) {
            Ok(m) => trusted_dir(
                &p,
                DirMeta {
                    is_dir: m.is_dir(),
                    is_symlink: m.file_type().is_symlink(),
                    uid: m.uid(),
                    mode: m.mode(),
                },
            )?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S8: каталог для замены файлов от root — настоящий каталог root без записи группе и прочим.
    #[test]
    fn trusted_dir_requires_root_owned_real_dir() {
        let p = Path::new("/opt/zam/lib");
        let ok = DirMeta {
            is_dir: true,
            is_symlink: false,
            uid: 0,
            mode: 0o40755,
        };
        assert!(trusted_dir(p, ok).is_ok());
        for (bad, want) in [
            (
                DirMeta {
                    is_symlink: true,
                    is_dir: false,
                    ..ok
                },
                "ссылка",
            ),
            (
                DirMeta {
                    is_dir: false,
                    ..ok
                },
                "не каталог",
            ),
            (DirMeta { uid: 1000, ..ok }, "принадлежит uid 1000"),
            (
                DirMeta {
                    mode: 0o40775,
                    ..ok
                },
                "права 775",
            ),
            (
                DirMeta {
                    mode: 0o40757,
                    ..ok
                },
                "права 757",
            ),
        ] {
            let e = trusted_dir(p, bad).unwrap_err();
            assert!(e.contains(want) && e.starts_with("/opt/zam/lib — "), "{e}");
        }
        assert_eq!(
            install_subdirs(&[
                PathBuf::from("zam-server"),
                ["lib", "cuda", "x.so"].iter().collect(),
                ["lib", "y.so"].iter().collect(),
                ["deploy", "models.toml"].iter().collect(),
            ]),
            vec![
                PathBuf::from("deploy"),
                PathBuf::from("lib"),
                ["lib", "cuda"].iter().collect::<PathBuf>(),
            ]
        );
    }

    /// S3: владелец каталога данных — пользователь службы; иначе отказ с командой.
    #[test]
    fn service_owner_must_match() {
        let d = Path::new("/var/lib/zam");
        let owner = Owner { uid: 990, gid: 990 };
        assert!(check_service_owner(d, owner, "zam", Some((990, 990))).is_ok());
        let e = check_service_owner(d, owner, "zamsvc", Some((1001, 1002))).unwrap_err();
        assert!(e.contains("принадлежит uid 990"), "{e}");
        assert!(e.contains("zamsvc (uid 1001)"), "{e}");
        // M8.9 T11: рекурсивно и без сброса прав (`install -d` на существующем каталоге меняет
        // только его самого и сбрасывает режим)
        assert!(e.ends_with("sudo chown -R zamsvc:1002 /var/lib/zam"), "{e}");
        let e = check_service_owner(d, owner, "nobody-here", None).unwrap_err();
        assert!(e.contains("«nobody-here» не найден"), "{e}");
    }

    /// S2: дополнительные группы сбрасываются только от root; сбой сброса — отказ с причиной.
    #[test]
    fn supplementary_groups_dropped_only_as_root() {
        let called = std::cell::Cell::new(0);
        let clear = || {
            called.set(called.get() + 1);
            Ok(())
        };
        assert!(drop_groups_with(false, clear).is_ok());
        assert_eq!(called.get(), 0, "не root — не трогать");
        assert!(drop_groups_with(true, clear).is_ok());
        assert_eq!(called.get(), 1);
        let e = drop_groups_with(true, || Err(io::Error::other("EPERM"))).unwrap_err();
        assert!(e.contains("setgroups") && e.contains("EPERM"), "{e}");
        // M8.9 T11: `sudo -g` сбой setgroups не исправляет — совет не даётся
        assert!(!e.contains("sudo -g") && e.contains("CAP_SETGID"), "{e}");
        // не root (тесты) — настоящий вызов ничего не делает
        if !is_root() {
            assert!(drop_supplementary_groups().is_ok());
        }
    }

    /// Не root — переключения нет: владелец не нужен, операция выполняется как есть.
    #[test]
    fn non_root_runs_without_switch() {
        if is_root() {
            return;
        }
        let d = crate::test_util::dir_in_target("update-fsowner");
        assert_eq!(data_owner(&d, || None).unwrap(), None);
        assert_eq!(run_as(None, || Ok(7)).unwrap(), 7);
    }

    /// Каталог, принадлежащий не root (каталог теста), — не доверенный; корень — доверенный.
    #[cfg(unix)]
    #[test]
    fn root_owned_check_rejects_user_dirs() {
        if is_root() {
            return;
        }
        let d = crate::test_util::dir_in_target("update-fsowner-trust");
        let f = d.join("config.toml");
        std::fs::write(&f, "x").unwrap();
        let e = check_root_owned(&f).unwrap_err();
        assert!(e.contains("принадлежит uid"), "{e}");
        assert!(check_root_owned(Path::new("/")).is_ok());
    }

    /// M8.10 §11, D36: цепочка проверки «только root» — и предки цели ссылки каждого
    /// промежуточного каталога: `<d>/opt/a` → `<d>/real/x`, а `<d>/real/x/b` → `<d>/etc`; каталог
    /// `<d>/real/x` (через него подменили бы `b`) не лежит ни на записанном пути, ни на пути
    /// после полного разрешения ссылок, но проверяется. Повторов в цепочке нет.
    #[cfg(unix)]
    #[test]
    fn check_root_owned_canonical_ancestors() {
        use std::os::unix::fs::symlink;
        let d =
            std::fs::canonicalize(crate::test_util::dir_in_target("update-fsowner-chain")).unwrap();
        for p in ["opt", "real/x", "etc"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::fs::write(d.join("etc/config.toml"), "x").unwrap();
        symlink(d.join("real/x"), d.join("opt/a")).unwrap();
        symlink(d.join("etc"), d.join("real/x/b")).unwrap();
        let path = d.join("opt/a/b/config.toml");
        let chain = root_owned_chain(&path).unwrap();
        let has = |p: &Path, follow: bool| chain.iter().any(|(q, f)| q == p && *f == follow);
        // записанный путь — без перехода по ссылкам
        assert!(
            has(&path, false) && has(&d.join("opt/a"), false),
            "{chain:?}"
        );
        // полностью разрешённый путь
        assert!(has(&d.join("etc/config.toml"), true), "{chain:?}");
        // цель промежуточной ссылки и её предки
        assert!(has(&d.join("real/x"), true), "{chain:?}");
        assert!(has(&d.join("real"), true), "{chain:?}");
        let mut seen = std::collections::BTreeSet::new();
        assert!(
            chain.iter().all(|c| seen.insert(c.clone())),
            "повтор: {chain:?}"
        );
        // от имени не root — отказ на самом пути (он не root)
        if !is_root() {
            let e = check_root_owned(&path).unwrap_err();
            assert!(e.contains("принадлежит uid"), "{e}");
        }
    }

    /// M8.10 §11, D37: не root переключиться на права root (uid 0) не может — `Err`, а права
    /// файловой системы потока (`fsuid`, `fsgid`) остаются прежними. Под root — пропуск.
    #[cfg(target_os = "linux")]
    #[test]
    fn as_owner_root_without_root_fails() {
        if is_root() {
            eprintln!("ПРОПУСК as_owner_root_without_root_fails: тест идёт от root");
            return;
        }
        // SAFETY: setfsuid/setfsgid с недопустимым значением (-1) ничего не меняют и возвращают
        // текущее; getegid — без побочных эффектов
        let (fsuid, fsgid, egid) = unsafe {
            (
                libc::setfsuid(u32::MAX),
                libc::setfsgid(u32::MAX),
                libc::getegid(),
            )
        };
        let r = as_owner(Some(Owner { uid: 0, gid: egid }));
        let e = r.err().expect("переключение на root без root");
        assert!(e.to_string().contains("setfsuid"), "{e}");
        // SAFETY: как выше
        let after = unsafe { (libc::setfsuid(u32::MAX), libc::setfsgid(u32::MAX)) };
        assert_eq!(after, (fsuid, fsgid));
        assert!(run_as(Some(Owner { uid: 0, gid: egid }), || Ok(())).is_err());
    }

    /// M8.10 §11, D39: подсказка «каталог данных принадлежит root» передаёт каталог пользователю
    /// службы (из юнита), а не всегда `zam:zam`: учётная запись найдена — его основная группа,
    /// нет — `пользователь:пользователь`. Источник пользователя спрашивается только от root.
    #[test]
    fn root_data_dir_hint_names_service_user() {
        let d = Path::new("/var/lib/zam data");
        let e = root_data_dir_hint(d, 0, 990, "zamsvc", Some((1001, 1002)));
        assert!(
            e.starts_with("каталог данных /var/lib/zam data принадлежит root (uid 0, gid 990)")
        );
        assert!(
            e.ends_with("(sudo chown -R zamsvc:1002 '/var/lib/zam data')"),
            "{e}"
        );
        let e = root_data_dir_hint(Path::new("/srv/zam"), 990, 0, "svc", None);
        assert!(e.ends_with("(sudo chown -R svc:svc /srv/zam)"), "{e}");
        if !is_root() {
            let d = crate::test_util::dir_in_target("update-fsowner-hint");
            let owner = data_owner(&d, || panic!("не root — пользователь службы не нужен"));
            assert_eq!(owner.unwrap(), None);
        }
    }
}
