//! Чтение файлов памяти агентов (M8.7 §7.1): md-файлы каталога, текст с пределом размера,
//! записи двух видов — с обязательным frontmatter (Claude Code, Qwen Code) и свободного формата
//! (Gemini CLI, OpenCode). Файл не того формата — пропуск с причиной, ошибка чтения — ошибка
//! переноса (выключать память тогда нельзя).
use std::path::{Path, PathBuf};

use super::frontmatter;
use super::{Item, Read, Skipped};

/// Предел файла памяти, байт: больше — пропуск (записи агентов — короткие заметки).
pub const FILE_MAX: u64 = 1024 * 1024;
/// Предел описания из первой строки, символов.
const LINE_MAX: usize = 200;

/// md-файлы каталога `dir` по пути (без учёта регистра расширения): `deep` — с подкаталогами
/// (кроме скрытых, `.git` в том числе); `skip` — имена файлов-не-записей (индекс `MEMORY.md`).
/// Каталог не читается — ошибка.
pub fn md_files(dir: &Path, deep: bool, skip: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if deep && !name.starts_with('.') {
                    stack.push(p);
                }
                continue;
            }
            let md = Path::new(&name)
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("md"));
            if md && !skip.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Подкаталог `name` каталога `parent`: точное имя, иначе — без учёта регистра ASCII (буква
/// диска в имени проекта бывает в любом регистре); нет — `None`.
pub fn find_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    let exact = parent.join(name);
    if exact.is_dir() {
        return Some(exact);
    }
    std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .find(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
                && e.file_type().is_ok_and(|t| t.is_dir())
        })
        .map(|e| e.path())
}

/// Текст файла памяти.
pub enum Text {
    Ok(String),
    /// Не запись: причина пропуска.
    Skip(String),
    /// Ошибка чтения.
    Fail(String),
}

pub fn read_text(p: &Path) -> Text {
    match std::fs::metadata(p) {
        Ok(m) if m.len() > FILE_MAX => {
            return Text::Skip(format!("файл больше {} КиБ", FILE_MAX / 1024));
        }
        Ok(_) => {}
        Err(e) => return Text::Fail(format!("{}: {e}", p.display())),
    }
    match std::fs::read(p) {
        Ok(b) => match String::from_utf8(b) {
            Ok(t) => Text::Ok(t),
            Err(_) => Text::Skip("не UTF-8".into()),
        },
        Err(e) => Text::Fail(format!("{}: {e}", p.display())),
    }
}

/// Записи файлов `files`: `parse` даёт записи файла или причину пропуска.
pub fn collect(
    files: &[PathBuf],
    mut parse: impl FnMut(&Path, &str) -> Result<Vec<Item>, String>,
) -> Read {
    let mut r = Read::default();
    for p in files {
        match read_text(p) {
            Text::Ok(t) => match parse(p, &t) {
                Ok(items) => r.items.extend(items),
                Err(reason) => r.skipped.push(Skipped {
                    source: p.clone(),
                    reason,
                }),
            },
            Text::Skip(reason) => r.skipped.push(Skipped {
                source: p.clone(),
                reason,
            }),
            Text::Fail(e) => r.errors.push(e),
        }
    }
    r
}

/// Описание из текста: первая непустая строка без разметки заголовка, списка и цитаты, до
/// [`LINE_MAX`] символов.
pub fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['#', '>', '-', '*', '+'])
                .trim()
        })
        .find(|l| !l.is_empty())
        .map(|l| cut(l, LINE_MAX))
}

/// Строка до `max` символов (с «…» при обрезке).
pub fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Имя файла без расширения.
pub fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Тип записи из frontmatter: `type`, иначе `metadata.type`.
fn fm_type(d: &frontmatter::Doc) -> Option<String> {
    d.get("type")
        .or_else(|| d.get("metadata.type"))
        .map(|t| t.trim().to_ascii_lowercase())
}

/// Запись файла с обязательным frontmatter (Claude Code, Qwen Code): нет frontmatter или в нём
/// нет ни `name`, ни `description` — пропуск с причиной. `kind_hint` — тип, если в frontmatter
/// его нет (у Qwen Code — по каталогу или имени файла).
pub fn fm_item(p: &Path, text: &str, kind_hint: Option<&str>) -> Result<Item, String> {
    let d = frontmatter::parse(text).ok_or("нет frontmatter (--- name, description, type ---)")?;
    let name = d.get("name").map(str::trim).map(str::to_string);
    let description = d.get("description").map(|s| s.trim().to_string());
    if name.is_none() && description.is_none() {
        return Err("в frontmatter нет name и description".into());
    }
    if d.body.trim().is_empty() && description.is_none() {
        return Err("пустая запись".into());
    }
    Ok(Item {
        name: name.unwrap_or_else(|| stem(p)),
        description,
        kind: fm_type(&d).or_else(|| kind_hint.map(str::to_string)),
        body: d.body.trim().to_string(),
        source: p.to_path_buf(),
        raw: text.to_string(),
    })
}

/// Запись файла свободного формата (Gemini CLI, OpenCode): frontmatter, если есть, даёт имя,
/// описание и тип; иначе имя — имя файла, описание — первая строка. Пустой файл — пропуск.
pub fn free_item(p: &Path, text: &str) -> Result<Item, String> {
    let (fields, body) = match frontmatter::parse(text) {
        Some(d) => {
            let f = (
                d.get("name").map(str::to_string),
                d.get("description").map(str::to_string),
                fm_type(&d),
            );
            (f, d.body)
        }
        None => (
            (None, None, None),
            text.strip_prefix('\u{feff}').unwrap_or(text).to_string(),
        ),
    };
    let body = body.trim().to_string();
    if body.is_empty() {
        return Err("пустой файл".into());
    }
    let (name, description, kind) = fields;
    Ok(Item {
        name: name.unwrap_or_else(|| stem(p)),
        description: description.or_else(|| first_line(&body)),
        kind,
        body,
        source: p.to_path_buf(),
        raw: text.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_listing_and_dir_lookup() {
        let d = super::super::tests::tmp("files");
        std::fs::create_dir_all(d.join("m/sub")).unwrap();
        std::fs::create_dir_all(d.join("m/.git")).unwrap();
        for f in [
            "m/a.md",
            "m/MEMORY.md",
            "m/b.MD",
            "m/c.txt",
            "m/sub/d.md",
            "m/.git/e.md",
        ] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let names = |v: Vec<PathBuf>| -> Vec<String> {
            v.iter()
                .map(|p| {
                    p.strip_prefix(d.join("m"))
                        .unwrap()
                        .display()
                        .to_string()
                        .replace('\\', "/")
                })
                .collect()
        };
        assert_eq!(
            names(md_files(&d.join("m"), false, &["MEMORY.md"]).unwrap()),
            vec!["a.md", "b.MD"]
        );
        assert_eq!(
            names(md_files(&d.join("m"), true, &["memory.md"]).unwrap()),
            vec!["a.md", "b.MD", "sub/d.md"]
        );
        assert!(md_files(&d.join("нет"), false, &[]).is_err());
        // имя в другом регистре: на Windows — точный путь, иначе — найденный каталог
        let found = find_dir(&d, "M").unwrap();
        assert!(found.is_dir() && found.file_name().unwrap().eq_ignore_ascii_case("m"));
        assert_eq!(find_dir(&d, "нет"), None);
    }

    #[test]
    fn items_and_reasons() {
        let p = Path::new("x/feedback_a.md");
        let i = fm_item(
            p,
            "---\nname: a\ndescription: Описание\ntype: Feedback\n---\nтело\n",
            None,
        )
        .unwrap();
        assert_eq!(
            (
                i.name.as_str(),
                i.description.as_deref(),
                i.kind.as_deref(),
                i.body.as_str()
            ),
            ("a", Some("Описание"), Some("feedback"), "тело")
        );
        assert!(
            fm_item(p, "просто текст", None)
                .unwrap_err()
                .contains("frontmatter")
        );
        assert!(
            fm_item(p, "---\nx: 1\n---\nтело", None)
                .unwrap_err()
                .contains("name")
        );
        let h = fm_item(p, "---\nname: b\n---\nтело", Some("project")).unwrap();
        assert_eq!(h.kind.as_deref(), Some("project"));
        let f = free_item(Path::new("y/notes.md"), "\n# Заголовок\n\n- факт\n").unwrap();
        assert_eq!(
            (f.name.as_str(), f.description.as_deref(), f.kind),
            ("notes", Some("Заголовок"), None)
        );
        assert_eq!(free_item(p, "  \n").unwrap_err(), "пустой файл");
        assert_eq!(cut("абвгд", 3), "аб…");
    }
}
