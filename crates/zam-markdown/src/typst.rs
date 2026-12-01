//! Markdown → разметка Typst для PDF заметки (M8.6 §5): тот же разбор comrak с теми же опциями,
//! что у HTML-рендера ([`crate::render`]), — GFM (таблицы, задачи, зачёркивание, автоссылки),
//! сноски, callout Obsidian (`> [!тип]`, общий с рендером разбор маркера) и alert GitHub,
//! вложения `_attachments/<sha16>/<имя>`. Вывод — тело документа из стандартных функций Typst
//! (`heading`, `list`, `enum`, `table`, `raw`, `link`, `image`, `footnote`, `quote`, `block`);
//! страницу, шрифты и стили задаёт вызывающий (`zam-pdf`) своей преамбулой.
//!
//! **Экранирование** **[решение исполнителя M8.6]**. Любой текст заметки выводится строковым
//! литералом Typst `#"…"` ([`typst_string`]): в строке особый смысл есть только у `\` и `"`, поэтому
//! разметка Typst в тексте заметки (`*`, `_`, `#`, `$`, `@`, `<…>`, `//`, `/*`, `--`, `...`, `~`,
//! `=` и `-` в начале строки, `http://` автоссылкой) не срабатывает, а текст попадает в PDF
//! буква в букву (поиск по PDF находит то же, что в заметке). Код Typst из заметки не
//! исполняется: всё, что не текст, пишет сам конвертер. Управляющие символы (кроме табуляции и
//! перевода строки в коде) отбрасываются.
//!
//! **Что во что:**
//! - заголовки H1–H6 → `heading(level: N)` (из них — закладки PDF), frontmatter не выводится;
//! - абзацы, `**жирный**`, `*курсив*`, `~~зачёркнутый~~`, `` `код` `` (моноширинный), жёсткий
//!   перенос, `<br>` → `linebreak()`; прочий сырой HTML не выводится — как в WebUI (рендер без
//!   `unsafe`);
//! - списки → `list`/`enum` (начальный номер, `1)`), пункты задач — квадрат с галочкой;
//! - таблицы GFM → `table` с выравниванием столбцов и жирной шапкой (`table.header`);
//! - блоки кода → `raw(block: true, lang: …)` (подсветка Typst по языку); `mermaid` и `math` —
//!   исходником без подсветки (рисовать диаграммы и формулы — вне M8.6, спецификация §5); формулы
//!   `$…$` — исходником TeX моноширинным шрифтом;
//! - цитата → `quote(block: true)`; callout и alert → блок с цветной полосой и заголовком;
//! - ссылки `http(s)://` и `mailto:` → `link`; вики-ссылки, ссылки на вложения и прочие схемы
//!   — текстом (адреса WebUI в файле не работают);
//! - картинка-вложение → `image` по пути, который даёт [`TypstImages`] (файл кладёт вызывающий);
//!   картинка одна в абзаце — блоком по центру, иначе в строке; не разрешена — подпись курсивом;
//!   внешняя картинка не скачивается — подпись ссылкой;
//! - сноски → `footnote` у первой ссылки, повторные — `footnote(<метка>)`.
//!
//! **Длинные слова в коде** **[решение исполнителя M8.6]**: Typst переносит строки кода только по
//! пробелам, и строка без пробелов длиннее ширины страницы (хэш, base64, URL) ушла бы за поле.
//! В код (блоки и `` `…` ``) после каждых [`CODE_RUN_MAX`] символов без пробела вставляется
//! U+200B (пробел нулевой ширины) — место переноса; при копировании из PDF он остаётся в тексте.
//!
//! **Глубина.** Обход рекурсивный, но не глубже [`TYPST_MAX_DEPTH`] уровней узлов: глубже —
//! текст поддерева одной строкой (итеративный `collect_text`), так что ни обход, ни разбор
//! разметки в Typst не исчерпают стек на `>>>>…` или вложенных списках из тысяч уровней.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use comrak::nodes::{
    AstNode, ListDelimType, ListType, NodeAlert, NodeCodeBlock, NodeLink, NodeList, NodeTable,
    NodeValue, TableAlignment,
};
use comrak::{Arena, parse_document};

use crate::options::comrak_options;
use crate::render::{attachment_ref, key, make_callout};

/// Глубже стольких вложенных узлов поддерево выводится текстом (см. модуль): у Typst предел
/// глубины правил `show` — 64, а каждая цитата — два уровня.
pub const TYPST_MAX_DEPTH: usize = 20;

/// Символов кода без пробела до места переноса U+200B (см. модуль): строка блока кода на A4 —
/// около 88 знаков.
pub const CODE_RUN_MAX: usize = 60;

/// Код с местами переноса: в каждый участок без пробелов длиннее [`CODE_RUN_MAX`] символов
/// после каждых [`CODE_RUN_MAX`] вставлен U+200B.
fn breakable(code: &str) -> Cow<'_, str> {
    let mut run = 0usize;
    let mut out: Option<String> = None;
    for (i, c) in code.char_indices() {
        if c.is_whitespace() {
            run = 0;
        } else {
            if run == CODE_RUN_MAX {
                out.get_or_insert_with(|| code[..i].to_string())
                    .push('\u{200B}');
                run = 0;
            }
            run += 1;
        }
        if let Some(o) = out.as_mut() {
            o.push(c);
        }
    }
    match out {
        Some(o) => Cow::Owned(o),
        None => Cow::Borrowed(code),
    }
}

/// Картинки-вложения для [`to_typst`]: файл, который вызывающий положит в мир Typst.
pub trait TypstImages {
    /// Вложение `_attachments/<sha16>/<имя>` (sha16 — в нижнем регистре, имя декодировано) →
    /// путь файла в мире Typst (`/img/0.png`) или `None` — картинки нет (выводится подпись).
    fn image(&self, sha16: &str, filename: &str) -> Option<String>;
}

/// Без картинок: все вложения выводятся подписями.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoImages;

impl TypstImages for NoImages {
    fn image(&self, _sha16: &str, _filename: &str) -> Option<String> {
        None
    }
}

/// Результат [`to_typst`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypstMarkup {
    /// Тело документа: разметка Typst без преамбулы.
    pub body: String,
    /// Текст первого блока, если это заголовок H1 (frontmatter не считается): совпал с
    /// заголовком заметки — вызывающему не нужен отдельный титул.
    pub leading_h1: Option<String>,
}

/// Markdown заметки → тело документа Typst (см. модуль). Не паникует на любом входе.
pub fn to_typst(src: &str, images: &dyn TypstImages) -> TypstMarkup {
    let arena = Arena::new();
    let options = comrak_options();
    let root = parse_document(&arena, src, &options);

    // callout Obsidian — тот же разбор, что у HTML (маркер снимается, первая строка — заголовок)
    let quotes: Vec<_> = root
        .descendants()
        .filter(|n| matches!(n.data().value, NodeValue::BlockQuote))
        .collect();
    let mut callouts = HashMap::new();
    let mut titles = HashSet::new();
    for bq in quotes {
        if let Some((kind, _fold, title)) = make_callout(&arena, bq) {
            callouts.insert(key(bq), kind);
            titles.insert(key(title));
        }
    }
    let mut notes = HashMap::new();
    for n in root.descendants() {
        if let NodeValue::FootnoteDefinition(d) = &n.data().value {
            notes.entry(d.name.clone()).or_insert(n);
        }
    }
    let leading_h1 = root
        .children()
        .find(|n| !matches!(n.data().value, NodeValue::FrontMatter(_)))
        .filter(|n| matches!(&n.data().value, NodeValue::Heading(h) if h.level == 1))
        .map(|n| n.collect_text().trim().to_string());

    let mut w = Writer {
        images,
        callouts,
        titles,
        notes,
        labels: HashMap::new(),
        out: String::with_capacity(src.len() + src.len() / 2),
        text: String::new(),
        depth: 0,
        in_note: false,
    };
    w.blocks(root, "\n\n");
    w.flush();
    TypstMarkup {
        body: w.out,
        leading_h1,
    }
}

/// Строковый литерал Typst `"…"`: `\` и `"` экранируются, перевод строки и табуляция —
/// `\n` и `\t`, прочие управляющие символы (и `\r`) отбрасываются.
pub fn typst_string(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    push_typst_string(&mut o, s);
    o
}

fn push_typst_string(o: &mut String, s: &str) {
    o.push('"');
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o.push('"');
}

/// Схема ссылки, по которой можно перейти из PDF: `http`, `https`, `mailto`.
fn linkable(url: &str) -> bool {
    let u = url.trim_start().as_bytes();
    let starts = |p: &str| u.len() >= p.len() && u[..p.len()].eq_ignore_ascii_case(p.as_bytes());
    (starts("http://") || starts("https://") || starts("mailto:"))
        && !url.chars().any(char::is_control)
}

/// `<br>`, `<br/>`, `<br />` (без учёта регистра).
fn is_br(html: &str) -> bool {
    let t: String = html
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(t.as_str(), "<br>" | "<br/>")
}

/// Язык блока кода для `raw(lang:)`: первое слово строки info из `[A-Za-z0-9_+#.-]`, не длиннее
/// 32 символов; иначе без языка.
fn code_lang(info: &str) -> Option<&str> {
    let lang = info.split_ascii_whitespace().next()?;
    (lang.len() <= 32
        && lang
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+#.-".contains(&b)))
    .then_some(lang)
}

/// Цвета полосы и фона callout по типу (как в WebUI: синий, зелёный, фиолетовый, оранжевый,
/// красный, серый).
fn callout_colors(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "note" | "info" | "todo" | "abstract" | "summary" | "tldr" => ("#0969da", "#eef5ff"),
        "tip" | "hint" | "success" | "check" | "done" => ("#1a7f37", "#effaf1"),
        "important" | "example" => ("#8250df", "#f6f0ff"),
        "warning" | "attention" | "question" | "help" | "faq" => ("#9a6700", "#fff8e5"),
        "caution" | "danger" | "error" | "bug" | "failure" | "fail" | "missing" => {
            ("#cf222e", "#fff0f0")
        }
        _ => ("#59636e", "#f4f5f6"),
    }
}

struct Writer<'a, 'i> {
    images: &'i dyn TypstImages,
    /// Цитата → тип callout.
    callouts: HashMap<usize, String>,
    /// Абзацы-заголовки callout.
    titles: HashSet<usize>,
    /// Определения сносок по имени.
    notes: HashMap<String, &'a AstNode<'a>>,
    /// Имя сноски → метка Typst её первого вывода.
    labels: HashMap<String, String>,
    out: String,
    /// Текст, ещё не выведенный литералом (соседние текстовые узлы — одной строкой).
    text: String,
    depth: usize,
    /// Внутри сноски: вложенные ссылки на сноски — текстом.
    in_note: bool,
}

impl<'a> Writer<'a, '_> {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.out.push('#');
            push_typst_string(&mut self.out, &self.text);
            self.text.clear();
        }
    }

    /// Готовая разметка (после накопленного текста).
    fn raw(&mut self, s: &str) {
        self.flush();
        self.out.push_str(s);
    }

    fn text(&mut self, s: &str) {
        self.text.push_str(s);
    }

    /// Блоки — дети `parent` через `sep`; frontmatter, определения сносок и сырой HTML не
    /// выводятся.
    fn blocks(&mut self, parent: &'a AstNode<'a>, sep: &str) {
        let mut first = true;
        for child in parent.children() {
            if matches!(
                child.data().value,
                NodeValue::FrontMatter(_)
                    | NodeValue::FootnoteDefinition(_)
                    | NodeValue::HtmlBlock(_)
            ) {
                continue;
            }
            if !first {
                self.raw(sep);
            }
            first = false;
            self.block(child);
        }
    }

    fn block(&mut self, node: &'a AstNode<'a>) {
        if self.depth >= TYPST_MAX_DEPTH {
            let t = node.collect_text();
            self.text(&t);
            return;
        }
        self.depth += 1;
        self.block_inner(node);
        self.depth -= 1;
    }

    fn block_inner(&mut self, node: &'a AstNode<'a>) {
        let value = node.data().value.clone();
        match value {
            NodeValue::Paragraph => match single_image(node) {
                Some(img) => self.image(img, true),
                None => self.inlines(node),
            },
            NodeValue::Heading(h) => {
                self.raw(&format!("#heading(level: {})[", h.level.clamp(1, 6)));
                self.inlines(node);
                self.raw("]");
            }
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
                match self.callouts.get(&key(node)).cloned() {
                    Some(kind) => self.callout(node, &kind),
                    None => {
                        self.raw("#quote(block: true)[");
                        self.blocks(node, "\n\n");
                        self.raw("]");
                    }
                }
            }
            NodeValue::Alert(a) => self.alert(node, &a),
            NodeValue::List(l) => self.list(node, &l),
            NodeValue::CodeBlock(cb) => self.code_block(&cb),
            NodeValue::ThematicBreak => {
                self.raw("#line(length: 100%, stroke: 0.5pt + luma(180))");
            }
            NodeValue::Table(t) => self.table(node, &t),
            NodeValue::FrontMatter(_)
            | NodeValue::FootnoteDefinition(_)
            | NodeValue::HtmlBlock(_) => {}
            // строчный узел на месте блока (не бывает у comrak) и прочие контейнеры — детьми
            v if is_inline(&v) => self.inline(node),
            _ => self.blocks(node, "\n\n"),
        }
    }

    fn inlines(&mut self, parent: &'a AstNode<'a>) {
        for child in parent.children() {
            self.inline(child);
        }
    }

    fn inline(&mut self, node: &'a AstNode<'a>) {
        if self.depth >= TYPST_MAX_DEPTH {
            let t = node.collect_text();
            self.text(&t);
            return;
        }
        self.depth += 1;
        self.inline_inner(node);
        self.depth -= 1;
    }

    fn wrap(&mut self, open: &str, node: &'a AstNode<'a>) {
        self.raw(open);
        self.inlines(node);
        self.raw("]");
    }

    fn inline_inner(&mut self, node: &'a AstNode<'a>) {
        let value = node.data().value.clone();
        match value {
            NodeValue::Text(t) => self.text(&t),
            NodeValue::SoftBreak => self.text(" "),
            NodeValue::LineBreak => self.raw("#linebreak()"),
            NodeValue::Code(c) => {
                self.raw(&format!("#raw({})", typst_string(&breakable(&c.literal))));
            }
            NodeValue::Math(m) => {
                self.raw(&format!("#raw({})", typst_string(&breakable(&m.literal))));
            }
            NodeValue::HtmlInline(h) => {
                if is_br(&h) {
                    self.raw("#linebreak()");
                }
            }
            NodeValue::Raw(s) => self.text(&s),
            NodeValue::Emph => self.wrap("#emph[", node),
            NodeValue::Strong => self.wrap("#strong[", node),
            NodeValue::Strikethrough => self.wrap("#strike[", node),
            NodeValue::Highlight => self.wrap("#highlight[", node),
            NodeValue::Underline | NodeValue::Insert => self.wrap("#underline[", node),
            NodeValue::Superscript => self.wrap("#super[", node),
            NodeValue::Subscript => self.wrap("#sub[", node),
            NodeValue::Link(l) => self.link(node, &l),
            NodeValue::Image(_) => self.image(node, false),
            NodeValue::FootnoteReference(r) => self.footnote(&r.name),
            // вики-ссылка, спойлер, экранирование и прочее — текстом детей
            _ => self.inlines(node),
        }
    }

    fn link(&mut self, node: &'a AstNode<'a>, l: &NodeLink) {
        if attachment_ref(&l.url).is_some() || !linkable(&l.url) {
            return self.inlines(node);
        }
        self.raw(&format!("#link({})[", typst_string(l.url.trim())));
        if node.first_child().is_some() {
            self.inlines(node);
        } else {
            self.text(l.url.trim());
        }
        self.raw("]");
    }

    /// Картинка: вложение — `image` (блоком или в строке), иначе подпись курсивом (внешняя —
    /// ссылкой).
    fn image(&mut self, node: &'a AstNode<'a>, block: bool) {
        let NodeValue::Image(l) = node.data().value.clone() else {
            return;
        };
        let alt = node.collect_text();
        let path = attachment_ref(&l.url)
            .and_then(|(sha16, name)| name.and_then(|name| self.images.image(&sha16, &name)));
        if let Some(path) = path {
            let alt = if alt.trim().is_empty() {
                "none".to_string()
            } else {
                typst_string(alt.trim())
            };
            let img = format!("image({}, alt: {alt})", typst_string(&path));
            if block {
                self.raw(&format!("#align(center, {img})"));
            } else {
                self.raw(&format!("#box({img})"));
            }
            return;
        }
        let caption = if alt.trim().is_empty() {
            l.url
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .to_string()
        } else {
            alt.trim().to_string()
        };
        let caption = format!("[{caption}]");
        if linkable(&l.url) {
            self.raw(&format!("#link({})[#emph[", typst_string(l.url.trim())));
            self.text(&caption);
            self.raw("]]");
        } else {
            self.raw("#emph[");
            self.text(&caption);
            self.raw("]");
        }
    }

    fn footnote(&mut self, name: &str) {
        if self.in_note {
            return self.text(&format!("[^{name}]"));
        }
        if let Some(label) = self.labels.get(name).cloned() {
            return self.raw(&format!("#footnote(<{label}>)"));
        }
        let Some(def) = self.notes.get(name).copied() else {
            return self.text(&format!("[^{name}]"));
        };
        let label = format!("zfn-{}", self.labels.len() + 1);
        self.labels.insert(name.to_string(), label.clone());
        self.raw("#footnote[");
        self.in_note = true;
        self.blocks(def, "\n\n");
        self.in_note = false;
        self.raw(&format!("]<{label}>"));
    }

    fn list(&mut self, node: &'a AstNode<'a>, l: &NodeList) {
        let tight = l.tight;
        if l.list_type == ListType::Ordered {
            let numbering = if l.delimiter == ListDelimType::Paren {
                "\"1)\""
            } else {
                "\"1.\""
            };
            self.raw(&format!(
                "#enum(tight: {tight}, start: {}, numbering: {numbering}",
                l.start
            ));
        } else {
            self.raw(&format!("#list(tight: {tight}"));
        }
        // в плотном списке абзац и вложенный список пункта — без пустой строки
        let sep = if tight { "\n" } else { "\n\n" };
        for item in node.children() {
            self.raw(", [");
            if let NodeValue::TaskItem(t) = &item.data().value {
                self.raw(if t.symbol.is_some() {
                    "#box(width: 0.8em, height: 0.8em, stroke: 0.6pt + luma(90), baseline: 0.1em, \
                     align(center + horizon, text(size: 0.75em, \"\u{2713}\")))#h(0.4em)"
                } else {
                    "#box(width: 0.8em, height: 0.8em, stroke: 0.6pt + luma(90), baseline: 0.1em)\
                     #h(0.4em)"
                });
            }
            self.blocks(item, sep);
            self.raw("]");
        }
        self.raw(")");
    }

    fn code_block(&mut self, cb: &NodeCodeBlock) {
        let lit = cb.literal.strip_suffix('\n').unwrap_or(&cb.literal);
        let lit = lit.strip_suffix('\r').unwrap_or(lit);
        let mut s = String::from("#raw(block: true, ");
        if let Some(lang) = code_lang(&cb.info).filter(|l| !l.eq_ignore_ascii_case("math")) {
            let _ = write!(s, "lang: {}, ", typst_string(lang));
        }
        push_typst_string(&mut s, &breakable(lit));
        s.push(')');
        self.raw(&s);
    }

    fn table(&mut self, node: &'a AstNode<'a>, t: &NodeTable) {
        let n = t.num_columns.max(1);
        let mut s = format!("#table(columns: {n}, align: (");
        for i in 0..n {
            s.push_str(match t.alignments.get(i) {
                Some(TableAlignment::Left) => "left",
                Some(TableAlignment::Center) => "center",
                Some(TableAlignment::Right) => "right",
                _ => "auto",
            });
            s.push_str(", ");
        }
        s.push_str("), ");
        self.raw(&s);
        for row in node.children() {
            let header = matches!(row.data().value, NodeValue::TableRow(true));
            if header {
                self.raw("table.header(");
            }
            let mut cells = 0;
            for cell in row.children().take(n) {
                self.raw(if header { "[#strong[" } else { "[" });
                self.inline_cell(cell);
                self.raw(if header { "]], " } else { "], " });
                cells += 1;
            }
            for _ in cells..n {
                self.raw("[], ");
            }
            if header {
                self.raw("), ");
            }
        }
        self.raw(")");
    }

    /// Ячейка таблицы: её строчные узлы (с учётом глубины).
    fn inline_cell(&mut self, cell: &'a AstNode<'a>) {
        if self.depth >= TYPST_MAX_DEPTH {
            let t = cell.collect_text();
            return self.text(&t);
        }
        self.depth += 1;
        self.inlines(cell);
        self.depth -= 1;
    }

    /// Начало блока callout/alert с цветом по типу; заголовок пишет вызывающий.
    fn callout_open(&mut self, kind: &str) {
        let (stroke, fill) = callout_colors(kind);
        self.raw(&format!(
            "#block(width: 100%, breakable: true, inset: (left: 9pt, right: 8pt, y: 6pt), \
             stroke: (left: 2.5pt + rgb(\"{stroke}\")), fill: rgb(\"{fill}\"))[#text(weight: \
             \"bold\", fill: rgb(\"{stroke}\"))["
        ));
    }

    /// Callout Obsidian: первый абзац (заголовок без маркера) — заголовком, остальное — телом.
    fn callout(&mut self, bq: &'a AstNode<'a>, kind: &str) {
        self.callout_open(kind);
        let mut body = Vec::new();
        for child in bq.children() {
            if self.titles.contains(&key(child)) {
                self.inline_cell(child);
            } else {
                body.push(child);
            }
        }
        self.raw("]");
        for child in body {
            if matches!(
                child.data().value,
                NodeValue::FrontMatter(_)
                    | NodeValue::FootnoteDefinition(_)
                    | NodeValue::HtmlBlock(_)
            ) {
                continue;
            }
            self.raw("\n\n");
            self.block(child);
        }
        self.raw("]");
    }

    /// Alert GitHub `> [!NOTE]`: заголовок — свой или по типу (как в HTML-рендере).
    fn alert(&mut self, node: &'a AstNode<'a>, a: &NodeAlert) {
        let kind = a.alert_type.default_title().to_ascii_lowercase();
        let raw = a.title.as_deref().unwrap_or("");
        let title = raw.strip_prefix(['-', '+']).unwrap_or(raw).trim();
        self.callout_open(&kind);
        if title.is_empty() {
            self.text(a.alert_type.default_title());
        } else {
            self.text(title);
        }
        self.raw("]");
        if node.first_child().is_some() {
            self.raw("\n\n");
            self.blocks(node, "\n\n");
        }
        self.raw("]");
    }
}

/// Абзац из одной картинки (пробелы и переносы вокруг не в счёт) → эта картинка.
fn single_image<'a>(para: &'a AstNode<'a>) -> Option<&'a AstNode<'a>> {
    let mut found = None;
    for c in para.children() {
        match &c.data().value {
            NodeValue::Image(_) if found.is_none() => found = Some(c),
            NodeValue::SoftBreak | NodeValue::LineBreak => {}
            NodeValue::Text(t) if t.trim().is_empty() => {}
            _ => return None,
        }
    }
    found
}

fn is_inline(v: &NodeValue) -> bool {
    matches!(
        v,
        NodeValue::Text(_)
            | NodeValue::SoftBreak
            | NodeValue::LineBreak
            | NodeValue::Code(_)
            | NodeValue::HtmlInline(_)
            | NodeValue::Raw(_)
            | NodeValue::Emph
            | NodeValue::Strong
            | NodeValue::Strikethrough
            | NodeValue::Highlight
            | NodeValue::Insert
            | NodeValue::Superscript
            | NodeValue::Subscript
            | NodeValue::Underline
            | NodeValue::Link(_)
            | NodeValue::Image(_)
            | NodeValue::FootnoteReference(_)
            | NodeValue::Math(_)
            | NodeValue::WikiLink(_)
            | NodeValue::SpoileredText
            | NodeValue::Escaped
            | NodeValue::EscapedTag(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(md: &str) -> String {
        to_typst(md, &NoImages).body
    }

    struct OneImage;
    impl TypstImages for OneImage {
        fn image(&self, sha16: &str, filename: &str) -> Option<String> {
            (sha16 == "0123456789abcdef" && filename == "схема.png").then(|| "/img/0.png".into())
        }
    }

    #[test]
    fn string_literal_escapes() {
        assert_eq!(typst_string(r#"a\b"c"#), r#""a\\b\"c""#);
        assert_eq!(typst_string("x\ny\tz\r\u{0}\u{7}"), r#""x\ny\tz""#);
        assert_eq!(
            typst_string("# * _ $ @ <a> // /* -- ~"),
            "\"# * _ $ @ <a> // /* -- ~\""
        );
    }

    #[test]
    fn headings_paragraphs_and_frontmatter() {
        let t = to_typst(
            "---\ntags: [a]\n---\n# Заголовок\n\nАбзац *раз* **два**.\n## Ниже\n",
            &NoImages,
        );
        assert_eq!(t.leading_h1.as_deref(), Some("Заголовок"));
        assert_eq!(
            t.body,
            "#heading(level: 1)[#\"Заголовок\"]\n\n#\"Абзац \"#emph[#\"раз\"]#\" \"#strong[#\"два\"]#\".\"\n\n#heading(level: 2)[#\"Ниже\"]"
        );
        assert_eq!(to_typst("Текст\n# H\n", &NoImages).leading_h1, None);
    }

    #[test]
    fn typst_markup_in_text_is_literal() {
        let b = body("Цена $5 #тег @user a < b > c = - + // /* */ ~ -- ... `a\"b`\n");
        assert_eq!(
            b,
            "#\"Цена $5 #тег @user a < b > c = - + // /* */ ~ -- ... \"#raw(\"a\\\"b\")"
        );
    }

    #[test]
    fn lists_and_tasks() {
        assert_eq!(
            body("- а\n- б\n  - в\n"),
            "#list(tight: true, [#\"а\"], [#\"б\"\n#list(tight: true, [#\"в\"])])"
        );
        assert_eq!(
            body("3) три\n4) четыре\n"),
            "#enum(tight: true, start: 3, numbering: \"1)\", [#\"три\"], [#\"четыре\"])"
        );
        let b = body("- [x] готово\n- [ ] нет\n");
        assert!(b.contains("\u{2713}"), "{b}");
        assert!(b.contains("#\"готово\""), "{b}");
        assert!(b.contains("#\"нет\""), "{b}");
        // свободный список: абзацы пунктов через пустую строку
        assert_eq!(
            body("1. а\n\n   ещё\n2. б\n"),
            "#enum(tight: false, start: 1, numbering: \"1.\", [#\"а\"\n\n#\"ещё\"], [#\"б\"])"
        );
    }

    #[test]
    fn tables() {
        let b = body("| Имя | Число |\n|:---|---:|\n| а | 1 |\n| б |\n");
        assert_eq!(
            b,
            "#table(columns: 2, align: (left, right, ), table.header([#strong[#\"Имя\"]], \
             [#strong[#\"Число\"]], ), [#\"а\"], [#\"1\"], [#\"б\"], [], )"
        );
    }

    #[test]
    fn code_blocks() {
        assert_eq!(
            body("```rust\nfn main() {\"x\"}\n```\n"),
            "#raw(block: true, lang: \"rust\", \"fn main() {\\\"x\\\"}\")"
        );
        assert_eq!(
            body("```mermaid\ngraph TD; A-->B\n```\n"),
            "#raw(block: true, lang: \"mermaid\", \"graph TD; A-->B\")"
        );
        assert_eq!(body("```math\nx^2\n```\n"), "#raw(block: true, \"x^2\")");
        // язык с недопустимыми символами — без языка
        assert_eq!(body("```a\"b\nx\n```\n"), "#raw(block: true, \"x\")");
        assert_eq!(body("    отступ\n"), "#raw(block: true, \"отступ\")");
    }

    #[test]
    fn links_and_wiki() {
        assert_eq!(
            body("[сайт](https://example.com/a?b=\"c\") и <mailto:a@b.c>"),
            "#link(\"https://example.com/a?b=\\\"c\\\"\")[#\"сайт\"]#\" и \"#link(\"mailto:a@b.c\")[#\"mailto:a@b.c\"]"
        );
        assert_eq!(body("[x](javascript:alert(1))"), "#\"x\"");
        assert_eq!(body("[[Заметка|текст]]"), "#\"текст\"");
        assert_eq!(
            body("[файл](_attachments/0123456789abcdef/a.pdf)"),
            "#\"файл\""
        );
    }

    #[test]
    fn images() {
        let md = "![Схема](_attachments/0123456789ABCDEF/%D1%81%D1%85%D0%B5%D0%BC%D0%B0.png)\n\nТекст ![x](_attachments/0123456789abcdef/схема.png) и ![нет](_attachments/ffffffffffffffff/b.png) ![](https://e.com/p.png)\n";
        let b = to_typst(md, &OneImage).body;
        assert_eq!(
            b,
            "#align(center, image(\"/img/0.png\", alt: \"Схема\"))\n\n#\"Текст \"#box(image(\"/img/0.png\", alt: \"x\"))#\" и \"#emph[#\"[нет]\"]#\" \"#link(\"https://e.com/p.png\")[#emph[#\"[p.png]\"]]"
        );
    }

    #[test]
    fn quotes_callouts_alerts() {
        assert_eq!(body("> цитата\n"), "#quote(block: true)[#\"цитата\"]");
        let b = body("> [!warning] Осторожно\n> текст\n");
        assert!(b.starts_with("#block(width: 100%"), "{b}");
        assert!(b.contains("#\"Осторожно\"]\n\n#\"текст\"]"), "{b}");
        assert!(b.contains("#9a6700"), "{b}");
        let b = body("> [!NOTE]\n> заметка\n");
        assert!(b.contains("#\"Note\"]\n\n#\"заметка\"]"), "{b}");
    }

    #[test]
    fn footnotes() {
        let b = body("Текст[^1] и снова[^1].\n\n[^1]: Сноска *раз*.\n");
        assert_eq!(
            b,
            "#\"Текст\"#footnote[#\"Сноска \"#emph[#\"раз\"]#\".\"]<zfn-1>#\" и снова\"#footnote(<zfn-1>)#\".\""
        );
    }

    #[test]
    fn breaks_and_html() {
        assert_eq!(
            body("a  \nb<br/>c\n"),
            "#\"a\"#linebreak()#\"b\"#linebreak()#\"c\""
        );
        assert_eq!(body("<div>скрыто</div>\n\nтекст\n"), "#\"текст\"");
        assert_eq!(
            body("a\n\n***\n"),
            "#\"a\"\n\n#line(length: 100%, stroke: 0.5pt + luma(180))"
        );
        assert_eq!(body("$x^2$"), "#raw(\"x^2\")");
    }

    #[test]
    fn long_code_runs_get_break_points() {
        let long = "a".repeat(130);
        let b = body(&format!("`{long}` и\n\n```\nx {long}\n```\n"));
        let z = '\u{200B}';
        let want = format!("{}{z}{}{z}{}", &long[..60], &long[60..120], &long[120..]);
        assert!(b.contains(&format!("#raw(\"{want}\")")), "{b}");
        assert!(b.contains(&format!("\"x {want}\")")), "{b}");
        assert_eq!(breakable("короткий код"), "короткий код");
        let cyr = "ж".repeat(61);
        assert_eq!(breakable(&cyr).chars().filter(|c| *c == z).count(), 1);
    }

    #[test]
    fn deep_nesting_is_flattened() {
        let md = ">".repeat(5000) + " глубоко\n";
        let b = body(&md);
        assert!(b.contains("глубоко"));
        assert!(b.matches("#quote(").count() <= TYPST_MAX_DEPTH);
        let md: String = (0..3000)
            .map(|i| format!("{}- п{i}\n", "  ".repeat(i)))
            .collect();
        let b = body(&md);
        assert!(b.contains("п299"));
        assert!(b.matches("#list(").count() <= TYPST_MAX_DEPTH);
    }
}
