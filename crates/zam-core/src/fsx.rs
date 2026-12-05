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
/// создания** — до записи содержимого (M8.9, волна правок стыков, W3): копия и временный файл
/// `config.toml` Kimi с `api_key` (0600) не бывают читаемыми всем ни мгновения. Unix —
/// `OpenOptionsExt::mode` при создании (umask только убирает биты), затем права `like` точно
/// (`fchmod` открытого файла: биты, убранные umask, — как у исходного); Windows — как принято в
/// проекте: доступ наследуется от каталога, атрибут «только чтение» `like` ставится открытому
/// файлу (запись идёт через уже открытый дескриптор). `like` нет (исходного файла нет) — права по
/// умолчанию. Сбой установки прав — файл убирается, ошибка.
pub fn create_new_like(
    path: &Path,
    like: Option<&std::fs::Metadata>,
) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(m) = like {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(m.permissions().mode() & 0o7777);
    }
    let f = o.open(path)?;
    if let Some(m) = like
        && let Err(e) = f.set_permissions(m.permissions())
    {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e);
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
    use std::io::Write;
    let mut f = create_new_like(path, like)?;
    let res = f.write_all(bytes);
    drop(f);
    if res.is_err() {
        let _ = std::fs::remove_file(path);
    }
    res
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
