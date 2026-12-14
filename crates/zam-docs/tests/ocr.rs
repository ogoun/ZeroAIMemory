#![cfg(feature = "ocr")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use zam_docs::ocr::{Ocr, OcrConfig};

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            current.push(
                (previous[j + 1] + 1)
                    .min(current[j] + 1)
                    .min(previous[j] + usize::from(ca != *cb)),
            );
        }
        previous = current;
    }
    previous[b.len()]
}

fn words(text: &str) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for word in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if !word.is_empty() {
            *out.entry(word.to_lowercase()).or_default() += 1;
        }
    }
    out
}

fn sample_pdf(sample: &std::path::Path) -> Vec<u8> {
    let image = image::open(sample).unwrap().to_rgb8();
    let (width, height) = image.dimensions();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode(&image, width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    let content = b"q 612 0 0 792 0 0 cm /Im1 Do Q".to_vec();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
        format!("<< /Length {} >>\nstream\n", content.len()).into_bytes(),
        format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", jpeg.len()).into_bytes(),
    ];
    objects[3].extend_from_slice(&content);
    objects[3].extend_from_slice(b"\nendstream");
    objects[4].extend_from_slice(&jpeg);
    objects[4].extend_from_slice(b"\nendstream");
    zam_docs::test_pdf::assemble(&objects)
}

fn live_ocr(root: &std::path::Path) -> Option<Ocr> {
    let model_dir = root.join(".tmp/ocr/models/ppocr-ru/models/ppocr-ru");
    let ort_dylib = root.join("target/deps/windows-x64/onnxruntime/onnxruntime.dll");
    if !model_dir.is_dir() || !ort_dylib.is_file() {
        return None;
    }
    Some(
        Ocr::new(&OcrConfig {
            model_dir,
            base_model_dir: None,
            ort_dylib,
            threads: 4,
            arena: true,
            memory_mb: 2048,
            render_max_px: 4096,
            image_max_mpx: 100,
            min_confidence: 0.5,
            page_chars: 20_000,
        })
        .unwrap(),
    )
}

#[test]
fn ppocr_reads_rendered_pdf() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Some(mut ocr) = live_ocr(&root) else {
        return;
    };
    let Some(pdfium) = zam_docs::test_pdf::pdfium_path(env!("CARGO_MANIFEST_DIR")) else {
        return;
    };
    let lib = zam_docs::pdf::bind(&pdfium).unwrap();
    let pdf = sample_pdf(&root.join(".tmp/ocr/samples/ru_clean.png"));
    let thumb = zam_docs::pdf::render_thumb(&lib, &pdf, 1, 1024).unwrap();
    let thumb = image::load_from_memory(&thumb).unwrap().to_luma8();
    eprintln!(
        "RGBA-рендер: диапазон {:?}..={:?}",
        thumb.pixels().map(|p| p[0]).min(),
        thumb.pixels().map(|p| p[0]).max()
    );
    let rendered = zam_docs::pdf::render_ocr_page(&lib, &pdf, 1, 300, 4096).unwrap();
    let pixels = rendered.image.to_luma8();
    eprintln!(
        "рендер {}×{}; диапазон {:?}..={:?}",
        pixels.width(),
        pixels.height(),
        pixels.pixels().map(|p| p[0]).min(),
        pixels.pixels().map(|p| p[0]).max()
    );
    let (width, height) = (rendered.image.width(), rendered.image.height());
    let mut page = ocr.recognize_image(rendered.image).unwrap();
    page.text = zam_docs::ocr::pdf_layout_text(
        &page,
        width,
        height,
        rendered.width_points,
        rendered.height_points,
    )
    .unwrap();
    eprintln!("PDF OCR: {} строк\n{}", page.lines.len(), page.text);
    assert!(page.text.contains("PaddleOCR"), "{}", page.text);
}

#[test]
fn ppocr_reads_russian_sample() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let model_dir = root.join(".tmp/ocr/models/ppocr-ru/models/ppocr-ru");
    let ort_dylib = root.join("target/deps/windows-x64/onnxruntime/onnxruntime.dll");
    if !model_dir.is_dir() || !ort_dylib.is_file() {
        eprintln!("локальный набор OCR или ONNX Runtime не найден — живой тест пропущен");
        return;
    }
    let mut ocr = Ocr::new(&OcrConfig {
        model_dir,
        base_model_dir: None,
        ort_dylib,
        threads: 4,
        arena: true,
        memory_mb: 2048,
        render_max_px: 4096,
        image_max_mpx: 100,
        min_confidence: 0.5,
        page_chars: 20_000,
    })
    .unwrap();
    let started = Instant::now();
    let page = ocr
        .recognize(&std::fs::read(root.join(".tmp/ocr/samples/ru_clean.png")).unwrap())
        .unwrap();
    eprintln!(
        "OCR: {} строк, confidence {:.3}, {:?}\n{}",
        page.lines.len(),
        page.confidence,
        started.elapsed(),
        page.text
    );
    assert!(page.text.contains("Сервер"), "{}", page.text);
    assert!(page.text.contains("PaddleOCR"), "{}", page.text);
    assert!(page.confidence > 0.8, "{}", page.confidence);
    let truth: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join(".tmp/ocr/samples/truth.json")).unwrap(),
    )
    .unwrap();
    let expected = truth["ru_clean"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = normalize(&expected);
    let actual = normalize(&page.text);
    let cer = distance(&expected, &actual) as f64 / expected.chars().count() as f64;
    let expected_words = words(&expected);
    let actual_words = words(&actual);
    let found: usize = expected_words
        .iter()
        .map(|(word, n)| n.min(actual_words.get(word).unwrap_or(&0)))
        .sum();
    let total: usize = expected_words.values().sum();
    let recall = found as f64 / total as f64;
    eprintln!(
        "CER {:.2} %, полнота слов {:.2} %",
        cer * 100.0,
        recall * 100.0
    );
    assert!(cer <= 0.03, "CER {cer:.4}");
    assert!(recall >= 0.93, "полнота слов {recall:.4}");
}
