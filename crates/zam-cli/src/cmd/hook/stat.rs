//! Суточный счётчик сетевых вызовов хуков и срывов по сроку (M8.7 §2.6).
//!
//! Срыв хука по сроку раньше был виден только строкой `timeout: global` в `hooks.log` (разбор
//! сессии AIIndicators: 383 срыва с 15.11, за сутки — до 90). Теперь каждый **сетевой** вызов
//! хука (был хотя бы один запрос клиента со сроком — `crate::client::take_deadline_log`)
//! прибавляется к счётчику `cache/hookstat-<YYYYMMDD>.json` (день — UTC):
//!
//! ```json
//! {"prompt": {"calls": 12, "timeouts": 1,
//!             "hours": {"13": {"calls": 12, "timeouts": 1, "by": {"files/changed": 1}}}}}
//! ```
//!
//! - `calls` — сетевых вызовов хука; `timeouts` — из них со срывом по сроку (сервер не ответил
//!   за срок или запрос не начат за сроком); `by` — виды срывов: метки запросов
//!   ([`crate::client::request_label`]: `recall(prompt)`, `files/changed`, `sessions/{id}`…);
//! - `hours` — те же числа по часам UTC: `zam status` считает ровно последние 24 ч ([`last_24h`])
//!   **[решение исполнителя M8.7]**;
//! - запись — после вывода хука, атомарной заменой файла; потеря отдельного приращения при гонке
//!   двух хуков допустима; хуки без сети (`pre-tool`, `post-tool` успеха) и процесс `late` не
//!   считаются; файл старше 7 дней удаляет уборка кэша.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Env;
use super::cache::{read_json_file, write_json_file};

/// Префикс файла счётчика в кэше проекта.
pub const PREFIX: &str = "hookstat-";
/// Видов срывов в строке `zam status`.
pub const TOP_MAX: usize = 3;

/// Числа часа: вызовы, срывы и их виды.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hour {
    pub calls: u64,
    pub timeouts: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub by: BTreeMap<String, u64>,
}

/// Счётчик хука за день: итог и часы UTC (`"00"`–`"23"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counter {
    pub calls: u64,
    pub timeouts: u64,
    pub hours: BTreeMap<String, Hour>,
}

/// Файл дня: хук → счётчик.
pub type Day = BTreeMap<String, Counter>;

/// Файл счётчика дня `ymd` (`YYYYMMDD`) в каталоге кэша `cache`.
pub fn path(cache: &Path, ymd: &str) -> PathBuf {
    cache.join(format!("{PREFIX}{ymd}.json"))
}

/// День `YYYYMMDD` и час `HH` UTC момента `secs` (секунды Unix).
pub fn day_hour(secs: u64) -> (String, String) {
    let rfc = zam_core::time::rfc3339_from_secs(i64::try_from(secs).unwrap_or(i64::MAX));
    // `YYYY-MM-DDTHH:MM:SSZ`
    let ymd: String = rfc.get(..10).unwrap_or("").replace('-', "");
    let hh = rfc.get(11..13).unwrap_or("00").to_string();
    (ymd, hh)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Учёт вызова хука `env.kind` по запросам `log` (метка, сорван по сроку): запросов не было — не
/// сетевой вызов, ничего; сбой записи — строка в журнал хуков.
pub fn record(env: &Env, log: &[(String, bool)]) {
    if log.is_empty() {
        return;
    }
    let (ymd, hh) = day_hour(now_secs());
    let file = path(&env.cache_dir(), &ymd);
    let mut day: Day = read_json_file(&file).ok().flatten().unwrap_or_default();
    add(&mut day, env.kind.as_str(), &hh, log);
    let _ = std::fs::create_dir_all(env.cache_dir());
    if let Err(e) = write_json_file(&file, &day) {
        env.log(&format!("счётчик хуков: {e}"));
    }
}

/// Прибавляет вызов хука `hook` в час `hh` по запросам `log`.
pub fn add(day: &mut Day, hook: &str, hh: &str, log: &[(String, bool)]) {
    let missed: Vec<&str> = log
        .iter()
        .filter(|(_, m)| *m)
        .map(|(l, _)| l.as_str())
        .collect();
    let c = day.entry(hook.to_string()).or_default();
    let h = c.hours.entry(hh.to_string()).or_default();
    c.calls += 1;
    h.calls += 1;
    if !missed.is_empty() {
        c.timeouts += 1;
        h.timeouts += 1;
        for l in missed {
            *h.by.entry(l.to_string()).or_default() += 1;
        }
    }
}

/// Сводка за последние 24 ч.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub calls: u64,
    pub timeouts: u64,
    /// Самые частые виды срывов: (хук → запрос, число), до [`TOP_MAX`].
    pub top: Vec<(String, u64)>,
}

impl Summary {
    /// Доля срывов, %.
    pub fn share(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.timeouts as f64 * 100.0 / self.calls as f64
        }
    }

    /// Строка `zam status`: «Хуки за 24 ч: вызовов N, срывов по сроку M (x %)» и самые частые виды
    /// срывов.
    pub fn line(&self) -> String {
        let mut s = format!(
            "Хуки за 24 ч: вызовов {}, срывов по сроку {} ({:.1} %)",
            self.calls,
            self.timeouts,
            self.share()
        );
        if !self.top.is_empty() {
            let top: Vec<String> = self.top.iter().map(|(k, n)| format!("{k} {n}")).collect();
            s.push_str(&format!("; чаще всего: {}", top.join(", ")));
        }
        s
    }
}

/// Сводка последних 24 ч в каталоге кэша `cache` на момент `now` (секунды Unix): часы сегодня
/// до текущего включительно и часы вчера после текущего; файлов нет — `None`.
pub fn last_24h(cache: &Path, now: u64) -> Option<Summary> {
    let (today, hh) = day_hour(now);
    let (yesterday, _) = day_hour(now.saturating_sub(24 * 3600));
    let read = |ymd: &str| -> Option<Day> { read_json_file(&path(cache, ymd)).ok().flatten() };
    let (t, y) = (read(&today), read(&yesterday));
    if t.is_none() && y.is_none() {
        return None;
    }
    let mut s = Summary::default();
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut take = |day: &Day, keep: &dyn Fn(&str) -> bool| {
        for (hook, c) in day {
            for (_, x) in c.hours.iter().filter(|(h, _)| keep(h)) {
                s.calls += x.calls;
                s.timeouts += x.timeouts;
                for (l, n) in &x.by {
                    *kinds.entry(format!("{hook} → {l}")).or_default() += n;
                }
            }
        }
    };
    if let Some(d) = &t {
        take(d, &|h: &str| h <= hh.as_str());
    }
    if let Some(d) = &y {
        take(d, &|h: &str| h > hh.as_str());
    }
    let mut top: Vec<(String, u64)> = kinds.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(TOP_MAX);
    s.top = top;
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-hookstat")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Вызов без срыва и со срывами двух запросов: вызовов 2, срывов 1, виды — по запросам.
    #[test]
    fn add_counts_calls_timeouts_and_kinds() {
        let mut d = Day::new();
        add(&mut d, "prompt", "13", &[("recall(prompt)".into(), false)]);
        add(
            &mut d,
            "prompt",
            "13",
            &[
                ("recall(prompt)".into(), true),
                ("files/changed".into(), true),
            ],
        );
        let c = &d["prompt"];
        assert_eq!((c.calls, c.timeouts), (2, 1));
        let h = &c.hours["13"];
        assert_eq!((h.calls, h.timeouts), (2, 1));
        assert_eq!(h.by["files/changed"], 1);
        // формат файла: `{<хук>: {calls, timeouts, hours}}`
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["prompt"]["calls"], 2);
        assert_eq!(v["prompt"]["timeouts"], 1);
    }

    /// 24 ч: часы сегодня до текущего и вчера после текущего; доля и самые частые виды.
    #[test]
    fn last_24h_window_and_line() {
        let dir = tmp("window");
        // 2026-12-01T10:30:00Z
        let now = zam_core::time::unix_secs("2026-12-01T10:30:00Z").unwrap() as u64;
        assert_eq!(day_hour(now), ("20261201".to_string(), "10".to_string()));
        let mut today = Day::new();
        for _ in 0..8 {
            add(
                &mut today,
                "prompt",
                "09",
                &[("recall(prompt)".into(), false)],
            );
        }
        add(
            &mut today,
            "prompt",
            "10",
            &[("files/changed".into(), true)],
        );
        // будущий час сегодня (часы машины) — не в окне
        add(
            &mut today,
            "prompt",
            "11",
            &[("files/changed".into(), true)],
        );
        write_json_file(&path(&dir, "20261201"), &today).unwrap();
        let mut yday = Day::new();
        add(
            &mut yday,
            "session-start",
            "23",
            &[("recall(session_start)".into(), true)],
        );
        // вчера до текущего часа — старше 24 ч
        add(
            &mut yday,
            "prompt",
            "05",
            &[("recall(prompt)".into(), true)],
        );
        write_json_file(&path(&dir, "20261130"), &yday).unwrap();
        let s = last_24h(&dir, now).unwrap();
        assert_eq!((s.calls, s.timeouts), (10, 2));
        assert_eq!(
            s.top,
            [
                ("prompt → files/changed".to_string(), 1),
                ("session-start → recall(session_start)".to_string(), 1)
            ]
        );
        assert_eq!(
            s.line(),
            "Хуки за 24 ч: вызовов 10, срывов по сроку 2 (20.0 %); чаще всего: prompt → \
             files/changed 1, session-start → recall(session_start) 1"
        );
        assert!(last_24h(&tmp("none"), now).is_none());
        let empty = Summary::default();
        assert_eq!(
            empty.line(),
            "Хуки за 24 ч: вызовов 0, срывов по сроку 0 (0.0 %)"
        );
    }
}
