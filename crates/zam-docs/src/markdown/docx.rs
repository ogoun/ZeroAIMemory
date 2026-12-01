//! DOCX → Markdown: заголовки по стилям и `w:outlineLvl` (стиль «Заголовок N» — `#` × (N + 1),
//! «Название» — `#`), абзацы, списки по `numbering.xml` (маркированный или нумерованный
//! уровень), таблицы, жирный/курсив/зачёркнутый прогонов, гиперссылки (`w:hyperlink` с внешним
//! отношением, поле `HYPERLINK` — простое и составное), сноски в конце разделом «Сноски».
//!
//! Как у извлечения для индексации ([`crate::docx`]): удалённые правки (`w:del`,
//! `w:moveFrom`) и запасные ветви `mc:Fallback` пропускаются, абзац надписи идёт текстом абзаца,
//! где стоит надпись, таблица внутри надписи — текстом. Картинки — предупреждение.
//! Заголовок — свойство Title (`docProps/core.xml`), иначе абзац стиля «Название», иначе первый
//! заголовок.

use std::collections::{HashMap, HashSet};

use quick_xml::events::BytesStart;

use super::inline::{Fmt, Inline, table};
use super::{Md, W_IMAGES, Warnings, props};
use crate::DocError;
use crate::ctx::Ctx;
use crate::docx::{containers, outline_level, styles};
use crate::ooxml::{Ev, Package, Xml, attr_ns, local, on};

pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, DocError> {
    let Some(mut pkg) = Package::open(bytes, ctx)? else {
        return Ok(None);
    };
    let core_title = props::ooxml_title(&mut pkg, ctx)?;
    let main = pkg
        .rels("", ctx)?
        .into_iter()
        .find(|r| r.kind == "officeDocument")
        .map(|r| r.target)
        .filter(|t| pkg.has(t))
        .unwrap_or_else(|| "word/document.xml".to_string());
    let rels = pkg.rels(&main, ctx)?;
    let target = |kind: &str| -> Vec<String> {
        rels.iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.target.clone())
            .collect()
    };
    let style_levels = match target("styles").first() {
        Some(s) => styles(&mut pkg, s, ctx)?,
        None => HashMap::new(),
    };
    let numbering = match target("numbering").first() {
        Some(n) => Numbering::read(&mut pkg, n, ctx)?,
        None => Numbering::default(),
    };
    let links: HashMap<String, String> = pkg
        .external_rels(&main, ctx)?
        .into_iter()
        .filter(|r| r.kind == "hyperlink")
        .map(|r| (r.id, r.target))
        .collect();
    let Some(doc) = pkg.read(&main, ctx)? else {
        if ctx.stopped() {
            return Ok(None);
        }
        return Err(DocError::Malformed(format!("part ({main}): нет части")));
    };
    let mut body = Body::new(&style_levels, &numbering, &links);
    body.walk(&mut Xml::new(&doc, ctx), md, ctx)?;
    drop(doc);
    // сноски и концевые сноски — разделом в конце
    let mut notes: Vec<String> = Vec::new();
    for kind in ["footnotes", "endnotes"] {
        for t in target(kind) {
            for (id, text) in containers(&mut pkg, &t, &["footnote", "endnote"], ctx)? {
                // только сноски, на которые есть ссылки в тексте (разделители и брошенные — нет)
                let Some(id) = id.filter(|i| body.note_refs.contains(i)) else {
                    continue;
                };
                notes.push(format!("\\[{id}\\] {}", super::inline::escape_text(&text)));
            }
        }
    }
    if !notes.is_empty() && !md.full() {
        md.heading(2, "Сноски");
        for n in notes {
            md.block(&n);
        }
    }
    if body.images {
        w.push(W_IMAGES);
    }
    Ok(core_title
        .filter(|t| !t.trim().is_empty())
        .or(body.title_style)
        .or(body.first_heading))
}

/// Форматы уровней списков: (`numId`, `ilvl`) → нумерованный.
#[derive(Default)]
struct Numbering {
    /// `abstractNumId` → уровень → нумерованный.
    abstract_levels: HashMap<String, HashMap<u8, bool>>,
    /// `numId` → `abstractNumId`.
    nums: HashMap<String, String>,
}

impl Numbering {
    fn read(pkg: &mut Package, name: &str, ctx: &mut Ctx) -> Result<Self, DocError> {
        let mut n = Numbering::default();
        let Some(part) = pkg.read(name, ctx)? else {
            return Ok(n);
        };
        let mut xml = Xml::new(&part, ctx);
        let (mut abs, mut lvl, mut num): (Option<String>, Option<u8>, Option<String>) =
            (None, None, None);
        while let Some(ev) = xml.next(ctx)? {
            match ev {
                Ev::Start(e) | Ev::Empty(e) => match local(&e) {
                    "abstractNum" => abs = attr_ns(&e, "abstractNumId"),
                    "lvl" => lvl = attr_ns(&e, "ilvl").and_then(|v| v.parse().ok()),
                    "numFmt" => {
                        if let (Some(a), Some(l)) = (&abs, lvl) {
                            let ordered = !matches!(
                                attr_ns(&e, "val").as_deref(),
                                Some("bullet" | "none") | None
                            );
                            n.abstract_levels
                                .entry(a.clone())
                                .or_default()
                                .insert(l, ordered);
                        }
                    }
                    "num" => num = attr_ns(&e, "numId"),
                    "abstractNumId" => {
                        if let (Some(id), Some(v)) = (&num, attr_ns(&e, "val")) {
                            n.nums.insert(id.clone(), v);
                        }
                    }
                    _ => {}
                },
                Ev::End(name) => match name.as_str() {
                    "abstractNum" => abs = None,
                    "lvl" => lvl = None,
                    "num" => num = None,
                    _ => {}
                },
                Ev::Text(_) => {}
            }
        }
        Ok(n)
    }

    fn ordered(&self, num: &str, ilvl: u8) -> bool {
        self.nums
            .get(num)
            .and_then(|a| self.abstract_levels.get(a))
            .and_then(|l| l.get(&ilvl))
            .copied()
            .unwrap_or(false)
    }
}

/// Поле Word (`w:fldChar`): текст инструкции и открыта ли по нему ссылка.
struct Field {
    instr: String,
    link: bool,
}

/// Адрес из инструкции поля `HYPERLINK "адрес" \o "подсказка"`; ключ `\l` (закладка) — нет.
fn hyperlink_instr(instr: &str) -> Option<String> {
    let rest = instr.trim().strip_prefix("HYPERLINK")?.trim();
    if rest.starts_with("\\l") {
        return None;
    }
    let url = match rest.strip_prefix('"') {
        Some(r) => r.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    Some(url.to_string())
}

struct Body<'a> {
    styles: &'a HashMap<String, u8>,
    numbering: &'a Numbering,
    links: &'a HashMap<String, String>,
    in_p: u32,
    para: Inline,
    style: Option<String>,
    outline: Option<u8>,
    num_id: Option<String>,
    ilvl: u8,
    in_ppr: bool,
    in_rpr: bool,
    in_t: bool,
    in_instr: bool,
    fmt: Fmt,
    hidden: bool,
    /// Открытые `w:hyperlink`: открыта ли ссылка.
    hyperlinks: Vec<bool>,
    /// Открытые `w:fldSimple`: открыта ли ссылка.
    simple: Vec<bool>,
    fields: Vec<Field>,
    tbl_depth: u32,
    boxed_tbl: u32,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: Vec<String>,
    title_style: Option<String>,
    first_heading: Option<String>,
    images: bool,
    /// Номера сносок и концевых сносок, на которые ссылается текст.
    note_refs: HashSet<String>,
}

impl<'a> Body<'a> {
    fn new(
        styles: &'a HashMap<String, u8>,
        numbering: &'a Numbering,
        links: &'a HashMap<String, String>,
    ) -> Self {
        Body {
            styles,
            numbering,
            links,
            in_p: 0,
            para: Inline::default(),
            style: None,
            outline: None,
            num_id: None,
            ilvl: 0,
            in_ppr: false,
            in_rpr: false,
            in_t: false,
            in_instr: false,
            fmt: Fmt::default(),
            hidden: false,
            hyperlinks: Vec::new(),
            simple: Vec::new(),
            fields: Vec::new(),
            tbl_depth: 0,
            boxed_tbl: 0,
            rows: Vec::new(),
            row: Vec::new(),
            cell: Vec::new(),
            title_style: None,
            first_heading: None,
            images: false,
            note_refs: HashSet::new(),
        }
    }

    fn walk(&mut self, xml: &mut Xml, md: &mut Md, ctx: &mut Ctx) -> Result<(), DocError> {
        while let Some(ev) = xml.next(ctx)? {
            match ev {
                Ev::Start(e) => match local(&e) {
                    "del" | "moveFrom" | "Fallback" => xml.skip(ctx)?,
                    "p" => self.start_p(),
                    "pPr" => self.in_ppr = true,
                    "rPr" => self.in_rpr = true,
                    "r" => {
                        self.fmt = Fmt::default();
                        self.hidden = false;
                    }
                    "t" => self.in_t = true,
                    "instrText" => self.in_instr = true,
                    "hyperlink" => {
                        let url = attr_ns(&e, "id").and_then(|id| self.links.get(&id).cloned());
                        let open = url.is_some_and(|u| self.para.link_start(&u));
                        self.hyperlinks.push(open);
                    }
                    "fldSimple" => {
                        let open = attr_ns(&e, "instr")
                            .and_then(|i| hyperlink_instr(&i))
                            .is_some_and(|u| self.para.link_start(&u));
                        self.simple.push(open);
                    }
                    "drawing" | "pict" | "object" => self.images = true,
                    "tbl" if self.in_p > 0 || self.boxed_tbl > 0 => self.boxed_tbl += 1,
                    "tbl" => {
                        self.tbl_depth += 1;
                        if self.tbl_depth == 1 {
                            self.rows.clear();
                        }
                    }
                    other => self.prop(other, &e),
                },
                Ev::Empty(e) => {
                    let name = local(&e);
                    match name {
                        "p" => {
                            self.start_p();
                            self.end_p(md);
                        }
                        "fldChar" => self.fld_char(&e),
                        "drawing" | "pict" => self.images = true,
                        _ => self.prop(name, &e),
                    }
                }
                Ev::End(n) => match n.as_str() {
                    "p" => self.end_p(md),
                    "pPr" => self.in_ppr = false,
                    "rPr" => self.in_rpr = false,
                    "t" => self.in_t = false,
                    "instrText" => self.in_instr = false,
                    "hyperlink" => {
                        if self.hyperlinks.pop() == Some(true) {
                            self.para.link_end();
                        }
                    }
                    "fldSimple" => {
                        if self.simple.pop() == Some(true) {
                            self.para.link_end();
                        }
                    }
                    "tc" if self.tbl_depth == 1 && self.boxed_tbl == 0 => {
                        let c = std::mem::take(&mut self.cell).join(" ");
                        self.row.push(c);
                    }
                    "tr" if self.tbl_depth == 1 && self.boxed_tbl == 0 => {
                        let r = std::mem::take(&mut self.row);
                        if r.iter().any(|c| !c.is_empty()) {
                            self.rows.push(r);
                        }
                    }
                    "tbl" if self.boxed_tbl > 0 => self.boxed_tbl -= 1,
                    "tbl" => {
                        self.tbl_depth = self.tbl_depth.saturating_sub(1);
                        if self.tbl_depth == 0 {
                            md.block(&table(&std::mem::take(&mut self.rows)));
                        }
                    }
                    _ => {}
                },
                Ev::Text(t) => {
                    if self.in_instr {
                        if let Some(f) = self.fields.last_mut()
                            && f.instr.len() < 4096
                        {
                            f.instr.push_str(&t);
                        }
                    } else if self.in_t && self.in_p > 0 && !self.hidden {
                        self.para.text(&t, self.fmt);
                    }
                }
            }
            if md.full() || ctx.stopped() {
                break;
            }
        }
        // оборвано лимитом посреди абзаца или таблицы: собранное не теряется
        if self.in_p > 0 {
            self.in_p = 1;
            self.end_p(md);
        }
        if self.tbl_depth > 0 {
            if !self.row.is_empty() {
                let r = std::mem::take(&mut self.row);
                self.rows.push(r);
            }
            md.block(&table(&std::mem::take(&mut self.rows)));
        }
        Ok(())
    }

    /// Составное поле: начало, разделитель (дальше — результат), конец.
    fn fld_char(&mut self, e: &BytesStart) {
        match attr_ns(e, "fldCharType").as_deref() {
            Some("begin") => self.fields.push(Field {
                instr: String::new(),
                link: false,
            }),
            Some("separate") => {
                if let Some(f) = self.fields.last_mut()
                    && !f.link
                    && let Some(u) = hyperlink_instr(&f.instr)
                {
                    f.link = self.para.link_start(&u);
                }
            }
            Some("end") if self.fields.pop().is_some_and(|f| f.link) => self.para.link_end(),
            _ => {}
        }
    }

    /// Свойства абзаца и прогона, пустые элементы текста.
    fn prop(&mut self, name: &str, e: &BytesStart) {
        let top = self.in_p == 1;
        let run = self.in_rpr && !self.in_ppr;
        match name {
            "pStyle" if self.in_ppr && top => self.style = attr_ns(e, "val"),
            "outlineLvl" if self.in_ppr && top => {
                self.outline = attr_ns(e, "val").and_then(|v| v.parse().ok());
            }
            "numId" if self.in_ppr && top => self.num_id = attr_ns(e, "val"),
            "ilvl" if self.in_ppr && top => {
                self.ilvl = attr_ns(e, "val").and_then(|v| v.parse().ok()).unwrap_or(0);
            }
            "b" if run => self.fmt.bold = on(e),
            "i" if run => self.fmt.italic = on(e),
            "strike" | "dstrike" if run => self.fmt.strike = on(e),
            "vanish" if run => self.hidden = on(e),
            "tab" if !self.in_ppr && self.in_p > 0 && !self.hidden => {
                self.para.text(" ", self.fmt);
            }
            "br" | "cr" if self.in_p > 0 && !self.hidden => {
                if attr_ns(e, "type").as_deref() != Some("page") {
                    self.para.brk();
                }
            }
            "noBreakHyphen" if self.in_p > 0 && !self.hidden => self.para.text("-", self.fmt),
            "footnoteReference" | "endnoteReference" => {
                if let Some(id) = attr_ns(e, "id")
                    && self.note_refs.len() < 100_000
                {
                    self.note_refs.insert(id);
                }
            }
            _ => {}
        }
    }

    fn start_p(&mut self) {
        if self.in_p == 0 {
            self.para.clear();
            self.style = None;
            self.outline = None;
            self.num_id = None;
            self.ilvl = 0;
            self.hyperlinks.clear();
            self.simple.clear();
        } else {
            self.para.text(" ", Fmt::default());
        }
        self.in_p += 1;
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
        let level = outline_level(self.outline).or_else(|| {
            self.style
                .as_deref()
                .and_then(|s| self.styles.get(s).copied())
        });
        match level {
            Some(l) => {
                let text = self.para.plain();
                if !text.is_empty() {
                    if l == 0 {
                        self.title_style.get_or_insert_with(|| text.clone());
                        md.heading(1, &text);
                    } else {
                        self.first_heading.get_or_insert_with(|| text.clone());
                        md.heading((l + 1).min(6), &text);
                    }
                }
            }
            None => {
                let text = self.para.render();
                match self.num_id.as_deref() {
                    // `numId = 0` — нумерация снята
                    Some(n) if n != "0" => {
                        let ordered = self.numbering.ordered(n, self.ilvl);
                        md.item(usize::from(self.ilvl), ordered, &text);
                    }
                    _ => md.block(&text),
                }
            }
        }
        self.para.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperlink_instructions() {
        assert_eq!(
            hyperlink_instr(" HYPERLINK \"https://a.b/c\" \\o \"tip\" ").as_deref(),
            Some("https://a.b/c")
        );
        assert_eq!(hyperlink_instr("HYPERLINK \\l \"_Toc1\""), None);
        assert_eq!(hyperlink_instr("PAGEREF _Toc1"), None);
    }
}
