//! Стенд агентного A/B `cargo xtask ab` (спецификация M6 §12, §17 п. 16; задача 12) — офлайн-отчёт
//! по прогонам владельца на живом агенте (≥ 10 задач × 2 плеча × 2 повтора, `eval/README.md`).
//!
//! - **Транскрипты** (`--transcripts <каталог>`, рекурсивно `*.jsonl`): Claude Code — строки с
//!   `message.usage` (`input_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`,
//!   `output_tokens`; сообщение, записанное несколькими строками — по блоку, — считается один раз
//!   на пару (сессия, `message.id`) по всему каталогу), сессия — `sessionId` **каждой строки**
//!   (файлы субагентов той же сессии складываются с ней);
//!   Codex — последний накопленный в файле `token_count.info.total_token_usage` (итоги файлов
//!   одной сессии складываются; `input_tokens` с кэшем,
//!   `cached_input_tokens`, `output_tokens`), сессия — `session_meta.payload.id`;
//!   Kimi — каждая строка `usage.record.usage` (`inputOther`, `inputCacheRead`,
//!   `inputCacheCreation`, `output`) в `sessions/<проект>/<сессия>/agents/<агент>/wire.jsonl`,
//!   основной агент и субагенты складываются. Вызовы инструментов — по **типу** блоков
//!   (`tool_use` у Claude Code; `function_call`, `custom_tool_call`, `local_shell_call` у Codex;
//!   `tool.call` в `context.append_loop_event.event` у Kimi). Строки разбираются в типы только с
//!   этими полями: текст сообщений, команды и ответы инструментов не сохраняются, файлы не
//!   копируются и не меняются (тест `xtask/tests/ab.rs`).
//! - **Оплачиваемый эквивалент** — в единицах свежего входного токена: `input + r*cache_read +
//!   w*cache_creation + o*output`; Kimi `(r,w,o) = (0.1,1,5)`, Codex `(0.05,1.25,5)`. У Claude
//!   Code тариф не задан — `equivalent = null`, а не ноль. Агент задаётся полем `agent` метки или
//!   однозначно определяется по журналу; неоднозначность требует явного `agent`.
//! - **Прогоны без журнала** — ошибка; с `--allow-missing` — в `missing`, в агрегаты и сравнения
//!   не входят. Предупреждения — плечо `holdout` без метки сервера, `main` с меткой, `off` с
//!   выдачей памяти.
//! - **Память** — `GET /sessions/{id}` сервера (`--server`, токен `--token` или `ZAM_TOKEN`):
//!   сумма `tokens` по событиям и `holdout`; 404 (плечо без памяти) — 0; без `--server` — нет.
//!   С M7.2 (§5.8 п. 4, решение координатора 27) — вместе с субагентами сессии
//!   (`GET /sessions?parent=<id>&tokens=true`, как журналы субагентов в транскриптах): `memory` —
//!   сумма, `memory_session` — только сессия (сравнение с отчётами 0.0.14), `subagents` — их
//!   число. Сервер без признака `sessions_parent` (`/health.features`; `/health` не ответил —
//!   проба `?parent=`, на 400) — один обход `GET /sessions?limit=500&tokens=true` по `parent_id`
//!   с предупреждением ([`Server`]).
//! - **Доля открытых подсказок** (M7.5 §8.8 п. 2, признак `sessions_opened`): `hints_shown` и
//!   `hints_opened` сессии с субагентами — у прогона, по плечу — `opened {runs, shown, opened,
//!   share}` (суммы по прогонам с данными) и столбец «открыто» `N/M (p %)`; сервер без полей —
//!   `null` и «—».
//! - **Выдано без сессии** (`--unattributed-days N`, 30) — `GET /sessions/unattributed?days=N`:
//!   раздел вне плеч, JSON `unattributed {days, calls, tokens, by_event}` и предупреждение при
//!   T > 0 (выдача MCP без сессии агента ни в один прогон не попала).
//! - **Метки** (`--runs`, `eval/ab/runs.toml`): `[[run]] task, arm, rep, session, outcome =
//!   pass|fail`; сравнения — `[[compare]] base, arm`, без них — известные пары §12 (`off` →
//!   `memory`, `nomap` → `map`, `noimpact` → `impact`; контрольная группа реальных сессий —
//!   `holdout` → `main`), иначе единственная пара плеч.
//! - **Отчёт** — Markdown в stdout и JSON в `--out`: по прогонам, по плечам (суммы; средние по
//!   задачам с 95 % интервалом бутстрепа задач, [`BOOTSTRAP_M6`] выборок, зерно [`SEED`]; доля
//!   успешных), по сравнениям (`R = Σ плеча / Σ базы` по общим задачам — парный бутстреп задач;
//!   Δ доли успешных). Повторы задачи в плече усредняются до бутстрепа.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::eval::metrics::{BOOTSTRAP_M6, Estimate, SEED, estimate_with, ratio_estimate_with};

/// Предел одной строки транскрипта, байт: длиннее — пропускается (вложения, огромные выводы).
const LINE_MAX: usize = 64 * 1024 * 1024;
/// Срок запроса к серверу.
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// Окно выдачи без сессии по умолчанию (`--unattributed-days`), суток.
const UNATTRIBUTED_DAYS: u32 = 30;
/// Предел списка `GET /sessions` сервера: субагентов одной сессии и сессий обхода.
const SESSIONS_LIMIT: u32 = 500;
/// Признак `GET /sessions?parent=` в `/health.features` (M7 §5.8 п. 1).
const PARENT_FEATURE: &str = "sessions_parent";
/// Признак `GET /sessions/unattributed` (M6 §7.1).
const UNATTRIBUTED_FEATURE: &str = "unattributed";
/// Признак полей `hints_shown`, `hints_opened` сессии (M7.5 §8.8 п. 2).
const OPENED_FEATURE: &str = "sessions_opened";
/// Известные пары плеч §12: (база, плечо).
const KNOWN_PAIRS: [(&str, &str); 4] = [
    ("off", "memory"),
    ("nomap", "map"),
    ("noimpact", "impact"),
    ("holdout", "main"),
];

#[derive(clap::Args)]
pub struct AbArgs {
    /// Каталог транскриптов агента (*.jsonl, рекурсивно); читаются только поля usage
    #[arg(long)]
    pub transcripts: PathBuf,
    /// Метки прогонов: задача, плечо, повтор, сессия, pass|fail (eval/ab/runs.toml)
    #[arg(long)]
    pub runs: PathBuf,
    /// Адрес сервера для `GET /sessions/{id}` (токены памяти); без него память не считается
    #[arg(long)]
    pub server: Option<String>,
    /// Токен сервера (по умолчанию — ZAM_TOKEN)
    #[arg(long)]
    pub token: Option<String>,
    /// JSON-отчёт (каталог создаётся)
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Прогоны без журнала не ошибка: они перечисляются в `missing` и в агрегаты не входят
    #[arg(long)]
    pub allow_missing: bool,
    /// Окно раздела «Выдано без сессии», суток UTC (GET /sessions/unattributed?days=N)
    #[arg(long, default_value_t = UNATTRIBUTED_DAYS,
          value_parser = clap::value_parser!(u32).range(1..=366))]
    pub unattributed_days: u32,
}

/// Исход прогона.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Pass,
    Fail,
}

/// Агент, журнал которого разобран; задаёт и тариф оплачиваемого эквивалента.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum AgentKind {
    Claude,
    Codex,
    Kimi,
}

impl AgentKind {
    fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Kimi => "kimi",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLabel {
    task: String,
    arm: String,
    rep: u32,
    session: String,
    outcome: Outcome,
    /// Агент и тариф; без поля формат должен определяться по журналу однозначно.
    #[serde(default)]
    agent: Option<AgentKind>,
    /// Заметка владельца (в отчёт не идёт).
    #[serde(default)]
    #[allow(dead_code)]
    note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComparePair {
    base: String,
    arm: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunsFile {
    #[serde(default)]
    run: Vec<RunLabel>,
    #[serde(default)]
    compare: Vec<ComparePair>,
}

/// Токены и вызовы инструментов одной сессии по транскриптам.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub output: u64,
    pub tool_calls: u64,
}

impl Usage {
    fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.cache_read += o.cache_read;
        self.cache_creation += o.cache_creation;
        self.output += o.output;
        self.tool_calls += o.tool_calls;
    }

    fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_creation + self.output
    }

    /// Эквивалент в единицах свежего входного токена; у Claude тариф не назначен.
    fn equivalent(&self, agent: AgentKind) -> Option<f64> {
        let (r, w, o) = match agent {
            AgentKind::Kimi => (0.1, 1.0, 5.0),
            AgentKind::Codex => (0.05, 1.25, 5.0),
            AgentKind::Claude => return None,
        };
        Some(
            self.input as f64
                + r * self.cache_read as f64
                + w * self.cache_creation as f64
                + o * self.output as f64,
        )
    }
}

// ---- разбор строк: только нужные поля (остальное serde пропускает, не сохраняя) ----

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    message: Option<Message>,
    payload: Option<Payload>,
    /// Kimi: `usage.record.usage` и `context.append_loop_event.event`.
    usage: Option<KimiUsage>,
    event: Option<KimiEvent>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    usage: Option<ClaudeUsage>,
    #[serde(default)]
    content: Content,
}

/// `content` сообщения: массив блоков (читается только `type`) или строка (не читается).
#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Content {
    Blocks(Vec<Block>),
    #[default]
    #[serde(skip)]
    None,
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize, Clone, Copy, Default)]
struct ClaudeUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    info: Option<CodexInfo>,
}

#[derive(Deserialize)]
struct CodexInfo {
    total_token_usage: Option<CodexUsage>,
}

#[derive(Deserialize, Clone, Copy, Default)]
struct CodexUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "camelCase")]
struct KimiUsage {
    #[serde(default)]
    input_other: u64,
    #[serde(default)]
    input_cache_read: u64,
    #[serde(default)]
    input_cache_creation: u64,
    #[serde(default)]
    output: u64,
}

#[derive(Deserialize)]
struct KimiEvent {
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// Вызовы инструментов Codex — типы `response_item.payload.type`.
const CODEX_TOOL_ITEMS: [&str; 3] = ["function_call", "custom_tool_call", "local_shell_call"];

/// Учёт транскриптов всего каталога (ревью задачи 12, M1): каждая строка относится к **своей**
/// сессии (`sessionId` строки; без него — сессия файла: `session_meta` Codex, последняя
/// встреченная `sessionId`, иначе имя файла), сообщение Claude Code — один раз на пару (сессия,
/// `message.id`) по всему каталогу (одно сообщение в двух файлах — один раз).
#[derive(Default)]
struct Scan {
    /// (сессия, `message.id`) → usage (повтор строки сообщения — одна запись, большая).
    claude: HashMap<(String, String), ClaudeUsage>,
    /// Сессия → сообщения Claude Code без id и итоги Codex (сумма по файлам сессии).
    plain: HashMap<String, Usage>,
    /// Сессия → вызовы инструментов.
    tools: HashMap<String, u64>,
    /// Сессия → файлы с её строками.
    files: HashMap<String, BTreeSet<PathBuf>>,
    /// Сессия → форматы, обнаруженные по содержимому (для выбора тарифа без поля `agent`).
    formats: HashMap<String, BTreeSet<AgentKind>>,
}

/// Итог разбора сессии.
#[derive(Debug, Clone, Default)]
struct SessionUsage {
    usage: Usage,
    files: usize,
    formats: BTreeSet<AgentKind>,
}

/// Состояние разбора одного файла.
struct FileState {
    path: PathBuf,
    /// Сессия файла для строк без `sessionId`.
    current: Option<String>,
    /// Codex: сессия → последний накопленный итог в этом файле.
    codex: HashMap<String, CodexUsage>,
}

/// `<...>/sessions/<проект>/<сессия>/agents/<агент>/wire.jsonl` → `<сессия>`.
fn kimi_session(path: &Path) -> Option<String> {
    if path.file_name()?.to_str()? != "wire.jsonl" {
        return None;
    }
    let agent = path.parent()?;
    if agent.parent()?.file_name()?.to_str()? != "agents" {
        return None;
    }
    let session = agent.parent()?.parent()?;
    if session.parent()?.parent()?.file_name()?.to_str()? != "sessions" {
        return None;
    }
    Some(session.file_name()?.to_string_lossy().into_owned())
}

impl FileState {
    fn new(path: &Path) -> FileState {
        FileState {
            path: path.to_path_buf(),
            current: kimi_session(path),
            codex: HashMap::new(),
        }
    }

    fn fallback(&self) -> String {
        self.current.clone().unwrap_or_else(|| {
            self.path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
    }
}

fn claude_usage(u: &ClaudeUsage) -> Usage {
    Usage {
        input: u.input_tokens,
        cache_read: u.cache_read_input_tokens,
        cache_creation: u.cache_creation_input_tokens,
        output: u.output_tokens,
        tool_calls: 0,
    }
}

fn kimi_usage(u: &KimiUsage) -> Usage {
    Usage {
        input: u.input_other,
        cache_read: u.input_cache_read,
        cache_creation: u.input_cache_creation,
        output: u.output,
        tool_calls: 0,
    }
}

impl Scan {
    fn touch(&mut self, session: &str, f: &FileState) {
        self.files
            .entry(session.to_string())
            .or_default()
            .insert(f.path.clone());
    }

    fn format(&mut self, session: &str, agent: AgentKind) {
        self.formats
            .entry(session.to_string())
            .or_default()
            .insert(agent);
    }

    fn line(&mut self, f: &mut FileState, l: Line) {
        if let Some(s) = &l.session_id {
            f.current = Some(s.clone());
        }
        if let (Some("session_meta"), Some(id)) = (
            l.kind.as_deref(),
            l.payload.as_ref().and_then(|p| p.id.clone()),
        ) {
            f.current = Some(id);
        }
        let session = l.session_id.clone().unwrap_or_else(|| f.fallback());
        if let Some(m) = l.message {
            let mut counted = false;
            if let Content::Blocks(b) = &m.content {
                let n = b
                    .iter()
                    .filter(|x| x.kind.as_deref() == Some("tool_use"))
                    .count() as u64;
                if n > 0 {
                    *self.tools.entry(session.clone()).or_default() += n;
                    counted = true;
                }
            }
            if let Some(u) = m.usage {
                match m.id {
                    Some(id) => {
                        let e = self.claude.entry((session.clone(), id)).or_default();
                        if u.output_tokens >= e.output_tokens {
                            *e = u;
                        }
                    }
                    None => self
                        .plain
                        .entry(session.clone())
                        .or_default()
                        .add(&claude_usage(&u)),
                }
                counted = true;
            }
            if counted {
                self.format(&session, AgentKind::Claude);
                self.touch(&session, f);
            }
        }
        if let Some(p) = l.payload {
            match (l.kind.as_deref(), p.kind.as_deref()) {
                (Some("event_msg"), Some("token_count")) => {
                    if let Some(t) = p.info.and_then(|i| i.total_token_usage) {
                        f.codex.insert(session.clone(), t);
                        self.format(&session, AgentKind::Codex);
                        self.touch(&session, f);
                    }
                }
                (Some("response_item"), Some(k)) if CODEX_TOOL_ITEMS.contains(&k) => {
                    *self.tools.entry(session.clone()).or_default() += 1;
                    self.format(&session, AgentKind::Codex);
                    self.touch(&session, f);
                }
                _ => {}
            }
        }
        if l.kind.as_deref() == Some("usage.record")
            && let Some(u) = l.usage
        {
            self.plain
                .entry(session.clone())
                .or_default()
                .add(&kimi_usage(&u));
            self.format(&session, AgentKind::Kimi);
            self.touch(&session, f);
        }
        if l.kind.as_deref() == Some("context.append_loop_event")
            && l.event.and_then(|e| e.kind).as_deref() == Some("tool.call")
        {
            *self.tools.entry(session.clone()).or_default() += 1;
            self.format(&session, AgentKind::Kimi);
            self.touch(&session, f);
        }
    }

    /// Конец файла: итоги Codex файла — в сумму сессии.
    fn end(&mut self, f: FileState) {
        for (s, c) in f.codex {
            self.plain.entry(s).or_default().add(&Usage {
                input: c.input_tokens.saturating_sub(c.cached_input_tokens),
                cache_read: c.cached_input_tokens,
                cache_creation: 0,
                output: c.output_tokens,
                tool_calls: 0,
            });
        }
    }

    fn finish(self) -> BTreeMap<String, SessionUsage> {
        let mut out: BTreeMap<String, SessionUsage> = BTreeMap::new();
        for ((s, _), u) in &self.claude {
            out.entry(s.clone())
                .or_default()
                .usage
                .add(&claude_usage(u));
        }
        for (s, u) in &self.plain {
            out.entry(s.clone()).or_default().usage.add(u);
        }
        for (s, n) in &self.tools {
            out.entry(s.clone()).or_default().usage.tool_calls += n;
        }
        for (s, f) in &self.files {
            out.entry(s.clone()).or_default().files = f.len();
        }
        for (s, formats) in self.formats {
            out.entry(s).or_default().formats = formats;
        }
        out
    }

    /// Файл: строки читаются потоком; битая или слишком длинная строка пропускается.
    fn file(&mut self, p: &Path) -> Result<()> {
        let fh = fs::File::open(p).with_context(|| format!("транскрипт {}", p.display()))?;
        let mut r = BufReader::new(fh);
        let mut st = FileState::new(p);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if r.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
            if buf.len() > LINE_MAX {
                continue;
            }
            if let Ok(l) = serde_json::from_slice::<Line>(&buf) {
                self.line(&mut st, l);
            }
        }
        self.end(st);
        Ok(())
    }
}

/// Файлы `*.jsonl` каталога (рекурсивно), по пути.
fn jsonl_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).with_context(|| format!("каталог {}", d.display()))? {
            let p = e?.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Учёт по сессиям: токены, число файлов и обнаруженные форматы.
fn transcripts(dir: &Path) -> Result<BTreeMap<String, SessionUsage>> {
    let mut scan = Scan::default();
    for p in jsonl_files(dir)? {
        scan.file(&p)?;
    }
    Ok(scan.finish())
}

/// Сумма `tokens` сессии по всем событиям.
fn tokens_of(session: &Value) -> u64 {
    session["tokens"]
        .as_object()
        .map(|m| m.values().filter_map(|e| e["tokens"].as_u64()).sum())
        .unwrap_or(0)
}

/// Потомки сессии `id` среди `list` без неё самой и без повторов id. `walk` — список всех сессий
/// (обход старого сервера): потомки ищутся по `parent_id` вглубь (субагенты субагентов), цикл
/// конечен; иначе `list` — уже ответ `?parent=` (сервер отдаёт потомков) и только чистится.
fn descendants(id: &str, list: &[Value], walk: bool) -> Vec<Value> {
    let sid = |s: &Value| s["id"].as_str().unwrap_or_default().to_string();
    let mut seen: BTreeSet<String> = BTreeSet::from([id.to_string()]);
    if !walk {
        return list
            .iter()
            .filter(|s| seen.insert(sid(s)))
            .cloned()
            .collect();
    }
    let mut out = Vec::new();
    let mut frontier = vec![id.to_string()];
    while let Some(p) = frontier.pop() {
        for s in list
            .iter()
            .filter(|s| s["parent_id"].as_str() == Some(p.as_str()))
        {
            let k = sid(s);
            if seen.insert(k.clone()) {
                frontier.push(k);
                out.push(s.clone());
            }
        }
    }
    out
}

/// `items` ответа-списка сервера.
fn items_of(text: &str, what: &str) -> Result<Vec<Value>> {
    let v: Value = serde_json::from_str(text).with_context(|| format!("GET {what}: не JSON"))?;
    Ok(v["items"].as_array().cloned().unwrap_or_default())
}

/// Память прогона с сервера: сессия и её субагенты.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RunMemory {
    /// Токены сессии по всем событиям.
    session: u64,
    /// Число субагентов сессии.
    subagents: u64,
    /// Токены субагентов.
    subagent_tokens: u64,
    holdout: bool,
    /// Подсказки сессии с субагентами (M7.5 §8.8 п. 2): `(открыто, показано)`; `None` — у сервера
    /// нет полей `hints_*` (без признака `sessions_opened`).
    hints: Option<(u64, u64)>,
}

/// Подсказки сессий `list` (M7.5 §8.8 п. 2): `(Σ hints_opened, Σ hints_shown)`; у сессии нет полей
/// (сервер без признака `sessions_opened`) — `None`.
fn hints_of<'a>(list: impl IntoIterator<Item = &'a Value>) -> Option<(u64, u64)> {
    let mut sum = (0, 0);
    for s in list {
        sum.0 += s["hints_opened"].as_u64()?;
        sum.1 += s["hints_shown"].as_u64()?;
    }
    Some(sum)
}

/// Сервер памяти прогонов (`--server`): возможности из `/health`, сессии и субагенты прогонов,
/// выдача без сессии (M7 §5.8 п. 4); предупреждения — в отчёт.
struct Server {
    agent: ureq::Agent,
    base: String,
    token: String,
    /// `features` из `GET /health` (у сервера до M6 поля нет — пусто); `None` — `/health` не
    /// ответил: возможности неизвестны.
    features: Option<BTreeSet<String>>,
    /// Субагенты — `GET /sessions?parent=`; `false` — обходом списка ([`Server::listed`]).
    by_parent: bool,
    /// Сессии обхода `GET /sessions?limit=500&tokens=true` (читаются один раз).
    listed: Option<Vec<Value>>,
    warnings: Vec<String>,
}

impl Server {
    fn connect(agent: ureq::Agent, base: &str, token: String) -> Server {
        let mut s = Server {
            agent,
            base: base.trim_end_matches('/').to_string(),
            token,
            features: None,
            by_parent: true,
            listed: None,
            warnings: Vec::new(),
        };
        // сеть или не JSON — возможности неизвестны: решают ответы самих запросов
        s.features = match s.get("/api/v1/health") {
            Ok((200, text)) => serde_json::from_str::<Value>(&text).ok().map(|v| {
                v["features"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f.as_str().map(str::to_string))
                    .collect()
            }),
            _ => None,
        };
        s.by_parent = s.has(PARENT_FEATURE) != Some(false);
        s
    }

    /// Признак `f` сервера; `None` — возможности неизвестны.
    fn has(&self, f: &str) -> Option<bool> {
        self.features.as_ref().map(|x| x.contains(f))
    }

    /// `GET <path>` с токеном: (HTTP-статус, тело).
    fn get(&self, path: &str) -> Result<(u16, String)> {
        let url = format!("{}{path}", self.base);
        let mut r = self
            .agent
            .get(&url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .call()
            .with_context(|| format!("GET {url}"))?;
        let st = r.status().as_u16();
        Ok((st, r.body_mut().read_to_string()?))
    }

    /// Память прогона сессии `id`: `GET /sessions/{id}` (404 — плечо без памяти: 0) и субагенты.
    fn run(&mut self, id: &str) -> Result<RunMemory> {
        let path = format!("/api/v1/sessions/{}", encode_segment(id));
        let (st, text) = self.get(&path)?;
        let (session, holdout, own) = match st {
            200 => {
                let v: Value =
                    serde_json::from_str(&text).with_context(|| format!("GET {path}: не JSON"))?;
                (
                    tokens_of(&v),
                    v["holdout"].as_bool() == Some(true),
                    hints_of([&v]),
                )
            }
            // плечо без памяти: подсказок не было — если сервер их считает
            404 => (
                0,
                false,
                (self.has(OPENED_FEATURE) != Some(false)).then_some((0, 0)),
            ),
            _ => bail!("GET {path}: HTTP {st}: {text}"),
        };
        let subs = self.subagents(id)?;
        let hints = own
            .zip(hints_of(&subs))
            .map(|(a, b)| (a.0 + b.0, a.1 + b.1));
        // в пределе списка сервера часть субагентов могла не войти (ревью задачи 9, Minor 6)
        if subs.len() >= SESSIONS_LIMIT as usize {
            self.warnings.push(format!(
                "у сессии {id} субагентов не меньше {SESSIONS_LIMIT} (предел GET /sessions): \
                 память прогона может быть неполной"
            ));
        }
        Ok(RunMemory {
            session,
            subagents: subs.len() as u64,
            subagent_tokens: subs.iter().map(tokens_of).sum(),
            holdout,
            hints,
        })
    }

    /// Сессии субагентов сессии `id` и их субагентов: `GET /sessions?parent=` (сервер отдаёт
    /// потомков); сервер без параметра (400) или без признака — обход списка. Сама сессия
    /// (самоссылка `parent_id = id`) и повторы id не прибавляются.
    fn subagents(&mut self, id: &str) -> Result<Vec<Value>> {
        if self.by_parent {
            let path = format!(
                "/api/v1/sessions?parent={}&tokens=true&limit={SESSIONS_LIMIT}",
                encode_segment(id)
            );
            let (st, text) = self.get(&path)?;
            match st {
                200 => return Ok(descendants(id, &items_of(&text, &path)?, false)),
                // `ListQuery` старого сервера разбирается строго: неизвестный `parent` — 400
                400 => self.by_parent = false,
                _ => bail!("GET {path}: HTTP {st}: {text}"),
            }
        }
        Ok(descendants(id, self.listed()?, true))
    }

    /// Сессии обхода `GET /sessions?limit=500&tokens=true` — один запрос на отчёт и одно
    /// предупреждение (субагенты сессий старше 500 последних не найдутся).
    fn listed(&mut self) -> Result<&[Value]> {
        if self.listed.is_none() {
            let why = match self.has(PARENT_FEATURE) {
                Some(false) => format!("сервер без признака {PARENT_FEATURE} в /health.features"),
                _ => format!(
                    "сервер ответил 400 на GET /sessions?parent= (признак {PARENT_FEATURE} неизвестен)"
                ),
            };
            let path = format!("/api/v1/sessions?limit={SESSIONS_LIMIT}&tokens=true");
            let (st, text) = self.get(&path)?;
            let list = if st == 200 {
                self.warnings.push(format!(
                    "{why}: субагенты прогонов найдены обходом GET /sessions?limit={SESSIONS_LIMIT}\
                     &tokens=true по parent_id — субагенты сессий старше {SESSIONS_LIMIT} последних \
                     не учтены; обновите zam-server"
                ));
                items_of(&text, &path)?
            } else {
                self.warnings.push(format!(
                    "{why}; обход GET /sessions?limit={SESSIONS_LIMIT}&tokens=true — HTTP {st}: \
                     субагенты прогонов не учтены"
                ));
                Vec::new()
            };
            self.listed = Some(list);
        }
        Ok(self.listed.as_deref().unwrap_or_default())
    }

    /// Выдача без сессии за `days` суток: `{days, calls, tokens, by_event: {событие: {calls,
    /// tokens}}}`; сервер без маршрута (признака нет или 404 — до M6) — `None` с предупреждением.
    fn unattributed(&mut self, days: u32) -> Result<Option<Value>> {
        let missing = |why: &str| {
            format!(
                "выдача без сессии не посчитана: {why} — нужен сервер с GET /sessions/unattributed \
                 (M6, признак {UNATTRIBUTED_FEATURE})"
            )
        };
        if self.has(UNATTRIBUTED_FEATURE) == Some(false) {
            let w = missing(&format!("в /health.features нет {UNATTRIBUTED_FEATURE}"));
            self.warnings.push(w);
            return Ok(None);
        }
        let path = format!("/api/v1/sessions/unattributed?days={days}");
        let (st, text) = self.get(&path)?;
        match st {
            200 => {}
            404 => {
                self.warnings.push(missing("сервер ответил 404"));
                return Ok(None);
            }
            _ => bail!("GET {path}: HTTP {st}: {text}"),
        }
        let mut by: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for r in items_of(&text, &path)? {
            let e = by
                .entry(r["event"].as_str().unwrap_or("?").to_string())
                .or_default();
            e.0 += r["calls"].as_u64().unwrap_or(0);
            e.1 += r["tokens"].as_u64().unwrap_or(0);
        }
        let (calls, tokens) = by.values().fold((0, 0), |a, v| (a.0 + v.0, a.1 + v.1));
        let by_event: serde_json::Map<String, Value> = by
            .into_iter()
            .map(|(e, (c, t))| (e, json!({"calls": c, "tokens": t})))
            .collect();
        Ok(Some(json!({
            "days": days,
            "calls": calls,
            "tokens": tokens,
            "by_event": by_event,
        })))
    }
}

/// Процентное кодирование сегмента пути (id сессии).
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Прогон отчёта.
#[derive(Debug, Clone, Serialize)]
struct RunRow {
    task: String,
    arm: String,
    rep: u32,
    session: String,
    outcome: Outcome,
    agent: AgentKind,
    transcripts: usize,
    input: u64,
    cache_read: u64,
    cache_creation: u64,
    output: u64,
    total: u64,
    tool_calls: u64,
    /// Стоимость в единицах свежего входного токена; `null` — тариф не назначен (Claude).
    equivalent: Option<f64>,
    /// Выдано памятью сессии и её субагентам; `null` — без `--server`.
    memory: Option<u64>,
    /// Выдано памятью только сессии (`GET /sessions/{id}`, как в отчётах 0.0.14).
    memory_session: Option<u64>,
    /// Субагентов сессии на сервере.
    subagents: Option<u64>,
    holdout: Option<bool>,
    /// Подсказок показано сессии и её субагентам (M7.5 §8.8 п. 2); `null` — без `--server` или
    /// сервер без признака `sessions_opened`.
    hints_shown: Option<u64>,
    /// Из них открыто агентом.
    hints_opened: Option<u64>,
}

/// Метрики прогона по имени (`input`, …, `pass`).
fn metric(r: &RunRow, name: &str) -> f64 {
    match name {
        "input" => r.input as f64,
        "cache_read" => r.cache_read as f64,
        "cache_creation" => r.cache_creation as f64,
        "output" => r.output as f64,
        "total" => r.total as f64,
        "tool_calls" => r.tool_calls as f64,
        "memory" => r.memory.unwrap_or(0) as f64,
        "memory_session" => r.memory_session.unwrap_or(0) as f64,
        "pass" => f64::from(u8::from(r.outcome == Outcome::Pass)),
        _ => unreachable!("метрика {name}"),
    }
}

const METRICS: [&str; 8] = [
    "input",
    "cache_read",
    "cache_creation",
    "output",
    "total",
    "tool_calls",
    "memory",
    "memory_session",
];

/// Среднее метрики по повторам задачи в плече: задача → значение.
fn per_task(rows: &[&RunRow], name: &str) -> BTreeMap<String, f64> {
    let mut acc: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    for r in rows {
        let e = acc.entry(r.task.clone()).or_default();
        e.0 += metric(r, name);
        e.1 += 1;
    }
    acc.into_iter()
        .map(|(k, (s, n))| (k, s / n as f64))
        .collect()
}

/// Средний эквивалент по повторам, только среди прогонов с назначенным тарифом.
fn equivalent_per_task(rows: &[&RunRow]) -> BTreeMap<String, f64> {
    let mut acc: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    for r in rows {
        if let Some(v) = r.equivalent {
            let e = acc.entry(r.task.clone()).or_default();
            e.0 += v;
            e.1 += 1;
        }
    }
    acc.into_iter()
        .map(|(k, (s, n))| (k, s / n as f64))
        .collect()
}

/// Доля открытых подсказок плеча (M7.5 §8.8 п. 2): суммы по прогонам с данными сервера —
/// `{runs, shown, opened, share}` (`share` — `opened / shown`, без показов — `null`); ни у одного
/// прогона данных нет (без `--server`, сервер без признака) — `null`.
fn opened_json(rows: &[&RunRow]) -> Value {
    let with: Vec<(u64, u64)> = rows
        .iter()
        .filter_map(|r| r.hints_opened.zip(r.hints_shown))
        .collect();
    if with.is_empty() {
        return Value::Null;
    }
    let (opened, shown) = with
        .iter()
        .fold((0u64, 0u64), |a, (o, s)| (a.0 + o, a.1 + s));
    let share = (shown > 0).then(|| opened as f64 / shown as f64);
    json!({"runs": with.len(), "shown": shown, "opened": opened, "share": share})
}

/// Доля открытых строкой: «N/M (p %)», без показов — «0/0», без данных — «—».
fn opened_text(o: &Value) -> String {
    match (
        o["opened"].as_u64(),
        o["shown"].as_u64(),
        o["share"].as_f64(),
    ) {
        (Some(n), Some(m), Some(p)) => format!("{n}/{m} ({:.0} %)", p * 100.0),
        (Some(n), Some(m), None) => format!("{n}/{m}"),
        _ => "—".to_string(),
    }
}

fn arm_json(rows: &[&RunRow]) -> Value {
    let tasks: BTreeSet<&str> = rows.iter().map(|r| r.task.as_str()).collect();
    let mut sum = serde_json::Map::new();
    let mut avg = serde_json::Map::new();
    for m in METRICS {
        let s: f64 = rows.iter().map(|r| metric(r, m)).sum();
        sum.insert(m.into(), json!(s as u64));
        let v: Vec<f64> = per_task(rows, m).into_values().collect();
        avg.insert(m.into(), json!(estimate_with(&v, BOOTSTRAP_M6)));
    }
    let equivalent = equivalent_per_task(rows);
    let equivalent_runs = rows.iter().filter(|r| r.equivalent.is_some()).count();
    sum.insert(
        "equivalent".into(),
        if equivalent_runs == 0 {
            Value::Null
        } else {
            json!(rows.iter().filter_map(|r| r.equivalent).sum::<f64>())
        },
    );
    avg.insert(
        "equivalent".into(),
        if equivalent.is_empty() {
            Value::Null
        } else {
            json!(estimate_with(
                &equivalent.into_values().collect::<Vec<_>>(),
                BOOTSTRAP_M6
            ))
        },
    );
    let pass: Vec<f64> = per_task(rows, "pass").into_values().collect();
    json!({
        "runs": rows.len(),
        "tasks": tasks.len(),
        "equivalent_runs": equivalent_runs,
        "sum": sum,
        "per_task": avg,
        "pass_rate": estimate_with(&pass, BOOTSTRAP_M6),
        "opened": opened_json(rows),
    })
}

/// Сравнение `arm` с `base` по общим задачам: `R` по метрикам (парный бутстреп задач) и Δ доли
/// успешных (бутстреп разностей по задачам).
fn compare_json(base: &str, arm: &str, rows: &[RunRow]) -> Option<Value> {
    let of = |a: &str| -> Vec<&RunRow> { rows.iter().filter(|r| r.arm == a).collect() };
    let (b, a) = (of(base), of(arm));
    let bt: BTreeMap<String, f64> = per_task(&b, "total");
    let common: Vec<String> = per_task(&a, "total")
        .into_keys()
        .filter(|t| bt.contains_key(t))
        .collect();
    if common.is_empty() {
        return None;
    }
    let ratio = |m: &str| -> Option<Estimate> {
        let (pa, pb) = (per_task(&a, m), per_task(&b, m));
        let pairs: Vec<(f64, f64)> = common.iter().map(|t| (pa[t], pb[t])).collect();
        ratio_estimate_with(&pairs, BOOTSTRAP_M6, SEED)
    };
    let (ea, eb) = (equivalent_per_task(&a), equivalent_per_task(&b));
    let equivalent_pairs: Vec<(f64, f64)> = common
        .iter()
        .filter_map(|t| ea.get(t).zip(eb.get(t)).map(|(a, b)| (*a, *b)))
        .collect();
    let r_equivalent = ratio_estimate_with(&equivalent_pairs, BOOTSTRAP_M6, SEED);
    let (pa, pb) = (per_task(&a, "pass"), per_task(&b, "pass"));
    let d: Vec<f64> = common.iter().map(|t| pa[t] - pb[t]).collect();
    Some(json!({
        "base": base,
        "arm": arm,
        "tasks": common.len(),
        "r_total": ratio("total"),
        "r_input": ratio("input"),
        "r_cache_read": ratio("cache_read"),
        "r_output": ratio("output"),
        "r_tool_calls": ratio("tool_calls"),
        "r_equivalent": r_equivalent,
        "equivalent_tasks": equivalent_pairs.len(),
        "d_pass_rate": estimate_with(&d, BOOTSTRAP_M6),
    }))
}

/// Пары сравнения: заданные в `runs.toml`, иначе известные пары §12, иначе единственная пара.
fn pairs(file: &RunsFile, arms: &BTreeSet<String>) -> Vec<(String, String)> {
    if !file.compare.is_empty() {
        return file
            .compare
            .iter()
            .map(|c| (c.base.clone(), c.arm.clone()))
            .collect();
    }
    let known: Vec<(String, String)> = KNOWN_PAIRS
        .iter()
        .filter(|(b, a)| arms.contains(*b) && arms.contains(*a))
        .map(|(b, a)| (b.to_string(), a.to_string()))
        .collect();
    if !known.is_empty() || arms.len() != 2 {
        return known;
    }
    let mut it = arms.iter();
    let (x, y) = (it.next().unwrap().clone(), it.next().unwrap().clone());
    vec![(x, y)]
}

fn load_runs(p: &Path) -> Result<RunsFile> {
    let text = fs::read_to_string(p).with_context(|| format!("метки {}", p.display()))?;
    let f: RunsFile = toml::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
    let mut seen = BTreeSet::new();
    for r in &f.run {
        if !seen.insert((r.task.clone(), r.arm.clone(), r.rep)) {
            bail!(
                "{}: повтор прогона task={} arm={} rep={}",
                p.display(),
                r.task,
                r.arm,
                r.rep
            );
        }
    }
    Ok(f)
}

/// Оценка с интервалом, `prec` знаков; не посчитана (`null`: пустой знаменатель) — «—».
fn est_p(e: &Value, prec: usize) -> String {
    match (e["mean"].as_f64(), e["lo"].as_f64(), e["hi"].as_f64()) {
        (Some(m), Some(lo), Some(hi)) => format!("{m:.prec$} [{lo:.prec$}–{hi:.prec$}]"),
        _ => "—".to_string(),
    }
}

fn est(e: &Value) -> String {
    est_p(e, 3)
}

fn est0(e: &Value) -> String {
    est_p(e, 0)
}

/// Несогласованность меток и сервера (ревью задачи 12, M3): плечо `holdout` без метки
/// контрольной группы на сервере, `main` — с ней, у плеча `off` выдача памяти больше 0.
fn consistency_warnings(rows: &[RunRow]) -> Vec<String> {
    let mut out = Vec::new();
    for r in rows {
        let who = format!("{} {} rep {} ({})", r.task, r.arm, r.rep, r.session);
        match (r.arm.as_str(), r.holdout, r.memory) {
            ("holdout", Some(false), _) => {
                out.push(format!("{who}: плечо holdout, а у сессии holdout = false"))
            }
            ("main", Some(true), _) => {
                out.push(format!("{who}: плечо main, а у сессии holdout = true"))
            }
            ("off", _, Some(m)) if m > 0 => {
                out.push(format!("{who}: плечо off, а память выдала {m} токенов"))
            }
            _ => {}
        }
    }
    out
}

fn markdown(j: &Value) -> String {
    let mut s = format!(
        "# Агентный A/B (M6 §12)\n\nпрогонов {}, задач {}; интервалы — 95 % бутстреп задач \
         ({BOOTSTRAP_M6} выборок); память — сессия с субагентами, память сессии — без них\n\n\
         ## Плечи (среднее на задачу)\n\n\
         | плечо | прогонов | задач | вход | кэш чтение | кэш запись | выход | всего | эквивалент | \
         память | память сессии | инструменты | доля успешных | открыто |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
        j["runs"], j["tasks"]
    );
    if let Some(arms) = j["arms"].as_object() {
        for (name, a) in arms {
            let pt = &a["per_task"];
            s.push_str(&format!(
                "| {name} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                a["runs"],
                a["tasks"],
                est0(&pt["input"]),
                est0(&pt["cache_read"]),
                est0(&pt["cache_creation"]),
                est0(&pt["output"]),
                est0(&pt["total"]),
                est0(&pt["equivalent"]),
                est0(&pt["memory"]),
                est0(&pt["memory_session"]),
                est(&pt["tool_calls"]),
                est(&a["pass_rate"]),
                opened_text(&a["opened"]),
            ));
        }
    }
    let cmp = j["compare"].as_array().cloned().unwrap_or_default();
    if !cmp.is_empty() {
        s.push_str("\n## Сравнения\n\n");
        for c in &cmp {
            let (a, b) = (
                c["arm"].as_str().unwrap_or(""),
                c["base"].as_str().unwrap_or(""),
            );
            s.push_str(&format!(
                "- R {a} / {b} (задач {}): всего {}, вход {}, кэш чтение {}, выход {}, \
                 инструменты {}, эквивалент {} (задач с тарифом {}); Δ доли успешных {}\n",
                c["tasks"],
                est(&c["r_total"]),
                est(&c["r_input"]),
                est(&c["r_cache_read"]),
                est(&c["r_output"]),
                est(&c["r_tool_calls"]),
                est(&c["r_equivalent"]),
                c["equivalent_tasks"],
                est(&c["d_pass_rate"]),
            ));
        }
    }
    let u = &j["unattributed"];
    if u.is_object() {
        s.push_str(&format!("\n## Выдано без сессии за {} сут.\n\n", u["days"]));
        match u["by_event"].as_object().filter(|m| !m.is_empty()) {
            None => s.push_str("Вне плеч и прогонов: выдачи без сессии нет.\n"),
            Some(by) => {
                s.push_str(&format!(
                    "Вне плеч и прогонов — MCP без привязки к сессии агента \
                     (`GET /sessions/unattributed`): вызовов {}, токенов {}.\n\n\
                     | событие | вызовов | токенов |\n|---|---|---|\n",
                    u["calls"], u["tokens"]
                ));
                for (event, v) in by {
                    s.push_str(&format!("| {event} | {} | {} |\n", v["calls"], v["tokens"]));
                }
            }
        }
    }
    let missing = j["missing"].as_array().cloned().unwrap_or_default();
    if !missing.is_empty() {
        s.push_str("\n## Без журнала (в агрегаты не вошли)\n\n");
        for m in &missing {
            s.push_str(&format!(
                "- {} {} rep {}: сессия {}\n",
                m["task"].as_str().unwrap_or(""),
                m["arm"].as_str().unwrap_or(""),
                m["rep"],
                m["session"].as_str().unwrap_or("")
            ));
        }
    }
    let warnings = j["warnings"].as_array().cloned().unwrap_or_default();
    if !warnings.is_empty() {
        s.push_str("\n## Предупреждения\n\n");
        for w in warnings.iter().filter_map(Value::as_str) {
            s.push_str(&format!("- {w}\n"));
        }
    }
    s
}

pub fn main(a: AbArgs) -> Result<()> {
    let file = load_runs(&a.runs)?;
    if file.run.is_empty() {
        bail!("{}: нет ни одного [[run]]", a.runs.display());
    }
    let usage = transcripts(&a.transcripts)?;
    let mut server = match &a.server {
        Some(url) => {
            let token = a
                .token
                .clone()
                .or_else(|| std::env::var("ZAM_TOKEN").ok())
                .filter(|t| !t.trim().is_empty())
                .context("--server: нужен токен (--token или ZAM_TOKEN)")?;
            Some(Server::connect(
                crate::smoke::agent_with(HTTP_TIMEOUT),
                url,
                token,
            ))
        }
        None => None,
    };
    let mut rows: Vec<RunRow> = Vec::with_capacity(file.run.len());
    // прогоны без журнала (ревью задачи 12, I3): в агрегаты не входят, перечисляются отдельно
    let mut missing: Vec<Value> = Vec::new();
    for r in &file.run {
        let Some(found) = usage.get(&r.session).filter(|s| s.files > 0) else {
            missing.push(json!({"task": r.task, "arm": r.arm, "rep": r.rep,
                                "session": r.session, "outcome": r.outcome}));
            continue;
        };
        let agent = match (r.agent, found.formats.len()) {
            (Some(agent), _) => agent,
            (None, 1) => *found.formats.iter().next().unwrap(),
            _ => bail!(
                "сессия {}: формат журнала неоднозначен (обнаружено: {}); задайте в [[run]] \
                 agent = \"kimi\"|\"codex\"|\"claude\"",
                r.session,
                if found.formats.is_empty() {
                    "нет".to_string()
                } else {
                    found
                        .formats
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        };
        let u = found.usage;
        let mem = match server.as_mut() {
            Some(s) => Some(s.run(&r.session)?),
            None => None,
        };
        rows.push(RunRow {
            task: r.task.clone(),
            arm: r.arm.clone(),
            rep: r.rep,
            session: r.session.clone(),
            outcome: r.outcome,
            agent,
            transcripts: found.files,
            input: u.input,
            cache_read: u.cache_read,
            cache_creation: u.cache_creation,
            output: u.output,
            total: u.total(),
            tool_calls: u.tool_calls,
            equivalent: u.equivalent(agent),
            memory: mem.map(|m| m.session + m.subagent_tokens),
            memory_session: mem.map(|m| m.session),
            subagents: mem.map(|m| m.subagents),
            holdout: mem.map(|m| m.holdout),
            hints_shown: mem.and_then(|m| m.hints).map(|h| h.1),
            hints_opened: mem.and_then(|m| m.hints).map(|h| h.0),
        });
    }
    let mut warnings: Vec<String> = consistency_warnings(&rows);
    if !missing.is_empty() && !a.allow_missing {
        let ids: Vec<&str> = missing
            .iter()
            .filter_map(|m| m["session"].as_str())
            .collect();
        bail!(
            "нет журнала у {} прогонов: {} — проверьте id сессий и --transcripts \
             (--allow-missing — отчёт без них)",
            ids.len(),
            ids.join(", ")
        );
    }
    let arms: BTreeSet<String> = rows.iter().map(|r| r.arm.clone()).collect();
    let tasks: BTreeSet<&str> = rows.iter().map(|r| r.task.as_str()).collect();
    let mut arms_j = serde_json::Map::new();
    for arm in &arms {
        let rs: Vec<&RunRow> = rows.iter().filter(|r| &r.arm == arm).collect();
        arms_j.insert(arm.clone(), arm_json(&rs));
    }
    let mut cmp = Vec::new();
    for (b, x) in pairs(&file, &arms) {
        match compare_json(&b, &x, &rows) {
            Some(c) => cmp.push(c),
            None => warnings.push(format!("сравнение {x} / {b}: нет общих задач")),
        }
    }
    // выдача без сессии — вне плеч (M7 §5.8 п. 4): ни в один прогон она не попала
    let unattributed = match server.as_mut() {
        Some(s) => s.unattributed(a.unattributed_days)?,
        None => None,
    };
    if let Some(u) = &unattributed
        && u["tokens"].as_u64().is_some_and(|t| t > 0)
    {
        warnings.push(format!(
            "часть выдачи памяти не отнесена к прогонам: MCP без сессии — вызовов {}, токенов {} \
             за {} сут. (раздел «Выдано без сессии»; MCP через zam mcp передаёт сессию агента)",
            u["calls"], u["tokens"], u["days"]
        ));
    }
    if let Some(s) = server.as_mut() {
        warnings.append(&mut s.warnings);
    }
    let j = json!({
        "runs": rows.len(),
        "tasks": tasks.len(),
        "bootstrap": BOOTSTRAP_M6,
        "seed": SEED,
        "run": rows,
        "arms": arms_j,
        "compare": cmp,
        "unattributed": unattributed,
        "missing": missing,
        "warnings": warnings,
    });
    print!("{}", markdown(&j));
    for w in &warnings {
        eprintln!("предупреждение: {w}");
    }
    if let Some(out) = &a.out {
        if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(d)?;
        }
        fs::write(out, serde_json::to_string_pretty(&j)? + "\n")
            .with_context(|| format!("отчёт {}", out.display()))?;
        println!("\nотчёт: {}", out.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> Line {
        serde_json::from_str(s).unwrap()
    }

    /// Строки одного «файла» `name`.
    fn scan_file(scan: &mut Scan, name: &str, lines: &[String]) {
        let mut f = FileState::new(Path::new(name));
        for l in lines {
            scan.line(&mut f, line(l));
        }
        scan.end(f);
    }

    fn claude(session: &str, msg: &str, out: u64, block: &str) -> String {
        format!(
            r#"{{"type":"assistant","sessionId":"{session}","message":{{"id":"{msg}","usage":{{"input_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":5,"output_tokens":{out}}},"content":[{{"type":"{block}","text":"x"}}]}}}}"#
        )
    }

    /// Сообщение — один раз на (сессию, id) по всему каталогу; строка относится к своей
    /// `sessionId`, а не к сессии файла.
    #[test]
    fn claude_dedup_by_session_and_message_id() {
        let mut sc = Scan::default();
        scan_file(
            &mut sc,
            "a.jsonl",
            &[
                claude("s", "m", 6, "text"),
                claude("s", "m", 6, "tool_use"),
                r#"{"type":"user","sessionId":"s","message":{"role":"user","content":"строка"}}"#
                    .to_string(),
                // чужая сессия в том же файле
                claude("t", "m", 1, "text"),
            ],
        );
        // то же сообщение в другом файле (копия журнала, resume) — не повторяется
        scan_file(&mut sc, "b.jsonl", &[claude("s", "m", 6, "text")]);
        let got = sc.finish();
        assert_eq!(
            got["s"].usage,
            Usage {
                input: 3,
                cache_read: 4,
                cache_creation: 5,
                output: 6,
                tool_calls: 1
            }
        );
        assert_eq!(got["s"].files, 2);
        assert_eq!(got["s"].usage.total(), 18);
        assert_eq!(got["t"].usage.output, 1);
        assert_eq!(got["t"].files, 1);
    }

    /// Codex: последний итог файла, вход без кэша; `info: null` итог не сбрасывает; итоги двух
    /// файлов одной сессии складываются.
    #[test]
    fn codex_last_total_per_file_minus_cache() {
        let tc = |i: u64, c: u64, o: u64| {
            format!(
                r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{i},"cached_input_tokens":{c},"output_tokens":{o}}}}}}}}}"#
            )
        };
        let mut sc = Scan::default();
        scan_file(
            &mut sc,
            "rollout-1.jsonl",
            &[
                r#"{"type":"session_meta","payload":{"id":"c1"}}"#.to_string(),
                tc(5, 1, 1),
                tc(10, 4, 2),
                r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#.to_string(),
                r#"{"type":"response_item","payload":{"type":"local_shell_call"}}"#.to_string(),
            ],
        );
        scan_file(
            &mut sc,
            "rollout-2.jsonl",
            &[
                r#"{"type":"session_meta","payload":{"id":"c1"}}"#.to_string(),
                tc(3, 0, 1),
            ],
        );
        let u = &sc.finish()["c1"];
        assert_eq!(
            (
                u.usage.input,
                u.usage.cache_read,
                u.usage.output,
                u.usage.tool_calls,
                u.files
            ),
            (9, 4, 3, 1, 2)
        );
    }

    #[test]
    fn default_pairs() {
        let arms = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let f = RunsFile::default();
        assert_eq!(
            pairs(&f, &arms(&["memory", "off", "map", "nomap"])),
            [
                ("off".to_string(), "memory".to_string()),
                ("nomap".to_string(), "map".to_string())
            ]
        );
        assert_eq!(
            pairs(&f, &arms(&["a", "b"])),
            [("a".to_string(), "b".to_string())]
        );
        assert!(pairs(&f, &arms(&["a", "b", "c"])).is_empty());
    }

    /// Не посчитанная оценка (`null`) — «—», а не 0.
    #[test]
    fn est_null_is_dash() {
        assert_eq!(est(&Value::Null), "—");
        assert_eq!(est0(&json!({"mean": 1.4, "lo": 1.0, "hi": 2.0})), "1 [1–2]");
    }

    /// Потомки сессии (ревью задачи 9, Minor 2): обход — вглубь, без самой сессии (самоссылка) и
    /// без повторов, цикл конечен; ответ `?parent=` — только чистка от самой сессии и повторов.
    #[test]
    fn descendants_skip_self_and_cycles() {
        let s = |id: &str, parent: &str| json!({"id": id, "parent_id": parent});
        let list = [
            s("p", "p"),
            s("p:a1", "p"),
            s("p:a2", "p"),
            s("p:a1:c1", "p:a1"),
            s("x", "y"),
            s("y", "x"),
            s("other:a1", "other"),
        ];
        let ids = |v: Vec<Value>| -> BTreeSet<String> {
            v.iter()
                .map(|s| s["id"].as_str().unwrap().to_string())
                .collect()
        };
        let want = |a: &[&str]| -> BTreeSet<String> { a.iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            ids(descendants("p", &list, true)),
            want(&["p:a1", "p:a2", "p:a1:c1"])
        );
        assert_eq!(ids(descendants("x", &list, true)), want(&["y"]));
        assert!(descendants("none", &list, true).is_empty());
        let answer = [s("p", "p"), s("p:a1", "p"), s("p:a1", "p")];
        assert_eq!(ids(descendants("p", &answer, false)), want(&["p:a1"]));
        assert_eq!(descendants("p", &answer, false).len(), 1);
    }

    /// Предупреждения: `holdout` без метки, `main` с меткой, `off` с памятью.
    #[test]
    fn consistency_warned() {
        let row = |arm: &str, holdout: Option<bool>, memory: Option<u64>| RunRow {
            task: "t1".into(),
            arm: arm.into(),
            rep: 1,
            session: format!("s-{arm}"),
            outcome: Outcome::Pass,
            agent: AgentKind::Claude,
            transcripts: 1,
            input: 0,
            cache_read: 0,
            cache_creation: 0,
            output: 0,
            total: 0,
            tool_calls: 0,
            equivalent: None,
            memory,
            memory_session: memory,
            subagents: memory.map(|_| 0),
            holdout,
            hints_shown: None,
            hints_opened: None,
        };
        let w = consistency_warnings(&[
            row("holdout", Some(false), Some(0)),
            row("main", Some(true), Some(5)),
            row("off", Some(false), Some(7)),
            row("off", Some(false), Some(0)),
            row("holdout", Some(true), Some(0)),
            row("memory", None, None),
        ]);
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(w[0].contains("плечо holdout"), "{w:?}");
        assert!(w[1].contains("плечо main"), "{w:?}");
        assert!(w[2].contains("плечо off") && w[2].contains("7"), "{w:?}");
    }

    /// M7.5 §8.8 п. 2: доля открытых подсказок по плечу — суммы прогонов с данными сервера
    /// (сессия с субагентами), столбец «открыто» отчёта; без данных — `null` и «—»; показов нет —
    /// «0/0»; поля сессии — `hints_of` (сервер без признака — `None`).
    #[test]
    fn ab_report_opened_share() {
        let row = |arm: &str, task: &str, hints: Option<(u64, u64)>| RunRow {
            task: task.into(),
            arm: arm.into(),
            rep: 1,
            session: format!("s-{arm}-{task}"),
            outcome: Outcome::Pass,
            agent: AgentKind::Claude,
            transcripts: 1,
            input: 1,
            cache_read: 0,
            cache_creation: 0,
            output: 1,
            total: 2,
            tool_calls: 0,
            equivalent: None,
            memory: Some(0),
            memory_session: Some(0),
            subagents: Some(0),
            holdout: Some(false),
            hints_shown: hints.map(|h| h.1),
            hints_opened: hints.map(|h| h.0),
        };
        let mem = [
            row("memory", "t1", Some((1, 4))),
            row("memory", "t2", Some((2, 4))),
        ];
        let o = opened_json(&mem.iter().collect::<Vec<_>>());
        assert_eq!(o["runs"], 2, "{o}");
        assert_eq!(
            (o["opened"].clone(), o["shown"].clone()),
            (json!(3), json!(8))
        );
        assert!((o["share"].as_f64().unwrap() - 0.375).abs() < 1e-9, "{o}");
        assert_eq!(opened_text(&o), "3/8 (38 %)");
        let off = [row("off", "t1", Some((0, 0)))];
        assert_eq!(
            opened_text(&opened_json(&off.iter().collect::<Vec<_>>())),
            "0/0"
        );
        let old = [row("memory", "t1", None)];
        let o = opened_json(&old.iter().collect::<Vec<_>>());
        assert!(o.is_null(), "{o}");
        assert_eq!(opened_text(&o), "—");
        // отчёт: столбец «открыто» у каждого плеча
        let mut arms = serde_json::Map::new();
        arms.insert("memory".into(), arm_json(&mem.iter().collect::<Vec<_>>()));
        arms.insert("off".into(), arm_json(&old.iter().collect::<Vec<_>>()));
        let md = markdown(&json!({"runs": 3, "tasks": 2, "arms": arms}));
        assert!(md.contains("| доля успешных | открыто |"), "{md}");
        let line = |name: &str| {
            md.lines()
                .find(|l| l.starts_with(&format!("| {name} |")))
                .unwrap()
                .to_string()
        };
        assert!(line("memory").ends_with("| 3/8 (38 %) |"), "{md}");
        assert!(line("off").ends_with("| — |"), "{md}");
        // поля сессии: сумма с субагентами; сессия без полей — нет данных
        let s = json!({"hints_shown": 3, "hints_opened": 1});
        let a = json!({"hints_shown": 2, "hints_opened": 2});
        assert_eq!(hints_of([&s, &a]), Some((3, 5)));
        assert_eq!(hints_of([&s, &json!({"tokens": {}})]), None);
    }
}
