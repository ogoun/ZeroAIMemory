//! Claude Code (M8.7 §7.1): auto memory — `<конфиг>/projects/<slug>/memory/*.md`, индекс
//! `MEMORY.md` — не запись; у записи frontmatter `name`, `description`, `type` (или
//! `metadata.type`: `user`, `feedback`, `project`, `reference`).
//!
//! - Конфиг — `CLAUDE_CONFIG_DIR`, иначе `~/.claude`. Имя каталога проекта —
//!   `CLAUDE_CODE_PROJECT_DIR_NAME` рядом с `CLAUDE_CONFIG_DIR`, иначе [`slug`] пути репозитория:
//!   рабочие деревья и подкаталоги одного репозитория делят каталог основного, вне git — корень
//!   проекта ([`super::Env::project_dirs`] по очереди). Регистр имени (буква диска) не важен.
//! - `autoMemoryDirectory` в настройках (`.claude/settings.local.json`, `.claude/settings.json`
//!   проекта, `settings.json` конфига — по приоритету) заменяет каталог памяти целиком.
//! - Выключение — `autoMemoryEnabled: false` в `.claude/settings.local.json` (личный файл, вне
//!   git); тот же ключ в `.claude/settings.json` проекта тоже выключает — тогда писать не нужно.
use std::path::{Path, PathBuf};

use super::files;
use super::{Adapter, Disable, Env, Format, Read, Setting, Store};

pub struct Claude;

/// Ключ выключения.
const KEY: &str = "autoMemoryEnabled";
/// Длина имени каталога проекта, после которой Claude Code укорачивает его своим хэшем:
/// длиннее — поиск по началу имени.
const SLUG_MAX: usize = 200;

/// Имя каталога проекта Claude Code: каждый символ вне `[A-Za-z0-9]` (по единицам UTF-16, как
/// регулярное выражение JavaScript) — `-`. `H:\Documents\GitHub\ZeroAIMemory` →
/// `H--Documents-GitHub-ZeroAIMemory`.
pub fn slug(path: &Path) -> String {
    let s = path.display().to_string();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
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

/// Каталог проекта `slug` в `projects`: точное имя (без учёта регистра); у длинного имени —
/// первый каталог с тем же началом.
fn project_dir(projects: &Path, slug: &str) -> Option<PathBuf> {
    if let Some(d) = files::find_dir(projects, slug) {
        return Some(d);
    }
    if slug.len() <= SLUG_MAX {
        return None;
    }
    let head = slug[..SLUG_MAX].to_ascii_lowercase();
    let mut found: Vec<PathBuf> = std::fs::read_dir(projects)
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.to_ascii_lowercase().starts_with(&head))
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found.into_iter().next()
}

/// `autoMemoryDirectory` из настроек по приоритету: локальные и общие проекта, затем
/// пользователя.
fn custom_dir(env: &Env, config: &Path) -> Option<PathBuf> {
    [
        env.root.join(".claude").join("settings.local.json"),
        env.root.join(".claude").join("settings.json"),
        config.join("settings.json"),
    ]
    .iter()
    .find_map(|p| {
        let text = std::fs::read_to_string(p).ok()?;
        let v: serde_json::Value =
            serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
        v["autoMemoryDirectory"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| env.expand(s))
    })
}

/// Каталог памяти проекта.
fn memory_dir(env: &Env) -> Option<PathBuf> {
    let config = env.dir_var("CLAUDE_CONFIG_DIR", || env.home.join(".claude"));
    if let Some(d) = custom_dir(env, &config) {
        return d.is_dir().then_some(d);
    }
    let projects = config.join("projects");
    if env.var("CLAUDE_CONFIG_DIR").is_some()
        && let Some(name) = env.var("CLAUDE_CODE_PROJECT_DIR_NAME")
    {
        let d = projects.join(name).join("memory");
        return d.is_dir().then_some(d);
    }
    env.project_dirs().iter().find_map(|p| {
        let d = project_dir(&projects, &slug(p))?.join("memory");
        d.is_dir().then_some(d)
    })
}

impl Adapter for Claude {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn title(&self) -> &'static str {
        "Claude Code"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".claude"]
    }

    fn detect(&self, env: &Env) -> Option<Store> {
        let dir = memory_dir(env)?;
        let files = files::md_files(&dir, false, &["MEMORY.md"]).unwrap_or_default();
        Some(Store { dir, files })
    }

    fn read(&self, _env: &Env, store: &Store) -> Read {
        files::collect(&store.files, |p, t| Ok(vec![files::fm_item(p, t, None)?]))
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Set(Setting {
            file: ".claude/settings.local.json",
            format: Format::Json,
            keys: &[&[KEY]],
            personal: true,
            also: &[".claude/settings.json"],
            note: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::State;
    use super::super::tests::{env, tmp};
    use super::*;

    #[test]
    fn slug_forms() {
        assert_eq!(
            slug(Path::new(r"H:\Documents\GitHub\ZeroAIMemory")),
            "H--Documents-GitHub-ZeroAIMemory"
        );
        assert_eq!(slug(Path::new("/home/u/my.proj")), "-home-u-my-proj");
        // кириллица — по черте на символ, символ вне BMP — две (две единицы UTF-16)
        assert_eq!(
            slug(Path::new("/p/Проект😀")),
            format!("-p{}", "-".repeat(1 + 6 + 2))
        );
    }

    /// Память по slug корня проекта (регистр не важен), записи кроме индекса, пропуск файла без
    /// frontmatter с причиной; `CLAUDE_CONFIG_DIR` и `autoMemoryDirectory` переопределяют путь.
    #[test]
    fn detect_and_read() {
        let d = tmp("claude");
        let e = env(&d, &[]);
        assert!(Claude.detect(&e).is_none());
        let mem = e
            .home
            .join(".claude/projects")
            .join(slug(&e.root).to_lowercase())
            .join("memory");
        std::fs::create_dir_all(&mem).unwrap();
        std::fs::write(mem.join("MEMORY.md"), "- [a](a.md)\n").unwrap();
        std::fs::write(
            mem.join("a.md"),
            "---\nname: a\ndescription: Решение А\nmetadata:\n  type: project\n---\nтело а\n",
        )
        .unwrap();
        std::fs::write(mem.join("b.md"), "без заголовка\n").unwrap();
        let s = Claude.detect(&e).expect("память проекта");
        assert_eq!(s.files.len(), 2);
        let r = Claude.read(&e, &s);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].kind.as_deref(), Some("project"));
        assert_eq!(r.items[0].description.as_deref(), Some("Решение А"));
        assert_eq!(r.skipped.len(), 1);
        assert!(r.skipped[0].reason.contains("frontmatter"));
        assert!(r.errors.is_empty());

        // CLAUDE_CONFIG_DIR: другой конфиг — память не там
        let cfg = d.join("cfg");
        let e2 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![("CLAUDE_CONFIG_DIR".into(), cfg.display().to_string())],
        );
        assert!(Claude.detect(&e2).is_none());
        // имя каталога проекта задано рядом с CLAUDE_CONFIG_DIR
        std::fs::create_dir_all(cfg.join("projects/shared/memory")).unwrap();
        let e3 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![
                ("CLAUDE_CONFIG_DIR".into(), cfg.display().to_string()),
                ("CLAUDE_CODE_PROJECT_DIR_NAME".into(), "shared".into()),
            ],
        );
        assert_eq!(
            Claude.detect(&e3).unwrap().dir,
            cfg.join("projects/shared/memory")
        );
        // autoMemoryDirectory в локальных настройках проекта
        std::fs::create_dir_all(e.root.join(".claude")).unwrap();
        std::fs::create_dir_all(e.home.join("mymem")).unwrap();
        std::fs::write(
            e.root.join(".claude/settings.local.json"),
            r#"{"autoMemoryDirectory": "~/mymem"}"#,
        )
        .unwrap();
        assert_eq!(Claude.detect(&e).unwrap().dir, e.home.join("mymem"));
    }

    /// Состояние: ключ в общем `.claude/settings.json` тоже выключает; локальный — сильнее.
    #[test]
    fn status_precedence() {
        let d = tmp("claude-status");
        let e = env(&d, &[]);
        assert!(matches!(Claude.status(&e), State::On(_)));
        std::fs::create_dir_all(e.root.join(".claude")).unwrap();
        std::fs::write(
            e.root.join(".claude/settings.json"),
            r#"{"autoMemoryEnabled": false}"#,
        )
        .unwrap();
        assert!(matches!(Claude.status(&e), State::Off(_, ref f) if f == ".claude/settings.json"));
        std::fs::write(
            e.root.join(".claude/settings.local.json"),
            r#"{"autoMemoryEnabled": true}"#,
        )
        .unwrap();
        assert!(matches!(Claude.status(&e), State::On(_)));
    }
}
