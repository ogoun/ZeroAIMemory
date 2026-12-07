//! Задачи сессии из ответа `GET /sessions/{id}` (M8.7 §3.1, §4) и их кэш
//! `cache/sessinfo-<сессия>.json`.
//!
//! - **Источник** ([`parse`]): `session_tasks` (сервер M8.7: до 5 задач `in_progress`/`blocked`,
//!   захваченных, правленных или созданных этой сессией, `{id, title, status, next_step?,
//!   updated_at, claimed}`), иначе `claimed_tasks` (сервер до M8.7: только задачи с живым захватом
//!   сессии; с M8.5 — с `next_step`, с M8.7 — и с `updated_at`). Заголовки и шаги приходят с маской
//!   секретов сервера; в строки агенту они идут ещё и через [`super::shown_title`].
//! - **Свежесть шага** ([`Task::stale`]): задача `in_progress`, `updated_at` старше
//!   `task_stale_min` минут (верхний уровень ответа, сервер M8.7; нет — [`STALE_MIN_DEFAULT`]).
//!   Без `updated_at` (старый сервер) свежесть неизвестна — тексты хуков прежние.
//! - **Кэш** ([`save`], [`load`]): ответ последнего `checkpoint` (`Stop`, `PreCompact`) или
//!   `session-start` (`compact`, `resume`) с `GET /sessions/{id}` — совету `/clear` (§4.4) без
//!   лишнего запроса. Файл старше 7 дней удаляет уборка кэша.
use std::path::PathBuf;

use serde_json::{Value, json};

use super::Env;
use super::cache::{read_json_file, session_file_part, write_json_file};

/// Порог устаревания шага по умолчанию, мин (`recall.task_stale_min` сервера M8.7).
pub const STALE_MIN_DEFAULT: u64 = 30;
/// Допустимый `task_stale_min` (как у ключа сервера).
pub const STALE_MIN_RANGE: std::ops::RangeInclusive<u64> = 1..=1440;
/// Префикс файла кэша `GET /sessions/{id}` сессии.
pub const PREFIX: &str = "sessinfo-";

/// Задача сессии.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Id без префикса `k:`.
    pub id: String,
    pub title: String,
    pub status: String,
    pub next_step: Option<String>,
    /// Последнее изменение, секунды Unix; старый сервер — `None`.
    pub updated_at: Option<u64>,
    /// Живой захват этой сессией (у `claimed_tasks` — всегда).
    pub claimed: bool,
}

impl Task {
    /// Шаг устарел: задача `in_progress`, `updated_at` старше `stale_min` минут к моменту `now`
    /// (секунды Unix); без `updated_at` — нет (свежесть неизвестна).
    pub fn stale(&self, now: u64, stale_min: u64) -> bool {
        self.status == "in_progress"
            && self
                .updated_at
                .is_some_and(|u| now.saturating_sub(u) > stale_min.saturating_mul(60))
    }

    /// Задача в работе: `in_progress` или `blocked`.
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "in_progress" | "blocked")
    }
}

/// Задачи сессии и порог устаревания.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub tasks: Vec<Task>,
    /// `task_stale_min` ответа (в [`STALE_MIN_RANGE`]) или [`STALE_MIN_DEFAULT`].
    pub stale_min: u64,
    /// Ответ несёт `session_tasks` (сервер M8.7): «задач нет» — правда, а не только «нет
    /// захвата».
    pub session_tasks: bool,
}

/// Секунды Unix из поля времени: RFC 3339 или число (больше 10¹² — миллисекунды).
fn time_of(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => zam_core::time::unix_secs(s.trim()).and_then(|x| u64::try_from(x).ok()),
        Value::Number(n) => n
            .as_u64()
            .map(|x| if x > 1_000_000_000_000 { x / 1000 } else { x }),
        _ => None,
    }
}

/// Задачи сессии из ответа `GET /sessions/{id}` (см. модуль); `Null` (сервер не ответил) — пусто.
pub fn parse(v: &Value) -> Info {
    let (list, session_tasks) = match v["session_tasks"].as_array() {
        Some(a) => (a.as_slice(), true),
        None => (
            v["claimed_tasks"].as_array().map_or(&[][..], Vec::as_slice),
            false,
        ),
    };
    let one = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let tasks = list
        .iter()
        .filter_map(|t| {
            let id = t["id"].as_str()?.trim();
            let id = id.strip_prefix("k:").unwrap_or(id);
            if id.is_empty() {
                return None;
            }
            Some(Task {
                id: id.to_string(),
                title: one(t["title"].as_str().unwrap_or("")),
                status: t["status"].as_str().unwrap_or("").to_string(),
                next_step: t["next_step"].as_str().map(one).filter(|s| !s.is_empty()),
                updated_at: time_of(&t["updated_at"]),
                claimed: t["claimed"].as_bool().unwrap_or(!session_tasks),
            })
        })
        .collect();
    let stale_min = v["task_stale_min"]
        .as_u64()
        .filter(|m| STALE_MIN_RANGE.contains(m))
        .unwrap_or(STALE_MIN_DEFAULT);
    Info {
        tasks,
        stale_min,
        session_tasks,
    }
}

/// `YYYY-MM-DD HH:MM` UTC момента `secs`.
pub fn ymd_hm(secs: u64) -> String {
    let rfc = zam_core::time::rfc3339_from_secs(i64::try_from(secs).unwrap_or(i64::MAX));
    format!(
        "{} {}",
        rfc.get(..10).unwrap_or(""),
        rfc.get(11..16).unwrap_or("")
    )
}

/// `HH:MM` UTC момента `secs`.
pub fn hh_mm(secs: u64) -> String {
    let rfc = zam_core::time::rfc3339_from_secs(i64::try_from(secs).unwrap_or(i64::MAX));
    rfc.get(11..16).unwrap_or("").to_string()
}

/// Сейчас, секунды Unix.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Файл кэша `GET /sessions/{id}` сессии.
pub fn path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PREFIX}{}.json", session_file_part(session)))
}

/// Запоминает задачи сессии из ответа `GET /sessions/{id}` (`v` — объект; иное — ничего): поля
/// `session_tasks`, `claimed_tasks`, `task_stale_min` и момент `fetched_at` (секунды Unix).
pub fn save(env: &Env, session: &str, v: &Value) {
    if !v.is_object() {
        return;
    }
    let mut c = json!({"fetched_at": now_secs()});
    for k in ["session_tasks", "claimed_tasks", "task_stale_min"] {
        if !v[k].is_null() {
            c[k] = v[k].clone();
        }
    }
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    if let Err(e) = write_json_file(&path(env, session), &c) {
        env.log(&format!("кэш задач сессии: {e}"));
    }
}

/// Задачи сессии из кэша и момент их получения (секунды Unix); нет или битый — `None`.
pub fn load(env: &Env, session: &str) -> Option<(Info, u64)> {
    let v: Value = read_json_file(&path(env, session)).ok().flatten()?;
    let at = v["fetched_at"].as_u64()?;
    Some((parse(&v), at))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `session_tasks` важнее `claimed_tasks`; без него — `claimed_tasks` (захват — `claimed`);
    /// время — RFC 3339 или число; порог вне диапазона — 30.
    #[test]
    fn parse_session_tasks_or_claimed() {
        let v = json!({
            "session_tasks": [
                {"id": "01A", "title": "Вход\nпо токену", "status": "in_progress",
                 "next_step": "дописать  тест", "updated_at": "2026-12-01T08:00:00Z",
                 "claimed": false},
                {"id": "k:01B", "title": "Блок", "status": "blocked", "updated_at": 1_790_000_000_000u64},
            ],
            "claimed_tasks": [{"id": "01Z", "title": "иное", "status": "in_progress"}],
            "task_stale_min": 45,
        });
        let i = parse(&v);
        assert!(i.session_tasks);
        assert_eq!(i.stale_min, 45);
        assert_eq!(i.tasks.len(), 2);
        let a = &i.tasks[0];
        assert_eq!((a.id.as_str(), a.title.as_str()), ("01A", "Вход по токену"));
        assert_eq!(a.next_step.as_deref(), Some("дописать тест"));
        assert!(!a.claimed);
        let t8 = zam_core::time::unix_secs("2026-12-01T08:00:00Z").unwrap() as u64;
        assert_eq!(a.updated_at, Some(t8));
        assert_eq!(i.tasks[1].id, "01B");
        assert_eq!(i.tasks[1].updated_at, Some(1_790_000_000));
        // свежесть: строго старше порога и только `in_progress`
        assert!(!a.stale(t8 + 45 * 60, 45));
        assert!(a.stale(t8 + 45 * 60 + 1, 45));
        assert!(!i.tasks[1].stale(u64::MAX / 2, 45));
        // старый сервер: `claimed_tasks`, без `updated_at` — свежесть неизвестна
        let old = parse(
            &json!({"claimed_tasks": [{"id": "01C", "title": "x", "status": "in_progress"}],
                                "task_stale_min": 0}),
        );
        assert!(!old.session_tasks);
        assert_eq!(old.stale_min, STALE_MIN_DEFAULT);
        assert!(old.tasks[0].claimed && old.tasks[0].updated_at.is_none());
        assert!(!old.tasks[0].stale(u64::MAX / 2, 1));
        assert_eq!(
            parse(&Value::Null),
            Info {
                stale_min: STALE_MIN_DEFAULT,
                ..Info::default()
            }
        );
        assert_eq!(ymd_hm(t8), "2026-12-01 08:00");
        assert_eq!(hh_mm(t8 + 61), "08:01");
    }
}
