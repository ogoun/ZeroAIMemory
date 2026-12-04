//! Состояние самообновления `zam` в `~/.zeroaimemory/` (M8.9 §6.2 пп. 4, 7; §6.3).
//!
//! - `update.json` — итог последнего обновления [`UpdateRecord`] `{from, to, at, ok, error,
//!   reported}` ([`read`], [`write`]). `reported` — человеку итог уже показан: у запуска человеком
//!   — сразу `true` (итог он видел сам), у фонового запуска хука — `false`, пока хук
//!   `session-start` не покажет строку (§6.3).
//! - `update.lock` — замок одного обновления на домашний каталог ([`try_lock`]): `File::try_lock`,
//!   блокировку держит ОС до закрытия файла или конца процесса, содержимое файла не читается
//!   (как `code-sync.lock` карты кода и `apply.lock` помощника сервера).
//! - `update-attempt.json` — отметка последней попытки фонового обновления `{version, at}`
//!   ([`attempt_due`]): не чаще раза в час на одну версию сервера.
//!
//! `home` у всех функций — домашний каталог пользователя (`crate::cmd::home_dir`,
//! `hook::Env::home`), файлы — в его `.zeroaimemory/`, рядом с `config.toml`. Запись атомарная:
//! временный файл в том же каталоге и `rename` ([`crate::cmd::hook::cache::write_atomic`]; на
//! unix — права `0600`).
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cmd::hook::cache::write_atomic;

/// Итог последнего обновления.
const RECORD_FILE: &str = "update.json";
/// Замок обновления.
const LOCK_FILE: &str = "update.lock";
/// Отметка последней попытки фонового обновления.
const ATTEMPT_FILE: &str = "update-attempt.json";
/// Отметка последней строки «платформа без выпусков» в `hooks.log`.
const UNRELEASED_FILE: &str = "update-unreleased.json";

/// Наименьший промежуток между попытками фонового обновления на одну версию, с (§6.3).
pub const ATTEMPT_INTERVAL_SECS: u64 = 3600;
/// Наименьший промежуток между строками «платформа без выпусков» в `hooks.log`, с.
pub const UNRELEASED_NOTE_SECS: u64 = 24 * 3600;

/// Предел читаемых файлов состояния, байт (в них — десятки байт).
const READ_MAX: u64 = 64 * 1024;

/// Итог последнего обновления (`update.json`, §6.2 п. 7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRecord {
    /// Версия до обновления (своя).
    pub from: String,
    /// Версия после обновления; при отказе — версия сервера, до которой обновлялись.
    pub to: String,
    /// Время итога, RFC 3339 UTC (`2026-12-04T12:31:00Z`).
    pub at: String,
    pub ok: bool,
    /// Причина отказа простыми словами (`None` при успехе); класс для строки человеку —
    /// [`super::error_class`].
    #[serde(default)]
    pub error: Option<String>,
    /// Человеку итог уже показан.
    #[serde(default)]
    pub reported: bool,
}

/// Каталог состояния клиента `~/.zeroaimemory`.
pub fn dir(home: &Path) -> PathBuf {
    home.join(".zeroaimemory")
}

/// Путь `update.json`.
pub fn record_path(home: &Path) -> PathBuf {
    dir(home).join(RECORD_FILE)
}

/// Путь замка `update.lock`.
pub fn lock_path(home: &Path) -> PathBuf {
    dir(home).join(LOCK_FILE)
}

/// Небольшой текстовый файл; нет, больше [`READ_MAX`] или не UTF-8 — `None`.
fn read_small(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > READ_MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// `update.json`; нет файла или он не разбирается — `None`.
pub fn read(home: &Path) -> Option<UpdateRecord> {
    serde_json::from_str(&read_small(&record_path(home))?).ok()
}

/// Записать `update.json` атомарно (каталог создаётся).
pub fn write(home: &Path, rec: &UpdateRecord) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(rec).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_atomic(&record_path(home), &bytes)
}

/// Замок обновления `~/.zeroaimemory/update.lock`: свободен — `Ok(Some)`, открытый файл (замок
/// держится, пока он открыт); занят другим процессом — `Ok(None)`; не открывается — `Err`
/// (`zam update` сообщает её человеку, а не «обновление уже идёт»; хук автообновления — строкой
/// в `hooks.log`).
pub fn try_lock(home: &Path) -> std::io::Result<Option<File>> {
    let d = dir(home);
    std::fs::create_dir_all(&d)?;
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(lock_path(home))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Отметка последней попытки фонового обновления.
#[derive(Debug, Serialize, Deserialize)]
struct Attempt {
    /// Версия сервера, до которой обновлялись.
    version: String,
    /// Секунды Unix.
    at: u64,
}

/// Отметка последней строки «платформа без выпусков» ([`unreleased_note_due`]).
#[derive(Debug, Serialize, Deserialize)]
struct Note {
    /// Секунды Unix.
    at: u64,
}

/// Одна и та же версия: равны разобранные (`zam_core::version::parse`), не разбираются — строки.
fn same_version(a: &str, b: &str) -> bool {
    match (zam_core::version::parse(a), zam_core::version::parse(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Пора ли фоновое обновление до версии `target` в момент `now` (секунды Unix): прошлой попытки
/// на эту версию не было, она была не меньше [`ATTEMPT_INTERVAL_SECS`] назад или в «будущем»
/// (часы переведены назад). Пора — отметка `update-attempt.json` `{version, at: now}`
/// записывается сразу (проверка и отметка — один вызов), и ответ `Ok(true)`; не пора —
/// `Ok(false)`; отметку не записать — `Err` (ревью T6: вызывающий пишет её в `hooks.log`, а не
/// молчит): без отметки частота не ограничена, а каталог, куда её не записать, не примет и
/// `update.json` — обновление не запускается.
///
/// Чтение и запись — не атомарная пара: два процесса разом могут оба увидеть «пора». Вызывать
/// под замком [`try_lock`] (так делает хук, `super::auto`), тогда второй ждущий увидит отметку
/// первого.
pub fn attempt_due(home: &Path, target: &str, now: u64) -> std::io::Result<bool> {
    let path = dir(home).join(ATTEMPT_FILE);
    let last = read_small(&path).and_then(|t| serde_json::from_str::<Attempt>(&t).ok());
    let due = match last {
        Some(a) if same_version(&a.version, target) => {
            now < a.at || now - a.at >= ATTEMPT_INTERVAL_SECS
        }
        _ => true,
    };
    if !due {
        return Ok(false);
    }
    let mark = Attempt {
        version: target.to_string(),
        at: now,
    };
    let bytes = serde_json::to_vec(&mark).map_err(std::io::Error::other)?;
    write_atomic(&path, &bytes)?;
    Ok(true)
}

/// Пора ли строка «платформа без выпусков» в `hooks.log` в момент `now` (секунды Unix): прошлой
/// не было, она была не меньше [`UNRELEASED_NOTE_SECS`] назад или в «будущем». Пора — отметка
/// `update-unreleased.json` `{at: now}` записывается сразу (как [`attempt_due`]); отметку не
/// записать — `Err`.
pub fn unreleased_note_due(home: &Path, now: u64) -> std::io::Result<bool> {
    let path = dir(home).join(UNRELEASED_FILE);
    let last = read_small(&path).and_then(|t| serde_json::from_str::<Note>(&t).ok());
    if last.is_some_and(|n| now >= n.at && now - n.at < UNRELEASED_NOTE_SECS) {
        return Ok(false);
    }
    let bytes = serde_json::to_vec(&Note { at: now }).map_err(std::io::Error::other)?;
    write_atomic(&path, &bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-update-state")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// `update.json`: запись и чтение; нет файла или мусор — `None`; поля — все шесть.
    #[test]
    fn record_round_trip() {
        let home = tmp("record");
        assert_eq!(read(&home), None);
        let rec = UpdateRecord {
            from: "0.0.32-m8.8.3".into(),
            to: "0.0.33-m8.9".into(),
            at: "2026-12-04T12:31:00Z".into(),
            ok: false,
            error: Some("сервер не сообщил контрольную сумму".into()),
            reported: false,
        };
        write(&home, &rec).unwrap();
        assert_eq!(read(&home), Some(rec.clone()));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(record_path(&home)).unwrap()).unwrap();
        for k in ["from", "to", "at", "ok", "error", "reported"] {
            assert!(v.get(k).is_some(), "{k}: {v}");
        }
        let ok = UpdateRecord {
            ok: true,
            error: None,
            reported: true,
            ..rec
        };
        write(&home, &ok).unwrap();
        assert_eq!(read(&home), Some(ok));
        std::fs::write(record_path(&home), "{not json").unwrap();
        assert_eq!(read(&home), None);
        // во временных файлах ничего не осталось
        let left: Vec<_> = std::fs::read_dir(dir(&home))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Замок: второй захват при открытом первом — `None`; после закрытия — снова свободен.
    #[test]
    fn lock_is_exclusive() {
        let home = tmp("lock");
        let first = try_lock(&home).unwrap().expect("свободен");
        assert!(matches!(try_lock(&home), Ok(None)), "занят");
        drop(first);
        assert!(try_lock(&home).unwrap().is_some(), "освобождён");
        // не открывается (на месте замка — каталог) — ошибка, а не «занят»
        let bad = tmp("lock-dir");
        std::fs::create_dir_all(lock_path(&bad)).unwrap();
        assert!(try_lock(&bad).is_err());
    }

    /// Попытка фонового обновления: не чаще раза в час на версию; другая версия — сразу; часы
    /// назад — пора; отметка — тем же вызовом; отметку не записать — ошибка (ревью T6: её видно
    /// в `hooks.log`), а не молчаливое «не пора».
    #[test]
    fn attempt_due_once_an_hour_per_version() {
        let home = tmp("attempt");
        let t0 = 1_800_000_000;
        let due = |target: &str, now: u64| attempt_due(&home, target, now).unwrap();
        assert!(due("0.0.34", t0), "первая попытка");
        assert!(!due("0.0.34", t0), "сразу второй раз — нет");
        assert!(!due("v0.0.34", t0 + 3599), "та же версия, час не прошёл");
        assert!(due("0.0.35", t0 + 10), "другая версия — сразу");
        assert!(!due("0.0.35", t0 + 20));
        assert!(due("0.0.35", t0 + 10 + ATTEMPT_INTERVAL_SECS));
        assert!(due("0.0.35", t0), "часы назад — пора");
        // отметку не записать (на месте каталога — файл) — ошибка
        let blocked = tmp("attempt-blocked");
        std::fs::write(dir(&blocked), b"file").unwrap();
        assert!(attempt_due(&blocked, "0.0.34", t0).is_err());
        // на месте отметки — каталог: прочитать нечего (пора), записать нельзя — ошибка
        let dirmark = tmp("attempt-dir");
        std::fs::create_dir_all(dir(&dirmark).join(ATTEMPT_FILE)).unwrap();
        assert!(attempt_due(&dirmark, "0.0.34", t0).is_err());
    }
}
