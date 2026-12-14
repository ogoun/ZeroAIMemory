//! Вердикт модели по выдержкам (M8.4; модуль [`super`]): один вызов — запрос и до
//! [`SHOWN_MAX`] выдержек ([`super::prompts`]), ответ — номера нужных ([`super::plan`]). Модель
//! — за типажом [`Model`] (на сервере — [`super::client::WorksModel`], в тестах — подставная).
//!
//! - Ответ не JSON — **один** повтор с текстом ошибки, второй сбой — `failed(bad_json)`. Повтор
//!   не дождался слота модели (`busy`, M8.10 §3.1) — тоже `failed(bad_json)`: модель ответила, но
//!   не по схеме, а `busy` — только когда обращения не было **[решение исполнителя M8.10]**.
//! - Срок — жёсткий: вызов не дольше срока, ошибка у срока (или оборванный вызов) — `timed_out`.
//! - Правило слияния с детерминированным выбором ([`merge`]): сильные выдержки
//!   ([`super::rank::strong`], первая из них — и уверенный первый [`super::rank::confident`]) —
//!   первыми, по счёту; затем добавленные моделью, в её порядке (в v2 — не больше двух). Снять сильную модель не может —
//!   и вытеснить из бюджета справки своими добавлениями тоже: на стенде её выбор ставил первыми
//!   выдержки без факта, и бюджет справки отрезал сильные **[решение исполнителя M8.4]**. Не
//!   ответила или не уложилась — сильные (страховка).

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use super::plan::{self, Reply};
use super::prompts;
use crate::works::model::{CallClass, CallError, ChatMessage};

/// Выдержек модели — не больше.
pub const SHOWN_MAX: usize = 18;

/// Ответ модели на один вызов: текст или ошибка, длительность.
#[derive(Debug, Clone)]
pub struct Asked {
    pub reply: Result<String, CallError>,
    pub ms: u64,
}

/// Подключённая модель: один вызов с беседой `convo`, не дольше срока `until`.
pub trait Model: Sync {
    fn ask(&self, convo: Vec<ChatMessage>, until: Instant) -> impl Future<Output = Asked> + Send;
}

/// Чем кончился вердикт.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Модель выбрала выдержки.
    Selected,
    /// Модель ответила, но ничего не выбрала.
    NoneSelected,
    /// Модель или подключение не ответили (класс).
    Failed(CallClass),
    /// Срок вышел раньше ответа.
    TimedOut,
    /// Модель не спрашивали (нечего показать или порог не пройден).
    NotAsked,
}

/// Итог вердикта: номера выбранных выдержек (с 1, по важности) и обращений к модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub verdict: Verdict,
    pub chosen: Vec<usize>,
    pub calls: usize,
    pub retried: bool,
}

/// Неудача вызова с разбором.
enum Fail {
    Call(CallError),
    Json,
}

struct Parsed {
    result: Result<Reply, Fail>,
    calls: usize,
    retried: bool,
}

/// Вызов с разбором JSON, одним исправлением JSON и тремя повторами HTTP 502/503/504. Общее
/// число обращений — не больше четырёх: после повтора HTTP запасного исправления JSON уже нет.
async fn ask_json<M: Model>(m: &M, msg: String, deadline: Instant) -> Parsed {
    let mut convo = vec![ChatMessage::system(prompts::SYSTEM), ChatMessage::user(msg)];
    let mut calls = 0;
    let mut retried = false;
    for attempt in 0..4 {
        let pause = Duration::from_secs(1_u64 << attempt);
        let a = m.ask(convo.clone(), deadline).await;
        if !matches!(&a.reply, Err(e) if e.class == CallClass::Busy) {
            calls += 1;
        }
        let text = match a.reply {
            Ok(t) => t,
            Err(e)
                if attempt < 3
                    && matches!(e.http_status, Some(502..=504))
                    && Instant::now() + pause + Duration::from_millis(8_000.max(2 * a.ms))
                        <= deadline =>
            {
                tokio::time::sleep(pause).await;
                retried = true;
                continue;
            }
            // повтор не дождался слота: ответ модели так и остался не по схеме
            Err(e) if attempt > 0 && e.class == CallClass::Busy && !retried => {
                return Parsed {
                    result: Err(Fail::Json),
                    calls,
                    retried,
                };
            }
            Err(e) => {
                return Parsed {
                    result: Err(Fail::Call(e)),
                    calls,
                    retried,
                };
            }
        };
        let parsed = crate::works::exec::extract_json(&text)
            .map_err(|f| f.message().to_string())
            .and_then(|v| plan::parse(&v));
        match parsed {
            Ok(r) => {
                return Parsed {
                    result: Ok(r),
                    calls,
                    retried,
                };
            }
            Err(e) if attempt == 0 => {
                convo.push(ChatMessage::assistant(text));
                convo.push(ChatMessage::user(prompts::repair(&e)));
            }
            Err(_) => {
                return Parsed {
                    result: Err(Fail::Json),
                    calls,
                    retried,
                };
            }
        }
    }
    Parsed {
        result: Err(Fail::Json),
        calls,
        retried,
    }
}

/// Неудача вызова → итог: `busy` (M8.10 §3.1: слота не дождались, запроса не было) — всегда
/// `busy`; ошибка у срока, срок ответа модели (`timeout`) или оборванный вызов — срок, иначе
/// класс.
fn verdict_of(f: Fail, deadline: Instant) -> Verdict {
    match f {
        Fail::Json => Verdict::Failed(CallClass::BadJson),
        Fail::Call(e) if e.class == CallClass::Busy => Verdict::Failed(CallClass::Busy),
        Fail::Call(e)
            if e.class == CallClass::Aborted
                || e.class == CallClass::Timeout
                || Instant::now() + Duration::from_millis(50) >= deadline =>
        {
            Verdict::TimedOut
        }
        Fail::Call(e) => Verdict::Failed(e.class),
    }
}

/// Вердикт по выдержкам `shown` (`(заголовок, превью)`, не больше [`SHOWN_MAX`]) к запросу
/// `task` до срока `deadline`.
pub async fn verdict<M: Model>(
    m: &M,
    task: &str,
    shown: &[(String, String)],
    deadline: Instant,
) -> Output {
    verdict_with_preview(m, task, shown, deadline, prompts::PREVIEW_TOKENS).await
}

pub async fn verdict_with_preview<M: Model>(
    m: &M,
    task: &str,
    shown: &[(String, String)],
    deadline: Instant,
    preview_tokens: usize,
) -> Output {
    verdict_with_limits(m, task, shown, deadline, preview_tokens, preview_tokens).await
}

pub async fn verdict_with_limits<M: Model>(
    m: &M,
    task: &str,
    shown: &[(String, String)],
    deadline: Instant,
    first_four_tokens: usize,
    other_tokens: usize,
) -> Output {
    let shown = &shown[..shown.len().min(SHOWN_MAX)];
    if shown.is_empty() {
        return Output {
            verdict: Verdict::NotAsked,
            chosen: Vec::new(),
            calls: 0,
            retried: false,
        };
    }
    if Instant::now() >= deadline {
        return Output {
            verdict: Verdict::TimedOut,
            chosen: Vec::new(),
            calls: 0,
            retried: false,
        };
    }
    let msg = prompts::user_message_with_limits(task, shown, first_four_tokens, other_tokens);
    let parsed = ask_json(m, msg, deadline).await;
    let calls = parsed.calls;
    let retried = parsed.retried;
    match parsed.result {
        Ok(r) => {
            let chosen: Vec<usize> = r
                .relevant
                .into_iter()
                .filter(|n| (1..=shown.len()).contains(n))
                .collect();
            let verdict = if chosen.is_empty() {
                Verdict::NoneSelected
            } else {
                Verdict::Selected
            };
            Output {
                verdict,
                chosen,
                calls,
                retried,
            }
        }
        Err(f) => {
            let verdict = verdict_of(f, deadline);
            Output {
                verdict,
                chosen: Vec::new(),
                calls,
                retried,
            }
        }
    }
}

/// Слияние вердикта с детерминированным выбором (см. модуль): номера выдержек (с 0) по порядку
/// справки и признак «страховка» (модель не выбрала сама). `shown` — сколько показано модели,
/// `protected` — уверенный первый, `strong` — сильные выдержки (номера с 0).
pub fn merge(out: &Output, shown: usize, protected: bool, strong: &[usize]) -> (Vec<usize>, bool) {
    merge_limit(out, shown, protected, strong, None)
}

/// V2: к сильным выдержкам добавляется не больше двух выбранных моделью.
pub fn merge_v2(
    out: &Output,
    shown: usize,
    protected: bool,
    strong: &[usize],
) -> (Vec<usize>, bool) {
    merge_limit(out, shown, protected, strong, Some(2))
}

fn merge_limit(
    out: &Output,
    shown: usize,
    protected: bool,
    strong: &[usize],
    add_max: Option<usize>,
) -> (Vec<usize>, bool) {
    let mut order: Vec<usize> = strong.to_vec();
    if protected && shown > 0 && !order.contains(&0) {
        order.insert(0, 0);
    }
    if out.verdict == Verdict::Selected {
        let mut added = 0;
        for n in &out.chosen {
            let i = n - 1;
            if i < shown && !order.contains(&i) {
                if add_max.is_some_and(|max| added >= max) {
                    break;
                }
                order.push(i);
                added += 1;
            }
        }
    }
    let fallback = match out.verdict {
        Verdict::Selected => false,
        // модель сняла всё, а первый уверенный — справка её, а не страховка
        Verdict::NoneSelected => !protected,
        Verdict::Failed(_) | Verdict::TimedOut | Verdict::NotAsked => true,
    };
    (order, fallback)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    /// Подставная модель: ответы по очереди с задержкой; запоминает последнее сообщение.
    struct Scripted {
        replies: Mutex<Vec<String>>,
        delay: Duration,
        seen: Mutex<Vec<String>>,
    }

    impl Scripted {
        fn new(replies: &[serde_json::Value], delay_ms: u64) -> Scripted {
            Scripted {
                replies: Mutex::new(replies.iter().rev().map(|v| v.to_string()).collect()),
                delay: Duration::from_millis(delay_ms),
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl Model for Scripted {
        async fn ask(&self, convo: Vec<ChatMessage>, until: Instant) -> Asked {
            let started = Instant::now();
            self.seen
                .lock()
                .unwrap()
                .push(convo.last().unwrap().content.clone());
            let next = self.replies.lock().unwrap().pop();
            let wait = tokio::time::sleep(self.delay);
            if tokio::time::timeout_at(until, wait).await.is_err() {
                return Asked {
                    reply: Err(CallError::new(CallClass::Unavailable)),
                    ms: started.elapsed().as_millis() as u64,
                };
            }
            Asked {
                reply: next.ok_or_else(|| CallError::new(CallClass::Unavailable)),
                ms: started.elapsed().as_millis() as u64,
            }
        }
    }

    /// Модель по списку итогов: текст или ошибка вызова.
    struct Sequence(Mutex<Vec<Result<String, CallError>>>);

    impl Model for Sequence {
        async fn ask(&self, _convo: Vec<ChatMessage>, _until: Instant) -> Asked {
            let next = self.0.lock().unwrap().remove(0);
            Asked { reply: next, ms: 1 }
        }
    }

    fn error(class: CallClass) -> CallError {
        CallError::new(class)
    }

    fn http(class: CallClass, status: u16) -> CallError {
        CallError {
            http_status: Some(status),
            ..CallError::new(class)
        }
    }

    /// M8.10 §3.1: `busy` первого обращения — `failed(busy)` без обращений; повтор разбора JSON
    /// не дождался слота — `failed(bad_json)` с одним обращением: модель ответила, `busy` нет.
    #[tokio::test]
    async fn busy_first_vs_repair() {
        let m = Sequence(Mutex::new(vec![Err(error(CallClass::Busy))]));
        let out = verdict(&m, "задача", &shown(2), deadline(5_000)).await;
        assert_eq!(
            (out.verdict, out.calls),
            (Verdict::Failed(CallClass::Busy), 0)
        );
        let m = Sequence(Mutex::new(vec![
            Ok("не объект".to_string()),
            Err(error(CallClass::Busy)),
        ]));
        let out = verdict(&m, "задача", &shown(2), deadline(5_000)).await;
        assert_eq!(
            (out.verdict, out.calls),
            (Verdict::Failed(CallClass::BadJson), 1)
        );
        assert!(m.0.lock().unwrap().is_empty(), "оба обращения сделаны");
    }

    #[tokio::test]
    async fn http_retry_only_for_transient_statuses() {
        for status in [502, 503, 504] {
            let m = Sequence(Mutex::new(vec![
                Err(http(CallClass::Unavailable, status)),
                Ok(json!({"relevant": [1]}).to_string()),
            ]));
            let out = verdict(&m, "задача", &shown(2), deadline(20_000)).await;
            assert_eq!(out.verdict, Verdict::Selected, "HTTP {status}");
            assert_eq!((out.calls, out.retried), (2, true), "HTTP {status}");
            assert!(m.0.lock().unwrap().is_empty());
        }
        let m = Sequence(Mutex::new(vec![
            Err(http(CallClass::Unavailable, 502)),
            Err(http(CallClass::Unavailable, 503)),
            Err(http(CallClass::Unavailable, 504)),
            Ok(json!({"relevant": [1]}).to_string()),
        ]));
        let out = verdict(&m, "задача", &shown(2), deadline(30_000)).await;
        assert_eq!(out.verdict, Verdict::Selected);
        assert_eq!((out.calls, out.retried), (4, true));
        assert!(m.0.lock().unwrap().is_empty());
        for (err, expected) in [
            (
                http(CallClass::Unavailable, 500),
                Verdict::Failed(CallClass::Unavailable),
            ),
            (http(CallClass::Rate, 429), Verdict::Failed(CallClass::Rate)),
            (
                error(CallClass::Refused),
                Verdict::Failed(CallClass::Refused),
            ),
            (error(CallClass::Timeout), Verdict::TimedOut),
        ] {
            let m = Sequence(Mutex::new(vec![Err(err)]));
            let out = verdict(&m, "задача", &shown(2), deadline(20_000)).await;
            assert_eq!(out.verdict, expected);
            assert_eq!((out.calls, out.retried), (1, false));
            assert_eq!(m.0.lock().unwrap().len(), 0);
        }
    }

    #[tokio::test]
    async fn http_retry_respects_deadline_and_call_limit() {
        let m = Sequence(Mutex::new(vec![Err(http(CallClass::Unavailable, 502))]));
        let out = verdict(&m, "задача", &shown(2), deadline(5_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::Unavailable));
        assert_eq!((out.calls, out.retried), (1, false));

        let m = Sequence(Mutex::new(vec![
            Err(http(CallClass::Unavailable, 502)),
            Ok("не объект".to_string()),
        ]));
        let out = verdict(&m, "задача", &shown(2), deadline(20_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::BadJson));
        assert_eq!((out.calls, out.retried), (2, true));
        assert!(m.0.lock().unwrap().is_empty());

        let m = Sequence(Mutex::new(vec![
            Err(http(CallClass::Unavailable, 502)),
            Err(error(CallClass::Busy)),
        ]));
        let out = verdict(&m, "задача", &shown(2), deadline(20_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::Busy));
        assert_eq!((out.calls, out.retried), (1, true));

        let m = Sequence(Mutex::new(vec![
            Err(http(CallClass::Unavailable, 502)),
            Err(http(CallClass::Unavailable, 502)),
            Err(http(CallClass::Unavailable, 502)),
            Err(http(CallClass::Unavailable, 502)),
        ]));
        let out = verdict(&m, "задача", &shown(2), deadline(30_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::Unavailable));
        assert_eq!((out.calls, out.retried), (4, true));
    }

    fn shown(n: usize) -> Vec<(String, String)> {
        (1..=n)
            .map(|i| (format!("docs/{i}.md"), format!("Выдержка {i}.")))
            .collect()
    }

    fn deadline(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    /// Выбор: номера вне показанного — мимо; ничего — `none_selected`.
    #[tokio::test]
    async fn verdict_numbers() {
        let m = Scripted::new(&[json!({"relevant": [3, 9, 1]})], 1);
        let out = verdict(&m, "задача", &shown(3), deadline(5_000)).await;
        assert_eq!(
            out,
            Output {
                verdict: Verdict::Selected,
                chosen: vec![3, 1],
                calls: 1,
                retried: false,
            }
        );
        assert!(m.seen.lock().unwrap()[0].contains("[3] docs/3.md: Выдержка 3."));
        let m = Scripted::new(&[json!({"relevant": []})], 1);
        let out = verdict(&m, "задача", &shown(3), deadline(5_000)).await;
        assert_eq!(out.verdict, Verdict::NoneSelected);
        let out = verdict(&m, "задача", &[], deadline(5_000)).await;
        assert_eq!((out.verdict, out.calls), (Verdict::NotAsked, 0));
    }

    /// Не JSON — один повтор с текстом ошибки, второй сбой — `bad_json`.
    #[tokio::test]
    async fn bad_json_one_retry() {
        let m = Scripted::new(&[json!("не объект"), json!("снова")], 1);
        let out = verdict(&m, "задача", &shown(2), deadline(5_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::BadJson));
        let seen = m.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(
            seen[1].starts_with("Your reply is not a valid JSON object"),
            "{seen:?}"
        );
    }

    /// Медленная модель: срок жёсткий — `timed_out` к сроку; ошибка до срока — класс.
    #[tokio::test]
    async fn anytime_deadline() {
        let m = Scripted::new(&[json!({"relevant": [1]})], 2_000);
        let started = Instant::now();
        let out = verdict(&m, "задача", &shown(2), deadline(400)).await;
        assert_eq!(out.verdict, Verdict::TimedOut);
        assert!(started.elapsed() < Duration::from_millis(900));
        let m = Scripted::new(&[], 1);
        let out = verdict(&m, "задача", &shown(2), deadline(5_000)).await;
        assert_eq!(out.verdict, Verdict::Failed(CallClass::Unavailable));
        // M8.9 T11: срок ответа модели (класс `timeout`) — `timed_out` и до срока запуска
        assert_eq!(
            verdict_of(
                Fail::Call(CallError::new(CallClass::Timeout)),
                deadline(60_000)
            ),
            Verdict::TimedOut
        );
        // M8.10 §3.1: `busy` — не срок и у самого срока
        for ms in [60_000, 0] {
            assert_eq!(
                verdict_of(Fail::Call(CallError::new(CallClass::Busy)), deadline(ms)),
                Verdict::Failed(CallClass::Busy)
            );
        }
    }

    /// Слияние: сильные — первыми по счёту (уверенный первый среди них), добавленные моделью —
    /// за ними в её порядке; ничего или не ответила — сильные (страховка).
    #[test]
    fn merge_rules() {
        let sel = |chosen: Vec<usize>| Output {
            verdict: Verdict::Selected,
            chosen,
            calls: 1,
            retried: false,
        };
        assert_eq!(
            merge(&sel(vec![3, 2]), 5, true, &[0, 1]),
            (vec![0, 1, 2], false)
        );
        assert_eq!(
            merge(&sel(vec![3, 5, 9]), 5, false, &[0, 1]),
            (vec![0, 1, 2, 4], false)
        );
        assert_eq!(
            merge_v2(&sel(vec![3, 5, 9]), 5, false, &[0, 1]),
            (vec![0, 1, 2, 4], false)
        );
        assert_eq!(
            merge_v2(&sel(vec![9, 2]), 18, false, &[0]),
            (vec![0, 8, 1], false),
            "второй выбор модели не должен отбрасываться"
        );
        assert_eq!(
            merge_v2(&sel(vec![2, 3, 4]), 18, false, &[0]),
            (vec![0, 1, 2], false)
        );
        let none = Output {
            verdict: Verdict::NoneSelected,
            chosen: Vec::new(),
            calls: 1,
            retried: false,
        };
        assert_eq!(merge(&none, 5, true, &[0, 1]), (vec![0, 1], false));
        assert_eq!(merge(&none, 5, false, &[0, 1]), (vec![0, 1], true));
        let failed = Output {
            verdict: Verdict::TimedOut,
            chosen: Vec::new(),
            calls: 1,
            retried: false,
        };
        assert_eq!(merge(&failed, 5, true, &[0, 1, 2]), (vec![0, 1, 2], true));
    }
}
