//! Суточный счётчик сетевых вызовов хуков и срывов по сроку (M8.7 §2.6).
//!
//! Срыв хука по сроку раньше был виден только строкой `timeout: global` в `hooks.log` (разбор
//! сессии AIIndicators: 383 срыва с 15.11, за сутки — до 90). Теперь каждый **сетевой** вызов
//! хука (был хотя бы один запрос клиента со сроком — `crate::client::take_deadline_log`)
//! дописывает строку в суточный файл `cache/hookstat-<YYYYMMDD>.jsonl` (день — UTC):
//!
//! ```json
//! {"t":1796126400,"h":"prompt","to":1,"by":["files/changed"]}
//! ```
//!
//! - `t` — момент вызова (секунды Unix), `h` — хук, `to` — 1, если хоть один запрос сорвался по
//!   сроку (сервер не ответил за срок или запрос не начат за сроком), `by` — виды срывов: метки
//!   запросов ([`crate::client::request_label`]: `recall(prompt)`, `files/changed`,
//!   `sessions/{id}`…; нет срывов — поля нет);
//! - **запись — одна строка одним `write` в файл, открытый на дописывание** **[решение исполнителя
//!   M8.7]**: спецификация (§2.6) предлагала `{<хук>: {calls, timeouts}}` с атомарной заменой
//!   файла, но замена — это чтение, создание временного файла и rename **после** срока хука, на
//!   каждом сетевом вызове; на занятом HDD с антивирусом создание файла стоит десятки и сотни мс
//!   (их ждёт агент). Дописывание строки — одна операция с существующим файлом, приращения не
//!   теряются и при гонке хуков, а `zam status` считает ровно последние 24 ч по `t` ([`last_24h`]);
//! - хуки без сети (`pre-tool`, `post-tool` успеха) и процесс `late` не считаются; файл старше 7
//!   дней удаляет уборка кэша.
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Env;

/// Префикс файла счётчика в кэше проекта.
pub const PREFIX: &str = "hookstat-";
/// Расширение файла счётчика.
pub const EXT: &str = ".jsonl";
/// Видов срывов в строке `zam status`.
pub const TOP_MAX: usize = 3;
/// Предел строки, байт (метки запросов — короткие; лишние виды отбрасываются).
const LINE_MAX: usize = 1024;
/// Предел чтения файла дня, байт.
const READ_MAX: u64 = 32 * 1024 * 1024;

/// Строка счётчика: вызов хука.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// Момент, секунды Unix.
    pub t: u64,
    /// Хук (`session-start`, `prompt`…).
    pub h: String,
    /// 1 — сорвался по сроку хоть один запрос.
    #[serde(default)]
    pub to: u8,
    /// Виды срывов — метки запросов.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<String>,
}

/// Файл счётчика дня `ymd` (`YYYYMMDD`) в каталоге кэша `cache`.
pub fn path(cache: &Path, ymd: &str) -> PathBuf {
    cache.join(format!("{PREFIX}{ymd}{EXT}"))
}

/// День `YYYYMMDD` (UTC) момента `secs` (секунды Unix).
pub fn day_of(secs: u64) -> String {
    let rfc = zam_core::time::rfc3339_from_secs(i64::try_from(secs).unwrap_or(i64::MAX));
    // `YYYY-MM-DDTHH:MM:SSZ`
    rfc.get(..10).unwrap_or("").replace('-', "")
}

/// Строка вызова хука `hook` в момент `t` по запросам `log` (метка, сорван по сроку); запросов
/// не было — не сетевой вызов, `None`.
pub fn call_of(hook: &str, t: u64, log: &[(String, bool)]) -> Option<Call> {
    if log.is_empty() {
        return None;
    }
    let mut by: Vec<String> = Vec::new();
    for (label, missed) in log {
        if *missed && !by.contains(label) {
            by.push(label.clone());
        }
    }
    Some(Call {
        t,
        h: hook.to_string(),
        to: u8::from(!by.is_empty()),
        by,
    })
}

/// Строка JSON вызова с переводом строки, не длиннее [`LINE_MAX`] (лишние виды срывов —
/// отбрасываются).
fn encode(mut c: Call) -> Vec<u8> {
    loop {
        let mut b = serde_json::to_vec(&c).unwrap_or_default();
        b.push(b'\n');
        if b.len() <= LINE_MAX || c.by.is_empty() {
            return b;
        }
        c.by.pop();
    }
}

/// Учёт вызова хука `env.kind` по запросам `log` (см. модуль): строка в файл дня; сбой — строка
/// в журнал хуков.
pub fn record(env: &Env, log: &[(String, bool)]) {
    let now = super::tasks::now_secs();
    let Some(call) = call_of(env.kind.as_str(), now, log) else {
        return;
    };
    let line = encode(call);
    let file = path(&env.cache_dir(), &day_of(now));
    let r = (|| -> std::io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = match o.open(&file) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                super::cache::create_cache_dir(&env.cache_dir())?;
                o.open(&file)?
            }
            Err(e) => return Err(e),
        };
        f.write_all(&line)
    })();
    if let Err(e) = r {
        env.log(&format!("счётчик хуков: {e}"));
    }
}

/// Строки файла `p` (битые — мимо); нет файла — пусто.
fn read_calls(p: &Path) -> Vec<Call> {
    let Ok(meta) = std::fs::metadata(p) else {
        return Vec::new();
    };
    if meta.len() > READ_MAX {
        return Vec::new();
    }
    let Ok(bytes) = std::fs::read(p) else {
        return Vec::new();
    };
    bytes
        .split(|b| *b == b'\n')
        .filter_map(|l| serde_json::from_slice::<Call>(l).ok())
        .collect()
}

/// Сводка за последние 24 ч.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub calls: u64,
    pub timeouts: u64,
    /// Самые частые виды срывов: («хук → запрос», число), до [`TOP_MAX`].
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
    pub fn status_line(&self, ru: bool) -> String {
        let mut s = if ru {
            format!(
                "Хуки за 24 ч: вызовов {}, срывов по сроку {} ({:.1} %)",
                self.calls,
                self.timeouts,
                self.share()
            )
        } else {
            format!(
                "Hooks in 24 h: {} calls, {} timeouts ({:.1}%)",
                self.calls,
                self.timeouts,
                self.share()
            )
        };
        if !self.top.is_empty() {
            let top: Vec<String> = self.top.iter().map(|(k, n)| format!("{k} {n}")).collect();
            s.push_str(if ru {
                "; чаще всего: "
            } else {
                ", most common: "
            });
            s.push_str(&top.join(", "));
        }
        s
    }
}

/// Сводка вызовов `calls` за 24 ч до момента `now` (секунды Unix).
pub fn summarize(calls: &[Call], now: u64) -> Summary {
    let from = now.saturating_sub(24 * 3600);
    let mut s = Summary::default();
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    for c in calls.iter().filter(|c| c.t > from && c.t <= now) {
        s.calls += 1;
        if c.to > 0 {
            s.timeouts += 1;
        }
        for l in &c.by {
            *kinds.entry(format!("{} → {l}", c.h)).or_default() += 1;
        }
    }
    let mut top: Vec<(String, u64)> = kinds.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(TOP_MAX);
    s.top = top;
    s
}

/// Сводка последних 24 ч в каталоге кэша `cache` на момент `now` (секунды Unix): файлы сегодня и
/// вчера (UTC); файлов нет — `None`.
pub fn last_24h(cache: &Path, now: u64) -> Option<Summary> {
    let days = [day_of(now), day_of(now.saturating_sub(24 * 3600))];
    let files: Vec<PathBuf> = days
        .iter()
        .map(|d| path(cache, d))
        .filter(|p| p.is_file())
        .collect();
    if files.is_empty() {
        return None;
    }
    let calls: Vec<Call> = files.iter().flat_map(|p| read_calls(p)).collect();
    Some(summarize(&calls, now))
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

    /// M8.10 §11, D92 (правка рецензии T12, Minor 1): первая строка счётчика в проекте без
    /// каталога кэша — каталог создаётся вместе с `cache/.gitignore` (`*`), хотя до неё в кэш
    /// никто не писал (старт без `session_id`, набор хуков без `SessionStart`).
    #[test]
    fn record_creates_cache_gitignore() {
        use crate::cmd::hook::{Agent, Kind};
        let d = tmp("gitignore");
        let (repo, home) = (d.join("repo"), d.join("home"));
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        let env = Env::new(
            Kind::Prompt,
            Agent::Claude,
            std::time::Instant::now(),
            repo.clone(),
            home,
        );
        let cache = repo.join(".zeroaimemory/cache");
        assert!(!cache.exists());
        record(&env, &[("recall(prompt)".into(), false)]);
        assert_eq!(
            std::fs::read_to_string(cache.join(".gitignore")).unwrap(),
            "*\n"
        );
        let counted = std::fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(PREFIX));
        assert!(counted, "строка счётчика записана");
    }

    /// Строка вызова: без запросов — нет; срывы — `to: 1` и виды без повторов; формат строки.
    #[test]
    fn call_line_format() {
        assert_eq!(call_of("prompt", 1, &[]), None);
        let ok = call_of("prompt", 7, &[("recall(prompt)".into(), false)]).unwrap();
        assert_eq!(ok.to, 0);
        assert_eq!(
            String::from_utf8(encode(ok)).unwrap(),
            "{\"t\":7,\"h\":\"prompt\",\"to\":0}\n"
        );
        let bad = call_of(
            "prompt",
            8,
            &[
                ("recall(prompt)".into(), true),
                ("files/changed".into(), true),
                ("recall(prompt)".into(), true),
            ],
        )
        .unwrap();
        assert_eq!((bad.to, bad.by.len()), (1, 2));
        // длинные метки — строка в пределе
        let many: Vec<(String, bool)> = (0..200).map(|i| (format!("x{i:0>20}"), true)).collect();
        let b = encode(call_of("prompt", 9, &many).unwrap());
        assert!(b.len() <= LINE_MAX && b.ends_with(b"\n"));
    }

    /// 24 ч ровно по `t`; доля и самые частые виды; битая строка — мимо.
    #[test]
    fn last_24h_window_and_line() {
        let dir = tmp("window");
        let now = zam_core::time::unix_secs("2026-12-01T10:30:00Z").unwrap() as u64;
        assert_eq!(day_of(now), "20261201");
        let mut today = Vec::new();
        for i in 0..8 {
            today.extend(encode(
                call_of(
                    "prompt",
                    now - 3600 + i,
                    &[("recall(prompt)".into(), false)],
                )
                .unwrap(),
            ));
        }
        today.extend(encode(
            call_of("prompt", now - 60, &[("files/changed".into(), true)]).unwrap(),
        ));
        // будущее (часы машины) — не в окне
        today.extend(encode(
            call_of("prompt", now + 600, &[("files/changed".into(), true)]).unwrap(),
        ));
        today.extend(b"{oops\n");
        std::fs::write(path(&dir, "20261201"), &today).unwrap();
        let mut yday = Vec::new();
        // вчера 23:00 — в окне; вчера 05:00 — старше 24 ч
        yday.extend(encode(
            call_of(
                "session-start",
                now - 11 * 3600 - 1800,
                &[("recall(session_start)".into(), true)],
            )
            .unwrap(),
        ));
        yday.extend(encode(
            call_of(
                "prompt",
                now - 29 * 3600,
                &[("recall(prompt)".into(), true)],
            )
            .unwrap(),
        ));
        std::fs::write(path(&dir, "20261130"), &yday).unwrap();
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
            s.status_line(true),
            "Хуки за 24 ч: вызовов 10, срывов по сроку 2 (20.0 %); чаще всего: prompt → \
             files/changed 1, session-start → recall(session_start) 1"
        );
        assert!(last_24h(&tmp("none"), now).is_none());
        assert_eq!(
            Summary::default().status_line(true),
            "Хуки за 24 ч: вызовов 0, срывов по сроку 0 (0.0 %)"
        );
    }
}
