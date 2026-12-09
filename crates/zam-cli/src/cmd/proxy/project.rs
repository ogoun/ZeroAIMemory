//! Регистрации сессий у посредника памяти (M9.1 §5.1, §5.3, §10.3): файл
//! `~/.zeroaimemory/proxy/reg/<hex16>.json` пишет хук агента ([`crate::cmd::hook::proxy`]),
//! читает поток разбора шагов ([`Projects`]).
//!
//! - [`Registration`] — агент, id сессии, каталог и корень решения, GUID решения, адрес сервера
//!   (без токена), режимы проекта из ответа `/recall(session_start)`, признак контрольной группы,
//!   время записи. Токена в файле нет: сервер и токен посредник находит по `root` поиском
//!   настроек проекта (§8.2), а адрес регистрации сверяет с найденным ([`super::record`]).
//! - [`write_registration`] — атомарно: временный файл рядом и переименование, права — только
//!   владелец ([`write_atomic`]).
//! - [`Projects::lookup`] читает файл по `hex16` на каждый шаг, пока регистрация не найдётся;
//!   «нет» помнится [`MISS_TTL`] (5 с). Найденная выдаётся с `at` — «сейчас».
//! - **Отметка жизни** **[решение исполнителя M9.1]**: время изменения файла регистрации
//!   посредник освежает при выдаче, но не чаще [`TOUCH_EVERY`] (раз в час). По нему
//!   [`Projects::gc`] отличает живую сессию от брошенной и после перезапуска посредника; частая
//!   запись гонялась бы с хуком, который пишет тот же файл.
//! - **Субагент Codex** без своей регистрации получает регистрацию родителя (`parent_thread_id`,
//!   [`Projects::lookup_for`]); шаги он пишет под своим id сессии с id родителя в пачке
//!   ([`borrowed_parent`]): сервер заводит его сессию дочерней (итоговая рецензия M9.1, I1).
//! - [`Projects::gc`] — не чаще [`GC_EVERY`] (раз в час): регистрации без запросов дольше
//!   [`REG_TTL`] (14 дней, по времени изменения файла) удаляются. Так же убираются состояния
//!   сессий `sessions/` старше 14 дней и временные файлы старше часа, оставленные сбоем
//!   **[решение исполнителя M9.1]**: иначе эти каталоги росли бы без предела.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use zam_core::proxy::ProjectModes;

use super::classify::ReqInfo;
use super::log::log;
use super::paths::{ProxyPaths, hex16};
use crate::cmd::hook::Agent;
use crate::cmd::hook::cache::{now_rfc3339, write_atomic};

/// Срок памяти отрицательного поиска регистрации (§5.3).
pub const MISS_TTL: Duration = Duration::from_secs(5);
/// Регистрация без запросов дольше этого срока удаляется (§5.3).
pub const REG_TTL: Duration = Duration::from_secs(14 * 24 * 3600);
/// Наименьший промежуток между уборками [`Projects::gc`].
pub const GC_EVERY: Duration = Duration::from_secs(3600);
/// Наименьший промежуток между отметками жизни одной регистрации.
const TOUCH_EVERY: Duration = Duration::from_secs(3600);
/// Возраст временного файла, оставленного сбоем записи, после которого он удаляется (и в
/// спуле, [`super::spool`]): моложе — его, возможно, ещё пишет другой процесс.
pub const TMP_TTL: Duration = Duration::from_secs(3600);
/// Предел читаемого файла регистрации, байт **[решение исполнителя M9.1]**.
const REG_MAX: u64 = 64 * 1024;
/// Предел числа запомненных «нет» **[решение исполнителя M9.1]**: сверх — устаревшие забываются.
const MISSES_MAX: usize = 4096;

/// Регистрация сессии агента (§5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    /// Имя агента, как у хуков (`cmd::hook::Agent::name`).
    pub agent: String,
    /// Id сессии из входа хука.
    pub session_id: String,
    /// Каталог сессии.
    #[serde(default)]
    pub cwd: String,
    /// Корень решения: от него посредник ищет сервер, токен и `solution.toml`.
    pub root: String,
    /// GUID решения.
    #[serde(default)]
    pub solution: Option<String>,
    /// Адрес сервера (без токена).
    #[serde(default)]
    pub server: Option<String>,
    /// Режимы проекта из ответа `/recall(session_start)` (`hooks.proxy.modes`).
    #[serde(default)]
    pub modes: Option<ProjectModes>,
    /// Сессия в контрольной группе A/B (M6 §12) **[решение контроллера M9.1]**: режимы этапа 2
    /// к ней не применяются; на этапе 1 поле только пишется.
    #[serde(default)]
    pub holdout: bool,
    /// Время записи, RFC 3339 UTC; у выданной [`Projects::lookup`] — время выдачи.
    #[serde(default)]
    pub at: String,
}

/// Файл регистрации сессии `session_id` агента `agent`: `reg/<hex16>.json`.
pub fn reg_path(p: &ProxyPaths, agent: &str, session_id: &str) -> PathBuf {
    p.reg_dir()
        .join(format!("{}.json", hex16(agent, session_id)))
}

/// Записать регистрацию атомарно (каталог создаётся).
pub fn write_registration(p: &ProxyPaths, r: &Registration) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(r).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_atomic(&reg_path(p, &r.agent, &r.session_id), &bytes)
}

/// Родитель, у которого [`Projects::lookup_for`] взял регистрацию `reg` сессии запроса `info`:
/// у субагента Codex без своей регистрации (`parent_thread_id` не равен его id, `reg` — регистрация
/// родителя) — id родителя; своя регистрация — `None`.
pub fn borrowed_parent<'a>(info: &ReqInfo, reg: &'a Registration) -> Option<&'a str> {
    let id = info.session_id.as_deref()?;
    let parent = info.parent_session.as_deref()?;
    let borrowed = info.agent == Agent::Codex && parent != id && reg.session_id == parent;
    borrowed.then_some(reg.session_id.as_str())
}

/// Регистрация из файла `path`: нет файла — `Ok(None)`; больше [`REG_MAX`], не UTF-8 или не
/// разбирается — `Err` с видом сбоя (без содержимого).
fn read_registration(path: &Path) -> Result<Option<Registration>, &'static str> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => {}
    }
    let text = zam_core::fsx::read_small_text(path, REG_MAX).ok_or("не читается")?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|_| "не разбирается")
}

/// Время изменения файла — «сейчас» (отметка жизни, модуль); сбой молча пропускается.
fn touch(path: &Path) {
    let _ = std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()));
}

/// Память поиска регистраций.
#[derive(Default)]
struct Inner {
    /// Отрицательные ответы: `hex16` → момент поиска.
    misses: HashMap<String, Instant>,
    /// Последняя отметка жизни: `hex16` → момент.
    touched: HashMap<String, Instant>,
    /// Файлы, сбой чтения которых уже в журнале.
    bad: HashSet<String>,
    /// Последняя уборка.
    last_gc: Option<Instant>,
}

/// Регистрации сессий для потока разбора (модуль).
pub struct Projects {
    paths: ProxyPaths,
    inner: Mutex<Inner>,
}

impl Projects {
    pub fn new(paths: ProxyPaths) -> Projects {
        Projects {
            paths,
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Регистрация сессии `session_id` агента `agent` (модуль).
    pub fn lookup(&self, agent: &str, session_id: &str) -> Option<Arc<Registration>> {
        self.lookup_at(agent, session_id, Instant::now())
    }

    /// Регистрация сессии запроса `info`; у субагента Codex без своей — регистрация родителя
    /// (`parent_thread_id`, §5.2).
    pub fn lookup_for(&self, info: &ReqInfo) -> Option<Arc<Registration>> {
        let agent = info.agent.name();
        let id = info.session_id.as_deref()?;
        self.lookup(agent, id)
            .or_else(|| match (info.agent, info.parent_session.as_deref()) {
                (Agent::Codex, Some(parent)) if parent != id => self.lookup(agent, parent),
                _ => None,
            })
    }

    /// [`Projects::lookup`] в момент `now`.
    fn lookup_at(&self, agent: &str, session_id: &str, now: Instant) -> Option<Arc<Registration>> {
        let hex = hex16(agent, session_id);
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if g.misses
            .get(&hex)
            .is_some_and(|t| now.duration_since(*t) < MISS_TTL)
        {
            return None;
        }
        let path = self.paths.reg_dir().join(format!("{hex}.json"));
        let found = match read_registration(&path) {
            Ok(Some(r)) if r.agent == agent && r.session_id == session_id => Some(r),
            Ok(Some(_)) => {
                if g.bad.insert(hex.clone()) {
                    log(
                        &self.paths,
                        &format!("регистрация {hex}: в файле другая сессия"),
                    );
                }
                None
            }
            Ok(None) => None,
            Err(why) => {
                if g.bad.insert(hex.clone()) {
                    log(&self.paths, &format!("регистрация {hex}: файл {why}"));
                }
                None
            }
        };
        let Some(mut r) = found else {
            if g.misses.len() >= MISSES_MAX {
                g.misses.retain(|_, t| now.duration_since(*t) < MISS_TTL);
            }
            g.misses.insert(hex, now);
            return None;
        };
        g.misses.remove(&hex);
        g.bad.remove(&hex);
        let due = g
            .touched
            .get(&hex)
            .is_none_or(|t| now.duration_since(*t) >= TOUCH_EVERY);
        if due {
            g.touched.insert(hex, now);
            touch(&path);
        }
        r.at = now_rfc3339();
        Some(Arc::new(r))
    }

    /// Уборка (модуль): не чаще [`GC_EVERY`]; удалённое — одной строкой в журнал.
    pub fn gc(&self) {
        self.gc_at(Instant::now(), SystemTime::now());
    }

    /// [`Projects::gc`] в момент `now` (время файлов сравнивается с `wall`).
    fn gc_at(&self, now: Instant, wall: SystemTime) {
        {
            let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if g.last_gc.is_some_and(|t| now.duration_since(t) < GC_EVERY) {
                return;
            }
            g.last_gc = Some(now);
            g.touched.retain(|_, t| now.duration_since(*t) < REG_TTL);
        }
        let regs = sweep(&self.paths.reg_dir(), REG_TTL, wall);
        let states = sweep(&self.paths.sessions_dir(), REG_TTL, wall);
        if regs + states > 0 {
            log(
                &self.paths,
                &format!(
                    "уборка: удалено регистраций {regs}, состояний сессий {states} (без запросов \
                     дольше 14 дней)"
                ),
            );
        }
    }
}

/// Удалить из каталога `dir` файлы `*.json` старше `ttl` и временные `.*.tmp` старше
/// [`TMP_TTL`] (возраст — по времени изменения против `wall`); итог — число удалённых `*.json`.
fn sweep(dir: &Path, ttl: Duration, wall: SystemTime) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let tmp = name.starts_with('.') && name.ends_with(".tmp");
        let limit = if tmp {
            TMP_TTL
        } else if name.ends_with(".json") {
            ttl
        } else {
            continue;
        };
        let age = e
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|m| m.modified().ok())
            .and_then(|m| wall.duration_since(m).ok());
        if age.is_some_and(|a| a > limit) && std::fs::remove_file(e.path()).is_ok() && !tmp {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::proxy::classify::classify_headers;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn reg(agent: &str, session: &str) -> Registration {
        Registration {
            agent: agent.to_string(),
            session_id: session.to_string(),
            cwd: "/srv/app/src".to_string(),
            root: "/srv/app".to_string(),
            solution: Some("0b3c2a8e-6f1d-4c5e-9a7b-1d2e3f405162".to_string()),
            server: Some("http://127.0.0.1:7700".to_string()),
            modes: Some(ProjectModes::default()),
            holdout: true,
            at: "2026-12-07T10:00:00Z".to_string(),
        }
    }

    /// §5.1, §5.3: запись — `reg/<hex16>.json` без временных файлов; поиск — та же регистрация с
    /// новым `at`; «нет» помнится 5 с (файл, появившийся за это время, не виден), затем
    /// перечитывается; файл чужой сессии или битый — «нет».
    #[test]
    fn registration_lookup_and_miss_cache() {
        let p = ProxyPaths::new(&tmp("proxy-project-lookup"));
        let r = reg("codex", "sess-fx-1");
        write_registration(&p, &r).unwrap();
        let names: Vec<String> = std::fs::read_dir(p.reg_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![format!("{}.json", hex16("codex", "sess-fx-1"))]);
        let pr = Projects::new(p.clone());
        let t0 = Instant::now();
        let got = pr.lookup_at("codex", "sess-fx-1", t0).unwrap();
        assert_eq!(
            Registration {
                at: r.at.clone(),
                ..(*got).clone()
            },
            r
        );
        assert_ne!(got.at, r.at, "at — время выдачи");
        assert!(pr.lookup_at("codex", "sess-fx-2", t0).is_none());
        write_registration(&p, &reg("codex", "sess-fx-2")).unwrap();
        assert!(
            pr.lookup_at("codex", "sess-fx-2", t0 + Duration::from_secs(4))
                .is_none(),
            "отрицательный ответ помнится 5 с"
        );
        assert!(pr.lookup_at("codex", "sess-fx-2", t0 + MISS_TTL).is_some());
        // в файле другая сессия, битый файл — «нет»
        let other = reg_path(&p, "codex", "sess-fx-3");
        std::fs::copy(reg_path(&p, "codex", "sess-fx-1"), &other).unwrap();
        assert!(pr.lookup_at("codex", "sess-fx-3", t0).is_none());
        std::fs::write(reg_path(&p, "codex", "sess-fx-4"), "{битый").unwrap();
        assert!(pr.lookup_at("codex", "sess-fx-4", t0).is_none());
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert!(log.contains("другая сессия"), "{log}");
        assert!(log.contains("не разбирается"), "{log}");
    }

    /// §5.2: субагент Codex со своим id без регистрации — регистрация родителя
    /// (`parent_thread_id`), [`borrowed_parent`] — id родителя; у Claude Code родитель не ищется;
    /// своя регистрация субагента и `parent_thread_id`, равный своему id, — без родителя.
    #[test]
    fn codex_subagent_uses_parent_registration() {
        let p = ProxyPaths::new(&tmp("proxy-project-parent"));
        write_registration(&p, &reg("codex", "parent-fx")).unwrap();
        let pr = Projects::new(p.clone());
        let meta = serde_json::json!({"session_id": "child-fx", "turn_id": "t1",
                                      "parent_thread_id": "parent-fx"});
        let h = vec![(
            "x-codex-turn-metadata".to_string(),
            meta.to_string().into_bytes(),
        )];
        let info = classify_headers(Agent::Codex, &h);
        let got = pr.lookup_for(&info).unwrap();
        assert_eq!(got.session_id, "parent-fx");
        // итоговая рецензия M9.1, I1: регистрация взята у родителя — его id
        assert_eq!(borrowed_parent(&info, &got), Some("parent-fx"));
        let mut claude = classify_headers(Agent::Claude, &[]);
        claude.session_id = Some("child-fx".to_string());
        claude.parent_session = Some("parent-fx".to_string());
        assert!(pr.lookup_for(&claude).is_none());
        assert_eq!(borrowed_parent(&claude, &got), None, "не Codex");
        // своя регистрация субагента — без родителя
        write_registration(&p, &reg("codex", "child-fx")).unwrap();
        let pr = Projects::new(p);
        let own = pr.lookup_for(&info).unwrap();
        assert_eq!(own.session_id, "child-fx");
        assert_eq!(borrowed_parent(&info, &own), None);
        // `parent_thread_id` равен своему id — без родителя
        let mut same = info.clone();
        same.parent_session = Some("child-fx".to_string());
        assert_eq!(borrowed_parent(&same, &own), None);
    }

    /// §5.3: уборка — регистрации и состояния сессий старше 14 дней и временные файлы старше
    /// часа удаляются, свежие остаются; выданная регистрация получает отметку жизни; вторая
    /// уборка в пределах часа ничего не делает.
    #[test]
    fn gc_removes_stale() {
        let home = tmp("proxy-project-gc");
        let p = ProxyPaths::new(&home);
        let old = SystemTime::now() - Duration::from_secs(15 * 24 * 3600);
        let set_old = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        write_registration(&p, &reg("codex", "old-fx")).unwrap();
        write_registration(&p, &reg("codex", "fresh-fx")).unwrap();
        write_registration(&p, &reg("codex", "alive-fx")).unwrap();
        set_old(&reg_path(&p, "codex", "old-fx"));
        set_old(&reg_path(&p, "codex", "alive-fx"));
        std::fs::create_dir_all(p.sessions_dir()).unwrap();
        let state_old = p.sessions_dir().join("0123456789abcdef.json");
        let tmp_old = p.sessions_dir().join(".0123456789abcdef.json.1.2.tmp");
        std::fs::write(&state_old, "{}").unwrap();
        std::fs::write(&tmp_old, "{}").unwrap();
        set_old(&state_old);
        set_old(&tmp_old);
        let pr = Projects::new(p.clone());
        let t0 = Instant::now();
        // выдача освежает время файла: живая сессия переживает уборку
        assert!(pr.lookup_at("codex", "alive-fx", t0).is_some());
        pr.gc_at(t0, SystemTime::now());
        assert!(!reg_path(&p, "codex", "old-fx").exists());
        assert!(reg_path(&p, "codex", "fresh-fx").exists());
        assert!(reg_path(&p, "codex", "alive-fx").exists());
        assert!(!state_old.exists() && !tmp_old.exists());
        let log = std::fs::read_to_string(p.log()).unwrap();
        assert!(
            log.contains("удалено регистраций 1, состояний сессий 1"),
            "{log}"
        );
        // раз в час
        set_old(&reg_path(&p, "codex", "fresh-fx"));
        pr.gc_at(t0 + Duration::from_secs(60), SystemTime::now());
        assert!(reg_path(&p, "codex", "fresh-fx").exists());
        pr.gc_at(t0 + GC_EVERY, SystemTime::now());
        assert!(!reg_path(&p, "codex", "fresh-fx").exists());
    }

    /// Решение контроллера M9.1: список агентов сервера (`zam_core::proxy::AGENTS`) — те же имена,
    /// что у хуков (`Agent::name` по всем вариантам): регистрации и шаги не разойдутся.
    #[test]
    fn agents_match_hook_agents() {
        let hook: Vec<&str> = <Agent as clap::ValueEnum>::value_variants()
            .iter()
            .map(|a| a.name())
            .collect();
        assert_eq!(hook, zam_core::proxy::AGENTS.to_vec());
    }
}
