//! PDF заметки (M8.6 §5): разметка Typst (тело — `zam_markdown::to_typst`, преамбула со
//! страницей и стилями — здесь) → PDF библиотекой Typst в процессе сервера, без внешних программ.
//! PDF настоящий: текст выделяется и ищется (шрифты встраиваются подмножеством с ToUnicode),
//! заголовки — закладки, ссылки кликаются, PDF размечен (tagged), метаданные Title/Lang/Date.
//!
//! **Выбор способа** **[решение исполнителя M8.6]** — Typst 0.15.1 как библиотека (`typst`,
//! `typst-layout`, `typst-pdf`; Apache-2.0). Сравнение (2026-12-01):
//! - **Typst** — полноценная вёрстка: переносы строк по UAX #14, абзацы, списки любой
//!   вложенности, таблицы с переносом через страницы и повтором шапки, сноски, подсветка кода
//!   (syntect), картинки PNG/JPEG/GIF/WebP/SVG с вписыванием в ширину, закладки, ссылки,
//!   кириллица и подстановка шрифтов по глифам. Цена: 121 новый крейт в графе сервера (все
//!   лицензии — в `about.toml accepted`: MIT, Apache-2.0, BSD-2/3, Unicode-3.0, Zlib, CC0, ISC),
//!   крейты Typst в release при `-j 4` собираются около 6,5 мин (release-сборка сервера с ними —
//!   23 мин против 16,5 мин полной сборки без них), исполняемый файл сервера release (Windows) —
//!   с 62,4 до 100,0 МБ (+37,6 МБ, +60 %; из них шрифты — 3,6 МБ; данные ICU, CSL-стили
//!   библиографии, словари переносов и синтаксисы — внутри Typst, отключить их нельзя).
//!   Память сборки — около 330 МБ на 1 МБ разметки, время — 1,7 с на 1 МБ (211 страниц).
//! - **krilla** (MIT/Apache-2.0; на нём стоит `typst-pdf`) — низкоуровневая запись PDF:
//!   шрифты, подмножества, шейпинг, картинки, но без раскладки — переносы строк, разрывы
//!   страниц, таблицы и списки пришлось бы писать самим; качество ниже, работы на порядок больше.
//! - **printpdf 0.13** (MIT) — вёрстка через экспериментальный `azul-layout` (HTML-подмножество)
//!   и системные шрифты `rust-fontconfig`; незрелая, дерево не меньше Typst.
//! - **genpdf 0.2** (Apache-2.0/MIT) — не сопровождается с 2021 г. (printpdf 0.3, rusttype),
//!   без ссылок и закладок, простые таблицы без переноса шапки.
//! - **печать браузером** (страница печати WebUI + «Сохранить как PDF») — без зависимостей, но
//!   не для агентов и CLI (`zam export … --format pdf`), а вид зависит от браузера: крайний
//!   вариант спецификации, не понадобился.
//!
//! **Шрифты** — встроены (`fonts/`, SIL OFL 1.1, `deploy/licenses/PDF-FONTS-OFL.txt`): Noto Sans
//! (4 начертания; латиница, кириллица, греческий) — текст; JetBrains Mono (обычный и жирный;
//! псевдографика, стрелки) — код; Noto Sans Math (стрелки, операторы `≤ ≥ ≈ ≠ −`) и Noto Sans
//! Symbols 2 (`⚠ ✓ ✕ ★ ▶`) — подстановка недостающих глифов. Системные шрифты не читаются —
//! PDF одинаков на любой машине. Нет: эмодзи (цветного шрифта), CJK — вместо них пустые
//! квадраты.
//!
//! **Сервер** вызывает [`render`] в пуле блокирующих задач: сборка идёт в своём пуле rayon на
//! [`THREADS`] потока (Typst распараллеливает раскладку; глобальный пул занял бы все ядра), после
//! неё — `comemo::evict(0)` (кэш мемоизации Typst глобальный и без сброса растёт с каждым
//! документом). Паника внутри Typst перехватывается ([`PdfError::Panic`]). Пути файлов мира
//! Typst — из ограниченного набора ([`image_path`]): `FileId` Typst интернируются на всё время
//! процесса (не больше 65 535), уникальный путь на каждую выгрузку их бы исчерпал.
mod world;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock};

use typst::diag::{SourceDiagnostic, Warned};
use typst::foundations::{Datetime, Smart};
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, Timestamp};

use world::ExportWorld;

/// Потоков пула сборки PDF.
pub const THREADS: usize = 2;
/// Не больше стольких картинок в документе (пути `/img/<0..MAX_IMAGES>.<ext>`).
pub const MAX_IMAGES: usize = 64;
/// Растровая картинка больше стольких пикселей не встраивается (декодирование — до 4 байт на
/// пиксель в памяти): 50 Мп — например, 8660 × 5774.
pub const IMAGE_MAX_PIXELS: u64 = 50_000_000;

/// Формат картинки, который понимает Typst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
}

impl ImageFormat {
    /// Расширение пути в мире Typst (по нему Typst выбирает декодер).
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            ImageFormat::Svg => "svg",
        }
    }
}

/// Формат по сигнатуре содержимого; SVG — текст, который начинается (после BOM и пробелов) с
/// `<?xml`, `<!DOCTYPE svg` или `<svg` и содержит `<svg` в первых 4 КиБ. Иное — `None`.
pub fn sniff_image(data: &[u8]) -> Option<ImageFormat> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    let head = &data[..data.len().min(4096)];
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    let start = head.iter().position(|b| !b.is_ascii_whitespace())?;
    let t = &head[start..];
    let svg_start =
        t.starts_with(b"<?xml") || t.starts_with(b"<!DOCTYPE svg") || t.starts_with(b"<svg");
    (svg_start && head.windows(4).any(|w| w == b"<svg")).then_some(ImageFormat::Svg)
}

/// Растровую картинку можно встроить: заголовок читается и пикселей не больше
/// [`IMAGE_MAX_PIXELS`]. SVG — всегда (размер файла ограничивает вызывающий).
pub fn image_fits(data: &[u8], format: ImageFormat) -> bool {
    if format == ImageFormat::Svg {
        return true;
    }
    imagesize::blob_size(data).is_ok_and(|s| {
        (s.width as u64).saturating_mul(s.height as u64) <= IMAGE_MAX_PIXELS
            && s.width > 0
            && s.height > 0
    })
}

/// Путь `index`-й картинки в мире Typst (`/img/<index>.<ext>`); `index` не меньше
/// [`MAX_IMAGES`] — `None`.
pub fn image_path(index: usize, format: ImageFormat) -> Option<String> {
    (index < MAX_IMAGES).then(|| format!("/img/{index}.{}", format.ext()))
}

/// Картинка документа: путь из [`image_path`] и байты файла (общие: мир Typst их не копирует).
#[derive(Debug, Clone)]
pub struct Image {
    pub path: String,
    pub data: Arc<[u8]>,
}

/// Момент сборки (UTC) — дата создания в метаданных PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Документ для [`render`].
#[derive(Debug, Clone)]
pub struct Document<'a> {
    /// Заголовок заметки: Title метаданных, титул и колонтитул со второй страницы.
    pub title: &'a str,
    /// Крупный титул над текстом; `false` — текст сам начинается таким заголовком H1.
    pub show_title: bool,
    /// Строка под титулом (пространство, путь, ревизия, дата) мелким серым.
    pub subtitle: &'a str,
    /// Описание (Subject метаданных).
    pub description: Option<&'a str>,
    /// Ключевые слова метаданных (теги заметки).
    pub keywords: &'a [String],
    /// Тело — разметка Typst (`zam_markdown::to_typst`).
    pub body: &'a str,
    pub images: &'a [Image],
    /// Устойчивый идентификатор документа (id заметки): из него — `/ID` PDF.
    pub ident: &'a str,
    /// Creator метаданных (`ZeroAIMemory <версия>`).
    pub creator: &'a str,
    pub created: Moment,
}

/// Ошибка сборки PDF.
#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    /// Разметка не собралась (ошибка конвертера или битая картинка): первые сообщения Typst.
    #[error("сборка Typst: {0}")]
    Compile(String),
    /// Вывод PDF не удался.
    #[error("вывод PDF: {0}")]
    Export(String),
    /// Паника внутри Typst (перехвачена).
    #[error("паника при сборке PDF")]
    Panic,
}

/// Строковый литерал Typst (тот же, что у конвертера: `\` и `"` экранированы, управляющие
/// символы, кроме перевода строки и табуляции, отброшены).
fn lit(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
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
    o
}

/// Шрифты текста и кода: основной и подстановка недостающих глифов (см. модуль).
const TEXT_FONTS: &str =
    "(\"Noto Sans\", \"Noto Sans Math\", \"Noto Sans Symbols 2\", \"JetBrains Mono\")";
const CODE_FONTS: &str =
    "(\"JetBrains Mono\", \"Noto Sans Math\", \"Noto Sans Symbols 2\", \"Noto Sans\")";

/// Полный исходник Typst: преамбула (документ, страница, стили), титул и тело.
pub fn source(doc: &Document<'_>) -> String {
    let title = lit(doc.title);
    let mut s = String::with_capacity(doc.body.len() + 4096);
    s.push_str("#set document(title: ");
    s.push_str(&title);
    if let Some(d) = doc.description.filter(|d| !d.trim().is_empty()) {
        s.push_str(", description: ");
        s.push_str(&lit(d.trim()));
    }
    s.push_str(", keywords: (");
    for k in doc.keywords.iter().filter(|k| !k.trim().is_empty()) {
        s.push_str(&lit(k.trim()));
        s.push_str(", ");
    }
    s.push_str("))\n");
    s.push_str(&format!(
        "#set page(paper: \"a4\", margin: (x: 18mm, top: 18mm, bottom: 20mm), numbering: \"1 / 1\", \
         number-align: center, header: context {{ if counter(page).get().first() > 1 {{ \
         align(right, text(size: 8pt, fill: luma(130), {title})) }} }})\n"
    ));
    s.push_str(&format!(
        "#set text(font: {TEXT_FONTS}, size: 10.5pt, lang: \"ru\", hyphenate: false)\n"
    ));
    s.push_str(&format!(
        // без лигатур JetBrains Mono (`calt`): `-->` в коде — три знака, а не стрелка
        "#show raw: set text(font: {CODE_FONTS}, size: 9pt, ligatures: false, features: (calt: 0))\n"
    ));
    s.push_str(PREAMBLE);
    s.push_str("#block(below: 1.4em)[");
    if doc.show_title {
        s.push_str(&format!(
            "#text(size: 1.9em, weight: \"bold\", {title})#v(0.35em, weak: true)#linebreak()"
        ));
    }
    s.push_str(&format!(
        "#text(size: 0.85em, fill: luma(110), {})]\n\n",
        lit(doc.subtitle)
    ));
    s.push_str(doc.body);
    s.push('\n');
    s
}

/// Стили, общие для всех документов (после `set page`/`set text`).
const PREAMBLE: &str = concat!(
    "#set par(leading: 0.65em, spacing: 1em, justify: false)\n",
    "#show heading: set block(above: 1.4em, below: 0.75em)\n",
    "#show heading.where(level: 1): set text(size: 1.5em)\n",
    "#show heading.where(level: 2): set text(size: 1.3em)\n",
    "#show heading.where(level: 3): set text(size: 1.15em)\n",
    "#show raw.where(block: true): it => block(width: 100%, fill: luma(246), stroke: 0.5pt + luma(222), \
     inset: (x: 8pt, y: 7pt), radius: 3pt, breakable: true, it)\n",
    "#show raw.where(block: false): it => box(fill: luma(240), inset: (x: 2pt), outset: (y: 2pt), \
     radius: 2pt, it)\n",
    "#show link: set text(fill: rgb(\"#0b5cad\"))\n",
    "#show quote.where(block: true): it => block(width: 100%, breakable: true, stroke: (left: 2pt + \
     luma(190)), inset: (left: 10pt, y: 3pt), text(fill: luma(70), it.body))\n",
    "#set table(stroke: 0.5pt + luma(180), inset: (x: 6pt, y: 4pt))\n",
    "#show table: set text(size: 0.95em)\n",
    "#set list(indent: 0.3em, body-indent: 0.5em)\n",
    "#set enum(indent: 0.3em, body-indent: 0.5em)\n",
    "#show footnote.entry: set text(size: 0.85em)\n",
);

/// Пул сборки на [`THREADS`] потока; не создался — глобальный пул rayon.
static POOL: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(THREADS)
        .thread_name(|i| format!("zam-pdf-{i}"))
        .build()
        .ok()
});

/// Собирает PDF (CPU и память — вызывать в пуле блокирующих задач; см. модуль).
pub fn render(doc: &Document<'_>) -> Result<Vec<u8>, PdfError> {
    let src = source(doc);
    let world = ExportWorld::new(src, doc.images, doc.created);
    let options = PdfOptions {
        ident: Smart::Custom(doc.ident.to_string()),
        creator: Smart::Custom(Some(doc.creator.to_string())),
        timestamp: datetime(doc.created).map(Timestamp::new_utc),
        ..PdfOptions::default()
    };
    let run = || compile(&world, &options);
    let out = catch_unwind(AssertUnwindSafe(|| match POOL.as_ref() {
        Some(pool) => pool.install(run),
        None => run(),
    }));
    // кэш мемоизации Typst — глобальный: без сброса растёт с каждым документом
    comemo::evict(0);
    out.unwrap_or(Err(PdfError::Panic))
}

fn compile(world: &ExportWorld, options: &PdfOptions) -> Result<Vec<u8>, PdfError> {
    let Warned { output, .. } = typst::compile::<PagedDocument>(world);
    let doc = output.map_err(|e| PdfError::Compile(diagnostics(world, &e)))?;
    typst_pdf::pdf(&doc, options).map_err(|e| PdfError::Export(diagnostics(world, &e)))
}

/// Первые пять сообщений Typst с байтовым диапазоном в исходнике (для журнала).
fn diagnostics(world: &ExportWorld, e: &[SourceDiagnostic]) -> String {
    e.iter()
        .take(5)
        .map(|d| match typst::WorldExt::range(world, d.span) {
            Some(r) => format!("{} (байты {}..{})", d.message, r.start, r.end),
            None => d.message.to_string(),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn datetime(m: Moment) -> Option<Datetime> {
    Datetime::from_ymd_hms(m.year, m.month, m.day, m.hour, m.minute, m.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_formats() {
        assert_eq!(
            sniff_image(b"\x89PNG\r\n\x1a\nxxxx"),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(sniff_image(b"GIF89a...."), Some(ImageFormat::Gif));
        assert_eq!(
            sniff_image(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            sniff_image(b"\xEF\xBB\xBF  <?xml version=\"1.0\"?><svg xmlns=\"\"/>"),
            Some(ImageFormat::Svg)
        );
        assert_eq!(sniff_image(b"<svg width=\"1\"/>"), Some(ImageFormat::Svg));
        assert_eq!(sniff_image(b"<?xml version=\"1.0\"?><html/>"), None);
        assert_eq!(sniff_image(b"%PDF-1.7"), None);
        assert_eq!(sniff_image(b""), None);
    }

    #[test]
    fn image_paths_are_bounded() {
        assert_eq!(
            image_path(0, ImageFormat::Png).as_deref(),
            Some("/img/0.png")
        );
        assert_eq!(
            image_path(MAX_IMAGES - 1, ImageFormat::Svg).as_deref(),
            Some("/img/63.svg")
        );
        assert_eq!(image_path(MAX_IMAGES, ImageFormat::Png), None);
    }

    #[test]
    fn literal_escapes() {
        assert_eq!(lit("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\"");
    }
}
