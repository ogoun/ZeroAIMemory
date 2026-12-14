//! Поток разбора шагов посредника (M9.1 §7.5, §8.1, §10.1): запрос и копия ответа после
//! передачи агенту — задание [`Job`] в очередь; отдельный поток распаковывает и разбирает тело
//! запроса, выделяет новое в истории, собирает [`Step`] и ведёт состояние сессии на диске.
//! Передача агенту разбора не ждёт: задание ставится в очередь без ожидания, уже после ответа.
//!
//! - **Шаг — только запрос к модели** ([`is_model_call`]) **[решение исполнителя M9.1]**: `POST`
//!   на `…/messages` (Claude Code), `…/responses` (Codex), `…/chat/completions` (Kimi Code).
//!   Прочие пути (`count_tokens`, `/models`, `HEAD /api/hello`) передаются без шага: их история
//!   съела бы дельту настоящего запроса.
//! - **Очередь** — до [`QUEUE_JOBS`] (64) заданий и не больше [`QUEUE_BYTES`] (256 МиБ) тел в
//!   сумме **[решение контроллера M9.1]**: тело Codex — десятки МиБ, 64 таких — гигабайты. Задание
//!   сверх любого предела отбрасывается (общий счётчик переполнения, строка в журнал без
//!   содержимого); передача агенту ни при каком переполнении не ждёт.
//! - **Тело запроса** распаковывается ([`super::decode`]) не больше чем в [`BODY_PLAIN_MAX`]
//!   (256 МиБ, Review Focus 3): сверх, повреждено, не JSON — шаг `partial` без содержимого и без
//!   изменения ветки истории.
//! - **Ветка и дельта** ([`super::history`]) — только у запросов с содержимым
//!   ([`super::step::is_content`]): служебный запрос и сжатие несут не историю сессии, и их
//!   история сдвинула бы префикс (i:01M98S1Z6REG3B1Z7P7HMCDVC2) **[решение исполнителя M9.1]**.
//! - **Сессия** — `hex16` от агента и id сессии ([`super::paths::hex16`]); состояние
//!   ([`SessionState`]) читается и пишется на каждый шаг. Запрос без id сессии — шаг без
//!   содержимого из временного состояния, `session_hex` пустой (получатель запишет только расход)
//!   **[решение исполнителя M9.1]**.
//! - **Режим проекта** ([`super::settings`], M9.1 §6.2) выбирает перехват на границе хода и
//!   передаёт в задании вместе с общим состоянием сессии. Поток разбора не ходит в сеть и не
//!   выбирает режим повторно: эпоха сформированного контекста остаётся неизменной.
//! - **Передача** (решение контроллера M9.1, §9.5): приём закрыт (`closed`, его ставит
//!   [`super::listen`]) — задания из очереди разбираются, но состояние сессий на диск не пишется:
//!   его ведёт новый `serve`.
//! - Сбой разбора одного задания (паника) не останавливает поток: строка в журнал, дальше.
//! - Получатель итогов — [`super::record::sink`]: строка формы шага ([`step_line`]: номер,
//!   класс, статус, признаки, без текстов) в `proxy.log` и запись шага или расхода на сервер.
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use zam_core::proxy::{ProxyMode, Step};

use super::classify::{ReqInfo, classify_body};
use super::decode;
use super::history::{Delta, branch_key, delta, history_items};
use super::http::header;
use super::log::log;
use super::paths::{ProxyPaths, hex16};

use super::state::SessionState;
use super::step::{build_step, is_content, normalized_args};
use super::tap::TapResult;
use crate::cmd::hook::Agent;

/// Наибольшее число заданий в очереди.
pub const QUEUE_JOBS: usize = 64;
/// Наибольший суммарный объём тел заданий в очереди, байт **[решение контроллера M9.1]**.
pub const QUEUE_BYTES: usize = 256 * 1024 * 1024;
/// Предел распакованного тела запроса для разбора, байт (Review Focus 3).
pub const BODY_PLAIN_MAX: usize = 256 * 1024 * 1024;
/// Заголовки запроса, которые нужны разбору ([`job_headers`]).
const JOB_HEADERS: [&str; 2] = ["content-encoding", "x-msh-client-metadata"];

/// Задание разбора: запрос агента и итог разбора копии ответа.
pub struct Job {
    pub agent: Agent,
    /// Заголовки запроса, нужные разбору ([`job_headers`]).
    pub head_headers: Vec<(String, Vec<u8>)>,
    /// Тело запроса как пришло (может быть сжато).
    pub body: Vec<u8>,
    /// Сведения по заголовкам ([`super::classify::classify_headers`]); тело дополнит поток.
    pub info: ReqInfo,
    pub tap: TapResult,
    /// Время начала запроса, RFC 3339 UTC.
    pub started_at: String,
    /// Длительность передачи, мс.
    pub ms: u64,
    /// То же состояние, которым пользовалась пересборка запроса.
    pub state: Option<Arc<Mutex<SessionState>>>,
    /// Корень решения из регистрации для относительных путей файловых вызовов.
    pub root: Option<String>,
    /// Режим, выбранный до передачи на границе хода.
    pub mode: ProxyMode,
    /// Счётчик локального сжатия уже зарезервирован перехватом.
    pub compaction_reserved: bool,
}

/// Итог разбора задания (получатель — [`super::record::sink`]).
#[derive(Debug, Clone)]
pub struct PipelineOut {
    /// `hex16` сессии; нет id сессии — пусто.
    pub session_hex: String,
    /// Сведения о запросе после разбора тела.
    pub info: ReqInfo,
    pub step: Step,
}

/// Запрос `method` на путь `rest` (после префикса агента, с запросом `?…`) агента `agent` —
/// запрос к модели (модуль).
/// Codex 0.171+ сжимает через `POST /responses` (`CompactionTrigger`); V1 `…/compact` — без шага.
pub fn is_model_call(agent: Agent, method: &str, rest: &str) -> bool {
    let path = rest.split(['?', '#']).next().unwrap_or("");
    method == "POST"
        && match agent {
            Agent::Claude => path.ends_with("/messages"),
            Agent::Codex => path.ends_with("/responses"),
            Agent::Kimi => path.ends_with("/chat/completions"),
        }
}

/// Заголовки запроса для задания: только нужные разбору (`Content-Encoding`, метаданные Kimi
/// Code) **[решение исполнителя M9.1]** — заголовки авторизации не лежат в очереди.
pub fn job_headers(headers: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    headers
        .iter()
        .filter(|(k, _)| JOB_HEADERS.iter().any(|n| k.eq_ignore_ascii_case(n)))
        .cloned()
        .collect()
}

/// Очередь заданий потока разбора (модуль): пределы числа заданий и объёма тел.
pub struct PipelineTx {
    tx: SyncSender<Job>,
    /// Байт тел в очереди: прибавляет [`PipelineTx::send`], убавляет поток при приёме задания.
    queued: Arc<AtomicUsize>,
    bytes_max: usize,
    /// Отброшенные задания (переполнение по числу или объёму, поток не работает).
    dropped: AtomicU64,
    paths: ProxyPaths,
}

impl PipelineTx {
    /// Поставить задание в очередь без ожидания; сверх пределов — отбросить со строкой в журнал
    /// (без содержимого). `true` — задание в очереди.
    pub fn send(&self, job: Job) -> bool {
        let n = job.body.len();
        let before = self.queued.fetch_add(n, Ordering::SeqCst);
        let why = if before.saturating_add(n) > self.bytes_max {
            format!("тела в очереди больше {} МиБ", self.bytes_max >> 20)
        } else {
            match self.tx.try_send(job) {
                Ok(()) => return true,
                Err(TrySendError::Full(_)) => "в очереди 64 задания".to_string(),
                Err(TrySendError::Disconnected(_)) => "поток разбора остановлен".to_string(),
            }
        };
        self.queued.fetch_sub(n, Ordering::SeqCst);
        let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        log(
            &self.paths,
            &format!("задание разбора отброшено ({why}): тело {n} Б, всего отброшено {total}"),
        );
        false
    }
}

/// Запустить поток разбора (модуль): итоги — получателю `sink`; `closed` — приём закрыт
/// (состояние сессий больше не пишется). Поток завершается, когда очередь закрыта (все
/// [`PipelineTx`] удалены) и разобрана.
pub fn spawn_pipeline(
    paths: ProxyPaths,
    mut sink: Box<dyn FnMut(PipelineOut) + Send>,
    closed: Arc<AtomicBool>,
) -> PipelineTx {
    let (tx, rx) = sync_channel(QUEUE_JOBS);
    let queued = Arc::new(AtomicUsize::new(0));
    let q = Arc::clone(&queued);
    let p = paths.clone();
    let spawned = std::thread::Builder::new()
        .name("zam-proxy-pipeline".into())
        .spawn(move || run(&p, &rx, &q, &mut *sink, &closed));
    if let Err(e) = spawned {
        // очередь без потока: задания отбрасываются в `send` со строкой в журнал
        log(&paths, &format!("поток разбора не запущен: {e}"));
    }
    PipelineTx {
        tx,
        queued,
        bytes_max: QUEUE_BYTES,
        dropped: AtomicU64::new(0),
        paths,
    }
}

/// Поток разбора: задания по порядку до закрытия очереди.
fn run(
    paths: &ProxyPaths,
    rx: &Receiver<Job>,
    queued: &AtomicUsize,
    sink: &mut dyn FnMut(PipelineOut),
    closed: &AtomicBool,
) {
    for job in rx {
        queued.fetch_sub(job.body.len(), Ordering::SeqCst);
        let keep = !closed.load(Ordering::SeqCst);
        let done =
            std::panic::catch_unwind(AssertUnwindSafe(|| process(paths, job, &mut *sink, keep)));
        if done.is_err() {
            log(paths, "разбор шага упал: шаг пропущен");
        }
    }
}

/// Тело запроса как JSON: распаковка до [`BODY_PLAIN_MAX`]; не вышло — `None`.
fn parse_body(headers: &[(String, Vec<u8>)], body: &[u8]) -> Option<Value> {
    let plain = decode::decode(header(headers, "content-encoding"), body, BODY_PLAIN_MAX).ok()?;
    serde_json::from_slice(&plain).ok()
}

/// Шаг запроса `info` с телом `body` (JSON; `None` — без дельты) и разбором ответа `tap` в
/// режиме `mode` (его выбирает перехват до вызова); ветка истории сохраняется в `st` (модуль).
#[allow(clippy::too_many_arguments)]
fn advance(
    st: &mut SessionState,
    info: &ReqInfo,
    body: Option<&Value>,
    tap: &TapResult,
    started_at: &str,
    ms: u64,
    root: Option<&str>,
    mode: ProxyMode,
    compaction_reserved: bool,
) -> Step {
    let d = match body {
        Some(v) if is_content(info) => {
            let items = history_items(info.agent, v);
            let key = branch_key(info.sub_id.as_deref(), &items);
            let d = delta(st.branches.get(&key), &items);
            st.branches.insert(key, d.next.clone());
            d
        }
        _ => Delta::default(),
    };
    let normalized = root.map(|root| {
        let mut tap = tap.clone();
        for call in &mut tap.calls {
            call.args = normalized_args(info.agent, &call.name, &call.args, Some(root));
        }
        tap
    });
    let tap = normalized.as_ref().unwrap_or(tap);
    build_step(info, &d, tap, st, mode, started_at, ms, compaction_reserved)
}

/// Разбор задания (модуль): тело, сведения, общее состояние сессии и выбранный перехватом режим;
/// шаг — получателю; `save` — записать состояние сессии на диск.
fn process(paths: &ProxyPaths, job: Job, sink: &mut dyn FnMut(PipelineOut), save: bool) {
    let Job {
        agent,
        head_headers,
        body,
        mut info,
        tap,
        started_at,
        ms,
        state,
        root,
        mode,
        compaction_reserved,
    } = job;
    let json = parse_body(&head_headers, &body);
    drop(body);
    classify_body(
        &mut info,
        &head_headers,
        json.as_ref().unwrap_or(&Value::Null),
    );
    let session_hex = info.session_id.as_deref().map(|s| hex16(agent.name(), s));
    let mut owned;
    let mut shared;
    let st = match &state {
        Some(state) => {
            shared = state.lock().unwrap_or_else(PoisonError::into_inner);
            &mut *shared
        }
        None => {
            owned = session_hex
                .as_deref()
                .map(|hex| SessionState::load(paths, hex))
                .unwrap_or_default();
            &mut owned
        }
    };
    let body = json.as_ref().filter(|_| session_hex.is_some());
    let mut step = advance(
        st,
        &info,
        body,
        &tap,
        &started_at,
        ms,
        root.as_deref(),
        mode,
        compaction_reserved,
    );
    step.partial |= json.is_none();
    step.step_id = Some(zam_core::token::random_hex(16));
    drop(json);
    // [решение контроллера M9.1] приём закрыт — состояние сессии ведёт новый `serve`
    if let Some(h) = session_hex.as_ref().filter(|_| save)
        && let Err(e) = st.save(paths, h)
    {
        log(
            paths,
            &format!("состояние сессии {h} не записано: {}", e.kind()),
        );
    }
    sink(PipelineOut {
        session_hex: session_hex.unwrap_or_default(),
        info,
        step,
    });
}

/// Строка формы шага для журнала: без текстов запроса и ответа.
pub fn step_line(out: &PipelineOut) -> String {
    let s = &out.step;
    let session = if out.session_hex.is_empty() {
        "без сессии"
    } else {
        out.session_hex.as_str()
    };
    let mut line = format!(
        "шаг {} {session}: №{}, класс {}, статус {}",
        s.agent,
        s.seq,
        s.class.as_str(),
        s.status
    );
    for (on, mark) in [
        (out.info.compaction, "сжатие"),
        (s.partial, "partial"),
        (s.history_reset, "history_reset"),
        (s.prompt.is_some(), "запрос"),
        (s.answer.is_some(), "ответ"),
    ] {
        if on {
            line.push_str(", ");
            line.push_str(mark);
        }
    }
    if !s.calls.is_empty() {
        line.push_str(&format!(", вызовов {}", s.calls.len()));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::proxy::classify::classify_headers;
    use crate::cmd::proxy::tap::ToolCallOut;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use zam_core::proxy::{Quota, RequestClass, Usage};

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Ответ 200 с текстом `text` и вызовами `calls`.
    fn reply(text: Option<&str>, calls: &[(&str, &str, &str)]) -> TapResult {
        TapResult {
            text: text.map(str::to_string),
            calls: calls
                .iter()
                .map(|(id, name, args)| ToolCallOut {
                    id: id.to_string(),
                    name: name.to_string(),
                    args: args.to_string(),
                })
                .collect(),
            usage: Usage {
                output: 1,
                ..Usage::default()
            },
            quota: Quota::new(),
            stop: None,
            partial: false,
            status: 200,
        }
    }

    /// Сведения запроса агента `agent` по заголовкам `headers` и телу `body`.
    fn req(agent: Agent, headers: &[(&str, String)], body: &Value) -> ReqInfo {
        let h: Vec<(String, Vec<u8>)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone().into_bytes()))
            .collect();
        let mut info = classify_headers(agent, &h);
        classify_body(&mut info, &h, body);
        info
    }

    /// Заголовок метаданных хода Codex сессии `sess`, хода `turn`.
    fn codex_meta(sess: &str, turn: &str) -> Vec<(&'static str, String)> {
        let meta = json!({"session_id": sess, "turn_id": turn});
        vec![("x-codex-turn-metadata", meta.to_string())]
    }

    /// §7.5, §8.1: шаг 1 — запрос пользователя и вызов `call_1` в ответе (итога нет), шаг 2 — тот
    /// же запрос с `function_call` и `function_call_output call_1` → в шаге 2 один вызов с именем,
    /// аргументами и результатом, нового запроса нет, итог есть; ожидающих вызовов не осталось.
    #[test]
    fn results_joined_by_id() {
        let mut st = SessionState::default();
        let user = json!({"type": "message", "role": "user",
                          "content": [{"type": "input_text", "text": "покажи файлы"}]});
        let body1 = json!({"model": "gpt-x", "input": [user]});
        let h = codex_meta("sess-fx-1", "turn-fx-1");
        let info1 = req(Agent::Codex, &h, &body1);
        let tap1 = reply(
            Some("Смотрю."),
            &[("call_1", "shell", r#"{"command":["ls"]}"#)],
        );
        let s1 = advance(
            &mut st,
            &info1,
            Some(&body1),
            &tap1,
            "2026-12-07T10:00:00Z",
            5,
            None,
            ProxyMode::Normal,
            false,
        );
        assert_eq!(s1.seq, 1);
        assert_eq!(s1.prompt.as_deref(), Some("покажи файлы"));
        assert!(s1.calls.is_empty());
        assert_eq!(s1.answer, None, "реплика перед вызовом — вводная");
        assert_eq!(st.pending.len(), 1);
        let body2 = json!({"model": "gpt-x", "input": [
            user,
            {"type": "function_call", "call_id": "call_1", "name": "shell",
             "arguments": "{\"command\":[\"ls\"]}"},
            {"type": "function_call_output", "call_id": "call_1", "output": "a.rs\nb.rs"}
        ]});
        let info2 = req(Agent::Codex, &h, &body2);
        let tap2 = reply(Some("Два файла."), &[]);
        let s2 = advance(
            &mut st,
            &info2,
            Some(&body2),
            &tap2,
            "2026-12-07T10:00:01Z",
            7,
            None,
            ProxyMode::Normal,
            false,
        );
        assert_eq!(s2.seq, 2);
        assert_eq!(s2.prompt, None);
        assert!(!s2.history_reset);
        assert_eq!(s2.calls.len(), 1);
        let c = &s2.calls[0];
        assert_eq!(c.name, "shell");
        assert_eq!(c.args, r#"{"command":"ls"}"#, "команда оболочки — строкой");
        assert_eq!(c.result_head, "a.rs\nb.rs");
        assert_eq!(c.result_len, 9);
        assert!(!c.is_error);
        assert_eq!(s2.answer.as_deref(), Some("Два файла."));
        assert!(st.pending.is_empty());
        assert_eq!(st.branches["main"].count, 3);
    }

    /// Решение контроллера M9.1 (раунд исправлений 1, §8.1 «без своих вставок агента»): вставки
    /// Codex с ролью `user` — правила `AGENTS.md`, `<environment_context>`, `<user_instructions>`,
    /// `<turn_aborted>`, `<subagent_notification>`, сводка сжатия — не запрос: сообщение из одних
    /// вставок — [`Item::Other`], смешанное — текст без вставок; `prompt` шага — слова человека,
    /// хотя вставки идут и после них.
    #[test]
    fn codex_inserts_not_prompt() {
        use crate::cmd::proxy::history::{Item, history_items};
        let user = |parts: &[&str]| {
            let content: Vec<Value> = parts
                .iter()
                .map(|t| json!({"type": "input_text", "text": t}))
                .collect();
            json!({"type": "message", "role": "user", "content": content})
        };
        let agents = "# AGENTS.md instructions for /srv/app\n\n<INSTRUCTIONS>\nПиши тесты.\n\
                      </INSTRUCTIONS>";
        let env = "<environment_context>\n  <cwd>/srv/app</cwd>\n</environment_context>";
        let summary = "Another language model started to solve this problem and produced a \
                       summary of its thinking process.\nСводка: модуль A готов.";
        let note = r#"<subagent_notification>{"agent_id":"a"}</subagent_notification>"#;
        let body = json!({"model": "gpt-x", "input": [
            user(&[agents, env]),
            user(&["<user_instructions>\nправила\n</user_instructions>"]),
            user(&[summary]),
            user(&[env, "исправь тест в модуле B"]),
            user(&["<turn_aborted>\nход прерван\n</turn_aborted>"]),
            user(&[note]),
        ]});
        let items: Vec<Item> = history_items(Agent::Codex, &body)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            items,
            vec![
                Item::Other,
                Item::Other,
                Item::Other,
                Item::User("исправь тест в модуле B".to_string()),
                Item::Other,
                Item::Other,
            ]
        );
        let mut st = SessionState::default();
        let h = codex_meta("sess-fx-1", "turn-fx-1");
        let s = advance(
            &mut st,
            &req(Agent::Codex, &h, &body),
            Some(&body),
            &reply(Some("Готово."), &[]),
            "2026-12-07T10:00:00Z",
            3,
            None,
            ProxyMode::Normal,
            false,
        );
        assert_eq!(s.prompt.as_deref(), Some("исправь тест в модуле B"));
    }

    /// Решение контроллера M9.1 (раунд исправлений 1): клиент переписал начало истории (как
    /// очистка старых результатов Claude Code) в том же запросе, где пришёл результат `call_1` —
    /// сброс истории, но в шаге 2 один полный вызов `call_1`; давний результат `call_0` (его
    /// вызова нет среди ожидающих) вызова не даёт; `prompt` — последний запрос пользователя.
    #[test]
    fn reset_keeps_pending_results() {
        let mut st = SessionState::default();
        let user = |t: &str| {
            json!({"type": "message", "role": "user",
                   "content": [{"type": "input_text", "text": t}]})
        };
        let call = |id: &str| {
            json!({"type": "function_call", "call_id": id, "name": "shell",
                   "arguments": "{\"command\":[\"ls\"]}"})
        };
        let out =
            |id: &str, o: &str| json!({"type": "function_call_output", "call_id": id, "output": o});
        let body1 = json!({"model": "gpt-x", "input": [
            user("задача"), call("call_0"), out("call_0", "старый вывод"), user("покажи файлы")
        ]});
        let h = codex_meta("sess-fx-1", "turn-fx-1");
        let tap1 = reply(None, &[("call_1", "shell", r#"{"command":["ls"]}"#)]);
        let s1 = advance(
            &mut st,
            &req(Agent::Codex, &h, &body1),
            Some(&body1),
            &tap1,
            "2026-12-07T10:00:00Z",
            5,
            None,
            ProxyMode::Normal,
            false,
        );
        assert!(s1.calls.is_empty(), "результата call_0 никто не ждал");
        assert_eq!(st.pending.len(), 1);
        let body2 = json!({"model": "gpt-x", "input": [
            user("задача"), call("call_0"), out("call_0", "[очищено]"), user("покажи файлы"),
            call("call_1"), out("call_1", "a.rs\nb.rs")
        ]});
        let s2 = advance(
            &mut st,
            &req(Agent::Codex, &h, &body2),
            Some(&body2),
            &reply(Some("Два файла."), &[]),
            "2026-12-07T10:00:01Z",
            7,
            None,
            ProxyMode::Normal,
            false,
        );
        assert!(s2.history_reset);
        assert_eq!(s2.calls.len(), 1, "{:?}", s2.calls);
        assert_eq!(s2.calls[0].name, "shell");
        assert_eq!(s2.calls[0].result_head, "a.rs\nb.rs");
        assert_eq!(s2.prompt.as_deref(), Some("покажи файлы"));
        assert_eq!(s2.answer.as_deref(), Some("Два файла."));
        assert!(st.pending.is_empty());
        assert_eq!(st.branches["main"].count, 6);
    }

    /// Решение контроллера M9.1 (i:01M98S1Z6REG3B1Z7P7HMCDVC2): два параллельных субагента Kimi
    /// Code с одной ролью и общим `prompt_cache_key` чередуются — ветки разные, сбросов истории
    /// нет, каждому шагу — свой результат; `turn_start` субагента ход главной ветки не меняет.
    #[test]
    fn kimi_parallel_subagents_no_reset() {
        let mut st = SessionState::default();
        let meta = |role: &str, step: &str| {
            let m = json!({"agent_role": role, "step_reason": step,
                           "user_input_id": "input-fx-1"});
            vec![("x-msh-client-metadata", m.to_string())]
        };
        let body = |task: &str, call: Option<&str>| {
            let mut m = vec![
                json!({"role": "system", "content": "ты субагент"}),
                json!({"role": "user", "content": task}),
            ];
            if let Some(id) = call {
                m.push(json!({"role": "assistant", "content": "",
                              "tool_calls": [{"id": id, "type": "function",
                                              "function": {"name": "Read", "arguments": "{}"}}]}));
                m.push(json!({"role": "tool", "tool_call_id": id, "content": "текст"}));
            }
            json!({"model": "kimi-x", "prompt_cache_key": "sess-kimi-fx-1", "messages": m})
        };
        let main = body("главный вопрос", None);
        let i = req(Agent::Kimi, &meta("main", "turn_start"), &main);
        advance(
            &mut st,
            &i,
            Some(&main),
            &reply(None, &[]),
            "t",
            1,
            None,
            ProxyMode::Normal,
            false,
        );
        assert_eq!(st.turn_key.as_deref(), Some("input-fx-1"));
        let mut steps = Vec::new();
        for (task, call, step_reason) in [
            ("задание A", None, "turn_start"),
            ("задание B", None, "turn_start"),
            ("задание A", Some("call_a"), "tool_results"),
            ("задание B", Some("call_b"), "tool_results"),
        ] {
            let b = body(task, call);
            let i = req(Agent::Kimi, &meta("subagent", step_reason), &b);
            assert_eq!(i.class, RequestClass::Subagent);
            let id = if task.ends_with('A') {
                "call_a"
            } else {
                "call_b"
            };
            let calls = if call.is_none() {
                vec![(id, "Read", "{}")]
            } else {
                Vec::new()
            };
            steps.push(advance(
                &mut st,
                &i,
                Some(&b),
                &reply(None, &calls),
                "t",
                1,
                None,
                ProxyMode::Normal,
                false,
            ));
        }
        assert!(steps.iter().all(|s| !s.history_reset), "{steps:?}");
        assert_eq!(steps[0].prompt.as_deref(), Some("задание A"));
        assert_eq!(steps[1].prompt.as_deref(), Some("задание B"));
        assert_eq!(steps[2].calls.len(), 1);
        assert_eq!(steps[3].calls.len(), 1);
        assert_eq!(st.branches.len(), 3, "{:?}", st.branches.keys());
        assert_eq!(st.compactions_in_turn, 0);
        assert_eq!(st.seq, 5);
    }

    /// Текущий Codex шлёт `thread-id`: две ветки с одинаковым заданием не сливаются даже без
    /// различий в первом сообщении. Старый запасной ключ по хешу задания здесь не участвует.
    #[test]
    fn codex_parallel_identical_subagents_no_reset() {
        let mut st = SessionState::default();
        let body = |call: Option<&str>| {
            let mut input = vec![json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "одинаковое задание"}]})];
            if let Some(id) = call {
                input.push(json!({"type": "function_call", "call_id": id,
                    "name": "shell", "arguments": "{}"}));
                input.push(json!({"type": "function_call_output", "call_id": id,
                    "output": "текст"}));
            }
            json!({"model": "gpt-x", "input": input})
        };
        let mut steps = Vec::new();
        for (thread, call) in [
            ("child-a", None),
            ("child-b", None),
            ("child-a", Some("call_a")),
            ("child-b", Some("call_b")),
        ] {
            let b = body(call);
            let meta = json!({"session_id": "parent-fx", "turn_id": "turn-fx"});
            let h = vec![
                ("x-codex-turn-metadata", meta.to_string()),
                ("x-openai-subagent", "collab_spawn".to_string()),
                ("thread-id", thread.to_string()),
            ];
            let i = req(Agent::Codex, &h, &b);
            let id = if thread == "child-a" {
                "call_a"
            } else {
                "call_b"
            };
            let calls = if call.is_none() {
                vec![(id, "shell", "{}")]
            } else {
                Vec::new()
            };
            steps.push(advance(
                &mut st,
                &i,
                Some(&b),
                &reply(None, &calls),
                "t",
                1,
                None,
                ProxyMode::Normal,
                false,
            ));
        }
        assert!(steps.iter().all(|s| !s.history_reset), "{steps:?}");
        assert_eq!(st.branches.len(), 2, "{:?}", st.branches.keys());
        assert_eq!(steps[2].calls.len(), 1);
        assert_eq!(steps[3].calls.len(), 1);
        assert_eq!(st.seq, 4);
    }

    /// Задание с телом `body` агента Codex сессии `sess`.
    fn job(body: Vec<u8>, encoding: Option<&str>, sess: &str) -> Job {
        let mut h = vec![
            (
                "x-codex-turn-metadata".to_string(),
                json!({"session_id": sess, "turn_id": "turn-fx-1"})
                    .to_string()
                    .into_bytes(),
            ),
            (
                "Authorization".to_string(),
                ["Bearer ", "sk-", "fixture-", "job"].concat().into_bytes(),
            ),
        ];
        if let Some(e) = encoding {
            h.push(("Content-Encoding".to_string(), e.as_bytes().to_vec()));
        }
        Job {
            agent: Agent::Codex,
            info: classify_headers(Agent::Codex, &h),
            head_headers: job_headers(&h),
            body,
            tap: reply(Some("ок"), &[]),
            started_at: "2026-12-07T10:00:00Z".to_string(),
            ms: 3,
            state: None,
            root: None,
            mode: ProxyMode::Normal,
            compaction_reserved: false,
        }
    }

    /// Поток разбора: тело в zstd разобрано (шаг с запросом, состояние на диске, `seq` растёт);
    /// тело не JSON — шаг `partial` без содержимого, ветка не тронута; заголовка авторизации в
    /// задании нет; строка журнала — без текстов.
    #[test]
    fn pipeline_processes_jobs_in_order() {
        let home = tmp("proxy-pipeline");
        let paths = ProxyPaths::new(&home);
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        let tx = spawn_pipeline(
            paths.clone(),
            Box::new(move |out: PipelineOut| g.lock().unwrap().push(out)),
            Arc::new(AtomicBool::new(false)),
        );
        let body = json!({"model": "gpt-x", "input": [
            {"type": "message", "role": "user",
             "content": [{"type": "input_text", "text": "секретный вопрос"}]}
        ]});
        let z = zstd::encode_all(&serde_json::to_vec(&body).unwrap()[..], 3).unwrap();
        let first = job(z, Some("zstd"), "sess-fx-pipe");
        assert!(
            first
                .head_headers
                .iter()
                .all(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
        );
        assert!(tx.send(first));
        assert!(tx.send(job(b"{oops".to_vec(), None, "sess-fx-pipe")));
        drop(tx);
        let t0 = std::time::Instant::now();
        while got.lock().unwrap().len() < 2 {
            assert!(
                t0.elapsed() < std::time::Duration::from_secs(10),
                "нет итогов"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let got = got.lock().unwrap();
        let hex = hex16("codex", "sess-fx-pipe");
        assert_eq!(got[0].session_hex, hex);
        assert_eq!(got[0].step.seq, 1);
        assert_eq!(got[0].step.prompt.as_deref(), Some("секретный вопрос"));
        assert_eq!(got[0].step.answer.as_deref(), Some("ок"));
        assert!(!got[0].step.partial);
        assert_eq!(got[0].info.model.as_deref(), Some("gpt-x"));
        assert_eq!(got[1].step.seq, 2);
        assert!(got[1].step.partial);
        assert_eq!(got[1].step.prompt, None);
        let st = SessionState::load(&paths, &hex);
        assert_eq!(st.seq, 2);
        assert_eq!(st.branches["main"].count, 1);
        let line = step_line(&got[0]);
        assert!(line.contains("№1") && line.contains("запрос"), "{line}");
        assert!(!line.contains("секретный"), "{line}");
        assert!(step_line(&got[1]).contains("partial"));
    }

    /// Решение контроллера M9.1: очередь — не больше заданий и объёма тел своих пределов; сверх —
    /// задание отброшено и посчитано, передача не ждёт.
    #[test]
    fn queue_limits_drop_without_waiting() {
        let home = tmp("proxy-pipeline-queue");
        let (tx, rx) = sync_channel(2);
        let q = PipelineTx {
            tx,
            queued: Arc::new(AtomicUsize::new(0)),
            bytes_max: 1000,
            dropped: AtomicU64::new(0),
            paths: ProxyPaths::new(&home),
        };
        assert!(q.send(job(vec![b'x'; 600], None, "s")));
        assert!(!q.send(job(vec![b'x'; 600], None, "s")), "объём тел");
        assert!(q.send(job(vec![b'x'; 300], None, "s")));
        assert!(!q.send(job(vec![b'x'; 10], None, "s")), "число заданий");
        assert_eq!(q.dropped.load(Ordering::Relaxed), 2);
        assert_eq!(q.queued.load(Ordering::SeqCst), 900);
        drop(rx);
        assert!(!q.send(job(Vec::new(), None, "s")), "поток остановлен");
        assert_eq!(q.queued.load(Ordering::SeqCst), 900);
        let log = std::fs::read_to_string(ProxyPaths::new(&home).log()).unwrap();
        assert!(log.contains("всего отброшено 3"), "{log}");
        assert_eq!(QUEUE_JOBS, 64);
        assert_eq!(QUEUE_BYTES, 256 << 20);
    }

    /// Шаг — только запрос к модели: `POST` на путь протокола агента; прочие пути и методы — нет.
    #[test]
    fn model_calls_by_path() {
        assert!(is_model_call(
            Agent::Claude,
            "POST",
            "/v1/messages?beta=true"
        ));
        assert!(!is_model_call(
            Agent::Claude,
            "POST",
            "/v1/messages/count_tokens"
        ));
        assert!(!is_model_call(Agent::Claude, "HEAD", "/api/hello"));
        assert!(is_model_call(Agent::Codex, "POST", "/responses"));
        assert!(!is_model_call(Agent::Codex, "GET", "/models"));
        assert!(!is_model_call(Agent::Codex, "GET", "/responses"));
        assert!(is_model_call(
            Agent::Kimi,
            "POST",
            "/coding/v1/chat/completions"
        ));
        assert!(!is_model_call(Agent::Kimi, "POST", "/coding/v1/files"));
    }
}
