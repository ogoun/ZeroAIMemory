//! `zam hook subagent-stop` (`SubagentStop` Claude Code, Codex, Kimi Code; бюджет 15 000 мс, не
//! больше срока хука у агента минус 1000 мс; M8.8) и итог субагента родителю.
//!
//! **Хук** ([`run`], ключ `[hooks] subagent_handoff`, по умолчанию включён; выключен — только
//! уборка `subtask-*`):
//! 1. Вход: `session_id` — сессия родителя; `agent_id`, `agent_type` (пробуются и `agentId`,
//!    `subagent_id`, `subagent_type`, `agent_name`), `agent_transcript_path` — журнал субагента,
//!    `last_assistant_message`, `stop_hook_active`. Kimi Code 2.8 присылает `agent_name` и
//!    `response` (итог), без id и журнала: журнал — свежий `agents/<id>/wire.jsonl` сессии
//!    родителя ([`super::snapshot::kimi::find_agent_wire`]), id — каталог журнала
//!    ([`super::snapshot::kimi::agent_of_wire`], `agent-0`): тот же id Kimi пишет в ответ `Agent`
//!    родителю, и ключ итога у `post-tool` и здесь общий.
//! 2. Задача — `subtask-<сессия субагента>.json` (пишет `subagent-start`, [`save_task`]), иначе
//!    очередь запусков `spawn-*` ([`cache::take_spawn`]), иначе первый запрос журнала субагента.
//!    Claude Code: без `agent_type` и без `subtask-*` — служебный агент (сжатие контекста,
//!    подсказка следующего запроса, сводка для отошедшего пользователя), хук молчит и ничего не
//!    сохраняет.
//! 3. Снимок журнала субагента в режиме субагента ([`super::snapshot::TakeOpts::subagent`]) со
//!    сроком [`SNAPSHOT_MS`] (ключ `session_snapshot = false` — журнал не открывается, снимок из
//!    одних сведений входа).
//! 4. **Возврат к записи** (только Claude Code — у него `decision: block` у `SubagentStop`
//!    документирован; M8.8 §5): действий не меньше `[hooks] subagent_min_actions` (20), записей
//!    в память нет (ни ответов записи в журнале субагента, ни `Ev::MemoryWrite` в журнале его
//!    сессии), `stop_hook_active` не `true` и возврата этому субагенту ещё не было (метка в
//!    `shown-*` сессии субагента) — `{"decision": "block", "reason": …}` и **больше ничего**:
//!    снимок, очередь и итог родителю — при следующем `SubagentStop` этого субагента.
//! 5. Иначе: снимок — `PUT /sessions/<родитель>:<agent_id>/snapshot` через очередь `snapq-*` с
//!    регистрацией сессии (`POST /sessions` с `parent_id`;
//!    [`super::snapshot_queue::store_subagent`]) в сроке [`PUT_MS`]; очередь учёта вывода сессии
//!    субагента (подсказки его хуков) — тем же клиентом; строки итога ([`handoff_lines`]) — в
//!    очередь `subdone-<родитель>.json` ([`Done`], ключ — `agent_id`, без него — хэш задачи и
//!    итога; повтор ключа не пишется, кроме записи запасного пути — её итог `SubagentStop`
//!    заменяет, [`push_done`]).
//!
//! **Родителю** ([`deliver`], `post-tool` родителя — вход без `agent_id`, в режиме успеха):
//! невыданные записи `subdone-*` (сначала — субагент этого инструмента делегирования по `agentId`
//! ответа; у Kimi Code — строка `agent_id:` ответа-строки, [`headed_text`]) — строки итога,
//! запись помечается выданной. Записи нет, а инструмент — делегирование (`Agent`/`Task`) с
//! завершённым ответом — **запасной путь** ([`fallback`]): итог из `tool_response` (`source:
//! post_tool`), файлы, ошибки и записи — из журнала событий сессии субагента (его хуки
//! инструментов пишут туда, [`super::journal_session`]); сначала — запись `subdone-*` с признаком
//! `fallback` (ключ занят итогом `SubagentStop` — больше ничего), затем снимок в очередь без
//! отправки, если снимка `SubagentStop` этого субагента нет ни в очереди, ни отправленного (хук
//! без сети; уйдёт с ближайшим `checkpoint` родителя — [`super::snapshot_queue::flush_children`],
//! иначе со стартом следующей сессии; сервер снимком запасного пути снимок `SubagentStop` не
//! заменяет), и строки — без ссылки `s:` (снимка на сервере ещё нет).
//!
//! **Kimi Code** (текст хука до модели — только с запросом человека; `SubagentStop` Kimi не ждёт,
//! и он идёт одновременно с `post-tool` родителя): строки выдаёт не `post-tool`, а `prompt`
//! ([`take_lines`], своим местом в канале) — к запросу `SubagentStop` давно закончен, и запись
//! запасного пути, если `post-tool` успел первым, уже заменена его итогом.
//!
//! Записи `subdone-*` старше [`DONE_TTL`] отбрасываются, файл без изменений — убирает уборка кэша;
//! `subtask-*` удаляет сам хук, брошенные — уборка через [`TASK_TTL`].
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zam_core::snapshot::{SnapTrigger, SnapshotData, SubagentData, SubagentSource};

use super::cache;
use super::input::Input;
use super::journal::{self, Ev, Timestamp};
use super::output::Output;
use super::snapshot::subagent::{SubOpts, approx_tokens, value_text};
use super::snapshot::{self, Snapshot, TakeOpts, Taken};
use super::snapshot_queue::{self, Job};
use super::subagent_start::subagent_session_id;
use super::{Agent, Env, Flag, Kind, Settings};

/// Срок сборки снимка из журнала субагента, мс **[решение исполнителя M8.8]**: журнал субагента
/// короче журнала сессии, но разбирается целиком (сборщик итога) — 3000 мс из бюджета 15 000 мс
/// (не больше трети остатка бюджета).
pub const SNAPSHOT_MS: u64 = 3000;
/// Срок регистрации сессии субагента и `PUT` снимка вместе, мс (повторы при сбое сети — в нём).
pub const PUT_MS: u64 = 5000;
/// Предел строк итога родителю, токенов (M8.8 §3; оценка ⌈символы / 3,5⌉).
pub const LINE_TOKENS: u64 = 120;
/// Задача в строке итога, символов.
const TASK_LINE_CHARS: usize = 60;
/// Изменённых файлов в строке итога.
const FILES_LINE_MAX: usize = 5;
/// Записей памяти в строке итога.
const ENTRIES_LINE_MAX: usize = 3;
/// Команда в строке итога, символов.
const CMD_LINE_CHARS: usize = 60;
/// Начало имени очереди итогов субагентов сессии родителя.
pub const DONE_PREFIX: &str = "subdone-";
/// Начало имени задачи субагента.
pub const TASK_PREFIX: &str = "subtask-";
/// Срок записи очереди итогов (Codex собирает итог субагента позже — `wait_agent`).
pub const DONE_TTL: Duration = Duration::from_secs(24 * 3600);
/// Срок брошенной задачи субагента (субагент не дошёл до `SubagentStop`).
pub const TASK_TTL: Duration = Duration::from_secs(24 * 3600);
/// Записей в очереди итогов: больше — отбрасываются старейшие.
pub const DONE_MAX: usize = 16;
/// Итогов, выдаваемых одним `post-tool`.
const DELIVER_MAX: usize = 2;
/// Ожидание замка очереди итогов (`post-tool` — бюджет 50 мс).
const DONE_LOCK_WAIT: Duration = Duration::from_millis(10);
/// Метка возврата субагента к записи в `shown-*` его сессии (возврат — один раз).
const BLOCK_MARK: &str = "subagent:block";
/// Поля входа с id субагента (Claude Code и Codex — `agent_id`; у Kimi Code 2.8 во входе id нет —
/// он берётся из пути журнала субагента, [`snapshot::kimi::agent_of_wire`]).
pub(super) const AGENT_ID_KEYS: [&str; 4] = ["agent_id", "agentId", "subagent_id", "subagentId"];
/// Поля входа с типом субагента (Kimi Code — `agent_name`).
pub(super) const AGENT_TYPE_KEYS: [&str; 5] = [
    "agent_type",
    "subagent_type",
    "agentType",
    "subagent_name",
    "agent_name",
];

/// Итог субагента в очереди `subdone-<родитель>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    /// `agent_id`, без него — хэш задачи и итога ([`done_key`]).
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_type: String,
    /// Сессия субагента.
    pub child: String,
    pub at: Timestamp,
    /// Строки итога родителю (пусто — выдавать нечего: строка запасного пути без новых
    /// сведений).
    pub lines: String,
    #[serde(default)]
    pub delivered: bool,
    /// Запись запасного пути (`post-tool` родителя): итог `SubagentStop` того же субагента её
    /// заменяет ([`push_done`]).
    #[serde(default)]
    pub fallback: bool,
    #[serde(default)]
    pub actions: u32,
    #[serde(default)]
    pub writes: u32,
}

/// Задача субагента от `subagent-start` (`subtask-<сессия субагента>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubTask {
    pub at: Timestamp,
    #[serde(default)]
    pub agent_type: String,
    pub task: String,
    /// Заголовок задачи (`description` вызова делегирования, M8.8.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

fn task_path(env: &Env, child: &str) -> PathBuf {
    env.cache_dir().join(format!(
        "{TASK_PREFIX}{}.json",
        cache::session_file_part(child)
    ))
}

fn done_path(env: &Env, parent: &str) -> PathBuf {
    env.cache_dir().join(format!(
        "{DONE_PREFIX}{}.json",
        cache::session_file_part(parent)
    ))
}

/// Задача субагента для `subagent-stop` (её берёт из очереди запусков `subagent-start`):
/// `subtask-<сессия субагента>.json` (с заголовком задачи, если он есть). Пустая задача не пишется.
pub fn save_task(env: &Env, child: &str, agent_type: &str, task: &str, title: Option<&str>) {
    if task.trim().is_empty() {
        return;
    }
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let t = SubTask {
        at: Timestamp::now(),
        agent_type: agent_type.to_string(),
        task: task.to_string(),
        title: title.map(str::to_string),
    };
    if let Err(e) = cache::write_json_file(&task_path(env, child), &t) {
        env.log(&format!("задача субагента: {e}"));
    }
}

/// Задача субагента из `subtask-*` (файл удаляется).
fn take_task(env: &Env, child: &str) -> Option<SubTask> {
    let p = task_path(env, child);
    if !p.is_file() {
        return None;
    }
    let t = cache::read_json_file::<SubTask>(&p).ok().flatten();
    let _ = std::fs::remove_file(&p);
    t
}

/// Строковое поле входа по первому из ключей `keys`: без краевых пробелов и управляющих
/// символов, до 128 символов; пусто — `None`.
pub(super) fn field(inp: &Input, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        let v: String = inp
            .str(k)?
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect();
        (!v.is_empty()).then_some(v)
    })
}

/// Ключ итога без `agent_id`: 16 hex blake3 задачи и итога.
pub fn done_key(task: Option<&str>, result: Option<&str>) -> String {
    let h = blake3::hash(
        format!(
            "{}\n{}",
            task.unwrap_or_default(),
            result.unwrap_or_default()
        )
        .as_bytes(),
    )
    .to_hex();
    format!("h-{}", &h[..16])
}

/// Записей в память по журналу событий сессии `session` (`Ev::MemoryWrite`: MCP и `zam`).
fn journal_writes(env: &Env, session: &str) -> u32 {
    journal::read(&env.root, session)
        .iter()
        .filter(|(_, e)| matches!(e, Ev::MemoryWrite { .. }))
        .count() as u32
}

/// Журнал субагента: `agent_transcript_path` входа; у Kimi Code — поиск по каталогу сессии
/// родителя.
fn transcript_of(env: &Env, inp: &Input, parent: &str, agent_id: Option<&str>) -> Option<PathBuf> {
    let p = inp
        .str("agent_transcript_path")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    if p.is_some() || env.agent != Agent::Kimi {
        return p;
    }
    snapshot::kimi::find_agent_wire(&super::kimi_home(&env.home), parent, agent_id)
}

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    let Some(parent) = inp.session_id.as_deref() else {
        return Output::Empty;
    };
    // Kimi Code 2.8: id субагента во входе нет — он из пути журнала субагента
    // (`agents/<id>/wire.jsonl`); тот же id Kimi пишет в ответ `Agent` родителю, поэтому ключ
    // итога у `post-tool` и здесь общий (иначе — два ребёнка у одного субагента)
    let kimi_wire = (env.agent == Agent::Kimi && field(inp, &AGENT_ID_KEYS).is_none())
        .then(|| transcript_of(env, inp, parent, None))
        .flatten();
    let agent_id = field(inp, &AGENT_ID_KEYS)
        .or_else(|| kimi_wire.as_deref().and_then(snapshot::kimi::agent_of_wire));
    let agent_type = field(inp, &AGENT_TYPE_KEYS);
    // Kimi Code: итог — поле `response` (`result.summary`), последнего сообщения во входе нет
    let last = ["last_assistant_message", "response"]
        .iter()
        .find_map(|k| inp.str(k).map(str::trim).filter(|t| !t.is_empty()))
        .map(str::to_string);
    let stop_active = inp.v["stop_hook_active"].as_bool() == Some(true);
    let child_by_id = agent_id
        .as_deref()
        .map(|id| subagent_session_id(parent, id));
    if !s.on(Kind::SubagentStop) {
        if let Some(c) = &child_by_id {
            let _ = take_task(env, c);
        }
        return Output::Empty;
    }
    let started = child_by_id.as_deref().and_then(|c| take_task(env, c));
    // служебный агент Claude Code (сжатие контекста, подсказка запроса, сводка): без
    // `agent_type` и без `SubagentStart` — не делегирование, его текст не итог; снимка и строки
    // родителю нет
    if env.agent == Agent::Claude && agent_type.is_none() && started.is_none() {
        env.log("subagent-stop: служебный агент без типа и без SubagentStart — пропущен");
        return Output::Empty;
    }
    // задача: от `subagent-start`, иначе очередь запусков (не возвращается: возврат к записи —
    // тот же субагент, задача ему уже не нужна), иначе первый запрос журнала
    let (task, title) = match started {
        Some(t) => (Some(t.task), t.title),
        None => cache::take_spawn(env, parent, agent_type.as_deref().unwrap_or_default())
            .map_or((None, None), |x| (Some(x.task), x.title)),
    };
    let transcript = if s.session_snapshot() {
        kimi_wire
            .clone()
            .or_else(|| transcript_of(env, inp, parent, agent_id.as_deref()))
    } else {
        None
    };
    let opts = SubOpts {
        agent_id: agent_id.clone(),
        agent_type: agent_type.clone(),
        task: task.clone(),
        title: title.clone(),
        last_message: last.clone(),
        actions: None,
        source: SubagentSource::SubagentStop,
    };
    let (snap, len) = take(env, s, transcript.as_deref(), opts, child_by_id.as_deref());
    let sub = snap.data.subagent.clone().unwrap_or_default();
    let key = agent_id
        .clone()
        .unwrap_or_else(|| done_key(sub.task.as_deref(), sub.result.as_deref()));
    let child = child_by_id.unwrap_or_else(|| subagent_session_id(parent, &key));
    let actions = sub.actions.unwrap_or(0);
    let writes = (sub.entries.len() as u32).max(journal_writes(env, &child));
    let min = s.subagent_min_actions();
    // возврат к записи (M8.8 §5): только Claude Code, один раз — и ничего не сохраняется
    if env.agent == Agent::Claude && !stop_active && actions >= min && writes == 0 {
        let mut sh = cache::read_shown(env, &child);
        if !sh.shown.iter().any(|x| x == BLOCK_MARK) {
            sh.shown.push(BLOCK_MARK.to_string());
            cache::write_shown(env, &child, &sh);
            // задача — обратно: следующий `SubagentStop` этого субагента её найдёт
            if let Some(t) = &task {
                save_task(
                    env,
                    &child,
                    agent_type.as_deref().unwrap_or_default(),
                    t,
                    title.as_deref(),
                );
            }
            env.log(&format!(
                "subagent-stop: возврат к записи ({actions} действий, записей нет)"
            ));
            return Output::Block {
                reason: block_reason(actions),
            };
        }
    }
    if snap.scan_depth_capped {
        env.log("snapshot: secrets_scan_depth");
    }
    let job = Job {
        session: child.clone(),
        transcript: transcript.clone().unwrap_or_default(),
        agent: snapshot_queue::agent_kind(env.agent),
        trigger: SnapTrigger::Stop,
        summary: None,
        min_len: None,
    };
    let register = json!({
        "id": child,
        "parent_id": parent,
        "agent_type": agent_type,
        "agent": env.agent.name(),
        "solution": env.solution.as_ref().map(|x| x.id.clone()),
    });
    let put = Duration::from_millis(PUT_MS).min(env.budget_left());
    let stored = snapshot_queue::store_subagent(env, s, &job, &snap, len, register, put);
    // подсказки хуков внутри субагента — в учёт его сессии (M4.5 §9.5)
    if cache::tokens_queued(env, Some(&child))
        && let Some(client) = env.client()
    {
        cache::flush_tokens(env, &client, &child);
    }
    let lines = handoff_lines(
        &snap.data,
        &child,
        min,
        writes,
        stored.then(|| read_cmd(env.agent)),
    );
    let done = Done {
        key,
        agent_id,
        agent_type: agent_type.unwrap_or_default(),
        child,
        at: Timestamp::now(),
        lines,
        delivered: false,
        actions,
        writes,
        fallback: false,
    };
    // строки выдаёт `post-tool` родителя, у Kimi Code — `prompt` (текст хука Kimi доходит до
    // модели только с запросом человека; к нему `SubagentStop`, который Kimi не ждёт, давно
    // закончен — запись запасного пути уже заменена этой)
    push_done(env, parent, done, false);
    Output::Empty
}

/// Снимок субагента: журнал в режиме субагента со сроком [`SNAPSHOT_MS`]; журнала нет, он не
/// прочитан или срок вышел — снимок из одних сведений `o`.
fn take(
    env: &Env,
    s: &Settings,
    transcript: Option<&Path>,
    o: SubOpts,
    child: Option<&str>,
) -> (Snapshot, u64) {
    let deadline = Duration::from_millis(SNAPSHOT_MS).min(env.budget_left() / 3);
    let opts = TakeOpts {
        root: env.root.clone(),
        agent: snapshot_queue::agent_kind(env.agent),
        session: child.unwrap_or_default().to_string(),
        trigger: SnapTrigger::Stop,
        tail_kb: s.snapshot_tail_kb(),
        deadline,
        max_bytes: snapshot_queue::MAX_BYTES,
        summary: None,
        min_len: None,
        subagent: Some(o.clone()),
    };
    if let Some(p) = transcript {
        match snapshot::take_ext(p, &opts) {
            Taken::Snap(snap, len) => return (*snap, len),
            Taken::Late => env.log("subagent-stop: журнал субагента не разобран в срок"),
            _ => env.log("subagent-stop: журнал субагента не прочитан"),
        }
    }
    (bare_snapshot(&opts, &o), 0)
}

/// Снимок субагента без журнала: только сведения `o` (маскировка и пределы — как у снимка).
fn bare_snapshot(opts: &TakeOpts, o: &SubOpts) -> Snapshot {
    let mut data = SnapshotData::default();
    snapshot::subagent::complete(&mut data, o);
    snapshot::mask_and_limit(
        Snapshot {
            trigger: opts.trigger,
            agent: opts.agent,
            status: zam_core::snapshot::SnapStatus::Partial,
            skipped: 0,
            session_hint: None,
            scan_depth_capped: false,
            format_version: None,
            data,
        },
        opts.max_bytes,
    )
}

/// Текст возврата субагента к записи (M8.8 §5).
pub fn block_reason(actions: u32) -> String {
    format!(
        "ZeroAIMemory: перед завершением ({actions} действий, в память ничего не записано): \
         находки и решения — memory_log (insight/changelog со ссылками на файлы); родителю — итог \
         кратко со ссылками i:/c:/путями."
    )
}

/// Строка «не записал находки» (M8.8 §3).
pub fn no_writes_line(actions: u32) -> String {
    format!(
        "ZeroAIMemory: субагент не записал находки ({actions} действий): сохрани итог — \
         memory_log insight/changelog со ссылками на файлы."
    )
}

/// Первые `n` символов, длиннее — `…` в конце.
fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        return s;
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Список до `n` элементов через запятую, остальные — «(+k)».
fn list(items: &[String], n: usize) -> String {
    let mut out = items.iter().take(n).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > n {
        out.push_str(&format!(" (+{})", items.len() - n));
    }
    out
}

/// Команда чтения полного итога в строке родителю: у Kimi Code — `zam read` (MCP `zam init` ему
/// не ставит, голую ссылку `s:` он не открывал — замер M8.8 §8, M8.8.3), у прочих — `memory_read`
/// (MCP).
pub fn read_cmd(agent: Agent) -> &'static str {
    if agent == Agent::Kimi {
        "zam read"
    } else {
        "memory_read"
    }
}

/// Строки итога родителю (M8.8 §3): тип и задача (её заголовок, если есть — M8.8.3); изменённые
/// файлы (до 5), сколько прочитано, записи памяти (до 3), первая неудачная команда, ссылка на
/// полный разбор `<link> s:<сессия>` (`link` — команда чтения, [`read_cmd`]; есть, только если
/// снимок на сервере); только то, чего нет в тексте результата инструмента. Субагент без записей
/// (`writes` — по журналу субагента и журналу событий его сессии), сделавший не меньше `min`
/// действий, — и строка «не записал находки». Всё — не больше [`LINE_TOKENS`]: при нехватке
/// сокращаются списки.
pub fn handoff_lines(
    d: &SnapshotData,
    child: &str,
    min: u32,
    writes: u32,
    link: Option<&str>,
) -> String {
    let sub = d.subagent.clone().unwrap_or_default();
    let failed: Option<String> = d
        .commands
        .iter()
        .find(|c| c.failed == Some(true))
        .map(|c| c.cmd.clone());
    let extra = match sub.actions {
        Some(a) if a >= min && writes == 0 && sub.entries.is_empty() => Some(no_writes_line(a)),
        _ => None,
    };
    let room = LINE_TOKENS.saturating_sub(extra.as_deref().map_or(0, approx_tokens));
    let head = {
        let mut h = "ZeroAIMemory: итог субагента".to_string();
        if let Some(ty) = sub.agent_type.as_deref().filter(|t| !t.trim().is_empty()) {
            h.push(' ');
            h.push_str(ty);
        }
        if let Some(t) = sub
            .title
            .as_deref()
            .or(sub.task.as_deref())
            .filter(|t| !t.trim().is_empty())
        {
            h.push_str(&format!(" («{}»)", clip(t, TASK_LINE_CHARS)));
        }
        h
    };
    let build = |files: usize, entries: usize, cmd: usize| {
        let mut parts: Vec<String> = Vec::new();
        if !d.files.is_empty() && files > 0 {
            parts.push(format!("изменены {}", list(&d.files, files)));
        }
        if !sub.files_read.is_empty() {
            parts.push(format!("прочитано файлов: {}", sub.files_read.len()));
        }
        if !sub.entries.is_empty() && entries > 0 {
            parts.push(format!("записал {}", list(&sub.entries, entries)));
        }
        if let Some(c) = failed.as_deref().filter(|_| cmd > 0) {
            parts.push(format!("не вышло: `{}`", clip(c, cmd)));
        }
        let mut line = head.clone();
        if !parts.is_empty() {
            line.push_str(": ");
            line.push_str(&parts.join("; "));
        }
        line.push('.');
        if let Some(cmd) = link {
            line.push_str(&format!(" Полный разбор — {cmd} s:{child}."));
        }
        line
    };
    let mut plan = (FILES_LINE_MAX, ENTRIES_LINE_MAX, CMD_LINE_CHARS);
    let mut line = build(plan.0, plan.1, plan.2);
    while approx_tokens(&line) > room {
        plan = match plan {
            (f, e, c) if f > 1 => (f - 1, e, c),
            (f, e, c) if e > 1 => (f, e - 1, c),
            (f, e, c) if c > 24 => (f, e, 24),
            (f, e, c) if c > 0 => (f, e, 0),
            (f, e, 0) if e > 0 => (f, 0, 0),
            (f, 0, 0) if f > 0 => (0, 0, 0),
            _ => break,
        };
        line = build(plan.0, plan.1, plan.2);
    }
    match extra {
        Some(x) => format!("{line}\n{x}"),
        None => line,
    }
}

/// Очередь итогов под замком: живые записи (моложе [`DONE_TTL`]) передаются `f`, итог пишется
/// обратно (пусто — файл удаляется). Замок не взят за `wait` — работа без него (fail-open).
fn with_done<T>(env: &Env, parent: &str, wait: Duration, f: impl FnOnce(&mut Vec<Done>) -> T) -> T {
    let path = done_path(env, parent);
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let lock = cache::file_lock(&path, wait);
    let mut q: Vec<Done> = cache::read_json_file::<Vec<Done>>(&path)
        .ok()
        .flatten()
        .unwrap_or_default();
    let before = q.clone();
    let now = Timestamp::now().0;
    let ttl = DONE_TTL.as_millis() as u64;
    q.retain(|d| now.saturating_sub(d.at.0) <= ttl);
    let out = f(&mut q);
    if q != before {
        let r = if q.is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            cache::write_json_file(&path, &q)
        };
        if let Err(e) = r {
            env.log(&format!("очередь итогов субагентов: {e}"));
        }
    }
    drop(lock);
    out
}

/// Итог в очередь `subdone-<родитель>` (`delivered` — уже выдан). Запись с этим ключом уже есть
/// — `false` (повтор `SubagentStop`; запасной путь после `SubagentStop`), кроме записи запасного
/// пути под итогом `SubagentStop`: тот её заменяет (полнее — журнал субагента и ссылка `s:`;
/// у Kimi Code `SubagentStop` и `post-tool` родителя идут одновременно, и запасной путь обычно
/// успевает первым) с её отметкой выдачи.
pub fn push_done(env: &Env, parent: &str, mut d: Done, delivered: bool) -> bool {
    d.delivered = delivered;
    with_done(env, parent, DONE_LOCK_WAIT * 2, |q| {
        if let Some(old) = q.iter_mut().find(|x| x.key == d.key) {
            if !old.fallback || d.fallback {
                return false;
            }
            d.delivered = old.delivered;
            *old = d;
            return true;
        }
        q.push(d);
        let extra = q.len().saturating_sub(DONE_MAX);
        q.drain(..extra);
        true
    })
}

/// Инструмент делегирования у родителя: `Agent`/`Task` (Claude Code, Kimi Code) — итог
/// приходит его ответом; `wait_agent`/`wait` (Codex) — сбор итогов запущенных `spawn_agent`.
pub fn is_handoff_tool(name: &str) -> bool {
    matches!(name, "Agent" | "Task" | "wait_agent" | "wait")
}

/// Ответ инструмента: `tool_response` (Claude Code, Codex) или `tool_output` (Kimi Code); строка
/// с JSON — разбирается, строка с заголовком (Kimi Code 2.8) — [`headed_text`].
fn response(inp: &Input) -> Option<Value> {
    let r = inp
        .v
        .get("tool_response")
        .or_else(|| inp.v.get("tool_output"))?;
    Some(match r {
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object)
            .or_else(|| headed_text(s))
            .unwrap_or_else(|| r.clone()),
        v => v.clone(),
    })
}

/// Ответ `Agent` Kimi Code 2.8 строкой: заголовок `ключ: значение` до пустой строки
/// (`agent_id`, `actual_subagent_type`, `status`, `stop_reason`), затем `[summary]` с итогом и
/// подсказка продолжения `resume_hint: …`. Объект — поля заголовка и `content` (итог без
/// подсказки); заголовка с `agent_id` нет — `None`.
fn headed_text(s: &str) -> Option<Value> {
    let s = s.replace("\r\n", "\n");
    let (head, rest) = s.split_once("\n\n")?;
    let mut m = serde_json::Map::new();
    for l in head.lines() {
        let (k, v) = l.split_once(':')?;
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        m.insert(k.to_string(), Value::String(v.trim().to_string()));
    }
    m.get("agent_id")?;
    let body = rest.trim_start();
    let body = body.strip_prefix("[summary]").unwrap_or(body);
    let body = body.rfind("\n\nresume_hint:").map_or(body, |i| &body[..i]);
    m.insert("content".into(), Value::String(body.trim().to_string()));
    Some(Value::Object(m))
}

/// Число из ответа по первому из ключей.
fn number(v: &Value, keys: &[&str]) -> Option<u32> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_u64))
        .map(|n| n.min(u32::MAX as u64) as u32)
}

/// Строка из ответа по первому из ключей.
fn string(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Строки итогов субагентов для `post-tool` родителя (вход без `agent_id`, режим успеха; см.
/// модуль): невыданные записи `subdone-*` — сначала субагент этого инструмента делегирования; нет
/// записи у завершённого делегирования — [`fallback`]. У агента с отложенным выводом (Kimi Code)
/// строки выдаёт `prompt` ([`take_lines`]), здесь — только запасной путь. Ключ
/// `subagent_handoff` выключен, нет сессии — `None` без чтения файлов (кроме одного `stat`).
pub fn deliver(env: &Env, inp: &Input, s: &Settings, tool: &str) -> Option<String> {
    let parent = inp.session_id.as_deref()?;
    if inp.v.get("agent_id").is_some() || !s.flag_on(Flag::SubagentHandoff) {
        return None;
    }
    let handoff = is_handoff_tool(tool);
    let has_queue = done_path(env, parent).is_file();
    if !handoff && !has_queue {
        return None;
    }
    let defer = env.defers(Kind::PostTool);
    let resp = if handoff { response(inp) } else { None };
    let want = resp
        .as_ref()
        .and_then(|r| string(r, &["agentId", "agent_id"]));
    let mut found = false;
    let lines: Vec<String> = if has_queue {
        with_done(env, parent, DONE_LOCK_WAIT, |q| {
            let mut out = Vec::new();
            let mine = want
                .as_deref()
                .and_then(|w| q.iter().position(|d| d.agent_id.as_deref() == Some(w)));
            if let Some(i) = mine {
                found = true;
                if !q[i].delivered && !defer {
                    q[i].delivered = true;
                    out.extend(Some(q[i].lines.clone()).filter(|l| !l.is_empty()));
                }
            }
            if defer {
                return out;
            }
            for d in q.iter_mut().filter(|d| !d.delivered) {
                if out.len() >= DELIVER_MAX {
                    break;
                }
                d.delivered = true;
                found |= handoff && want.is_none();
                if !d.lines.is_empty() {
                    out.push(d.lines.clone());
                }
            }
            out
        })
    } else {
        Vec::new()
    };
    if !lines.is_empty() {
        return Some(lines.join("\n"));
    }
    // запасной путь: делегирование `Agent`/`Task` завершилось, а итога `SubagentStop` нет
    if found || !matches!(tool, "Agent" | "Task") {
        return None;
    }
    fallback(env, inp, s, parent, resp.as_ref()?, want)
}

/// Запасной путь (M8.8 §2.2): итог из ответа инструмента делегирования `r` — запись `subdone-*`
/// с признаком `fallback` (сначала она: ключ уже занят итогом `SubagentStop` — ни записи, ни
/// снимка), снимок сессии субагента в очередь без отправки (если снимка `SubagentStop` нет ни в
/// очереди, ни отправленного — полный снимок не заменяется частичным), строки без ссылки `s:`
/// (у Kimi Code — `None`: строки выдаёт `prompt`, к нему итог `SubagentStop` эту запись уже
/// заменит). Фоновый запуск (`run_in_background`) или ответ не завершённого субагента (`status`
/// не `completed`) — `None`.
fn fallback(
    env: &Env,
    inp: &Input,
    s: &Settings,
    parent: &str,
    r: &Value,
    agent_id: Option<String>,
) -> Option<String> {
    let background = inp
        .v
        .get("tool_input")
        .and_then(|t| t.get("run_in_background"))
        .and_then(Value::as_bool)
        == Some(true);
    let status = string(r, &["status"]);
    if background || status.is_some_and(|x| !matches!(x.as_str(), "completed" | "success" | "ok")) {
        return None;
    }
    let text = r
        .get("content")
        .or_else(|| r.get("result"))
        .or_else(|| r.get("output"))
        .map(value_text)
        .or_else(|| r.as_str().map(str::to_string))
        .filter(|t| !t.trim().is_empty());
    let task = inp.tool_input("prompt").map(str::to_string);
    let title = super::pre_tool::spawn_title(inp);
    let agent_type = inp
        .tool_input("subagent_type")
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(super::pre_tool::DEFAULT_AGENT_TYPE)
        .to_string();
    let key = agent_id
        .clone()
        .unwrap_or_else(|| done_key(task.as_deref(), text.as_deref()));
    let child = subagent_session_id(parent, &key);
    let o = SubOpts {
        agent_id: agent_id.clone(),
        agent_type: Some(agent_type.clone()),
        task,
        title,
        last_message: text,
        actions: number(
            r,
            &["totalToolUseCount", "total_tool_use_count", "toolUseCount"],
        ),
        source: SubagentSource::PostTool,
    };
    let opts = TakeOpts {
        root: env.root.clone(),
        agent: snapshot_queue::agent_kind(env.agent),
        session: child.clone(),
        trigger: SnapTrigger::Stop,
        tail_kb: s.snapshot_tail_kb(),
        deadline: Duration::ZERO,
        max_bytes: snapshot_queue::MAX_BYTES,
        summary: None,
        min_len: None,
        subagent: Some(o.clone()),
    };
    let mut snap = bare_snapshot(&opts, &o);
    // файлы, ошибки и записи — из журнала событий сессии субагента (его хуки инструментов)
    let (files, failed, writes) = child_journal(env, &child);
    snap.data.files = files;
    snap.data.commands = failed;
    let sub = snap.data.subagent.get_or_insert_with(SubagentData::default);
    let writes = writes.max(sub.entries.len() as u32);
    let actions = sub.actions.unwrap_or(0);
    let job = Job {
        session: child.clone(),
        transcript: PathBuf::new(),
        agent: opts.agent,
        trigger: SnapTrigger::Stop,
        summary: None,
        min_len: None,
    };
    let register = json!({
        "id": child,
        "parent_id": parent,
        "agent_type": agent_type,
        "agent": env.agent.name(),
        "solution": env.solution.as_ref().map(|x| x.id.clone()),
    });
    let lines = handoff_lines(&snap.data, &child, s.subagent_min_actions(), writes, None);
    // строка без новых сведений (ни файлов, ни ошибок, ни записей) — тишина: итог агент видит
    let informative = !snap.data.files.is_empty()
        || !snap.data.commands.is_empty()
        || lines.contains('\n')
        || writes > 0;
    let defer = env.defers(Kind::PostTool);
    let done = Done {
        key,
        agent_id,
        agent_type,
        child: child.clone(),
        at: Timestamp::now(),
        lines: if informative {
            lines.clone()
        } else {
            String::new()
        },
        delivered: !defer,
        actions,
        writes,
        fallback: true,
    };
    if !push_done(env, parent, done, !defer) {
        return None;
    }
    if !snapshot_queue::queued(env, &child) && !snapshot_queue::ended(env, &child) {
        snapshot_queue::queue_subagent(env, s, &job, &snap, register);
    }
    (informative && !defer).then_some(lines)
}

/// Строки итогов субагентов для `prompt` родителя у агента с отложенным выводом (Kimi Code):
/// невыданные записи `subdone-*` по порядку в `budget` единиц агента — выданы; пустые (запасной
/// путь без новых сведений) — выданы без текста; не влезшие ждут следующего запроса. Очереди нет
/// — пусто без чтения файлов (кроме одного `stat`).
pub fn take_lines(env: &Env, parent: &str, budget: usize) -> String {
    if !done_path(env, parent).is_file() {
        return String::new();
    }
    let agent = env.agent;
    with_done(env, parent, DONE_LOCK_WAIT * 2, |q| {
        let mut out: Vec<String> = Vec::new();
        let mut used = 0usize;
        for d in q.iter_mut().filter(|d| !d.delivered) {
            if d.lines.trim().is_empty() {
                d.delivered = true;
                continue;
            }
            let size = super::output::size_in(&d.lines, agent) + usize::from(!out.is_empty());
            if used + size > budget {
                break;
            }
            used += size;
            d.delivered = true;
            out.push(d.lines.clone());
        }
        out.join("\n")
    })
}

/// Изменённые файлы, неудачные команды и число записей в память по журналу событий сессии
/// субагента.
fn child_journal(
    env: &Env,
    child: &str,
) -> (Vec<String>, Vec<zam_core::snapshot::SnapCommand>, u32) {
    let mut files: Vec<String> = Vec::new();
    let mut failed = Vec::new();
    let mut writes = 0u32;
    for (_, e) in journal::read(&env.root, child) {
        match e {
            Ev::Edit { path } if !files.contains(&path) => files.push(path),
            Ev::Cmd {
                exe,
                ok: false,
                trivial: false,
                ..
            } => failed.push(zam_core::snapshot::SnapCommand {
                cmd: exe,
                failed: Some(true),
            }),
            Ev::MemoryWrite { .. } => writes += 1,
            _ => {}
        }
    }
    (files, failed, writes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zam_core::snapshot::SnapCommand;

    const A: &str = "01M8T77K1GEW5V1KD0WC0XGFB0";

    fn data(actions: u32, entries: Vec<String>) -> SnapshotData {
        SnapshotData {
            files: vec!["src/a.rs".into(), "src/b.rs".into()],
            commands: vec![
                SnapCommand {
                    cmd: "cargo build".into(),
                    failed: Some(false),
                },
                SnapCommand {
                    cmd: "cargo test -p zam-cli".into(),
                    failed: Some(true),
                },
            ],
            subagent: Some(SubagentData {
                agent_type: Some("Explore".into()),
                task: Some("Найди все места, где читается журнал сессии".into()),
                files_read: vec!["a".into(), "b".into(), "c".into()],
                entries,
                actions: Some(actions),
                ..SubagentData::default()
            }),
            ..SnapshotData::default()
        }
    }

    #[test]
    fn lines_with_everything() {
        let d = data(7, vec![format!("i:{A}")]);
        let l = handoff_lines(&d, "s1:a7", 20, 1, Some("memory_read"));
        assert_eq!(
            l,
            format!(
                "ZeroAIMemory: итог субагента Explore («Найди все места, где читается журнал \
                 сессии»): изменены src/a.rs, src/b.rs; прочитано файлов: 3; записал i:{A}; не \
                 вышло: `cargo test -p zam-cli`. Полный разбор — memory_read s:s1:a7."
            )
        );
        assert!(approx_tokens(&l) <= LINE_TOKENS);
    }

    /// M8.8.3: заголовок задачи — вместо её начала; у Kimi Code — `zam read s:`.
    #[test]
    fn lines_title_and_read_cmd() {
        let mut d = data(7, vec![format!("i:{A}")]);
        d.subagent.as_mut().unwrap().title = Some("Разбор журнала".into());
        let l = handoff_lines(&d, "s1:a7", 20, 1, Some(read_cmd(Agent::Kimi)));
        assert!(
            l.starts_with("ZeroAIMemory: итог субагента Explore («Разбор журнала»):"),
            "{l}"
        );
        assert!(l.ends_with(" Полный разбор — zam read s:s1:a7."), "{l}");
        assert_eq!(read_cmd(Agent::Claude), "memory_read");
    }

    #[test]
    fn no_writes_line_after_many_actions() {
        let l = handoff_lines(&data(25, vec![]), "s1:a7", 20, 0, None);
        let (first, second) = l.split_once('\n').unwrap();
        assert!(!first.contains("memory_read s:"), "{first}");
        assert_eq!(second, no_writes_line(25));
        assert!(approx_tokens(&l) <= LINE_TOKENS, "{}", approx_tokens(&l));
        // меньше порога — без строки
        assert!(!handoff_lines(&data(19, vec![]), "s1:a7", 20, 0, None).contains('\n'));
        // записи по журналу событий сессии субагента — без строки
        assert!(!handoff_lines(&data(25, vec![]), "s1:a7", 20, 2, None).contains('\n'));
    }

    #[test]
    fn lines_fit_budget() {
        let mut d = data(40, vec![]);
        d.files = (0..30)
            .map(|i| format!("crates/zam-cli/src/cmd/hook/very_long_module_name_{i}.rs"))
            .collect();
        let l = handoff_lines(&d, &"x".repeat(100), 20, 0, Some("memory_read"));
        assert!(approx_tokens(&l) <= LINE_TOKENS + 40, "{l}");
        assert!(l.contains("не записал находки"), "{l}");
    }

    /// Ответ `Agent` Kimi Code 2.8 строкой: поля заголовка и итог без `[summary]` и подсказки
    /// продолжения; без заголовка с `agent_id` — не он.
    #[test]
    fn kimi_headed_response() {
        let s = "agent_id: agent-0\r\nactual_subagent_type: explore\nstatus: completed\n\
                 stop_reason: completed\n\n[summary]\n```text\nsrc/a.rs:1 — X\n```\n\n\
                 resume_hint: Continue with Agent(resume=\"agent-0\", prompt=\"...\").";
        let v = headed_text(s).unwrap();
        assert_eq!(v["agent_id"], "agent-0");
        assert_eq!(v["actual_subagent_type"], "explore");
        assert_eq!(v["status"], "completed");
        assert_eq!(v["content"], "```text\nsrc/a.rs:1 — X\n```");
        assert!(headed_text("просто текст\n\nещё").is_none());
        assert!(headed_text("status: completed\n\nитог").is_none());
        assert!(headed_text("agent_id: a1").is_none());
    }

    #[test]
    fn key_without_agent_id_is_stable() {
        let a = done_key(Some("t"), Some("r"));
        assert_eq!(a, done_key(Some("t"), Some("r")));
        assert_ne!(a, done_key(Some("t"), Some("r2")));
        assert!(a.starts_with("h-") && a.len() == 18, "{a}");
    }

    #[test]
    fn handoff_tools() {
        for t in ["Agent", "Task", "wait_agent", "wait"] {
            assert!(is_handoff_tool(t), "{t}");
        }
        assert!(!is_handoff_tool("spawn_agent") && !is_handoff_tool("Bash"));
    }
}
