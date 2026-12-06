//! Упаковка комплектов поставки: zip (Windows) и tar.gz (Linux) + SHA256SUMS.
//!
//! Комплект `zam-server-<ver>-<платформа>-<flavor>`: cpu — ONNX Runtime CPU, gpu — ONNX
//! Runtime с CUDA EP (`onnxruntime_providers_cuda`, `onnxruntime_providers_shared`) без
//! библиотек NVIDIA (их ставит `zam-server cuda fetch` или архив `zam-cuda`, см. `bundles`).
//! На Windows рядом с `zam-server.exe` лежит app-local MSVC runtime: его импортируют
//! библиотеки ONNX Runtime (сами `zam-server.exe` и `zam.exe` — со статическим CRT).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::fetch::sha256_file;
use crate::manifest::{Manifest, PLATFORMS};

/// Сборка комплекта сервера: ONNX Runtime CPU или с CUDA EP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Flavor {
    Cpu,
    Gpu,
}

impl Flavor {
    pub fn as_str(self) -> &'static str {
        match self {
            Flavor::Cpu => "cpu",
            Flavor::Gpu => "gpu",
        }
    }
}

/// Предел размера одного файла релиза GitHub (2 ГиБ).
pub const MAX_RELEASE_FILE: u64 = 2 * 1024 * 1024 * 1024;

/// Файл не больше `limit` байт, иначе ошибка с размером и подсказкой.
pub fn check_release_size(path: &Path, limit: u64) -> Result<()> {
    let len = fs::metadata(path)
        .with_context(|| format!("размер {}", path.display()))?
        .len();
    if len >= limit {
        bail!(
            "{}: {len} байт ({:.2} ГиБ) — не меньше предела {:.2} ГиБ на файл релиза GitHub; \
             разбейте содержимое на несколько архивов (zam-models — по одной модели на \
             архив) или уменьшите состав",
            path.display(),
            len as f64 / (1u64 << 30) as f64,
            limit as f64 / (1u64 << 30) as f64
        );
    }
    Ok(())
}

/// Всё, что нужно для сборки архивов; пути задаёт вызывающий (в тестах — фиктивные).
pub struct Inputs<'a> {
    pub platform: &'a str,
    pub version: &'a str,
    pub flavor: Flavor,
    pub server_bin: &'a Path,
    pub cli_bin: &'a Path,
    /// `zam` другой платформы ([`other_platform`]) для `GET /downloads/zam/{os}-{arch}`
    /// (§15.5): кладётся в `downloads/<платформа>/zam[.exe]` комплекта сервера. `None` —
    /// сервер раздаёт только клиент своей ОС.
    pub other_cli_bin: Option<&'a Path>,
    /// `target/deps/<platform>`
    pub deps_dir: &'a Path,
    /// `deploy/` (qdrant.toml, models.toml, cuda.toml, config.example.toml,
    /// README-install.md, systemd/, licenses/)
    pub deploy_dir: &'a Path,
    /// Сгенерированные сторонние лицензии (THIRD-PARTY-*).
    pub generated_licenses_dir: &'a Path,
    /// Сводка cargo-about зависимостей одного `zam` ([`RUST_LICENSES`]) — в `LICENSES/` архива
    /// клиента (сводка комплекта сервера покрывает весь workspace).
    pub cli_rust_licenses: &'a Path,
    /// Лицензия проекта.
    pub project_license: &'a Path,
    /// Каталог `Microsoft.VC*.CRT` с файлами [`crt_files`] (только Windows).
    pub crt_dir: Option<&'a Path>,
    pub qdrant_version: &'a str,
    /// `tokenizer.json` модели [`BUNDLED_TOKENIZER_MODEL`] (`target/models/tokenizers/<id>/`,
    /// `cargo xtask fetch-models --test`, SHA-256 сверяет `package_cmd`): точный счёт токенов
    /// выдачи без модели (M6, задача 5, решение владельца 2026-11-06).
    pub tokenizer: &'a Path,
    pub out_dir: &'a Path,
}

/// Модель, `tokenizer.json` которой входит в комплект сервера.
pub const BUNDLED_TOKENIZER_MODEL: &str = "bge-m3-int8";

/// Путь токенизатора в комплекте: `tokenizers/<модель>/tokenizer.json` рядом с `zam-server`
/// (его ищет `zam_server::ml::BUNDLED_TOKENIZERS_DIR`).
pub fn bundled_tokenizer_path() -> String {
    format!("tokenizers/{BUNDLED_TOKENIZER_MODEL}/tokenizer.json")
}

#[derive(Debug)]
pub(crate) struct Entry {
    /// Путь внутри корневого каталога архива, с `/`.
    pub(crate) path: String,
    pub(crate) src: PathBuf,
    pub(crate) exec: bool,
}

impl Entry {
    pub(crate) fn file(path: impl Into<String>, src: impl Into<PathBuf>) -> Self {
        Entry {
            path: path.into(),
            src: src.into(),
            exec: false,
        }
    }
}

pub(crate) fn is_windows(platform: &str) -> bool {
    platform.starts_with("windows")
}

/// Расширение архивов платформы: zip (Windows) или tar.gz (Linux).
pub fn archive_ext(platform: &str) -> &'static str {
    if is_windows(platform) {
        "zip"
    } else {
        "tar.gz"
    }
}

/// Библиотеки ONNX Runtime в корне комплекта и каталог `target/deps/<платформа>/<…>`.
pub fn ort_files(platform: &str, flavor: Flavor) -> (&'static str, &'static [&'static str]) {
    match (is_windows(platform), flavor) {
        (true, Flavor::Cpu) => ("onnxruntime", &["onnxruntime.dll"]),
        (false, Flavor::Cpu) => ("onnxruntime", &["libonnxruntime.so"]),
        (true, Flavor::Gpu) => (
            "onnxruntime-gpu",
            &[
                "onnxruntime.dll",
                "onnxruntime_providers_cuda.dll",
                "onnxruntime_providers_shared.dll",
            ],
        ),
        (false, Flavor::Gpu) => (
            "onnxruntime-gpu",
            &[
                "libonnxruntime.so",
                "libonnxruntime_providers_cuda.so",
                "libonnxruntime_providers_shared.so",
            ],
        ),
    }
}

/// Библиотека pdfium в корне комплекта (рядом с `zam-server`: умолчание `docs.pdfium_dylib`
/// сервера — `pool::pdfium_default_name` в каталоге исполняемого файла) и в
/// `target/deps/<платформа>/pdfium/` (`cargo xtask fetch-deps`, `deploy/pdfium.toml`).
pub fn pdfium_file(platform: &str) -> &'static str {
    if is_windows(platform) {
        "pdfium.dll"
    } else {
        "libpdfium.so"
    }
}

/// Лицензии pdfium в `LICENSES/` комплекта (из `deploy/licenses/`).
pub const PDFIUM_LICENSES: [&str; 2] = ["PDFIUM-LICENSE.txt", "PDFIUM-THIRD-PARTY.txt"];

/// Сводка лицензий Rust-зависимостей (cargo-about) в `LICENSES/` комплекта и архива клиента.
pub const RUST_LICENSES: &str = "THIRD-PARTY-RUST.html";

/// Уведомления MIT исходных `tags.scm` грамматик tree-sitter (`deploy/licenses/`): собственные
/// запросы тегов на их основе встроены в `zam`, поэтому файл идёт с каждым архивом, где есть
/// `zam`, — и в комплекте сервера, и в архиве клиента.
pub const QUERIES_LICENSE: &str = "TREE-SITTER-QUERIES-MIT.txt";

/// Разбирает заголовок библиотеки: `Some(платформа)` для PE AMD64 (`windows-x64`) и ELF64
/// x86-64 (`linux-x64`), иначе `None`.
pub fn native_lib_platform(head: &[u8]) -> Option<&'static str> {
    let u16_at = |o: usize| head.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    if head.starts_with(b"\x7fELF") {
        // EI_CLASS = 2 (64 бита), EI_DATA = 1 (little-endian), e_machine = 62 (EM_X86_64)
        return (head.get(4) == Some(&2) && head.get(5) == Some(&1) && u16_at(18) == Some(62))
            .then_some("linux-x64");
    }
    if head.starts_with(b"MZ") {
        let pe = head
            .get(0x3c..0x40)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)?;
        // подпись PE\0\0 и Machine = 0x8664 (IMAGE_FILE_MACHINE_AMD64)
        return (head.get(pe..pe + 4) == Some(b"PE\0\0") && u16_at(pe + 4) == Some(0x8664))
            .then_some("windows-x64");
    }
    None
}

/// Библиотека `path` собрана для `platform` (PE AMD64 или ELF64 x86-64), иначе ошибка: чужая
/// или испорченная библиотека не загрузится у пользователя.
pub fn check_native_lib(path: &Path, platform: &str) -> Result<()> {
    let mut head = Vec::with_capacity(4096);
    io::Read::read_to_end(
        &mut io::Read::take(
            File::open(path).with_context(|| format!("открытие {}", path.display()))?,
            4096,
        ),
        &mut head,
    )?;
    match native_lib_platform(&head) {
        Some(p) if p == platform => Ok(()),
        Some(p) => bail!("{}: библиотека {p}, ожидалась {platform}", path.display()),
        None => bail!(
            "{}: не библиотека PE AMD64 / ELF64 x86-64 (ожидалась {platform})",
            path.display()
        ),
    }
}

/// App-local MSVC runtime в корне комплекта Windows. Его импортируют библиотеки ONNX
/// Runtime (`dumpbin /dependents`): `onnxruntime.dll` — MSVCP140, MSVCP140_1, VCRUNTIME140,
/// VCRUNTIME140_1; CUDA EP ещё MSVCP140_ATOMIC_WAIT. UCRT (`api-ms-win-crt-*`) входит в
/// Windows 10 и новее. Полноту проверяет smoke по таблицам импорта.
pub fn crt_files(flavor: Flavor) -> &'static [&'static str] {
    match flavor {
        Flavor::Cpu => &[
            "msvcp140.dll",
            "msvcp140_1.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll",
        ],
        Flavor::Gpu => &[
            "msvcp140.dll",
            "msvcp140_1.dll",
            "msvcp140_atomic_wait.dll",
            "vcruntime140.dll",
            "vcruntime140_1.dll",
        ],
    }
}

/// Вторая поддерживаемая платформа (клиент `zam` которой кладётся в комплект сервера).
pub fn other_platform(platform: &str) -> &'static str {
    if is_windows(platform) {
        "linux-x64"
    } else {
        "windows-x64"
    }
}

pub fn exe(platform: &str, name: &str) -> String {
    if is_windows(platform) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Версия вида 1.2.3 или 1.2.3-dev: цифра в начале, дальше буквы/цифры/`.-+`.
pub fn validate_version(v: &str) -> Result<()> {
    let ok = v.starts_with(|c: char| c.is_ascii_digit())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    if !ok {
        bail!("недопустимая версия '{v}', ожидается X.Y.Z[-суффикс]");
    }
    Ok(())
}

fn push_dir_files(out: &mut Vec<Entry>, dir: &Path, prefix: &str) -> Result<()> {
    let mut names = Vec::new();
    for e in fs::read_dir(dir).with_context(|| format!("не удалось прочитать {}", dir.display()))?
    {
        let e = e?;
        if e.file_type()?.is_file() {
            names.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    for n in names {
        out.push(Entry {
            path: format!("{prefix}/{n}"),
            src: dir.join(&n),
            exec: false,
        });
    }
    Ok(())
}

fn server_entries(i: &Inputs) -> Result<Vec<Entry>> {
    let p = i.platform;
    let win = is_windows(p);
    let mut v = vec![
        Entry {
            path: exe(p, "zam-server"),
            src: i.server_bin.to_path_buf(),
            exec: true,
        },
        Entry {
            path: exe(p, "zam"),
            src: i.cli_bin.to_path_buf(),
            exec: true,
        },
    ];
    if let Some(other) = i.other_cli_bin {
        let op = other_platform(p);
        v.push(Entry {
            path: format!("downloads/{op}/{}", exe(op, "zam")),
            src: other.to_path_buf(),
            exec: true,
        });
    }
    let (ort_dir, ort) = ort_files(p, i.flavor);
    for n in ort {
        v.push(Entry::file(*n, i.deps_dir.join(ort_dir).join(n)));
    }
    // pdfium — рядом с zam-server (умолчание сервера); чужая платформа — ошибка упаковки
    // (отсутствие файла сообщает `check_sources` вместе с остальными)
    let pdf = pdfium_file(p);
    let pdf_src = i.deps_dir.join("pdfium").join(pdf);
    if pdf_src.is_file() {
        check_native_lib(&pdf_src, p).context("pdfium из target/deps")?;
    }
    v.push(Entry::file(pdf, pdf_src));
    let q = exe(p, "qdrant");
    v.push(Entry {
        path: format!("qdrant/{}/{q}", i.qdrant_version),
        src: i.deps_dir.join("qdrant").join(&q),
        exec: true,
    });
    if win {
        let crt = i
            .crt_dir
            .context("для windows-x64 нужен каталог MSVC runtime (Microsoft.VC*.CRT)")?;
        v.push(Entry::file(
            format!("qdrant/{}/vcruntime140.dll", i.qdrant_version),
            crt.join("vcruntime140.dll"),
        ));
        for n in crt_files(i.flavor) {
            v.push(Entry::file(*n, crt.join(n)));
        }
    }
    // Манифесты встроены в zam-server; копии в комплекте — для прозрачности (что и откуда
    // скачивают `models fetch` и `cuda fetch`).
    let mut copies = vec![
        ("deploy/qdrant.toml", "qdrant.toml"),
        ("deploy/models.toml", "models.toml"),
        ("config.example.toml", "config.example.toml"),
        ("README-install.md", "README-install.md"),
    ];
    if i.flavor == Flavor::Gpu {
        copies.push(("deploy/cuda.toml", "cuda.toml"));
    }
    for (rel, src) in copies {
        v.push(Entry::file(rel, i.deploy_dir.join(src)));
    }
    if !win {
        // юнит службы и юниты помощника обновления (M8.9 §5.1; доводка `-recover`/`-rescue` —
        // M8.10 §9.2.5): `service install` пишет их из шаблонов в exe, файлы комплекта — образец
        // для ручной установки
        for unit in [
            "zam-server.service",
            "zam-server-update.path",
            "zam-server-update.service",
            "zam-server-update-recover.service",
            "zam-server-update-rescue.service",
        ] {
            v.push(Entry::file(
                format!("systemd/{unit}"),
                i.deploy_dir.join("systemd").join(unit),
            ));
        }
    }
    // точный счётчик выдачи без модели (лицензия — deploy/licenses/BGE-M3-TOKENIZER-*)
    v.push(Entry::file(bundled_tokenizer_path(), i.tokenizer));
    push_dir_files(&mut v, &i.deploy_dir.join("licenses"), "LICENSES")?;
    push_dir_files(&mut v, i.generated_licenses_dir, "LICENSES")?;
    v.push(Entry::file(
        "LICENSES/ZeroAIMemory-LICENSE.txt",
        i.project_license,
    ));
    Ok(v)
}

/// Архив клиента: `zam`, лицензия проекта и `LICENSES/` — сводка лицензий зависимостей `zam`
/// (в него встроены рантайм tree-sitter и грамматики под MIT; ответ владельца M5.6 п. 13) и
/// уведомления запросов тегов [`QUERIES_LICENSE`]. Остальное из `deploy/licenses/` сюда не
/// копируется: оно про компоненты комплекта сервера.
fn cli_entries(i: &Inputs) -> Vec<Entry> {
    vec![
        Entry {
            path: exe(i.platform, "zam"),
            src: i.cli_bin.to_path_buf(),
            exec: true,
        },
        Entry::file("LICENSE.txt", i.project_license),
        Entry::file(format!("LICENSES/{RUST_LICENSES}"), i.cli_rust_licenses),
        Entry::file(
            format!("LICENSES/{QUERIES_LICENSE}"),
            i.deploy_dir.join("licenses").join(QUERIES_LICENSE),
        ),
    ]
}

fn check_sources(entries: &[Entry]) -> Result<()> {
    let missing: Vec<String> = entries
        .iter()
        .filter(|e| !e.src.is_file())
        .map(|e| format!("{} ({})", e.path, e.src.display()))
        .collect();
    if !missing.is_empty() {
        bail!("не найдены исходные файлы:\n  {}", missing.join("\n  "));
    }
    Ok(())
}

/// Путь записи в архиве: `<root>/<path>` или `<path>` при пустом `root`.
fn in_root(root: &str, path: &str) -> String {
    if root.is_empty() {
        path.to_string()
    } else {
        format!("{root}/{path}")
    }
}

fn write_zip(dest: &Path, root: &str, entries: &[Entry]) -> Result<()> {
    let mut z = zip::ZipWriter::new(File::create(dest)?);
    for e in entries {
        let mode = if e.exec { 0o755 } else { 0o644 };
        let len = fs::metadata(&e.src)?.len();
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode)
            .large_file(len >= u32::MAX as u64);
        z.start_file(in_root(root, &e.path), opts)?;
        io::copy(&mut File::open(&e.src)?, &mut z)?;
    }
    z.finish()?.flush()?;
    Ok(())
}

fn write_targz(dest: &Path, root: &str, entries: &[Entry]) -> Result<()> {
    let gz = flate2::write::GzEncoder::new(File::create(dest)?, flate2::Compression::default());
    let mut t = tar::Builder::new(gz);
    for e in entries {
        let mut f = File::open(&e.src)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(f.metadata()?.len());
        h.set_mode(if e.exec { 0o755 } else { 0o644 });
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        h.set_entry_type(tar::EntryType::Regular);
        t.append_data(&mut h, in_root(root, &e.path), &mut f)?;
    }
    t.into_inner()?.finish()?.flush()?;
    Ok(())
}

/// Пишет архив `dest` (zip, если имя оканчивается на `.zip`, иначе tar.gz) через `*.part`.
/// Архив не меньше [`MAX_RELEASE_FILE`] — ошибка, файл удаляется.
pub(crate) fn write_archive(dest: &Path, root: &str, entries: &[Entry]) -> Result<()> {
    write_archive_limited(dest, root, entries, MAX_RELEASE_FILE)
}

pub(crate) fn write_archive_limited(
    dest: &Path,
    root: &str,
    entries: &[Entry],
    limit: u64,
) -> Result<()> {
    check_sources(entries)?;
    let part = dest.with_extension("part");
    let zip = dest.to_string_lossy().ends_with(".zip");
    let r = if zip {
        write_zip(&part, root, entries)
    } else {
        write_targz(&part, root, entries)
    }
    .and_then(|()| {
        check_release_size(&part, limit).map_err(|e| anyhow::anyhow!("{}: {e:#}", dest.display()))
    });
    if let Err(e) = r {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    if dest.exists() {
        fs::remove_file(dest)?;
    }
    fs::rename(&part, dest)?;
    Ok(())
}

/// Собирает комплект сервера и (для cpu) архив клиента; возвращает пути архивов.
/// Архив клиента от flavor не зависит, поэтому собирается только с cpu.
pub fn package(i: &Inputs) -> Result<Vec<PathBuf>> {
    if !PLATFORMS.contains(&i.platform) {
        bail!(
            "неизвестная платформа '{}', допустимы: {}",
            i.platform,
            PLATFORMS.join(", ")
        );
    }
    validate_version(i.version)?;
    fs::create_dir_all(i.out_dir)?;
    let ext = archive_ext(i.platform);
    let server_root = format!(
        "zam-server-{}-{}-{}",
        i.version,
        i.platform,
        i.flavor.as_str()
    );
    let server = i.out_dir.join(format!("{server_root}.{ext}"));
    write_archive(&server, &server_root, &server_entries(i)?)?;
    let mut out = vec![server];
    if i.flavor == Flavor::Cpu {
        let cli_root = format!("zam-{}-{}", i.version, i.platform);
        let cli = i.out_dir.join(format!("{cli_root}.{ext}"));
        write_archive(&cli, &cli_root, &cli_entries(i))?;
        out.push(cli);
    }
    Ok(out)
}

/// SHA256SUMS в формате `sha256sum` строго для перечисленных архивов (лежат в `dist`).
/// Чужие архивы в каталоге (другая платформа) в файл не попадают.
pub fn write_sha256sums(dist: &Path, archives: &[PathBuf]) -> Result<PathBuf> {
    let mut names: Vec<String> = Vec::new();
    for a in archives {
        let n = a
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("некорректный путь архива {}", a.display()))?;
        names.push(n.to_string());
    }
    names.sort();
    let mut text = String::new();
    for n in &names {
        text.push_str(&format!("{}  {n}\n", sha256_file(&dist.join(n))?));
    }
    let out = dist.join("SHA256SUMS");
    fs::write(&out, text)?;
    Ok(out)
}

// ---- поиск MSVC runtime (Microsoft.VC*.CRT) ----

fn version_key(name: &str) -> Vec<u64> {
    name.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Каталог `<vs>\VC\Redist\MSVC\<версия>\x64\Microsoft.VC*.CRT` с наибольшей версией, в
/// котором есть все файлы `need`.
fn crt_dir_in(vs_root: &Path, need: &[&str]) -> Result<PathBuf> {
    let msvc = vs_root.join("VC").join("Redist").join("MSVC");
    let mut vers: Vec<String> = fs::read_dir(&msvc)
        .with_context(|| format!("нет каталога {}", msvc.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("x64").is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    vers.sort_by_key(|v| version_key(v));
    for v in vers.iter().rev() {
        let x64 = msvc.join(v).join("x64");
        let mut crts: Vec<PathBuf> = fs::read_dir(&x64)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("Microsoft.VC") && n.ends_with(".CRT"))
            })
            .collect();
        crts.sort();
        for c in crts.iter().rev() {
            if need.iter().all(|n| c.join(n).is_file()) {
                return Ok(c.clone());
            }
        }
    }
    bail!(
        "в {} нет каталога Microsoft.VC*.CRT со всеми файлами: {}",
        msvc.display(),
        need.join(", ")
    )
}

/// Каталог установки Visual Studio с VC Tools (vswhere).
fn vs_install_path() -> Result<PathBuf> {
    let vswhere =
        Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.is_file() {
        bail!("не найден vswhere (Visual Studio не установлена)");
    }
    let out = Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .context("запуск vswhere")?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        bail!("vswhere не нашёл Visual Studio с компонентом VC Tools");
    }
    Ok(PathBuf::from(path))
}

/// Каталог MSVC runtime с файлами [`crt_files`] (и `vcruntime140.dll` для Qdrant):
/// `ZAM_VC_CRT_DIR` или Visual Studio через vswhere.
pub fn find_crt_dir(flavor: Flavor) -> Result<PathBuf> {
    let need = crt_files(flavor);
    if let Some(p) = std::env::var_os("ZAM_VC_CRT_DIR") {
        let p = PathBuf::from(p);
        let missing: Vec<&str> = need
            .iter()
            .copied()
            .filter(|n| !p.join(n).is_file())
            .collect();
        if !missing.is_empty() {
            bail!(
                "ZAM_VC_CRT_DIR={}: нет файлов {}",
                p.display(),
                missing.join(", ")
            );
        }
        return Ok(p);
    }
    let vs = vs_install_path().context("MSVC runtime не найден; задайте ZAM_VC_CRT_DIR")?;
    crt_dir_in(&vs, need)
}

/// `<vs>\VC\Tools\MSVC\<наибольшая версия>\bin\Hostx64\x64\dumpbin.exe`
fn dumpbin_in(vs_root: &Path) -> Result<PathBuf> {
    let msvc = vs_root.join("VC").join("Tools").join("MSVC");
    let mut vers: Vec<String> = fs::read_dir(&msvc)
        .with_context(|| format!("нет каталога {}", msvc.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    vers.sort_by_key(|v| version_key(v));
    for v in vers.iter().rev() {
        let p = msvc
            .join(v)
            .join("bin")
            .join("Hostx64")
            .join("x64")
            .join("dumpbin.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    bail!("dumpbin.exe не найден в {}", msvc.display())
}

pub fn find_dumpbin() -> Result<PathBuf> {
    dumpbin_in(&vs_install_path()?)
}

/// Имена DLL из вывода `dumpbin /dependents`, которых не должно быть у exe со статическим CRT.
pub fn forbidden_imports(dumpbin_output: &str) -> Vec<String> {
    dumpbin_output
        .lines()
        .map(str::trim)
        .filter(|l| l.to_ascii_lowercase().ends_with(".dll") && !l.contains(' '))
        .filter(|l| {
            let n = l.to_ascii_lowercase();
            ["vcruntime", "msvcp", "msvcr", "api-ms-win-crt", "ucrtbase"]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .map(str::to_string)
        .collect()
}

/// Импорты MSVC runtime (`vcruntime*`, `msvcp*`, `concrt*`) из вывода `dumpbin /dependents`,
/// которых нет среди `present` (имена файлов рядом, без учёта регистра). Такая библиотека на
/// чистой Windows без VC++ Redistributable не загрузится. UCRT (`api-ms-win-crt-*`) — часть
/// Windows 10 и новее, его не требуем.
pub fn missing_app_local(dumpbin_output: &str, present: &[String]) -> Vec<String> {
    let have: Vec<String> = present.iter().map(|n| n.to_ascii_lowercase()).collect();
    let mut v: Vec<String> = dumpbin_output
        .lines()
        .map(str::trim)
        .filter(|l| l.to_ascii_lowercase().ends_with(".dll") && !l.contains(' '))
        .map(str::to_ascii_lowercase)
        .filter(|n| {
            ["vcruntime", "msvcp", "concrt"]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .filter(|n| !have.contains(n))
        .collect();
    v.sort();
    v.dedup();
    v
}

// ---- лицензии ----

fn run(cmd: &mut Command, what: &str) -> Result<std::process::Output> {
    let out = cmd.output().with_context(|| format!("запуск {what}"))?;
    if !out.status.success() {
        bail!(
            "{what} завершился с ошибкой {}:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(out)
}

/// Удаляет из вывода license-checker локальные пути (ключи `path`, `licenseFile`).
fn strip_local_paths(json: &str) -> Result<String> {
    let mut v: serde_json::Value = serde_json::from_str(json).context("вывод license-checker")?;
    if let Some(map) = v.as_object_mut() {
        for pkg in map.values_mut() {
            if let Some(o) = pkg.as_object_mut() {
                o.remove("path");
                o.remove("licenseFile");
            }
        }
    }
    Ok(serde_json::to_string_pretty(&v)?)
}

/// Закреплённая версия license-checker (воспроизводимость сборки лицензий).
const LICENSE_CHECKER: &str = "license-checker-rseidelsohn@5.0.1";

/// `name@version` самого web-пакета из package.json (исключается из отчёта о лицензиях).
fn web_package_id(package_json: &Path) -> Result<String> {
    let text = fs::read_to_string(package_json)
        .with_context(|| format!("чтение {}", package_json.display()))?;
    package_id_from_json(&text).with_context(|| format!("разбор {}", package_json.display()))
}

fn package_id_from_json(json: &str) -> Result<String> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    let name = v["name"].as_str().context("нет поля name")?;
    let version = v["version"].as_str().context("нет поля version")?;
    Ok(format!("{name}@{version}"))
}

/// Тексты лицензий пакетов, попавших в бандл WebUI (rollup-plugin-license при `npm run build`).
const WEB_NOTICES: &str = "THIRD-PARTY-NOTICES.txt";
/// Имя этого файла в `LICENSES/` комплекта.
const WEB_NOTICES_OUT: &str = "THIRD-PARTY-WEB-NOTICES.txt";

/// Копирует `web/dist/THIRD-PARTY-NOTICES.txt` в каталог сгенерированных лицензий.
fn copy_web_notices(web_dist: &Path, out: &Path) -> Result<()> {
    let src = web_dist.join(WEB_NOTICES);
    if !src.is_file() {
        bail!(
            "нет {}: соберите WebUI (npm run build в web/)",
            src.display()
        );
    }
    fs::copy(&src, out.join(WEB_NOTICES_OUT))
        .with_context(|| format!("копирование {}", src.display()))?;
    Ok(())
}

/// Сгенерированные лицензии ([`generate_licenses`]).
pub struct GeneratedLicenses {
    /// Каталог `THIRD-PARTY-*` комплекта сервера (Rust-зависимости workspace и WebUI) — целиком
    /// в `LICENSES/` комплекта.
    pub server_dir: PathBuf,
    /// Сводка cargo-about зависимостей одного `zam` — в `LICENSES/` архива клиента.
    pub cli_rust: PathBuf,
}

/// Манифест клиента `zam`: по нему cargo-about собирает сводку архива клиента. Сводка верна
/// для `zam`, собранного отдельной командой `cargo build -p zam-cli`: в общей команде с
/// `zam-server` cargo объединяет фичи общих крейтов, и в `zam` попадают лишние зависимости
/// (тест `release_cli_is_built_separately`).
const CLI_MANIFEST: &str = "crates/zam-cli/Cargo.toml";

/// Версия cargo-about, с которой собираются сводки (та же в `.github/workflows/package.yml`).
/// От версии зависят разбор `about.toml`, смысл пути `clarify.files` и поведение при
/// несработавшем `clarify`, поэтому другая версия — ошибка упаковки, а не предупреждение:
/// архивы выпуска должны получаться одинаковыми на машине разработчика и в CI.
pub const CARGO_ABOUT_VERSION: &str = "0.9.2";

/// Подсказка установки cargo-about закреплённой версии.
fn cargo_about_install() -> String {
    format!("cargo install cargo-about@{CARGO_ABOUT_VERSION} --locked --features cli")
}

/// Вывод `cargo about --version` — закреплённая версия [`CARGO_ABOUT_VERSION`].
fn check_cargo_about_version(output: &str) -> Result<()> {
    let got = output.trim();
    if got.strip_prefix("cargo-about ") != Some(CARGO_ABOUT_VERSION) {
        bail!(
            "cargo-about: «{got}», для упаковки нужна версия {CARGO_ABOUT_VERSION} ({})",
            cargo_about_install()
        );
    }
    Ok(())
}

/// Каталог текстов лицензий в репозитории: только пути `clarify.files` с этим началом
/// считаются от корня репозитория ([`resolve_about_config`]).
const DEPLOY_LICENSES_PREFIX: &str = "deploy/licenses/";

/// Крейты с уточнением лицензии в `about.toml` и их версии в `Cargo.lock`. У `clarify`
/// cargo-about нет поля версии: текст из `deploy/licenses/` молча приложился бы и к новой
/// версии крейта, где лицензия или авторы могли измениться. Поэтому версия закреплена здесь
/// ([`check_clarified_versions`]): обновили крейт — сверьте `LICENSE` репозитория на коммите
/// пакета (`.cargo_vcs_info.json`), SHA-256 в `about.toml`, файл в `deploy/licenses/` и
/// поправьте версию.
pub const CLARIFIED_CRATES: [(&str, &str); 2] = [
    ("tree-sitter-java", "0.23.5"),
    ("tree-sitter-typescript", "0.23.2"),
];

/// Файл лицензии из `deploy/licenses/`, которым `about.toml` уточняет крейт.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClarifiedFile {
    pub krate: String,
    pub path: PathBuf,
}

/// Настройки cargo-about для упаковки ([`resolve_about_config`]).
#[derive(Debug)]
pub struct AboutConfig {
    /// Текст настроек с абсолютными путями файлов из `deploy/licenses/`.
    pub text: String,
    /// Все крейты с `clarify`.
    pub crates: Vec<String>,
    /// Файлы `clarify.files` из `deploy/licenses/`.
    pub clarified: Vec<ClarifiedFile>,
}

/// Настройки cargo-about для упаковки: `about.toml`, где пути `clarify.files` с началом
/// `deploy/licenses/` заменены абсолютными. cargo-about ищет файлы `clarify.files` в каталоге
/// самого крейта (в реестре cargo), а абсолютный путь берёт как есть; прочие пути не меняются
/// — это пути от крейта. Упаковка идёт без сети (ответ владельца M5.6 п. 14): `clarify.git`
/// (файл с GitHub) — ошибка. Файла из `deploy/licenses/` нет или его SHA-256 не сошёлся —
/// ошибка: cargo-about 0.9.2 на несошедшийся `clarify` только предупреждает и подставляет
/// шаблон лицензии без авторских прав.
pub fn resolve_about_config(text: &str, root: &Path) -> Result<AboutConfig> {
    let mut cfg: toml::Table = text.parse().context("разбор about.toml")?;
    let (mut crates, mut clarified) = (Vec::new(), Vec::new());
    for (krate, v) in cfg.iter_mut() {
        let Some(clarify) = v.get_mut("clarify") else {
            continue;
        };
        crates.push(krate.clone());
        if clarify.get("git").is_some() {
            bail!(
                "about.toml: {krate}: clarify.git скачивает файл из сети при каждой упаковке; \
                 положите текст лицензии в deploy/licenses/ и опишите его в clarify.files"
            );
        }
        let Some(files) = clarify.get_mut("files").and_then(toml::Value::as_array_mut) else {
            continue;
        };
        for f in files {
            let f = f
                .as_table_mut()
                .with_context(|| format!("about.toml: {krate}: clarify.files — не таблица"))?;
            let str_of = |f: &toml::Table, key: &str| {
                f.get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_string)
                    .with_context(|| format!("about.toml: {krate}: clarify.files без `{key}`"))
            };
            let (rel, want) = (str_of(f, "path")?, str_of(f, "checksum")?);
            if !rel.starts_with(DEPLOY_LICENSES_PREFIX) {
                continue;
            }
            let abs = root.join(&rel);
            if !abs.is_file() {
                bail!("about.toml: {krate}: нет файла {rel} (clarify.files)");
            }
            // с `start`/`end` хэш считается по части файла — её сверяет только cargo-about
            if !f.contains_key("start") && !f.contains_key("end") {
                let got = sha256_file(&abs)?;
                if !got.eq_ignore_ascii_case(&want) {
                    bail!(
                        "about.toml: {krate}: SHA-256 файла {rel} — {got}, в clarify.files — \
                         {want}; текст лицензии должен совпадать с файлом репозитория крейта"
                    );
                }
            }
            let s = abs
                .to_str()
                .with_context(|| format!("путь {} не в UTF-8", abs.display()))?
                .to_string();
            f.insert("path".into(), s.into());
            clarified.push(ClarifiedFile {
                krate: krate.clone(),
                path: abs,
            });
        }
    }
    Ok(AboutConfig {
        text: toml::to_string(&cfg).context("запись настроек cargo-about")?,
        crates,
        clarified,
    })
}

/// Каждый крейт с `clarify` (`clarified`) закреплён в `pinned`, и в `Cargo.lock` (`lock`) у
/// закреплённого крейта ровно эта версия (см. [`CLARIFIED_CRATES`]).
fn check_clarified_versions(
    clarified: &[String],
    pinned: &[(&str, &str)],
    lock: &str,
) -> Result<()> {
    const HINT: &str = "обновили крейт — сверьте LICENSE и SHA-256 в about.toml и deploy/licenses, \
                        затем поправьте версию в package::CLARIFIED_CRATES";
    for c in clarified {
        if !pinned.iter().any(|(n, _)| n == c) {
            bail!(
                "about.toml: у {c} есть clarify, но версия не закреплена в \
                 package::CLARIFIED_CRATES"
            );
        }
    }
    let lock: toml::Table = lock.parse().context("разбор Cargo.lock")?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .context("Cargo.lock: нет списка package")?;
    for (name, version) in pinned {
        let got: Vec<&str> = packages
            .iter()
            .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some(name))
            .filter_map(|p| p.get("version").and_then(toml::Value::as_str))
            .collect();
        if got != [*version] {
            bail!(
                "Cargo.lock: {name} — версии [{}], лицензия уточнена для {version}: {HINT}",
                got.join(", ")
            );
        }
    }
    Ok(())
}

/// Экранирование текста в HTML, как у шаблонизатора cargo-about (handlebars, `{{text}}`).
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '`' => out.push_str("&#x60;"),
            '=' => out.push_str("&#x3D;"),
            c => out.push(c),
        }
    }
    out
}

/// Сводка `html` содержит строки авторских прав (строки файла, начинающиеся с «Copyright»)
/// каждого файла `clarified`, крейт которого есть в сводке (строка `<li>имя версия</li>`
/// шаблона `about.hbs`). Проверка итога, а не сообщений cargo-about: если уточнение не
/// сработало по любой причине, в сводке стоит шаблон лицензии без авторских прав — ошибка.
fn check_clarified_notices(html: &str, clarified: &[ClarifiedFile], what: &str) -> Result<()> {
    for c in clarified {
        if !html.contains(&format!("<li>{} ", c.krate)) {
            continue;
        }
        let text =
            fs::read_to_string(&c.path).with_context(|| format!("чтение {}", c.path.display()))?;
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("Copyright"))
            .collect();
        if lines.is_empty() {
            bail!(
                "{}: нет строки «Copyright» — нечем проверить сводку лицензий",
                c.path.display()
            );
        }
        for l in lines {
            if !html.contains(&html_escape(l)) {
                bail!(
                    "{what}: у крейта {} нет строки «{l}» из {} — уточнение лицензии \
                     (about.toml, clarify) не применено, в сводке шаблон без авторских прав",
                    c.krate,
                    c.path.display()
                );
            }
        }
    }
    Ok(())
}

/// Строки предупреждений cargo-about о несработавшем `clarify`: файл не прочитан или хэш не
/// сошёлся. cargo-about 0.9.2 при этом завершается успешно и подставляет шаблон лицензии без
/// строки авторских прав (проверено: `clarify.git` без сети — код 0), поэтому такие строки —
/// ошибка упаковки. Формулировка — версии [`CARGO_ABOUT_VERSION`]; от неё не зависит вторая
/// проверка, [`check_clarified_notices`].
fn clarify_failures(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.contains("failed to validate all files specified in clarification"))
        .collect()
}

/// Цель сборки (`--target` cargo) платформы упаковки: сервер Linux — gnu, клиент `zam` Linux —
/// musl (статический, как `cargo build --release -p zam-cli --target x86_64-unknown-linux-musl`
/// в `package.yml`).
fn triple(platform: &str, cli: bool) -> &'static str {
    match (is_windows(platform), cli) {
        (true, _) => "x86_64-pc-windows-msvc",
        (false, false) => "x86_64-unknown-linux-gnu",
        (false, true) => "x86_64-unknown-linux-musl",
    }
}

/// Цели сводок лицензий платформы `platform` (M7.4 §7.6 п. 8): комплект сервера — цели всего, что
/// в нём собрано из Rust: `zam-server`, `zam` своей платформы и `zam` другой (комплект раздаёт его,
/// `--cli-other`, `GET /downloads/zam/<платформа>`); архив клиента — только цель `zam` этой
/// платформы. Без `--target` действовали все цели `about.toml` разом, и сводки клиента обеих
/// платформ были одинаковы — с крейтами чужой ОС **[решение исполнителя, задача 2 M7.4]**.
pub fn license_targets(platform: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut server = Vec::new();
    for t in [
        triple(platform, false),
        triple(platform, true),
        triple(other_platform(platform), true),
    ] {
        if !server.contains(&t) {
            server.push(t);
        }
    }
    (server, vec![triple(platform, true)])
}

/// Команда `cargo about generate` в `root`: конфигурация `config`, пакет `manifest` (без него —
/// весь workspace), цели `targets` (по флагу `--target` на каждую), вывод `out`.
fn cargo_about_cmd(
    root: &Path,
    config: &Path,
    manifest: Option<&Path>,
    targets: &[&str],
    out: &Path,
) -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root)
        .args(["about", "generate", "--config"])
        .arg(config);
    if let Some(m) = manifest {
        cmd.arg("--manifest-path").arg(m);
    }
    for t in targets {
        cmd.args(["--target", t]);
    }
    cmd.arg("about.hbs").arg("-o").arg(out);
    cmd
}

/// `cargo about generate`: сводка лицензий Rust-зависимостей в `out` — пакета `manifest` или,
/// без него, всего workspace, по целям `targets`; с проверкой, что уточнения `about` применены.
fn cargo_about(
    root: &Path,
    about: &AboutConfig,
    config: &Path,
    manifest: Option<&Path>,
    targets: &[&str],
    out: &Path,
) -> Result<()> {
    let mut cmd = cargo_about_cmd(root, config, manifest, targets, out);
    let o = run(
        &mut cmd,
        &format!("cargo about (установка: {})", cargo_about_install()),
    )?;
    let stderr = String::from_utf8_lossy(&o.stderr);
    let bad = clarify_failures(&stderr);
    if !bad.is_empty() {
        bail!(
            "cargo about не применил уточнение лицензии (about.toml, clarify) — в {} был бы \
             шаблон без авторских прав:\n{}",
            out.display(),
            bad.join("\n")
        );
    }
    let html = fs::read_to_string(out).with_context(|| format!("чтение {}", out.display()))?;
    check_clarified_notices(&html, &about.clarified, &out.display().to_string())
}

/// Генерирует в `work` лицензии поставки платформы `platform`. Комплект сервера (`work/server/`):
/// THIRD-PARTY-RUST.html (cargo-about по всему workspace), THIRD-PARTY-WEB.json
/// (license-checker) и THIRD-PARTY-WEB-NOTICES.txt (тексты лицензий бандла WebUI). Архив клиента
/// (`work/cli/`): THIRD-PARTY-RUST.html только по зависимостям `zam` ([`CLI_MANIFEST`]). Сводки
/// Rust — по целям упаковки ([`license_targets`]). Сети cargo-about не требует: тексты `clarify` —
/// в репозитории ([`resolve_about_config`]).
pub fn generate_licenses(root: &Path, work: &Path, platform: &str) -> Result<GeneratedLicenses> {
    if work.exists() {
        fs::remove_dir_all(work)?;
    }
    let (out, cli) = (work.join("server"), work.join("cli"));
    fs::create_dir_all(&out)?;
    fs::create_dir_all(&cli)?;
    let read = |name: &str| {
        let p = root.join(name);
        fs::read_to_string(&p).with_context(|| format!("чтение {}", p.display()))
    };
    let about = resolve_about_config(&read("about.toml")?, root)?;
    check_clarified_versions(&about.crates, &CLARIFIED_CRATES, &read("Cargo.lock")?)?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let v = run(
        Command::new(cargo)
            .current_dir(root)
            .args(["about", "--version"]),
        &format!(
            "cargo about --version (установка: {})",
            cargo_about_install()
        ),
    )?;
    check_cargo_about_version(&String::from_utf8_lossy(&v.stdout))?;
    let config = work.join("about.toml");
    fs::write(&config, &about.text)?;
    let (server_targets, cli_targets) = license_targets(platform);
    cargo_about(
        root,
        &about,
        &config,
        None,
        &server_targets,
        &out.join(RUST_LICENSES),
    )?;
    let cli_rust = cli.join(RUST_LICENSES);
    cargo_about(
        root,
        &about,
        &config,
        Some(&root.join(CLI_MANIFEST)),
        &cli_targets,
        &cli_rust,
    )?;
    // В бандл WebUI входят пакеты из devDependencies (сборка vite), поэтому проверяем всё дерево.
    let npx = if cfg!(windows) { "npx.cmd" } else { "npx" };
    let web_pkg = web_package_id(&root.join("web").join("package.json"))?;
    let o = run(
        Command::new(npx).current_dir(root.join("web")).args([
            "--yes",
            LICENSE_CHECKER,
            "--json",
            "--excludePackages",
            &web_pkg,
        ]),
        "npx license-checker-rseidelsohn",
    )?;
    fs::write(
        out.join("THIRD-PARTY-WEB.json"),
        strip_local_paths(&String::from_utf8_lossy(&o.stdout))?,
    )?;
    copy_web_notices(&root.join("web").join("dist"), &out)?;
    Ok(GeneratedLicenses {
        server_dir: out,
        cli_rust,
    })
}

/// Версия Qdrant из `deploy/qdrant.toml`.
pub fn qdrant_version(deploy: &Path) -> Result<String> {
    Ok(Manifest::load(&deploy.join("qdrant.toml"))?.version)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn work(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test-tmp/xtask")
            .join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    pub(crate) fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"x").unwrap();
    }

    /// Заголовок библиотеки платформы: PE AMD64 (`windows-x64`) или ELF64 x86-64.
    fn fake_lib(platform: &str) -> Vec<u8> {
        let mut b = vec![0u8; 0x80];
        if is_windows(platform) {
            b[..2].copy_from_slice(b"MZ");
            b[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
            b[0x40..0x44].copy_from_slice(b"PE\0\0");
            b[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        } else {
            b[..4].copy_from_slice(b"\x7fELF");
            b[4] = 2;
            b[5] = 1;
            b[18..20].copy_from_slice(&62u16.to_le_bytes());
        }
        b
    }

    /// Содержимое фиктивной сводки лицензий клиента (у сводки комплекта — `x`, см. `touch`).
    const CLI_LICENSES_BODY: &[u8] = b"zam only";

    fn cli_rust_licenses(w: &Path) -> PathBuf {
        w.join("gen-cli").join(RUST_LICENSES)
    }

    /// Фиктивное дерево исходников: (deps, deploy, generated, crt, dist).
    fn fixture(w: &Path, platform: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
        let deps = w.join("deps");
        for flavor in [Flavor::Cpu, Flavor::Gpu] {
            let (dir, names) = ort_files(platform, flavor);
            for n in names {
                touch(&deps.join(dir).join(n));
            }
        }
        // библиотеки NVIDIA рядом с ORT GPU (после cuda fetch) в комплект не попадают
        touch(&deps.join("onnxruntime-gpu/cuda/cudnn64_9.dll"));
        touch(&deps.join("onnxruntime-gpu/cuda/libcudnn.so.9"));
        let pdf = deps.join("pdfium").join(pdfium_file(platform));
        fs::create_dir_all(pdf.parent().unwrap()).unwrap();
        fs::write(&pdf, fake_lib(platform)).unwrap();
        touch(&deps.join("qdrant").join(exe(platform, "qdrant")));
        let deploy = w.join("deploy");
        for f in [
            "qdrant.toml",
            "models.toml",
            "cuda.toml",
            "config.example.toml",
            "README-install.md",
            "systemd/zam-server.service",
            "systemd/zam-server-update.path",
            "systemd/zam-server-update.service",
            "systemd/zam-server-update-recover.service",
            "systemd/zam-server-update-rescue.service",
            "licenses/A.txt",
            "licenses/B.txt",
            "licenses/TREE-SITTER-QUERIES-MIT.txt",
            // подкаталог (лицензии NVIDIA для zam-cuda) в комплект сервера не входит
            "licenses/nvidia/NVIDIA-CUDA-EULA.txt",
        ] {
            touch(&deploy.join(f));
        }
        let gen_dir = w.join("gen");
        touch(&gen_dir.join(RUST_LICENSES));
        touch(&gen_dir.join("THIRD-PARTY-WEB.json"));
        // сводка одного zam — отдельный файл с другим содержимым, вне каталога комплекта
        fs::create_dir_all(w.join("gen-cli")).unwrap();
        fs::write(cli_rust_licenses(w), CLI_LICENSES_BODY).unwrap();
        for f in ["zam-server.bin", "zam.bin", "LICENSE", "tokenizer.json"] {
            touch(&w.join(f));
        }
        let crt = w.join("crt");
        for n in crt_files(Flavor::Gpu) {
            touch(&crt.join(n));
        }
        (deps, deploy, gen_dir, crt, w.join("dist"))
    }

    fn run_package(
        w: &Path,
        platform: &str,
        flavor: Flavor,
        with_crt: bool,
    ) -> Result<Vec<PathBuf>> {
        run_package_with(w, platform, flavor, with_crt, None)
    }

    fn run_package_with(
        w: &Path,
        platform: &str,
        flavor: Flavor,
        with_crt: bool,
        other_cli_bin: Option<&Path>,
    ) -> Result<Vec<PathBuf>> {
        let fx = fixture(w, platform);
        package_fixture(w, platform, flavor, with_crt, other_cli_bin, &fx)
    }

    /// Упаковка уже созданного дерева [`fixture`] (тест может испортить его до вызова).
    fn package_fixture(
        w: &Path,
        platform: &str,
        flavor: Flavor,
        with_crt: bool,
        other_cli_bin: Option<&Path>,
        (deps, deploy, gen_dir, crt, dist): &(PathBuf, PathBuf, PathBuf, PathBuf, PathBuf),
    ) -> Result<Vec<PathBuf>> {
        let server_bin = w.join("zam-server.bin");
        let cli_bin = w.join("zam.bin");
        let lic = w.join("LICENSE");
        package(&Inputs {
            platform,
            version: "1.2.3",
            flavor,
            server_bin: &server_bin,
            cli_bin: &cli_bin,
            other_cli_bin,
            deps_dir: deps,
            deploy_dir: deploy,
            generated_licenses_dir: gen_dir,
            cli_rust_licenses: &cli_rust_licenses(w),
            project_license: &lic,
            crt_dir: with_crt.then_some(crt.as_path()),
            qdrant_version: "1.19.2",
            tokenizer: &w.join("tokenizer.json"),
            out_dir: dist,
        })
    }

    pub(crate) fn zip_names(p: &Path) -> Vec<String> {
        let mut z = zip::ZipArchive::new(File::open(p).unwrap()).unwrap();
        let mut v: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        v.sort();
        v
    }

    pub(crate) fn tar_entries(p: &Path) -> Vec<(String, u32)> {
        let gz = flate2::read::GzDecoder::new(File::open(p).unwrap());
        let mut t = tar::Archive::new(gz);
        let mut v: Vec<(String, u32)> = t
            .entries()
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (
                    e.path().unwrap().to_string_lossy().into_owned(),
                    e.header().mode().unwrap(),
                )
            })
            .collect();
        v.sort();
        v
    }

    fn sorted(r: &str, items: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = items.iter().map(|p| format!("{r}/{p}")).collect();
        v.sort();
        v
    }

    const WIN_COMMON: &[&str] = &[
        "zam-server.exe",
        "zam.exe",
        "pdfium.dll",
        "qdrant/1.19.2/qdrant.exe",
        "qdrant/1.19.2/vcruntime140.dll",
        "msvcp140.dll",
        "msvcp140_1.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "deploy/qdrant.toml",
        "deploy/models.toml",
        "config.example.toml",
        "README-install.md",
        "tokenizers/bge-m3-int8/tokenizer.json",
        "LICENSES/A.txt",
        "LICENSES/B.txt",
        "LICENSES/TREE-SITTER-QUERIES-MIT.txt",
        "LICENSES/THIRD-PARTY-RUST.html",
        "LICENSES/THIRD-PARTY-WEB.json",
        "LICENSES/ZeroAIMemory-LICENSE.txt",
    ];

    /// Состав архива клиента Windows.
    const CLI_WIN: &[&str] = &[
        "LICENSE.txt",
        "LICENSES/THIRD-PARTY-RUST.html",
        "LICENSES/TREE-SITTER-QUERIES-MIT.txt",
        "zam.exe",
    ];

    fn zip_bytes(p: &Path, name: &str) -> Vec<u8> {
        let mut z = zip::ZipArchive::new(File::open(p).unwrap()).unwrap();
        let mut b = Vec::new();
        io::Read::read_to_end(&mut z.by_name(name).unwrap(), &mut b).unwrap();
        b
    }

    fn tar_bytes(p: &Path, name: &str) -> Vec<u8> {
        let gz = flate2::read::GzDecoder::new(File::open(p).unwrap());
        let mut t = tar::Archive::new(gz);
        for e in t.entries().unwrap() {
            let mut e = e.unwrap();
            if e.path().unwrap().to_string_lossy() == name {
                let mut b = Vec::new();
                io::Read::read_to_end(&mut e, &mut b).unwrap();
                return b;
            }
        }
        panic!("нет {name} в {}", p.display());
    }

    /// M6 (задача 15c, ответ владельца M5.6 п. 13): в архиве клиента обеих платформ —
    /// `LICENSES/` со сводкой cargo-about зависимостей одного `zam` (в `zam` встроены рантайм
    /// tree-sitter и грамматики под MIT — уведомления обязаны идти с бинарником). Это сводка
    /// клиента, а не комплекта сервера; кроме неё в `LICENSES/` ничего нет; сводка комплекта
    /// сервера остаётся своей.
    #[test]
    fn client_zip_has_licenses() {
        let w = work("cli-licenses-win");
        let got = run_package(&w, "windows-x64", Flavor::Cpu, true).unwrap();
        let (server, cli) = (&got[0], &got[1]);
        assert_eq!(cli.file_name().unwrap(), "zam-1.2.3-windows-x64.zip");
        assert_eq!(zip_names(cli), sorted("zam-1.2.3-windows-x64", CLI_WIN));
        assert_eq!(
            zip_bytes(cli, "zam-1.2.3-windows-x64/LICENSES/THIRD-PARTY-RUST.html"),
            CLI_LICENSES_BODY
        );
        assert_eq!(
            zip_bytes(
                server,
                "zam-server-1.2.3-windows-x64-cpu/LICENSES/THIRD-PARTY-RUST.html"
            ),
            b"x"
        );

        let w = work("cli-licenses-linux");
        let got = run_package(&w, "linux-x64", Flavor::Cpu, false).unwrap();
        let (server, cli) = (&got[0], &got[1]);
        assert_eq!(cli.file_name().unwrap(), "zam-1.2.3-linux-x64.tar.gz");
        // решение по ревью 15c: уведомления запросов тегов (встроены в `zam`) — тоже в архиве
        // клиента, из `deploy/licenses/`; больше оттуда ничего (`A.txt`, `B.txt` — нет)
        let names: Vec<String> = tar_entries(cli).into_iter().map(|(n, _)| n).collect();
        assert_eq!(
            names,
            [
                "zam-1.2.3-linux-x64/LICENSE.txt",
                "zam-1.2.3-linux-x64/LICENSES/THIRD-PARTY-RUST.html",
                "zam-1.2.3-linux-x64/LICENSES/TREE-SITTER-QUERIES-MIT.txt",
                "zam-1.2.3-linux-x64/zam",
            ]
        );
        assert_eq!(
            tar_bytes(cli, "zam-1.2.3-linux-x64/LICENSES/THIRD-PARTY-RUST.html"),
            CLI_LICENSES_BODY
        );
        assert_eq!(
            tar_bytes(
                server,
                "zam-server-1.2.3-linux-x64-cpu/LICENSES/THIRD-PARTY-RUST.html"
            ),
            b"x"
        );

        // нет сводки — ошибка упаковки с именем файла, а не архив клиента без уведомлений
        let w = work("cli-licenses-missing");
        let fx = fixture(&w, "linux-x64");
        fs::remove_file(cli_rust_licenses(&w)).unwrap();
        let e = package_fixture(&w, "linux-x64", Flavor::Cpu, false, None, &fx).unwrap_err();
        assert!(
            format!("{e:#}").contains("LICENSES/THIRD-PARTY-RUST.html"),
            "{e:#}"
        );
    }

    #[test]
    fn package_includes_other_platform_cli_for_downloads() {
        let w = work("layout-cli-other");
        let other = w.join("zam-linux.bin");
        touch(&other);
        let got = run_package_with(&w, "windows-x64", Flavor::Cpu, true, Some(&other)).unwrap();
        let names = zip_names(&got[0]);
        assert!(
            names.contains(&"zam-server-1.2.3-windows-x64-cpu/downloads/linux-x64/zam".to_string()),
            "{names:?}"
        );
        // архив клиента — только своей платформы
        assert_eq!(zip_names(&got[1]), sorted("zam-1.2.3-windows-x64", CLI_WIN));
        let w = work("layout-cli-other-linux");
        let other = w.join("zam-win.bin");
        touch(&other);
        let got = run_package_with(&w, "linux-x64", Flavor::Cpu, false, Some(&other)).unwrap();
        assert!(
            tar_entries(&got[0]).contains(&(
                "zam-server-1.2.3-linux-x64-cpu/downloads/windows-x64/zam.exe".to_string(),
                0o755
            )),
            "{:?}",
            tar_entries(&got[0])
        );
        // нет файла — ошибка упаковки, а не комплект без клиента
        let w = work("layout-cli-other-missing");
        let missing = w.join("nope.bin");
        assert!(run_package_with(&w, "linux-x64", Flavor::Cpu, false, Some(&missing)).is_err());
    }

    #[test]
    fn package_layout_windows_cpu_and_gpu() {
        let w = work("layout-win");
        let got = run_package(&w, "windows-x64", Flavor::Cpu, true).unwrap();
        assert_eq!(got.len(), 2);
        let (server, cli) = (&got[0], &got[1]);
        assert_eq!(
            server.file_name().unwrap(),
            "zam-server-1.2.3-windows-x64-cpu.zip"
        );
        let mut items = WIN_COMMON.to_vec();
        items.push("onnxruntime.dll");
        assert_eq!(
            zip_names(server),
            sorted("zam-server-1.2.3-windows-x64-cpu", &items)
        );
        assert_eq!(zip_names(cli), sorted("zam-1.2.3-windows-x64", CLI_WIN));

        // gpu: ORT с CUDA EP, msvcp140_atomic_wait.dll и cuda.toml; без библиотек NVIDIA;
        // архив клиента — только из cpu
        let w = work("layout-win-gpu");
        let got = run_package(&w, "windows-x64", Flavor::Gpu, true).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].file_name().unwrap(),
            "zam-server-1.2.3-windows-x64-gpu.zip"
        );
        let mut items = WIN_COMMON.to_vec();
        items.extend([
            "onnxruntime.dll",
            "onnxruntime_providers_cuda.dll",
            "onnxruntime_providers_shared.dll",
            "msvcp140_atomic_wait.dll",
            "deploy/cuda.toml",
        ]);
        let names = zip_names(&got[0]);
        assert_eq!(names, sorted("zam-server-1.2.3-windows-x64-gpu", &items));
        assert!(
            names
                .iter()
                .any(|n| n.ends_with("/onnxruntime_providers_cuda.dll"))
        );
        for bad in ["cudnn", "cublas", "cudart", "cufft"] {
            assert!(!names.iter().any(|n| n.contains(bad)), "{bad}");
        }
    }

    #[test]
    fn package_layout_linux_cpu_and_gpu() {
        let common: &[(&str, u32)] = &[
            ("zam-server", 0o755),
            ("zam", 0o755),
            ("libpdfium.so", 0o644),
            ("qdrant/1.19.2/qdrant", 0o755),
            ("deploy/qdrant.toml", 0o644),
            ("deploy/models.toml", 0o644),
            ("config.example.toml", 0o644),
            ("README-install.md", 0o644),
            ("systemd/zam-server.service", 0o644),
            ("systemd/zam-server-update.path", 0o644),
            ("systemd/zam-server-update.service", 0o644),
            ("systemd/zam-server-update-recover.service", 0o644),
            ("systemd/zam-server-update-rescue.service", 0o644),
            ("tokenizers/bge-m3-int8/tokenizer.json", 0o644),
            ("LICENSES/A.txt", 0o644),
            ("LICENSES/B.txt", 0o644),
            ("LICENSES/TREE-SITTER-QUERIES-MIT.txt", 0o644),
            ("LICENSES/THIRD-PARTY-RUST.html", 0o644),
            ("LICENSES/THIRD-PARTY-WEB.json", 0o644),
            ("LICENSES/ZeroAIMemory-LICENSE.txt", 0o644),
        ];
        let want = |r: &str, extra: &[(&str, u32)]| {
            let mut v: Vec<(String, u32)> = common
                .iter()
                .chain(extra)
                .map(|(p, m)| (format!("{r}/{p}"), *m))
                .collect();
            v.sort();
            v
        };
        let w = work("layout-linux");
        let got = run_package(&w, "linux-x64", Flavor::Cpu, false).unwrap();
        let (server, cli) = (&got[0], &got[1]);
        assert_eq!(
            server.file_name().unwrap(),
            "zam-server-1.2.3-linux-x64-cpu.tar.gz"
        );
        assert_eq!(
            tar_entries(server),
            want(
                "zam-server-1.2.3-linux-x64-cpu",
                &[("libonnxruntime.so", 0o644)]
            )
        );
        assert_eq!(
            tar_entries(cli),
            vec![
                ("zam-1.2.3-linux-x64/LICENSE.txt".to_string(), 0o644),
                (
                    "zam-1.2.3-linux-x64/LICENSES/THIRD-PARTY-RUST.html".to_string(),
                    0o644
                ),
                (
                    "zam-1.2.3-linux-x64/LICENSES/TREE-SITTER-QUERIES-MIT.txt".to_string(),
                    0o644
                ),
                ("zam-1.2.3-linux-x64/zam".to_string(), 0o755)
            ]
        );

        let w = work("layout-linux-gpu");
        let got = run_package(&w, "linux-x64", Flavor::Gpu, false).unwrap();
        assert_eq!(got.len(), 1);
        let entries = tar_entries(&got[0]);
        assert_eq!(
            entries,
            want(
                "zam-server-1.2.3-linux-x64-gpu",
                &[
                    ("libonnxruntime.so", 0o644),
                    ("libonnxruntime_providers_cuda.so", 0o644),
                    ("libonnxruntime_providers_shared.so", 0o644),
                    ("deploy/cuda.toml", 0o644),
                ]
            )
        );
        assert!(!entries.iter().any(|(n, _)| n.contains("cudnn")));
    }

    #[test]
    fn sha256sums_and_windows_requires_crt() {
        let w = work("sums");
        let got = run_package(&w, "linux-x64", Flavor::Cpu, false).unwrap();
        // Архив другой платформы в том же dist в SHA256SUMS не попадает.
        let foreign = w.join("dist").join("zam-9.9.9-windows-x64.zip");
        fs::write(&foreign, b"x").unwrap();
        let sums = write_sha256sums(&w.join("dist"), &got).unwrap();
        let text = fs::read_to_string(sums).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        for l in lines {
            let (h, n) = l.split_once("  ").unwrap();
            assert_eq!(h.len(), 64);
            assert!(n.starts_with("zam") && !n.contains("9.9.9"), "{n}");
        }
        let w = work("nocrt");
        let e = run_package(&w, "windows-x64", Flavor::Cpu, false).unwrap_err();
        assert!(format!("{e:#}").contains("Microsoft.VC"), "{e:#}");
    }

    #[test]
    fn release_size_limit_is_enforced() {
        let w = work("size-limit");
        let f = w.join("a.bin");
        fs::write(&f, vec![0u8; 100]).unwrap();
        check_release_size(&f, 101).unwrap();
        let e = format!("{:#}", check_release_size(&f, 100).unwrap_err());
        assert!(e.contains("ГиБ") && e.contains("разбейте"), "{e}");
        // архив не меньше предела не остаётся в dist (и *.part тоже)
        let src = w.join("big.bin");
        let data: Vec<u8> = (0..200_000u32).flat_map(|x| x.to_le_bytes()).collect();
        fs::write(&src, data).unwrap();
        let dest = w.join("out.zip");
        let entries = [Entry::file("big.bin", &src)];
        let e = write_archive_limited(&dest, "r", &entries, 1000).unwrap_err();
        assert!(format!("{e:#}").contains("out.zip"), "{e:#}");
        assert!(!dest.exists());
        assert!(!w.join("out.part").exists());
        write_archive_limited(&dest, "r", &entries, MAX_RELEASE_FILE).unwrap();
        assert_eq!(zip_names(&dest), ["r/big.bin"]);
    }

    /// M5 (задача 11): документы в комплекте каждой платформы и flavor — pdfium в корне рядом с
    /// `zam-server` (умолчание `docs.pdfium_dylib`; `doc-worker` — подкоманда того же
    /// исполняемого файла, у Linux — с правом исполнения), `config.example.toml` с `[docs]`.
    #[test]
    fn package_layout_docs_pdfium_next_to_server() {
        for platform in PLATFORMS {
            for flavor in [Flavor::Cpu, Flavor::Gpu] {
                let w = work(&format!("layout-docs-{platform}-{}", flavor.as_str()));
                let got = run_package(&w, platform, flavor, true).unwrap();
                let root = format!("zam-server-1.2.3-{platform}-{}", flavor.as_str());
                let entries: Vec<(String, u32)> = if is_windows(platform) {
                    zip_names(&got[0]).into_iter().map(|n| (n, 0)).collect()
                } else {
                    tar_entries(&got[0])
                };
                let mode = |rel: &str| {
                    let want = format!("{root}/{rel}");
                    entries.iter().find(|(n, _)| *n == want).map(|(_, m)| *m)
                };
                let (srv, pdf) = (exe(platform, "zam-server"), pdfium_file(platform));
                let ctx = format!("{platform} {}: {entries:?}", flavor.as_str());
                assert!(mode(&srv).is_some(), "нет {srv}: {ctx}");
                assert!(mode(pdf).is_some(), "нет {pdf} в корне: {ctx}");
                assert!(mode("config.example.toml").is_some(), "{ctx}");
                if !is_windows(platform) {
                    assert_eq!(mode(&srv), Some(0o755), "{ctx}");
                    assert_eq!(mode(pdf), Some(0o644), "{ctx}");
                }
                // ровно одна копия pdfium, и только своей платформы
                let other = pdfium_file(other_platform(platform));
                let n = entries
                    .iter()
                    .filter(|(e, _)| e.ends_with(pdf) || e.ends_with(other))
                    .count();
                assert_eq!(n, 1, "{ctx}");
            }
        }
    }

    /// pdfium чужой платформы или не библиотека в `target/deps` — ошибка упаковки с именем.
    #[test]
    fn package_rejects_foreign_pdfium() {
        for (platform, bad) in [
            ("windows-x64", fake_lib("linux-x64")),
            ("linux-x64", fake_lib("windows-x64")),
            ("linux-x64", b"x".to_vec()),
        ] {
            let w = work(&format!("pdfium-foreign-{platform}-{}", bad.len()));
            let (deps, deploy, gen_dir, crt, dist) = fixture(&w, platform);
            fs::write(deps.join("pdfium").join(pdfium_file(platform)), &bad).unwrap();
            let (server_bin, cli_bin, lic) = (
                w.join("zam-server.bin"),
                w.join("zam.bin"),
                w.join("LICENSE"),
            );
            let r = package(&Inputs {
                platform,
                version: "1.2.3",
                flavor: Flavor::Cpu,
                server_bin: &server_bin,
                cli_bin: &cli_bin,
                other_cli_bin: None,
                deps_dir: &deps,
                deploy_dir: &deploy,
                generated_licenses_dir: &gen_dir,
                cli_rust_licenses: &cli_rust_licenses(&w),
                project_license: &lic,
                crt_dir: Some(&crt),
                qdrant_version: "1.19.2",
                tokenizer: &w.join("tokenizer.json"),
                out_dir: &dist,
            });
            let e = format!("{:#}", r.unwrap_err());
            assert!(e.contains("pdfium") && e.contains(platform), "{e}");
        }
        assert_eq!(
            native_lib_platform(&fake_lib("windows-x64")),
            Some("windows-x64")
        );
        assert_eq!(
            native_lib_platform(&fake_lib("linux-x64")),
            Some("linux-x64")
        );
        // PE не AMD64 (i386) и ELF32 — не наши платформы
        let mut pe32 = fake_lib("windows-x64");
        pe32[0x44..0x46].copy_from_slice(&0x14cu16.to_le_bytes());
        assert_eq!(native_lib_platform(&pe32), None);
        let mut elf32 = fake_lib("linux-x64");
        elf32[4] = 1;
        assert_eq!(native_lib_platform(&elf32), None);
        assert_eq!(native_lib_platform(b"MZ"), None);
    }

    /// Лицензии pdfium лежат в `deploy/licenses/` (каталог копируется в `LICENSES/` комплекта).
    #[test]
    fn deploy_licenses_include_pdfium() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/licenses");
        for n in PDFIUM_LICENSES {
            let len = fs::metadata(dir.join(n)).map(|m| m.len()).unwrap_or(0);
            assert!(len > 0, "нет или пуст deploy/licenses/{n}");
        }
    }

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    /// M7.1 (§4.1 п. 5): `ThirdPartyNotices.txt` пакета ONNX Runtime (LF) — в `LICENSES/`
    /// комплекта рядом с лицензией MIT. Упаковка с настоящим `deploy/` репозитория.
    #[test]
    fn licenses_include_ort_third_party() {
        let w = work("ort-licenses");
        let (deps, _, gen_dir, crt, dist) = fixture(&w, "linux-x64");
        let deploy = repo().join("deploy");
        let fx = (deps, deploy.clone(), gen_dir, crt, dist);
        let got = package_fixture(&w, "linux-x64", Flavor::Cpu, false, None, &fx).unwrap();
        let root = "zam-server-1.2.3-linux-x64-cpu";
        for n in [
            "ONNXRUNTIME-LICENSE-MIT.txt",
            "ONNXRUNTIME-THIRD-PARTY-NOTICES.txt",
        ] {
            let b = tar_bytes(&got[0], &format!("{root}/LICENSES/{n}"));
            assert!(!b.is_empty() && !b.contains(&b'\r'), "{n}: пуст или не LF");
            assert_eq!(b, fs::read(deploy.join("licenses").join(n)).unwrap(), "{n}");
        }
    }

    /// M6 (задача 15c, ответ владельца M5.6 п. 14): упаковка без сети. В `about.toml`
    /// репозитория нет `clarify.git`; каждый `clarify.files` указывает на файл в
    /// `deploy/licenses/` с тем же SHA-256, и путь к нему в настройках для cargo-about —
    /// абсолютный (иначе cargo-about искал бы файл в каталоге крейта).
    #[test]
    fn about_config_clarifies_from_deploy_licenses_offline() {
        let root = repo();
        let text = fs::read_to_string(root.join("about.toml")).unwrap();
        let about = resolve_about_config(&text, &root).unwrap();
        let cfg: toml::Table = about.text.parse().unwrap();
        let mut seen = Vec::new();
        for (krate, v) in &cfg {
            let Some(c) = v.get("clarify") else { continue };
            assert!(c.get("git").is_none(), "{krate}: clarify.git");
            for f in c["files"].as_array().unwrap() {
                let p = Path::new(f["path"].as_str().unwrap());
                assert!(p.is_absolute(), "{krate}: {p:?}");
                assert!(
                    p.parent().unwrap().ends_with("deploy/licenses"),
                    "{krate}: {p:?}"
                );
                assert_eq!(
                    sha256_file(p).unwrap(),
                    f["checksum"].as_str().unwrap(),
                    "{krate}"
                );
                seen.push(ClarifiedFile {
                    krate: krate.clone(),
                    path: p.to_path_buf(),
                });
            }
        }
        let names = |v: &[ClarifiedFile]| -> Vec<(String, String)> {
            let mut n: Vec<(String, String)> = v
                .iter()
                .map(|c| {
                    let file = c.path.file_name().unwrap().to_str().unwrap();
                    (c.krate.clone(), file.to_string())
                })
                .collect();
            n.sort();
            n
        };
        let want: Vec<(String, String)> = CLARIFIED_CRATES
            .iter()
            .map(|(n, _)| (n.to_string(), format!("{n}.LICENSE")))
            .collect();
        assert_eq!(names(&seen), want);
        // то же, что уйдёт в проверку сводки
        assert_eq!(names(&about.clarified), want);
        let pinned: Vec<&str> = CLARIFIED_CRATES.iter().map(|(n, _)| *n).collect();
        assert_eq!(about.crates, pinned);
        // остальные настройки переносятся без изменений
        let orig: toml::Table = text.parse().unwrap();
        for key in [
            "accepted",
            "targets",
            "workarounds",
            "ignore-dev-dependencies",
            "ignore-build-dependencies",
        ] {
            assert_eq!(cfg[key], orig[key], "{key}");
        }
    }

    #[test]
    fn about_config_rejects_git_and_wrong_checksum() {
        let w = work("about-config");
        let lic = w.join("deploy/licenses/x.LICENSE");
        fs::create_dir_all(lic.parent().unwrap()).unwrap();
        fs::write(&lic, b"MIT text\n").unwrap();
        let sum = sha256_file(&lic).unwrap();
        let cfg =
            |body: &str| format!("accepted = [\"MIT\"]\n[x.clarify]\nlicense = \"MIT\"\n{body}");
        let files = |path: &str, sum: &str, extra: &str| {
            cfg(&format!(
                "[[x.clarify.files]]\npath = \"{path}\"\nchecksum = \"{sum}\"\n{extra}"
            ))
        };
        let path_of = |a: &AboutConfig| {
            let t: toml::Table = a.text.parse().unwrap();
            t["x"]["clarify"]["files"][0]["path"]
                .as_str()
                .unwrap()
                .to_string()
        };
        // файл из deploy/licenses/ — абсолютный путь, файл уходит в проверку сводки
        let ok = resolve_about_config(&files("deploy/licenses/x.LICENSE", &sum, ""), &w).unwrap();
        assert_eq!(
            Path::new(&path_of(&ok)),
            w.join("deploy/licenses/x.LICENSE")
        );
        assert_eq!(
            ok.clarified,
            [ClarifiedFile {
                krate: "x".into(),
                path: w.join("deploy/licenses/x.LICENSE")
            }]
        );
        assert_eq!(ok.crates, ["x"]);
        // M2: путь не из deploy/licenses/ — путь от крейта, как его понимает cargo-about; не
        // меняется, даже если такой файл есть от корня репозитория (LICENSE есть и там, и там)
        for rel in ["LICENSE-MIT", "LICENSE", "deploy/other/x.LICENSE"] {
            let at_root = w.join(rel);
            fs::create_dir_all(at_root.parent().unwrap()).unwrap();
            fs::write(&at_root, b"MIT text\n").unwrap();
            let krate = resolve_about_config(&files(rel, &sum, ""), &w).unwrap();
            assert_eq!(path_of(&krate), rel);
            assert!(krate.clarified.is_empty(), "{rel}");
        }
        // файла из deploy/licenses/ нет — ошибка с именем, а не путь от крейта
        let e =
            resolve_about_config(&files("deploy/licenses/nope.LICENSE", &sum, ""), &w).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("нет файла deploy/licenses/nope.LICENSE") && e.contains("x:"),
            "{e}"
        );
        // текст изменён — ошибка с именем файла и обоими хэшами
        let bad = "0".repeat(64);
        let e =
            resolve_about_config(&files("deploy/licenses/x.LICENSE", &bad, ""), &w).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("deploy/licenses/x.LICENSE") && e.contains(&sum) && e.contains(&bad),
            "{e}"
        );
        // хэш части файла (`start`/`end`) сверяет cargo-about
        let part = files("deploy/licenses/x.LICENSE", &bad, "start = \"MIT\"\n");
        assert!(Path::new(&path_of(&resolve_about_config(&part, &w).unwrap())).is_absolute());
        // clarify.git — сеть при упаковке
        let git = cfg(&format!(
            "[[x.clarify.git]]\npath = \"LICENSE\"\nchecksum = \"{sum}\"\n"
        ));
        let e = format!("{:#}", resolve_about_config(&git, &w).unwrap_err());
        assert!(e.contains("clarify.git") && e.contains("x:"), "{e}");
    }

    /// I2 (ревью 15c): у `clarify` нет поля версии, поэтому версии уточнённых крейтов
    /// закреплены в [`CLARIFIED_CRATES`] и сверяются с `Cargo.lock`.
    #[test]
    fn clarified_crate_versions_are_pinned() {
        let root = repo();
        let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let about = fs::read_to_string(root.join("about.toml")).unwrap();
        let about = resolve_about_config(&about, &root).unwrap();
        check_clarified_versions(&about.crates, &CLARIFIED_CRATES, &lock).unwrap();
        // версии названы и в комментарии about.toml — рядом с контрольными суммами
        let text = fs::read_to_string(root.join("about.toml")).unwrap();
        for (name, version) in CLARIFIED_CRATES {
            assert!(
                text.contains(&format!("{name} {version}")),
                "{name} {version}"
            );
        }

        let pkg = |n: &str, v: &str| format!("[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n\n");
        let pinned = [("a", "1.0.0"), ("b", "2.0.0")];
        let crates = ["a".to_string(), "b".to_string()];
        let ok = pkg("a", "1.0.0") + &pkg("b", "2.0.0") + &pkg("c", "9.9.9");
        check_clarified_versions(&crates, &pinned, &ok).unwrap();
        let err = |crates: &[String], lock: &str| {
            format!(
                "{:#}",
                check_clarified_versions(crates, &pinned, lock).unwrap_err()
            )
        };
        // крейт обновлён
        let e = err(&crates, &(pkg("a", "1.0.1") + &pkg("b", "2.0.0")));
        assert!(
            e.contains("a — версии [1.0.1]")
                && e.contains("1.0.0")
                && e.contains("обновили крейт — сверьте LICENSE и SHA-256"),
            "{e}"
        );
        // две версии в графе: текст уточнения приложился бы к обеим
        let e = err(
            &crates,
            &(pkg("a", "1.0.0") + &pkg("a", "1.1.0") + &pkg("b", "2.0.0")),
        );
        assert!(e.contains("[1.0.0, 1.1.0]"), "{e}");
        // крейта нет в графе
        let e = err(&crates, &pkg("a", "1.0.0"));
        assert!(e.contains("b — версии []"), "{e}");
        // новое уточнение без закреплённой версии
        let e = err(&["a".to_string(), "z".to_string()], &ok);
        assert!(
            e.contains("у z есть clarify") && e.contains("CLARIFIED_CRATES"),
            "{e}"
        );
    }

    /// M1 (ревью 15c): итог проверяется по самой сводке — в ней есть строки «Copyright» из
    /// файлов уточнений крейтов этой сводки; от формулировок cargo-about проверка не зависит.
    #[test]
    fn clarified_notices_checked_in_summary() {
        let w = work("clarified-notices");
        let lic = |name: &str, text: &str| {
            let p = w.join(name);
            fs::write(&p, text).unwrap();
            p
        };
        let a = ClarifiedFile {
            krate: "ts-a".into(),
            path: lic(
                "a.LICENSE",
                "MIT License\n\nCopyright (c) 2017 A & B <a@b>\n\ntext\n",
            ),
        };
        let b = ClarifiedFile {
            krate: "ts-b".into(),
            path: lic(
                "b.LICENSE",
                "Copyright (c) 2017 First\n  Copyright (c) 2019 Second\n",
            ),
        };
        let both = [a.clone(), b.clone()];
        let page = |crates: &[&str], body: &str| {
            let used: String = crates
                .iter()
                .map(|c| format!("<li>{c} 1.0.0</li>\n"))
                .collect();
            format!("<ul>{used}</ul>\n<pre>{body}</pre>")
        };
        // текст в сводке экранирован, как у шаблонизатора
        let a_html = "Copyright (c) 2017 A &amp; B &lt;a@b&gt;";
        let b_html = "Copyright (c) 2017 First\nCopyright (c) 2019 Second";
        let full = page(&["ts-a", "ts-b", "other"], &format!("{a_html}\n{b_html}"));
        check_clarified_notices(&full, &both, "сводка").unwrap();
        // крейта нет в сводке — его строк не ждём (имя-префикс другого крейта не считается)
        check_clarified_notices(&page(&["ts-a", "ts-b-extra"], a_html), &both, "сводка").unwrap();
        // уточнение не сработало: в сводке шаблон без авторских прав
        let template = "Copyright (c) &lt;year&gt; &lt;copyright holders&gt;";
        let e = check_clarified_notices(&page(&["ts-a"], template), &both, "сводка").unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("сводка")
                && e.contains("ts-a")
                && e.contains("Copyright (c) 2017 A & B <a@b>"),
            "{e}"
        );
        // не хватает одной из строк файла
        let e = check_clarified_notices(
            &page(&["ts-b"], "Copyright (c) 2017 First"),
            &both,
            "сводка",
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("2019 Second"), "{e:#}");
        // в файле нет строки «Copyright» — проверять нечем
        let none = ClarifiedFile {
            krate: "ts-a".into(),
            path: lic("none.LICENSE", "Permission is hereby granted\n"),
        };
        let e = check_clarified_notices(&full, &[none], "сводка").unwrap_err();
        assert!(format!("{e:#}").contains("нет строки «Copyright»"), "{e:#}");
        assert_eq!(
            html_escape("a&b<c>\"d'e`f=g"),
            "a&amp;b&lt;c&gt;&quot;d&#x27;e&#x60;f&#x3D;g"
        );

        // настоящие файлы и шаблон: в каждом тексте есть строка «Copyright», а шаблон пишет
        // крейт строкой `<li>имя версия</li>`, по которой проверка находит крейт в сводке
        let root = repo();
        let about = fs::read_to_string(root.join("about.toml")).unwrap();
        let about = resolve_about_config(&about, &root).unwrap();
        assert_eq!(about.clarified.len(), CLARIFIED_CRATES.len());
        let real = page(
            &CLARIFIED_CRATES.map(|(n, _)| n),
            "Copyright (c) 2017 Max Brunsfeld\nCopyright (c) 2017 Ayman Nadeem",
        );
        check_clarified_notices(&real, &about.clarified, "сводка").unwrap();
        assert!(
            check_clarified_notices(
                &page(&["tree-sitter-java"], template),
                &about.clarified,
                "сводка"
            )
            .is_err()
        );
        let hbs = fs::read_to_string(root.join("about.hbs")).unwrap();
        assert!(
            hbs.contains("<li>{{crate.name}} {{crate.version}}</li>")
                && hbs.contains("<pre>{{text}}</pre>"),
            "about.hbs: изменился вид строки крейта или текста — поправьте check_clarified_notices"
        );
    }

    /// M3 (ревью 15c): cargo-about закреплённой версии; подсказка установки её называет; та же
    /// версия ставится в CI.
    #[test]
    fn cargo_about_version_is_pinned() {
        check_cargo_about_version("cargo-about 0.9.2\n").unwrap();
        for bad in [
            "cargo-about 0.9.3",
            "cargo-about 0.10.0\n",
            "cargo-about 0.9.20",
            "",
        ] {
            let e = format!("{:#}", check_cargo_about_version(bad).unwrap_err());
            assert!(
                e.contains("cargo install cargo-about@0.9.2 --locked --features cli"),
                "{bad:?}: {e}"
            );
        }
        let ci = fs::read_to_string(repo().join(".github/workflows/package.yml")).unwrap();
        assert!(
            ci.contains(&format!("tool: cargo-about@{CARGO_ABOUT_VERSION}")),
            "package.yml ставит другую версию cargo-about"
        );
    }

    /// Предупреждение cargo-about 0.9.2 о несработавшем `clarify` (он завершается с кодом 0) —
    /// ошибка упаковки; прочие предупреждения — нет.
    #[test]
    fn clarify_failures_are_detected_in_cargo_about_output() {
        let warn = "2026-11-10T19:15:58.031918Z [WARN] failed to validate all files specified in \
                    clarification for crate tree-sitter-java 0.23.5: unable to retrieve 'LICENSE' \
                    for crate 'tree-sitter-java 0.23.5' from remote git host: failed to fetch \
                    contents of 'LICENSE' from repo \
                    'https://github.com/tree-sitter/tree-sitter-java': failed to send request: io: \
                    Connection refused";
        let other = "warning: config found for a crate not present in the graph";
        let out = format!("{other}\n{warn}\n");
        assert_eq!(clarify_failures(&out), [warn]);
        assert!(clarify_failures(other).is_empty());
    }

    /// M7.4 §7.6 п. 8: сводка лицензий — по целям упаковки (`cargo about generate --target`):
    /// комплект сервера — цели `zam-server`, своего `zam` и `zam` другой платформы
    /// (`--cli-other`, раздача `GET /downloads/zam/…`), архив клиента — только цель его `zam`
    /// (Linux — musl, как сборка в CI).
    #[test]
    fn cargo_about_uses_package_target() {
        let (server, cli) = license_targets("windows-x64");
        assert_eq!(
            server,
            ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-musl"]
        );
        assert_eq!(cli, ["x86_64-pc-windows-msvc"]);
        let (server, cli) = license_targets("linux-x64");
        assert_eq!(
            server,
            [
                "x86_64-unknown-linux-gnu",
                "x86_64-unknown-linux-musl",
                "x86_64-pc-windows-msvc"
            ]
        );
        assert_eq!(cli, ["x86_64-unknown-linux-musl"]);
        let args = |c: &Command| -> Vec<String> {
            c.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let c = cargo_about_cmd(
            Path::new("."),
            Path::new("about.toml"),
            Some(Path::new(CLI_MANIFEST)),
            &cli,
            Path::new("out.html"),
        );
        let a = args(&c);
        let at = |i: usize| a.get(i).map(String::as_str);
        let t = a.iter().position(|x| x == "--target").expect("--target");
        assert_eq!(at(t + 1), Some("x86_64-unknown-linux-musl"), "{a:?}");
        assert_eq!(a.iter().filter(|x| *x == "--target").count(), 1, "{a:?}");
        let m = a
            .iter()
            .position(|x| x == "--manifest-path")
            .expect("манифест");
        assert_eq!(at(m + 1), Some(CLI_MANIFEST), "{a:?}");
        // комплект сервера — обе цели, каждая своим флагом
        let a = args(&cargo_about_cmd(
            Path::new("."),
            Path::new("about.toml"),
            None,
            &server,
            Path::new("out.html"),
        ));
        let targets: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "--target")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(targets, server, "{a:?}");
        assert!(!a.iter().any(|x| x == "--manifest-path"), "{a:?}");
    }

    /// Пакет выпускаемого клиента `zam`.
    const CLI_PACKAGE: &str = "zam-cli";

    /// Команды `cargo build --release` текста (workflow CI, инструкция): пакеты `-p` каждой,
    /// признак «весь workspace» (`--workspace` или команда без `-p`) и сама команда. Перенос
    /// строки `\` склеивается.
    fn release_builds(text: &str) -> Vec<(Vec<String>, bool, String)> {
        let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
        let mut out = Vec::new();
        for line in joined.lines() {
            for cmd in line.split("cargo build").skip(1) {
                let cmd = cmd.split(['&', ';', '|', '#', '`']).next().unwrap();
                let toks: Vec<&str> = cmd.split_whitespace().collect();
                if !toks.iter().any(|t| matches!(*t, "--release" | "-r")) {
                    continue;
                }
                let mut packages = Vec::new();
                for (n, t) in toks.iter().enumerate() {
                    if matches!(*t, "-p" | "--package") {
                        packages.extend(toks.get(n + 1).map(|p| p.to_string()));
                    } else if let Some(p) = t.strip_prefix("--package=").or(t.strip_prefix("-p=")) {
                        packages.push(p.to_string());
                    }
                }
                let workspace = packages.is_empty()
                    || toks.iter().any(|t| matches!(*t, "--workspace" | "--all"));
                out.push((
                    packages,
                    workspace,
                    format!("cargo build {}", toks.join(" ")),
                ));
            }
        }
        out
    }

    /// Команды `cargo build --release`, собирающие `zam-cli` в одной команде с другим пакетом
    /// (или весь workspace).
    fn joint_cli_builds(text: &str) -> Vec<String> {
        release_builds(text)
            .into_iter()
            .filter(|(p, ws, _)| *ws || (p.iter().any(|p| p == CLI_PACKAGE) && p.len() > 1))
            .map(|(_, _, cmd)| cmd)
            .collect()
    }

    /// I1 (ревью 15c): выпускаемый `zam` собирается отдельной командой `cargo build -p zam-cli`.
    /// В одной команде с `zam-server` cargo объединяет фичи общих крейтов, и в `zam` попадают
    /// зависимости, которых нет в сводке лицензий архива клиента (она строится по манифесту
    /// `zam-cli`, [`CLI_MANIFEST`]). Проверяются все workflow CI и инструкции по сборке.
    #[test]
    fn release_cli_is_built_separately() {
        let cmds = |text: &str| joint_cli_builds(text);
        assert_eq!(
            cmds("  run: cargo build --release -p zam-server -p zam-cli\n"),
            ["cargo build --release -p zam-server -p zam-cli"]
        );
        assert_eq!(
            cmds("cargo build -p zam-cli \\\n  --release --package=zam-server # вместе\n").len(),
            1
        );
        assert_eq!(cmds("cargo build --release\n").len(), 1);
        assert_eq!(cmds("cargo build --workspace --release\n").len(), 1);
        assert_eq!(
            cmds("cargo build -r -p zam-cli -p zam-core && echo ok\n").len(),
            1
        );
        let ok = "cargo build --release -p zam-server\n\
                  cargo build --release -p zam-cli --target x86_64-unknown-linux-musl\n\
                  cargo build -p zam-server -p zam-cli\n\
                  cargo build --release -p zam-index --example index_bench\n";
        assert!(cmds(ok).is_empty(), "{:?}", cmds(ok));

        let root = repo();
        let mut files = vec![
            root.join("README.md"),
            root.join("docs/development.md"),
            root.join("deploy/README-install.md"),
        ];
        let wf = root.join(".github/workflows");
        for e in fs::read_dir(&wf).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "yml" || x == "yaml") {
                files.push(p);
            }
        }
        assert!(files.len() >= 5, "{files:?}");
        for f in &files {
            let bad = joint_cli_builds(&fs::read_to_string(f).unwrap());
            assert!(
                bad.is_empty(),
                "{}: zam-cli собирается вместе с другим пакетом — в zam попадут зависимости вне \
                 сводки лицензий архива клиента; соберите отдельной командой \
                 `cargo build --release -p zam-cli`: {bad:?}",
                f.display()
            );
        }
        // проверка не пустая: package.yml собирает клиент отдельно — для архива Windows, для
        // архива Linux (musl) и для раздачи сервером другой платформы
        let pkg = fs::read_to_string(wf.join("package.yml")).unwrap();
        let alone: Vec<String> = release_builds(&pkg)
            .into_iter()
            .filter(|(p, ws, _)| !ws && p == &[CLI_PACKAGE.to_string()])
            .map(|(_, _, c)| c)
            .collect();
        assert!(alone.len() >= 3, "{alone:?}");
        assert!(
            alone
                .iter()
                .any(|c| c.contains("x86_64-unknown-linux-musl")),
            "{alone:?}"
        );
        assert!(alone.iter().any(|c| !c.contains("--target")), "{alone:?}");
    }

    #[test]
    fn web_package_id_reads_name_and_version() {
        assert_eq!(
            package_id_from_json(r#"{"name":"zam-web","version":"0.1.0"}"#).unwrap(),
            "zam-web@0.1.0"
        );
        assert!(package_id_from_json(r#"{"name":"x"}"#).is_err());
    }

    #[test]
    fn web_notices_copied_or_missing_is_error() {
        let w = work("web-notices");
        let (dist, out) = (w.join("dist"), w.join("out"));
        fs::create_dir_all(&out).unwrap();
        let e = copy_web_notices(&dist, &out).unwrap_err();
        assert!(format!("{e:#}").contains("npm run build"), "{e:#}");
        touch(&dist.join(WEB_NOTICES));
        copy_web_notices(&dist, &out).unwrap();
        assert!(out.join(WEB_NOTICES_OUT).is_file());
    }

    #[test]
    fn forbidden_imports_detects_dynamic_crt() {
        let ok = "Image has the following dependencies:\n\n    KERNEL32.dll\n    bcrypt.dll\n\n  Summary\n";
        assert!(forbidden_imports(ok).is_empty());
        let bad = concat!(
            "    KERNEL32.dll\n",
            "    VCRUNTIME140.dll\n",
            "    api-ms-win-crt-runtime-l1-1-0.dll\n",
            "    MSVCP140.dll\n",
        );
        assert_eq!(forbidden_imports(bad).len(), 3);
    }

    #[test]
    fn missing_app_local_lists_absent_msvc_runtime() {
        // фрагмент dumpbin /dependents onnxruntime_providers_cuda.dll (ORT 1.31 gpu_cuda13)
        let out = concat!(
            "Dump of file onnxruntime_providers_cuda.dll\n\n",
            "  Image has the following dependencies:\n\n",
            "    cublasLt64_13.dll\n",
            "    KERNEL32.dll\n",
            "    MSVCP140.dll\n",
            "    MSVCP140_ATOMIC_WAIT.dll\n",
            "    VCRUNTIME140.dll\n",
            "    VCRUNTIME140_1.dll\n",
            "    api-ms-win-crt-runtime-l1-1-0.dll\n",
        );
        let names =
            |f: Flavor| -> Vec<String> { crt_files(f).iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            missing_app_local(out, &names(Flavor::Cpu)),
            ["msvcp140_atomic_wait.dll"]
        );
        assert!(missing_app_local(out, &names(Flavor::Gpu)).is_empty());
    }

    #[test]
    fn dumpbin_picks_highest_version() {
        let w = work("dumpbin");
        for v in ["14.9.1", "14.44.35207"] {
            touch(&w.join(format!("VC/Tools/MSVC/{v}/bin/Hostx64/x64/dumpbin.exe")));
        }
        assert!(
            dumpbin_in(&w)
                .unwrap()
                .to_string_lossy()
                .contains("14.44.35207")
        );
    }

    #[test]
    fn version_validation() {
        assert!(validate_version("0.0.0-dev").is_ok());
        assert!(validate_version("1.2.3").is_ok());
        assert!(validate_version("").is_err());
        assert!(validate_version("../1").is_err());
        assert!(validate_version("v1.2.3").is_err());
    }

    #[test]
    fn crt_dir_picks_highest_complete_version() {
        let w = work("vc");
        for v in ["14.9.1", "14.44.35208", "14.8.9"] {
            for n in crt_files(Flavor::Cpu) {
                touch(&w.join(format!("VC/Redist/MSVC/{v}/x64/Microsoft.VC143.CRT/{n}")));
            }
        }
        // msvcp140_atomic_wait.dll есть только в 14.9.1
        touch(&w.join("VC/Redist/MSVC/14.9.1/x64/Microsoft.VC143.CRT/msvcp140_atomic_wait.dll"));
        let p = crt_dir_in(&w, crt_files(Flavor::Cpu)).unwrap();
        assert!(p.to_string_lossy().contains("14.44.35208"), "{p:?}");
        let p = crt_dir_in(&w, crt_files(Flavor::Gpu)).unwrap();
        assert!(p.to_string_lossy().contains("14.9.1"), "{p:?}");
        let e = crt_dir_in(&w, &["concrt140.dll"]).unwrap_err();
        assert!(format!("{e:#}").contains("concrt140.dll"), "{e:#}");
    }
}
