//! `zam proxy enable|disable` (M9.1 §4.1, §4.2): адрес посредника в настройках Claude Code
//! ([`claude`]), Codex ([`codex`]) и Kimi Code ([`kimi`]) и возврат прежних значений.
//!
//! - **Включение** ([`enable`]): файлы всех агентов сначала читаются, разбираются и проверяются
//!   (всё или ничего), потом пишутся. Первое включение — копия `<файл>.zam-proxy.bak`; прежние
//!   значения ключей — в `saved` записи агента `agents.json`, наши — в `ours`, sha256 файла после
//!   правки — в `sha_after`. Повтор идемпотентен ([`prior`]): ключ с нашим значением (или с
//!   адресом посредника на другом порту или с другим ключом) хранит прежний `saved`, изменённый
//!   пользователем — становится новым прежним значением; смена порта или ключа переписывает
//!   адреса. Файл, изменённый между включениями, побайтно уже не вернуть: копия забывается
//!   (`backup` пуст), возврат — по ключам **[решение исполнителя M9.1]**.
//! - **Выключение** ([`disable`]): файл не менялся после включения (sha256 = `sha_after`) —
//!   побайтно из копии (файла до включения не было — удаляется, [`AgentEntry::created`]); иначе
//!   по ключам ([`revert_keys`]): текущее = наше — прежнее, иначе строка «ключ … изменён после
//!   включения — не трогаю». В записи агента остаются `upstream` и `kimi_hosts`: их ждут идущие
//!   сессии (`route` не смотрит `enabled`). Сбой одного агента не останавливает остальных.
//! - Правки — под блокировкой `agents.lock` (ожидание до 10 с): `zam proxy enable|disable`, `zam
//!   init --proxy` и аварийный возврат хуком (задача 10) не перетирают записи друг друга
//!   **[решение исполнителя M9.1]**.
//! - Файл настроек пишется временным рядом и заменой (права прежнего; ссылка на файл — в её цель,
//!   как `zam init`). Копия — `.zam-proxy.bak`, а не `.bak-zam` `zam init`: та переписывается
//!   каждой правкой хуков Kimi и не хранит состояние до включения **[решение исполнителя M9.1]**.
//! - Адрес посредника `http://127.0.0.1:<порт>/k/<32 hex>…` ([`is_loop_url`]) не бывает прежним
//!   значением и вышестоящим адресом: сбой между записью файла и `agents.json` не замыкает
//!   посредник сам на себя **[решение исполнителя M9.1]**.
//! - Строки отчёта с [`WARN`] вызывающий выводит в stderr, прочие — в stdout.
pub mod claude;
pub mod codex;
pub mod kimi;

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, TableLike, Value};

use super::agents_file::{AGENTS_V, AgentEntry, AgentsFile, read_agents, write_agents};
use super::net;
use super::paths::{ProxyPaths, try_lock_file};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::hook::cache::now_rfc3339;

/// Агенты посредника.
pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Kimi];
/// Окончание имени копии файла настроек до первого включения.
pub const BACKUP_SUFFIX: &str = ".zam-proxy.bak";
/// Начало строки-предупреждения отчёта (вызывающий выводит её в stderr).
pub const WARN: &str = "предупреждение: ";
/// Предел читаемого файла настроек агента, байт.
const SETTINGS_MAX: u64 = 4 * 1024 * 1024;
/// Срок ожидания блокировки `agents.lock`.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Шаг ожидания блокировки.
const LOCK_POLL: Duration = Duration::from_millis(50);

/// Имя агента для строк отчёта.
pub fn title(a: Agent) -> &'static str {
    match a {
        Agent::Claude => "Claude Code",
        Agent::Codex => "Codex",
        Agent::Kimi => "Kimi Code",
    }
}

/// Файл настроек агента, который правит `enable`: `settings.json` Claude Code, `config.toml`
/// Codex и Kimi Code в каталоге агента (`net::agent_dir`: `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
/// `KIMI_CODE_HOME` из `env`, иначе под `home`).
pub fn settings_path(agent: Agent, home: &Path, env: &[(String, String)]) -> PathBuf {
    let name = match agent {
        Agent::Claude => "settings.json",
        Agent::Codex | Agent::Kimi => "config.toml",
    };
    net::agent_dir(agent, home, env).join(name)
}

/// Агент установлен: есть его каталог (Kimi Code — `config.toml`: провайдер подписки только в
/// нём) **[решение исполнителя M9.1]**.
pub fn installed(agent: Agent, home: &Path, env: &[(String, String)]) -> bool {
    match agent {
        Agent::Kimi => settings_path(agent, home, env).is_file(),
        Agent::Claude | Agent::Codex => net::agent_dir(agent, home, env).is_dir(),
    }
}

/// Данные включения.
pub struct Ctx<'a> {
    /// Домашний каталог пользователя.
    pub home: &'a Path,
    /// Переменные прокси и каталогов агентов процесса (`net::process_env`).
    pub env: Vec<(String, String)>,
    /// Порт посредника.
    pub port: u16,
    /// Ключ установки.
    pub key: &'a str,
}

impl Ctx<'_> {
    /// Начало адресов посредника: `http://127.0.0.1:<порт>/k/<ключ>`.
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}/k/{}", self.port, self.key)
    }
}

/// План правки файла настроек одного агента.
pub struct Change {
    /// Новый текст файла.
    pub text: String,
    /// Прежние значения ключей (`None` — ключа не было).
    pub saved: BTreeMap<String, Option<String>>,
    /// Значения тех же ключей в файле до правки: при первом включении расходятся с `saved` —
    /// в файле уже наши значения (сбой между записью файла и `agents.json`), и копия файла не
    /// годится для побайтного возврата.
    pub before: BTreeMap<String, Option<String>>,
    /// Наши значения ключей (у таблиц — отпечаток [`table_sha`]).
    pub ours: BTreeMap<String, String>,
    /// Вышестоящий адрес пользователя (Claude Code, Codex; `None` — умолчание маршрута).
    pub upstream: Option<String>,
    /// Kimi Code: хост → базовый адрес.
    pub kimi_hosts: BTreeMap<String, String>,
    /// Строки отчёта (предупреждения — с [`WARN`]).
    pub notes: Vec<String>,
}

/// Адрес посредника: `http://127.0.0.1:<порт>/k/<32 hex>`, дальше конец или `/`.
pub fn is_loop_url(v: &str) -> bool {
    let Some(rest) = v.trim().strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let Some(rest) = rest[digits..].strip_prefix("/k/") else {
        return false;
    };
    let hex = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
    digits > 0 && hex == 32 && (rest.len() == 32 || rest[32..].starts_with('/'))
}

/// Текущее значение адреса как прежнее: адрес посредника — `None` (см. модуль).
pub fn clean_url(v: &str) -> Option<String> {
    (!is_loop_url(v)).then(|| v.to_string())
}

/// Прежнее значение ключа `key` при текущем `cur`: ключ наш у включённого агента `prev`, а
/// текущее — наше или похоже на наше (`clean` его меняет: адрес посредника с другим портом) —
/// прежний `saved`; иначе текущее через `clean`. Пустое значение — тоже значение.
pub fn prior(
    prev: Option<&AgentEntry>,
    key: &str,
    cur: Option<&str>,
    clean: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let cleaned = cur.and_then(&clean);
    if let Some(e) = prev.filter(|e| e.enabled)
        && let Some(ours) = e.ours.get(key)
        && let Some(c) = cur
        && (c == ours || cleaned.as_deref() != Some(c))
    {
        return e.saved.get(key).cloned().flatten();
    }
    cleaned
}

/// Ключи файла настроек для возврата прежних значений.
pub trait Keys {
    /// Текущее значение ключа `key`: строка или отпечаток таблицы ([`table_sha`]); нет — `None`.
    fn get(&self, key: &str) -> Option<String>;
    /// Вернуть ключу прежнее значение `saved` (`None` — убрать ключ); `false` — вернуть нельзя
    /// (таблица была в файле до включения, её содержимое не хранится).
    fn restore(&mut self, key: &str, saved: Option<&str>) -> bool;
}

/// Вернуть ключи `ours` агента `agent`: текущее = наше — прежнее из `saved`; иначе строка в
/// `notes` «ключ … изменён после включения — не трогаю». `true` — что-то изменено.
pub fn revert_keys(
    agent: Agent,
    k: &mut dyn Keys,
    ours: &BTreeMap<String, String>,
    saved: &BTreeMap<String, Option<String>>,
    notes: &mut Vec<String>,
) -> bool {
    let mut changed = false;
    for (key, our) in ours {
        let was = saved.get(key).cloned().flatten();
        match k.get(key) {
            Some(cur) if cur == *our => {
                if k.restore(key, was.as_deref()) {
                    changed = true;
                } else {
                    notes.push(format!(
                        "{WARN}{}: ключ {key} был в файле до включения, его прежнее значение не \
                         сохранялось — не трогаю",
                        title(agent)
                    ));
                }
            }
            None if was.is_none() => {}
            _ => notes.push(format!(
                "{WARN}{}: ключ {key} изменён после включения — не трогаю",
                title(agent)
            )),
        }
    }
    changed
}

/// Ключи документа TOML (Codex, Kimi Code): путь ключа в синтаксисе TOML (`openai_base_url`,
/// `providers."zam-kimi"`); строка — значение, таблица — отпечаток [`table_sha`].
pub struct TomlKeys<'a>(pub &'a mut DocumentMut);

/// Части пути ключа TOML `key`.
fn key_path(key: &str) -> Option<Vec<String>> {
    let parts = toml_edit::Key::parse(key).ok()?;
    Some(parts.iter().map(|k| k.get().to_string()).collect())
}

/// Путь ключа TOML из частей: каждая — строкой в кавычках, кроме простых имён.
pub fn toml_key(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| {
            let bare = !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if bare {
                (*p).to_string()
            } else {
                format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

impl Keys for TomlKeys<'_> {
    fn get(&self, key: &str) -> Option<String> {
        let path = key_path(key)?;
        let (last, parents) = path.split_last()?;
        let mut t: &dyn TableLike = self.0.as_table();
        for p in parents {
            t = t.get(p)?.as_table_like()?;
        }
        let item = t.get(last)?;
        match item.as_str() {
            Some(s) => Some(s.to_string()),
            None => Some(table_sha(item)),
        }
    }

    fn restore(&mut self, key: &str, saved: Option<&str>) -> bool {
        let Some(path) = key_path(key) else {
            return false;
        };
        let Some((last, parents)) = path.split_last() else {
            return false;
        };
        let mut t: &mut dyn TableLike = self.0.as_table_mut();
        for p in parents {
            t = match t.get_mut(p).and_then(Item::as_table_like_mut) {
                Some(n) => n,
                None => return false,
            };
        }
        match (saved, t.get_mut(last)) {
            (None, _) => {
                t.remove(last);
                true
            }
            (Some(v), Some(item)) if item.is_str() => {
                set_str(item, v);
                true
            }
            (Some(_), Some(_)) => false,
            (Some(v), None) => {
                t.insert(last, toml_edit::value(v));
                true
            }
        }
    }
}

/// Строковое значение `item` = `v`; оформление прежнего значения (пробелы, комментарий в конце
/// строки) сохраняется.
pub fn set_str(item: &mut Item, v: &str) {
    match item.as_value_mut() {
        Some(old) => {
            let decor = old.decor().clone();
            *old = Value::from(v);
            *old.decor_mut() = decor;
        }
        None => *item = toml_edit::value(v),
    }
}

/// Отпечаток значения TOML: `sha256:<hex>` канонического JSON (ключи таблиц по порядку, без
/// оформления) — в `agents.json` не попадает содержимое таблиц (в копии провайдера Kimi бывает
/// `api_key`), а правка пользователя видна.
pub fn table_sha(item: &Item) -> String {
    let mut s = String::new();
    canon_item(item, &mut s);
    format!("sha256:{}", sha256_hex(s.as_bytes()))
}

/// Канонический JSON элемента TOML в `out`.
fn canon_item(item: &Item, out: &mut String) {
    match item {
        Item::None => out.push_str("null"),
        Item::Value(v) => canon_value(v, out),
        Item::Table(t) => canon_table(t, out),
        Item::ArrayOfTables(a) => {
            out.push('[');
            for (i, t) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon_table(t, out);
            }
            out.push(']');
        }
    }
}

/// Канонический JSON значения TOML в `out`.
fn canon_value(v: &Value, out: &mut String) {
    let json = |s: &str| serde_json::to_string(s).unwrap_or_default();
    match v {
        Value::String(s) => out.push_str(&json(s.value())),
        Value::Integer(i) => out.push_str(&i.value().to_string()),
        Value::Float(f) => out.push_str(&format!("{:?}", f.value())),
        Value::Boolean(b) => out.push_str(if *b.value() { "true" } else { "false" }),
        Value::Datetime(d) => out.push_str(&json(&d.value().to_string())),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon_value(x, out);
            }
            out.push(']');
        }
        Value::InlineTable(t) => canon_table(t, out),
    }
}

/// Канонический JSON таблицы TOML в `out`: ключи по порядку.
fn canon_table(t: &dyn TableLike, out: &mut String) {
    let sorted: BTreeMap<&str, &Item> = t.iter().collect();
    out.push('{');
    for (i, (k, v)) in sorted.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_default());
        out.push(':');
        canon_item(v, out);
    }
    out.push('}');
}

/// sha256 байтов `b`, hex.
pub fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Разбор TOML файла настроек `path` (тело без BOM): ошибка — с путём, без записи.
pub fn toml_doc(path: &Path, body: &str) -> Result<DocumentMut, CliError> {
    body.parse().map_err(|e| {
        CliError::config(format!(
            "{}: некорректный TOML ({e}) — исправьте файл, zam его не перезаписывает",
            path.display()
        ))
    })
}

/// Агенты `agents` без повторов, в порядке списка.
fn unique(agents: &[Agent]) -> Vec<Agent> {
    let mut out: Vec<Agent> = Vec::new();
    for &a in agents {
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// Блокировка `agents.lock` (ожидание до [`LOCK_WAIT`]): держится, пока жив файл.
fn lock(p: &ProxyPaths) -> Result<File, CliError> {
    let path = p.agents_lock();
    let until = Instant::now() + LOCK_WAIT;
    loop {
        match try_lock_file(&path) {
            Ok(Some(f)) => return Ok(f),
            Ok(None) if Instant::now() < until => std::thread::sleep(LOCK_POLL),
            Ok(None) => {
                return Err(CliError::config(format!(
                    "{} занят другой командой zam proxy enable|disable — повторите позже",
                    path.display()
                )));
            }
            Err(e) => {
                return Err(CliError::config(format!("{}: {e}", path.display())));
            }
        }
    }
}

/// Файл настроек `path`: нет — `None`; больше [`SETTINGS_MAX`] или не читается — ошибка.
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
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
fn read_text(path: &Path) -> Result<Option<String>, String> {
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

/// Имя временного файла рядом с `path`: `.<имя>.<pid>.<нс>.zam-proxy.tmp`.
fn tmp_near(path: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("settings");
    path.with_file_name(format!(
        ".{name}.{}.{nanos}.zam-proxy.tmp",
        std::process::id()
    ))
}

/// Записать файл настроек `path` (как `zam init`, `init::kimi::write`, без его копии `.bak-zam`):
/// ссылка на файл — в её цель; временный файл с правами прежнего и замена (3 попытки через 50 мс:
/// агент мог держать файл открытым), не вышло — запись поверх.
fn write_settings(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = crate::cmd::init::kimi::write_target(path)?;
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let meta = std::fs::metadata(&target).ok().filter(|m| m.is_file());
    let tmp = tmp_near(&target);
    zam_core::fsx::write_new_like(&tmp, bytes, meta.as_ref())?;
    for attempt in 0..3 {
        if zam_core::fsx::rename_over(&tmp, &target).is_ok() {
            return Ok(());
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&target, bytes)
}

/// Копия прежнего файла `path` (байты `old`) в `<файл>.zam-proxy.bak` с правами файла: своим
/// временным файлом и заменой (как копия `zam init`).
fn write_backup(path: &Path, old: &[u8]) -> std::io::Result<PathBuf> {
    let bak = backup_path(path);
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file());
    let tmp = tmp_near(&bak);
    zam_core::fsx::write_copy_like(&tmp, old, meta.as_ref())?;
    zam_core::fsx::rename_over(&tmp, &bak).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(bak)
}

/// Направить агентов `agents` через посредник на порту `port` с ключом установки `key` (см.
/// модуль): строки отчёта; файл, который не читается или не проходит проверку, — ошибка без
/// записи файлов агентов.
pub fn enable(
    home: &Path,
    agents: &[Agent],
    port: u16,
    key: &str,
) -> Result<Vec<String>, CliError> {
    let paths = ProxyPaths::new(home);
    let _lock = lock(&paths)?;
    let mut af = read_agents(&paths).map_err(|e| CliError::config(e.to_string()))?;
    let before = af.clone();
    let ctx = Ctx {
        home,
        env: net::process_env(),
        port,
        key,
    };
    // 1. план: всё читается и проверяется до первой записи
    let mut plans = Vec::new();
    for agent in unique(agents) {
        let path = settings_path(agent, home, &ctx.env);
        let old = read_text(&path).map_err(CliError::config)?;
        let prev = af.agents.get(agent.name());
        let change = match agent {
            Agent::Claude => claude::plan(&ctx, prev, &path, old.as_deref())?,
            Agent::Codex => codex::plan(&ctx, prev, &path, old.as_deref())?,
            Agent::Kimi => kimi::plan(&ctx, prev, &path, old.as_deref())?,
        };
        plans.push((agent, path, old, change));
    }
    // 2. запись; сбой — записанное до него остаётся в agents.json
    let mut lines = Vec::new();
    let mut failed = None;
    let mut applied = 0;
    for (agent, path, old, change) in plans {
        match apply(&mut af, agent, &path, old.as_deref(), change, port) {
            Ok(mut l) => {
                lines.append(&mut l);
                applied += 1;
            }
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    // порт — тот, что в адресах файлов агентов: ни один не записан — прежний
    if applied > 0 {
        af.v = AGENTS_V;
        af.port = port;
    }
    if af != before {
        write_agents(&paths, &af)
            .map_err(|e| CliError::config(format!("{}: {e}", paths.agents().display())))?;
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(lines),
    }
}

/// Записать план `ch` агента `agent` (файл `path`, прежний текст `old`) и его запись в `af`.
fn apply(
    af: &mut AgentsFile,
    agent: Agent,
    path: &Path,
    old: Option<&str>,
    ch: Change,
    port: u16,
) -> Result<Vec<String>, CliError> {
    let io = |e: std::io::Error| CliError::config(format!("{}: {e}", path.display()));
    let prev = af.agents.get(agent.name()).cloned();
    let was_on = prev.as_ref().is_some_and(|e| e.enabled);
    let mut e = prev.unwrap_or_default();
    if !was_on {
        e.backup.clear();
        e.created = old.is_none();
        // в файле уже наши значения — копии нет, возврат по ключам **[решение исполнителя M9.1]**
        let faithful = ch.saved.iter().all(|(k, v)| ch.before.get(k) == Some(v));
        if let Some(t) = old.filter(|_| faithful) {
            e.backup = write_backup(path, t.as_bytes())
                .map_err(io)?
                .display()
                .to_string();
        }
        e.enabled_at = now_rfc3339();
    } else if old.map(|t| sha256_hex(t.as_bytes())).as_deref() != Some(e.sha_after.as_str()) {
        // файл менялся после прошлого включения: копия — уже не он без наших ключей
        e.backup.clear();
        e.created = old.is_none();
    }
    let changed = old != Some(ch.text.as_str());
    if changed {
        write_settings(path, ch.text.as_bytes()).map_err(io)?;
    }
    e.enabled = true;
    e.auto_disabled = None;
    e.file = path.display().to_string();
    e.saved = ch.saved;
    e.ours = ch.ours;
    e.sha_after = sha256_hex(ch.text.as_bytes());
    e.upstream = ch.upstream;
    e.kimi_hosts.extend(ch.kimi_hosts);
    af.agents.insert(agent.name().to_string(), e);
    let mut lines = ch.notes;
    lines.push(if changed {
        format!(
            "{}: {} — новые сессии агента идут к API модели через посредник (127.0.0.1:{port})",
            title(agent),
            path.display()
        )
    } else {
        format!(
            "{}: уже через посредник ({} не изменён)",
            title(agent),
            path.display()
        )
    });
    Ok(lines)
}

/// Вернуть агентов `agents` на прямой путь к API модели (см. модуль); `auto_reason` —
/// аварийный возврат (§9.4, причина — в `auto_disabled`). Сбой агента — ошибка со всеми строками
/// отчёта, остальные агенты возвращены.
pub fn disable(
    home: &Path,
    agents: &[Agent],
    auto_reason: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let paths = ProxyPaths::new(home);
    let _lock = lock(&paths)?;
    let mut af = read_agents(&paths).map_err(|e| CliError::config(e.to_string()))?;
    let before = af.clone();
    let mut lines = Vec::new();
    let mut failed = false;
    for agent in unique(agents) {
        let Some(e) = af.agents.get_mut(agent.name()).filter(|e| e.enabled) else {
            lines.push(format!("{}: не включён", title(agent)));
            continue;
        };
        match revert(agent, e) {
            Ok(mut l) => {
                lines.append(&mut l);
                e.enabled = false;
                e.auto_disabled = auto_reason.map(str::to_string);
                e.saved.clear();
                e.ours.clear();
                e.sha_after.clear();
                e.backup.clear();
                e.created = false;
            }
            Err(why) => {
                failed = true;
                lines.push(format!("ошибка: {}: {why}", title(agent)));
            }
        }
    }
    if af != before {
        write_agents(&paths, &af)
            .map_err(|e| CliError::config(format!("{}: {e}", paths.agents().display())))?;
    }
    if failed {
        return Err(CliError::config(lines.join("\n")));
    }
    Ok(lines)
}

/// Вернуть файл настроек включённого агента `agent` по его записи `e` (см. модуль).
fn revert(agent: Agent, e: &AgentEntry) -> Result<Vec<String>, String> {
    let path = PathBuf::from(&e.file);
    let shown = path.display();
    let io = |e: std::io::Error| format!("{shown}: {e}");
    let direct = "запросы к API модели напрямую (новые сессии агента)";
    let cur = read_bytes(&path)?;
    if let Some(bytes) = &cur
        && sha256_hex(bytes) == e.sha_after
    {
        if e.created {
            std::fs::remove_file(&path).map_err(io)?;
            return Ok(vec![format!(
                "{}: {shown} удалён (его создал zam proxy enable) — {direct}",
                title(agent)
            )]);
        }
        let bak = PathBuf::from(&e.backup);
        if !e.backup.is_empty()
            && let Some(old) = read_bytes(&bak)?
        {
            write_settings(&path, &old).map_err(io)?;
            let _ = std::fs::remove_file(&bak);
            return Ok(vec![format!(
                "{}: {shown} — прежний файл из копии, {direct}",
                title(agent)
            )]);
        }
    }
    let mut notes = Vec::new();
    let Some(bytes) = cur else {
        notes.push(format!(
            "{WARN}{}: {shown} нет — возвращать нечего",
            title(agent)
        ));
        return Ok(notes);
    };
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown}: не UTF-8"))?;
    let new = match agent {
        Agent::Claude => claude::revert(&text, &e.ours, &e.saved, &mut notes)
            .map_err(|why| format!("{shown}: {why}"))?,
        Agent::Codex | Agent::Kimi => {
            let (bom, body, crlf) = crate::cmd::init::merge::toml_split(&text);
            let mut doc = toml_doc(&path, body).map_err(|e| e.msg)?;
            revert_keys(
                agent,
                &mut TomlKeys(&mut doc),
                &e.ours,
                &e.saved,
                &mut notes,
            )
            .then(|| crate::cmd::init::merge::toml_join(bom, &doc, crlf))
        }
    };
    if let Some(new) = new.filter(|n| *n != text) {
        write_settings(&path, new.as_bytes()).map_err(io)?;
    }
    notes.push(format!(
        "{}: {shown} — прежние значения ключей, {direct}",
        title(agent)
    ));
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Адрес посредника — только `http://127.0.0.1:<порт>/k/<32 hex>` с концом или `/` дальше.
    #[test]
    fn loop_url_shape() {
        let k = "0123456789abcdef0123456789abcdef";
        assert!(is_loop_url(&format!("http://127.0.0.1:7811/k/{k}/claude")));
        assert!(is_loop_url(&format!("http://127.0.0.1:1/k/{k}")));
        for v in [
            format!("http://127.0.0.1:7811/k/{}/claude", &k[1..]),
            format!("http://127.0.0.1:/k/{k}/claude"),
            format!("https://127.0.0.1:7811/k/{k}/claude"),
            format!("http://127.0.0.1:7811/k/{k}x/claude"),
            "https://gw.example/anthropic".to_string(),
        ] {
            assert!(!is_loop_url(&v), "{v}");
        }
    }

    /// Прежнее значение: наш ключ (или адрес посредника) у включённого агента — прежний `saved`;
    /// правка пользователя — новое прежнее; выключенный — текущее, адрес посредника — `None`.
    #[test]
    fn prior_rules() {
        let k = "0123456789abcdef0123456789abcdef";
        let ours = format!("http://127.0.0.1:7811/k/{k}/claude");
        let other_port = format!("http://127.0.0.1:7812/k/{k}/claude");
        let mut e = AgentEntry {
            enabled: true,
            ..Default::default()
        };
        e.ours.insert("u".into(), ours.clone());
        e.saved
            .insert("u".into(), Some("https://gw.example".into()));
        let p = |e: &AgentEntry, cur: Option<&str>| prior(Some(e), "u", cur, clean_url);
        assert_eq!(p(&e, Some(&ours)).as_deref(), Some("https://gw.example"));
        assert_eq!(
            p(&e, Some(&other_port)).as_deref(),
            Some("https://gw.example")
        );
        assert_eq!(p(&e, Some("https://mine")).as_deref(), Some("https://mine"));
        assert_eq!(p(&e, None), None);
        e.enabled = false;
        assert_eq!(p(&e, Some(&ours)), None);
        assert_eq!(p(&e, Some("")).as_deref(), Some(""));
    }

    /// Отпечаток таблицы не зависит от порядка ключей и оформления, а от значений — зависит.
    #[test]
    fn table_sha_canonical() {
        let a: DocumentMut = "[t]\nb = 1\na = \"x\" # c\n[t.o]\nk = [1, 2]\n"
            .parse()
            .unwrap();
        let b: DocumentMut = "[t]\na   = \"x\"\nb = 1\no = { k = [1,2] }\n"
            .parse()
            .unwrap();
        let c: DocumentMut = "[t]\na = \"y\"\nb = 1\no = { k = [1,2] }\n"
            .parse()
            .unwrap();
        assert_eq!(table_sha(&a["t"]), table_sha(&b["t"]));
        assert_ne!(table_sha(&b["t"]), table_sha(&c["t"]));
        assert!(table_sha(&a["t"]).starts_with("sha256:"));
    }

    /// Ключи TOML: строка — значение, таблица — отпечаток; возврат строки сохраняет комментарий,
    /// `None` убирает ключ, прежнюю таблицу вернуть нельзя.
    #[test]
    fn toml_keys_get_restore() {
        let mut doc: DocumentMut = "a = \"1\" # мой\n[p.\"z-k\"]\nx = 1\n".parse().unwrap();
        let mut k = TomlKeys(&mut doc);
        let tk = toml_key(&["p", "z-k"]);
        assert_eq!(tk, "p.z-k");
        assert_eq!(toml_key(&["models", "zam/x"]), "models.\"zam/x\"");
        assert_eq!(k.get("a").as_deref(), Some("1"));
        assert!(k.get(&tk).unwrap().starts_with("sha256:"));
        assert!(k.restore("a", Some("2")));
        assert!(!k.restore(&tk, Some("sha256:00")));
        assert!(k.restore(&tk, None));
        assert!(k.restore("b", Some("3")));
        assert_eq!(k.get(&tk), None);
        let text = doc.to_string();
        assert!(text.starts_with("a = \"2\" # мой\nb = \"3\"\n"), "{text}");
        assert!(!text.contains("z-k") && !text.contains("x = 1"), "{text}");
    }
}
