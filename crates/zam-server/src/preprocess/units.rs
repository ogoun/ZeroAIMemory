//! Разрезка текста фрагмента на пронумерованные единицы (M8.4 §4 п. 4): предложение, пункт
//! списка, строка таблицы, блок кода целиком; заголовки — не единицы, а путь (`A › B`) у единиц
//! под ними. Единица — **байтовый диапазон** текста ([`Unit::range`]): фрагмент длиннее предела
//! справки обрезается по концу единицы ([`super::brief`]) — дословное начало (проверка
//! строкой), а не середина предложения или блока кода. Строки пропусков фокуса чтения
//! (`[пропущено: …]`) и разделители таблиц единицами не бывают.

use std::ops::Range;

/// Вид единицы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Sentence,
    Item,
    Row,
    Code,
}

/// Смысловая роль раздела, нужная отбору ответа на запрос.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnitRole {
    Answer,
    Symptom,
    #[default]
    Other,
}

const ANSWER_LABELS: &[&str] = &[
    "как правильно",
    "как надо",
    "как делать",
    "как избежать",
    "решение",
    "исправление",
    "что делать",
    "обход",
    "правило",
    "вывод",
    "итог",
    "ответ",
    "рекомендация",
    "fix",
    "solution",
    "workaround",
    "resolution",
    "rule",
    "how to",
    "answer",
];
const SYMPTOM_LABELS: &[&str] = &[
    "симптом",
    "симптомы",
    "причина",
    "контекст",
    "проблема",
    "symptom",
    "cause",
    "context",
    "problem",
];

pub fn role(label: &str) -> UnitRole {
    let label = label.trim().to_lowercase().replace('ё', "е");
    if ANSWER_LABELS.iter().any(|prefix| label.starts_with(prefix)) {
        UnitRole::Answer
    } else if SYMPTOM_LABELS
        .iter()
        .any(|prefix| label.starts_with(prefix))
    {
        UnitRole::Symptom
    } else {
        UnitRole::Other
    }
}

fn short_label(label: &str) -> String {
    label
        .split(['.', ':', '('])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches('*')
        .trim()
        .to_string()
}

fn bold_label(t: &str) -> Option<String> {
    let rest = t.strip_prefix("**")?;
    let end = rest.find("**")?;
    let label = short_label(&rest[..end]);
    (!label.is_empty()).then_some(label)
}

/// Единица текста: номер (с 1), диапазон байт в тексте, вид, путь и метка раздела над ней.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub n: usize,
    pub range: Range<usize>,
    pub kind: UnitKind,
    pub path: String,
    pub label: String,
    pub role: UnitRole,
}

impl Unit {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.range.clone()]
    }

    pub fn is_label_only(&self, src: &str) -> bool {
        label_only(self.text(src), &self.label)
    }
}

pub fn label_only(text: &str, label: &str) -> bool {
    let plain = text
        .trim()
        .trim_matches(|c| matches!(c, '*' | '_' | '#' | ' ' | ':' | '.'));
    plain.is_empty() || plain == label.trim()
}

/// Сокращения, после точки которых предложение не кончается (сравнение без регистра).
const ABBREV: &[&str] = &[
    "т", "е", "д", "п", "г", "гг", "др", "см", "напр", "ср", "стр", "рис", "им", "св", "e.g",
    "i.e", "eg", "ie", "etc", "vs", "no", "mr", "dr", "fig", "cf",
];

/// Строки текста: `(начало, конец без перевода строки)`.
fn lines(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            let end = if i > start && text.as_bytes()[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            out.push((start, end));
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push((start, text.len()));
    }
    out
}

fn fence_marker(t: &str) -> Option<&'static str> {
    if t.starts_with("```") {
        Some("```")
    } else if t.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn heading(t: &str) -> Option<(usize, &str)> {
    let level = t.bytes().take_while(|b| *b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &t[level..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some((level, rest.trim().trim_end_matches('#').trim()))
}

/// Пункт списка: `- `, `* `, `+ `, `1. `, `1) `.
fn list_item(t: &str) -> bool {
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return true;
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && digits < 5 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") "))
}

fn table_row(t: &str) -> bool {
    t.starts_with('|')
}

fn table_separator(t: &str) -> bool {
    t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) && t.contains('-')
}

fn skip_marker(t: &str) -> bool {
    t.starts_with("[пропущено: ")
}

fn indent(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

/// Начало блока, прерывающего абзац.
fn block_start(t: &str) -> bool {
    t.is_empty()
        || fence_marker(t).is_some()
        || heading(t).is_some()
        || list_item(t)
        || table_row(t)
        || skip_marker(t)
}

/// Диапазон без пробельных символов по краям (пустой — `None`).
fn trimmed(text: &str, r: Range<usize>) -> Option<Range<usize>> {
    let s = &text[r.clone()];
    let lead = s.len() - s.trim_start().len();
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let start = r.start + lead;
    Some(start..start + t.len())
}

/// Слово перед позицией `i` (точкой) — для проверки сокращений.
fn word_before(s: &str, i: usize) -> &str {
    let head = &s[..i];
    let start = head
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '(' | '«' | '"' | '\''))
        .map_or(0, |(j, c)| j + c.len_utf8());
    &head[start..]
}

/// Байты внутри пар обратных кавычек на одной строке. Незакрытая кавычка не создаёт диапазон.
fn inline_code(s: &str) -> Vec<bool> {
    let mut protected = vec![false; s.len()];
    for line in s.split_inclusive('\n') {
        let base = line.as_ptr() as usize - s.as_ptr() as usize;
        let mut rest = line;
        let mut offset = 0;
        while let Some(open) = rest.find('`') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('`') else {
                break;
            };
            let start = base + offset + open;
            let end = start + 1 + close + 1;
            protected[start..end].fill(true);
            let used = open + 1 + close + 1;
            offset += used;
            rest = &rest[used..];
        }
    }
    protected
}

/// Границы предложений абзаца `range`: после `.`, `!`, `?`, `…` (и закрывающих кавычек и
/// скобок), за которыми пробел и заглавная буква, цифра или открывающая кавычка/скобка; точка
/// после сокращения или одной буквы — не граница. Внутри пар backticks границ нет.
fn sentences(text: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let s = &text[range.clone()];
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let code = inline_code(s);
    let mut start = 0usize;
    let mut k = 0usize;
    while k < chars.len() {
        let (i, c) = chars[k];
        if matches!(c, '.' | '!' | '?' | '…') && !code.get(i).copied().unwrap_or(false) {
            // закрывающие кавычки и скобки — часть предложения
            let mut e = k + 1;
            while e < chars.len() && matches!(chars[e].1, '"' | '»' | ')' | '\'' | '”' | '’') {
                e += 1;
            }
            let ws = e < chars.len() && chars[e].1.is_whitespace();
            let mut nx = e;
            while nx < chars.len() && chars[nx].1.is_whitespace() {
                nx += 1;
            }
            let next_ok = nx < chars.len() && {
                let n = chars[nx].1;
                n.is_uppercase()
                    || n.is_ascii_digit()
                    || matches!(n, '«' | '"' | '(' | '`' | '[' | '“' | '*' | '_')
            };
            let abbrev = c == '.' && {
                let w = word_before(s, i).trim_end_matches('.').to_lowercase();
                (w.chars().count() == 1 && w.chars().all(char::is_alphabetic))
                    || ABBREV.contains(&w.as_str())
            };
            if ws && next_ok && !abbrev {
                let end = if e < chars.len() { chars[e].0 } else { s.len() };
                if let Some(r) = trimmed(text, range.start + start..range.start + end) {
                    out.push(r);
                }
                start = chars.get(nx).map_or(s.len(), |x| x.0);
                k = nx;
                continue;
            }
        }
        k += 1;
    }
    if let Some(r) = trimmed(text, range.start + start..range.end) {
        out.push(r);
    }
}

/// Единицы текста `text` по порядку (см. модуль).
pub fn split(text: &str) -> Vec<Unit> {
    let ls = lines(text);
    let mut out: Vec<Unit> = Vec::new();
    let mut heads: Vec<(usize, String)> = Vec::new();
    let path = |heads: &[(usize, String)]| {
        heads
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(" › ")
    };
    let push = |out: &mut Vec<Unit>, r: Range<usize>, kind: UnitKind, p: &str| {
        let n = out.len() + 1;
        let label = short_label(p.rsplit(" › ").next().unwrap_or_default());
        out.push(Unit {
            n,
            range: r,
            kind,
            path: p.to_string(),
            role: role(&label),
            label,
        });
    };
    let mut i = 0;
    while i < ls.len() {
        let (s, e) = ls[i];
        let line = &text[s..e];
        let t = line.trim_start();
        if t.is_empty() || skip_marker(t) {
            i += 1;
            continue;
        }
        let p = path(&heads);
        if let Some(m) = fence_marker(t) {
            let mut j = i + 1;
            while j < ls.len() && !text[ls[j].0..ls[j].1].trim_start().starts_with(m) {
                j += 1;
            }
            let end = if j < ls.len() { ls[j].1 } else { text.len() };
            if let Some(r) = trimmed(text, s..end) {
                push(&mut out, r, UnitKind::Code, &p);
            }
            i = j + 1;
            continue;
        }
        if let Some((level, title)) = heading(t) {
            heads.retain(|(l, _)| *l < level);
            heads.push((level, title.to_string()));
            i += 1;
            continue;
        }
        if table_row(t) {
            if !table_separator(t)
                && let Some(r) = trimmed(text, s..e)
            {
                push(&mut out, r, UnitKind::Row, &p);
            }
            i += 1;
            continue;
        }
        if list_item(t) {
            let base = indent(line);
            let mut j = i + 1;
            while j < ls.len() {
                let l = &text[ls[j].0..ls[j].1];
                let lt = l.trim_start();
                if lt.is_empty() || indent(l) <= base || block_start(lt) {
                    break;
                }
                j += 1;
            }
            if let Some(r) = trimmed(text, s..ls[j - 1].1) {
                push(&mut out, r, UnitKind::Item, &p);
            }
            i = j;
            continue;
        }
        // абзац: до пустой строки или начала блока
        let mut j = i + 1;
        while j < ls.len() && !block_start(text[ls[j].0..ls[j].1].trim_start()) {
            j += 1;
        }
        let mut rs = Vec::new();
        sentences(text, s..ls[j - 1].1, &mut rs);
        let bold = bold_label(t);
        for r in rs {
            push(&mut out, r, UnitKind::Sentence, &p);
            if let Some(label) = &bold {
                let unit = out.last_mut().expect("только что добавлена единица");
                unit.label = label.clone();
                unit.role = role(label);
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str) -> Vec<(UnitKind, String, String)> {
        split(src)
            .into_iter()
            .map(|u| (u.kind, u.text(src).to_string(), u.path.clone()))
            .collect()
    }

    /// Предложения, пункты, строки таблиц, код целиком, путь заголовков; каждая единица —
    /// подстрока источника, номера подряд.
    #[test]
    fn split_kinds_and_paths() {
        let src = "# Сборка\n\nКоманда `cargo build` долгая. Её кэш — в target/. Т. е. диск растёт!\n\
                   \n## Шаги\n\n- первый шаг\n  продолжение пункта\n- второй шаг\n1. нумерованный\n\
                   \n| ключ | значение |\n|------|----------|\n| a | 1 |\n\n```rust\nfn main() {}\n\n\
                   let x = 1;\n```\n[пропущено: r3:10-20 (раздел) · ~40 t]\nХвост без точки";
        let u = texts(src);
        let kinds: Vec<UnitKind> = u.iter().map(|x| x.0).collect();
        use UnitKind::*;
        assert_eq!(
            kinds,
            vec![
                Sentence, Sentence, Sentence, Item, Item, Item, Row, Row, Code, Sentence
            ],
            "{u:#?}"
        );
        assert_eq!(u[0].1, "Команда `cargo build` долгая.");
        assert_eq!(u[1].1, "Её кэш — в target/.");
        assert_eq!(u[2].1, "Т. е. диск растёт!");
        assert_eq!(u[0].2, "Сборка");
        assert_eq!(u[3].1, "- первый шаг\n  продолжение пункта");
        assert_eq!(u[3].2, "Сборка › Шаги");
        assert_eq!(u[6].1, "| ключ | значение |");
        assert!(u[8].1.starts_with("```rust") && u[8].1.ends_with("```"));
        assert!(u[8].1.contains("let x = 1;"));
        assert_eq!(u[9].1, "Хвост без точки");
        for (i, unit) in split(src).iter().enumerate() {
            assert_eq!(unit.n, i + 1);
            assert!(src.contains(unit.text(src)));
        }
    }

    /// Сокращения и числа не режут предложение; перенос строки внутри предложения — часть
    /// единицы (дословно).
    #[test]
    fn sentence_edges() {
        let src =
            "Версия v0.0.23 и e.g. файл a.rs работают.\nСм. раздел 2. Второе\nпредложение тут.";
        let u = texts(src);
        assert_eq!(u.len(), 3, "{u:#?}");
        assert_eq!(u[0].1, "Версия v0.0.23 и e.g. файл a.rs работают.");
        assert_eq!(u[1].1, "См. раздел 2.");
        assert_eq!(u[2].1, "Второе\nпредложение тут.");
        assert!(split("").is_empty());
        assert!(split("\n\n  \n").is_empty());
    }

    #[test]
    fn paired_backticks_protect_sentence_edges() {
        let paired =
            split("Вызови `CAST(? AS INTEGER)` и `foo? Bar` здесь. Следующее предложение.");
        assert_eq!(paired.len(), 2, "{paired:#?}");
        assert!(
            paired[0]
                .text("Вызови `CAST(? AS INTEGER)` и `foo? Bar` здесь. Следующее предложение.")
                .contains("foo? Bar")
        );
        let plain = split("Вызови CAST(? AS INTEGER) здесь. Следующее предложение.");
        assert!(plain.len() >= 3, "{plain:#?}");
        let unclosed = split("Вызови `foo? Bar без закрытия. Следующее предложение.");
        assert_eq!(unclosed.len(), 3, "{unclosed:#?}");
    }

    #[test]
    fn label_only_answer() {
        let src = "**Что делать:**\n\n- откат мутации — `git checkout -- <файл>`;";
        let units = split(src);
        assert!(units[0].is_label_only(src));
        assert!(!units[1].is_label_only(src));
    }

    #[test]
    fn labels_and_roles() {
        let src = "# Контекст задачи\n\nВводная строка.\n\n## Решение (a61175e)\n\nПервая строка.\n\n**Как правильно.** Делай так.\n\n**Причина:** Было иначе.";
        let units = split(src);
        assert_eq!(units[0].label, "Контекст задачи");
        assert_eq!(units[0].role, UnitRole::Symptom);
        assert_eq!(units[1].label, "Решение");
        assert_eq!(units[1].role, UnitRole::Answer);
        assert_eq!(units[2].label, "Как правильно");
        assert_eq!(units[2].role, UnitRole::Answer);
        assert_eq!(units[3].label, "Причина");
        assert_eq!(units[3].role, UnitRole::Symptom);
        assert_eq!(role("Workaround для Windows"), UnitRole::Answer);
        assert_eq!(role("Проблема с сетью"), UnitRole::Symptom);
        assert_eq!(role("Прочее"), UnitRole::Other);
    }
}
