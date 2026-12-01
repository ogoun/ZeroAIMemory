//! ODT (OpenDocument Text) → Markdown: `content.xml` на разборе zip и XML с лимитами
//! ([`crate::ooxml`]).
//!
//! - `text:h` уровня N — `#` × (N + 1); абзац стиля «Title» (или унаследованного от него) — `#`;
//! - `text:list` — пункты (нумерованный уровень — по `text:list-level-style-number` стиля
//!   списка, стиль вложенного списка наследуется от внешнего);
//! - `table:table` — таблица (повторы столбцов `table:number-columns-repeated` — не больше 64,
//!   хвостовые пустые ячейки отбрасываются);
//! - выделение — по стилям текста (`fo:font-weight="bold"`, `fo:font-style="italic"`,
//!   `style:text-line-through-style`) автоматическим и общим (`styles.xml`);
//! - `text:a` — ссылка; `text:s`, `text:tab`, `text:line-break` — пробелы и перенос;
//! - сноски, оглавление, рецензии, отслеживаемые правки пропускаются; картинки — предупреждение.
//!
//! Зашифрованный документ (ODF: `manifest:encryption-data` в `META-INF/manifest.xml`) —
//! [`super::Refusal::Encrypted`]. Заголовок — `dc:title` из `meta.xml`, иначе абзац «Title»,
//! иначе первый заголовок.

use std::collections::HashMap;

use super::inline::{Fmt, Inline, table};
use super::{Md, Refusal, W_IMAGES, Warnings, props};
use crate::ctx::Ctx;
use crate::ooxml::{Ev, Package, Part, Xml, attr_ns, local};

/// Повторов столбца ячейки, не больше.
const REPEAT_MAX: usize = 64;

#[derive(Default)]
struct Styles {
    /// Стиль текста или абзаца → выделение.
    fmt: HashMap<String, Fmt>,
    /// Стиль абзаца → родитель.
    parent: HashMap<String, String>,
    /// Стиль списка → уровень (с 1) → нумерованный.
    lists: HashMap<String, HashMap<u32, bool>>,
}

impl Styles {
    fn read(&mut self, part: &Part, ctx: &mut Ctx) -> Result<(), Refusal> {
        let mut xml = Xml::new(part, ctx);
        let mut cur: Option<String> = None;
        let mut list: Option<String> = None;
        while let Some(ev) = xml.next(ctx)? {
            match ev {
                Ev::Start(e) | Ev::Empty(e) => match local(&e) {
                    // тело документа: стили кончились
                    "body" => break,
                    "style" => {
                        cur = attr_ns(&e, "name");
                        if let (Some(n), Some(p)) = (&cur, attr_ns(&e, "parent-style-name")) {
                            self.parent.insert(n.clone(), p);
                        }
                    }
                    "text-properties" => {
                        if let Some(n) = &cur {
                            let f = self.fmt.entry(n.clone()).or_default();
                            if let Some(w) = attr_ns(&e, "font-weight") {
                                f.bold = w == "bold" || w.parse::<u32>().is_ok_and(|v| v >= 600);
                            }
                            if let Some(s) = attr_ns(&e, "font-style") {
                                f.italic = s == "italic" || s == "oblique";
                            }
                            if let Some(s) = attr_ns(&e, "text-line-through-style") {
                                f.strike = s != "none";
                            }
                        }
                    }
                    "list-style" => list = attr_ns(&e, "name"),
                    k @ ("list-level-style-number" | "list-level-style-bullet") => {
                        if let (Some(l), Some(level)) = (
                            &list,
                            attr_ns(&e, "level").and_then(|v| v.parse::<u32>().ok()),
                        ) {
                            self.lists
                                .entry(l.clone())
                                .or_default()
                                .insert(level, k == "list-level-style-number");
                        }
                    }
                    _ => {}
                },
                Ev::End(n) => match n.as_str() {
                    "style" => cur = None,
                    "list-style" => list = None,
                    _ => {}
                },
                Ev::Text(_) => {}
            }
        }
        Ok(())
    }

    /// Стиль абзаца — «Title» (сам или по наследованию, не глубже 8 шагов).
    fn is_title(&self, style: &str) -> bool {
        let mut s = style;
        for _ in 0..8 {
            let low = s.to_ascii_lowercase();
            if low == "title" || low == "название" {
                return true;
            }
            match self.parent.get(s) {
                Some(p) => s = p,
                None => return false,
            }
        }
        false
    }
}

pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, Refusal> {
    let Some(mut pkg) = Package::open(bytes, ctx)? else {
        return Ok(None);
    };
    if let Some(m) = pkg.read("META-INF/manifest.xml", ctx)?
        && m.text.contains("encryption-data")
    {
        return Err(Refusal::Encrypted);
    }
    let title = props::odf_title(&mut pkg, ctx)?;
    let mut st = Styles::default();
    if let Some(s) = pkg.read("styles.xml", ctx)? {
        st.read(&s, ctx)?;
    }
    let Some(content) = pkg.read("content.xml", ctx)? else {
        return Err(Refusal::Damaged);
    };
    st.read(&content, ctx)?;
    let mut b = Body::new(&st);
    b.walk(&mut Xml::new(&content, ctx), md, ctx)?;
    if b.images {
        w.push(W_IMAGES);
    }
    Ok(title
        .filter(|t| !t.trim().is_empty())
        .or(b.title_style)
        .or(b.first_heading))
}

/// Открытый список: стиль и номер пункта внутри (для вложенности).
struct List {
    style: Option<String>,
}

struct Body<'s> {
    st: &'s Styles,
    in_body: bool,
    in_p: u32,
    heading: Option<u8>,
    p_style: Option<String>,
    para: Inline,
    fmt: Vec<Fmt>,
    links: Vec<bool>,
    lists: Vec<List>,
    tbl_depth: u32,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: Vec<String>,
    repeat: usize,
    title_style: Option<String>,
    first_heading: Option<String>,
    images: bool,
}

impl<'s> Body<'s> {
    fn new(st: &'s Styles) -> Self {
        Body {
            st,
            in_body: false,
            in_p: 0,
            heading: None,
            p_style: None,
            para: Inline::default(),
            fmt: Vec::new(),
            links: Vec::new(),
            lists: Vec::new(),
            tbl_depth: 0,
            rows: Vec::new(),
            row: Vec::new(),
            cell: Vec::new(),
            repeat: 1,
            title_style: None,
            first_heading: None,
            images: false,
        }
    }

    fn cur_fmt(&self) -> Fmt {
        self.fmt.last().copied().unwrap_or_default()
    }

    fn walk(&mut self, xml: &mut Xml, md: &mut Md, ctx: &mut Ctx) -> Result<(), Refusal> {
        while let Some(ev) = xml.next(ctx)? {
            match ev {
                Ev::Start(e) => {
                    let name = local(&e);
                    if !self.in_body {
                        if name == "text" {
                            self.in_body = true;
                        }
                        continue;
                    }
                    match name {
                        "note" | "tracked-changes" | "table-of-content" | "annotation"
                        | "sequence-decls" | "illustration-index" | "alphabetical-index"
                        | "bibliography" | "user-index" => xml.skip(ctx)?,
                        "h" | "p" => self.start_p(name == "h", &e),
                        "span" => {
                            let f = attr_ns(&e, "style-name")
                                .and_then(|s| self.st.fmt.get(&s).copied());
                            let base = self.cur_fmt();
                            self.fmt.push(match f {
                                Some(f) => Fmt {
                                    bold: base.bold || f.bold,
                                    italic: base.italic || f.italic,
                                    strike: base.strike || f.strike,
                                    code: false,
                                },
                                None => base,
                            });
                        }
                        "a" => {
                            let open =
                                attr_ns(&e, "href").is_some_and(|h| self.para.link_start(&h));
                            self.links.push(open);
                        }
                        "list" => {
                            let style = attr_ns(&e, "style-name")
                                .or_else(|| self.lists.last().and_then(|l| l.style.clone()));
                            self.lists.push(List { style });
                        }
                        "frame" | "image" => self.images = true,
                        "table" => {
                            self.tbl_depth += 1;
                            if self.tbl_depth == 1 {
                                self.rows.clear();
                            }
                        }
                        "table-cell" | "covered-table-cell" if self.tbl_depth == 1 => {
                            self.repeat = attr_ns(&e, "number-columns-repeated")
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(1)
                                .clamp(1, REPEAT_MAX);
                        }
                        _ => {}
                    }
                }
                Ev::Empty(e) => {
                    if !self.in_body {
                        continue;
                    }
                    match local(&e) {
                        "s" if self.in_p > 0 => self.para.text(" ", self.cur_fmt()),
                        "tab" if self.in_p > 0 => self.para.text(" ", self.cur_fmt()),
                        "line-break" if self.in_p > 0 => self.para.brk(),
                        "image" | "frame" => self.images = true,
                        "h" | "p" => {
                            self.start_p(local(&e) == "h", &e);
                            self.end_p(md);
                        }
                        "table-cell" | "covered-table-cell" if self.tbl_depth == 1 => {
                            let n = attr_ns(&e, "number-columns-repeated")
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(1)
                                .clamp(1, REPEAT_MAX);
                            for _ in 0..n {
                                self.row.push(String::new());
                            }
                        }
                        _ => {}
                    }
                }
                Ev::End(n) => {
                    if !self.in_body {
                        continue;
                    }
                    match n.as_str() {
                        "text" if self.in_p == 0 && self.tbl_depth == 0 => self.in_body = false,
                        "h" | "p" => self.end_p(md),
                        "span" => {
                            self.fmt.pop();
                        }
                        "a" => {
                            if self.links.pop() == Some(true) {
                                self.para.link_end();
                            }
                        }
                        "list" => {
                            self.lists.pop();
                        }
                        "table-cell" | "covered-table-cell" if self.tbl_depth == 1 => {
                            let c = std::mem::take(&mut self.cell).join(" ");
                            let n = std::mem::replace(&mut self.repeat, 1);
                            for _ in 0..n {
                                self.row.push(c.clone());
                            }
                        }
                        "table-row" if self.tbl_depth == 1 => {
                            let mut r = std::mem::take(&mut self.row);
                            while r.last().is_some_and(String::is_empty) {
                                r.pop();
                            }
                            if !r.is_empty() {
                                self.rows.push(r);
                            }
                        }
                        "table" => {
                            self.tbl_depth = self.tbl_depth.saturating_sub(1);
                            if self.tbl_depth == 0 {
                                md.block(&table(&std::mem::take(&mut self.rows)));
                            }
                        }
                        _ => {}
                    }
                }
                Ev::Text(t) => {
                    if self.in_body && self.in_p > 0 {
                        self.para.text(&t, self.cur_fmt());
                    }
                }
            }
            if md.full() || ctx.stopped() {
                break;
            }
        }
        if self.in_p > 0 {
            self.in_p = 1;
            self.end_p(md);
        }
        if self.tbl_depth > 0 {
            md.block(&table(&std::mem::take(&mut self.rows)));
        }
        Ok(())
    }

    fn start_p(&mut self, heading: bool, e: &quick_xml::events::BytesStart) {
        if self.in_p > 0 {
            // абзац надписи внутри абзаца: текст продолжает внешний
            self.para.text(" ", Fmt::default());
            self.in_p += 1;
            return;
        }
        self.in_p = 1;
        self.para.clear();
        self.links.clear();
        self.p_style = attr_ns(e, "style-name");
        let pf = self
            .p_style
            .as_deref()
            .and_then(|s| self.st.fmt.get(s).copied())
            .unwrap_or_default();
        self.fmt = vec![pf];
        self.heading = heading.then(|| {
            attr_ns(e, "outline-level")
                .and_then(|v| v.parse::<u8>().ok())
                .unwrap_or(1)
                .clamp(1, 6)
        });
    }

    fn end_p(&mut self, md: &mut Md) {
        self.in_p = self.in_p.saturating_sub(1);
        if self.in_p > 0 {
            return;
        }
        if self.tbl_depth > 0 {
            let c = self.para.render_cell();
            if !c.is_empty() {
                self.cell.push(c);
            }
            self.para.clear();
            return;
        }
        let title = self.p_style.as_deref().is_some_and(|s| self.st.is_title(s));
        if let Some(l) = self.heading.take() {
            let text = self.para.plain();
            if !text.is_empty() {
                self.first_heading.get_or_insert_with(|| text.clone());
                md.heading((l + 1).min(6), &text);
            }
        } else if title {
            let text = self.para.plain();
            if !text.is_empty() {
                self.title_style.get_or_insert_with(|| text.clone());
                md.heading(1, &text);
            }
        } else if let Some(list) = self.lists.last() {
            let depth = self.lists.len() - 1;
            let level = u32::try_from(self.lists.len()).unwrap_or(1);
            let ordered = list
                .style
                .as_deref()
                .and_then(|s| self.st.lists.get(s))
                .and_then(|l| l.get(&level))
                .copied()
                .unwrap_or(false);
            md.item(depth, ordered, &self.para.render());
        } else {
            md.block(&self.para.render());
        }
        self.para.clear();
    }
}
