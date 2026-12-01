//! Вид импортируемого файла (M8.6 §2): сигнатура содержимого, затем расширение.
//!
//! Порядок: zip (OOXML по `[Content_Types].xml` — как [`crate::sniff`]; ODT, ODS, EPUB по
//! `mimetype`; прочий zip — архив) → составной документ OLE (Word 97–2003 — поток
//! `WordDocument`, Excel — `Workbook`, зашифрованный OOXML — `EncryptedPackage`, PowerPoint 97 —
//! не поддерживается) → `%PDF-` → `{\rtf` → сигнатуры изображений, аудио, видео, архивов,
//! исполняемых → расширения таких файлов (SVG, обрезанные файлы) → текстовые виды по расширению
//! (Markdown, текст, CSV/TSV, HTML, исходники); текстовое содержимое с неизвестным
//! расширением — текст (HTML — по `<!doctype html`/`<html`), двоичное — «формат не распознан».

use std::io::{Cursor, Read};

use super::{ImportKind, Refusal};
use crate::Limits;
use crate::cfb::Cfb;
use crate::ctx::Ctx;
use crate::ooxml::{ZipCheck, open_archive, zip_directory_of};

const OLE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// Окно поиска `%PDF-` (как у [`crate::sniff`]).
const PDF_WINDOW: usize = 1024;
/// Окно проверки текста.
const TEXT_WINDOW: usize = 64 * 1024;

/// Расширение имени в нижнем регистре.
pub(crate) fn ext_of(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Расширения простого текста из таблицы §2.
const TEXT_EXT: &[&str] = &["txt", "text", "log"];
/// Исходники и файлы настроек — один блок кода **[решение исполнителя M8.6]**.
const CODE_EXT: &[&str] = &[
    "json",
    "jsonl",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "xml",
    "sql",
    "sh",
    "bash",
    "zsh",
    "ps1",
    "bat",
    "cmd",
    "py",
    "rs",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "go",
    "java",
    "kt",
    "kts",
    "c",
    "h",
    "cpp",
    "hpp",
    "cc",
    "cs",
    "rb",
    "php",
    "swift",
    "scala",
    "lua",
    "pl",
    "r",
    "css",
    "scss",
    "dockerfile",
    "gradle",
    "proto",
    "graphql",
    "tf",
    "vue",
    "svelte",
];

/// Имя файла — простой текст по расширению (иначе вид «текст» определён по содержимому).
pub(crate) fn is_text_ext(name: &str) -> bool {
    TEXT_EXT.contains(&ext_of(name).as_str())
}

/// Язык блока кода по расширению (`yml` → `yaml` и т. п.).
pub(crate) fn code_lang(name: &str) -> String {
    let e = ext_of(name);
    match e.as_str() {
        "yml" => "yaml".into(),
        "jsonl" => "json".into(),
        "sh" | "bash" | "zsh" => "bash".into(),
        "ps1" => "powershell".into(),
        "bat" | "cmd" => "bat".into(),
        "py" => "python".into(),
        "rs" => "rust".into(),
        "js" | "mjs" | "cjs" => "javascript".into(),
        "ts" => "typescript".into(),
        "kt" | "kts" => "kotlin".into(),
        "cc" | "hpp" => "cpp".into(),
        "h" => "c".into(),
        "cs" => "csharp".into(),
        "rb" => "ruby".into(),
        "pl" => "perl".into(),
        "tf" => "hcl".into(),
        _ => e,
    }
}

/// Вид файла `name` с содержимым `bytes`: поддерживаемый — `Ok`, иначе причина отказа.
pub fn detect(bytes: &[u8], name: &str) -> Result<ImportKind, Refusal> {
    let ext = ext_of(name);
    if bytes.is_empty() {
        return Err(Refusal::Empty);
    }
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        return zip_kind(bytes, &ext);
    }
    if bytes.starts_with(&OLE) {
        return ole_kind(bytes, &ext);
    }
    let text = looks_text(bytes);
    let head = &bytes[..bytes.len().min(PDF_WINDOW)];
    // текстовый файл с упоминанием `%PDF-` (заметка о PDF) — текст; PDF — только с начала
    let pdf = if text {
        bytes.trim_ascii_start().starts_with(b"%PDF-")
    } else {
        head.windows(5).any(|w| w == b"%PDF-")
    };
    if pdf {
        return Ok(ImportKind::Pdf);
    }
    let unbom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if unbom.trim_ascii_start().starts_with(b"{\\rtf") {
        return Ok(ImportKind::Rtf);
    }
    if let Some(r) = binary_signature(bytes, &ext, text) {
        return Err(r);
    }
    if let Some(r) = refused_ext(&ext) {
        return Err(r);
    }
    if !text {
        return Err(Refusal::Unknown);
    }
    Ok(match ext.as_str() {
        "md" | "markdown" | "mdown" | "mkd" | "mdwn" => ImportKind::Markdown,
        "csv" | "tsv" => ImportKind::Csv,
        "html" | "htm" | "xhtml" | "xht" => ImportKind::Html,
        e if TEXT_EXT.contains(&e) => ImportKind::Text,
        e if CODE_EXT.contains(&e) => ImportKind::Code,
        _ if looks_html(bytes) => ImportKind::Html,
        _ => ImportKind::Text,
    })
}

/// Текст: UTF-16 с BOM; UTF-8 (с BOM или без) без нулевых байтов в начале; иначе однобайтовая
/// кодировка без управляющих символов, кроме `\t`, `\n`, `\r`, `\f`, `\x1A`.
pub(crate) fn looks_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let head = &b[..b.len().min(TEXT_WINDOW)];
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) if e.error_len().is_none() && head.len() < b.len() => true,
        Err(_) => head
            .iter()
            .all(|&c| c >= 0x20 || matches!(c, b'\t' | b'\n' | b'\r' | 0x0B | 0x0C | 0x1A)),
    }
}

/// Начало файла — HTML-документ.
fn looks_html(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let head = String::from_utf8_lossy(&b[..b.len().min(1024)]).to_ascii_lowercase();
    let h = head.trim_start();
    h.starts_with("<!doctype html") || h.starts_with("<html")
}

/// Zip: документ по `[Content_Types].xml` или `mimetype`, иначе архив. Испорченный zip с
/// расширением документа — вид по расширению (разбор даст «повреждён»).
fn zip_kind(bytes: &[u8], ext: &str) -> Result<ImportKind, Refusal> {
    let by_ext = || match ext {
        "docx" | "docm" | "dotx" | "dotm" => Ok(ImportKind::Docx),
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => Ok(ImportKind::Pptx),
        "xlsx" | "xlsm" | "xltx" | "xltm" => Ok(ImportKind::Xlsx),
        "ods" | "ots" => Ok(ImportKind::Ods),
        "odt" | "ott" => Ok(ImportKind::Odt),
        "epub" => Ok(ImportKind::Epub),
        _ => Err(Refusal::Archive),
    };
    match zip_directory_of(bytes, &Limits::default()) {
        Ok(ZipCheck::Fits(_)) => {}
        Err(_) => return by_ext(),
        // каталог сверх лимитов: не документ
        Ok(_) => return Err(Refusal::Archive),
    }
    let Ok(mut zip) = open_archive(Cursor::new(bytes)) else {
        return by_ext();
    };
    if zip.index_for_name("[Content_Types].xml").is_some() {
        return match crate::sniff::sniff(bytes, &format!("x.{ext}")) {
            Some(crate::DocKind::Docx) => Ok(ImportKind::Docx),
            Some(crate::DocKind::Pptx) => Ok(ImportKind::Pptx),
            Some(crate::DocKind::Xlsx) => Ok(ImportKind::Xlsx),
            // прочий OPC: XPS, VSDX, …
            _ => Err(Refusal::Unsupported),
        };
    }
    let mime = match zip.by_name("mimetype") {
        Ok(f) => {
            let mut s = Vec::new();
            let _ = f.take(256).read_to_end(&mut s);
            String::from_utf8_lossy(&s).trim().to_string()
        }
        Err(_) => String::new(),
    };
    match mime.as_str() {
        "application/vnd.oasis.opendocument.text"
        | "application/vnd.oasis.opendocument.text-template" => Ok(ImportKind::Odt),
        "application/vnd.oasis.opendocument.spreadsheet"
        | "application/vnd.oasis.opendocument.spreadsheet-template" => Ok(ImportKind::Ods),
        "application/epub+zip" => Ok(ImportKind::Epub),
        m if m.starts_with("application/vnd.oasis.opendocument.") => Err(Refusal::Unsupported),
        _ if zip.index_for_name("META-INF/container.xml").is_some() && ext == "epub" => {
            Ok(ImportKind::Epub)
        }
        _ => Err(Refusal::Archive),
    }
}

/// Составной документ OLE: потоки верхнего уровня.
fn ole_kind(bytes: &[u8], ext: &str) -> Result<ImportKind, Refusal> {
    let limits = Limits::default();
    let mut ctx = Ctx::new(
        &limits,
        std::time::Instant::now() + std::time::Duration::from_secs(10),
    );
    let Ok(cfb) = Cfb::open(bytes, &mut ctx) else {
        return match ext {
            "doc" | "dot" => Ok(ImportKind::Doc),
            "xls" | "xlt" => Ok(ImportKind::Xls),
            _ => Err(Refusal::Damaged),
        };
    };
    if cfb.find(&["EncryptedPackage"]).is_some() {
        return Err(Refusal::Encrypted);
    }
    if cfb.find(&["WordDocument"]).is_some() {
        return Ok(ImportKind::Doc);
    }
    if cfb.find(&["Workbook", "Book"]).is_some() {
        return Ok(ImportKind::Xls);
    }
    Err(Refusal::Unsupported)
}

/// Отказ по сигнатуре: изображения, аудио, видео, архивы, исполняемые.
fn binary_signature(b: &[u8], ext: &str, text: bool) -> Option<Refusal> {
    let at = |i: usize, s: &[u8]| b.get(i..i + s.len()) == Some(s);
    if crate::sniff_image(b).is_some()
        || at(0, b"BM") && !text
        || at(0, b"II*\0")
        || at(0, b"MM\0*")
        || at(0, b"8BPS")
        || at(0, &[0, 0, 1, 0]) && ext == "ico"
    {
        return Some(Refusal::Image);
    }
    if at(4, b"ftyp") {
        let brand = b.get(8..12).unwrap_or_default();
        return Some(match brand {
            b"heic" | b"heix" | b"heif" | b"mif1" | b"msf1" | b"avif" | b"avis" => Refusal::Image,
            b"M4A " | b"M4B " | b"M4P " => Refusal::Audio,
            _ => Refusal::Video,
        });
    }
    if at(0, b"ID3")
        || at(0, b"fLaC")
        || at(0, b"OggS")
        || at(0, b"RIFF") && at(8, b"WAVE")
        || at(0, b"FORM") && at(8, b"AIFF")
        || at(0, b"#!AMR")
        || (b.len() > 2 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0 && !text && ext == "mp3")
    {
        return Some(Refusal::Audio);
    }
    if at(0, b"RIFF") && at(8, b"AVI ")
        || at(0, &[0x1A, 0x45, 0xDF, 0xA3])
        || at(0, b"FLV")
        || at(0, &[0, 0, 1, 0xBA])
        || at(0, &[0x30, 0x26, 0xB2, 0x75])
    {
        return Some(if matches!(ext, "wma") {
            Refusal::Audio
        } else {
            Refusal::Video
        });
    }
    if at(0, b"Rar!\x1A\x07")
        || at(0, &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C])
        || at(0, &[0x1F, 0x8B])
        || at(0, b"BZh") && !text
        || at(0, &[0xFD, b'7', b'z', b'X', b'Z', 0])
        || at(0, &[0x28, 0xB5, 0x2F, 0xFD])
        || at(0, b"MSCF")
        || at(257, b"ustar")
    {
        return Some(Refusal::Archive);
    }
    if !text
        && (at(0, b"MZ")
            || at(0, b"\x7FELF")
            || at(0, &[0xFE, 0xED, 0xFA, 0xCE])
            || at(0, &[0xFE, 0xED, 0xFA, 0xCF])
            || at(0, &[0xCE, 0xFA, 0xED, 0xFE])
            || at(0, &[0xCF, 0xFA, 0xED, 0xFE])
            || at(0, &[0xCA, 0xFE, 0xBA, 0xBE])
            || at(0, b"\0asm"))
    {
        return Some(Refusal::Executable);
    }
    None
}

/// Отказ по расширению (сигнатура не распознана: SVG, обрезанные файлы, текстовые форматы
/// неподдерживаемых документов).
fn refused_ext(ext: &str) -> Option<Refusal> {
    Some(match ext {
        "png" | "jpg" | "jpeg" | "jpe" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic"
        | "heif" | "avif" | "ico" | "svg" | "svgz" | "psd" | "raw" | "cr2" | "nef" | "dng"
        | "jfif" => Refusal::Image,
        "mp3" | "wav" | "flac" | "ogg" | "oga" | "m4a" | "aac" | "wma" | "opus" | "aiff"
        | "aif" | "amr" | "mid" | "midi" => Refusal::Audio,
        "mp4" | "m4v" | "mov" | "avi" | "mkv" | "webm" | "wmv" | "flv" | "mpg" | "mpeg" | "3gp"
        | "ogv" => Refusal::Video,
        "zip" | "rar" | "7z" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "tar" | "cab" | "iso"
        | "dmg" | "lz" | "lzma" => Refusal::Archive,
        "exe" | "dll" | "so" | "dylib" | "msi" | "com" | "sys" | "apk" | "jar" | "class"
        | "wasm" | "bin" | "o" | "obj" | "lib" | "a" | "pyc" => Refusal::Executable,
        "ppt" | "pps" | "pot" | "odp" | "odg" | "key" | "pages" | "numbers" | "vsd" | "vsdx"
        | "pub" | "one" | "msg" | "xps" | "oxps" | "mobi" | "azw" | "azw3" | "djvu" | "fb2"
        | "eml" | "wpd" | "wps" | "sxw" => Refusal::Unsupported,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_signature_and_extension() {
        assert_eq!(detect(b"# T\n", "a.md"), Ok(ImportKind::Markdown));
        assert_eq!(detect(b"hello", "a.txt"), Ok(ImportKind::Text));
        assert_eq!(detect(b"hello", "README"), Ok(ImportKind::Text));
        assert_eq!(detect(b"{\"a\":1}", "a.json"), Ok(ImportKind::Code));
        assert_eq!(detect(b"a;b\n1;2", "a.csv"), Ok(ImportKind::Csv));
        assert_eq!(detect(b"<!DOCTYPE html><p>x", "page"), Ok(ImportKind::Html));
        assert_eq!(detect(b"{\\rtf1 x}", "a.doc"), Ok(ImportKind::Rtf));
        assert_eq!(detect(b"%PDF-1.4 ...", "a.docx"), Ok(ImportKind::Pdf));
        assert_eq!(
            detect(b"\x89PNG\r\n\x1a\n....", "a.txt"),
            Err(Refusal::Image)
        );
        assert_eq!(detect(b"<svg/>", "a.svg"), Err(Refusal::Image));
        assert_eq!(detect(b"ID3\x03\0\0", "a.mp3"), Err(Refusal::Audio));
        assert_eq!(detect(b"\0\0\0\x18ftypisom", "a.mp4"), Err(Refusal::Video));
        assert_eq!(detect(&[0x1F, 0x8B, 8, 0], "a.gz"), Err(Refusal::Archive));
        assert_eq!(detect(b"MZ\x90\0\x03\0", "a.exe"), Err(Refusal::Executable));
        assert_eq!(detect(b"\0\x01\x02\x03", "a.dat"), Err(Refusal::Unknown));
        assert_eq!(detect(b"", "a.txt"), Err(Refusal::Empty));
        assert_eq!(detect(b"x", "deck.ppt"), Err(Refusal::Unsupported));
        // cp1251 без BOM — текст
        assert_eq!(
            detect(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2], "a.txt"),
            Ok(ImportKind::Text)
        );
    }

    #[test]
    fn zip_without_document_is_archive() {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file("a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut z, b"x").unwrap();
        let b = z.finish().unwrap().into_inner();
        assert_eq!(detect(&b, "a.zip"), Err(Refusal::Archive));
    }
}
