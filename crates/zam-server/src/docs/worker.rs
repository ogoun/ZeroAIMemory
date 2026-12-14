//! Рабочий процесс `zam-server doc-worker` (M5 §2): разбор документов (прежде всего PDF через
//! pdfium) по кадрам stdin/stdout ([`super::protocol`]), без tokio и без конфигурации сервера.
//!
//! - журнал — свой, JSON в stderr (родитель пересылает строки в свой журнал); содержимое
//!   документов не журналируется;
//! - pdfium загружается лениво, при первом PDF, миниатюре или `Ping`; ошибка загрузки — ответ
//!   `unsupported` с причиной;
//! - паника разбора — ответ `internal` и выход процесса: состояние pdfium после неё не
//!   доверяется, следующий запрос получит новый процесс;
//! - превью (задача 8) — тоже здесь: страница листа, миниатюра изображения, подсветка syntect
//!   (регулярные выражения `fancy-regex` с возвратами) — файл недоверенный, срок и память —
//!   процесса.

use std::borrow::Cow;
use std::io::{self, BufReader, BufWriter};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zam_docs::ocr::{Ocr, OcrConfig};
use zam_docs::pdf::Pdfium;
use zam_docs::{DocError, DocKind, Limits};

use super::protocol::{
    Request, Response, WireError, WireExtracted, WireHtml, WireMarkdown, WireOcrBatch, WireOcrPage,
    WireSheetPage, parse_kind, read_frame, write_frame,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrWorkerConfig {
    pub model_dir: PathBuf,
    pub base_model_dir: Option<PathBuf>,
    pub ort_dylib: PathBuf,
    pub threads: usize,
    #[serde(default)]
    pub arena: bool,
    pub memory_mb: u64,
    pub render_dpi: u32,
    pub render_max_px: u32,
    pub image_max_mpx: u32,
    pub min_confidence: f32,
    pub page_chars: usize,
}

/// Бюджет подсветки превью, байт: дальше — экранированный текст (ревью задачи 8, I-1).
pub const PREVIEW_HIGHLIGHT_BYTES: usize = 64 * 1024;

/// Коды выхода рабочего процесса.
const EXIT_FRAME: i32 = 2;
const EXIT_WRITE: i32 = 3;
const EXIT_PANIC: i32 = 4;

/// Состояние процесса: путь pdfium и лениво загруженная библиотека.
struct State {
    pdfium_path: PathBuf,
    lib: Option<Result<Pdfium, String>>,
    ocr_config: Option<OcrWorkerConfig>,
    ocr: Option<Result<Ocr, String>>,
}

impl State {
    fn pdfium(&mut self) -> Result<&Pdfium, String> {
        let path = &self.pdfium_path;
        self.lib
            .get_or_insert_with(|| load_pdfium(path))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn ocr_and_pdfium(&mut self) -> Result<(&mut Ocr, &Pdfium), String> {
        let Some(config) = &self.ocr_config else {
            return Err("OCR не включён в рабочем процессе".into());
        };
        let config = OcrConfig {
            model_dir: config.model_dir.clone(),
            base_model_dir: config.base_model_dir.clone(),
            ort_dylib: config.ort_dylib.clone(),
            threads: config.threads,
            arena: config.arena,
            memory_mb: config.memory_mb,
            render_max_px: config.render_max_px,
            image_max_mpx: config.image_max_mpx,
            min_confidence: config.min_confidence,
            page_chars: config.page_chars,
        };
        let ocr = self
            .ocr
            .get_or_insert_with(|| Ocr::new(&config).map_err(|e| e.to_string()))
            .as_mut()
            .map_err(|e| e.clone())?;
        let path = &self.pdfium_path;
        let lib = self
            .lib
            .get_or_insert_with(|| load_pdfium(path))
            .as_ref()
            .map_err(Clone::clone)?;
        Ok((ocr, lib))
    }

    fn ocr(&mut self) -> Result<&mut Ocr, String> {
        let Some(config) = &self.ocr_config else {
            return Err("OCR не включён в рабочем процессе".into());
        };
        let config = OcrConfig {
            model_dir: config.model_dir.clone(),
            base_model_dir: config.base_model_dir.clone(),
            ort_dylib: config.ort_dylib.clone(),
            threads: config.threads,
            arena: config.arena,
            memory_mb: config.memory_mb,
            render_max_px: config.render_max_px,
            image_max_mpx: config.image_max_mpx,
            min_confidence: config.min_confidence,
            page_chars: config.page_chars,
        };
        self.ocr
            .get_or_insert_with(|| Ocr::new(&config).map_err(|e| e.to_string()))
            .as_mut()
            .map_err(|e| e.clone())
    }
}

fn load_pdfium(path: &Path) -> Result<Pdfium, String> {
    if !path.is_file() {
        return Err(format!("pdfium не найден: {}", path.display()));
    }
    zam_docs::pdf::bind(path).map_err(|e| format!("pdfium не загружен ({}): {e}", path.display()))
}

/// Журнал процесса: JSON в stderr (формат разбирает `zam_index::child::parse_json_line`).
fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .json()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .try_init();
}

/// Точка входа подкоманды: читает кадры до EOF; возвращает код выхода.
pub fn run(pdfium: PathBuf, max_frame: usize, ocr: Option<OcrWorkerConfig>) -> i32 {
    init_logging();
    tracing::info!(
        pid = std::process::id(),
        "рабочий процесс разбора документов запущен"
    );
    let mut st = State {
        pdfium_path: pdfium,
        lib: None,
        ocr_config: ocr,
        ocr: None,
    };
    let mut input = BufReader::with_capacity(64 * 1024, io::stdin().lock());
    let mut output = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
    loop {
        let (id, body) = match read_frame(&mut input, max_frame) {
            Ok(Some(f)) => f,
            Ok(None) => return 0,
            Err(e) => {
                tracing::error!("кадр запроса: {e}");
                return EXIT_FRAME;
            }
        };
        let (resp, panicked) = match catch_unwind(AssertUnwindSafe(|| handle(&body, &mut st))) {
            Ok(r) => (r, false),
            Err(_) => (
                Reply::One(error(DocError::Internal("паника разбора".into()))),
                true,
            ),
        };
        #[cfg(feature = "test-hooks")]
        let (resp, spam) = match resp {
            Reply::One(r) => (r, None),
            Reply::Spam(frames, mb) => (Response::Done, Some((frames, mb))),
        };
        #[cfg(not(feature = "test-hooks"))]
        let Reply::One(resp) = resp;
        drop(body);
        let out = serde_json::to_vec(&resp).unwrap_or_else(|e| {
            serde_json::to_vec(&error(DocError::Internal(format!("ответ: {e}"))))
                .unwrap_or_default()
        });
        drop(resp);
        if let Err(e) = write_frame(&mut output, id, &out) {
            tracing::error!("кадр ответа: {e}");
            return EXIT_WRITE;
        }
        #[cfg(feature = "test-hooks")]
        if let Some((frames, mb)) = spam {
            // лишние кадры без запроса: пул не должен их копить и путать с ответами
            let pad = "x".repeat(usize::try_from(mb * 1024 * 1024).unwrap_or(0));
            for i in 0..frames {
                let r = Response::Pong {
                    pdfium: Some(format!("stale-{i}{pad}")),
                };
                let b = serde_json::to_vec(&r).unwrap_or_default();
                if write_frame(&mut output, id, &b).is_err() {
                    return EXIT_WRITE;
                }
            }
        }
        if panicked {
            tracing::error!("паника разбора — процесс завершается");
            return EXIT_PANIC;
        }
    }
}

/// Ответ на запрос; `Spam` — тестовый поток лишних кадров после ответа.
enum Reply {
    One(Response),
    #[cfg(feature = "test-hooks")]
    Spam(u32, u64),
}

fn error(e: DocError) -> Response {
    Response::Error(WireError::from(&e))
}

fn decode(b64: &str) -> Result<Vec<u8>, DocError> {
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| DocError::Internal(format!("base64: {e}")))
}

/// Текст файла для подсветки: BOM снимается, нулевой байт — двоичный файл (`None`); у обрезанного
/// начала файла (`truncated`) неполный последний символ отбрасывается; неверный UTF-8 — с заменой
/// на U+FFFD, как у извлечения текста (`zam_docs`, вид `text`).
pub(crate) fn source_text(bytes: &[u8], truncated: bool) -> Option<Cow<'_, str>> {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if b.contains(&0) {
        return None;
    }
    let b = match std::str::from_utf8(b) {
        Err(e) if truncated && e.error_len().is_none() => &b[..e.valid_up_to()],
        _ => b,
    };
    Some(String::from_utf8_lossy(b))
}

fn handle(body: &[u8], st: &mut State) -> Reply {
    #[cfg(feature = "test-hooks")]
    if let Ok(Request::Spam { frames, mb }) = serde_json::from_slice::<Request<'_>>(body) {
        return Reply::Spam(frames, mb);
    }
    Reply::One(respond(body, st))
}

/// Импорт документа (M8.6): вид, затем Markdown; отказ — ответ с кодом причины. PDF без pdfium —
/// отказ `pdf_unavailable` (вид поддерживается, недоступна библиотека).
fn markdown(
    st: &mut State,
    name: &str,
    bytes: &[u8],
    max_md_bytes: u64,
    limits: &Limits,
    deadline: Instant,
) -> WireMarkdown {
    use zam_docs::{ImportKind, MdOptions, Refusal};
    let kind = match zam_docs::import_kind(bytes, name) {
        Ok(k) => k,
        Err(r) => return WireMarkdown::refused(r.kind_label().unwrap_or("unknown"), r),
    };
    let opts = MdOptions {
        max_bytes: usize::try_from(max_md_bytes).unwrap_or(usize::MAX),
        ..MdOptions::default()
    };
    let r = if kind == ImportKind::Pdf {
        match st.pdfium() {
            Ok(lib) => zam_docs::pdf::pdf_markdown(lib, bytes, name, &opts, limits, deadline),
            Err(_) => Err(Refusal::PdfUnavailable),
        }
    } else {
        zam_docs::to_markdown(kind, bytes, name, &opts, limits, deadline)
    };
    match r {
        Ok(c) => WireMarkdown::from(c),
        Err(r) => WireMarkdown::refused(kind.as_str(), r),
    }
}

fn ocr_batch(
    st: &mut State,
    kind: &str,
    path: &str,
    sha256: &str,
    size: u64,
    pages: &[u32],
    budget_ms: u64,
) -> Response {
    let Some(kind) = parse_kind(kind) else {
        return error(DocError::Unsupported);
    };
    if !matches!(kind, DocKind::Image | DocKind::Pdf | DocKind::Tiff) {
        return error(DocError::Unsupported);
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return error(DocError::Malformed("ocr: путь файла не абсолютный".into()));
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() == size => {}
        Ok(_) => return error(DocError::Malformed("ocr: размер файла не совпал".into())),
        Err(e) => return error(DocError::Malformed(format!("ocr: файл: {e}"))),
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return error(DocError::Malformed(format!("ocr: чтение: {e}"))),
    };
    if format!("{:x}", Sha256::digest(&bytes)) != sha256 {
        return error(DocError::Malformed("ocr: SHA-256 файла не совпал".into()));
    }
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let mut average = None::<Duration>;
    let mut out = Vec::new();
    for (index, no) in pages.iter().copied().enumerate() {
        if index > 0 && average.is_some_and(|mean| Instant::now() + mean.mul_f32(1.5) >= deadline) {
            return Response::Ocr(WireOcrBatch {
                pages: out,
                rest: true,
            });
        }
        let started = Instant::now();
        let result = match kind {
            DocKind::Image if no == 1 => st.ocr().map_err(DocError::Internal).and_then(|ocr| {
                ocr.recognize(&bytes)
                    .map_err(|e| DocError::Internal(e.to_string()))
            }),
            DocKind::Image => Err(DocError::Malformed(
                "ocr: у изображения одна страница".into(),
            )),
            DocKind::Pdf => {
                let dpi = st.ocr_config.as_ref().map_or(300, |c| c.render_dpi);
                let max_px = st.ocr_config.as_ref().map_or(4096, |c| c.render_max_px);
                st.ocr_and_pdfium()
                    .map_err(DocError::Internal)
                    .and_then(|(ocr, lib)| {
                        let render_started = Instant::now();
                        let rendered =
                            zam_docs::pdf::render_ocr_page(lib, &bytes, no, dpi, max_px)?;
                        let render_ms = render_started.elapsed().as_millis() as u64;
                        let width = rendered.image.width();
                        let height = rendered.image.height();
                        let mut page = ocr
                            .recognize_image(rendered.image)
                            .map_err(|e| DocError::Internal(e.to_string()))?;
                        page.timings.render_ms += render_ms;
                        page.text = zam_docs::ocr::pdf_layout_text(
                            &page,
                            width,
                            height,
                            rendered.width_points,
                            rendered.height_points,
                        )
                        .map_err(|e| DocError::Internal(e.to_string()))?;
                        Ok(page)
                    })
            }
            DocKind::Tiff => st.ocr().map_err(DocError::Internal).and_then(|ocr| {
                ocr.recognize_tiff(&bytes, no)
                    .map_err(|e| DocError::Internal(e.to_string()))
            }),
            _ => unreachable!(),
        };
        let elapsed = started.elapsed();
        average = Some(average.map_or(elapsed, |old| (old + elapsed) / 2));
        let page = match result {
            Ok(page) => WireOcrPage {
                no,
                state: if page.text.is_empty() {
                    "empty"
                } else {
                    "done"
                }
                .into(),
                text: page.text,
                raw_text: page.raw_text,
                timings: page.timings,
                reason: page.truncated.then(|| "truncated: ocr_page_chars".into()),
                confidence: page.confidence,
                angle: page.angle,
                ms: elapsed.as_millis() as u64,
                truncated: page.truncated,
            },
            Err(e) => {
                let message = e.to_string();
                let reason = if message.contains("больше предела") {
                    "ocr_image_too_large".into()
                } else if message.starts_with("ocr_error:") {
                    message
                } else {
                    format!("ocr_error: {message}")
                };
                WireOcrPage {
                    no,
                    state: "failed".into(),
                    text: String::new(),
                    raw_text: String::new(),
                    timings: Default::default(),
                    reason: Some(reason),
                    confidence: 0.0,
                    angle: 0,
                    ms: elapsed.as_millis() as u64,
                    truncated: false,
                }
            }
        };
        out.push(page);
    }
    Response::Ocr(WireOcrBatch {
        pages: out,
        rest: false,
    })
}

fn respond(body: &[u8], st: &mut State) -> Response {
    let req: Request<'_> = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return error(DocError::Internal(format!("запрос: {e}"))),
    };
    match req {
        Request::Ocr {
            kind,
            path,
            sha256,
            size,
            pages,
            budget_ms,
        } => ocr_batch(st, &kind, &path, &sha256, size, &pages, budget_ms),
        Request::Ping => Response::Pong {
            pdfium: st.pdfium().err(),
        },
        Request::Extract {
            kind,
            limits,
            soft_ms,
            #[cfg(feature = "test-hooks")]
            stall_ms,
            bytes,
        } => {
            // тест: процесс «разбирает» файл, пока тест его не убьёт (`set_extract_stall_ms`)
            #[cfg(feature = "test-hooks")]
            std::thread::sleep(Duration::from_millis(stall_ms));
            let Some(kind) = parse_kind(&kind) else {
                return error(DocError::Unsupported);
            };
            let limits = Limits::from(&limits);
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            let deadline = Instant::now() + Duration::from_millis(soft_ms);
            let r = if kind == DocKind::Pdf {
                match st.pdfium() {
                    Ok(lib) => zam_docs::pdf::extract_pdf(lib, &bytes, &limits, deadline),
                    Err(reason) => {
                        return Response::Error(WireError {
                            kind: "unsupported".into(),
                            message: reason,
                        });
                    }
                }
            } else {
                zam_docs::extract(kind, &bytes, &limits, deadline)
            };
            match r {
                Ok(x) => Response::Extracted(WireExtracted::from(x)),
                Err(e) => error(e),
            }
        }
        Request::Markdown {
            name,
            max_md_bytes,
            limits,
            soft_ms,
            bytes,
        } => {
            let limits = Limits::from(&limits);
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            let deadline = Instant::now() + Duration::from_millis(soft_ms);
            Response::Markdown(markdown(st, &name, &bytes, max_md_bytes, &limits, deadline))
        }
        Request::Thumb {
            page,
            max_px,
            bytes,
        } => {
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            let lib = match st.pdfium() {
                Ok(l) => l,
                Err(reason) => {
                    return Response::Error(WireError {
                        kind: "unsupported".into(),
                        message: reason,
                    });
                }
            };
            match zam_docs::pdf::render_thumb(lib, &bytes, page, max_px) {
                Ok(png) => Response::Thumb {
                    png: base64::engine::general_purpose::STANDARD.encode(png),
                },
                Err(e) => error(e),
            }
        }
        Request::Sheet {
            kind,
            no,
            from,
            rows,
            limits,
            soft_ms,
            bytes,
        } => {
            let Some(kind) = parse_kind(&kind) else {
                return error(DocError::Unsupported);
            };
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            let deadline = Instant::now() + Duration::from_millis(soft_ms);
            let limits = Limits::from(&limits);
            match zam_docs::sheet_page_no(kind, &bytes, no, from, rows, &limits, deadline) {
                Ok(p) => Response::Sheet(WireSheetPage::from(p)),
                Err(e) => error(e),
            }
        }
        Request::Image { max_px, bytes } => {
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            match zam_docs::thumb::image_thumb(&bytes, max_px) {
                Ok(png) => Response::Image {
                    png: base64::engine::general_purpose::STANDARD.encode(png),
                },
                Err(e) => error(e),
            }
        }
        Request::Highlight {
            name,
            truncated,
            bytes,
        } => {
            let bytes = match decode(&bytes) {
                Ok(b) => b,
                Err(e) => return error(e),
            };
            match source_text(&bytes, truncated) {
                Some(text) => Response::Html(WireHtml::from(zam_markdown::highlight_source(
                    &name,
                    &text,
                    PREVIEW_HIGHLIGHT_BYTES,
                ))),
                None => error(DocError::Unsupported),
            }
        }
        #[cfg(feature = "test-hooks")]
        Request::Crash => std::process::abort(),
        #[cfg(feature = "test-hooks")]
        Request::Sleep { ms } => {
            std::thread::sleep(Duration::from_millis(ms));
            Response::Done
        }
        #[cfg(feature = "test-hooks")]
        Request::Alloc { mb } => {
            // по 16 МиБ с записью в каждую страницу: память действительно выделяется
            let mut keep: Vec<Vec<u8>> = Vec::new();
            for _ in 0..mb.div_ceil(16) {
                keep.push(vec![1u8; 16 * 1024 * 1024]);
            }
            std::hint::black_box(&keep);
            Response::Done
        }
        #[cfg(feature = "test-hooks")]
        Request::Spam { .. } => Response::Done,
        #[cfg(feature = "test-hooks")]
        Request::LongError { kb } => Response::Error(WireError {
            kind: "unsupported".into(),
            message: "x".repeat(usize::try_from(kb * 1024).unwrap_or(0)),
        }),
    }
}
