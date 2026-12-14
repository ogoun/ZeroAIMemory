//! Подсказка о большом контексте сессии (M8.5 §3 п. 4, «Чистый контекст»).
//!
//! Расход длинной сессии ≈ шаги × средний контекст: в сессии Kimi Code владельца средний
//! контекст шага — 327 тыс. токенов. Новую задачу дешевле начинать с чистого контекста
//! (`/clear`, у Codex и Kimi Code — `/new`): состояние работы передаст память (раздел «Прошлая
//! работа», задачи с `next_step`). Хук `prompt` оценивает контекст сессии и при большом контексте
//! даёт одну строку [`line_text`] — не чаще раза в `hooks.context_hint_every` запросов.
//!
//! - **Оценка** ([`estimate`]) — без чтения всего журнала: хвост журнала агента (до [`TAIL`]
//!   байт, одно чтение с конца) и последняя запись о токенах — у Claude Code `message.usage`
//!   ответа (`input_tokens + cache_creation_input_tokens + cache_read_input_tokens +
//!   output_tokens`; ответы субагентов `isSidechain` и нулевые служебные — мимо), у Codex —
//!   `token_count` (`info.last_token_usage.total_tokens`, иначе вход плюс выход), у Kimi Code —
//!   `token_counting.measured` главного агента (`tokens`). Журнал — `transcript_path` входа хука,
//!   у Kimi — поиск по индексу сессий ([`super::snapshot_queue::transcript_for`]). Записи нет —
//!   оценки нет и строки нет (размер файла — не мера: сжатие журнал не укорачивает)
//!   **[решение исполнителя M8.5]**.
//! - **Срок** — своим потоком не дольше [`ESTIMATE_MS`] (на занятом HDD чтение бывает долгим):
//!   не успел — строки нет, запрос к серверу не ждёт.
//! - **Когда** ([`Hint::decide`]): оценка не меньше `hooks.context_hint_tokens` (по умолчанию
//!   [`HINT_TOKENS`]; 0 — выключено) и с прошлой строки прошло не меньше
//!   `hooks.context_hint_every` запросов ([`HINT_EVERY`]); счётчик запросов — файл
//!   `cache/ctxhint-<сессия>.json`. Пересланное сообщение (отчёт субагента) — не запрос человека:
//!   ни оценки, ни счёта. Выключенные подсказки запроса (`hooks.prompt`) гасят и строку.
//! - **Кому**: строка идёт модели последней строкой вывода `prompt`; у Claude Code — ещё и
//!   человеку (`systemMessage`): очистить контекст может только он **[решение исполнителя
//!   M8.5]**. Контрольная группа A/B — тишина, как у всего вывода хука.
//! - **Задача с устаревшим шагом** (M8.7 §4.4): по кэшу задач сессии (`sessinfo-<сессия>.json`
//!   последнего `checkpoint` или `session-start`, без лишнего запроса, [`super::tasks::load`])
//!   есть задача `in_progress` со шагом старше `task_stale_min` и после получения кэша в журнале
//!   сессии нет правки задачи — строка [`line_text_task`]: «сначала обнови задачу `k:<id>` (шаг от
//!   HH:MM UTC), затем новую задачу начните с `/clear`»: `/clear` с устаревшей задачей потерял бы
//!   состояние работы.
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::{read_json_file, session_file_part, write_json_file};
use super::input::Input;
use super::{Agent, Env, Kind, Settings};

/// Порог оценки контекста, токенов **[решение исполнителя M8.5]**: 150 тыс. — вдвое меньше
/// среднего контекста шага длинной сессии (327 тыс.) и с запасом выше рабочего контекста одной
/// задачи (база ~14 тыс., справка памяти ~3 тыс. и прирост внутри задачи); совпадает со значением
/// `zam init --compact auto` — у кого сжатие выставлено, строка почти не появится.
pub const HINT_TOKENS: u64 = 150_000;
/// Запросов между строками **[решение исполнителя M8.5]**: раз в 10 запросов — не шум, но и не
/// забывается за длинную сессию.
pub const HINT_EVERY: u32 = 10;
/// Предел `hooks.context_hint_tokens` и `context_hint_every`.
pub const HINT_TOKENS_MAX: u64 = 10_000_000;
pub const HINT_EVERY_RANGE: std::ops::RangeInclusive<u32> = 1..=1000;
/// Хвост журнала для оценки, байт: строка результата инструмента бывает в сотни КиБ, ответ с
/// `usage` — перед ней.
pub const TAIL: u64 = 1024 * 1024;
/// Срок оценки, мс (запрос к серверу идёт после, в бюджете `prompt`).
pub const ESTIMATE_MS: u64 = 300;
/// Префикс файла счётчика в кэше проекта.
pub const PREFIX: &str = "ctxhint-";

/// Счётчик запросов сессии `cache/ctxhint-<сессия>.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    /// Запросов после прошлой строки (или с начала сессии).
    pub since: u32,
    /// Строка уже показывалась в сессии.
    pub shown: bool,
}

impl Hint {
    /// Нужна ли оценка на этом запросе: строки не было или прошло `every` запросов.
    pub fn due(self, every: u32) -> bool {
        !self.shown || self.since + 1 >= every
    }

    /// Итог запроса: `Some(оценка)` — строка показывается, счётчик сброшен; иначе счёт растёт.
    pub fn decide(self, every: u32, threshold: u64, est: Option<u64>) -> (Hint, Option<u64>) {
        match est.filter(|t| *t >= threshold && self.due(every)) {
            Some(t) => (
                Hint {
                    since: 0,
                    shown: true,
                },
                Some(t),
            ),
            None => (
                Hint {
                    since: self.since.saturating_add(1),
                    ..self
                },
                None,
            ),
        }
    }
}

/// Файл счётчика сессии.
pub fn path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PREFIX}{}.json", session_file_part(session)))
}

/// Команда очистки контекста агента.
pub fn clear_cmd(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "/clear",
        Agent::Codex | Agent::Kimi => "/new",
    }
}

/// Строка подсказки (тыс. токенов — с округлением вниз).
pub fn line_text(agent: Agent, tokens: u64) -> String {
    format!(
        "ZeroAIMemory: контекст сессии ~{} тыс. токенов — новую задачу начните с `{}`: память \
         передаст состояние (задачи с next_step, итог прошлой работы).",
        tokens / 1000,
        clear_cmd(agent)
    )
}

/// Строка подсказки при задаче сессии с устаревшим шагом (M8.7 §4.4): `id` задачи, шаг от `at`
/// (секунды Unix).
pub fn line_text_task(agent: Agent, tokens: u64, id: &str, at: u64) -> String {
    format!(
        "ZeroAIMemory: контекст ~{} тыс. токенов — сначала обнови задачу k:{id} (шаг от {} UTC), \
         затем новую задачу начните с `{}`.",
        tokens / 1000,
        super::tasks::hh_mm(at),
        clear_cmd(agent)
    )
}

/// Задача сессии с устаревшим шагом по кэшу задач (см. модуль): id и момент шага (секунды
/// Unix); кэша нет, все свежие или после кэша в журнале есть правка задачи — `None`.
fn stale_task(env: &Env, session: &str) -> Option<(String, u64)> {
    let (info, fetched) = super::tasks::load(env, session)?;
    let now = super::tasks::now_secs();
    let t = info.tasks.iter().find(|t| t.stale(now, info.stale_min))?;
    let fetched_ms = fetched.saturating_mul(1000);
    let updated = super::journal::read(&env.root, session)
        .iter()
        .any(|(ts, e)| {
            ts.0 > fetched_ms
                && matches!(e, super::journal::Ev::MemoryWrite { kind } if kind == "task")
        });
    (!updated).then(|| (t.id.clone(), t.updated_at.unwrap_or(0)))
}

/// Строка подсказки для этого запроса или `None` (см. модуль); счётчик сессии обновляется.
pub fn line(env: &Env, inp: &Input, s: &Settings, relayed: bool) -> Option<String> {
    let threshold = s.context_hint_tokens();
    if relayed || threshold == 0 || !s.on(Kind::Prompt) {
        return None;
    }
    let session = inp.session_id.as_deref()?;
    let file = path(env, session);
    let state = match read_json_file::<Hint>(&file) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            env.log(&format!("счётчик подсказки о контексте начат заново: {e}"));
            Hint::default()
        }
    };
    let every = s.context_hint_every();
    let est = if state.due(every) {
        estimate_within(env, inp, Duration::from_millis(estimate_ms()))
    } else {
        None
    };
    let (next, shown) = state.decide(every, threshold, est);
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    if let Err(e) = write_json_file(&file, &next) {
        env.log(&format!("запись счётчика подсказки о контексте: {e}"));
    }
    shown.map(|t| match stale_task(env, session) {
        Some((id, at)) => line_text_task(env.agent, t, &id, at),
        None => line_text(env.agent, t),
    })
}

/// Срок оценки: [`ESTIMATE_MS`]; отладочная сборка или фича `test-hooks` —
/// `ZAM_TEST_CONTEXT_MS` (тесты содержимого под нагрузкой).
fn estimate_ms() -> u64 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_CONTEXT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return ms;
    }
    ESTIMATE_MS
}

/// Оценка в своём потоке со сроком `within`: не успел — `None` (поток брошен).
fn estimate_within(env: &Env, inp: &Input, within: Duration) -> Option<u64> {
    let path = super::snapshot_queue::transcript_for(env, inp)?;
    let agent = env.agent;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(estimate(&path, agent));
    });
    match rx.recv_timeout(within) {
        Ok(v) => v,
        Err(_) => {
            env.log("оценка контекста сессии не уложилась в срок — без подсказки");
            None
        }
    }
}

/// Оценка контекста по хвосту журнала агента `path` (см. модуль).
pub fn estimate(path: &Path, agent: Agent) -> Option<u64> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let from = len.saturating_sub(TAIL);
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::with_capacity((len - from) as usize);
    f.take(TAIL).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    // первая строка окна обрезана, если окно — не весь файл
    if from > 0 {
        lines.next();
    }
    let lines: Vec<&str> = lines.collect();
    lines.iter().rev().find_map(|l| tokens_of(l, agent))
}

/// Токены контекста из строки журнала агента или `None`.
pub fn tokens_of(line: &str, agent: Agent) -> Option<u64> {
    let probe = match agent {
        Agent::Claude => "\"usage\"",
        Agent::Codex => "\"token_count\"",
        Agent::Kimi => "token_counting.measured",
    };
    if !line.contains(probe) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let n = |x: &Value| x.as_u64().unwrap_or(0);
    let t = match agent {
        Agent::Claude => {
            if v["isSidechain"].as_bool() == Some(true) {
                return None;
            }
            let u = &v["message"]["usage"];
            n(&u["input_tokens"])
                + n(&u["cache_creation_input_tokens"])
                + n(&u["cache_read_input_tokens"])
                + n(&u["output_tokens"])
        }
        Agent::Codex => {
            let p = &v["payload"];
            if p["type"] != "token_count" {
                return None;
            }
            let u = &p["info"]["last_token_usage"];
            match u["total_tokens"].as_u64() {
                Some(t) => t,
                None => n(&u["input_tokens"]) + n(&u["output_tokens"]),
            }
        }
        Agent::Kimi => {
            if v["type"] != "token_counting.measured"
                || v["agentId"].as_str().is_some_and(|a| a != "main")
            {
                return None;
            }
            n(&v["tokens"])
        }
    };
    (t > 0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Строки трёх форматов: своя запись — токены, чужая, нулевая и субагента — мимо.
    #[test]
    fn tokens_per_format() {
        let claude = r#"{"type":"assistant","message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":1000,"cache_read_input_tokens":150000,"output_tokens":500}}}"#;
        assert_eq!(tokens_of(claude, Agent::Claude), Some(151_510));
        let side = claude.replace("{\"type\"", "{\"isSidechain\":true,\"type\"");
        assert_eq!(tokens_of(&side, Agent::Claude), None);
        let zero =
            r#"{"type":"assistant","message":{"usage":{"input_tokens":0,"output_tokens":0}}}"#;
        assert_eq!(tokens_of(zero, Agent::Claude), None);
        let codex = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":200000,"cached_input_tokens":190000,"output_tokens":800,"total_tokens":200800},"model_context_window":500000}}}"#;
        assert_eq!(tokens_of(codex, Agent::Codex), Some(200_800));
        let codex_null = r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#;
        assert_eq!(tokens_of(codex_null, Agent::Codex), None);
        let kimi = r#"{"type":"token_counting.measured","agentId":"main","length":4,"tokens":13071,"time":1}"#;
        assert_eq!(tokens_of(kimi, Agent::Kimi), Some(13_071));
        let kimi_sub = kimi.replace("\"main\"", "\"agent-1\"");
        assert_eq!(tokens_of(&kimi_sub, Agent::Kimi), None);
        assert_eq!(tokens_of(kimi, Agent::Claude), None);
    }

    /// Хвост журнала: последняя запись о токенах; первая строка обрезанного окна — мимо.
    #[test]
    fn estimate_takes_last_record() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-ctx");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("t.jsonl");
        let rec = |n: u64| {
            format!(
                "{{\"type\":\"assistant\",\"message\":{{\"usage\":{{\"input_tokens\":{n},\"output_tokens\":0}}}}}}\n"
            )
        };
        let big = format!("{{\"type\":\"user\",\"x\":\"{}\"}}\n", "я".repeat(300_000));
        std::fs::write(&p, format!("{}{}{big}", rec(5), rec(170_000))).unwrap();
        assert_eq!(estimate(&p, Agent::Claude), Some(170_000));
        // окно меньше файла: запись — только целая строка внутри окна
        let pad = format!(
            "{{\"type\":\"user\",\"x\":\"{}\"}}\n",
            "a".repeat(2 * TAIL as usize)
        );
        std::fs::write(&p, format!("{}{pad}", rec(7))).unwrap();
        assert_eq!(estimate(&p, Agent::Claude), None);
        assert_eq!(estimate(&d.join("нет.jsonl"), Agent::Claude), None);
    }

    /// Счётчик: первая строка — как только оценка дошла до порога; дальше — не чаще раза в
    /// `every` запросов; ниже порога — счёт растёт без строки.
    #[test]
    fn hint_cadence() {
        let (every, thr) = (3, 100);
        let h = Hint::default();
        let (h, s) = h.decide(every, thr, Some(50));
        assert_eq!(
            (h, s),
            (
                Hint {
                    since: 1,
                    shown: false
                },
                None
            )
        );
        let (h, s) = h.decide(every, thr, Some(120));
        assert_eq!(
            (h, s),
            (
                Hint {
                    since: 0,
                    shown: true
                },
                Some(120)
            )
        );
        assert!(!h.due(every));
        let (h, s) = h.decide(every, thr, Some(130));
        assert_eq!(s, None);
        let (h, s) = h.decide(every, thr, Some(130));
        assert_eq!((h.since, s), (2, None));
        assert!(h.due(every));
        let (_, s) = h.decide(every, thr, Some(130));
        assert_eq!(s, Some(130));
        assert!(
            line_text(Agent::Kimi, 151_999).contains("~151 тыс.")
                && line_text(Agent::Kimi, 1).contains("`/new`")
        );
        assert!(line_text(Agent::Claude, 1).contains("`/clear`"));
    }

    /// M8.7 §4.4: задача сессии с устаревшим шагом в кэше — «сначала обнови задачу»; правка
    /// задачи в журнале после кэша — прежняя строка; кэша нет — прежняя.
    #[test]
    fn clear_hint_with_stale_task() {
        let at = zam_core::time::unix_secs("2026-12-01T08:05:00Z").unwrap() as u64;
        assert_eq!(
            line_text_task(Agent::Claude, 812_345, "01A", at),
            "ZeroAIMemory: контекст ~812 тыс. токенов — сначала обнови задачу k:01A (шаг от 08:05 \
             UTC), затем новую задачу начните с `/clear`."
        );
        assert!(line_text_task(Agent::Codex, 1, "01A", at).ends_with("начните с `/new`."));
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-ctx-task");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        let env = Env::new(
            Kind::Prompt,
            Agent::Claude,
            std::time::Instant::now(),
            root.clone(),
            root.join("home"),
        );
        assert_eq!(stale_task(&env, "s"), None);
        let old = super::super::tasks::now_secs() - 3 * 3600;
        super::super::tasks::save(
            &env,
            "s",
            &serde_json::json!({"session_tasks": [{"id": "01A", "title": "Т", "status": "in_progress",
                                "updated_at": old}], "task_stale_min": 30}),
        );
        assert_eq!(stale_task(&env, "s"), Some(("01A".to_string(), old)));
        // правка задачи после кэша — шаг, возможно, уже свежий
        super::super::journal::note(
            &env,
            "s",
            &super::super::journal::Ev::MemoryWrite {
                kind: "task".into(),
            },
        );
        assert_eq!(stale_task(&env, "s"), None);
    }
}
