//! OpenCode (M8.7 §7.1): «домашняя» память `experimental.home_memory` (в релизах выключена) —
//! рабочее пространство `<данные XDG>/opencode/files/` (`XDG_DATA_HOME`, иначе
//! `~/.local/share`); заметки одного проекта модель кладёт в `memory/projects/<имя проекта>/`.
//!
//! - Имя проекта модель выбирает сама («по имени проекта»): ищется каталог с именем каталога
//!   проекта (или репозитория), без учёта регистра, затем — то же имя в нижнем регистре с `-`
//!   вместо прочих символов **[решение исполнителя M8.7]**. Записи — md-файлы свободного формата
//!   с подкаталогами; общие заметки `memory/*.md` (обо всех проектах) не переносятся.
//! - Выключение — `opencode.json` проекта (или уже существующий `opencode.jsonc`):
//!   `experimental.home_memory = false`. Файл с комментариями (JSONC) не разбирается — он не
//!   трогается, вывод называет ключ.
use std::path::PathBuf;

use super::files;
use super::{Adapter, Disable, Env, Format, Read, Setting, Store};

pub struct OpenCode;

/// Каталог заметок проектов.
fn projects_dir(env: &Env) -> PathBuf {
    env.dir_var("XDG_DATA_HOME", || env.home.join(".local").join("share"))
        .join("opencode")
        .join("files")
        .join("memory")
        .join("projects")
}

/// Имя в виде `my-project`: нижний регистр, символы вне `[a-z0-9]` — `-`, без повторов и краёв.
fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

impl Adapter for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn title(&self) -> &'static str {
        "OpenCode"
    }

    fn markers(&self) -> &'static [&'static str] {
        &["opencode.json", "opencode.jsonc", ".opencode"]
    }

    fn detect(&self, env: &Env) -> Option<Store> {
        let projects = projects_dir(env);
        let names: Vec<String> = env
            .project_dirs()
            .iter()
            .rev()
            .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
            .collect();
        let dir = names
            .iter()
            .find_map(|n| files::find_dir(&projects, n))
            .or_else(|| {
                names
                    .iter()
                    .map(|n| slugify(n))
                    .filter(|n| !n.is_empty())
                    .find_map(|n| files::find_dir(&projects, &n))
            })?;
        let files = files::md_files(&dir, true, &[]).unwrap_or_default();
        Some(Store { dir, files })
    }

    fn read(&self, _env: &Env, store: &Store) -> Read {
        files::collect(&store.files, |p, t| Ok(vec![files::free_item(p, t)?]))
    }

    fn disable(&self, env: &Env) -> Disable {
        let jsonc =
            !env.root.join("opencode.json").exists() && env.root.join("opencode.jsonc").is_file();
        Disable::Set(Setting {
            file: if jsonc {
                "opencode.jsonc"
            } else {
                "opencode.json"
            },
            format: Format::Json,
            keys: &[&["experimental", "home_memory"]],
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
    fn detect_by_project_name() {
        let d = tmp("opencode");
        let e = env(&d, &[]);
        assert!(OpenCode.detect(&e).is_none());
        let p = e
            .home
            .join(".local/share/opencode/files/memory/projects/Proj");
        std::fs::create_dir_all(p.join("notes")).unwrap();
        std::fs::write(p.join("notes/build.md"), "Сборка: cargo -j 2\n").unwrap();
        std::fs::write(
            e.home
                .join(".local/share/opencode/files/memory/about-user.md"),
            "общая заметка",
        )
        .unwrap();
        let s = OpenCode.detect(&e).expect("заметки проекта");
        let r = OpenCode.read(&e, &s);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].name, "build");
        // XDG_DATA_HOME
        let e2 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![("XDG_DATA_HOME".into(), d.join("xdg").display().to_string())],
        );
        assert!(OpenCode.detect(&e2).is_none());
        assert_eq!(slugify("My Project.v2"), "my-project-v2");
    }

    /// Уже есть только `opencode.jsonc` — выключение в нём (не новый `opencode.json` рядом).
    #[test]
    fn jsonc_file_chosen() {
        let d = tmp("opencode-jsonc");
        let e = env(&d, &[]);
        let file = |e: &Env| match OpenCode.disable(e) {
            Disable::Set(s) => s.file,
            other => panic!("{other:?}"),
        };
        assert_eq!(file(&e), "opencode.json");
        std::fs::write(e.root.join("opencode.jsonc"), "{}").unwrap();
        assert_eq!(file(&e), "opencode.jsonc");
    }
}
