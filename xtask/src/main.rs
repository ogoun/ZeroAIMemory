//! Вспомогательные задачи сборки: `cargo xtask <команда>`.

mod ab;
mod bench;
mod bundles;
mod changelog;
mod clean_test_tmp;
mod code_bench;
mod dialogue;
mod docs_corpus;
mod eval;
mod fetch;
mod manifest;
mod package;
mod procjob;
mod smoke;
mod transfer_check;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use manifest::{
    CUDA_MANIFEST, CudaManifest, MANIFESTS, MODELS_MANIFEST, Manifest, ModelsManifest, PLATFORMS,
};
use package::Flavor;

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

// аргументы разбираются один раз на запуск: размер вариантов значения не имеет (боксинг
// `EvalArgs` лишь сдвинул бы предупреждение на `Package`)
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Cmd {
    /// Скачать зависимости поставки (Qdrant, ONNX Runtime CPU и GPU, pdfium) в target/deps/<платформа>/;
    /// библиотеки NVIDIA не скачиваются (их ставит `zam-server cuda fetch`)
    FetchDeps {
        /// windows-x64 | linux-x64
        #[arg(long)]
        platform: Option<String>,
        /// Скачать и напечатать фактические SHA-256 (только при обновлении версий)
        #[arg(long)]
        print_hashes: bool,
        /// Только ONNX Runtime этой сборки: cpu не скачивает ORT GPU, gpu — ORT CPU
        /// (по умолчанию — оба, они нужны тестам zam-ml)
        #[arg(long, value_enum)]
        flavor: Option<Flavor>,
        /// Без загрузки: удалить из target/deps-cache файлы, sha256 которых нет ни в одном
        /// манифесте deploy/*.toml (прежние версии архивов, *.part прерванных загрузок)
        #[arg(long, conflicts_with_all = ["platform", "print_hashes", "flavor"])]
        prune_cache: bool,
    },
    /// Скачать модели из deploy/models.toml в target/models/`<id>`/ с проверкой SHA-256
    /// (по умолчанию — модели комплекта zam-models, bundle = true)
    FetchModels {
        /// Только тестовые модели (role = "test"; для CI)
        #[arg(long)]
        test: bool,
        /// Модель по id (можно повторять)
        #[arg(long = "id", value_name = "ID")]
        ids: Vec<String>,
        /// Согласие с некоммерческой лицензией (CC-BY-NC-4.0) для моделей с requires_license_ack
        #[arg(long)]
        accept_nc_license: bool,
    },
    /// Собрать архивы поставки в target/dist/ и SHA256SUMS (сначала: fetch-deps и release-сборка)
    Package {
        /// windows-x64 | linux-x64
        #[arg(long)]
        platform: String,
        /// cpu — ONNX Runtime CPU; gpu — ONNX Runtime с CUDA EP (без библиотек NVIDIA)
        /// и deploy/cuda.toml. Архив клиента zam собирается только с cpu
        #[arg(long, value_enum, default_value = "cpu")]
        flavor: Flavor,
        /// Версия X.Y.Z[-суффикс]
        #[arg(long)]
        version: String,
        /// Путь к zam-server (по умолчанию target/release/zam-server[.exe])
        #[arg(long)]
        server_bin: Option<PathBuf>,
        /// Путь к zam (по умолчанию target/release/zam[.exe])
        #[arg(long)]
        cli_bin: Option<PathBuf>,
        /// zam другой платформы для раздачи сервером (GET /downloads/zam/{os}-{arch}):
        /// кладётся в downloads/<платформа>/ комплекта сервера
        #[arg(long)]
        cli_other: Option<PathBuf>,
        /// Также zam-models-`<ver>`-`<id>`.zip — по архиву на модель с bundle = true из
        /// target/models (сначала: cargo xtask fetch-models)
        #[arg(long)]
        with_models: bool,
        /// Также zam-cuda-`<ver>`-<платформа> — библиотеки NVIDIA по deploy/cuda.toml
        /// (ставятся в target/deps/<платформа>/onnxruntime-gpu/cuda/, как cuda fetch)
        #[arg(long)]
        cuda: bool,
        /// Не собирать комплекты zam-server и zam (только --with-models и --cuda)
        #[arg(long)]
        no_kit: bool,
    },
    /// Напечатать тело раздела версии из CHANGELOG.md (для текста релиза)
    ChangelogSection {
        /// vX.Y.Z[-суффикс] или X.Y.Z[-суффикс]
        version: String,
    },
    /// Smoke-тест комплекта сервера: распаковка, запуск, проверка API, zam, Qdrant и
    /// векторного поиска на тестовой модели (target/models/minilm-l6-int8)
    Smoke {
        /// Архив zam-server-…-(cpu|gpu).(zip|tar.gz)
        #[arg(long)]
        archive: PathBuf,
        /// Архив zam-cuda той же платформы: распаковывается в комплект перед запуском,
        /// `zam-server cuda fetch` должен ничего не скачать (только GPU-комплект)
        #[arg(long)]
        cuda_archive: Option<PathBuf>,
        /// Требуемое устройство модели: cpu | cuda (без флага не проверяется, только
        /// печатается; у CPU-комплекта всегда cpu)
        #[arg(long, value_enum)]
        expect_device: Option<smoke::DeviceKind>,
    },
    /// Агентный A/B (M6 §12): отчёт по плечам с интервалами из транскриптов агента (только
    /// поля usage), меток eval/ab/runs.toml и GET /sessions/{id} сервера
    Ab(ab::AbArgs),
    /// Воспроизвести диалоги из JSONL на stdin, без БД и моделей.
    Dialogue,
    /// Eval качества поиска (ТЗ §18.2): корпус eval/, метрики recall@5, MRR@10, nDCG@10
    /// по режимам и видам запросов; --quality-gate — int8 против fp32; --grid — подбор весов
    Eval(eval::EvalArgs),
    /// Замеры нефункциональных целей §17 ТЗ (поиск, индексация, запись, reindex, RSS, старт,
    /// падение Qdrant) на корпусе eval/ с размножением до --notes заметок
    Bench(bench::BenchArgs),
    /// Замеры карты кода M5.6 (спецификация §17 п. 2, 3, 8): копия HEAD через git archive в
    /// .tmp/m56/bench/repo, синхронизации, карта 200/500/1000/2000, ключевые типы в центральных,
    /// `zam --version` и запуск фоновой синхронизации (p95); отчёт .tmp/m56/bench/report.json
    CodeBench(code_bench::CodeBenchArgs),
    /// Проверка переезда на другую машину (M6 §12б.6, задача 18c): seed — корпус и ожидания
    /// на старом сервере, verify — те же данные на новом после restore (--no-key — без
    /// мастер-ключа), bindings — базы без прежнего data_dir и имени машины
    TransferCheck(transfer_check::TransferCheckArgs),
    /// Набор документов eval/docs/ и с --ocr синтетика eval/ocr: бинарники не в git
    DocsCorpus(docs_corpus::DocsCorpusArgs),
    /// Реальные страницы OCR eval: закреплённая ревизия Hugging Face, SHA-256 и эталонный текст
    FetchEvalOcr(eval::ocr_fetch::FetchOcrArgs),
    /// Разбор одного PDF бэкендом A/B в этом процессе (JSON в stdout; для eval --docs)
    #[command(hide = true)]
    DocsExtract(eval::docs::extract::ExtractArgs),
    /// Уборка данных тестов: записи target/tmp, target/<сборка>/tmp и target/test-tmp, в которых
    /// ничего не менялось дольше порога (запущенные тесты не трогаются); tags, models, deps,
    /// dist, release и прочее в target/ — никогда
    CleanTestTmp(clean_test_tmp::CleanTestTmpArgs),
    /// Проверка архива zam-cuda: штампы совпадают с deploy/cuda.toml, файлы на месте
    /// (cuda fetch после распаковки ничего не скачает), формат библиотек, лицензии NVIDIA
    SmokeCuda {
        /// Архив zam-cuda-`<ver>`-<платформа>.(zip|tar.gz)
        #[arg(long)]
        archive: PathBuf,
    },
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask лежит в корне репозитория")
        .to_path_buf()
}

fn load_manifests(root: &Path) -> Result<Vec<Manifest>> {
    MANIFESTS
        .iter()
        .map(|n| {
            Ok(Manifest::load(
                &root.join("deploy").join(format!("{n}.toml")),
            )?)
        })
        .collect()
}

fn fetch_deps(
    platform: Option<String>,
    print_hashes: bool,
    flavor: Option<Flavor>,
    prune_cache: bool,
) -> Result<()> {
    let root = repo_root();
    let target = root.join("target");
    let manifests = load_manifests(&root)?;
    for m in &manifests {
        m.validate(print_hashes)?;
    }
    // Библиотеки NVIDIA здесь не скачиваются (это `zam-server cuda fetch`), но манифест проверяется.
    let cuda = CudaManifest::load(&root.join("deploy").join(CUDA_MANIFEST))?;
    cuda.validate()?;
    // После проверки манифестов: по неверному манифесту кэш не чистится.
    if prune_cache {
        let keep = fetch::manifest_hashes(&root.join("deploy"))?;
        let cache = target.join("deps-cache");
        let (n, bytes) = fetch::prune_cache(&cache, &keep)?;
        println!(
            "{}: удалено файлов — {n} ({:.1} МБ)",
            cache.display(),
            bytes as f64 / 1e6
        );
        return Ok(());
    }
    if let Some(p) = platform.as_deref()
        && !PLATFORMS.contains(&p)
    {
        bail!(
            "неизвестная платформа '{p}', допустимы: {}",
            PLATFORMS.join(", ")
        );
    }

    if print_hashes {
        for m in &manifests {
            for (plat, e) in &m.platform {
                if platform.as_deref().is_some_and(|p| p != plat) {
                    continue;
                }
                println!("# {} {} [{plat}] {}", m.name, m.version, e.url);
                let (h, size) = fetch::print_hash(&e.url, &target)?;
                println!("{}", print_hashes_lines(&m.name, plat, &h, size));
            }
        }
        return Ok(());
    }

    let platform =
        platform.context("укажите --platform windows-x64|linux-x64 (или --print-hashes)")?;
    if !PLATFORMS.contains(&platform.as_str()) {
        bail!(
            "неизвестная платформа '{platform}', допустимы: {}",
            PLATFORMS.join(", ")
        );
    }
    let cuda_mb: u64 = cuda
        .lib
        .iter()
        .filter(|l| l.platform == platform)
        .map(|l| l.size)
        .sum::<u64>()
        / 1_000_000;
    println!(
        "cuda.toml: CUDA {}, cuDNN {} [{platform}] — {cuda_mb} МБ архивов NVIDIA \
         не скачиваются (их ставит `zam-server cuda fetch`)",
        cuda.cuda, cuda.cudnn
    );
    for m in &manifests {
        if !needed_for(&m.name, flavor) {
            println!("{} [{platform}]: не нужен этой сборке, пропуск", m.name);
            continue;
        }
        let e = m
            .platform
            .get(&platform)
            .with_context(|| format!("{}: нет платформы {platform} в манифесте", m.name))?;
        let out = target.join("deps").join(&platform).join(&m.name);
        let cached = fetch::fetch_one(&m.name, e, &target, &out)?;
        println!(
            "{} {} [{platform}]: {} -> {}",
            m.name,
            m.version,
            if cached {
                "из кэша"
            } else {
                "загружено"
            },
            out.display()
        );
    }
    Ok(())
}

/// Строки `--print-hashes` для архива: комментарий с местом в манифесте, затем `sha256` и
/// `size` — каждое своей строкой TOML, их вставляют в `[platform.<плат>]` как есть.
fn print_hashes_lines(name: &str, plat: &str, sha256: &str, size: u64) -> String {
    format!("# {name}.toml [platform.{plat}]\nsha256 = \"{sha256}\"\nsize = {size}")
}

/// Нужен ли манифест зависимостей сборке: ORT CPU — только cpu, ORT GPU — только gpu; без
/// `--flavor` нужны оба (тестам zam-ml).
fn needed_for(name: &str, flavor: Option<Flavor>) -> bool {
    !matches!(
        (name, flavor),
        ("onnxruntime-gpu", Some(Flavor::Cpu)) | ("onnxruntime", Some(Flavor::Gpu))
    )
}

fn fetch_models(ids: Vec<String>, test: bool, accept_nc: bool) -> Result<()> {
    let root = repo_root();
    let manifest = ModelsManifest::load(&root.join("deploy").join(MODELS_MANIFEST))?;
    manifest.validate()?;
    let models = root.join("target").join("models");
    // согласие с лицензией проверяется для всего набора до первой загрузки
    for m in manifest.select(&ids, test, accept_nc)? {
        println!(
            "{} ({:?}/{:?}, {}, {:.1} МБ): {}",
            m.id,
            m.role,
            m.device,
            m.license,
            m.total_size() as f64 / 1e6,
            models.join(&m.id).display()
        );
        let got = zam_fetch::fetch_model(&manifest, &m.id, &models, accept_nc)
            .with_context(|| m.id.clone())?;
        for (path, cached) in &got.files {
            println!(
                "  {path}: {}",
                if *cached {
                    "на месте"
                } else {
                    "загружено"
                }
            );
        }
        println!(
            "  {}, {}: записаны",
            zam_fetch::MODEL_LICENSE_FILE,
            zam_fetch::MODEL_SPEC_FILE
        );
    }
    if test {
        fetch_test_tokenizer(&manifest, &models)?;
    }
    Ok(())
}

/// Модель, токенизатор которой нужен тестам бюджета блока инструкции (§14.2: ≤ 500 токенов по
/// счётчику модели; `zam-server/tests/agent_setup.rs`).
/// Тот же файл входит в комплект сервера ([`package::BUNDLED_TOKENIZER_MODEL`]).
const TEST_TOKENIZER_MODEL: &str = package::BUNDLED_TOKENIZER_MODEL;
/// Каталог одиночных токенизаторов в `target/models`: `tokenizers/<id>/tokenizer.json` — без
/// весов и `model.toml`, поэтому модель не считается установленной.
const TEST_TOKENIZERS_DIR: &str = "tokenizers";

/// `--test`: ещё `tokenizer.json` модели [`TEST_TOKENIZER_MODEL`] (≈ 17 МБ) из манифеста — с
/// проверкой размера и SHA-256, повторно не качается.
fn fetch_test_tokenizer(manifest: &ModelsManifest, models: &Path) -> Result<()> {
    let m = manifest.get(TEST_TOKENIZER_MODEL)?;
    let f = m
        .files
        .iter()
        .find(|f| f.path == "tokenizer.json")
        .with_context(|| format!("{TEST_TOKENIZER_MODEL}: нет tokenizer.json в манифесте"))?;
    let dest = models
        .join(TEST_TOKENIZERS_DIR)
        .join(&m.id)
        .join("tokenizer.json");
    let cached = zam_fetch::fetch_file(&f.url, &f.sha256, Some(f.size), &dest)
        .with_context(|| format!("токенизатор {}", m.id))?;
    println!(
        "токенизатор {} ({:.1} МБ): {} — {}",
        m.id,
        f.size as f64 / 1e6,
        dest.display(),
        if cached {
            "на месте"
        } else {
            "загружен"
        }
    );
    Ok(())
}

/// `tokenizer.json` для комплекта сервера (M6, задача 5, решение владельца 2026-11-06): тот же
/// файл, что качает `fetch-models --test` (`target/models/tokenizers/<id>/`), с проверкой
/// размера и SHA-256 по `deploy/models.toml` — подменённый или старый файл в комплект не попадёт.
fn bundled_tokenizer(root: &Path) -> Result<PathBuf> {
    let manifest = ModelsManifest::load(&root.join("deploy").join(MODELS_MANIFEST))?;
    let m = manifest.get(TEST_TOKENIZER_MODEL)?;
    let f = m
        .files
        .iter()
        .find(|f| f.path == "tokenizer.json")
        .with_context(|| format!("{TEST_TOKENIZER_MODEL}: нет tokenizer.json в манифесте"))?;
    let path = root
        .join("target")
        .join("models")
        .join(TEST_TOKENIZERS_DIR)
        .join(&m.id)
        .join("tokenizer.json");
    let hint = "cargo xtask fetch-models --test";
    let len = std::fs::metadata(&path)
        .with_context(|| format!("нет {} ({hint})", path.display()))?
        .len();
    let sum = fetch::sha256_file(&path)?;
    if len != f.size || !sum.eq_ignore_ascii_case(&f.sha256) {
        bail!(
            "{}: размер {len} / sha256 {sum} не совпадают с deploy/models.toml ({} / {}); удалите файл и выполните {hint}",
            path.display(),
            f.size,
            f.sha256
        );
    }
    Ok(path)
}

/// Аргументы `cargo xtask package`.
struct PackageArgs {
    platform: String,
    flavor: Flavor,
    version: String,
    server_bin: Option<PathBuf>,
    cli_bin: Option<PathBuf>,
    cli_other: Option<PathBuf>,
    with_models: bool,
    cuda: bool,
    no_kit: bool,
}

fn package_cmd(a: PackageArgs) -> Result<()> {
    let platform = a.platform;
    if !PLATFORMS.contains(&platform.as_str()) {
        bail!(
            "неизвестная платформа '{platform}', допустимы: {}",
            PLATFORMS.join(", ")
        );
    }
    package::validate_version(&a.version)?;
    if a.no_kit && !a.with_models && !a.cuda {
        bail!("--no-kit без --with-models и --cuda: собирать нечего");
    }
    let root = repo_root();
    let target = root.join("target");
    let deploy = root.join("deploy");
    let dist = target.join("dist");
    let deps = target.join("deps").join(&platform);
    let mut archives = Vec::new();
    if !a.no_kit {
        let release = target.join("release");
        let server_bin = a
            .server_bin
            .unwrap_or_else(|| release.join(package::exe(&platform, "zam-server")));
        let cli_bin = a
            .cli_bin
            .unwrap_or_else(|| release.join(package::exe(&platform, "zam")));
        if a.cli_other.is_none() {
            eprintln!(
                "предупреждение: без --cli-other сервер не раздаст zam для {} (GET /downloads/zam/{} — 404)",
                package::other_platform(&platform),
                package::other_platform(&platform)
            );
        }
        let licenses = package::generate_licenses(&root, &target.join("licenses"), &platform)?;
        let crt = if platform.starts_with("windows") {
            Some(package::find_crt_dir(a.flavor)?)
        } else {
            None
        };
        let qv = package::qdrant_version(&deploy)?;
        let license = root.join("LICENSE");
        let tokenizer = bundled_tokenizer(&root)?;
        archives.extend(package::package(&package::Inputs {
            platform: &platform,
            version: &a.version,
            flavor: a.flavor,
            server_bin: &server_bin,
            cli_bin: &cli_bin,
            other_cli_bin: a.cli_other.as_deref(),
            deps_dir: &deps,
            deploy_dir: &deploy,
            generated_licenses_dir: &licenses.server_dir,
            cli_rust_licenses: &licenses.cli_rust,
            project_license: &license,
            crt_dir: crt.as_deref(),
            qdrant_version: &qv,
            tokenizer: &tokenizer,
            out_dir: &dist,
        })?);
    }
    if a.with_models {
        archives.extend(bundles::package_models(
            &deploy.join(MODELS_MANIFEST),
            &target.join("models"),
            &a.version,
            &dist,
        )?);
    }
    if a.cuda {
        archives.push(bundles::package_cuda(
            &deploy.join(CUDA_MANIFEST),
            &deploy.join("licenses").join("nvidia"),
            &platform,
            &deps.join("onnxruntime-gpu").join(bundles::CUDA_DIR),
            &a.version,
            &dist,
        )?);
    }
    let sums = package::write_sha256sums(&dist, &archives)?;
    for p in archives.iter().chain([&sums]) {
        let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        println!("{} ({:.1} МБ)", p.display(), len as f64 / 1e6);
    }
    Ok(())
}

fn main() -> Result<()> {
    let r = run(Cli::parse().cmd);
    // В GitHub Actions — ещё и аннотация: журналы шагов без прав администратора не читаются
    if let Err(e) = &r
        && std::env::var_os("GITHUB_ACTIONS").is_some()
    {
        println!("::error title=xtask::{}", gha_escape(&format!("{e:#}")));
    }
    r
}

/// Экранирование сообщения команды `::error::` GitHub Actions (`%`, переводы строк).
fn gha_escape(s: &str) -> String {
    s.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::FetchDeps {
            platform,
            print_hashes,
            flavor,
            prune_cache,
        } => fetch_deps(platform, print_hashes, flavor, prune_cache),
        Cmd::FetchModels {
            test,
            ids,
            accept_nc_license,
        } => fetch_models(ids, test, accept_nc_license),
        Cmd::Package {
            platform,
            flavor,
            version,
            server_bin,
            cli_bin,
            cli_other,
            with_models,
            cuda,
            no_kit,
        } => package_cmd(PackageArgs {
            platform,
            flavor,
            version,
            server_bin,
            cli_bin,
            cli_other,
            with_models,
            cuda,
            no_kit,
        }),
        Cmd::ChangelogSection { version } => {
            changelog::run(&repo_root().join("CHANGELOG.md"), &version)
        }
        Cmd::Smoke {
            archive,
            cuda_archive,
            expect_device,
        } => smoke::run(
            &archive,
            cuda_archive.as_deref(),
            expect_device,
            &repo_root(),
        ),
        Cmd::SmokeCuda { archive } => smoke::run_cuda(&archive, &repo_root()),
        Cmd::Ab(a) => ab::main(a),
        Cmd::Dialogue => dialogue::run(),
        Cmd::Eval(a) => eval::main(a, &repo_root()),
        Cmd::DocsCorpus(a) => docs_corpus::main(a, &repo_root()),
        Cmd::FetchEvalOcr(a) => eval::ocr_fetch::run(&a, &repo_root()),
        Cmd::DocsExtract(a) => eval::docs::extract::child_main(a, &repo_root()),
        Cmd::Bench(a) => bench::main(a, &repo_root()),
        Cmd::CodeBench(a) => code_bench::main(a, &repo_root()),
        Cmd::TransferCheck(a) => transfer_check::main(a, &repo_root()),
        Cmd::CleanTestTmp(a) => clean_test_tmp::main(a, &repo_root()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gha_escape_encodes_newlines_and_percent() {
        assert_eq!(gha_escape("50% a\r\nb"), "50%25 a%0D%0Ab");
    }

    /// Вывод `--print-hashes` вставляется в `[platform.<плат>]` манифеста как есть: sha256 и size —
    /// отдельными строками TOML под комментарием с местом.
    #[test]
    fn print_hashes_lines_are_toml() {
        let h = "a".repeat(64);
        let s = print_hashes_lines("onnxruntime", "windows-x64", &h, 159_626_085);
        assert!(
            s.starts_with("# onnxruntime.toml [platform.windows-x64]\n"),
            "{s}"
        );
        assert_eq!(s.lines().count(), 3, "{s}");
        let t: toml::Table = s.parse().unwrap();
        assert_eq!(t["sha256"].as_str(), Some(h.as_str()));
        assert_eq!(t["size"].as_integer(), Some(159_626_085));
    }

    #[test]
    fn flavor_fetches_only_its_runtime() {
        assert!(!needed_for("onnxruntime-gpu", Some(Flavor::Cpu)));
        assert!(needed_for("onnxruntime-gpu", Some(Flavor::Gpu)));
        assert!(needed_for("onnxruntime-gpu", None));
        assert!(needed_for("onnxruntime", Some(Flavor::Cpu)));
        assert!(!needed_for("onnxruntime", Some(Flavor::Gpu)));
        assert!(needed_for("onnxruntime", None));
        assert!(needed_for("qdrant", Some(Flavor::Gpu)));
    }
}
