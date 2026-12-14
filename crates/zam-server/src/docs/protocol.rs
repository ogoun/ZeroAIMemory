//! Протокол обмена с рабочим процессом `zam-server doc-worker` по stdin/stdout.
//!
//! Кадр — длина тела `u32` big-endian, номер запроса `u64` big-endian и тело JSON
//! (`serde_json`). Родитель пишет [`Request`], процесс отвечает одним [`Response`] с тем же
//! номером. Ответ с чужим номером (лишний кадр) — нарушение протокола: процесс убивается.
//! Файл передаётся в base64 внутри JSON (кадр читается одним `from_slice`). Пустой ввод (EOF на
//! границе кадра) — штатное завершение процесса. Тело длиннее предела стороны — ошибка кадра,
//! процесс перезапускается.
//!
//! Превью (задача 8): `sheet` — страница листа по номеру ([`zam_docs::sheet_page_no`]),
//! `image` — миниатюра изображения ([`zam_docs::thumb::image_thumb`]), `highlight` — HTML
//! syntect исходного текста ([`zam_markdown::highlight_source`]); миниатюра PDF — `thumb`.
//!
//! Импорт документа (M8.6): `markdown` — вид файла по содержимому и имени и Markdown заметки
//! ([`zam_docs::import_kind`], [`zam_docs::to_markdown`], PDF — [`zam_docs::pdf::pdf_markdown`]);
//! отказ по виду или содержимому — ответ `markdown` с кодом причины, а не ошибка.
//!
//! Тестовые запросы (`Crash`, `Sleep`, `Alloc`, `Spam`, `LongError`) и поле `stall_ms` запроса
//! `extract` есть только в сборке с фичей `test-hooks`.

use std::borrow::Cow;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use zam_docs::ocr::OcrTimings;
use zam_docs::{DocError, DocKind, Extracted, Limits, Locator, SheetPage, Unit};
use zam_markdown::SourceHtml;

/// Записывает кадр: длина тела `u32` BE, номер `id` `u64` BE и тело.
pub fn write_frame(w: &mut impl Write, id: u64, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "кадр больше 4 ГиБ"))?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(&id.to_be_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// Читает кадр с телом не длиннее `max` байт; `Ok(None)` — EOF до начала кадра.
pub fn read_frame(r: &mut impl Read, max: usize) -> io::Result<Option<(u64, Vec<u8>)>> {
    let mut head = [0u8; 12];
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(head[..4].try_into().expect("4 байта")) as usize;
    let id = u64::from_be_bytes(head[4..].try_into().expect("8 байт"));
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("кадр {len} байт больше предела {max}"),
        ));
    }
    let mut body = Vec::new();
    body.try_reserve_exact(len)
        .map_err(|_| io::Error::new(io::ErrorKind::OutOfMemory, "нет памяти под кадр"))?;
    r.take(len as u64).read_to_end(&mut body)?;
    if body.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((id, body)))
}

/// Предел кадра запроса для файла не больше `max_bytes`: base64 (4/3) и 64 КиБ на поля.
pub fn request_frame_max(max_bytes: u64) -> usize {
    usize::try_from(max_bytes.div_ceil(3) * 4 + 64 * 1024).unwrap_or(usize::MAX)
}

/// Предел кадра ответа: до 6 байт JSON на символ выдачи (`\u00XX`) и 64 МиБ на остальное
/// (миниатюра PNG не больше 2048×2048 RGBA в base64).
pub fn response_frame_max(max_chars: u64) -> usize {
    usize::try_from(max_chars.saturating_mul(6) + 64 * 1024 * 1024).unwrap_or(usize::MAX)
}

/// Тело кадра запроса: `req` (с пустым `bytes`) и файл `file` в base64 — без промежуточной
/// строки base64 размером с файл.
pub fn request_body(req: &Request<'_>, file: Option<&[u8]>) -> Vec<u8> {
    use base64::Engine as _;
    let mut body = serde_json::to_vec(req).expect("запрос сериализуется");
    if let Some(file) = file {
        const TAIL: &[u8] = br#""bytes":""}"#;
        debug_assert!(body.ends_with(TAIL), "bytes — последнее поле и пустое");
        body.truncate(body.len() - 2);
        let mut s = String::from_utf8(body).expect("JSON — UTF-8");
        s.reserve(file.len().div_ceil(3) * 4 + 2);
        base64::engine::general_purpose::STANDARD.encode_string(file, &mut s);
        s.push_str("\"}");
        body = s.into_bytes();
    }
    body
}

/// Лимиты разбора в запросе.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireLimits {
    pub max_bytes: u64,
    pub max_unpacked: u64,
    pub max_ratio: u32,
    pub max_entries: u32,
    pub max_central_dir: u64,
    pub max_xml_depth: u32,
    pub max_cells: u64,
    pub max_chars: u64,
    pub max_pages: u32,
}

impl From<&Limits> for WireLimits {
    fn from(l: &Limits) -> Self {
        WireLimits {
            max_bytes: l.max_bytes,
            max_unpacked: l.max_unpacked,
            max_ratio: l.max_ratio,
            max_entries: l.max_entries,
            max_central_dir: l.max_central_dir,
            max_xml_depth: l.max_xml_depth,
            max_cells: l.max_cells,
            max_chars: l.max_chars,
            max_pages: l.max_pages,
        }
    }
}

impl From<&WireLimits> for Limits {
    fn from(l: &WireLimits) -> Self {
        Limits {
            max_bytes: l.max_bytes,
            max_unpacked: l.max_unpacked,
            max_ratio: l.max_ratio,
            max_entries: l.max_entries,
            max_central_dir: l.max_central_dir,
            max_xml_depth: l.max_xml_depth,
            max_cells: l.max_cells,
            max_chars: l.max_chars,
            max_pages: l.max_pages,
        }
    }
}

/// Запрос рабочему процессу.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request<'a> {
    /// Извлечь структуру документа вида `kind` (`DocKind::as_str`); `soft_ms` — срок разбора
    /// внутри процесса (частичный результат), меньше срока убийства процесса.
    Extract {
        kind: String,
        limits: WireLimits,
        soft_ms: u64,
        /// Тест: процесс стоит `stall_ms` мс до разбора (0 — нет), см.
        /// [`super::pool::DocPool::set_extract_stall_ms`].
        #[cfg(feature = "test-hooks")]
        #[serde(default)]
        stall_ms: u64,
        /// Последнее поле: [`request_body`] дописывает base64 прямо в тело кадра.
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// Миниатюра страницы `page` (с 1) PDF в PNG, большая сторона — `max_px`.
    Thumb {
        page: u32,
        max_px: u32,
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// Страница листа `no` (с 1, порядок книги) таблицы вида `kind`: `rows` строк со строки
    /// листа `from`; `soft_ms` — срок разбора (частичная страница).
    Sheet {
        kind: String,
        no: u32,
        from: u32,
        rows: u32,
        limits: WireLimits,
        soft_ms: u64,
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// Миниатюра изображения (PNG, JPEG, GIF, WebP) в PNG, большая сторона — `max_px`.
    Image {
        max_px: u32,
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// HTML syntect текста файла `name` (синтаксис — по расширению); `bytes` — начало файла,
    /// `truncated` — файл длиннее (неполный последний символ отбрасывается).
    Highlight {
        name: String,
        truncated: bool,
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// Markdown заметки из файла `name` (импорт документа, M8.6): `max_md_bytes` — предел
    /// Markdown, `soft_ms` — срок разбора.
    Markdown {
        name: String,
        max_md_bytes: u64,
        limits: WireLimits,
        soft_ms: u64,
        #[serde(borrow)]
        bytes: Cow<'a, str>,
    },
    /// Пакет страниц OCR. Файл читается процессом по пути, а не передаётся в кадре.
    Ocr {
        kind: String,
        path: String,
        sha256: String,
        size: u64,
        pages: Vec<u32>,
        budget_ms: u64,
    },
    /// Проверка: процесс жив; загружен ли pdfium.
    Ping,
    /// Тест: аварийное завершение процесса.
    #[cfg(feature = "test-hooks")]
    Crash,
    /// Тест: зависание на `ms` мс.
    #[cfg(feature = "test-hooks")]
    Sleep { ms: u64 },
    /// Тест: выделение и запись `mb` МиБ (выше лимита памяти — OOM).
    #[cfg(feature = "test-hooks")]
    Alloc { mb: u64 },
    /// Тест: ответ `done`, затем `frames` лишних кадров `pong` по `mb` МиБ.
    #[cfg(feature = "test-hooks")]
    Spam { frames: u32, mb: u64 },
    /// Тест: ответ `error unsupported` с причиной в `kb` КиБ.
    #[cfg(feature = "test-hooks")]
    LongError { kb: u64 },
}

/// Ошибка разбора в ответе.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireError {
    /// `too_large | unsupported | malformed | timeout | internal`.
    pub kind: String,
    pub message: String,
}

impl From<&DocError> for WireError {
    fn from(e: &DocError) -> Self {
        let (kind, message) = match e {
            DocError::TooLarge => ("too_large", String::new()),
            DocError::Unsupported => ("unsupported", String::new()),
            DocError::Malformed(m) => ("malformed", m.clone()),
            DocError::Timeout => ("timeout", String::new()),
            DocError::Internal(m) => ("internal", m.clone()),
        };
        WireError {
            kind: kind.into(),
            message,
        }
    }
}

impl From<WireError> for DocError {
    fn from(e: WireError) -> Self {
        match e.kind.as_str() {
            "too_large" => DocError::TooLarge,
            "unsupported" => DocError::Unsupported,
            "malformed" => DocError::Malformed(e.message),
            "timeout" => DocError::Timeout,
            _ => DocError::Internal(e.message),
        }
    }
}

/// Единица текста в ответе; `locator` — `Locator::render`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireUnit {
    pub locator: String,
    pub heading_path: Vec<String>,
    pub text: String,
}

/// Результат извлечения в ответе.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireExtracted {
    pub kind: String,
    pub units: Vec<WireUnit>,
    pub warnings: Vec<String>,
    pub scan_pages: Vec<u32>,
    pub ocr_needed: bool,
}

impl From<Extracted> for WireExtracted {
    fn from(x: Extracted) -> Self {
        WireExtracted {
            kind: x.kind.as_str().into(),
            units: x
                .units
                .into_iter()
                .map(|u| WireUnit {
                    locator: u.locator.render(),
                    heading_path: u.heading_path,
                    text: u.text,
                })
                .collect(),
            warnings: x.warnings,
            scan_pages: x.scan_pages,
            ocr_needed: x.ocr_needed,
        }
    }
}

impl TryFrom<WireExtracted> for Extracted {
    type Error = DocError;

    fn try_from(x: WireExtracted) -> Result<Self, DocError> {
        let kind = parse_kind(&x.kind)
            .ok_or_else(|| DocError::Internal(format!("неизвестный вид {}", x.kind)))?;
        let units = x
            .units
            .into_iter()
            .map(|u| {
                Ok(Unit {
                    locator: Locator::parse(&u.locator)?,
                    heading_path: u.heading_path,
                    text: u.text,
                })
            })
            .collect::<Result<Vec<_>, DocError>>()?;
        Ok(Extracted {
            kind,
            units,
            warnings: x.warnings,
            scan_pages: x.scan_pages,
            ocr_needed: x.ocr_needed,
        })
    }
}

/// Страница листа в ответе (поля [`SheetPage`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireSheetPage {
    pub sheets: Vec<String>,
    pub sheet: String,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: u32,
    pub cols: u32,
    pub first_row: u32,
    pub warnings: Vec<String>,
}

impl From<SheetPage> for WireSheetPage {
    fn from(p: SheetPage) -> Self {
        WireSheetPage {
            sheets: p.sheets,
            sheet: p.sheet,
            header: p.header,
            rows: p.rows,
            total_rows: p.total_rows,
            cols: p.cols,
            first_row: p.first_row,
            warnings: p.warnings,
        }
    }
}

/// Подсвеченный текст в ответе (поля [`SourceHtml`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireHtml {
    pub html: String,
    pub syntax: Option<String>,
    pub highlighted: usize,
    /// Подсветка отброшена (`too_large`).
    #[serde(default)]
    pub skipped: Option<String>,
}

impl From<SourceHtml> for WireHtml {
    fn from(h: SourceHtml) -> Self {
        WireHtml {
            html: h.html,
            syntax: h.syntax,
            highlighted: h.highlighted,
            skipped: h.skipped.map(str::to_string),
        }
    }
}

/// Итог импорта документа в ответе: Markdown с заголовком или код отказа (`refusal`,
/// [`zam_docs::Refusal::code`]). `kind` — вид файла ([`zam_docs::ImportKind::as_str`] или вид
/// отказа по виду: `image`, `archive` …).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireMarkdown {
    pub kind: String,
    #[serde(default)]
    pub refusal: Option<String>,
    #[serde(default)]
    pub markdown: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_source: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl WireMarkdown {
    /// Отказ `r` для файла вида `kind`.
    pub fn refused(kind: &str, r: zam_docs::Refusal) -> Self {
        WireMarkdown {
            kind: kind.to_string(),
            refusal: Some(r.code().to_string()),
            markdown: String::new(),
            title: String::new(),
            title_source: String::new(),
            warnings: Vec::new(),
        }
    }
}

impl From<zam_docs::Converted> for WireMarkdown {
    fn from(c: zam_docs::Converted) -> Self {
        WireMarkdown {
            kind: c.kind.as_str().to_string(),
            refusal: None,
            markdown: c.markdown,
            title: c.title,
            title_source: c.title_source.as_str().to_string(),
            warnings: c.warnings,
        }
    }
}

/// Вид документа по `DocKind::as_str`.
pub fn parse_kind(s: &str) -> Option<DocKind> {
    [
        DocKind::Pdf,
        DocKind::Docx,
        DocKind::Pptx,
        DocKind::Xlsx,
        DocKind::Xls,
        DocKind::Ods,
        DocKind::Csv,
        DocKind::Text,
        DocKind::Image,
        DocKind::Tiff,
    ]
    .into_iter()
    .find(|k| k.as_str() == s)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WireOcrPage {
    pub no: u32,
    pub state: String,
    #[serde(default)]
    pub text: String,
    /// Текст до выравнивания алфавитов — для воспроизводимого замера качества.
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub timings: OcrTimings,
    #[serde(default)]
    pub reason: Option<String>,
    pub confidence: f32,
    pub angle: u32,
    pub ms: u64,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WireOcrBatch {
    pub pages: Vec<WireOcrPage>,
    pub rest: bool,
}

/// Ответ рабочего процесса.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Response {
    Extracted(WireExtracted),
    /// PNG в base64.
    Thumb {
        png: String,
    },
    /// Страница листа.
    Sheet(WireSheetPage),
    /// Миниатюра изображения: PNG в base64.
    Image {
        png: String,
    },
    /// HTML syntect.
    Html(WireHtml),
    /// Импорт документа: Markdown или отказ.
    Markdown(WireMarkdown),
    /// Пакет страниц OCR.
    Ocr(WireOcrBatch),
    /// `pdfium` — `None`, если библиотека загружена, иначе причина.
    Pong {
        pdfium: Option<String>,
    },
    /// Ошибка разбора; у `unsupported` из-за pdfium `message` — причина загрузки.
    Error(WireError),
    /// Тест: `Sleep`/`Alloc` выполнены.
    #[cfg(feature = "test-hooks")]
    Done,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_roundtrip_and_limits() {
        let mut buf = Vec::new();
        write_frame(&mut buf, 7, b"{\"op\":\"ping\"}").unwrap();
        write_frame(&mut buf, u64::MAX, b"").unwrap();
        let mut r = &buf[..];
        assert_eq!(
            read_frame(&mut r, 64).unwrap().unwrap(),
            (7, b"{\"op\":\"ping\"}".to_vec())
        );
        assert_eq!(
            read_frame(&mut r, 64).unwrap().unwrap(),
            (u64::MAX, Vec::new())
        );
        assert!(read_frame(&mut r, 64).unwrap().is_none());
        // длиннее предела и оборванный кадр — ошибки
        assert!(read_frame(&mut &buf[..], 4).is_err());
        assert!(read_frame(&mut &buf[..14], 64).is_err());
        assert!(read_frame(&mut &buf[..6], 64).is_err());
    }

    #[test]
    fn request_json_shape() {
        let r = Request::Thumb {
            page: 1,
            max_px: 64,
            bytes: Cow::Borrowed(""),
        };
        let body = request_body(&r, Some(b"ABC"));
        let s = std::str::from_utf8(&body).unwrap();
        assert_eq!(s, r#"{"op":"thumb","page":1,"max_px":64,"bytes":"QUJD"}"#);
        let back: Request<'_> = serde_json::from_slice(&body).unwrap();
        let Request::Thumb { bytes, .. } = back else {
            panic!()
        };
        assert_eq!(bytes, "QUJD");
        let x = Request::Extract {
            kind: "pdf".into(),
            limits: WireLimits::from(&Limits::default()),
            soft_ms: 5,
            #[cfg(feature = "test-hooks")]
            stall_ms: 0,
            bytes: Cow::Borrowed(""),
        };
        let body = request_body(&x, Some(&[0u8, 0xFF, 7]));
        assert!(matches!(
            serde_json::from_slice::<Request<'_>>(&body).unwrap(),
            Request::Extract { soft_ms: 5, .. }
        ));
        // тестовая пауза разбора (фича `test-hooks`) доходит до процесса; `bytes` — по-прежнему
        // последнее поле
        #[cfg(feature = "test-hooks")]
        {
            let x = Request::Extract {
                kind: "csv".into(),
                limits: WireLimits::from(&Limits::default()),
                soft_ms: 5,
                stall_ms: 30_000,
                bytes: Cow::Borrowed(""),
            };
            let body = request_body(&x, Some(b"a;b\n"));
            assert!(matches!(
                serde_json::from_slice::<Request<'_>>(&body).unwrap(),
                Request::Extract {
                    stall_ms: 30_000,
                    ..
                }
            ));
        }
        let e: Response = serde_json::from_str(r#"{"op":"pong","pdfium":null}"#).unwrap();
        assert!(matches!(e, Response::Pong { pdfium: None }));
    }

    /// Запросы и ответы превью (задача 8): `bytes` — последнее поле, страница листа и HTML —
    /// без потерь.
    #[test]
    fn preview_requests_and_responses() {
        for r in [
            Request::Sheet {
                kind: "xlsx".into(),
                no: 2,
                from: 10,
                rows: 50,
                limits: WireLimits::from(&Limits::default()),
                soft_ms: 7,
                bytes: Cow::Borrowed(""),
            },
            Request::Image {
                max_px: 64,
                bytes: Cow::Borrowed(""),
            },
            Request::Highlight {
                name: "a.rs".into(),
                truncated: true,
                bytes: Cow::Borrowed(""),
            },
        ] {
            let body = request_body(&r, Some(b"xyz"));
            let back: Request<'_> = serde_json::from_slice(&body).unwrap();
            let b = match back {
                Request::Sheet { bytes, no: 2, .. }
                | Request::Image { bytes, max_px: 64 }
                | Request::Highlight {
                    bytes,
                    truncated: true,
                    ..
                } => bytes,
                other => panic!("{other:?}"),
            };
            assert_eq!(b, "eHl6");
        }
        let page = WireSheetPage {
            sheets: vec!["a".into(), "b".into()],
            sheet: "b".into(),
            header: vec!["h".into()],
            rows: vec![vec![], vec!["1".into()]],
            total_rows: 2,
            cols: 1,
            first_row: 2,
            warnings: vec![],
        };
        let json = serde_json::to_vec(&Response::Sheet(page.clone())).unwrap();
        let Response::Sheet(back) = serde_json::from_slice(&json).unwrap() else {
            panic!()
        };
        assert_eq!(back, page);
        let h = WireHtml {
            html: "<span class=\"hl-x\">a</span>".into(),
            syntax: Some("Rust".into()),
            highlighted: 1,
            skipped: None,
        };
        let json = serde_json::to_vec(&Response::Html(h.clone())).unwrap();
        let Response::Html(back) = serde_json::from_slice(&json).unwrap() else {
            panic!()
        };
        assert_eq!(back, h);
    }

    #[test]
    fn extracted_roundtrip() {
        let x = Extracted {
            kind: DocKind::Pdf,
            units: vec![Unit {
                locator: Locator::Page(3),
                heading_path: vec![],
                text: "t".into(),
            }],
            warnings: vec!["truncated: max_pages".into()],
            scan_pages: vec![3],
            ocr_needed: true,
        };
        let w = WireExtracted::from(x.clone());
        let json = serde_json::to_vec(&Response::Extracted(w)).unwrap();
        let Response::Extracted(w) = serde_json::from_slice(&json).unwrap() else {
            panic!()
        };
        assert_eq!(Extracted::try_from(w).unwrap(), x);
        for e in [
            DocError::TooLarge,
            DocError::Unsupported,
            DocError::Malformed("m".into()),
            DocError::Timeout,
            DocError::Internal("i".into()),
        ] {
            assert_eq!(DocError::from(WireError::from(&e)), e);
        }
    }
}
