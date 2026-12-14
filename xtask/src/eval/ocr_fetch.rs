//! `cargo xtask fetch-eval-ocr` — закреплённый набор реальных страниц для `eval ocr`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const DATASET: &str = "metrika-labs/ru-ocr-benchmark-hard";
const REVISION: &str = "0b94b3042f616ccce008e6c64099795f6c8e8895";
const TOTAL_ROWS: usize = 145;
const SELECTED_ROWS: usize = 87;
const VARIANTS: [&str; 3] = ["originals", "scan", "low_quality"];

#[derive(Debug, clap::Args)]
pub struct FetchOcrArgs {
    /// Каталог набора
    #[arg(long, default_value = "target/eval/ocr")]
    pub out: PathBuf,
}

#[derive(Debug, Deserialize)]
struct Rows {
    rows: Vec<Row>,
}

#[derive(Debug, Deserialize)]
struct Row {
    row: SourceRow,
}

#[derive(Debug, Deserialize)]
struct SourceRow {
    id: String,
    variant: String,
    text: String,
    image_size: [u32; 2],
    image: SourceImage,
}

#[derive(Debug, Deserialize)]
struct SourceImage {
    src: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Selected {
    file: String,
    variant: String,
    text: String,
    size: [u32; 2],
}

#[derive(Debug, Serialize, Deserialize)]
struct FileHash {
    path: String,
    sha256: String,
    bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    dataset: String,
    revision: String,
    rows_sha256: Vec<String>,
    selected_sha256: String,
    files: Vec<FileHash>,
}

pub fn run(a: &FetchOcrArgs, repo: &Path) -> Result<()> {
    let out = absolute(repo, &a.out);
    let images = out.join("pages/images");
    fs::create_dir_all(&images).with_context(|| images.display().to_string())?;
    let previous = read_previous(&out)?;
    let mut rows = Vec::new();
    let mut rows_sha256 = Vec::new();
    for offset in [0usize, 100] {
        let url = format!(
            "https://datasets-server.huggingface.co/rows?dataset=metrika-labs%2Fru-ocr-benchmark-hard&config=pages&split=test&offset={offset}&length=100"
        );
        let part = out.join(format!(".rows-{offset}.json"));
        zam_fetch::download(&url, &part, None)
            .with_context(|| format!("загрузка строк {offset}"))?;
        let bytes = fs::read(&part).with_context(|| part.display().to_string())?;
        rows_sha256.push(hex(&Sha256::digest(&bytes)));
        let mut page: Rows = serde_json::from_slice(&bytes)
            .with_context(|| format!("ответ datasets-server, строки {offset}..{}", offset + 100))?;
        let count = page.rows.len();
        rows.append(&mut page.rows);
        fs::remove_file(&part).with_context(|| part.display().to_string())?;
        if count < 100 {
            break;
        }
    }
    if rows.len() != TOTAL_ROWS {
        bail!(
            "OCR eval: источник вернул {} строк вместо {TOTAL_ROWS}",
            rows.len()
        );
    }
    let mut selected = Vec::new();
    for row in rows {
        let row = row.row;
        if !VARIANTS.contains(&row.variant.as_str()) {
            continue;
        }
        if row.id.len() != 4 || !row.id.bytes().all(|b| b.is_ascii_digit()) {
            bail!("OCR eval: неожиданный id страницы");
        }
        let name = format!("{}.jpg", row.id);
        let expected_url = source_url(&name);
        if row.image.src != expected_url {
            bail!(
                "OCR eval: источник страницы {} не совпадает с закреплённой ревизией",
                row.id
            );
        }
        selected.push((row, name, expected_url));
    }
    if selected.len() != SELECTED_ROWS {
        bail!(
            "OCR eval: выбрано {} страниц вместо {SELECTED_ROWS}",
            selected.len()
        );
    }
    selected.sort_by(|a, b| a.0.id.cmp(&b.0.id).then(a.0.variant.cmp(&b.0.variant)));

    let mut files = Vec::new();
    let mut truth = Vec::new();
    for (row, name, url) in selected {
        let rel = format!("pages/images/{name}");
        let path = out.join(&rel);
        let expected = previous.as_ref().and_then(|m| {
            m.files
                .iter()
                .find(|f| f.path == rel)
                .map(|f| f.sha256.as_str())
        });
        let (sha256, bytes) = fetch_file(&url, &path, expected)?;
        files.push(FileHash {
            path: rel,
            sha256,
            bytes,
        });
        truth.push(Selected {
            file: format!("images/{name}"),
            variant: row.variant,
            text: row.text,
            size: row.image_size,
        });
    }
    let license_rel = "LICENSE".to_string();
    let license_url =
        format!("https://huggingface.co/datasets/{DATASET}/resolve/{REVISION}/LICENSE");
    let expected = previous.as_ref().and_then(|m| {
        m.files
            .iter()
            .find(|f| f.path == license_rel)
            .map(|f| f.sha256.as_str())
    });
    let (sha256, bytes) = fetch_file(&license_url, &out.join(&license_rel), expected)?;
    files.push(FileHash {
        path: license_rel,
        sha256,
        bytes,
    });

    let selected_bytes = serde_json::to_vec_pretty(&truth)?;
    let selected_sha256 = hex(&Sha256::digest(&selected_bytes));
    if let Some(previous) = &previous
        && previous.selected_sha256 != selected_sha256
    {
        bail!("OCR eval: эталонный текст изменился при той же закреплённой ревизии");
    }
    let selected_path = out.join("pages/selected.json");
    fs::write(&selected_path, selected_bytes)
        .with_context(|| selected_path.display().to_string())?;
    let manifest = Manifest {
        dataset: DATASET.into(),
        revision: REVISION.into(),
        rows_sha256,
        selected_sha256,
        files,
    };
    write_json(&out.join("manifest.json"), &manifest)?;
    println!(
        "OCR eval: {SELECTED_ROWS} страниц, ревизия {REVISION} → {}",
        out.display()
    );
    Ok(())
}

fn read_previous(out: &Path) -> Result<Option<Manifest>> {
    let path = out.join("manifest.json");
    if !path.exists() {
        return Ok(None);
    }
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(&path)?).with_context(|| path.display().to_string())?;
    if manifest.revision != REVISION || manifest.dataset != DATASET {
        bail!(
            "OCR eval: {} относится к другой ревизии; используйте новый --out",
            path.display()
        );
    }
    Ok(Some(manifest))
}

fn fetch_file(url: &str, path: &Path, expected: Option<&str>) -> Result<(String, u64)> {
    if path.is_file() {
        let actual = crate::fetch::sha256_file(path)?;
        if let Some(expected) = expected
            && actual != expected
        {
            bail!("OCR eval: SHA-256 не совпадает: {}", path.display());
        }
        return Ok((actual, fs::metadata(path)?.len()));
    }
    let part = path.with_extension("part");
    if part.exists() {
        fs::remove_file(&part).with_context(|| part.display().to_string())?;
    }
    zam_fetch::download(url, &part, None)
        .with_context(|| format!("загрузка {}", path.display()))?;
    let actual = crate::fetch::sha256_file(&part)?;
    if let Some(expected) = expected
        && actual != expected
    {
        let _ = fs::remove_file(&part);
        bail!(
            "OCR eval: SHA-256 загрузки не совпадает: {}",
            path.display()
        );
    }
    fs::rename(&part, path).with_context(|| path.display().to_string())?;
    Ok((actual, fs::metadata(path)?.len()))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    fs::write(path, bytes).with_context(|| path.display().to_string())
}

fn absolute(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

fn source_url(name: &str) -> String {
    format!("https://huggingface.co/datasets/{DATASET}/resolve/{REVISION}/pages/images/{name}")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_url_is_pinned() {
        assert_eq!(REVISION.len(), 40);
        assert_eq!(
            source_url("0001.jpg"),
            "https://huggingface.co/datasets/metrika-labs/ru-ocr-benchmark-hard/resolve/0b94b3042f616ccce008e6c64099795f6c8e8895/pages/images/0001.jpg"
        );
    }
}
