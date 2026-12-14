//! Спул записи посредника памяти `spool/` (M9.1 §8.2): файлы `<имя>.jsonl`, строка — запись
//! потока записи ([`super::record`]: шаг сессии или пачка расхода) с временем `t` (секунды UNIX).
//!
//! - [`Spool`] — оглавление: файлы, их объём и время первой строки. [`Spool::open`] читает
//!   каталог: пустые файлы удаляются; недописанная последняя строка (сбой посреди записи)
//!   отрезается до последнего `\n` — иначе следующая дописанная строка слилась бы с ней. Правка —
//!   под блокировкой спула, взятой только на неё (решение контроллера M9.1: обход каталога её не
//!   держит), с повторной проверкой файла. Временные `.*.tmp` удаляются только старше [`TMP_TTL`]
//!   (час, как уборка регистраций): моложе — его, возможно, ещё пишет другой процесс.
//! - **Предел** (решение контроллера M9.1): [`Spool::append`] сначала освобождает место —
//!   удаляет старейшие строки (файлы по времени первой строки), затем дописывает: на диске спул
//!   не больше предела ни в какой момент, кроме временного файла [`Spool::cut_head`] (остаток
//!   файла, переписанный рядом до переименования). Строки, которым не хватит места и в пустом
//!   спуле, отбрасываются сразу — старейшие из них.
//! - Отброшенное считается в записях ([`line_records`]): у пачки расхода — её строки, у шага и
//!   строки, которая не разбирается, — одна; у файла, удалённого целиком, — его строки. Запись не
//!   удалась после того, как место уже освобождено, — отброшенное всё равно в итоге
//!   ([`Appended`]).
//! - **Пересмотр** (решение контроллера M9.1): оглавление у каждого `serve` своё, а прежний
//!   `serve` при закрытии (§9.5 — до 10 мин после запуска нового) кладёт несобранное в спул.
//!   [`Spool::rescan`] вносит в оглавление незнакомые файлы и берёт размер известных с диска,
//!   забывает исчезнувшие; [`Spool::adopt`] — то же для одного файла. Хвост без `\n` здесь не
//!   отрезается: его, возможно, ещё пишут.
//! - **Передача** (решение контроллера M9.1, §9.5): прежний `serve` после закрытия приёма только
//!   дописывает ([`super::record`]), срезает начало файлов лишь новый. [`Spool::cut_head`] режет,
//!   только если первая строка файла — та, что прочитана перед досылкой.
//! - **Блокировка спула** (решение контроллера M9.1): файл `spool.lock` рядом с каталогом
//!   (`~/.zeroaimemory/proxy/spool.lock`, [`try_lock_file`]) берут оба `serve` — на дописывание
//!   ([`Spool::append`]), на срез и на правку хвостов при открытии. Критическая секция среза
//!   короткая (пересмотр решения): [`Spool::cut_head`] копирует остаток файла во временный файл
//!   без блокировки, а под ней сверяет первую строку, докопирует дописанное за это время и
//!   переименовывает; [`Spool::trim`] (переполнение, редко) режет под блокировкой целиком.
//!   Дописывать без блокировки некому, и строка, дописанная во время среза, не теряется. Ожидание
//!   — до [`LOCK_WAIT`] (у дописывания — и своё, [`Spool::append_within`]); не взята:
//!   дописывание — строки не записаны ([`Appended::busy`]: их держит и повторяет вызывающий,
//!   ничего не отбрасывается), срез — в следующий раз, открытие — без правки хвостов.
//! - Файл закрывается до замены переименованием: FAT и exFAT не заменяют открытый файл.
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use super::paths::try_lock_file;
use super::project::TMP_TTL;
use crate::cmd::hook::cache::private_options;

/// Блок чтения конца файла при поиске последнего `\n`.
const TAIL_BLOCK: usize = 8192;
/// Сколько последних байт копии остатка сверяется с исходным под блокировкой ([`copy_matches`]).
const COPY_CHECK: u64 = 4096;
/// Повторов [`Spool::trim`], когда начало файла между чтением и срезом убрал другой `serve`.
const TRIM_RACES: u32 = 3;
/// Недописанный хвост файла старше минуты никто не дописывает: его можно отрезать под блокировкой.
const PARTIAL_TTL: Duration = Duration::from_secs(60);
/// Ожидание блокировки спула (модуль).
pub const LOCK_WAIT: Duration = Duration::from_millis(100);
/// Шаг ожидания блокировки спула.
const LOCK_STEP: Duration = Duration::from_millis(2);

/// Время строки спула.
#[derive(Deserialize)]
struct LineT {
    #[serde(default)]
    t: u64,
}

/// Секунды UNIX сейчас.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Строка без перевода строки в конце.
pub fn trim_eol(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Записей в строке спула: у пачки расхода — её строки, у шага и неразобранной строки — одна.
pub fn line_records(line: &[u8]) -> u64 {
    serde_json::from_slice::<Value>(trim_eol(line))
        .ok()
        .and_then(|v| v["batch"]["rows"].as_array().map(|a| a.len() as u64))
        .unwrap_or(1)
}

/// Объём файлов спула `*.jsonl` каталога `dir` на диске, байт, — без правки файлов и блокировки
/// (`zam proxy status`, когда `serve` не работает; задача 11). Каталога нет — 0.
pub fn disk_bytes(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name.ends_with(".jsonl")
        })
        .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()))
        .fold(0u64, u64::saturating_add)
}

/// Время строки спула; не разбирается — 0 (старше всех).
pub fn line_t(line: &[u8]) -> u64 {
    serde_json::from_slice::<LineT>(trim_eol(line)).map_or(0, |l| l.t)
}

/// Время первой строки файла спула; нет или не разбирается — 0 (удаляется первой).
fn first_line_t(path: &Path) -> u64 {
    let Ok(f) = File::open(path) else {
        return 0;
    };
    let mut line = Vec::new();
    if BufReader::new(f).read_until(b'\n', &mut line).is_err() {
        return 0;
    }
    line_t(&line)
}

/// Длина начала файла `path` (длина `len`) из целых строк — до последнего `\n` включительно;
/// целых строк нет — 0.
fn whole_lines(path: &Path, len: u64) -> std::io::Result<u64> {
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; TAIL_BLOCK];
    let mut end = len;
    while end > 0 {
        let start = end.saturating_sub(TAIL_BLOCK as u64);
        let n = (end - start) as usize;
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut buf[..n])?;
        if let Some(i) = buf[..n].iter().rposition(|b| *b == b'\n') {
            return Ok(start + i as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

/// Временный файл старше [`TMP_TTL`] по времени изменения.
fn stale_tmp(e: &std::fs::DirEntry) -> bool {
    e.metadata()
        .ok()
        .filter(std::fs::Metadata::is_file)
        .and_then(|m| m.modified().ok())
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age > TMP_TTL)
}

/// Открытие файла спула для дописывания (на Unix — права 0600).
fn append_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// Итог [`Spool::append`].
pub struct Appended {
    /// Отброшено записей: старейшие строки спула (освобождено место) и строки, которым места нет
    /// и в пустом спуле.
    pub dropped: u64,
    /// Блокировка спула не взята за срок ожидания (другой `serve` режет файл): строки с этой не
    /// записаны — их держит и повторяет вызывающий (решение контроллера M9.1); строки до неё — те,
    /// которым места нет и в пустом спуле, они в `dropped`.
    pub busy: Option<usize>,
    /// Запись не удалась: сбой и число записей в незаписанных строках.
    pub failed: Option<(std::io::Error, u64)>,
}

/// Файл спула в оглавлении.
struct SpoolFile {
    bytes: u64,
    /// Время первой строки (порядок удаления при переполнении).
    first_t: u64,
    /// Время изменения: дописывание после среза может вернуть прежний размер файла.
    modified: Option<SystemTime>,
}

/// Спул `spool/`: оглавление файлов и их объём (модуль).
pub struct Spool {
    dir: PathBuf,
    /// Блокировка спула `<каталог>.lock` (модуль).
    lock_path: PathBuf,
    files: BTreeMap<String, SpoolFile>,
    total: u64,
}

/// Блокировка спула не взята за [`LOCK_WAIT`].
fn busy() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        "спул занят другим посредником",
    )
}

impl Spool {
    /// Оглавление каталога `dir`: файлы `*.jsonl`; пустые удаляются, недописанный хвост
    /// отрезается, временные `.*.tmp` старше [`TMP_TTL`] удаляются (модуль). Правка — под
    /// блокировкой спула, взятой только на неё; не взята — файлы входят в оглавление как есть.
    pub fn open(dir: PathBuf) -> Spool {
        let mut name = dir.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let mut s = Spool {
            lock_path: dir.with_file_name(name),
            dir,
            files: BTreeMap::new(),
            total: 0,
        };
        let Ok(rd) = std::fs::read_dir(&s.dir) else {
            return s;
        };
        // обход — без блокировки; файлы, которым нужна правка, — после него (решение
        // контроллера M9.1)
        let mut fix = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if name.starts_with('.') && name.ends_with(".tmp") {
                // старше часа его никто не пишет
                if stale_tmp(&e) {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            let Some(len) = e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()) else {
                continue;
            };
            // пустой или хвост без `\n` — правка; не читается — файл как есть
            if len == 0 || whole_lines(&path, len).is_ok_and(|keep| keep < len) {
                fix.push((stem.to_string(), path));
                continue;
            }
            s.set(stem, len, first_line_t(&path));
        }
        if fix.is_empty() {
            return s;
        }
        // хвост, который другой `serve` ещё дописывает (держит блокировку), не режется
        let guard = s.lock().ok().flatten();
        for (stem, path) in fix {
            let Some(len) = std::fs::metadata(&path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len())
            else {
                continue;
            };
            // под блокировкой — заново: хвост мог дописать другой `serve`
            let mut keep = if guard.is_some() {
                whole_lines(&path, len).unwrap_or(len)
            } else {
                len
            };
            if keep == 0 {
                if guard.is_some() {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            if keep < len {
                let cut = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .and_then(|f| f.set_len(keep));
                if cut.is_err() {
                    keep = len;
                }
            }
            s.set(&stem, keep, first_line_t(&path));
        }
        drop(guard);
        s
    }

    /// Блокировка спула с ожиданием до [`LOCK_WAIT`] (модуль): `Ok(None)` — занята. Держится, пока
    /// открыт файл.
    fn lock(&self) -> std::io::Result<Option<File>> {
        self.lock_for(LOCK_WAIT)
    }

    /// [`Spool::lock`] с ожиданием до `wait`.
    fn lock_for(&self, wait: Duration) -> std::io::Result<Option<File>> {
        let until = Instant::now() + wait;
        loop {
            if let Some(f) = try_lock_file(&self.lock_path)? {
                return Ok(Some(f));
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(LOCK_STEP);
        }
    }

    /// Путь файла `stem`.
    pub fn path(&self, stem: &str) -> PathBuf {
        self.dir.join(format!("{stem}.jsonl"))
    }

    /// Файл `stem` есть в оглавлении.
    pub fn has(&self, stem: &str) -> bool {
        self.files.contains_key(stem)
    }

    /// Спул пуст.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Объём спула, байт.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Файлы по времени первой строки.
    pub fn by_age(&self) -> Vec<String> {
        let mut v: Vec<(&String, u64)> = self.files.iter().map(|(k, f)| (k, f.first_t)).collect();
        v.sort_by_key(|(_, t)| *t);
        v.into_iter().map(|(k, _)| k.clone()).collect()
    }

    fn set(&mut self, stem: &str, bytes: u64, first_t: u64) {
        self.forget(stem);
        self.total += bytes;
        self.files.insert(
            stem.to_string(),
            SpoolFile {
                bytes,
                first_t,
                modified: std::fs::metadata(self.path(stem))
                    .ok()
                    .and_then(|m| m.modified().ok()),
            },
        );
    }

    /// Забыть файл `stem` (его на диске нет).
    pub fn forget(&mut self, stem: &str) {
        if let Some(f) = self.files.remove(stem) {
            self.total = self.total.saturating_sub(f.bytes);
        }
    }

    fn cut_stale_tail(&self, stem: &str) -> Option<u64> {
        let path = self.path(stem);
        let m = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
        let len = m.len();
        let stale = m
            .modified()
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > PARTIAL_TTL);
        if !stale || !whole_lines(&path, len).is_ok_and(|keep| keep < len) {
            return Some(len);
        }
        let guard = match self.lock() {
            Ok(Some(g)) => g,
            _ => return Some(len),
        };
        let len = std::fs::metadata(&path).ok()?.len();
        let keep = whole_lines(&path, len).unwrap_or(len);
        if keep == 0 {
            std::fs::remove_file(&path).ok()?;
            drop(guard);
            return None;
        }
        if keep < len
            && std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|f| f.set_len(keep))
                .is_err()
        {
            return Some(len);
        }
        drop(guard);
        Some(keep)
    }

    /// Файл `stem` с диска — в оглавление (размер и время первой строки); нет его или он пуст —
    /// `false`, оглавление прежнее.
    pub fn adopt(&mut self, stem: &str) -> bool {
        let path = self.path(stem);
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() && m.len() > 0 => {
                let Some(len) = self.cut_stale_tail(stem) else {
                    self.forget(stem);
                    return false;
                };
                self.set(stem, len, first_line_t(&path));
                true
            }
            _ => false,
        }
    }

    /// Пересмотр каталога (модуль): незнакомые `*.jsonl` — в оглавление, размер известных — с
    /// диска, исчезнувшие и опустевшие — забыты. Итог — появился новый файл или известный вырос
    /// (их дописал другой процесс); изменение времени при том же размере тоже считается новым:
    /// после среза прежний `serve` может вернуть файлу прежний размер одной дописанной строкой.
    pub fn rescan(&mut self) -> bool {
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.files.clear();
                self.total = 0;
                return false;
            }
            Err(_) => return false,
        };
        let mut seen = HashSet::new();
        let mut fresh = false;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = name
                .strip_suffix(".jsonl")
                .filter(|_| !name.starts_with('.'))
            else {
                continue;
            };
            let Some(mut len) = e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()) else {
                continue;
            };
            if len == 0 {
                continue;
            }
            let Some(whole) = self.cut_stale_tail(stem) else {
                continue;
            };
            len = whole;
            seen.insert(stem.to_string());
            let modified = e.metadata().ok().and_then(|m| m.modified().ok());
            let known = self.files.get(stem).map(|f| (f.bytes, f.modified));
            if known != Some((len, modified)) {
                fresh |= known.is_none_or(|(b, was)| len > b || (len == b && modified != was));
                self.set(stem, len, first_line_t(&e.path()));
            }
        }
        let gone: Vec<String> = self
            .files
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        for k in gone {
            self.forget(&k);
        }
        fresh
    }

    /// Дописать строки `lines` (время `t`) в файл `stem` в пределе `max` байт (модуль): сначала
    /// место — старейшие строки спула удаляются, затем запись (каталог создаётся); всё — под
    /// блокировкой спула (ожидание до [`LOCK_WAIT`]), не взята — [`Appended::busy`]. Файл есть
    /// на диске, а в оглавлении нет — сперва входит в оглавление ([`Spool::adopt`]).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "поток записи передаёт срок сам (append_within); append — тестам спула"
        )
    )]
    pub fn append(&mut self, stem: &str, lines: &[String], t: u64, max: u64) -> Appended {
        self.append_within(stem, lines, t, max, LOCK_WAIT)
    }

    /// [`Spool::append`] с ожиданием блокировки до `wait` (закрытие `serve` ждёт дольше).
    pub fn append_within(
        &mut self,
        stem: &str,
        lines: &[String],
        t: u64,
        max: u64,
        wait: Duration,
    ) -> Appended {
        if !self.has(stem) {
            self.adopt(stem);
        }
        let sizes: Vec<u64> = lines.iter().map(|l| l.len() as u64 + 1).collect();
        let mut need: u64 = sizes.iter().sum();
        let (mut skip, mut dropped) = (0, 0);
        while need > max && skip < lines.len() {
            need -= sizes[skip];
            dropped += line_records(lines[skip].as_bytes());
            skip += 1;
        }
        let lines = &lines[skip..];
        if lines.is_empty() {
            return Appended {
                dropped,
                busy: None,
                failed: None,
            };
        }
        let records = || lines.iter().map(|l| line_records(l.as_bytes())).sum();
        let guard = match std::fs::create_dir_all(&self.dir).and_then(|()| self.lock_for(wait)) {
            Ok(Some(g)) => g,
            Ok(None) => {
                return Appended {
                    dropped,
                    busy: Some(skip),
                    failed: None,
                };
            }
            Err(e) => {
                return Appended {
                    dropped,
                    busy: None,
                    failed: Some((e, records())),
                };
            }
        };
        dropped += self.trim_locked(max - need);
        let mut buf = Vec::with_capacity(usize::try_from(need).unwrap_or(0));
        for l in lines {
            buf.extend_from_slice(l.as_bytes());
            buf.push(b'\n');
        }
        let written = append_options()
            .open(self.path(stem))
            .and_then(|mut f| f.write_all(&buf));
        drop(guard);
        // место уже освобождено — отброшенное старое в итоге и при сбое записи
        if let Err(e) = written {
            return Appended {
                dropped,
                busy: None,
                failed: Some((e, records())),
            };
        }
        let modified = std::fs::metadata(self.path(stem))
            .ok()
            .and_then(|m| m.modified().ok());
        let f = self.files.entry(stem.to_string()).or_insert(SpoolFile {
            bytes: 0,
            first_t: t,
            modified,
        });
        f.bytes += need;
        f.modified = modified;
        self.total += need;
        Appended {
            dropped,
            busy: None,
            failed: None,
        }
    }

    /// Убрать из файла `stem` первые `from` байт (целые строки), если первая строка файла — всё
    /// ещё `first` (с `\n`): остаток — новым файлом рядом и переименованием; всё — файл удаляется.
    /// Первая строка другая — файл не трогается, итог `Ok(false)` (решение контроллера M9.1:
    /// начало уже убрал другой `serve`, повторный срез по устаревшему `from` удалил бы
    /// недосланное).
    ///
    /// Критическая секция короткая (модуль, решение контроллера M9.1): остаток файла копируется во
    /// временный файл без блокировки спула — дописывание идёт рядом; под блокировкой — сверка
    /// первой строки, докопирование дописанного за это время и переименование. Не взята за
    /// [`LOCK_WAIT`] — ошибка `WouldBlock`, файл прежний (срез — в следующий раз).
    pub fn cut_head(&mut self, stem: &str, from: u64, first: &[u8]) -> std::io::Result<bool> {
        let path = self.path(stem);
        let mut src = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.forget(stem);
                return Ok(true);
            }
            Err(e) => return Err(e),
        };
        // первая строка другая — под блокировкой не станет прежней
        if !starts_with_line(&mut src, first)? {
            return Ok(false);
        }
        let len = src.metadata()?.len();
        // основной объём — без блокировки; срез всего файла — удаление, копировать нечего
        let mut pre = None;
        if from < len {
            let tmp = self.tmp_path(stem);
            let copied = (|| {
                src.seek(SeekFrom::Start(from))?;
                let mut dst = private_options().open(&tmp)?;
                let n = std::io::copy(&mut src, &mut dst)?;
                dst.flush()?;
                Ok(n)
            })();
            match copied {
                Ok(n) => pre = Some((tmp, from + n)),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            }
        }
        drop(src);
        let guard = match self.lock() {
            Ok(Some(g)) => g,
            other => {
                if let Some((tmp, _)) = &pre {
                    let _ = std::fs::remove_file(tmp);
                }
                return other.and(Err(busy()));
            }
        };
        let done = self.cut_head_locked(stem, from, first, pre);
        drop(guard);
        done
    }

    /// Временный файл остатка `stem` (имя — с pid и наносекундами: два процесса не совпадут).
    fn tmp_path(&self, stem: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        self.dir
            .join(format!(".{stem}.jsonl.{}.{nanos}.tmp", std::process::id()))
    }

    /// [`Spool::cut_head`] под уже взятой блокировкой спула: дописывать некому. `pre` — остаток,
    /// скопированный без блокировки (временный файл и докуда скопирован исходный): докопируется
    /// хвост; нет его, исходный стал короче (хвост отрезан открытием) или конец копии не совпал с
    /// исходным ([`copy_matches`]: файл переписан другим `serve`) — копия с `from` заново.
    /// Временный файл убирается при любом исходе, кроме переименования.
    fn cut_head_locked(
        &mut self,
        stem: &str,
        from: u64,
        first: &[u8],
        pre: Option<(PathBuf, u64)>,
    ) -> std::io::Result<bool> {
        let path = self.path(stem);
        let drop_pre = |pre: &Option<(PathBuf, u64)>| {
            if let Some((tmp, _)) = pre {
                let _ = std::fs::remove_file(tmp);
            }
        };
        let mut src = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                drop_pre(&pre);
                self.forget(stem);
                return Ok(true);
            }
            Err(e) => {
                drop_pre(&pre);
                return Err(e);
            }
        };
        let len = match starts_with_line(&mut src, first).and_then(|same| {
            let len = src.metadata()?.len();
            Ok(same.then_some(len))
        }) {
            Ok(Some(len)) => len,
            other => {
                drop_pre(&pre);
                return other.map(|_| false);
            }
        };
        if from >= len {
            drop(src);
            drop_pre(&pre);
            self.forget(stem);
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(true),
            };
        }
        let (tmp, upto) = match pre {
            Some((tmp, upto)) if upto <= len && copy_matches(&tmp, &mut src, from, upto) => {
                (tmp, upto)
            }
            other => {
                drop_pre(&other);
                (self.tmp_path(stem), from)
            }
        };
        let copied = (|| {
            let mut dst = if upto == from {
                private_options().open(&tmp)?
            } else {
                std::fs::OpenOptions::new().append(true).open(&tmp)?
            };
            src.seek(SeekFrom::Start(upto))?;
            std::io::copy(&mut src, &mut dst)?;
            dst.flush()
        })();
        // исходный закрывается до замены: FAT и exFAT не заменяют открытый файл
        drop(src);
        if let Err(e) = copied.and_then(|()| zam_core::fsx::rename_over(&tmp, &path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let now = std::fs::metadata(&path).map_or(0, |m| m.len());
        self.set(stem, now, first_line_t(&path));
        Ok(true)
    }

    /// Сверх `max` байт — старейшие строки (файлы по времени первой строки); итог — число
    /// отброшенных записей ([`line_records`]). Под блокировкой спула; не взята — без среза, 0
    /// (повтор — в следующий раз).
    pub fn trim(&mut self, max: u64) -> u64 {
        if self.total <= max {
            return 0;
        }
        match self.lock() {
            Ok(Some(guard)) => {
                let dropped = self.trim_locked(max);
                drop(guard);
                dropped
            }
            Ok(None) | Err(_) => 0,
        }
    }

    /// [`Spool::trim`] под уже взятой блокировкой спула.
    fn trim_locked(&mut self, max: u64) -> u64 {
        let (mut dropped, mut raced) = (0, 0);
        while self.total > max {
            let Some(stem) = self.by_age().into_iter().next() else {
                break;
            };
            let need = self.total - max;
            let path = self.path(&stem);
            let head = (|| -> std::io::Result<(u64, u64, Vec<u8>)> {
                let mut r = BufReader::new(File::open(&path)?);
                let (mut cut, mut records) = (0u64, 0u64);
                let (mut line, mut first) = (Vec::new(), None);
                while cut < need {
                    line.clear();
                    let n = r.read_until(b'\n', &mut line)?;
                    if n == 0 {
                        break;
                    }
                    first.get_or_insert_with(|| line.clone());
                    cut += n as u64;
                    records += line_records(&line);
                }
                Ok((cut, records, first.unwrap_or_default()))
            })();
            let cut = head.and_then(|(cut, records, first)| {
                self.cut_head_locked(&stem, cut, &first, None)
                    .map(|done| (done, records))
            });
            match cut {
                Ok((true, records)) => dropped += records,
                // начало файла между чтением и срезом убрал другой `serve`: размер — с диска, и
                // заново; повторяется — дальше не режем (цикл не крутится на месте)
                Ok((false, _)) => {
                    raced += 1;
                    if raced > TRIM_RACES {
                        break;
                    }
                    if !self.adopt(&stem) {
                        self.forget(&stem);
                    }
                }
                // файл не читается или не переписывается — удаляется целиком (оглавление в любом
                // случае его забывает: цикл не крутится на месте); отброшено — его записи
                Err(_) => {
                    dropped += file_records(&path);
                    let _ = std::fs::remove_file(&path);
                    self.forget(&stem);
                }
            }
        }
        dropped
    }
}

/// Копия остатка `tmp`, снятая без блокировки с `from` до `upto`, всё ещё — начало остатка
/// исходного `src` (решение контроллера M9.1): длина `upto − from` и последние до [`COPY_CHECK`]
/// байт совпадают с исходным в `[upto − k, upto)`. Исходный могли переписать между копией и
/// блокировкой (срез другим `serve` с той же первой строкой, правка хвоста при открытии).
/// Не читается — не совпадает.
fn copy_matches(tmp: &Path, src: &mut File, from: u64, upto: u64) -> bool {
    let mut check = || -> std::io::Result<bool> {
        let mut t = File::open(tmp)?;
        let n = upto - from;
        if t.metadata()?.len() != n {
            return Ok(false);
        }
        let k = n.min(COPY_CHECK);
        let (mut a, mut b) = (vec![0u8; k as usize], vec![0u8; k as usize]);
        t.seek(SeekFrom::Start(n - k))?;
        t.read_exact(&mut a)?;
        src.seek(SeekFrom::Start(upto - k))?;
        src.read_exact(&mut b)?;
        Ok(a == b)
    };
    check().unwrap_or(false)
}

/// Записей в файле `path` ([`line_records`] по строкам, хвост без `\n` — тоже строка); не
/// читается с начала — одна, прочитанное до сбоя — в счёт.
fn file_records(path: &Path) -> u64 {
    let Ok(f) = File::open(path) else {
        return 1;
    };
    let mut r = BufReader::new(f);
    let (mut line, mut n) = (Vec::new(), 0);
    loop {
        line.clear();
        match r.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => n += line_records(&line),
            Err(_) => break,
        }
    }
    n.max(1)
}

/// Файл `f` (с начала) начинается строкой `first` (с `\n`); `first` пуст — да.
fn starts_with_line(f: &mut File, first: &[u8]) -> std::io::Result<bool> {
    if first.is_empty() {
        return Ok(true);
    }
    f.seek(SeekFrom::Start(0))?;
    let mut head = vec![0u8; first.len()];
    let mut got = 0;
    while got < head.len() {
        match f.read(&mut head[got..])? {
            0 => return Ok(false),
            n => got += n,
        }
    }
    Ok(head == first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn line(t: u64, i: usize) -> String {
        format!(r#"{{"t":{t},"i":{i},"pad":"{}"}}"#, "x".repeat(80))
    }

    impl Appended {
        /// Отброшенное; запись не удалась или блокировка не взята — паника.
        fn unwrap(self) -> u64 {
            if let Some((e, _)) = self.failed {
                panic!("запись спула не удалась: {e}");
            }
            assert!(self.busy.is_none(), "блокировка спула не взята");
            self.dropped
        }
    }

    /// Решение контроллера M9.1: место освобождено, а запись не удалась — отброшенное старое
    /// всё равно в итоге, незаписанные строки — отдельно.
    #[test]
    fn spool_append_failure_keeps_trim_count() {
        let home = tmp("proxy-spool-fail");
        let mut s = Spool::open(home.join("spool"));
        let line_len = line(1, 0).len() as u64 + 1;
        let max = 3 * line_len;
        let old: Vec<String> = (0..3).map(|i| line(1, i)).collect();
        s.append("aaaa", &old, 1, max).unwrap();
        // на месте файла — каталог: открыть на дописывание нельзя
        std::fs::create_dir_all(s.path("bbbb")).unwrap();
        let done = s.append("bbbb", &[line(2, 9)], 2, max);
        assert_eq!(done.dropped, 1, "старейшая строка убрана до записи");
        let (_, lost) = done.failed.expect("запись не удалась");
        assert_eq!(lost, 1);
        assert!(!s.has("bbbb"));
        assert_eq!(s.total, 2 * line_len);
    }

    /// Решение контроллера M9.1: пересмотр — файл другого процесса входит в оглавление, рост
    /// известного замечен, исчезнувший забыт; `adopt` — один файл; служебные файлы не в счёт.
    #[test]
    fn spool_rescan_sees_foreign_files() {
        let home = tmp("proxy-spool-rescan");
        let dir = home.join("spool");
        let mut s = Spool::open(dir.clone());
        assert!(!s.rescan(), "каталога ещё нет");
        s.append("aaaa", &[line(5, 0)], 5, u64::MAX).unwrap();
        assert!(!s.rescan(), "своё — без изменений");
        let foreign = format!("{}\n", line(3, 1));
        std::fs::write(dir.join("bbbb.jsonl"), &foreign).unwrap();
        std::fs::write(dir.join(".bbbb.jsonl.1.2.tmp"), "остаток").unwrap();
        std::fs::write(dir.join("cccc.jsonl"), "").unwrap();
        assert!(s.rescan());
        assert!(s.has("bbbb") && !s.has("cccc"));
        assert_eq!(s.files["bbbb"].first_t, 3);
        assert_eq!(s.by_age()[0], "bbbb");
        assert!(!s.rescan(), "второй раз — ничего нового");
        // дописывание после среза может вернуть прежний размер: заметить по времени изменения
        let path = dir.join("aaaa.jsonl");
        let changed = format!("{}\n", line(5, 9));
        assert_eq!(
            changed.len() as u64,
            std::fs::metadata(&path).unwrap().len()
        );
        std::fs::write(&path, changed).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert!(
            s.rescan(),
            "тот же размер, новое время изменения — новая досылка"
        );
        assert!(!s.rescan());
        // известный файл дописали со стороны
        let mut f = append_options().open(dir.join("aaaa.jsonl")).unwrap();
        writeln!(f, "{}", line(6, 2)).unwrap();
        drop(f);
        assert!(s.rescan());
        let on_disk = |n: &str| std::fs::metadata(dir.join(n)).unwrap().len();
        assert_eq!(s.total, on_disk("aaaa.jsonl") + on_disk("bbbb.jsonl"));
        // исчезнувший — забыт
        std::fs::remove_file(dir.join("bbbb.jsonl")).unwrap();
        assert!(!s.rescan());
        assert!(!s.has("bbbb"));
        assert_eq!(s.total, on_disk("aaaa.jsonl"));
        // один файл: есть на диске — в оглавлении, нет — `false`
        std::fs::write(dir.join("dddd.jsonl"), &foreign).unwrap();
        assert!(s.adopt("dddd"));
        assert_eq!(s.files["dddd"].bytes, foreign.len() as u64);
        assert!(!s.adopt("eeee"));
        assert!(!s.has("eeee"));
    }

    /// §8.2: спул сверх предела — удаляются старейшие строки (файлы по времени первой строки),
    /// счёт — в записях (у пачки расхода — её строки); остаток не больше предела.
    #[test]
    fn spool_trim_oldest() {
        let home = tmp("proxy-spool-trim");
        let mut s = Spool::open(home.join("spool"));
        let old: Vec<String> = (0..3).map(|i| line(100, i)).collect();
        let new: Vec<String> = (3..6).map(|i| line(200, i)).collect();
        s.append("bbbb", &new, 200, u64::MAX).unwrap();
        s.append("aaaa", &old, 100, u64::MAX).unwrap();
        let usage = r#"{"t":300,"batch":{"rows":[{},{}],"batch_id":"b1"}}"#.to_string();
        s.append("usage", std::slice::from_ref(&usage), 300, u64::MAX)
            .unwrap();
        let line_len = old[0].len() as u64 + 1;
        let max = s.total - 4 * line_len;
        assert_eq!(s.trim(max), 4);
        assert!(s.total <= max);
        assert!(!s.has("aaaa"));
        let rest = std::fs::read_to_string(s.path("bbbb")).unwrap();
        assert_eq!(rest.lines().count(), 2);
        assert!(rest.lines().next().unwrap().contains(r#""i":4"#), "{rest}");
        // остаток: две строки шагов и пачка расхода из двух строк — четыре записи
        assert_eq!(s.trim(0), 4);
        assert!(s.is_empty());
        // оглавление после перезапуска — с диска
        s.append("cccc", &old, 100, u64::MAX).unwrap();
        let again = Spool::open(s.dir.clone());
        assert_eq!(again.total, s.total);
        assert_eq!(again.files["cccc"].first_t, 100);
    }

    /// Решение контроллера M9.1: место освобождается до записи — файл на диске не больше
    /// предела ни после какой записи; строки, которым места нет и в пустом спуле, отброшены
    /// старейшие из них.
    #[test]
    fn spool_append_within_cap() {
        let home = tmp("proxy-spool-cap");
        let mut s = Spool::open(home.join("spool"));
        let line_len = line(1, 0).len() as u64 + 1;
        let max = 3 * line_len + line_len / 2;
        let mut dropped = 0;
        for i in 0..10 {
            dropped += s.append("aaaa", &[line(i, i as usize)], i, max).unwrap();
            let len = std::fs::metadata(s.path("aaaa")).unwrap().len();
            assert!(len <= max, "{len} > {max} после строки {i}");
            assert_eq!(len, s.total);
        }
        assert_eq!(dropped, 7);
        let text = std::fs::read_to_string(s.path("aaaa")).unwrap();
        let kept: Vec<&str> = text.lines().collect();
        assert_eq!(kept.len(), 3);
        assert!(kept[0].contains(r#""i":7"#), "{text}");
        // пачка больше предела: остаются её последние строки, спул — только они
        let batch: Vec<String> = (20..25).map(|i| line(50, i)).collect();
        assert_eq!(s.append("bbbb", &batch, 50, max).unwrap(), 3 + 2);
        assert!(!s.has("aaaa"));
        let text = std::fs::read_to_string(s.path("bbbb")).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.lines().next().unwrap().contains(r#""i":22"#), "{text}");
        assert!(s.total <= max);
    }

    /// Принятый из каталога старый файл с оборванным хвостом режется под блокировкой; свежий хвост
    /// может дописывать прежний `serve`, поэтому остаётся до следующего пересмотра.
    #[test]
    fn spool_adopt_cuts_only_stale_partial_tail() {
        let home = tmp("proxy-spool-adopt-partial");
        let dir = home.join("spool");
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Spool::open(dir.clone());
        let whole = format!("{}\n", line(10, 0));
        let old = dir.join("aaaa.jsonl");
        std::fs::write(&old, format!("{whole}{{\"t\":10")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        let fresh = dir.join("bbbb.jsonl");
        std::fs::write(&fresh, format!("{whole}{{\"t\":10")).unwrap();
        assert!(s.adopt("aaaa"));
        assert!(s.adopt("bbbb"));
        assert_eq!(std::fs::read_to_string(old).unwrap(), whole);
        assert!(
            std::fs::read_to_string(fresh)
                .unwrap()
                .ends_with("{\"t\":10")
        );
        s.append("aaaa", &[line(11, 1)], 11, u64::MAX).unwrap();
        assert_eq!(
            std::fs::read_to_string(s.path("aaaa"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    /// Открытие: недописанная последняя строка отрезается до последнего `\n`; файл без целых
    /// строк и пустой файл удаляются; временный файл моложе часа остаётся.
    #[test]
    fn spool_open_cuts_partial_tail() {
        let home = tmp("proxy-spool-open");
        let dir = home.join("spool");
        std::fs::create_dir_all(&dir).unwrap();
        let whole = format!("{}\n{}\n", line(10, 0), line(10, 1));
        std::fs::write(dir.join("aaaa.jsonl"), format!("{whole}{{\"t\":10,\"i\":2")).unwrap();
        std::fs::write(dir.join("bbbb.jsonl"), "{\"t\":5,\"обрыв").unwrap();
        std::fs::write(dir.join("cccc.jsonl"), "").unwrap();
        // хвост длиннее блока чтения — `\n` ищется дальше от конца
        let long = format!("{}\n{}", line(20, 0), "y".repeat(3 * TAIL_BLOCK));
        std::fs::write(dir.join("dddd.jsonl"), &long).unwrap();
        let tmp_file = dir.join(".aaaa.jsonl.1.2.tmp");
        std::fs::write(&tmp_file, "остаток").unwrap();
        let mut s = Spool::open(dir.clone());
        assert_eq!(
            std::fs::read_to_string(dir.join("aaaa.jsonl")).unwrap(),
            whole
        );
        assert!(!dir.join("bbbb.jsonl").exists());
        assert!(!dir.join("cccc.jsonl").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("dddd.jsonl")).unwrap(),
            format!("{}\n", line(20, 0))
        );
        assert!(tmp_file.exists(), "временный файл моложе часа не удаляется");
        assert_eq!(s.files.len(), 2);
        assert_eq!(s.total, whole.len() as u64 + line(20, 0).len() as u64 + 1);
        // дописанная строка не сливается с обрезанным хвостом
        s.append("aaaa", &[line(11, 3)], 11, u64::MAX).unwrap();
        let text = std::fs::read_to_string(dir.join("aaaa.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(
            text.lines()
                .all(|l| serde_json::from_str::<Value>(l).is_ok()),
            "{text}"
        );
    }

    /// Решение контроллера M9.1 (передача, два `serve` на одном спуле): оба прочитали начало
    /// файла и дослали его; первый срез убирает его, второй по устаревшему `from` не режет —
    /// строки, дописанные прежним `serve` после чтения, целы.
    #[test]
    fn spool_cut_head_checks_first_line() {
        let home = tmp("proxy-spool-cut-race");
        let dir = home.join("spool");
        let mut new_serve = Spool::open(dir.clone());
        new_serve
            .append("aaaa", &[line(1, 0), line(1, 1), line(1, 2)], 1, u64::MAX)
            .unwrap();
        let mut other = Spool::open(dir.clone());
        let first = format!("{}\n", line(1, 0));
        let done = 2 * first.len() as u64;
        // прежний `serve` дописывает (без предела и среза)
        other.append("aaaa", &[line(2, 3)], 2, u64::MAX).unwrap();
        assert!(new_serve.cut_head("aaaa", done, first.as_bytes()).unwrap());
        let left = format!("{}\n{}\n", line(1, 2), line(2, 3));
        let path = dir.join("aaaa.jsonl");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), left);
        assert_eq!(new_serve.total, left.len() as u64);
        // повторный срез с тем же устаревшим началом — без действия
        assert!(!other.cut_head("aaaa", done, first.as_bytes()).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), left);
        // срез всего файла по его настоящей первой строке — файл удалён
        let now_first = format!("{}\n", line(1, 2));
        assert!(
            new_serve
                .cut_head("aaaa", left.len() as u64, now_first.as_bytes())
                .unwrap()
        );
        assert!(!path.exists());
        assert!(new_serve.is_empty());
    }

    /// Решение контроллера M9.1: блокировка спула занята — дописывание не пишет (`busy` — с
    /// какой строки не записано), срез отвечает `WouldBlock`, файл не трогает и копию остатка
    /// убирает, `trim` не режет; освобождена — всё как обычно.
    #[test]
    fn spool_busy_lock_skips() {
        let home = tmp("proxy-spool-busy");
        let dir = home.join("spool");
        let mut s = Spool::open(dir.clone());
        s.append("aaaa", &[line(1, 0), line(1, 1)], 1, u64::MAX)
            .unwrap();
        let before = std::fs::read_to_string(s.path("aaaa")).unwrap();
        let held = try_lock_file(&home.join("spool.lock")).unwrap().unwrap();
        let usage = r#"{"t":2,"batch":{"rows":[{},{},{}],"batch_id":"b1"}}"#.to_string();
        let done = s.append("aaaa", &[line(2, 2), usage], 2, u64::MAX);
        assert!(done.failed.is_none());
        assert_eq!((done.dropped, done.busy), (0, Some(0)));
        let first = format!("{}\n", line(1, 0));
        let e = s
            .cut_head("aaaa", first.len() as u64, first.as_bytes())
            .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
        // копия остатка, сделанная без блокировки, убрана
        let tmps = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(tmps, 0);
        assert_eq!(s.trim(0), 0);
        assert_eq!(std::fs::read_to_string(s.path("aaaa")).unwrap(), before);
        drop(held);
        assert!(
            s.cut_head("aaaa", first.len() as u64, first.as_bytes())
                .unwrap()
        );
        assert_eq!(s.append("aaaa", &[line(3, 3)], 3, u64::MAX).unwrap(), 0);
        assert_eq!(
            std::fs::read_to_string(s.path("aaaa")).unwrap(),
            format!("{}\n{}\n", line(1, 1), line(3, 3))
        );
    }

    /// Решение контроллера M9.1 (окно после среза): один поток дописывает в цикле, другой режет
    /// досланное начало — каждая записанная строка либо срезана после чтения, либо осталась в
    /// файле; ни одна не потеряна и не удвоена.
    #[test]
    fn spool_lock_closes_cut_window() {
        const N: usize = 2000;
        let home = tmp("proxy-spool-lock-race");
        let dir = home.join("spool");
        let path = dir.join("aaaa.jsonl");
        let w_dir = dir.clone();
        let writer = std::thread::spawn(move || {
            let mut s = Spool::open(w_dir);
            let mut written = Vec::new();
            for i in 0..N {
                let l = line(1, i);
                let done = s.append("aaaa", std::slice::from_ref(&l), 1, u64::MAX);
                assert!(done.failed.is_none(), "{:?}", done.failed);
                if done.busy.is_none() {
                    written.push(l);
                }
            }
            written
        });
        let mut cutter = Spool::open(dir.clone());
        let mut consumed: Vec<String> = Vec::new();
        let mut cuts = 0;
        loop {
            let finished = writer.is_finished();
            if let Ok(text) = std::fs::read(&path)
                && let Some(end) = text.iter().rposition(|b| *b == b'\n').map(|i| i + 1)
            {
                // только целые строки: последнюю, возможно, ещё пишут
                let head = &text[..end];
                let first_end = head.iter().position(|b| *b == b'\n').unwrap() + 1;
                if cutter
                    .cut_head("aaaa", end as u64, &head[..first_end])
                    .unwrap_or(false)
                {
                    cuts += 1;
                    consumed.extend(String::from_utf8_lossy(head).lines().map(str::to_string));
                }
            }
            if finished {
                break;
            }
        }
        let mut written = writer.join().unwrap();
        let rest = std::fs::read_to_string(&path).unwrap_or_default();
        consumed.extend(rest.lines().map(str::to_string));
        consumed.sort();
        written.sort();
        assert!(cuts > 0, "срезов не было");
        assert_eq!(consumed.len(), written.len(), "потеряно или удвоено");
        assert_eq!(consumed, written);
    }

    /// Решение контроллера M9.1 (пересмотр): срез большого файла копирует остаток без блокировки,
    /// а дописывание рядом ждёт её недолго (2 мс) и, не дождавшись, повторяет те же строки по
    /// порядку, как поток записи. После среза в файле — ровно дописанные строки, по порядку: ни
    /// одна не потеряна и не удвоена.
    #[test]
    fn spool_cut_big_file_while_appending() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        const WAIT: Duration = Duration::from_millis(2);
        let home = tmp("proxy-spool-cut-big");
        let dir = home.join("spool");
        let mut s = Spool::open(dir.clone());
        // досланное начало — около 16 МиБ
        let head: Vec<String> = (0..150_000).map(|i| line(1, i)).collect();
        s.append("aaaa", &head, 1, u64::MAX).unwrap();
        let from = s.total;
        let first = format!("{}\n", head[0]);
        drop(head);
        let (stop, cutting) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let (busy, during) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (w_stop, w_cutting, w_busy, w_during) = (
            Arc::clone(&stop),
            Arc::clone(&cutting),
            Arc::clone(&busy),
            Arc::clone(&during),
        );
        let w_dir = dir.clone();
        let writer = std::thread::spawn(move || {
            let mut w = Spool::open(w_dir);
            let (mut written, mut queue) = (Vec::new(), std::collections::VecDeque::new());
            let mut i = 1_000_000;
            loop {
                let stopping = w_stop.load(Ordering::SeqCst);
                if stopping && queue.is_empty() {
                    break;
                }
                if !stopping {
                    queue.push_back(line(2, i));
                    i += 1;
                }
                let batch: Vec<String> = queue.iter().cloned().collect();
                let done = w.append_within("aaaa", &batch, 2, u64::MAX, WAIT);
                assert!(done.failed.is_none(), "{:?}", done.failed);
                let n = done.busy.unwrap_or(batch.len());
                if done.busy.is_some() {
                    w_busy.fetch_add(1, Ordering::Relaxed);
                }
                for _ in 0..n {
                    written.push(queue.pop_front().unwrap());
                }
                if n > 0 && w_cutting.load(Ordering::SeqCst) {
                    w_during.fetch_add(n as u64, Ordering::Relaxed);
                }
            }
            written
        });
        // дописывание уже идёт
        while std::fs::metadata(s.path("aaaa")).map_or(0, |m| m.len()) == from {
            std::thread::sleep(Duration::from_millis(1));
        }
        cutting.store(true, Ordering::SeqCst);
        let t0 = Instant::now();
        let cut = loop {
            match s.cut_head("aaaa", from, first.as_bytes()) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                other => break other,
            }
        };
        let took = t0.elapsed();
        cutting.store(false, Ordering::SeqCst);
        assert!(cut.unwrap(), "срез не сделан");
        std::thread::sleep(Duration::from_millis(20));
        stop.store(true, Ordering::SeqCst);
        let written = writer.join().unwrap();
        eprintln!(
            "ZAM_TIMING срез 16 МиБ при дописывании: {took:?}, дописано за срез — {}, \
             блокировка занята — {} раз",
            during.load(Ordering::Relaxed),
            busy.load(Ordering::Relaxed)
        );
        let text = std::fs::read_to_string(s.path("aaaa")).unwrap();
        let rest: Vec<&str> = text.lines().collect();
        assert_eq!(rest.len(), written.len(), "потеряно или удвоено");
        assert!(rest.iter().zip(&written).all(|(a, b)| a == b), "порядок");
    }

    /// Решение контроллера M9.1 (повторная рецензия задачи 10, N5): остаток скопирован без
    /// блокировки, а до неё файл переписан с той же первой строкой и не короче — конец копии не
    /// совпал с исходным, и остаток копируется с `from` заново: в файле — остаток нового
    /// содержимого, не устаревшая копия.
    #[test]
    fn spool_cut_recopies_when_source_rewritten() {
        let dir = tmp("proxy-spool-cut-rewritten").join("spool");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("aaaa.jsonl");
        let body = |tag: usize| -> String {
            (0..60)
                .map(|i| format!("{}\n", line(1, if i == 0 { 0 } else { tag + i })))
                .collect()
        };
        let old = body(1000);
        std::fs::write(&path, &old).unwrap();
        let mut s = Spool::open(dir.clone());
        let first = format!("{}\n", line(1, 0));
        // граница десятой строки: длины строк старого и нового содержимого совпадают
        let from: u64 = old.lines().take(10).map(|l| l.len() as u64 + 1).sum();
        let upto = old.len() as u64;
        // копия без блокировки — со старого содержимого
        let tmp_path = s.tmp_path("aaaa");
        std::fs::write(&tmp_path, &old.as_bytes()[from as usize..]).unwrap();
        // файл переписан: та же первая строка и длина, другие строки
        let new = body(5000);
        assert_eq!(new.len(), old.len());
        std::fs::write(&path, &new).unwrap();
        assert!(
            s.cut_head_locked(
                "aaaa",
                from,
                first.as_bytes(),
                Some((tmp_path.clone(), upto))
            )
            .unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            new[from as usize..],
            "остаток — нового содержимого"
        );
        assert!(!tmp_path.exists(), "устаревшая копия убрана");
        // совпадает — докопируется только хвост
        let tail = format!("{}\n", line(2, 9));
        let now = std::fs::read_to_string(&path).unwrap();
        let first = format!("{}\n", now.lines().next().unwrap());
        let copied = now.as_bytes()[first.len()..].to_vec();
        let tmp_path = s.tmp_path("aaaa");
        std::fs::write(&tmp_path, &copied).unwrap();
        std::fs::write(&path, format!("{now}{tail}")).unwrap();
        let from = first.len() as u64;
        let upto = now.len() as u64;
        assert!(
            s.cut_head_locked("aaaa", from, first.as_bytes(), Some((tmp_path, upto)))
                .unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}{tail}", &now[first.len()..])
        );
    }

    /// M7 рецензии: файл, удалённый целиком, отброшен по числу записей (пачка расхода — её
    /// строки, хвост без `\n` — тоже строка).
    #[test]
    fn file_records_counts_batches() {
        let home = tmp("proxy-spool-file-records");
        let path = home.join("x.jsonl");
        let usage = r#"{"t":2,"batch":{"rows":[{},{},{}],"batch_id":"b1"}}"#;
        let text = format!("{}\n{usage}\n{}", line(1, 0), line(1, 1));
        std::fs::write(&path, text).unwrap();
        assert_eq!(file_records(&path), 5);
        assert_eq!(file_records(&home.join("нет.jsonl")), 1);
    }
}
