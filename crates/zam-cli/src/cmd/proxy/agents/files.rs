//! Ввод-вывод `zam proxy enable|disable`: блокировка `agents.lock`, чтение файлов настроек
//! агентов, их запись и копия до первого включения.
//!
//! - Запись файла настроек и копия — общие с `zam init` ([`crate::cmd::init::kimi::replace`],
//!   [`crate::cmd::init::kimi::write_copy`]) **[решение контроллера M9.1]**: временный файл рядом
//!   с правами прежнего с самого создания, ссылка на файл — в её цель, замена (3 попытки через
//!   50 мс: агент мог держать файл открытым), не вышло — запись поверх.
//! - Копия — `<файл>.zam-proxy.bak` ([`BACKUP_SUFFIX`]), а не `.bak-zam` `zam init`: та
//!   переписывается каждой правкой хуков Kimi и не хранит состояние до включения **[решение
//!   исполнителя M9.1]**.
//!
//! Отдельный модуль — рецензия задачи 9, M9 **[решение контроллера M9.1]**.
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::super::paths::{ProxyPaths, try_lock_file};
use crate::client::CliError;

/// Окончание имени копии файла настроек до первого включения.
pub const BACKUP_SUFFIX: &str = ".zam-proxy.bak";
/// Предел читаемого файла настроек агента, байт.
const SETTINGS_MAX: u64 = 4 * 1024 * 1024;
/// Срок ожидания блокировки `agents.lock`.
pub const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Шаг ожидания блокировки.
const LOCK_POLL: Duration = Duration::from_millis(50);

/// Блокировка `agents.lock` (ожидание до [`LOCK_WAIT`]): держится, пока жив файл.
pub fn lock(p: &ProxyPaths) -> Result<File, CliError> {
    match lock_within(p, LOCK_WAIT) {
        Ok(Some(f)) => Ok(f),
        Ok(None) => Err(CliError::config(format!(
            "{} занят другой командой zam proxy enable|disable — повторите позже",
            p.agents_lock().display()
        ))),
        Err(e) => Err(CliError::config(format!(
            "{}: {e}",
            p.agents_lock().display()
        ))),
    }
}

/// Блокировка `agents.lock` с ожиданием до `wait`: занята дольше — `Ok(None)`; файл не
/// открывается — ошибка. Короткое ожидание — у хука, который правит `config.toml` Kimi Code
/// (решение контроллера M9.1, `hook::agent_timeout`).
pub fn lock_within(p: &ProxyPaths, wait: Duration) -> std::io::Result<Option<File>> {
    let path = p.agents_lock();
    let until = Instant::now() + wait;
    loop {
        match try_lock_file(&path)? {
            Some(f) => return Ok(Some(f)),
            None if Instant::now() < until => std::thread::sleep(LOCK_POLL.min(wait)),
            None => return Ok(None),
        }
    }
}

/// Файл настроек `path`: нет — `None`; больше [`SETTINGS_MAX`] или не читается — ошибка.
pub fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut bytes = Vec::new();
    f.take(SETTINGS_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > SETTINGS_MAX {
        return Err(format!(
            "{}: больше {} МиБ",
            path.display(),
            SETTINGS_MAX / 1024 / 1024
        ));
    }
    Ok(Some(bytes))
}

/// Текст файла настроек `path` (UTF-8; BOM и переводы строк — как в файле): нет — `None`.
pub fn read_text(path: &Path) -> Result<Option<String>, String> {
    read_bytes(path)?
        .map(|b| String::from_utf8(b).map_err(|_| format!("{}: не UTF-8", path.display())))
        .transpose()
}

/// Путь копии файла настроек до первого включения: `<файл>.zam-proxy.bak`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(BACKUP_SUFFIX);
    PathBuf::from(s)
}

/// Записать файл настроек `path` байтами `bytes` (см. модуль).
pub fn write_settings(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::cmd::init::kimi::replace(path, bytes)
}

/// Копия прежнего файла `path` (байты `old`) в [`backup_path`] с правами файла (см. модуль).
pub fn write_backup(path: &Path, old: &[u8]) -> std::io::Result<PathBuf> {
    let bak = backup_path(path);
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file());
    crate::cmd::init::kimi::write_copy(&bak, old, meta.as_ref())?;
    Ok(bak)
}
