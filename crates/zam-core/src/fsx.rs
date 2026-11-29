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

#[cfg(test)]
mod durable_tests {
    use super::*;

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
