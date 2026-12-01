//! HTML/XHTML → Markdown (и главы EPUB): свой терпимый разборщик тегов без DOM и без сети.
//!
//! - Разметка: `h1`–`h6` (у глав EPUB — на уровень ниже), `p` и блочные элементы, `ul`/`ol`/`li`
//!   (вложенность), `table`/`tr`/`td`/`th`, `pre` (блок кода, язык — `class="language-…"`),
//!   `code`, `a` (только `http(s)`, `mailto`, `ftp`), `strong`/`b`, `em`/`i`, `s`/`del`, `br`,
//!   `hr`, `blockquote` (`> `), `dt` (жирным).
//! - Не переносятся: `head` (кроме `title`), `script`, `style`, `noscript`, `template`, `svg`,
//!   `math`, `iframe`, `object`, `nav`, `form`-поля; картинки — предупреждение.
//! - Сущности: числовые и частые именованные; неизвестная остаётся как есть.
//! - Кодировка страницы: BOM, `<meta charset>` / `http-equiv`, объявление XML, иначе UTF-8 или
//!   эвристика однобайтовой кириллицы ([`super::text::decode`]).
//!
//! Заголовок страницы — `<title>`, иначе первый `<h1>`.

use super::inline::{Fmt, Inline, code_block, table};
use super::{Md, W_IMAGES, Warnings};
use crate::ctx::Ctx;

/// Событие разборщика.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    Text(String),
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        empty: bool,
    },
    End(String),
}

/// Элементы с сырым текстом (`script`, `style`): содержимое до закрывающего тега.
const RAW: &[&str] = &["script", "style", "textarea", "xmp", "plaintext"];

/// Разборщик тегов: текст, открывающие (с атрибутами) и закрывающие теги; комментарии,
/// `<!DOCTYPE>`, инструкции — пропускаются; `<![CDATA[…]]>` — текст.
pub(crate) struct Lexer<'a> {
    s: &'a str,
    at: usize,
    raw_end: Option<String>,
}

impl<'a> Lexer<'a> {
    pub fn new(s: &'a str) -> Self {
        Lexer {
            s,
            at: 0,
            raw_end: None,
        }
    }

    pub fn next_tok(&mut self) -> Option<Tok> {
        let s = self.s;
        if self.at >= s.len() {
            return None;
        }
        if let Some(name) = self.raw_end.take() {
            // содержимое `script`/`style`: до `</name` без учёта регистра
            let rest = &s[self.at..];
            let low = rest.to_ascii_lowercase();
            let end = low.find(&format!("</{name}")).unwrap_or(rest.len());
            self.at += end;
            return Some(Tok::Text(String::new()));
        }
        let rest = &s[self.at..];
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            self.at += end;
            return Some(Tok::Text(decode_entities(&rest[..end])));
        }
        if let Some(r) = rest.strip_prefix("<!--") {
            let end = r.find("-->").map_or(rest.len(), |i| i + 4 + 3);
            self.at += end;
            return Some(Tok::Text(String::new()));
        }
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let (text, end) = match r.find("]]>") {
                Some(i) => (&r[..i], i + 9 + 3),
                None => (r, rest.len()),
            };
            self.at += end;
            return Some(Tok::Text(text.to_string()));
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            let end = rest.find('>').map_or(rest.len(), |i| i + 1);
            self.at += end;
            return Some(Tok::Text(String::new()));
        }
        let closing = rest.starts_with("</");
        let body = if closing { &rest[2..] } else { &rest[1..] };
        let name_len = body
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_')))
            .unwrap_or(body.len());
        if name_len == 0 || !body.as_bytes()[0].is_ascii_alphabetic() {
            // одиночный `<` — текст
            self.at += 1;
            return Some(Tok::Text("<".into()));
        }
        let raw_name = &body[..name_len];
        let name = raw_name
            .rsplit(':')
            .next()
            .unwrap_or(raw_name)
            .to_ascii_lowercase();
        let after = &body[name_len..];
        let (attrs, consumed, empty) = parse_attrs(after);
        self.at += if closing { 2 } else { 1 } + name_len + consumed;
        if closing {
            return Some(Tok::End(name));
        }
        if RAW.contains(&name.as_str()) && !empty {
            self.raw_end = Some(name.clone());
        }
        Some(Tok::Start { name, attrs, empty })
    }
}

/// Атрибуты тега до `>`: (атрибуты, прочитано байт с `>`, самозакрывающийся).
fn parse_attrs(s: &str) -> (Vec<(String, String)>, usize, bool) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut attrs = Vec::new();
    let mut empty = false;
    while i < b.len() {
        let c = b[i];
        if c == b'>' {
            return (attrs, i + 1, empty);
        }
        if c == b'/' {
            empty = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        empty = false;
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let key = s[start..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let vs = i + 1;
                let ve = s[vs..].find(q as char).map_or(s.len(), |k| vs + k);
                val = decode_entities(&s[vs..ve]);
                i = (ve + 1).min(s.len());
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                val = decode_entities(&s[vs..i]);
            }
        }
        if attrs.len() < 64 && !key.is_empty() {
            let key = key.rsplit(':').next().unwrap_or(&key).to_string();
            attrs.push((key, val));
        }
    }
    (attrs, s.len(), empty)
}

/// Частые именованные сущности HTML.
const ENTITIES: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("shy", ""),
    ("copy", "©"),
    ("reg", "®"),
    ("trade", "™"),
    ("hellip", "…"),
    ("mdash", "—"),
    ("ndash", "–"),
    ("minus", "−"),
    ("laquo", "«"),
    ("raquo", "»"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("sbquo", "‚"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("bdquo", "„"),
    ("bull", "•"),
    ("middot", "·"),
    ("deg", "°"),
    ("plusmn", "±"),
    ("times", "×"),
    ("divide", "÷"),
    ("euro", "€"),
    ("pound", "£"),
    ("yen", "¥"),
    ("cent", "¢"),
    ("sect", "§"),
    ("para", "¶"),
    ("numero", "№"),
    ("larr", "←"),
    ("rarr", "→"),
    ("uarr", "↑"),
    ("darr", "↓"),
    ("harr", "↔"),
    ("le", "≤"),
    ("ge", "≥"),
    ("ne", "≠"),
    ("asymp", "≈"),
    ("infin", "∞"),
    ("thinsp", "\u{2009}"),
    ("ensp", "\u{2002}"),
    ("emsp", "\u{2003}"),
    ("zwnj", "\u{200c}"),
    ("zwj", "\u{200d}"),
    ("frac12", "½"),
    ("frac14", "¼"),
    ("frac34", "¾"),
    ("sup2", "²"),
    ("sup3", "³"),
    ("micro", "µ"),
    ("iexcl", "¡"),
    ("iquest", "¿"),
    ("acute", "´"),
    ("uml", "¨"),
    ("check", "✓"),
];

/// Раскрывает сущности `&name;`, `&#N;`, `&#xH;`; неизвестные остаются.
pub(crate) fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        let end = tail
            .char_indices()
            .take(34)
            .find(|(_, c)| *c == ';')
            .map(|(k, _)| k);
        let decoded = end.and_then(|e| {
            let name = &tail[..e];
            let ch = if let Some(n) = name.strip_prefix('#') {
                let v = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => n.parse::<u32>().ok(),
                }?;
                char::from_u32(v)
                    .filter(|c| *c != '\0')
                    .map(|c| c.to_string())
            } else {
                ENTITIES
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_string())
            }?;
            Some((ch, e))
        });
        match decoded {
            Some((ch, e)) => {
                out.push_str(&ch);
                rest = &tail[e + 1..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Пропускаемые элементы (с содержимым).
const SKIP: &[&str] = &[
    "head", "script", "style", "noscript", "template", "svg", "math", "iframe", "object", "embed",
    "canvas", "nav", "select", "button", "textarea", "audio", "video", "map",
];
/// Блочные элементы: граница абзаца.
const BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "address",
    "figure",
    "figcaption",
    "details",
    "summary",
    "fieldset",
    "form",
    "center",
    "dl",
    "dd",
    "body",
    "html",
    "caption",
    "legend",
    "hgroup",
];
/// Пустые элементы HTML (без закрывающего тега).
const VOID: &[&str] = &[
    "br", "hr", "img", "input", "meta", "link", "area", "base", "col", "embed", "param", "source",
    "track", "wbr",
];

/// Таблица в разборе.
#[derive(Default)]
struct Tbl {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: Inline,
    in_cell: bool,
}

/// Преобразователь событий в Markdown.
pub(crate) struct Conv {
    shift: u8,
    para: Inline,
    fmt: Vec<(String, Fmt)>,
    links: Vec<bool>,
    heading: Option<u8>,
    lists: Vec<bool>,
    li: usize,
    pre: Option<(String, String)>,
    tbl: Option<Tbl>,
    tbl_depth: u32,
    quote: usize,
    skip: Vec<String>,
    in_title: bool,
    title: String,
    pub first_h1: Option<String>,
    pub images: bool,
}

impl Conv {
    /// `shift` — на сколько уровней понизить заголовки (глава EPUB — 1).
    pub fn new(shift: u8) -> Self {
        Conv {
            shift,
            para: Inline::default(),
            fmt: Vec::new(),
            links: Vec::new(),
            heading: None,
            lists: Vec::new(),
            li: 0,
            pre: None,
            tbl: None,
            tbl_depth: 0,
            quote: 0,
            skip: Vec::new(),
            in_title: false,
            title: String::new(),
            first_h1: None,
            images: false,
        }
    }

    /// `<title>` страницы.
    pub fn title(&self) -> Option<String> {
        let t = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        (!t.is_empty()).then_some(t)
    }

    fn fmt(&self) -> Fmt {
        let mut f = Fmt::default();
        for (_, x) in &self.fmt {
            f.bold |= x.bold;
            f.italic |= x.italic;
            f.strike |= x.strike;
            f.code |= x.code;
        }
        f
    }

    fn inline(&mut self) -> &mut Inline {
        match &mut self.tbl {
            Some(t) if t.in_cell => &mut t.cell,
            _ => &mut self.para,
        }
    }

    /// Весь текст `html` в `md`.
    pub fn run(&mut self, html: &str, md: &mut Md, ctx: &mut Ctx) {
        let mut lx = Lexer::new(html);
        while let Some(tok) = lx.next_tok() {
            if !ctx.tick() || md.full() {
                break;
            }
            self.tok(tok, md);
        }
        self.flush(md);
        if let Some(t) = self.tbl.take() {
            self.emit_table(t, md);
        }
        md.set_quote(0);
    }

    fn tok(&mut self, tok: Tok, md: &mut Md) {
        match tok {
            Tok::Text(t) => {
                if t.is_empty() {
                    return;
                }
                if self.in_title {
                    if self.title.len() < 4096 {
                        self.title.push_str(&t);
                    }
                    return;
                }
                if !self.skip.is_empty() {
                    return;
                }
                if let Some((_, buf)) = &mut self.pre {
                    buf.push_str(&t);
                    return;
                }
                let f = self.fmt();
                self.inline().text(&t, f);
            }
            Tok::Start { name, attrs, empty } => self.start(&name, &attrs, empty, md),
            Tok::End(name) => self.end(&name, md),
        }
    }

    fn start(&mut self, name: &str, attrs: &[(String, String)], empty: bool, md: &mut Md) {
        if name == "title" && !empty {
            self.in_title = true;
            return;
        }
        // `</head>` в HTML5 можно опустить: тело начинается с `<body>`
        if name == "body" && self.skip.first().is_some_and(|s| s == "head") {
            self.skip.clear();
        }
        if !self.skip.is_empty() || SKIP.contains(&name) {
            if !empty && !VOID.contains(&name) && SKIP.contains(&name) {
                self.skip.push(name.to_string());
            }
            return;
        }
        let attr = |k: &str| attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
        if let Some((lang, buf)) = &mut self.pre {
            match name {
                "br" => buf.push('\n'),
                "code" if lang.is_empty() => *lang = lang_of(attr("class")),
                _ => {}
            }
            return;
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush(md);
                self.heading = name[1..].parse().ok();
            }
            "br" => self.inline().brk(),
            "hr" => {
                self.flush(md);
                md.block("---");
            }
            "ul" | "ol" => {
                self.flush(md);
                self.lists.push(name == "ol");
            }
            "li" => {
                self.flush(md);
                self.li += 1;
            }
            "dt" => {
                self.flush(md);
                self.fmt.push((
                    "dt".into(),
                    Fmt {
                        bold: true,
                        ..Fmt::default()
                    },
                ));
            }
            "blockquote" => {
                self.flush(md);
                self.quote += 1;
                md.set_quote(self.quote);
            }
            "pre" => {
                self.flush(md);
                self.pre = Some((lang_of(attr("class")), String::new()));
            }
            "table" => {
                self.tbl_depth += 1;
                if self.tbl_depth == 1 {
                    self.flush(md);
                    self.tbl = Some(Tbl::default());
                }
            }
            "tr" if self.tbl_depth == 1 => {
                if let Some(t) = &mut self.tbl {
                    end_row(t);
                }
            }
            "td" | "th" if self.tbl_depth == 1 => {
                if let Some(t) = &mut self.tbl {
                    end_cell(t);
                    t.in_cell = true;
                }
            }
            "a" => {
                let open = attr("href").is_some_and(|h| self.inline().link_start(h));
                self.links.push(open);
            }
            "img" => self.images = true,
            "strong" | "b" => self.push_fmt(name, |f| f.bold = true),
            "em" | "i" | "cite" | "dfn" | "var" => self.push_fmt(name, |f| f.italic = true),
            "s" | "strike" | "del" => self.push_fmt(name, |f| f.strike = true),
            "code" | "kbd" | "samp" | "tt" => self.push_fmt(name, |f| f.code = true),
            n if BLOCK.contains(&n) => self.flush(md),
            _ => {}
        }
    }

    fn push_fmt(&mut self, name: &str, set: impl FnOnce(&mut Fmt)) {
        let mut f = Fmt::default();
        set(&mut f);
        self.fmt.push((name.to_string(), f));
    }

    fn pop_fmt(&mut self, name: &str) {
        if let Some(i) = self.fmt.iter().rposition(|(n, _)| n == name) {
            self.fmt.truncate(i);
        }
    }

    fn end(&mut self, name: &str, md: &mut Md) {
        if name == "title" {
            self.in_title = false;
            return;
        }
        if let Some(top) = self.skip.last() {
            if top == name {
                self.skip.pop();
            }
            return;
        }
        if self.pre.is_some() {
            if name == "pre" {
                let (lang, text) = self.pre.take().expect("есть");
                if !text.trim().is_empty() {
                    md.block(&code_block(&lang, text.trim_start_matches('\n')));
                }
            }
            return;
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.flush(md),
            "ul" | "ol" => {
                self.flush(md);
                self.lists.pop();
                if self.lists.is_empty() {
                    md.end_list();
                }
            }
            "li" => {
                self.flush(md);
                self.li = self.li.saturating_sub(1);
            }
            "dt" => {
                self.flush(md);
                self.pop_fmt("dt");
            }
            "blockquote" => {
                self.flush(md);
                self.quote = self.quote.saturating_sub(1);
                md.set_quote(self.quote);
            }
            "td" | "th" if self.tbl_depth == 1 => {
                if let Some(t) = &mut self.tbl {
                    end_cell(t);
                }
            }
            "tr" if self.tbl_depth == 1 => {
                if let Some(t) = &mut self.tbl {
                    end_row(t);
                }
            }
            "table" => {
                self.tbl_depth = self.tbl_depth.saturating_sub(1);
                if self.tbl_depth == 0
                    && let Some(t) = self.tbl.take()
                {
                    self.emit_table(t, md);
                }
            }
            "a" => {
                if self.links.pop() == Some(true) {
                    self.inline().link_end();
                }
            }
            "strong" | "b" | "em" | "i" | "cite" | "dfn" | "var" | "s" | "strike" | "del"
            | "code" | "kbd" | "samp" | "tt" => self.pop_fmt(name),
            n if BLOCK.contains(&n) => self.flush(md),
            _ => {}
        }
    }

    fn emit_table(&mut self, mut t: Tbl, md: &mut Md) {
        end_cell(&mut t);
        end_row(&mut t);
        md.block(&table(&t.rows));
    }

    /// Закрывает текущий абзац: заголовок, пункт списка или абзац.
    fn flush(&mut self, md: &mut Md) {
        if self.tbl.as_ref().is_some_and(|t| t.in_cell) {
            return;
        }
        let heading = self.heading.take();
        if self.para.is_blank() {
            self.para.clear();
            return;
        }
        match heading {
            Some(l) => {
                let text = self.para.plain();
                if l == 1 {
                    self.first_h1.get_or_insert_with(|| text.clone());
                }
                md.heading((l + self.shift).min(6), &text);
            }
            None if self.li > 0 && !self.lists.is_empty() => {
                let depth = self.lists.len() - 1;
                let ordered = *self.lists.last().expect("есть");
                md.item(depth, ordered, &self.para.render());
            }
            None => md.block(&self.para.render()),
        }
        self.para.clear();
    }
}

fn end_cell(t: &mut Tbl) {
    if t.in_cell {
        let c = t.cell.render_cell();
        t.cell.clear();
        t.row.push(c);
        t.in_cell = false;
    }
}

fn end_row(t: &mut Tbl) {
    end_cell(t);
    let r = std::mem::take(&mut t.row);
    if r.iter().any(|c| !c.is_empty()) {
        t.rows.push(r);
    }
}

/// Язык блока кода из `class="language-rust"` / `lang-rust`.
fn lang_of(class: Option<&str>) -> String {
    class
        .unwrap_or_default()
        .split_whitespace()
        .find_map(|c| {
            c.strip_prefix("language-")
                .or_else(|| c.strip_prefix("lang-"))
        })
        .unwrap_or_default()
        .to_string()
}

/// Кодировка из `<meta charset>`, `<meta http-equiv … charset=…>` или объявления XML.
fn declared_encoding(head: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let h = String::from_utf8_lossy(head).to_ascii_lowercase();
    let label = |rest: &str| -> Option<String> {
        let rest = rest.trim_start_matches(['=', ' ', '"', '\'']);
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
            .unwrap_or(rest.len());
        (end > 0).then(|| rest[..end].to_string())
    };
    if let Some(i) = h.find("encoding=")
        && h.trim_start().starts_with("<?xml")
        && let Some(l) = label(&h[i + 8..])
    {
        return encoding_rs::Encoding::for_label(l.as_bytes());
    }
    let mut at = 0;
    while let Some(i) = h[at..].find("<meta") {
        let tag_end = h[at + i..].find('>').map_or(h.len(), |e| at + i + e);
        let tag = &h[at + i..tag_end];
        if let Some(c) = tag.find("charset")
            && let Some(l) = label(&tag[c + 7..])
        {
            return encoding_rs::Encoding::for_label(l.as_bytes());
        }
        at = tag_end;
    }
    None
}

/// Текст страницы: BOM, объявленная кодировка, иначе UTF-8 или эвристика.
pub(crate) fn decode_page(bytes: &[u8], w: &mut Warnings) -> String {
    let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF])
        || bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF]);
    if !bom
        && let Some(enc) = declared_encoding(&bytes[..bytes.len().min(4096)])
        && enc != encoding_rs::UTF_16LE
        && enc != encoding_rs::UTF_16BE
    {
        return enc.decode_without_bom_handling(bytes).0.into_owned();
    }
    super::text::decode(bytes, w)
}

/// Страница HTML.
pub(crate) fn convert_page(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Option<String> {
    let html = decode_page(bytes, w);
    let mut c = Conv::new(0);
    c.run(&html, md, ctx);
    if c.images {
        w.push(W_IMAGES);
    }
    c.title().or(c.first_h1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(html: &str, shift: u8) -> (String, Option<String>) {
        let limits = crate::Limits::default();
        let mut ctx = Ctx::new(
            &limits,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        );
        let mut md = Md::new(1 << 20);
        let mut c = Conv::new(shift);
        c.run(html, &mut md, &mut ctx);
        (md.finish().0, c.title().or(c.first_h1))
    }

    #[test]
    fn entities_and_lexer() {
        assert_eq!(
            decode_entities("a &amp; b &#1046; &#x41; &nbsp;&bogus; &"),
            "a & b Ж A \u{a0}&bogus; &"
        );
        let mut lx =
            Lexer::new("<P class='x' id=y>hi<br/><!-- c --></p><script>if(a<b){}</script>z");
        let mut toks = Vec::new();
        while let Some(t) = lx.next_tok() {
            if t != Tok::Text(String::new()) {
                toks.push(t);
            }
        }
        assert_eq!(
            toks[0],
            Tok::Start {
                name: "p".into(),
                attrs: vec![("class".into(), "x".into()), ("id".into(), "y".into())],
                empty: false
            }
        );
        assert_eq!(toks[1], Tok::Text("hi".into()));
        assert_eq!(
            toks[2],
            Tok::Start {
                name: "br".into(),
                attrs: vec![],
                empty: true
            }
        );
        assert_eq!(toks[3], Tok::End("p".into()));
        assert_eq!(toks.last(), Some(&Tok::Text("z".into())));
    }

    #[test]
    fn page_structure() {
        let (md, title) = conv(
            "<html><head><title>Страница</title><style>p{}</style></head><body>\
             <h1>Главная</h1><p>Текст <b>жирный</b> и <a href='https://x.org'>ссылка</a>.</p>\
             <ul><li>один<ul><li>вложенный</li></ul></li><li>два</li></ul>\
             <ol><li>первый</li></ol>\
             <table><tr><th>A</th><th>B|C</th></tr><tr><td>1</td><td>2</td></tr></table>\
             <pre><code class=\"language-rust\">fn main() {\n    x &lt; y\n}</code></pre>\
             <blockquote><p>цитата</p></blockquote><script>alert(1)</script>\
             <nav><a href='/'>меню</a></nav><p>конец<br>строка</p></body></html>",
            0,
        );
        assert_eq!(title.as_deref(), Some("Страница"));
        assert_eq!(
            md,
            "# Главная\n\nТекст **жирный** и [ссылка](https://x.org).\n\n- один\n    - вложенный\n\
             - два\n\n1. первый\n\n| A | B\\|C |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nfn main() {\n    \
             x < y\n}\n```\n\n> цитата\n\nконец\\\nстрока\n"
        );
    }

    #[test]
    fn chapter_headings_shift() {
        let (md, title) = conv("<h1>Глава 1</h1><p>x</p>", 1);
        assert_eq!(md, "## Глава 1\n\nx\n");
        assert_eq!(title.as_deref(), Some("Глава 1"));
    }

    #[test]
    fn declared_charset() {
        let (body, _, _) =
            encoding_rs::WINDOWS_1251.encode("<meta charset=\"windows-1251\"><p>Привет</p>");
        let s = decode_page(&body, &mut Warnings::default());
        assert!(s.contains("Привет"));
    }
}
