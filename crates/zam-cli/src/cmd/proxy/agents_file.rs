//! `~/.zeroaimemory/proxy/agents.json` (M9.1 §4.1, §7.1, §10.3): включённые агенты, прежние
//! значения изменённых ключей их настроек, вышестоящие адреса. Читают хук, посредник и `zam proxy
//! enable|disable`; пишут `enable|disable` ([`write_agents`], `super::agents`).
//!
//! - [`write_agents`] **[решение контроллера M9.1]**: файл целиком во временный рядом и
//!   `zam_core::fsx::rename_over`, как у прочих файлов посредника; отметка файла (время, размер)
//!   после записи обязана смениться — читатели ([`AgentsCache`], хук) перечитывают файл только
//!   по ней (рецензия задачи 2, M3): та же длина при грубом времени ФС — время сдвигается вперёд.
//! - [`read_agents`] **[решение исполнителя M9.1]** различает «нет файла» и «сбой»: нет файла —
//!   `Ok` с пустым [`AgentsFile`] (агенты не включены, маршруты — по умолчанию); файл есть, но
//!   больше [`AGENTS_MAX`], не читается или не разбирается — [`AgentsError`] с видом сбоя без
//!   содержимого файла. Сбой нельзя подменять пустым значением: маршрут ушёл бы на адрес по
//!   умолчанию вместо сохранённого шлюза пользователя — вместе с его учётными данными.
//! - Контракт для записи (задача 9): файл пишется целиком во временный рядом и ставится на место
//!   переименованием — недописанный файл посредник прочтёт как сбой; `Err` из [`read_agents`] у
//!   `enable|disable` — отказ команды, а не запись поверх пустого значения: пропали бы `saved`
//!   (прежние значения настроек агентов пользователя).
//! - Поля — с `#[serde(default)]`: файл другой версии `zam` (меньше или больше полей) читается.
//! - `Debug` ([`AgentEntry`]) не печатает значения: в `ours` — адреса с ключом установки, в
//!   `upstream` и `saved` — адреса пользователя.
//! - [`AgentsCache`] — для приёма: файл перечитывается, только когда изменились его время или
//!   размер (`enable` и `disable` правят его при работающем посреднике).
//!   - Сбой чтения не запоминается: следующий запрос читает файл снова. До тех пор — последнее
//!     содержимое, прочитанное из файла; его нет — [`AgentsError`] (маршрут агента отвечает 502).
//!   - Файла не стало — прежнее содержимое забывается **[решение исполнителя M9.1]**: испорченный
//!     файл после этого — тоже 502, а не умолчания и не устаревший адрес.
//!   - Сбой пишется в журнал посредника один раз, пока не сменится его вид; восстановление —
//!     строкой «agents.json снова читается».
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::error::Category;

use super::log::log;
use super::paths::ProxyPaths;
use crate::cmd::hook::cache::private_options;

/// Предел читаемого `agents.json`, байт **[решение исполнителя M9.1]**.
pub const AGENTS_MAX: u64 = 1024 * 1024;
/// Версия формата, которую пишет [`write_agents`].
pub const AGENTS_V: u32 = 1;
/// Сдвиг времени изменения `agents.json` вперёд, когда отметка после записи не сменилась (грубое
/// время ФС: FAT — 2 с).
const STAMP_SHIFT: Duration = Duration::from_secs(2);

/// Содержимое `agents.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentsFile {
    /// Версия формата.
    pub v: u32,
    /// Порт посредника в адресах настроек агентов.
    pub port: u16,
    /// sha256 (hex) ключа установки в адресах настроек агентов: смена ключа видна без самого ключа
    /// (`super::agents::stale`, рецензия задачи 9, M4); пусто — неизвестен (файл первой версии
    /// задачи 9).
    pub key_sha: String,
    /// Агент (`cmd::hook::Agent::name`: `claude-code`, `codex`, `kimi-code`) → запись.
    pub agents: BTreeMap<String, AgentEntry>,
}

/// Запись агента в `agents.json`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentEntry {
    /// Агент направлен через посредник.
    pub enabled: bool,
    /// Время включения (RFC 3339 UTC).
    pub enabled_at: String,
    /// Причина аварийного возврата на прямой путь (§9.4); `None` — не было.
    pub auto_disabled: Option<String>,
    /// Файл настроек агента, который правит `enable`.
    pub file: String,
    /// Сохранённый вышестоящий адрес пользователя (свой `ANTHROPIC_BASE_URL`, `openai_base_url`);
    /// `None` — умолчание маршрута.
    pub upstream: Option<String>,
    /// Kimi Code: хост → базовый адрес (пустой — `https://<хост>`).
    pub kimi_hosts: BTreeMap<String, String>,
    /// Прежние значения изменённых ключей (`None` — ключа не было). Ключи — путь в файле
    /// настроек: `env.ANTHROPIC_BASE_URL`, `openai_base_url`, `providers."zam-kimi"`.
    pub saved: BTreeMap<String, Option<String>>,
    /// Значения, которые записал `enable`; у таблиц (Kimi Code) — `sha256:<hex>` их канонического
    /// вида, а не содержимое: в копии провайдера бывает `api_key`.
    pub ours: BTreeMap<String, String>,
    /// Хеш файла настроек после правки (sha256, hex).
    pub sha_after: String,
    /// Резервная копия файла настроек до первого включения; пусто — побайтного возврата нет
    /// (файл менялся между включениями, или его не было — [`AgentEntry::created`]).
    pub backup: String,
    /// Файла настроек до включения не было — его создал `enable` (`disable` без правок
    /// пользователя удаляет файл).
    pub created: bool,
    /// Kimi Code после аварийного возврата (0.0.37-m9.1.1): провайдер посредника переведён на
    /// прямой адрес API, алиасы `zam/…` на месте — открытые сессии продолжают работу. `saved`,
    /// `ours`, `sha_after` и копия до включения сохранены: полный возврат — `zam proxy disable`,
    /// повторное включение сначала возвращает файл ([`super::agents`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retargeted: bool,
}

impl std::fmt::Debug for AgentEntry {
    /// Без значений адресов и ключей (модуль): `upstream` — только наличие, `kimi_hosts`, `saved`,
    /// `ours` — только имена.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentEntry")
            .field("enabled", &self.enabled)
            .field("enabled_at", &self.enabled_at)
            .field("auto_disabled", &self.auto_disabled)
            .field("file", &self.file)
            .field("upstream", &self.upstream.as_ref().map(|_| "…"))
            .field("kimi_hosts", &self.kimi_hosts.keys().collect::<Vec<_>>())
            .field("saved", &self.saved.keys().collect::<Vec<_>>())
            .field("ours", &self.ours.keys().collect::<Vec<_>>())
            .field("sha_after", &self.sha_after)
            .field("backup", &self.backup)
            .field("created", &self.created)
            .field("retargeted", &self.retargeted)
            .finish()
    }
}

/// Сбой чтения `agents.json`: файл есть, но не читается или не разбирается (модуль).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsError {
    /// Вид сбоя без содержимого файла: вид ошибки ввода-вывода, «больше … КиБ» или вид и место
    /// ошибки разбора.
    pub why: String,
}

impl std::fmt::Display for AgentsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "~/.zeroaimemory/proxy/agents.json не читается ({})",
            self.why
        )
    }
}

impl std::error::Error for AgentsError {}

/// `agents.json` из каталога посредника (см. модуль): нет файла — пустой, сбой — [`AgentsError`].
/// Начальный UTF-8 BOM пропускается **[решение исполнителя M9.1]**.
/// Читают регистрация сессии хуком ([`crate::cmd::hook::proxy`]) и `zam proxy enable|disable`.
pub fn read_agents(p: &ProxyPaths) -> Result<AgentsFile, AgentsError> {
    load(p).map(Option::unwrap_or_default)
}

/// Записать `agents.json` (модуль): JSON с отступами во временный файл рядом (на Unix 0600: в
/// файле адреса пользователя), `zam_core::fsx::rename_over`; каталог создаётся. Отметка файла
/// после записи совпала с прежней — время изменения сдвигается на [`STAMP_SHIFT`] вперёд от
/// прежнего **[решение контроллера M9.1]**.
pub fn write_agents(p: &ProxyPaths, af: &AgentsFile) -> std::io::Result<()> {
    std::fs::create_dir_all(&p.root)?;
    let path = p.agents();
    let before = file_stamp(&path);
    let mut bytes = serde_json::to_vec_pretty(af).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = p
        .root
        .join(format!(".agents.json.{}.{nanos}.tmp", std::process::id()));
    let written = private_options()
        .open(&tmp)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()));
    let replaced = written.and_then(|()| zam_core::fsx::rename_over(&tmp, &path));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return replaced;
    }
    if let Some(Some((Some(was), len))) = before
        && file_stamp(&path) == Some(Some((Some(was), len)))
        && let Some(later) = was.checked_add(STAMP_SHIFT)
    {
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(later)?;
    }
    Ok(())
}

/// Чтение и разбор `agents.json`: нет файла — `None`.
fn load(p: &ProxyPaths) -> Result<Option<AgentsFile>, AgentsError> {
    let why = |why: String| AgentsError { why };
    let path = p.agents();
    let len = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(why(format!("{:?}", e.kind()))),
    };
    if len > AGENTS_MAX {
        return Err(why(format!("больше {} КиБ", AGENTS_MAX / 1024)));
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        // удалён между проверкой и чтением
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(why(format!("{:?}", e.kind()))),
    };
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|e| why(json_why(&e)))
}

/// Вид и место ошибки разбора JSON без текста файла: текст ошибки serde_json может цитировать
/// значения файла (здесь и у настроек агентов, [`super::net`]).
pub(super) fn json_why(e: &serde_json::Error) -> String {
    let kind = match e.classify() {
        Category::Eof => "JSON оборван",
        Category::Syntax => "не JSON",
        Category::Data => "не тот формат",
        Category::Io => "чтение",
    };
    format!("{kind}: строка {}, столбец {}", e.line(), e.column())
}

/// Отметка файла: время изменения и размер; нет файла — `None`.
pub(super) type Stamp = Option<(Option<SystemTime>, u64)>;

/// Отметка файла `path`; не определить (сбой, кроме «нет файла») — `None`: читать заново.
pub(super) fn file_stamp(path: &Path) -> Option<Stamp> {
    match std::fs::metadata(path) {
        Ok(m) => Some(Some((m.modified().ok(), m.len()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// `agents.json` для приёма (модуль): перечитывается, когда изменилась отметка файла; сбой
/// чтения — последнее содержимое из файла или [`AgentsError`].
#[derive(Default)]
pub struct AgentsCache {
    cur: Mutex<CacheState>,
}

/// Состояние [`AgentsCache`].
#[derive(Default)]
struct CacheState {
    /// Последнее удачное чтение (нет файла — тоже удача) под отметкой файла, взятой до чтения;
    /// отметки не было — `None`, следующий запрос читает снова. Сбой чтения его не меняет.
    last: Option<(Stamp, Arc<AgentsFile>)>,
    /// Последнее содержимое, прочитанное из существующего файла, — замена при сбое чтения.
    /// Файла не стало — сбрасывается: прежнее содержимое устарело.
    good: Option<Arc<AgentsFile>>,
    /// Вид сбоя, уже записанный в журнал (повтор — без новой строки).
    failed: Option<String>,
}

impl AgentsCache {
    /// Текущее содержимое `agents.json` (модуль); сбой чтения без прежнего содержимого из файла —
    /// [`AgentsError`].
    pub fn get(&self, p: &ProxyPaths) -> Result<Arc<AgentsFile>, AgentsError> {
        // отметка — до чтения: файл, изменённый во время чтения, перечитается следующим запросом
        let stamp = file_stamp(&p.agents());
        let mut st = self.cur.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(now), Some((was, af))) = (&stamp, &st.last)
            && now == was
        {
            return Ok(Arc::clone(af));
        }
        match load(p) {
            Ok(read) => {
                let from_file = read.is_some();
                let af = Arc::new(read.unwrap_or_default());
                st.good = from_file.then(|| Arc::clone(&af));
                st.last = stamp
                    .filter(|s| s.is_some() == from_file)
                    .map(|s| (s, Arc::clone(&af)));
                if st.failed.take().is_some() {
                    log(p, "agents.json снова читается");
                }
                Ok(af)
            }
            Err(e) => {
                let fallback = st.good.clone();
                if st.failed.as_deref() != Some(e.why.as_str()) {
                    let then = if fallback.is_some() {
                        "маршруты — по прежнему содержимому файла"
                    } else {
                        "маршруты агентов отвечают 502"
                    };
                    log(p, &format!("{e}: {then}"));
                    st.failed = Some(e.why.clone());
                }
                fallback.ok_or(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Файл `agents.json` с содержимым `text`.
    fn put(p: &ProxyPaths, text: &str) {
        std::fs::create_dir_all(&p.root).unwrap();
        std::fs::write(p.agents(), text).unwrap();
    }

    /// Файл `agents.json` с содержимым `text` и временем изменения `T0 + secs` с: отметку кэша
    /// задаёт тест, а не часы файловой системы (у грубых часов две записи подряд — то же время).
    fn put_at(p: &ProxyPaths, text: &str, secs: u64) {
        put(p, text);
        std::fs::File::options()
            .write(true)
            .open(p.agents())
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(T0 + secs))
            .unwrap();
    }

    /// Начало времён изменения файлов в тестах кэша, с от эпохи Unix.
    const T0: u64 = 1_700_000_000;

    /// Содержимое с сохранённым вышестоящим адресом Claude `upstream`.
    fn with_upstream(upstream: &str) -> String {
        let claude = serde_json::json!({"enabled": true, "upstream": upstream});
        serde_json::json!({"v": 1, "agents": {"claude-code": claude}}).to_string()
    }

    /// Испорченный файл `text`, дополненный пробелами до `len` байт: отметка (время, размер) — как
    /// у исправленного файла длины `len`.
    fn padded(text: &str, len: usize) -> String {
        format!("{text}{}", " ".repeat(len - text.len()))
    }

    /// Нет файла — пусто, не сбой; файл с BOM и неизвестным полем читается; негодный (не JSON,
    /// больше 1 МиБ, каталог на месте файла) — [`AgentsError`] без содержимого файла.
    #[test]
    fn read_agents_forms() {
        let p = ProxyPaths::new(&tmp("proxy-agents-file"));
        assert_eq!(read_agents(&p), Ok(AgentsFile::default()));
        let text = r#"{"v":1,"port":7811,"future":true,"agents":{"kimi-code":{"enabled":true,
            "kimi_hosts":{"api.kimi.com":"https://api.kimi.com"},"ours":{"base_url":"секрет-1"}}}}"#;
        put(&p, &format!("\u{feff}{text}"));
        let af = read_agents(&p).unwrap();
        assert_eq!((af.v, af.port), (1, 7811));
        let kimi = &af.agents["kimi-code"];
        assert!(kimi.enabled);
        assert_eq!(kimi.kimi_hosts["api.kimi.com"], "https://api.kimi.com");
        assert_eq!(kimi.upstream, None);
        let dbg = format!("{kimi:?}");
        assert!(
            dbg.contains("base_url") && !dbg.contains("секрет-1"),
            "{dbg}"
        );
        put(&p, "{\"agents\": [секрет-2");
        let e = read_agents(&p).unwrap_err();
        assert!(e.to_string().contains("agents.json не читается"), "{e}");
        assert!(!e.to_string().contains("секрет-2"), "{e}");
        put(&p, &" ".repeat(AGENTS_MAX as usize + 1));
        let e = read_agents(&p).unwrap_err();
        assert!(e.why.contains("КиБ"), "{e}");
        std::fs::remove_file(p.agents()).unwrap();
        std::fs::create_dir(p.agents()).unwrap();
        assert!(read_agents(&p).is_err());
    }

    /// Рецензия задачи 2: файл испорчен — кэш отдаёт прежнее содержимое (сохранённый адрес
    /// пользователя, а не умолчание), сбой в журнале один раз и без содержимого файла; файл
    /// исправлен — новое содержимое, даже под той же отметкой, что у испорченного (сбой не
    /// запомнен).
    #[test]
    fn cache_keeps_good_on_read_failure() {
        let p = ProxyPaths::new(&tmp("proxy-agents-cache-good"));
        let cache = AgentsCache::default();
        put_at(&p, &with_upstream("https://gw-1.example"), 0);
        let first = cache.get(&p).unwrap();
        assert_eq!(
            first.agents["claude-code"].upstream.as_deref(),
            Some("https://gw-1.example")
        );
        let fixed = with_upstream("https://gw-2.example.org");
        let secret = ["секрет", "-", "3"].concat();
        let broken = format!("{{\"agents\": {{\"claude-code\": \"{secret}");
        put_at(&p, &padded(&broken, fixed.len()), 1);
        for _ in 0..3 {
            assert_eq!(cache.get(&p), Ok(Arc::clone(&first)), "прежнее содержимое");
        }
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert_eq!(log.matches("agents.json не читается").count(), 1, "{log}");
        assert!(log.contains("по прежнему содержимому"), "{log}");
        assert!(!log.contains(&secret), "{log}");
        put_at(&p, &fixed, 1);
        let got = cache.get(&p).unwrap();
        assert_eq!(
            got.agents["claude-code"].upstream.as_deref(),
            Some("https://gw-2.example.org")
        );
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert!(log.contains("agents.json снова читается"), "{log}");
    }

    /// Рецензия задачи 2: файл испорчен, а прежнего содержимого из файла нет (с запуска, после
    /// «нет файла», после удаления файла) — [`AgentsError`], не пустое значение и не умолчания;
    /// исправленный файл под той же отметкой читается со следующего запроса.
    #[test]
    fn cache_failure_without_good() {
        let p = ProxyPaths::new(&tmp("proxy-agents-cache-bad"));
        let cache = AgentsCache::default();
        assert_eq!(cache.get(&p), Ok(Arc::default()), "нет файла — пусто");
        let fixed = with_upstream("https://gw.example");
        put_at(&p, &padded("{\"agents\": ", fixed.len()), 0);
        for _ in 0..2 {
            let e = cache.get(&p).unwrap_err();
            assert!(e.to_string().contains("agents.json не читается"), "{e}");
        }
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert_eq!(
            log.matches("маршруты агентов отвечают 502").count(),
            1,
            "{log}"
        );
        put_at(&p, &fixed, 0);
        assert!(cache.get(&p).unwrap().agents.contains_key("claude-code"));
        // файла не стало — пусто; затем испорченный файл — сбой, а не прежнее содержимое
        std::fs::remove_file(p.agents()).unwrap();
        assert_eq!(cache.get(&p), Ok(Arc::default()));
        put_at(&p, "[", 1);
        assert!(cache.get(&p).is_err());
        assert!(AgentsCache::default().get(&p).is_err(), "с запуска — сбой");
    }

    /// Решение контроллера M9.1 (рецензия задачи 2, M3): запись той же длины сразу после прежней
    /// меняет отметку файла — кэш читает новое содержимое; файл читается обратно тем же; временных
    /// файлов не остаётся.
    #[test]
    fn write_agents_changes_stamp() {
        let p = ProxyPaths::new(&tmp("proxy-agents-write"));
        let cache = AgentsCache::default();
        let with_port = |port: u16| AgentsFile {
            v: AGENTS_V,
            port,
            ..AgentsFile::default()
        };
        write_agents(&p, &with_port(7811)).unwrap();
        assert_eq!(cache.get(&p).unwrap().port, 7811);
        let len = std::fs::metadata(p.agents()).unwrap().len();
        let stamp = file_stamp(&p.agents());
        write_agents(&p, &with_port(7812)).unwrap();
        assert_eq!(
            std::fs::metadata(p.agents()).unwrap().len(),
            len,
            "та же длина"
        );
        assert_ne!(file_stamp(&p.agents()), stamp, "отметка сменилась");
        assert_eq!(cache.get(&p).unwrap().port, 7812);
        assert_eq!(read_agents(&p).unwrap(), with_port(7812));
        let left: Vec<_> = std::fs::read_dir(&p.root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Рецензия задачи 2: нет файла — пустое значение, не сбой (маршруты по умолчанию, журнал
    /// пуст); файла не стало — тоже пусто, а не прежнее содержимое.
    #[test]
    fn cache_missing_file_is_empty() {
        let p = ProxyPaths::new(&tmp("proxy-agents-cache-missing"));
        let cache = AgentsCache::default();
        for _ in 0..2 {
            assert_eq!(cache.get(&p), Ok(Arc::default()));
        }
        put_at(&p, &with_upstream("https://gw.example"), 0);
        assert!(cache.get(&p).unwrap().agents.contains_key("claude-code"));
        std::fs::remove_file(p.agents()).unwrap();
        assert_eq!(cache.get(&p), Ok(Arc::default()));
        assert!(!p.log().exists(), "нет файла — не сбой: журнал пуст");
    }
}
