//! Сборщик Markdown заметки: блоки через пустую строку, пункты списка подряд, предел объёма.
//!
//! Блок, который не помещается в предел [`Md::cap`], режется по последнему переводу строки в
//! остатке (строки таблицы, блока кода); однострочный абзац не режется посреди фразы — он
//! отбрасывается, если что-то уже записано (иначе режется по слову). Сборка останавливается
//! ([`Md::full`]): разборщики проверяют это и прекращают разбор.

use super::inline::escape_heading;

pub(crate) struct Md {
    out: String,
    cap: usize,
    full: bool,
    /// Последний блок — пункт списка: следующий пункт пишется без пустой строки.
    list: bool,
    /// Глубина цитаты (`> `) для следующих блоков.
    quote: usize,
}

/// Отступ уровня вложенного списка, пробелов: не меньше ширины маркера родителя (`- `, `1. `,
/// `10. `) и меньше её + 4 (иначе блок кода).
const LIST_INDENT: usize = 4;

impl Md {
    pub fn new(cap: usize) -> Self {
        Md {
            out: String::new(),
            cap,
            full: false,
            list: false,
            quote: 0,
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Предел исчерпан: дальше ничего не пишется.
    pub fn full(&self) -> bool {
        self.full
    }

    /// Глубина цитаты для следующих блоков (`<blockquote>`).
    pub fn set_quote(&mut self, depth: usize) {
        self.quote = depth;
    }

    /// Блок (абзац, таблица, блок кода — уже Markdown); пустой пропускается.
    pub fn block(&mut self, text: &str) {
        let t = text.trim_matches('\n').trim_end();
        if t.trim().is_empty() {
            return;
        }
        let t = self.quoted(t);
        self.push("\n\n", &t);
        self.list = false;
    }

    /// Заголовок уровня `level` (1–6) из простого текста (экранируется).
    pub fn heading(&mut self, level: u8, text: &str) {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return;
        }
        let level = usize::from(level.clamp(1, 6));
        let line = format!("{} {}", "#".repeat(level), escape_heading(&text));
        self.block(&line);
    }

    /// Пункт списка глубины `depth` (с 0); `text` — Markdown строки пункта (переносы строк
    /// `\`+перевод строки — продолжение пункта с отступом).
    pub fn item(&mut self, depth: usize, ordered: bool, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        let depth = depth.min(8);
        let marker = if ordered { "1. " } else { "- " };
        let pad = " ".repeat(depth * LIST_INDENT);
        let cont = " ".repeat(depth * LIST_INDENT + marker.len());
        let mut line = String::with_capacity(t.len() + pad.len() + 4);
        for (k, l) in t.split('\n').enumerate() {
            if k == 0 {
                line.push_str(&pad);
                line.push_str(marker);
            } else {
                line.push('\n');
                line.push_str(&cont);
            }
            line.push_str(l.trim_start());
        }
        let line = self.quoted(&line);
        let sep = if self.list { "\n" } else { "\n\n" };
        self.push(sep, &line);
        self.list = true;
    }

    /// Список кончился: следующий пункт — новый список (через пустую строку).
    pub fn end_list(&mut self) {
        self.list = false;
    }

    /// Строки с префиксом цитаты текущей глубины.
    fn quoted(&self, t: &str) -> String {
        if self.quote == 0 {
            return t.to_string();
        }
        let prefix = "> ".repeat(self.quote);
        let bare = prefix.trim_end();
        t.split('\n')
            .map(|l| {
                if l.is_empty() {
                    bare.to_string()
                } else {
                    format!("{prefix}{l}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn push(&mut self, sep: &str, s: &str) {
        if self.full {
            return;
        }
        let sep = if self.out.is_empty() { "" } else { sep };
        if self.out.len() + sep.len() + s.len() <= self.cap {
            self.out.push_str(sep);
            self.out.push_str(s);
            return;
        }
        self.full = true;
        let room = self.cap.saturating_sub(self.out.len() + sep.len());
        if room == 0 {
            return;
        }
        let mut cut = room.min(s.len());
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        let head = &s[..cut];
        // по строке, если она есть в остатке; однострочный блок — по слову, только если записать
        // больше нечего
        let cut = match head.rfind('\n').filter(|&i| i > 0) {
            Some(i) => i,
            None if self.out.is_empty() => head.rfind(' ').filter(|&i| i > 0).unwrap_or(cut),
            None => return,
        };
        let piece = s[..cut].trim_end();
        if !piece.trim().is_empty() {
            self.out.push_str(sep);
            self.out.push_str(piece);
        }
    }

    /// Текст и признак обрезки.
    pub fn finish(self) -> (String, bool) {
        let mut out = self.out;
        out.push('\n');
        (out, self.full)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_items_and_quotes() {
        let mut md = Md::new(1000);
        md.heading(2, "Заголовок #1");
        md.block("абзац");
        md.item(0, false, "a");
        md.item(1, true, "b\\\nпродолжение");
        md.block("после");
        md.set_quote(1);
        md.block("цитата\nвторая");
        let (s, cut) = md.finish();
        assert!(!cut);
        assert_eq!(
            s,
            "## Заголовок \\#1\n\nабзац\n\n- a\n    1. b\\\n       продолжение\n\nпосле\n\n\
             > цитата\n> вторая\n"
        );
    }

    #[test]
    fn cap_cuts_at_line_and_stops() {
        let mut md = Md::new(20);
        md.block("первый");
        md.block("строка один\nстрока два");
        md.block("не войдёт");
        assert!(md.full());
        let (s, cut) = md.finish();
        assert!(cut);
        assert!(s.len() <= 21, "{s:?}");
        assert!(s.starts_with("первый"));
        assert!(!s.contains("не войдёт"));
    }
}
