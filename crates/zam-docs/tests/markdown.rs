//! Импорт документа в Markdown (M8.6 §2, §6): преобразование по видам, заголовок из свойств,
//! отказы с причинами, пределы.
//!
//! Образцы собираются в тесте кодом (zip/XML, составной файл OLE, писатель PDF `test_pdf`) —
//! чужих документов и двоичных фикстур в репозитории нет. PDF — через pdfium из
//! `cargo xtask fetch-deps`; без него тесты PDF пропускаются с сообщением, как в `tests/pdf.rs`.

mod common;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::sheets::{XCell, biff8, cfb, grid, ods, sheet_xml, xls, xlsx};
use common::{W, zip_of, zip_with};
use zam_docs::markdown::{note_name, retitle, source_line};
use zam_docs::pdf::{Pdfium, bind, pdf_markdown};
use zam_docs::test_pdf::{Line, Page, build, pdfium_path};
use zam_docs::{
    Converted, ImportKind, Limits, MdOptions, Refusal, TitleSource, import_kind, to_markdown,
};

const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// Вид по содержимому и имени, затем преобразование с умолчаниями.
fn md_of(bytes: &[u8], name: &str) -> Result<Converted, Refusal> {
    md_with(bytes, name, &MdOptions::default(), &Limits::default())
}

fn md_with(
    bytes: &[u8],
    name: &str,
    opts: &MdOptions,
    limits: &Limits,
) -> Result<Converted, Refusal> {
    let kind = import_kind(bytes, name)?;
    to_markdown(kind, bytes, name, opts, limits, later())
}

/// Отношения: (id, тип, цель, внешнее ли).
fn rels(items: &[(&str, &str, &str, bool)]) -> Vec<u8> {
    let mut s =
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="{PKG_REL}">"#);
    for (id, ty, target, ext) in items {
        let mode = if *ext {
            r#" TargetMode="External""#
        } else {
            ""
        };
        s.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{REL}/{ty}" Target="{target}"{mode}/>"#
        ));
    }
    s.push_str("</Relationships>");
    s.into_bytes()
}

fn content_types(main: &str, ct: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="{main}" ContentType="{ct}"/></Types>"#
    )
    .into_bytes()
}

fn core(title: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title><dc:creator>X</dc:creator></cp:coreProperties>"#
    )
    .into_bytes()
}

const DOCX_CT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

/// DOCX: тело, свойство Title (если есть), стили, нумерация, сноски, гиперссылка `rIdL`.
fn docx(body: &str, title: Option<&str>) -> Vec<u8> {
    let styles = format!(
        r#"<w:styles {W}><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style></w:styles>"#
    );
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="20"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="20"/></w:num></w:numbering>"#
    );
    let footnotes = format!(
        r#"<w:footnotes {W}><w:footnote w:id="0"><w:p><w:r><w:t>разделитель</w:t></w:r></w:p></w:footnote><w:footnote w:id="1"><w:p><w:r><w:t>Текст сноски</w:t></w:r></w:p></w:footnote></w:footnotes>"#
    );
    let mut root = vec![("rId1", "officeDocument", "word/document.xml", false)];
    if title.is_some() {
        root.push((
            "rId2",
            "metadata/core-properties",
            "docProps/core.xml",
            false,
        ));
    }
    let mut entries = vec![
        ("[Content_Types].xml", content_types("/word/document.xml", DOCX_CT)),
        ("_rels/.rels", rels(&root)),
        (
            "word/document.xml",
            format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document {W}><w:body>{body}</w:body></w:document>"#)
                .into_bytes(),
        ),
        ("word/styles.xml", styles.into_bytes()),
        ("word/numbering.xml", numbering.into_bytes()),
        ("word/footnotes.xml", footnotes.into_bytes()),
        (
            "word/_rels/document.xml.rels",
            rels(&[
                ("rId1", "styles", "styles.xml", false),
                ("rId2", "numbering", "numbering.xml", false),
                ("rId3", "footnotes", "footnotes.xml", false),
                ("rIdL", "hyperlink", "https://example.org", true),
            ]),
        ),
    ];
    if let Some(t) = title {
        entries.push(("docProps/core.xml", core(t)));
    }
    zip_of(&entries)
}

fn p(text: &str) -> String {
    format!(r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
}

fn styled(style: &str, text: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
}

fn item(num: u32, lvl: u32, text: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{lvl}"/><w:numId w:val="{num}"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
    )
}

#[test]
fn docx_structure_formatting_links_tables_footnotes() {
    let body = [
        styled("Title", "Отчёт за год"),
        styled("Heading1", "Введение"),
        r#"<w:p><w:r><w:t xml:space="preserve">Это </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>важно</w:t></w:r><w:r><w:t xml:space="preserve"> и </w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>курсив</w:t></w:r><w:r><w:t xml:space="preserve">, см. </w:t></w:r><w:hyperlink r:id="rIdL"><w:r><w:t>сайт</w:t></w:r></w:hyperlink><w:del><w:r><w:delText>удалено</w:delText></w:r></w:del><w:r><w:t>.</w:t></w:r></w:p>"#.to_string(),
        item(1, 0, "пункт"),
        item(1, 1, "подпункт"),
        item(2, 0, "первый шаг"),
        r#"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Имя</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Значение</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>a|b</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>1</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#.to_string(),
        r#"<w:p><w:fldSimple w:instr=" HYPERLINK &quot;https://x.org/a&quot; "><w:r><w:t>поле</w:t></w:r></w:fldSimple><w:r><w:drawing/></w:r><w:r><w:t xml:space="preserve"> текст</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#.to_string(),
    ]
    .concat();
    let c = md_of(&docx(&body, Some("Годовой отчёт")), "r.docx").unwrap();
    assert_eq!(c.kind, ImportKind::Docx);
    assert_eq!(c.title, "Годовой отчёт");
    assert_eq!(c.title_source, TitleSource::Document);
    assert_eq!(
        c.markdown,
        "# Годовой отчёт\n\n# Отчёт за год\n\n## Введение\n\n\
         Это **важно** и *курсив*, см. [сайт](https://example.org).\n\n\
         - пункт\n    - подпункт\n1. первый шаг\n\n\
         | Имя | Значение |\n| --- | --- |\n| a\\|b | **1** |\n\n\
         [поле](https://x.org/a) текст\n\n## Сноски\n\n\\[1\\] Текст сноски\n"
    );
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
    assert!(c.warnings[0].contains("изображения"));
}

#[test]
fn docx_title_fallbacks() {
    // без свойства Title — абзац стиля «Название»
    let c = md_of(
        &docx(&[styled("Title", "Название"), p("текст")].concat(), None),
        "a.docx",
    )
    .unwrap();
    assert_eq!(c.title, "Название");
    assert!(c.markdown.starts_with("# Название\n\nтекст"));
    // без него — первый заголовок, он становится `#`
    let c = md_of(
        &docx(&[styled("Heading1", "Глава"), p("текст")].concat(), None),
        "a.docx",
    )
    .unwrap();
    assert_eq!(c.title, "Глава");
    assert_eq!(c.markdown, "# Глава\n\nтекст\n");
    // без заголовков — имя файла
    let c = md_of(&docx(&p("только текст"), None), "мой_отчёт.docx").unwrap();
    assert_eq!(c.title, "мой отчёт");
    assert_eq!(c.title_source, TitleSource::Filename);
    assert_eq!(c.markdown, "# мой отчёт\n\nтолько текст\n");
}

#[test]
fn docx_without_text_is_empty() {
    assert_eq!(
        md_of(&docx("<w:p/>", Some("T")), "e.docx"),
        Err(Refusal::Empty)
    );
}

const P: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

fn pptx() -> Vec<u8> {
    let slide = |title: &str, body: &str, extra: &str| {
        format!(
            r#"<p:sld {P}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="T"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="B"/><p:cNvSpPr/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{body}</a:t></a:r><a:br/><a:r><a:t>вторая строка</a:t></a:r></a:p><a:p><a:r><a:t>третья</a:t></a:r></a:p></p:txBody></p:sp>{extra}</p:spTree></p:cSld></p:sld>"#
        )
        .into_bytes()
    };
    let table = r#"<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>К1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>К2</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#;
    let notes = format!(
        r#"<p:notes {P}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="I"/><p:cNvSpPr/><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="N"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Заметка один</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#
    );
    zip_of(&[
        (
            "[Content_Types].xml",
            content_types(
                "/ppt/presentation.xml",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            ),
        ),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "ppt/presentation.xml", false)])),
        (
            "ppt/presentation.xml",
            format!(r#"<p:presentation {P}><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#).into_bytes(),
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            rels(&[
                ("rId2", "slide", "slides/slide1.xml", false),
                ("rId3", "slide", "slides/slide2.xml", false),
            ]),
        ),
        ("ppt/slides/slide1.xml", slide("Второй", "Текст второго", "")),
        ("ppt/slides/slide2.xml", slide("Первый", "Текст первого", table)),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            rels(&[("rId1", "notesSlide", "../notesSlides/notesSlide1.xml", false)]),
        ),
        ("ppt/notesSlides/notesSlide1.xml", notes.into_bytes()),
    ])
}

#[test]
fn pptx_slides_tables_notes() {
    let c = md_of(&pptx(), "deck.pptx").unwrap();
    assert_eq!(c.kind, ImportKind::Pptx);
    assert_eq!(c.title, "Первый");
    assert_eq!(
        c.markdown,
        "# Первый\n\n## Слайд 1. Первый\n\nТекст первого\\\nвторая строка\n\nтретья\n\n\
         | К1 | К2 |\n| --- | --- |\n\n**Заметки докладчика:**\n\nЗаметка один\n\n\
         ## Слайд 2. Второй\n\nТекст второго\\\nвторая строка\n\nтретья\n"
    );
}

#[test]
fn sheets_xlsx_csv_ods_xls() {
    let book = xlsx(
        &[
            (
                "Люди",
                sheet_xml(None, &grid(&[&["Имя", "Возраст"], &["Аня", "30"]])),
            ),
            ("Пусто", sheet_xml(None, "")),
        ],
        None,
    );
    let c = md_of(&book, "книга.xlsx").unwrap();
    assert_eq!(c.kind, ImportKind::Xlsx);
    assert_eq!(c.title_source, TitleSource::Filename);
    assert_eq!(
        c.markdown,
        "# книга\n\n## Люди\n\n| Имя | Возраст |\n| --- | --- |\n| Аня | 30 |\n"
    );
    let c = md_of(b"a;b\n1;2\n", "data.csv").unwrap();
    assert_eq!(
        c.markdown,
        "# data\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n"
    );
    let o = ods(br#"<table:table table:name="T"><table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row></table:table>"#);
    assert_eq!(
        md_of(&o, "таблица.ods").unwrap().markdown,
        "# таблица\n\n## T\n\n| x |\n| --- |\n"
    );
    let x = xls(
        &[(
            "Лист",
            vec![(0, 0, XCell::Label("y".into())), (1, 0, XCell::Number(5.0))],
        )],
        &[],
    );
    assert_eq!(
        md_of(&x, "a.xls").unwrap().markdown,
        "# a\n\n## Лист\n\n| y |\n| --- |\n| 5 |\n"
    );
}

#[test]
fn sheet_limits_truncate_with_warnings() {
    let rows: Vec<Vec<String>> = (0..5)
        .map(|r| (0..4).map(|c| format!("r{r}c{c}")).collect())
        .collect();
    let refs: Vec<Vec<&str>> = rows
        .iter()
        .map(|r| r.iter().map(String::as_str).collect())
        .collect();
    let refs2: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
    let book = xlsx(&[("Большой", sheet_xml(None, &grid(&refs2)))], None);
    let opts = MdOptions {
        sheet_rows: 2,
        sheet_cols: 2,
        ..MdOptions::default()
    };
    let c = md_with(&book, "b.xlsx", &opts, &Limits::default()).unwrap();
    assert_eq!(
        c.markdown,
        "# b\n\n## Большой\n\n| r0c0 | r0c1 |\n| --- | --- |\n| r1c0 | r1c1 |\n| r2c0 | r2c1 |\n"
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w == "таблица «Большой» обрезана до 2 строк"),
        "{:?}",
        c.warnings
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w == "таблица «Большой» обрезана до 2 столбцов"),
        "{:?}",
        c.warnings
    );
}

/// Поток `SummaryInformation` с заголовком `title` (Windows-1251).
fn summary(title: &str) -> Vec<u8> {
    let (raw, _, _) = encoding_rs::WINDOWS_1251.encode(title);
    let mut body = Vec::new();
    body.extend_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(&1251u16.to_le_bytes());
    body.extend_from_slice(&[0, 0]);
    body.extend_from_slice(&0x1Eu32.to_le_bytes());
    body.extend_from_slice(&(raw.len() as u32 + 1).to_le_bytes());
    body.extend_from_slice(&raw);
    body.push(0);
    while body.len() % 4 != 0 {
        body.push(0);
    }
    let mut sec = Vec::new();
    sec.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
    sec.extend_from_slice(&2u32.to_le_bytes());
    for (id, off) in [(1u32, 24u32), (2, 32)] {
        sec.extend_from_slice(&id.to_le_bytes());
        sec.extend_from_slice(&off.to_le_bytes());
    }
    sec.extend_from_slice(&body);
    let mut out = vec![0xFE, 0xFF, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&[0x11u8; 16]);
    out.extend_from_slice(&48u32.to_le_bytes());
    out.extend_from_slice(&sec);
    out
}

#[test]
fn xls_title_from_summary_information() {
    let wb = biff8(&[("Лист", vec![(0, 0, XCell::Label("z".into()))])], &[]);
    let x = cfb(&[
        ("Workbook", wb),
        ("\u{5}SummaryInformation", summary("Сводка")),
    ]);
    let c = md_of(&x, "a.xls").unwrap();
    assert_eq!(c.title, "Сводка");
    assert!(c.markdown.starts_with("# Сводка\n\n## Лист"));
}

/// Поток `WordDocument` Word 97: FIB и текст по смещению 1024; куски — (`fc` с флагом сжатия,
/// число символов). Поток таблиц `1Table` — `Clx` с этими кусками.
fn word97(flags: u16, nfib: u16, pieces: &[(u32, usize)], text: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut wd = vec![0u8; 1024];
    wd[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
    wd[2..4].copy_from_slice(&nfib.to_le_bytes());
    wd[0x0A..0x0C].copy_from_slice(&(flags | 0x0200).to_le_bytes());
    wd[32..34].copy_from_slice(&14u16.to_le_bytes());
    wd[62..64].copy_from_slice(&22u16.to_le_bytes());
    let total: usize = pieces.iter().map(|(_, n)| n).sum();
    wd[64 + 12..64 + 16].copy_from_slice(&(total as u32).to_le_bytes());
    wd[152..154].copy_from_slice(&0x5Du16.to_le_bytes());
    let mut plc = Vec::new();
    let mut cp = 0u32;
    for (_, n) in pieces {
        plc.extend_from_slice(&cp.to_le_bytes());
        cp += *n as u32;
    }
    plc.extend_from_slice(&cp.to_le_bytes());
    for (fc, _) in pieces {
        plc.extend_from_slice(&[0, 0]);
        plc.extend_from_slice(&fc.to_le_bytes());
        plc.extend_from_slice(&[0, 0]);
    }
    let mut clx = vec![2u8];
    clx.extend_from_slice(&(plc.len() as u32).to_le_bytes());
    clx.extend_from_slice(&plc);
    wd[154 + 264..154 + 268].copy_from_slice(&0u32.to_le_bytes());
    wd[154 + 268..154 + 272].copy_from_slice(&(clx.len() as u32).to_le_bytes());
    wd.extend_from_slice(text);
    (wd, clx)
}

#[test]
fn doc_word97_text_and_title() {
    // кусок 1 — UTF-16 с 1024, кусок 2 — сжатый (Windows-1252) сразу за ним
    let uni: Vec<u8> = "Привет, мир\rВторой абзац\r"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let n1 = uni.len() / 2;
    let ascii = b"Plain caf\xE9\r";
    let fc2 = ((1024 + uni.len()) as u32 * 2) | 0x4000_0000;
    let mut text = uni.clone();
    text.extend_from_slice(ascii);
    let (wd, clx) = word97(0, 0x00C1, &[(1024, n1), (fc2, ascii.len())], &text);
    let doc = cfb(&[
        ("WordDocument", wd),
        ("1Table", clx),
        ("\u{5}SummaryInformation", summary("Письмо")),
    ]);
    let c = md_of(&doc, "письмо.doc").unwrap();
    assert_eq!(c.kind, ImportKind::Doc);
    assert_eq!(c.title, "Письмо");
    assert_eq!(
        c.markdown,
        "# Письмо\n\nПривет, мир\n\nВторой абзац\n\nPlain café\n"
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("форматирование не сохраняется"))
    );
    // зашифрованный и Word 6/95
    let (wd, clx) = word97(0x0100, 0x00C1, &[(1024, n1)], &uni);
    let enc = cfb(&[("WordDocument", wd), ("1Table", clx)]);
    assert_eq!(md_of(&enc, "e.doc"), Err(Refusal::Encrypted));
    let (wd, clx) = word97(0, 0x0065, &[(1024, n1)], &uni);
    let old = cfb(&[("WordDocument", wd), ("1Table", clx)]);
    assert_eq!(md_of(&old, "o.doc"), Err(Refusal::Unsupported));
}

const ODF_NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0""#;

fn odt(body: &str, title: Option<&str>, manifest: &str) -> Vec<u8> {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content {ODF_NS}><office:automatic-styles><style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="T2" style:family="text"><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="P1" style:family="paragraph" style:parent-style-name="Title"/><text:list-style style:name="L1"><text:list-level-style-number text:level="1"/><text:list-level-style-bullet text:level="2"/></text:list-style></office:automatic-styles><office:body><office:text><text:sequence-decls><text:sequence-decl text:name="x"/></text:sequence-decls>{body}</office:text></office:body></office:document-content>"#
    );
    let meta = match title {
        Some(t) => format!(
            r#"<office:document-meta {ODF_NS}><office:meta><dc:title>{t}</dc:title></office:meta></office:document-meta>"#
        ),
        None => format!(r#"<office:document-meta {ODF_NS}><office:meta/></office:document-meta>"#),
    };
    zip_with(
        &[
            (
                "mimetype",
                b"application/vnd.oasis.opendocument.text".to_vec(),
            ),
            ("META-INF/manifest.xml", manifest.as_bytes().to_vec()),
            ("meta.xml", meta.into_bytes()),
            ("content.xml", content.into_bytes()),
        ],
        &["mimetype"],
    )
}

const MANIFEST: &str = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#;

#[test]
fn odt_headings_lists_tables_and_title() {
    let body = r#"<text:p text:style-name="P1">Отчёт о работе</text:p><text:h text:outline-level="1">Раздел</text:h><text:p>Обычный <text:span text:style-name="T1">жирный</text:span> и <text:span text:style-name="T2">курсив</text:span><text:s/><text:a xlink:href="https://a.b/c">ссылка</text:a><text:line-break/>строка<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>сноска</text:p></text:note-body></text:note></text:p><text:list text:style-name="L1"><text:list-item><text:p>один</text:p><text:list><text:list-item><text:p>вложенный</text:p></text:list-item></text:list></text:list-item><text:list-item><text:p>два</text:p></text:list-item></text:list><table:table><table:table-row><table:table-cell><text:p>A</text:p></table:table-cell><table:table-cell><text:p>B</text:p></table:table-cell><table:table-cell table:number-columns-repeated="1000"/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="2"><text:p>x</text:p></table:table-cell></table:table-row></table:table><draw:frame><draw:image/></draw:frame>"#;
    let c = md_of(&odt(body, Some("Заголовок из meta"), MANIFEST), "d.odt").unwrap();
    assert_eq!(c.kind, ImportKind::Odt);
    assert_eq!(c.title, "Заголовок из meta");
    assert_eq!(
        c.markdown,
        "# Заголовок из meta\n\n# Отчёт о работе\n\n## Раздел\n\n\
         Обычный **жирный** и *курсив* [ссылка](https://a.b/c)\\\nстрока\n\n\
         1. один\n    - вложенный\n1. два\n\n| A | B |\n| --- | --- |\n| x | x |\n"
    );
    assert!(c.warnings.iter().any(|w| w.contains("изображения")));
    // без meta — абзац «Title»
    let c = md_of(&odt(body, None, MANIFEST), "d.odt").unwrap();
    assert_eq!(c.title, "Отчёт о работе");
    // зашифрованный
    let enc = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="content.xml"><manifest:encryption-data/></manifest:file-entry></manifest:manifest>"#;
    assert_eq!(
        md_of(&odt(body, None, enc), "d.odt"),
        Err(Refusal::Encrypted)
    );
}

fn epub(encryption: Option<&str>) -> Vec<u8> {
    let opf = r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Книга</dc:title></metadata><manifest><item id="a" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/><item id="b" href="Text/ch%202.xhtml" media-type="application/xhtml+xml"/><item id="css" href="s.css" media-type="text/css"/></manifest><spine><itemref idref="b"/><itemref idref="a"/></spine></package>"#;
    let ch = |h: &str, t: &str| {
        format!(r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>x</title></head><body><h1>{h}</h1><p>{t}</p></body></html>"#)
            .into_bytes()
    };
    let mut entries = vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        (
            "META-INF/container.xml",
            br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec(),
        ),
        ("OEBPS/content.opf", opf.as_bytes().to_vec()),
        ("OEBPS/Text/ch1.xhtml", ch("Глава A", "текст a")),
        ("OEBPS/Text/ch 2.xhtml", ch("Глава B", "текст b")),
    ];
    if let Some(e) = encryption {
        entries.push(("META-INF/encryption.xml", e.as_bytes().to_vec()));
    }
    zip_with(&entries, &["mimetype"])
}

#[test]
fn epub_spine_order_and_drm() {
    let c = md_of(&epub(None), "book.epub").unwrap();
    assert_eq!(c.kind, ImportKind::Epub);
    assert_eq!(c.title, "Книга");
    assert_eq!(
        c.markdown,
        "# Книга\n\n## Глава B\n\nтекст b\n\n## Глава A\n\nтекст a\n"
    );
    // шифрование только шрифтов (обфускация IDPF) — не помеха
    let fonts = r#"<encryption><EncryptedData><CipherData><CipherReference URI="OEBPS/font.otf"/></CipherData></EncryptedData></encryption>"#;
    assert!(md_of(&epub(Some(fonts)), "book.epub").is_ok());
    let drm = r#"<encryption><EncryptedData><CipherData><CipherReference URI="OEBPS/Text/ch1.xhtml"/></CipherData></EncryptedData></encryption>"#;
    assert_eq!(
        md_of(&epub(Some(drm)), "book.epub"),
        Err(Refusal::Encrypted)
    );
}

#[test]
fn text_markdown_html_rtf_code() {
    let c = md_of(
        "Строка один\nстрока два\n\nВторой абзац\n".as_bytes(),
        "notes.txt",
    )
    .unwrap();
    assert_eq!(
        c.markdown,
        "# notes\n\nСтрока один\nстрока два\n\nВторой абзац\n"
    );
    assert!(c.warnings.is_empty());
    let (win, _, _) = encoding_rs::WINDOWS_1251.encode("Привет из старого блокнота");
    let c = md_of(&win, "old.txt").unwrap();
    assert!(c.markdown.contains("Привет из старого блокнота"));
    assert!(c.warnings.iter().any(|w| w.contains("windows-1251")));
    let c = md_of(b"---\ntitle: Mine\n---\n# Other\n\ntext", "n.md").unwrap();
    assert_eq!(c.title, "Mine");
    assert_eq!(c.markdown, "---\ntitle: Mine\n---\n# Other\n\ntext\n");
    let c = md_of(
        b"<html><head><title>T</title></head><body><p>x</p></body></html>",
        "p.html",
    )
    .unwrap();
    assert_eq!(c.markdown, "# T\n\nx\n");
    let c = md_of(
        br"{\rtf1\ansi{\info{\title Doc}}Hello\par World\par}",
        "a.rtf",
    )
    .unwrap();
    assert_eq!(c.title, "Doc");
    assert_eq!(c.markdown, "# Doc\n\nHello\n\nWorld\n");
    let c = md_of(b"{\"a\": 1}\n", "cfg.json").unwrap();
    assert_eq!(c.kind, ImportKind::Code);
    assert_eq!(c.markdown, "# cfg\n\n```json\n{\"a\": 1}\n```\n");
}

#[test]
fn refusals_with_reasons() {
    let cases: &[(&[u8], &str, Refusal)] = &[
        (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", "p.png", Refusal::Image),
        (b"ID3\x04\0\0\0\0\0\0", "s.mp3", Refusal::Audio),
        (b"\0\0\0\x20ftypisom\0\0\x02\0", "v.mp4", Refusal::Video),
        (b"Rar!\x1A\x07\x01\0", "a.rar", Refusal::Archive),
        (b"MZ\x90\0\x03\0\0\0\x04\0", "x.exe", Refusal::Executable),
        (b"\x01\x02\x03\x00\xff", "blob.bin", Refusal::Executable),
        (b"\x01\x02\x03\x00\xff", "blob.dat", Refusal::Unknown),
        (b"", "e.txt", Refusal::Empty),
        (b"   \n\n  ", "e.txt", Refusal::Empty),
    ];
    for (bytes, name, want) in cases {
        assert_eq!(md_of(bytes, name).map(|c| c.kind), Err(*want), "{name}");
        assert!(!want.reason().is_empty());
    }
    // zip без документа — архив, с отсылкой к импорту архива памяти
    let z = zip_of(&[("a.txt", b"x".to_vec())]);
    assert_eq!(import_kind(&z, "a.zip"), Err(Refusal::Archive));
    assert!(Refusal::Archive.reason().contains("Импорт архива"));
    // зашифрованный OOXML лежит в составном файле OLE
    let enc = cfb(&[
        ("EncryptionInfo", vec![4, 0, 4, 0]),
        ("EncryptedPackage", vec![0; 64]),
    ]);
    assert_eq!(import_kind(&enc, "secret.docx"), Err(Refusal::Encrypted));
    // предел размера файла
    let limits = Limits {
        max_bytes: 4,
        ..Limits::default()
    };
    assert_eq!(
        md_with(b"hello world", "a.txt", &MdOptions::default(), &limits).map(|c| c.kind),
        Err(Refusal::TooLarge)
    );
    // повреждённый DOCX (сигнатура zip, каталог испорчен) — «повреждён»
    let mut bad = docx(&p("x"), None);
    let n = bad.len();
    bad.truncate(n - 30);
    assert_eq!(md_of(&bad, "b.docx").map(|c| c.kind), Err(Refusal::Damaged));
}

#[test]
fn note_cap_truncates_at_block() {
    let text: String = (0..200).map(|i| format!("Абзац номер {i}.\n\n")).collect();
    let opts = MdOptions {
        max_bytes: 300,
        ..MdOptions::default()
    };
    let c = md_with(text.as_bytes(), "long.txt", &opts, &Limits::default()).unwrap();
    assert!(c.markdown.len() <= 300 + 64, "{}", c.markdown.len());
    assert!(c.markdown.ends_with(".\n"), "{:?}", c.markdown);
    assert!(c.warnings.iter().any(|w| w.starts_with("текст обрезан")));
}

#[test]
fn retitle_name_and_source_line() {
    let c = md_of(
        &docx(&[styled("Heading1", "Глава"), p("текст")].concat(), None),
        "a.docx",
    )
    .unwrap();
    assert_eq!(
        retitle(&c.markdown, &c.title, "Новый"),
        "# Новый\n\nтекст\n"
    );
    assert_eq!(note_name("Q1/Q2: итоги").as_deref(), Some("Q1-Q2: итоги"));
    assert_eq!(
        source_line("отчёт.docx", "_attachments/0123456789abcdef/отчёт.docx"),
        "Исходный файл: [отчёт.docx](_attachments/0123456789abcdef/отчёт.docx)"
    );
}

/// pdfium привязывается один раз на процесс; `None` — библиотеки нет.
fn lib() -> Option<&'static Pdfium> {
    static LIB: OnceLock<Option<Pdfium>> = OnceLock::new();
    LIB.get_or_init(|| {
        let Some(p) = pdfium_path(env!("CARGO_MANIFEST_DIR")) else {
            eprintln!("pdfium не найден (cargo xtask fetch-deps) — тест PDF пропущен");
            return None;
        };
        Some(bind(&p).expect("pdfium загружается"))
    })
    .as_ref()
}

fn pdf_md(pdf: &[u8]) -> Result<Converted, Refusal> {
    pdf_markdown(
        lib().unwrap(),
        pdf,
        "scan.pdf",
        &MdOptions::default(),
        &Limits::default(),
        later(),
    )
}

#[test]
fn pdf_headings_paragraphs_and_refusals() {
    let Some(_) = lib() else { return };
    let mut first = Page::default();
    first.lines.push(Line {
        x: 72.0,
        y: 720.0,
        size: 22.0,
        text: "Quarterly Report".into(),
    });
    let first = first
        .line(72.0, 680.0, "The first paragraph starts here and")
        .line(72.0, 666.0, "continues on the next line.")
        .line(72.0, 620.0, "A second paragraph after a gap.")
        .line(72.0, 606.0, "With more body text to weigh the size.");
    let pdf = build(&[
        first,
        Page::default().line(72.0, 700.0, "Second page text."),
    ]);
    assert_eq!(import_kind(&pdf, "r.pdf"), Ok(ImportKind::Pdf));
    let c = pdf_md(&pdf).unwrap();
    assert_eq!(c.title, "Quarterly Report");
    assert_eq!(
        c.markdown,
        "# Quarterly Report\n\nThe first paragraph starts here and continues on the next line.\n\n\
         A second paragraph after a gap. With more body text to weigh the size.\n\n\
         Second page text.\n"
    );
    // скан: страницы без текста с изображением
    let scan = build(&[Page::default().image(), Page::default().image()]);
    assert_eq!(pdf_md(&scan).map(|c| c.kind), Err(Refusal::Scan));
    // пустой
    let empty = build(&[Page::default()]);
    assert_eq!(pdf_md(&empty).map(|c| c.kind), Err(Refusal::Empty));
    // часть страниц — сканы: предупреждение
    let mixed = build(&[
        Page::default().line(72.0, 700.0, "Text page."),
        Page::default().image(),
    ]);
    let c = pdf_md(&mixed).unwrap();
    assert!(
        c.warnings.iter().any(|w| w.contains("сканы")),
        "{:?}",
        c.warnings
    );
    // повреждённый
    assert_eq!(
        pdf_md(b"%PDF-1.4 garbage").map(|c| c.kind),
        Err(Refusal::Damaged)
    );
}
