//! `~/.zeroaimemory/proxy/agents.json` (M9.1 §4.1, §7.1, §10.3): включённые агенты, прежние
//! значения изменённых ключей их настроек, вышестоящие адреса. Здесь — чтение; запись — `zam proxy
//! enable|disable` (задача 9).
//!
//! - [`read_agents`]: нет файла — пустой [`AgentsFile`]; файл больше [`AGENTS_MAX`], не читается
//!   или не разбирается — тоже пустой, со строкой в журнале посредника (без содержимого файла).
//! - Поля — с `#[serde(default)]`: файл другой версии `zam` (меньше или больше полей) читается.
//! - `Debug` ([`AgentEntry`]) не печатает значения: в `ours` — адреса с ключом установки, в
//!   `upstream` и `saved` — адреса пользователя.
//! - [`AgentsCache`] — для приёма: файл перечитывается, только когда изменились его время или
//!   размер (`enable` и `disable` правят его при работающем посреднике).
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::log::log;
use super::paths::ProxyPaths;

/// Предел читаемого `agents.json`, байт.
pub const AGENTS_MAX: u64 = 1024 * 1024;

/// Содержимое `agents.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentsFile {
    /// Версия формата.
    pub v: u32,
    /// Порт посредника в адресах настроек агентов.
    pub port: u16,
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
    /// Прежние значения изменённых ключей (`None` — ключа не было).
    pub saved: BTreeMap<String, Option<String>>,
    /// Значения, которые записал `enable`.
    pub ours: BTreeMap<String, String>,
    /// Хеш файла настроек после правки.
    pub sha_after: String,
    /// Резервная копия файла настроек до первого включения.
    pub backup: String,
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
            .finish()
    }
}

/// `agents.json` из каталога посредника (см. модуль): нет файла или он негоден — пустой.
pub fn read_agents(p: &ProxyPaths) -> AgentsFile {
    match load(p) {
        Ok(af) => af,
        Err(why) => {
            log(
                p,
                &format!("agents.json не прочитан ({why}): маршруты — по умолчанию"),
            );
            AgentsFile::default()
        }
    }
}

/// Чтение и разбор `agents.json`; ошибка — причина без содержимого файла.
fn load(p: &ProxyPaths) -> Result<AgentsFile, String> {
    let path = p.agents();
    let len = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AgentsFile::default()),
        Err(e) => return Err(format!("{:?}", e.kind())),
    };
    if len > AGENTS_MAX {
        return Err(format!("больше {} КиБ", AGENTS_MAX / 1024));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{:?}", e.kind()))?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(bytes)
        .map_err(|e| format!("строка {}, столбец {}", e.line(), e.column()))
}

/// Отметка файла: время изменения и размер; нет файла — `None`.
type Stamp = Option<(Option<SystemTime>, u64)>;

/// `agents.json` для приёма: перечитывается, только когда изменилась отметка файла (модуль).
#[derive(Default)]
pub struct AgentsCache {
    cur: Mutex<Option<(Stamp, Arc<AgentsFile>)>>,
}

impl AgentsCache {
    /// Текущее содержимое `agents.json`.
    pub fn get(&self, p: &ProxyPaths) -> Arc<AgentsFile> {
        let stamp: Stamp = std::fs::metadata(p.agents())
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        let mut cur = self.cur.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((s, af)) = cur.as_ref()
            && *s == stamp
        {
            return Arc::clone(af);
        }
        let af = Arc::new(read_agents(p));
        *cur = Some((stamp, Arc::clone(&af)));
        af
    }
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

    /// Нет файла — пусто; файл с BOM и неизвестным полем читается; негодный — пусто и строка в
    /// журнале без содержимого файла; кэш перечитывает файл после правки.
    #[test]
    fn read_agents_forms() {
        let p = ProxyPaths::new(&tmp("proxy-agents-file"));
        assert_eq!(read_agents(&p), AgentsFile::default());
        std::fs::create_dir_all(&p.root).unwrap();
        let text = r#"{"v":1,"port":7811,"future":true,"agents":{"kimi-code":{"enabled":true,
            "kimi_hosts":{"api.kimi.com":"https://api.kimi.com"},"ours":{"base_url":"секрет-1"}}}}"#;
        std::fs::write(p.agents(), format!("\u{feff}{text}")).unwrap();
        let af = read_agents(&p);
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
        let cache = AgentsCache::default();
        assert_eq!(*cache.get(&p), af);
        std::fs::write(p.agents(), "{\"agents\": [секрет-2").unwrap();
        assert_eq!(*cache.get(&p), AgentsFile::default());
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert!(log.contains("agents.json не прочитан"), "{log}");
        assert!(!log.contains("секрет-2"), "{log}");
    }
}
