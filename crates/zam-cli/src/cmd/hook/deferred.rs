//! Отложенный вывод хуков Kimi Code (M8, решение координатора 2; M8.10 §4.1–4.2).
//!
//! Kimi Code 2.7.3 доводит текст хука до модели только на `UserPromptSubmit`: ответ
//! `SessionStart` не читается, `PreToolUse` умеет только блок, `PostToolUse*` запускаются без
//! ожидания ответа. Поэтому вывод `session-start` (дайджест, пакет восстановления после `resume`),
//! `pre-tool` (триггеры, знание о файле) и `post-tool` (подсказки к ошибке, знание о файле после
//! чтения) у Kimi не печатается, а ложится в очередь сессии `cache/defer-<сессия>.json`
//! ([`push`]) и приходит со следующим `prompt` первым текстом вывода ([`take`]).
//!
//! - **Классы** (M8.10 §4.1, [`Class`]): часть вывода, которую команда придержала
//!   ([`hold_tag`]), — своей записью с классом и предметом: `digest` — дайджест старта, `error` —
//!   подсказки к ошибке (предмет — `<инструмент>:<сигнатура ошибки>`), `trigger` — подсказка
//!   триггера (id триггера), `file` — знание о файле (нормализованный путь); остаток вывода
//!   (доставка с опозданием и прочее) — `other`. Запись без класса (файл 0.0.33) — `digest` у
//!   `session-start`, иначе `other`.
//! - **Склейка**: новый дайджест заменяет прежний; новая запись с тем же классом и предметом
//!   заменяет прежнюю; запись без предмета с тем же текстом той же команды не добавляется.
//! - **Порядок**: дайджест старта — первым, затем подсказки по времени.
//! - **Без повторов**: строка, уже выданная в этой выдаче более ранней записью, не повторяется;
//!   строка, все ссылки которой (`[a-z]:<ULID>`) уже выданы этой сессии (`cache/defer-ids-
//!   <сессия>.json`, до [`IDS_MAX`] за сутки) или более ранней записью этой выдачи, не выдаётся,
//!   даже если формулировка другая; внутри одной записи и у дайджеста фильтра по ссылкам нет.
//!   Выданные ссылки — всё, что ушло агенту с `prompt`: выдача очереди и ответ самого запроса
//!   ([`remember_ids`]). Забываются они с новым стартом сессии и сжатием контекста **[решение
//!   исполнителя M8.10]**: контекст агента потерян. Повтор подсказки триггера через
//!   `REPEAT_AFTER` вызовов `pre-tool` (M8.7 §4.3) — осознанный: `pre-tool` забывает ссылку
//!   этой строки ([`forget_ids`]), и она выдаётся снова **[решение контроллера M8.10,
//!   i:01M94WDZ94EAWARGXMTZ8XDQD6]**.
//! - **Сводка файлов**: больше [`FILES_SUMMARY_FROM`] непустых записей `file` в выдаче — одна
//!   строка «ZeroAIMemory: о файлах A, B, C и ещё N в памяти: <до 8 id>» на месте первой из них.
//! - **Бюджет**: канал `prompt` ([`super::output::channel_max`]); подсказкам самого запроса
//!   оставлено [`PROMPT_ROOM`] байт, если запрос будет, справке препроцессинга (M8.4, `deep`)
//!   — [`DEEP_ROOM`] ([`room`]); дайджест старта сервер укладывает в канал без этого места
//!   ([`kept`]). Остаток канала после выданного — место ответа запроса (`output_limit` запроса,
//!   его соблюдает и справка). Не влезшее ждёт следующего `prompt`; первая запись больше всего
//!   бюджета (старый сервер, препроцессинг включили после старта) — обрезается по целым строкам.
//! - **Срок и предел**: записи старше срока класса ([`Class::ttl`]: `file` — 2 ч, прочие — сутки)
//!   отбрасываются; больше [`DEFER_MAX`] записей — уходят старейшие `file`, затем `other`, затем
//!   `trigger` и `error` ([`Class::rank`]), дайджест — никогда. Файл без изменений дольше суток
//!   убирает уборка кэша.
//! - **Учёт выданного** (M4.5 §9.5) — по фактической выдаче: локальный вывод (`pre_tool`,
//!   `post_tool_local`) хук придерживает при записи в очередь ([`hold_tokens`], строка учёта с
//!   текстом: запись получает долю по своим строкам) и ставит в очередь учёта, только когда запись
//!   выдана `prompt` (строки одного вывода — одной строкой учёта); выброшенное по сроку, вытеснение
//!   или повтор не учитывается. Текст сервера (`session_start`, `post_tool`) сервер учитывает сам,
//!   когда его отдаёт (`session_tokens`); показ дайджеста отмечается тоже сразу (`session_seen`
//!   нужен сразу: подсказки следующего `prompt` не повторяют дайджест), а подсказок к ошибке —
//!   по подтверждению (ниже).
//! - **Показ по факту доставки** (M8.10 §4.2): подсказки к ошибке хук просит с `defer: true` —
//!   сервер не отмечает их показанными, а отдаёт токен `defer_seen`; он лежит в записи (`ack`) и,
//!   когда запись снята выдачей целиком (не обрезанной; и когда все её строки уже ушли агенту
//!   другими строками — фильтром выше), переходит в подтверждения `cache/defer-ack-<сессия>.json`
//!   (до [`ACK_MAX`], старейшие сверх — отбрасываются со строкой в журнале). Следующий `/recall`
//!   сессии несёт их полем `ack` ([`acks`]; после сжатия, пока пакет восстановления не выдан, —
//!   только он, review T8 N1); 2xx — отправленное снимается ([`clear_acks`]), сбой — ждёт
//!   следующего запроса. Выброшенное сроком или вытеснением сервер не отмечает — `prompt` может
//!   выдать его снова.
//! - **Вставка в результат инструмента** (Kimi ≥ порога, M8.10 §4.3, [`take_for_inject`]):
//!   `post-tool` успеха с коротким результатом выдаёт свой вывод и очередь сразу — в
//!   `updatedToolOutput`, в [`INJECT_MAX`] байт, по ценности `error`, `trigger`, `other`, `file`
//!   (дайджест ждёт `prompt`); не вошедшая запись ждёт, следующие, что помещаются, выдаются;
//!   учёт, подтверждения и выданные ссылки — как у выдачи `prompt` (одно ядро — [`deliver`]);
//!   после сжатия, пока пакет восстановления не выдан, — только свой вывод команды. Дайджест
//!   старта у такого Kimi в очередь не идёт ([`kept`] = 0), но учёт ссылок у него тот же
//!   ([`start_delivered`]): выданные ссылки забыты, его ссылки — в выданных, прежний дайджест
//!   очереди снят.
//! - Правка очереди — под замком файла (как очередь запусков субагентов): `pre-tool` ждёт его не
//!   дольше [`PUSH_WAIT`], `prompt` — [`TAKE_WAIT`]; не взят — работа без замка (fail-open).
//!   Выданные ссылки правятся под замком очереди, подтверждения — под своим.
//! - **Сжатие посреди хода** (M8.5): `SessionStart compact` у Kimi нет — `checkpoint` на
//!   `PreCompact`/`PostCompact` ставит метку `cache/kcompact-<сессия>.json` ([`mark_compacted`]),
//!   и следующий `prompt` получает пакет восстановления (`/recall event=recovery`: задачи с
//!   `next_step`, «Прошлая работа», решения) первым текстом — на месте отложенного вывода
//!   ([`super::prompt`]); очередь ждёт следующего запроса. Метка снимается, когда сервер ответил.
//!   Непустой пакет дополнительно ставит `cache/krecovery-<сессия>.json` ([`mark_recovery`]):
//!   `pre-tool` не даёт повторять общий обзор до первой правки или команды; новый запрос человека
//!   снимает защиту. Сетевая метка сжатия и защита поведения разделены.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::cache::{self, TokenLine, file_lock, read_json_file, session_file_part};
use super::journal::Timestamp;
use super::output::{self, Output};
use super::{Agent, Env, Kind};

/// Префикс файла очереди в кэше проекта.
pub const PREFIX: &str = "defer-";
/// Срок записи очереди (кроме `file`) и выданных ссылок.
pub const DEFER_TTL: Duration = Duration::from_secs(24 * 3600);
/// Срок записи `file` (M8.10 §4.1): знание о файле нужно, пока с файлом работают.
pub const FILE_TTL: Duration = Duration::from_secs(2 * 3600);
/// Место подсказок самого запроса в выводе `prompt`, байт (0–3 подсказки по 1–2 строки).
pub const PROMPT_ROOM: usize = 1500;
/// Место справки препроцессинга в выводе `prompt` (M8.4), байт **[решение исполнителя M8.4]**:
/// канал Kimi — 7500 байт, справка по умолчанию — 1200 токенов (по-русски 7–9 КБ: целиком не
/// войдёт ни при каком делении). 4500 байт — около 2500 символов кириллицы, 600–700 токенов:
/// первая строка, связка (до 400 символов), 3–4 выдержки по 1–2 предложения и строка ссылок —
/// ядро справки к этому запросу, остальное агент читает по id. Дайджесту старта остаётся
/// 3000 байт: сервер укладывает его в них сам (Rules — первыми, хвост — строками L0), если
/// старт сессии уже знал о препроцессинге ([`kept`]). В `kimi -p` (одна задача — один запрос)
/// дайджест и справка приходят одним выводом — справка о самой задаче важнее хвоста дайджеста.
pub const DEEP_ROOM: usize = 4500;
/// Записей в очереди: больше — вытесняются по ценности ([`Class::rank`]).
pub const DEFER_MAX: usize = 32;
/// Префикс файла выданных ссылок сессии (M8.10 §4.1).
pub const IDS_PREFIX: &str = "defer-ids-";
/// Выданных ссылок в файле: больше — забываются старейшие.
pub const IDS_MAX: usize = 512;
/// Префикс файла подтверждений показа сессии (M8.10 §4.2).
pub const ACK_PREFIX: &str = "defer-ack-";
/// Подтверждений в файле и в запросе `ack`: больше — отбрасываются старейшие.
pub const ACK_MAX: usize = 32;
/// Записей `file` в выдаче, больше которых — сводка одной строкой.
pub const FILES_SUMMARY_FROM: usize = 3;
/// Ссылок в строке сводки файлов.
pub const SUMMARY_IDS_MAX: usize = 8;
/// Бюджет вставки подсказок в результат инструмента, байт (Kimi ≥ порога, M8.10 §4.3)
/// **[решение исполнителя M8.10]**: вставка удлиняет результат, который модель читает целиком.
pub const INJECT_MAX: usize = 3000;
/// Ожидание замка очереди при записи (бюджет `pre-tool` — 50 мс): замок не взят — запись без
/// него, и параллельная запись может затереть подсказку.
const PUSH_WAIT: Duration = Duration::from_millis(20);
/// Ожидание замка очереди у `prompt` (до запросов к серверу).
const TAKE_WAIT: Duration = Duration::from_millis(20);

/// Ссылка на запись памяти в тексте подсказки: `i:<ULID>`, `n:<ULID>`, …
static REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[a-z]:[0-9A-HJKMNP-TV-Z]{26}\b").expect("regex ссылки"));

/// Класс записи очереди (M8.10 §4.1): срок ([`Class::ttl`]) и ценность при вытеснении
/// ([`Class::rank`]) **[решение исполнителя M8.10]**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Дайджест старта (`session-start`): один на сессию.
    Digest,
    /// Подсказки к ошибке (`post-tool`, сервер).
    Error,
    /// Подсказка триггера (`pre-tool`).
    Trigger,
    /// Знание о файле (`pre-tool`, `post-tool` после чтения).
    File,
    /// Прочее: доставка с опозданием, итог субагента, строки клиента.
    Other,
}

impl Class {
    /// Срок записи: `file` — [`FILE_TTL`], прочие — [`DEFER_TTL`] (дайджест заменяет новый
    /// старт).
    pub fn ttl(self) -> Duration {
        match self {
            Class::File => FILE_TTL,
            _ => DEFER_TTL,
        }
    }

    /// Ценность при вытеснении: меньше — уходит раньше (`file` → `other` → `trigger`/`error`;
    /// дайджест — никогда).
    pub fn rank(self) -> u8 {
        match self {
            Class::File => 0,
            Class::Other => 1,
            Class::Trigger | Class::Error => 2,
            Class::Digest => u8::MAX,
        }
    }

    /// Класс записи без поля `class` (файл очереди 0.0.33) по команде хука.
    fn of_kind(kind: &str) -> Class {
        if kind == Kind::SessionStart.as_str() {
            Class::Digest
        } else {
            Class::Other
        }
    }
}

/// Запись очереди: команда, момент, текст, придержанный учёт локального вывода, класс и предмет
/// (M8.10 §4.1), токен показа сервера (M8.10 §4.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub at: Timestamp,
    /// Команда хука (`session-start`, `pre-tool`, `post-tool`).
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<TokenLine>,
    /// Класс записи; нет (файл 0.0.33) — по команде ([`Item::class`]).
    #[serde(default)]
    pub class: Option<Class>,
    /// Предмет: запись с тем же классом и предметом заменяет прежнюю.
    #[serde(default)]
    pub subject: Option<String>,
    /// Токен `defer_seen` ответа сервера: после выдачи — в подтверждения.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<String>,
}

impl Item {
    /// Класс записи (нет поля — по команде: дайджест у `session-start`, иначе `other`).
    pub fn class(&self) -> Class {
        self.class.unwrap_or_else(|| Class::of_kind(&self.kind))
    }
}

/// Часть вывода команды со своим классом и предметом ([`hold_tag`]): в очередь — отдельной
/// записью.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub class: Class,
    pub subject: Option<String>,
    pub text: String,
    pub ack: Option<String>,
}

/// Придержанное до записи в очередь (процесс хука — одна команда): строки учёта локального
/// вывода с их текстом и части вывода с классом.
#[derive(Default)]
struct Held {
    tokens: Vec<(TokenLine, String)>,
    tags: Vec<Tag>,
}

static HELD: Mutex<Held> = Mutex::new(Held {
    tokens: Vec::new(),
    tags: Vec::new(),
});

fn held() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Придерживает строку учёта локального вывода `text` (вызывает [`cache::note_tokens`]): запись
/// очереди получает её долю по своим строкам.
pub fn hold_tokens(line: TokenLine, text: &str) {
    held().tokens.push((line, text.to_string()));
}

/// Придерживает часть вывода команды с классом и предметом (M8.10 §4.1): [`push`] кладёт её
/// отдельной записью. Пустой текст — ничего.
pub fn hold_tag(tag: Tag) {
    if !tag.text.trim().is_empty() {
        held().tags.push(tag);
    }
}

fn take_held() -> Held {
    std::mem::take(&mut *held())
}

/// Место, оставленное в канале ответу первого `prompt` (дайджест старта Kimi Code): справке
/// препроцессинга (`deep`, M8.4) — [`DEEP_ROOM`], подсказкам — [`PROMPT_ROOM`]. Дайджест не в
/// очереди (не Kimi; Kimi ≥ порога — `additionalContext` сразу, M8.10 §4.3) — 0: `prompt` его
/// не выдаёт, справке остаётся весь канал.
pub fn kept(env: &Env, deep: bool) -> usize {
    if env.defers(Kind::SessionStart) {
        room(true, deep)
    } else {
        0
    }
}

/// Место ответа самого запроса в выводе `prompt`: справка препроцессинга (`deep`, M8.4) —
/// [`DEEP_ROOM`], подсказки — [`PROMPT_ROOM`], запроса не будет — 0.
pub fn room(prompt: bool, deep: bool) -> usize {
    match (prompt, deep) {
        (false, _) => 0,
        (true, true) => DEEP_ROOM,
        (true, false) => PROMPT_ROOM,
    }
}

/// Файл очереди сессии.
pub fn path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PREFIX}{}.json", session_file_part(session)))
}

/// Файл выданных ссылок сессии.
pub fn ids_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{IDS_PREFIX}{}.json", session_file_part(session)))
}

/// Файл подтверждений показа сессии.
pub fn ack_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{ACK_PREFIX}{}.json", session_file_part(session)))
}

/// Записи моложе `ttl` (момент `at`).
fn fresh(at: Timestamp, ttl: Duration, now: u64) -> bool {
    now.saturating_sub(at.0) <= ttl.as_millis() as u64
}

/// Пустой список — файл удаляется, иначе пишется; сбой — строка в журнал и `false`.
fn write_or_remove<T: Serialize>(env: &Env, path: &std::path::Path, v: &[T], what: &str) -> bool {
    let r = if v.is_empty() {
        std::fs::remove_file(path).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
    } else {
        cache::write_json_file(path, &v)
    };
    match r {
        Ok(()) => true,
        Err(e) => {
            env.log(&format!("запись {what}: {e}"));
            false
        }
    }
}

/// Очередь под замком: живые записи (моложе срока класса, по времени) передаются `f`, итог
/// пишется обратно (пусто — файл удаляется).
fn with_queue<T>(
    env: &Env,
    session: &str,
    wait: Duration,
    f: impl FnOnce(&mut Vec<Item>) -> T,
) -> T {
    with_queue_saved(env, session, wait, f).0
}

/// [`with_queue`] и признак «очередь на диске — итог `f`»: записана или не менялась (M8.10 §11,
/// D50: отметка «показан» — только после записи в очередь).
fn with_queue_saved<T>(
    env: &Env,
    session: &str,
    wait: Duration,
    f: impl FnOnce(&mut Vec<Item>) -> T,
) -> (T, bool) {
    let path = path(env, session);
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let lock = file_lock(&path, wait);
    let mut q: Vec<Item> = match read_json_file::<Vec<Item>>(&path) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            env.log(&format!(
                "очередь отложенного вывода битая, начата заново: {e}"
            ));
            Vec::new()
        }
    };
    let before = q.clone();
    let now = Timestamp::now().0;
    let n = q.len();
    q.retain(|i| fresh(i.at, i.class().ttl(), now));
    if q.len() < n {
        env.log(&format!(
            "отложенный вывод: записей старше срока отброшено: {}",
            n - q.len()
        ));
    }
    q.sort_by_key(|i| i.at);
    let out = f(&mut q);
    let saved = if q != before || (q.is_empty() && path.exists()) {
        write_or_remove(env, &path, &q, "очереди отложенного вывода")
    } else {
        true
    };
    drop(lock);
    (out, saved)
}

/// Строки текста без краёв пробелов, без пустых.
fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty())
}

/// Учёт записи с текстом `text` из придержанных строк учёта (строка, её текст): текст строки
/// целиком в записи — строка как есть, частью — оценка общих строк, не входит — ничего.
fn share(held: &[(TokenLine, String)], text: &str) -> Vec<TokenLine> {
    let mine: HashSet<&str> = lines_of(text).collect();
    held.iter()
        .filter_map(|(line, t)| {
            let all: Vec<&str> = lines_of(t).collect();
            let common: Vec<&str> = all.iter().copied().filter(|l| mine.contains(l)).collect();
            if common.is_empty() {
                None
            } else if common.len() == all.len() {
                Some(line.clone())
            } else {
                Some(TokenLine {
                    e: line.e.clone(),
                    t: cache::estimate_tokens(&common.join("\n")),
                })
            }
        })
        .collect()
}

/// Записи одного вывода `text` команды `kind` (M8.10 §4.1): остаток вывода без придержанных
/// частей — первой записью (`other`; частей нет — весь вывод записью класса команды), затем
/// каждая часть ([`hold_tag`]) — своей; момент — общий, учёт — по строкам записи ([`share`]).
fn split(kind: &str, text: &str, held: Held, at: Timestamp) -> Vec<Item> {
    let Held { tokens, tags } = held;
    let mut rest: Vec<&str> = text.lines().collect();
    for tag in &tags {
        for l in lines_of(&tag.text) {
            if let Some(p) = rest.iter().position(|r| r.trim() == l) {
                rest.remove(p);
            }
        }
    }
    let item = |text: &str, class: Class, subject: Option<String>, ack: Option<String>| Item {
        at,
        kind: kind.to_string(),
        text: text.to_string(),
        tokens: share(&tokens, text),
        class: Some(class),
        subject,
        ack,
    };
    let mut items = Vec::new();
    let rest = rest.join("\n");
    if !rest.trim().is_empty() {
        let class = if tags.is_empty() {
            Class::of_kind(kind)
        } else {
            Class::Other
        };
        items.push(item(rest.trim(), class, None, None));
    }
    for t in tags {
        items.push(item(t.text.trim(), t.class, t.subject, t.ack));
    }
    items
}

/// Запись `it` — в очередь с правилом склейки (см. модуль).
fn add(q: &mut Vec<Item>, it: Item) {
    let class = it.class();
    if class == Class::Digest {
        q.retain(|i| i.class() != Class::Digest);
    } else if it.subject.is_some() {
        q.retain(|i| !(i.class() == class && i.subject == it.subject));
    } else if q.iter().any(|i| i.kind == it.kind && i.text == it.text) {
        return;
    }
    q.push(it);
}

/// Больше [`DEFER_MAX`] записей — уходят наименее ценные ([`Class::rank`]), из них —
/// старейшие; дайджест не вытесняется.
fn evict(q: &mut Vec<Item>) {
    while q.len() > DEFER_MAX {
        let Some(i) = (0..q.len())
            .filter(|&i| q[i].class() != Class::Digest)
            .min_by_key(|&i| (q[i].class().rank(), q[i].at))
        else {
            break;
        };
        q.remove(i);
    }
}

/// Вывод команды хука — в очередь сессии (см. модуль); пустой вывод или нет сессии — ничего
/// (придержанный учёт и части отбрасываются: выдачи не будет). Вывод `session-start` начинает
/// эпоху ссылок сессии ([`new_start`]). `true` — вывод записан в очередь (M8.10 §11, D50: после
/// этого — действия «после вывода», `output::run_emitted`); нечего писать или запись не удалась
/// — `false`.
pub fn push(env: &Env, session: Option<&str>, out: &Output) -> bool {
    let held = take_held();
    let (Some(id), Output::Context { text, .. }) = (session, out) else {
        return false;
    };
    let items = split(env.kind.as_str(), text, held, Timestamp::now());
    if items.is_empty() {
        return false;
    }
    let ((), saved) = with_queue_saved(env, id, PUSH_WAIT, |q| {
        if env.kind == Kind::SessionStart {
            new_start(env, id, q, None);
        }
        for it in items {
            add(q, it);
        }
        evict(q);
    });
    saved
}

/// Дайджест старта `text` выдан агенту сразу (Kimi ≥ порога: `additionalContext`, M8.10 §4.3) —
/// учёт ссылок §4.1 тот же, что у дайджеста из очереди ([`new_start`]): вставка в результат
/// инструмента и `prompt` не повторяют строк с его ссылками, прежний дайджест очереди не выдаётся.
/// Пустой текст — ничего (как у [`push`]).
pub fn start_delivered(env: &Env, session: &str, text: &str) {
    if env.agent != Agent::Kimi || text.trim().is_empty() {
        return;
    }
    with_queue(env, session, PUSH_WAIT, |q| {
        new_start(env, session, q, Some(text))
    });
}

/// Новый старт сессии `id` (под замком очереди `q`): выданные ссылки забываются, прежняя запись
/// `digest` снимается (её заменит новый дайджест — записью очереди или выдачей сразу); ссылки
/// дайджеста `delivered`, выданного сразу, — в выданные.
fn new_start(env: &Env, id: &str, q: &mut Vec<Item>, delivered: Option<&str>) {
    clear_ids_held(env, id);
    q.retain(|i| i.class() != Class::Digest);
    let ids = delivered.map(refs).unwrap_or_default();
    if !ids.is_empty() {
        add_ids(env, id, &ids);
    }
}

/// Бюджет отложенного вывода в `prompt`: канал агента без места ответа запроса `room`
/// ([`room`]).
pub fn budget(agent: Agent, room: usize) -> usize {
    output::channel_max(agent).saturating_sub(room)
}

/// Ссылки на записи памяти в тексте по порядку (без повторов).
fn refs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in REF.find_iter(text) {
        if !out.iter().any(|r| r == m.as_str()) {
            out.push(m.as_str().to_string());
        }
    }
    out
}

/// Часть выдачи: записи очереди `items` (у сводки файлов — все записи `file`) и её текст.
struct Unit {
    items: Vec<usize>,
    text: String,
    /// Фильтр строк по выданным ссылкам (у дайджеста и сводки — нет).
    filter: bool,
    /// Сводка файлов: учёт — оценкой строки.
    summary: bool,
}

impl Unit {
    fn one(q: &[Item], i: usize) -> Unit {
        Unit {
            items: vec![i],
            text: q[i].text.clone(),
            filter: q[i].class() != Class::Digest,
            summary: false,
        }
    }

    fn is_file(&self, q: &[Item]) -> bool {
        !self.summary && q[self.items[0]].class() == Class::File
    }
}

/// Тексты частей после фильтров (см. модуль), как если бы все прежние части выданы: строка,
/// выданная прежней частью, и строка, все ссылки которой выданы (`known` или прежней частью).
fn sift(units: &[Unit], known: &HashSet<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut ids: HashSet<String> = known.clone();
    units
        .iter()
        .map(|u| {
            let kept: Vec<&str> = u
                .text
                .lines()
                .filter(|l| {
                    let t = l.trim();
                    if t.is_empty() {
                        return true;
                    }
                    if seen.contains(t) {
                        return false;
                    }
                    let r = refs(t);
                    !(u.filter && !r.is_empty() && r.iter().all(|x| ids.contains(x)))
                })
                .collect();
            let text = kept.join("\n").trim().to_string();
            seen.extend(lines_of(&text).map(str::to_string));
            ids.extend(refs(&text));
            text
        })
        .collect()
}

/// Части с записями `file` одной сводкой на месте первой непустой из них (`files` — номера
/// непустых частей `file` в `units`, `texts` — их тексты после фильтров). В строке сводки нет
/// ссылок из `known` и из частей перед сводкой: они уже выданы (review T8 Minor 8).
fn summarize(
    q: &[Item],
    units: Vec<Unit>,
    texts: &[String],
    files: &[usize],
    known: &HashSet<String>,
) -> Vec<Unit> {
    let names: Vec<&str> = files
        .iter()
        .filter_map(|&u| q[units[u].items[0]].subject.as_deref())
        .collect();
    let first = files[0];
    let before: HashSet<String> = texts[..first].iter().flat_map(|t| refs(t)).collect();
    let mut ids: Vec<String> = Vec::new();
    for &u in files {
        for r in refs(&texts[u]) {
            if !known.contains(&r) && !before.contains(&r) && !ids.contains(&r) {
                ids.push(r);
            }
        }
    }
    ids.truncate(SUMMARY_IDS_MAX);
    let shown = names.len().min(FILES_SUMMARY_FROM);
    let more = files.len() - shown;
    let text = format!(
        "ZeroAIMemory: о файлах {} и ещё {more} в памяти: {}",
        names[..shown].join(", "),
        ids.join(" ")
    )
    .trim_end()
    .to_string();
    let all: Vec<usize> = units
        .iter()
        .filter(|u| u.is_file(q))
        .flat_map(|u| u.items.iter().copied())
        .collect();
    let mut out = Vec::new();
    for (n, u) in units.into_iter().enumerate() {
        if n == first {
            out.push(Unit {
                items: all.clone(),
                text: text.clone(),
                filter: false,
                summary: true,
            });
        } else if !u.is_file(q) {
            out.push(u);
        }
    }
    out
}

/// Итог отбора выдачи.
#[derive(Debug, Default, PartialEq)]
struct Picked {
    text: String,
    /// Номера записей очереди, снятых выдачей (по возрастанию).
    taken: Vec<usize>,
    /// Учёт выданного: строки одного вывода (момент записи, событие) — одной строкой.
    tokens: Vec<TokenLine>,
    /// Токены показа выданных записей (и снятых фильтром: их строки агент уже видел).
    acks: Vec<String>,
    /// Выданные ссылки.
    ids: Vec<String>,
}

/// Учёт части `u` с выданным текстом `text`: у записи — её придержанный учёт, у сводки —
/// оценка строки событием первой записи `file` с учётом.
fn unit_tokens(q: &[Item], u: &Unit, text: &str) -> Vec<(Timestamp, TokenLine)> {
    if u.summary {
        return u
            .items
            .iter()
            .find_map(|&i| q[i].tokens.first().map(|l| (q[i].at, l.e.clone())))
            .map(|(at, e)| {
                let t = cache::estimate_tokens(text);
                vec![(at, TokenLine { e, t })]
            })
            .unwrap_or_default();
    }
    u.items
        .iter()
        .flat_map(|&i| q[i].tokens.iter().map(move |l| (q[i].at, l.clone())))
        .collect()
}

/// Отбор выдачи из очереди `q` в `budget` единиц агента в порядке `key` (общее ядро выдачи, F32):
/// фильтры строк ([`sift`]), сводка файлов ([`summarize`]), бюджет (см. модуль). `key` — по номеру
/// и записи; `None` — запись не в этой выдаче (остаётся). `cut` (`prompt`) — первую запись больше
/// всего бюджета выдать началом, после не вошедшей записи ждут и все следующие (порядок времени);
/// без него (вставка §4.3, порядок ценности) не вошедшая запись ждёт целиком, а следующие, что
/// помещаются, выдаются; сводка файлов, стоящая за ней, собирается заново без неё (хвост M8.10
/// T9 N1).
fn pick<K: Ord>(
    q: &[Item],
    known: &HashSet<String>,
    budget: usize,
    agent: Agent,
    cut: bool,
    key: &impl Fn(usize, &Item) -> Option<K>,
) -> Picked {
    let mut keyed: Vec<(K, usize)> = (0..q.len())
        .filter_map(|i| key(i, &q[i]).map(|k| (k, i)))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let order: Vec<usize> = keyed.into_iter().map(|(_, i)| i).collect();
    // части без записей `skip` (не вошедших во вставку): фильтры, сводка файлов, снова фильтры
    let build = |skip: &HashSet<usize>| -> (Vec<Unit>, Vec<String>) {
        let units: Vec<Unit> = order
            .iter()
            .filter(|&&i| !skip.contains(&i))
            .map(|&i| Unit::one(q, i))
            .collect();
        let texts = sift(&units, known);
        let files: Vec<usize> = (0..units.len())
            .filter(|&u| units[u].is_file(q) && !texts[u].is_empty())
            .collect();
        if files.len() <= FILES_SUMMARY_FROM {
            return (units, texts);
        }
        let units = summarize(q, units, &texts, &files, known);
        let texts = sift(&units, known);
        (units, texts)
    };
    let mut skip: HashSet<usize> = HashSet::new();
    let (mut units, mut texts) = build(&skip);
    let mut parts: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut p = Picked::default();
    let mut tokens: Vec<(Timestamp, TokenLine)> = Vec::new();
    let mut n = 0;
    while n < units.len() {
        let (u, text) = (&units[n], &texts[n]);
        let sep = if parts.is_empty() { 0 } else { 2 };
        let size = output::size_in(text, agent);
        if !text.is_empty() && used + sep + size > budget {
            if !cut {
                // вставка (§4.3): не вошедшая часть ждёт целиком, следующие идут без неё —
                // фильтры пересчитываются: её строки и ссылки агенту не выданы (review T9
                // Minor 1); тексты прежних частей от следующих не зависят
                skip.extend(units[n].items.iter().copied());
                if units[n..].iter().any(|u| u.summary) {
                    // сводка файлов ещё впереди: её строка не повторяла ссылок этой части —
                    // пересборка без неё, сводка их несёт (хвост M8.10 T9 N1); части до `n` —
                    // те же (сводка стоит на месте первой непустой записи `file`)
                    (units, texts) = build(&skip);
                } else {
                    units.remove(n);
                    texts = sift(&units, known);
                }
                continue;
            }
            // запись больше всего бюджета (старый сервер не уложил) — её начало, иначе она не
            // вышла бы никогда; прочие ждут следующего `prompt`; обрезанная не подтверждается
            if parts.is_empty() {
                let cut = output::limit_within(text, budget, agent);
                if !cut.is_empty() {
                    p.taken.extend(&u.items);
                    tokens.extend(unit_tokens(q, u, &cut));
                    p.ids.extend(refs(&cut));
                    parts.push(cut);
                }
            }
            break;
        }
        n += 1;
        p.taken.extend(&u.items);
        // подтверждается и запись, снятая фильтром целиком: её цели агент видел другими строками
        // (review T8 Minor 1); учёта у неё нет
        p.acks
            .extend(u.items.iter().filter_map(|&i| q[i].ack.clone()));
        if text.is_empty() {
            continue;
        }
        used += sep + size;
        tokens.extend(unit_tokens(q, u, text));
        p.ids.extend(refs(text));
        parts.push(text.clone());
    }
    p.taken.sort_unstable();
    p.taken.dedup();
    let mut ids: Vec<String> = Vec::new();
    for r in std::mem::take(&mut p.ids) {
        if !ids.contains(&r) {
            ids.push(r);
        }
    }
    p.ids = ids;
    let mut merged: Vec<(Timestamp, TokenLine)> = Vec::new();
    for (at, l) in tokens {
        match merged.iter_mut().find(|(a, m)| *a == at && m.e == l.e) {
            Some((_, m)) => m.t += l.t,
            None => merged.push((at, l)),
        }
    }
    p.tokens = merged.into_iter().map(|(_, l)| l).collect();
    p.text = parts.join("\n\n");
    p
}

/// Порядок выдачи `prompt`: дайджест старта — первым, затем по времени.
fn prompt_key(i: &Item) -> (bool, Timestamp) {
    (i.class() != Class::Digest, i.at)
}

/// Выдача очереди сессии для `prompt` в `budget` единиц агента (см. модуль): текст выданных
/// записей через пустую строку; их придержанный учёт — в очередь учёта, токены показа — в
/// подтверждения, ссылки — в выданные. Агент без отложенного вывода, нет сессии или очереди —
/// пусто без чтения файлов.
pub fn take(env: &Env, session: Option<&str>, budget: usize) -> String {
    let Some(id) = session.filter(|_| env.agent == Agent::Kimi) else {
        return String::new();
    };
    if !path(env, id).is_file() {
        return String::new();
    }
    deliver(env, id, budget, Vec::new(), true, |_, i| {
        Some(prompt_key(i))
    })
}

/// Ценность записи во вставке в результат инструмента (M8.10 §4.3): `error`, `trigger`, `other`,
/// `file`; дайджест старта во вставку не идёт — он ждёт `prompt` (больше бюджета вставки, а
/// обрезка потеряла бы хвост) **[решение исполнителя M8.10]**.
fn inject_rank(c: Class) -> Option<u8> {
    match c {
        Class::Error => Some(0),
        Class::Trigger => Some(1),
        Class::Other => Some(2),
        Class::File => Some(3),
        Class::Digest => None,
    }
}

/// Вставка подсказок в результат инструмента (M8.10 §4.3; F32 — обёртка над ядром выдачи
/// [`deliver`]): записи своего вывода команды `own` (с придержанными учётом и частями, как у
/// [`push`]) — первыми, затем очередь сессии по ценности ([`inject_rank`]), внутри — по времени; в
/// `budget` единиц агента, запись больше остатка не обрезается — ждёт, следующие, что помещаются,
/// выдаются ([`pick`] без `cut`). Своё не вошедшее — в очередь по правилам [`push`]; выданное
/// снимается с очереди, учёт, подтверждения и выданные ссылки — как у [`take`]. Сессия сжата и
/// пакет восстановления не выдан ([`compacted`]) — только свой вывод, очередь ждёт, как у `prompt`:
/// подтверждения её записей ушли бы с `recovery` в эпоху до сжатия (review T9 Minor 2). Итог —
/// текст выданного через пустую строку; не Kimi, нет сессии — пусто (придержанное отброшено).
pub fn take_for_inject(env: &Env, session: Option<&str>, own: &Output, budget: usize) -> String {
    let held = take_held();
    let Some(id) = session.filter(|_| env.agent == Agent::Kimi) else {
        return String::new();
    };
    let mine = match own {
        Output::Context { text, .. } => split(env.kind.as_str(), text, held, Timestamp::now()),
        _ => Vec::new(),
    };
    let wait = compacted(env, Some(id));
    if mine.is_empty() && (wait || !path(env, id).is_file()) {
        return String::new();
    }
    let n = mine.len();
    deliver(env, id, budget, mine, false, |i, it| {
        if wait && i >= n {
            return None;
        }
        Some((i >= n, inject_rank(it.class())?, it.at))
    })
}

/// Общее ядро выдачи очереди: записи `own` (не из очереди, номера `0..own.len()`) и очередь — в
/// порядке `key` ([`pick`], `cut`); снятие выданного (своё не выданное — в очередь), выданные
/// ссылки, подтверждения, учёт.
fn deliver<K: Ord>(
    env: &Env,
    id: &str,
    budget: usize,
    own: Vec<Item>,
    cut: bool,
    key: impl Fn(usize, &Item) -> Option<K>,
) -> String {
    let agent = env.agent;
    let n = own.len();
    let p = with_queue(env, id, TAKE_WAIT, |q| {
        let known = read_ids(env, id);
        let mut all = own;
        all.append(q);
        let p = pick(&all, &known, budget, agent, cut, &key);
        let mut left = Vec::new();
        for (i, it) in all.into_iter().enumerate() {
            if p.taken.binary_search(&i).is_ok() {
                continue;
            }
            if i < n {
                left.push(it);
            } else {
                q.push(it);
            }
        }
        if !left.is_empty() {
            for it in left {
                add(q, it);
            }
            evict(q);
        }
        if !p.ids.is_empty() {
            add_ids(env, id, &p.ids);
        }
        p
    });
    if !p.acks.is_empty() {
        push_acks(env, id, &p.acks);
    }
    // учёт по фактической выдаче (M4.5 §9.5)
    if !p.text.is_empty() && !cache::is_holdout(env, id) {
        cache::queue_token_lines(env, id, &p.tokens);
    }
    p.text
}

/// Выданная ссылка и момент выдачи.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct IdMark {
    id: String,
    at: Timestamp,
}

/// Выданные ссылки сессии за сутки; битый файл — строка в журнал, начинаются заново.
fn read_marks(env: &Env, session: &str) -> Vec<IdMark> {
    let now = Timestamp::now().0;
    read_json_file::<Vec<IdMark>>(&ids_path(env, session))
        .unwrap_or_else(|e| {
            env.log(&format!("выданные ссылки битые, начаты заново: {e}"));
            None
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|m| fresh(m.at, DEFER_TTL, now))
        .collect()
}

/// Ссылки, выданные сессии за сутки.
fn read_ids(env: &Env, session: &str) -> HashSet<String> {
    read_marks(env, session).into_iter().map(|m| m.id).collect()
}

/// Выданные ссылки `new` — в файл сессии (не больше [`IDS_MAX`], старейшие уходят).
fn add_ids(env: &Env, session: &str, new: &[String]) {
    let mut v = read_marks(env, session);
    let at = Timestamp::now();
    v.retain(|m| !new.contains(&m.id));
    v.extend(new.iter().map(|id| IdMark { id: id.clone(), at }));
    let over = v.len().saturating_sub(IDS_MAX);
    v.drain(..over);
    write_or_remove(env, &ids_path(env, session), &v, "выданных ссылок");
}

/// Выданные ссылки сессии забываются (сжатие контекста) — под замком очереди, как прочие правки
/// ссылок (рецензия B Minor 1: параллельный `post-tool`, дописывающий ссылки под замком, иначе
/// мог вернуть прочитанный до удаления список); замок не взят за [`PUSH_WAIT`] — без него.
pub fn clear_ids(env: &Env, session: &str) {
    let lock = file_lock(&path(env, session), PUSH_WAIT);
    clear_ids_held(env, session);
    drop(lock);
}

/// [`clear_ids`], когда замок очереди уже взят вызывающим (новый старт, [`new_start`]).
fn clear_ids_held(env: &Env, session: &str) {
    let _ = std::fs::remove_file(ids_path(env, session));
}

/// Ссылки `ids` забываются (под замком очереди): строка с ними снова выдаётся. Повтор подсказки
/// триггера через `REPEAT_AFTER` вызовов `pre-tool` (M8.7 §4.3) — осознанный **[решение
/// контроллера M8.10, i:01M94WDZ94EAWARGXMTZ8XDQD6]**. Нет файла — ничего.
pub fn forget_ids(env: &Env, session: &str, ids: &[String]) {
    let file = ids_path(env, session);
    if ids.is_empty() || !file.is_file() {
        return;
    }
    let lock = file_lock(&path(env, session), PUSH_WAIT);
    let mut v = read_marks(env, session);
    let n = v.len();
    v.retain(|m| !ids.contains(&m.id));
    if v.len() != n {
        write_or_remove(env, &file, &v, "выданных ссылок");
    }
    drop(lock);
}

/// Ссылки вывода `prompt` (`text`: выдача очереди, ответ запроса, пакет восстановления) — в
/// выданные сессии (M8.10 §4.1 «выданы в этой сессии», review T8 Minor 2): очередь не повторит
/// строку, все ссылки которой агент уже получил. Только Kimi Code; нет ссылок — ничего.
pub fn remember_ids(env: &Env, session: &str, text: &str) {
    if env.agent != Agent::Kimi {
        return;
    }
    let ids = refs(text);
    if ids.is_empty() {
        return;
    }
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let lock = file_lock(&path(env, session), TAKE_WAIT);
    add_ids(env, session, &ids);
    drop(lock);
}

fn read_acks(env: &Env, path: &std::path::Path) -> Vec<String> {
    read_json_file::<Vec<String>>(path)
        .unwrap_or_else(|e| {
            env.log(&format!("подтверждения показа битые, начаты заново: {e}"));
            None
        })
        .unwrap_or_default()
}

/// Старейшие сверх [`ACK_MAX`] — отбрасываются со строкой в журнал.
fn cap_acks(env: &Env, v: &mut Vec<String>) {
    let over = v.len().saturating_sub(ACK_MAX);
    if over > 0 {
        v.drain(..over);
        env.log(&format!(
            "подтверждения показа: больше {ACK_MAX} — старейшие отброшены: {over}"
        ));
    }
}

/// Токены показа выданных записей — в подтверждения сессии (под замком файла).
fn push_acks(env: &Env, session: &str, new: &[String]) {
    let path = ack_path(env, session);
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let lock = file_lock(&path, TAKE_WAIT);
    let mut v = read_acks(env, &path);
    v.extend(new.iter().cloned());
    cap_acks(env, &mut v);
    write_or_remove(env, &path, &v, "подтверждений показа");
    drop(lock);
}

/// Подтверждения показа сессии для поля `ack` запроса `/recall` (M8.10 §4.2): не больше
/// [`ACK_MAX`], старейшие сверх — отброшены со строкой в журнал; нет файла — пусто.
pub fn acks(env: &Env, session: &str) -> Vec<String> {
    let path = ack_path(env, session);
    if !path.is_file() {
        return Vec::new();
    }
    let mut v = read_acks(env, &path);
    cap_acks(env, &mut v);
    v
}

/// Отправленные подтверждения `sent` (ответ 2xx) снимаются; добавленные после отправки
/// остаются. Пусто — файл удаляется.
pub fn clear_acks(env: &Env, session: &str, sent: &[String]) {
    if sent.is_empty() {
        return;
    }
    let path = ack_path(env, session);
    let lock = file_lock(&path, TAKE_WAIT);
    let mut v = read_acks(env, &path);
    v.retain(|t| !sent.contains(t));
    write_or_remove(env, &path, &v, "подтверждений показа");
    drop(lock);
}

/// Префикс метки сжатия контекста сессии Kimi Code (M8.5): `cache/kcompact-<сессия>.json`.
pub const COMPACT_PREFIX: &str = "kcompact-";

/// Файл метки сжатия сессии.
pub fn compact_mark_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir().join(format!(
        "{COMPACT_PREFIX}{}.json",
        session_file_part(session)
    ))
}

/// Метка «контекст Kimi Code сжат» (M8.5, `PreCompact`/`PostCompact` хука `checkpoint`): у Kimi
/// нет `SessionStart compact`, пакет восстановления приходит со следующим `prompt`
/// ([`compacted`]); выданные ссылки сессии забываются (M8.10 §4.1: контекст потерян). Не Kimi —
/// ничего; сбой записи — строка в журнал.
pub fn mark_compacted(env: &Env, session: &str) {
    if env.agent != Agent::Kimi {
        return;
    }
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let body = format!("{{\"at\":{}}}", Timestamp::now().0);
    if let Err(e) = cache::write_atomic(&compact_mark_path(env, session), body.as_bytes()) {
        env.log(&format!("метка сжатия Kimi: {e}"));
    }
    clear_ids(env, session);
}

/// Сессия Kimi Code сжата и пакет восстановления ещё не выдан.
pub fn compacted(env: &Env, session: Option<&str>) -> bool {
    env.agent == Agent::Kimi && session.is_some_and(|id| compact_mark_path(env, id).is_file())
}

/// Пакет восстановления выдан — метка снимается.
pub fn clear_compacted(env: &Env, session: &str) {
    let _ = std::fs::remove_file(compact_mark_path(env, session));
}

const RECOVERY_PREFIX: &str = "krecovery-";

fn recovery_mark_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir().join(format!(
        "{RECOVERY_PREFIX}{}.json",
        session_file_part(session)
    ))
}

/// После пакета восстановления Kimi следующий шаг должен продвинуть работу, а не повторять обзор.
pub fn mark_recovery(env: &Env, session: &str) {
    if env.agent != Agent::Kimi {
        return;
    }
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    let body = format!("{{\"at\":{}}}", Timestamp::now().0);
    if let Err(e) = cache::write_atomic(&recovery_mark_path(env, session), body.as_bytes()) {
        env.log(&format!("метка восстановления Kimi: {e}"));
    }
}

pub fn recovery_pending(env: &Env, session: Option<&str>) -> bool {
    env.agent == Agent::Kimi && session.is_some_and(|id| recovery_mark_path(env, id).is_file())
}

pub fn clear_recovery(env: &Env, session: &str) {
    let _ = std::fs::remove_file(recovery_mark_path(env, session));
}

/// Вывод `prompt` с отложенным текстом `pending` первым (через пустую строку); предел канала
/// применит вывод ([`Output::render`]).
pub fn join(event: &str, pending: &str, out: Output) -> Output {
    if pending.trim().is_empty() {
        return out;
    }
    match out {
        Output::Context { text, .. } => {
            Output::context(event, &format!("{}\n\n{}", pending.trim_end(), text.trim()))
        }
        _ => Output::context(event, pending),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тесты модуля — по одному: придержанное ([`HELD`]) общее на процесс.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn env(name: &str, kind: Kind) -> Env {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-deferred")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        // придержанное прошлым тестом (паника до `push`) — не в этот
        take_held();
        Env {
            kind,
            agent: Agent::Kimi,
            started: std::time::Instant::now(),
            cwd: root.clone(),
            root: root.clone(),
            solution: None,
            home: root.join("home"),
            budget: kind.default_budget_ms(),
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            compact_prompt: None,
            start_hooks: None,
            inject: false,
            proxy_note: None,
        }
    }

    fn ctx(t: &str) -> Output {
        Output::context("X", t)
    }

    fn at(e: &Env, kind: Kind) -> Env {
        Env { kind, ..e.clone() }
    }

    /// Ссылка `<буква>:<ULID>` с номером `n` (26 знаков Crockford).
    fn rf(letter: char, n: u32) -> String {
        format!("{letter}:01M9{n:022}")
    }

    /// Команда хука, которая кладёт запись класса.
    fn kind_of(class: Class) -> Kind {
        match class {
            Class::Digest => Kind::SessionStart,
            Class::Error | Class::File => Kind::PostTool,
            Class::Trigger | Class::Other => Kind::PreTool,
        }
    }

    /// Вывод `text` — одной частью класса `class` с предметом `subject`.
    fn put(e: &Env, class: Class, subject: Option<&str>, text: &str) {
        hold_tag(Tag {
            class,
            subject: subject.map(str::to_string),
            text: text.to_string(),
            ack: None,
        });
        push(&at(e, kind_of(class)), Some("s"), &ctx(text));
    }

    fn queue(e: &Env) -> Vec<Item> {
        read_json_file::<Vec<Item>>(&path(e, "s"))
            .unwrap()
            .unwrap_or_default()
    }

    /// Дайджест старта — первым и заменяет прежний; повтор той же подсказки не добавляется;
    /// строка, выданная раньше, не повторяется; выданное снимается с очереди.
    #[test]
    fn order_replace_and_dedupe() {
        let _g = serial();
        let e = env("order", Kind::PreTool);
        push(&e, Some("s1"), &ctx("ZeroAIMemory: для *.sh: LF"));
        push(
            &at(&e, Kind::SessionStart),
            Some("s1"),
            &ctx("## Дайджест 1"),
        );
        push(
            &at(&e, Kind::SessionStart),
            Some("s1"),
            &ctx("## Дайджест 2"),
        );
        push(&e, Some("s1"), &ctx("ZeroAIMemory: для *.sh: LF"));
        push(
            &at(&e, Kind::PostTool),
            Some("s1"),
            &ctx("ZeroAIMemory: для *.sh: LF\nZeroAIMemory: ошибка разбиралась"),
        );
        // нет сессии и пустой вывод — ничего, и «не записано» (M8.10 §11, D50: действия после
        // вывода не выполняются); записанный вывод — `true`
        assert!(!push(&e, None, &ctx("без сессии")));
        assert!(!push(&e, Some("s1"), &Output::Empty));
        assert!(push(&e, Some("s9"), &ctx("ZeroAIMemory: записано")));
        let t = take(&at(&e, Kind::Prompt), Some("s1"), 7000);
        assert_eq!(
            t,
            "## Дайджест 2\n\nZeroAIMemory: для *.sh: LF\n\nZeroAIMemory: ошибка разбиралась"
        );
        assert!(!path(&e, "s1").exists(), "выданное снято с очереди");
        assert_eq!(take(&at(&e, Kind::Prompt), Some("s1"), 7000), "");
    }

    /// Не влезшее ждёт следующего `prompt`; первая запись больше бюджета — обрезается.
    #[test]
    fn budget_keeps_rest_and_cuts_oversized_first() {
        let _g = serial();
        let e = env("budget", Kind::PostTool);
        push(&e, Some("s"), &ctx(&"a".repeat(60)));
        push(&e, Some("s"), &ctx(&"b".repeat(60)));
        let p = at(&e, Kind::Prompt);
        assert_eq!(take(&p, Some("s"), 100), "a".repeat(60));
        assert_eq!(take(&p, Some("s"), 100), "b".repeat(60));
        let long = "строка подсказки\n".repeat(40);
        push(&at(&e, Kind::SessionStart), Some("s"), &ctx(&long));
        let t = take(&p, Some("s"), 200);
        assert!(output::size_in(&t, Agent::Kimi) <= 200, "{t}");
        assert!(
            t.starts_with("строка подсказки\n") && t.contains("обрезаны"),
            "{t}"
        );
        assert!(!path(&e, "s").exists());
    }

    /// Старше суток — отбрасывается без выдачи и учёта; учёт выданного — при выдаче.
    #[test]
    fn ttl_and_tokens_on_delivery() {
        let _g = serial();
        let e = env("ttl", Kind::PreTool);
        let old = Item {
            at: Timestamp(Timestamp::now().0 - DEFER_TTL.as_millis() as u64 - 1000),
            kind: "pre-tool".into(),
            text: "старое".into(),
            tokens: vec![TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: 3,
            }],
            class: None,
            subject: None,
            ack: None,
        };
        cache::write_json_file(&path(&e, "s"), &vec![old]).unwrap();
        hold_tokens(
            TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: 7,
            },
            "свежее",
        );
        push(&e, Some("s"), &ctx("свежее"));
        let p = at(&e, Kind::Prompt);
        assert!(
            !cache::tokens_path(&p, "s").exists(),
            "учёт — не при записи"
        );
        assert_eq!(take(&p, Some("s"), 7000), "свежее");
        let q = std::fs::read_to_string(cache::tokens_path(&p, "s")).unwrap();
        assert_eq!(q.trim(), r#"{"e":"pre_tool","t":7}"#);
        // не Kimi — очередь не читается
        let claude = Env {
            agent: Agent::Claude,
            ..p.clone()
        };
        push(&e, Some("s2"), &ctx("x"));
        assert_eq!(take(&claude, Some("s2"), 7000), "");
        assert!(path(&e, "s2").exists());
    }

    /// M8.10 §4.1: новая запись с тем же классом и предметом заменяет прежнюю (другой предмет и
    /// другой класс — нет); дайджест — один; остаток вывода без частей — запись `other`; учёт
    /// вывода делится по строкам частей.
    #[test]
    fn glue_by_subject() {
        let _g = serial();
        let e = env("glue", Kind::PreTool);
        put(
            &e,
            Class::Trigger,
            Some("t1"),
            "ZeroAIMemory: для *.sh: LF v1",
        );
        put(
            &e,
            Class::Trigger,
            Some("t2"),
            "ZeroAIMemory: для *.ps1: BOM",
        );
        put(
            &e,
            Class::Trigger,
            Some("t1"),
            "ZeroAIMemory: для *.sh: LF v2",
        );
        put(
            &e,
            Class::File,
            Some("a.rs"),
            "ZeroAIMemory: о файле a.rs: v1",
        );
        // тот же предмет у другого класса — своя запись
        put(
            &e,
            Class::Error,
            Some("a.rs"),
            "ZeroAIMemory: ошибка про a.rs",
        );
        put(
            &e,
            Class::File,
            Some("a.rs"),
            "ZeroAIMemory: о файле a.rs: v2",
        );
        put(&e, Class::Digest, None, "## Дайджест 1");
        put(&e, Class::Digest, None, "## Дайджест 2");
        // вывод с частью и остатком (доставка с опозданием): учёт — по строкам
        hold_tokens(
            TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: 100,
            },
            "опоздавшее\nZeroAIMemory: для *.md: заголовок",
        );
        hold_tag(Tag {
            class: Class::Trigger,
            subject: Some("t3".into()),
            text: "ZeroAIMemory: для *.md: заголовок".into(),
            ack: None,
        });
        push(
            &e,
            Some("s"),
            &ctx("опоздавшее\nZeroAIMemory: для *.md: заголовок"),
        );
        let q = queue(&e);
        let got: Vec<(Class, Option<&str>, &str)> = q
            .iter()
            .map(|i| (i.class(), i.subject.as_deref(), i.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (Class::Trigger, Some("t2"), "ZeroAIMemory: для *.ps1: BOM"),
                (Class::Trigger, Some("t1"), "ZeroAIMemory: для *.sh: LF v2"),
                (Class::Error, Some("a.rs"), "ZeroAIMemory: ошибка про a.rs"),
                (Class::File, Some("a.rs"), "ZeroAIMemory: о файле a.rs: v2"),
                (Class::Digest, None, "## Дайджест 2"),
                (Class::Other, None, "опоздавшее"),
                (
                    Class::Trigger,
                    Some("t3"),
                    "ZeroAIMemory: для *.md: заголовок"
                ),
            ]
        );
        let other = &q[5];
        let t3 = &q[6];
        assert_eq!(other.at, t3.at, "части одного вывода — один момент");
        assert_eq!(
            other.tokens,
            [TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: cache::estimate_tokens("опоздавшее"),
            }]
        );
        assert_eq!(
            t3.tokens,
            [TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: cache::estimate_tokens("ZeroAIMemory: для *.md: заголовок"),
            }]
        );
        // в файле — класс строкой snake_case, `ack` без значения не пишется
        let raw = std::fs::read_to_string(path(&e, "s")).unwrap();
        assert!(raw.contains(r#""class": "trigger""#), "{raw}");
        assert!(!raw.contains("\"ack\""), "{raw}");
        // выдача: строки одного вывода — одной строкой учёта
        let p = at(&e, Kind::Prompt);
        let t = take(&p, Some("s"), 7000);
        assert!(t.starts_with("## Дайджест 2\n\n"), "{t}");
        let lines = std::fs::read_to_string(cache::tokens_path(&p, "s")).unwrap();
        let sum = cache::estimate_tokens("опоздавшее")
            + cache::estimate_tokens("ZeroAIMemory: для *.md: заголовок");
        assert_eq!(lines.trim(), format!(r#"{{"e":"pre_tool","t":{sum}}}"#));
    }

    /// M8.10 §4.1: строка, все ссылки которой уже выданы (более ранней записью этой выдачи или
    /// прежней выдачей сессии), не выдаётся при любой формулировке; строка с новой ссылкой —
    /// выдаётся; дайджест фильтра не знает; новый старт сессии забывает выданное.
    #[test]
    fn glue_by_seen_ids_any_wording() {
        let _g = serial();
        let e = env("ids", Kind::PreTool);
        let (a, b, c, d) = (rf('i', 1), rf('i', 2), rf('n', 3), rf('i', 4));
        put(
            &e,
            Class::Digest,
            None,
            &format!("## Дайджест\nZeroAIMemory: ловушка X [gotcha] {a}"),
        );
        put(
            &e,
            Class::Trigger,
            Some("t1"),
            &format!("ZeroAIMemory: для *.sh: ловушка X другими словами [gotcha·th] {a}"),
        );
        put(
            &e,
            Class::Trigger,
            Some("t2"),
            &format!("ZeroAIMemory: для *.sh: другое [gotcha·th] {b}"),
        );
        let p = at(&e, Kind::Prompt);
        assert_eq!(
            take(&p, Some("s"), 7000),
            format!(
                "## Дайджест\nZeroAIMemory: ловушка X [gotcha] {a}\n\n\
                 ZeroAIMemory: для *.sh: другое [gotcha·th] {b}"
            )
        );
        assert!(!path(&e, "s").exists(), "запись без строк снята с очереди");
        // следующая выдача помнит выданное; внутри записи фильтра нет
        put(
            &e,
            Class::Error,
            Some("Bash:fp"),
            &format!(
                "ZeroAIMemory: к ошибке: снова про X {a}\nZeroAIMemory: новое {c}\n\
                 ZeroAIMemory: то же новое иначе {c}\nZeroAIMemory: старое и новое {b} {d}"
            ),
        );
        assert_eq!(
            take(&p, Some("s"), 7000),
            format!(
                "ZeroAIMemory: новое {c}\nZeroAIMemory: то же новое иначе {c}\n\
                 ZeroAIMemory: старое и новое {b} {d}"
            )
        );
        let ids = read_ids(&p, "s");
        for r in [&a, &b, &c, &d] {
            assert!(ids.contains(r), "{r}: {ids:?}");
        }
        // новый старт сессии — выданное забыто
        put(&e, Class::Digest, None, "## Дайджест 2");
        assert!(!ids_path(&e, "s").exists());
        put(
            &e,
            Class::Error,
            Some("Bash:fp"),
            &format!("ZeroAIMemory: к ошибке: снова про X {a}"),
        );
        assert_eq!(
            take(&p, Some("s"), 7000),
            format!("## Дайджест 2\n\nZeroAIMemory: к ошибке: снова про X {a}")
        );
    }

    /// M8.10 §4.1: срок по классу — `file` 2 ч, прочие — сутки; запись без класса
    /// (`session-start`) — дайджест.
    #[test]
    fn ttl_by_class() {
        let _g = serial();
        assert_eq!(Class::File.ttl(), Duration::from_secs(2 * 3600));
        for c in [Class::Digest, Class::Error, Class::Trigger, Class::Other] {
            assert_eq!(c.ttl(), Duration::from_secs(24 * 3600), "{c:?}");
        }
        let e = env("ttl-class", Kind::PreTool);
        let hours = |h: u64| Timestamp(Timestamp::now().0 - h * 3600 * 1000);
        let item = |h: u64, kind: &str, class: Option<Class>, text: &str| Item {
            at: hours(h),
            kind: kind.into(),
            text: text.into(),
            tokens: Vec::new(),
            class,
            subject: None,
            ack: None,
        };
        let q = vec![
            item(3, "post-tool", Some(Class::File), "файл 3 ч"),
            item(1, "post-tool", Some(Class::File), "файл 1 ч"),
            item(3, "pre-tool", Some(Class::Other), "прочее 3 ч"),
            item(23, "pre-tool", Some(Class::Trigger), "триггер 23 ч"),
            item(25, "post-tool", Some(Class::Error), "ошибка 25 ч"),
            item(25, "session-start", Some(Class::Digest), "дайджест 25 ч"),
            item(3, "session-start", None, "дайджест без класса 3 ч"),
        ];
        cache::write_json_file(&path(&e, "s"), &q).unwrap();
        assert_eq!(
            take(&at(&e, Kind::Prompt), Some("s"), 7000),
            "дайджест без класса 3 ч\n\nтриггер 23 ч\n\nпрочее 3 ч\n\nфайл 1 ч"
        );
    }

    /// M8.10 §4.1: сверх 32 записей уходят старейшие `file`, затем `other`, затем `trigger` и
    /// `error`; дайджест — никогда.
    #[test]
    fn evict_by_value_digest_never() {
        let _g = serial();
        let e = env("evict", Kind::PreTool);
        put(&e, Class::Digest, None, "дайджест");
        for i in 0..4 {
            put(
                &e,
                Class::File,
                Some(format!("f{i}").as_str()),
                &format!("файл {i}"),
            );
        }
        for i in 0..8 {
            put(&e, Class::Other, None, &format!("прочее {i}"));
        }
        for i in 0..10 {
            put(
                &e,
                Class::Trigger,
                Some(format!("t{i}").as_str()),
                &format!("триггер {i}"),
            );
        }
        for i in 0..10 {
            put(
                &e,
                Class::Error,
                Some(format!("e{i}").as_str()),
                &format!("ошибка {i}"),
            );
        }
        // 33-я запись: ушёл старейший файл
        let q = queue(&e);
        assert_eq!(q.len(), DEFER_MAX);
        assert!(!q.iter().any(|i| i.text == "файл 0"));
        assert!(q.iter().any(|i| i.text == "файл 1"));
        // ещё 5 ошибок: три файла, затем два старейших «прочее»
        for i in 10..15 {
            put(
                &e,
                Class::Error,
                Some(format!("e{i}").as_str()),
                &format!("ошибка {i}"),
            );
        }
        let q = queue(&e);
        assert_eq!(q.len(), DEFER_MAX);
        let count = |c: Class| q.iter().filter(|i| i.class() == c).count();
        assert_eq!(count(Class::Digest), 1);
        assert_eq!(count(Class::File), 0);
        assert_eq!(count(Class::Other), 6);
        assert_eq!(count(Class::Trigger), 10);
        assert_eq!(count(Class::Error), 15);
        assert!(
            !q.iter()
                .any(|i| i.text == "прочее 0" || i.text == "прочее 1")
        );
        assert!(q.iter().any(|i| i.text == "прочее 2"));
        // одни ошибки и дайджест: уходят старейшие ошибки и триггеры, дайджест остаётся
        for i in 15..60 {
            put(
                &e,
                Class::Error,
                Some(format!("e{i}").as_str()),
                &format!("ошибка {i}"),
            );
        }
        let q = queue(&e);
        assert_eq!(q.len(), DEFER_MAX);
        assert_eq!(q.iter().filter(|i| i.class() == Class::Digest).count(), 1);
        assert!(q.iter().any(|i| i.text == "ошибка 59"));
        assert!(!q.iter().any(|i| i.class() == Class::Trigger));
    }

    /// M8.10 §4.1: больше трёх непустых записей `file` в выдаче — одна строка сводки на месте
    /// первой (до трёх имён, «и ещё N», до 8 новых ссылок); учёт — оценка строки; три — без
    /// сводки.
    #[test]
    fn files_summary_over_three() {
        let _g = serial();
        let e = env("summary", Kind::PreTool);
        let r = |n: u32| rf('i', n);
        put(
            &e,
            Class::Trigger,
            Some("t1"),
            &format!("ZeroAIMemory: триггер {}", r(90)),
        );
        let names = ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"];
        for (n, f) in names.into_iter().enumerate() {
            let n = n as u32 * 2;
            let text = format!(
                "ZeroAIMemory: о файле {f} в памяти: Заголовок [gotcha] {}; Ещё [note] {}",
                r(n),
                r(n + 1)
            );
            hold_tokens(
                TokenLine {
                    e: cache::TOKENS_PRE_TOOL.into(),
                    t: 50,
                },
                &text,
            );
            put(&e, Class::File, Some(f), &text);
        }
        put(&e, Class::Other, None, "ZeroAIMemory: прочее");
        let p = at(&e, Kind::Prompt);
        let summary = format!(
            "ZeroAIMemory: о файлах a.rs, b.rs, c.rs и ещё 2 в памяти: {}",
            (0..8).map(r).collect::<Vec<_>>().join(" ")
        );
        assert_eq!(
            take(&p, Some("s"), 7000),
            format!(
                "ZeroAIMemory: триггер {}\n\n{summary}\n\nZeroAIMemory: прочее",
                r(90)
            )
        );
        assert!(!path(&e, "s").exists(), "записи файлов сняты сводкой");
        let lines = std::fs::read_to_string(cache::tokens_path(&p, "s")).unwrap();
        assert_eq!(
            lines.trim(),
            format!(
                r#"{{"e":"pre_tool","t":{}}}"#,
                cache::estimate_tokens(&summary)
            )
        );
        // три записи `file` — каждая своей строкой
        for f in ["x.rs", "y.rs", "z.rs"] {
            put(
                &e,
                Class::File,
                Some(f),
                &format!("ZeroAIMemory: о файле {f}"),
            );
        }
        assert_eq!(
            take(&p, Some("s"), 7000),
            "ZeroAIMemory: о файле x.rs\n\nZeroAIMemory: о файле y.rs\n\nZeroAIMemory: о файле z.rs"
        );
    }

    /// Файл очереди 0.0.33 (записи без `class`, `subject`, `ack`) читается: `session-start` —
    /// дайджест (первым), прочее — `other`; токен показа выданной записи — в подтверждения.
    #[test]
    fn reads_old_queue_file() {
        let _g = serial();
        let e = env("old", Kind::PreTool);
        let now = Timestamp::now().0;
        // ровно поля 0.0.33: без `class`, `subject`, `ack`
        let raw = serde_json::json!([
            {"at": now - 2000, "kind": "post-tool", "text": "ZeroAIMemory: ошибка",
             "tokens": [{"e": "post_tool_local", "t": 4}]},
            {"at": now - 1000, "kind": "session-start", "text": "## Дайджест"},
        ])
        .to_string();
        std::fs::create_dir_all(e.cache_dir()).unwrap();
        std::fs::write(path(&e, "s"), raw).unwrap();
        let q = queue(&e);
        assert_eq!(
            q.iter().map(Item::class).collect::<Vec<_>>(),
            [Class::Other, Class::Digest]
        );
        assert_eq!(
            take(&at(&e, Kind::Prompt), Some("s"), 7000),
            "## Дайджест\n\nZeroAIMemory: ошибка"
        );
        // запись нового формата с токеном показа: после выдачи — в подтверждения
        hold_tag(Tag {
            class: Class::Error,
            subject: Some("Bash:fp".into()),
            text: "ZeroAIMemory: к ошибке".into(),
            ack: Some("tok-1".into()),
        });
        push(
            &at(&e, Kind::PostTool),
            Some("s"),
            &ctx("ZeroAIMemory: к ошибке"),
        );
        assert!(acks(&e, "s").is_empty(), "до выдачи — не подтверждено");
        assert_eq!(
            take(&at(&e, Kind::Prompt), Some("s"), 7000),
            "ZeroAIMemory: к ошибке"
        );
        assert_eq!(acks(&e, "s"), ["tok-1"]);
    }

    /// M8.10 §4.2: подтверждений не больше 32 (старейшие — со строкой в журнале); отправленные
    /// снимаются, добавленные после отправки — остаются.
    #[test]
    fn acks_capped_and_cleared() {
        let _g = serial();
        let e = env("acks", Kind::Prompt);
        let old: Vec<String> = (0..30).map(|i| format!("old-{i}")).collect();
        push_acks(&e, "s", &old);
        push_acks(&e, "s", &["n1".to_string(), "n2".into(), "n3".into()]);
        let v = acks(&e, "s");
        assert_eq!(v.len(), ACK_MAX);
        assert_eq!(v[0], "old-1");
        assert_eq!(v[31], "n3");
        let log = std::fs::read_to_string(e.log_path()).unwrap();
        assert!(log.contains("старейшие отброшены: 1"), "{log}");
        clear_acks(&e, "s", &v[..20]);
        let rest = acks(&e, "s");
        assert_eq!(rest, v[20..]);
        // добавленное во время отправки остаётся
        push_acks(&e, "s", &["n4".to_string()]);
        clear_acks(&e, "s", &rest);
        assert_eq!(acks(&e, "s"), ["n4"]);
        clear_acks(&e, "s", &["n4".to_string()]);
        assert!(!ack_path(&e, "s").exists());
    }

    /// Review T8 Minor 1: запись, снятая фильтром целиком (её ссылка выдана дайджестом той же
    /// выдачи), подтверждает свой токен; обрезанная первая запись — нет.
    #[test]
    fn filtered_entry_acked_cut_not() {
        let _g = serial();
        let e = env("filtered-ack", Kind::PreTool);
        let a = rf('i', 1);
        let digest = format!("## Дайджест\nZeroAIMemory: ловушка [gotcha] {a}");
        put(&e, Class::Digest, None, &digest);
        let hint = format!("ZeroAIMemory: эта ошибка уже разбиралась: ловушка [gotcha·th] {a}");
        hold_tag(Tag {
            class: Class::Error,
            subject: Some("Bash:fp".into()),
            text: hint.clone(),
            ack: Some("tok-a".into()),
        });
        push(&at(&e, Kind::PostTool), Some("s"), &ctx(&hint));
        let p = at(&e, Kind::Prompt);
        assert_eq!(take(&p, Some("s"), 7000), digest);
        assert!(
            !path(&e, "s").exists(),
            "снятая фильтром запись — с очереди"
        );
        assert_eq!(acks(&p, "s"), ["tok-a"]);
        clear_acks(&p, "s", &["tok-a".to_string()]);
        // обрезанная первая запись — без подтверждения
        let long = format!("ZeroAIMemory: строка подсказки {}\n", rf('i', 2)).repeat(40);
        hold_tag(Tag {
            class: Class::Error,
            subject: Some("Bash:fp2".into()),
            text: long.clone(),
            ack: Some("tok-cut".into()),
        });
        push(&at(&e, Kind::PostTool), Some("s"), &ctx(&long));
        let t = take(&p, Some("s"), 200);
        assert!(t.contains("обрезаны"), "{t}");
        assert!(acks(&p, "s").is_empty(), "{:?}", acks(&p, "s"));
    }

    /// Review T8 Minor 8: строка сводки файлов не повторяет ссылку, выданную прежней частью этой
    /// выдачи (дайджестом).
    #[test]
    fn files_summary_skips_ids_of_earlier_parts() {
        let _g = serial();
        let e = env("summary-ids", Kind::PreTool);
        let r = |n: u32| rf('i', n);
        let digest = format!("## Дайджест\nZeroAIMemory: ловушка [gotcha] {}", r(0));
        put(&e, Class::Digest, None, &digest);
        for (n, f) in ["a.rs", "b.rs", "c.rs", "d.rs"].into_iter().enumerate() {
            put(
                &e,
                Class::File,
                Some(f),
                &format!(
                    "ZeroAIMemory: о файле {f} в памяти: Ловушка [gotcha] {}; Своё [note] {}",
                    r(0),
                    r(n as u32 + 1)
                ),
            );
        }
        assert_eq!(
            take(&at(&e, Kind::Prompt), Some("s"), 7000),
            format!(
                "{digest}\n\nZeroAIMemory: о файлах a.rs, b.rs, c.rs и ещё 1 в памяти: {} {} {} {}",
                r(1),
                r(2),
                r(3),
                r(4)
            )
        );
    }

    /// Решение контроллера M8.10 (i:01M94WDZ94EAWARGXMTZ8XDQD6): ссылка, забытая повтором
    /// триггера, снова выдаётся; прочие выданные помнятся; без файла — ничего.
    #[test]
    fn forget_ids_lets_repeat_through() {
        let _g = serial();
        let e = env("forget", Kind::PreTool);
        let (a, b) = (rf('i', 1), rf('i', 2));
        let line = |x: &str| format!("ZeroAIMemory: для *.sh: ловушка [gotcha·th] {x}");
        put(&e, Class::Trigger, Some("t1"), &line(&a));
        put(&e, Class::Trigger, Some("t2"), &line(&b));
        let p = at(&e, Kind::Prompt);
        assert_eq!(
            take(&p, Some("s"), 7000),
            format!("{}\n\n{}", line(&a), line(&b))
        );
        // повтор без забывания — снят фильтром выданных ссылок
        put(&e, Class::Trigger, Some("t1"), &line(&a));
        assert_eq!(take(&p, Some("s"), 7000), "");
        assert!(!path(&e, "s").exists());
        // повтор M8.7 §4.3: ссылка забыта — строка выдаётся снова, `b` помнится
        forget_ids(&e, "s", std::slice::from_ref(&a));
        put(&e, Class::Trigger, Some("t1"), &line(&a));
        put(&e, Class::Trigger, Some("t2"), &line(&b));
        assert_eq!(take(&p, Some("s"), 7000), line(&a));
        let ids = read_ids(&p, "s");
        assert!(ids.contains(&a) && ids.contains(&b), "{ids:?}");
        clear_ids(&e, "s");
        forget_ids(&e, "s", std::slice::from_ref(&a));
        assert!(!ids_path(&e, "s").exists());
    }

    /// Рецензия B Minor 1: `clear_ids` (сжатие Kimi) ждёт замок очереди, как `forget_ids`:
    /// замок занят — ждёт не меньше [`PUSH_WAIT`] и (fail-open) удаляет файл ссылок без него;
    /// замок свободен — удаляет, и замок после него снят.
    #[test]
    fn clear_ids_takes_queue_lock() {
        let _g = serial();
        let e = env("clear-ids-lock", Kind::Checkpoint);
        let _ = cache::create_cache_dir(&e.cache_dir());
        let ids = ids_path(&e, "s");
        let lock_file = path(&e, "s").with_file_name(format!(
            ".{}.lock",
            path(&e, "s").file_name().unwrap().to_string_lossy()
        ));
        std::fs::write(&ids, "[]").unwrap();
        let held = file_lock(&path(&e, "s"), PUSH_WAIT).expect("замок свободен");
        assert!(lock_file.is_file());
        let t = std::time::Instant::now();
        clear_ids(&e, "s");
        assert!(t.elapsed() >= PUSH_WAIT, "{:?}", t.elapsed());
        assert!(!ids.exists());
        drop(held);
        assert!(!lock_file.exists());
        std::fs::write(&ids, "[]").unwrap();
        clear_ids(&e, "s");
        assert!(!ids.exists() && !lock_file.exists());
    }

    /// Review T8 Minor 2: ссылки вывода `prompt` (ответ запроса) — в выданные: очередь не
    /// повторит строку о них; не Kimi — ничего.
    #[test]
    fn remember_ids_from_prompt_output() {
        let _g = serial();
        let e = env("remember", Kind::Prompt);
        let a = rf('i', 1);
        remember_ids(
            &e,
            "s",
            &format!("ZeroAIMemory: к запросу: ловушка [gotcha·th] {a}\nстрока без ссылок"),
        );
        assert!(read_ids(&e, "s").contains(&a));
        put(
            &e,
            Class::Error,
            Some("Bash:fp"),
            &format!("ZeroAIMemory: эта ошибка уже разбиралась: ловушка [gotcha·th] {a}"),
        );
        assert_eq!(take(&e, Some("s"), 7000), "");
        let claude = Env {
            agent: Agent::Claude,
            ..e.clone()
        };
        remember_ids(&claude, "s2", &rf('i', 2));
        assert!(!ids_path(&e, "s2").exists());
    }

    /// Review T8 Minor 7: битый файл выданных ссылок — строка в журнал, ссылки начинаются заново.
    #[test]
    fn broken_ids_file_logged() {
        let _g = serial();
        let e = env("ids-broken", Kind::Prompt);
        std::fs::create_dir_all(e.cache_dir()).unwrap();
        std::fs::write(ids_path(&e, "s"), "{битый").unwrap();
        assert!(read_ids(&e, "s").is_empty());
        let log = std::fs::read_to_string(e.log_path()).unwrap_or_default();
        assert!(
            log.contains("выданные ссылки битые, начаты заново"),
            "{log}"
        );
    }

    /// M8.10 §4.3 (review T9 Minor 1, Minor 5): вставка — свой вывод первым, затем очередь по
    /// ценности; запись больше остатка не обрезается и ждёт, а следующие, что помещаются,
    /// выдаются с фильтрами без неё (её ссылка не считается выданной); дайджест ждёт `prompt`;
    /// своя запись больше бюджета — в очередь с придержанным учётом и выдаётся потом с ним.
    #[test]
    fn inject_waits_whole_skips_digest_queues_own() {
        let _g = serial();
        let e = env("inject", Kind::PostTool);
        let x = rf('i', 1);
        put(&e, Class::Digest, None, "## Дайджест");
        // ошибка (ранг 0) — 176 байт, больше бюджета 100
        let big = format!("ZeroAIMemory: ошибка {x}\n{}", "д".repeat(60));
        put(&e, Class::Error, Some("Bash:big"), &big);
        // триггер с той же ссылкой — 57 байт
        let trig = format!("ZeroAIMemory: триггер {x}");
        put(&e, Class::Trigger, Some("t1"), &trig);
        // свой вывод — 143 байта, с учётом
        let own = format!("ZeroAIMemory: своё {}", "о".repeat(60));
        hold_tokens(
            TokenLine {
                e: cache::TOKENS_POST_TOOL_LOCAL.into(),
                t: 9,
            },
            &own,
        );
        assert_eq!(take_for_inject(&e, Some("s"), &ctx(&own), 100), trig);
        assert!(read_ids(&e, "s").contains(&x));
        let q = queue(&e);
        assert_eq!(q.len(), 3, "{q:?}");
        assert!(
            q.iter().any(|i| i.text == big),
            "ошибка ждёт целиком: {q:?}"
        );
        assert!(q.iter().any(|i| i.class() == Class::Digest), "{q:?}");
        let mine = q.iter().find(|i| i.text == own).expect("своё — в очереди");
        assert_eq!(mine.class(), Class::Other);
        assert_eq!(
            mine.tokens,
            [TokenLine {
                e: cache::TOKENS_POST_TOOL_LOCAL.into(),
                t: 9
            }]
        );
        assert!(
            !cache::tokens_path(&e, "s").exists(),
            "своё не выдано — без учёта"
        );
        // бюджет шире — ошибка (строка со ссылкой `x` уже выдана) и своё; дайджест ждёт
        let got = take_for_inject(&e, Some("s"), &Output::Empty, 3000);
        assert_eq!(got, format!("{}\n\n{own}", "д".repeat(60)));
        let q = queue(&e);
        assert_eq!(q.len(), 1, "{q:?}");
        assert_eq!(q[0].class(), Class::Digest);
        let t = std::fs::read_to_string(cache::tokens_path(&e, "s")).unwrap();
        assert_eq!(t.trim(), r#"{"e":"post_tool_local","t":9}"#);
    }

    /// Хвост M8.10 T9 N1: часть перед сводкой файлов не вошла во вставку — сводка собирается без
    /// неё и несёт ссылку, которую до того «выдавала» эта часть (и файл, чья строка из-за неё
    /// была снята фильтром); ошибка ждёт целиком и выдаётся потом без строки с уже выданной
    /// ссылкой.
    #[test]
    fn inject_summary_rebuilt_without_skipped_part() {
        let _g = serial();
        let e = env("inject-summary", Kind::PostTool);
        let x = rf('i', 1);
        let r = |n: u32| rf('i', n);
        // ошибка (ранг 0) — 456 байт, больше бюджета 400
        let big = format!("ZeroAIMemory: ошибка {x}\n{}", "д".repeat(200));
        assert_eq!(big.len(), 456);
        put(&e, Class::Error, Some("Bash:big"), &big);
        // a.rs — только ссылка `x` (за ошибкой её строка снята бы фильтром), b–e.rs — r2–r5
        put(
            &e,
            Class::File,
            Some("a.rs"),
            &format!("ZeroAIMemory: о файле a.rs в памяти: Ловушка [gotcha] {x}"),
        );
        for (n, f) in ["b.rs", "c.rs", "d.rs", "e.rs"].into_iter().enumerate() {
            put(
                &e,
                Class::File,
                Some(f),
                &format!(
                    "ZeroAIMemory: о файле {f} в памяти: Своё [note] {}",
                    r(n as u32 + 2)
                ),
            );
        }
        let summary = format!(
            "ZeroAIMemory: о файлах a.rs, b.rs, c.rs и ещё 2 в памяти: {x} {} {} {} {}",
            r(2),
            r(3),
            r(4),
            r(5)
        );
        assert_eq!(take_for_inject(&e, Some("s"), &Output::Empty, 400), summary);
        let q = queue(&e);
        assert_eq!(q.len(), 1, "{q:?}");
        assert_eq!(q[0].text, big);
        assert!(read_ids(&e, "s").contains(&x));
        // бюджет шире — ошибка без строки с выданной ссылкой
        assert_eq!(
            take_for_inject(&e, Some("s"), &Output::Empty, 3000),
            "д".repeat(200)
        );
        assert!(queue(&e).is_empty());
    }

    /// Review T9 Minor 2: сессия сжата, пакет восстановления не выдан — вставка выдаёт только свой
    /// вывод, очередь и подтверждения её записей ждут (как у `prompt`); метка снята — очередь
    /// выдаётся, токен — в подтверждения.
    #[test]
    fn inject_after_compact_own_only() {
        let _g = serial();
        let e = env("inject-compact", Kind::PostTool);
        let err = format!("ZeroAIMemory: ошибка {}", rf('i', 1));
        hold_tag(Tag {
            class: Class::Error,
            subject: Some("Bash:x".into()),
            text: err.clone(),
            ack: Some("tok-1".into()),
        });
        push(&e, Some("s"), &ctx(&err));
        mark_compacted(&e, "s");
        assert_eq!(take_for_inject(&e, Some("s"), &Output::Empty, 3000), "");
        let own = format!("ZeroAIMemory: своё {}", rf('i', 2));
        assert_eq!(take_for_inject(&e, Some("s"), &ctx(&own), 3000), own);
        assert_eq!(queue(&e).len(), 1);
        assert!(acks(&e, "s").is_empty());
        clear_compacted(&e, "s");
        assert_eq!(take_for_inject(&e, Some("s"), &Output::Empty, 3000), err);
        assert!(queue(&e).is_empty());
        assert_eq!(acks(&e, "s"), ["tok-1"]);
    }

    /// Review T9 Important 1 (§4.1 «по id»): дайджест, выданный сразу (Kimi ≥ порога), — новый
    /// старт, как у дайджеста из очереди: выданные ссылки забыты, его ссылки — в выданных,
    /// прежний дайджест очереди снят, прочие записи остаются; строка с его ссылкой вставкой не
    /// выдаётся; пустой текст — ничего.
    #[test]
    fn start_delivered_resets_ids_and_digest() {
        let _g = serial();
        let e = env("start-delivered", Kind::SessionStart);
        let (old, dig, other) = (rf('i', 1), rf('n', 2), rf('i', 3));
        put(
            &e,
            Class::Digest,
            None,
            &format!("## Старый дайджест {old}"),
        );
        remember_ids(&e, "s", &old);
        let file = format!("ZeroAIMemory: о файле a.rs в памяти: правило [rule] {dig}");
        put(&e, Class::File, Some("a.rs"), &file);
        let trig = format!("ZeroAIMemory: триггер {other}");
        put(&e, Class::Trigger, Some("t1"), &trig);
        start_delivered(&e, "s", " \n");
        assert_eq!(queue(&e).len(), 3);
        assert!(read_ids(&e, "s").contains(&old));
        start_delivered(&e, "s", &format!("## Дайджест\nправило {dig}"));
        assert_eq!(read_ids(&e, "s"), HashSet::from([dig.clone()]));
        let q = queue(&e);
        assert_eq!(q.len(), 2, "{q:?}");
        assert!(q.iter().all(|i| i.class() != Class::Digest), "{q:?}");
        let p = at(&e, Kind::PostTool);
        assert_eq!(take_for_inject(&p, Some("s"), &Output::Empty, 3000), trig);
        assert!(queue(&e).is_empty());
    }

    #[test]
    fn join_puts_pending_first() {
        // `env` сбрасывает придержанное ([`HELD`]) — по одному с прочими тестами модуля
        let _g = serial();
        let o = join("UserPromptSubmit", "отложенное", ctx("подсказка"));
        assert_eq!(
            o,
            Output::context("UserPromptSubmit", "отложенное\n\nподсказка")
        );
        let o = join("UserPromptSubmit", "отложенное", Output::Empty);
        assert_eq!(o, Output::context("UserPromptSubmit", "отложенное"));
        assert_eq!(join("E", " ", Output::Empty), Output::Empty);
        assert_eq!(
            budget(Agent::Kimi, room(true, false)),
            output::KIMI_MAX_BYTES - PROMPT_ROOM
        );
        assert_eq!(
            budget(Agent::Kimi, room(false, true)),
            output::KIMI_MAX_BYTES
        );
        // M8.4: справке препроцессинга — 4500 байт, отложенному — 3000
        assert_eq!(budget(Agent::Kimi, room(true, true)), 3000);
        let kimi = env("kept", Kind::SessionStart);
        let claude = Env {
            agent: Agent::Claude,
            ..kimi.clone()
        };
        assert_eq!(kept(&claude, true), 0);
        assert_eq!(kept(&kimi, false), PROMPT_ROOM);
        assert_eq!(kept(&kimi, true), DEEP_ROOM);
        // M8.10 §4.3: Kimi ≥ порога — дайджест не в очереди, место не держится
        let inject = Env {
            inject: true,
            ..kimi.clone()
        };
        assert_eq!(kept(&inject, true), 0);
        assert_eq!(kept(&inject, false), 0);
    }
}
