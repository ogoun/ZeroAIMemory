//! Qwen Code (M8.7 §7.1): Managed Auto-Memory и Auto-Dream, включены по умолчанию (с v0.15.0).
//!
//! - Каталог памяти проекта — `<база>/projects/<sanitizeCwd>/memory/`; база —
//!   `QWEN_CODE_MEMORY_BASE_DIR`, иначе каталог данных Qwen (`QWEN_RUNTIME_DIR`, `QWEN_HOME`,
//!   `~/.qwen`). `sanitizeCwd` — путь каталога запуска, на Windows в нижнем регистре, символы вне
//!   `[a-zA-Z0-9]` → `-`. `QWEN_CODE_MEMORY_LOCAL=1` — память в `<проект>/.qwen/memory`.
//! - Записи — md-файлы с frontmatter (`name`, `description`, `type`), включая `pinned/` и
//!   подкаталоги; индекс `MEMORY.md` — не запись (`meta.json`, `extract-cursor.json` лежат
//!   уровнем выше и не md). Тип без поля `type` — по подкаталогу или имени файла (`project/…`,
//!   `feedback.md`), если это известный тип **[решение исполнителя M8.7]**.
//! - Выключение — `.qwen/settings.json`: `memory.enableManagedAutoMemory = false`,
//!   `memory.enableManagedAutoDream = false`.
use std::path::{Path, PathBuf};

use super::files;
use super::{Adapter, Disable, Env, Format, Read, Setting, Store};

pub struct Qwen;

/// Типы записей Qwen Code (как у Claude Code).
const TYPES: [&str; 4] = ["user", "feedback", "project", "reference"];

/// `sanitizeCwd` Qwen Code.
pub fn sanitize(path: &Path) -> String {
    let s = path.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let s = if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.to_string()
    };
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// Каталог памяти проекта.
fn memory_root(env: &Env) -> Option<PathBuf> {
    if env.var("QWEN_CODE_MEMORY_LOCAL") == Some("1") {
        let d = env.root.join(".qwen").join("memory");
        return d.is_dir().then_some(d);
    }
    let base = env.dir_var("QWEN_CODE_MEMORY_BASE_DIR", || {
        env.dir_var("QWEN_RUNTIME_DIR", || {
            env.dir_var("QWEN_HOME", || env.home.join(".qwen"))
        })
    });
    let projects = base.join("projects");
    // каталог запуска — обычно корень проекта; затем корни git
    let mut dirs = env.project_dirs();
    dirs.reverse();
    dirs.iter().find_map(|p| {
        let d = files::find_dir(&projects, &sanitize(p))?.join("memory");
        d.is_dir().then_some(d)
    })
}

/// Тип по пути файла в каталоге памяти: первый подкаталог или имя файла — известный тип.
fn kind_hint(root: &Path, p: &Path) -> Option<&'static str> {
    let rel = p.strip_prefix(root).ok()?;
    let first = rel
        .components()
        .next()?
        .as_os_str()
        .to_str()?
        .to_ascii_lowercase();
    let stem = files::stem(p).to_ascii_lowercase();
    TYPES
        .iter()
        .copied()
        .find(|t| rel.components().count() > 1 && *t == first)
        .or_else(|| TYPES.iter().copied().find(|t| *t == stem))
}

impl Adapter for Qwen {
    fn id(&self) -> &'static str {
        "qwen"
    }

    fn title(&self) -> &'static str {
        "Qwen Code"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".qwen"]
    }

    fn detect(&self, env: &Env) -> Option<Store> {
        let dir = memory_root(env)?;
        let files = files::md_files(&dir, true, &["MEMORY.md"]).unwrap_or_default();
        Some(Store { dir, files })
    }

    fn read(&self, _env: &Env, store: &Store) -> Read {
        files::collect(&store.files, |p, t| {
            Ok(vec![files::fm_item(p, t, kind_hint(&store.dir, p))?])
        })
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Set(Setting {
            file: ".qwen/settings.json",
            format: Format::Json,
            keys: &[
                &["memory", "enableManagedAutoMemory"],
                &["memory", "enableManagedAutoDream"],
            ],
            personal: false,
            also: &[],
            note: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{env, tmp};
    use super::*;

    #[test]
    fn sanitize_forms() {
        let p = Path::new(r"C:\Users\Me");
        let want = if cfg!(windows) {
            "c--users-me"
        } else {
            "C--Users-Me"
        };
        assert_eq!(sanitize(p), want);
    }

    /// Память по `sanitizeCwd` корня, `pinned/` и подкаталоги — записи, индекс — нет; тип по
    /// каталогу; `QWEN_CODE_MEMORY_BASE_DIR` и `QWEN_CODE_MEMORY_LOCAL`.
    #[test]
    fn detect_and_read() {
        let d = tmp("qwen");
        let e = env(&d, &[]);
        assert!(Qwen.detect(&e).is_none());
        let mem = e
            .home
            .join(".qwen/projects")
            .join(sanitize(&e.root))
            .join("memory");
        std::fs::create_dir_all(mem.join("pinned")).unwrap();
        std::fs::create_dir_all(mem.join("project")).unwrap();
        std::fs::write(mem.join("MEMORY.md"), "- [a](a.md)\n").unwrap();
        std::fs::write(
            mem.join("pinned/arch.md"),
            "---\nname: arch\ndescription: Архитектура\ntype: reference\n---\nслои\n",
        )
        .unwrap();
        std::fs::write(
            mem.join("project/goal.md"),
            "---\nname: goal\ndescription: Цель\n---\nвыпуск\n",
        )
        .unwrap();
        let s = Qwen.detect(&e).expect("память");
        let r = Qwen.read(&e, &s);
        let got: Vec<(&str, Option<&str>)> = r
            .items
            .iter()
            .map(|i| (i.name.as_str(), i.kind.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![("arch", Some("reference")), ("goal", Some("project"))]
        );
        // база из переменной
        let base = d.join("qbase");
        let e2 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![(
                "QWEN_CODE_MEMORY_BASE_DIR".into(),
                base.display().to_string(),
            )],
        );
        assert!(Qwen.detect(&e2).is_none());
        // память в проекте
        std::fs::create_dir_all(e.root.join(".qwen/memory")).unwrap();
        let e3 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![("QWEN_CODE_MEMORY_LOCAL".into(), "1".into())],
        );
        assert_eq!(Qwen.detect(&e3).unwrap().dir, e.root.join(".qwen/memory"));
    }
}
