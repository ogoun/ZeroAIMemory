//! Долг документации (M8.5 §3 п. 6): документы, которые ссылаются на файлы и символы, изменённые
//! в записях буфера, — с причиной. Без модели.
//!
//! - **Изменённое** ([`changed_refs`]) — `data.refs.files` записей (`путь` или `путь#qual`;
//!   `zam log changelog --ref` кладёт туда нормализованные пути ссылок).
//! - **Файлы проекта** ([`scan_docs`]) — сервер файлов проекта не видит, поэтому поиск — в `zam`
//!   по рабочему каталогу **[решение исполнителя M8.5]**: документы [`DOC_EXTS`] из
//!   `git ls-files --cached --others --exclude-standard` (исключения `.gitignore`); вне git — файлы
//!   корня и каталог `docs/` без `.git`, `.zeroaimemory`, `target`, `node_modules`, `dist`,
//!   `build` и скрытых (M8.10 §17.6в п. 5, [`walk`]), а также каталог журнала изменений проекта —
//!   так же (раунд правок 1: документы вложенного проекта). Обход — до половины [`SCAN_TIME`],
//!   чтение — до его конца; дальше — без ошибки, с числом прочитанных документов. Файл больше
//!   [`DOC_MAX`] байт, сам журнал изменений и `.zeroaimemory/` — мимо.
//!   Документы-записи своего времени ([`is_record`]: имя с даты или номера — планы, журналы
//!   этапов, исследования, ADR; `CHANGELOG`, `HISTORY`, `NEWS`, `RELEASES`) задним числом не
//!   правят — по умолчанию мимо (`--all-docs` — и они) **[решение исполнителя M8.5]**.
//!   Упоминание — путь целиком или его хвост от двух сегментов (`api/entries.rs`) на границе
//!   пути; символ — `qual` целиком (`Ctx::note_write`) или последний сегмент, если он приметен (с
//!   `_`, с заглавной внутри или от 8 символов; `qual` из одного сегмента — тоже только
//!   приметный: иначе `compare` нашёлся бы в любом тексте) **[решение исполнителя M8.5]**.
//!   Документ, который сам есть в `refs.files` записи, по этой записи не считается: его правили в
//!   той же работе.
//! - **Память** ([`memory_hits`]) — индекс ссылок решения `GET /file-refs` (то же, что `zam refs`
//!   и хуки; до 5 записей на путь): записи и заметки со ссылками на изменённые пути (на символ —
//!   только на тот же символ или на файл целиком), кроме самих changelog и релизов; и заметки из
//!   `data.refs.notes` записей. `POST /code/impact` не нужен: знания о путях и символах индекс
//!   уже несёт, а потребители символов — код, не документы **[решение исполнителя M8.5]**.
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cmd::code::scan;
use crate::cmd::hook::cache::FileRefsCache;
use crate::cmd::refs::{normalize_ref_path, same_path};

/// Расширения документов.
pub const DOC_EXTS: [&str; 6] = ["md", "markdown", "mdx", "rst", "adoc", "txt"];
/// Предел файла документа, байт.
pub const DOC_MAX: u64 = 4 * 1024 * 1024;
/// Предел числа документов обхода вне git.
const WALK_MAX: usize = 20_000;
/// Каталог документов, который обход вне git проходит целиком ([`walk`]).
const DOCS_DIR: &str = "docs";
/// Срок обхода и чтения документов долга документации (M8.10 §17.6в п. 5): дальше — без ошибки,
/// строка «обход документов остановлен по сроку: N файлов».
pub const SCAN_TIME: Duration = Duration::from_secs(2);
/// Каталоги, которые обход вне git пропускает (и скрытые — с `.`), как у карты кода.
const SKIP_DIRS: [&str; 6] = [
    ".git",
    ".zeroaimemory",
    "target",
    "node_modules",
    "dist",
    "build",
];

/// Изменённый путь (или символ пути) и записи буфера, которые его меняли.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    pub qual: Option<String>,
    /// Ids записей (без `c:`), по порядку буфера.
    pub entries: Vec<String>,
}

impl Changed {
    /// `путь` или `путь#qual`.
    pub fn label(&self) -> String {
        match &self.qual {
            Some(q) => format!("{}#{q}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Строки массива `data.refs.<key>` записи.
fn refs_of<'a>(e: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    e["data"]["refs"][key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// Нормализованный путь ссылки `raw` (без `#qual`) — или `None`.
fn ref_path(raw: &str) -> Option<String> {
    normalize_ref_path(raw).ok()
}

/// Изменённое по записям буфера и число записей без `refs.files`.
pub fn changed_refs(entries: &[Value]) -> (Vec<Changed>, usize) {
    let mut out: Vec<Changed> = Vec::new();
    let mut bare = 0;
    for e in entries {
        let id = e["id"].as_str().unwrap_or_default();
        let mut any = false;
        for raw in refs_of(e, "files") {
            let (p, q) = match raw.split_once('#') {
                Some((p, q)) if !q.trim().is_empty() => (p, Some(q.trim().to_string())),
                Some((p, _)) => (p, None),
                None => (raw, None),
            };
            let Some(path) = ref_path(p) else {
                continue;
            };
            any = true;
            match out
                .iter_mut()
                .find(|c| same_path(&c.path, &path) && c.qual == q)
            {
                Some(c) => {
                    if !c.entries.iter().any(|x| x == id) {
                        c.entries.push(id.to_string());
                    }
                }
                None => out.push(Changed {
                    path,
                    qual: q,
                    entries: vec![id.to_string()],
                }),
            }
        }
        if !any {
            bare += 1;
        }
    }
    (out, bare)
}

/// Пути `refs.files` записи `id` (без `#qual`).
fn files_of_entry(entries: &[Value], id: &str) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e["id"] == id)
        .flat_map(|e| refs_of(e, "files"))
        .filter_map(|raw| ref_path(raw.split('#').next().unwrap_or(raw)))
        .collect()
}

/// Причина: что упомянуто (изменённый путь или символ, форма упоминания) и записи буфера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// Изменённое (`путь` или `путь#qual`).
    pub changed: String,
    /// Форма в документе, если не совпадает с изменённым (`api/entries.rs`, `note_write`).
    pub form: Option<String>,
    pub entries: Vec<String>,
}

impl Reason {
    pub fn json(&self) -> Value {
        json!({
            "changed": self.changed,
            "form": self.form,
            "entries": self.entries.iter().map(|i| format!("c:{i}")).collect::<Vec<_>>(),
        })
    }
}

/// Документ проекта к пересмотру.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocHit {
    pub path: String,
    pub reasons: Vec<Reason>,
}

/// Вид искомого: путь (граница — символы пути) или символ кода (граница — идентификатор).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NeedleKind {
    Path,
    Symbol,
}

/// Искомая строка и изменённое, к которому она ведёт.
struct Needle {
    text: String,
    kind: NeedleKind,
    /// Индексы в `changed`.
    targets: Vec<usize>,
}

/// Последний сегмент `qual` приметен (см. модуль).
fn distinctive(name: &str) -> bool {
    let inner_upper = name.chars().skip(1).any(char::is_uppercase);
    name.chars().count() >= 4 && (name.contains('_') || inner_upper || name.chars().count() >= 8)
}

/// Искомые строки изменённого `changed`: путь и его хвосты от двух сегментов, символ и его
/// приметный последний сегмент.
fn needles(changed: &[Changed]) -> Vec<Needle> {
    let mut out: Vec<Needle> = Vec::new();
    let mut add = |text: String, kind: NeedleKind, i: usize| match out
        .iter_mut()
        .find(|n| n.text == text && n.kind == kind)
    {
        Some(n) => {
            if !n.targets.contains(&i) {
                n.targets.push(i);
            }
        }
        None => out.push(Needle {
            text,
            kind,
            targets: vec![i],
        }),
    };
    for (i, c) in changed.iter().enumerate() {
        let segs: Vec<&str> = c.path.split('/').collect();
        for from in 0..segs.len() {
            if from == 0 || segs.len() - from >= 2 {
                add(segs[from..].join("/"), NeedleKind::Path, i);
            }
        }
        if let Some(q) = &c.qual {
            // `qual` из одного сегмента (`compare`) — как последний сегмент: только приметный
            if q.contains("::") || distinctive(q) {
                add(q.clone(), NeedleKind::Symbol, i);
            }
            if let Some(last) = q.rsplit("::").next().filter(|l| *l != q && distinctive(l)) {
                add(last.to_string(), NeedleKind::Symbol, i);
            }
        }
    }
    // длинные — раньше: в одной позиции чередование берёт первую подходящую
    out.sort_by_key(|n| std::cmp::Reverse(n.text.len()));
    out
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Совпадение `[s, e)` стоит на границе своего вида.
fn bounded(text: &str, s: usize, e: usize, kind: NeedleKind) -> bool {
    let before = text[..s].chars().next_back();
    let after = text[e..].chars().next();
    match kind {
        NeedleKind::Path => {
            !before.is_some_and(|c| ident_char(c) || "-./\\".contains(c))
                && !after.is_some_and(|c| ident_char(c) || "-/\\".contains(c))
        }
        NeedleKind::Symbol => !before.is_some_and(ident_char) && !after.is_some_and(ident_char),
    }
}

/// Документ-запись своего времени (см. модуль): имя с даты или номера (`2026-11-30-…`,
/// `0001-…`) или журнал (`CHANGELOG`, `HISTORY`, `NEWS`, `RELEASES`).
pub fn is_record(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let b = name.as_bytes();
    let numbered = b.len() > 5 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-';
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    numbered || ["CHANGELOG", "CHANGES", "HISTORY", "NEWS", "RELEASES"].contains(&stem.as_str())
}

/// Документы проекта: относительные пути `/` (см. модуль); `records` — и документы-записи
/// ([`is_record`]). Вне git — обход ([`walk`]) до срока `until`, `extra` — ещё каталог журнала
/// изменений (от корня, `/`); второе значение — обход остановлен по сроку (список неполный).
pub fn doc_files(
    root: &Path,
    records: bool,
    until: Instant,
    extra: Option<&str>,
) -> (Vec<String>, bool) {
    let is_doc = |p: &str| {
        Path::new(p)
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| DOC_EXTS.iter().any(|d| d.eq_ignore_ascii_case(x)))
    };
    let listed = scan::git_run(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    );
    // корень в игнорируемой части чужого репозитория (пустой список и `check-ignore .`) — как
    // вне git, так же как у карты кода
    let listed = listed.ok().filter(|z| {
        z.iter().any(|&b| b != 0) || scan::git_run(root, &["check-ignore", "-q", "."]).is_err()
    });
    let (mut files, stopped): (Vec<String>, bool) = match listed {
        Some(z) => (
            z.split(|&b| b == 0)
                .filter_map(|p| std::str::from_utf8(p).ok())
                .filter(|p| !p.is_empty() && is_doc(p))
                .map(str::to_string)
                .collect(),
            false,
        ),
        None => walk(root, &is_doc, until, extra),
    };
    files.retain(|p| !p.starts_with(".zeroaimemory/") && (records || !is_record(p)));
    files.sort();
    files.dedup();
    (files, stopped)
}

/// Обход вне git (стек каталогов, без символических ссылок) до [`WALK_MAX`] документов и срока
/// `until` (второе значение — остановлен по сроку): файлы корня без его подкаталогов и каталог
/// [`DOCS_DIR`] целиком (M8.10 §17.6в п. 5: без git исключений `.gitignore` нет, а корпус текстов
/// проекта — тысячи `.txt` на сотни МБ — читался десятки секунд). Свой разбор `.gitignore` и
/// `.ignore` не делается: крейта `ignore` в рабочем пространстве нет **[решение исполнителя
/// M8.10]**, по спецификации — тогда только корень и `docs/`; поэтому и `.txt` — только оттуда.
/// Каталог журнала изменений `extra` (от корня; раунд правок 1, решение контроллера: у проекта
/// вне git документы бывают в `<вложенный проект>/docs`) — как корень: его файлы и его `docs/`
/// целиком, а сам каталог с именем `docs` — целиком; внутри `docs/` корня — уже пройден.
fn walk(
    root: &Path,
    is_doc: &dyn Fn(&str) -> bool,
    until: Instant,
    extra: Option<&str>,
) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    // (каталог, префикс пути от корня, обходить подкаталоги целиком)
    let mut stack: Vec<(PathBuf, String, bool)> = vec![(root.to_path_buf(), String::new(), false)];
    let docs_prefix = format!("{DOCS_DIR}/");
    if let Some(dir) = extra
        .map(|d| d.trim_matches('/'))
        .filter(|d| !d.is_empty() && *d != DOCS_DIR && !d.starts_with(&docs_prefix))
    {
        let full = dir.rsplit('/').next() == Some(DOCS_DIR);
        stack.push((root.join(dir), format!("{dir}/"), full));
    }
    while let Some((dir, prefix, full)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            if Instant::now() >= until {
                return (out, true);
            }
            let (Ok(t), Some(name)) = (e.file_type(), e.file_name().to_str().map(str::to_string))
            else {
                continue;
            };
            if t.is_symlink() {
                continue;
            }
            let rel = format!("{prefix}{name}");
            if t.is_dir() {
                // в корне и в каталоге журнала — только `docs/`, ниже — все, кроме скрытых и
                // служебных
                let wanted = full || name == DOCS_DIR;
                if wanted && !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((e.path(), format!("{rel}/"), true));
                }
            } else if t.is_file() && is_doc(&rel) {
                out.push(rel);
                if out.len() >= WALK_MAX {
                    return (out, false);
                }
            }
        }
    }
    (out, false)
}

/// Итог [`scan_docs`]: документы к пересмотру, сколько документов прочитано и остановлен ли
/// просмотр по сроку.
#[derive(Debug, Default)]
pub struct Scan {
    pub hits: Vec<DocHit>,
    pub checked: usize,
    pub stopped: bool,
}

/// Документы проекта `docs` (пути от `root`), упоминающие изменённое `changed` (см. модуль);
/// `exclude` — пути, которые не смотреть (сам журнал изменений). `entries` — записи буфера (их
/// `refs.files` — правленные в той же работе документы). Срок `until` (M8.10 §17.6в п. 5) —
/// проверка перед каждым документом: дальше — остановка без ошибки, найденное остаётся.
pub fn scan_docs(
    root: &Path,
    docs: &[String],
    changed: &[Changed],
    entries: &[Value],
    exclude: &[String],
    until: Instant,
) -> Scan {
    let ns = needles(changed);
    if ns.is_empty() {
        return Scan::default();
    }
    let pattern = ns
        .iter()
        .map(|n| regex::escape(&n.text))
        .collect::<Vec<_>>()
        .join("|");
    let Ok(re) = regex::RegexBuilder::new(&pattern)
        .size_limit(64 * 1024 * 1024)
        .build()
    else {
        return Scan::default();
    };
    let by_text: HashMap<&str, Vec<&Needle>> = ns.iter().fold(HashMap::new(), |mut m, n| {
        m.entry(n.text.as_str()).or_default().push(n);
        m
    });
    // правленные в записи файлы: id → пути
    let mut touched: HashMap<&str, Vec<String>> = HashMap::new();
    for c in changed {
        for id in &c.entries {
            touched
                .entry(id.as_str())
                .or_insert_with(|| files_of_entry(entries, id));
        }
    }
    let mut out = Scan::default();
    for doc in docs {
        if exclude.iter().any(|x| same_path(x, doc)) {
            continue;
        }
        if Instant::now() >= until {
            out.stopped = true;
            break;
        }
        if !super::is_inside(doc) {
            continue;
        }
        let Some(full) = super::in_root(root, doc) else {
            continue;
        };
        if !std::fs::metadata(&full).is_ok_and(|m| m.is_file() && m.len() <= DOC_MAX) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        out.checked += 1;
        let text = String::from_utf8_lossy(&bytes);
        // (изменённое, форма) → записи
        let mut found: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
        let mut pos = 0;
        while pos <= text.len() {
            let Some(m) = re.find_at(&text, pos) else {
                break;
            };
            let (s, e) = (m.start(), m.end());
            let mut hit = false;
            for n in by_text.get(m.as_str()).into_iter().flatten() {
                if !bounded(&text, s, e, n.kind) {
                    continue;
                }
                hit = true;
                for &t in &n.targets {
                    let c = &changed[t];
                    let ids: Vec<String> = c
                        .entries
                        .iter()
                        .filter(|id| {
                            !touched
                                .get(id.as_str())
                                .is_some_and(|fs| fs.iter().any(|f| same_path(f, doc)))
                        })
                        .cloned()
                        .collect();
                    if !ids.is_empty() {
                        let slot = found.entry((t, n.text.clone())).or_default();
                        for id in ids {
                            if !slot.contains(&id) {
                                slot.push(id);
                            }
                        }
                    }
                }
            }
            pos = if hit {
                e.max(s + 1)
            } else {
                s + text[s..].chars().next().map_or(1, char::len_utf8)
            };
            while pos < text.len() && !text.is_char_boundary(pos) {
                pos += 1;
            }
        }
        if !found.is_empty() {
            out.hits.push(DocHit {
                path: doc.clone(),
                reasons: reasons_of(changed, found),
            });
        }
    }
    out
}

/// Причины документа: по изменённому — одна, все записи; форма — `None`, если упомянуто полностью
/// (путь или `qual`), иначе самая длинная найденная.
fn reasons_of(changed: &[Changed], found: BTreeMap<(usize, String), Vec<String>>) -> Vec<Reason> {
    let mut by: BTreeMap<usize, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for ((t, form), ids) in found {
        let (forms, all) = by.entry(t).or_default();
        forms.push(form);
        for id in ids {
            if !all.contains(&id) {
                all.push(id);
            }
        }
    }
    by.into_iter()
        .map(|(t, (forms, entries))| {
            let c = &changed[t];
            let full = forms
                .iter()
                .any(|f| *f == c.path || c.qual.as_deref() == Some(f.as_str()));
            let form = (!full)
                .then(|| forms.into_iter().max_by_key(String::len))
                .flatten();
            Reason {
                changed: c.label(),
                form,
                entries,
            }
        })
        .collect()
}

/// Запись или заметка памяти к пересмотру.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemHit {
    /// Ссылка (`n:<id>`, `i:<id>` …).
    pub id: String,
    pub kind: String,
    pub title: String,
    pub reasons: Vec<Reason>,
}

/// Записи и заметки памяти со ссылками на изменённое (индекс `GET /file-refs`) и заметки
/// `data.refs.notes` записей буфера (см. модуль).
pub fn memory_hits(
    index: Option<&FileRefsCache>,
    changed: &[Changed],
    entries: &[Value],
) -> Vec<MemHit> {
    let mut out: Vec<MemHit> = Vec::new();
    if let Some(idx) = index {
        for c in changed {
            let Some(p) = idx.find(&c.path) else {
                continue;
            };
            for it in &p.items {
                // сам журнал изменений и релизы — не документы
                if it.id.starts_with("c:") || it.id.starts_with("r:") {
                    continue;
                }
                let take = match (&c.qual, &it.symbol) {
                    (Some(q), Some(s)) => q == s,
                    _ => true,
                };
                if take {
                    let r = Reason {
                        changed: c.label(),
                        form: None,
                        entries: c.entries.clone(),
                    };
                    add_hit(&mut out, &it.id, &it.kind, &it.title, r);
                }
            }
        }
    }
    for e in entries {
        let id = e["id"].as_str().unwrap_or_default();
        for raw in refs_of(e, "notes") {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let note = if raw.contains(':') {
                raw.to_string()
            } else {
                format!("n:{raw}")
            };
            let r = Reason {
                changed: "refs.notes".into(),
                form: None,
                entries: vec![id.to_string()],
            };
            add_hit(&mut out, &note, "note", "", r);
        }
    }
    out
}

/// Причина `r` к записи памяти `id` (новая — строкой, есть — дописать записи).
fn add_hit(out: &mut Vec<MemHit>, id: &str, kind: &str, title: &str, r: Reason) {
    let Some(h) = out.iter_mut().find(|h| h.id == id) else {
        out.push(MemHit {
            id: id.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            reasons: vec![r],
        });
        return;
    };
    if h.title.is_empty() {
        h.title = title.to_string();
    }
    match h.reasons.iter_mut().find(|x| x.changed == r.changed) {
        Some(x) => {
            for e in r.entries {
                if !x.entries.contains(&e) {
                    x.entries.push(e);
                }
            }
        }
        None => h.reasons.push(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, files: &[&str]) -> Value {
        json!({"id": id, "data": {"kind": "feat", "refs": {"files": files}}})
    }

    #[test]
    fn changed_refs_grouped() {
        let es = [
            entry(
                "E1",
                &["crates/a/src/x.rs", "crates/a/src/x.rs#Ctx::note_write"],
            ),
            entry("E2", &["crates/a/src/x.rs", "./docs/../README.md"]),
            json!({"id": "E3", "data": {"kind": "fix"}}),
        ];
        let (c, bare) = changed_refs(&es);
        assert_eq!(bare, 1);
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!(c[0].path, "crates/a/src/x.rs");
        assert_eq!(c[0].entries, ["E1", "E2"]);
        assert_eq!(c[1].qual.as_deref(), Some("Ctx::note_write"));
        assert_eq!(c[2].path, "README.md");
    }

    #[test]
    fn needle_forms() {
        let c = [Changed {
            path: "crates/a/src/x.rs".into(),
            qual: Some("Ctx::note_write".into()),
            entries: vec!["E1".into()],
        }];
        let ns: Vec<String> = needles(&c).into_iter().map(|n| n.text).collect();
        for want in [
            "crates/a/src/x.rs",
            "a/src/x.rs",
            "src/x.rs",
            "Ctx::note_write",
            "note_write",
        ] {
            assert!(ns.iter().any(|n| n == want), "{want}: {ns:?}");
        }
        assert!(!ns.iter().any(|n| n == "x.rs"), "{ns:?}");
        assert!(!distinctive("run") && !distinctive("compare"));
        assert!(distinctive("note_write") && distinctive("ReleaseCmd") && distinctive("changelog"));
    }

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-changes")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Срок, которого тест не достигнет.
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(3600)
    }

    /// M8.10 §17.6в п. 5: вне git обход берёт файлы корня и `docs/` — корпус `.txt` и документы
    /// прочих каталогов мимо; срок вышел — обход и чтение останавливаются без ошибки, найденное
    /// до срока остаётся.
    #[test]
    fn scan_docs_does_not_follow_link_outside_root() {
        let root = tmp("doc-links");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let outside = root.parent().unwrap().join("outside-doc.md");
        let inside = root.join("real.md");
        let text = "См. crates/a/src/x.rs.\n";
        std::fs::write(&outside, text).unwrap();
        std::fs::write(&inside, text).unwrap();
        let out_link = root.join("docs/outside.md");
        let in_link = root.join("docs/inside.md");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside, &out_link)
            .and_then(|()| std::os::windows::fs::symlink_file(&inside, &in_link));
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &out_link)
            .and_then(|()| std::os::unix::fs::symlink(&inside, &in_link));
        if let Err(e) = linked {
            eprintln!("ссылка не создана, проверка пропущена: {e}");
            return;
        }
        let entries = [entry("E1", &["crates/a/src/x.rs"])];
        let (changed, _) = changed_refs(&entries);
        let docs = vec!["docs/outside.md".into(), "docs/inside.md".into()];
        let scan = scan_docs(&root, &docs, &changed, &entries, &[], later());
        assert_eq!(scan.checked, 1);
        assert_eq!(scan.hits.len(), 1);
        assert_eq!(scan.hits[0].path, "docs/inside.md");
    }

    #[test]
    fn scan_docs_outside_git_skips_txt_corpus() {
        let root = tmp("txt-corpus");
        let w = |p: &str, t: &str| {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        };
        let text = "См. crates/a/src/x.rs.\n";
        w("notes.txt", text);
        w("docs/a.txt", text);
        w("docs/deep/b.md", text);
        for i in 0..50 {
            w(&format!("corpus/part{i}.txt"), text);
        }
        w("corpus/sub/c.md", text);
        w("ZeroTranslator/docs/d.md", text);
        let (docs, stopped) = doc_files(&root, false, later(), None);
        assert!(!stopped);
        assert_eq!(docs, ["docs/a.txt", "docs/deep/b.md", "notes.txt"]);
        let es = [entry("E1", &["crates/a/src/x.rs"])];
        let (changed, _) = changed_refs(&es);
        let scan = scan_docs(&root, &docs, &changed, &es, &[], later());
        assert_eq!((scan.hits.len(), scan.checked, scan.stopped), (3, 3, false));
        // срок вышел: обход — пустой список и признак остановки, чтение — ни одного документа
        let (none, stopped) = doc_files(&root, false, Instant::now(), None);
        assert!(none.is_empty() && stopped, "{none:?}");
        let scan = scan_docs(&root, &docs, &changed, &es, &[], Instant::now());
        assert_eq!((scan.hits.len(), scan.checked, scan.stopped), (0, 0, true));
    }

    /// M8.10 §17.6в п. 5, раунд правок 1: вне git обход идёт и по каталогу журнала изменений —
    /// `ZeroTranslator/docs` целиком (имя `docs`); каталог с другим именем — его файлы и его
    /// `docs/`, корпус рядом мимо; каталог внутри `docs/` корня второй раз не обходится.
    #[test]
    fn doc_files_outside_git_walks_changelog_dir() {
        let root = tmp("changelog-dir");
        let w = |p: &str| {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "См. crates/a/src/x.rs.\n").unwrap();
        };
        w("docs/a.md");
        w("ZeroTranslator/docs/d.md");
        w("ZeroTranslator/docs/plans/p.md");
        w("ZeroTranslator/README.md");
        w("ZeroTranslator/corpus/part1.txt");
        w("Other/notes.md");
        w("Other/docs/e.md");
        w("Other/corpus/part2.txt");
        let docs = |extra| doc_files(&root, false, later(), extra).0;
        assert_eq!(docs(None), ["docs/a.md"]);
        assert_eq!(
            docs(Some("ZeroTranslator/docs")),
            [
                "ZeroTranslator/docs/d.md",
                "ZeroTranslator/docs/plans/p.md",
                "docs/a.md"
            ]
        );
        assert_eq!(
            docs(Some("Other")),
            ["Other/docs/e.md", "Other/notes.md", "docs/a.md"]
        );
        assert_eq!(docs(Some("docs")), ["docs/a.md"]);
    }

    /// Подставной проект без git: документы обходом, упоминания путей и символов с причинами;
    /// документ из `refs.files` той же записи и сам журнал изменений — мимо.
    #[test]
    fn scan_docs_on_fake_project() {
        let root = tmp("scan");
        let w = |p: &str, t: &str| {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        };
        w("README.md", "Сборка — `crates/a/src/x.rs`.\n");
        w(
            "docs/guide.md",
            "Хвост пути: src/x.rs; вызов `note_write()`.\n",
        );
        w("docs/other.md", "Ничего: src/x.rsx, my_note_write.\n");
        w("docs/edited.md", "crates/a/src/x.rs\n");
        w("CHANGELOG.md", "crates/a/src/x.rs\n");
        w("target/skip.md", "crates/a/src/x.rs\n");
        w(".hidden/skip.md", "crates/a/src/x.rs\n");
        w("src/code.rs", "crates/a/src/x.rs\n");
        let es = [
            entry("E1", &["crates/a/src/x.rs#Ctx::note_write"]),
            entry("E2", &["crates/a/src/x.rs", "docs/edited.md"]),
        ];
        let (changed, _) = changed_refs(&es);
        w("docs/plans/2026-11-30-plan.md", "crates/a/src/x.rs\n");
        w("docs/adr/0001-choice.md", "crates/a/src/x.rs\n");
        assert_eq!(doc_files(&root, true, later(), None).0.len(), 7);
        let (docs, stopped) = doc_files(&root, false, later(), None);
        assert!(!stopped);
        assert_eq!(
            docs,
            [
                "README.md",
                "docs/edited.md",
                "docs/guide.md",
                "docs/other.md"
            ]
        );
        let scan = scan_docs(
            &root,
            &docs,
            &changed,
            &es,
            &["CHANGELOG.md".into()],
            later(),
        );
        assert_eq!((scan.checked, scan.stopped), (4, false));
        let hits = scan.hits;
        let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(
            paths,
            ["README.md", "docs/edited.md", "docs/guide.md"],
            "{hits:?}"
        );
        let readme = &hits[0].reasons;
        assert_eq!(readme.len(), 2, "{readme:?}");
        assert!(
            readme.iter().any(|r| r.changed == "crates/a/src/x.rs"
                && r.form.is_none()
                && r.entries == ["E2"]),
            "{readme:?}"
        );
        // правленный в E2 документ — только по E1 (символ того же файла)
        assert_eq!(
            hits[1].reasons,
            [Reason {
                changed: "crates/a/src/x.rs#Ctx::note_write".into(),
                form: None,
                entries: vec!["E1".into()],
            }]
        );
        let guide = &hits[2].reasons;
        assert!(
            guide
                .iter()
                .any(|r| r.changed == "crates/a/src/x.rs#Ctx::note_write"
                    && r.form.as_deref() == Some("note_write")
                    && r.entries == ["E1"]),
            "{guide:?}"
        );
        assert!(
            guide
                .iter()
                .any(|r| r.changed == "crates/a/src/x.rs" && r.form.as_deref() == Some("src/x.rs")),
            "{guide:?}"
        );
    }

    #[test]
    fn memory_hits_from_index_and_notes() {
        use crate::cmd::hook::cache::{PathRefs, RefItem};
        let item = |id: &str, symbol: Option<&str>| RefItem {
            id: id.into(),
            kind: "note".into(),
            title: format!("Заголовок {id}"),
            state: "ok".into(),
            symbol: symbol.map(str::to_string),
        };
        let idx = FileRefsCache {
            refs: vec![PathRefs {
                path: "crates/a/src/x.rs".into(),
                hash: None,
                items: vec![
                    item("n:N1", None),
                    item("i:I1", Some("Other::fn_x")),
                    item("i:I2", Some("Ctx::note_write")),
                    item("c:C9", None),
                ],
            }],
            ..Default::default()
        };
        let mut es = vec![entry("E1", &["crates/a/src/x.rs#Ctx::note_write"])];
        es[0]["data"]["refs"]["notes"] = json!(["01NOTE", "n:N1"]);
        let (changed, _) = changed_refs(&es);
        let hits = memory_hits(Some(&idx), &changed, &es);
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["n:N1", "i:I2", "n:01NOTE"], "{hits:?}");
        assert_eq!(hits[0].reasons.len(), 2, "{hits:?}");
        assert_eq!(hits[0].title, "Заголовок n:N1");
    }

    #[test]
    fn records() {
        for r in [
            "docs/plans/2026-11-30-m8.5.md",
            "docs/adr/0001-qdrant.md",
            "CHANGELOG.md",
            "sub/History.rst",
        ] {
            assert!(is_record(r), "{r}");
        }
        for d in [
            "README.md",
            "docs/guide.md",
            "docs/2026.md",
            "docs/changelog-format.md",
        ] {
            assert!(!is_record(d), "{d}");
        }
    }

    #[test]
    fn boundaries() {
        let t = "см. `crates/a/src/x.rs:10` и xcrates/a/src/x.rs, src/x.rsx";
        let s = t.find("crates/a/src/x.rs").unwrap();
        assert!(bounded(
            t,
            s,
            s + "crates/a/src/x.rs".len(),
            NeedleKind::Path
        ));
        let s2 = t.find("xcrates").unwrap() + 1;
        assert!(!bounded(t, s2, s2 + 17, NeedleKind::Path));
        let s3 = t.rfind("src/x.rsx").unwrap();
        assert!(!bounded(t, s3, s3 + 8, NeedleKind::Path));
        let u = "hook::note_write() и note_writer";
        let a = u.find("note_write").unwrap();
        assert!(bounded(u, a, a + 10, NeedleKind::Symbol));
        let b = u.rfind("note_write").unwrap();
        assert!(!bounded(u, b, b + 10, NeedleKind::Symbol));
    }
}
