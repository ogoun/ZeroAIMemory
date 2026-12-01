//! Импорт документа в заметку Markdown (спецификация M8.6 §2–§3): вид файла, преобразование по
//! видам, заголовок документа, отказы с причинами.
//!
//! Вход — байты файла и его имя; выход — [`Converted`]: Markdown заметки (с заголовком `# …`
//! в начале, кроме Markdown-исходника — он «как есть»), заголовок документа и его источник
//! ([`TitleSource`]), предупреждения по-русски для показа человеку. Либо [`Refusal`] — причина,
//! по которой файл не импортируется.
//!
//! - **Вид** ([`detect`]) — по сигнатуре содержимого, затем по расширению (как
//!   [`crate::sniff`], но шире: ODT, EPUB, RTF, HTML, DOC, Markdown, исходники; изображения,
//!   аудио, видео, архивы, исполняемые — отказ своего вида).
//! - **Преобразование** ([`convert`]; PDF — [`crate::pdf::pdf_markdown`], только в рабочем
//!   процессе `doc-worker`): `docx`, `odt`, `rtf`, `html` (и `epub` на нём же), `doc` (Word
//!   97–2003 через `cfb`), `pptx`, таблицы (`sheet` поверх общего приёма листов), текст и
//!   Markdown (`text`). Лимиты разбора — те же [`crate::Limits`] (zip, XML, ячейки, срок);
//!   Markdown заметки — не больше [`MdOptions::max_bytes`] (дальше — обрезка по блоку и
//!   предупреждение).
//! - **Заголовок** — из свойств документа (`docProps/core.xml`, `meta.xml`, `SummaryInformation`,
//!   `<title>`, `dc:title`, метаданные PDF), иначе первый заголовок документа, иначе имя файла.
//! - **Уровни заголовков.** `#` — заголовок заметки; «Заголовок 1» Word и ODT, глава EPUB, слайд,
//!   лист — `##` и ниже **[решение исполнителя M8.6]**: у HTML-страницы уровни как есть (`<h1>` —
//!   обычно и есть заголовок страницы).
//!
//! Тексты отказов и предупреждений — для человека, без подробностей разборщика (имён частей,
//! строк документа).

mod detect;
mod doc;
mod docx;
mod epub;
mod html;
mod inline;
mod md;
mod odt;
#[cfg(feature = "pdfium")]
pub(crate) mod pdf;
mod pptx;
mod props;
mod rtf;
mod sheet;
mod text;

use std::time::Instant;

pub use detect::detect;
pub(crate) use md::Md;

use crate::ctx::Ctx;
use crate::{DocError, Limits};

/// Вид импортируемого документа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportKind {
    /// Markdown: как есть, frontmatter сохраняется.
    Markdown,
    /// Простой текст: абзацы как есть.
    Text,
    /// Исходник или файл настроек (`.json`, `.yaml`, `.py` …): один блок кода
    /// **[решение исполнителя M8.6]**.
    Code,
    Docx,
    /// Word 97–2003: текст абзацами.
    Doc,
    Odt,
    Rtf,
    Html,
    Pdf,
    Pptx,
    Xlsx,
    Xls,
    Ods,
    Csv,
    Epub,
}

impl ImportKind {
    /// Имя вида для API (`kind` предпросмотра).
    pub fn as_str(self) -> &'static str {
        match self {
            ImportKind::Markdown => "markdown",
            ImportKind::Text => "text",
            ImportKind::Code => "code",
            ImportKind::Docx => "docx",
            ImportKind::Doc => "doc",
            ImportKind::Odt => "odt",
            ImportKind::Rtf => "rtf",
            ImportKind::Html => "html",
            ImportKind::Pdf => "pdf",
            ImportKind::Pptx => "pptx",
            ImportKind::Xlsx => "xlsx",
            ImportKind::Xls => "xls",
            ImportKind::Ods => "ods",
            ImportKind::Csv => "csv",
            ImportKind::Epub => "epub",
        }
    }

    /// Вид по [`ImportKind::as_str`].
    pub fn parse(s: &str) -> Option<ImportKind> {
        ALL_KINDS.into_iter().find(|k| k.as_str() == s)
    }
}

const ALL_KINDS: [ImportKind; 15] = [
    ImportKind::Markdown,
    ImportKind::Text,
    ImportKind::Code,
    ImportKind::Docx,
    ImportKind::Doc,
    ImportKind::Odt,
    ImportKind::Rtf,
    ImportKind::Html,
    ImportKind::Pdf,
    ImportKind::Pptx,
    ImportKind::Xlsx,
    ImportKind::Xls,
    ImportKind::Ods,
    ImportKind::Csv,
    ImportKind::Epub,
];

/// Почему файл не импортируется.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// Изображение (OCR — вне M8.6).
    Image,
    Audio,
    Video,
    /// Архив (zip, rar, 7z, gzip …): для архива памяти — «Импорт архива (.zip)».
    Archive,
    /// Исполняемый файл или библиотека.
    Executable,
    /// Известный, но не поддерживаемый формат документа (`.ppt`, `.odp`, `.vsdx`, `.msg` …).
    Unsupported,
    /// Вид не распознан (двоичный файл).
    Unknown,
    /// Защищён паролем или зашифрован.
    Encrypted,
    /// PDF без текстового слоя.
    Scan,
    /// В документе нет текста.
    Empty,
    /// Больше предела размера.
    TooLarge,
    /// Повреждён или не разобран.
    Damaged,
    /// Разбор не уложился в срок.
    Timeout,
    /// PDF, а pdfium на сервере нет.
    PdfUnavailable,
    /// Сверх предела файлов пакета (решает сервер).
    Batch,
    /// Сбой рабочего процесса разбора (падение, нехватка памяти).
    Failed,
}

impl Refusal {
    /// Машинный код причины (`reason_code` предпросмотра).
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Image => "image",
            Refusal::Audio => "audio",
            Refusal::Video => "video",
            Refusal::Archive => "archive",
            Refusal::Executable => "executable",
            Refusal::Unsupported => "unsupported",
            Refusal::Unknown => "unknown",
            Refusal::Encrypted => "encrypted",
            Refusal::Scan => "scan",
            Refusal::Empty => "empty",
            Refusal::TooLarge => "too_large",
            Refusal::Damaged => "damaged",
            Refusal::Timeout => "timeout",
            Refusal::PdfUnavailable => "pdf_unavailable",
            Refusal::Batch => "batch",
            Refusal::Failed => "failed",
        }
    }

    /// Причина по [`Refusal::code`].
    pub fn from_code(s: &str) -> Option<Refusal> {
        ALL_REFUSALS.into_iter().find(|r| r.code() == s)
    }

    /// Причина для человека (без подробностей разборщика).
    pub fn reason(self) -> &'static str {
        match self {
            Refusal::Image => "изображение: распознавание текста (OCR) пока не поддерживается",
            Refusal::Audio => "аудиофайл: импортируются только текстовые документы",
            Refusal::Video => "видеофайл: импортируются только текстовые документы",
            Refusal::Archive => {
                "архив: для архива памяти — «Импорт архива (.zip)», документы из архива \
                 распакуйте и добавьте по одному"
            }
            Refusal::Executable => "исполняемый или двоичный файл не импортируется",
            Refusal::Unsupported => {
                "этот формат документа не поддерживается — сохраните его как DOCX, PDF, PPTX \
                 или XLSX"
            }
            Refusal::Unknown => "формат не распознан",
            Refusal::Encrypted => {
                "документ защищён паролем или зашифрован — снимите защиту и добавьте снова"
            }
            Refusal::Scan => {
                "PDF без текстового слоя (скан) — нужно распознавание текста (OCR), пока не \
                 поддерживается"
            }
            Refusal::Empty => "в документе нет текста",
            Refusal::TooLarge => "файл больше предела размера",
            Refusal::Damaged => "документ повреждён или не разбирается",
            Refusal::Timeout => "документ не разобран за отведённое время",
            Refusal::PdfUnavailable => "PDF не разбирается: на сервере нет библиотеки pdfium",
            Refusal::Batch => "в одном пакете — не больше 50 файлов: добавьте этот отдельно",
            Refusal::Failed => "разбор документа не удался (сбой рабочего процесса)",
        }
    }

    /// Вид файла для отказа по виду (`kind` предпросмотра): изображение, аудио, видео, архив,
    /// исполняемый, неподдерживаемый, неизвестный; прочие — `None` (вид известен до отказа).
    pub fn kind_label(self) -> Option<&'static str> {
        match self {
            Refusal::Image => Some("image"),
            Refusal::Audio => Some("audio"),
            Refusal::Video => Some("video"),
            Refusal::Archive => Some("archive"),
            Refusal::Executable => Some("executable"),
            Refusal::Unsupported => Some("unsupported"),
            Refusal::Unknown => Some("unknown"),
            _ => None,
        }
    }
}

const ALL_REFUSALS: [Refusal; 16] = [
    Refusal::Image,
    Refusal::Audio,
    Refusal::Video,
    Refusal::Archive,
    Refusal::Executable,
    Refusal::Unsupported,
    Refusal::Unknown,
    Refusal::Encrypted,
    Refusal::Scan,
    Refusal::Empty,
    Refusal::TooLarge,
    Refusal::Damaged,
    Refusal::Timeout,
    Refusal::PdfUnavailable,
    Refusal::Batch,
    Refusal::Failed,
];

impl From<DocError> for Refusal {
    fn from(e: DocError) -> Self {
        match e {
            DocError::TooLarge => Refusal::TooLarge,
            DocError::Unsupported => Refusal::Unsupported,
            DocError::Timeout => Refusal::Timeout,
            DocError::Malformed(_) | DocError::Internal(_) => Refusal::Damaged,
        }
    }
}

/// Откуда заголовок.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleSource {
    /// Свойства или текст документа.
    Document,
    /// Имя файла без расширения.
    Filename,
}

impl TitleSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TitleSource::Document => "document",
            TitleSource::Filename => "filename",
        }
    }
}

/// Пределы Markdown заметки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdOptions {
    /// Markdown заметки, байт: дальше — обрезка по границе блока и предупреждение.
    pub max_bytes: usize,
    /// Строк таблицы листа (без шапки).
    pub sheet_rows: usize,
    /// Столбцов таблицы листа.
    pub sheet_cols: usize,
}

/// Строк листа в таблице Markdown по умолчанию.
pub const SHEET_ROWS: usize = 2000;
/// Столбцов листа в таблице Markdown по умолчанию.
pub const SHEET_COLS: usize = 50;

impl Default for MdOptions {
    fn default() -> Self {
        MdOptions {
            max_bytes: 4 * 1024 * 1024,
            sheet_rows: SHEET_ROWS,
            sheet_cols: SHEET_COLS,
        }
    }
}

/// Документ, преобразованный в Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    pub kind: ImportKind,
    /// Markdown заметки; у всех видов, кроме Markdown, начинается с `# <заголовок>`.
    pub markdown: String,
    /// Заголовок: из документа или имя файла без расширения.
    pub title: String,
    pub title_source: TitleSource,
    /// Предупреждения для человека, без повторов.
    pub warnings: Vec<String>,
}

/// Предупреждение: картинки документа в заметку не переносятся.
pub(crate) const W_IMAGES: &str = "изображения документа не переносятся (исходный файл можно \
                                   сохранить вложением)";
/// Предупреждение: форматирование не сохраняется (RTF, DOC).
pub(crate) const W_PLAIN: &str = "форматирование не сохраняется: перенесён текст абзацами";

/// Предупреждения разбора для человека (без повторов).
#[derive(Debug, Default)]
pub(crate) struct Warnings(Vec<String>);

impl Warnings {
    pub fn push(&mut self, w: impl Into<String>) {
        let w = w.into();
        if !self.0.contains(&w) {
            self.0.push(w);
        }
    }
}

/// Преобразует документ вида `kind` (кроме PDF — [`crate::pdf::pdf_markdown`]) из `bytes` с
/// именем файла `name` в Markdown в пределах `limits`, `opts` и срока `deadline`.
pub fn convert(
    kind: ImportKind,
    bytes: &[u8],
    name: &str,
    opts: &MdOptions,
    limits: &Limits,
    deadline: Instant,
) -> Result<Converted, Refusal> {
    if bytes.len() as u64 > limits.max_bytes {
        return Err(Refusal::TooLarge);
    }
    let mut ctx = Ctx::new(limits, deadline);
    let mut md = Md::new(opts.max_bytes);
    let mut w = Warnings::default();
    let title = match kind {
        ImportKind::Markdown => text::markdown(bytes, &mut md, &mut w),
        ImportKind::Text => {
            if !detect::is_text_ext(name) {
                w.push("вид определён по содержимому: импортирован как простой текст");
            }
            text::plain(bytes, &mut md, &mut w, &mut ctx)
        }
        ImportKind::Code => text::code(bytes, name, &mut md, &mut w),
        ImportKind::Docx => docx::convert(bytes, &mut md, &mut w, &mut ctx)?,
        ImportKind::Doc => doc::convert(bytes, &mut md, &mut w, &mut ctx)?,
        ImportKind::Odt => odt::convert(bytes, &mut md, &mut w, &mut ctx)?,
        ImportKind::Rtf => rtf::convert(bytes, &mut md, &mut w, &mut ctx),
        ImportKind::Html => html::convert_page(bytes, &mut md, &mut w, &mut ctx),
        ImportKind::Epub => epub::convert(bytes, &mut md, &mut w, &mut ctx)?,
        ImportKind::Pptx => pptx::convert(bytes, &mut md, &mut w, &mut ctx)?,
        ImportKind::Xlsx | ImportKind::Xls | ImportKind::Ods | ImportKind::Csv => {
            let t = sheet::convert(kind, bytes, opts, &mut md, &mut w, &mut ctx)?;
            if sheet::encrypted(ctx.warnings()) {
                return Err(Refusal::Encrypted);
            }
            t
        }
        ImportKind::Pdf => return Err(Refusal::PdfUnavailable),
    };
    finish(kind, md, title, name, w, ctx.into_warnings())
}

/// Итог преобразования: обрезка, предупреждения разбора, пустой документ, заголовок и `# …`.
pub(crate) fn finish(
    kind: ImportKind,
    md: Md,
    title: Option<String>,
    name: &str,
    mut w: Warnings,
    parse_warnings: Vec<String>,
) -> Result<Converted, Refusal> {
    let cap = md.cap();
    let (body, truncated) = md.finish();
    for pw in parse_warnings {
        if let Some(t) = parse_warning(&pw) {
            w.push(t);
        }
    }
    if truncated {
        w.push(format!(
            "текст обрезан: документ больше предела заметки ({} КиБ)",
            cap / 1024
        ));
    }
    if !body.chars().any(char::is_alphanumeric) {
        return Err(Refusal::Empty);
    }
    let (title, title_source) = match title.as_deref().and_then(clean_title) {
        Some(t) => (t, TitleSource::Document),
        None => (title_from_filename(name), TitleSource::Filename),
    };
    let markdown = if kind == ImportKind::Markdown {
        body
    } else {
        with_h1(&body, &title)
    };
    Ok(Converted {
        kind,
        markdown,
        title,
        title_source,
        warnings: w.0,
    })
}

/// Предупреждение разбора (`truncated: <лимит>`, `skipped: <часть>`) — для человека.
fn parse_warning(w: &str) -> Option<String> {
    if let Some(l) = w.strip_prefix("truncated: ") {
        return Some(if l == "timeout_ms" {
            "разбор не уложился в срок: импортирована только часть документа".into()
        } else {
            format!("документ разобран не полностью (предел {l})")
        });
    }
    if w.starts_with("skipped: ") {
        return Some("часть документа пропущена (зашифрована или не читается)".into());
    }
    None
}

/// Предел длины заголовка, символов.
pub const TITLE_MAX_CHARS: usize = 200;

/// Заголовок документа: пробельные символы схлопнуты, не длиннее [`TITLE_MAX_CHARS`]; пустой и
/// служебный («Untitled», «Microsoft Word - …», имя файла с расширением документа) — `None`.
pub(crate) fn clean_title(s: &str) -> Option<String> {
    let mut t = String::new();
    for word in s.split_whitespace() {
        if !t.is_empty() {
            t.push(' ');
        }
        t.push_str(word);
    }
    let t: String = t
        .chars()
        .filter(|c| !c.is_control())
        .take(TITLE_MAX_CHARS)
        .collect();
    let low = t.to_lowercase();
    let junk = t.is_empty()
        || !t.chars().any(char::is_alphanumeric)
        || matches!(
            low.as_str(),
            "untitled" | "без названия" | "безымянный" | "document" | "документ" | "title"
        )
        || low.starts_with("microsoft word -")
        || low.starts_with("microsoft powerpoint -")
        || [
            ".doc", ".docx", ".pdf", ".rtf", ".odt", ".ppt", ".pptx", ".xls", ".xlsx",
        ]
        .iter()
        .any(|e| low.ends_with(e));
    (!junk).then_some(t)
}

/// Заголовок из имени файла: без каталога и расширения, `_` — пробел; пустой — «Документ».
pub fn title_from_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = match base.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s,
        _ => base,
    };
    let s = stem.replace('_', " ");
    clean_title_lax(&s).unwrap_or_else(|| "Документ".to_string())
}

/// Как [`clean_title`], но без отсева служебных заголовков (имя файла — выбор человека).
fn clean_title_lax(s: &str) -> Option<String> {
    let t: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(TITLE_MAX_CHARS)
        .collect();
    (!t.is_empty()).then_some(t)
}

/// Текст заголовка ATX (`# …`) без экранирования Markdown — для сравнения с заголовком.
fn heading_text(line: &str) -> Option<(usize, String)> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &line[level..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some((level, inline::unescape(rest.trim())))
}

/// Тексты заголовков равны без учёта регистра и пробелов.
fn same_title(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Markdown с `# <title>` в начале: первый блок — заголовок с тем же текстом — становится им
/// (уровень 1), иначе `# <title>` вставляется перед телом.
fn with_h1(body: &str, title: &str) -> String {
    let h1 = format!("# {}", inline::escape_heading(title));
    let (first, rest) = body.split_once('\n').unwrap_or((body, ""));
    if let Some((_, text)) = heading_text(first)
        && same_title(&text, title)
    {
        let mut out = h1;
        if !rest.is_empty() {
            out.push('\n');
            out.push_str(rest);
        }
        return out;
    }
    let mut out = h1;
    out.push_str("\n\n");
    out.push_str(body);
    out
}

/// Заголовок заметки сменён при импорте (`old` — предложенный, `new` — выбранный человеком):
/// первая строка после frontmatter `# <old>` становится `# <new>`; иначе текст как есть.
pub fn retitle(markdown: &str, old: &str, new: &str) -> String {
    if same_title(old, new) {
        return markdown.to_string();
    }
    let start = text::frontmatter_end(markdown);
    let body = &markdown[start..];
    let lead = body.len() - body.trim_start_matches('\n').len();
    let at = start + lead;
    let line_end = markdown[at..].find('\n').map_or(markdown.len(), |i| at + i);
    match heading_text(&markdown[at..line_end]) {
        Some((1, text)) if same_title(&text, old) => {
            let mut out = String::with_capacity(markdown.len() + new.len());
            out.push_str(&markdown[..at]);
            out.push_str("# ");
            out.push_str(&inline::escape_heading(new));
            out.push_str(&markdown[line_end..]);
            out
        }
        _ => markdown.to_string(),
    }
}

/// Предел имени заметки, байт (сегмент пути узла — до 255 байт).
const NAME_MAX_BYTES: usize = 200;

/// Имя заметки из заголовка: `/` и `\` — «-» (иначе путь разбился бы на папки), управляющие
/// символы — пробел, пробелы схлопнуты, не длиннее 200 байт по границе символа; пустое, `.` и
/// `..` — `None`.
pub fn note_name(title: &str) -> Option<String> {
    let mapped: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let mut name = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.len() > NAME_MAX_BYTES {
        let mut cut = NAME_MAX_BYTES;
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name.truncate(cut);
        let trimmed = name.trim_end().len();
        name.truncate(trimmed);
    }
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

/// Строка ссылки на исходный файл в конце заметки: `Исходный файл: [имя](ссылка)`; `link` —
/// ссылка на вложение (`_attachments/…`, уже закодированная).
pub fn source_line(filename: &str, link: &str) -> String {
    format!(
        "Исходный файл: [{}]({link})",
        inline::escape_link_text(filename)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean_title("  Отчёт \n 2025 "), Some("Отчёт 2025".into()));
        assert_eq!(clean_title("Microsoft Word - отчёт.docx"), None);
        assert_eq!(clean_title("Untitled"), None);
        assert_eq!(clean_title("---"), None);
        assert_eq!(
            title_from_filename("C:\\a\\мой_файл.final.docx"),
            "мой файл.final"
        );
        assert_eq!(title_from_filename(".bashrc"), ".bashrc");
        assert_eq!(title_from_filename(""), "Документ");
    }

    #[test]
    fn h1_is_promoted_or_inserted() {
        assert_eq!(
            with_h1("## Введение\n\nтекст", "Введение"),
            "# Введение\n\nтекст"
        );
        assert_eq!(with_h1("## введение", "Введение"), "# Введение");
        assert_eq!(with_h1("текст", "Заголовок"), "# Заголовок\n\nтекст");
        assert_eq!(
            with_h1("# Другое\n\nтекст", "Т"),
            "# Т\n\n# Другое\n\nтекст"
        );
    }

    #[test]
    fn retitle_replaces_only_matching_h1() {
        assert_eq!(
            retitle("# Старый\n\nтекст", "Старый", "Новый"),
            "# Новый\n\nтекст"
        );
        assert_eq!(
            retitle("# Иной\n\nтекст", "Старый", "Новый"),
            "# Иной\n\nтекст"
        );
        let fm = "---\ntitle: x\n---\n# Старый\nтело";
        assert_eq!(
            retitle(fm, "Старый", "C#"),
            "---\ntitle: x\n---\n# C\\#\nтело"
        );
        assert_eq!(retitle("# Т", "Т", "Т"), "# Т");
    }

    #[test]
    fn note_names() {
        assert_eq!(
            note_name(" Отчёт 2024/2025 "),
            Some("Отчёт 2024-2025".into())
        );
        assert_eq!(note_name("a\\b\tc"), Some("a-b c".into()));
        assert_eq!(note_name(".."), None);
        assert_eq!(note_name("   "), None);
        let long = "я".repeat(300);
        let n = note_name(&long).unwrap();
        assert!(n.len() <= NAME_MAX_BYTES && n.chars().all(|c| c == 'я'));
    }

    #[test]
    fn source_line_escapes_brackets() {
        assert_eq!(
            source_line("a [1].pdf", "_attachments/0123456789abcdef/a%20[1].pdf"),
            "Исходный файл: [a \\[1\\].pdf](_attachments/0123456789abcdef/a%20[1].pdf)"
        );
    }

    #[test]
    fn refusal_codes_round_trip() {
        for r in ALL_REFUSALS {
            assert_eq!(Refusal::from_code(r.code()), Some(r));
            assert!(!r.reason().is_empty());
        }
        for k in ALL_KINDS {
            assert_eq!(ImportKind::parse(k.as_str()), Some(k));
        }
    }
}
