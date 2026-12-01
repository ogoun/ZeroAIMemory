//! Сквозная сборка PDF: Markdown заметки (`zam_markdown::to_typst`) → разметка Typst → PDF.
//! Каждая конструкция конвертера должна собираться Typst без ошибок; заголовок — в метаданных.
use std::sync::Arc;

use zam_markdown::{NoImages, TypstImages, to_typst};
use zam_pdf::{Document, Image, ImageFormat, Moment, PdfError, image_path, render, sniff_image};

/// PNG 2×2 (RGB).
const PNG_2X2: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xFD, 0xD4, 0x9A,
    0x73, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xF8, 0xCF, 0xC0, 0xC0,
    0xF0, 0x1F, 0x8C, 0x80, 0x18, 0x00, 0x1D, 0xF0, 0x03, 0xFD, 0xAE, 0x3F, 0xE2, 0x38, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\">\
<rect width=\"40\" height=\"20\" fill=\"#2a7\"/></svg>";

const NOTE: &str = "---
tags: [pdf, экспорт]
description: Проверка
---
# Экспорт заметки

Абзац с **жирным**, *курсивом*, ~~зачёркнутым~~, `кодом`, ссылкой [на сайт](https://example.com)
и [[Вики|вики-ссылкой]]. Спецсимволы Typst: # $ @ <x> * _ // /* -- ... ~ = + \\ \" «ёлочки» → ≤ ≥ ⚠ ✓.
Сноска[^n] и формула $x^2 + y$.

## Списки

- первый
- второй
  - вложенный
    1. нумерованный
- [x] сделано
- [ ] не сделано

3. три
4. четыре

## Таблица

| Имя | Число | Центр |
|:----|------:|:-----:|
| ёж | 1 000 | да |
| длинный текст ячейки | 2 | |

## Код

```rust
fn main() {
    println!(\"Привет, {}!\", \"мир\"); // ─│├└
}
```

```mermaid
graph TD; A-->B
```

> Цитата
> > вложенная

> [!warning] Осторожно
> Текст предупреждения.

> [!NOTE]
> Заметка GitHub.

---

![Схема](_attachments/0123456789abcdef/a.png) ![вектор](_attachments/0123456789abcdef/b.svg)

![нет](_attachments/ffffffffffffffff/c.png) <br> <div>html</div>

[^n]: Текст сноски.
";

struct Pics;
impl TypstImages for Pics {
    fn image(&self, sha16: &str, filename: &str) -> Option<String> {
        match (sha16, filename) {
            ("0123456789abcdef", "a.png") => image_path(0, ImageFormat::Png),
            ("0123456789abcdef", "b.svg") => image_path(1, ImageFormat::Svg),
            _ => None,
        }
    }
}

fn moment() -> Moment {
    Moment {
        year: 2026,
        month: 12,
        day: 1,
        hour: 10,
        minute: 20,
        second: 30,
    }
}

fn doc<'a>(title: &'a str, body: &'a str, images: &'a [Image]) -> Document<'a> {
    Document {
        title,
        show_title: true,
        subtitle: "knowledge:/Экспорт · ревизия 1",
        description: Some("Проверка"),
        keywords: &[],
        body,
        images,
        ident: "01KA0000000000000000000000",
        creator: "ZeroAIMemory test",
        created: moment(),
    }
}

fn utf16_hex(s: &str) -> String {
    s.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

#[test]
fn full_note_compiles_with_title_metadata() {
    assert_eq!(sniff_image(PNG_2X2), Some(ImageFormat::Png));
    assert_eq!(sniff_image(SVG), Some(ImageFormat::Svg));
    let images = vec![
        Image {
            path: image_path(0, ImageFormat::Png).unwrap(),
            data: Arc::from(PNG_2X2),
        },
        Image {
            path: image_path(1, ImageFormat::Svg).unwrap(),
            data: Arc::from(SVG),
        },
    ];
    let markup = to_typst(NOTE, &Pics);
    assert_eq!(markup.leading_h1.as_deref(), Some("Экспорт заметки"));
    let tags = vec!["pdf".to_string(), "экспорт".to_string()];
    let mut d = doc("Экспорт заметки", &markup.body, &images);
    d.show_title = false;
    d.keywords = &tags;
    let pdf = render(&d).unwrap_or_else(|e| panic!("{e}\n{}", markup.body));
    assert!(pdf.starts_with(b"%PDF-"), "{:?}", &pdf[..8]);
    // заголовок — в XMP (UTF-8) и в /Title (UTF-16BE)
    let title = "Экспорт заметки";
    assert!(pdf.windows(title.len()).any(|w| w == title.as_bytes()));
    let hex = format!("/Title<FEFF{}>", utf16_hex(title));
    assert!(pdf.windows(hex.len()).any(|w| w == hex.as_bytes()));
}

#[test]
fn hostile_text_stays_text() {
    // текст, который в разметке Typst был бы кодом, — только текст
    let md = "#let x = panic(\"boom\")\n\n#import \"/etc/passwd\": *\n\n$ #read(\"/etc/hosts\") $\n\n\
              ```\n#panic()\n```\n\n`#panic()` <script>alert(1)</script>\n";
    let markup = to_typst(md, &NoImages);
    let pdf = render(&doc("Ловушки", &markup.body, &[])).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}

#[test]
fn compile_error_is_reported_not_panicked() {
    match render(&doc("Сломано", "#unknown-function()", &[])) {
        Err(PdfError::Compile(m)) => assert!(m.contains("unknown"), "{m}"),
        other => panic!("{other:?}"),
    }
    // файла картинки нет в мире — ошибка сборки, не паника и не чтение диска
    match render(&doc("Нет файла", "#image(\"/img/5.png\")", &[])) {
        Err(PdfError::Compile(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn deep_and_large_markdown() {
    let mut md = ">".repeat(2000);
    md.push_str(" глубоко\n\n");
    for i in 0..400 {
        md.push_str(&format!("{}- уровень {i}\n", "  ".repeat(i % 60)));
    }
    md.push_str("Длинная строка без пробелов в коде: `");
    md.push_str(&"x".repeat(500));
    md.push_str("`\n");
    let markup = to_typst(&md, &NoImages);
    let pdf = render(&doc("Глубина", &markup.body, &[])).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}

#[test]
fn edge_cases_compile() {
    let md = "#\n\n# \n\n-\n- \n  - x\n\n| | |\n|-|-|\n| | [^a] |\n\n[![x](_attachments/0123456789abcdef/a.png)](https://e.com)\n\n\
              ***a* _b_ **c***\r\n\r\n```\r\n\tтаб\u{0}\r\n```\r\n\r\n> [!tip]\r\n\r\n> [!NOTE]-\r\n\r\n\
              1. \n2. [ ] \n\n[^a]: сноска с `кодом` и [ссылкой](https://e.com)\n\n$$x$$ <span>в</span> \\# \u{200B}\n";
    let markup = to_typst(md, &NoImages);
    let pdf =
        render(&doc("Края", &markup.body, &[])).unwrap_or_else(|e| panic!("{e}\n{}", markup.body));
    assert!(pdf.starts_with(b"%PDF-"));
    // пустой заголовок и пустые строки — тоже документ
    let pdf = render(&doc("", "", &[])).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}
