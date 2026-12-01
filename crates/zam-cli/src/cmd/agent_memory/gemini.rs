//! Gemini CLI (M8.7 §7.1): явная память (модель сама правит md) — всегда; Auto Memory —
//! выключена по умолчанию.
//!
//! - Приватная память проекта — `<дом>/.gemini/tmp/<slug>/memory/` (индекс `MEMORY.md` и заметки
//!   md); дом — `GEMINI_CLI_HOME`, иначе домашний каталог; `slug` — из реестра
//!   `<дом>/.gemini/projects.json` (`{"projects": {"<путь>": "<slug>"}}`, на Windows путь в
//!   нижнем регистре). Формат свободный: запись — файл, `MEMORY.md` тоже (у Gemini это сама
//!   память, а не только оглавление) **[решение исполнителя M8.7]**.
//! - Выключение — `.gemini/settings.json`: `experimental.autoMemory = false`. Запись модели в
//!   приватный `MEMORY.md` ключом не выключается — об этом строка вывода.
use std::path::PathBuf;

use super::files;
use super::{Adapter, Disable, Env, Format, Read, Setting, Store};

pub struct Gemini;

/// Каталог `.gemini` пользователя.
fn gemini_dir(env: &Env) -> PathBuf {
    env.dir_var("GEMINI_CLI_HOME", || env.home.clone())
        .join(".gemini")
}

/// `slug` проекта из реестра `projects.json`: ключ — путь одного из каталогов проекта.
fn project_slug(env: &Env, dir: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("projects.json")).ok()?;
    let v: serde_json::Value =
        serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()?;
    let map = v["projects"].as_object()?;
    env.project_dirs().iter().find_map(|p| {
        let key = crate::locate::path_key(p);
        map.iter()
            .find(|(k, _)| crate::locate::path_key(std::path::Path::new(k)) == key)
            .and_then(|(_, s)| s.as_str())
            .map(str::to_string)
    })
}

impl Adapter for Gemini {
    fn id(&self) -> &'static str {
        "gemini"
    }

    fn title(&self) -> &'static str {
        "Gemini CLI"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".gemini"]
    }

    fn detect(&self, env: &Env) -> Option<Store> {
        let g = gemini_dir(env);
        let slug = project_slug(env, &g)?;
        if slug.is_empty() || slug.contains(['/', '\\']) || slug.starts_with('.') {
            return None;
        }
        let dir = g.join("tmp").join(slug).join("memory");
        if !dir.is_dir() {
            return None;
        }
        let files = files::md_files(&dir, false, &[]).unwrap_or_default();
        Some(Store { dir, files })
    }

    fn read(&self, _env: &Env, store: &Store) -> Read {
        files::collect(&store.files, |p, t| Ok(vec![files::free_item(p, t)?]))
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Set(Setting {
            file: ".gemini/settings.json",
            format: Format::Json,
            keys: &[&["experimental", "autoMemory"]],
            personal: false,
            also: &[],
            note: Some(
                "запись модели в приватный MEMORY.md (~/.gemini/tmp/<проект>/memory) ключом не \
                 выключается — повторите zam agent-memory import, чтобы перенести новое",
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{env, tmp};
    use super::*;

    #[test]
    fn detect_by_registry() {
        let d = tmp("gemini");
        let e = env(&d, &[]);
        assert!(Gemini.detect(&e).is_none());
        let g = e.home.join(".gemini");
        std::fs::create_dir_all(g.join("tmp/proj-1/memory")).unwrap();
        let key = if cfg!(windows) {
            e.root.display().to_string().to_lowercase()
        } else {
            e.root.display().to_string()
        };
        std::fs::write(
            g.join("projects.json"),
            serde_json::json!({"projects": {key: "proj-1", "/other": "other"}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            g.join("tmp/proj-1/memory/MEMORY.md"),
            "# Заметки проекта\n\n- сборка через dev-env\n",
        )
        .unwrap();
        std::fs::write(g.join("tmp/proj-1/memory/inbox.patch"), "diff").unwrap();
        let s = Gemini.detect(&e).expect("память проекта");
        let r = Gemini.read(&e, &s);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].name, "MEMORY");
        assert_eq!(r.items[0].description.as_deref(), Some("Заметки проекта"));
        // GEMINI_CLI_HOME — другой дом
        let e2 = Env::new(
            e.root.clone(),
            e.home.clone(),
            vec![("GEMINI_CLI_HOME".into(), d.join("gh").display().to_string())],
        );
        assert!(Gemini.detect(&e2).is_none());
    }
}
