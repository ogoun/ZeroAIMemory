//! RTF → текст абзацами (форматирование не сохраняется — предупреждение).
//!
//! Свой разбор: группы `{}`, управляющие слова и символы, `\'hh` в кодировке шрифта
//! (`\fcharset` таблицы шрифтов) или документа (`\ansicpg`), `\uN` с пропуском `\ucN` замен.
//! Служебные назначения (таблицы шрифтов, цветов и стилей, картинки, объекты, колонтитулы,
//! сноски, инструкции полей, `{\*…}`) пропускаются; результат поля (`\fldrslt`) — текст.
//! Абзацы — `\par`, `\sect`, `\page`, строки таблицы — `\row` (ячейки через « | »), `\line` —
//! перенос строки. Заголовок — `{\info{\title …}}`. Глубина групп — не больше `max_xml_depth`
//! (глубже — пропуск), срок и объём — общие лимиты разбора.

use std::collections::HashMap;

use encoding_rs::Encoding;

use super::inline::escape_text;
use super::{Md, W_PLAIN, Warnings};
use crate::ctx::Ctx;

/// Назначение текста группы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dest {
    Text,
    /// Таблица шрифтов: `\fN` и `\fcharsetN` задают кодировки шрифтов.
    Fonts,
    /// `\info`: внутри — `\title`, прочее пропускается.
    Info,
    Title,
    Skip,
}

#[derive(Debug, Clone, Copy)]
struct Group {
    dest: Dest,
    font: Option<i32>,
    uc: usize,
}

/// Назначения, текст которых не выводится.
const SKIP_DEST: &[&str] = &[
    "colortbl",
    "stylesheet",
    "pict",
    "object",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "footnote",
    "annotation",
    "atnid",
    "atnauthor",
    "xe",
    "tc",
    "fldinst",
    "datafield",
    "themedata",
    "colorschememapping",
    "latentstyles",
    "datastore",
    "listtable",
    "listoverridetable",
    "revtbl",
    "rsidtbl",
    "generator",
    "filetbl",
    "protusertbl",
    "xmlnstbl",
    "nonshppict",
    "shpinst",
    "sp",
    "sn",
    "sv",
    "pntext",
    "pntxta",
    "pntxtb",
    "listtext",
    "bkmkstart",
    "bkmkend",
    "txe",
    "mmathPr",
    "fontemb",
    "objdata",
    "blipuid",
    "userprops",
    "docvar",
    "author",
    "operator",
    "company",
    "subject",
    "keywords",
    "comment",
    "doccomm",
    "creatim",
    "revtim",
    "printim",
    "buptim",
    "category",
    "manager",
    "hlinkbase",
];

/// Кодировка по `\fcharset` (Windows `CHARSET_*`).
fn charset_codepage(cs: i32) -> u16 {
    match cs {
        77 => 10000,
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        255 => 866,
        _ => 1252,
    }
}

struct Rtf<'m> {
    md: &'m mut Md,
    stack: Vec<Group>,
    cur: Group,
    /// Группы глубже предела: их скобки считаются, текст пропускается.
    overflow: usize,
    max_depth: usize,
    codepage: u16,
    fonts: HashMap<i32, u16>,
    font_def: Option<i32>,
    pending: Vec<u8>,
    skip_chars: usize,
    para: String,
    title: String,
    /// `\*` в начале группы: группа пропускается, если назначение неизвестно.
    star: bool,
}

impl Rtf<'_> {
    fn encoding(&self) -> &'static Encoding {
        let cp = self
            .cur
            .font
            .and_then(|f| self.fonts.get(&f).copied())
            .unwrap_or(self.codepage);
        crate::xls::codepage(cp)
    }

    fn flush_bytes(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.pending);
        let s = self
            .encoding()
            .decode_without_bom_handling(&bytes)
            .0
            .into_owned();
        self.put(&s);
    }

    fn put(&mut self, s: &str) {
        match self.cur.dest {
            Dest::Text if self.para.len() < 1 << 20 => self.para.push_str(s),
            Dest::Title if self.title.len() < 4096 => self.title.push_str(s),
            _ => {}
        }
    }

    fn char_out(&mut self, s: &str) {
        self.flush_bytes();
        if self.skip_chars > 0 {
            self.skip_chars -= 1;
            return;
        }
        self.put(s);
    }

    fn end_para(&mut self) {
        self.flush_bytes();
        if self.cur.dest != Dest::Text {
            return;
        }
        let p = std::mem::take(&mut self.para);
        let p = p.trim().trim_end_matches('|').trim();
        if !p.is_empty() {
            self.md.block(&escape_text(p));
        }
    }

    fn open(&mut self) {
        self.flush_bytes();
        if self.overflow > 0 || self.stack.len() >= self.max_depth {
            self.overflow += 1;
            return;
        }
        self.stack.push(self.cur);
        self.star = false;
    }

    fn close(&mut self) {
        self.flush_bytes();
        if self.overflow > 0 {
            self.overflow -= 1;
            return;
        }
        if let Some(g) = self.stack.pop() {
            self.cur = g;
        }
        self.skip_chars = 0;
    }

    fn word(&mut self, w: &str, param: Option<i32>) {
        if self.overflow > 0 {
            return;
        }
        // первое слово группы `{\*\назначение …}`
        if std::mem::take(&mut self.star) && w != "fldinst" {
            self.cur.dest = Dest::Skip;
            return;
        }
        match w {
            "fonttbl" => self.cur.dest = Dest::Fonts,
            "info" => self.cur.dest = Dest::Info,
            "title" if self.cur.dest == Dest::Info => self.cur.dest = Dest::Title,
            "ansicpg" => {
                if let Some(p) = param.and_then(|p| u16::try_from(p).ok()) {
                    self.codepage = p;
                }
            }
            "f" => {
                self.flush_bytes();
                if self.cur.dest == Dest::Fonts {
                    self.font_def = param;
                } else {
                    self.cur.font = param;
                }
            }
            "fcharset" if self.cur.dest == Dest::Fonts => {
                if let (Some(f), Some(cs)) = (self.font_def, param) {
                    self.fonts.insert(f, charset_codepage(cs));
                }
            }
            "uc" => self.cur.uc = param.unwrap_or(1).clamp(0, 16) as usize,
            "u" => {
                self.flush_bytes();
                let v = param.unwrap_or(0);
                let v = if v < 0 { v + 65536 } else { v };
                let c = u32::try_from(v)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('\u{FFFD}');
                if self.skip_chars == 0 {
                    self.put(&c.to_string());
                }
                self.skip_chars = self.cur.uc;
            }
            "par" | "sect" | "page" | "row" => self.end_para(),
            "line" => self.char_out("\n"),
            "tab" => self.char_out(" "),
            "cell" => self.char_out(" | "),
            "emdash" => self.char_out("—"),
            "endash" => self.char_out("–"),
            "lquote" => self.char_out("‘"),
            "rquote" => self.char_out("’"),
            "ldblquote" => self.char_out("“"),
            "rdblquote" => self.char_out("”"),
            "bullet" => self.char_out("•"),
            w if SKIP_DEST.contains(&w) => self.cur.dest = Dest::Skip,
            _ => {}
        }
    }
}

/// Текст RTF в `md`; заголовок — `\title`.
pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Option<String> {
    let mut r = Rtf {
        md,
        stack: Vec::new(),
        cur: Group {
            dest: Dest::Text,
            font: None,
            uc: 1,
        },
        overflow: 0,
        max_depth: ctx.limits.max_xml_depth as usize,
        codepage: 1252,
        fonts: HashMap::new(),
        font_def: None,
        pending: Vec::new(),
        skip_chars: 0,
        para: String::new(),
        title: String::new(),
        star: false,
    };
    let b = bytes;
    let mut i = 0;
    while i < b.len() {
        if !ctx.tick() || r.md.full() {
            break;
        }
        let c = b[i];
        match c {
            b'{' => {
                r.open();
                i += 1;
            }
            b'}' => {
                r.close();
                i += 1;
            }
            b'\\' => {
                let Some(&n) = b.get(i + 1) else {
                    break;
                };
                if n.is_ascii_alphabetic() {
                    let s = i + 1;
                    let mut e = s;
                    while e < b.len() && b[e].is_ascii_alphabetic() && e - s < 32 {
                        e += 1;
                    }
                    let word = String::from_utf8_lossy(&b[s..e]).into_owned();
                    let ps = e;
                    if e < b.len() && (b[e] == b'-' || b[e].is_ascii_digit()) {
                        e += 1;
                        while e < b.len() && b[e].is_ascii_digit() && e - ps < 11 {
                            e += 1;
                        }
                    }
                    let param = std::str::from_utf8(&b[ps..e])
                        .ok()
                        .and_then(|p| p.parse::<i32>().ok());
                    if e < b.len() && b[e] == b' ' {
                        e += 1;
                    }
                    r.word(&word, param);
                    i = e;
                } else {
                    i += 2;
                    match n {
                        b'\'' => {
                            let hex = b.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                                if r.skip_chars > 0 {
                                    r.skip_chars -= 1;
                                } else if r.overflow == 0 {
                                    r.pending.push(v);
                                }
                                i += 2;
                            }
                        }
                        b'*' => r.star = true,
                        b'~' => r.char_out("\u{a0}"),
                        b'_' => r.char_out("-"),
                        b'-' | b':' | b'|' => {}
                        b'\n' | b'\r' => r.end_para(),
                        b'\\' | b'{' | b'}' => {
                            let s = (n as char).to_string();
                            r.char_out(&s);
                        }
                        _ => {}
                    }
                }
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                if r.overflow > 0 {
                    i += 1;
                    continue;
                }
                // подряд идущий текст: байты — в кодировке текущего шрифта
                let s = i;
                while i < b.len() && !matches!(b[i], b'{' | b'}' | b'\\' | b'\r' | b'\n') {
                    i += 1;
                }
                for &byte in &b[s..i] {
                    if r.skip_chars > 0 {
                        r.skip_chars -= 1;
                    } else {
                        r.pending.push(byte);
                    }
                }
            }
        }
    }
    r.end_para();
    w.push(W_PLAIN);
    let t = r.title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtf_text_title_and_codepages() {
        let limits = crate::Limits::default();
        let mut ctx = Ctx::new(
            &limits,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        );
        let src = br"{\rtf1\ansi\ansicpg1251{\fonttbl{\f0\fswiss\fcharset204 Arial;}{\f1\fcharset0 Times;}}
{\colortbl;\red0\green0\blue0;}{\info{\title \'cf\'f0\'e8\'e2\'e5\'f2}{\author X}}
{\*\generator Riched20;}\pard\f0 \'cf\'f0\'e8\'e2\'e5\'f2, \b \u1084?\'e8\'f0\b0 !\par
{\f1 caf\'e9}\par
Second \{line\}\line next\par{\field{\*\fldinst HYPERLINK x}{\fldrslt link text}}\par
\trowd a\cell b\cell\row}";
        let mut md = Md::new(1 << 20);
        let mut w = Warnings::default();
        let title = convert(src, &mut md, &mut w, &mut ctx);
        assert_eq!(title.as_deref(), Some("Привет"));
        assert_eq!(
            md.finish().0,
            "Привет, мир!\n\ncafé\n\nSecond {line}\\\nnext\n\nlink text\n\na | b\n"
        );
        assert_eq!(w.0, vec![W_PLAIN.to_string()]);
    }
}
