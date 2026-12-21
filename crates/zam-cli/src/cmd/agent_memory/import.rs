//! Перенос записей встроенной памяти агентов в ZeroAIMemory (M8.7 §7.2): `zam agent-memory
//! import [--agent <a>] [--dry-run] [--include-similar] [--min-score <порог>]` и шаг `zam init`.
//! Файлы агента не удаляются и не меняются.
//!
//! - **Сопоставление типов** ([`target`]): `feedback`, `project` → insight `data.kind =
//!   decision`; `reference` и неизвестный (или нет типа) → `discovery`; всё — в решение проекта,
//!   кроме `user` → `discovery` в Knowledge (`scope: global`). `certainty` не ставится.
//! - **Поля** ([`request`]): `title` — `description` записи, иначе `name` (одной строкой, до
//!   [`TITLE_MAX`] символов); `body` — тело записи и строка `Источник: встроенная память <агент>,
//!   <файл>` (путь в домашнем каталоге — с `~`); `tags` — `agent-memory`, имя агента, тип записи.
//! - **Дубли в три слоя**: локальный реестр [`REGISTRY`] (хэш BLAKE3 исходного текста записи — у
//!   файла с одной записью это весь файл — → id записи; повтор не пишет); **проверка похожих**
//!   сервера ([`Checker`], `POST /spaces/{space}/entries/similar`, задача 6 M8.7 — и в
//!   `--dry-run`): каскад сервера (вектор целиком и по пунктам, слова, кросс-энкодер) даёт
//!   кандидатам вердикт: `duplicate` — **дубль** (почти дословно или запись не пошла бы: 409),
//!   ссылка кандидата — в реестр; `possible` — **возможный дубль**: запись не пишется и не
//!   вносится в реестр, человек видит кандидатов с причиной и числом и решает
//!   (`--include-similar` — писать всё равно); и 409 `/problems/possible-duplicate` при
//!   записи (без `force`) — дубль со ссылкой на кандидата, хэш тоже вносится в реестр. Запрос несёт
//!   `Idempotency-Key` от его содержимого: обрыв между записью и реестром — повтор вернёт ту же
//!   запись (200), она считается дублем.
//! - **Сервер без проверки похожих** (404/405 и нет признака `entries_similar` в
//!   `/health.features`) — прежнее поведение и одна строка [`OLD_SERVER`]. Решения ещё нет на
//!   сервере (404 в `--dry-run` до первого переноса) — похожие ищутся в Knowledge и Rules.
//! - **Ошибки** записи и проверки (сеть, 403, 413, 422 …) — в итог с причиной; реестр сохраняется
//!   с тем, что записано. Запись — тем же клиентским путём, что `zam log insight` ([`insight::post`]).
//! - `--dry-run` — без записи на сервер и в реестр: что было бы перенесено, возможные дубли и дубли.
//! - **Срок и ход** (M8.10, замер владельца 2026-12-06): проверка похожих на настоящих файлах
//!   памяти идёт больше минуты (признак «единицы» сервера), а клиент рвал её по общим 60 с — все
//!   пункты уходили в ошибки срока. Ответ проверки ждётся до [`SIMILAR_WAIT`]; в терминале — строка
//!   хода `k/N` в stderr; [`TIMEOUTS_MAX`] сроков подряд (ответа проверки или соединения — текст
//!   различает) — перенос прерывается ([`stopped_text`]): записи вне реестра не трогаются и идут
//!   в счёт непройденных, память агента не выключается.
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::init::{read_opt, write_project_file};
use super::super::{Ctx, has_feature, insight};
use super::{Env, Found, Item, Skipped};
use crate::cli_help::russian;
use crate::client::{CliError, EXIT_UNREACHABLE, MCP_RECV_RESPONSE, read_json};
use crate::cmd::copy;

/// Ожидание ответа проверки похожих: как у долгих инструментов MCP (решение владельца «сроки —
/// предел, результат не терять», i:01M8ZW5RVWEVZBBY0QA6J3FWZD; замер: 64–73 с на файл памяти).
pub const SIMILAR_WAIT: Duration = MCP_RECV_RESPONSE;
/// Сроков проверки похожих подряд, после которых перенос прерывается.
pub const TIMEOUTS_MAX: usize = 3;

/// Ожидание ответа проверки похожих — [`SIMILAR_WAIT`]; отладочная сборка или фича `test-hooks`
/// — `ZAM_TEST_SIMILAR_WAIT_MS` (тест прерывания переноса ждёт секунду, а не 10 мин).
fn similar_wait() -> Duration {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_SIMILAR_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    SIMILAR_WAIT
}

/// Срок для человека: от минуты — минутами, короче (тестовая подмена) — миллисекундами.
fn wait_text(d: Duration) -> String {
    if d.as_secs() >= 60 {
        format!("{} мин", d.as_secs() / 60)
    } else {
        format!("{} мс", d.as_millis())
    }
}

/// Строка итога, когда перенос прерван [`TIMEOUTS_MAX`] сроками подряд: осталось `left` записей
/// вне реестра. `connect` — среди сроков был срок соединения (сервер не принял соединение: это не
/// срок проверки похожих `wait`).
pub fn stopped_text(left: usize, connect: bool, wait: Duration) -> String {
    let why = if connect {
        format!(
            "сервер не ответил вовремя {TIMEOUTS_MAX} раза подряд (в том числе не принял \
             соединение)"
        )
    } else {
        format!(
            "проверка похожих не ответила {TIMEOUTS_MAX} раза подряд (срок {})",
            wait_text(wait)
        )
    };
    format!(
        "{why} — перенос прерван, не перенесено ещё {left}; повторите позже: zam agent-memory \
         import"
    )
}

/// Реестр переноса от корня проекта.
pub const REGISTRY: &str = ".zeroaimemory/agent-memory.json";
/// Версия формата реестра.
const REGISTRY_VERSION: u64 = 1;
/// Предел заголовка записи, символов (у сервера — 500).
pub const TITLE_MAX: usize = 200;
/// Тег перенесённых записей.
pub const TAG: &str = "agent-memory";
/// Признак проверки похожих сервера (`/health.features`).
pub const FEATURE_SIMILAR: &str = "entries_similar";
/// Строка итога для сервера без проверки похожих.
pub const OLD_SERVER: &str = "Сервер без проверки похожих — обновите zam-server до 0.0.28: дубли \
     проверены только по реестру переноса и при записи.";
/// Строка итога, когда сервер сравнивал без модели эмбеддингов.
pub const DEGRADED: &str = "Похожие проверены без модели эмбеддингов — по заголовкам и словам: \
     пересказ другими словами так не найти.";
/// Символов единицы кандидата в строке вывода — не больше.
const UNIT_SHOWN: usize = 80;
/// Подсказка после возможных дублей.
pub const HINT: &str = "Возможные дубли не перенесены — сравните их с найденным; перенести всё \
     равно: zam agent-memory import --include-similar";

/// Куда переносится запись: вид insight и Knowledge ли.
pub fn target(kind: Option<&str>) -> (&'static str, bool) {
    match kind.map(str::to_ascii_lowercase).as_deref() {
        Some("feedback" | "project") => ("decision", false),
        Some("user") => ("discovery", true),
        _ => ("discovery", false),
    }
}

/// Хэш исходного текста записи — ключ реестра.
pub fn hash(raw: &str) -> String {
    blake3::hash(raw.as_bytes()).to_hex().to_string()
}

/// Заголовок записи: описание или имя одной строкой, до [`TITLE_MAX`] символов.
fn title(i: &Item) -> String {
    let t = i
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or(i.name.trim());
    let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = if one.is_empty() { i.name.clone() } else { one };
    super::files::cut(&one, TITLE_MAX)
}

/// Тег типа записи (как у агента, нижний регистр; управляющие символы — нет).
fn kind_tag(k: &str) -> Option<String> {
    let k = k.trim().to_ascii_lowercase();
    (!k.is_empty() && k.chars().count() <= 64 && !k.chars().any(char::is_control)).then_some(k)
}

/// Текст записи: тело, иначе описание.
fn item_text(i: &Item) -> String {
    if i.body.trim().is_empty() {
        i.description.clone().unwrap_or_default()
    } else {
        i.body.trim().to_string()
    }
}

/// Тело запроса проверки похожих для `i`: заголовок и текст записи **без** строки «Источник»
/// (общая у всех перенесённых записей, она сделала бы их похожими друг на друга по словам).
fn similar_request(req: &Value, i: &Item) -> Value {
    json!({ "title": req["title"], "body": item_text(i) })
}

/// Тело запроса записи insight для `i` агента `agent` (`title` — название агента в строке
/// «Источник») и признак Knowledge.
pub fn request(env: &Env, agent: (&str, &str), i: &Item) -> (Value, bool) {
    let (kind, global) = target(i.kind.as_deref());
    let src = format!(
        "Источник: встроенная память {}, {}",
        agent.1,
        env.show(&i.source)
    );
    let text = item_text(i);
    let body = if text.is_empty() {
        src
    } else {
        format!("{text}\n\n{src}")
    };
    let mut tags = vec![TAG.to_string(), agent.0.to_string()];
    tags.extend(i.kind.as_deref().and_then(kind_tag));
    let mut v = json!({
        "kind": "insight",
        "title": title(i),
        "body": body,
        "data": { "kind": kind },
        "tags": tags,
        "triggers": [],
    });
    if global {
        v["scope"] = json!("global");
    }
    (v, global)
}

/// Реестр переноса: хэш → запись.
#[derive(Debug, Default)]
pub struct Registry {
    entries: serde_json::Map<String, Value>,
    changed: bool,
}

impl Registry {
    /// Чтение `<корень>/.zeroaimemory/agent-memory.json`; нет — пустой; не разбирается — ошибка
    /// (перезаписать — потерять отметки о перенесённом).
    pub fn load(root: &Path) -> Result<Registry, String> {
        let path = root.join(REGISTRY);
        let Some(text) = read_opt(&path).map_err(|e| e.msg)? else {
            return Ok(Registry::default());
        };
        let v: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
            .map_err(|e| {
                format!("{REGISTRY}: не разбирается ({e}) — исправьте или удалите файл")
            })?;
        let entries = match v.get("entries") {
            Some(Value::Object(m)) => m.clone(),
            None => serde_json::Map::new(),
            Some(_) => return Err(format!("{REGISTRY}: entries — не объект")),
        };
        Ok(Registry {
            entries,
            changed: false,
        })
    }

    /// Id записи, в которую уже перенесён текст с хэшем `h`.
    pub fn get(&self, h: &str) -> Option<&str> {
        self.entries.get(h)?["id"].as_str()
    }

    fn put(&mut self, h: String, id: &str, agent: &str, source: &str) {
        self.entries
            .insert(h, json!({ "id": id, "agent": agent, "source": source }));
        self.changed = true;
    }

    /// Запись реестра, если он изменился.
    pub fn save(&self, root: &Path) -> Result<(), String> {
        if !self.changed {
            return Ok(());
        }
        let v = json!({ "version": REGISTRY_VERSION, "entries": self.entries });
        let mut text = serde_json::to_string_pretty(&v).unwrap_or_default();
        text.push('\n');
        write_project_file(&root.join(REGISTRY), text.as_bytes()).map_err(|e| e.msg)
    }
}

/// Где найден дубль.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DupBy {
    /// Локальный реестр.
    Registry,
    /// Сервер: проверка похожих (запись не пошла бы), 409 или повтор по `Idempotency-Key`.
    Server,
}

/// Запись итога: заголовок, файл (для вывода), id в ZeroAIMemory, Knowledge ли, кандидаты
/// проверки похожих (ответ сервера; у перенесённого — только с `--include-similar`).
#[derive(Debug, Clone)]
pub struct Done {
    pub title: String,
    pub source: String,
    pub id: String,
    pub global: bool,
    pub similar: Vec<Value>,
}

/// Итог переноса памяти одного агента.
#[derive(Debug, Clone)]
pub struct AgentResult {
    pub id: &'static str,
    pub title: &'static str,
    /// Каталог памяти (для вывода).
    pub dir: String,
    pub moved: Vec<Done>,
    pub dups: Vec<(Done, DupBy)>,
    /// Возможные дубли: не перенесены, кандидаты — в [`Done::similar`].
    pub similar: Vec<Done>,
    /// Ошибки: файл (или `-`), причина и код выхода `zam` (как у `zam log insight`).
    pub errors: Vec<(String, String, u8)>,
    pub skipped: Vec<(String, String)>,
    /// `--dry-run`: что было бы перенесено (запись без id и вид insight).
    pub planned: Vec<(Done, &'static str)>,
}

/// Параметры переноса.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub dry_run: bool,
    /// Писать записи с возможными дублями всё равно.
    pub include_similar: bool,
    /// Порог просмотра проверки похожих; `None` — порог сервера (`insights.similar_threshold`).
    pub min_score: Option<f32>,
}

/// Как прошла проверка похожих за весь перенос.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Не спрашивали: нечего было проверять.
    None,
    /// Векторная проверка.
    Full,
    /// Хотя бы один ответ — только по заголовкам (нет модели).
    Degraded,
    /// Сервер без проверки похожих — прежнее поведение.
    Unsupported,
}

impl Check {
    pub fn as_str(self) -> &'static str {
        match self {
            Check::None => "none",
            Check::Full => "full",
            Check::Degraded => "degraded",
            Check::Unsupported => "unsupported",
        }
    }

    /// Строка итога о проверке (одна на перенос).
    pub fn line(self) -> Option<&'static str> {
        match self {
            Check::Unsupported => Some(copy(
                "Upgrade zam-server to 0.0.28 or later for similarity checks. Duplicates were checked against the import registry and on write only.",
                OLD_SERVER,
            )),
            Check::Degraded => Some(copy(
                "Similarity checks used titles and words because no embedding model was available. They may miss paraphrases.",
                DEGRADED,
            )),
            _ => None,
        }
    }
}

/// Итог переноса: агенты и проверка похожих.
#[derive(Debug, Clone)]
pub struct Run {
    pub agents: Vec<AgentResult>,
    pub check: Check,
}

/// Ответ проверки похожих: кандидаты с вердиктом (как прислал сервер).
pub struct Near {
    pub candidates: Vec<Value>,
    /// Спрошено пространство записи: тот же заголовок insight-кандидата там — дубль (409 при
    /// записи). `false` — решения ещё нет на сервере и спрошен Knowledge вместо него.
    pub same_target: bool,
}

/// Проверка похожих на сервере (`POST /spaces/{space}/entries/similar`).
pub struct Checker<'a> {
    ctx: &'a Ctx,
    guid: &'a str,
    min_score: Option<f32>,
    /// Решения ещё нет на сервере (404 до первого переноса): похожие — в Knowledge и Rules.
    no_solution: bool,
    pub check: Check,
}

impl<'a> Checker<'a> {
    pub fn new(ctx: &'a Ctx, guid: &'a str, min_score: Option<f32>) -> Checker<'a> {
        Checker {
            ctx,
            guid,
            min_score,
            no_solution: false,
            check: Check::None,
        }
    }

    /// Похожие на запись `req` (`{title, body}` — [`similar_request`]; `global` — Knowledge);
    /// `None` — сервер без проверки похожих.
    pub fn similar(&mut self, req: &Value, global: bool) -> Result<Option<Near>, CliError> {
        if self.check == Check::Unsupported {
            return Ok(None);
        }
        let mut body = req.clone();
        if global {
            body["scope"] = json!("global");
        }
        if let Some(s) = self.min_score {
            body["min_score"] = json!(s);
        }
        let space = if global || self.no_solution {
            "knowledge"
        } else {
            self.guid
        };
        let path = format!("/spaces/{space}/entries/similar");
        match self
            .ctx
            .client
            .post_json_waiting(&path, &body, similar_wait())
            .and_then(read_json)
        {
            Ok(v) => {
                if v["dedup"] == "degraded" {
                    self.check = Check::Degraded;
                } else if self.check == Check::None {
                    self.check = Check::Full;
                }
                Ok(Some(Near {
                    candidates: v["candidates"].as_array().cloned().unwrap_or_default(),
                    same_target: global || !self.no_solution,
                }))
            }
            Err(e) if matches!(e.http_status(), Some(404 | 405)) => {
                // старый сервер — нет признака; иначе 404 — решения ещё нет на сервере
                match self.ctx.client.get("/health", &[]).and_then(read_json) {
                    Ok(h) if !has_feature(&h, FEATURE_SIMILAR) => {
                        self.check = Check::Unsupported;
                        Ok(None)
                    }
                    Ok(_) if !global && !self.no_solution && e.http_status() == Some(404) => {
                        self.no_solution = true;
                        self.similar(req, global)
                    }
                    _ => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }
}

/// Кандидат с вердиктом сервера «дубль» (почти дословно или запись не пошла бы: 409) — для
/// реестра и вывода: у insight — id (как у записей переноса), у правила и заметки — ссылка
/// `n:<id>` ([`link`]).
fn duplicate(n: &Near) -> Option<String> {
    // спрошен Knowledge вместо решения: тот же заголовок там запись в решение не остановит
    let c = n
        .candidates
        .iter()
        .find(|c| c["verdict"] == "duplicate" && (n.same_target || c["reason"] != "title"))?;
    let key = if c["kind"] == "insight" { "id" } else { "ref" };
    c[key].as_str().map(str::to_string)
}

/// Причина ошибки записи для итога: статус HTTP и текст.
fn reason(e: &CliError) -> String {
    let msg = e.msg.lines().next().unwrap_or("").trim();
    match e.http_status() {
        Some(s) => format!("HTTP {s}: {msg}"),
        None => msg.to_string(),
    }
}

/// Перенос памяти найденных агентов (`found` с памятью). `ctx` и `guid` (решение проекта) — для
/// проверки похожих и записи; при `opts.dry_run` ничего не пишется. Реестр не читается — ошибка
/// до любой записи.
pub fn run(
    env: &Env,
    found: &[Found],
    ctx: &Ctx,
    guid: &str,
    opts: Options,
) -> Result<Run, String> {
    let mut reg = Registry::load(&env.root)?;
    let mut checker = Checker::new(ctx, guid, opts.min_score);
    let mut out = Vec::new();
    let mut progress = Progress::new();
    // сроки подряд (ответа проверки похожих или соединения — `connect`); на пределе — перенос
    // прерван (`stop`), у каждого агента с непройденными записями — своя строка ошибки: его
    // память не выключается
    let mut timeouts = 0usize;
    let mut connect = false;
    let mut stop = false;
    for f in found {
        let Some(store) = &f.store else { continue };
        let a = f.adapter;
        let read = a.read(env, store);
        let mut r = AgentResult {
            id: a.id(),
            title: a.title(),
            dir: env.show(&store.dir),
            moved: Vec::new(),
            dups: Vec::new(),
            similar: Vec::new(),
            errors: read
                .errors
                .iter()
                .map(|e| ("-".into(), e.clone(), crate::client::EXIT_CONFIG))
                .collect(),
            skipped: read
                .skipped
                .iter()
                .map(|Skipped { source, reason }| (env.show(source), reason.clone()))
                .collect(),
            planned: Vec::new(),
        };
        let total = read.items.len();
        let mut left = 0usize;
        for (k, item) in read.items.iter().enumerate() {
            if !stop {
                progress.show(a.title(), k + 1, total);
            }
            let h = hash(&item.raw);
            let (req, global) = request(env, (a.id(), a.title()), item);
            let source = env.show(&item.source);
            let done = |id: &str, similar: Vec<Value>| Done {
                title: req["title"].as_str().unwrap_or("").to_string(),
                source: source.clone(),
                id: id.to_string(),
                global,
                similar,
            };
            if let Some(id) = reg.get(&h) {
                r.dups.push((done(id, Vec::new()), DupBy::Registry));
                continue;
            }
            // прерван: записи вне реестра (он — без сети, сверен выше) не пройдены
            if stop {
                left += 1;
                continue;
            }
            let near = match checker.similar(&similar_request(&req, item), global) {
                Ok(n) => {
                    (timeouts, connect) = (0, false);
                    n
                }
                Err(e) => {
                    if e.is_timeout() {
                        timeouts += 1;
                        connect |= e.is_connect_timeout();
                    } else {
                        (timeouts, connect) = (0, false);
                    }
                    r.errors.push((source.clone(), reason(&e), e.code));
                    stop = timeouts >= TIMEOUTS_MAX;
                    continue;
                }
            };
            let mut similar = Vec::new();
            if let Some(n) = near {
                if let Some(rf) = duplicate(&n) {
                    if !opts.dry_run {
                        reg.put(h, &rf, a.id(), &source);
                    }
                    r.dups.push((done(&rf, Vec::new()), DupBy::Server));
                    continue;
                }
                if !n.candidates.is_empty() && !opts.include_similar {
                    r.similar.push(done("", n.candidates));
                    continue;
                }
                similar = n.candidates;
            }
            if opts.dry_run {
                r.planned
                    .push((done("", similar), target(item.kind.as_deref()).0));
                continue;
            }
            let space = if global { "knowledge" } else { guid };
            let key = format!("agent-memory-{}", &hash(&req.to_string())[..32]);
            match insight::post(ctx, space, &req, &[("Idempotency-Key", key.as_str())]) {
                Ok((e, created)) => {
                    let id = e["id"].as_str().unwrap_or("?").to_string();
                    reg.put(h, &id, a.id(), &source);
                    if created {
                        r.moved.push(done(&id, similar));
                    } else {
                        r.dups.push((done(&id, Vec::new()), DupBy::Server));
                    }
                }
                Err(e) => match insight::duplicate_of(&e) {
                    Some(id) => {
                        reg.put(h, &id, a.id(), &source);
                        r.dups.push((done(&id, Vec::new()), DupBy::Server));
                    }
                    None => r.errors.push((source.clone(), reason(&e), e.code)),
                },
            }
        }
        if left > 0 {
            let why = stopped_text(left, connect, similar_wait());
            r.errors.push(("-".into(), why, EXIT_UNREACHABLE));
        }
        out.push(r);
    }
    progress.clear();
    if !opts.dry_run {
        reg.save(&env.root)?;
    }
    Ok(Run {
        agents: out,
        check: checker.check,
    })
}

/// Строка хода переноса в stderr (`\r`, одна строка): только в терминале — вывод в файл и
/// тесты её не видят; [`Progress::clear`] стирает её перед итогом. Открытая строка отмечена
/// ([`crate::client::set_status_line`]): строка повтора сети клиента начинается с перевода строки,
/// а следующая строка хода — с нуля.
struct Progress {
    tty: bool,
    /// Ширина последней строки, символов (`0` — строки нет).
    width: usize,
}

impl Progress {
    fn new() -> Progress {
        Progress {
            tty: std::io::stderr().is_terminal(),
            width: 0,
        }
    }

    /// Запись `k` из `n` агента `title`.
    fn show(&mut self, title: &str, k: usize, n: usize) {
        if !self.tty {
            return;
        }
        let line = format!("Перенос встроенной памяти {title}: {k}/{n}…");
        let w = line.chars().count();
        // прежнюю строку закрыла строка повтора сети — новая строка, затирать нечего
        if !crate::client::status_line_open() {
            self.width = 0;
        }
        let pad = self.width.saturating_sub(w);
        let mut e = std::io::stderr().lock();
        let _ = write!(e, "\r{line}{}", " ".repeat(pad));
        let _ = e.flush();
        self.width = w;
        crate::client::set_status_line(true);
    }

    fn clear(&mut self) {
        if self.tty && self.width > 0 && crate::client::status_line_open() {
            let mut e = std::io::stderr().lock();
            let _ = write!(e, "\r{}\r", " ".repeat(self.width));
            let _ = e.flush();
        }
        self.width = 0;
        crate::client::set_status_line(false);
    }
}

/// Ссылка в выводе: id записи — `i:<id>`; готовая ссылка (`n:<id>` правила или заметки из
/// проверки похожих) — как есть.
fn link(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("i:{id}")
    }
}

/// Вид insight для человека.
fn insight_word(kind: Option<&str>) -> &'static str {
    match kind {
        Some("decision") => copy("decision", "решение"),
        Some("gotcha") => copy("gotcha", "ловушка"),
        Some("discovery") => copy("discovery", "находка"),
        Some("experiment") => copy("experiment", "эксперимент"),
        Some("failure") => copy("failure", "неудача"),
        Some("pattern") => copy("pattern", "приём"),
        _ => copy("entry", "запись"),
    }
}

/// Число с запятой: `0,83`.
fn num(s: f64) -> String {
    let text = format!("{s:.2}");
    if russian() {
        text.replace('.', ",")
    } else {
        text
    }
}

/// Почему кандидат похож — по признаку-причине сервера (`reason`) и его числу.
fn score_text(c: &Value) -> String {
    let s = c["score"].as_f64();
    let unit = c["features"]["unit_text"].as_str().unwrap_or("");
    match (c["reason"].as_str(), s) {
        (Some("title"), _) | (_, None) => copy("same title", "тот же заголовок").into(),
        (Some("unit"), Some(s)) => {
            let u = super::files::cut(unit, UNIT_SHOWN);
            localized!(
                russian(),
                "similarity to “{u}” {}",
                "сходство с пунктом «{u}» {}",
                num(s)
            )
        }
        (Some("jaccard"), Some(s)) => localized!(
            russian(),
            "near match, {:.0}% shared phrases",
            "почти дословно, общих фраз {:.0} %",
            s * 100.0
        ),
        (Some("rerank"), Some(s)) => localized!(
            russian(),
            "cross-encoder score {}",
            "оценка кросс-энкодера {}",
            num(s)
        ),
        (Some("words"), Some(s)) => localized!(
            russian(),
            "{:.0}% shared keywords",
            "общие ключевые слова {:.0} %",
            s * 100.0
        ),
        (_, Some(s)) => localized!(russian(), "similarity {}", "сходство {}", num(s)),
    }
}

/// Кандидат проверки похожих одной строкой: что это и где, заголовок, сходство, ссылка.
pub fn candidate_line(c: &Value) -> String {
    let place = match c["space"].as_str() {
        Some("knowledge") => copy("in Knowledge", "в Knowledge"),
        _ => copy("in solution", "в решении"),
    };
    let title = c["title"].as_str().unwrap_or("");
    let path = c["path"].as_str().unwrap_or("");
    let what = match c["kind"].as_str() {
        Some("rule") => localized!(russian(), "rule Rules/{path}", "правило Rules/{path}"),
        Some("note") => localized!(russian(), "note {path} {place}", "заметка {path} {place}"),
        _ => format!("{} {place}", insight_word(c["insight_kind"].as_str())),
    };
    let r = c["ref"].as_str().unwrap_or("");
    format!("{what} «{title}» — {} ({r})", score_text(c))
}

/// Кандидаты записи `d`, перенесённой по `--include-similar`, — строками под ней.
fn written_anyway(out: &mut Vec<String>, d: &Done) {
    if d.similar.is_empty() {
        return;
    }
    out.push(localized!(
        russian(),
        "      similar entries ({}) included with --include-similar",
        "      похожее ({}), переносится по --include-similar:",
        d.similar.len()
    ));
    out.extend(
        d.similar
            .iter()
            .map(|c| format!("        {}", candidate_line(c))),
    );
}

/// Итог переноса одного агента (строки для stdout); `dry_run` — план.
pub fn lines(r: &AgentResult, dry_run: bool) -> Vec<String> {
    let (verb, n) = if dry_run {
        (copy("Planned", "будет перенесено"), r.planned.len())
    } else {
        (copy("Imported", "перенесено"), r.moved.len())
    };
    let mut out = vec![localized!(
        russian(),
        "Built-in memory for {} ({}). {verb} {n}, possible duplicates {}, duplicates {}, skipped {}, errors {}.",
        "Встроенная память {} ({}): {verb} {n}, возможных дублей {}, дублей {}, пропущено {}, \
         ошибок {}.",
        r.title,
        r.dir,
        r.similar.len(),
        r.dups.len(),
        r.skipped.len(),
        r.errors.len()
    )];
    if dry_run {
        for (d, kind) in &r.planned {
            let place = if d.global {
                "Knowledge"
            } else {
                copy("solution", "решение")
            };
            out.push(format!(
                "  + «{}» → insight {kind}, {place} ← {}",
                d.title, d.source
            ));
            written_anyway(&mut out, d);
        }
    } else {
        for d in &r.moved {
            let place = if d.global { ", Knowledge" } else { "" };
            out.push(localized!(
                russian(),
                "  imported {} “{}”{place} ← {}",
                "  перенесено: {} «{}»{place} ← {}",
                link(&d.id),
                d.title,
                d.source
            ));
            written_anyway(&mut out, d);
        }
    }
    for d in &r.similar {
        out.push(localized!(
            russian(),
            "  possible duplicate “{}” ← {} resembles",
            "  возможный дубль: «{}» ← {} — похоже на:",
            d.title,
            d.source
        ));
        out.extend(
            d.similar
                .iter()
                .map(|c| format!("      {}", candidate_line(c))),
        );
    }
    for (d, by) in &r.dups {
        let by = match by {
            DupBy::Registry => copy("already imported", "уже перенесено"),
            DupBy::Server => copy("similar entry already exists", "похожая запись уже есть"),
        };
        out.push(localized!(
            russian(),
            "  duplicate “{}” ← {} — {by} {}",
            "  дубль: «{}» ← {} — {by}: {}",
            d.title,
            d.source,
            link(&d.id)
        ));
    }
    for (src, why) in &r.skipped {
        out.push(localized!(
            russian(),
            "  skipped {src} — {why}",
            "  пропущено: {src} — {why}"
        ));
    }
    for (src, why, _) in &r.errors {
        out.push(localized!(
            russian(),
            "  error {src} — {why}",
            "  ошибка: {src} — {why}"
        ));
    }
    if !r.similar.is_empty() {
        out.push(format!("  {}", copy("Possible duplicates were skipped. Compare the matches first. To import them anyway, run zam agent-memory import --include-similar.", HINT)));
    }
    out
}

/// Итог в JSON (`--json`): у возможных дублей и перенесённого по `--include-similar` —
/// `candidates` (как их прислал сервер).
pub fn json_of(r: &AgentResult) -> Value {
    let done = |d: &Done, with_id: bool| {
        let mut v = json!({"title": d.title, "source": d.source, "global": d.global});
        if with_id {
            v["id"] = json!(d.id);
        }
        if !d.similar.is_empty() {
            v["candidates"] = json!(d.similar);
        }
        v
    };
    json!({
        "agent": r.id,
        "dir": r.dir,
        "moved": r.moved.iter().map(|d| done(d, true)).collect::<Vec<_>>(),
        "similar": r.similar.iter().map(|d| done(d, false)).collect::<Vec<_>>(),
        "duplicates": r.dups.iter().map(|(d, by)| {
            let mut v = done(d, true);
            v["by"] = json!(match by { DupBy::Registry => "registry", DupBy::Server => "server" });
            v
        }).collect::<Vec<_>>(),
        "errors": r.errors.iter().map(|(s, w, _)| json!({"source": s, "reason": w})).collect::<Vec<_>>(),
        "skipped": r.skipped.iter().map(|(s, w)| json!({"source": s, "reason": w})).collect::<Vec<_>>(),
        "planned": r.planned.iter().map(|(d, k)| {
            let mut v = done(d, false);
            v["kind"] = json!(k);
            v
        }).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::tests::{env, tmp};
    use super::*;

    fn item(kind: Option<&str>, desc: Option<&str>, body: &str) -> Item {
        Item {
            name: "имя_записи".into(),
            description: desc.map(str::to_string),
            kind: kind.map(str::to_string),
            body: body.into(),
            source: PathBuf::from("x.md"),
            raw: body.into(),
        }
    }

    /// Строка прерывания переноса (проверка M8.10, цикл 1): сроки только ответа проверки похожих —
    /// с её сроком; среди сроков — срок соединения — без срока проверки (это не он).
    #[test]
    fn stopped_text_by_stage() {
        assert_eq!(
            stopped_text(4, false, SIMILAR_WAIT),
            "проверка похожих не ответила 3 раза подряд (срок 10 мин) — перенос прерван, не \
             перенесено ещё 4; повторите позже: zam agent-memory import"
        );
        assert_eq!(
            stopped_text(1, true, SIMILAR_WAIT),
            "сервер не ответил вовремя 3 раза подряд (в том числе не принял соединение) — перенос \
             прерван, не перенесено ещё 1; повторите позже: zam agent-memory import"
        );
        assert_eq!(wait_text(Duration::from_millis(300)), "300 мс");
    }

    /// Сопоставление типов §7.2.
    #[test]
    fn type_mapping() {
        assert_eq!(target(Some("feedback")), ("decision", false));
        assert_eq!(target(Some("Project")), ("decision", false));
        assert_eq!(target(Some("reference")), ("discovery", false));
        assert_eq!(target(Some("user")), ("discovery", true));
        assert_eq!(target(Some("whatever")), ("discovery", false));
        assert_eq!(target(None), ("discovery", false));
    }

    /// Поля записи: заголовок — описание или имя, тело со строкой «Источник», теги, Knowledge у
    /// `user`, без `certainty`.
    #[test]
    fn request_fields() {
        let d = tmp("import-request");
        let e = env(&d, &[]);
        let mut i = item(Some("user"), Some("  Роль\n пользователя "), "текст");
        i.source = e.home.join(".claude/projects/p/memory/user_role.md");
        let (v, global) = request(&e, ("claude", "Claude Code"), &i);
        assert!(global);
        assert_eq!(v["scope"], "global");
        assert_eq!(v["title"], "Роль пользователя");
        assert_eq!(
            v["body"],
            "текст\n\nИсточник: встроенная память Claude Code, ~/.claude/projects/p/memory/user_role.md"
        );
        assert_eq!(v["tags"], json!(["agent-memory", "claude", "user"]));
        assert_eq!(v["data"], json!({"kind": "discovery"}));
        assert!(v.get("certainty").is_none());
        let (v, global) = request(&e, ("qwen", "Qwen Code"), &item(None, None, ""));
        assert!(!global && v.get("scope").is_none());
        assert_eq!(v["title"], "имя_записи");
        assert_eq!(v["tags"], json!(["agent-memory", "qwen"]));
        let long = "д".repeat(TITLE_MAX + 10);
        let (v, _) = request(&e, ("a", "A"), &item(Some("feedback"), Some(&long), "b"));
        assert_eq!(v["title"].as_str().unwrap().chars().count(), TITLE_MAX);
        assert_eq!(v["data"]["kind"], "decision");
    }

    /// Реестр: нет файла — пустой, сохранение и чтение, битый — ошибка без перезаписи.
    #[test]
    fn registry_roundtrip() {
        let d = tmp("import-registry");
        let root = d.join("p");
        std::fs::create_dir_all(&root).unwrap();
        let mut r = Registry::load(&root).unwrap();
        assert!(r.get("h").is_none());
        r.save(&root).unwrap();
        assert!(!root.join(REGISTRY).exists());
        r.put("h".into(), "01X", "claude", "~/a.md");
        r.save(&root).unwrap();
        let r2 = Registry::load(&root).unwrap();
        assert_eq!(r2.get("h"), Some("01X"));
        let text = std::fs::read_to_string(root.join(REGISTRY)).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");
        std::fs::write(root.join(REGISTRY), "{битый").unwrap();
        assert!(
            Registry::load(&root)
                .unwrap_err()
                .contains("не разбирается")
        );
    }
}
