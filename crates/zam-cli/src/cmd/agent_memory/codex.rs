//! Codex CLI (M8.7 §7.1): Memories (`[features] memories`, по умолчанию выключены) — одна на
//! машину: `$CODEX_HOME` (иначе `~/.codex`) `/memories/` или `/memories_v2/`, md-файлы под git.
//!
//! - Записи проекта — те, у которых строка `cwd:` в заголовке указывает внутрь проекта: файл
//!   целиком (сводка сессии `rollout_summaries/<…>.md`: строки `thread_id:`, `cwd:`, … и пустая
//!   строка перед текстом) или раздел `## Thread …` (`raw_memories.md`). Сводные файлы без
//!   `cwd:` (`MEMORY.md`, `memory_summary.md`) общие для всех проектов — не переносятся; каталог
//!   `.git` пропускается.
//! - Выключение — проектный `.codex/config.toml`: `[features] memories = false`, `[memories]
//!   generate_memories = false`, `use_memories = false` (слияние `toml_edit`, комментарии на
//!   месте). Codex читает проектный файл только в доверенном проекте — об этом строка вывода.
use std::path::{Path, PathBuf};

use super::files::{self, Text};
use super::{Adapter, Disable, Env, Format, Item, Read, Setting, Store};

pub struct Codex;

/// Каталоги памяти в `CODEX_HOME` (v1 и v2).
const DIRS: [&str; 2] = ["memories", "memories_v2"];
/// Начало раздела записи в `raw_memories.md`.
const THREAD: &str = "## Thread";
/// Строк заголовка записи, в которых ищется `cwd:`.
const HEAD_MAX: usize = 16;

/// Запись файла: имя раздела (`None` — файл целиком), текст.
fn records(text: &str) -> Vec<(Option<String>, &str)> {
    let starts: Vec<usize> = text
        .match_indices('\n')
        .map(|(i, _)| i + 1)
        .chain(std::iter::once(0))
        .filter(|&i| text[i..].starts_with(THREAD))
        .collect();
    if starts.is_empty() {
        return vec![(None, text)];
    }
    let mut starts = starts;
    starts.sort_unstable();
    starts
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let end = starts.get(n + 1).copied().unwrap_or(text.len());
            let sec = &text[s..end];
            let head = sec.lines().next().unwrap_or("");
            let id = head[THREAD.len()..].trim().trim_matches('`').trim();
            (Some(format!("thread {id}")), sec)
        })
        .collect()
}

/// Заголовок записи (`ключ: значение` до пустой строки; у раздела — после строки `## Thread`) и
/// текст после него.
fn split_head(rec: &str, section: bool) -> (Vec<(&str, &str)>, &str) {
    let mut head = Vec::new();
    let mut rest = rec;
    let mut first = section;
    for l in rec.split_inclusive('\n') {
        if first {
            first = false;
            rest = &rest[l.len()..];
            continue;
        }
        let t = l.trim();
        if t.is_empty() && head.is_empty() {
            rest = &rest[l.len()..];
            continue;
        }
        match t.split_once(':') {
            Some((k, v))
                if head.len() < HEAD_MAX
                    && !k.is_empty()
                    && k.chars().all(|c| c.is_ascii_lowercase() || c == '_') =>
            {
                head.push((k, v.trim()));
                rest = &rest[l.len()..];
            }
            _ => break,
        }
    }
    (head, rest)
}

/// Записи файла `p` (текст `text`), у которых `cwd:` внутри проекта.
fn project_items(env: &Env, p: &Path, text: &str) -> Vec<Item> {
    records(text)
        .into_iter()
        .filter_map(|(name, rec)| {
            let (head, body) = split_head(rec, name.is_some());
            let cwd = head.iter().find(|(k, _)| *k == "cwd")?.1;
            if cwd.is_empty() || !env.inside(Path::new(cwd)) {
                return None;
            }
            let body = body.trim();
            Some(Item {
                name: name.unwrap_or_else(|| files::stem(p)),
                description: files::first_line(body),
                kind: None,
                body: body.to_string(),
                source: p.to_path_buf(),
                raw: rec.to_string(),
            })
        })
        .collect()
}

/// `CODEX_HOME` или `~/.codex`.
fn codex_home(env: &Env) -> PathBuf {
    env.dir_var("CODEX_HOME", || env.home.join(".codex"))
}

impl Adapter for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn title(&self) -> &'static str {
        "Codex"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".codex"]
    }

    /// Память есть, если хоть одна запись указывает внутрь проекта.
    fn detect(&self, env: &Env) -> Option<Store> {
        let home = codex_home(env);
        let dirs: Vec<PathBuf> = DIRS
            .iter()
            .map(|d| home.join(d))
            .filter(|d| d.is_dir())
            .collect();
        let dir = dirs.first()?.clone();
        let files: Vec<PathBuf> = dirs
            .iter()
            .flat_map(|d| files::md_files(d, true, &[]).unwrap_or_default())
            .filter(|p| match files::read_text(p) {
                Text::Ok(t) => !project_items(env, p, &t).is_empty(),
                _ => false,
            })
            .collect();
        (!files.is_empty()).then_some(Store { dir, files })
    }

    fn read(&self, env: &Env, store: &Store) -> Read {
        files::collect(&store.files, |p, t| Ok(project_items(env, p, t)))
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Set(Setting {
            file: ".codex/config.toml",
            format: Format::Toml,
            keys: &[
                &["features", "memories"],
                &["memories", "generate_memories"],
                &["memories", "use_memories"],
            ],
            personal: false,
            also: &[],
            note: Some("Codex читает проектный .codex/config.toml только в доверенном проекте"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{env, tmp};
    use super::*;

    /// Сводка сессии и разделы `raw_memories.md`: переносятся только записи с `cwd:` внутри
    /// проекта; сводный `MEMORY.md` без `cwd:` и `.git` — нет.
    #[test]
    fn records_by_cwd() {
        let d = tmp("codex");
        let e = env(&d, &[]);
        let mem = e.home.join(".codex/memories");
        std::fs::create_dir_all(mem.join("rollout_summaries")).unwrap();
        std::fs::create_dir_all(mem.join(".git")).unwrap();
        let root = e.root.display().to_string();
        let other = d.join("other").display().to_string();
        std::fs::write(
            mem.join("rollout_summaries/2026-11-30T10-00-00-abcd-fix.md"),
            format!(
                "thread_id: t1\nupdated_at: 2026-11-30T10:00:00Z\nrollout_path: /r\ncwd: {root}/sub\ngit_branch: main\n\n# Починили сборку\nподробно\n"
            ),
        )
        .unwrap();
        std::fs::write(
            mem.join("rollout_summaries/2026-11-30T11-00-00-efgh.md"),
            format!("thread_id: t2\ncwd: {other}\n\nчужой проект\n"),
        )
        .unwrap();
        std::fs::write(
            mem.join("raw_memories.md"),
            format!(
                "# Raw Memories\n\nMerged stage-1 raw memories (stable ascending thread-id order):\n\n## Thread `t1`\nupdated_at: x\ncwd: {root}\nrollout_path: /r\nrollout_summary_file: a.md\n\nПользователь просит тесты без моков\n\n## Thread `t2`\ncwd: {other}\n\nчужое\n"
            ),
        )
        .unwrap();
        std::fs::write(mem.join("MEMORY.md"), "# Общая память\nбез cwd\n").unwrap();
        std::fs::write(mem.join(".git/x.md"), format!("cwd: {root}\n\nгит\n")).unwrap();
        let s = Codex.detect(&e).expect("записи проекта");
        assert_eq!(s.files.len(), 2, "{:?}", s.files);
        let r = Codex.read(&e, &s);
        let names: Vec<&str> = r.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["thread t1", "2026-11-30T10-00-00-abcd-fix"]);
        assert_eq!(
            r.items[0].description.as_deref(),
            Some("Пользователь просит тесты без моков")
        );
        assert_eq!(r.items[1].description.as_deref(), Some("Починили сборку"));
        assert!(r.items[1].body.starts_with("# Починили"));
        // чужой проект — памяти нет
        let e2 = Env::new(d.join("third"), e.home.clone(), Vec::new());
        assert!(Codex.detect(&e2).is_none());
        // CODEX_HOME
        let e3 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![("CODEX_HOME".into(), d.join("nohome").display().to_string())],
        );
        assert!(Codex.detect(&e3).is_none());
    }
}
