//! Привязка `zam mcp` к сессии агента (M6 §7.1).
//!
//! Агент не сообщает MCP-серверу свою сессию, а процесс агента у хука и у `zam mcp` общий
//! (stdio-сервер MCP — подпроцесс агента, как и хуки). Поэтому хук `session-start` пишет
//! `.zeroaimemory/cache/agent-<pid>.json {session_id, agent_pid, started_at}` на каждого своего
//! предка до первого процесса агента включительно ([`procs::AGENT_PROC_NAMES`], не глубже
//! [`BINDING_ANCESTORS_MAX`]): у Codex хук и MCP могут идти через разные промежуточные
//! оболочки (`sh -c`), а общий у них — сам агент. `zam mcp` идёт по своей цепочке так же и
//! берёт самый свежий подходящий файл. Несколько агентов в одном проекте различаются pid.
//!
//! **Переиспользование pid** (ревью задачи 3, I1). Файлы на эфемерных оболочках остаются
//! после их выхода, а Windows быстро отдаёт pid новым процессам. Поэтому в файле —
//! `agent_pid` (первый агент цепочки писателя, без агента — родитель), и читатель принимает
//! файл, только если этот pid есть в **его** цепочке; файлы старше [`SESSION_TTL`] не
//! читаются.
//!
//! **[решение исполнителя задачи 3]** Агента в цепочке нет (запуск не агентом, тесты) — файл
//! пишется только на непосредственного родителя (базовое правило §7.1): иначе привязка легла
//! бы на общие процессы вроде терминала и досталась бы чужому агенту. Файл перезаписывает
//! каждый `session-start` (новая сессия, `/clear`, `resume`), удаляет `gc_cache` через 7 дней.
//!
//! **Живость сессии по процессу агента** (M8.10 §7 п. 6). Если последний процесс цепочки — агент
//! ([`procs::is_agent`]), в привязке ещё его время создания (`agent_started_at`, мс от эпохи; на
//! Linux и `agent_start_ticks` — тики поля 22), имя исполняемого файла (`agent_exe`,
//! [`procs::exe_name`]) и метка среды (`agent_host`, [`procs::host_id`]); агента в цепочке нет
//! (родитель — оболочка, которая выйдет сразу после хука) — этих полей нет (рецензия T11а,
//! Important 2). Та же привязка пишется и в файл сессии ([`session_binding_path`]): файл по pid
//! перезаписывает следующая сессия того же процесса, а последний старт сессии нужен сверке
//! (рецензия T11а, N1). `session-start` сводит привязки проекта (старты сессий) с процессами
//! машины ([`local_sessions`]) по правилу «только однозначная сверка» (решение контроллера M8.10,
//! i:01M959GMN6E9K8XBDRH1X5CJWT; свод по всем стартам — раунд правок 3). Процесс агента
//! последнего старта тот же (pid, время создания, имя) и это его самая свежая сессия — сессия
//! идёт; процессы всех её стартов завершены (процесса нет или pid у процесса с другим временем
//! создания) — оборвана; всё прочее (другая среда, у живого процесса есть сессия новее, процесс
//! прежнего старта жив, процесс не прочитался, агента не было) — ни то, ни другое: сервер решает
//! по прежнему правилу 10 мин. Список уходит серверу полем `local_sessions` в
//! `/recall(session_start)`. Привязки без новых полей (клиент до 0.0.35) в списки не ведут.
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::cache::{self, SESSION_TTL};
use super::procs::{self, Proc, ProcInfo};

/// Глубина поиска процесса агента в цепочке предков.
pub const BINDING_ANCESTORS_MAX: usize = 4;

/// Префикс имени файла привязки в кэше (`agent-<pid>.json`).
pub const BINDING_PREFIX: &str = "agent-";

pub use zam_core::snapshot::LOCAL_SESSIONS_MAX;

/// Допуск сверки времени создания процесса в мс, если тиков нет (Windows: `GetProcessTimes` —
/// время, сохранённое при создании, переводом часов не затрагивается).
pub const SAME_START_MS: u64 = 1000;

/// В отладочном режиме `parent` назначает агентом непосредственного родителя хука,
/// а `none` моделирует запуск без агента. Оба режима изолируют тест от внешнего клиента.
#[cfg(debug_assertions)]
pub const TEST_BINDING_AGENT_ENV: &str = "ZAM_TEST_BINDING_AGENT";

/// Срок сбора `local_sessions` у `session-start`: чтение привязок, ключ своего процесса и сверка
/// процессов агентов по pid.
pub const LOCAL_COLLECT: Duration = Duration::from_millis(50);
/// Подмена срока сбора в отладочной сборке, мс (тесты процессом на занятой машине).
#[cfg(debug_assertions)]
pub const TEST_LOCAL_COLLECT_ENV: &str = "ZAM_TEST_LOCAL_COLLECT_MS";

/// Срок сбора `local_sessions`: [`LOCAL_COLLECT`]; в отладочной сборке — подмена
/// `ZAM_TEST_LOCAL_COLLECT_MS`.
pub fn local_collect() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var(TEST_LOCAL_COLLECT_ENV)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    LOCAL_COLLECT
}

/// Файл привязки.
#[derive(Debug, Serialize, Deserialize)]
struct Binding {
    session_id: String,
    /// Процесс агента, к которому относится привязка (см. модуль).
    agent_pid: u32,
    /// RFC 3339 UTC.
    started_at: String,
    /// Время создания процесса агента, мс от эпохи (M8.10 §7 п. 6); агента в цепочке нет, не
    /// прочиталось или привязка клиента до 0.0.35 — нет (как и прочих полей ниже).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_started_at: Option<u64>,
    /// Linux: время создания процесса агента в тиках от загрузки (поле 22 `/proc/<pid>/stat`) —
    /// сверка по ним, без `btime` (перевод часов его сдвигает).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_start_ticks: Option<u64>,
    /// Имя исполняемого файла процесса агента ([`procs::exe_name`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_exe: Option<String>,
    /// Метка среды процесса агента ([`procs::host_id`]): привязка другой среды не сверяется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_host: Option<String>,
}

/// Найденная привязка: сессия, файл и его время изменения (по нему из нескольких подходящих
/// файлов выбирается самый свежий; новую сессию после `/clear` `zam mcp` берёт следующим
/// поиском привязки).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub session: String,
    pub path: PathBuf,
    pub mtime: SystemTime,
}

/// Файл привязки процесса `pid`.
pub fn binding_path(root: &Path, pid: u32) -> PathBuf {
    root.join(".zeroaimemory")
        .join("cache")
        .join(format!("{BINDING_PREFIX}{pid}.json"))
}

/// Предки до первого процесса агента включительно; агента нет — только родитель.
pub fn chain() -> Vec<Proc> {
    if test_agent_parent().is_some() {
        return procs::ancestors(1);
    }
    let all = procs::ancestors(BINDING_ANCESTORS_MAX);
    match all.iter().position(procs::is_agent) {
        Some(i) => all.into_iter().take(i + 1).collect(),
        None => all.into_iter().take(1).collect(),
    }
}

/// Файл последней привязки сессии `session` (`agent-s-<имя>.json`, [`cache::session_file_part`];
/// M8.10 §7 п. 6, рецензия T11а, N1): файлы по pid перезаписывает следующая сессия того же
/// процесса, а этот — только следующий старт самой сессии. [`find_binding`] его не читает (он не
/// по pid цепочки), [`local_sessions`] и уборка кэша — читают (префикс [`BINDING_PREFIX`]).
pub fn session_binding_path(root: &Path, session: &str) -> PathBuf {
    root.join(".zeroaimemory").join("cache").join(format!(
        "{BINDING_PREFIX}s-{}.json",
        cache::session_file_part(session)
    ))
}

/// Пишет привязку сессии `session` на предков текущего процесса (см. модуль) и в файл сессии
/// ([`session_binding_path`]). Цепочка не прочиталась — только файл сессии, без процесса
/// (`agent_pid` 0, без полей): последний старт сессии не сверить. Сбой записи одного файла не
/// прерывает остальные — файл сессии пишется всегда (рецензия T11а, R2); первая ошибка уходит
/// вызывающему (строка в `hooks.log`).
pub fn write_binding(root: &Path, session: &str) -> io::Result<()> {
    // медленная цепочка или диск (тесты бюджета хука, M6 задача 5): только отладочная сборка
    // (бинарник интеграционных тестов) и фича `test-hooks`
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_BINDING_STALL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let chain = chain();
    // процесс агента для живости (M8.10 §7 п. 6): только агент, прочитанный целиком
    let key = procs::host_id().and_then(|h| agent_key(&chain, h));
    let b = Binding {
        session_id: session.to_string(),
        agent_pid: chain.last().map_or(0, |p| p.pid),
        started_at: cache::now_rfc3339(),
        agent_started_at: key.as_ref().map(|k| k.at),
        agent_start_ticks: key.as_ref().and_then(|k| k.ticks),
        agent_exe: key.as_ref().map(|k| k.exe.clone()),
        agent_host: key.map(|k| k.host),
    };
    let mut first: io::Result<()> = Ok(());
    for p in &chain {
        if let Err(e) = cache::write_json_file(&binding_path(root, p.pid), &b)
            && first.is_ok()
        {
            first = Err(e);
        }
    }
    // последним — файл сессии: его время — время последнего старта сессии
    let last = cache::write_json_file(&session_binding_path(root, session), &b);
    first.and(last)
}

/// Самая свежая (по времени изменения файла; при равенстве — ближняя) подходящая привязка по
/// цепочке `chain` (см. модуль): файл не старше [`SESSION_TTL`], `agent_pid` из этой же
/// цепочки, корректный id (непустой, до 128 печатных символов). Свежая, а не ближняя (ревью
/// задачи 3, m3): файл промежуточной оболочки мог остаться от прежней сессии того же агента.
pub fn find_binding(root: &Path, chain: &[Proc]) -> Option<Found> {
    let mut best: Option<Found> = None;
    for p in chain {
        let Some(f) = one(root, chain, p.pid) else {
            continue;
        };
        if best.as_ref().is_none_or(|b| f.mtime > b.mtime) {
            best = Some(f);
        }
    }
    best
}

/// Привязка из файла процесса `pid`, если она подходит цепочке `chain`.
fn one(root: &Path, chain: &[Proc], pid: u32) -> Option<Found> {
    let path = binding_path(root, pid);
    let mtime = std::fs::metadata(&path).ok()?.modified().ok()?;
    // время в будущем (часы сдвинуты) — как свежий файл
    let age = SystemTime::now()
        .duration_since(mtime)
        .unwrap_or(Duration::ZERO);
    if age > SESSION_TTL {
        return None;
    }
    let b: Binding = cache::read_json_file(&path).ok()??;
    if !chain.iter().any(|c| c.pid == b.agent_pid) {
        return None;
    }
    let id = b.session_id.trim();
    valid_id(id).then(|| Found {
        session: id.to_string(),
        path,
        mtime,
    })
}

/// Корректный id сессии привязки: непустой, до 128 печатных символов.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= 128 && !id.chars().any(char::is_control)
}

/// Сессия из привязки по своей цепочке предков ([`find_binding`]).
#[cfg_attr(not(test), allow(dead_code))]
pub fn read_binding(root: &Path) -> Option<String> {
    find_binding(root, &chain()).map(|f| f.session)
}

/// Свидетельство живости сессий проекта по процессам агента этой машины (M8.10 §7 п. 6): поле
/// `local_sessions` в `/recall(session_start)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LocalSessions {
    /// Процесс агента сессии жив, и это его текущая сессия.
    pub live: Vec<String>,
    /// Процесс агента завершился (pid свободен или достался процессу с другим временем
    /// создания).
    pub gone: Vec<String>,
}

/// Процесс агента для живости (M8.10 §7 п. 6): что пишет привязка и с чем сверяется процесс.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    pub pid: u32,
    /// Время создания, мс от эпохи.
    pub at: u64,
    /// Linux — время создания в тиках от загрузки ([`ProcInfo::start_ticks`]).
    pub ticks: Option<u64>,
    /// Имя исполняемого файла ([`procs::exe_name`]).
    pub exe: String,
    /// Метка среды ([`procs::host_id`]).
    pub host: String,
}

impl AgentKey {
    /// Время создания совпало ([`procs::StartMark::same`], допуск мс — [`SAME_START_MS`]): есть
    /// тики у обоих — по ним (Linux, от часов не зависят); нет ни у кого — мс (Windows); у одного
    /// есть, у другого нет — не решить.
    fn same_start(&self, at: Option<u64>, ticks: Option<u64>) -> Option<bool> {
        let mine = procs::StartMark {
            ms: Some(self.at),
            ticks: self.ticks,
        };
        mine.same(&procs::StartMark { ms: at, ticks }, SAME_START_MS)
    }

    /// Тот же процесс, что `other` (обе стороны — привязки или ключ своего процесса).
    fn same_process(&self, other: &AgentKey) -> bool {
        self.pid == other.pid
            && self.exe == other.exe
            && self.same_start(Some(other.at), other.ticks) == Some(true)
    }
}

/// Подмена роли родителя хука действует только в отладочной сборке.
fn test_agent_parent() -> Option<bool> {
    #[cfg(debug_assertions)]
    match std::env::var(TEST_BINDING_AGENT_ENV).as_deref() {
        Ok("parent") => return Some(true),
        Ok("none") => return Some(false),
        _ => {}
    }
    None
}

/// Процесс агента цепочки `chain` в среде `host` (M8.10 §7 п. 6): последний процесс цепочки —
/// агент ([`procs::is_agent`]), его время создания и имя прочитались. Иначе `None`: агента в
/// цепочке нет — родитель (оболочка `bash -c`) выйдет сразу после хука, и привязка
/// свидетельствовала бы о нём (рецензия T11а, Important 2).
fn agent_key(chain: &[Proc], host: String) -> Option<AgentKey> {
    let last = chain.last()?;
    if !test_agent_parent().unwrap_or_else(|| procs::is_agent(last)) {
        return None;
    }
    let me = procs::info(last.pid);
    Some(AgentKey {
        pid: last.pid,
        at: me.started_at?,
        ticks: me.start_ticks,
        exe: me.name?,
        host,
    })
}

/// Свой процесс агента в среде `host` — те же значения, что пишет [`write_binding`] этого
/// старта: сбор [`local_sessions`] не ждёт записи своей привязки (её пишет параллельный поток,
/// рецензия T11а, Important 1).
pub fn own_agent_key(host: &str) -> Option<AgentKey> {
    agent_key(&chain(), host.to_string())
}

/// Состояние процесса агента привязки по сверке.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcState {
    /// Тот же процесс жив.
    Alive,
    /// Процесса нет или pid у процесса с другим временем создания.
    Gone,
    /// Не решить: процесс не прочитался, имя другое при том же времени создания.
    Unknown,
}

/// Привязка проекта для живости: сессия, время изменения файла, процесс агента (`None` — полей
/// нет, привязка другой среды: процесс этого старта сессии не сверить).
struct Rec {
    session: String,
    mtime: SystemTime,
    agent: Option<AgentKey>,
}

/// Свидетельство живости сессий проекта `root` (M8.10 §7 п. 6, см. модуль). `own` — своя сессия
/// (не в списках), `own_key` — свой процесс агента ([`own_agent_key`]), `host` — метка этой среды,
/// `probe` — процесс по pid ([`procs::probe`]: `None` — процесса нет). Берутся привязки
/// `agent-*.json` не старше [`SESSION_TTL`] — по pid цепочки и по сессии
/// ([`session_binding_path`]); привязки сессии — её **старты** (решение контроллера T11а,
/// раунд правок 3: свод по всем стартам). Процесс привязки сверяется по pid, времени создания
/// ([`AgentKey::same_start`]) и имени: тот же жив, процесса нет (или время создания другое),
/// не решить (полей нет, другая среда — рецензия T11а, Important 3; не прочитался; имя другое
/// при том же времени создания).
/// - `live` — процесс **последнего** старта (привязки с самым поздним временем файла; при равном
///   времени — хоть одна, Ruling F7) жив, и это его текущая сессия: нет привязки другой сессии
///   того же процесса свежее и `own_key` — не он (рецензия T11а, Important 1);
/// - `gone` — процессы **всех** стартов сессии достоверно завершены: прежний старт, чей процесс
///   жив или не решён, снимает `gone` (рецензия T11а, R1: сессию продолжили во втором процессе и
///   закрыли его, а первый ещё работает; часы ушли назад между стартами);
/// - иначе — ни в один список (прежнее правило сервера).
///
/// Вместе не больше [`LOCAL_SESSIONS_MAX`], свежие (по последнему старту) первыми. Процессы
/// спрашиваются по одному pid, срок `until` проверяется перед каждым (рецензия T11а, Minor 3);
/// срок вышел или нет каталога кэша — `None`: поля нет, действует прежнее правило сервера.
pub fn local_sessions(
    root: &Path,
    own: &str,
    own_key: Option<&AgentKey>,
    host: &str,
    mut probe: impl FnMut(u32) -> Option<ProcInfo>,
    until: Instant,
) -> Option<LocalSessions> {
    if Instant::now() > until {
        return None;
    }
    let dir = root.join(".zeroaimemory").join("cache");
    let now = SystemTime::now();
    let mut recs: Vec<Rec> = Vec::new();
    for e in std::fs::read_dir(&dir).ok()? {
        if Instant::now() > until {
            return None;
        }
        let Ok(e) = e else { continue };
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(BINDING_PREFIX) && name.ends_with(".json")) {
            continue;
        }
        let path = e.path();
        // `DirEntry::metadata`: на Windows — из записи каталога, без второго обращения к файлу
        let Some(mtime) = e.metadata().ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        if now.duration_since(mtime).unwrap_or(Duration::ZERO) > SESSION_TTL {
            continue;
        }
        let Ok(Some(b)) = cache::read_json_file::<Binding>(&path) else {
            continue;
        };
        let id = b.session_id.trim();
        if !valid_id(id) {
            continue;
        }
        let agent = match (b.agent_started_at, b.agent_exe, b.agent_host) {
            (Some(at), Some(exe), Some(h)) if h == host => Some(AgentKey {
                pid: b.agent_pid,
                at,
                ticks: b.agent_start_ticks,
                exe,
                host: h,
            }),
            _ => None,
        };
        recs.push(Rec {
            session: id.to_string(),
            mtime,
            agent,
        });
    }
    // сессия → её привязки (все старты)
    let mut starts: HashMap<&str, Vec<&Rec>> = HashMap::new();
    for r in recs.iter().filter(|r| r.session != own) {
        starts.entry(r.session.as_str()).or_default().push(r);
    }
    // процессы — по одному pid, со сроком между ними
    let mut seen: HashMap<u32, Option<ProcInfo>> = HashMap::new();
    for k in starts.values().flatten().filter_map(|r| r.agent.as_ref()) {
        if seen.contains_key(&k.pid) {
            continue;
        }
        if Instant::now() > until {
            return None;
        }
        seen.insert(k.pid, probe(k.pid));
    }
    let state = |r: &Rec| {
        let Some(k) = r.agent.as_ref() else {
            return ProcState::Unknown;
        };
        let Some(Some(p)) = seen.get(&k.pid) else {
            return ProcState::Gone;
        };
        match (k.same_start(p.started_at, p.start_ticks), p.name.as_deref()) {
            // pid у процесса с другим временем создания
            (Some(false), _) => ProcState::Gone,
            (Some(true), Some(n)) if n == k.exe => ProcState::Alive,
            _ => ProcState::Unknown,
        }
    };
    // текущая сессия процесса привязки `r`: нет привязки другой сессии того же процесса свежее,
    // свой процесс — не он
    let current = |r: &Rec| {
        r.agent.as_ref().is_some_and(|k| {
            own_key.is_none_or(|o| !o.same_process(k))
                && !recs.iter().any(|o| {
                    o.session != r.session
                        && o.mtime > r.mtime
                        && o.agent.as_ref().is_some_and(|a| a.same_process(k))
                })
        })
    };
    // сессия → (последний старт, `live`); не решена — нет в списке
    let mut order: Vec<(&str, SystemTime, bool)> = Vec::new();
    for (&id, rs) in &starts {
        let Some(last) = rs.iter().map(|r| r.mtime).max() else {
            continue;
        };
        let live = rs
            .iter()
            .any(|&r| r.mtime == last && state(r) == ProcState::Alive && current(r));
        let gone = !live && rs.iter().all(|&r| state(r) == ProcState::Gone);
        if live || gone {
            order.push((id, last, live));
        }
    }
    // свежие первыми; при равном времени — по id (порядок без случайности `HashMap`)
    order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    order.truncate(LOCAL_SESSIONS_MAX);
    if Instant::now() > until {
        return None;
    }
    let mut out = LocalSessions::default();
    for (id, _, live) in order {
        if live {
            out.live.push(id.to_string());
        } else {
            out.gone.push(id.to_string());
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use procs::{set_fake_ancestors, set_fake_processes};

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-binding")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn p(pid: u32, name: &str) -> Proc {
        Proc {
            pid,
            name: name.into(),
        }
    }

    fn put(root: &Path, pid: u32, session: &str, agent_pid: u32) {
        let path = binding_path(root, pid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                r#"{{"session_id": "{session}", "agent_pid": {agent_pid}, "started_at": "2026-11-05T00:00:00Z"}}"#
            ),
        )
        .unwrap();
    }

    /// Codex: хук — `zam ← sh ← codex`, MCP — `zam ← bash ← codex`; общий предок — `codex`.
    /// Файлы — на `sh` и `codex`, выше агента — нет; MCP находит сессию через `codex`.
    #[test]
    fn binding_found_via_fake_ancestors() {
        let root = tmp("fake-ancestors");
        set_fake_ancestors(vec![p(11, "sh"), p(22, "codex"), p(33, "explorer")]);
        write_binding(&root, "sess-1").unwrap();
        assert!(binding_path(&root, 11).is_file());
        assert!(binding_path(&root, 22).is_file());
        assert!(!binding_path(&root, 33).is_file(), "выше агента не пишется");
        let f: serde_json::Value =
            serde_json::from_slice(&std::fs::read(binding_path(&root, 11)).unwrap()).unwrap();
        assert_eq!(f["agent_pid"], 22, "{f}");
        set_fake_ancestors(vec![p(44, "bash"), p(22, "codex"), p(33, "explorer")]);
        assert_eq!(read_binding(&root).as_deref(), Some("sess-1"));
        // `/clear` — новая сессия у того же агента
        set_fake_ancestors(vec![p(55, "cmd"), p(22, "codex")]);
        write_binding(&root, "sess-2").unwrap();
        set_fake_ancestors(vec![p(44, "bash"), p(22, "codex")]);
        assert_eq!(read_binding(&root).as_deref(), Some("sess-2"));
        // ближний предок сильнее: свой файл у промежуточной оболочки
        set_fake_ancestors(vec![p(55, "cmd"), p(22, "codex")]);
        assert_eq!(read_binding(&root).as_deref(), Some("sess-2"));
        // другой агент того же проекта — свой pid, чужую привязку не видит
        set_fake_ancestors(vec![p(66, "bash"), p(77, "claude"), p(33, "explorer")]);
        assert_eq!(read_binding(&root), None);
        // агента в цепочке нет — только родитель
        set_fake_ancestors(vec![p(88, "pwsh"), p(33, "explorer")]);
        write_binding(&root, "sess-3").unwrap();
        assert!(binding_path(&root, 88).is_file());
        assert!(!binding_path(&root, 33).is_file());
        assert_eq!(read_binding(&root).as_deref(), Some("sess-3"));
        set_fake_ancestors(vec![p(66, "bash"), p(77, "claude")]);
        assert_eq!(read_binding(&root), None);
        // цепочка не прочиталась — ни записи по pid (только файл сессии без процесса), ни чтения
        set_fake_ancestors(Vec::new());
        write_binding(&root, "sess-4").unwrap();
        assert_eq!(read_binding(&root), None);
        assert!(session_binding_path(&root, "sess-4").is_file());
        // битый и некорректный файл — как нет
        std::fs::write(binding_path(&root, 99), "{").unwrap();
        set_fake_ancestors(vec![p(99, "node")]);
        assert_eq!(read_binding(&root), None);
        put(&root, 99, " ", 99);
        assert_eq!(read_binding(&root), None);
        // файл прежнего формата (без agent_pid) не принимается
        std::fs::write(
            binding_path(&root, 99),
            r#"{"session_id": "old", "started_at": "2026-11-05T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(read_binding(&root), None);
    }

    /// I1: pid умершей оболочки достался процессу в моей цепочке, а файл на нём — от чужого
    /// агента (его `agent_pid` вне моей цепочки): не принимается; свой агент дальше по цепочке —
    /// находится.
    #[test]
    fn foreign_file_on_reused_pid_ignored() {
        let root = tmp("reused-pid");
        put(&root, 101, "foreign", 500);
        set_fake_ancestors(vec![p(101, "bash"), p(202, "claude")]);
        assert_eq!(read_binding(&root), None);
        put(&root, 202, "mine", 202);
        assert_eq!(read_binding(&root).as_deref(), Some("mine"));
    }

    /// m3: из подходящих файлов цепочки берётся самый свежий: старая привязка на оболочке
    /// (прежняя сессия) не перекрывает новую на агенте.
    #[test]
    fn freshest_binding_wins() {
        let root = tmp("freshest");
        put(&root, 111, "old", 222);
        put(&root, 222, "new", 222);
        let older = SystemTime::now() - Duration::from_secs(600);
        std::fs::File::options()
            .write(true)
            .open(binding_path(&root, 111))
            .unwrap()
            .set_modified(older)
            .unwrap();
        set_fake_ancestors(vec![p(111, "bash"), p(222, "codex")]);
        assert_eq!(read_binding(&root).as_deref(), Some("new"));
        // ближний свежее — он
        let newer = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(binding_path(&root, 111))
            .unwrap()
            .set_modified(newer)
            .unwrap();
        assert_eq!(read_binding(&root).as_deref(), Some("old"));
    }

    /// Файл старше `SESSION_TTL` не читается.
    #[test]
    fn stale_binding_ignored() {
        let root = tmp("stale");
        put(&root, 303, "old-sess", 303);
        set_fake_ancestors(vec![p(303, "codex")]);
        assert_eq!(read_binding(&root).as_deref(), Some("old-sess"));
        let old = SystemTime::now() - SESSION_TTL - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(binding_path(&root, 303))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(read_binding(&root), None);
    }

    // ---------- M8.10 §7 п. 6: живость сессии по процессу агента ----------

    use procs::FAKE_HOST;

    fn pi(pid: u32, name: Option<&str>, started_at: Option<u64>) -> ProcInfo {
        ProcInfo {
            pid,
            name: name.map(str::to_string),
            started_at,
            start_ticks: None,
        }
    }

    /// Общая точка отсчёта времени файлов: одинаковый `age` — одинаковое время файла (привязки
    /// одного старта).
    fn base() -> SystemTime {
        static BASE: std::sync::OnceLock<SystemTime> = std::sync::OnceLock::new();
        *BASE.get_or_init(SystemTime::now)
    }

    /// Файл `v` по пути `path`; время файла — `age` секунд до [`base`].
    fn write_at(path: &Path, v: serde_json::Value, age: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, v.to_string()).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(base() - Duration::from_secs(age))
            .unwrap();
    }

    /// Файл привязки `v` на `pid`; время файла — `age` секунд до [`base`].
    fn put_json(root: &Path, pid: u32, v: serde_json::Value, age: u64) {
        write_at(&binding_path(root, pid), v, age);
    }

    /// Привязка нового формата среды [`FAKE_HOST`]: сессия и процесс агента (pid, время создания,
    /// имя).
    fn agent_json(session: &str, agent: (u32, u64, &str)) -> serde_json::Value {
        serde_json::json!({
            "session_id": session,
            "agent_pid": agent.0,
            "started_at": "2026-12-06T00:00:00Z",
            "agent_started_at": agent.1,
            "agent_exe": agent.2,
            "agent_host": FAKE_HOST,
        })
    }

    /// Привязка [`agent_json`] на `pid`; время файла — `age` секунд до [`base`].
    fn put_agent(root: &Path, pid: u32, session: &str, agent: (u32, u64, &str), age: u64) {
        put_json(root, pid, agent_json(session, agent), age);
    }

    /// Привязка [`agent_json`] в файле сессии ([`session_binding_path`]).
    fn put_session(root: &Path, session: &str, agent: (u32, u64, &str), age: u64) {
        write_at(
            &session_binding_path(root, session),
            agent_json(session, agent),
            age,
        );
    }

    fn until() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    fn ls(live: &[&str], gone: &[&str]) -> Option<LocalSessions> {
        Some(LocalSessions {
            live: live.iter().map(|s| s.to_string()).collect(),
            gone: gone.iter().map(|s| s.to_string()).collect(),
        })
    }

    /// Сбор среды [`FAKE_HOST`] с процессами `procs` (нет pid в списке — процесса нет).
    fn run(
        root: &Path,
        own: &str,
        own_key: Option<&AgentKey>,
        procs: &[ProcInfo],
    ) -> Option<LocalSessions> {
        let probe = |pid: u32| procs.iter().find(|p| p.pid == pid).cloned();
        local_sessions(root, own, own_key, FAKE_HOST, probe, until())
    }

    fn key(pid: u32, at: u64, exe: &str) -> AgentKey {
        AgentKey {
            pid,
            at,
            ticks: None,
            exe: exe.into(),
            host: FAKE_HOST.into(),
        }
    }

    /// Запись привязки при агенте в цепочке — время создания, имя (по пути exe, не усечённое:
    /// Ruling F6) и метка среды из `procs::info`/`procs::host_id`; такая привязка — `live`, пока
    /// процесс тот же; ключ своего процесса — те же значения; процесс не прочитался — полей нет.
    #[test]
    fn write_binding_records_agent_start_and_exe() {
        let root = tmp("local-write");
        let long = "codex-x86_64-unknown-linux-musl";
        set_fake_ancestors(vec![p(11, "sh"), p(22, "codex")]);
        set_fake_processes(vec![pi(22, Some(long), Some(1_765_000_000_123))]);
        write_binding(&root, "sess-w").unwrap();
        let f: serde_json::Value =
            serde_json::from_slice(&std::fs::read(binding_path(&root, 11)).unwrap()).unwrap();
        assert_eq!(f["agent_pid"], 22, "{f}");
        assert_eq!(f["agent_started_at"], 1_765_000_000_123u64, "{f}");
        assert_eq!(f["agent_exe"], long, "{f}");
        assert_eq!(f["agent_host"], FAKE_HOST, "{f}");
        assert!(f.get("agent_start_ticks").is_none(), "{f}");
        // та же привязка — в файле сессии (N1)
        let sf: serde_json::Value =
            serde_json::from_slice(&std::fs::read(session_binding_path(&root, "sess-w")).unwrap())
                .unwrap();
        assert_eq!(sf, f);
        let me = own_agent_key(FAKE_HOST).expect("свой процесс агента");
        assert_eq!(me, key(22, 1_765_000_000_123, long));
        let fake = procs::probe;
        assert_eq!(
            local_sessions(&root, "other", None, FAKE_HOST, fake, until()),
            ls(&["sess-w"], &[])
        );
        // процесс не прочитался — полей нет, привязка в списки не идёт
        set_fake_processes(vec![pi(22, None, None)]);
        write_binding(&root, "sess-x").unwrap();
        let f: serde_json::Value =
            serde_json::from_slice(&std::fs::read(binding_path(&root, 22)).unwrap()).unwrap();
        for k in [
            "agent_started_at",
            "agent_exe",
            "agent_host",
            "agent_start_ticks",
        ] {
            assert!(f.get(k).is_none(), "{k}: {f}");
        }
        assert_eq!(own_agent_key(FAKE_HOST), None);
        // файл сессии `sess-w` (её последний старт) не тронут
        assert!(session_binding_path(&root, "sess-w").is_file());
    }

    /// Important 2 рецензии T11а: агента в цепочке нет (родитель — оболочка, которая выйдет сразу
    /// после хука) — привязка на родителя без полей процесса, ключа своего процесса нет, сессия
    /// не в списках, даже когда оболочки уже нет.
    #[test]
    fn no_agent_in_chain_no_liveness_fields() {
        let root = tmp("local-no-agent");
        set_fake_ancestors(vec![p(88, "bash"), p(33, "explorer")]);
        set_fake_processes(vec![pi(88, Some("bash"), Some(5_000))]);
        write_binding(&root, "sess-sh").unwrap();
        let f: serde_json::Value =
            serde_json::from_slice(&std::fs::read(binding_path(&root, 88)).unwrap()).unwrap();
        assert_eq!(f["agent_pid"], 88, "{f}");
        for k in [
            "agent_started_at",
            "agent_exe",
            "agent_host",
            "agent_start_ticks",
        ] {
            assert!(f.get(k).is_none(), "{k}: {f}");
        }
        assert_eq!(own_agent_key(FAKE_HOST), None);
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &[]));
    }

    /// Живые и оборванные сессии: процесс тот же — `live` (и длинное имя Linux без усечения,
    /// F6); процесса нет — `gone`; привязки последнего старта сессии (одно время файла) сводятся
    /// (F7): хоть одна `live` — `live`, нет `live`, но есть нерешённая (процесс не прочитался) —
    /// сессии нет в списках; свежие первыми; повтор id (файл на каждого предка) — один раз.
    #[test]
    fn local_live_and_gone_merged() {
        let root = tmp("local-merged");
        let long = "codex-x86_64-unknown-linux-musl";
        let procs = [
            pi(10, Some(long), Some(5_000_000)),
            pi(20, Some("claude"), Some(7_000)),
            pi(50, None, None),
        ];
        put_agent(&root, 11, "a", (10, 5_000_000, long), 10);
        put_agent(&root, 10, "a", (10, 5_000_000, long), 10);
        put_agent(&root, 30, "b", (30, 1_000, "claude"), 20);
        put_agent(&root, 41, "d", (20, 7_000, "claude"), 30);
        put_agent(&root, 42, "d", (99, 1_000, "claude"), 30);
        put_agent(&root, 51, "e", (50, 2_000, "kimi"), 5);
        put_agent(&root, 52, "e", (98, 2_000, "kimi"), 5);
        assert_eq!(run(&root, "own", None, &procs), ls(&["a", "d"], &["b"]));
        // имя, усечённое как `comm` Linux (15 символов), при том же времени создания — сомнение:
        // ни в один список
        let comm = [pi(10, Some(&long[..15]), Some(5_000_000))];
        let got = run(&root, "own", None, &comm).unwrap();
        assert!(!got.live.contains(&"a".to_string()), "{got:?}");
        assert!(!got.gone.contains(&"a".to_string()), "{got:?}");
    }

    /// Повтор pid: тот же pid — `live` только при совпавшем имени и времени создания в пределах
    /// ± 1 с; время дальше 1 с — другой процесс, `gone`; другое имя при том же времени — сомнение,
    /// ни в один список.
    #[test]
    fn binding_pid_reuse_ignored() {
        let root = tmp("local-pid-reuse");
        let procs = [pi(10, Some("codex"), Some(100_000))];
        put_agent(&root, 1, "same", (10, 101_000, "codex"), 10);
        put_agent(&root, 2, "later", (10, 98_999, "codex"), 20);
        put_agent(&root, 3, "other-exe", (10, 100_000, "kimi"), 30);
        assert_eq!(run(&root, "own", None, &procs), ls(&["same"], &["later"]));
    }

    /// Important 3 рецензии T11а: на Linux время создания сверяется по тикам поля 22 — сдвиг
    /// `btime` (перевод часов) не делает живой процесс «другим»; другие тики — другой процесс;
    /// тики только у одной стороны — не решить.
    #[test]
    fn start_ticks_beat_btime_shift() {
        let root = tmp("local-ticks");
        let ticked = |session: &str, pid: u32, ticks: u64| {
            serde_json::json!({
                "session_id": session, "agent_pid": pid, "started_at": "2026-12-06T00:00:00Z",
                "agent_started_at": 1_000_000, "agent_start_ticks": ticks, "agent_exe": "claude",
                "agent_host": FAKE_HOST,
            })
        };
        put_json(&root, 1, ticked("shifted", 10, 500), 10);
        put_json(&root, 2, ticked("reused", 20, 500), 20);
        put_json(&root, 3, ticked("no-ticks", 30, 500), 30);
        let with_ticks = |pid: u32, at: u64, ticks: Option<u64>| ProcInfo {
            start_ticks: ticks,
            ..pi(pid, Some("claude"), Some(at))
        };
        let procs = [
            // часы переведены на 5 с: мс другие, тики те же
            with_ticks(10, 1_005_000, Some(500)),
            with_ticks(20, 1_000_000, Some(501)),
            with_ticks(30, 1_000_000, None),
        ];
        assert_eq!(
            run(&root, "own", None, &procs),
            ls(&["shifted"], &["reused"])
        );
    }

    /// Important 3 рецензии T11а: привязка другой среды (WSL и Windows, контейнер с тем же
    /// каталогом проекта) или без метки среды не сверяется — ни живой, ни с pid, которого здесь
    /// нет.
    #[test]
    fn foreign_host_binding_ignored() {
        let root = tmp("local-host");
        let procs = [pi(10, Some("claude"), Some(1_000))];
        let other = |session: &str, pid: u32, host: Option<&str>| {
            let mut v = serde_json::json!({
                "session_id": session, "agent_pid": pid, "started_at": "2026-12-06T00:00:00Z",
                "agent_started_at": 1_000, "agent_exe": "claude",
            });
            if let Some(h) = host {
                v["agent_host"] = serde_json::json!(h);
            }
            v
        };
        put_json(
            &root,
            1,
            other("wsl-live", 10, Some("linux:boot:pid:[1]")),
            10,
        );
        put_json(
            &root,
            2,
            other("wsl-dead", 77, Some("linux:boot:pid:[1]")),
            20,
        );
        put_json(&root, 3, other("no-host", 78, None), 30);
        put_agent(&root, 4, "here-dead", (79, 1_000, "claude"), 40);
        assert_eq!(run(&root, "own", None, &procs), ls(&[], &["here-dead"]));
    }

    /// Привязка без новых полей (клиент до 0.0.35) — не в списках, даже если её pid жив.
    #[test]
    fn old_binding_without_start_time_ignored() {
        let root = tmp("local-old");
        let procs = [pi(303, Some("codex"), Some(1_000))];
        put(&root, 303, "old-format", 303);
        let path = binding_path(&root, 304);
        std::fs::write(
            &path,
            r#"{"session_id": "half", "agent_pid": 303, "started_at": "2026-12-06T00:00:00Z",
                "agent_started_at": 1000}"#,
        )
        .unwrap();
        assert_eq!(run(&root, "own", None, &procs), ls(&[], &[]));
        // старше `SESSION_TTL` — тоже нет
        put_agent(&root, 305, "stale", (999, 1_000, "codex"), 0);
        std::fs::File::options()
            .write(true)
            .open(binding_path(&root, 305))
            .unwrap()
            .set_modified(SystemTime::now() - SESSION_TTL - Duration::from_secs(60))
            .unwrap();
        assert_eq!(run(&root, "own", None, &procs), ls(&[], &[]));
    }

    /// Своя сессия не в списках — ни живая, ни с завершённым процессом.
    #[test]
    fn own_session_not_listed() {
        let root = tmp("local-own");
        let procs = [pi(10, Some("claude"), Some(1_000))];
        put_agent(&root, 1, "me", (10, 1_000, "claude"), 0);
        put_agent(&root, 2, "me", (77, 1_000, "claude"), 0);
        put_agent(&root, 3, "dead", (78, 1_000, "claude"), 60);
        assert_eq!(run(&root, "me", None, &procs), ls(&[], &["dead"]));
    }

    /// N1 рецензии T11а: решает процесс последнего старта сессии. S начата в P1 (pid 10), P1
    /// завершился; S возобновлена в P2 (pid 20); в P2 открыта T — файл P2 теперь о T, о «S в P2»
    /// помнит только файл сессии S: S ни в один список (P2 жив, но ведёт T), а не `gone` по P1.
    /// P2 тоже завершился — S `gone`. Последний старт U без процесса агента (агента не было) —
    /// U ни в один список, хотя процесс её прежнего старта завершён.
    #[test]
    fn resumed_session_last_start_decides() {
        let root = tmp("local-resumed");
        put_agent(&root, 10, "S", (10, 1_000, "codex"), 300);
        put_session(&root, "S", (20, 2_000, "codex"), 200);
        put_agent(&root, 20, "T", (20, 2_000, "codex"), 100);
        put_session(&root, "T", (20, 2_000, "codex"), 100);
        put_agent(&root, 30, "U", (30, 3_000, "codex"), 60);
        let no_agent = serde_json::json!({
            "session_id": "U", "agent_pid": 31, "started_at": "2026-12-06T00:00:00Z",
        });
        write_at(&session_binding_path(&root, "U"), no_agent, 10);
        let p2 = [pi(20, Some("codex"), Some(2_000))];
        assert_eq!(run(&root, "own", None, &p2), ls(&["T"], &[]));
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &["T", "S"]));
    }

    /// R3 рецензии T11а: два старта одной сессии с равным временем файла (грубое время ФС) — оба
    /// последние: хоть один живой и текущий — `live`; оба завершены — `gone`; один завершён,
    /// другой не прочитался — ни в один список.
    #[test]
    fn equal_time_starts_merged() {
        let root = tmp("local-equal");
        put_agent(&root, 10, "S", (10, 1_000, "codex"), 50);
        put_session(&root, "S", (20, 2_000, "codex"), 50);
        let p1 = [pi(10, Some("codex"), Some(1_000))];
        assert_eq!(run(&root, "own", None, &p1), ls(&["S"], &[]));
        let p2 = [pi(20, Some("codex"), Some(2_000))];
        assert_eq!(run(&root, "own", None, &p2), ls(&["S"], &[]));
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &["S"]));
        assert_eq!(run(&root, "own", None, &[pi(20, None, None)]), ls(&[], &[]));
    }

    /// R3 рецензии T11а: файл по pid новее файла сессии (запись файла сессии не удалась) — он и
    /// есть последний старт: процесс жив — `live`; процессы обоих стартов завершены — `gone`.
    /// Более поздний старт клиентом до 0.0.35 (файл по pid без полей) — ни в один список, хотя
    /// процесс старта из файла сессии завершён.
    #[test]
    fn pid_file_newer_than_session_file() {
        let root = tmp("local-pid-newer");
        put_session(&root, "S", (10, 1_000, "codex"), 200);
        put_agent(&root, 20, "S", (20, 2_000, "codex"), 100);
        let p2 = [pi(20, Some("codex"), Some(2_000))];
        assert_eq!(run(&root, "own", None, &p2), ls(&["S"], &[]));
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &["S"]));
        put_session(&root, "V", (30, 3_000, "codex"), 200);
        let old = serde_json::json!({
            "session_id": "V", "agent_pid": 40, "started_at": "2026-12-06T00:00:00Z",
        });
        put_json(&root, 40, old, 100);
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &["S"]));
    }

    /// R1 рецензии T11а (а): S открыта в P1, продолжена во втором процессе P2 (`resume`), P2
    /// закрыт без `SessionEnd`, а S работает в P1 — не `gone` (и не `live`: последний старт — P2).
    /// Процесс P1 не прочитался — тоже не `gone`; завершены оба — `gone`.
    #[test]
    fn earlier_start_alive_blocks_gone() {
        let root = tmp("local-earlier-alive");
        put_agent(&root, 10, "S", (10, 1_000, "codex"), 300);
        put_agent(&root, 20, "S", (20, 2_000, "codex"), 200);
        put_session(&root, "S", (20, 2_000, "codex"), 200);
        let p1 = [pi(10, Some("codex"), Some(1_000))];
        assert_eq!(run(&root, "own", None, &p1), ls(&[], &[]));
        assert_eq!(run(&root, "own", None, &[pi(10, None, None)]), ls(&[], &[]));
        assert_eq!(run(&root, "own", None, &[]), ls(&[], &["S"]));
    }

    /// R1 рецензии T11а (б): часы ушли назад между стартами S — файл прежнего старта (P1,
    /// завершён) новее файлов последнего (P2, жив): не `gone` и не `live`.
    #[test]
    fn clock_back_between_starts_not_gone() {
        let root = tmp("local-clock-back");
        put_agent(&root, 10, "S", (10, 1_000, "codex"), 50);
        put_agent(&root, 20, "S", (20, 2_000, "codex"), 100);
        put_session(&root, "S", (20, 2_000, "codex"), 100);
        let p2 = [pi(20, Some("codex"), Some(2_000))];
        assert_eq!(run(&root, "own", None, &p2), ls(&[], &[]));
    }

    /// R2 рецензии T11а: сбой записи файла по pid (на его месте каталог) не прерывает остальные —
    /// файл другого предка и файл сессии записаны, ошибка возвращена.
    #[test]
    fn write_binding_continues_after_pid_file_error() {
        let root = tmp("write-partial");
        std::fs::create_dir_all(binding_path(&root, 11)).unwrap();
        set_fake_ancestors(vec![p(11, "sh"), p(22, "codex")]);
        set_fake_processes(vec![pi(22, Some("codex"), Some(1_000))]);
        assert!(write_binding(&root, "sess-r2").is_err());
        assert!(binding_path(&root, 22).is_file());
        assert!(session_binding_path(&root, "sess-r2").is_file());
    }

    /// Important 1 рецензии T11а: у живого процесса несколько сессий (после `/new` в том же
    /// процессе или одновременные потоки Codex app-server) — `live` только самая свежая, прежние —
    /// ни в один список (правило 10 мин), не `gone`. Свой процесс (ключ передан явно, своя
    /// привязка ещё не записана) — его сессии ни в один список; то же, когда своя привязка уже
    /// записана, а ключа нет.
    #[test]
    fn same_agent_older_session_unclassified() {
        let root = tmp("local-older");
        let procs = [
            pi(10, Some("codex"), Some(1_000)),
            pi(20, Some("claude"), Some(2_000)),
        ];
        put_agent(&root, 1, "x", (10, 1_000, "codex"), 100);
        put_agent(&root, 2, "y", (10, 1_000, "codex"), 50);
        put_agent(&root, 3, "z", (20, 2_000, "claude"), 70);
        assert_eq!(run(&root, "other", None, &procs), ls(&["y", "z"], &[]));
        let me = key(10, 1_000, "codex");
        assert_eq!(run(&root, "me", Some(&me), &procs), ls(&["z"], &[]));
        put_agent(&root, 4, "me", (10, 1_000, "codex"), 0);
        assert_eq!(run(&root, "me", None, &procs), ls(&["z"], &[]));
        // процесс завершился — все его сессии `gone`
        assert_eq!(
            run(&root, "other", None, &procs[1..]),
            ls(&["z"], &["me", "y", "x"])
        );
    }

    /// Срок сбора вышел (до начала или между процессами: каждый pid спрашивается отдельно, срок —
    /// перед каждым, Minor 3) или нет каталога кэша — поля нет.
    #[test]
    fn collect_deadline_no_field() {
        let root = tmp("local-deadline");
        let procs = [pi(10, Some("codex"), Some(1_000))];
        put_agent(&root, 1, "x", (10, 1_000, "codex"), 0);
        let past = Instant::now()
            .checked_sub(Duration::from_millis(5))
            .unwrap_or_else(Instant::now);
        std::thread::sleep(Duration::from_millis(2));
        let probe = |pid: u32| procs.iter().find(|p| p.pid == pid).cloned();
        assert_eq!(
            local_sessions(&root, "own", None, FAKE_HOST, probe, past),
            None
        );
        assert_eq!(run(&root, "own", None, &procs), ls(&["x"], &[]));
        // медленные процессы: второй pid уже за сроком
        put_agent(&root, 2, "y", (20, 1_000, "codex"), 0);
        put_agent(&root, 3, "z", (30, 1_000, "codex"), 0);
        let mut asked = 0;
        let slow = |pid: u32| {
            asked += 1;
            std::thread::sleep(Duration::from_millis(60));
            procs.iter().find(|p| p.pid == pid).cloned()
        };
        let soon = Instant::now() + Duration::from_millis(25);
        assert_eq!(
            local_sessions(&root, "own", None, FAKE_HOST, slow, soon),
            None
        );
        assert!(asked <= 1, "после срока процессы не спрашиваются: {asked}");
        // нет каталога кэша — пустые списки не нужны: поля нет
        assert_eq!(run(&tmp("local-no-cache"), "own", None, &procs), None);
    }

    /// Вместе не больше 16 сессий, свежие привязки первыми.
    #[test]
    fn local_sessions_limit_16_fresh_first() {
        let root = tmp("local-limit");
        let procs = [pi(10, Some("codex"), Some(1_000))];
        for i in 0..20u32 {
            // i = 0 — самая свежая
            put_agent(
                &root,
                100 + i,
                &format!("s{i:02}"),
                (200 + i, 1_000, "codex"),
                u64::from(i) * 10,
            );
        }
        put_agent(&root, 1, "live", (10, 1_000, "codex"), 25);
        let got = run(&root, "own", None, &procs).unwrap();
        assert_eq!(got.live, ["live"]);
        let want: Vec<String> = (0..15u32).map(|i| format!("s{i:02}")).collect();
        assert_eq!(got.gone, want);
        assert_eq!(got.live.len() + got.gone.len(), LOCAL_SESSIONS_MAX);
    }
}
