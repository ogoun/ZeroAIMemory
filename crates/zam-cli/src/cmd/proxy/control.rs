//! Управление посредником (M9.1 §7.1, §9.1, §10.3): ключ установки, `run.json`, счётчики и
//! управляющие пути `/_zam/*`.
//!
//! - Ключ установки [`ensure_key`] — 32 hex-символа (128 бит, `zam_core::token::random_hex`) в
//!   `~/.zeroaimemory/proxy/key`; на Unix права `0600`, на Windows — ACL профиля по умолчанию.
//!   Ключ сравнивается за постоянное время ([`key_matches`]).
//! - `run.json` ([`RunInfo`]) пишет `serve` после захвата порта; читают надзиратель и
//!   `zam proxy status` (задачи 10, 11). Время создания `serve` и надзирателя — в нём же (мс, а на
//!   Linux и тики от загрузки с меткой загрузки): по нему остановка узнаёт свой процесс, pid мог
//!   достаться другому (решение контроллера M9.1).
//! - Управляющие пути ([`route`]) — только с заголовком `X-Zam-Proxy-Key`: без него или с чужим
//!   ключом — 403 на любой путь `/_zam/…`. Запрос может нести 32 hex-символа в
//!   `X-Zam-Proxy-Nonce`; ответ, включая ошибку, тогда подписывается HMAC-SHA256 этого значения
//!   на ключе установки и несёт подпись в `X-Zam-Proxy-Proof`. Надзиратель требует подпись: чужой
//!   HTTP-сервер на занятом порту не выдаёт себя за посредник. `GET /_zam/health` —
//!   `{"zam":"proxy","version","pid"}`, `GET /_zam/status` — счётчики [`Stats`], запросы к модели
//!   ([`Traffic`]: `classes`, `upstream_errors`) и объект `record` потока записи
//!   ([`RecordStats`]), `POST /_zam/drain` — 202 и закрытие приёма. Их читает `zam proxy status`.
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::http::{ReqHead, error_json};
use super::paths::ProxyPaths;
use super::record::RecordStats;
use crate::cmd::hook::cache::{private_options, write_atomic};
use crate::cmd::hook::procs::StartMark;

/// Версия посредника в `/_zam/health` и `run.json`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Заголовок ключа установки управляющих путей.
pub const KEY_HEADER: &str = "X-Zam-Proxy-Key";
/// Одноразовое значение запроса, которое подписывает посредник.
pub const NONCE_HEADER: &str = "X-Zam-Proxy-Nonce";
/// HMAC-SHA256 от одноразового значения на ключе установки.
pub const PROOF_HEADER: &str = "X-Zam-Proxy-Proof";
/// Префикс управляющих путей.
pub const PREFIX: &str = "/_zam/";
/// Длина ключа установки, hex-символов.
const KEY_LEN: usize = 32;
/// Предел читаемого `run.json`, байт.
const RUN_MAX: u64 = 64 * 1024;
/// Срок ожидания ключа, который создаёт другой процесс по запасному пути [`ensure_key`]
/// **[решение исполнителя M9.1]**.
const KEY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// `run.json`: процесс `serve`, его надзиратель, порт, версия, время запуска (RFC 3339 UTC) и
/// время создания процессов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    pub serve_pid: u32,
    pub supervisor_pid: Option<u32>,
    pub port: u16,
    pub version: String,
    pub started_at: String,
    /// Время создания процесса `serve`, мс от эпохи (`procs::probe`); не прочиталось — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve_created: Option<u64>,
    /// Время создания надзирателя, мс от эпохи; не прочиталось — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_created: Option<u64>,
    /// Linux — время создания `serve` в тиках от загрузки (`ProcInfo::start_ticks`): от часов не
    /// зависит (решение контроллера M9.1); прочие ОС — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve_start_ticks: Option<u64>,
    /// Linux — время создания надзирателя в тиках от загрузки; прочие ОС — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_start_ticks: Option<u64>,
    /// Метка среды и загрузки (`procs::host_id`: Linux — `boot_id` и пространство pid): тики
    /// сверяются только в той же загрузке; не прочиталась — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl RunInfo {
    /// Время создания `serve` из записи.
    pub fn serve_mark(&self) -> StartMark {
        StartMark {
            ms: self.serve_created,
            ticks: self.serve_start_ticks,
        }
    }

    /// Время создания надзирателя из записи.
    pub fn supervisor_mark(&self) -> StartMark {
        StartMark {
            ms: self.supervisor_created,
            ticks: self.supervisor_start_ticks,
        }
    }

    /// Записать время создания надзирателя `m`.
    pub fn set_supervisor_mark(&mut self, m: StartMark) {
        self.supervisor_created = m.ms;
        self.supervisor_start_ticks = m.ticks;
    }
}

/// Записать `run.json` атомарно (временный файл рядом и `rename`; каталог создаётся).
pub fn write_run(p: &ProxyPaths, r: &RunInfo) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(r).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_atomic(&p.run_json(), &bytes)
}

/// `run.json`; нет файла, он больше 64 КиБ или не разбирается — `None`.
pub fn read_run(p: &ProxyPaths) -> Option<RunInfo> {
    let text = zam_core::fsx::read_small_text(&p.run_json(), RUN_MAX)?;
    serde_json::from_str(&text).ok()
}

/// Ключ установки: есть — прочитать, нет — создать (`random_hex(16)`). Два процесса, создающие
/// ключ одновременно, получают один и тот же: новый ключ пишется во временный файл и
/// связывается с `key` жёсткой ссылкой, которая не заменяет существующий файл
/// **[решение исполнителя M9.1]** (`rename` заменил бы ключ, уже выданный другому процессу).
/// ФС без жёстких ссылок (FAT, часть сетевых) — запасной путь: файл ключа создаётся сразу
/// (`create_new`, тоже без замены). Файл не из 32 hex-символов — `InvalidData`: молча сменить ключ
/// значило бы отрезать агентов, в настройках которых записан прежний.
pub fn ensure_key(p: &ProxyPaths) -> std::io::Result<String> {
    ensure_key_with(p, |from, to| std::fs::hard_link(from, to))
}

/// [`ensure_key`] со связыванием временного файла с `key` функцией `link`.
fn ensure_key_with(
    p: &ProxyPaths,
    link: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<String> {
    match read_key(p) {
        Ok(Some(k)) => return Ok(k),
        Ok(None) => {}
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return read_existing(p),
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(&p.root)?;
    let key = zam_core::token::random_hex(KEY_LEN / 2);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = p
        .root
        .join(format!(".key.{}.{nanos}.tmp", std::process::id()));
    let written = (|| {
        let mut f = private_options().open(&tmp)?;
        f.write_all(key.as_bytes())?;
        f.sync_all()
    })();
    let linked = written.and_then(|()| link(&tmp, &p.key()));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(key),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_existing(p),
        // жёсткой ссылки нет (или временный файл не записался) — файл ключа напрямую
        Err(_) => create_key_file(p, &key),
    }
}

/// Запасной путь [`ensure_key`]: файл ключа создаётся без замены существующего (`create_new`);
/// запись не удалась — файл удаляется (иначе следующий запуск счёл бы ключ повреждённым).
fn create_key_file(p: &ProxyPaths, key: &str) -> std::io::Result<String> {
    let mut o = private_options();
    o.create_new(true);
    let mut f = match o.open(p.key()) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return read_existing(p),
        Err(e) => return Err(e),
    };
    match f.write_all(key.as_bytes()).and_then(|()| f.sync_all()) {
        Ok(()) => Ok(key.to_string()),
        Err(e) => {
            drop(f);
            let _ = std::fs::remove_file(p.key());
            Err(e)
        }
    }
}

/// Ключ, который создал другой процесс: по запасному пути файл появляется пустым и дописывается —
/// неверный формат перечитывается до [`KEY_WAIT`].
fn read_existing(p: &ProxyPaths) -> std::io::Result<String> {
    let until = std::time::Instant::now() + KEY_WAIT;
    loop {
        match read_key(p) {
            Ok(Some(k)) => return Ok(k),
            Ok(None) => return Err(bad_key(p)),
            Err(e)
                if e.kind() == std::io::ErrorKind::InvalidData
                    && std::time::Instant::now() < until =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Ключ установки из файла: нет файла — `None`; не UTF-8 или не 32 hex-символа — `InvalidData`
/// «повреждён»; прочие ошибки ввода-вывода — как есть.
pub(crate) fn read_key(p: &ProxyPaths) -> std::io::Result<Option<String>> {
    let mut text = String::new();
    match std::fs::File::open(p.key()) {
        Ok(f) => {
            f.take(1024).read_to_string(&mut text).map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    bad_key(p)
                } else {
                    e
                }
            })?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let k = text.trim();
    if k.len() == KEY_LEN && k.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(Some(k.to_string()))
    } else {
        Err(bad_key(p))
    }
}

fn bad_key(p: &ProxyPaths) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "{} повреждён: нужно 32 hex-символа (удалите файл и включите агентов снова: zam proxy \
             enable)",
            p.key().display()
        ),
    )
}

/// Равенство байт за постоянное время (длина ключа не секрет: при разной длине — сразу `false`).
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y));
    std::hint::black_box(diff) == 0
}

/// Присланный ключ `sent` (пробелы по краям отброшены) совпадает с ключом установки `key`.
pub(crate) fn key_matches(sent: Option<&[u8]>, key: &str) -> bool {
    sent.is_some_and(|s| ct_eq(s.trim_ascii(), key.as_bytes()))
}

/// Подпись HMAC-SHA256 одноразового значения на ключе установки.
pub(crate) fn proof(key: &str, nonce: &str) -> String {
    let mut block = [0u8; 64];
    let key = key.as_bytes();
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let digest = |pad: u8| {
        let mut h = Sha256::new();
        h.update(block.map(|b| b ^ pad));
        h
    };
    let mut inner = digest(0x36);
    inner.update(nonce.as_bytes());
    let mut outer = digest(0x5c);
    outer.update(inner.finalize());
    outer
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Подпись ответа на запрос `head`; неподходящее одноразовое значение не подписывается.
pub(crate) fn reply_proof(head: &ReqHead, key: &str) -> Option<String> {
    let nonce = std::str::from_utf8(head.header(NONCE_HEADER)?.trim_ascii()).ok()?;
    (nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit())).then(|| proof(key, nonce))
}

/// Присланная подпись соответствует одноразовому значению запроса.
pub(crate) fn proof_matches(sent: Option<&[u8]>, key: &str, nonce: &str) -> bool {
    sent.is_some_and(|s| ct_eq(s.trim_ascii(), proof(key, nonce).as_bytes()))
}

/// Счётчики посредника для `/_zam/status`.
#[derive(Debug, Default)]
pub struct Stats {
    /// Открытые соединения (предел — 256), включая соединение запроса `/_zam/status`.
    pub active: AtomicUsize,
    /// Принятые соединения с запуска.
    pub connections: AtomicU64,
    /// Соединения сверх предела, получившие 503.
    pub rejected: AtomicU64,
    /// Запросы с разобранными заголовками.
    pub requests: AtomicU64,
    /// Сбои обработки: неверный запрос (400, 413, 431), обрыв или срок чтения, ответ не
    /// отправлен. Ответы 403 и 404 — не сбои.
    pub errors: AtomicU64,
}

impl Stats {
    /// Счётчики JSON-объектом.
    pub fn json(&self) -> Value {
        json!({
            "connections": self.active.load(Ordering::SeqCst),
            "connections_total": self.connections.load(Ordering::Relaxed),
            "rejected": self.rejected.load(Ordering::Relaxed),
            "requests": self.requests.load(Ordering::Relaxed),
            "errors": self.errors.load(Ordering::Relaxed),
        })
    }
}

/// Добавить единицу к счётчику.
pub(crate) fn bump(c: &AtomicU64) {
    c.fetch_add(1, Ordering::Relaxed);
}

/// Наибольшее число разных классов в [`Traffic`]: незнакомые классы агента приходят исходной
/// строкой, их набор не ограничен — сверх предела счёт идёт под [`OTHER_CLASS`]
/// **[решение исполнителя M9.1]**.
pub const CLASSES_MAX: usize = 16;
/// Имя класса сверх [`CLASSES_MAX`].
pub const OTHER_CLASS: &str = "other";

/// Запросы к модели для `/_zam/status` (задача 11): по классам после разбора тела
/// (`super::pipeline`) и ошибки вверх — ответ посредника вместо ответа API модели (API
/// недоступен — 502, запрос не собран — 400) или тело ответа сверху оборвалось.
#[derive(Debug, Default)]
pub struct Traffic {
    /// Ошибки вверх.
    pub upstream_errors: AtomicU64,
    /// Разобранные запросы к модели по классу (`RequestClass::as_str`).
    classes: Mutex<BTreeMap<String, u64>>,
}

impl Traffic {
    /// Прибавить запрос класса `class` (сверх [`CLASSES_MAX`] разных — под [`OTHER_CLASS`]).
    pub fn count_class(&self, class: &str) {
        let mut m = self.classes.lock().unwrap_or_else(PoisonError::into_inner);
        let key = if m.contains_key(class) || m.len() < CLASSES_MAX {
            class
        } else {
            OTHER_CLASS
        };
        *m.entry(key.to_string()).or_default() += 1;
    }

    /// Поля `classes` и `upstream_errors` ответа `/_zam/status`.
    fn json(&self) -> Value {
        let classes = self
            .classes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        json!({
            "classes": classes,
            "upstream_errors": self.upstream_errors.load(Ordering::Relaxed),
        })
    }
}

/// Сведения процесса для `/_zam/status`.
pub(crate) struct Info<'a> {
    pub stats: &'a Stats,
    /// Запросы к модели ([`Traffic`]); нет — без полей `classes` и `upstream_errors`.
    pub traffic: Option<&'a Traffic>,
    /// Счётчики потока записи — объект `record` ([`super::record`]); нет — без него.
    pub record: Option<&'a RecordStats>,
    pub port: u16,
    pub started_at: &'a str,
    pub draining: bool,
}

/// Ответ управляющего пути.
#[derive(Debug)]
pub(crate) struct Reply {
    pub status: u16,
    pub body: Value,
    /// Заголовок `Allow` ответа 405.
    pub allow: Option<&'static str>,
    /// После ответа закрыть приём (`/_zam/drain`).
    pub drain: bool,
}

impl Reply {
    fn new(status: u16, body: Value) -> Reply {
        Reply {
            status,
            body,
            allow: None,
            drain: false,
        }
    }
}

/// Путь `path` — управляющий (`/_zam/…`).
pub(crate) fn is_control(path: &str) -> bool {
    path.starts_with(PREFIX) || path == "/_zam"
}

/// `{"zam":"proxy","version","pid"}`.
fn health() -> Value {
    json!({ "zam": "proxy", "version": VERSION, "pid": std::process::id() })
}

/// Ответ на управляющий запрос `head` (путь — [`is_control`]): ключ, путь, метод.
pub(crate) fn route(head: &ReqHead, key: &str, info: &Info) -> Reply {
    if !key_matches(head.header(KEY_HEADER), key) {
        return Reply::new(
            403,
            error_json(
                "forbidden",
                "нужен заголовок X-Zam-Proxy-Key с ключом установки (~/.zeroaimemory/proxy/key)",
            ),
        );
    }
    let (method, mut reply) = match head.path() {
        "/_zam/health" => ("GET", Reply::new(200, health())),
        "/_zam/status" => {
            let mut v = health();
            v["port"] = json!(info.port);
            v["started_at"] = json!(info.started_at);
            v["draining"] = json!(info.draining);
            if let (Some(o), Value::Object(s)) = (v.as_object_mut(), info.stats.json()) {
                o.extend(s);
            }
            if let (Some(o), Some(Value::Object(t))) =
                (v.as_object_mut(), info.traffic.map(Traffic::json))
            {
                o.extend(t);
            }
            if let Some(r) = info.record {
                v["record"] = r.json();
            }
            ("GET", Reply::new(200, v))
        }
        "/_zam/drain" => (
            "POST",
            Reply::new(202, json!({ "zam": "proxy", "draining": true })),
        ),
        _ => {
            return Reply::new(
                404,
                error_json("not_found", "неизвестный управляющий путь посредника"),
            );
        }
    };
    if head.method != method {
        return Reply {
            allow: Some(method),
            ..Reply::new(
                405,
                error_json("method_not_allowed", &format!("нужен метод {method}")),
            )
        };
    }
    reply.drain = head.path() == "/_zam/drain";
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn head(raw: &str) -> ReqHead {
        super::super::http::read_head(&mut raw.as_bytes())
            .unwrap()
            .unwrap()
    }

    /// §7.1: ключ создаётся один раз (32 hex-символа) и дальше читается тот же; повреждённый
    /// файл — ошибка, ключ не подменяется.
    #[test]
    fn ensure_key_once_and_stable() {
        let p = ProxyPaths::new(&tmp("proxy-key"));
        let k = ensure_key(&p).unwrap();
        assert_eq!(k.len(), 32);
        assert!(k.bytes().all(|b| b.is_ascii_hexdigit()), "{k}");
        assert_eq!(ensure_key(&p).unwrap(), k);
        assert_eq!(std::fs::read_to_string(p.key()).unwrap(), k);
        // временных файлов не остаётся
        let left: Vec<_> = std::fs::read_dir(&p.root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("key")]);
        std::fs::write(p.key(), "short").unwrap();
        let e = ensure_key(&p).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(p.key()).unwrap(), "short");
    }

    /// Пустой ключ другого процесса перечитывается до завершения его записи.
    #[test]
    fn ensure_key_waits_for_concurrent_write() {
        let p = ProxyPaths::new(&tmp("proxy-key-race"));
        std::fs::create_dir_all(&p.root).unwrap();
        std::fs::write(p.key(), "").unwrap();
        let path = p.key();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::fs::write(path, "0123456789abcdef0123456789abcdef").unwrap();
        });
        assert_eq!(ensure_key(&p).unwrap(), "0123456789abcdef0123456789abcdef");
        writer.join().unwrap();
    }

    /// Рецензия задачи 1, п. 5: ФС без жёстких ссылок — ключ создаётся напрямую (без замены
    /// существующего); следующие вызовы читают тот же; временных файлов не остаётся.
    #[test]
    fn ensure_key_without_hard_links() {
        let p = ProxyPaths::new(&tmp("proxy-key-nolink"));
        let no_link = |_: &Path, _: &Path| -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "жёстких ссылок нет",
            ))
        };
        let k = ensure_key_with(&p, no_link).unwrap();
        assert_eq!(k.len(), 32);
        assert!(k.bytes().all(|b| b.is_ascii_hexdigit()), "{k}");
        assert_eq!(std::fs::read_to_string(p.key()).unwrap(), k);
        assert_eq!(ensure_key_with(&p, no_link).unwrap(), k);
        assert_eq!(ensure_key(&p).unwrap(), k);
        let left: Vec<_> = std::fs::read_dir(&p.root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("key")]);
        // создание по запасному пути не заменяет существующий ключ
        std::fs::remove_file(p.key()).unwrap();
        std::fs::write(p.key(), "0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(
            create_key_file(&p, "fedcba9876543210fedcba9876543210").unwrap(),
            "0123456789abcdef0123456789abcdef"
        );
    }

    /// Рецензия задачи 1, п. 5: «повреждён» — только не UTF-8 и неверный формат; прочие ошибки
    /// ввода-вывода (каталог на месте файла ключа) — как есть, без совета удалить файл.
    #[test]
    fn read_key_errors_kept() {
        let p = ProxyPaths::new(&tmp("proxy-key-errors"));
        std::fs::create_dir_all(&p.root).unwrap();
        std::fs::write(p.key(), [0xff, 0xfe, 0x00, 0x41]).unwrap();
        let e = ensure_key(&p).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        assert!(e.to_string().contains("повреждён"), "{e}");
        std::fs::remove_file(p.key()).unwrap();
        std::fs::create_dir(p.key()).unwrap();
        let e = ensure_key(&p).unwrap_err();
        assert_ne!(e.kind(), std::io::ErrorKind::InvalidData, "{e}");
        assert!(!e.to_string().contains("повреждён"), "{e}");
    }

    /// Ключ: точное совпадение, пробелы по краям допустимы; другой, короче, пустой, без
    /// заголовка — нет.
    #[test]
    fn key_matches_exact() {
        let key = "0123456789abcdef0123456789abcdef";
        assert!(key_matches(Some(key.as_bytes()), key));
        assert!(key_matches(Some(format!(" {key} ").as_bytes()), key));
        assert!(!key_matches(Some(b"0123456789abcdef0123456789abcdee"), key));
        assert!(!key_matches(Some(&key.as_bytes()[..31]), key));
        assert!(!key_matches(Some(b""), key));
        assert!(!key_matches(None, key));
    }

    /// RFC 4231, пример 2: эталон независимо фиксирует ручную сборку HMAC-SHA256. Подпись
    /// принимается только для того одноразового значения, которое отправлено в запросе.
    #[test]
    fn response_proof_matches_rfc4231() {
        let key = "Jefe";
        assert_eq!(
            proof(key, "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(proof_matches(
            Some(b"5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
            key,
            "what do ya want for nothing?"
        ));
        assert!(!proof_matches(None, key, "what do ya want for nothing?"));
        assert!(!proof_matches(
            Some(b"5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
            key,
            "другой запрос"
        ));
        let long = "a".repeat(131);
        assert_eq!(proof(&long, "x").len(), 64);
    }

    /// Подпись выдаётся только для одного значения из 32 hex-символов.
    #[test]
    fn response_proof_nonce_shape() {
        let key = "0123456789abcdef0123456789abcdef";
        let nonce = "fedcba9876543210fedcba9876543210";
        let h = head(&format!(
            "GET /_zam/health HTTP/1.1\r\n{NONCE_HEADER}: {nonce}\r\n\r\n"
        ));
        assert_eq!(reply_proof(&h, key), Some(proof(key, nonce)));
        for bad in ["", "abc", "gggggggggggggggggggggggggggggggg"] {
            let h = head(&format!(
                "GET /_zam/health HTTP/1.1\r\n{NONCE_HEADER}: {bad}\r\n\r\n"
            ));
            assert_eq!(reply_proof(&h, key), None);
        }
    }

    /// §7.1: без ключа — 403 на любой `/_zam/…`; с ключом — health, status, drain по методам;
    /// неизвестный путь — 404, чужой метод — 405 с `Allow`.
    #[test]
    fn control_routes() {
        let key = "0123456789abcdef0123456789abcdef";
        let stats = Stats::default();
        let record = RecordStats::default();
        let traffic = Traffic::default();
        traffic.count_class("main");
        traffic.count_class("main");
        traffic.count_class("subagent");
        bump(&traffic.upstream_errors);
        let info = Info {
            stats: &stats,
            traffic: Some(&traffic),
            record: Some(&record),
            port: 7811,
            started_at: "2026-12-07T00:00:00Z",
            draining: false,
        };
        let r = route(&head("GET /_zam/health HTTP/1.1\r\n\r\n"), key, &info);
        assert_eq!(r.status, 403);
        let r = route(&head("GET /_zam/nope HTTP/1.1\r\n\r\n"), key, &info);
        assert_eq!(r.status, 403);
        let with = |m: &str, path: &str| {
            route(
                &head(&format!(
                    "{m} {path} HTTP/1.1\r\nx-zam-proxy-key: {key}\r\n\r\n"
                )),
                key,
                &info,
            )
        };
        let r = with("GET", "/_zam/health?x=1");
        assert_eq!(r.status, 200);
        assert_eq!(r.body["zam"], "proxy");
        assert_eq!(r.body["version"], VERSION);
        assert_eq!(r.body["pid"], std::process::id());
        assert!(!r.drain);
        let r = with("GET", "/_zam/status");
        assert_eq!(r.status, 200);
        assert_eq!(r.body["port"], 7811);
        assert_eq!(r.body["connections"], 0);
        assert_eq!(r.body["requests"], 0);
        assert_eq!(r.body["errors"], 0);
        assert_eq!(r.body["classes"], json!({"main": 2, "subagent": 1}));
        assert_eq!(r.body["upstream_errors"], 1);
        assert_eq!(r.body["record"]["recording"], true);
        assert_eq!(r.body["record"]["dropped"], 0);
        assert_eq!(r.body["record"]["last_error"], Value::Null);
        let r = with("GET", "/_zam/drain");
        assert_eq!((r.status, r.allow, r.drain), (405, Some("POST"), false));
        let r = with("POST", "/_zam/drain");
        assert_eq!((r.status, r.drain), (202, true));
        assert_eq!(with("GET", "/_zam/nope").status, 404);
    }

    /// Задача 11: разных классов в счётчике не больше 16 — незнакомые сверх предела идут под
    /// `other`, известные считаются дальше.
    #[test]
    fn traffic_classes_capped() {
        let t = Traffic::default();
        for i in 0..CLASSES_MAX + 5 {
            t.count_class(&format!("k{i}"));
        }
        t.count_class("k0");
        let v = t.json();
        let classes = v["classes"].as_object().unwrap();
        assert_eq!(classes.len(), CLASSES_MAX + 1, "{v}");
        assert_eq!(classes["k0"], 2);
        assert_eq!(classes[OTHER_CLASS], 5);
        assert_eq!(v["upstream_errors"], 0);
    }

    /// `run.json`: запись и чтение того же; нет файла — `None`.
    #[test]
    fn run_json_roundtrip() {
        let p = ProxyPaths::new(&tmp("proxy-run"));
        assert_eq!(read_run(&p), None);
        let r = RunInfo {
            serve_pid: 42,
            supervisor_pid: Some(7),
            port: 7811,
            version: VERSION.to_string(),
            started_at: "2026-12-07T00:00:00Z".to_string(),
            serve_created: Some(1_796_515_200_123),
            supervisor_created: None,
            serve_start_ticks: Some(123_456),
            supervisor_start_ticks: None,
            host: Some("linux:boot:ns".to_string()),
        };
        write_run(&p, &r).unwrap();
        assert_eq!(read_run(&p), Some(r.clone()));
        assert_eq!(
            r.serve_mark(),
            StartMark {
                ms: Some(1_796_515_200_123),
                ticks: Some(123_456)
            }
        );
        assert_eq!(r.supervisor_mark(), StartMark::default());
        // запись без времени создания (прежний формат) — читается, поля пусты
        std::fs::write(
            p.run_json(),
            r#"{"serve_pid":1,"supervisor_pid":null,"port":7811,"version":"x","started_at":"y"}"#,
        )
        .unwrap();
        let old = read_run(&p).unwrap();
        assert_eq!(
            (old.serve_mark(), old.supervisor_mark()),
            Default::default()
        );
        assert_eq!(old.host, None);
    }
}
