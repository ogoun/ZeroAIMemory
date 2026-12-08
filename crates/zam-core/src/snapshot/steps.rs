//! Снимок сессии из шагов посредника памяти (M9.1 §8.4, линия отсечения этапа 1): поля
//! `prompts`, `files`, `commands` нейтрального снимка [`SnapshotData`] из шагов
//! [`crate::proxy::Step`] ([`snapshot_from_steps`]) и слияние со снимком хука ([`merge`]). Строит
//! сервер при выдаче (`GET /sessions/{id}/snapshot`, раздел «Последнее известное состояние»);
//! хранится только снимок хука.
//!
//! **Что берётся** **[решение контроллера M9.1]**:
//! - `prompts` — `prompt` шагов класса `main` без `sub_id` (запрос человека; у субагента запрос
//!   даёт родитель), по порядку;
//! - `files`, `commands` — из вызовов шагов `main` и `subagent` по таблице инструментов
//!   ([`super::tools`], общей с адаптерами журналов хуков); классы `auxiliary`, `compaction` и
//!   незнакомые не берутся. Чтение файла — не изменение: только правки и патчи.
//!
//! **Аргументы вызова** (`Call.args`) — текст до 2 КиБ, а не JSON: посредник обрезает длинные
//! аргументы по пределу. Разбор терпимый **[решение исполнителя M9.1]**: целый JSON-объект —
//! как есть; оборванный — поля верхнего уровня до обрыва ([`Args`]): оборванный путь файла не
//! берётся, оборванная команда — её начало (снимок всё равно хранит начало команды), у
//! оборванного патча отбрасывается последняя строка (заголовок мог оборваться на середине пути).
//!
//! **Команда.** Первая непустая строка, как у клиента. У Codex — без обёртки оболочки
//! (`bash -lc …`, [`super::tools::strip_shell_wrapper`]) **[решение исполнителя M9.1]**; команда
//! `apply_patch` — не команда, а файлы патча (как в адаптере Codex). Исход: `is_error` вызова —
//! ошибка; иначе у Claude Code — успех (`is_error` блока `tool_result`, как в адаптере), у Codex —
//! код выхода по началу результата ([`super::tools::exit_failed`]), у Kimi Code — неизвестно
//! (посредник флага ошибки Kimi не видит).
//!
//! **Пути** — строкой, без файловой системы (сервер — любой ОС): `\` → `/`, `.` и `..`
//! свёрнуты; относительный путь, ушедший выше начала через `..`, не берётся; абсолютный остаётся
//! абсолютным. Корня решения у шагов нет: при слиянии он выводится из путей снимка хука той же
//! сессии ([`merge`]) **[решение контроллера M9.1]**; формат провода не меняется — на этапе 2
//! посредник будет присылать пути относительно корня решения.
use std::collections::HashMap;

use serde_json::Value;

use super::tools::{self, Family, ToolKind};
use super::{SnapCommand, SnapshotData, limits};
use crate::proxy::{Call, RequestClass, Step, limits::ARGS_MAX};
use crate::toolpath::patch_files;

/// Снимок из шагов сессии агента `agent` (имя хуков или снимка; см. модуль). `files` — без
/// повторов (остаётся последнее упоминание); `started_at`, `ended_at` — начало первого и
/// последнего шага с содержимым. Пределы числа элементов не применяются (их применяет
/// [`merge`] и сервер).
pub fn snapshot_from_steps(agent: &str, steps: &[Step]) -> SnapshotData {
    let fam = tools::family(agent);
    let mut d = SnapshotData::default();
    let mut files: Vec<String> = Vec::new();
    let mut first: Option<&str> = None;
    let mut last: Option<&str> = None;
    for s in steps {
        if !matches!(s.class, RequestClass::Main | RequestClass::Subagent) {
            continue;
        }
        first.get_or_insert(s.started_at.as_str());
        last = Some(s.started_at.as_str());
        if s.class == RequestClass::Main
            && s.sub_id.is_none()
            && let Some(p) = s.prompt.as_deref().map(str::trim).filter(|p| !p.is_empty())
        {
            d.prompts.push(p.to_string());
        }
        for c in &s.calls {
            call_into(agent, fam, c, &mut files, &mut d.commands);
        }
    }
    let mut seen: Vec<String> = Vec::with_capacity(files.len());
    for f in files {
        seen.retain(|x| x != &f);
        seen.push(f);
    }
    d.files = seen;
    d.started_at = first.map(str::to_string);
    d.ended_at = last.map(str::to_string);
    d
}

/// Файлы и команда вызова `c` (см. модуль).
fn call_into(
    agent: &str,
    fam: Option<Family>,
    c: &Call,
    files: &mut Vec<String>,
    commands: &mut Vec<SnapCommand>,
) {
    match tools::tool_kind(agent, &c.name) {
        ToolKind::File { path_key } => {
            if let Some(p) = Args::parse(&c.args)
                .file(path_key)
                .and_then(|p| norm_path(&p))
            {
                files.push(p);
            }
        }
        ToolKind::Patch => {
            let args = Args::parse(&c.args);
            let (text, complete) = match args {
                // сырой текст патча (`custom_tool_call`): у предела — возможно, оборван
                Args::Text => (c.args.clone(), c.args.len() + 4 <= ARGS_MAX),
                a => match a.string("input") {
                    Some(t) => t,
                    None => return,
                },
            };
            files.extend(patch_paths(&text, complete));
        }
        ToolKind::Command => {
            let Some((cmd, complete)) = Args::parse(&c.args).command() else {
                return;
            };
            let cmd = if fam == Some(Family::Codex) {
                tools::strip_shell_wrapper(&cmd)
            } else {
                cmd.trim()
            };
            if fam == Some(Family::Codex) && tools::is_patch_command(cmd) {
                files.extend(patch_paths(cmd, complete));
                return;
            }
            let line = first_line(cmd);
            if !line.is_empty() {
                commands.push(SnapCommand {
                    cmd: line.to_string(),
                    failed: failed(fam, c),
                });
            }
        }
        ToolKind::Other => {}
    }
}

/// Пути файлов патча; у оборванного (`complete = false`) — без последней строки.
fn patch_paths(text: &str, complete: bool) -> Vec<String> {
    let text = if complete {
        text
    } else {
        text.rsplit_once('\n').map_or("", |(head, _)| head)
    };
    patch_files(text)
        .iter()
        .filter_map(|p| norm_path(p))
        .collect()
}

/// Исход команды (см. модуль).
fn failed(fam: Option<Family>, c: &Call) -> Option<bool> {
    if c.is_error {
        return Some(true);
    }
    match fam {
        Some(Family::Claude) => Some(false),
        Some(Family::Codex) => tools::exit_failed(&Value::String(c.result_head.clone())),
        _ => None,
    }
}

/// Первая непустая строка без пробелов по краям (как у клиента).
fn first_line(s: &str) -> &str {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

// ---- аргументы вызова ----

/// Значение поля верхнего уровня оборванного JSON-объекта.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ArgVal {
    /// Строка; `false` — оборвана.
    Str(String, bool),
    /// Строковые элементы массива (прочие пропускаются); `false` — массив оборван.
    List(Vec<String>, bool),
    /// Иное значение (число, литерал, объект).
    Other,
}

/// Аргументы вызова, как их записал посредник (см. модуль).
#[derive(Debug, Clone, PartialEq)]
enum Args {
    /// Целый JSON-объект.
    Json(Value),
    /// Начало JSON-объекта, оборванное пределом: поля верхнего уровня до обрыва.
    Cut(Vec<(String, ArgVal)>),
    /// Не JSON-объект: сырой текст (патч `custom_tool_call` Codex и пр.).
    Text,
}

impl Args {
    fn parse(args: &str) -> Args {
        match serde_json::from_str::<Value>(args) {
            Ok(v) if v.is_object() => Args::Json(v),
            Ok(_) => Args::Text,
            Err(_) => cut_object(args).map_or(Args::Text, Args::Cut),
        }
    }

    /// Поле `key` оборванного объекта, кроме `null` и иных не-строк.
    fn cut_field(&self, key: &str) -> Option<&ArgVal> {
        match self {
            Args::Cut(f) => f
                .iter()
                .find(|(k, v)| k == key && *v != ArgVal::Other)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Строка поля `key` и её полнота.
    fn string(&self, key: &str) -> Option<(String, bool)> {
        match self {
            Args::Json(v) => v.get(key).and_then(Value::as_str).map(|s| (s.into(), true)),
            _ => match self.cut_field(key)? {
                ArgVal::Str(s, done) => Some((s.clone(), *done)),
                _ => None,
            },
        }
    }

    /// Путь файла ([`tools::file_arg`]): только целый — оборванный путь неверен.
    fn file(&self, path_key: &str) -> Option<String> {
        match self {
            Args::Json(v) => tools::file_arg(v, path_key).map(str::to_string),
            _ => {
                let alt = tools::alt_path_key(path_key);
                let v = self
                    .cut_field(path_key)
                    .or_else(|| alt.and_then(|k| self.cut_field(k)))?;
                match v {
                    ArgVal::Str(s, true) => Some(s.clone()),
                    _ => None,
                }
            }
        }
    }

    /// Команда ([`tools::command_arg`]) и её полнота.
    fn command(&self) -> Option<(String, bool)> {
        match self {
            Args::Json(v) => tools::command_arg(v).map(|c| (c, true)),
            _ => {
                let v = self
                    .cut_field("command")
                    .or_else(|| self.cut_field("cmd"))?;
                match v {
                    ArgVal::Str(s, done) => Some((s.clone(), *done)),
                    ArgVal::List(items, done) => {
                        let v = Value::Array(items.iter().cloned().map(Value::String).collect());
                        tools::command_text(&v).map(|c| (c, *done))
                    }
                    ArgVal::Other => None,
                }
            }
        }
    }
}

/// Пробелы JSON с `i`.
fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// Поля верхнего уровня начала JSON-объекта `s` до обрыва; не объект — `None`.
fn cut_object(s: &str) -> Option<Vec<(String, ArgVal)>> {
    let b = s.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut out = Vec::new();
    loop {
        i = skip_ws(b, i);
        match b.get(i) {
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(b'"') => {}
            // конец объекта, обрыв или не JSON — что прочитано
            _ => return Some(out),
        }
        let (key, done, next) = json_str(s, i);
        if !done {
            return Some(out);
        }
        i = skip_ws(b, next);
        if b.get(i) != Some(&b':') {
            return Some(out);
        }
        i = skip_ws(b, i + 1);
        let (val, next) = match b.get(i) {
            None => return Some(out),
            Some(b'"') => {
                let (v, done, next) = json_str(s, i);
                (ArgVal::Str(v, done), done.then_some(next))
            }
            Some(b'[') => {
                let (items, next) = json_str_list(s, i);
                (ArgVal::List(items, next.is_some()), next)
            }
            Some(_) => (ArgVal::Other, skip_value(b, i)),
        };
        out.push((key, val));
        match next {
            Some(n) => i = n,
            None => return Some(out),
        }
    }
}

/// JSON-строка с кавычки `i`: текст, закрыта ли, позиция после закрывающей кавычки. Оборванная
/// (в том числе на середине `\u…`) — текст до обрыва.
fn json_str(s: &str, i: usize) -> (String, bool, usize) {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut j = i + 1;
    let mut run = j;
    while j < b.len() {
        match b[j] {
            b'"' => {
                out.push_str(&s[run..j]);
                return (out, true, j + 1);
            }
            b'\\' => {
                out.push_str(&s[run..j]);
                // обрыв или не JSON (за `\` — не ASCII): дальше не читается
                let Some(&e) = b.get(j + 1).filter(|e| e.is_ascii()) else {
                    return (out, false, b.len());
                };
                j += 2;
                match e {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let Some((c, next)) = unicode_escape(s, j) else {
                            return (out, false, b.len());
                        };
                        out.push(c);
                        j = next;
                    }
                    other => out.push(char::from(other)),
                }
                run = j;
            }
            _ => j += 1,
        }
    }
    out.push_str(&s[run.min(b.len())..]);
    (out, false, b.len())
}

/// Символ `\uXXXX` (цифры — с `j`; суррогатная пара — двумя escape): символ и позиция после;
/// обрыв — `None`; неверный — U+FFFD.
fn unicode_escape(s: &str, j: usize) -> Option<(char, usize)> {
    let hex = |at: usize| -> Option<u32> {
        let h = s.get(at..at + 4)?;
        Some(u32::from_str_radix(h, 16).unwrap_or(0xFFFD))
    };
    let hi = hex(j)?;
    if (0xD800..0xDC00).contains(&hi) {
        if s.get(j + 4..j + 6) == Some("\\u") {
            let lo = hex(j + 6)?;
            if (0xDC00..0xE000).contains(&lo) {
                let c = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                return Some((char::from_u32(c).unwrap_or('\u{FFFD}'), j + 10));
            }
        } else if s.len() < j + 6 {
            return None;
        }
        return Some(('\u{FFFD}', j + 4));
    }
    Some((char::from_u32(hi).unwrap_or('\u{FFFD}'), j + 4))
}

/// Строковые элементы JSON-массива с `[` в `i` и позиция после `]`; оборван — `None` (последний
/// элемент — до обрыва).
fn json_str_list(s: &str, i: usize) -> (Vec<String>, Option<usize>) {
    let b = s.as_bytes();
    let mut items = Vec::new();
    let mut j = i + 1;
    loop {
        j = skip_ws(b, j);
        match b.get(j) {
            None => return (items, None),
            Some(b']') => return (items, Some(j + 1)),
            Some(b',') => j += 1,
            Some(b'"') => {
                let (v, done, next) = json_str(s, j);
                items.push(v);
                if !done {
                    return (items, None);
                }
                j = next;
            }
            Some(_) => match skip_value(b, j) {
                Some(n) => j = n,
                None => return (items, None),
            },
        }
    }
}

/// Позиция после значения с `i` — у запятой или закрывающей скобки уровня `i`; обрыв — `None`.
fn skip_value(b: &[u8], i: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        match b[j] {
            b'"' => {
                j += 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                if j >= b.len() {
                    return None;
                }
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth == 0 => return Some(j),
            b'}' | b']' => depth -= 1,
            b',' if depth == 0 => return Some(j),
            _ => {}
        }
        j += 1;
    }
    None
}

// ---- пути ----

/// Диск Windows в начале пути (`C:`).
fn has_drive(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Абсолютный путь (после [`norm_path`]): `/…`, `//…`, `X:/…`.
fn is_abs(p: &str) -> bool {
    p.starts_with('/') || has_drive(p)
}

/// Путь вызова в снимке (см. модуль); пустой, корень и относительный выше начала — `None`.
fn norm_path(p: &str) -> Option<String> {
    let p = p.trim().replace('\\', "/");
    let (prefix, rest) = if let Some(r) = p.strip_prefix("//") {
        ("//".to_string(), r)
    } else if has_drive(&p) {
        (format!("{}/", &p[..2]), &p[2..])
    } else if let Some(r) = p.strip_prefix('/') {
        ("/".to_string(), r)
    } else {
        (String::new(), p.as_str())
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                // выше корня абсолютного пути — корень; относительный выше начала — не берётся
                if parts.pop().is_none() && prefix.is_empty() {
                    return None;
                }
            }
            c => parts.push(c),
        }
    }
    (!parts.is_empty()).then(|| format!("{prefix}{}", parts.join("/")))
}

/// Равны ли части путей: у путей Windows (с диском) — без учёта регистра ASCII.
fn path_eq(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Корень решения по путям снимка хука (см. модуль): абсолютный путь шага, оканчивающийся на
/// `/<путь хука>`, даёт корень — начало до него; берётся самый частый, при равенстве — короче,
/// затем меньший по порядку (выбор однозначен). Совпадений нет — `None`.
fn infer_root(step_files: &[String], hook_files: &[String]) -> Option<String> {
    let hook: Vec<String> = hook_files
        .iter()
        .filter(|h| !h.starts_with('…'))
        .filter_map(|h| norm_path(h))
        .filter(|h| !is_abs(h))
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for a in step_files.iter().filter(|a| is_abs(a)) {
        let ci = has_drive(a);
        for h in &hook {
            let (n, m) = (a.len(), h.len());
            if n > m + 1 && a.as_bytes()[n - m - 1] == b'/' && path_eq(&a[n - m..], h, ci) {
                let root = &a[..n - m - 1];
                if !root.is_empty() && root != "/" {
                    *counts.entry(root.to_string()).or_default() += 1;
                }
            }
        }
    }
    counts
        .into_iter()
        .max_by(|(ra, na), (rb, nb)| {
            na.cmp(nb)
                .then_with(|| rb.len().cmp(&ra.len()))
                .then_with(|| rb.cmp(ra))
        })
        .map(|(r, _)| r)
}

/// Путь шага относительно корня `root`: абсолютный внутри корня — остаток, вне корня — `None`
/// (как адаптер: файл вне решения не берётся); относительный — как есть.
fn relativize(p: &str, root: &str) -> Option<String> {
    if !is_abs(p) {
        return Some(p.to_string());
    }
    let ci = has_drive(p);
    let n = root.len();
    (p.len() > n + 1
        && p.as_bytes()[n] == b'/'
        && p.is_char_boundary(n)
        && path_eq(&p[..n], root, ci))
    .then(|| p[n + 1..].to_string())
}

// ---- слияние ----

/// Ключ текста для повтора: без «…» обрезки и пробелов по краям, первые `chars − 1` символов
/// (клиент режет до `chars − 1` символов и «…»).
fn text_key(s: &str, chars: usize) -> String {
    s.trim()
        .trim_end_matches('…')
        .chars()
        .take(chars.saturating_sub(1))
        .collect()
}

/// Последние `max` элементов без повторов по ключу `key` (остаётся последнее упоминание; `fill`
/// дополняет его более ранним повтором), порядок — исходный.
fn dedup_last<T>(
    items: Vec<T>,
    max: usize,
    key: impl Fn(&T) -> String,
    fill: impl Fn(&mut T, &T),
) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for it in items.into_iter().rev() {
        let k = key(&it);
        match seen.get(&k) {
            Some(&i) => fill(&mut out[i], &it),
            None if out.len() < max => {
                seen.insert(k, out.len());
                out.push(it);
            }
            None => {}
        }
    }
    out.reverse();
    out
}

/// Более ранний (`later = false`) или поздний из моментов RFC 3339; неразборный уступает.
fn pick_time(a: Option<String>, b: Option<String>, later: bool) -> Option<String> {
    let secs = |t: &Option<String>| t.as_deref().and_then(crate::time::unix_secs);
    match (secs(&a), secs(&b)) {
        (Some(x), Some(y)) => {
            if (later && y > x) || (!later && y < x) {
                b
            } else {
                a
            }
        }
        (Some(_), None) => a,
        (None, Some(_)) => b,
        (None, None) => a.or(b),
    }
}

/// Слияние снимка из шагов со снимком хука той же сессии (см. модуль): нет снимка хука — снимок
/// из шагов как есть. Иначе:
/// - пути шагов — относительно корня, выведенного из путей хука ([`infer_root`]); корня нет —
///   абсолютные пути остаются;
/// - `prompts`, `files`, `commands` — объединение без повторов в пределах
///   [`super::limits`]: сначала поля более раннего источника, затем позднего (по `ended_at`; у
///   хука без `ended_at` новее шаги) **[решение исполнителя M9.1]**, из повторов остаётся
///   последнее упоминание. Повтор запроса и команды — по началу текста без «…» обрезки
///   ([`text_key`]); исход команды без исхода берётся у её повтора;
/// - `compact_summary`, `task_id`, `subagent` — из снимка хука; `started_at` — раньший,
///   `ended_at` — поздний.
pub fn merge(from_steps: SnapshotData, from_hook: Option<SnapshotData>) -> SnapshotData {
    let Some(hook) = from_hook else {
        return from_steps;
    };
    let mut steps = from_steps;
    if let Some(root) = infer_root(&steps.files, &hook.files) {
        steps.files = steps
            .files
            .iter()
            .filter_map(|f| relativize(f, &root))
            .collect();
    }
    let secs = |t: &Option<String>| t.as_deref().and_then(crate::time::unix_secs);
    let steps_newer = match (secs(&steps.ended_at), secs(&hook.ended_at)) {
        (Some(s), Some(h)) => s >= h,
        (_, None) => true,
        (None, Some(_)) => false,
    };
    fn join<T>(hook: Vec<T>, steps: Vec<T>, steps_newer: bool) -> Vec<T> {
        let (mut a, b) = if steps_newer {
            (hook, steps)
        } else {
            (steps, hook)
        };
        a.extend(b);
        a
    }
    let prompts = dedup_last(
        join(hook.prompts, steps.prompts, steps_newer),
        limits::PROMPTS_MAX,
        |p| text_key(p, limits::PROMPT_CHARS),
        |_, _| {},
    );
    let files = dedup_last(
        join(hook.files, steps.files, steps_newer),
        limits::FILES_MAX,
        String::clone,
        |_, _| {},
    );
    let commands = dedup_last(
        join(hook.commands, steps.commands, steps_newer),
        limits::COMMANDS_MAX,
        |c| text_key(&c.cmd, limits::COMMAND_CHARS),
        |kept, earlier| {
            if kept.failed.is_none() {
                kept.failed = earlier.failed;
            }
        },
    );
    SnapshotData {
        compact_summary: hook.compact_summary,
        prompts,
        files,
        commands,
        task_id: hook.task_id,
        started_at: pick_time(hook.started_at, steps.started_at, false),
        ended_at: pick_time(hook.ended_at, steps.ended_at, true),
        subagent: hook.subagent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{ProxyMode, Usage};
    use crate::snapshot::{SubagentData, SubagentSource};

    /// Вызов `name` с аргументами `args`.
    fn call(name: &str, args: &str) -> Call {
        Call {
            name: name.into(),
            args: args.into(),
            result_head: String::new(),
            result_tail: String::new(),
            result_len: 0,
            result_sha16: String::new(),
            is_error: false,
        }
    }

    /// Шаг `seq` класса `class` с запросом и вызовами, начало — `10:0<seq>`.
    fn step(seq: u64, class: &str, prompt: Option<&str>, calls: Vec<Call>) -> Step {
        Step {
            seq,
            agent: "claude-code".into(),
            class: RequestClass::from_wire(class),
            sub_id: None,
            turn_key: None,
            mode: ProxyMode::Normal,
            model: None,
            started_at: format!("2026-12-08T10:0{seq}:00.000000Z"),
            ms: 0,
            status: 200,
            partial: false,
            prompt: prompt.map(str::to_string),
            calls,
            answer: None,
            history_reset: false,
            usage: Usage::default(),
            quota: Default::default(),
        }
    }

    fn cmd(c: &str, failed: Option<bool>) -> SnapCommand {
        SnapCommand {
            cmd: c.into(),
            failed,
        }
    }

    /// Бриф T13: запрос, `Read a.rs` и `Edit a.rs`, `Bash cargo test` → запрос, файл, команда.
    /// [решение контроллера M9.1] спецификация §8.4 — как в адаптерах; тест брифа поправлен:
    /// `Read` — не изменение, файл даёт `Edit` того же шага.
    #[test]
    fn snapshot_from_steps_fields() {
        let steps = [
            step(1, "main", Some("  почини тесты "), vec![]),
            step(
                2,
                "main",
                None,
                vec![
                    call("Read", r#"{"file_path":"a.rs"}"#),
                    call(
                        "Edit",
                        r#"{"file_path":"a.rs","old_string":"x","new_string":"y"}"#,
                    ),
                ],
            ),
            step(
                3,
                "main",
                None,
                vec![call("Bash", r#"{"command":"cargo test"}"#)],
            ),
        ];
        let d = snapshot_from_steps("claude-code", &steps);
        assert_eq!(d.prompts, ["почини тесты"]);
        assert_eq!(d.files, ["a.rs"]);
        assert_eq!(d.commands, [cmd("cargo test", Some(false))]);
        assert_eq!(d.started_at.as_deref(), Some("2026-12-08T10:01:00.000000Z"));
        assert_eq!(d.ended_at.as_deref(), Some("2026-12-08T10:03:00.000000Z"));
        assert_eq!(d.compact_summary, None);
    }

    /// [решение контроллера M9.1] спецификация §8.4 — как в адаптерах: чтение файла файла снимка
    /// не даёт.
    #[test]
    fn read_alone_gives_no_file() {
        let steps = [step(
            1,
            "main",
            None,
            vec![call("Read", r#"{"file_path":"a.rs"}"#)],
        )];
        assert!(snapshot_from_steps("claude-code", &steps).files.is_empty());
    }

    /// Запросы — только `main` без `sub_id`; файлы и команды — и у субагента; служебные классы и
    /// сжатие не берутся; ошибка вызова — `failed: true`.
    #[test]
    fn classes_and_subagents() {
        let mut sub = step(
            2,
            "main",
            Some("задача субагента"),
            vec![call("Write", r#"{"file_path":"b.rs","content":""}"#)],
        );
        sub.sub_id = Some("agent-1".into());
        let mut failing = call("Bash", r#"{"command":"cargo build"}"#);
        failing.is_error = true;
        let steps = [
            step(1, "main", Some("человек"), vec![]),
            sub,
            step(3, "subagent", Some("родитель"), vec![failing]),
            step(
                4,
                "auxiliary",
                Some("заголовок"),
                vec![call("Edit", r#"{"file_path":"aux.rs"}"#)],
            ),
            step(
                5,
                "compaction",
                Some("сжатие"),
                vec![call("Bash", r#"{"command":"ls"}"#)],
            ),
            step(6, "future", Some("новый класс"), vec![]),
        ];
        let d = snapshot_from_steps("claude-code", &steps);
        assert_eq!(d.prompts, ["человек"]);
        assert_eq!(d.files, ["b.rs"]);
        assert_eq!(d.commands, [cmd("cargo build", Some(true))]);
        assert_eq!(d.ended_at.as_deref(), Some("2026-12-08T10:03:00.000000Z"));
    }

    /// Пути: `\` и `..` сворачиваются, выше начала — не берутся, абсолютные остаются; повтор —
    /// последнее упоминание.
    #[test]
    fn paths_normalized() {
        let edit = |p: &str| call("Edit", &serde_json::json!({ "file_path": p }).to_string());
        let steps = [step(
            1,
            "main",
            None,
            vec![
                edit("src\\a.rs"),
                edit("./src/../b.rs"),
                edit("../outside.rs"),
                edit("C:\\proj\\src\\c.rs"),
                edit("/home/u/proj/./d.rs"),
                edit("src/a.rs"),
                edit(""),
            ],
        )];
        let d = snapshot_from_steps("claude-code", &steps);
        assert_eq!(
            d.files,
            ["b.rs", "C:/proj/src/c.rs", "/home/u/proj/d.rs", "src/a.rs"]
        );
        assert_eq!(norm_path("/../etc/x"), Some("/etc/x".into()));
        assert_eq!(norm_path("//srv/share/x"), Some("//srv/share/x".into()));
        assert_eq!(norm_path("/"), None);
    }

    /// Kimi: `Write`/`Edit` (`path`), команда `Bash` и `Shell`, исход неизвестен.
    #[test]
    fn kimi_tools() {
        let mut steps = [step(
            1,
            "main",
            None,
            vec![
                call("Write", r#"{"path":"k.rs","content":"x"}"#),
                call("Shell", r#"{"command":"ls"}"#),
                call("ReadFile", r#"{"path":"r.rs"}"#),
            ],
        )];
        steps[0].agent = "kimi-code".into();
        let d = snapshot_from_steps("kimi-code", &steps);
        assert_eq!(d.files, ["k.rs"]);
        assert_eq!(d.commands, [cmd("ls", None)]);
    }

    /// Codex: обёртка оболочки снимается, `apply_patch` — файлы (вызовом и командой), исход —
    /// по коду выхода в начале результата.
    #[test]
    fn codex_tools() {
        let mut sh = call(
            "shell",
            r#"{"command":"bash -lc cargo test","workdir":"/w"}"#,
        );
        sh.result_head = "Exit code: 101\nWall time: 3s\nOutput:\n".into();
        let mut ok = call("exec_command", r#"{"cmd":"git status"}"#);
        ok.result_head = "Process exited with code 0".into();
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** End Patch\n";
        let shell_patch = format!("bash -lc apply_patch <<'EOF'\n{patch}EOF");
        let steps = [step(
            1,
            "main",
            None,
            vec![
                sh,
                ok,
                call("apply_patch", patch),
                call(
                    "apply_patch",
                    &serde_json::json!({ "input": patch.replace("src/a.rs", "src/b.rs") })
                        .to_string(),
                ),
                call(
                    "shell",
                    &serde_json::json!({ "command": shell_patch.replace("src/a.rs", "c.rs") })
                        .to_string(),
                ),
                call("local_shell_call", r#"{"command":"ls -la","type":"exec"}"#),
                call("read_file", r#"{"path":"x.rs"}"#),
            ],
        )];
        let d = snapshot_from_steps("codex", &steps);
        assert_eq!(d.files, ["src/a.rs", "src/b.rs", "c.rs"]);
        assert_eq!(
            d.commands,
            [
                cmd("cargo test", Some(true)),
                cmd("git status", Some(false)),
                cmd("ls -la", None)
            ]
        );
    }

    /// Оборванные пределом аргументы: путь до обрыва не берётся, команда — начало, у патча —
    /// без последней строки; целые поля до обрыва читаются.
    #[test]
    fn cut_args_tolerated() {
        let long = "x".repeat(ARGS_MAX);
        let cut = |s: String| s[..s.floor_char_boundary(ARGS_MAX)].to_string();
        // путь — до длинного поля, оборванного пределом: читается (escape JSON — «а»)
        let edit = cut(format!(
            r#"{{"file_path":"src/а.rs","old_string":"{long}"}}"#
        ));
        // путь — после длинного поля: до него разбор не дошёл
        let late = cut(format!(
            r#"{{"old_string":"{long}","file_path":"late.rs"}}"#
        ));
        // путь оборван на середине
        let mid = r#"{"file_path":"src/very/long/na"#.to_string();
        let command = cut(format!(r#"{{"command":"echo {long}"}}"#));
        let steps = [step(
            1,
            "main",
            None,
            vec![
                call("Edit", &edit),
                call("Edit", &late),
                call("Edit", &mid),
                call("Bash", &command),
                // оборванная суррогатная пара в другом поле путь не портит
                call("Write", r#"{"file_path":"w.rs","content":"😀 \ud83d"#),
            ],
        )];
        let d = snapshot_from_steps("claude-code", &steps);
        assert_eq!(d.files, ["src/\u{430}.rs", "w.rs"]);
        assert_eq!(d.commands.len(), 1);
        assert!(
            d.commands[0].cmd.starts_with("echo xxx"),
            "{:?}",
            d.commands
        );
        // патч: JSON с оборванным `input` и сырой текст у предела — без оборванной строки
        let head = "*** Begin Patch\n*** Update File: src/kept.rs\n@@\n+y\n";
        let json_patch = format!(
            "{{\"input\":\"{}*** Update File: src/cut_of",
            head.replace('\n', "\\n")
        );
        let raw_tail = format!("{head}*** Add File: src/partial_na");
        let raw_patch = format!("{raw_tail}{}", "m".repeat(ARGS_MAX - raw_tail.len()));
        assert_eq!(raw_patch.len(), ARGS_MAX);
        let codex = [step(
            1,
            "main",
            None,
            vec![
                call("apply_patch", &json_patch),
                call("apply_patch", &raw_patch),
            ],
        )];
        let d = snapshot_from_steps("codex", &codex);
        assert_eq!(d.files, ["src/kept.rs"]);
        assert_eq!(Args::parse("{\"a\":1,\"b\":[\"x\",{\"y\":\"]\"},\"z\""), {
            Args::Cut(vec![
                ("a".into(), ArgVal::Other),
                (
                    "b".into(),
                    ArgVal::List(vec!["x".into(), "z".into()], false),
                ),
            ])
        });
        assert_eq!(Args::parse("plain text"), Args::Text);
        assert_eq!(Args::parse("\"json string\""), Args::Text);
    }

    fn data(prompts: &[&str], files: &[&str], commands: Vec<SnapCommand>) -> SnapshotData {
        SnapshotData {
            prompts: prompts.iter().map(|s| s.to_string()).collect(),
            files: files.iter().map(|s| s.to_string()).collect(),
            commands,
            ..SnapshotData::default()
        }
    }

    /// Бриф T13: конспект, задача и итог субагента — из снимка хука; списки — объединение без
    /// повторов, источник новее — последним.
    #[test]
    fn merge_keeps_hook_summary() {
        let task = crate::Id::new();
        // запрос, обрезанный клиентом (499 символов и «…»), и тот же запрос из шагов целиком
        let cut_prompt = format!("{}…", "д".repeat(499));
        let full_prompt = "д".repeat(600);
        let mut hook = data(
            &["почини парсер", cut_prompt.as_str()],
            &["src/parser.rs", "src/lib.rs"],
            vec![cmd("cargo test -p parser", Some(true)), cmd("ls", None)],
        );
        hook.compact_summary = Some("КОНСПЕКТ".into());
        hook.task_id = Some(task);
        hook.subagent = Some(SubagentData {
            source: SubagentSource::PostTool,
            ..SubagentData::default()
        });
        hook.started_at = Some("2026-12-08T09:00:00Z".into());
        hook.ended_at = Some("2026-12-08T09:30:00Z".into());
        let mut steps = data(
            &["почини парсер", full_prompt.as_str(), "и запусти тесты"],
            &[
                "/home/u/proj/src/lib.rs",
                "/home/u/proj/src/new.rs",
                "/tmp/x.rs",
                "rel.rs",
            ],
            vec![cmd("ls", Some(false)), cmd("cargo test", Some(false))],
        );
        steps.started_at = Some("2026-12-08T09:10:00.000000Z".into());
        steps.ended_at = Some("2026-12-08T09:40:00.000000Z".into());
        steps.compact_summary = Some("из шагов не берётся".into());
        let m = merge(steps.clone(), Some(hook.clone()));
        assert_eq!(m.compact_summary.as_deref(), Some("КОНСПЕКТ"));
        assert_eq!(m.task_id, Some(task));
        assert_eq!(m.subagent, hook.subagent);
        assert_eq!(
            m.prompts,
            ["почини парсер", full_prompt.as_str(), "и запусти тесты"]
        );
        // корень `/home/u/proj` — из `src/lib.rs` хука; `/tmp/x.rs` вне корня не берётся
        assert_eq!(
            m.files,
            ["src/parser.rs", "src/lib.rs", "src/new.rs", "rel.rs"]
        );
        assert_eq!(
            m.commands,
            [
                cmd("cargo test -p parser", Some(true)),
                cmd("ls", Some(false)),
                cmd("cargo test", Some(false))
            ]
        );
        assert_eq!(m.started_at.as_deref(), Some("2026-12-08T09:00:00Z"));
        assert_eq!(m.ended_at.as_deref(), Some("2026-12-08T09:40:00.000000Z"));
        // хук новее — его списки последними; без снимка хука — шаги как есть
        hook.ended_at = Some("2026-12-08T10:00:00Z".into());
        let m = merge(steps.clone(), Some(hook));
        assert_eq!(m.files.last().map(String::as_str), Some("src/lib.rs"));
        assert_eq!(m.commands.last(), Some(&cmd("ls", Some(false))));
        assert_eq!(merge(steps.clone(), None), steps);
    }

    /// Корень Windows — без учёта регистра; без совпадений с хуком абсолютные пути остаются;
    /// пределы числа элементов.
    #[test]
    fn merge_roots_and_limits() {
        // корень `c:/Proj` — по `src/a.rs`; `C:/proj/b.rs` в нём без учёта регистра, `D:` — вне
        let hook = data(&[], &["src/a.rs"], vec![]);
        let steps = data(
            &[],
            &["c:/Proj/src/a.rs", "C:/proj/b.rs", "D:/o.rs"],
            vec![],
        );
        let m = merge(steps, Some(hook));
        assert_eq!(m.files, ["src/a.rs", "b.rs"]);
        let hook = data(&[], &["other.rs"], vec![]);
        let steps = data(&[], &["/abs/x.rs"], vec![]);
        assert_eq!(merge(steps, Some(hook)).files, ["other.rs", "/abs/x.rs"]);
        let many: Vec<String> = (0..30).map(|i| format!("f{i}.rs")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let m = merge(data(&many, &many, vec![]), Some(SnapshotData::default()));
        assert_eq!(m.files.len(), limits::FILES_MAX);
        assert_eq!(m.files.last().map(String::as_str), Some("f29.rs"));
        assert_eq!(m.prompts.len(), limits::PROMPTS_MAX);
    }
}
