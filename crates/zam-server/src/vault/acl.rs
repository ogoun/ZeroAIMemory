//! Windows: права файлов и каталогов сервера.
//!
//! - **Мастер-ключ Vault.** DACL файла — только владелец (`OWNER RIGHTS`), SYSTEM и
//!   администраторы, без наследования от каталога (аналог 0600 на Linux): [`restrict_to_owner`],
//!   [`create_private_file`]; проверка существующего файла — [`foreign_readers`] (аналог
//!   `mode & 0o077`).
//! - **Каталоги помощника обновления** (M8.9 §5.2) создаются сразу с защищённым DACL:
//!   [`create_private_dir`] — обёртка [`create_dir_with`].
//! - **Права установки, данных и `config.toml`** (M8.10 §10; политика —
//!   `crate::service::lockdown`): дескриптор объекта ([`security`], [`sddl`]); чужая запись
//!   ([`foreign_writers`], чистая часть — [`untrusted_writers`]: маска [`WRITE_MASK`], записи
//!   `INHERIT_ONLY` каталога учитываются — станут правами потомков; у предков — [`untrusted`] с
//!   [`ANCESTOR_MASK`] без них); доверие ([`trusted_owner`], [`process_is_owner_or_trusted`]);
//!   защита корня ([`protect`]: владелец BUILTIN\Administrators, защищённый DACL), сброс явных
//!   записей потомка ([`reset_to_inherited`]), владелец ([`set_owner_admins`]); привилегии
//!   ([`enable_privileges`]), повышенная консоль ([`is_elevated`]); ФС с ACL
//!   ([`persistent_acls`]), точки повторной обработки ([`reparse_point`]), жёсткие ссылки
//!   ([`link_count`], [`link_names`]), итоговый путь ([`final_path`]); имя учётной записи
//!   ([`account_name`]), каталог профилей ([`profiles_dir`]).
//!
//! **NULL DACL не ставится никогда**: дескриптор без DACL дал бы доступ всем — [`protect`] и
//! [`reset_to_inherited`] отказывают, если SDDL его не задаёт.
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_MORE_DATA, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE,
    HLOCAL, LUID, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACE_HEADER, ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetAce,
    GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    GetTokenInformation, LUID_AND_ATTRIBUTES, LookupAccountSidW, LookupPrivilegeValueW,
    OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SE_PRIVILEGE_ENABLED, SECURITY_ATTRIBUTES,
    SID_NAME_USE, TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TOKEN_USER, TokenElevation, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_MODE, FindClose,
    FindFirstFileNameW, FindNextFileNameW, GetDriveTypeW, GetVolumeInformationW,
    GetVolumePathNameW,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, PCWSTR, PWSTR};

/// Защищённый DACL: полный доступ владельцу, SYSTEM и BUILTIN\Administrators.
pub const KEY_FILE_SDDL: &str = "D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;FA;;;BA)";

/// Каталог установки (M8.10 §10.1): SYSTEM и администраторы — полный доступ, пользователи —
/// чтение и запуск (`FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`), наследуется всем содержимым.
pub const INSTALL_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Файл `--config` (там `password_hash`, `[qdrant] api_key`, `[update] api_url`): только
/// SYSTEM и администраторы, без наследования.
pub const CONFIG_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)";
/// Каталог данных и `[backup] dir` вне его: только SYSTEM и администраторы.
pub const DATA_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// Права «запись» (M8.10 §10.1): `FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_EA |
/// FILE_DELETE_CHILD | FILE_WRITE_ATTRIBUTES | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE |
/// GENERIC_ALL | MAXIMUM_ALLOWED`.
pub const WRITE_MASK: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0010
    | 0x0000_0040
    | 0x0000_0100
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x4000_0000
    | 0x1000_0000
    | 0x0200_0000;
/// Запись у предка (M8.10 §10.1): `FILE_DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER |
/// GENERIC_ALL` — с ними предка или каталог в нём переименовывают и подменяют.
pub const ANCESTOR_MASK: u32 = 0x0000_0040 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x1000_0000;
/// `DELETE`.
pub const DELETE: u32 = 0x0001_0000;
/// Права, дающие чтение содержимого: `FILE_READ_DATA`, `GENERIC_READ`, `GENERIC_ALL`,
/// `MAXIMUM_ALLOWED`.
pub const READ_MASK: u32 = 0x0000_0001 | 0x8000_0000 | 0x1000_0000 | 0x0200_0000;

/// SYSTEM.
pub const SID_SYSTEM: &str = "S-1-5-18";
/// BUILTIN\Administrators.
pub const SID_ADMINS: &str = "S-1-5-32-544";
/// NT SERVICE\TrustedInstaller.
pub const SID_TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// `Everyone` — кому доступен объект с NULL DACL.
pub const SID_EVERYONE: &str = "S-1-1-0";
/// `OWNER RIGHTS`: права владельца файла, кто бы им ни был.
const SID_OWNER_RIGHTS: &str = "S-1-3-4";
/// `CREATOR OWNER` и `CREATOR GROUP`: шаблоны наследования, заменяются создателем потомка.
const SID_CREATOR_OWNER: &str = "S-1-3-0";
const SID_CREATOR_GROUP: &str = "S-1-3-1";

/// Разрешающие типы ACE: `ACCESS_ALLOWED` (0), `ACCESS_ALLOWED_OBJECT` (5),
/// `ACCESS_ALLOWED_CALLBACK` (9), `ACCESS_ALLOWED_CALLBACK_OBJECT` (11).
const ALLOWED_TYPES: [u8; 4] = [0, 5, 9, 11];
/// Типы ACE DACL, у которых есть SID: разрешающие и запрещающие (1, 6, 10, 12).
const SID_TYPES: [u8; 8] = [0, 1, 5, 6, 9, 10, 11, 12];
/// Объектные типы: после маски — флаги и необязательные GUID, затем SID.
const OBJECT_TYPES: [u8; 4] = [5, 6, 11, 12];
/// `INHERIT_ONLY_ACE`: запись только для наследников, к самому объекту не применяется.
pub const INHERIT_ONLY: u8 = 0x08;
/// `INHERITED_ACE`: запись унаследована от родителя.
pub const INHERITED: u8 = 0x10;
/// `CONTAINER_INHERIT_ACE`: запись наследуют подкаталоги.
pub const CONTAINER_INHERIT: u8 = 0x02;

/// `FILE_PERSISTENT_ACLS` (`GetVolumeInformationW`).
const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
/// `DRIVE_REMOTE` (`GetDriveTypeW`).
const DRIVE_REMOTE: u32 = 4;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
pub const ATTR_REPARSE_POINT: u32 = 0x0000_0400;

#[cfg(test)]
thread_local! {
    /// Чтений дескриптора безопасности в этом потоке ([`security`]): тест кэша проверки прав
    /// `update::job::detect_mode` (второй вызов ACL не читает).
    pub(crate) static SD_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Запись DACL: тип, флаги, маска, SID строкой (у типов без SID — пусто).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    pub kind: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
}

impl Ace {
    /// Разрешающая запись.
    pub fn allows(&self) -> bool {
        ALLOWED_TYPES.contains(&self.kind)
    }
}

/// Владелец и DACL объекта.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Security {
    /// SID владельца (пусто — не задан).
    pub owner: String,
    /// Записи DACL; `None` — NULL DACL (доступ всем).
    pub dacl: Option<Vec<Ace>>,
    /// DACL защищён от наследования (`SE_DACL_PROTECTED`).
    pub protected: bool,
}

/// Ставит файлу `path` DACL [`KEY_FILE_SDDL`] (наследование от каталога отключено).
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    set_dacl(path, KEY_FILE_SDDL)
}

/// Создаёт новый файл (`CREATE_NEW`, занятое имя — `AlreadyExists`) для записи **сразу** с
/// защищённым DACL [`KEY_FILE_SDDL`]: дескриптор безопасности передаётся в `CreateFileW`
/// (`SECURITY_ATTRIBUTES`), поэтому файла с унаследованными правами каталога не бывает ни
/// мгновения — аналог `mode(0o600)` при создании на Linux. Совместный доступ запрещён
/// (`share mode = 0`), пока дескриптор открыт.
pub fn create_private_file(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    let sddl = wide(KEY_FILE_SDDL);
    let name = wide(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: строки завершены нулём и живут до конца функции; дескриптор безопасности,
    // выделенный системой, нужен только на время CreateFileW и освобождается LocalFree;
    // полученный HANDLE принадлежит только возвращаемому File.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(io::Error::other)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: BOOL(0),
        };
        let h = CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            Some(&sa),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        let h = h.map_err(win32_io)?;
        Ok(std::fs::File::from_raw_handle(h.0))
    }
}

/// Защищённый наследуемый DACL каталога (M8.9 §5.2): полный доступ SYSTEM, администраторам и
/// владельцу (создателю каталога) — им же у всего содержимого.
pub const PRIVATE_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)";

/// Создаёт новый каталог (занятое имя — `AlreadyExists`) **сразу** с защищённым DACL
/// [`PRIVATE_DIR_SDDL`] ([`create_dir_with`]): каталога с правами родителя не бывает ни
/// мгновения, и подложить в него файл (exe, библиотеку рядом с exe) может только SYSTEM,
/// администратор или его создатель. Каталоги помощника обновления на Windows: копия exe
/// помощника (`<data_dir>\update\bin`), загрузка и `stage`, копия прежних файлов.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    create_dir_with(path, PRIVATE_DIR_SDDL)
}

/// Создаёт новый каталог (занятое имя — `AlreadyExists`) сразу с дескриптором из SDDL `sddl`
/// (`CreateDirectoryW` с `SECURITY_ATTRIBUTES`; M8.10 §10.1 п. 3 — каталог данных, моделей или
/// копий, которого ещё нет).
pub fn create_dir_with(path: &Path, sddl: &str) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::CreateDirectoryW;
    let sddl = wide(sddl);
    let name = wide(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: строки завершены нулём и живут до конца функции; дескриптор безопасности,
    // выделенный системой, нужен только на время CreateDirectoryW и освобождается LocalFree.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(io::Error::other)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: BOOL(0),
        };
        let r = CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&sa));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r.map_err(win32_io)
    }
}

/// Ошибка Win32 (`HRESULT` 0x8007xxxx) — `io::Error` с кодом Win32 (`ErrorKind` по нему:
/// `ERROR_FILE_EXISTS` → `AlreadyExists`); прочие — как есть.
fn win32_io(e: windows::core::Error) -> io::Error {
    let c = e.code().0 as u32;
    if c & 0xFFFF_0000 == 0x8007_0000 {
        io::Error::from_raw_os_error((c & 0xFFFF) as i32)
    } else {
        io::Error::other(e)
    }
}

/// Владелец и DACL объекта `path` (`GetNamedSecurityInfoW`). Путь, который сам junction или
/// символьная ссылка, даёт дескриптор самой ссылки, а не её цели (опыт рецензии M8.10 T4,
/// тест `lockdown::tests::protect_does_not_follow_junction`); промежуточные ссылки пути
/// разрешаются.
pub fn security(path: &Path) -> io::Result<Security> {
    #[cfg(test)]
    SD_READS.with(|c| c.set(c.get() + 1));
    let name = wide(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: строка завершена нулём; дескриптор, выделенный системой, читается до LocalFree
    unsafe {
        let e = GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut sd,
        );
        if e.is_err() {
            return Err(io::Error::from_raw_os_error(e.0 as i32));
        }
        let r = parse_sd(sd);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

/// Владелец и DACL, заданные строкой SDDL (`O:…D:…`; без `O:` — владелец пустой).
pub fn sddl_security(sddl: &str) -> io::Result<Security> {
    let s = wide(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: строка завершена нулём; дескриптор, выделенный системой, читается до LocalFree
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(s.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(io::Error::other)?;
        let r = parse_sd(sd);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

/// Владелец и DACL объекта `path` строкой SDDL (`O:…D:…`) — для строк «было → стало».
pub fn sddl(path: &Path) -> io::Result<String> {
    let name = wide(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let mut out = PWSTR::null();
    // SAFETY: строка завершена нулём; дескриптор и строка, выделенные системой, освобождаются
    // LocalFree
    unsafe {
        let e = GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut sd,
        );
        if e.is_err() {
            return Err(io::Error::from_raw_os_error(e.0 as i32));
        }
        let r = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut out,
            None,
        )
        .map_err(io::Error::other)
        .and_then(|()| out.to_string().map_err(io::Error::other));
        if !out.is_null() {
            let _ = LocalFree(Some(HLOCAL(out.0 as _)));
        }
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

/// Владелец, DACL и защищённость дескриптора `sd`.
///
/// # Safety
/// `sd` — действительный дескриптор безопасности.
unsafe fn parse_sd(sd: PSECURITY_DESCRIPTOR) -> io::Result<Security> {
    // SAFETY: по контракту функции; указатели владельца и DACL указывают внутрь `sd`
    unsafe {
        let mut owner = PSID::default();
        let mut defaulted = BOOL(0);
        GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted).map_err(io::Error::other)?;
        let owner = if owner.is_invalid() {
            String::new()
        } else {
            sid_string(owner)?
        };
        let mut present = BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)
            .map_err(io::Error::other)?;
        let mut control = 0u16;
        let mut revision = 0u32;
        GetSecurityDescriptorControl(sd, &mut control, &mut revision).map_err(io::Error::other)?;
        let dacl = if present.as_bool() && !dacl.is_null() {
            Some(aces(dacl)?)
        } else {
            None
        };
        Ok(Security {
            owner,
            dacl,
            protected: control & SE_DACL_PROTECTED.0 != 0,
        })
    }
}

/// Записи ACL `acl`.
///
/// # Safety
/// `acl` — действительный ACL.
unsafe fn aces(acl: *const ACL) -> io::Result<Vec<Ace>> {
    let mut out = Vec::new();
    // SAFETY: по контракту функции; записи читаются через GetAce в пределах AceCount, маска и
    // SID — по смещениям внутри записи (AceSize)
    unsafe {
        for i in 0..u32::from((*acl).AceCount) {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            GetAce(acl, i, &mut ace).map_err(io::Error::other)?;
            let base = ace as *const u8;
            let h = &*(base as *const ACE_HEADER);
            // заголовок (4), маска (4); у объектных — флаги (4) и GUID по флагам
            let mask = (base.add(4) as *const u32).read_unaligned();
            let mut off = 8usize;
            if OBJECT_TYPES.contains(&h.AceType) {
                let flags = (base.add(8) as *const u32).read_unaligned();
                off += 4 + 16 * usize::from(flags & 1 != 0) + 16 * usize::from(flags & 2 != 0);
            }
            let sid = if SID_TYPES.contains(&h.AceType) && off < usize::from(h.AceSize) {
                sid_string(PSID(base.add(off) as *mut _))?
            } else {
                String::new()
            };
            out.push(Ace {
                kind: h.AceType,
                flags: h.AceFlags,
                mask,
                sid,
            });
        }
    }
    Ok(out)
}

/// SID (строкой), которым DACL файла `path` разрешает чтение содержимого, кроме доверенных
/// (`NULL DACL` — `Everyone`). Учитываются все разрешающие типы ACE (обычные, объектные,
/// с обратным вызовом), применимые к самому файлу; запрещающие только сужают доступ и не
/// вычитаются, поэтому ответ — верхняя оценка (лишнее предупреждение возможно, пропуска нет).
///
/// Доверенные **[решение исполнителя]**: учётная запись процесса сервера, SYSTEM и
/// администраторы. Владелец файла и `OWNER RIGHTS` доверенные, только если владелец — сам
/// сервер или администраторы; иначе (ключ восстановлен из бэкапа другим пользователем и тот
/// остался владельцем) владелец читает ключ как чужой и попадает в ответ — см.
/// [`untrusted_readers`].
pub fn foreign_readers(path: &Path) -> io::Result<Vec<String>> {
    let me = process_user_sid()?;
    let s = security(path)?;
    let Some(aces) = s.dacl else {
        return Ok(vec!["Everyone (NULL DACL)".to_string()]);
    };
    let readers = aces
        .iter()
        .filter(|a| a.allows() && a.flags & INHERIT_ONLY == 0 && a.mask & READ_MASK != 0)
        .map(|a| a.sid.clone())
        .collect();
    Ok(untrusted_readers(&s.owner, &me, readers))
}

/// Отбор недоверенных из SID, которым DACL даёт чтение (порядок первого появления, без
/// повторов). Доверены `me` (процесс сервера), SYSTEM и администраторы; `owner` и
/// `OWNER RIGHTS` — только если владелец сам доверен. Недоверенный владелец, получающий доступ
/// через `OWNER RIGHTS`, указывается своим SID.
fn untrusted_readers(owner: &str, me: &str, readers: Vec<String>) -> Vec<String> {
    let trusted = |sid: &str| sid == me || sid == SID_SYSTEM || sid == SID_ADMINS;
    let owner_trusted = trusted(owner);
    let mut out: Vec<String> = Vec::new();
    for sid in readers {
        let sid = if sid == SID_OWNER_RIGHTS {
            if owner_trusted {
                continue;
            }
            owner.to_string()
        } else {
            sid
        };
        if !trusted(&sid) && !out.contains(&sid) {
            out.push(sid);
        }
    }
    out
}

/// Доверенный владелец и доверенный SID записи (M8.10 §10.1): SYSTEM, BUILTIN\Administrators,
/// TrustedInstaller.
pub fn trusted_owner(sid: &str) -> bool {
    sid == SID_SYSTEM || sid == SID_ADMINS || sid == SID_TRUSTED_INSTALLER
}

/// SID доверенный ([`trusted_owner`]) или это учётная запись процесса — правило
/// [`untrusted_readers`]: помощник обновления, запущенный администратором из консоли, и сервер
/// под LocalSystem доверяют себе.
pub fn process_is_owner_or_trusted(sid: &str) -> bool {
    trusted_owner(sid) || process_sid() == Some(sid)
}

/// SID учётной записи процесса (один раз за процесс); не определился — `None`.
pub fn process_sid() -> Option<&'static str> {
    static ME: OnceLock<Option<String>> = OnceLock::new();
    ME.get_or_init(|| process_user_sid().ok()).as_deref()
}

/// Недоверенные SID, которым разрешающие записи `aces` дают права из `mask` (порядок первого
/// появления, без повторов). Доверены [`trusted_owner`] и `me`; `OWNER RIGHTS` — владелец
/// `owner` (доверенный — не в ответе); `CREATOR OWNER`/`CREATOR GROUP` с `INHERIT_ONLY` — не
/// чужие (их заменит создатель потомка, а создать потомка может только тот, у кого есть запись).
/// `inherit_only` — учитывать записи `INHERIT_ONLY` (корень каталога: станут правами
/// потомков); у предков — нет (к самому предку они не применяются).
pub fn untrusted(
    owner: &str,
    aces: &[Ace],
    mask: u32,
    inherit_only: bool,
    me: Option<&str>,
) -> Vec<String> {
    let trusted = |sid: &str| trusted_owner(sid) || me == Some(sid);
    let owner_trusted = trusted(owner);
    let mut out: Vec<String> = Vec::new();
    for a in aces {
        if !a.allows() || a.mask & mask == 0 {
            continue;
        }
        let io = a.flags & INHERIT_ONLY != 0;
        if io && (!inherit_only || a.sid == SID_CREATOR_OWNER || a.sid == SID_CREATOR_GROUP) {
            continue;
        }
        let sid = if a.sid == SID_OWNER_RIGHTS {
            if owner_trusted {
                continue;
            }
            owner.to_string()
        } else {
            a.sid.clone()
        };
        if !trusted(&sid) && !out.contains(&sid) {
            out.push(sid);
        }
    }
    out
}

/// Недоверенные SID, которым новый подкаталог унаследует от каталога с записями `aces` права из
/// `mask` (разрешающие записи с `CONTAINER_INHERIT`; M8.10 §10.1 п. 3 — промежуточные каталоги
/// `service install`). `CREATOR OWNER`/`CREATOR GROUP` и `OWNER RIGHTS` станут создателем —
/// администратором, выполняющим установку, — не чужие; доверены [`trusted_owner`] и `me`.
pub fn inherited_by_subdir(aces: &[Ace], mask: u32, me: Option<&str>) -> Vec<String> {
    let creator = [SID_CREATOR_OWNER, SID_CREATOR_GROUP, SID_OWNER_RIGHTS];
    let mut out: Vec<String> = Vec::new();
    for a in aces {
        if !a.allows()
            || a.mask & mask == 0
            || a.flags & CONTAINER_INHERIT == 0
            || creator.contains(&a.sid.as_str())
        {
            continue;
        }
        if !(trusted_owner(&a.sid) || me == Some(a.sid.as_str())) && !out.contains(&a.sid) {
            out.push(a.sid.clone());
        }
    }
    out
}

/// Чужая запись у объекта (M8.10 §10.1; чистая часть [`foreign_writers`]): маска
/// [`WRITE_MASK`], записи `INHERIT_ONLY` учитываются, доверены только [`trusted_owner`].
pub fn untrusted_writers(owner: &str, aces: &[Ace]) -> Vec<String> {
    untrusted(owner, aces, WRITE_MASK, true, None)
}

/// SID (строкой), которым DACL объекта `path` разрешает запись ([`WRITE_MASK`]), кроме
/// доверенных ([`untrusted_writers`]) — пара к [`foreign_readers`]. NULL DACL — `Everyone`.
/// Учитываются и записи `INHERIT_ONLY` каталога: они станут правами его потомков.
pub fn foreign_writers(path: &Path) -> io::Result<Vec<String>> {
    let s = security(path)?;
    Ok(match &s.dacl {
        None => vec![SID_EVERYONE.to_string()],
        Some(aces) => untrusted_writers(&s.owner, aces),
    })
}

/// SID владельца объекта `path`.
pub fn owner_sid(path: &Path) -> io::Result<String> {
    Ok(security(path)?.owner)
}

/// SID учётной записи процесса (`TokenUser` токена процесса).
fn process_user_sid() -> io::Result<String> {
    // SAFETY: токен процесса открывается на чтение и закрывается; буфер `u64` выровнен под
    // `TOKEN_USER`, его размер — из первого вызова GetTokenInformation; SID указывает внутрь
    // буфера и читается до его освобождения.
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).map_err(io::Error::other)?;
        let r = (|| {
            let mut len = 0u32;
            let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
            GetTokenInformation(
                tok,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                (buf.len() * 8) as u32,
                &mut len,
            )
            .map_err(io::Error::other)?;
            let tu = &*(buf.as_ptr() as *const TOKEN_USER);
            sid_string(tu.User.Sid)
        })();
        let _ = CloseHandle(tok);
        r
    }
}

/// Процесс работает с правами администратора (`TokenElevation`): повышенная консоль или
/// LocalSystem.
pub fn is_elevated() -> bool {
    // SAFETY: токен процесса открывается на чтение и закрывается; TOKEN_ELEVATION — простая
    // структура нужного размера
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            Some((&mut e as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

/// Включает привилегии `names` токена процесса (`AdjustTokenPrivileges`; M8.10 §10.1 п. 2 —
/// `SeTakeOwnershipPrivilege`, `SeRestorePrivilege`). Нет такой привилегии у токена
/// (неповышенная консоль) — ошибка `ERROR_NOT_ALL_ASSIGNED` (1300).
pub fn enable_privileges(names: &[&str]) -> io::Result<()> {
    // SAFETY: токен процесса открывается и закрывается; строки завершены нулём;
    // TOKEN_PRIVILEGES с одной записью — нужного размера
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut tok,
        )
        .map_err(win32_io)?;
        let r = (|| {
            for n in names {
                let w = wide(n);
                let mut luid = LUID::default();
                LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(w.as_ptr()), &mut luid)
                    .map_err(win32_io)?;
                let tp = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None).map_err(win32_io)?;
                // успех вызова не значит, что привилегия есть: см. GetLastError
                if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
                    return Err(io::Error::from_raw_os_error(
                        ERROR_NOT_ALL_ASSIGNED.0 as i32,
                    ));
                }
            }
            Ok(())
        })();
        let _ = CloseHandle(tok);
        r
    }
}

/// Защищает объект `path` (M8.10 §10.1 п. 3, 5): `owner_admins` — сначала владелец
/// BUILTIN\Administrators ([`set_owner_admins`]: без права на DACL у прежнего владельца
/// смена владельца даёт его), затем защищённый DACL из SDDL `sddl`
/// (`SetNamedSecurityInfoW(DACL | PROTECTED_DACL)`; наследуемые записи система разносит
/// потомкам каталога сама).
pub fn protect(path: &Path, sddl: &str, owner_admins: bool) -> io::Result<()> {
    if owner_admins {
        set_owner_admins(path)?;
    }
    set_dacl(path, sddl)
}

/// Владелец объекта `path` — BUILTIN\Administrators (`SetNamedSecurityInfoW(OWNER)`; потомкам
/// не разносится). Нужны повышенная консоль и `SeTakeOwnershipPrivilege` или
/// `SeRestorePrivilege`, если у процесса нет `WRITE_OWNER` ([`enable_privileges`]).
pub fn set_owner_admins(path: &Path) -> io::Result<()> {
    set_owner(path, SID_ADMINS)
}

/// [`set_owner`] для тестов других модулей (чужой владелец; нужны повышенная консоль и
/// `SeRestorePrivilege`).
#[cfg(test)]
pub fn set_owner_for_test(path: &Path, sid: &str) -> io::Result<()> {
    set_owner(path, sid)
}

/// Владелец объекта `path` — SID `sid` (`SetNamedSecurityInfoW(OWNER)`).
fn set_owner(path: &Path, sid_str: &str) -> io::Result<()> {
    let name = wide(path.as_os_str());
    let s = wide(sid_str);
    let mut sid = PSID::default();
    // SAFETY: строки завершены нулём; SID, выделенный системой, освобождается LocalFree после
    // вызова
    unsafe {
        ConvertStringSidToSidW(PCWSTR(s.as_ptr()), &mut sid).map_err(win32_io)?;
        let e = SetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(sid),
            None,
            None,
            None,
        );
        let _ = LocalFree(Some(HLOCAL(sid.0)));
        if e.is_ok() {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(e.0 as i32))
        }
    }
}

/// Пустой незащищённый DACL объекта `path` (M8.10 §10.1 п. 4): явные записи сняты, остаются
/// только унаследованные от родителя (система пересчитывает их сама).
pub fn reset_to_inherited(path: &Path) -> io::Result<()> {
    set_dacl_info(
        path,
        "D:",
        DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
    )
}

/// [`set_dacl`] для тестов других модулей.
#[cfg(test)]
pub fn set_dacl_for_test(path: &Path, sddl: &str) {
    set_dacl(path, sddl).unwrap();
}

/// Ставит файлу `path` защищённый DACL из SDDL `sddl`.
fn set_dacl(path: &Path, sddl: &str) -> io::Result<()> {
    set_dacl_info(
        path,
        sddl,
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
    )
}

/// Ставит объекту `path` DACL из SDDL `sddl` с флагами `info`. SDDL без DACL (NULL DACL — доступ
/// всем) — ошибка, ничего не меняется.
fn set_dacl_info(path: &Path, sddl: &str, info: OBJECT_SECURITY_INFORMATION) -> io::Result<()> {
    let sddl = wide(sddl);
    let name = wide(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: строки завершены нулём и живут до конца функции; дескриптор, выделенный
    // системой, освобождается LocalFree; указатель DACL указывает внутрь дескриптора.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(io::Error::other)?;
        let mut present = BOOL(0);
        let mut defaulted = BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let r = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted)
            .map_err(io::Error::other)
            .and_then(|()| {
                if !present.as_bool() || dacl.is_null() {
                    return Err(io::Error::other("SDDL без DACL: NULL DACL не ставится"));
                }
                let e = SetNamedSecurityInfoW(
                    PCWSTR(name.as_ptr()),
                    SE_FILE_OBJECT,
                    info,
                    None,
                    None,
                    Some(dacl as *const ACL),
                    None,
                );
                if e.is_ok() {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(e.0 as i32))
                }
            });
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

/// Корень тома пути `path` (`GetVolumePathNameW`: `C:\`, `\\server\share\`).
pub fn volume_root(path: &Path) -> io::Result<PathBuf> {
    let name = wide(path.as_os_str());
    let mut buf = vec![0u16; 1024];
    // SAFETY: строка завершена нулём; буфер передан срезом
    unsafe { GetVolumePathNameW(PCWSTR(name.as_ptr()), &mut buf).map_err(win32_io)? };
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// Права на томе пути `path` хранятся (M8.10 §10.1 п. 1): `FILE_PERSISTENT_ACLS` тома
/// (`GetVolumeInformationW`) и том не сетевой (`DRIVE_REMOTE`: права ресурса задаёт сервер, а
/// не эта машина). FAT, exFAT, сетевой ресурс — `false`: права не закрыть. Путь — существующий.
pub fn persistent_acls(path: &Path) -> io::Result<bool> {
    let root = volume_root(path)?;
    let w = wide(root.as_os_str());
    // SAFETY: строка завершена нулём; флаги — в локальную переменную
    unsafe {
        if GetDriveTypeW(PCWSTR(w.as_ptr())) == DRIVE_REMOTE {
            return Ok(false);
        }
        let mut flags = 0u32;
        GetVolumeInformationW(PCWSTR(w.as_ptr()), None, None, None, Some(&mut flags), None)
            .map_err(win32_io)?;
        Ok(flags & FILE_PERSISTENT_ACLS != 0)
    }
}

/// Объект `path` — точка повторной обработки (ссылка, junction, точка подключения и прочее:
/// атрибут `FILE_ATTRIBUTE_REPARSE_POINT` без перехода по ней).
pub fn reparse_point(path: &Path) -> io::Result<bool> {
    Ok(std::fs::symlink_metadata(path)?.file_attributes() & ATTR_REPARSE_POINT != 0)
}

/// Число имён (жёстких ссылок) файла `path` (`GetFileInformationByHandle`, без перехода по
/// ссылке).
pub fn link_count(path: &Path) -> io::Result<u32> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, GetFileInformationByHandle,
    };
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: дескриптор открыт и живёт до конца функции; структура нужного размера
    unsafe {
        GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info).map_err(win32_io)?;
    }
    Ok(info.nNumberOfLinks)
}

/// Все имена (жёсткие ссылки) файла `path` полными путями (`FindFirstFileNameW` /
/// `FindNextFileNameW`: имена — от корня тома; том — тот, где файл лежит на самом деле,
/// [`final_path`]).
pub fn link_names(path: &Path) -> io::Result<Vec<PathBuf>> {
    let root = volume_root(&final_path(path)?)?;
    let name = wide(path.as_os_str());
    let mut buf = vec![0u16; 1024];
    let mut out = Vec::new();
    // SAFETY: строка завершена нулём; буфер имени — `buf` с его длиной; дескриптор поиска
    // закрывается FindClose
    unsafe {
        let mut len = buf.len() as u32;
        let h =
            match FindFirstFileNameW(PCWSTR(name.as_ptr()), 0, &mut len, PWSTR(buf.as_mut_ptr())) {
                Ok(h) => h,
                Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                    buf.resize(len as usize + 1, 0);
                    len = buf.len() as u32;
                    FindFirstFileNameW(PCWSTR(name.as_ptr()), 0, &mut len, PWSTR(buf.as_mut_ptr()))
                        .map_err(win32_io)?
                }
                Err(e) => return Err(win32_io(e)),
            };
        let r = (|| {
            loop {
                let s = PWSTR(buf.as_mut_ptr())
                    .to_string()
                    .map_err(io::Error::other)?;
                out.push(root.join(s.trim_start_matches('\\')));
                len = buf.len() as u32;
                match FindNextFileNameW(h, &mut len, PWSTR(buf.as_mut_ptr())) {
                    Ok(()) => {}
                    Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                        buf.resize(len as usize + 1, 0);
                        len = buf.len() as u32;
                        FindNextFileNameW(h, &mut len, PWSTR(buf.as_mut_ptr()))
                            .map_err(win32_io)?;
                    }
                    Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => return Ok(()),
                    Err(e) => return Err(win32_io(e)),
                }
            }
        })();
        let _ = FindClose(h);
        r?;
    }
    Ok(out)
}

/// Итоговый путь объекта `path` после всех ссылок (`GetFinalPathNameByHandleW` через
/// `std::fs::canonicalize`), без префикса `\\?\` (`\\?\UNC\` → `\\`).
pub fn final_path(path: &Path) -> io::Result<PathBuf> {
    let c = std::fs::canonicalize(path)?;
    let s = c.to_string_lossy();
    Ok(PathBuf::from(
        if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{r}")
        } else {
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        },
    ))
}

/// Имя учётной записи SID `sid` (`ДОМЕН\имя`, `LookupAccountSidW`); не найдено — сам SID.
pub fn account_name(sid: &str) -> String {
    let s = wide(sid);
    let mut psid = PSID::default();
    // SAFETY: строка завершена нулём; буферы имён — локальные массивы с их длинами; SID,
    // выделенный системой, освобождается LocalFree
    unsafe {
        if ConvertStringSidToSidW(PCWSTR(s.as_ptr()), &mut psid).is_err() {
            return sid.to_string();
        }
        let mut name = [0u16; 256];
        let mut dom = [0u16; 256];
        let (mut nl, mut dl) = (name.len() as u32, dom.len() as u32);
        let mut kind = SID_NAME_USE::default();
        let r = LookupAccountSidW(
            PCWSTR::null(),
            psid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut nl,
            Some(PWSTR(dom.as_mut_ptr())),
            &mut dl,
            &mut kind,
        );
        let _ = LocalFree(Some(HLOCAL(psid.0)));
        if r.is_err() {
            return sid.to_string();
        }
        let n = String::from_utf16_lossy(&name[..(nl as usize).min(name.len())]);
        let d = String::from_utf16_lossy(&dom[..(dl as usize).min(dom.len())]);
        if d.is_empty() { n } else { format!("{d}\\{n}") }
    }
}

/// Каталог профилей пользователей (`ProfilesDirectory` из
/// `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList`, переменные раскрыты);
/// не прочитан — `%SystemDrive%\Users`. Один раз за процесс.
pub fn profiles_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        read_profiles_dir().unwrap_or_else(|| {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
            PathBuf::from(format!(r"{drive}\Users"))
        })
    })
}

fn read_profiles_dir() -> Option<PathBuf> {
    let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList");
    let val = wide("ProfilesDirectory");
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: строки завершены нулём; буфер и его размер в байтах — локальные; REG_EXPAND_SZ
    // раскрывается (без RRF_NOEXPAND) и возвращается как REG_SZ
    let e = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if e.is_err() {
        return None;
    }
    let n = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    let s = s.trim_end_matches('\0');
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// SID строкой (`S-1-…`).
///
/// # Safety
/// `sid` — действительный SID.
unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut out = PWSTR::null();
    // SAFETY: по контракту функции; строка, выделенная системой, освобождается LocalFree
    unsafe {
        ConvertSidToStringSidW(sid, &mut out).map_err(io::Error::other)?;
        let s = out.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(out.0 as _)));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SDDL DACL файла.
    fn dacl_sddl(path: &Path) -> String {
        let s = sddl(path).unwrap();
        s[s.find("D:").unwrap()..].to_string()
    }

    /// Каталог теста — полный путь без `..` (сравнения путей, `mklink`).
    fn test_dir(name: &str) -> PathBuf {
        std::path::absolute(crate::test_util::dir_in_target(name)).unwrap()
    }

    fn ace(sid: &str, mask: u32, flags: u8) -> Ace {
        Ace {
            kind: 0,
            flags,
            mask,
            sid: sid.into(),
        }
    }

    #[test]
    fn key_file_dacl_protected_owner_only() {
        let dir = crate::test_util::dir_in_target("vault-acl");
        let p = dir.join("k");
        std::fs::write(&p, "x").unwrap();
        restrict_to_owner(&p).unwrap();
        let s = dacl_sddl(&p);
        // защищённый (без наследуемых записей), только OW/SY/BA
        assert!(s.starts_with("D:P"), "{s}");
        assert!(!s.contains("ID;"), "унаследованные записи: {s}");
        for sid in ["WD", "BU", "AU"] {
            assert!(!s.contains(&format!(";;;{sid})")), "{sid} в {s}");
        }
        // владелец по-прежнему читает
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "x");
        assert_eq!(foreign_readers(&p).unwrap(), Vec::<String>::new());
    }

    /// Файл создаётся сразу с защищённым DACL (ревью финальной волны, M-1): пока дескриптор
    /// открыт и файл пуст, DACL уже `D:P` без унаследованных записей, а чужое открытие
    /// невозможно (`share mode = 0`); занятое имя — `AlreadyExists`.
    #[test]
    fn private_file_created_with_protected_dacl() {
        use std::io::Write;
        let dir = crate::test_util::dir_in_target("vault-acl-create");
        let p = dir.join("k.tmp");
        let mut f = create_private_file(&p).unwrap();
        let s = dacl_sddl(&p);
        assert!(s.starts_with("D:P") && !s.contains("ID;"), "{s}");
        assert!(foreign_readers(&p).unwrap().is_empty());
        assert!(
            std::fs::File::open(&p).is_err(),
            "чужое открытие при открытом дескрипторе"
        );
        f.write_all(b"key").unwrap();
        f.sync_all().unwrap();
        drop(f);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "key");
        assert_eq!(
            create_private_file(&p).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    /// M8.9 §5.2: каталог помощника обновления создаётся сразу с защищённым наследуемым DACL
    /// (SYSTEM, администраторы, владелец) — без прав родителя у него и у содержимого; создатель
    /// пишет и читает; занятое имя — `AlreadyExists`.
    #[test]
    fn private_dir_created_protected_and_inherited() {
        let dir = crate::test_util::dir_in_target("vault-acl-dir");
        let d = dir.join("bin");
        create_private_dir(&d).unwrap();
        let s = dacl_sddl(&d);
        assert!(s.starts_with("D:P") && !s.contains(";ID;"), "{s}");
        for sid in ["WD", "BU", "AU"] {
            assert!(!s.contains(&format!(";;;{sid})")), "{sid} в {s}");
        }
        std::fs::write(d.join("x.exe"), b"x").unwrap();
        let f = dacl_sddl(&d.join("x.exe"));
        assert!(!f.contains(";;;BU)") && !f.contains(";;;AU)"), "{f}");
        assert_eq!(std::fs::read(d.join("x.exe")).unwrap(), b"x");
        assert_eq!(
            create_private_dir(&d).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Владелец, который не процесс сервера, — чужой читатель (ключ из бэкапа под другим
    /// пользователем); доверенный владелец и `OWNER RIGHTS` при нём — нет (M-2).
    #[test]
    fn untrusted_owner_is_reported() {
        let me = "S-1-5-21-1-1001";
        let other = "S-1-5-21-1-1002";
        let r = |owner: &str, v: &[&str]| {
            untrusted_readers(owner, me, v.iter().map(|s| s.to_string()).collect())
        };
        assert!(r(me, &[SID_OWNER_RIGHTS, me, SID_SYSTEM, SID_ADMINS]).is_empty());
        assert!(
            r(SID_ADMINS, &[SID_OWNER_RIGHTS]).is_empty(),
            "владелец — администраторы"
        );
        assert_eq!(r(other, &[SID_OWNER_RIGHTS, SID_SYSTEM]), [other]);
        assert_eq!(
            r(other, &[other, SID_OWNER_RIGHTS]),
            [other],
            "без повторов"
        );
        assert_eq!(r(me, &["S-1-1-0", "S-1-1-0"]), ["S-1-1-0"]);
    }

    /// Разрешающие ACE с обратным вызовом (тип 9, SDDL `XA`) учитываются (M-2).
    #[test]
    fn callback_allow_ace_counted() {
        let dir = crate::test_util::dir_in_target("vault-acl-callback");
        let p = dir.join("k");
        std::fs::write(&p, "x").unwrap();
        set_dacl(
            &p,
            "D:P(A;;FA;;;OW)(XA;;FR;;;BU;(WIN://SYSAPPID Contains \"x\"))",
        )
        .unwrap();
        assert_eq!(foreign_readers(&p).unwrap(), ["S-1-5-32-545"]);
    }

    #[test]
    fn foreign_readers_found_in_dacl() {
        let dir = crate::test_util::dir_in_target("vault-acl-readers");
        let p = dir.join("k");
        std::fs::write(&p, "x").unwrap();
        // чтение «Все» и «Пользователи», запись только для наследников — не применяется
        set_dacl(
            &p,
            "D:P(A;;FA;;;OW)(A;;FR;;;WD)(A;;FR;;;BU)(A;OIIO;FA;;;AU)(A;;0x100000;;;IU)",
        )
        .unwrap();
        assert_eq!(foreign_readers(&p).unwrap(), ["S-1-1-0", "S-1-5-32-545"]);
        restrict_to_owner(&p).unwrap();
        assert!(foreign_readers(&p).unwrap().is_empty());
    }

    /// M8.10 §10.1: «Изменение» (`0x1301bf`) «Прошедшим проверку» на каталоге — чужая запись у
    /// него и у созданного в нём файла (запись наследуется); SYSTEM и администраторы — нет.
    #[test]
    fn foreign_writers_sees_modify() {
        let d = test_dir("vault-acl-writers");
        let au = "S-1-5-11";
        protect(
            &d,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;AU)",
            false,
        )
        .unwrap();
        assert_eq!(foreign_writers(&d).unwrap(), [au]);
        std::fs::write(d.join("f.txt"), b"x").unwrap();
        assert_eq!(foreign_writers(&d.join("f.txt")).unwrap(), [au]);
        // только чтение и запуск — не запись
        let ro = [
            ace(SID_SYSTEM, 0x1f01ff, 0x3),
            ace("S-1-5-32-545", 0x1200a9, 0x3),
        ];
        assert!(untrusted_writers(SID_ADMINS, &ro).is_empty());
        // каждый бит маски записи — запись
        for bit in (0..32).map(|i| 1u32 << i).filter(|b| WRITE_MASK & b != 0) {
            assert_eq!(
                untrusted_writers(SID_ADMINS, &[ace(au, bit, 0)]),
                [au],
                "{bit:#x}"
            );
        }
        // запрещающая запись не даёт права
        let deny = Ace {
            kind: 1,
            ..ace(au, 0x1f01ff, 0)
        };
        assert!(untrusted_writers(SID_ADMINS, &[deny]).is_empty());
        // NULL DACL у объекта не бывает от этого модуля: SDDL без DACL — отказ
        assert!(protect(&d, "O:BA", false).is_err());
        assert_eq!(foreign_writers(&d).unwrap(), [au], "DACL не тронут");
    }

    /// M8.10 §10.1: `CREATOR OWNER`/`CREATOR GROUP` с `INHERIT_ONLY` — шаблоны наследования, не
    /// чужие; без `INHERIT_ONLY` — чужие. `OWNER RIGHTS` — владелец: доверенный — нет в ответе,
    /// недоверенный — его SID. У предков (без `INHERIT_ONLY`, маска предков) записи только для
    /// наследников не учитываются, а «Изменение» на самом предке — да (`DELETE`).
    #[test]
    fn creator_owner_inherit_only_not_foreign() {
        let user = "S-1-5-21-1-1001";
        let io = INHERIT_ONLY | 0x3;
        assert!(untrusted_writers(SID_ADMINS, &[ace(SID_CREATOR_OWNER, 0x1f01ff, io)]).is_empty());
        assert!(
            untrusted_writers(SID_ADMINS, &[ace(SID_CREATOR_GROUP, 0x1000_0000, io)]).is_empty()
        );
        assert_eq!(
            untrusted_writers(SID_ADMINS, &[ace(SID_CREATOR_OWNER, 0x1f01ff, 0x3)]),
            [SID_CREATOR_OWNER]
        );
        // OWNER RIGHTS
        let ow = [ace(SID_OWNER_RIGHTS, 0x1f01ff, 0)];
        assert!(untrusted_writers(SID_ADMINS, &ow).is_empty());
        assert!(untrusted_writers(SID_TRUSTED_INSTALLER, &ow).is_empty());
        assert_eq!(untrusted_writers(user, &ow), [user]);
        // учётная запись процесса доверена только по запросу
        assert_eq!(
            untrusted(
                user,
                &[ace(user, 0x1f01ff, 0)],
                WRITE_MASK,
                true,
                Some(user)
            ),
            Vec::<String>::new()
        );
        // записи INHERIT_ONLY на каталоге — права будущих потомков: чужие
        let au_io = [ace("S-1-5-11", 0x1301bf, io)];
        assert_eq!(untrusted_writers(SID_ADMINS, &au_io), ["S-1-5-11"]);
        // предок: INHERIT_ONLY не применяется к нему самому; AD (0x4) — не маска предков
        assert!(untrusted(SID_ADMINS, &au_io, ANCESTOR_MASK, false, None).is_empty());
        let ad = [ace("S-1-5-11", 0x4, 0)];
        assert!(untrusted(SID_ADMINS, &ad, ANCESTOR_MASK, false, None).is_empty());
        let m = [ace("S-1-5-11", 0x1301bf, 0)];
        assert_eq!(
            untrusted(SID_ADMINS, &m, ANCESTOR_MASK, false, None),
            ["S-1-5-11"]
        );
    }

    /// Рецензия M8.10 T4, Important 2: новый каталог в корне системного тома по умолчанию
    /// наследует «Изменение» для AU (`OICIIO` — `SDGXGWGR`), а `CREATOR OWNER`, запись только
    /// для файлов (`OI`) и AD у самого корня — не чужая запись подкаталога.
    #[test]
    fn inherited_by_subdir_like_system_volume_root() {
        let ci = CONTAINER_INHERIT | 0x1;
        let root = [
            ace(SID_ADMINS, 0x1f01ff, ci),
            ace(SID_SYSTEM, 0x1f01ff, ci),
            ace("S-1-5-32-545", 0x1200a9, ci),
            ace(SID_CREATOR_OWNER, 0x1000_0000, ci | INHERIT_ONLY),
            ace("S-1-5-11", 0x4, 0),
            ace("S-1-5-11", 0xe001_0000, ci | INHERIT_ONLY),
        ];
        assert_eq!(
            inherited_by_subdir(&root, ANCESTOR_MASK, None),
            ["S-1-5-11"]
        );
        let files_only = [ace("S-1-5-11", 0x1301bf, 0x1 | INHERIT_ONLY)];
        assert!(inherited_by_subdir(&files_only, ANCESTOR_MASK, None).is_empty());
        let me = "S-1-5-21-1-1001";
        assert!(inherited_by_subdir(&[ace(me, 0x1f01ff, ci)], ANCESTOR_MASK, Some(me)).is_empty());
    }

    /// M8.10 §10.1: унаследованная запись пользователя на корне — чужая: каталог, созданный в
    /// родителе с «Изменением» для «Пользователей», получает её с флагом `INHERITED`.
    #[test]
    fn inherited_user_ace_on_root_is_foreign() {
        let d = test_dir("vault-acl-inherited");
        protect(
            &d,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)",
            false,
        )
        .unwrap();
        let root = d.join("root");
        std::fs::create_dir(&root).unwrap();
        let s = security(&root).unwrap();
        let bu = s
            .dacl
            .as_ref()
            .unwrap()
            .iter()
            .find(|a| a.sid == "S-1-5-32-545")
            .cloned()
            .expect("запись BU унаследована");
        assert!(bu.flags & INHERITED != 0, "{bu:?}");
        assert!(!s.protected);
        assert_eq!(foreign_writers(&root).unwrap(), ["S-1-5-32-545"]);
    }

    /// M8.10 §10.1 п. 4: явные записи потомка снимаются — остаются только унаследованные, DACL
    /// незащищённый; SDDL «было → стало» читается.
    #[test]
    fn reset_keeps_only_inherited() {
        let d = test_dir("vault-acl-reset");
        protect(
            &d,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)",
            false,
        )
        .unwrap();
        let f = d.join("f.txt");
        std::fs::write(&f, b"x").unwrap();
        protect(&f, "D:P(A;;FA;;;OW)(A;;FR;;;WD)", false).unwrap();
        assert!(security(&f).unwrap().protected);
        reset_to_inherited(&f).unwrap();
        let s = security(&f).unwrap();
        assert!(!s.protected, "{s:?}");
        let aces = s.dacl.unwrap();
        assert!(
            !aces.is_empty() && aces.iter().all(|a| a.flags & INHERITED != 0),
            "{aces:?}"
        );
        assert!(!aces.iter().any(|a| a.sid == SID_EVERYONE), "{aces:?}");
        assert!(sddl(&f).unwrap().starts_with("O:"));
        assert_eq!(std::fs::read(&f).unwrap(), b"x");
    }

    /// Служебные запросы: SDDL разбирается в записи; имя учётной записи; ФС теста хранит права;
    /// каталог не ссылка; у нового файла одно имя, у жёсткой ссылки — два, оба полными путями.
    #[test]
    fn helpers_answer() {
        let want = sddl_security(INSTALL_DIR_SDDL).unwrap();
        assert!(want.protected && want.owner.is_empty());
        let aces = want.dacl.unwrap();
        assert_eq!(aces.len(), 3);
        assert_eq!(
            aces[2],
            Ace {
                kind: 0,
                flags: 0x3,
                mask: 0x1200a9,
                sid: "S-1-5-32-545".into()
            }
        );
        assert!(account_name(SID_SYSTEM).contains('\\'));
        assert_eq!(
            account_name("S-1-5-21-1-2-3-999999"),
            "S-1-5-21-1-2-3-999999"
        );
        let d = test_dir("vault-acl-helpers");
        assert!(persistent_acls(&d).unwrap());
        assert!(!reparse_point(&d).unwrap());
        let a = d.join("a");
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(link_count(&a).unwrap(), 1);
        std::fs::hard_link(&a, d.join("b")).unwrap();
        assert_eq!(link_count(&a).unwrap(), 2);
        let fin = final_path(&d).unwrap();
        let mut names: Vec<String> = link_names(&a)
            .unwrap()
            .iter()
            .map(|p| p.to_string_lossy().to_lowercase())
            .collect();
        names.sort();
        let base = fin.to_string_lossy().to_lowercase();
        assert_eq!(names, [format!(r"{base}\a"), format!(r"{base}\b")]);
        assert!(profiles_dir().is_absolute());
        assert!(trusted_owner(SID_TRUSTED_INSTALLER) && !trusted_owner(SID_EVERYONE));
        assert!(process_is_owner_or_trusted(process_sid().unwrap()));
        assert_eq!(
            owner_sid(&a).unwrap(),
            security(&a).unwrap().owner,
            "владелец файла"
        );
    }
}
