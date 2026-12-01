//! Frontmatter YAML файлов памяти агентов (M8.7 §7.1): подмножество, которое пишут Claude Code и
//! Qwen Code, — `ключ: значение` верхнего уровня, вложенные `ключ:` + `  под: значение`
//! (плоско: `metadata.type`), строки в кавычках, блоки `|` и `>`, продолжение строки с отступом.
//! Списки и прочее — сырой строкой. Полный разбор YAML не нужен: из файла берутся `name`,
//! `description`, `type`/`metadata.type` **[решение исполнителя M8.7]**.

/// Файл с frontmatter: поля (вложенные — через точку) и тело после закрывающей черты.
#[derive(Debug, Default, PartialEq)]
pub struct Doc {
    pub fields: Vec<(String, String)>,
    pub body: String,
}

impl Doc {
    /// Непустое значение поля.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.trim().is_empty())
    }
}

/// Разбор: файл начинается строкой `---` (после BOM) и где-то ниже есть закрывающая `---` или
/// `...`; иначе `None` (frontmatter нет).
pub fn parse(text: &str) -> Option<Doc> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut head: Vec<&str> = Vec::new();
    let mut closed = false;
    let mut consumed = text.split_inclusive('\n').next()?.len();
    for l in lines {
        consumed += l.len();
        let t = l.trim_end();
        if t == "---" || t == "..." {
            closed = true;
            break;
        }
        head.push(t);
    }
    if !closed {
        return None;
    }
    Some(Doc {
        fields: fields(&head),
        body: text[consumed..].to_string(),
    })
}

/// Отступ строки (пробелы и табуляции).
fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches([' ', '\t']).len()
}

/// `ключ: значение` (ключ без пробелов внутри кавычек не бывает у агентов); иначе `None`.
fn key_value(l: &str) -> Option<(&str, &str)> {
    let (k, v) = l.split_once(':')?;
    let k = k.trim();
    if k.is_empty() || k.starts_with('-') || k.starts_with('#') || k.contains(' ') {
        return None;
    }
    // `ключ:значение` без пробела — не пара YAML (например, адрес)
    if !v.is_empty() && !v.starts_with([' ', '\t']) {
        return None;
    }
    Some((k.trim_matches(['"', '\'']), v.trim()))
}

/// Поля заголовка: верхний уровень, вложенные — `родитель.ключ`.
fn fields(head: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < head.len() {
        let l = head[i];
        i += 1;
        if l.trim().is_empty() || l.trim_start().starts_with('#') || indent(l) > 0 {
            continue;
        }
        let Some((k, v)) = key_value(l) else {
            continue;
        };
        // строки с отступом под ключом: блок, вложенные пары или продолжение
        let start = i;
        while i < head.len() && (head[i].trim().is_empty() || indent(head[i]) > 0) {
            i += 1;
        }
        let nested = &head[start..i];
        out.extend(value(k, v, nested));
    }
    out
}

/// Значение ключа `k` с текстом `v` после двоеточия и строками с отступом `nested`.
fn value(k: &str, v: &str, nested: &[&str]) -> Vec<(String, String)> {
    let block = |fold: bool| {
        let lines: Vec<&str> = nested.iter().map(|l| l.trim()).collect();
        let text = if fold {
            lines
                .split(|l| l.is_empty())
                .map(|p| p.join(" "))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            lines.join("\n")
        };
        vec![(k.to_string(), text.trim().to_string())]
    };
    match v.trim_end_matches(['-', '+']) {
        "|" => return block(false),
        ">" => return block(true),
        _ => {}
    }
    if v.is_empty() {
        let pairs: Vec<(String, String)> = nested
            .iter()
            .filter_map(|l| key_value(l.trim()))
            .map(|(sk, sv)| (format!("{k}.{sk}"), scalar(sv)))
            .collect();
        if !pairs.is_empty() {
            return pairs;
        }
        return block(true);
    }
    // продолжение простой строки на следующих строках с отступом
    let mut s = scalar(v);
    for l in nested.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        s.push(' ');
        s.push_str(l);
    }
    vec![(k.to_string(), s)]
}

/// Строка YAML: кавычки снимаются (`''` и `\"`, `\\`, `\n` — как в YAML); комментарий `#`
/// после пробела у простой строки отрезается.
fn scalar(v: &str) -> String {
    let v = v.trim();
    if let Some(s) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        }
        return out;
    }
    if let Some(s) = v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return s.replace("''", "'");
    }
    match v.find(" #") {
        Some(i) => v[..i].trim_end().to_string(),
        None => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_memory_file() {
        let t = "---\nname: feedback_tests\ndescription: \"Интеграционные тесты — на настоящей базе\"\nmetadata:\n  type: feedback\n  modified: 2026-11-30T10:00:00Z\n---\n\nТело **записи**.\n";
        let d = parse(t).unwrap();
        assert_eq!(d.get("name"), Some("feedback_tests"));
        assert_eq!(
            d.get("description"),
            Some("Интеграционные тесты — на настоящей базе")
        );
        assert_eq!(d.get("metadata.type"), Some("feedback"));
        assert_eq!(d.get("metadata.modified"), Some("2026-11-30T10:00:00Z"));
        assert_eq!(d.body, "\nТело **записи**.\n");
    }

    #[test]
    fn scalars_blocks_and_continuation() {
        let t = "\u{feff}---\r\ntype: user # комментарий\r\nname: 'it''s'\r\ndescription: >\r\n  первая\r\n  вторая\r\nnote: |\r\n  a\r\n  b\r\nlong: начало\r\n  продолжение\r\ntags: [a, b]\r\nurl:http://x\r\n---\r\nтело";
        let d = parse(t).unwrap();
        assert_eq!(d.get("type"), Some("user"));
        assert_eq!(d.get("name"), Some("it's"));
        assert_eq!(d.get("description"), Some("первая вторая"));
        assert_eq!(d.get("note"), Some("a\nb"));
        assert_eq!(d.get("long"), Some("начало продолжение"));
        assert_eq!(d.get("tags"), Some("[a, b]"));
        assert_eq!(d.get("url"), None);
        assert_eq!(d.body, "тело");
    }

    #[test]
    fn no_frontmatter() {
        assert!(parse("# Заголовок\nтекст").is_none());
        assert!(parse("---\nname: x\nбез конца").is_none());
        assert!(parse("").is_none());
        let d = parse("---\n---\n").unwrap();
        assert!(d.fields.is_empty() && d.body.is_empty());
    }
}
