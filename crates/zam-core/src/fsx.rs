//! Файловые операции, общие для сервера и клиента.
use std::path::Path;
use std::time::Duration;

/// Суммарное ожидание повторов [`rename_retry`].
pub const RENAME_RETRY_TOTAL: Duration = Duration::from_secs(10);

/// `rename` с повтором на Windows: антивирус и индексатор ненадолго держат только что
/// записанные файлы (`ERROR_ACCESS_DENIED` 5, `ERROR_SHARING_VIOLATION` 32). Паузы растут
/// вдвое от 50 мс, пока сумма не превысит [`RENAME_RETRY_TOTAL`]; перед каждой паузой —
/// `on_retry(попытка, код ошибки, пауза)` (журнал вызывающего). На других ОС — одна попытка.
pub fn rename_retry(
    from: &Path,
    to: &Path,
    mut on_retry: impl FnMut(u32, i32, Duration),
) -> std::io::Result<()> {
    let (mut attempt, mut pause, mut waited) = (1u32, Duration::from_millis(50), Duration::ZERO);
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if cfg!(windows)
                    && matches!(e.raw_os_error(), Some(5 | 32))
                    && waited + pause <= RENAME_RETRY_TOTAL =>
            {
                on_retry(attempt, e.raw_os_error().unwrap_or_default(), pause);
                std::thread::sleep(pause);
                waited += pause;
                pause *= 2;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// `fsync` каталога: имена новых и переименованных в нём файлов переживают сбой питания (Linux:
/// `fsync` файла не фиксирует запись каталога о нём). На Windows каталог так не
/// синхронизируется — NTFS журналирует метаданные сама; функция ничего не делает.
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// `create_dir_all`, после которого запись о каждом **созданном** каталоге синхронизирована в
/// родителе ([`sync_dir`]): каталог, в который затем переименовывается долговечный файл, тоже
/// переживает сбой питания. Существующие каталоги не трогаются.
pub fn create_dir_all_synced(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_dir_all_synced(parent)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => {}
        // параллельный создатель успел раньше — он и синхронизирует
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }
    match dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => sync_dir(parent),
        None => Ok(()),
    }
}

/// Только новый файл `path` (`create_new`: уже есть файл или ссылка, в том числе висячая, —
/// `AlreadyExists`, по подложенной ссылке не пишется) с правами файла `like` **с самого
/// создания** — до записи содержимого (M8.9, волна правок стыков, W3): временный файл
/// `config.toml` Kimi с `api_key` (0600) не бывает читаемым всем ни мгновения. Файл заменит
/// `like` переименованием — права переносятся целиком. Unix — `OpenOptionsExt::mode` при создании
/// (umask только убирает биты), затем права `like` точно (`fchmod` открытого файла: биты,
/// убранные umask, — как у исходного); сбой — файл убирается, ошибка. Windows — как принято в
/// проекте: доступ наследуется от каталога, атрибут «только чтение» `like` ставится открытому
/// файлу (запись идёт через уже открытый дескриптор); сбой не мешает записи, как до волны
/// (M8.9, доправка волны стыков, m8). `like` нет (исходного файла нет) — права по умолчанию.
pub fn create_new_like(
    path: &Path,
    like: Option<&std::fs::Metadata>,
) -> std::io::Result<std::fs::File> {
    create_with(path, like, false)
}

/// Как [`create_new_like`], но для копии прежнего текста (`config.toml.bak-zam`, копии
/// автоподъёма): на Unix права те же (0600 остаётся 0600), на Windows атрибут «только чтение»
/// не переносится — иначе следующая копия не заменит эту переименованием (M8.9, доправка волны
/// стыков, m8).
pub fn create_copy_like(
    path: &Path,
    like: Option<&std::fs::Metadata>,
) -> std::io::Result<std::fs::File> {
    create_with(path, like, true)
}

fn create_with(
    path: &Path,
    like: Option<&std::fs::Metadata>,
    copy: bool,
) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(m) = like {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(m.permissions().mode() & 0o7777);
    }
    let f = o.open(path)?;
    // Unix: копия и замена — с одинаковыми правами, сбой прав — ошибка
    #[cfg(unix)]
    if let Some(m) = like
        && let Err(e) = f.set_permissions(m.permissions())
    {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    #[cfg(unix)]
    let _ = copy;
    #[cfg(not(unix))]
    if let Some(m) = like
        && !copy
    {
        let _ = f.set_permissions(m.permissions());
    }
    Ok(f)
}

/// Только новый файл `path` с содержимым `bytes` и правами файла `like` с создания
/// ([`create_new_like`]); сбой записи — файл убран.
pub fn write_new_like(
    path: &Path,
    bytes: &[u8],
    like: Option<&std::fs::Metadata>,
) -> std::io::Result<()> {
    write_with(create_new_like(path, like)?, path, bytes)
}

/// Только новый файл-копия `path` с содержимым `bytes` и правами файла `like`
/// ([`create_copy_like`]); сбой записи — файл убран.
pub fn write_copy_like(
    path: &Path,
    bytes: &[u8],
    like: Option<&std::fs::Metadata>,
) -> std::io::Result<()> {
    write_with(create_copy_like(path, like)?, path, bytes)
}

/// Замена `target` новым файлом `tmp` переименованием. Unix заменяет так и файл «только для
/// чтения» (rename проверяет права каталога, а не цели). Windows такую цель не заменяет: атрибут
/// снимается на время замены и возвращается при сбое; новый файл, созданный с правами прежнего
/// ([`create_new_like`]), несёт атрибут сам. `zam init` с согласием пишет такой файл на всех ОС
/// одинаково — совет хука «файл только для чтения — `zam init`» на Windows не тупик (M8.9,
/// доправка волны стыков, m8, **[решение исполнителя M8.9]**).
pub fn rename_over(tmp: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if let Ok(m) = std::fs::metadata(target)
        && m.is_file()
        && m.permissions().readonly()
    {
        let mut perm = m.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(target, perm.clone())?;
        let r = std::fs::rename(tmp, target);
        if r.is_err() {
            perm.set_readonly(true);
            let _ = std::fs::set_permissions(target, perm);
        }
        return r;
    }
    std::fs::rename(tmp, target)
}

/// Небольшой текстовый файл (M8.10 §11, M8: одна функция клиента вместо двух копий): обычный
/// файл не больше `max` байт в UTF-8; нет файла, не файл (каталог, канал — не открывается),
/// больше `max` (и по размеру до чтения, и по прочитанному — файл мог вырасти **[решение
/// исполнителя M8.10]**) или не UTF-8 — `None`.
pub fn read_small_text(path: &Path, max: u64) -> Option<String> {
    use std::io::Read;
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > max {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(m.len()).ok()?);
    std::fs::File::open(path)
        .ok()?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn write_with(mut f: std::fs::File, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let res = f.write_all(bytes);
    drop(f);
    if res.is_err() {
        let _ = std::fs::remove_file(path);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §11 (M8): небольшой текстовый файл — не больше `max` байт и UTF-8; больше, не
    /// UTF-8, каталог или нет файла — `None`.
    #[test]
    fn read_small_text_limits() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-core-fsx-small");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let f = base.join("a.txt");
        std::fs::write(&f, "строка\n").unwrap();
        let len = std::fs::metadata(&f).unwrap().len();
        assert_eq!(read_small_text(&f, len).as_deref(), Some("строка\n"));
        assert_eq!(read_small_text(&f, len - 1), None, "больше предела");
        assert_eq!(read_small_text(&f, 0), None);
        let empty = base.join("empty");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(read_small_text(&empty, 0).as_deref(), Some(""));
        let bin = base.join("bin");
        std::fs::write(&bin, [b'a', 0xff, 0xfe]).unwrap();
        assert_eq!(read_small_text(&bin, 1024), None, "не UTF-8");
        assert_eq!(read_small_text(&base, u64::MAX), None, "каталог");
        assert_eq!(read_small_text(&base.join("нет"), 1024), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod durable_tests {
    use super::*;

    /// W3: новый файл — только новым (`AlreadyExists` на занятом имени), права исходного — с
    /// создания (Unix 0600 → 0600 при umask 022), без исходного — по умолчанию.
    #[test]
    fn create_new_like_keeps_mode_and_refuses_existing() {
        use std::io::Write;
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-core-fsx-like");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("config.toml");
        std::fs::write(&src, "api_key = 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let meta = std::fs::metadata(&src).unwrap();
        let copy = base.join("config.toml.bak");
        let mut f = create_new_like(&copy, Some(&meta)).unwrap();
        f.write_all(b"api_key = 1\n").unwrap();
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(
            create_new_like(&copy, Some(&meta)).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert!(create_new_like(&base.join("plain"), None).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// m8: копия не получает «только чтение» на Windows (Unix — права те же), сбоя нет; замена
    /// файла «только для чтения» ([`rename_over`]) проходит на всех ОС, у нового файла — права
    /// прежнего; вторая копия заменяет первую.
    #[test]
    fn copy_without_readonly_and_rename_over_readonly() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-core-fsx-readonly");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("config.toml");
        std::fs::write(&src, "a = 1").unwrap();
        let mut perm = std::fs::metadata(&src).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&src, perm).unwrap();
        let meta = std::fs::metadata(&src).unwrap();
        let ro = |p: &Path| std::fs::metadata(p).unwrap().permissions().readonly();
        let (bak, t1, t2) = (base.join("bak"), base.join("c1"), base.join("c2"));
        write_copy_like(&t1, b"a = 1", Some(&meta)).unwrap();
        assert_eq!(
            ro(&t1),
            cfg!(unix),
            "копия: Unix — права те же, Windows — без атрибута"
        );
        std::fs::rename(&t1, &bak).unwrap();
        write_copy_like(&t2, b"a = 1", Some(&meta)).unwrap();
        rename_over(&t2, &bak).unwrap();
        let tmp = base.join("tmp");
        write_new_like(&tmp, b"a = 2", Some(&meta)).unwrap();
        assert!(ro(&tmp), "временный файл — с правами прежнего");
        rename_over(&tmp, &src).unwrap();
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "a = 2");
        assert!(ro(&src), "заменённый файл — снова только для чтения");
        for p in [&src, &bak] {
            let mut perm = std::fs::metadata(p).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            std::fs::set_permissions(p, perm).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn create_dir_all_synced_nested_and_idempotent() {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-core-fsx-synced");
        let _ = std::fs::remove_dir_all(&base);
        let deep = base.join("a").join("b").join("c");
        create_dir_all_synced(&deep).unwrap();
        assert!(deep.is_dir());
        create_dir_all_synced(&deep).unwrap();
        sync_dir(&deep).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
