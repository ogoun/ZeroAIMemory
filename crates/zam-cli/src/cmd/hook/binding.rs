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
//! **Живость сессии по процессу агента** (M8.10 §7 п. 6). В привязке ещё время создания
//! (`agent_started_at`, мс от эпохи) и имя исполняемого файла (`agent_exe`, [`procs::exe_name`])
//! процесса агента. `session-start` сводит привязки проекта со снимком процессов машины
//! ([`local_sessions`]): процесс агента тот же (pid, время создания ± [`SAME_START_MS`], имя) —
//! сессия идёт, процесса нет (или pid достался другому) — сессия оборвана; список уходит
//! серверу полем `local_sessions` в `/recall(session_start)`. Привязки без новых полей (клиент до
//! 0.0.35) в списки не идут.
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

/// Сессий в `local_sessions` (`live` и `gone` вместе, M8.10 §7 п. 6).
pub const LOCAL_SESSIONS_MAX: usize = 16;

/// Допуск сверки времени создания процесса, мс: точность `btime` Linux — секунда.
pub const SAME_START_MS: u64 = 1000;

/// Срок сбора `local_sessions` (снимок процессов и чтение привязок) у `session-start`.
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
    /// Время создания процесса агента, мс от эпохи (M8.10 §7 п. 6); не прочиталось или
    /// привязка клиента до 0.0.35 — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_started_at: Option<u64>,
    /// Имя исполняемого файла процесса агента ([`procs::exe_name`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_exe: Option<String>,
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
    let all = procs::ancestors(BINDING_ANCESTORS_MAX);
    match all.iter().position(procs::is_agent) {
        Some(i) => all.into_iter().take(i + 1).collect(),
        None => all.into_iter().take(1).collect(),
    }
}

/// Пишет привязку сессии `session` на предков текущего процесса (см. модуль). Цепочка не
/// прочиталась — ничего не пишется.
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
    let Some(agent) = chain.last() else {
        return Ok(());
    };
    // время создания и имя — для живости по процессу (M8.10 §7 п. 6)
    let me = procs::info(agent.pid);
    let b = Binding {
        session_id: session.to_string(),
        agent_pid: agent.pid,
        started_at: cache::now_rfc3339(),
        agent_started_at: me.started_at,
        agent_exe: me.name,
    };
    for p in &chain {
        cache::write_json_file(&binding_path(root, p.pid), &b)?;
    }
    Ok(())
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
    /// Процесс агента завершился (pid свободен или достался другому процессу) или перешёл к
    /// другой сессии.
    pub gone: Vec<String>,
}

/// Процесс агента привязки: pid, время создания, имя.
type AgentKey = (u32, u64, String);

/// Состояние процесса агента по снимку.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcState {
    Alive,
    Gone,
    /// Процесс с этим pid есть, но время создания или имя не прочитались — не решаем.
    Unknown,
}

/// Привязка проекта для живости: сессия, время изменения файла, процесс агента.
struct Rec {
    session: String,
    mtime: SystemTime,
    agent: AgentKey,
}

/// Свидетельство живости сессий проекта `root` по снимку процессов `procs` (M8.10 §7 п. 6, см.
/// модуль): привязки `agent-*.json` не старше [`SESSION_TTL`] с временем создания и именем
/// процесса агента. Процесс тот же (pid, время ± [`SAME_START_MS`], имя) — сессия в `live`, если
/// это его текущая сессия (самая свежая по времени файла среди привязок этого процесса, своя `own`
/// — тоже), иначе в `gone` (агент перешёл к другой сессии: `/new`, `/clear`, `/resume`); процесса
/// нет или pid у другого процесса — `gone`. Несколько привязок одной сессии (файл на каждого
/// предка) сводятся (Ruling F7): хоть одна `live` — `live`; нет, но есть нерешённая (процесс не
/// прочитался) — сессия не в списках; иначе `gone`. Своя `own` — не в списках; вместе не больше
/// [`LOCAL_SESSIONS_MAX`], свежие привязки первыми. Снимок пуст (ОС без снимка, сбой) или срок
/// `until` вышел — `None`: поля нет, действует прежнее правило сервера.
pub fn local_sessions(
    root: &Path,
    own: &str,
    procs: &[ProcInfo],
    until: Instant,
) -> Option<LocalSessions> {
    if procs.is_empty() || Instant::now() > until {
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
        let Some(mtime) = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
        else {
            continue;
        };
        if now.duration_since(mtime).unwrap_or(Duration::ZERO) > SESSION_TTL {
            continue;
        }
        let Ok(Some(b)) = cache::read_json_file::<Binding>(&path) else {
            continue;
        };
        let id = b.session_id.trim();
        let (Some(at), Some(exe)) = (b.agent_started_at, b.agent_exe) else {
            continue;
        };
        if !valid_id(id) {
            continue;
        }
        recs.push(Rec {
            session: id.to_string(),
            mtime,
            agent: (b.agent_pid, at, exe),
        });
    }
    let by_pid: HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let state = |(pid, at, exe): &AgentKey| {
        let Some(p) = by_pid.get(pid) else {
            return ProcState::Gone;
        };
        let name_ok = p.name.as_deref().map(|n| n == exe);
        let time_ok = p.started_at.map(|t| t.abs_diff(*at) <= SAME_START_MS);
        match (name_ok, time_ok) {
            (Some(true), Some(true)) => ProcState::Alive,
            // pid достался другому процессу
            (Some(false), _) | (_, Some(false)) => ProcState::Gone,
            _ => ProcState::Unknown,
        }
    };
    // текущая сессия живого процесса — самая свежая его привязка (своя — тоже)
    let mut newest: HashMap<&AgentKey, SystemTime> = HashMap::new();
    for r in &recs {
        let t = newest.entry(&r.agent).or_insert(r.mtime);
        *t = (*t).max(r.mtime);
    }
    // сессия → (свежесть, есть live, есть нерешённая)
    let mut sessions: HashMap<&str, (SystemTime, bool, bool)> = HashMap::new();
    for r in recs.iter().filter(|r| r.session != own) {
        let (live, unknown) = match state(&r.agent) {
            ProcState::Alive => (newest.get(&r.agent) == Some(&r.mtime), false),
            ProcState::Gone => (false, false),
            ProcState::Unknown => (false, true),
        };
        let s = sessions
            .entry(r.session.as_str())
            .or_insert((r.mtime, false, false));
        s.0 = s.0.max(r.mtime);
        s.1 |= live;
        s.2 |= unknown;
    }
    let mut order: Vec<(&str, SystemTime, bool)> = sessions
        .into_iter()
        .filter(|(_, (_, live, unknown))| *live || !*unknown)
        .map(|(id, (t, live, _))| (id, t, live))
        .collect();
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
        // цепочка не прочиталась — ни записи, ни чтения
        set_fake_ancestors(Vec::new());
        write_binding(&root, "sess-4").unwrap();
        assert_eq!(read_binding(&root), None);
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

    fn pi(pid: u32, name: Option<&str>, started_at: Option<u64>) -> ProcInfo {
        ProcInfo {
            pid,
            name: name.map(str::to_string),
            started_at,
        }
    }

    /// Привязка нового формата на `pid`: сессия и процесс агента (pid, время создания, имя);
    /// время файла — `age` секунд назад.
    fn put_agent(root: &Path, pid: u32, session: &str, agent: (u32, u64, &str), age: u64) {
        let path = binding_path(root, pid);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let v = serde_json::json!({
            "session_id": session,
            "agent_pid": agent.0,
            "started_at": "2026-12-06T00:00:00Z",
            "agent_started_at": agent.1,
            "agent_exe": agent.2,
        });
        std::fs::write(&path, v.to_string()).unwrap();
        set_age(root, pid, age);
    }

    fn set_age(root: &Path, pid: u32, age: u64) {
        std::fs::File::options()
            .write(true)
            .open(binding_path(root, pid))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age))
            .unwrap();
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

    /// Запись привязки — с временем создания и именем процесса агента из `procs::info` (имя по
    /// пути exe, не усечённое: Ruling F6); такая привязка — `live`, пока процесс тот же.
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
        let procs = procs::snapshot();
        assert_eq!(
            local_sessions(&root, "other", &procs, until()),
            ls(&["sess-w"], &[])
        );
        // процесс не прочитался — полей нет, привязка в списки не идёт
        set_fake_processes(vec![pi(22, None, None)]);
        write_binding(&root, "sess-x").unwrap();
        let f: serde_json::Value =
            serde_json::from_slice(&std::fs::read(binding_path(&root, 22)).unwrap()).unwrap();
        assert!(
            f.get("agent_started_at").is_none() && f.get("agent_exe").is_none(),
            "{f}"
        );
    }

    /// Живые и оборванные сессии: процесс тот же — `live` (и длинное имя Linux без усечения,
    /// F6); процесса нет — `gone`; привязки одной сессии сводятся (F7): хоть одна `live` — `live`,
    /// нет `live`, но есть нерешённая (процесс не прочитался) — сессии нет в списках; свежие
    /// первыми; повтор id (файл на каждого предка) — один раз.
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
        assert_eq!(
            local_sessions(&root, "own", &procs, until()),
            ls(&["a", "d"], &["b"])
        );
        // имя, усечённое как `comm` Linux (15 символов), — другой процесс
        let comm = [pi(10, Some(&long[..15]), Some(5_000_000))];
        let got = local_sessions(&root, "own", &comm, until()).unwrap();
        assert!(got.gone.contains(&"a".to_string()), "{got:?}");
    }

    /// Повтор pid: тот же pid — `live` только при совпавшем имени и времени создания в пределах
    /// ± 1 с; дальше 1 с или другое имя — `gone`.
    #[test]
    fn binding_pid_reuse_ignored() {
        let root = tmp("local-pid-reuse");
        let procs = [pi(10, Some("codex"), Some(100_000))];
        put_agent(&root, 1, "same", (10, 101_000, "codex"), 10);
        put_agent(&root, 2, "later", (10, 98_999, "codex"), 20);
        put_agent(&root, 3, "other-exe", (10, 100_000, "kimi"), 30);
        assert_eq!(
            local_sessions(&root, "own", &procs, until()),
            ls(&["same"], &["later", "other-exe"])
        );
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
        assert_eq!(local_sessions(&root, "own", &procs, until()), ls(&[], &[]));
        // старше `SESSION_TTL` — тоже нет
        put_agent(&root, 305, "stale", (999, 1_000, "codex"), 0);
        std::fs::File::options()
            .write(true)
            .open(binding_path(&root, 305))
            .unwrap()
            .set_modified(SystemTime::now() - SESSION_TTL - Duration::from_secs(60))
            .unwrap();
        assert_eq!(local_sessions(&root, "own", &procs, until()), ls(&[], &[]));
    }

    /// Своя сессия не в списках — ни живая, ни с завершённым процессом.
    #[test]
    fn own_session_not_listed() {
        let root = tmp("local-own");
        let procs = [pi(10, Some("claude"), Some(1_000))];
        put_agent(&root, 1, "me", (10, 1_000, "claude"), 0);
        put_agent(&root, 2, "me", (77, 1_000, "claude"), 0);
        put_agent(&root, 3, "dead", (78, 1_000, "claude"), 60);
        assert_eq!(
            local_sessions(&root, "me", &procs, until()),
            ls(&[], &["dead"])
        );
    }

    /// [решение исполнителя M8.10] Живой процесс агента ведёт одну сессию — самую свежую из его
    /// привязок: прежняя (после `/new`, `/clear`, `/resume`; файл промежуточной оболочки Codex
    /// остался) — `gone`; своя сессия тоже вытесняет прежние.
    #[test]
    fn same_agent_new_session_displaces_old() {
        let root = tmp("local-displace");
        let procs = [pi(10, Some("codex"), Some(1_000))];
        put_agent(&root, 1, "x", (10, 1_000, "codex"), 100);
        put_agent(&root, 2, "y", (10, 1_000, "codex"), 50);
        assert_eq!(
            local_sessions(&root, "other", &procs, until()),
            ls(&["y"], &["x"])
        );
        put_agent(&root, 3, "me", (10, 1_000, "codex"), 0);
        assert_eq!(
            local_sessions(&root, "me", &procs, until()),
            ls(&[], &["y", "x"])
        );
    }

    /// Срок сбора вышел или снимок процессов пуст (ОС без снимка, сбой) — поля нет.
    #[test]
    fn collect_deadline_no_field() {
        let root = tmp("local-deadline");
        let procs = [pi(10, Some("codex"), Some(1_000))];
        put_agent(&root, 1, "x", (10, 1_000, "codex"), 0);
        let past = Instant::now()
            .checked_sub(Duration::from_millis(5))
            .unwrap_or_else(Instant::now);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(local_sessions(&root, "own", &procs, past), None);
        assert_eq!(local_sessions(&root, "own", &[], until()), None);
        assert_eq!(
            local_sessions(&root, "own", &procs, until()),
            ls(&["x"], &[])
        );
        // нет каталога кэша — пустые списки не нужны: поля нет
        assert_eq!(
            local_sessions(&tmp("local-no-cache"), "own", &procs, until()),
            None
        );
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
        let got = local_sessions(&root, "own", &procs, until()).unwrap();
        assert_eq!(got.live, ["live"]);
        let want: Vec<String> = (0..15u32).map(|i| format!("s{i:02}")).collect();
        assert_eq!(got.gone, want);
        assert_eq!(got.live.len() + got.gone.len(), LOCAL_SESSIONS_MAX);
    }
}
