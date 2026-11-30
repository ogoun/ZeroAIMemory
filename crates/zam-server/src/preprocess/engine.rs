//! Цикл препроцессинга (M8.4 §4 пп. 2–4): шаги модели со сроком, параллельные действия, выбор
//! единиц. Модель и действия — за типажами [`Model`] и [`Tools`] (на сервере — [`super::client`]
//! и [`super::tools`], в тестах — подставные): цикл детерминирован, решает модель только «что
//! искать» и «что выбрать».
//!
//! - **Вызов** — системное сообщение [`super::prompts::SYSTEM`] и контекст
//!   [`super::prompts::user_message`]; ответ — JSON ([`super::plan`]); не JSON — **один** повтор
//!   с текстом ошибки, второй сбой — выход из цикла (итог `model_error`, класс `bad_json`).
//! - **Шаг** — `keep`/`drop`, затем действия (≤ [`super::ACTIONS_MAX`]) параллельно до срока
//!   минус оценка последнего вызова; результаты — новые улики, дубли (тот же id) сливаются
//!   (прочитанный текст дописывается к найденной улике).
//! - **Выбор** — `facts` любого ответа (проверка: улика прочитана, номера единиц есть) завершает
//!   цикл. Последний вызов (`max_calls`, `done` без `facts`, шаг без действий или остаток срока
//!   меньше двух оценок вызова) — только выбор: перед ним читаются оставленные непрочитанные
//!   улики.
//! - **Срок** (anytime) — жёсткий: оценка вызова — по фактической скорости прошлых вызовов
//!   (мс на токен контекста, [`Timing`]); не успевает — что есть, итог `timeout`, если выбора нет.

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;
use zam_store::count_tokens;

use super::plan::{self, Action, Fact, Reply};
use super::prompts::{self, View};
use super::units::split;
use super::{ACTIONS_MAX, Evidence, Outcome};
use crate::works::model::{CallClass, CallError, ChatMessage};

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

/// Действия над памятью от имени запроса.
pub trait Tools: Sync {
    /// Действие модели; `target` — улика, на которую указала метка (`read`, `links`). Итог —
    /// новые улики (без меток) или прочитанный текст известной (тот же id).
    fn act(
        &self,
        a: Action,
        target: Option<Evidence>,
        task: String,
        until: Instant,
    ) -> impl Future<Output = Vec<Evidence>> + Send;
    /// Текст улик `evs` (чтение с фокусом `focus`); не прочиталось — без текста.
    fn fetch(
        &self,
        evs: Vec<Evidence>,
        focus: String,
        until: Instant,
    ) -> impl Future<Output = Vec<Evidence>> + Send;
    /// Отметка «уже выдано этой сессии» (`seen`).
    fn mark_seen(&self, evs: &mut [Evidence]) -> impl Future<Output = ()> + Send;
}

/// Вход цикла.
#[derive(Debug, Clone)]
pub struct Input {
    pub task: String,
    pub seed: Vec<Evidence>,
    pub roots: Vec<String>,
    /// Обращений к модели — не больше (последнее — выбор).
    pub max_calls: usize,
    pub deadline: Instant,
    /// Предел контекста вызова, токенов.
    pub context: usize,
}

/// Итог цикла.
#[derive(Debug, Clone)]
pub struct Output {
    /// `ok`, `timeout`, `model_error` или `empty`.
    pub outcome: Outcome,
    /// Класс ошибки модели (`model_error`).
    pub error: Option<CallClass>,
    /// Обращений к модели (шагов; повтор JSON — не шаг).
    pub calls: usize,
    pub evidence: Vec<Evidence>,
    /// Проверенный выбор модели по приоритету.
    pub facts: Vec<Fact>,
    pub note: Option<String>,
    pub keep: Vec<usize>,
    pub drop: HashSet<usize>,
}

/// Скорость модели по прошлым вызовам: мс на токен контекста (вместе с ответом).
#[derive(Debug, Clone, Default)]
pub struct Timing {
    ms: u64,
    tokens: usize,
}

impl Timing {
    pub fn record(&mut self, tokens: usize, ms: u64) {
        self.ms += ms;
        self.tokens += tokens.max(1);
    }

    /// Оценка вызова с контекстом `tokens`, мс: прошлая скорость с запасом 15 % и 200 мс; вызовов
    /// не было — 0 (неизвестно: первый вызов идёт).
    pub fn estimate(&self, tokens: usize) -> u64 {
        if self.tokens == 0 {
            return 0;
        }
        let per = self.ms as f64 / self.tokens as f64;
        (per * tokens as f64 * 1.15) as u64 + 200
    }
}

/// Неудача вызова с разбором.
enum Fail {
    Call(CallError),
    Json,
}

struct State {
    ev: Vec<Evidence>,
    keep: Vec<usize>,
    drop: HashSet<usize>,
    history: Vec<String>,
    next_label: usize,
}

impl State {
    /// Новые улики: тот же id — текст дописывается к известной, иначе — новая метка. Итог —
    /// индексы новых улик.
    fn merge(&mut self, found: Vec<Evidence>) -> Vec<usize> {
        let mut added = Vec::new();
        for mut e in found {
            if let Some(old) = self.ev.iter_mut().find(|x| x.id == e.id) {
                if e.text.is_some() && old.text.is_none() {
                    old.text = e.text;
                    if e.tokens > 0 {
                        old.tokens = e.tokens;
                    }
                    if old.loc.is_none() {
                        old.loc = e.loc;
                    }
                }
                continue;
            }
            e.label = self.next_label;
            self.next_label += 1;
            added.push(self.ev.len());
            self.ev.push(e);
        }
        added
    }

    fn by_label(&self, l: usize) -> Option<&Evidence> {
        self.ev.iter().find(|e| e.label == l)
    }

    fn view<'a>(&'a self, v: ViewArgs<'a>) -> View<'a> {
        View {
            task: v.task,
            roots: v.roots,
            evidence: &self.ev,
            keep: &self.keep,
            drop: &self.drop,
            history: &self.history,
            call: v.call,
            calls_max: v.calls_max,
            secs_left: v.secs_left,
            last: v.last,
            context: v.context,
        }
    }

    /// `facts` модели, у которых улика прочитана и номера единиц есть.
    fn valid_facts(&self, facts: &[Fact]) -> Vec<Fact> {
        facts
            .iter()
            .filter_map(|f| {
                let e = self.by_label(f.src)?;
                let text = e.text.as_deref()?;
                let n = split(text).len();
                let units: Vec<usize> = f.units.iter().copied().filter(|u| *u <= n).collect();
                (!units.is_empty()).then_some(Fact { src: f.src, units })
            })
            .collect()
    }

    /// Оставленные (по `keep`, без отброшенных) непрочитанные записи памяти.
    fn kept_unread(&self) -> Vec<Evidence> {
        self.keep
            .iter()
            .filter(|l| !self.drop.contains(l))
            .filter_map(|l| self.by_label(*l))
            .filter(|e| e.text.is_none() && e.is_memory())
            .take(ACTIONS_MAX)
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy)]
struct ViewArgs<'a> {
    task: &'a str,
    roots: &'a [String],
    call: usize,
    calls_max: usize,
    secs_left: u64,
    last: bool,
    context: usize,
}

fn tokens_of(msg: &str) -> usize {
    count_tokens(prompts::SYSTEM) + count_tokens(msg)
}

/// Вызов с разбором JSON и одним повтором (см. модуль).
async fn ask_json<M: Model>(
    m: &M,
    msg: String,
    deadline: Instant,
    timing: &mut Timing,
) -> Result<Reply, Fail> {
    let mut convo = vec![ChatMessage::system(prompts::SYSTEM), ChatMessage::user(msg)];
    for attempt in 0..2 {
        let tokens: usize = convo.iter().map(|c| count_tokens(&c.content)).sum();
        let a = m.ask(convo.clone(), deadline).await;
        timing.record(tokens, a.ms);
        let text = a.reply.map_err(Fail::Call)?;
        let parsed = crate::works::exec::extract_json(&text)
            .map_err(|f| f.message().to_string())
            .and_then(|v| plan::parse(&v));
        match parsed {
            Ok(r) => return Ok(r),
            Err(e) if attempt == 0 => {
                convo.push(ChatMessage::assistant(text));
                convo.push(ChatMessage::user(prompts::repair(&e)));
            }
            Err(_) => return Err(Fail::Json),
        }
    }
    Err(Fail::Json)
}

/// Краткая строка истории шага.
fn history_line(n: usize, r: &Reply) -> String {
    let acts: Vec<String> = r
        .actions
        .iter()
        .map(|a| match a {
            Action::Search { query, .. } => format!("search \"{query}\""),
            Action::Read { id, .. } => format!("read {id}"),
            Action::Symbol { name } => format!("symbol {name}"),
            Action::Links { id } => format!("links {id}"),
        })
        .collect();
    let h: String = r.hypothesis.chars().take(160).collect();
    format!("Step {n}: {h} → {}", acts.join(", "))
}

/// Цель действия по метке (`E3`); ссылка памяти — без улики.
fn action_target(s: &State, a: &Action) -> Option<Evidence> {
    let id = match a {
        Action::Read { id, .. } | Action::Links { id } => id,
        _ => return None,
    };
    let l = plan::label(&serde_json::Value::String(id.clone()))?;
    if id.contains(':') {
        return None;
    }
    s.by_label(l).cloned()
}

/// Цикл (см. модуль).
pub async fn run<M: Model, T: Tools>(m: &M, t: &T, input: Input) -> Output {
    let mut s = State {
        ev: Vec::new(),
        keep: Vec::new(),
        drop: HashSet::new(),
        history: Vec::new(),
        next_label: 1,
    };
    s.merge(input.seed.clone());
    t.mark_seen(&mut s.ev).await;
    let mut timing = Timing::default();
    let (mut calls, mut want_last) = (0usize, false);
    let (mut error, mut timed_out, mut bad_json) = (None, false, false);
    let mut facts: Vec<Fact> = Vec::new();
    let mut note = None;
    let max_calls = input.max_calls.max(1);
    while calls < max_calls {
        let now = Instant::now();
        if now >= input.deadline {
            timed_out = true;
            break;
        }
        let left = input.deadline - now;
        let args = |last: bool| ViewArgs {
            task: &input.task,
            roots: &input.roots,
            call: calls + 1,
            calls_max: max_calls,
            secs_left: left.as_secs(),
            last,
            context: input.context,
        };
        let mut last = want_last || calls + 1 >= max_calls;
        if !last {
            let est = timing.estimate(tokens_of(&prompts::user_message(&s.view(args(false)))));
            // шаг и ещё последний вызов не успеют — этот вызов последний
            if Duration::from_millis(est.saturating_mul(2)) > left {
                last = true;
            }
        }
        if last {
            // последний вызов — выбор: оставленные непрочитанные читаются заранее
            let unread = s.kept_unread();
            if !unread.is_empty() {
                let est = timing.estimate(input.context);
                let until = input.deadline - Duration::from_millis(est).min(left);
                let got = t.fetch(unread, input.task.clone(), until).await;
                let mut added = s.merge(got);
                let mut fresh: Vec<Evidence> = added.iter().map(|i| s.ev[*i].clone()).collect();
                t.mark_seen(&mut fresh).await;
                for (i, e) in added.drain(..).zip(fresh) {
                    s.ev[i] = e;
                }
            }
        }
        let left = input.deadline.saturating_duration_since(Instant::now());
        let msg = prompts::user_message(&s.view(ViewArgs {
            secs_left: left.as_secs(),
            ..args(last)
        }));
        let est = timing.estimate(tokens_of(&msg));
        if calls > 0 && Duration::from_millis(est) > left {
            timed_out = true;
            break;
        }
        calls += 1;
        let r = match ask_json(m, msg, input.deadline, &mut timing).await {
            Ok(r) => r,
            Err(Fail::Json) => {
                bad_json = true;
                break;
            }
            Err(Fail::Call(e)) => {
                // ошибка у срока — это срок, а не модель
                if Instant::now() + Duration::from_millis(50) >= input.deadline
                    || e.class == CallClass::Aborted
                {
                    timed_out = true;
                } else {
                    error = Some(e.class);
                }
                break;
            }
        };
        for l in &r.keep {
            if s.by_label(*l).is_some() && !s.keep.contains(l) {
                s.keep.push(*l);
            }
        }
        for l in &r.drop {
            if s.by_label(*l).is_some() {
                s.drop.insert(*l);
                s.keep.retain(|k| k != l);
            }
        }
        s.history.push(history_line(calls, &r));
        let valid = s.valid_facts(&r.facts);
        if !valid.is_empty() {
            facts = valid;
            note = r.note;
            break;
        }
        if last {
            break;
        }
        let has_text =
            s.ev.iter()
                .any(|e| e.text.is_some() && !s.drop.contains(&e.label));
        if r.done {
            // «готово» без выбора: выбирать есть из чего — последний вызов, иначе пусто
            if s.keep.is_empty() && !has_text {
                break;
            }
            want_last = true;
            continue;
        }
        if r.actions.is_empty() {
            want_last = true;
            continue;
        }
        // действия — параллельно до срока минус оценка последнего вызова
        let est = timing.estimate(input.context);
        let until = input
            .deadline
            .checked_sub(Duration::from_millis(est))
            .unwrap_or_else(Instant::now);
        // у каждого действия свой срок: успевшие результаты не теряются из-за опоздавшего
        let futs = r.actions.iter().take(ACTIONS_MAX).map(|a| {
            let act = t.act(a.clone(), action_target(&s, a), input.task.clone(), until);
            async move {
                tokio::time::timeout_at(until, act)
                    .await
                    .unwrap_or_default()
            }
        });
        let results = futures_util::future::join_all(futs).await;
        let found: Vec<Evidence> = results.into_iter().flatten().collect();
        let added = s.merge(found);
        let mut fresh: Vec<Evidence> = added.iter().map(|i| s.ev[*i].clone()).collect();
        t.mark_seen(&mut fresh).await;
        for (i, e) in added.into_iter().zip(fresh) {
            s.ev[i] = e;
        }
    }
    let outcome = if !facts.is_empty() {
        Outcome::Ok
    } else if error.is_some() {
        Outcome::ModelError
    } else if bad_json {
        error = Some(CallClass::BadJson);
        Outcome::ModelError
    } else if timed_out {
        Outcome::Timeout
    } else {
        Outcome::Empty
    };
    Output {
        outcome,
        error,
        calls,
        evidence: s.ev,
        facts,
        note,
        keep: s.keep,
        drop: s.drop,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::preprocess::Origin;

    /// Подставная модель: ответы по очереди с задержкой.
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

    /// Подставные действия: поиск находит улику «правило», чтение — её текст.
    struct Fake;

    const RULE: &str = "Сборку вести в target/m84. Кэш чистить раз в сутки.";

    impl Tools for Fake {
        async fn act(
            &self,
            a: Action,
            target: Option<Evidence>,
            _task: String,
            _until: Instant,
        ) -> Vec<Evidence> {
            match a {
                Action::Search { .. } => {
                    let mut e = Evidence::new("n:RULE", "note", "rules/build.md › Сборка");
                    e.snippet = "Сборку вести…".into();
                    vec![e]
                }
                Action::Read { .. } => target
                    .map(|mut e| {
                        e.text = Some(RULE.into());
                        e.origin = Origin::Read;
                        vec![e]
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        }

        async fn fetch(
            &self,
            evs: Vec<Evidence>,
            _focus: String,
            _until: Instant,
        ) -> Vec<Evidence> {
            evs.into_iter()
                .map(|mut e| {
                    e.text = Some(RULE.into());
                    e
                })
                .collect()
        }

        async fn mark_seen(&self, _evs: &mut [Evidence]) {}
    }

    fn input(max_calls: usize, budget_ms: u64) -> Input {
        Input {
            task: "где вести сборку".into(),
            seed: Vec::new(),
            roots: Vec::new(),
            max_calls,
            deadline: Instant::now() + Duration::from_millis(budget_ms),
            context: crate::preprocess::CONTEXT_TOKENS,
        }
    }

    /// Три шага: поиск → чтение → выбор; выбор проверен (номера единиц прочитанной улики).
    #[tokio::test]
    async fn three_steps_to_facts() {
        let m = Scripted::new(
            &[
                json!({"hypothesis": "в правилах", "actions": [{"search": {"query": "сборка"}}],
                       "keep": [], "drop": [], "done": false, "facts": [], "note": ""}),
                json!({"hypothesis": "правило E1", "actions": [{"read": {"id": "E1"}}],
                       "keep": ["E1"], "drop": [], "done": false, "facts": [], "note": ""}),
                json!({"hypothesis": "", "actions": [], "keep": ["E1"], "drop": [], "done": true,
                       "facts": [{"src": "E1", "units": [1, 9]}], "note": "Правило сборки."}),
            ],
            5,
        );
        let out = run(&m, &Fake, input(3, 10_000)).await;
        assert_eq!(out.outcome, Outcome::Ok, "{out:?}");
        assert_eq!(out.calls, 3);
        assert_eq!(
            out.facts,
            vec![Fact {
                src: 1,
                units: vec![1]
            }]
        );
        assert_eq!(out.note.as_deref(), Some("Правило сборки."));
        let seen = m.seen.lock().unwrap().clone();
        assert!(
            seen[2].contains(" [1] Сборку вести в target/m84."),
            "{}",
            seen[2]
        );
        assert!(seen[2].contains("LAST CALL"), "{}", seen[2]);
    }

    /// Не JSON — один повтор с текстом ошибки, второй сбой — `model_error` (`bad_json`).
    #[tokio::test]
    async fn bad_json_one_retry() {
        let m = Scripted::new(&[json!("не объект"), json!("снова")], 1);
        let out = run(&m, &Fake, input(3, 5_000)).await;
        assert_eq!(out.outcome, Outcome::ModelError);
        assert_eq!(out.error, Some(CallClass::BadJson));
        let seen = m.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(
            seen[1].starts_with("Your reply is not a valid JSON object"),
            "{seen:?}"
        );
    }

    /// Медленная модель: срок жёсткий — цикл кончается к сроку, итог `timeout`.
    #[tokio::test]
    async fn anytime_deadline() {
        let step = json!({"hypothesis": "", "actions": [{"search": {"query": "x"}}], "keep": [],
                          "drop": [], "done": false, "facts": [], "note": ""});
        let m = Scripted::new(&[step.clone(), step.clone(), step], 400);
        let started = Instant::now();
        let out = run(&m, &Fake, input(6, 700)).await;
        let took = started.elapsed();
        assert_eq!(out.outcome, Outcome::Timeout, "{out:?}");
        assert!(took < Duration::from_millis(1100), "{took:?}");
        assert!(out.calls >= 1 && out.calls <= 2, "{out:?}");
    }

    /// Ошибка модели — `model_error` с классом; «готово» без выбора и без улик — пусто.
    #[tokio::test]
    async fn error_and_empty() {
        let m = Scripted::new(&[], 1);
        let out = run(&m, &Fake, input(3, 5_000)).await;
        assert_eq!(
            (out.outcome, out.error),
            (Outcome::ModelError, Some(CallClass::Unavailable))
        );
        let m = Scripted::new(
            &[
                json!({"hypothesis": "", "actions": [], "keep": [], "drop": [], "done": true,
                     "facts": [], "note": ""}),
            ],
            1,
        );
        let out = run(&m, &Fake, input(3, 5_000)).await;
        assert_eq!((out.outcome, out.calls), (Outcome::Empty, 1));
    }

    /// Оценка вызова — по фактической скорости.
    #[test]
    fn timing_estimate() {
        let mut t = Timing::default();
        assert_eq!(t.estimate(3000), 0);
        t.record(1000, 2000);
        assert_eq!(t.estimate(1000), 2500);
    }
}
