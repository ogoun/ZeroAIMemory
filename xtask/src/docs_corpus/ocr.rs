//! Синтетические страницы OCR: встроенные OFL-шрифты, SVG → растр, PDF без текстового слоя.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use image::{DynamicImage, ExtendedColorType, RgbaImage};
use serde::Serialize;
use sha2::{Digest, Sha256};

const RU: &[&str] = &[
    "Сервер памяти хранит знания деревом заметок Markdown и журналами решений. Агенты",
    "читают и пишут через REST, MCP или командную строку zam по токену, человек работает во",
    "встроенном веб-интерфейсе.",
    "Вложения заметок разбираются в отдельном рабочем процессе doc-worker с пределами памяти",
    "и срока. Если у страницы PDF нет текстового слоя, а есть изображение, документ получает",
    "пометку ocr_needed, и его страницы в поиск не попадают.",
    "Распознавание текста выполняется моделями PaddleOCR через ONNX Runtime: сначала",
    "детектор находит строки, затем распознаватель читает каждую строку, а декодер CTC",
    "превращает вероятности в символы.",
    "Съешь же ещё этих мягких французских булок да выпей чаю. В чащах юга жил бы цитрус?",
    "Да, но фальшивый экземпляр!",
    "Счёт № 2026-114 от 05.12.2026 на сумму 1 234 567,89 руб. (в том числе НДС 20 % — 205",
    "761,32 руб.) оплатить до 15 января 2027 г.",
    "Таблица 3. Скорость индексации: 3000 ток./с на RTX 3090, 410 ток./с на 12 ядрах Ryzen 9",
    "5900X; задержка поиска p95 — 85 мс.",
    "Конфигурация задаётся в файле config.toml: раздел [docs] содержит workers = 2,",
    "worker_memory_mb = 2048 и timeout_ms = 600000.",
    "Проверка качества: доля ошибочных символов CER и доля ошибочных слов WER считаются",
    "по эталонному тексту каждой страницы.",
    "Электронная подпись, расшифровка: Иванов И. И., главный инженер проекта «Хранилище",
    "знаний», тел. +7 (495) 123-45-67.",
    "Обновление 0.0.34 ставится кнопкой «Обновить» в веб-интерфейсе; при сбое помощник",
    "возвращает прежние файлы и запускает службу снова.",
];

const TABLE: &[&str] = &[
    "Спецификация оборудования к договору № 47/2026",
    "№ Наименование Ед. Кол-во Цена, руб.",
    "1 Сервер хранения шт. 2 185 400,00",
    "2 Жёсткий диск 8 ТБ шт. 12 21 990,00",
    "3 Коммутатор 10 Гбит/с шт. 1 64 300,00",
    "4 Монтаж и настройка ч 16 3 500,00",
    "5 Лицензия ПО (Apache-2.0) — 1 0,00",
    "6 Источник бесперебойного питания шт. 2 48 750,00",
    "7 Кабель витая пара Cat.6 м 305 42,50",
    "Итого 943 180,00",
    "Поставщик обязуется передать оборудование в течение 30 рабочих дней с даты оплаты.",
    "Гарантийный срок — 36 месяцев. Все цены указаны с учётом НДС 20 %.",
];

fn table_document(id: &str) -> Vec<String> {
    let mut lines: Vec<String> = TABLE.iter().map(|line| (*line).to_string()).collect();
    lines[0] = format!(
        "Документ {}. Спецификация оборудования к договору № 47/2026",
        id.to_uppercase().replace('_', "-")
    );
    lines
}

#[derive(Debug, Serialize)]
struct Truth {
    file: String,
    lines: Vec<String>,
    size: [u32; 2],
    page: u32,
}

#[derive(Debug, Serialize)]
struct Entry {
    file: String,
    sha256: String,
    bytes: u64,
}

#[derive(Debug, Serialize)]
struct Manifest {
    generator: u32,
    files: Vec<Entry>,
}

pub fn write(repo: &Path, out: &Path) -> Result<()> {
    let dir = out.join("samples");
    if dir.exists() {
        fs::remove_dir_all(&dir).with_context(|| dir.display().to_string())?;
    }
    fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let fonts = fonts(repo)?;
    let english = english_lines();
    let table_lines = table_document("table_scan");
    let mixed_table_lines = table_document("mixed_pdf_table");
    let clean_ru = ru_document("ru_clean");
    let scan_ru = ru_document("ru_scan");
    let low_ru = ru_document("ru_150dpi_scan");
    let medium_ru = ru_document("ru_200dpi_scan");
    let small_ru = ru_document("ru_small_8pt");
    let columns_ru = wrapped_ru("ru_two_columns", 42);
    let rot90_ru = ru_document("ru_rot90");
    let rot180_ru = ru_document("ru_rot180");
    let a3_ru = ru_document("ru_a3_600dpi");
    let huge_ru = ru_document("ru_12000x9000");
    let scan_pdf_ru = ru_document("scan_pdf");
    let mixed_pdf_ru = ru_document("mixed_pdf_ru");
    let split = columns_ru.len().div_ceil(2);

    let clean = render_page(&fonts, 2480, 3508, &clean_ru, 42, 100, 0.0, false)?;
    let scan = render_page(&fonts, 2480, 3508, &scan_ru, 42, 100, -0.6, true)?;
    let low = render_page(&fonts, 1240, 1754, &low_ru, 21, 50, 0.6, true)?;
    let medium = render_page(&fonts, 1653, 2339, &medium_ru, 28, 67, -0.4, true)?;
    let en = render_page(&fonts, 2480, 3508, &english, 28, 58, 0.4, true)?;
    let table = render_page(&fonts, 2480, 3508, &table_lines, 40, 110, -0.5, true)?;
    let small = render_page(&fonts, 2480, 3508, &small_ru, 33, 100, 0.0, false)?;
    let columns = render_columns(
        &fonts,
        2480,
        3508,
        &columns_ru[..split],
        &columns_ru[split..],
    )?;
    let rot90 = render_page(&fonts, 2480, 3508, &rot90_ru, 42, 100, 0.0, false)?;
    let rot180 = render_page(&fonts, 2480, 3508, &rot180_ru, 42, 100, 0.0, false)?;
    let a3 = render_page(&fonts, 7016, 9933, &a3_ru, 84, 200, 0.0, false)?;
    let huge = render_page(&fonts, 12000, 9000, &huge_ru, 96, 150, 0.0, false)?;

    let mut truth = BTreeMap::new();
    let mut files = Vec::new();
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_clean",
        "ru_clean.png",
        clean.clone(),
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_scan",
        "ru_scan.jpg",
        scan.clone(),
        55,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_150dpi_scan",
        "ru_150dpi_scan.jpg",
        low,
        55,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_200dpi_scan",
        "ru_200dpi_scan.jpg",
        medium,
        55,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "en_scan",
        "en_scan.jpg",
        en,
        55,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "table_scan",
        "table_scan.jpg",
        table.clone(),
        55,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_small_8pt",
        "ru_small_8pt.png",
        small,
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_two_columns",
        "ru_two_columns.png",
        columns,
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_rot90",
        "ru_rot90.png",
        image::imageops::rotate90(&rot90),
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_rot180",
        "ru_rot180.png",
        image::imageops::rotate180(&rot180),
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_a3_600dpi",
        "ru_a3_600dpi.png",
        a3,
        92,
    )?;
    save_image(
        &dir,
        &mut truth,
        &mut files,
        "ru_12000x9000",
        "ru_12000x9000.png",
        huge,
        92,
    )?;

    let scan_pdf_page = render_page(&fonts, 2480, 3508, &scan_pdf_ru, 42, 100, -0.6, true)?;
    let scan_jpeg = jpeg(&scan_pdf_page, 92)?;
    let pdf = image_pdf(std::slice::from_ref(&scan_jpeg))?;
    save_file(&dir, &mut files, "scan.pdf", &pdf);
    let scan100 = image_pdf(&vec![scan_jpeg; 100])?;
    save_file(&dir, &mut files, "scan100.pdf", &scan100);
    truth.insert(
        "scan_pdf".into(),
        truth_value("scan.pdf", &scan_pdf_ru, [2480, 3508]),
    );
    let mixed_page = render_page(&fonts, 2480, 3508, &mixed_pdf_ru, 42, 100, 0.0, false)?;
    let mixed_table = render_page(&fonts, 2480, 3508, &mixed_table_lines, 40, 110, -0.5, true)?;
    let mixed = image_pdf(&[jpeg(&mixed_page, 92)?, jpeg(&mixed_table, 92)?])?;
    save_file(&dir, &mut files, "mixed.pdf", &mixed);
    truth.insert(
        "mixed_pdf_ru".into(),
        truth_value("mixed.pdf", &mixed_pdf_ru, [2480, 3508]),
    );
    truth.insert(
        "mixed_pdf_table".into(),
        Truth {
            page: 2,
            ..truth_value("mixed.pdf", &mixed_table_lines, [2480, 3508])
        },
    );

    write_json(&dir.join("truth.json"), &truth)?;
    write_json(
        &out.join("manifest.json"),
        &Manifest {
            generator: 2,
            files,
        },
    )?;
    println!("OCR-синтетика: {} страниц → {}", truth.len(), dir.display());
    Ok(())
}

fn fonts(repo: &Path) -> Result<Arc<usvg::fontdb::Database>> {
    let mut db = usvg::fontdb::Database::new();
    for name in ["NotoSans-Regular.ttf", "NotoSans-Bold.ttf"] {
        let path = repo.join("crates/zam-pdf/fonts").join(name);
        db.load_font_file(&path)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    }
    Ok(Arc::new(db))
}

fn english_lines() -> Vec<String> {
    wrap(include_str!("../../../deploy/licenses/APACHE-2.0.txt"), 110)
        .into_iter()
        .take(51)
        .collect()
}

fn ru_document(id: &str) -> Vec<String> {
    let mut lines: Vec<String> = RU.iter().map(|line| (*line).to_string()).collect();
    lines[0] = format!(
        "Документ {}. Сервер памяти хранит знания деревом заметок Markdown и журналами.",
        id.to_uppercase().replace('_', "-")
    );
    lines
}

fn wrapped_ru(id: &str, width: usize) -> Vec<String> {
    wrap(&ru_document(id).join(" "), width)
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let extra = usize::from(!line.is_empty());
        if !line.is_empty() && line.chars().count() + extra + word.chars().count() > width {
            out.push(line);
            line = String::new();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_page<S: AsRef<str>>(
    fonts: &Arc<usvg::fontdb::Database>,
    width: u32,
    height: u32,
    lines: &[S],
    font_size: u32,
    line_height: u32,
    angle: f32,
    uneven: bool,
) -> Result<RgbaImage> {
    let strings: Vec<String> = lines.iter().map(|s| s.as_ref().to_string()).collect();
    render_strings(
        fonts,
        width,
        height,
        &[strings],
        RenderStyle {
            font_size,
            line_height,
            angle,
            uneven,
        },
    )
}

fn render_columns(
    fonts: &Arc<usvg::fontdb::Database>,
    width: u32,
    height: u32,
    left: &[String],
    right: &[String],
) -> Result<RgbaImage> {
    render_strings(
        fonts,
        width,
        height,
        &[left.to_vec(), right.to_vec()],
        RenderStyle {
            font_size: 30,
            line_height: 58,
            angle: 0.0,
            uneven: false,
        },
    )
}

struct RenderStyle {
    font_size: u32,
    line_height: u32,
    angle: f32,
    uneven: bool,
}

fn render_strings(
    fonts: &Arc<usvg::fontdb::Database>,
    width: u32,
    height: u32,
    columns: &[Vec<String>],
    style: RenderStyle,
) -> Result<RgbaImage> {
    let RenderStyle {
        font_size,
        line_height,
        angle,
        uneven,
    } = style;
    let background = if uneven {
        "<defs><linearGradient id=\"bg\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"1\"><stop offset=\"0\" stop-color=\"#eeeeea\"/><stop offset=\"0.5\" stop-color=\"#ffffff\"/><stop offset=\"1\" stop-color=\"#e4e4df\"/></linearGradient></defs><rect width=\"100%\" height=\"100%\" fill=\"url(#bg)\"/>".to_string()
    } else {
        "<rect width=\"100%\" height=\"100%\" fill=\"white\"/>".to_string()
    };
    let mut text = String::new();
    let column_width = width / columns.len() as u32;
    for (column, lines) in columns.iter().enumerate() {
        let x = 120 + column as u32 * column_width;
        for (i, line) in lines.iter().enumerate() {
            let y = 150 + i as u32 * line_height;
            text.push_str(&format!(
                "<text x=\"{x}\" y=\"{y}\" font-size=\"{font_size}\">{}</text>",
                escape(line)
            ));
        }
    }
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">{background}<g transform=\"rotate({angle} {} {})\" fill=\"#111111\" font-family=\"Noto Sans\">{text}</g></svg>",
        width / 2,
        height / 2
    );
    let options = usvg::Options {
        font_family: "Noto Sans".into(),
        fontdb: fonts.clone(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(&svg, &options).context("SVG страницы OCR")?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).context("растр страницы OCR")?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
    let image =
        RgbaImage::from_raw(width, height, pixmap.take()).context("пиксели страницы OCR")?;
    if uneven {
        Ok(add_noise(image))
    } else {
        Ok(image)
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn add_noise(mut image: RgbaImage) -> RgbaImage {
    let mut state = 0x4f1b_2c3d_5a69_789eu64;
    for pixel in image.pixels_mut() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let noise = ((state >> 56) as i16 - 128) / 24;
        for channel in &mut pixel.0[..3] {
            *channel = (*channel as i16 + noise).clamp(0, 255) as u8;
        }
    }
    image
}

#[allow(clippy::too_many_arguments)]
fn save_image(
    dir: &Path,
    truth: &mut BTreeMap<String, Truth>,
    files: &mut Vec<Entry>,
    id: &str,
    name: &str,
    image: RgbaImage,
    quality: u8,
) -> Result<()> {
    let size = [image.width(), image.height()];
    let bytes = if name.ends_with(".jpg") {
        jpeg(&image, quality)?
    } else {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
        out
    };
    save_file(dir, files, name, &bytes);
    let lines = if id == "en_scan" {
        english_lines()
    } else if id == "table_scan" || id == "mixed_pdf_table" {
        table_document(id)
    } else if id == "ru_two_columns" {
        wrapped_ru(id, 42)
    } else {
        ru_document(id)
    };
    truth.insert(id.into(), truth_value(name, &lines, size));
    Ok(())
}

fn truth_value<S: AsRef<str>>(file: &str, lines: &[S], size: [u32; 2]) -> Truth {
    Truth {
        file: file.into(),
        lines: lines.iter().map(|s| s.as_ref().to_string()).collect(),
        size,
        page: 1,
    }
}

fn save_file(dir: &Path, files: &mut Vec<Entry>, name: &str, bytes: &[u8]) {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    files.push(Entry {
        file: format!("samples/{name}"),
        sha256: hex(&Sha256::digest(bytes)),
        bytes: bytes.len() as u64,
    });
}

fn jpeg(image: &RgbaImage, quality: u8) -> Result<Vec<u8>> {
    let rgb = DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode(
        &rgb,
        rgb.width(),
        rgb.height(),
        ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

fn image_pdf(images: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut objects = Vec::new();
    let count = images.len();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids = (0..count)
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>").into_bytes());
    for (i, data) in images.iter().enumerate() {
        let decoded = image::load_from_memory(data)?.to_rgb8();
        let (width, height) = decoded.dimensions();
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 {} 0 R >> >> /Contents {} 0 R >>",
            5 + i * 3,
            4 + i * 3
        );
        objects.push(page.into_bytes());
        let content = b"q 612 0 0 792 0 0 cm /Im1 Do Q";
        let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        stream.extend_from_slice(content);
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
        let mut image = format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n", data.len()).into_bytes();
        image.extend_from_slice(data);
        image.extend_from_slice(b"\nendstream");
        objects.push(image);
    }
    Ok(zam_docs::test_pdf::assemble(&objects))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(value)?).with_context(|| path.display().to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_is_deterministic_and_preserves_words() {
        let lines = wrap("раз два три четыре пять", 11);
        assert_eq!(lines, ["раз два три", "четыре пять"]);
        assert_eq!(
            wrapped_ru("ru_two_columns", 42).join(" "),
            ru_document("ru_two_columns").join(" ")
        );
        assert_eq!(english_lines().len(), 51);
        assert!(
            english_lines()[0]
                .trim_start()
                .starts_with("Apache License")
        );
    }

    #[test]
    fn russian_documents_have_unique_search_markers() {
        let clean = ru_document("ru_clean");
        let scan = ru_document("ru_scan");
        assert!(clean[0].contains("RU-CLEAN"));
        assert!(scan[0].contains("RU-SCAN"));
        assert_ne!(clean[0], scan[0]);
        assert_eq!(clean[1..], scan[1..]);
        assert!(table_document("table_scan")[0].contains("TABLE-SCAN"));
        assert!(table_document("mixed_pdf_table")[0].contains("MIXED-PDF-TABLE"));
    }

    #[test]
    fn svg_text_is_escaped() {
        assert_eq!(escape("a&b<c>"), "a&amp;b&lt;c&gt;");
    }
}
