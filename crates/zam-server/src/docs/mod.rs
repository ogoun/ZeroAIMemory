//! Документы (M5): разбор в рабочем процессе `zam-server doc-worker` с лимитами памяти и
//! времени (спецификация M5 §2) и конвейер индексации вложений (§3).
//!
//! - [`protocol`] — кадры stdin/stdout (длина `u32` BE + JSON) и типы запросов и ответов;
//! - [`worker`] — сам рабочий процесс (подкоманда, без tokio, журнал JSON в stderr);
//! - [`pool`] — пул процессов в сервере: [`DocPool`], сбои [`ParseFailure`];
//! - [`indexer`] — конвейер индексации вложений [`DocIndexer`]: извлечение, кэш, чанки;
//! - [`preview`] — превью вложений [`Previews`]: свой пул процессов и кэш `previews/`;
//! - [`import`] — временные каталоги анализа импорта документов в заметки (M8.6); Markdown
//!   строит тот же рабочий процесс (запрос `markdown`, пул превью).
//!
//! Все виды документов (не только PDF) разбираются в рабочем процессе — обоснование в
//! [`indexer`]; `zam_docs::extract` в процессе сервера не вызывается.

use std::path::{Path, PathBuf};

pub mod import;
pub mod indexer;
pub mod pool;
pub mod preview;
pub mod protocol;
pub mod recognize;
pub mod worker;

pub use indexer::{DocIndexer, DocsStatus};

/// Отпечаток лимитов разбора (8 hex blake3 их `Debug`): ключ годности результата, обрезанного
/// лимитом, — кэша извлечения `blob_extract.limits_fp` и файлов превью.
pub fn limits_fingerprint(limits: &zam_docs::Limits) -> String {
    blake3::hash(format!("{limits:?}").as_bytes()).to_hex()[..8].to_string()
}
pub use pool::{DocPool, OcrPool, ParseFailure};
pub use preview::{PreviewKey, Previews};

pub struct OcrRuntime {
    pub pool: OcrPool,
    pub fingerprint: String,
    pub model: String,
    pub workers: usize,
    pub publish_pages: usize,
}

/// Находит закреплённый набор OCR в комплекте или `ml.models_dir` и сверяет SHA-256 всех файлов.
pub fn ocr_runtime(cfg: &crate::config::ServerConfig) -> Result<Option<OcrRuntime>, String> {
    use zam_fetch::{ModelRole, ModelState, model_state};

    if !cfg.ocr.enabled || cfg.ocr.workers == 0 {
        return Ok(None);
    }
    let manifest = crate::models::load_manifest(None).map_err(|e| e.to_string())?;
    let model = manifest
        .get(&cfg.ocr.model)
        .map_err(|e| format!("OCR: набор {}: {e}", cfg.ocr.model))?;
    if model.role != ModelRole::Ocr {
        return Err(format!("OCR: {} не является набором OCR", cfg.ocr.model));
    }
    let exe_dir = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let models_dir = cfg.ml.models_dir(&cfg.data_dir);
    let parents = [exe_dir.join("models"), models_dir];
    let find = |id: &str| -> Result<PathBuf, String> {
        let entry = manifest
            .get(id)
            .map_err(|e| format!("OCR: нет базового набора {id}: {e}"))?;
        for parent in &parents {
            match model_state(entry, parent, true) {
                ModelState::Installed => return Ok(parent.join(id)),
                ModelState::Missing => {}
                other => {
                    return Err(format!(
                        "OCR: набор {id} в {} повреждён: {other:?}",
                        parent.display()
                    ));
                }
            }
        }
        Err(format!("OCR: набор {id} не найден"))
    };
    let model_dir = find(&model.id)?;
    let base_model_dir = model.extends.as_deref().map(find).transpose()?;
    let ort = cfg
        .ml
        .ort_dylib
        .clone()
        .unwrap_or_else(zam_ml::MlConfig::default_ort_dylib);
    if !ort.is_file() {
        return Err(format!("OCR: ONNX Runtime не найден: {}", ort.display()));
    }
    let mut fingerprint = format!(
        "v{};{:?};{:?};{};{};{};{}",
        zam_docs::ocr::OCR_VERSION,
        model.spec,
        model.files.iter().map(|f| &f.sha256).collect::<Vec<_>>(),
        cfg.ocr.render_dpi,
        cfg.ocr.render_max_px,
        cfg.ocr.min_confidence,
        cfg.ocr.page_chars
    );
    if let Some(base_id) = model.extends.as_deref() {
        let base = manifest.get(base_id).expect("базовый набор проверен");
        fingerprint.push_str(&format!(
            ";{:?};{:?}",
            base.spec,
            base.files.iter().map(|f| &f.sha256).collect::<Vec<_>>()
        ));
    }
    let pdfium = pool::resolve_pdfium(&cfg.docs, &exe_dir);
    let program =
        cfg.docs.worker_program.clone().unwrap_or_else(|| {
            std::env::current_exe().unwrap_or_else(|_| PathBuf::from("zam-server"))
        });
    Ok(Some(OcrRuntime {
        pool: OcrPool::with_program(&cfg.ocr, model_dir, base_model_dir, ort, pdfium, program),
        fingerprint: zam_store::ocr::fingerprint(&fingerprint),
        model: cfg.ocr.model.clone(),
        workers: cfg.ocr.workers,
        publish_pages: cfg.ocr.publish_pages,
    }))
}
