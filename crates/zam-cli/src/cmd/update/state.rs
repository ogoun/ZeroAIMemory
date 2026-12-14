//! Состояние самообновления `zam` в `~/.zeroaimemory/` (M8.9 §6.2 пп. 4, 7; §6.3).
//!
//! - `update.json` — итог последнего обновления [`UpdateRecord`] `{from, to, at, ok, error,
//!   reported, class, shown, shown_at}` ([`read`], [`write()`]). `reported` — человеку итог уже
//!   показан: у запуска человеком — сразу `true` (итог он видел сам), у фонового запуска хука —
//!   `false`, пока хук `session-start` не покажет строку (§6.3). M8.10 §11: `class` — класс
//!   причины отказа, пишется при записи итога (D48); `shown` — сколько раз строку показал хук
//!   (не больше трёх, если отметка «показан» не ставится, D54); `shown_at` — время показа строки
//!   об отказе: следующий отказ той же причины переносит его, и строка повторяется не чаще раза
//!   в сутки (D53).
//! - `update.lock` — замок одного обновления на домашний каталог ([`try_lock`], с ожиданием —
//!   [`lock_within`]): `File::try_lock`, блокировку держит ОС до закрытия файла или конца
//!   процесса, содержимое файла не читается (как `code-sync.lock` карты кода и `apply.lock`
//!   помощника сервера).
//! - `update-attempt.json` — отметки попыток фонового обновления по версиям `{"attempts":
//!   {"<версия>": <время>}}`, [`ATTEMPTS_KEPT`] последних ([`attempt_due`], M8.10 §11, D52): не
//!   чаще раза в час на одну версию сервера и два сервера разных версий не сбрасывают отметки
//!   друг друга; прежняя форма `{version, at}` читается. Фон, не дождавшийся замка, снимает
//!   отметку своей версии ([`forget_attempt`], D60).
//!
//! `home` у всех функций — домашний каталог пользователя (`crate::cmd::home_dir`,
//! `hook::Env::home`), файлы — в его `.zeroaimemory/`, рядом с `config.toml`. Запись атомарная:
//! временный файл в том же каталоге и `rename` ([`crate::cmd::hook::cache::write_atomic`]; на
//! unix — права `0600`).
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zam_core::fsx::read_small_text;

use super::{ErrorClass, Failure};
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
/// Отметок попыток по версиям в `update-attempt.json` (M8.10 §11, D52): больше — забываются
/// старейшие.
pub const ATTEMPTS_KEPT: usize = 4;
/// Шаг повтора захвата замка в [`lock_within`].
const LOCK_POLL: Duration = Duration::from_millis(100);

/// Предел читаемых файлов состояния, байт (в них — десятки байт): больше, не UTF-8 или не файл —
/// как нет файла ([`read_small_text`]).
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
    /// [`UpdateRecord::class`].
    #[serde(default)]
    pub error: Option<String>,
    /// Человеку итог уже показан.
    #[serde(default)]
    pub reported: bool,
    /// Код класса причины отказа ([`ErrorClass::code`]), записанный вместе с итогом (M8.10 §11,
    /// D48); нет (успех, запись прежней версии) — `None`.
    #[serde(default)]
    pub class: Option<String>,
    /// Сколько раз хук показал строку итога (D54: не больше трёх, если отметка `reported` не
    /// ставится).
    #[serde(default)]
    pub shown: u32,
    /// Время показа строки об отказе, секунды Unix (D53): у отказа той же причины переносится
    /// из прежнего итога ([`UpdateRecord::finished`]).
    #[serde(default)]
    pub shown_at: Option<u64>,
}

impl UpdateRecord {
    /// Итог `zam update` для записи в момент `now` (секунды Unix): `from` → `to`, отказ — класс и
    /// причина ([`Failure`]); класс пишется полем (M8.10 §11, D48), а не выводится потом из
    /// текста. Запуск человеком (`background = false`) — итог он видел сам: `reported`, время
    /// показа — `now`. Фоновый отказ той же причины, что у прежнего итога `prev` (тоже отказ),
    /// переносит его время показа (D53): строка о повторе причины — не чаще раза в сутки
    /// ([`super::auto::pending_note`]).
    pub fn finished(
        from: String,
        to: String,
        now: u64,
        failure: Option<&Failure>,
        background: bool,
        prev: Option<&UpdateRecord>,
    ) -> UpdateRecord {
        let class = failure.map(|f| f.class);
        let shown_at = if !background {
            Some(now)
        } else {
            prev.filter(|p| class.is_some() && p.class() == class)
                .and_then(|p| p.shown_at)
        };
        UpdateRecord {
            from,
            to,
            at: zam_core::time::rfc3339_from_secs(i64::try_from(now).unwrap_or(i64::MAX)),
            ok: failure.is_none(),
            error: failure.map(|f| f.text.clone()),
            reported: !background,
            class: class.map(|c| c.code().to_string()),
            shown: 0,
            shown_at,
        }
    }

    /// Класс причины отказа (успех — `None`): поле `class`; у записи прежней версии (поля нет)
    /// или с неизвестным кодом — по началу текста причины ([`super::error_class`]).
    pub fn class(&self) -> Option<ErrorClass> {
        if self.ok {
            return None;
        }
        Some(
            self.class
                .as_deref()
                .and_then(ErrorClass::from_code)
                .unwrap_or_else(|| super::error_class(self.error.as_deref().unwrap_or(""))),
        )
    }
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

/// `update.json`; нет файла или он не разбирается — `None`.
pub fn read(home: &Path) -> Option<UpdateRecord> {
    serde_json::from_str(&read_small_text(&record_path(home), READ_MAX)?).ok()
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

/// [`try_lock`] с ожиданием до `wait` (фоновый `zam update`, M8.10 §11, D60): занят — повтор
/// каждые 100 мс; не освободился за срок — `Ok(None)`; не открывается — `Err` сразу.
pub fn lock_within(home: &Path, wait: Duration) -> std::io::Result<Option<File>> {
    let until = Instant::now() + wait;
    loop {
        if let Some(f) = try_lock(home)? {
            return Ok(Some(f));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(left.min(LOCK_POLL));
    }
}

/// `update-attempt.json`: отметки попыток по версиям (M8.10 §11, D52) или прежняя форма — одна
/// отметка `{version, at}` (0.0.33–0.0.34).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AttemptFile {
    Versions { attempts: BTreeMap<String, u64> },
    Old { version: String, at: u64 },
}

/// Запись `update-attempt.json`: версия → секунды Unix.
#[derive(Debug, Serialize)]
struct Attempts<'a> {
    attempts: &'a BTreeMap<String, u64>,
}

/// Путь `update-attempt.json`.
fn attempt_path(home: &Path) -> PathBuf {
    dir(home).join(ATTEMPT_FILE)
}

/// Отметки попыток по версиям (нет файла или не разбирается — пусто; прежняя форма — одна).
fn read_attempts(home: &Path) -> BTreeMap<String, u64> {
    match read_small_text(&attempt_path(home), READ_MAX)
        .and_then(|t| serde_json::from_str::<AttemptFile>(&t).ok())
    {
        Some(AttemptFile::Versions { attempts }) => attempts,
        Some(AttemptFile::Old { version, at }) => BTreeMap::from([(version, at)]),
        None => BTreeMap::new(),
    }
}

/// Записать отметки попыток атомарно (новая форма).
fn write_attempts(home: &Path, attempts: &BTreeMap<String, u64>) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&Attempts { attempts }).map_err(std::io::Error::other)?;
    write_atomic(&attempt_path(home), &bytes)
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

/// Отметка `at` (секунды Unix) моложе `secs` секунд к моменту `now`: окно частоты строк и
/// попыток. Отметка «в будущем» (часы перевели назад) — не в окне: пора, а не ждать, пока часы
/// догонят (рецензия A, T12 Minor 5: одно правило для трёх окон).
pub fn within(now: u64, at: u64, secs: u64) -> bool {
    now >= at && now - at < secs
}

/// Пора ли фоновое обновление до версии `target` в момент `now` (секунды Unix): прошлой попытки
/// на эту версию не было, она была не меньше [`ATTEMPT_INTERVAL_SECS`] назад или в «будущем»
/// (часы переведены назад). Отметки — по версиям (M8.10 §11, D52): попытка на другую версию
/// отметку этой не сбрасывает. Пора — отметка `target → now` записывается сразу (проверка и
/// отметка — один вызов; хранятся [`ATTEMPTS_KEPT`] последних, старейшие забываются), и ответ
/// `Ok(true)`; не пора — `Ok(false)`; отметку не записать — `Err` (ревью T6: вызывающий пишет её
/// в `hooks.log`, а не молчит): без отметки частота не ограничена, а каталог, куда её не
/// записать, не примет и `update.json` — обновление не запускается.
///
/// Чтение и запись — не атомарная пара: два процесса разом могут оба увидеть «пора». Вызывать
/// под замком [`try_lock`] (так делает хук, `super::auto`), тогда второй ждущий увидит отметку
/// первого.
pub fn attempt_due(home: &Path, target: &str, now: u64) -> std::io::Result<bool> {
    let mut attempts = read_attempts(home);
    let last = attempts
        .iter()
        .filter(|(v, _)| same_version(v, target))
        .map(|(_, at)| *at)
        .max();
    if last.is_some_and(|at| within(now, at, ATTEMPT_INTERVAL_SECS)) {
        return Ok(false);
    }
    attempts.retain(|v, _| !same_version(v, target));
    attempts.insert(target.to_string(), now);
    while attempts.len() > ATTEMPTS_KEPT {
        let Some(oldest) = attempts
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(v, _)| v.clone())
        else {
            break;
        };
        attempts.remove(&oldest);
    }
    write_attempts(home, &attempts)?;
    Ok(true)
}

/// Снять отметку попытки на версию `target` (M8.10 §11, D60: фон не дождался замка — попытки не
/// было, следующий старт сессии пробует снова). Отметки нет — ничего не пишется.
pub fn forget_attempt(home: &Path, target: &str) -> std::io::Result<()> {
    let mut attempts = read_attempts(home);
    let before = attempts.len();
    attempts.retain(|v, _| !same_version(v, target));
    if attempts.len() == before {
        return Ok(());
    }
    write_attempts(home, &attempts)
}

/// Пора ли строка «платформа без выпусков» в `hooks.log` в момент `now` (секунды Unix): прошлой
/// не было, она была не меньше [`UNRELEASED_NOTE_SECS`] назад или в «будущем». Пора — отметка
/// `update-unreleased.json` `{at: now}` записывается сразу (как [`attempt_due`]); отметку не
/// записать — `Err`.
pub fn unreleased_note_due(home: &Path, now: u64) -> std::io::Result<bool> {
    let path = dir(home).join(UNRELEASED_FILE);
    let last = read_small_text(&path, READ_MAX).and_then(|t| serde_json::from_str::<Note>(&t).ok());
    if last.is_some_and(|n| within(now, n.at, UNRELEASED_NOTE_SECS)) {
        return Ok(false);
    }
    let bytes = serde_json::to_vec(&Note { at: now }).map_err(std::io::Error::other)?;
    write_atomic(&path, &bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Окно частоты: внутри — `true`, на границе и дальше — `false`; отметка «в будущем» (часы
    /// назад) — `false`: пора (рецензия A, T12 Minor 5).
    #[test]
    fn within_window_and_clock_back() {
        assert!(within(1_000, 1_000, 60));
        assert!(within(1_059, 1_000, 60));
        assert!(!within(1_060, 1_000, 60));
        assert!(!within(999, 1_000, 60), "часы назад — пора");
        assert!(!within(0, u64::MAX, 60));
        assert!(!within(5, 5, 0), "нулевое окно — всегда пора");
    }

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-update-state")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// `update.json`: запись и чтение; нет файла или мусор — `None`; поля — все девять (M8.10
    /// §11: `class`, `shown`, `shown_at`); запись прежней версии (шесть полей) читается.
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
            class: Some("sum".into()),
            shown: 2,
            shown_at: Some(1_800_000_000),
        };
        write(&home, &rec).unwrap();
        assert_eq!(read(&home), Some(rec.clone()));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(record_path(&home)).unwrap()).unwrap();
        for k in [
            "from", "to", "at", "ok", "error", "reported", "class", "shown", "shown_at",
        ] {
            assert!(v.get(k).is_some(), "{k}: {v}");
        }
        std::fs::write(
            record_path(&home),
            r#"{"from":"0.0.32","to":"0.0.33","at":"x","ok":false,"error":"сервер ответил HTTP 502 на загрузку zam","reported":false}"#,
        )
        .unwrap();
        let old = read(&home).expect("прежняя запись читается");
        assert_eq!(
            (old.class.as_deref(), old.shown, old.shown_at),
            (None, 0, None)
        );
        assert_eq!(
            old.class(),
            Some(ErrorClass::Server),
            "класс прежней — по тексту"
        );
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

    /// M8.10 §11, D48: класс причины пишется полем при записи итога — из места отказа, а не из
    /// текста (текст «прочего» вида не меняет класса «сеть»); успех — без класса. Запуск
    /// человеком — `reported` и время показа «сейчас»; фоновый отказ той же причины переносит
    /// время показа прежнего итога (D53), другой причины или после успеха — нет.
    #[test]
    fn record_class_written_at_record_time() {
        let home = tmp("record-class");
        let t0 = 1_800_000_000;
        let net = Failure::new(ErrorClass::Net, "файл zam на сервере больше 64 МиБ");
        let rec =
            UpdateRecord::finished("0.0.33".into(), "0.0.34".into(), t0, Some(&net), true, None);
        assert_eq!(rec.class.as_deref(), Some("net"));
        assert_eq!(rec.class(), Some(ErrorClass::Net), "поле, а не текст");
        assert_eq!(
            super::super::error_class(rec.error.as_deref().unwrap()),
            ErrorClass::Other,
            "по тексту вышло бы «прочее»"
        );
        assert_eq!(
            (rec.ok, rec.reported, rec.shown, rec.shown_at),
            (false, false, 0, None)
        );
        assert_eq!(rec.at, "2027-01-15T08:00:00Z");
        write(&home, &rec).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(record_path(&home)).unwrap()).unwrap();
        assert_eq!(v["class"], "net", "{v}");
        // показан в t0 + 10; новый фоновый отказ той же причины — время показа переносится
        let shown = UpdateRecord {
            shown: 1,
            shown_at: Some(t0 + 10),
            ..rec
        };
        let again = UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.34".into(),
            t0 + 60,
            Some(&net),
            true,
            Some(&shown),
        );
        assert_eq!(
            (again.shown, again.shown_at, again.reported),
            (0, Some(t0 + 10), false)
        );
        // другая причина — строка сразу
        let sum = Failure::new(ErrorClass::Sum, "сервер не сообщил контрольную сумму");
        let other = UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.34".into(),
            t0 + 60,
            Some(&sum),
            true,
            Some(&shown),
        );
        assert_eq!(
            (other.class(), other.shown_at),
            (Some(ErrorClass::Sum), None)
        );
        // запуск человеком — показан сразу
        let manual = UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.34".into(),
            t0 + 90,
            Some(&sum),
            false,
            Some(&shown),
        );
        assert_eq!((manual.reported, manual.shown_at), (true, Some(t0 + 90)));
        // успех — без класса и без переноса
        let ok = UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.34".into(),
            t0 + 99,
            None,
            true,
            Some(&shown),
        );
        assert_eq!(ok.class(), None);
        assert_eq!(
            (ok.ok, ok.error, ok.class, ok.shown_at),
            (true, None, None, None)
        );
    }

    /// M8.10 §11, D52: отметки попыток — по версиям; попытка на другую версию отметку этой не
    /// сбрасывает (два сервера разных версий не запускают фон на каждом старте); хранятся 4
    /// последних по времени; прежняя форма `{version, at}` читается; снятие отметки — только
    /// своей версии.
    #[test]
    fn attempts_per_version_keep_4() {
        let home = tmp("attempts-4");
        let t0 = 1_800_000_000;
        let due = |target: &str, now: u64| attempt_due(&home, target, now).unwrap();
        // прежняя форма
        std::fs::create_dir_all(dir(&home)).unwrap();
        std::fs::write(
            attempt_path(&home),
            r#"{"version":"0.0.34","at":1800000000}"#,
        )
        .unwrap();
        assert!(!due("0.0.34", t0 + 1), "прежняя отметка действует");
        assert!(due("0.0.35", t0 + 2), "другая версия");
        assert!(
            !due("0.0.34", t0 + 3),
            "отметка 0.0.34 не сброшена попыткой на 0.0.35"
        );
        assert!(!due("0.0.35", t0 + 4));
        assert!(due("0.0.36", t0 + 5));
        assert!(due("0.0.37", t0 + 6));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(attempt_path(&home)).unwrap()).unwrap();
        assert_eq!(v["attempts"].as_object().unwrap().len(), 4, "{v}");
        // пятая версия вытесняет старейшую (0.0.34, t0)
        assert!(due("0.0.38", t0 + 7));
        let kept = read_attempts(&home);
        assert_eq!(
            kept.keys().map(String::as_str).collect::<Vec<_>>(),
            ["0.0.35", "0.0.36", "0.0.37", "0.0.38"]
        );
        assert!(due("0.0.34", t0 + 8), "забытая версия — снова пора");
        assert!(!kept.contains_key("0.0.34"));
        // снятие отметки — только своей версии
        forget_attempt(&home, "v0.0.36").unwrap();
        let left = read_attempts(&home);
        assert!(!left.contains_key("0.0.36"), "{left:?}");
        assert_eq!(left.len(), 3, "{left:?}");
        assert!(due("0.0.36", t0 + 9), "снятая — снова пора");
        assert!(!due("0.0.37", t0 + 9), "прочие — на месте");
        // снимать нечего — файл не пишется
        let empty = tmp("attempts-none");
        forget_attempt(&empty, "0.0.34").unwrap();
        assert!(!attempt_path(&empty).exists());
    }

    /// M8.10 §11, D60: замок с ожиданием — свободен сразу; занят дольше срока — `None` не раньше
    /// срока; освободился за срок — захвачен; не открывается — ошибка сразу.
    #[test]
    fn lock_within_waits() {
        let home = tmp("lock-within");
        let first = try_lock(&home).unwrap().expect("свободен");
        let t = Instant::now();
        assert!(
            lock_within(&home, Duration::from_millis(250))
                .unwrap()
                .is_none()
        );
        assert!(
            t.elapsed() >= Duration::from_millis(250),
            "{:?}",
            t.elapsed()
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(first);
        });
        assert!(
            lock_within(&home, Duration::from_secs(5))
                .unwrap()
                .is_some()
        );
        release.join().unwrap();
        let bad = tmp("lock-within-dir");
        std::fs::create_dir_all(lock_path(&bad)).unwrap();
        assert!(lock_within(&bad, Duration::from_secs(5)).is_err());
    }
}
