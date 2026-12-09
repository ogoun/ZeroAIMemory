//! Локальный кэш хуков `.zeroaimemory/cache/` (§10.3).
//!
//! - `triggers.json` — `{etag, fetched_at, server, solution, triggers}` из `GET /triggers`
//!   (`If-None-Match` → 304 — кэш остаётся, обновляется `fetched_at`); кэш другого сервера или
//!   решения не используется; битый — игнорируется и переписывается при следующем обновлении;
//! - `hooks.json` — `{fetched_at, server, hooks, preprocess?, proxy?}`: настройки типов подсказок
//!   с сервера из ответа `/recall(session_start)` (R5), его `hooks.preprocess` (M8.4 §3,
//!   [`PreprocessHook`]) и режимы проекта посредника памяти `hooks.proxy.modes` (M9.1 §6.2,
//!   [`proxy_modes`]);
//! - `shown-<сессия>.json` — `{shown, reminded, pre_calls?, pre_at?, remind?}`: записи, уже
//!   показанные `pre-tool` в этой сессии, признак напоминания `checkpoint`, счётчик вызовов
//!   `pre-tool` и номер вызова показа записи (повтор через 30 вызовов, M8.7 §4.3) и время
//!   последнего напоминания `Stop` по виду (охлаждение, M8.7 §4.2) ([`Shown`]);
//! - `late-<сессия>.json` — `{event, source, text, fetched_at}`: дайджест или пакет
//!   восстановления, полученные с опозданием процессом `zam hook late` (M8.7 §2.4,
//!   [`super::late`]); выводится один раз ближайшим хуком сессии, старше 2 ч — не выводится;
//! - `sessinfo-<сессия>.json` — задачи сессии из последнего `GET /sessions/{id}` (M8.7 §4.4,
//!   [`super::tasks`]);
//! - `hookstat-<YYYYMMDD>.jsonl` — суточный счётчик сетевых вызовов хуков и срывов по сроку
//!   (M8.7 §2.6, [`super::stat`]);
//! - `edits-<сессия>` — маркер правок Write/Edit/`apply_patch` (для `checkpoint`, R1): файл есть —
//!   правки были; создаётся без чтения и перезаписи (fix round 1, m-2);
//! - `holdout-<сессия>` — маркер контрольной группы агентного A/B (M6 §12, [`mark_holdout`]):
//!   файл есть — все хуки сессии (и её субагентов: их события идут с id родителя) молчат,
//!   локальный вывод не учитывается ([`note_tokens`]); служебная работа (журнал, очереди,
//!   привязка MCP, отправка учёта) идёт как обычно;
//! - `file-refs.json` — `{etag, fetched_at, server, solution, refs}` из `GET /file-refs`
//!   (M4.5 §6.3; как `triggers.json`): знание о файле для `post-tool` и `pre-tool` без сети;
//! - `changed-<сессия>.jsonl` — очередь `{path, hash}` правленых файлов (M4.5 §6.2): пишет
//!   `post-tool`, отправляют `POST /files/changed` `prompt`, `session-start` и `checkpoint`
//!   ([`flush_changed`]); файл меняют только под замком `.changed-….jsonl.lock`, уплотняют
//!   (больше [`CHANGED_QUEUE_MAX`]) `session-start` и возврат неотправленного, не `post-tool`;
//! - `events-<сессия>.jsonl` — журнал событий сессии ([`super::journal`]);
//! - `tokens-<сессия>.jsonl` — выданное хуками с локальным выводом (M4.5 §9.5): строка
//!   `{e, t}` (событие `pre_tool` | `post_tool_local` | `subagent_local`, оценка токенов) на
//!   каждый непустой вывод `pre-tool` и успешного `post-tool`; уходит пачкой
//!   `POST /sessions {id, tokens}` при следующем сетевом вызове хука ([`flush_tokens`]);
//! - `spawn-<сессия>.json` — очередь запусков субагентов `[{at, agent_type, task}]` (M4.5
//!   §9.4): пополняет `pre-tool` на `Agent`/`Task`, берёт `subagent-start` ([`take_spawn`]);
//!   до [`SPAWN_MAX`] записей, каждая живёт [`SPAWN_TTL`]; правка — под замком `.spawn-….lock`;
//!   просроченные записи снимает и `session-start` ([`prune_spawns`]), файл без изменений
//!   дольше [`SPAWN_FILE_TTL`] удаляет [`gc_cache`];
//! - `subtask-<сессия субагента>.json` — задача субагента для `subagent-stop` (M8.8, пишет
//!   `subagent-start`), `subdone-<сессия>.json` — итоги субагентов родителю (строки, признак
//!   выдачи; [`super::subagent_stop`]); брошенные удаляет [`gc_cache`] через сутки;
//! - `snapst-<сессия>.json` и `snapq-<сессия>.json` — состояние и очередь снимка сессии (M6 §8а,
//!   [`super::snapshot_queue`]);
//! - `endq-<сессия>.json` — метка отложенного конца сессии (M7.6 §9.4 п. 2,
//!   [`super::snapshot_queue::end_session`]);
//! - `hookto-<сессия>.json` — `{agent, timeout_ms}`: срок хука запроса у агента на старте
//!   сессии (M8.4 §3, [`super::agent_timeout`]);
//! - `<сессия>` в именах — очищенный id, `-` и 8 hex blake3 исходного id (fix round 1, m-9);
//!   `shown-*`/`edits-*`/`holdout-*`/`events-*`/`changed-*`/`tokens-*`/`snapst-*`/`snapq-*`/
//!   `endq-*`/`hookto-*`/`agent-*` старше [`SHOWN_TTL`] и `.*.tmp` старше [`TMP_TTL`] удаляет
//!   `session-start` ([`gc_cache`]) — порцией с курсором `.gc-cursor` (M7.6 §9.4 п. 3);
//! - `session.json` — `{id, agent}`: текущая сессия агента в проекте; команды `zam` берут из
//!   него `X-Zam-Session` (не старше [`SESSION_TTL`]), чтобы запись в память через CLI попала
//!   в `memory_writes` сессии хуков **[решение исполнителя]**.
//!
//! Запись — временный файл в том же каталоге и rename (атомарно); на unix файлы кэша — с правами
//! 0600 (fix round 1, m-8).
//!
//! M8.10 §11, D92: каталог кэша создаётся и до `zam init` (хуки проекта с адресом в CLAUDE.md,
//! привязка `zam mcp`), когда `.zeroaimemory/.gitignore` ещё нет, — тогда кэш кладёт свой
//! `cache/.gitignore` с `*` ([`create_cache_dir`], и при каждой записи [`write_atomic`] в каталог
//! кэша): id сессий и заголовки записей не попадают в git. Есть `.zeroaimemory/.gitignore` (его
//! пишет `zam init`) или свой `cache/.gitignore` — ничего не трогается.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zam_core::proxy::ProjectModes;

use super::{Env, HookFlags};
use crate::client::{CliError, Client, EXIT_UNREACHABLE, read_json};

/// Срок хранения `shown-<сессия>.json` (по времени изменения).
pub const SHOWN_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// Срок, в который `session.json` считается текущей сессией (как окно MCP, R13).
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
/// Срок, после которого брошенный временный файл записи удаляется.
pub const TMP_TTL: Duration = Duration::from_secs(3600);
/// Предел файла кэша, байт.
pub(super) const CACHE_MAX: u64 = 16 * 1024 * 1024;

/// Триггер из `GET /triggers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    pub id: String,
    pub entry_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub pattern: String,
    pub tools: Option<Vec<String>>,
    pub title: String,
    pub insight_kind: String,
    pub certainty: Option<String>,
    pub space: String,
}

impl Trigger {
    /// Триггер применим к инструменту (`tools` не задан — к любому).
    pub fn for_tool(&self, tool: Option<&str>) -> bool {
        match (&self.tools, tool) {
            (Some(ts), Some(t)) => ts.iter().any(|x| x.eq_ignore_ascii_case(t)),
            _ => true,
        }
    }

    /// Строка подсказки §10.3, M6 §4.3 (как у сервера, `zam_search::hint_line`):
    /// `ZeroAIMemory: <lead><title> [<вид>·<cert>] i:<id>`, надёжность — `ax`, `th`, `hyp`;
    /// заголовок — с маской секретов ([`super::shown_title`]: старый сервер его не маскирует).
    pub fn hint(&self, lead: &str) -> String {
        let one_line = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = super::shown_title(&one_line, usize::MAX);
        let cert = zam_core::certainty_short(self.certainty.as_deref().unwrap_or(""));
        let tags: Vec<&str> = [self.insight_kind.as_str(), cert]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        let mut s = format!("ZeroAIMemory: {lead}{title}");
        if !tags.is_empty() {
            s.push_str(&format!(" [{}]", tags.join("·")));
        }
        s.push_str(&format!(" i:{}", self.entry_id));
        s
    }
}

/// `triggers.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TriggersCache {
    pub etag: String,
    pub fetched_at: String,
    pub server: String,
    pub solution: Option<String>,
    pub triggers: Vec<Trigger>,
}

/// `hooks.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HooksCache {
    fetched_at: String,
    server: String,
    hooks: HookFlags,
    /// `hooks.preprocess` ответа (M8.4 §3); нет (старый сервер или кэш) — препроцессинга нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preprocess: Option<PreprocessHook>,
    /// Режимы проекта посредника памяти `hooks.proxy.modes` (M9.1 §6.2); нет (старый сервер или
    /// кэш) — `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proxy: Option<ProjectModes>,
}

/// Локальный препроцессинг запроса пользователя для хука `prompt` (M8.4 §3, §11): `hooks.preprocess
/// {on, budget_ms}` ответа `/recall(session_start)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreprocessHook {
    /// Препроцессинг действует (настройка включена, подключение есть).
    #[serde(default)]
    pub on: bool,
    /// Срок препроцессинга на сервере, мс.
    #[serde(default)]
    pub budget_ms: u64,
}

/// `shown-<сессия>.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Shown {
    /// Id записей, показанных `pre-tool` в этой сессии (и ключи прочих однократных строк:
    /// `file:<путь>`, `loop:<отпечаток>`, `dont_repeat:<класс>:<отпечаток>`).
    pub shown: Vec<String>,
    /// `checkpoint` уже напомнил «в память ничего не записано» (`REMINDER`, один раз за
    /// сессию; M8.7 §4.2).
    pub reminded: bool,
    /// Вызовов `pre-tool` в сессии (M8.7 §4.3): с прошлого показа подсказки к записи —
    /// [`super::pre_tool::REPEAT_AFTER`] вызовов, и она показывается снова.
    #[serde(skip_serializing_if = "is_zero")]
    pub pre_calls: u64,
    /// Номер вызова `pre-tool` последнего показа подсказки к записи: id записи → номер (нет —
    /// показана до M8.7, как с номером 0).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pre_at: BTreeMap<String, u64>,
    /// Последнее напоминание `Stop` по виду (M8.7 §4.2: `task_stale`, `no_task`, `fix`):
    /// миллисекунды Unix (у `fix` — момент закрытой пары «ошибка → исправление»).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub remind: BTreeMap<String, u64>,
    /// Kimi Code (M8.10 §4.3): версия Kimi, при которой `session-start` этой сессии включил
    /// доставку подсказок с результатом инструмента (выключил — нет); `post-tool` вставляет,
    /// только если кэш версии говорит то же ([`super::kimi_version::decide`]). Сброс показанного
    /// после `compact`/`clear` поле не трогает.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kimi_inject: Option<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `session.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CurrentSession {
    id: String,
    agent: String,
}

/// Атомарная запись: временный файл в том же каталоге и rename. Каталог создаётся; каталог кэша
/// проекта — с `cache/.gitignore`, если игнора нет ([`create_cache_dir`], D92).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    create_cache_dir(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("cache");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    {
        use std::io::Write;
        let mut f = private_options().open(&tmp)?;
        f.write_all(bytes)?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Содержимое `cache/.gitignore`, которое кладёт сам кэш (D92): игнорировать всё в каталоге.
const CACHE_GITIGNORE: &[u8] = b"*\n";

/// Создать каталог `dir` (с предками). Каталог кэша проекта (`<корень>/.zeroaimemory/cache`) без
/// игнора — ни `.zeroaimemory/.gitignore`, ни `cache/.gitignore` — получает `cache/.gitignore` с
/// `*` (M8.10 §11, D92) **[решение исполнителя M8.10]**: проверка — при каждом создании и
/// записи, а не только при первом создании каталога: его создают и другие (привязка `zam mcp`,
/// очереди), а игнор не должен зависеть от того, кто был первым. Файл — только новый (свой
/// `.gitignore` человека не переписывается); не записался — молча: кэш работает и без него.
pub fn create_cache_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let is_cache = dir.file_name().is_some_and(|n| n == "cache")
        && dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == ".zeroaimemory");
    if !is_cache {
        return Ok(());
    }
    let own = dir.join(".gitignore");
    let root = dir.parent().map(|d| d.join(".gitignore"));
    if own.exists() || root.is_some_and(|r| r.exists()) {
        return Ok(());
    }
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&own)
        .and_then(|mut f| std::io::Write::write_all(&mut f, CACHE_GITIGNORE));
    Ok(())
}

/// Создание файла кэша: на unix — права 0600 (в кэше — id сессий и заголовки записей).
pub fn private_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

pub(super) fn read_json_file<T: for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<Option<T>, String> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > CACHE_MAX => return Err("файл слишком велик".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| e.to_string())
}

pub(super) fn write_json_file<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

pub fn triggers_path(root: &Path) -> PathBuf {
    root.join(".zeroaimemory")
        .join("cache")
        .join("triggers.json")
}

/// Кэш триггеров; битый — `None` и строка в журнал.
pub fn read_triggers(env: &Env) -> Option<TriggersCache> {
    match read_json_file(&triggers_path(&env.root)) {
        Ok(c) => c,
        Err(e) => {
            env.log(&format!("кэш триггеров битый, пропущен: {e}"));
            None
        }
    }
}

/// Кэш триггеров, пригодный для сервера `server` (если известен) и решения проекта.
pub fn usable_triggers(env: &Env, server: Option<&str>) -> Option<TriggersCache> {
    let c = read_triggers(env)?;
    let sol = env.solution.as_ref().map(|s| s.id.as_str());
    if c.solution.as_deref() != sol || server.is_some_and(|s| s != c.server) {
        return None;
    }
    Some(c)
}

/// Сбой обновления кэша с сервера (`triggers.json`, `file-refs.json`).
#[derive(Debug)]
pub enum RefreshError {
    /// Запрос или ответ сервера.
    Request(CliError),
    /// Запись файла кэша.
    Cache(String),
}

impl RefreshError {
    /// Причина для строки `hooks.log` (M7.1, задача 7): `срок: …` (срок запроса или бюджет хука
    /// до запроса) и `сеть: …` (ответа нет, тело не дочитано) — среда; `ответ: <код>` (сервер
    /// ответил ошибкой), `ответ: не разобран` и `кэш: …` (сбой записи файла) — нет. Текста ответа
    /// сервера в причине нет (§10.7).
    pub fn reason(&self) -> String {
        match self {
            RefreshError::Request(e) if e.is_unsent() || e.is_timeout() => format!("срок: {e}"),
            RefreshError::Request(e) if e.is_network() => format!("сеть: {e}"),
            RefreshError::Request(e) => match e.http_status() {
                Some(s) => format!("ответ: {s}"),
                None => "ответ: не разобран".to_string(),
            },
            RefreshError::Cache(m) => format!("кэш: {m}"),
        }
    }
}

impl From<CliError> for RefreshError {
    fn from(e: CliError) -> Self {
        RefreshError::Request(e)
    }
}

/// `zam triggers sync`: ошибка команды — прежняя (запрос как есть, сбой записи — код
/// [`EXIT_UNREACHABLE`]).
impl From<RefreshError> for CliError {
    fn from(e: RefreshError) -> Self {
        match e {
            RefreshError::Request(e) => e,
            RefreshError::Cache(m) => CliError::new(EXIT_UNREACHABLE, m),
        }
    }
}

/// Итог обновления кэша триггеров.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// 200: новый состав.
    Updated(usize),
    /// 304: состав прежний.
    NotModified(usize),
}

/// `GET /triggers` и запись `triggers.json`; `force` — без `If-None-Match`. Предупреждения
/// ответа (`solution access …`) — в журнал хуков.
pub fn refresh_triggers(
    env: &Env,
    client: &Client,
    force: bool,
) -> Result<(Refresh, Vec<String>), RefreshError> {
    let path = triggers_path(&env.root);
    let sol = env.solution.as_ref().map(|s| s.id.clone());
    let old = if force {
        None
    } else {
        read_json_file::<TriggersCache>(&path)
            .ok()
            .flatten()
            .filter(|c| c.server == client.base() && c.solution == sol && !c.etag.is_empty())
    };
    let inm = old.as_ref().map(|c| format!("\"{}\"", c.etag));
    let mut headers = Vec::new();
    if let Some(v) = &inm {
        headers.push(("If-None-Match", v.as_str()));
    }
    let query: Vec<(&str, &str)> = sol.iter().map(|g| ("solution", g.as_str())).collect();
    let r = client.get_with("/triggers", &query, &headers)?;
    let write = |c: &TriggersCache| {
        write_json_file(&path, c)
            .map_err(|e| RefreshError::Cache(format!("запись {}: {e}", path.display())))
    };
    if r.status().as_u16() == 304
        && let Some(mut c) = old
    {
        c.fetched_at = now_rfc3339();
        write(&c)?;
        return Ok((Refresh::NotModified(c.triggers.len()), Vec::new()));
    }
    let v = read_json(r)?;
    let triggers: Vec<Trigger> = serde_json::from_value(v["triggers"].clone())
        .map_err(|e| CliError::new(EXIT_UNREACHABLE, format!("ответ /triggers: {e}")))?;
    let warnings = strings(&v["warnings"]);
    let c = TriggersCache {
        etag: v["etag"].as_str().unwrap_or_default().to_string(),
        fetched_at: now_rfc3339(),
        server: client.base().to_string(),
        solution: sol,
        triggers,
    };
    write(&c)?;
    Ok((Refresh::Updated(c.triggers.len()), warnings))
}

/// Возраст `triggers.json`, после которого хук `prompt` сверяет его с сервером условным
/// `GET /triggers` (M7.5 §8.9 п. 3).
pub const TRIGGERS_FRESH: Duration = Duration::from_secs(5 * 60);

/// `fetched_at` пометки «кэш устарел» ([`mark_triggers_stale`]): начало эпохи Unix.
pub const TRIGGERS_STALE_AT: &str = "1970-01-01T00:00:00Z";

/// Заголовок `triggers.json` без самих триггеров (их разбор хуку `prompt` не нужен).
#[derive(Deserialize)]
struct TriggersHead {
    #[serde(default)]
    fetched_at: String,
    #[serde(default)]
    server: String,
    #[serde(default)]
    solution: Option<String>,
}

/// Кэш триггеров надо сверить с сервером `server` (M7.5 §8.9 п. 3; `None` — адрес ещё не
/// известен, без сверки адреса): файла нет или он битый, он другого сервера или решения,
/// `fetched_at` не RFC 3339 или старше [`TRIGGERS_FRESH`] (в том числе пометка
/// [`mark_triggers_stale`]).
pub fn triggers_stale(env: &Env, server: Option<&str>) -> bool {
    let head = read_json_file::<TriggersHead>(&triggers_path(&env.root))
        .ok()
        .flatten();
    let Some(h) = head else { return true };
    let sol = env.solution.as_ref().map(|s| s.id.as_str());
    if server.is_some_and(|s| h.server != s) || h.solution.as_deref() != sol {
        return true;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    zam_core::time::unix_secs(&h.fetched_at)
        .and_then(|t| u64::try_from(t).ok())
        .is_none_or(|t| now.saturating_sub(t) >= TRIGGERS_FRESH.as_secs())
}

/// Пометка «кэш триггеров устарел» после записи insight с триггерами через `zam` (M7.5 §8.9
/// п. 3): `fetched_at` = [`TRIGGERS_STALE_AT`] — следующий хук `prompt` сверит кэш с сервером.
/// Только существующий файл проекта `root` (команда не создаёт `.zeroaimemory/`); битый, сбой
/// записи — без пометки (кэш и так обновит `session-start`).
pub fn mark_triggers_stale(root: &Path) {
    let path = triggers_path(root);
    let Ok(Some(mut v)) = read_json_file::<Value>(&path) else {
        return;
    };
    let Some(o) = v.as_object_mut() else { return };
    o.insert("fetched_at".into(), Value::from(TRIGGERS_STALE_AT));
    let _ = write_json_file(&path, &v);
}

/// Запись индекса `GET /file-refs`: ссылка (`n:`/`i:`/…), вид, заголовок, состояние и символ
/// (`qual`, если ссылка на символ — M5.6 §8; кэш клиента M4.5 без поля читается).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RefItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

/// Путь индекса `GET /file-refs`: последний записанный хэш и до 5 записей.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathRefs {
    pub path: String,
    pub hash: Option<String>,
    pub items: Vec<RefItem>,
}

/// `file-refs.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileRefsCache {
    pub etag: String,
    pub fetched_at: String,
    pub server: String,
    pub solution: Option<String>,
    pub refs: Vec<PathRefs>,
}

impl FileRefsCache {
    /// Путь индекса (на Windows — без учёта регистра).
    pub fn find(&self, path: &str) -> Option<&PathRefs> {
        self.refs
            .iter()
            .find(|r| crate::cmd::refs::same_path(&r.path, path))
    }

    /// У пути есть ссылки на символы (хук правки разбирает файл, M5.6 §8).
    pub fn has_symbol_refs(&self, path: &str) -> bool {
        self.find(path)
            .is_some_and(|p| p.items.iter().any(|i| i.symbol.is_some()))
    }
}

pub fn file_refs_path(root: &Path) -> PathBuf {
    root.join(".zeroaimemory")
        .join("cache")
        .join("file-refs.json")
}

/// Индекс ссылок для сервера `server` (если известен) и решения проекта; битый — `None` и
/// строка в журнал.
pub fn usable_file_refs(env: &Env, server: Option<&str>) -> Option<FileRefsCache> {
    let sol = env.solution.as_ref().map(|s| s.id.as_str())?;
    match file_refs_for(&env.root, sol, server) {
        Ok(c) => c,
        Err(e) => {
            env.log(&format!("кэш file-refs битый, пропущен: {e}"));
            None
        }
    }
}

/// Индекс ссылок проекта `root` решения `solution` для сервера `server` (если известен): нет
/// файла или он другого решения/сервера — `Ok(None)`, битый — `Err`.
pub fn file_refs_for(
    root: &Path,
    solution: &str,
    server: Option<&str>,
) -> Result<Option<FileRefsCache>, String> {
    let Some(c) = read_json_file::<FileRefsCache>(&file_refs_path(root))? else {
        return Ok(None);
    };
    if c.solution.as_deref() != Some(solution) || server.is_some_and(|s| s != c.server) {
        return Ok(None);
    }
    Ok(Some(c))
}

/// `GET /file-refs?solution=` с `If-None-Match` и запись `file-refs.json` (304 — кэш остаётся,
/// обновляется `fetched_at`). Без решения — `None` без запроса.
pub fn refresh_file_refs(env: &Env, client: &Client) -> Result<Option<Refresh>, RefreshError> {
    let Some(sol) = env.solution.as_ref().map(|s| s.id.clone()) else {
        return Ok(None);
    };
    let path = file_refs_path(&env.root);
    let old = read_json_file::<FileRefsCache>(&path)
        .ok()
        .flatten()
        .filter(|c| {
            c.server == client.base() && c.solution.as_deref() == Some(&sol) && !c.etag.is_empty()
        });
    let inm = old.as_ref().map(|c| format!("\"{}\"", c.etag));
    let mut headers = Vec::new();
    if let Some(v) = &inm {
        headers.push(("If-None-Match", v.as_str()));
    }
    let r = client.get_with("/file-refs", &[("solution", sol.as_str())], &headers)?;
    let write = |c: &FileRefsCache| {
        write_json_file(&path, c)
            .map_err(|e| RefreshError::Cache(format!("запись {}: {e}", path.display())))
    };
    if r.status().as_u16() == 304
        && let Some(mut c) = old
    {
        c.fetched_at = now_rfc3339();
        write(&c)?;
        return Ok(Some(Refresh::NotModified(c.refs.len())));
    }
    let v = read_json(r)?;
    let refs: Vec<PathRefs> = serde_json::from_value(v["refs"].clone())
        .map_err(|e| CliError::new(EXIT_UNREACHABLE, format!("ответ /file-refs: {e}")))?;
    let c = FileRefsCache {
        etag: v["etag"].as_str().unwrap_or_default().to_string(),
        fetched_at: now_rfc3339(),
        server: client.base().to_string(),
        solution: Some(sol),
        refs,
    };
    write(&c)?;
    Ok(Some(Refresh::Updated(c.refs.len())))
}

/// Строка очереди `changed-<сессия>.jsonl` и файл `POST /files/changed`: путь, хэш и (M5.6 §8)
/// хэши тел **всех** символов файла — только при полном разборе; строка клиента M4.5 без поля
/// читается.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    pub path: String,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<zam_code::SymbolHash>>,
}

pub fn changed_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("changed-{}.jsonl", session_file_part(session)))
}

/// Открытие файла очереди на дописывание (на unix — 0600).
fn append_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// Предел очереди изменённых файлов сессии, байт: больше — очередь уплотняется
/// ([`compact_changed`]; ревью задачи 6, I1).
pub const CHANGED_QUEUE_MAX: u64 = 4 * 1024 * 1024;
/// Предел тела одного `POST /files/changed` из очереди и `zam refs check`, байт.
pub const CHANGED_BATCH_BYTES: usize = 256 * 1024;

/// Пачки строк для `POST /files/changed`: не больше [`crate::cmd::refs::FILES_MAX`] путей и
/// `max_bytes` JSON; строка, которая не влезает и одна, уходит без `symbols` (её ссылки на
/// символы сервер судит по хэшу файла — как неполный разбор).
pub fn changed_batches(files: &[Changed], max_bytes: usize) -> Vec<Vec<Changed>> {
    let mut out: Vec<Vec<Changed>> = Vec::new();
    let mut cur: Vec<Changed> = Vec::new();
    let mut size = 0usize;
    for c in files {
        let mut c = c.clone();
        let mut n = serde_json::to_vec(&c).map_or(0, |v| v.len()) + 1;
        if n > max_bytes && c.symbols.is_some() {
            c.symbols = None;
            n = serde_json::to_vec(&c).map_or(0, |v| v.len()) + 1;
        }
        if !cur.is_empty() && (size + n > max_bytes || cur.len() >= crate::cmd::refs::FILES_MAX) {
            out.push(std::mem::take(&mut cur));
            size = 0;
        }
        size += n;
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Уплотнение строк очереди: повтор пути заменяет прежнюю строку; сверх `max` байт у самых
/// старых строк снимаются `symbols` (ссылки на символы этих файлов сервер судит по хэшу).
pub fn compact_changed(lines: Vec<Changed>, max: u64) -> Vec<Changed> {
    let mut out: Vec<Changed> = Vec::new();
    for c in lines {
        out.retain(|f| !crate::cmd::refs::same_path(&f.path, &c.path));
        out.push(c);
    }
    let len = |c: &Changed| serde_json::to_vec(c).map_or(0, |v| v.len() as u64) + 1;
    let mut total: u64 = out.iter().map(len).sum();
    for c in out.iter_mut() {
        if total <= max {
            break;
        }
        if c.symbols.is_some() {
            let before = len(c);
            c.symbols = None;
            total = total - before + len(c);
        }
    }
    out
}

/// Ожидание замка очереди изменённых файлов у `post-tool` (дописывание): дольше — без замка.
const CHANGED_APPEND_WAIT: Duration = Duration::from_millis(20);
/// Ожидание замка у отправки и уплотнения (`flush_changed`, `session-start`).
const CHANGED_LOCK_WAIT: Duration = Duration::from_millis(50);
/// Жёсткий предел очереди, байт: сверх него `post-tool` строки не дописывает (строка в
/// `hooks.log`) — до уплотнения `session-start` или отправки.
pub const CHANGED_QUEUE_HARD: u64 = 4 * CHANGED_QUEUE_MAX;

/// Замок очереди `changed-…jsonl` (`.changed-….jsonl.lock`, как у очереди запусков): все, кто
/// меняет файл очереди, — под ним, иначе дописанная параллельным `post-tool` строка терялась бы
/// при переписывании (ревью задачи 6).
struct QueueLock(Option<FileLock>);

impl QueueLock {
    fn take(queue: &Path, wait: Duration) -> QueueLock {
        QueueLock(file_lock(queue, wait))
    }

    fn held(&self) -> bool {
        self.0.is_some()
    }
}

/// Строки очереди изменённых файлов сессии без замка и без изменения файла (вход влияния
/// диффа `checkpoint`, M6 §12); нет очереди — пусто.
pub fn peek_changed(env: &Env, session: &str) -> Vec<Changed> {
    read_changed(&changed_path(env, session)).0
}

/// Строки очереди (битые пропускаются) и прочитанная длина файла, байт.
fn read_changed(path: &Path) -> (Vec<Changed>, u64) {
    let bytes = std::fs::read(path).unwrap_or_default();
    let lines = bytes
        .split(|b| *b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Changed>(l).ok())
        .collect();
    (lines, bytes.len() as u64)
}

/// Переписывает очередь `q` содержимым `out` (под замком): если файл вырос после чтения
/// (`read_len` байт) — дописанное мимо замка (fail-open `post-tool`) переносится в конец
/// (ревью задачи 9A, M1).
fn replace_queue(q: &Path, read_len: u64, mut out: Vec<u8>) -> std::io::Result<()> {
    if std::fs::metadata(q).is_ok_and(|m| m.len() > read_len) {
        let all = std::fs::read(q)?;
        if let Some(tail) = all.get(read_len as usize..) {
            if !out.is_empty() && !out.ends_with(b"\n") {
                out.push(b'\n');
            }
            out.extend_from_slice(tail);
        }
    }
    write_atomic(q, &out)
}

fn changed_bytes<'a>(lines: impl IntoIterator<Item = &'a Changed>) -> Vec<u8> {
    let mut out = Vec::new();
    for c in lines {
        out.extend(serde_json::to_vec(c).unwrap_or_default());
        out.push(b'\n');
    }
    out
}

/// Дописывает файлы в очередь изменённых под замком очереди: строка на файл, все одним `write`
/// с append. Уплотнения здесь нет (ревью задачи 6: 20–40 мс на 4 МиБ — в бюджете `post-tool`):
/// очередь больше [`CHANGED_QUEUE_MAX`] — у новых строк снимаются `symbols` (ссылки на символы
/// сервер судит по хэшу файла), больше [`CHANGED_QUEUE_HARD`] — строки не дописываются.
/// Уплотняют очередь отправка ([`flush_changed`]) и `session-start` ([`compact_changed_queues`]).
pub fn queue_changed(env: &Env, session: &str, files: &[Changed]) {
    if files.is_empty() {
        return;
    }
    let path = changed_path(env, session);
    if let Err(e) = create_cache_dir(&env.cache_dir()) {
        env.log(&format!("очередь изменённых файлов: {e}"));
        return;
    }
    let _lock = QueueLock::take(&path, CHANGED_APPEND_WAIT);
    let len = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut buf = changed_bytes(files);
    if len + buf.len() as u64 > CHANGED_QUEUE_MAX {
        let lean: Vec<Changed> = files
            .iter()
            .map(|c| Changed {
                symbols: None,
                ..c.clone()
            })
            .collect();
        buf = changed_bytes(&lean);
    }
    if len + buf.len() as u64 > CHANGED_QUEUE_HARD {
        env.log(&format!(
            "очередь изменённых файлов больше {CHANGED_QUEUE_HARD} байт: {} путей не записано",
            files.len()
        ));
        return;
    }
    use std::io::Write;
    if let Err(e) = append_options()
        .open(&path)
        .and_then(|mut f| f.write_all(&buf))
    {
        env.log(&format!("очередь изменённых файлов: {e}"));
    }
}

/// Уплотнение очередей изменённых файлов больше [`CHANGED_QUEUE_MAX`] (`session-start`, вне
/// бюджета `post-tool`): под замком очереди — чтение, [`compact_changed`], атомарная запись.
pub fn compact_changed_queues(env: &Env) {
    for q in queue_files(env, None) {
        if std::fs::metadata(&q).map_or(0, |m| m.len()) <= CHANGED_QUEUE_MAX {
            continue;
        }
        let lock = QueueLock::take(&q, CHANGED_LOCK_WAIT);
        if !lock.held() {
            continue; // замок занят — в другой раз
        }
        let (lines, len) = read_changed(&q);
        let out = changed_bytes(&compact_changed(lines, CHANGED_QUEUE_MAX));
        if let Err(e) = replace_queue(&q, len, out) {
            env.log(&format!("уплотнение очереди изменённых файлов: {e}"));
        }
    }
}

/// Файлы очередей: текущей сессии или (`session = None`) всех сессий проекта.
fn queue_files(env: &Env, session: Option<&str>) -> Vec<PathBuf> {
    if let Some(s) = session {
        let p = changed_path(env, s);
        return if p.is_file() { vec![p] } else { Vec::new() };
    }
    std::fs::read_dir(env.cache_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("changed-") && n.ends_with(".jsonl"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Запас бюджета на `POST /files/changed`: меньше — очередь не отправляется (останется на
/// следующий хук).
pub const FLUSH_MIN_LEFT: Duration = Duration::from_millis(15);

/// Очередей изменённых файлов, которые один хук забирает на отправку (`session-start` шлёт
/// очереди всех сессий проекта). Каждая очередь — это замок, rename и чтение до запроса: без
/// предела при долго недоступном сервере (очереди копятся у каждой сессии) разбор съедал бы
/// бюджет до запроса, а возврат шёл уже после срока — время хука росло с числом очередей (замер
/// 17d: +8 мс на очередь, 540 мс при 32 очередях и бюджете 300). Старые очереди — первыми;
/// остальные уходят следующими хуками.
pub const FLUSH_QUEUES_MAX: usize = 8;

/// Отправка очередей изменённых файлов (fix round 1, I-2): все очереди (`session` задан —
/// только его) забираются rename во временные файлы и уходят **одним** `POST /files/changed` до
/// 500 путей (повтор пути — последний хэш); перед запросом проверяется остаток бюджета хука
/// ([`FLUSH_MIN_LEFT`]). Успех — забранное удаляется, сверх 500 — возвращается в свою очередь до
/// следующего раза; 400, 413 и 422 (запрос не примут никогда) — очередь отбрасывается со
/// строкой в `hooks.log` (fix round 1, M-6; задача 9); прочее (сеть, 5xx, 401, 403, 404, 408,
/// 410, 429: решение ещё не открыто для доступа, старый сервер) — всё возвращается.
/// Строки, дописанные во время отправки, не теряются: они в новой очереди. Без решения — ничего.
///
/// Очередей за раз — не больше [`FLUSH_QUEUES_MAX`] (старые первыми) и пока есть бюджет на
/// запрос. Если не отправлено ничего (сервер недоступен, срок), забранные файлы возвращаются
/// на место как были ([`restore_taken`]: жёсткая ссылка, без замка, чтения и записи): эта работа
/// идёт уже после срока HTTP и должна стоить как можно меньше.
///
/// Очередь, оставшаяся неотправленной без ошибки запроса, видна в `hooks.log` — каждая причина
/// своей строкой `files/changed: очередь не отправлена — …`: остаток бюджета до работы с очередью,
/// он же после её разбора (замки, rename, чтение — на занятом диске десятки мс), занятый замок
/// очереди, сбой rename. Очередь при этом на месте (не забрана или возвращена) и уйдёт со
/// следующим хуком.
pub fn flush_changed(env: &Env, client: &Client, session: Option<&str>) {
    let Some(sol) = env.solution.as_ref().map(|s| s.id.clone()) else {
        return;
    };
    if env.http_left().is_none_or(|d| d < FLUSH_MIN_LEFT) {
        // пропуск виден в журнале (раньше — молча: «очередь не ушла» было не отличить от
        // задержки соседней работы хука); без очереди пропускать нечего — строки нет
        if !queue_files(env, session).is_empty() {
            env.log(&format!(
                "files/changed: очередь не отправлена — остаток бюджета меньше {} мс (прошло {} мс)",
                FLUSH_MIN_LEFT.as_millis(),
                env.started.elapsed().as_millis()
            ));
        }
        return;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let mut queues = queue_files(env, session);
    if queues.len() > FLUSH_QUEUES_MAX {
        // старые первыми: очередь давно закрытой сессии не ждёт вечно за свежими
        queues.sort_by_key(|q| std::fs::metadata(q).and_then(|m| m.modified()).ok());
        queues.truncate(FLUSH_QUEUES_MAX);
    }
    // (очередь, забранный файл, его содержимое)
    let mut taken: Vec<(PathBuf, PathBuf, Vec<u8>)> = Vec::new();
    let mut touch_failed = false;
    for (i, q) in queues.into_iter().enumerate() {
        // бюджет на запрос кончается — остальные очереди не трогаются (уйдут следующим хуком)
        if i > 0 && env.http_left().is_none_or(|d| d < FLUSH_MIN_LEFT) {
            break;
        }
        let name = q.file_name().and_then(|n| n.to_str()).unwrap_or("changed");
        let t = q.with_file_name(format!(".{name}.{}.{nanos}.{i}.tmp", std::process::id()));
        // под замком: `post-tool`, открывший очередь до rename, допишет уже в забранный файл;
        // замок занят (уплотнение, другой хук) — очередь уйдёт в другой раз (ревью задачи 5 M6)
        let lock = QueueLock::take(&q, CHANGED_LOCK_WAIT);
        if !lock.held() {
            env.log(&format!(
                "files/changed: очередь не отправлена — замок очереди занят дольше {} мс (прошло {} мс)",
                CHANGED_LOCK_WAIT.as_millis(),
                env.started.elapsed().as_millis()
            ));
            continue;
        }
        // содержимое — под замком и **до** rename, время изменения — «сейчас»: забранный файл
        // наследует время очереди, и для очереди старше [`TMP_TTL`] он сразу «брошенный временный
        // файл» — уборка кэша ([`gc_cache`], у `session-start` идёт параллельно) удаляла его до
        // чтения, и строки терялись молча (задача 17d). Прочитанное не зависит от судьбы файла,
        // а свежее время не даёт уборке удалить его, пока идёт запрос
        let bytes = match read_and_touch(&q) {
            Ok((b, touched)) => {
                // время не освежено: забранный файл старше часа уборка кэша может удалить за
                // время запроса — строки целы (уже прочитаны), но возврат пойдёт переписыванием.
                // Одна строка на хук
                if let (Err(e), false) = (touched, touch_failed) {
                    touch_failed = true;
                    env.log(&format!("files/changed: время очереди не обновлено: {e}"));
                }
                b
            }
            // очередь уже забрал параллельный хук — не сбой
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                env.log(&format!(
                    "files/changed: очередь не отправлена — не прочитана: {e} (прошло {} мс)",
                    env.started.elapsed().as_millis()
                ));
                continue;
            }
        };
        match std::fs::rename(&q, &t) {
            Ok(()) => taken.push((q, t, bytes)),
            // очередь уже забрал параллельный хук — не сбой
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => env.log(&format!(
                "files/changed: очередь не отправлена — не забрана: {e} (прошло {} мс)",
                env.started.elapsed().as_millis()
            )),
        }
    }
    if taken.is_empty() {
        return;
    }
    flush_stall();
    // (строка, номер очереди) — повтор пути: последняя строка (хэш и символы)
    let mut files: Vec<(Changed, usize)> = Vec::new();
    for (qi, (_, _, bytes)) in taken.iter().enumerate() {
        for l in bytes.split(|b| *b == b'\n') {
            let Ok(c) = serde_json::from_slice::<Changed>(l) else {
                continue;
            };
            files.retain(|(f, _)| !crate::cmd::refs::same_path(&f.path, &c.path));
            files.push((c, qi));
        }
    }
    // пачки по байтам (ревью задачи 6, I1): строки с хэшами символов — десятки КиБ каждая
    let lines: Vec<Changed> = files.iter().map(|(c, _)| c.clone()).collect();
    let mut done = 0usize;
    for b in changed_batches(&lines, CHANGED_BATCH_BYTES) {
        if env.http_left().is_none_or(|d| d < FLUSH_MIN_LEFT) {
            // бюджет вышел уже после разбора очереди (замки, rename, чтение): раньше — молча
            env.log(&format!(
                "files/changed: очередь не отправлена — остаток бюджета меньше {} мс (прошло {} мс, \
                 очередь разобрана, возвращено путей: {})",
                FLUSH_MIN_LEFT.as_millis(),
                env.started.elapsed().as_millis(),
                lines.len() - done
            ));
            break;
        }
        let n = b.len();
        match crate::cmd::refs::post_changed_batch(client, &sol, &b) {
            Ok(_) => done += n,
            Err(e) if permanent(&e) => {
                env.log(&format!("files/changed: пачка ({n} путей) отброшена: {e}"));
                done += n;
            }
            Err(e) => {
                env.log(&format!("files/changed: {e}"));
                break;
            }
        }
    }
    let back: Vec<(Changed, usize)> = files[done..].to_vec();
    // не отправлено ничего — забранные файлы возвращаются как были, без переписывания
    let untouched = done == 0;
    for (qi, (q, t, _)) in taken.iter().enumerate() {
        if untouched && restore_taken(q, t) {
            continue;
        }
        let mine: Vec<Changed> = back
            .iter()
            .filter(|(_, i)| *i == qi)
            .map(|(c, _)| c.clone())
            .collect();
        if !mine.is_empty() {
            return_changed(env, q, mine);
        }
    }
    for (_, t, _) in &taken {
        let _ = std::fs::remove_file(t);
    }
}

/// Возврат забранной очереди `taken` на место `q` жёсткой ссылкой (сам `taken` удаляет
/// вызывающий): ссылка не создаётся, если `q` уже есть, — строки, дописанные `post-tool` за
/// время запроса в новую очередь, не затираются (rename затёр бы), и замок не нужен. `false` —
/// новая очередь уже есть, забранного файла нет (его удалила уборка кэша) или файловая система
/// без жёстких ссылок: обычный возврат слиянием из прочитанного ([`return_changed`]). Время
/// изменения у возвращённой очереди — момент, когда её забрали ([`read_and_touch`]): очередь,
/// которую пытаются отправить, уборка кэша брошенной не считает (как и прежде, когда возврат её
/// переписывал).
fn restore_taken(q: &Path, taken: &Path) -> bool {
    std::fs::hard_link(taken, q).is_ok()
}

/// Содержимое очереди и отметка времени изменения «сейчас» одним открытием файла; сбой отметки
/// чтению не мешает (прочитанное уже есть) и возвращается вторым значением — вызывающий пишет о
/// нём строку.
fn read_and_touch(q: &Path) -> std::io::Result<(Vec<u8>, std::io::Result<()>)> {
    use std::io::Read;
    let mut f = std::fs::File::options().read(true).append(true).open(q)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    let touched = touch(&f);
    Ok((bytes, touched))
}

/// Время изменения открытого файла — «сейчас»; отладочная сборка или фича `test-hooks` —
/// `ZAM_TEST_TOUCH_FAIL` (любое значение): отметка «не удалась» (строка о сбое в `hooks.log`).
fn touch(f: &std::fs::File) -> std::io::Result<()> {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var_os("ZAM_TEST_TOUCH_FAIL").is_some() {
        return Err(std::io::Error::other("тестовый сбой отметки времени"));
    }
    f.set_modified(SystemTime::now())
}

/// Точка подмены для тестов (только отладочная сборка и фича `test-hooks`, как
/// `ZAM_TEST_BINDING_STALL_MS`): `ZAM_TEST_FLUSH_STALL_MS` — пауза между разбором очередей
/// изменённых файлов и запросом (занятый диск: бюджет выходит после того, как очередь забрана).
fn flush_stall() {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_FLUSH_STALL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// Возврат неотправленных строк в очередь `q` (ревью задачи 6): под замком — **перед**
/// строками, дописанными за время отправки (они новее: повтор пути — последний хэш), вместе
/// уплотнённые ([`compact_changed`]). Замок не взят — дописывание в конец (fail-open, без потерь).
fn return_changed(env: &Env, q: &Path, back: Vec<Changed>) {
    let lock = QueueLock::take(q, CHANGED_LOCK_WAIT);
    let r = if lock.held() {
        let mut lines = back;
        let (newer, len) = read_changed(q);
        lines.extend(newer);
        replace_queue(
            q,
            len,
            changed_bytes(&compact_changed(lines, CHANGED_QUEUE_MAX)),
        )
    } else {
        use std::io::Write;
        append_options()
            .open(q)
            .and_then(|mut f| f.write_all(&changed_bytes(&back)))
    };
    if let Err(e) = r {
        env.log(&format!("возврат очереди изменённых файлов: {e}"));
    }
}

/// Строка очереди `tokens-<сессия>.jsonl`: событие и оценка токенов одного вывода.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenLine {
    pub e: String,
    pub t: u64,
}

/// Жёсткий предел очереди `tokens-<сессия>.jsonl`, байт (ревью задачи 12): сверх него строка не
/// дописывается, а в `hooks.log` пишется причина (около 2000 выводов между сетевыми хуками).
pub const TOKENS_QUEUE_MAX: u64 = 64 * 1024;

/// Событие учёта: вывод `pre-tool`.
pub const TOKENS_PRE_TOOL: &str = "pre_tool";
/// Событие учёта: вывод `post-tool` в режиме успеха (без сети).
pub const TOKENS_POST_TOOL_LOCAL: &str = "post_tool_local";

pub fn tokens_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("tokens-{}.jsonl", session_file_part(session)))
}

/// Оценка токенов текста без токенизатора — та же, что у сервера без модели
/// (`zam_markdown::ApproxCounter`): ⌈символы / 3,5⌉.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64 * 2).div_ceil(7)
}

/// Отмечает локальный вывод хука в очереди учёта (пустой текст — ничего): одна строка одним
/// `write` с append, без замка (параллельные хуки строк не смешивают). Вывод, который уйдёт в
/// очередь отложенного вывода Kimi Code ([`super::Agent::defers`], M8), учитывается не здесь, а
/// при выдаче с `prompt` ([`super::deferred`]): строка придерживается до записи в очередь вместе
/// с текстом — запись очереди получает долю по своим строкам (M8.10 §4.1).
pub fn note_tokens(env: &Env, session: &str, event: &str, text: &str) {
    // контрольная группа (M6 §12): вывода агенту нет — нет и учёта
    if text.trim().is_empty() || is_holdout(env, session) {
        return;
    }
    let line = TokenLine {
        e: event.to_string(),
        t: estimate_tokens(text.trim_end()),
    };
    if env.defers(env.kind) {
        super::deferred::hold_tokens(line, text);
        return;
    }
    queue_token_lines(env, session, std::slice::from_ref(&line));
}

/// Дописывает строки учёта в очередь `tokens-<сессия>.jsonl` одним `write` (жёсткий предел —
/// [`TOKENS_QUEUE_MAX`]).
pub fn queue_token_lines(env: &Env, session: &str, lines: &[TokenLine]) {
    if lines.is_empty() {
        return;
    }
    let event = lines[0].e.clone();
    let mut buf = Vec::new();
    for line in lines {
        buf.extend(serde_json::to_vec(line).unwrap_or_default());
        buf.push(b'\n');
    }
    let path = tokens_path(env, session);
    // жёсткий предел очереди: сервер долго недоступен — учёт теряется, а не растёт файл
    let len = std::fs::metadata(&path).map_or(0, |m| m.len());
    if len + buf.len() as u64 > TOKENS_QUEUE_MAX {
        env.log(&format!(
            "очередь учёта токенов полна ({} КиБ): вывод {event} не учтён",
            TOKENS_QUEUE_MAX / 1024
        ));
        return;
    }
    let r = create_cache_dir(&env.cache_dir()).and_then(|_| {
        use std::io::Write;
        append_options().open(&path)?.write_all(&buf)
    });
    if let Err(e) = r {
        env.log(&format!("очередь учёта токенов: {e}"));
    }
}

/// Очередь учёта токенов сессии есть.
pub fn tokens_queued(env: &Env, session: Option<&str>) -> bool {
    session.is_some_and(|id| tokens_path(env, id).is_file())
}

/// Отправка очереди учёта токенов сессии (M4.5 §9.5): файл забирается rename, строки
/// складываются по событию в `{calls, tokens}` и уходят одним `POST /sessions {id, tokens}`.
/// Успех — забранное удаляется; 400, 413, 422 — отбрасывается со строкой в `hooks.log`; прочее
/// (сеть, 5xx, старый сервер) — возвращается в очередь. Остаток бюджета меньше
/// [`FLUSH_MIN_LEFT`] — очередь ждёт следующего хука.
pub fn flush_tokens(env: &Env, client: &Client, session: &str) {
    if env.http_left().is_none_or(|d| d < FLUSH_MIN_LEFT) {
        return;
    }
    let q = tokens_path(env, session);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let name = q.file_name().and_then(|n| n.to_str()).unwrap_or("tokens");
    let t = q.with_file_name(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    if std::fs::rename(&q, &t).is_err() {
        return;
    }
    let bytes = std::fs::read(&t).unwrap_or_default();
    let mut sums: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
    for l in bytes.split(|b| *b == b'\n') {
        if let Ok(x) = serde_json::from_slice::<TokenLine>(l) {
            let s = sums.entry(x.e).or_default();
            s.0 += 1;
            s.1 = s.1.saturating_add(x.t);
        }
    }
    if !sums.is_empty() {
        let tokens: serde_json::Map<String, Value> = sums
            .iter()
            .map(|(e, (c, t))| (e.clone(), serde_json::json!({"calls": c, "tokens": t})))
            .collect();
        let body = serde_json::json!({"id": session, "tokens": tokens});
        match client.post_json("/sessions", &body) {
            Ok(_) => {}
            Err(e) if permanent(&e) => {
                env.log(&format!("sessions(tokens): очередь учёта отброшена: {e}"));
            }
            Err(e) => {
                env.log(&format!("sessions(tokens): {e}"));
                use std::io::Write;
                if let Err(e) = append_options()
                    .open(&q)
                    .and_then(|mut f| f.write_all(&bytes))
                {
                    env.log(&format!("возврат очереди учёта токенов: {e}"));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&t);
}

/// Ответ, который повтор не исправит: 400, 413, 422 (задача 9: 403, 404 и 410 бывают временными
/// — доступ к решению ещё не одобрен, сервер старше маршрута).
fn permanent(e: &CliError) -> bool {
    e.http_status()
        .is_some_and(|s| matches!(s, 400 | 413 | 422))
}

/// Массив строк JSON (остальное пропускается).
pub fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn hooks_path(env: &Env) -> PathBuf {
    env.cache_dir().join("hooks.json")
}

/// Настройки сервера из `hooks.json`: типы подсказок и препроцессинг запроса (M8.4); битый или
/// нет — `None`.
pub fn read_server_hooks(env: &Env) -> Option<(HookFlags, Option<PreprocessHook>)> {
    read_json_file::<HooksCache>(&hooks_path(env))
        .ok()
        .flatten()
        .map(|c| (c.hooks, c.preprocess))
}

/// Режимы проекта посредника памяти `hooks.proxy.modes` из `hooks.json` (M9.1 §6.2): регистрация
/// сессии хуком `prompt`, если `session-start` её не записал; битый, нет — `None`.
pub fn read_proxy_modes(env: &Env) -> Option<ProjectModes> {
    read_json_file::<HooksCache>(&hooks_path(env))
        .ok()
        .flatten()
        .and_then(|c| c.proxy)
}

/// Режимы проекта посредника памяти из ответа `/recall(session_start)` — `hooks.proxy.modes`
/// (M9.1 §6.2); нет поля (старый сервер) или не разбирается — `None`.
pub fn proxy_modes(v: &Value) -> Option<ProjectModes> {
    let m = &v["hooks"]["proxy"]["modes"];
    if !m.is_object() {
        return None;
    }
    serde_json::from_value(m.clone()).ok()
}

/// Запоминает настройки сервера из ответа `/recall(session_start)`: `hooks`, `hooks.preprocess`
/// (M8.4) и `hooks.proxy.modes` (M9.1); нет — `None`.
pub fn write_server_hooks(
    env: &Env,
    server: &str,
    hooks: HookFlags,
    preprocess: Option<PreprocessHook>,
    proxy: Option<ProjectModes>,
) {
    let c = HooksCache {
        fetched_at: now_rfc3339(),
        server: server.to_string(),
        hooks,
        preprocess,
        proxy,
    };
    if let Err(e) = write_json_file(&hooks_path(env), &c) {
        env.log(&format!("запись hooks.json: {e}"));
    }
}

/// Имя файла сессии: очищенный id (`[A-Za-z0-9_-]`, до 64 символов), `-` и 8 hex blake3
/// исходного id — разные id с одинаковой очисткой не сталкиваются.
pub fn session_file_part(id: &str) -> String {
    let clean: String = id
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let h = blake3::hash(id.as_bytes()).to_hex();
    format!("{clean}-{}", &h[..8])
}

pub fn edits_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("edits-{}", session_file_part(session)))
}

/// Отмечает правки в сессии: маркер создаётся, если его нет (без чтения и перезаписи).
pub fn mark_edits(env: &Env, session: &str) {
    let path = edits_path(env, session);
    if path.exists() {
        return;
    }
    let r = create_cache_dir(&env.cache_dir()).and_then(|_| private_options().open(&path));
    if let Err(e) = r {
        env.log(&format!("маркер правок сессии: {e}"));
    }
}

/// В сессии были правки.
pub fn had_edits(env: &Env, session: &str) -> bool {
    edits_path(env, session).is_file()
}

pub fn holdout_path(env: &Env, session: &str) -> PathBuf {
    holdout_in(&env.cache_dir(), session)
}

/// Маркер контрольной группы сессии `session` в каталоге кэша `cache` — и до [`Env`] (проверка
/// заметки посредника, M9.1, задача 11).
pub fn holdout_in(cache: &Path, session: &str) -> PathBuf {
    cache.join(format!("holdout-{}", session_file_part(session)))
}

/// Ставит (`on`) или снимает маркер контрольной группы A/B сессии (M6 §12). Ставится каждый раз
/// заново — время файла освежается, и [`gc_cache`] его не снимает у живой сессии.
pub fn mark_holdout(env: &Env, session: &str, on: bool) {
    let path = holdout_path(env, session);
    let r = if on {
        write_atomic(&path, b"")
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    };
    if let Err(e) = r {
        env.log(&format!("маркер контрольной группы сессии: {e}"));
    }
}

/// Сессия — в контрольной группе A/B по маркеру кэша (M6 §12).
pub fn is_holdout(env: &Env, session: &str) -> bool {
    holdout_path(env, session).is_file()
}

/// Успешный ответ сервера (`/recall`, `GET /sessions/{id}`) сверяет маркер сессии с меткой
/// сервера (повторное ревью задачи 12, m2–m3): `holdout: true` — маркер ставится и его время
/// освежается ([`gc_cache`] не снимет его у живой сессии); `false` или нет поля (метку сняли,
/// старый сервер) — маркер снимается.
pub fn note_holdout(env: &Env, session: Option<&str>, v: &Value) {
    let Some(id) = session else {
        return;
    };
    let on = v["holdout"].as_bool() == Some(true);
    if on || is_holdout(env, id) {
        mark_holdout(env, id, on);
    }
}

pub fn shown_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("shown-{}.json", session_file_part(session)))
}

pub fn read_shown(env: &Env, session: &str) -> Shown {
    match read_json_file(&shown_path(env, session)) {
        Ok(s) => s.unwrap_or_default(),
        Err(e) => {
            env.log(&format!("shown-файл сессии битый, начат заново: {e}"));
            Shown::default()
        }
    }
}

pub fn write_shown(env: &Env, session: &str, s: &Shown) {
    if let Err(e) = write_json_file(&shown_path(env, session), s) {
        env.log(&format!("запись shown-файла сессии: {e}"));
    }
}

/// Срок записи очереди запусков субагентов (§9.4).
pub const SPAWN_TTL: Duration = Duration::from_secs(10 * 60);
/// Записей в очереди запусков субагентов: больше — старейшие отбрасываются.
pub const SPAWN_MAX: usize = 8;
/// Замок очереди запусков старше этого — брошен (его держат только локальные шаги хука, до
/// запросов к серверу, — миллисекунды).
const SPAWN_LOCK_TTL: Duration = Duration::from_secs(5);
/// Ожидание замка очереди запусков у `subagent-start` (до запросов к серверу): дольше — работа
/// без замка (fail-open).
const SPAWN_LOCK_WAIT: Duration = Duration::from_millis(20);
/// Ожидание замка очереди запусков у `pre-tool` (бюджет 50 мс).
const SPAWN_PUSH_WAIT: Duration = Duration::from_millis(5);
/// Файл очереди без изменений дольше этого удаляет [`gc_cache`]: все его записи заведомо
/// просрочены ([`SPAWN_TTL`] с запасом).
pub const SPAWN_FILE_TTL: Duration = Duration::from_secs(3600);

/// Запуск субагента, замеченный `pre-tool` (Claude: инструмент `Agent`/`Task`): тип и начало
/// задачи (`tool_input.prompt`, до 2000 символов), её заголовок (`tool_input.description`, M8.8.3;
/// очередь прежнего клиента — без него); `at` — миллисекунды Unix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawn {
    pub at: super::journal::Timestamp,
    pub agent_type: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub fn spawn_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("spawn-{}.json", session_file_part(session)))
}

/// Замок-файл `.<имя>.lock` очереди запусков и очереди изменённых файлов (создаётся только
/// новым, внутри — токен владельца); брошенный старше [`SPAWN_LOCK_TTL`] снимается; не взят за
/// `wait` — `None` (без замка).
pub(super) fn file_lock(path: &Path, wait: Duration) -> Option<FileLock> {
    use std::io::Write;
    let name = path.file_name()?.to_str()?;
    let lock = path.with_file_name(format!(".{name}.lock"));
    let token = format!(
        "{}.{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    let t0 = std::time::Instant::now();
    loop {
        if let Ok(mut f) = o.open(&lock) {
            let _ = f.write_all(token.as_bytes());
            return Some(FileLock { path: lock, token });
        }
        let stale = std::fs::metadata(&lock)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a > SPAWN_LOCK_TTL);
        if stale {
            let _ = std::fs::remove_file(&lock);
            continue;
        }
        if t0.elapsed() >= wait {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Взятый замок-файл: снимается при `Drop`, только если в файле всё ещё свой токен
/// (`pid.nanos`) — замок, снятый как брошенный и взятый другим процессом, не удаляется
/// (ревью задачи 9A, M1).
pub(super) struct FileLock {
    path: PathBuf,
    token: String,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        if std::fs::read(&self.path).is_ok_and(|b| b == self.token.as_bytes()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Очередь запусков под замком: живые записи (моложе [`SPAWN_TTL`], старейшие первыми)
/// передаются `f`, итог пишется обратно (пусто — файл удаляется). Результат `f`; `wait` —
/// ожидание замка.
fn with_spawns<T>(
    env: &Env,
    session: &str,
    wait: Duration,
    f: impl FnOnce(&mut Vec<Spawn>) -> T,
) -> T {
    let path = spawn_path(env, session);
    let _ = create_cache_dir(&env.cache_dir());
    let lock = file_lock(&path, wait);
    let mut q: Vec<Spawn> = match read_json_file::<Vec<Spawn>>(&path) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            env.log(&format!(
                "очередь запусков субагентов битая, начата заново: {e}"
            ));
            Vec::new()
        }
    };
    let before = q.clone();
    let now = super::journal::Timestamp::now().0;
    let ttl = SPAWN_TTL.as_millis() as u64;
    q.retain(|s| now.saturating_sub(s.at.0) <= ttl);
    q.sort_by_key(|s| s.at);
    let out = f(&mut q);
    if q != before || (q.is_empty() && path.exists()) {
        let r = if q.is_empty() {
            std::fs::remove_file(&path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            })
        } else {
            write_json_file(&path, &q)
        };
        if let Err(e) = r {
            env.log(&format!("запись очереди запусков субагентов: {e}"));
        }
    }
    drop(lock);
    out
}

/// Добавляет запуск в очередь сессии (до [`SPAWN_MAX`], старейшие отбрасываются).
pub fn push_spawn(env: &Env, session: &str, s: Spawn) {
    with_spawns(env, session, SPAWN_PUSH_WAIT, |q| {
        q.push(s);
        let extra = q.len().saturating_sub(SPAWN_MAX);
        q.drain(..extra);
    });
}

/// Берёт из очереди сессии старейший живой запуск с типом `agent_type` (без учёта регистра
/// ASCII); нет такого — `None`, очередь не меняется (кроме отброса просроченных).
pub fn take_spawn(env: &Env, session: &str, agent_type: &str) -> Option<Spawn> {
    with_spawns(env, session, SPAWN_LOCK_WAIT, |q| {
        let i = q
            .iter()
            .position(|s| s.agent_type.eq_ignore_ascii_case(agent_type))?;
        Some(q.remove(i))
    })
}

/// Снимает просроченные записи очереди запусков сессии (`session-start`); нет файла — ничего.
pub fn prune_spawns(env: &Env, session: &str) {
    if spawn_path(env, session).is_file() {
        with_spawns(env, session, SPAWN_LOCK_WAIT, |_| ());
    }
}

/// Файлов кэша, которые уборка проверяет за один старт (M7.6 §9.4 п. 3).
pub const GC_BATCH: usize = 256;
/// Срок уборки кэша за один старт, мс (M7.6 §9.4 п. 3): остальное — следующим стартом.
pub const GC_MS: u64 = 30;
/// Курсор уборки кэша: имя последнего проверенного файла (M7.6 §9.4 п. 3).
pub const GC_CURSOR: &str = ".gc-cursor";

/// Срок хранения файла кэша по имени для [`gc_cache`]; не убираемый файл — `None`.
fn gc_ttl(n: &str) -> Option<Duration> {
    let session_file = (n.starts_with("shown-") && n.ends_with(".json"))
        || n.starts_with("edits-")
        || n.starts_with("holdout-")
        || (n.starts_with("events-") && n.ends_with(".jsonl"))
        || (n.starts_with("changed-") && n.ends_with(".jsonl"))
        || (n.starts_with("tokens-") && n.ends_with(".jsonl"))
        // снимок сессии (M6 §8а): состояние и очередь; метка отложенного конца (M7.6 §9.4)
        || (n.starts_with("snapst-") && n.ends_with(".json"))
        || (n.starts_with("snapq-") && n.ends_with(".json"))
        || (n.starts_with(super::snapshot_queue::END_MARK_PREFIX) && n.ends_with(".json"))
        // срок хука запроса у агента, закреплённый за сессией (M8.4 §3)
        || (n.starts_with(super::agent_timeout::PIN_PREFIX) && n.ends_with(".json"))
        // счётчик подсказки о большом контексте (M8.5 §3 п. 4) и метка сжатия Kimi (M8.5)
        || (n.starts_with(super::context_hint::PREFIX) && n.ends_with(".json"))
        || (n.starts_with(super::deferred::COMPACT_PREFIX) && n.ends_with(".json"))
        // привязка `zam mcp` к сессии (M6 §7.1): pid агента, перезаписывается каждым стартом
        || (n.starts_with(super::binding::BINDING_PREFIX) && n.ends_with(".json"))
        // M8.7: доставка с опозданием (выводится не старше 2 ч), задачи сессии, счётчик хуков
        || (n.starts_with(super::late::PREFIX) && n.ends_with(".json"))
        || (n.starts_with(super::tasks::PREFIX) && n.ends_with(".json"))
        || (n.starts_with(super::stat::PREFIX) && n.ends_with(super::stat::EXT))
        // промахи поиска кода выхода Codex (M8.10, рецензия B Important 1)
        || (n.starts_with(super::post_tool::CODEX_EXIT_PREFIX) && n.ends_with(".json"));
    if session_file {
        Some(SHOWN_TTL)
    } else if n.starts_with(super::deferred::PREFIX) && n.ends_with(".json") {
        // отложенный вывод Kimi Code (M8): записи старше суток не выдаются; выданные ссылки
        // (`defer-ids-`) и подтверждения показа (`defer-ack-`) — тот же срок (M8.10 §4.1–4.2)
        Some(super::deferred::DEFER_TTL)
    } else if n.starts_with("spawn-") && n.ends_with(".json") {
        Some(SPAWN_FILE_TTL)
    } else if n.starts_with(super::subagent_stop::TASK_PREFIX) && n.ends_with(".json") {
        // задача субагента, не дошедшего до `SubagentStop` (M8.8)
        Some(super::subagent_stop::TASK_TTL)
    } else if n.starts_with(super::subagent_stop::DONE_PREFIX) && n.ends_with(".json") {
        // очередь итогов субагентов родителю (M8.8)
        Some(super::subagent_stop::DONE_TTL)
    } else if n.starts_with('.')
        && (n.ends_with(".tmp") || n.ends_with(".lock") || n.ends_with(".trimfail"))
    {
        Some(TMP_TTL)
    } else {
        None
    }
}

/// Удаляет файлы сессий (`shown-*.json`, `edits-*`, `events-*.jsonl`, `changed-*.jsonl`,
/// `tokens-*.jsonl`, снимок сессии `snapst-*.json` и `snapq-*.json`, метки отложенного конца
/// `endq-*.json`, срок хука запроса `hookto-*.json`, счётчик подсказки о контексте
/// `ctxhint-*.json`, метка сжатия Kimi `kcompact-*.json`, доставка с опозданием `late-*.json`,
/// задачи сессии `sessinfo-*.json`, счётчик хуков `hookstat-*.jsonl` — M8.7, промахи поиска
/// кода выхода Codex `codexexit-*.json` — M8.10) и привязки
/// `agent-*.json` (M6 §7.1) старше [`SHOWN_TTL`], задачи и итоги субагентов `subtask-*.json`,
/// `subdone-*.json` (M8.8) старше суток, очереди `spawn-*.json`
/// старше [`SPAWN_FILE_TTL`] и временные `.*.tmp` и замки старше [`TMP_TTL`]. Смотрит только
/// верхний уровень кэша: подкаталоги — копии автоподъёма сроков хуков `backups/` (M8.9 T12) — не
/// трогает.
///
/// **Порцией** (M7.6 §9.4 п. 3, решение координатора): имена каталога (без `metadata`)
/// сортируются, проверяются следующие за курсором [`GC_CURSOR`] — не больше [`GC_BATCH`] файлов
/// и не дольше [`GC_MS`]; курсор — имя последнего проверенного; дошли до конца — курсор сброшен
/// (следующий старт начнёт сначала). Большой кэш чистится за несколько стартов.
pub fn gc_cache(env: &Env) {
    gc_stall();
    gc_cache_batch(env, GC_BATCH, Duration::from_millis(GC_MS));
}

/// [`gc_cache`] с пределами порции `batch` и `limit` (тесты задают свои: срок на занятом диске
/// непредсказуем). Проверено файлов.
pub fn gc_cache_batch(env: &Env, batch: usize, limit: Duration) -> usize {
    let dir = env.cache_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let t0 = std::time::Instant::now();
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| gc_ttl(n).is_some())
        .collect();
    names.sort_unstable();
    let cursor_path = dir.join(GC_CURSOR);
    let cursor = std::fs::read_to_string(&cursor_path).unwrap_or_default();
    let cursor = cursor.trim();
    let from = if cursor.is_empty() {
        0
    } else {
        names.partition_point(|n| n.as_str() <= cursor)
    };
    let mut checked = 0;
    for n in &names[from..] {
        if checked >= batch || t0.elapsed() >= limit {
            break;
        }
        checked += 1;
        let Some(ttl) = gc_ttl(n) else { continue };
        let path = dir.join(n);
        let old = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > ttl);
        if old {
            let _ = std::fs::remove_file(&path);
        }
    }
    if from + checked >= names.len() {
        // дошли до конца — следующая порция с начала
        if !cursor.is_empty() {
            let _ = std::fs::remove_file(&cursor_path);
        }
    } else if checked > 0 {
        let _ = write_atomic(&cursor_path, names[from + checked - 1].as_bytes());
    }
    checked
}

/// Точка подмены для тестов (только отладочная сборка и фича `test-hooks`, как
/// `ZAM_TEST_FLUSH_STALL_MS`): `ZAM_TEST_GC_STALL_MS` — пауза перед уборкой кэша (долгая уборка
/// на занятом диске: хук её не ждёт дольше бюджета, привязка сессии записана до неё).
fn gc_stall() {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_GC_STALL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// Запоминает текущую сессию агента проекта (`session.json`).
pub fn write_current_session(env: &Env, id: &str) {
    let c = CurrentSession {
        id: id.to_string(),
        agent: env.agent.name().to_string(),
    };
    if let Err(e) = write_json_file(&env.cache_dir().join("session.json"), &c) {
        env.log(&format!("запись session.json: {e}"));
    }
}

/// Текущая сессия агента проекта с корнем `root`: `session.json` не старше [`SESSION_TTL`].
pub fn current_session(root: &Path) -> Option<String> {
    let path = root
        .join(".zeroaimemory")
        .join("cache")
        .join("session.json");
    let age = std::fs::metadata(&path)
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?;
    if age > SESSION_TTL {
        return None;
    }
    let c: CurrentSession = read_json_file(&path).ok()??;
    let id = c.id.trim();
    (!id.is_empty() && id.chars().count() <= 128 && !id.chars().any(char::is_control))
        .then(|| id.to_string())
}

/// Сейчас в UTC, RFC 3339 с секундами (`2026-10-27T10:00:00Z`).
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    rfc3339(secs)
}

/// Секунды Unix → RFC 3339 UTC (`zam_core::time`: один календарь на сервер и клиент).
fn rfc3339(secs: u64) -> String {
    zam_core::time::rfc3339_from_secs(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// `zam triggers sync`: принудительное обновление кэша триггеров проекта.
pub fn sync(ctx: &super::super::Ctx) -> Result<(), CliError> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let env = Env::new(
        super::Kind::SessionStart,
        super::Agent::Claude,
        std::time::Instant::now(),
        cwd,
        super::super::home_dir(),
    );
    let (r, warnings) = refresh_triggers(&env, &ctx.client, true)?;
    let n = match r {
        Refresh::Updated(n) | Refresh::NotModified(n) => n,
    };
    for w in &warnings {
        eprintln!("предупреждение сервера: {w}");
    }
    let path = triggers_path(&env.root);
    if ctx.json {
        return super::super::emit_json(&serde_json::json!({
            "triggers": n,
            "path": path.display().to_string(),
            "warnings": warnings,
        }));
    }
    super::super::emit(format!("триггеров: {n} → {}\n", path.display()).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M7.1, задача 7: причина сбоя обновления кэша — код ответа без его текста, неразобранный
    /// ответ и сбой записи кэша — не «сеть» и не «срок» (среда — только транспорт и срок, их
    /// признаки ставит клиент: `client::tests::network_flag_marks_transport_only`).
    #[test]
    fn refresh_error_reason_without_response_text() {
        let status = CliError::with_problem(
            EXIT_UNREACHABLE,
            "тайна ответа (HTTP 500)",
            Some(serde_json::json!({"status": 500})),
        );
        assert_eq!(RefreshError::Request(status).reason(), "ответ: 500");
        let json = CliError::new(EXIT_UNREACHABLE, "ответ сервера не JSON: тайна");
        assert_eq!(RefreshError::Request(json).reason(), "ответ: не разобран");
        let cache = RefreshError::Cache("запись triggers.json: отказ".into());
        assert_eq!(cache.reason(), "кэш: запись triggers.json: отказ");
        // `zam triggers sync` — прежняя ошибка команды
        let e = CliError::from(RefreshError::Cache("запись x: отказ".into()));
        assert_eq!(
            (e.code, e.to_string()),
            (EXIT_UNREACHABLE, "запись x: отказ".into())
        );
    }

    /// M8.10 §11, D92: каталог кэша без игнора (нет ни `.zeroaimemory/.gitignore`, ни
    /// `cache/.gitignore`) — запись в кэш кладёт `cache/.gitignore` с `*`; есть игнор
    /// `.zeroaimemory` (`zam init`) — ничего; свой `cache/.gitignore` человека не переписывается;
    /// каталог не кэша проекта (`~/.zeroaimemory`, прочие) — без `.gitignore`.
    #[test]
    fn cache_gitignore_when_root_has_none() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/zam-cli-cache-gi");
        let _ = std::fs::remove_dir_all(&dir);
        // без игнора: запись создаёт каталог и `cache/.gitignore`
        let bare = dir.join("bare/.zeroaimemory/cache");
        write_atomic(&bare.join("session.json"), b"{}").unwrap();
        assert_eq!(std::fs::read(bare.join(".gitignore")).unwrap(), b"*\n");
        // каталог уже есть (создан без игнора другим) — следующая запись докладывает игнор
        let other = dir.join("other/.zeroaimemory/cache");
        std::fs::create_dir_all(&other).unwrap();
        write_atomic(&other.join("hooks.json"), b"{}").unwrap();
        assert_eq!(std::fs::read(other.join(".gitignore")).unwrap(), b"*\n");
        // `zam init` уже положил `.zeroaimemory/.gitignore` — ничего
        let init = dir.join("init/.zeroaimemory");
        std::fs::create_dir_all(&init).unwrap();
        std::fs::write(init.join(".gitignore"), "cache/\nlogs/\n").unwrap();
        create_cache_dir(&init.join("cache")).unwrap();
        write_atomic(&init.join("cache/session.json"), b"{}").unwrap();
        assert!(!init.join("cache/.gitignore").exists());
        // свой `cache/.gitignore` — как был
        let own = dir.join("own/.zeroaimemory/cache");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join(".gitignore"), "*.json\n").unwrap();
        write_atomic(&own.join("session.json"), b"{}").unwrap();
        assert_eq!(
            std::fs::read_to_string(own.join(".gitignore")).unwrap(),
            "*.json\n"
        );
        // не кэш проекта — без игнора
        let home = dir.join("home/.zeroaimemory");
        write_atomic(&home.join("update.json"), b"{}").unwrap();
        assert!(!home.join(".gitignore").exists());
        let plain = dir.join("plain/cache");
        write_atomic(&plain.join("x.json"), b"{}").unwrap();
        assert!(!plain.join(".gitignore").exists());
    }

    /// Ревью задачи 9A, M1: замок, перехваченный другим процессом (токен в файле чужой), при
    /// `Drop` не удаляется; свой — удаляется.
    #[test]
    fn file_lock_removed_only_by_owner() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/zam-cli-file-lock");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let q = dir.join("changed-x.jsonl");
        let l = file_lock(&q, Duration::ZERO).unwrap();
        let path = l.path.clone();
        assert!(file_lock(&q, Duration::ZERO).is_none(), "занят");
        drop(l);
        assert!(!path.exists(), "свой замок снят");
        let l = file_lock(&q, Duration::ZERO).unwrap();
        std::fs::write(&path, b"999.1").unwrap();
        drop(l);
        assert!(path.exists(), "чужой замок не тронут");
    }

    /// Ревью задачи 5 M6: очередь под чужим замком `flush_changed` не забирает (как
    /// `compact_changed_queues`) — она остаётся на месте, запроса нет. Причина — строкой в журнале
    /// хука (раньше — молча, как и сбой rename).
    #[test]
    fn flush_skips_locked_queue() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/zam-cli-flush-lock");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".zeroaimemory")).unwrap();
        std::fs::write(
            dir.join(".zeroaimemory/solution.toml"),
            "agent_solution_id = \"0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e77\"\nname = \"x\"\n",
        )
        .unwrap();
        let env = Env::new(
            super::super::Kind::SessionStart,
            super::super::Agent::Claude,
            // «старт» в будущем: бюджет не кончается, как бы ни была занята машина
            std::time::Instant::now() + Duration::from_secs(600),
            dir.clone(),
            dir.join("home"),
        );
        assert!(env.solution.is_some());
        let q = changed_path(&env, "s1");
        std::fs::create_dir_all(q.parent().unwrap()).unwrap();
        let body = changed_bytes([&line("src/a.rs", 0)]);
        std::fs::write(&q, &body).unwrap();
        let held = QueueLock::take(&q, Duration::ZERO);
        assert!(held.held());
        // сервер недоступен: попытка отправки оставила бы в журнале вторую строку — ошибку сети
        let client = Client::new("http://127.0.0.1:9", "t", None);
        flush_changed(&env, &client, Some("s1"));
        assert_eq!(std::fs::read(&q).unwrap(), body, "очередь на месте");
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(
            log.contains(
                "session-start files/changed: очередь не отправлена — замок очереди занят дольше \
                 50 мс (прошло "
            ),
            "{log}"
        );
        drop(held);
    }

    /// Повторное ревью 76458e3 (17b), M1: очередь, не отправленная из-за остатка бюджета, видна
    /// в журнале хука (с временем от старта процесса) и остаётся на месте; без очереди — тихо.
    #[test]
    fn flush_skipped_by_budget_is_logged() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/zam-cli-flush-budget");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".zeroaimemory")).unwrap();
        std::fs::write(
            dir.join(".zeroaimemory/solution.toml"),
            "agent_solution_id = \"0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e77\"\nname = \"x\"\n",
        )
        .unwrap();
        // бюджет исчерпан: процесс «стартовал» 5 с назад
        let env = Env::new(
            super::super::Kind::Checkpoint,
            super::super::Agent::Claude,
            std::time::Instant::now()
                .checked_sub(Duration::from_secs(5))
                .unwrap(),
            dir.clone(),
            dir.join("home"),
        );
        let client = Client::new("http://127.0.0.1:9", "t", None);
        let log = || std::fs::read_to_string(env.log_path()).unwrap_or_default();
        flush_changed(&env, &client, Some("s1"));
        assert_eq!(log(), "", "очереди нет — строки нет");
        let q = changed_path(&env, "s1");
        std::fs::create_dir_all(q.parent().unwrap()).unwrap();
        let body = changed_bytes([&line("src/a.rs", 0)]);
        std::fs::write(&q, &body).unwrap();
        flush_changed(&env, &client, Some("s1"));
        assert_eq!(std::fs::read(&q).unwrap(), body, "очередь на месте");
        let got = log();
        assert_eq!(got.lines().count(), 1, "{got}");
        // прошло не меньше 5 с; под нагрузкой и 6128 мс (i:01M8VEAZRYEJDB6RFC4ZNG6NVM)
        let head = "checkpoint files/changed: очередь не отправлена — остаток бюджета меньше 15 мс \
                    (прошло ";
        let tail = got
            .split_once(head)
            .map(|(_, t)| t)
            .unwrap_or_else(|| panic!("{got}"));
        let ms: u64 = tail
            .split(" мс")
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{got}"));
        assert!(ms >= 5_000, "{got}");
    }

    fn line(path: &str, symbols: usize) -> Changed {
        Changed {
            path: path.into(),
            hash: "a".repeat(64),
            symbols: (symbols > 0).then(|| {
                (0..symbols)
                    .map(|k| zam_code::SymbolHash {
                        qual: format!("function_name_{k:05}"),
                        body_hash: format!("{k:016x}"),
                    })
                    .collect()
            }),
        }
    }

    /// Ревью задачи 6, I1: пачки по байтам и числу путей; строка больше пачки — без `symbols`.
    #[test]
    fn changed_batches_by_bytes_and_count() {
        let files: Vec<Changed> = (0..40)
            .map(|i| line(&format!("src/f{i}.rs"), 1500))
            .collect();
        let one = serde_json::to_vec(&files[0]).unwrap().len();
        assert!(one > 64 * 1024, "{one}");
        let b = changed_batches(&files, CHANGED_BATCH_BYTES);
        assert!(b.len() > 1);
        assert_eq!(b.iter().map(Vec::len).sum::<usize>(), 40, "без потерь");
        for p in &b {
            let size: usize = p
                .iter()
                .map(|c| serde_json::to_vec(c).unwrap().len() + 1)
                .sum();
            assert!(size <= CHANGED_BATCH_BYTES, "{size}");
            assert!(p.iter().all(|c| c.symbols.is_some()));
        }
        // строка больше пачки — уходит без символов
        let huge = changed_batches(&[line("src/big.rs", 6000)], CHANGED_BATCH_BYTES);
        assert_eq!(huge.len(), 1);
        assert!(huge[0][0].symbols.is_none());
        // путей — не больше FILES_MAX в пачке
        let small: Vec<Changed> = (0..1200).map(|i| line(&format!("f{i}"), 0)).collect();
        let b = changed_batches(&small, CHANGED_BATCH_BYTES);
        assert!(b.iter().all(|p| p.len() <= crate::cmd::refs::FILES_MAX));
        assert_eq!(b.iter().map(Vec::len).sum::<usize>(), 1200);
    }

    /// Уплотнение очереди: повтор пути — последняя строка; сверх предела — старые без `symbols`.
    #[test]
    fn compact_changed_dedup_and_strip_oldest() {
        let mut a2 = line("src/a.rs", 0);
        a2.hash = "b".repeat(64);
        let out = compact_changed(
            vec![line("src/a.rs", 10), line("src/b.rs", 10), a2.clone()],
            u64::MAX,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], a2, "повтор пути — последняя строка");
        let lines: Vec<Changed> = (0..20)
            .map(|i| line(&format!("src/f{i}.rs"), 1500))
            .collect();
        let max = 300 * 1024;
        let out = compact_changed(lines, max);
        let total: u64 = out
            .iter()
            .map(|c| serde_json::to_vec(c).unwrap().len() as u64 + 1)
            .sum();
        assert!(total <= max, "{total}");
        assert_eq!(out.len(), 20);
        assert!(out[0].symbols.is_none(), "старые — без символов");
        assert!(out[19].symbols.is_some(), "новые — с символами");
    }

    #[test]
    fn rfc3339_known_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_793_102_461), "2026-10-27T12:01:01Z");
    }

    /// Прежний календарь клиента (до M6, задача 6) — эталон совпадения вывода.
    fn legacy_rfc3339(secs: u64) -> String {
        let days = (secs / 86_400) as i64;
        let rem = secs % 86_400;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    }

    /// `zam_core::time::rfc3339_from_secs` выводит то же, что прежний календарь клиента.
    #[test]
    fn rfc3339_matches_legacy() {
        for secs in (0..4_102_444_800_u64)
            .step_by(3_599_993)
            .chain([0, 951_782_400, 4_102_444_799])
        {
            assert_eq!(rfc3339(secs), legacy_rfc3339(secs), "{secs}");
        }
    }

    #[test]
    fn hint_line_format() {
        let t = Trigger {
            entry_id: "01J".into(),
            title: "LF  в\nскриптах".into(),
            insight_kind: "gotcha".into(),
            certainty: Some("theorem".into()),
            ..Trigger::default()
        };
        assert_eq!(
            t.hint("для **/*.sh: "),
            "ZeroAIMemory: для **/*.sh: LF в скриптах [gotcha·th] i:01J"
        );
        let bare = Trigger {
            entry_id: "01K".into(),
            title: "x".into(),
            ..Trigger::default()
        };
        assert_eq!(bare.hint(""), "ZeroAIMemory: x i:01K");
        assert!(bare.for_tool(Some("Bash")));
        let only = Trigger {
            tools: Some(vec!["bash".into()]),
            ..Trigger::default()
        };
        assert!(only.for_tool(Some("Bash")) && !only.for_tool(Some("Write")));
    }

    #[test]
    fn session_file_names_are_safe() {
        let a = session_file_part("a/b\\c:d");
        assert!(
            a.starts_with("a_b_c_d-") && a.len() == "a_b_c_d-".len() + 8,
            "{a}"
        );
        // одинаковая очистка — разные имена
        assert_ne!(session_file_part("a/b"), session_file_part("a:b"));
        assert_eq!(session_file_part(&"x".repeat(300)).len(), 64 + 1 + 8);
    }

    /// Окружение `session-start` в пустом проекте `target/tmp/zam-cli-<name>` с каталогом кэша.
    fn gc_env(name: &str) -> Env {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/tmp/zam-cli-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".zeroaimemory/cache")).unwrap();
        Env::new(
            super::super::Kind::SessionStart,
            super::super::Agent::Claude,
            std::time::Instant::now(),
            dir.clone(),
            dir.join("home"),
        )
    }

    /// Файл кэша `name`; `old` — время изменения 30 суток назад (старше [`SHOWN_TTL`]).
    fn cache_file(env: &Env, name: &str, old: bool) {
        let p = env.cache_dir().join(name);
        std::fs::write(&p, b"{}").unwrap();
        if old {
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(30 * 24 * 3600))
                .unwrap();
        }
    }

    /// Имена убираемых файлов кэша по порядку.
    fn gc_names(env: &Env) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(env.cache_dir())
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| gc_ttl(n).is_some())
            .collect();
        v.sort();
        v
    }

    /// M7.6 §9.4 п. 3: уборка за старт проверяет не больше порции файлов — следующие за курсором
    /// по имени; курсор — имя последнего проверенного, следующий старт продолжает с него; файлы
    /// не уборки (`triggers.json`) в порцию не входят; метка `endq-*` — файл сессии.
    #[test]
    fn gc_cache_batch_and_cursor() {
        let env = gc_env("gc-batch");
        for i in 0..300 {
            cache_file(&env, &format!("shown-s{i:03}-0000000{}.json", i % 10), true);
        }
        cache_file(&env, "endq-s-00000000.json", true);
        cache_file(&env, "triggers.json", true);
        let all = gc_names(&env);
        assert_eq!(all.len(), 301);
        let cursor = env.cache_dir().join(GC_CURSOR);
        assert_eq!(
            gc_cache_batch(&env, GC_BATCH, Duration::from_secs(600)),
            GC_BATCH
        );
        assert_eq!(
            std::fs::read_to_string(&cursor).unwrap(),
            all[GC_BATCH - 1],
            "курсор — последний проверенный"
        );
        assert_eq!(
            gc_names(&env),
            all[GC_BATCH..].to_vec(),
            "убраны первые по имени"
        );
        assert_eq!(gc_cache_batch(&env, GC_BATCH, Duration::from_secs(600)), 45);
        assert!(gc_names(&env).is_empty());
        assert!(!cursor.exists(), "дошли до конца — курсор сброшен");
        assert!(env.cache_dir().join("triggers.json").is_file());
        // срок порции вышел сразу — ничего не проверено, курсор на месте
        cache_file(&env, "shown-a-00000000.json", true);
        std::fs::write(&cursor, "shown-").unwrap();
        assert_eq!(gc_cache_batch(&env, GC_BATCH, Duration::ZERO), 0);
        assert_eq!(std::fs::read_to_string(&cursor).unwrap(), "shown-");
    }

    /// M7.6 §9.4 п. 3: проход до конца сбрасывает курсор, следующий начинает сначала; курсор за
    /// последним именем (файлы удалены) — тоже сброс; свежие файлы остаются.
    #[test]
    fn gc_cache_cursor_resets_at_end() {
        let env = gc_env("gc-cursor");
        for i in 0..10 {
            cache_file(&env, &format!("events-s{i}-00000000.jsonl"), false);
        }
        let cursor = env.cache_dir().join(GC_CURSOR);
        assert_eq!(gc_cache_batch(&env, 4, Duration::from_secs(600)), 4);
        assert!(cursor.exists());
        assert_eq!(gc_cache_batch(&env, 4, Duration::from_secs(600)), 4);
        assert_eq!(gc_cache_batch(&env, 4, Duration::from_secs(600)), 2);
        assert!(!cursor.exists(), "конец — курсор сброшен");
        assert_eq!(
            gc_cache_batch(&env, 4, Duration::from_secs(600)),
            4,
            "снова сначала"
        );
        std::fs::write(&cursor, "zzz").unwrap();
        assert_eq!(gc_cache_batch(&env, 4, Duration::from_secs(600)), 0);
        assert!(!cursor.exists(), "курсор за последним именем — сброс");
        assert_eq!(gc_names(&env).len(), 10, "свежие файлы не тронуты");
    }

    /// M8.9 T12, раунд правок 1, I2: копии файлов агента в `cache/backups/` уборка кэша не
    /// трогает — каталог и файлы в нём не из её имён (она смотрит только верхний уровень кэша по
    /// [`gc_ttl`]): копия годичной давности на месте, просроченный файл сессии рядом убран.
    #[test]
    fn gc_cache_keeps_backups() {
        let env = gc_env("gc-backups");
        let dir = env.cache_dir().join(super::super::raise::BACKUP_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("claude-settings.json.20251205T101500Z");
        std::fs::write(&copy, b"{}").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&copy)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(365 * 24 * 3600))
            .unwrap();
        assert_eq!(gc_ttl(super::super::raise::BACKUP_DIR), None);
        cache_file(&env, "shown-s-00000000.json", true);
        gc_cache_batch(&env, GC_BATCH, Duration::from_secs(600));
        assert!(gc_names(&env).is_empty(), "просроченный файл сессии убран");
        assert_eq!(std::fs::read(&copy).unwrap(), b"{}", "копия на месте");
    }
}
