//! Итог субагента в снимке его сессии (M8.8 §2.3, [`zam_core::snapshot::SubagentData`]): сбор из
//! журнала субагента адаптерами снимка ([`Collector`]) и детерминированные эвристики без модели.
//!
//! - **Действия** — вызовы инструментов субагента (`SubagentHandback` Claude Code — не действие:
//!   так же считает `totalToolUseCount` ответа инструмента `Agent`).
//! - **Прочитанные файлы** — инструмент чтения (`Read` Claude Code и Kimi Code, `read_file` Codex)
//!   и команды чтения оболочки (`cat`, `head`, `tail`, `sed -n`, `nl`, `less`, `bat`, `type`,
//!   `Get-Content`: у Codex файлы читаются только так) — [`read_paths`]; пути — относительно
//!   корня решения, вне корня — пропуск.
//! - **Записи памяти** — из ответа инструмента записи (MCP `memory_log`, `memory_update_entry`,
//!   `memory_write` с любым именем сервера — по суффиксу, [`is_memory_tool`]): ссылки после
//!   «Записано», «Обновлено», «Новая», «Захвачена» ([`refs_after_verbs`]); из вывода команд `zam`
//!   записи (`zam log <вид>`, `zam task`, `zam insight`, `zam question`, `zam idea`, `zam write`):
//!   строки `<id>@<ревизия>` с буквой ссылки по виду записи ([`zam_letter`]) и те же глаголы.
//!   Ответ с ошибкой — не запись.
//! - **Итог** — сообщение инструмента `SubagentHandback` (Claude Code 2.1.271+: тогда
//!   `last_assistant_message` входа хука — заключительный текст, а не отчёт), иначе
//!   `last_assistant_message` / ответ инструмента делегирования ([`SubOpts::last_message`]), иначе
//!   последний ответ модели в журнале. При обрезке — начало и конец ([`head_tail`]).
//! - **Факты** ([`facts`]) — точные значения из итога по образцу «фактлиста» pxpipe: ссылки на
//!   записи, `файл:строка`, пути, версии, хэши коммитов, числа с единицами — по порядку в тексте,
//!   без повторов и вложенных совпадений, до [`FACTS_TOKENS`] токенов (оценка ⌈символы / 3,5⌉, как
//!   `cache::estimate_tokens` клиента) и не больше `limits::FACTS_MAX`.
//!
//! Модуль, как и весь снимок, не зависит от остального клиента (`crate::…`).
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use zam_core::snapshot::{SnapshotData, SubagentData, SubagentSource, limits};
use zam_core::toolpath::glob_path;

/// Бюджет фактов итога, токенов (M8.8 §2.3).
pub const FACTS_TOKENS: u64 = 96;
/// Имя инструмента, которым субагент Claude Code сдаёт отчёт родителю.
pub const HANDBACK_TOOL: &str = "SubagentHandback";
/// Инструменты записи в память ZeroAIMemory (суффикс имени MCP-инструмента).
pub const MEMORY_TOOLS: [&str; 3] = ["memory_log", "memory_update_entry", "memory_write"];
/// Буквы ссылок записей и узлов, которые печатают ответы записи (`n:` — заметка `memory_write`).
const REF_LETTERS: &str = "icrtkqpwen";

/// Что известно об итоге субагента помимо его журнала (вход хука, очередь запусков).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubOpts {
    /// `agent_id` субагента из входа хука (у Claude Code — фильтр записей журнала с `agentId`).
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
    /// Задача из очереди запусков (`pre-tool` на инструменте делегирования); нет — первый запрос
    /// журнала субагента.
    pub task: Option<String>,
    /// Заголовок задачи (`description` вызова делегирования, M8.8.3); нет — `None`.
    pub title: Option<String>,
    /// `last_assistant_message` входа `SubagentStop` или текст ответа инструмента делегирования.
    pub last_message: Option<String>,
    /// Действий по источнику без журнала (`totalToolUseCount` ответа `Agent`).
    pub actions: Option<u32>,
    pub source: SubagentSource,
}

/// Ожидаемый ответ инструмента: запись в память (ссылки — в тексте ответа) или команда `zam`
/// записи (голые id `<id>@<rev>` с буквой вида).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Memory,
    Zam(Option<&'static str>),
}

/// Сборщик итога субагента внутри адаптера журнала (режим субагента [`super::TakeOpts`]).
#[derive(Debug, Default)]
pub struct Collector {
    root: PathBuf,
    /// [`SubOpts::last_message`]: итог сильнее последнего ответа журнала, слабее отчёта
    /// [`HANDBACK_TOOL`].
    last_message: Option<String>,
    files_read: Vec<String>,
    entries: Vec<String>,
    actions: u32,
    pending: HashMap<String, Pending>,
    handback: Option<String>,
    /// Последний ответ модели (текст после последнего вызова инструмента).
    text: Option<String>,
}

impl Collector {
    pub fn new(root: &Path, o: &SubOpts) -> Self {
        Collector {
            root: root.to_path_buf(),
            last_message: nonempty(&o.last_message),
            ..Collector::default()
        }
    }

    /// Вызов инструмента `name` с id `id`: действие (кроме [`HANDBACK_TOOL`]); запись в память —
    /// ожидание ответа. Ответ модели после вызова начинается заново.
    pub fn call(&mut self, id: Option<&str>, name: &str) {
        if name == HANDBACK_TOOL {
            return;
        }
        self.actions = self.actions.saturating_add(1);
        self.text = None;
        if is_memory_tool(name)
            && let Some(id) = id
        {
            self.pending.insert(id.to_string(), Pending::Memory);
        }
    }

    /// Отчёт `SubagentHandback` (последний — главный).
    pub fn handback(&mut self, message: &str) {
        let m = message.trim();
        if !m.is_empty() {
            self.handback = Some(m.to_string());
        }
    }

    /// Чтение файла `path` (абсолютного или относительно `cwd`).
    pub fn read(&mut self, path: &str, cwd: &Path) {
        if let Some(rel) = glob_path(path, cwd, &self.root) {
            self.files_read.push(rel);
        }
    }

    /// Команда оболочки (вызов уже учтён [`Collector::call`]): чтение файлов и команда `zam`
    /// записи — ожидание вывода.
    pub fn command(&mut self, id: Option<&str>, cmd: &str, cwd: &Path) {
        for p in read_paths(cmd) {
            self.read(&p, cwd);
        }
        if let (Some(id), Some(letter)) = (id, zam_letter(cmd)) {
            self.pending.insert(id.to_string(), Pending::Zam(letter));
        }
    }

    /// Ждёт ли сборщик ответа инструмента с этим id.
    pub fn wants(&self, id: &str) -> bool {
        self.pending.contains_key(id)
    }

    /// Есть ли ожидаемые ответы вообще.
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Ответ инструмента `id` (`failed` — с ошибкой): ссылки записей памяти.
    pub fn output(&mut self, id: &str, text: &str, failed: bool) {
        let Some(p) = self.pending.remove(id) else {
            return;
        };
        if failed {
            return;
        }
        let mut found = refs_after_verbs(text);
        if let Pending::Zam(Some(letter)) = p {
            found.extend(
                bare_ids(text)
                    .into_iter()
                    .map(|id| format!("{letter}:{id}")),
            );
        }
        for r in found {
            if !self.entries.contains(&r) {
                self.entries.push(r);
            }
        }
    }

    /// Ответ модели (текст одного сообщения): последний — кандидат итога.
    pub fn text(&mut self, t: &str) {
        let t = t.trim();
        if !t.is_empty() {
            self.text = Some(t.to_string());
        }
    }

    /// Ответ модели — продолжение текущего сообщения (Kimi Code: части одного шага).
    pub fn append_text(&mut self, t: &str) {
        let t = t.trim();
        if t.is_empty() {
            return;
        }
        match &mut self.text {
            Some(s) => {
                s.push('\n');
                s.push_str(t);
            }
            None => self.text = Some(t.to_string()),
        }
    }

    /// Итог журнала: [`SubagentData`] без задачи и типа (их добавит [`complete`]); итог — отчёт
    /// [`HANDBACK_TOOL`] (Claude Code 2.1.271+: тогда `last_assistant_message` — заключительный
    /// текст, а не отчёт), иначе сообщение входа, иначе последний ответ журнала.
    pub fn finish(self) -> SubagentData {
        SubagentData {
            result: self.handback.or(self.last_message).or(self.text),
            files_read: self.files_read,
            entries: self.entries,
            actions: Some(self.actions),
            ..SubagentData::default()
        }
    }
}

/// Непустая строка без краевых пробелов.
fn nonempty(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// Итог субагента в снимке: поле `subagent` из журнала ([`Collector::finish`]; журнала нет —
/// пустое) дополняется сведениями `o` — тип, задача (нет — первый запрос журнала), итог (без
/// журнала — `last_message`), действия без журнала, источник, факты итога.
pub fn complete(data: &mut SnapshotData, o: &SubOpts) {
    let mut sub = data.subagent.take().unwrap_or_default();
    sub.agent_type = nonempty(&o.agent_type).or(sub.agent_type);
    sub.task = nonempty(&o.task)
        .or(sub.task)
        .or_else(|| data.prompts.first().cloned());
    sub.title = nonempty(&o.title).or(sub.title);
    if sub.result.is_none() {
        sub.result = nonempty(&o.last_message);
    }
    if sub.actions.is_none() {
        sub.actions = o.actions;
    }
    sub.source = o.source;
    sub.facts = sub
        .result
        .as_deref()
        .map(|r| facts(r, &sub.entries))
        .unwrap_or_default();
    data.subagent = Some(sub);
}

/// Предел текста ответа инструмента для поиска ссылок записей, байт.
pub(super) const OUTPUT_SCAN_MAX: usize = 64 * 1024;

/// Текст ответа инструмента из JSON любой формы (строка, строка с JSON, блоки `{type: text,
/// text}`, `{content: …}`, `{Ok: …}`): все строки по порядку через перевод строки, до
/// [`OUTPUT_SCAN_MAX`] байт.
pub fn value_text(v: &serde_json::Value) -> String {
    fn walk(v: &serde_json::Value, out: &mut String, depth: u8) {
        use serde_json::Value;
        if out.len() >= OUTPUT_SCAN_MAX || depth > 8 {
            return;
        }
        match v {
            Value::String(s) => {
                let t = s.trim_start();
                if (t.starts_with('{') || t.starts_with('['))
                    && let Ok(inner) = serde_json::from_str::<Value>(s)
                {
                    walk(&inner, out, depth + 1);
                    return;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                let room = OUTPUT_SCAN_MAX.saturating_sub(out.len());
                let mut end = s.len().min(room);
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&s[..end]);
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out, depth + 1)),
            Value::Object(m) => m.values().for_each(|x| walk(x, out, depth + 1)),
            _ => {}
        }
    }
    let mut out = String::new();
    walk(v, &mut out, 0);
    out
}

/// Инструмент записи в память ZeroAIMemory: имя — `memory_log`, `memory_update_entry`,
/// `memory_write` или оканчивается на `__<имя>` / `.<имя>` (`mcp__zeroaimemory__memory_log` у
/// Claude Code и Kimi Code, имя сервера — любое), без учёта регистра ASCII.
pub fn is_memory_tool(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let last = n
        .rsplit("__")
        .next()
        .unwrap_or(&n)
        .rsplit(['.', '/'])
        .next()
        .unwrap_or(&n);
    MEMORY_TOOLS.contains(&last)
}

/// Инструмент чтения файла: `Read` (Claude Code, Kimi Code), `read_file` (Codex, по исходникам).
pub fn is_read_tool(name: &str) -> bool {
    matches!(name, "Read" | "read_file")
}

/// Программа слова команды: без пути и `.exe`, в нижнем регистре.
fn program(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let low = base.to_lowercase();
    low.strip_suffix(".exe").map(str::to_string).unwrap_or(low)
}

/// Слова простой команды без присваиваний окружения.
fn command_words(seg: &str) -> Vec<String> {
    zam_core::shell::words(seg)
        .into_iter()
        .skip_while(|w| zam_core::shell::is_assignment(w))
        .collect()
}

/// Программы чтения файла оболочкой.
const READ_PROGRAMS: [&str; 11] = [
    "cat",
    "head",
    "tail",
    "sed",
    "nl",
    "less",
    "more",
    "bat",
    "type",
    "get-content",
    "gc",
];

/// Пути файлов, которые команда читает ([`READ_PROGRAMS`]): аргументы без флагов; у `sed` первый
/// позиционный аргумент без `-e`/`-f` — сценарий; число после `-n`/`-c` у `head`/`tail` — не путь;
/// маски (`*`, `?`), перенаправления и подстановки — не пути.
pub fn read_paths(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in zam_core::shell::segments(cmd) {
        let words = command_words(seg);
        let Some(prog) = words.first().map(|w| program(w)) else {
            continue;
        };
        if !READ_PROGRAMS.contains(&prog.as_str()) {
            continue;
        }
        let mut script_given = prog != "sed";
        let mut skip_value = false;
        for w in &words[1..] {
            if skip_value {
                skip_value = false;
                continue;
            }
            if w.starts_with('-') {
                if prog == "sed" && (w == "-e" || w == "-f") {
                    script_given = true;
                    skip_value = true;
                } else if matches!(prog.as_str(), "head" | "tail") && (w == "-n" || w == "-c") {
                    skip_value = true;
                } else if matches!(prog.as_str(), "get-content" | "gc")
                    && !w.eq_ignore_ascii_case("-path")
                    && !w.eq_ignore_ascii_case("-literalpath")
                {
                    // параметры PowerShell со значением: `-TotalCount 5`, `-Tail 10`, `-Encoding x`
                    skip_value = true;
                }
                continue;
            }
            if !script_given {
                script_given = true;
                continue;
            }
            let looks_path = !w.is_empty()
                && !w.contains(['*', '?', '<', '>', '|', '$', '`'])
                && !w.starts_with('+')
                && !w.chars().all(|c| c.is_ascii_digit());
            if looks_path {
                out.push(w.clone());
            }
        }
    }
    out
}

/// Буква ссылки записи по виду (`zam log <вид>`), как `zam_store::EntryKind::ref_letter`.
fn kind_letter(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "insight" => "i",
        "changelog" => "c",
        "release" => "r",
        "term" => "t",
        "task" => "k",
        "question" => "q",
        "report" => "p",
        "idea" => "w",
        _ => return None,
    })
}

/// Команда `zam` записи в память: `Some(буква)` — голые id вывода `<id>@<rev>` получают эту букву
/// (`log <вид>`, `task`, `insight`, `question`, `idea`, `write` — `n`); `Some(None)` — команда
/// `zam`, вывод которой несёт ссылки сам («Записано i:…»); не `zam` — `None`.
pub fn zam_letter(cmd: &str) -> Option<Option<&'static str>> {
    let mut found = None;
    for seg in zam_core::shell::segments(cmd) {
        let words = command_words(seg);
        if words.first().map(|w| program(w)).as_deref() != Some("zam") {
            continue;
        }
        let args: Vec<&str> = words[1..]
            .iter()
            .map(String::as_str)
            .filter(|w| !w.starts_with('-'))
            .collect();
        let letter = match args.first().copied() {
            Some("log") => args.get(1).and_then(|k| kind_letter(k)),
            Some("task") => Some("k"),
            Some("insight") => Some("i"),
            Some("question") => Some("q"),
            Some("idea") => Some("w"),
            Some("write") => Some("n"),
            Some("glossary") => Some("t"),
            _ => None,
        };
        match (letter, found) {
            (Some(l), _) => return Some(Some(l)),
            (None, None) => found = Some(None),
            _ => {}
        }
    }
    found
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("шаблон итога субагента"))
}

/// Id записи или узла: 26 символов Crockford.
const ID: &str = "[0-9A-HJKMNP-TV-Z]{26}";

/// Ссылки после глаголов ответа записи: «Записано i:…», «Обновлено k:…», «Новая i:…», «Захвачена
/// k:…» (ответы `memory_log`, `memory_update_entry`, `memory_write`).
pub fn refs_after_verbs(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let r = re(
        &RE,
        &format!(r"(?:Записано|Обновлено|Новая|Захвачена)\s+([{REF_LETTERS}]):({ID})\b"),
    );
    let mut out: Vec<String> = Vec::new();
    for c in r.captures_iter(text) {
        let s = format!("{}:{}", &c[1], &c[2]);
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Голые id вывода `zam` записи: строки `<id>@<ревизия>` (первое слово строки).
fn bare_ids(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let r = re(&RE, &format!(r"^({ID})@\d+\b"));
    text.lines()
        .filter_map(|l| r.captures(l.trim()).map(|c| c[1].to_string()))
        .collect()
}

/// Оценка токенов без токенизатора: ⌈символы / 3,5⌉ (как у клиента и сервера без модели).
pub fn approx_tokens(text: &str) -> u64 {
    (text.chars().count() as u64 * 2).div_ceil(7)
}

/// Шаблоны фактов по приоритету при наложении (раньше в тексте — раньше в списке).
fn fact_patterns() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [
            // ссылки на записи и узлы памяти
            format!(r"\b[{REF_LETTERS}]:{ID}\b"),
            // файл:строка[:колонка] и путь#Lстрока (абсолютный путь Windows — с буквой диска)
            r"(?:\b[A-Za-z]:[/\\])?[\w./\\-]*[\w-]\.[A-Za-z0-9]{1,8}(?::\d+(?:[:-]\d+)?|#L\d+(?:-L?\d+)?)".to_string(),
            // пути с каталогом и расширением
            r"(?:[A-Za-z]:)?(?:[\w.-]+[/\\])+[\w.-]*[\w-]\.[A-Za-z0-9]{1,8}\b".to_string(),
            // имена файлов с известным расширением
            r"\b[\w-]+\.(?:rs|toml|md|json|jsonl|yaml|yml|py|ts|tsx|js|jsx|go|java|kt|cs|cpp|cc|c|h|hpp|sql|sh|ps1|txt|lock|html|css|xml|proto)\b".to_string(),
            // версии
            r"\bv?\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?\b".to_string(),
            // числа с единицами
            r"\b\d+(?:[.,]\d+)?\s?(?:%|мс|ms|сек|с|s|мин|min|байт|bytes|КиБ|КБ|KB|KiB|МБ|MB|MiB|ГБ|GB|GiB|токенов|tokens|строк|lines|файлов|files|тестов|tests)(?:\b|$)".to_string(),
            // хэши коммитов (7–40 hex, с буквой и цифрой)
            r"\b[0-9a-f]{7,40}\b".to_string(),
        ]
        .iter()
        .map(|p| Regex::new(p).expect("шаблон факта"))
        .collect()
    })
}

/// Факты итога (см. модуль): совпадения шаблонов по порядку в тексте, без наложений и повторов,
/// без ссылок, уже записанных в `entries`; до [`FACTS_TOKENS`] токенов и `limits::FACTS_MAX`.
pub fn facts(text: &str, entries: &[String]) -> Vec<String> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (k, r) in fact_patterns().iter().enumerate() {
        for m in r.find_iter(text) {
            let s = m.as_str();
            // хэш — только с буквой и цифрой (иначе это число или слово)
            if k == fact_patterns().len() - 1
                && !(s.bytes().any(|b| b.is_ascii_digit())
                    && s.bytes().any(|b| b.is_ascii_alphabetic()))
            {
                continue;
            }
            spans.push((m.start(), m.end()));
        }
    }
    // раньше в тексте — первым; на одном месте — длиннее
    spans.sort_by_key(|&(b, e)| (b, std::cmp::Reverse(e)));
    let mut out: Vec<String> = Vec::new();
    let mut used = 0u64;
    let mut end = 0usize;
    for (b, e) in spans {
        if b < end {
            continue;
        }
        let f = text[b..e].trim_end_matches(['.', ',']).to_string();
        if f.is_empty() || out.contains(&f) || entries.contains(&f) {
            end = e;
            continue;
        }
        let cost = approx_tokens(&f) + 1;
        if used + cost > FACTS_TOKENS || out.len() >= limits::FACTS_MAX {
            break;
        }
        used += cost;
        end = e;
        out.push(f);
    }
    out
}

/// Не больше `n` символов: длиннее — начало (две трети) и конец, между ними `\n…\n`. Срез не
/// режет метку секрета `zam_secrets::SECRET_MARK`.
pub fn head_tail(s: &str, n: usize) -> String {
    const SEP: &str = "\n…\n";
    let count = s.chars().count();
    if count <= n {
        return s.to_string();
    }
    let room = n.saturating_sub(SEP.chars().count());
    let head_n = room * 2 / 3;
    let tail_n = room - head_n;
    let mark = zam_secrets::SECRET_MARK;
    let mut head_end = s.char_indices().nth(head_n).map_or(s.len(), |(i, _)| i);
    if let Some((i, _)) = s
        .match_indices(mark)
        .find(|(i, m)| *i < head_end && head_end < i + m.len())
    {
        head_end = i;
    }
    let mut tail_start = s
        .char_indices()
        .nth(count - tail_n)
        .map_or(s.len(), |(i, _)| i);
    if let Some((i, m)) = s
        .match_indices(mark)
        .find(|(i, m)| *i < tail_start && tail_start < i + m.len())
    {
        tail_start = i + m.len();
    }
    tail_start = tail_start.max(head_end);
    format!(
        "{}{SEP}{}",
        s[..head_end].trim_end(),
        s[tail_start..].trim_start()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "01M8T77K1GEW5V1KD0WC0XGFB0";
    const B: &str = "01M8SVE2NDEZ5V4GP8YJ2HD4N3";

    #[test]
    fn memory_tools_by_suffix() {
        for n in [
            "mcp__zeroaimemory__memory_log",
            "mcp__zam__memory_update_entry",
            "MCP__ZEROAIMEMORY__MEMORY_WRITE",
            "memory_log",
            "zeroaimemory.memory_log",
        ] {
            assert!(is_memory_tool(n), "{n}");
        }
        for n in [
            "mcp__zeroaimemory__memory_read",
            "Bash",
            "memory_logs",
            "x__log",
        ] {
            assert!(!is_memory_tool(n), "{n}");
        }
    }

    #[test]
    fn read_paths_of_commands() {
        assert_eq!(read_paths("cat src/a.rs"), ["src/a.rs"]);
        assert_eq!(read_paths("sed -n '1,200p' src/b.rs"), ["src/b.rs"]);
        assert_eq!(read_paths("sed -e 's/a/b/' x.md"), ["x.md"]);
        assert_eq!(
            read_paths("head -n 50 c.rs && tail -20 d.rs"),
            ["c.rs", "d.rs"]
        );
        assert_eq!(read_paths("nl -ba e.rs | sed -n '5,9p'"), ["e.rs"]);
        assert_eq!(
            read_paths("Get-Content -TotalCount 5 f.toml; gc -Path g.toml"),
            ["f.toml", "g.toml"]
        );
        assert!(read_paths("cat *.rs").is_empty());
        assert!(read_paths("cargo test").is_empty());
        assert!(read_paths("grep -n x src/a.rs").is_empty());
    }

    #[test]
    fn zam_write_letters() {
        assert_eq!(zam_letter("zam log insight --title x"), Some(Some("i")));
        assert_eq!(
            zam_letter("cd a && zam log changelog -m x"),
            Some(Some("c"))
        );
        assert_eq!(zam_letter("zam task status k:1 done"), Some(Some("k")));
        assert_eq!(zam_letter("zam.exe write knowledge:a/b"), Some(Some("n")));
        assert_eq!(zam_letter("zam search кэш"), Some(None));
        assert_eq!(zam_letter("cargo run -- zam log insight"), None);
    }

    #[test]
    fn entries_from_outputs() {
        let mut c = Collector::new(Path::new("/r"), &SubOpts::default());
        c.call(Some("t1"), "mcp__zeroaimemory__memory_log");
        c.call(Some("t2"), "Bash");
        c.command(Some("t2"), "zam log changelog --title x", Path::new("/r"));
        c.call(Some("t3"), "mcp__zeroaimemory__memory_update_entry");
        c.call(Some("t4"), "mcp__zeroaimemory__memory_log");
        assert!(c.wants("t1") && c.wants("t2") && c.waiting());
        c.output(
            "t1",
            &format!("Записано i:{A} insight/gotcha «x» rev1 · active\n~10 tok"),
            false,
        );
        c.output("t2", &format!("{B}@1\n"), false);
        c.output("t3", &format!("Обновлено k:{A} rev3"), false);
        c.output("t4", &format!("Записано i:{B}"), true);
        let d = c.finish();
        assert_eq!(
            d.entries,
            [format!("i:{A}"), format!("c:{B}"), format!("k:{A}")]
        );
        assert_eq!(d.actions, Some(4));
    }

    #[test]
    fn handback_beats_last_message() {
        let o = SubOpts {
            last_message: Some("из входа".into()),
            agent_type: Some("Explore".into()),
            ..SubOpts::default()
        };
        let mut c = Collector::new(Path::new("/r"), &o);
        c.text("промежуточный");
        c.call(Some("x"), "Read");
        c.text("последний ответ");
        let mut data = SnapshotData {
            prompts: vec!["найди вызовы".into()],
            subagent: Some(c.finish()),
            ..SnapshotData::default()
        };
        complete(&mut data, &o);
        let s = data.subagent.as_ref().unwrap();
        assert_eq!(s.result.as_deref(), Some("из входа"));
        assert_eq!(s.task.as_deref(), Some("найди вызовы"));
        assert_eq!(s.agent_type.as_deref(), Some("Explore"));
        // без сообщения входа — последний ответ журнала
        let mut c = Collector::new(Path::new("/r"), &SubOpts::default());
        c.text("последний ответ");
        assert_eq!(c.finish().result.as_deref(), Some("последний ответ"));
        // отчёт `SubagentHandback` журнала сильнее входа хука
        let mut c = Collector::new(Path::new("/r"), &o);
        c.handback("отчёт: src/a.rs:12");
        c.call(None, HANDBACK_TOOL);
        c.text("Готово.");
        let mut data = SnapshotData {
            subagent: Some(c.finish()),
            ..SnapshotData::default()
        };
        complete(&mut data, &o);
        let s = data.subagent.as_ref().unwrap();
        assert_eq!(s.result.as_deref(), Some("отчёт: src/a.rs:12"));
        assert_eq!(s.actions, Some(0));
        assert_eq!(s.facts, ["src/a.rs:12"]);
        // без журнала — сообщение входа и действия источника
        let mut data = SnapshotData::default();
        let o = SubOpts {
            last_message: Some("итог".into()),
            actions: Some(7),
            source: SubagentSource::PostTool,
            ..SubOpts::default()
        };
        complete(&mut data, &o);
        let s = data.subagent.as_ref().unwrap();
        assert_eq!((s.result.as_deref(), s.actions), (Some("итог"), Some(7)));
        assert_eq!(s.source, SubagentSource::PostTool);
    }

    #[test]
    fn facts_in_order_without_overlap() {
        let t = format!(
            "Нашёл: crates/zam-cli/src/cmd/hook/mod.rs:972 и README.md; запись i:{A}, \
             версия 0.0.29-m8.8, коммит 9ee9d04c, 120 токенов, 3,5 ГБ; снова README.md."
        );
        let f = facts(&t, &[]);
        assert_eq!(
            f,
            [
                "crates/zam-cli/src/cmd/hook/mod.rs:972",
                "README.md",
                &format!("i:{A}"),
                "0.0.29-m8.8",
                "9ee9d04c",
                "120 токенов",
                "3,5 ГБ",
            ]
        );
        // абсолютный путь Windows с файл:строка — с буквой диска (живая проверка M8.8)
        let f = facts(
            r"см. `H:\Repo\crates\zam-cli\src\cmd\hook\checkpoint.rs:274` и C:/x/y.rs:5",
            &[],
        );
        assert_eq!(
            f,
            [
                r"H:\Repo\crates\zam-cli\src\cmd\hook\checkpoint.rs:274",
                "C:/x/y.rs:5"
            ]
        );
        // записанное — в `entries`, не в фактах
        let f = facts(&t, &[format!("i:{A}")]);
        assert!(!f.contains(&format!("i:{A}")), "{f:?}");
        // бюджет токенов
        let many: String = (0..200).map(|i| format!("f{i}.rs ")).collect();
        let f = facts(&many, &[]);
        assert!(f.len() <= limits::FACTS_MAX);
        let tok: u64 = f.iter().map(|x| approx_tokens(x) + 1).sum();
        assert!(tok <= FACTS_TOKENS, "{tok}");
    }

    #[test]
    fn head_tail_keeps_both_ends() {
        let s: String = "а".repeat(100) + &"б".repeat(100);
        let h = head_tail(&s, 50);
        assert!(h.chars().count() <= 50, "{}", h.chars().count());
        assert!(
            h.starts_with('а') && h.ends_with('б') && h.contains('…'),
            "{h}"
        );
        assert_eq!(head_tail("коротко", 50), "коротко");
        // метка секрета не режется
        let mark = zam_secrets::SECRET_MARK;
        let s = format!("{}{mark}{}", "x".repeat(30), "y".repeat(60));
        let h = head_tail(&s, 50);
        assert!(
            !h.contains(&mark[..mark.len() / 2]) || h.contains(mark),
            "{h}"
        );
    }
}
