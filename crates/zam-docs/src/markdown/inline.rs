//! Строчная разметка Markdown: прогоны текста с выделением (жирный, курсив, зачёркнутый, код),
//! ссылки, переносы строк; экранирование; таблицы.
//!
//! [`Inline`] копит прогоны абзаца как есть, а при выводе ([`Inline::render`]) схлопывает
//! пробельные символы, ставит маркеры выделения стеком (вложенность корректна: `**a *b***`),
//! пробелы — снаружи маркеров (`** a**` не выделение в CommonMark), экранирует символы разметки
//! и начало строки (`#`, `>`, `-`, `1.` …). Ссылки — только `http(s)`, `mailto`, `ftp`: прочие
//! (`javascript:`, относительные, якоря) становятся текстом.

use std::fmt::Write as _;

/// Выделение прогона.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Fmt {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

impl Mark {
    fn token(self) -> &'static str {
        match self {
            Mark::Bold => "**",
            Mark::Italic => "*",
            Mark::Strike => "~~",
        }
    }
}

fn marks(f: Fmt) -> Vec<Mark> {
    let mut v = Vec::new();
    if f.bold {
        v.push(Mark::Bold);
    }
    if f.italic {
        v.push(Mark::Italic);
    }
    if f.strike {
        v.push(Mark::Strike);
    }
    v
}

#[derive(Debug, Clone)]
enum Run {
    Text {
        s: String,
        f: Fmt,
        link: Option<usize>,
    },
    Break,
}

/// Прогоны одного абзаца (ячейки, пункта списка).
#[derive(Debug, Default, Clone)]
pub(crate) struct Inline {
    runs: Vec<Run>,
    links: Vec<String>,
    link: Option<usize>,
}

impl Inline {
    /// Текст прогона с выделением `f` (соседние прогоны с тем же выделением склеиваются).
    pub fn text(&mut self, s: &str, f: Fmt) {
        if s.is_empty() {
            return;
        }
        if let Some(Run::Text {
            s: prev,
            f: pf,
            link,
        }) = self.runs.last_mut()
            && *pf == f
            && *link == self.link
        {
            prev.push_str(s);
            return;
        }
        self.runs.push(Run::Text {
            s: s.to_string(),
            f,
            link: self.link,
        });
    }

    /// Перенос строки внутри абзаца.
    pub fn brk(&mut self) {
        self.runs.push(Run::Break);
    }

    /// Начало ссылки на `href`; `false` — адрес не годится (текст пойдёт без ссылки).
    pub fn link_start(&mut self, href: &str) -> bool {
        match clean_url(href) {
            Some(u) => {
                self.links.push(u);
                self.link = Some(self.links.len() - 1);
                true
            }
            None => false,
        }
    }

    pub fn link_end(&mut self) {
        self.link = None;
    }

    /// Нет видимого текста.
    pub fn is_blank(&self) -> bool {
        self.runs.iter().all(|r| match r {
            Run::Text { s, .. } => s.trim().is_empty(),
            Run::Break => true,
        })
    }

    pub fn clear(&mut self) {
        self.runs.clear();
        self.links.clear();
        self.link = None;
    }

    /// Простой текст без разметки: переносы — пробел, пробелы схлопнуты.
    pub fn plain(&self) -> String {
        let mut s = String::new();
        for r in &self.runs {
            match r {
                Run::Text { s: t, .. } => s.push_str(t),
                Run::Break => s.push(' '),
            }
        }
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Markdown абзаца: строки через `\` + перевод строки (жёсткий перенос).
    pub fn render(&self) -> String {
        let lines = self.collapse();
        let mut out = String::new();
        for line in lines {
            let l = self.render_line(&line);
            if l.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str("\\\n");
            }
            out.push_str(&l);
        }
        out
    }

    /// Markdown одной строкой для ячейки таблицы: переносы — пробел, `|` экранируется.
    pub fn render_cell(&self) -> String {
        escape_pipes(&self.render().replace("\\\n", " "))
    }

    /// Строки абзаца: прогоны со схлопнутыми пробелами (у прогона — не больше одного ведущего
    /// пробела, хвостовых нет; пробел между прогонами достаётся следующему).
    fn collapse(&self) -> Vec<Vec<(String, Fmt, Option<usize>)>> {
        let mut lines: Vec<Vec<(String, Fmt, Option<usize>)>> = vec![Vec::new()];
        let mut space = false;
        let mut start = true;
        for r in &self.runs {
            match r {
                Run::Break => {
                    lines.push(Vec::new());
                    space = false;
                    start = true;
                }
                Run::Text { s, f, link } => {
                    let mut buf = String::new();
                    for ch in s.chars() {
                        if ch.is_whitespace() || ch == '\u{200B}' {
                            if !start {
                                space = true;
                            }
                            continue;
                        }
                        if space && (!buf.is_empty() || !start) {
                            buf.push(' ');
                        }
                        space = false;
                        start = false;
                        buf.push(ch);
                    }
                    if !buf.is_empty() {
                        lines
                            .last_mut()
                            .expect("строка есть")
                            .push((buf, *f, *link));
                    }
                }
            }
        }
        lines
    }

    /// Строка абзаца: маркеры выделения стеком, пробел прогона — снаружи маркеров (после
    /// закрывающих, до открывающих), ссылка — `[текст](адрес)` с выделением внутри.
    fn render_line(&self, runs: &[(String, Fmt, Option<usize>)]) -> String {
        let mut out = String::new();
        let mut link_text = String::new();
        let mut cur_link: Option<usize> = None;
        let mut stack: Vec<Mark> = Vec::new();
        for (text, f, link) in runs {
            let (lead, core) = match text.strip_prefix(' ') {
                Some(c) => (" ", c),
                None => ("", text.as_str()),
            };
            let mut lead_done = false;
            if *link != cur_link {
                let old = if cur_link.is_some() {
                    &mut link_text
                } else {
                    &mut out
                };
                close_all(&mut stack, old);
                self.finish_link(&mut out, &mut link_text, cur_link);
                // пробел между ссылкой и соседним текстом — вне обоих
                out.push_str(lead);
                lead_done = true;
                cur_link = *link;
            }
            let in_link = cur_link.is_some();
            let line_start = out.is_empty() && !in_link;
            let target = if in_link { &mut link_text } else { &mut out };
            let want = marks(*f);
            // закрыть всё выше первого лишнего маркера
            if let Some(i) = stack.iter().position(|m| !want.contains(m)) {
                while stack.len() > i {
                    target.push_str(stack.pop().expect("есть").token());
                }
            }
            if !lead_done {
                target.push_str(lead);
            }
            for m in want {
                if !stack.contains(&m) {
                    target.push_str(m.token());
                    stack.push(m);
                }
            }
            if f.code {
                push_code(target, core);
            } else {
                escape_into(target, core, line_start && stack.is_empty());
            }
        }
        let target = if cur_link.is_some() {
            &mut link_text
        } else {
            &mut out
        };
        close_all(&mut stack, target);
        self.finish_link(&mut out, &mut link_text, cur_link);
        out
    }

    /// Закрывает ссылку `link`: `[текст](адрес)`, пустой текст — без ссылки.
    fn finish_link(&self, out: &mut String, text: &mut String, link: Option<usize>) {
        if let Some(l) = link {
            if text.trim().is_empty() {
                out.push_str(text);
            } else {
                let _ = write!(out, "[{text}]({})", self.links[l]);
            }
            text.clear();
        }
    }
}

fn close_all(stack: &mut Vec<Mark>, out: &mut String) {
    while let Some(m) = stack.pop() {
        out.push_str(m.token());
    }
}

/// Строчный код: обратные кавычки длиннее самой длинной серии внутри, пробел у краёв, если
/// текст начинается или кончается кавычкой.
fn push_code(out: &mut String, s: &str) {
    let longest = longest_run(s, '`');
    let fence = "`".repeat(longest + 1);
    out.push_str(&fence);
    let pad = s.starts_with('`') || s.ends_with('`');
    if pad {
        out.push(' ');
    }
    out.push_str(s);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

/// Длина самой длинной серии символа `c`.
pub(crate) fn longest_run(s: &str, c: char) -> usize {
    let (mut best, mut cur) = (0, 0);
    for ch in s.chars() {
        if ch == c {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

/// Блок кода: ограда из обратных кавычек длиннее любой серии внутри (не короче трёх).
pub(crate) fn code_block(lang: &str, text: &str) -> String {
    let fence = "`".repeat(longest_run(text, '`').max(2) + 1);
    let lang: String = lang
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '_' | '.'))
        .take(32)
        .collect();
    let body = text.trim_end_matches(['\n', '\r']);
    format!("{fence}{lang}\n{body}\n{fence}")
}

/// Экранирует символы разметки строки `s` в `out`; `line_start` — `s` начинает строку
/// (экранируются и маркеры блоков: `#`, `>`, `-`, `+`, `=`, `1.`).
pub(crate) fn escape_into(out: &mut String, s: &str, line_start: bool) {
    let chars: Vec<char> = s.chars().collect();
    let prev_out = out.chars().last();
    for (i, &c) in chars.iter().enumerate() {
        let prev = if i == 0 { prev_out } else { Some(chars[i - 1]) };
        let next = chars.get(i + 1).copied();
        let at_start = line_start && i == 0;
        let esc = match c {
            '\\' | '`' | '*' | '[' | ']' | '~' => true,
            '<' => next.is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?')),
            '&' => entity_like(&chars[i + 1..]),
            '_' => {
                !prev.is_some_and(char::is_alphanumeric) || !next.is_some_and(char::is_alphanumeric)
            }
            '#' | '>' | '-' | '+' | '=' | '|' if at_start => true,
            _ => false,
        };
        if at_start && c.is_ascii_digit() {
            // `2025. год` или `1) пункт` в начале строки — нумерованный список
            let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
            if digits <= 9 && matches!(chars.get(digits), Some('.' | ')')) {
                out.extend(&chars[..digits]);
                out.push('\\');
                escape_into(out, &s[digits..], false);
                return;
            }
        }
        if esc {
            out.push('\\');
        }
        out.push(c);
    }
}

/// После `&` — ссылка на сущность HTML (`amp;`, `#160;`, `#x41;`): `&` надо экранировать.
fn entity_like(rest: &[char]) -> bool {
    let body: Vec<char> = rest.iter().take(33).copied().collect();
    let Some(end) = body.iter().position(|&c| c == ';') else {
        return false;
    };
    let name = &body[..end];
    let name = name.strip_prefix(&['#']).unwrap_or(name);
    !name.is_empty() && name.iter().all(char::is_ascii_alphanumeric)
}

/// Экранированный простой текст; переводы строк — жёсткие переносы (`\` + перевод строки), у
/// каждой строки экранируется начало; пустые строки отбрасываются.
pub(crate) fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for line in s.split('\n') {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\\\n");
        }
        let mut l = String::new();
        escape_into(&mut l, &line, true);
        out.push_str(&l);
    }
    out
}

/// Текст заголовка: экранирование и `#` везде (закрывающая последовательность `… #`).
pub(crate) fn escape_heading(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    escape_into(&mut out, s, false);
    out.replace('#', "\\#")
}

/// Текст ссылки `[…]`.
pub(crate) fn escape_link_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    escape_into(&mut out, s, false);
    out
}

/// Ячейка таблицы из простого текста: экранирование, переводы строк — пробел, `|` — `\|`.
pub(crate) fn escape_cell(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(flat.len() + 4);
    escape_into(&mut out, &flat, false);
    escape_pipes(&out)
}

/// `|` → `\|` (в том числе внутри кода — так требует GFM для ячеек).
fn escape_pipes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_bs = false;
    for c in s.chars() {
        if c == '|' && !prev_bs {
            out.push('\\');
        }
        prev_bs = c == '\\' && !prev_bs;
        out.push(c);
    }
    out
}

/// Снимает экранирование ASCII-пунктуации (`\#` → `#`).
pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\'
            && let Some(&n) = it.peek()
            && n.is_ascii_punctuation()
        {
            out.push(n);
            it.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Адрес ссылки: `http(s)`, `mailto`, `ftp` без управляющих символов; пробелы, скобки и
/// угловые скобки — %-кодом. Прочее — `None`.
pub(crate) fn clean_url(href: &str) -> Option<String> {
    let h = href.trim();
    let low = h.to_ascii_lowercase();
    if !["http://", "https://", "mailto:", "ftp://"]
        .iter()
        .any(|p| low.starts_with(p))
        || h.len() > 2048
    {
        return None;
    }
    let mut out = String::with_capacity(h.len());
    for c in h.chars() {
        match c {
            c if c.is_control() => {}
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            c => out.push(c),
        }
    }
    Some(out)
}

/// Таблица Markdown из строк ячеек (ячейки — уже Markdown одной строкой): первая строка —
/// шапка, строки дополняются пустыми ячейками до ширины таблицы; пустая таблица — пустая строка.
pub(crate) fn table(rows: &[Vec<String>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (k, row) in rows.iter().enumerate() {
        if k > 0 {
            out.push('\n');
        }
        out.push('|');
        for c in 0..width {
            out.push(' ');
            out.push_str(row.get(c).map_or("", String::as_str));
            out.push_str(" |");
        }
        if k == 0 {
            out.push_str("\n|");
            for _ in 0..width {
                out.push_str(" --- |");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b() -> Fmt {
        Fmt {
            bold: true,
            ..Fmt::default()
        }
    }

    fn i() -> Fmt {
        Fmt {
            italic: true,
            ..Fmt::default()
        }
    }

    #[test]
    fn formatting_nests_and_keeps_spaces_outside() {
        let mut p = Inline::default();
        p.text("Обычный ", Fmt::default());
        p.text(" жирный ", b());
        p.text(
            "и курсив",
            Fmt {
                italic: true,
                bold: true,
                ..Fmt::default()
            },
        );
        p.text(" конец", Fmt::default());
        assert_eq!(p.render(), "Обычный **жирный *и курсив*** конец");
    }

    #[test]
    fn links_and_breaks() {
        let mut p = Inline::default();
        p.text("см. ", Fmt::default());
        assert!(p.link_start("https://example.org/a b"));
        p.text("сайт", i());
        p.link_end();
        p.brk();
        p.text("# не заголовок", Fmt::default());
        assert!(!p.link_start("javascript:alert(1)"));
        assert_eq!(
            p.render(),
            "см. [*сайт*](https://example.org/a%20b)\\\n\\# не заголовок"
        );
    }

    #[test]
    fn escaping_rules() {
        let mut s = String::new();
        escape_into(&mut s, "snake_case *звезда* [x] <b> a&b &amp; _x_", false);
        assert_eq!(
            s,
            "snake_case \\*звезда\\* \\[x\\] \\<b> a&b \\&amp; \\_x\\_"
        );
        assert_eq!(
            escape_text("2025. год\n- пункт\n\n+1"),
            "2025\\. год\\\n\\- пункт\\\n\\+1"
        );
        assert_eq!(escape_heading("C# и #1"), "C\\# и \\#1");
        assert_eq!(unescape("C\\# \\*a\\*"), "C# *a*");
        assert_eq!(escape_cell("a|b\nc"), "a\\|b c");
    }

    #[test]
    fn code_and_tables() {
        let mut p = Inline::default();
        p.text(
            "x `y` z",
            Fmt {
                code: true,
                ..Fmt::default()
            },
        );
        assert_eq!(p.render(), "``x `y` z``");
        assert_eq!(
            code_block("rust", "fn a() {}\n```"),
            "````rust\nfn a() {}\n```\n````"
        );
        let t = table(&[vec!["a".into(), "b".into()], vec!["1".into()]]);
        assert_eq!(t, "| a | b |\n| --- | --- |\n| 1 |  |");
    }
}
