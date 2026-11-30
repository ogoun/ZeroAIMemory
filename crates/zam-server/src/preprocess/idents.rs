//! Точные идентификаторы запроса для затравки без модели (M8.4 §4 п. 1): id записей и узлов
//! (`n:/i:/k:/c:/q:/t:/w:<id>`), пути файлов, `Тип::метод`, коды ошибок, слова в обратных
//! кавычках. Каждого вида — не больше [`PER_KIND_MAX`], без повторов, в порядке появления.

use zam_core::Id;

/// Идентификаторов одного вида — не больше.
pub const PER_KIND_MAX: usize = 6;
/// Слово в обратных кавычках длиннее — не идентификатор.
const QUOTED_MAX_CHARS: usize = 80;
/// Буквы ссылок, которые читает затравка (§4 п. 1: `n:/i:/k:/c:/q:`; с ними — термины и идеи).
const ID_LETTERS: [&str; 7] = ["n", "i", "k", "c", "q", "t", "w"];

/// Идентификаторы запроса.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Idents {
    /// Ссылки `<буква>:<id>`.
    pub ids: Vec<String>,
    /// Пути файлов (`crates/a/src/b.rs`, `docs/x.md`, `b.rs`).
    pub paths: Vec<String>,
    /// `Тип::метод`, `a::b::c`.
    pub quals: Vec<String>,
    /// Коды ошибок (`E0502`, `ENOENT`, …).
    pub codes: Vec<String>,
    /// Слова в обратных кавычках (не пути и не `::`).
    pub quoted: Vec<String>,
}

impl Idents {
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
            && self.paths.is_empty()
            && self.quals.is_empty()
            && self.codes.is_empty()
            && self.quoted.is_empty()
    }

    /// Имена символов карты кода: `qual`, затем слова в обратных кавычках и идентификаторы текста
    /// ([`zam_code::focus_idents`]), без повторов.
    pub fn symbol_names(&self, prompt: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for w in self
            .quals
            .iter()
            .chain(&self.quoted)
            .cloned()
            .chain(zam_code::focus_idents(prompt))
        {
            if !out.contains(&w) && out.len() < PER_KIND_MAX * 2 {
                out.push(w);
            }
        }
        out
    }

    /// Запросы поиска по точным идентификаторам (пути, `qual`, коды, слова в кавычках) — не
    /// больше `max`.
    pub fn queries(&self, max: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for q in self
            .quals
            .iter()
            .chain(&self.paths)
            .chain(&self.codes)
            .chain(&self.quoted)
        {
            if out.len() >= max {
                break;
            }
            if !out.contains(q) {
                out.push(q.clone());
            }
        }
        out
    }
}

fn push(v: &mut Vec<String>, s: &str) {
    if !s.is_empty() && v.len() < PER_KIND_MAX && !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

/// Ссылка `<буква>:<id>` с корректным id.
fn as_ref_id(w: &str) -> Option<&str> {
    let (letter, id) = w.split_once(':')?;
    (ID_LETTERS.contains(&letter) && id.parse::<Id>().is_ok()).then_some(w)
}

/// Путь файла: есть `/` или `\` и буква, либо имя с расширением из 1–5 букв и цифр.
fn as_path(w: &str) -> bool {
    if w.contains("://") || w.contains("::") || w.starts_with('-') {
        return false;
    }
    let has_alpha = w.chars().any(char::is_alphabetic);
    if (w.contains('/') || w.contains('\\')) && has_alpha && w.chars().count() > 2 {
        return true;
    }
    match w.rsplit_once('.') {
        Some((name, ext)) => {
            !name.is_empty()
                && name.chars().any(char::is_alphabetic)
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
                && !name.chars().all(|c| c.is_ascii_digit() || c == '.')
                && !name.ends_with('.')
                && name.is_ascii()
        }
        None => false,
    }
}

/// Слово без обрамляющей пунктуации (точка в конце предложения, скобки, кавычки).
fn bare(w: &str) -> &str {
    w.trim_matches(|c: char| {
        matches!(
            c,
            '.' | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '"'
                | '\''
                | '«'
                | '»'
                | '`'
                | '“'
                | '”'
        )
    })
}

/// Идентификаторы запроса (см. модуль).
pub fn extract(prompt: &str) -> Idents {
    let mut out = Idents::default();
    // слова в обратных кавычках: `…`
    let mut rest = prompt;
    while let Some(a) = rest.find('`') {
        let after = &rest[a + 1..];
        let Some(b) = after.find('`') else {
            break;
        };
        let inner = after[..b].trim();
        if !inner.is_empty() && inner.chars().count() <= QUOTED_MAX_CHARS && !inner.contains('\n') {
            if inner.contains("::") {
                push(&mut out.quals, inner);
            } else if as_path(inner) {
                push(&mut out.paths, inner);
            } else if !inner.contains(' ') || inner.split_whitespace().count() <= 4 {
                push(&mut out.quoted, inner);
            }
        }
        rest = &after[b + 1..];
    }
    for raw in prompt.split(|c: char| c.is_whitespace() || c == '`') {
        // ссылка — до обрезки двоеточия
        let w = raw.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '«' | '»'));
        if let Some(r) = as_ref_id(w) {
            push(&mut out.ids, r);
            continue;
        }
        let w = bare(raw);
        if w.is_empty() {
            continue;
        }
        if w.contains("::") {
            let q = w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
            push(&mut out.quals, q);
        } else if as_path(w) {
            push(&mut out.paths, w);
        } else if zam_search::recall::is_error_code(&w.to_lowercase()) {
            push(&mut out.codes, w);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_kinds() {
        let id = Id::new();
        let p = format!(
            "Почему `UserWorks::to_json` падает в crates/zam-server/src/works/settings.rs \
             (см. i:{id} и n:bad) — ошибка E0502, файл `Cargo.toml`, флаг `--locked`. \
             Смотри http://x/y и 1.5 раза."
        );
        let x = extract(&p);
        assert_eq!(x.ids, vec![format!("i:{id}")]);
        assert_eq!(x.quals, vec!["UserWorks::to_json".to_string()]);
        assert!(
            x.paths
                .contains(&"crates/zam-server/src/works/settings.rs".to_string()),
            "{x:?}"
        );
        assert!(x.paths.contains(&"Cargo.toml".to_string()), "{x:?}");
        assert!(!x.paths.iter().any(|p| p.contains("http")), "{x:?}");
        assert!(!x.paths.iter().any(|p| p == "1.5"), "{x:?}");
        assert!(x.codes.contains(&"E0502".to_string()), "{x:?}");
        assert_eq!(x.quoted, vec!["--locked".to_string()]);
        assert!(
            x.symbol_names(&p)
                .contains(&"UserWorks::to_json".to_string())
        );
        assert!(!x.queries(3).is_empty() && x.queries(3).len() <= 3);
        assert!(extract("просто вопрос без имён").is_empty());
    }
}
