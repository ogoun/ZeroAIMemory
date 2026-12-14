//! PP-OCR: детектор DB, ориентация страницы и жадный CTC через ONNX Runtime.

mod geometry;

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fast_image_resize::images::Image as ResizeImage;
use fast_image_resize::{FilterType, IntoImageView, ResizeAlg, ResizeOptions, Resizer};
use geometry::{Point, min_box, score, unclip};
use image::{
    DynamicImage, GenericImageView, GrayImage, ImageBuffer, ImageDecoder, ImageFormat, ImageReader,
    Rgb, RgbImage,
};
use ort::environment::Environment;
use ort::session::{Session, builder::GraphOptimizationLevel, builder::SessionBuilder};
use ort::value::{Tensor, ValueType};
use serde::Deserialize;

pub const OCR_VERSION: u32 = 4;

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
const MAX_CANDIDATES: usize = 3000;
const REC_BATCH: usize = 1;
const REC_WIDTH_ALIGN: usize = 32;
const MAX_REC_WIDTH: usize = 4800;
const ORIENTATION_MIN_CONFIDENCE: f32 = 0.85;

#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("OCR: {0}")]
    Failed(String),
    #[error("изображение OCR больше предела")]
    ImageTooLarge,
    #[error("изображение OCR: {0}")]
    Image(#[from] image::ImageError),
    #[error("файл OCR: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ort::Error> for OcrError {
    fn from(e: ort::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

impl From<ort::Error<SessionBuilder>> for OcrError {
    fn from(e: ort::Error<SessionBuilder>) -> Self {
        Self::Failed(e.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct OcrConfig {
    pub model_dir: PathBuf,
    pub base_model_dir: Option<PathBuf>,
    pub ort_dylib: PathBuf,
    pub threads: usize,
    pub arena: bool,
    pub memory_mb: u64,
    pub render_max_px: u32,
    pub image_max_mpx: u32,
    pub min_confidence: f32,
    pub page_chars: usize,
}

#[derive(Debug, Clone, Copy)]
struct ModelSpec {
    det_thresh: f32,
    det_box_thresh: f32,
    det_unclip: f32,
    det_max_side: u32,
    rec_height: u32,
    rec_min_width: u32,
    rec_pad: f32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawModelSpec {
    det_thresh: Option<f32>,
    det_box_thresh: Option<f32>,
    det_unclip: Option<f32>,
    det_max_side: Option<u32>,
    rec_height: Option<u32>,
    rec_min_width: Option<u32>,
    rec_pad: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ModelSpecFile {
    id: Option<String>,
    role: Option<String>,
    device: Option<String>,
    extends: Option<String>,
    #[serde(flatten)]
    spec: RawModelSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    pub bounds: [Point; 4],
    /// Центры символов по кадрам CTC, в долях ширины рамки.
    pub positions: Vec<f32>,
    pub frame_width: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OcrTimings {
    pub render_ms: u64,
    pub orientation_ms: u64,
    pub detection_ms: u64,
    pub recognition_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrPage {
    pub text: String,
    pub raw_text: String,
    pub confidence: f32,
    pub angle: u32,
    pub lines: Vec<OcrLine>,
    pub truncated: bool,
    pub timings: OcrTimings,
}

pub fn doctor_probe_png() -> Result<Vec<u8>, OcrError> {
    let image = DynamicImage::ImageRgb8(ImageBuffer::from_pixel(640, 96, Rgb([255, 255, 255])));
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| OcrError::Failed(format!("пробное изображение: {e}")))?;
    Ok(out.into_inner())
}

#[derive(Clone, Default)]
struct Recognized {
    text: String,
    confidence: f32,
    positions: Vec<f32>,
    frame_width: f32,
}

struct Onnx {
    session: Session,
    output: String,
}

impl Onnx {
    fn load(env: &Environment, path: &Path, threads: usize, arena: bool) -> Result<Self, OcrError> {
        if !path.is_file() {
            return Err(OcrError::Failed(format!("нет модели {}", path.display())));
        }
        let session = Session::builder(env)?
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(arena).into()])?
            .with_optimization_level(GraphOptimizationLevel::All)?
            .with_intra_threads(threads.max(1))?
            .with_inter_threads(1)?
            .with_memory_pattern(false)?
            .with_intra_op_spinning(false)?
            .commit_from_file(path)?;
        let output = session
            .outputs()
            .first()
            .map(|o| o.name().to_string())
            .ok_or_else(|| OcrError::Failed(format!("у {} нет выхода", path.display())))?;
        Ok(Self { session, output })
    }

    fn output_classes(&self) -> Option<i64> {
        let ValueType::Tensor { shape, .. } = self.session.outputs().first()?.dtype() else {
            return None;
        };
        shape.last().copied()
    }

    fn run(
        &mut self,
        shape: [usize; 4],
        input: Vec<f32>,
    ) -> Result<(Vec<i64>, Vec<f32>), OcrError> {
        let outputs = self
            .session
            .run(ort::inputs![ "x" => Tensor::from_array((shape, input))? ])?;
        let value = outputs
            .get(&self.output)
            .ok_or_else(|| OcrError::Failed("модель не вернула основной выход".into()))?;
        let (shape, data) = value.try_extract_tensor::<f32>()?;
        Ok((shape.to_vec(), data.to_vec()))
    }
}

pub struct Ocr {
    det: Onnx,
    rec: Onnx,
    rec2: Option<Onnx>,
    ori: Option<Onnx>,
    chars: Vec<String>,
    spec: ModelSpec,
    memory_mb: u64,
    render_max_px: u32,
    image_max_mpx: u32,
    min_confidence: f32,
    page_chars: usize,
}

impl Ocr {
    pub fn new(config: &OcrConfig) -> Result<Self, OcrError> {
        if !(0.0..=1.0).contains(&config.min_confidence)
            || config.page_chars == 0
            || config.render_max_px == 0
            || config.image_max_mpx == 0
        {
            return Err(OcrError::Failed("неверные ограничения OCR".into()));
        }
        let (spec, base_dir) = read_model_spec(&config.model_dir, config.base_model_dir.clone())?;
        let model_path = |name: &str| {
            let own = config.model_dir.join(name);
            if own.is_file() {
                own
            } else {
                base_dir.as_ref().map(|dir| dir.join(name)).unwrap_or(own)
            }
        };
        let env =
            zam_ml::environment(&config.ort_dylib).map_err(|e| OcrError::Failed(e.to_string()))?;
        let det = Onnx::load(&env, &model_path("det.onnx"), config.threads, config.arena)?;
        let rec_threads = if config.threads >= 2 {
            (config.threads / 2).max(1)
        } else {
            1
        };
        let rec_path = model_path("rec.onnx");
        let rec = Onnx::load(&env, &rec_path, rec_threads, config.arena)?;
        let rec2 = (config.threads >= 2)
            .then(|| Onnx::load(&env, &rec_path, rec_threads, config.arena))
            .transpose()?;
        let ori_path = model_path("ori.onnx");
        let ori = if ori_path.is_file() {
            Some(Onnx::load(&env, &ori_path, config.threads, config.arena)?)
        } else {
            None
        };
        let chars = read_recipe(&config.model_dir.join("rec.yml"))?;
        match rec.output_classes() {
            Some(n) if n == chars.len() as i64 => {}
            Some(n) => {
                return Err(OcrError::Failed(format!(
                    "распознаватель: классов {n}, словарь требует {}",
                    chars.len()
                )));
            }
            None => {
                return Err(OcrError::Failed(
                    "распознаватель: неизвестное число классов выхода".into(),
                ));
            }
        }
        Ok(Self {
            det,
            rec,
            rec2,
            ori,
            chars,
            spec,
            memory_mb: config.memory_mb,
            render_max_px: config.render_max_px,
            image_max_mpx: config.image_max_mpx,
            min_confidence: config.min_confidence,
            page_chars: config.page_chars,
        })
    }

    pub fn recognize(&mut self, bytes: &[u8]) -> Result<OcrPage, OcrError> {
        let image = decode_image(
            bytes,
            self.render_max_px,
            self.image_max_mpx,
            self.memory_mb,
        )?;
        self.recognize_image(image)
    }

    pub fn recognize_tiff(&mut self, bytes: &[u8], page: u32) -> Result<OcrPage, OcrError> {
        use tiff::decoder::{Decoder, DecodingResult, Limits};

        if page == 0 {
            return Err(OcrError::Failed("ocr_error: tiff_seek (page = 0)".into()));
        }
        let limit =
            usize::try_from(self.memory_mb.saturating_mul(1024 * 1024) / 4).unwrap_or(usize::MAX);
        let mut decoder = Decoder::new(Cursor::new(bytes))
            .map_err(|e| OcrError::Failed(format!("ocr_error: tiff: {e}")))?
            .with_limits({
                let mut limits = Limits::default();
                limits.decoding_buffer_size = limit;
                limits.intermediate_buffer_size = limit;
                limits.ifd_value_size = 1024 * 1024;
                limits
            });
        decoder
            .seek_to_image(page.checked_sub(1).unwrap_or(u32::MAX) as usize)
            .map_err(|e| OcrError::Failed(format!("ocr_error: tiff_seek: {e}")))?;
        let (width, height) = decoder
            .dimensions()
            .map_err(|e| OcrError::Failed(format!("ocr_error: tiff_dimensions: {e}")))?;
        if width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > u64::from(self.image_max_mpx) * 1_000_000
        {
            return Err(OcrError::ImageTooLarge);
        }
        let color = decoder
            .colortype()
            .map_err(|e| OcrError::Failed(format!("ocr_error: tiff_color: {e}")))?;
        let orientation = decoder.get_tag_u32(tiff::tags::Tag::Orientation).ok();
        let decoded = decoder
            .read_image()
            .map_err(|e| OcrError::Failed(format!("ocr_error: tiff_decode: {e}")))?;
        let samples = match decoded {
            DecodingResult::U8(values) => values,
            DecodingResult::U16(values) => values.into_iter().map(|v| (v / 257) as u8).collect(),
            _ => {
                return Err(OcrError::Failed(
                    "ocr_error: tiff_unsupported (тип образца)".into(),
                ));
            }
        };
        let count = width as usize * height as usize;
        let channels = match color {
            tiff::ColorType::Gray(_) => 1,
            tiff::ColorType::GrayA(_) => 2,
            tiff::ColorType::RGB(_) => 3,
            tiff::ColorType::RGBA(_) | tiff::ColorType::CMYK(_) => 4,
            tiff::ColorType::YCbCr(_) => 3,
            _ => {
                return Err(OcrError::Failed(format!(
                    "ocr_error: tiff_unsupported ({color:?})"
                )));
            }
        };
        if samples.len() != count.saturating_mul(channels) {
            return Err(OcrError::Failed(
                "ocr_error: tiff_decode (неверная длина буфера)".into(),
            ));
        }
        let gray = ImageBuffer::from_fn(width, height, |x, y| {
            let offset = (y as usize * width as usize + x as usize) * channels;
            let value = match color {
                tiff::ColorType::Gray(_) | tiff::ColorType::GrayA(_) => samples[offset],
                tiff::ColorType::YCbCr(_) => samples[offset],
                tiff::ColorType::RGB(_) | tiff::ColorType::RGBA(_) => {
                    let r = samples[offset] as f32;
                    let g = samples[offset + 1] as f32;
                    let b = samples[offset + 2] as f32;
                    (0.299 * r + 0.587 * g + 0.114 * b).round() as u8
                }
                tiff::ColorType::CMYK(_) => {
                    let c = samples[offset] as u16;
                    let m = samples[offset + 1] as u16;
                    let y = samples[offset + 2] as u16;
                    let k = samples[offset + 3] as u16;
                    let r = 255 - c.saturating_add(k).min(255);
                    let g = 255 - m.saturating_add(k).min(255);
                    let b = 255 - y.saturating_add(k).min(255);
                    ((299 * r + 587 * g + 114 * b) / 1000) as u8
                }
                _ => unreachable!(),
            };
            image::Luma([value])
        });
        let mut image = DynamicImage::ImageLuma8(gray);
        if let Some(orientation) =
            orientation.and_then(|o| image::metadata::Orientation::from_exif(o as u8))
        {
            image.apply_orientation(orientation);
        }
        self.recognize_image(image)
    }

    pub fn recognize_image(&mut self, image: DynamicImage) -> Result<OcrPage, OcrError> {
        let started = Instant::now();
        let image = normalize_image(image, self.render_max_px, self.image_max_mpx)?;
        let render_ms = started.elapsed().as_millis() as u64;
        let started = Instant::now();
        let (image, angle) = self.orient(image)?;
        let orientation_ms = started.elapsed().as_millis() as u64;
        let started = Instant::now();
        let boxes = self.detect(&image)?;
        let detection_ms = started.elapsed().as_millis() as u64;
        let started = Instant::now();
        let source = image.into_luma8();
        let mut crops = Vec::with_capacity(boxes.len());
        for b in &boxes {
            crops.push(crop(&source, b));
        }
        let recognized = self.recognize_crops(&crops)?;
        let recognition_ms = started.elapsed().as_millis() as u64;
        let mut lines = Vec::new();
        let mut raw_lines = Vec::new();
        let mut chars = 0usize;
        let mut truncated = false;
        for (b, recognized) in boxes.into_iter().zip(recognized) {
            if recognized.confidence < self.min_confidence || recognized.text.trim().is_empty() {
                continue;
            }
            let raw_text = recognized.text.clone();
            let mut text = fix_scripts(&recognized.text);
            let left = self.page_chars.saturating_sub(chars);
            if text.chars().count() > left {
                text = text.chars().take(left).collect();
                truncated = true;
            }
            chars += text.chars().count();
            if !text.is_empty() {
                let text_len = text.chars().count();
                raw_lines.push(OcrLine {
                    text: raw_text,
                    confidence: recognized.confidence,
                    bounds: b,
                    positions: Vec::new(),
                    frame_width: recognized.frame_width,
                });
                lines.push(OcrLine {
                    text,
                    confidence: recognized.confidence,
                    bounds: b,
                    positions: recognized.positions.into_iter().take(text_len).collect(),
                    frame_width: recognized.frame_width,
                });
            }
            if chars == self.page_chars {
                truncated = true;
                break;
            }
        }
        let confidence = if lines.is_empty() {
            0.0
        } else {
            lines.iter().map(|l| l.confidence).sum::<f32>() / lines.len() as f32
        };
        let (width, height) = source.dimensions();
        let text = geometric_text(&lines, width, height, width as f32, height as f32)?;
        let raw_text = geometric_text(&raw_lines, width, height, width as f32, height as f32)?;
        Ok(OcrPage {
            text,
            raw_text,
            confidence,
            angle,
            lines,
            truncated,
            timings: OcrTimings {
                render_ms,
                orientation_ms,
                detection_ms,
                recognition_ms,
            },
        })
    }

    fn orient(&mut self, image: DynamicImage) -> Result<(DynamicImage, u32), OcrError> {
        let Some(model) = &mut self.ori else {
            return Ok((image, 0));
        };
        let (w, h) = image.dimensions();
        let scale = 256.0 / w.min(h).max(1) as f32;
        let rw = ((w as f32 * scale).round() as u32).max(224);
        let rh = ((h as f32 * scale).round() as u32).max(224);
        let resized = orientation_resize(&image, rw, rh)?;
        let x0 = (rw - 224) / 2;
        let y0 = (rh - 224) / 2;
        let cropped = image::imageops::crop_imm(&resized, x0, y0, 224, 224).to_image();
        let input = tensor_rgb(&cropped, &MEAN, &STD, false);
        let (_, out) = model.run([1, 3, 224, 224], input)?;
        if out.len() < 4 {
            return Err(OcrError::Failed(
                "ориентация: выход короче четырёх классов".into(),
            ));
        }
        let (index, probability) = out[..4]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("четыре класса");
        let angle = if *probability >= ORIENTATION_MIN_CONFIDENCE {
            [0, 270, 180, 90][index]
        } else {
            0
        };
        Ok((
            match angle {
                90 => image.rotate90(),
                180 => image.rotate180(),
                270 => image.rotate270(),
                _ => image,
            },
            angle,
        ))
    }

    fn detect(&mut self, image: &DynamicImage) -> Result<Vec<[Point; 4]>, OcrError> {
        let (w, h) = image.dimensions();
        let ratio = (self.spec.det_max_side as f32 / w.max(h).max(1) as f32).min(1.0);
        let rw = (((w as f32 * ratio) / 32.0).round() as u32).max(1) * 32;
        let rh = (((h as f32 * ratio) / 32.0).round() as u32).max(1) * 32;
        let gray = image
            .as_luma8()
            .expect("normalize_image возвращает изображение в оттенках серого");
        let resized = image::imageops::resize(gray, rw, rh, image::imageops::FilterType::Triangle);
        let input = tensor_gray(&resized, &MEAN, &STD);
        let (shape, probability) = self.det.run([1, 3, rh as usize, rw as usize], input)?;
        if shape.len() != 4 || shape[0] != 1 || shape[1] != 1 {
            return Err(OcrError::Failed(format!(
                "детектор: форма выхода {shape:?}"
            )));
        }
        let out_w = shape[3] as usize;
        let out_h = shape[2] as usize;
        let mut components = components(&probability, out_w, out_h, self.spec.det_thresh);
        components.truncate(MAX_CANDIDATES);
        let mut boxes = Vec::new();
        for points in components {
            let (b, short) = min_box(&points);
            if short < 3.0 || score(&probability, out_w, out_h, &b) < self.spec.det_box_thresh {
                continue;
            }
            let expanded = unclip(b, self.spec.det_unclip);
            let short = (expanded[1] - expanded[0])
                .x
                .hypot((expanded[1] - expanded[0]).y)
                .min(
                    (expanded[3] - expanded[0])
                        .x
                        .hypot((expanded[3] - expanded[0]).y),
                );
            if short < 5.0 {
                continue;
            }
            let sx = out_w as f32 / w as f32;
            let sy = out_h as f32 / h as f32;
            let mut b = expanded;
            for p in &mut b {
                p.x = (p.x / sx).round().clamp(0.0, w as f32);
                p.y = (p.y / sy).round().clamp(0.0, h as f32);
            }
            if (b[1] - b[0]).x.abs() <= 3.0 || (b[3] - b[0]).y.abs() <= 3.0 {
                continue;
            }
            boxes.push(b);
        }
        boxes.sort_by(|a, b| a[0].y.total_cmp(&b[0].y).then(a[0].x.total_cmp(&b[0].x)));
        for i in 0..boxes.len().saturating_sub(1) {
            for j in (0..=i).rev() {
                if (boxes[j + 1][0].y - boxes[j][0].y).abs() < 10.0
                    && boxes[j + 1][0].x < boxes[j][0].x
                {
                    boxes.swap(j, j + 1);
                } else {
                    break;
                }
            }
        }
        Ok(boxes)
    }

    fn recognize_crops(&mut self, crops: &[GrayImage]) -> Result<Vec<Recognized>, OcrError> {
        let mut order: Vec<usize> = (0..crops.len()).collect();
        order.sort_by(|&a, &b| {
            (crops[a].width() as f32 / crops[a].height().max(1) as f32)
                .total_cmp(&(crops[b].width() as f32 / crops[b].height().max(1) as f32))
        });
        let batches: Vec<Vec<usize>> = order.chunks(REC_BATCH).map(<[usize]>::to_vec).collect();
        let recognized = if let Some(rec2) = &mut self.rec2 {
            let mut left = Vec::with_capacity(batches.len().div_ceil(2));
            let mut right = Vec::with_capacity(batches.len() / 2);
            for (index, batch) in batches.into_iter().enumerate() {
                if index % 2 == 0 {
                    left.push(batch);
                } else {
                    right.push(batch);
                }
            }
            let (rec, chars, spec) = (&mut self.rec, &self.chars, self.spec);
            std::thread::scope(|scope| {
                let first = scope.spawn(|| recognize_batches(rec, chars, spec, crops, left));
                let second = scope.spawn(|| recognize_batches(rec2, chars, spec, crops, right));
                let first = first
                    .join()
                    .map_err(|_| OcrError::Failed("распознаватель: паника потока".into()))??;
                let second = second
                    .join()
                    .map_err(|_| OcrError::Failed("распознаватель: паника потока".into()))??;
                Ok::<Vec<(usize, Recognized)>, OcrError>(
                    first.into_iter().chain(second).collect::<Vec<_>>(),
                )
            })?
        } else {
            recognize_batches(&mut self.rec, &self.chars, self.spec, crops, batches)?
        };
        let mut out = vec![Recognized::default(); crops.len()];
        for (index, value) in recognized {
            out[index] = value;
        }
        Ok(out)
    }
}

fn recognize_batches(
    rec: &mut Onnx,
    chars: &[String],
    spec: ModelSpec,
    crops: &[GrayImage],
    batches: Vec<Vec<usize>>,
) -> Result<Vec<(usize, Recognized)>, OcrError> {
    let mut out = Vec::new();
    for batch in batches {
        let ratio = batch.iter().fold(
            spec.rec_min_width as f32 / spec.rec_height as f32,
            |best, &i| {
                best.max(spec.rec_pad * crops[i].width() as f32 / crops[i].height().max(1) as f32)
            },
        );
        let width = ((spec.rec_height as f32 * ratio).ceil() as usize)
            .div_ceil(REC_WIDTH_ALIGN)
            .saturating_mul(REC_WIDTH_ALIGN)
            .min(MAX_REC_WIDTH);
        let height = spec.rec_height as usize;
        let mut input = vec![0.0; batch.len() * 3 * height * width];
        let mut used_widths = Vec::with_capacity(batch.len());
        for (row, &i) in batch.iter().enumerate() {
            let crop = &crops[i];
            let rw = ((height as f32 * crop.width() as f32 / crop.height().max(1) as f32)
                .ceil()
                .min(width as f32) as u32)
                .max(1);
            used_widths.push(rw);
            let resized = image::imageops::resize(
                crop,
                rw,
                height as u32,
                image::imageops::FilterType::Triangle,
            );
            let plane = height * width;
            for (x, y, pixel) in resized.enumerate_pixels() {
                let v = (pixel[0] as f32 / 255.0 - 0.5) / 0.5;
                for c in 0..3 {
                    input[row * 3 * plane + c * plane + y as usize * width + x as usize] = v;
                }
            }
        }
        let (shape, probabilities) = rec.run([batch.len(), 3, height, width], input)?;
        let classes = chars.len();
        if shape.len() != 3
            || shape[0] != batch.len() as i64
            || shape[1] <= 0
            || shape[2] != classes as i64
            || probabilities.len() != batch.len() * shape[1] as usize * classes
        {
            return Err(OcrError::Failed(format!(
                "распознаватель: неожиданная форма выхода {shape:?}"
            )));
        }
        let steps = shape[1] as usize;
        for (row, &i) in batch.iter().enumerate() {
            let position_scale = width as f32 / used_widths[row] as f32;
            let mut text = String::new();
            let mut confidence = Vec::new();
            let mut positions = Vec::new();
            let mut previous = 0;
            for step in 0..steps {
                let start = (row * steps + step) * classes;
                let values = &probabilities[start..start + classes];
                let (class, value) = values
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .expect("непустой алфавит");
                if class != previous && class != 0 {
                    text.push_str(&chars[class]);
                    confidence.push(*value);
                    positions.push((step as f32 + 0.5) / steps as f32 * position_scale);
                }
                previous = class;
            }
            let mean = if confidence.is_empty() {
                0.0
            } else {
                confidence.iter().sum::<f32>() / confidence.len() as f32
            };
            out.push((
                i,
                Recognized {
                    text,
                    confidence: mean,
                    positions,
                    frame_width: position_scale / steps as f32,
                },
            ));
        }
    }
    Ok(out)
}

pub fn pdf_layout_text(
    page: &OcrPage,
    image_width: u32,
    image_height: u32,
    page_width: f32,
    page_height: f32,
) -> Result<String, OcrError> {
    geometric_text(
        &page.lines,
        image_width,
        image_height,
        page_width,
        page_height,
    )
}

fn geometric_text(
    lines: &[OcrLine],
    image_width: u32,
    image_height: u32,
    page_width: f32,
    page_height: f32,
) -> Result<String, OcrError> {
    if image_width == 0 || image_height == 0 || page_width <= 0.0 || page_height <= 0.0 {
        return Err(OcrError::Failed(
            "OCR PDF: неверные размеры страницы".into(),
        ));
    }
    let mut glyphs = Vec::new();
    for line in lines {
        let (bounds, _) = min_box(&line.bounds);
        let count = line.text.chars().count();
        for (index, c) in line.text.chars().enumerate() {
            let u = line
                .positions
                .get(index)
                .copied()
                .unwrap_or((index as f32 + 0.5) / count.max(1) as f32)
                .clamp(0.0, 1.0);
            let half = line
                .frame_width
                .max(1.0 / count.max(1) as f32 / 2.0)
                .min(0.5);
            let point = |u: f32| {
                let top = bounds[0] * (1.0 - u) + bounds[1] * u;
                let bottom = bounds[3] * (1.0 - u) + bounds[2] * u;
                (top, bottom)
            };
            let (top0, bottom0) = point((u - half).max(0.0));
            let (top1, bottom1) = point((u + half).min(1.0));
            let x0 = top0.x.min(bottom0.x) / image_width as f32 * page_width;
            let x1 = top1.x.max(bottom1.x) / image_width as f32 * page_width;
            let y_top = top0.y.min(top1.y).min(bottom0.y).min(bottom1.y);
            let y_bottom = top0.y.max(top1.y).max(bottom0.y).max(bottom1.y);
            let y0 = page_height - y_bottom / image_height as f32 * page_height;
            let y1 = page_height - y_top / image_height as f32 * page_height;
            glyphs.push(crate::pdf_layout::Glyph {
                c,
                x0,
                y0,
                x1: x1.max(x0 + 0.01),
                y1: y1.max(y0 + 0.01),
                size: (y1 - y0).max(0.01),
            });
        }
    }
    let mut clock = crate::pdf_layout::Clock::new(Instant::now() + Duration::from_secs(5));
    let rows = crate::pdf_layout::page_rows(&glyphs, &mut clock);
    Ok(crate::pdf_layout::join_rows(&rows, 0.0, page_height).text)
}

fn tensor_gray(image: &GrayImage, mean: &[f32; 3], std: &[f32; 3]) -> Vec<f32> {
    let plane = image.width() as usize * image.height() as usize;
    let mut table = [[0.0; 256]; 3];
    for c in 0..3 {
        for (value, normalized) in table[c].iter_mut().enumerate() {
            *normalized = (value as f32 / 255.0 - mean[c]) / std[c];
        }
    }
    let mut out = vec![0.0; plane * 3];
    for c in 0..3 {
        for (normalized, pixel) in out[c * plane..(c + 1) * plane]
            .iter_mut()
            .zip(image.pixels())
        {
            *normalized = table[c][pixel[0] as usize];
        }
    }
    out
}

fn tensor_rgb(image: &RgbImage, mean: &[f32; 3], std: &[f32; 3], bgr: bool) -> Vec<f32> {
    let plane = image.width() as usize * image.height() as usize;
    let mut out = vec![0.0; plane * 3];
    for (i, pixel) in image.pixels().enumerate() {
        for c in 0..3 {
            let channel = if bgr { 2 - c } else { c };
            out[c * plane + i] = (pixel[channel] as f32 / 255.0 - mean[c]) / std[c];
        }
    }
    out
}

fn components(prob: &[f32], width: usize, height: usize, threshold: f32) -> Vec<Vec<Point>> {
    let mut seen = vec![false; prob.len()];
    let mut out = Vec::new();
    for start in 0..prob.len() {
        if seen[start] || prob[start] <= threshold {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![start];
        let mut points = Vec::new();
        while let Some(i) = stack.pop() {
            let x = i % width;
            let y = i / width;
            let mut boundary = false;
            for (nx, ny) in [
                (x.wrapping_sub(1), y),
                (x + 1, y),
                (x, y.wrapping_sub(1)),
                (x, y + 1),
            ] {
                if nx >= width || ny >= height {
                    boundary = true;
                    continue;
                }
                let n = ny * width + nx;
                if prob[n] <= threshold {
                    boundary = true;
                }
                if !seen[n] && prob[n] > threshold {
                    seen[n] = true;
                    stack.push(n);
                }
            }
            if boundary {
                points.push(Point::new(x as f32, y as f32));
            }
        }
        out.push(points);
    }
    out
}

fn crop(source: &GrayImage, b: &[Point; 4]) -> GrayImage {
    let width = (b[1] - b[0])
        .x
        .hypot((b[1] - b[0]).y)
        .max((b[2] - b[3]).x.hypot((b[2] - b[3]).y))
        .round()
        .max(1.0) as u32;
    let height = (b[3] - b[0])
        .x
        .hypot((b[3] - b[0]).y)
        .max((b[2] - b[1]).x.hypot((b[2] - b[1]).y))
        .round()
        .max(1.0) as u32;
    let stride = source.width() as usize;
    let pixels = source.as_raw();
    let sample = |p: Point| {
        let x = p.x.clamp(0.0, source.width().saturating_sub(1) as f32);
        let y = p.y.clamp(0.0, source.height().saturating_sub(1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(stride - 1);
        let y1 = (y0 + 1).min(source.height() as usize - 1);
        let dx = x - x0 as f32;
        let dy = y - y0 as f32;
        let top =
            pixels[y0 * stride + x0] as f32 * (1.0 - dx) + pixels[y0 * stride + x1] as f32 * dx;
        let bottom =
            pixels[y1 * stride + x0] as f32 * (1.0 - dx) + pixels[y1 * stride + x1] as f32 * dx;
        (top * (1.0 - dy) + bottom * dy).round() as u8
    };
    let mut out = vec![0; width as usize * height as usize];
    for x in 0..width {
        let u = (x as f32 + 0.5) / width as f32;
        let top = b[0] * (1.0 - u) + b[1] * u;
        let bottom = b[3] * (1.0 - u) + b[2] * u;
        for y in 0..height {
            let v = (y as f32 + 0.5) / height as f32;
            out[y as usize * width as usize + x as usize] = sample(top * (1.0 - v) + bottom * v);
        }
    }
    let mut out = GrayImage::from_vec(width, height, out).expect("размер вырезанной строки");
    if height as f32 / width.max(1) as f32 >= 1.5 {
        out = image::imageops::rotate90(&out);
    }
    out
}

fn fix_scripts(text: &str) -> String {
    const CYR: &str = "АВЕКМНОРСТХаеорсухіјѕ";
    const LAT: &str = "ABEKMHOPCTXaeopcyxijs";
    let homo = |c| CYR.contains(c) || LAT.contains(c);
    let map = |c: char, to_latin: bool| {
        let (from, to) = if to_latin { (CYR, LAT) } else { (LAT, CYR) };
        from.chars()
            .position(|old| old == c)
            .and_then(|i| to.chars().nth(i))
            .unwrap_or(c)
    };
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        let cyrillic = word.chars().any(|c| ('Ѐ'..='ӿ').contains(&c));
        let latin = word.chars().any(|c| c.is_ascii_alphabetic());
        let to_latin = if cyrillic && latin {
            let own_cyr = word
                .chars()
                .filter(|&c| ('Ѐ'..='ӿ').contains(&c) && !homo(c))
                .count();
            let own_lat = word
                .chars()
                .filter(|&c| c.is_ascii_alphabetic() && !homo(c))
                .count();
            own_lat > own_cyr
        } else {
            false
        };
        let to_cyr = cyrillic
            && latin
            && !to_latin
            && word
                .chars()
                .filter(|&c| ('Ѐ'..='ӿ').contains(&c) && !homo(c))
                .count()
                > word
                    .chars()
                    .filter(|&c| c.is_ascii_alphabetic() && !homo(c))
                    .count();
        if to_latin || to_cyr {
            out.extend(word.chars().map(|c| map(c, to_latin)));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn limited_image_reader(
    bytes: &[u8],
    format: ImageFormat,
    memory_mb: u64,
) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(memory_mb.saturating_mul(1024 * 1024) / 4);
    reader.limits(limits);
    reader
}

fn decode_image(
    bytes: &[u8],
    render_max_px: u32,
    image_max_mpx: u32,
    memory_mb: u64,
) -> Result<DynamicImage, OcrError> {
    let kind = crate::sniff_image(bytes)
        .ok_or_else(|| OcrError::Failed("не PNG, JPEG или WebP".into()))?;
    let format = match kind {
        crate::ImageKind::Png => ImageFormat::Png,
        crate::ImageKind::Jpeg => ImageFormat::Jpeg,
        crate::ImageKind::Webp => ImageFormat::WebP,
        crate::ImageKind::Gif => {
            return Err(OcrError::Failed("GIF не поддерживается OCR".into()));
        }
    };
    let stripped = (kind == crate::ImageKind::Png).then(|| crate::thumb::strip_png_chunks(bytes));
    let bytes = stripped.as_deref().unwrap_or(bytes);
    let (width, height) = limited_image_reader(bytes, format, memory_mb).into_dimensions()?;
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > u64::from(image_max_mpx) * 1_000_000
    {
        return Err(OcrError::ImageTooLarge);
    }
    let mut decoder = limited_image_reader(bytes, format, memory_mb).into_decoder()?;
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    normalize_image(image, render_max_px, image_max_mpx)
}

fn orientation_resize(image: &DynamicImage, width: u32, height: u32) -> Result<RgbImage, OcrError> {
    let image = image.to_rgb8();
    let pixel_type = image
        .pixel_type()
        .ok_or_else(|| OcrError::Failed("RGB-пиксель не поддерживается ресайзером".into()))?;
    let mut resized = ResizeImage::new(width, height, pixel_type);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Box));
    Resizer::new()
        .resize(&image, &mut resized, &options)
        .map_err(|e| OcrError::Failed(format!("уменьшение для ориентации: {e}")))?;
    ImageBuffer::from_raw(width, height, resized.buffer().to_vec())
        .ok_or_else(|| OcrError::Failed("неверный размер изображения ориентации".into()))
}

fn normalize_image(
    image: DynamicImage,
    render_max_px: u32,
    image_max_mpx: u32,
) -> Result<DynamicImage, OcrError> {
    let (width, height) = image.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > u64::from(image_max_mpx) * 1_000_000
    {
        return Err(OcrError::ImageTooLarge);
    }
    let image = DynamicImage::ImageLuma8(image.into_luma8());
    let side = width.max(height);
    if side <= render_max_px {
        return Ok(image);
    }
    let scale = |value: u32| {
        (u64::from(value) * u64::from(render_max_px) / u64::from(side))
            .clamp(1, u64::from(u32::MAX)) as u32
    };
    let (width, height) = (scale(width), scale(height));
    let pixel_type = image
        .pixel_type()
        .ok_or_else(|| OcrError::Failed("серый пиксель не поддерживается ресайзером".into()))?;
    let mut resized = ResizeImage::new(width, height, pixel_type);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    Resizer::new()
        .resize(&image, &mut resized, &options)
        .map_err(|e| OcrError::Failed(format!("уменьшение страницы: {e}")))?;
    let gray = ImageBuffer::from_raw(width, height, resized.buffer().to_vec())
        .ok_or_else(|| OcrError::Failed("неверный размер уменьшенной страницы".into()))?;
    Ok(DynamicImage::ImageLuma8(gray))
}

fn parse_model_spec(path: &Path) -> Result<ModelSpecFile, OcrError> {
    let text = std::fs::read_to_string(path)?;
    toml::from_str(&text).map_err(|e| OcrError::Failed(format!("{}: {e}", path.display())))
}

fn read_model_spec(
    model_dir: &Path,
    base_override: Option<PathBuf>,
) -> Result<(ModelSpec, Option<PathBuf>), OcrError> {
    let own = parse_model_spec(&model_dir.join("model.toml"))?;
    let base_dir = own
        .extends
        .as_ref()
        .map(|id| {
            if id.is_empty()
                || id == "."
                || id == ".."
                || id.contains(['/', '\\'])
                || id.chars().any(char::is_control)
            {
                return Err(OcrError::Failed("OCR: неверное имя extends".into()));
            }
            let dir = match &base_override {
                Some(dir) => dir.clone(),
                None => model_dir
                    .parent()
                    .ok_or_else(|| {
                        OcrError::Failed("OCR: у набора нет родительского каталога".into())
                    })?
                    .join(id),
            };
            let base = parse_model_spec(&dir.join("model.toml"))?;
            if base.extends.is_some() {
                return Err(OcrError::Failed(
                    "OCR: допускается только одна ступень extends".into(),
                ));
            }
            Ok(dir)
        })
        .transpose()?;
    let base = base_dir
        .as_ref()
        .map(|dir| parse_model_spec(&dir.join("model.toml")))
        .transpose()?;
    let base_spec = base.as_ref().map(|m| &m.spec);
    let value = |pick: fn(&RawModelSpec) -> Option<f32>| {
        pick(&own.spec).or_else(|| base_spec.and_then(pick))
    };
    let integer = |pick: fn(&RawModelSpec) -> Option<u32>| {
        pick(&own.spec).or_else(|| base_spec.and_then(pick))
    };
    let required = |value: Option<f32>, name: &str| {
        value.ok_or_else(|| OcrError::Failed(format!("OCR model.toml: нет {name}")))
    };
    let required_u32 = |value: Option<u32>, name: &str| {
        value.ok_or_else(|| OcrError::Failed(format!("OCR model.toml: нет {name}")))
    };
    let spec = ModelSpec {
        det_thresh: required(value(|s| s.det_thresh), "det_thresh")?,
        det_box_thresh: required(value(|s| s.det_box_thresh), "det_box_thresh")?,
        det_unclip: required(value(|s| s.det_unclip), "det_unclip")?,
        det_max_side: required_u32(integer(|s| s.det_max_side), "det_max_side")?,
        rec_height: required_u32(integer(|s| s.rec_height), "rec_height")?,
        rec_min_width: required_u32(integer(|s| s.rec_min_width), "rec_min_width")?,
        rec_pad: required(value(|s| s.rec_pad), "rec_pad")?,
    };
    if !(0.0..1.0).contains(&spec.det_thresh)
        || !(0.0..=1.0).contains(&spec.det_box_thresh)
        || !spec.det_unclip.is_finite()
        || spec.det_unclip <= 0.0
        || spec.det_max_side < 32
        || !spec.det_max_side.is_multiple_of(32)
        || spec.rec_height == 0
        || spec.rec_min_width == 0
        || !spec.rec_pad.is_finite()
        || spec.rec_pad <= 0.0
    {
        return Err(OcrError::Failed(
            "OCR model.toml: параметры вне пределов".into(),
        ));
    }
    Ok((spec, base_dir))
}

fn read_recipe(path: &Path) -> Result<Vec<String>, OcrError> {
    let text = std::fs::read_to_string(path)?;
    let mut chars = vec!["<blank>".to_string()];
    let mut in_chars = false;
    for line in text.lines() {
        if line.trim_end() == "  character_dict:" {
            in_chars = true;
            continue;
        }
        if !in_chars {
            continue;
        }
        let Some(raw) = line.strip_prefix("  - ") else {
            if !line.starts_with("    ") && !line.trim().is_empty() {
                break;
            }
            continue;
        };
        let value = if raw == "''''" {
            "'".to_string()
        } else if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
            raw[1..raw.len() - 1].replace("''", "'")
        } else if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
            raw[1..raw.len() - 1].replace("\\\"", "\"")
        } else {
            raw.to_string()
        };
        chars.push(value);
    }
    if chars.len() < 3 {
        return Err(OcrError::Failed(format!(
            "{}: пустой character_dict",
            path.display()
        )));
    }
    let mut unique = HashSet::new();
    if let Some(duplicate) = chars.iter().find(|c| !unique.insert((*c).clone())) {
        return Err(OcrError::Failed(format!(
            "{}: повтор символа {duplicate:?} в character_dict",
            path.display()
        )));
    }
    chars.push(" ".to_string());
    Ok(chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_reads_single_characters() {
        let dir =
            PathBuf::from("target/test-tmp").join(format!("zam-ocr-recipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rec.yml");
        std::fs::write(
            &path,
            "PreProcess:\n  transform_ops:\n  - RecResizeImg:\n      image_shape:\n      - 3\n      - 48\n      - 320\nPostProcess:\n  character_dict:\n  - '!'\n  - ''''\n  - $\n  - А\n",
        )
        .unwrap();
        let chars = read_recipe(&path).unwrap();
        assert_eq!(chars, ["<blank>", "!", "'", "$", "А", " "]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recipe_rejects_duplicate_characters() {
        let dir = PathBuf::from("target/test-tmp")
            .join(format!("zam-ocr-recipe-duplicate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rec.yml");
        std::fs::write(&path, "PostProcess:\n  character_dict:\n  - А\n  - А\n").unwrap();
        assert!(
            read_recipe(&path)
                .unwrap_err()
                .to_string()
                .contains("повтор")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn model_spec_inherits_base_once() {
        let dir = PathBuf::from("target/test-tmp")
            .join(format!("zam-ocr-model-spec-{}", std::process::id()));
        let base = dir.join("base");
        let own = dir.join("own");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            base.join("model.toml"),
            "id = 'base'\nrole = 'ocr'\ndevice = 'cpu'\ndet_thresh = 0.2\ndet_box_thresh = 0.45\ndet_unclip = 1.4\ndet_max_side = 1600\nrec_height = 48\nrec_min_width = 640\nrec_pad = 1.5\n",
        )
        .unwrap();
        std::fs::write(
            own.join("model.toml"),
            "id = 'own'\nrole = 'ocr'\ndevice = 'cpu'\nextends = 'base'\nrec_pad = 1.0\nrec_min_width = 320\n",
        )
        .unwrap();
        let (spec, inherited) = read_model_spec(&own, None).unwrap();
        assert_eq!(spec.det_max_side, 1600);
        assert_eq!(spec.rec_min_width, 320);
        assert_eq!(spec.rec_pad, 1.0);
        assert_eq!(inherited, Some(base));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn crop_gray_preserves_bilinear_values() {
        let source = GrayImage::from_vec(2, 2, vec![10, 20, 30, 40]).unwrap();
        let bounds = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: 1.0 },
            Point { x: 0.0, y: 1.0 },
        ];
        assert_eq!(crop(&source, &bounds).get_pixel(0, 0)[0], 25);
    }

    #[test]
    fn detector_gray_tensor_matches_rgb_tensor() {
        let gray = GrayImage::from_fn(3, 2, |x, y| image::Luma([(x + y * 3) as u8 * 40]));
        let rgb = RgbImage::from_fn(3, 2, |x, y| {
            let value = gray.get_pixel(x, y)[0];
            Rgb([value, value, value])
        });
        assert_eq!(
            tensor_gray(&gray, &MEAN, &STD),
            tensor_rgb(&rgb, &MEAN, &STD, true)
        );
    }

    #[test]
    fn image_limits_and_resize_are_enforced() {
        let image = DynamicImage::new_rgb8(100, 50);
        let resized = normalize_image(image, 50, 1).unwrap();
        assert_eq!(resized.dimensions(), (50, 25));
        assert!(matches!(
            normalize_image(DynamicImage::new_rgb8(1001, 1000), 4096, 1),
            Err(OcrError::ImageTooLarge)
        ));
    }

    #[test]
    fn orientation_resize_averages_source_area() {
        let image = DynamicImage::ImageLuma8(ImageBuffer::from_fn(4, 4, |x, y| {
            let value = match (x < 2, y < 2) {
                (true, true) => 40,
                (false, true) => 80,
                (true, false) => 120,
                (false, false) => 160,
            };
            image::Luma([value])
        }));
        let resized = orientation_resize(&image, 2, 2).unwrap();
        let values: Vec<u8> = resized.pixels().map(|p| p[0]).collect();
        assert_eq!(values, [40, 80, 120, 160]);
    }

    #[test]
    fn mixed_words_choose_dominant_script() {
        assert_eq!(fix_scripts("РаddlеОСR"), "PaddleOCR");
        assert_eq!(fix_scripts("СТС"), "СТС");
    }

    fn layout_line(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> OcrLine {
        OcrLine {
            text: text.into(),
            confidence: 1.0,
            bounds: [
                Point::new(x0, y0),
                Point::new(x1, y0),
                Point::new(x1, y1),
                Point::new(x0, y1),
            ],
            positions: Vec::new(),
            frame_width: 0.0,
        }
    }

    fn layout_page(lines: Vec<OcrLine>, angle: u32) -> OcrPage {
        OcrPage {
            text: String::new(),
            raw_text: String::new(),
            confidence: 1.0,
            angle,
            lines,
            truncated: false,
            timings: OcrTimings::default(),
        }
    }

    #[test]
    fn layout_reads_interleaved_columns_in_reading_order() {
        let page = layout_page(
            vec![
                layout_line("L0", 10.0, 10.0, 40.0, 20.0),
                layout_line("R0", 60.0, 10.0, 90.0, 20.0),
                layout_line("L1", 10.0, 30.0, 40.0, 40.0),
                layout_line("R1", 60.0, 30.0, 90.0, 40.0),
            ],
            0,
        );
        let text = pdf_layout_text(&page, 100, 100, 100.0, 100.0).unwrap();
        assert_eq!(
            text.lines()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>(),
            ["L0", "L1", "R0", "R1"]
        );
    }

    #[test]
    fn layout_keeps_upright_coordinates_after_page_rotation() {
        let page = layout_page(
            vec![
                layout_line("first", 10.0, 10.0, 50.0, 20.0),
                layout_line("second", 10.0, 30.0, 50.0, 40.0),
            ],
            270,
        );
        let text = pdf_layout_text(&page, 100, 100, 100.0, 100.0).unwrap();
        assert_eq!(text, "first\nsecond");
    }

    #[test]
    fn components_omit_interior_without_changing_hull() {
        let prob = [0.8; 25];
        let c = components(&prob, 5, 5, 0.2);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].len(), 16);
        let (boundary, _) = min_box(&c[0]);
        let all: Vec<Point> = (0..5)
            .flat_map(|y| (0..5).map(move |x| Point::new(x as f32, y as f32)))
            .collect();
        let (full, _) = min_box(&all);
        assert_eq!(boundary, full);
    }

    #[test]
    fn components_join_neighbouring_pixels() {
        let prob = [0.0, 0.8, 0.9, 0.0, 0.0, 0.0, 0.7, 0.0, 0.0];
        let c = components(&prob, 3, 3, 0.2);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].len(), 2);
    }
}
