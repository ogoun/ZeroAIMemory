//! `cargo xtask eval ocr` — качество и стоимость OCR через настоящий `zam-server doc-worker`.
//! В результаты попадают только идентификаторы страниц и метрики, распознанный текст не пишется.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use super::run::{RunSpec, Session};
use super::{Device, Paths};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Arena {
    Off,
    On,
    Both,
}

/// Аргументы `cargo xtask eval ocr`.
#[derive(Debug, clap::Args)]
pub struct OcrArgs {
    /// Каталог синтетики с truth.json (создаёт docs-corpus --ocr)
    #[arg(long, default_value = "eval/ocr/samples")]
    pub samples: PathBuf,
    /// JSON реальных страниц [{file, variant, text}] (пути — от каталога JSON)
    #[arg(long)]
    pub dataset: Option<PathBuf>,
    /// Только перечисленные id синтетики, через запятую
    #[arg(long)]
    pub only: Option<String>,
    /// Модель OCR (каталог ppocr-ru)
    #[arg(long)]
    pub models: Option<PathBuf>,
    /// Готовый zam-server; без него собирается release
    #[arg(long)]
    pub server_bin: Option<PathBuf>,
    /// Прямой замер zam_docs::Ocr для изображений (быстрый подбор оптимизаций; не заменяет приёмку worker)
    #[arg(long, conflicts_with_all = ["search", "stress_pages"])]
    pub direct: bool,
    /// Библиотека pdfium; по умолчанию рядом с сервером или из target/deps
    #[arg(long)]
    pub pdfium: Option<PathBuf>,
    /// Библиотека ONNX Runtime; по умолчанию рядом с сервером или из target/deps
    #[arg(long)]
    pub ort: Option<PathBuf>,
    /// Потоки ONNX Runtime на модель
    #[arg(long, default_value_t = 4)]
    pub threads: usize,
    /// Варианты арены ORT (по умолчанию обе, каждая — новый процесс)
    #[arg(long, value_enum, default_value_t = Arena::Both)]
    pub arena: Arena,
    /// Срок одной страницы, мс
    #[arg(long, default_value_t = 120_000)]
    pub budget_ms: u64,
    /// Дополнительно распознать scan100.pdf одним пакетом из N страниц (1..=100)
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100))]
    pub stress_pages: Option<u32>,
    /// Метка имени результата
    #[arg(long, default_value = "ppocr-ru")]
    pub label: String,
    /// Каталог результатов
    #[arg(long, default_value = "eval/results")]
    pub out: PathBuf,
    /// Также recall@5 страниц OCR на сервере, FTS и hybrid
    #[arg(long)]
    pub search: bool,
    /// Запросы для --search
    #[arg(long, default_value = "eval/ocr-queries.toml", requires = "search")]
    pub queries: PathBuf,
    /// Каталог серверов --search (по умолчанию target/eval)
    #[arg(long, requires = "search")]
    pub work: Option<PathBuf>,
    /// Общий каталог моделей ML и OCR для --search (по умолчанию родитель --models)
    #[arg(long, requires = "search")]
    pub search_models: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct SyntheticTruth {
    file: String,
    lines: Vec<String>,
    #[serde(default = "first_page")]
    page: u32,
}

fn first_page() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
struct RealTruth {
    file: String,
    variant: String,
    text: String,
}

#[derive(Debug, Clone)]
struct Case {
    id: String,
    file: PathBuf,
    page: u32,
    truth: String,
    group: String,
}

#[derive(Debug, Clone, Default, Serialize)]
struct Metrics {
    cer: f64,
    wer: f64,
    word_recall: f64,
    word_precision: f64,
    word_f1: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
struct StageMs {
    render: u64,
    orientation: u64,
    detection: u64,
    recognition: u64,
}

#[derive(Debug, Clone, Serialize)]
struct Row {
    id: String,
    group: String,
    state: String,
    reason: Option<String>,
    ms: u64,
    confidence: f64,
    angle: u64,
    truth_words: usize,
    raw: Metrics,
    fixed: Metrics,
    stages: StageMs,
    peak_rss_mb: Option<f64>,
    peak_commit_mb: Option<f64>,
}

#[derive(Debug, Serialize)]
struct GroupSummary {
    pages: usize,
    failed: usize,
    word_recall: f64,
    ms_p50: Option<u64>,
    ms_p95: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
struct Summary {
    pages: usize,
    failed: usize,
    cer_p50: Option<f64>,
    cer_p95: Option<f64>,
    word_recall_p50: Option<f64>,
    word_recall_p95: Option<f64>,
    ms_p50: Option<u64>,
    ms_p95: Option<u64>,
    stage_p50: BTreeMap<String, Option<u64>>,
    stage_p95: BTreeMap<String, Option<u64>>,
    groups: BTreeMap<String, GroupSummary>,
    peak_rss_mb: Option<f64>,
    peak_commit_mb: Option<f64>,
}

#[derive(Debug, Serialize)]
struct Run {
    arena: bool,
    threads: usize,
    summary: Summary,
    acceptance: BTreeMap<String, bool>,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize)]
struct StressReport {
    pages: usize,
    returned: usize,
    rest: bool,
    states: BTreeMap<String, usize>,
    reasons: BTreeMap<String, usize>,
    failed: usize,
    ms: u64,
    within_6m: bool,
    peak_rss_mb: Option<f64>,
    peak_commit_mb: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct OcrQuery {
    id: String,
    text: String,
    file: String,
    page: u32,
}

#[derive(Debug, Deserialize)]
struct OcrQueries {
    query: Vec<OcrQuery>,
}

#[derive(Debug, Serialize)]
struct SearchRow {
    id: String,
    rank: Option<usize>,
}

#[derive(Debug, Serialize)]
struct SearchMode {
    hits5: usize,
    recall5: f64,
    rows: Vec<SearchRow>,
}

#[derive(Debug, Serialize)]
struct SearchReport {
    queries: usize,
    modes: BTreeMap<String, SearchMode>,
    recall_at_least_90: bool,
}

pub fn run(a: &OcrArgs, repo: &Path) -> Result<()> {
    let cases = load_cases(a, repo)?;
    if cases.is_empty() {
        bail!("OCR: набор пуст");
    }
    let results = absolute(repo, &a.out);
    std::fs::create_dir_all(&results).with_context(|| results.display().to_string())?;
    if a.search {
        let work = a
            .work
            .clone()
            .unwrap_or_else(|| PathBuf::from("target/eval"));
        let work = absolute(repo, &work);
        std::fs::create_dir_all(&work).with_context(|| work.display().to_string())?;
    }
    let server = match &a.server_bin {
        Some(path) => path.clone(),
        None => super::run::build_server(repo, None)?.join(if cfg!(windows) {
            "zam-server.exe"
        } else {
            "zam-server"
        }),
    };
    if !server.is_file() {
        bail!("OCR: нет {}", server.display());
    }
    let server_dir = server.parent().context("каталог zam-server")?;
    let models = a
        .models
        .clone()
        .unwrap_or_else(|| repo.join("target/models/ppocr-ru"));
    let pdfium = a.pdfium.clone().unwrap_or_else(|| {
        first_file(&[
            server_dir.join(if cfg!(windows) {
                "pdfium.dll"
            } else {
                "libpdfium.so"
            }),
            dependency(
                repo,
                "pdfium",
                if cfg!(windows) {
                    "pdfium.dll"
                } else {
                    "libpdfium.so"
                },
            ),
        ])
    });
    let ort = a.ort.clone().unwrap_or_else(|| {
        first_file(&[
            server_dir.join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            }),
            dependency(
                repo,
                "onnxruntime",
                if cfg!(windows) {
                    "onnxruntime.dll"
                } else {
                    "libonnxruntime.so"
                },
            ),
        ])
    });
    for (name, path) in [
        ("модели", &models),
        ("pdfium", &pdfium),
        ("ONNX Runtime", &ort),
    ] {
        if !path.exists() {
            bail!("OCR: {name} не найдены: {}", path.display());
        }
    }
    let arenas: Vec<bool> = match a.arena {
        Arena::Off => vec![false],
        Arena::On => vec![true],
        Arena::Both => vec![false, true],
    };
    let mut runs = Vec::new();
    for arena in arenas {
        println!("OCR: arena={arena}, страниц {}", cases.len());
        runs.push(run_worker(
            a, &server, &pdfium, &ort, &models, arena, &cases,
        )?);
    }
    let stress = a
        .stress_pages
        .map(|pages| stress_eval(a, repo, &server, &pdfium, &ort, &models, pages))
        .transpose()?;
    let search = if a.search {
        Some(search_eval(
            a, repo, &server, &pdfium, &ort, &models, &cases,
        )?)
    } else {
        None
    };
    write_report(a, repo, &server, &runs, stress.as_ref(), search.as_ref())?;
    Ok(())
}

fn dependency(repo: &Path, name: &str, file: &str) -> PathBuf {
    let platform = if cfg!(windows) {
        "windows-x64"
    } else {
        "linux-x64"
    };
    repo.join("target/deps")
        .join(platform)
        .join(name)
        .join(file)
}

fn first_file(paths: &[PathBuf]) -> PathBuf {
    paths
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or_else(|| paths[0].clone())
}

fn load_cases(a: &OcrArgs, repo: &Path) -> Result<Vec<Case>> {
    let sample_dir = absolute(repo, &a.samples);
    let truth_path = sample_dir.join("truth.json");
    let truth: BTreeMap<String, SyntheticTruth> =
        serde_json::from_str(&std::fs::read_to_string(&truth_path).with_context(|| {
            format!("{} (cargo xtask docs-corpus --ocr)", truth_path.display())
        })?)?;
    let only = a.only.as_ref().map(|s| s.split(',').collect::<Vec<_>>());
    let mut out = Vec::new();
    for (id, t) in truth {
        if only.as_ref().is_some_and(|ids| !ids.contains(&id.as_str())) {
            continue;
        }
        out.push(Case {
            id,
            page: t.page,
            file: sample_dir.join(t.file),
            truth: t.lines.join("\n"),
            group: "synthetic".into(),
        });
    }
    if let Some(dataset) = &a.dataset {
        let path = absolute(repo, dataset);
        let real: Vec<RealTruth> = serde_json::from_str(
            &std::fs::read_to_string(&path).with_context(|| path.display().to_string())?,
        )?;
        let dir = path.parent().context("каталог реального набора")?;
        for (i, t) in real.into_iter().enumerate() {
            out.push(Case {
                id: format!("real-{:04}-{}", i + 1, t.variant),
                file: dir.join(t.file),
                page: 1,
                truth: t.text,
                group: t.variant,
            });
        }
    }
    for c in &out {
        if !c.file.is_file() {
            bail!("OCR: нет страницы {}", c.file.display());
        }
    }
    Ok(out)
}

fn absolute(repo: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    }
}

fn worker_config(a: &OcrArgs, ort: &Path, models: &Path, arena: bool) -> String {
    json!({
        "model_dir": models,
        "base_model_dir": Value::Null,
        "ort_dylib": ort,
        "threads": a.threads,
        "arena": arena,
        "memory_mb": 2048,
        "render_dpi": 300,
        "render_max_px": 4096,
        "image_max_mpx": 200,
        "min_confidence": 0.5,
        "page_chars": 20000,
    })
    .to_string()
}

fn run_direct(a: &OcrArgs, ort: &Path, models: &Path, arena: bool, cases: &[Case]) -> Result<Run> {
    let mut ocr = zam_docs::ocr::Ocr::new(&zam_docs::ocr::OcrConfig {
        model_dir: models.to_path_buf(),
        base_model_dir: None,
        ort_dylib: ort.to_path_buf(),
        threads: a.threads,
        arena,
        memory_mb: 2048,
        render_max_px: 4096,
        image_max_mpx: 200,
        min_confidence: 0.5,
        page_chars: 20000,
    })?;
    let mut rows = Vec::new();
    for case in cases {
        let bytes = std::fs::read(&case.file).with_context(|| case.file.display().to_string())?;
        let extension = case
            .file
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default();
        if extension == "pdf" {
            bail!("OCR --direct: PDF требует doc-worker; выберите изображения через --only");
        }
        let started = Instant::now();
        let result = if matches!(extension, "tif" | "tiff") {
            ocr.recognize_tiff(&bytes, case.page)
        } else {
            ocr.recognize(&bytes)
        };
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(page) => rows.push(Row {
                id: case.id.clone(),
                group: case.group.clone(),
                state: "done".into(),
                reason: None,
                ms,
                confidence: page.confidence as f64,
                angle: u64::from(page.angle),
                truth_words: words(&case.truth).len(),
                raw: metrics(&case.truth, &page.raw_text),
                fixed: metrics(&case.truth, &page.text),
                stages: StageMs {
                    render: page.timings.render_ms,
                    orientation: page.timings.orientation_ms,
                    detection: page.timings.detection_ms,
                    recognition: page.timings.recognition_ms,
                },
                peak_rss_mb: None,
                peak_commit_mb: None,
            }),
            Err(e) => rows.push(Row {
                id: case.id.clone(),
                group: case.group.clone(),
                state: "failed".into(),
                reason: Some(e.to_string()),
                ms,
                confidence: 0.0,
                angle: 0,
                truth_words: words(&case.truth).len(),
                raw: Metrics::default(),
                fixed: Metrics::default(),
                stages: StageMs::default(),
                peak_rss_mb: None,
                peak_commit_mb: None,
            }),
        }
        let row = rows.last().expect("строка OCR");
        println!(
            "{}: {} CER {:.3} слова {:.3} {} мс",
            row.id, row.state, row.fixed.cer, row.fixed.word_recall, row.ms
        );
    }
    let summary = summarize(&rows);
    let acceptance = acceptance(&rows);
    Ok(Run {
        arena,
        threads: a.threads,
        summary,
        acceptance,
        rows,
    })
}

fn run_worker(
    a: &OcrArgs,
    server: &Path,
    pdfium: &Path,
    ort: &Path,
    models: &Path,
    arena: bool,
    cases: &[Case],
) -> Result<Run> {
    if a.direct {
        return run_direct(a, ort, models, arena, cases);
    }
    let config = worker_config(a, ort, models, arena);
    let mut worker = Worker::start(server, pdfium, &config)?;
    let mut rows = Vec::new();
    for case in cases {
        let bytes = std::fs::read(&case.file).with_context(|| case.file.display().to_string())?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let kind = match case
            .file
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default()
        {
            "pdf" => "pdf",
            "tif" | "tiff" => "tiff",
            _ => "image",
        };
        let request = json!({
            "op": "ocr", "kind": kind, "path": case.file, "sha256": sha256,
            "size": bytes.len(), "pages": [case.page], "budget_ms": a.budget_ms,
        });
        let response = worker.call(&request)?;
        let page = response["pages"][0].clone();
        let state = page["state"].as_str().unwrap_or("failed").to_string();
        let text = page["text"].as_str().unwrap_or_default();
        let raw_text = page["raw_text"].as_str().unwrap_or_default();
        let memory = peak_memory(worker.child.id());
        let timings = &page["timings"];
        rows.push(Row {
            id: case.id.clone(),
            group: case.group.clone(),
            state,
            reason: page["reason"].as_str().map(str::to_string),
            ms: page["ms"].as_u64().unwrap_or_default(),
            confidence: page["confidence"].as_f64().unwrap_or_default(),
            angle: page["angle"].as_u64().unwrap_or_default(),
            truth_words: words(&case.truth).len(),
            raw: metrics(&case.truth, raw_text),
            fixed: metrics(&case.truth, text),
            stages: StageMs {
                render: timings["render_ms"].as_u64().unwrap_or_default(),
                orientation: timings["orientation_ms"].as_u64().unwrap_or_default(),
                detection: timings["detection_ms"].as_u64().unwrap_or_default(),
                recognition: timings["recognition_ms"].as_u64().unwrap_or_default(),
            },
            peak_rss_mb: memory.map(|m| m.0),
            peak_commit_mb: memory.map(|m| m.1),
        });
        let row = rows.last().expect("строка OCR");
        println!(
            "{}: {} CER {:.3} слова {:.3} {} мс",
            row.id, row.state, row.fixed.cer, row.fixed.word_recall, row.ms
        );
    }
    worker.close();
    let summary = summarize(&rows);
    let acceptance = acceptance(&rows);
    Ok(Run {
        arena,
        threads: a.threads,
        summary,
        acceptance,
        rows,
    })
}

fn stress_eval(
    a: &OcrArgs,
    repo: &Path,
    server: &Path,
    pdfium: &Path,
    ort: &Path,
    models: &Path,
    pages: u32,
) -> Result<StressReport> {
    let file = absolute(repo, &a.samples).join("scan100.pdf");
    let bytes = std::fs::read(&file).with_context(|| file.display().to_string())?;
    let config = worker_config(a, ort, models, false);
    let mut worker = Worker::start(server, pdfium, &config)?;
    let request = json!({
        "op": "ocr", "kind": "pdf", "path": file, "sha256": format!("{:x}", Sha256::digest(&bytes)),
        "size": bytes.len(), "pages": (1..=pages).collect::<Vec<_>>(), "budget_ms": 360_000,
    });
    let started = Instant::now();
    let response = worker.call(&request)?;
    let ms = started.elapsed().as_millis() as u64;
    let memory = peak_memory(worker.child.id());
    worker.close();
    let returned = response["pages"].as_array().map_or(0, Vec::len);
    let mut states = BTreeMap::<String, usize>::new();
    let mut reasons = BTreeMap::<String, usize>::new();
    for page in response["pages"].as_array().into_iter().flatten() {
        *states
            .entry(page["state"].as_str().unwrap_or("missing").to_string())
            .or_default() += 1;
        if let Some(reason) = page["reason"].as_str() {
            *reasons.entry(reason.to_string()).or_default() += 1;
        }
    }
    let done = states.get("done").copied().unwrap_or_default();
    let rest = response["rest"].as_bool().unwrap_or(false);
    let failed = (pages as usize).saturating_sub(done) + returned.saturating_sub(pages as usize);
    let report = StressReport {
        pages: pages as usize,
        returned,
        rest,
        states,
        reasons,
        failed,
        ms,
        within_6m: returned == pages as usize && failed == 0 && ms <= 360_000,
        peak_rss_mb: memory.map(|m| m.0),
        peak_commit_mb: memory.map(|m| m.1),
    };
    println!(
        "OCR stress: {pages} страниц, возвращено {returned}, состояния {:?}, причины {:?}, rest={rest}, ошибок {failed}, {:.1} с",
        report.states,
        report.reasons,
        ms as f64 / 1000.0
    );
    Ok(report)
}

struct Worker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    id: u64,
}

impl Worker {
    fn start(server: &Path, pdfium: &Path, ocr: &str) -> Result<Self> {
        let mut child = Command::new(server)
            .args(["doc-worker", "--max-frame", "1048576"])
            .arg("--pdfium")
            .arg(pdfium)
            .arg("--ocr")
            .arg(ocr)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("запуск doc-worker")?;
        let stdin = child.stdin.take().context("stdin doc-worker")?;
        let stdout = child.stdout.take().context("stdout doc-worker")?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            id: 0,
        })
    }

    fn call(&mut self, request: &Value) -> Result<Value> {
        self.id += 1;
        let body = serde_json::to_vec(request)?;
        let stdin = self.stdin.as_mut().context("doc-worker закрыт")?;
        stdin.write_all(&(body.len() as u32).to_be_bytes())?;
        stdin.write_all(&self.id.to_be_bytes())?;
        stdin.write_all(&body)?;
        stdin.flush()?;
        let mut head = [0u8; 12];
        self.stdout
            .read_exact(&mut head)
            .context("ответ doc-worker")?;
        let len = u32::from_be_bytes(head[..4].try_into().expect("4 байта")) as usize;
        if len > 256 * 1024 * 1024 {
            bail!("doc-worker: ответ {len} байт");
        }
        let id = u64::from_be_bytes(head[4..].try_into().expect("8 байт"));
        if id != self.id {
            bail!("doc-worker: чужой ответ {id} вместо {}", self.id);
        }
        let mut body = vec![0; len];
        self.stdout.read_exact(&mut body)?;
        let response: Value = serde_json::from_slice(&body)?;
        if response["op"] == "error" {
            bail!(
                "doc-worker: {}",
                response["message"].as_str().unwrap_or("ошибка")
            );
        }
        if response["op"] != "ocr" || !response["pages"][0].is_object() {
            bail!("doc-worker: нет страницы OCR");
        }
        Ok(response)
    }

    fn close(&mut self) {
        self.stdin.take();
        let _ = self.child.wait();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stdin.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn edit_distance<T: Eq>(a: &[T], b: &[T]) -> usize {
    if a.len() < b.len() {
        return edit_distance(b, a);
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, x) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + usize::from(x != y));
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn metrics(truth: &str, actual: &str) -> Metrics {
    let truth = normalize(truth);
    let actual = normalize(actual);
    let tc: Vec<char> = truth.chars().collect();
    let ac: Vec<char> = actual.chars().collect();
    let tw = words(&truth);
    let aw = words(&actual);
    let mut expected = HashMap::new();
    for w in &tw {
        *expected.entry(w).or_insert(0usize) += 1;
    }
    let mut matched = 0usize;
    let mut seen = HashMap::new();
    for w in &aw {
        let n = seen.entry(w).or_insert(0usize);
        *n += 1;
        if *n <= expected.get(w).copied().unwrap_or_default() {
            matched += 1;
        }
    }
    let recall = if tw.is_empty() {
        1.0
    } else {
        matched as f64 / tw.len() as f64
    };
    let precision = if aw.is_empty() {
        0.0
    } else {
        matched as f64 / aw.len() as f64
    };
    Metrics {
        cer: if tc.is_empty() {
            0.0
        } else {
            edit_distance(&tc, &ac) as f64 / tc.len() as f64
        },
        wer: if tw.is_empty() {
            0.0
        } else {
            edit_distance(&tw, &aw) as f64 / tw.len() as f64
        },
        word_recall: recall,
        word_precision: precision,
        word_f1: if precision + recall > 0.0 {
            2.0 * precision * recall / (precision + recall)
        } else {
            0.0
        },
    }
}

fn percentile<T: Copy + Ord>(values: &mut [T], p: f64) -> Option<T> {
    if values.is_empty() {
        return None;
    }
    values.sort();
    let i = ((values.len() - 1) as f64 * p).ceil() as usize;
    values.get(i).copied()
}

fn percentile_f64(values: &mut [f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let i = ((values.len() - 1) as f64 * p).ceil() as usize;
    values.get(i).copied()
}

fn summarize(rows: &[Row]) -> Summary {
    let fixed = |f: fn(&Row) -> f64| -> Vec<f64> {
        rows.iter().filter(|r| r.state == "done").map(f).collect()
    };
    let times = |f: fn(&Row) -> u64| rows.iter().map(f).collect::<Vec<_>>();
    let stage_names = ["render", "orientation", "detection", "recognition"];
    let mut stage_p50 = BTreeMap::new();
    let mut stage_p95 = BTreeMap::new();
    for name in stage_names {
        let f: fn(&Row) -> u64 = match name {
            "render" => |r| r.stages.render,
            "orientation" => |r| r.stages.orientation,
            "detection" => |r| r.stages.detection,
            _ => |r| r.stages.recognition,
        };
        stage_p50.insert(name.into(), percentile(&mut times(f), 0.5));
        stage_p95.insert(name.into(), percentile(&mut times(f), 0.95));
    }
    let mut grouped: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        grouped.entry(&row.group).or_default().push(row);
    }
    let groups = grouped
        .into_iter()
        .map(|(name, rows)| {
            let total: usize = rows
                .iter()
                .filter(|r| r.state == "done")
                .map(|r| r.truth_words)
                .sum();
            let matched: f64 = rows
                .iter()
                .filter(|r| r.state == "done")
                .map(|r| r.fixed.word_recall * r.truth_words as f64)
                .sum();
            let summary = GroupSummary {
                pages: rows.len(),
                failed: rows.iter().filter(|r| r.state != "done").count(),
                word_recall: if total > 0 {
                    matched / total as f64
                } else {
                    0.0
                },
                ms_p50: percentile(&mut rows.iter().map(|r| r.ms).collect::<Vec<_>>(), 0.5),
                ms_p95: percentile(&mut rows.iter().map(|r| r.ms).collect::<Vec<_>>(), 0.95),
            };
            (name.to_string(), summary)
        })
        .collect();
    Summary {
        pages: rows.len(),
        failed: rows.iter().filter(|r| r.state != "done").count(),
        cer_p50: percentile_f64(&mut fixed(|r| r.fixed.cer), 0.5),
        cer_p95: percentile_f64(&mut fixed(|r| r.fixed.cer), 0.95),
        word_recall_p50: percentile_f64(&mut fixed(|r| r.fixed.word_recall), 0.5),
        word_recall_p95: percentile_f64(&mut fixed(|r| r.fixed.word_recall), 0.95),
        ms_p50: percentile(&mut times(|r| r.ms), 0.5),
        ms_p95: percentile(&mut times(|r| r.ms), 0.95),
        stage_p50,
        stage_p95,
        groups,
        peak_rss_mb: rows.iter().filter_map(|r| r.peak_rss_mb).reduce(f64::max),
        peak_commit_mb: rows
            .iter()
            .filter_map(|r| r.peak_commit_mb)
            .reduce(f64::max),
    }
}

fn acceptance(rows: &[Row]) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    let limits = [
        ("ru_scan", 0.03, 0.93, 1000),
        ("ru_150dpi_scan", 0.03, 0.93, 1000),
        ("en_scan", 0.01, 0.96, 2500),
        ("table_scan", 0.01, 0.98, 1000),
    ];
    for (id, cer, recall, ms) in limits {
        out.insert(
            id.into(),
            rows.iter().find(|r| r.id == id).is_some_and(|r| {
                r.state == "done"
                    && r.fixed.cer <= cer
                    && r.fixed.word_recall >= recall
                    && r.ms <= ms
            }),
        );
    }
    if let (Some(rotated), Some(plain)) = (
        rows.iter().find(|r| r.id == "ru_rot90"),
        rows.iter().find(|r| r.id == "ru_scan"),
    ) {
        out.insert(
            "ru_rot90".into(),
            rotated.state == "done"
                && (rotated.fixed.cer - plain.fixed.cer).abs() <= 0.005
                && rotated.ms <= plain.ms + 100,
        );
    } else {
        out.insert("ru_rot90".into(), false);
    }
    out.insert("all_done".into(), rows.iter().all(|r| r.state == "done"));
    out.insert(
        "memory_2048".into(),
        rows.iter().all(|r| {
            r.peak_rss_mb.is_some_and(|x| x <= 2048.0)
                && r.peak_commit_mb.is_some_and(|x| x <= 2048.0)
        }),
    );
    for (group, limit) in [("originals", 0.96), ("scan", 0.94), ("low_quality", 0.89)] {
        let selected: Vec<&Row> = rows.iter().filter(|r| r.group == group).collect();
        let total: usize = selected
            .iter()
            .filter(|r| r.state == "done")
            .map(|r| r.truth_words)
            .sum();
        let matched: f64 = selected
            .iter()
            .filter(|r| r.state == "done")
            .map(|r| r.fixed.word_recall * r.truth_words as f64)
            .sum();
        out.insert(
            format!("real_{group}"),
            !selected.is_empty()
                && selected.iter().all(|r| r.state == "done")
                && total > 0
                && matched / total as f64 >= limit,
        );
    }
    out
}

fn search_eval(
    a: &OcrArgs,
    repo: &Path,
    server: &Path,
    pdfium: &Path,
    ort: &Path,
    models: &Path,
    cases: &[Case],
) -> Result<SearchReport> {
    let query_path = absolute(repo, &a.queries);
    let queries: OcrQueries = toml::from_str(
        &std::fs::read_to_string(&query_path).with_context(|| query_path.display().to_string())?,
    )?;
    if queries.query.is_empty() {
        bail!("OCR search: набор запросов пуст");
    }
    let mut files = BTreeMap::new();
    for query in &queries.query {
        let path = cases
            .iter()
            .find(|c| c.file.file_name().and_then(|n| n.to_str()) == Some(query.file.as_str()))
            .map(|c| c.file.clone())
            .with_context(|| format!("OCR search: нет файла {}", query.file))?;
        files.insert(query.file.clone(), path);
    }
    let models_dir = a
        .search_models
        .clone()
        .unwrap_or_else(|| models.parent().unwrap_or(models).to_path_buf());
    let models_dir = absolute(repo, &models_dir);
    let model_name = models
        .file_name()
        .and_then(|n| n.to_str())
        .context("имя OCR-модели")?;
    let work = a
        .work
        .clone()
        .unwrap_or_else(|| PathBuf::from("target/eval"));
    let paths = search_paths(repo, absolute(repo, &work), absolute(repo, &a.out));
    let mut modes = BTreeMap::new();
    for (name, model) in [("fts", None), ("hybrid", Some("bge-m3-int8"))] {
        let spec = RunSpec {
            name: format!("ocr-search-{name}"),
            model: model.map(str::to_string),
            device: Device::Cpu,
            reranker: None,
            sets: vec![
                (
                    "ml.models_dir".into(),
                    models_dir.to_string_lossy().into_owned(),
                ),
                ("ml.ort_dylib".into(), ort.to_string_lossy().into_owned()),
                (
                    "docs.pdfium_dylib".into(),
                    pdfium.to_string_lossy().into_owned(),
                ),
                ("ocr.enabled".into(), "true".into()),
                ("ocr.model".into(), model_name.into()),
                ("ocr.workers".into(), "1".into()),
                ("ocr.threads".into(), a.threads.to_string()),
            ],
            keep_cuda_path: false,
            ctrl_break: false,
        };
        let mut session = Session::start(
            &paths,
            &spec,
            server.parent().context("каталог сервера")?,
            true,
        )?;
        let result = search_server(&mut session, &queries.query, &files, model.is_some());
        session.stop()?;
        modes.insert(name.to_string(), result?);
    }
    let recall_at_least_90 = modes.values().all(|m| m.recall5 >= 0.9);
    Ok(SearchReport {
        queries: queries.query.len(),
        modes,
        recall_at_least_90,
    })
}

fn search_server(
    session: &mut Session,
    queries: &[OcrQuery],
    files: &BTreeMap<String, PathBuf>,
    hybrid: bool,
) -> Result<SearchMode> {
    session.begin_load();
    let mut owners = Vec::new();
    for (file, path) in files {
        let body = json!({
            "space": "knowledge",
            "path": super::docs::owner_path(file),
            "kind": "note",
            "content": format!("# Страница OCR\n\nФайл `{file}`.\n"),
        });
        let (st, value) = session.api("/api/v1/nodes", Some(&body))?;
        if st != 201 {
            bail!("OCR search: POST /nodes {file}: HTTP {st}");
        }
        let node = value["id"].as_str().context("OCR search: id заметки")?;
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        super::docs::upload(session, node, file, &bytes)?;
        owners.push((file.clone(), node.to_string(), Instant::now()));
    }
    let done = super::docs::wait_extracted(session, &owners)?;
    for (file, (state, _)) in &done {
        if state["extract_state"] != "done" {
            bail!(
                "OCR search: {file}: {}",
                state["extract_state"].as_str().unwrap_or("?")
            );
        }
    }
    wait_ocr(session, &owners)?;
    if hybrid {
        session.wait_indexed()?;
    }
    let mut rows = Vec::new();
    for query in queries {
        let locator = format!("page:{}", query.page);
        let body = json!({
            "query": &query.text,
            "mode": "notes",
            "top_k": 10,
            "budget_tokens": 1_000_000,
            "filters": {"kinds": ["attachment"]},
        });
        let (st, value) = session.api("/api/v1/search", Some(&body))?;
        if st != 200 {
            bail!("OCR search {}: HTTP {st}", query.id);
        }
        let rank = page_rank(&value, &query.file, &locator);
        rows.push(SearchRow {
            id: query.id.clone(),
            rank,
        });
    }
    let hits5 = rows
        .iter()
        .filter(|r| r.rank.is_some_and(|rank| rank <= 5))
        .count();
    Ok(SearchMode {
        hits5,
        recall5: hits5 as f64 / queries.len() as f64,
        rows,
    })
}

fn wait_ocr(session: &mut Session, owners: &[(String, String, Instant)]) -> Result<()> {
    let started = Instant::now();
    let mut done = BTreeMap::<String, Value>::new();
    while done.len() < owners.len() {
        session.ensure_alive()?;
        for (file, node, _) in owners {
            if done.contains_key(file) {
                continue;
            }
            let (st, value) = session.api(&format!("/api/v1/nodes/{node}/attachments"), None)?;
            if st != 200 {
                bail!("OCR search: GET attachments {file}: HTTP {st}: {value}");
            }
            if let Some(state) = value.as_array().and_then(|a| a.first()) {
                match state["ocr_state"].as_str() {
                    Some("done") => {
                        done.insert(file.clone(), state.clone());
                    }
                    Some("failed" | "partial" | "unavailable" | "disabled") => {
                        bail!("OCR search: {file}: {state}");
                    }
                    _ => {}
                }
            }
        }
        if started.elapsed() > Duration::from_secs(600) {
            bail!(
                "OCR search: распознавание не завершилось: {}/{}",
                done.len(),
                owners.len()
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

fn page_rank(value: &Value, file: &str, locator: &str) -> Option<usize> {
    value["items"]
        .as_array()
        .into_iter()
        .flatten()
        .position(|item| item["file"] == file && item["locator"] == locator)
        .map(|i| i + 1)
}

fn search_paths(repo: &Path, work: PathBuf, results: PathBuf) -> Paths {
    let eval = repo.join("eval");
    Paths {
        repo: repo.to_path_buf(),
        corpus: eval.join("corpus"),
        queries: eval.join("queries.toml"),
        insights: eval.join("insights.toml"),
        hints: eval.join("hints.toml"),
        scenarios: eval.join("scenarios.toml"),
        docs: eval.join("docs"),
        glossary: eval.join("glossary.toml"),
        sessions_corpus: eval.join("sessions-corpus"),
        results,
        work,
    }
}

fn write_report(
    a: &OcrArgs,
    repo: &Path,
    server: &Path,
    runs: &[Run],
    stress: Option<&StressReport>,
    search: Option<&SearchReport>,
) -> Result<()> {
    let date = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
    let base = absolute(repo, &a.out).join(format!("{date}-ocr-{}", a.label));
    let report = json!({
        "date": date,
        "server": server,
        "models": a.models,
        "runs": runs,
        "stress": stress,
        "search": search,
    });
    std::fs::write(
        base.with_extension("json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    let mut md = vec![format!("# OCR — {}", a.label), String::new()];
    for run in runs {
        md.push(format!(
            "## Арена ORT: {}, потоков: {}",
            if run.arena { "on" } else { "off" },
            run.threads
        ));
        md.push(String::new());
        md.push(format!("Страниц: {}, ошибок: {}; CER p50/p95: {:?}/{:?}; полнота слов p50: {:?}; время p50/p95, мс: {:?}/{:?}; пик RSS/Commit, МиБ: {:?}/{:?}.",
            run.summary.pages, run.summary.failed, run.summary.cer_p50, run.summary.cer_p95,
            run.summary.word_recall_p50, run.summary.ms_p50, run.summary.ms_p95,
            run.summary.peak_rss_mb, run.summary.peak_commit_mb));
        md.push(String::new());
        md.push("| Группа | Страниц | Ошибок | Полнота слов | Время p50/p95, мс |".into());
        md.push("|---|---|---|---|---|".into());
        for (name, group) in &run.summary.groups {
            md.push(format!(
                "| {name} | {} | {} | {:.4} | {}/{} |",
                group.pages,
                group.failed,
                group.word_recall,
                group.ms_p50.map_or("—".into(), |x| x.to_string()),
                group.ms_p95.map_or("—".into(), |x| x.to_string())
            ));
        }
        md.push(String::new());
        md.push(
            "Приёмка: ".to_string()
                + &run
                    .acceptance
                    .iter()
                    .map(|(k, v)| format!("{k}={}", if *v { "да" } else { "нет" }))
                    .collect::<Vec<_>>()
                    .join(", "),
        );
        md.push(String::new());
        md.push("| Страница | Группа | Состояние | CER raw/fix | WER raw/fix | Слова raw/fix | Время, мс | Угол | RSS, МиБ | Commit, МиБ |".into());
        md.push("|---|---|---|---|---|---|---|---|---|---|".into());
        for r in &run.rows {
            md.push(format!(
                "| {} | {} | {} | {:.4}/{:.4} | {:.4}/{:.4} | {:.4}/{:.4} | {} | {} | {} | {} |",
                r.id,
                r.group,
                r.state,
                r.raw.cer,
                r.fixed.cer,
                r.raw.wer,
                r.fixed.wer,
                r.raw.word_recall,
                r.fixed.word_recall,
                r.ms,
                r.angle,
                r.peak_rss_mb.map_or("—".into(), |x| format!("{x:.1}")),
                r.peak_commit_mb.map_or("—".into(), |x| format!("{x:.1}"))
            ));
        }
        md.push(String::new());
        md.push("| Этап | p50, мс | p95, мс |".into());
        md.push("|---|---|---|".into());
        for (name, p50) in &run.summary.stage_p50 {
            md.push(format!(
                "| {name} | {} | {} |",
                p50.map_or("—".into(), |x| x.to_string()),
                run.summary.stage_p95[name].map_or("—".into(), |x| x.to_string())
            ));
        }
        md.push(String::new());
    }
    if let Some(stress) = stress {
        md.push("## Пакет страниц".into());
        md.push(String::new());
        md.push(format!(
            "Страниц: {}, возвращено: {}, состояния: {:?}, причины: {:?}, rest: {}; ошибок: {}; общее время: {:.3} с; пик RSS/Commit, МиБ: {:?}/{:?}; не более 6 минут: {}.",
            stress.pages,
            stress.returned,
            stress.states,
            stress.reasons,
            stress.rest,
            stress.failed,
            stress.ms as f64 / 1000.0,
            stress.peak_rss_mb,
            stress.peak_commit_mb,
            if stress.within_6m { "да" } else { "нет" }
        ));
        md.push(String::new());
    }
    if let Some(search) = search {
        md.push("## Поиск по страницам OCR".into());
        md.push(String::new());
        for (name, mode) in &search.modes {
            md.push(format!(
                "{name}: recall@5 {}/{} ({:.3})",
                mode.hits5, search.queries, mode.recall5
            ));
            for row in &mode.rows {
                md.push(format!(
                    "- {}: ранг {}",
                    row.id,
                    row.rank.map_or("—".into(), |x| x.to_string())
                ));
            }
        }
        md.push(format!(
            "Порог recall@5 ≥ 0,9: {}.",
            if search.recall_at_least_90 {
                "да"
            } else {
                "нет"
            }
        ));
        md.push(String::new());
    }
    std::fs::write(base.with_extension("md"), md.join("\n") + "\n")?;
    println!("Отчёт: {}", base.with_extension("md").display());
    Ok(())
}

#[cfg(windows)]
fn peak_memory(pid: u32) -> Option<(f64, f64)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) }.is_ok();
    unsafe { CloseHandle(handle) }.ok()?;
    if !ok {
        return None;
    }
    let mib = 1024.0 * 1024.0;
    Some((
        counters.PeakWorkingSetSize as f64 / mib,
        counters.PeakPagefileUsage as f64 / mib,
    ))
}

#[cfg(not(windows))]
fn peak_memory(pid: u32) -> Option<(f64, f64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb = |name: &str| {
        text.lines().find_map(|line| {
            line.strip_prefix(name)?
                .trim()
                .strip_suffix(" kB")?
                .parse::<f64>()
                .ok()
        })
    };
    Some((kb("VmHWM:")? / 1024.0, kb("VmPeak:")? / 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_distance_and_word_bag() {
        assert_eq!(edit_distance(&['к', 'о', 'т'], &['к', 'р', 'о', 'т']), 1);
        let m = metrics("Кот сидел, кот мурчит", "Кот сидел кот");
        assert_eq!(m.word_recall, 0.75);
        assert_eq!(m.word_precision, 1.0);
        assert!(m.cer > 0.0 && m.wer > 0.0);
    }

    #[test]
    fn page_rank_requires_file_and_page() {
        let value = json!({"items": [
            {"file": "mixed.pdf", "locator": "page:2"},
            {"file": "other.pdf", "locator": "page:1"},
            {"file": "mixed.pdf", "locator": "page:1"}
        ]});
        assert_eq!(page_rank(&value, "mixed.pdf", "page:1"), Some(3));
        assert_eq!(page_rank(&value, "mixed.pdf", "page:3"), None);
    }

    #[test]
    fn percentiles_and_acceptance() {
        assert_eq!(percentile(&mut [3, 1, 2], 0.5), Some(2));
        assert_eq!(percentile(&mut [3, 1, 2], 0.95), Some(3));
        let mut row = Row {
            id: "ru_scan".into(),
            group: "synthetic".into(),
            state: "done".into(),
            reason: None,
            ms: 500,
            confidence: 0.9,
            angle: 0,
            truth_words: 100,
            raw: Metrics::default(),
            fixed: Metrics::default(),
            stages: StageMs::default(),
            peak_rss_mb: None,
            peak_commit_mb: None,
        };
        row.fixed.cer = 0.02;
        row.fixed.word_recall = 0.95;
        let mut rotated = row.clone();
        rotated.id = "ru_rot90".into();
        rotated.ms = 550;
        let accepted = acceptance(&[row, rotated]);
        assert!(accepted["ru_scan"]);
        assert!(accepted["ru_rot90"]);
        assert!(!accepted["en_scan"]);
    }
}
