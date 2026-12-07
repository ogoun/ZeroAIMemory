//! Файлы комплекта при обновлении сервера (M8.9 §5.3 шаги 3, 5, 8): распаковка архива в `stage`,
//! замена файлов каталога установки с описью отката и возврат по описи.
//!
//! - **Распаковка** ([`stage`]) — zip (Windows) и tar.gz (Linux) целиком в пустой каталог
//!   `<работа>/<V>/stage` без каталога верхнего уровня `zam-server-<V>-<платформа>-<сборка>/`.
//!   Архив уже сверен с `SHA256SUMS` выпуска, но путь каждой записи всё равно проверяется:
//!   `..`, абсолютные пути, префиксы дисков (`C:`), `:` (потоки NTFS), управляющие символы, запись
//!   вне верхнего каталога и ссылки (символические, жёсткие, устройства) — отказ
//!   ([`InstallError::Unsafe`]) до замены чего-либо в каталоге установки. Права Unix — как у
//!   `zam-fetch`: исполняемый в архиве (любой бит `x`) — `0o755`, иначе `0o644`.
//! - **Замена** ([`overlay`]) — поверх каталога установки, как распаковка вручную (§8 «Обновление
//!   файлов поверх»): файлы не из комплекта (`config.toml`, `data/`, модели, библиотеки CUDA) не
//!   трогаются. Сначала каждый заменяемый файл копируется в `rollback_dir` под тем же
//!   относительным путём (SHA-256 и размер — за тот же проход), затем пишется опись
//!   [`MANIFEST_FILE`] (`{replaced, added, format, sums}`), и только потом файлы кладутся на
//!   место: копия во временный `.<имя>.zam-new-<n>` рядом с целью, `sync_all`, `rename` поверх.
//!   Описи нет — каталог установки не тронут; есть — замена могла начаться; не прочитана или не
//!   разобрана — тоже могла, файлы установки могут быть смешаны ([`read_manifest`]).
//!   Перед каждым файлом — проверка сигнала остановки помощника (прервано —
//!   [`InstallError::Interrupted`], возврат по описи).
//! - **Долговечность (M8.10 §9.2.1).** Копия прежнего файла — `sync_all`; созданные подкаталоги
//!   копии и сам каталог копий — `fsync` до описи; после `rename` описи — `fsync` каталога копий;
//!   после замены и возврата — `fsync` затронутых каталогов установки (`zam_core::fsx::sync_dir`;
//!   Windows — только `sync_all`, NTFS журналирует метаданные сама). `zam-server(.exe)` кладётся
//!   **последним**, а возвращается **первым**: пока замена не кончилась, на месте прежний exe —
//!   тот, что писал запись о намерении и умеет доводку (`super::apply::pending`).
//! - **Опись v2** ([`RollbackManifest::format`] = [`MANIFEST_FORMAT`], [`RollbackManifest::sums`]
//!   — размер и SHA-256 каждой копии): старый читатель разбирает файл как раньше (полей
//!   `deny_unknown_fields` нет), опись v1 (без `sums`) возвращается без сверки.
//! - **Windows, занятый файл** (запущенный exe, открытая библиотека): `rename` поверх него
//!   запрещён, а переименовать его можно — он уходит в `<имя>.old-<n>`, новый ложится на место
//!   **[решение исполнителя M8.9]**. Остатки `*.old-<n>` удаляет [`sweep_old`] при следующей
//!   замене и в конце задачи.
//! - **Возврат** ([`restore`]) — опись v2: сначала сверка размера и SHA-256 **всех** копий; не
//!   сошлось — ни один файл не тронут, [`InstallError::Corrupt`]. Затем заменённые возвращаются
//!   из копий тем же способом (временный файл и `rename`; exe — первым), добавленные удаляются;
//!   сбой одного файла не останавливает остальные, ошибка перечисляет все.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Опись отката в каталоге копии прежних файлов.
pub const MANIFEST_FILE: &str = "rollback.json";
/// Формат описи с суммами копий (M8.10 §9.2.1, **[решение исполнителя M8.10]**); опись без поля
/// `format` (0.0.33–0.0.34) — v1.
pub const MANIFEST_FORMAT: u32 = 2;

/// Ошибка распаковки, замены или возврата файлов; текст — для журнала и `status.json`.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// Архив не читается или не того формата.
    #[error("архив комплекта не прочитан: {0}")]
    Archive(String),
    /// Запись архива ведёт наружу, ссылка или нет каталога верхнего уровня.
    #[error("архив комплекта отклонён: {0}")]
    Unsafe(String),
    /// Ввод-вывод с действием и путём.
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    /// Замена прервана между файлами (сигнал остановки помощника): часть файлов могла быть
    /// заменена — опись отката уже записана.
    #[error("замена файлов прервана")]
    Interrupted,
    /// Копия прежнего файла (путь в каталоге копий) не сходится с описью v2 по размеру или
    /// SHA-256 (M8.10 §9.2.1): возврат не начат, ни один файл им не тронут. Каковы файлы установки,
    /// текст не говорит (проверка 2, F3): после прерванной замены и в доводке они могут быть уже
    /// смешаны; о базах говорит вызывающий (откат и доводка сверяют копии до отката баз).
    #[error(
        "копия {} повреждена: возврат файлов не начат, файлы установки им не тронуты — сервер не \
         запускать",
        .0.display()
    )]
    Corrupt(PathBuf),
}

fn io_err(context: impl Into<String>) -> impl FnOnce(io::Error) -> InstallError {
    let context = context.into();
    move |source| InstallError::Io { context, source }
}

/// Размер и SHA-256 (hex) копии прежнего файла (опись v2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSum {
    pub size: u64,
    pub sha256: String,
}

/// Опись отката (`rollback.json`): пути относительно каталога установки. `replaced` — файлы,
/// которые были и заменены (их копии — в [`RollbackManifest::dir`] под тем же путём), `added` —
/// файлы комплекта, которых не было (при возврате удаляются). v2 ([`MANIFEST_FORMAT`]) — ещё
/// `format` и `sums` (размер и SHA-256 каждой копии `replaced`); у v1 их нет (0 и пусто).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackManifest {
    pub replaced: Vec<PathBuf>,
    pub added: Vec<PathBuf>,
    /// Формат описи: v1 — поля нет (0), v2 — [`MANIFEST_FORMAT`].
    #[serde(default)]
    pub format: u32,
    /// Суммы копий по пути (v2).
    #[serde(default)]
    pub sums: BTreeMap<PathBuf, FileSum>,
    /// Каталог копий (в файл не пишется: это каталог самой описи).
    #[serde(skip)]
    pub dir: PathBuf,
}

/// Опись каталога копий `dir` (раунд 1 рецензии T5, Minor 1): файла нет — `Ok(None)` (опись
/// пишется до первой замены: замена не начиналась); файл есть, но не прочитан, не разобран или
/// путь в нём ведёт наружу — `Err(причина)`: замена могла начаться, файлы установки могут быть
/// смешаны (порча носителя — та же, от которой защищают суммы копий).
pub fn read_manifest(dir: &Path) -> Result<Option<RollbackManifest>, String> {
    let bytes = match fs::read(dir.join(MANIFEST_FILE)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("не прочитана: {e}")),
    };
    let mut m: RollbackManifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("не разобрана: {e}"))?;
    // опись пишет только помощник, но путь из неё всё равно не должен вести наружу
    let safe = |p: &PathBuf| {
        p.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    };
    if !m
        .replaced
        .iter()
        .chain(&m.added)
        .chain(m.sums.keys())
        .all(safe)
    {
        return Err("не разобрана: путь в ней ведёт за каталог установки".into());
    }
    m.dir = dir.to_path_buf();
    Ok(Some(m))
}

/// `zam-server(.exe)` в корне каталога установки — кладётся последним, возвращается первым.
fn is_server_exe(rel: &Path) -> bool {
    rel == Path::new(super::apply::exe_name())
}

/// Порядок замены: файлы как есть, `zam-server(.exe)` — последним (M8.10 §9.2.1).
fn exe_last(files: &[PathBuf]) -> Vec<&PathBuf> {
    let (exe, rest): (Vec<_>, Vec<_>) = files.iter().partition(|r| is_server_exe(r));
    rest.into_iter().chain(exe).collect()
}

/// Порядок возврата: `zam-server(.exe)` — первым, прочие как есть (M8.10 §9.2.1).
fn exe_first(files: &[PathBuf]) -> Vec<&PathBuf> {
    let (exe, rest): (Vec<_>, Vec<_>) = files.iter().partition(|r| is_server_exe(r));
    exe.into_iter().chain(rest).collect()
}

/// SHA-256 (hex) и размер файла `path` одним проходом.
fn file_sum(path: &Path) -> io::Result<FileSum> {
    let (sha256, size) = crate::backup::manifest::sha256_file(path)?;
    Ok(FileSum { size, sha256 })
}

/// Копия `from` в новый файл `to` с SHA-256 и размером за тот же проход (M8.10 §9.2.1); права —
/// как у `from` (как `fs::copy`: Unix — режим, исполняемый exe остаётся исполняемым); `sync_all`.
fn copy_hashed(from: &Path, to: &Path) -> Result<FileSum, InstallError> {
    let ctx = || format!("копия прежнего {} в {}", from.display(), to.display());
    let res = (|| {
        let mut src = File::open(from)?;
        let mut dst = File::create(to)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut size = 0u64;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            dst.write_all(&buf[..n])?;
            size += n as u64;
        }
        dst.set_permissions(src.metadata()?.permissions())?;
        dst.sync_all()?;
        Ok(FileSum {
            size,
            sha256: crate::backup::manifest::hex(&h.finalize()),
        })
    })();
    res.map_err(|source| InstallError::Io {
        context: ctx(),
        source,
    })
}

/// `fsync` каталогов `dirs` (Windows — ничего, `zam_core::fsx::sync_dir`); сбой — ошибка с путём.
fn sync_dirs<'a>(dirs: impl IntoIterator<Item = &'a Path>) -> Result<(), InstallError> {
    for d in dirs {
        zam_core::fsx::sync_dir(d).map_err(io_err(format!("fsync каталога {}", d.display())))?;
    }
    Ok(())
}

/// Формат архива по имени файла.
#[derive(Clone, Copy)]
enum Format {
    Zip,
    TarGz,
}

fn format_of(archive: &Path) -> Result<Format, InstallError> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.ends_with(".zip") {
        Ok(Format::Zip)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Ok(Format::TarGz)
    } else {
        Err(InstallError::Archive(format!(
            "неизвестный формат архива: {name}"
        )))
    }
}

/// Путь записи архива `name` относительно каталога верхнего уровня `top`: `None` — сам `top`;
/// путь наружу, абсолютный, с диском или потоком NTFS, управляющие символы, запись вне `top` —
/// [`InstallError::Unsafe`]. `\` — тоже разделитель (zip из Windows), `.` пропускается.
fn entry_path(name: &str, top: &str) -> Result<Option<PathBuf>, InstallError> {
    let unsafe_path = |why: &str| InstallError::Unsafe(format!("запись «{name}»: {why}"));
    let norm = name.replace('\\', "/");
    if norm.starts_with('/') {
        return Err(unsafe_path("абсолютный путь"));
    }
    let mut parts = norm.split('/').filter(|p| !p.is_empty() && *p != ".");
    for p in norm.split('/') {
        if p == ".." {
            return Err(unsafe_path("путь выходит наружу (..)"));
        }
        if p.contains(':') {
            return Err(unsafe_path("диск или поток NTFS (:) в пути"));
        }
        if p.chars().any(char::is_control) {
            return Err(unsafe_path("управляющий символ в пути"));
        }
    }
    match parts.next() {
        Some(first) if first == top => {}
        _ => {
            return Err(InstallError::Unsafe(format!(
                "запись «{name}» вне каталога верхнего уровня {top}/"
            )));
        }
    }
    let rest: PathBuf = parts.collect();
    Ok((!rest.as_os_str().is_empty()).then_some(rest))
}

/// Права распакованного файла на Unix: исполняемый в архиве (любой бит `x`) — `0o755`, иначе
/// `0o644` (как `zam-fetch`); на Windows права не применяются.
fn set_mode(path: &Path, mode: Option<u32>) -> Result<(), InstallError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let m = if mode.is_some_and(|m| m & 0o111 != 0) {
            0o755
        } else {
            0o644
        };
        fs::set_permissions(path, fs::Permissions::from_mode(m))
            .map_err(io_err(format!("права {}", path.display())))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Пишет поток `r` в файл `dest/rel` (каталоги создаются; `dest` создан этой распаковкой —
/// ссылок в нём нет).
fn write_entry(
    dest: &Path,
    rel: &Path,
    r: &mut impl Read,
    mode: Option<u32>,
) -> Result<(), InstallError> {
    let to = dest.join(rel);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(io_err(format!("каталог {}", parent.display())))?;
    }
    let mut f = File::create(&to).map_err(io_err(format!("запись {}", to.display())))?;
    io::copy(r, &mut f).map_err(|e| InstallError::Archive(format!("{}: {e}", rel.display())))?;
    drop(f);
    set_mode(&to, mode)
}

/// Распаковывает архив `archive` (`.zip` или `.tar.gz`) в новый пустой каталог `dest` без
/// каталога верхнего уровня `top`; итог — относительные пути файлов по порядку. `dest`, если
/// есть, удаляется (прежняя попытка). Записи-каталоги создаются, ссылки и устройства — отказ.
pub fn stage(archive: &Path, top: &str, dest: &Path) -> Result<Vec<PathBuf>, InstallError> {
    let format = format_of(archive)?;
    if fs::symlink_metadata(dest).is_ok() {
        fs::remove_dir_all(dest).map_err(io_err(format!("удаление {}", dest.display())))?;
    }
    fs::create_dir_all(dest).map_err(io_err(format!("создание {}", dest.display())))?;
    let open = || File::open(archive).map_err(io_err(format!("открытие {}", archive.display())));
    let mut files = BTreeSet::new();
    let mut seen_top = false;
    match format {
        Format::Zip => {
            let mut z = zip::ZipArchive::new(BufReader::new(open()?))
                .map_err(|e| InstallError::Archive(format!("не zip-архив: {e}")))?;
            for i in 0..z.len() {
                let mut f = z
                    .by_index(i)
                    .map_err(|e| InstallError::Archive(format!("запись {i}: {e}")))?;
                let name = f
                    .name()
                    .map_err(|e| InstallError::Unsafe(format!("имя записи {i}: {e}")))?
                    .into_owned();
                let rel = entry_path(&name, top)?;
                seen_top = true;
                if f.is_symlink() {
                    return Err(InstallError::Unsafe(format!(
                        "запись «{name}» — ссылка; в комплекте их нет"
                    )));
                }
                let Some(rel) = rel else { continue };
                if f.is_dir() {
                    let d = dest.join(&rel);
                    fs::create_dir_all(&d).map_err(io_err(format!("каталог {}", d.display())))?;
                    continue;
                }
                let mode = f.unix_mode();
                write_entry(dest, &rel, &mut f, mode)?;
                files.insert(rel);
            }
        }
        Format::TarGz => {
            let gz = flate2::read::GzDecoder::new(BufReader::new(open()?));
            let mut t = tar::Archive::new(gz);
            let entries = t
                .entries()
                .map_err(|e| InstallError::Archive(format!("не tar.gz: {e}")))?;
            for e in entries {
                let mut e = e.map_err(|e| InstallError::Archive(e.to_string()))?;
                let kind = e.header().entry_type();
                // расширенные заголовки pax и глобальные — не файлы
                if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
                    continue;
                }
                let raw = e.path_bytes();
                let name = std::str::from_utf8(&raw)
                    .map_err(|_| InstallError::Unsafe("имя записи не в UTF-8".into()))?
                    .to_string();
                let rel = entry_path(&name, top)?;
                seen_top = true;
                if !(kind.is_file() || kind.is_dir()) {
                    return Err(InstallError::Unsafe(format!(
                        "запись «{name}» — ссылка или устройство ({kind:?}); в комплекте их нет"
                    )));
                }
                let Some(rel) = rel else { continue };
                if kind.is_dir() {
                    let d = dest.join(&rel);
                    fs::create_dir_all(&d).map_err(io_err(format!("каталог {}", d.display())))?;
                    continue;
                }
                let mode = e.header().mode().ok();
                write_entry(dest, &rel, &mut e, mode)?;
                files.insert(rel);
            }
        }
    }
    if !seen_top || files.is_empty() {
        return Err(InstallError::Unsafe(format!(
            "в архиве нет файлов в каталоге верхнего уровня {top}/"
        )));
    }
    Ok(files.into_iter().collect())
}

/// Временный файл рядом с `to`: `.<имя>.zam-new-<случайное>`.
fn temp_beside(to: &Path) -> PathBuf {
    let name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    to.with_file_name(format!(".{name}.zam-new-{:08x}", rand::random::<u32>()))
}

/// Копирует `src` на место `to` через временный файл рядом (`sync_all`, `rename`); каталоги
/// создаются. Windows: `to` занят — он уходит в `<имя>.old-<n>`.
fn put_file(src: &Path, to: &Path) -> Result<(), InstallError> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(io_err(format!("каталог {}", parent.display())))?;
    }
    let tmp = temp_beside(to);
    let res = (|| {
        fs::copy(src, &tmp).map_err(io_err(format!(
            "копия {} в {}",
            src.display(),
            tmp.display()
        )))?;
        // Windows: `FlushFileBuffers` требует права записи
        fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .and_then(|f| f.sync_all())
            .map_err(io_err(format!("запись {}", tmp.display())))?;
        replace(&tmp, to)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// `rename(tmp, to)`; на Windows при отказе (файл занят) — `to` переименовывается в
/// `<имя>.old-<n>` и `rename` повторяется; повтор не удался — `to` возвращается на место.
fn replace(tmp: &Path, to: &Path) -> Result<(), InstallError> {
    let first = match fs::rename(tmp, to) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if !cfg!(windows) || !to.is_file() {
        return Err(InstallError::Io {
            context: format!("замена {}", to.display()),
            source: first,
        });
    }
    let old = old_name(to);
    fs::rename(to, &old).map_err(|e| InstallError::Io {
        context: format!(
            "замена {} (занят: {first}); переименование в {}",
            to.display(),
            old.display()
        ),
        source: e,
    })?;
    if let Err(e) = fs::rename(tmp, to) {
        let _ = fs::rename(&old, to);
        return Err(InstallError::Io {
            context: format!("замена {}", to.display()),
            source: e,
        });
    }
    Ok(())
}

/// Свободное имя `<имя>.old-<n>` рядом с `to`.
fn old_name(to: &Path) -> PathBuf {
    let name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (1..)
        .map(|n| to.with_file_name(format!("{name}.old-{n}")))
        .find(|p| fs::symlink_metadata(p).is_err())
        .unwrap_or_else(|| to.with_file_name(format!("{name}.old")))
}

/// Кладёт файлы `files` из `stage` в `install_dir`; прежние — копией в `rollback_dir` (прежнее
/// содержимое удаляется, сам каталог остаётся) с описью [`MANIFEST_FILE`], записанной до первой
/// замены. Каталог (или иное не-файл) на месте файла комплекта — отказ до копий и описи. Перед
/// каждым файлом — `interrupted()` (сигнал остановки помощника): `true` —
/// [`InstallError::Interrupted`], файл не трогается; возврат — по описи ([`restore`]).
pub fn overlay(
    stage: &Path,
    files: &[PathBuf],
    install_dir: &Path,
    rollback_dir: &Path,
    interrupted: &dyn Fn() -> bool,
) -> Result<RollbackManifest, InstallError> {
    // проверки — до каких-либо изменений
    let mut manifest = RollbackManifest {
        dir: rollback_dir.to_path_buf(),
        ..RollbackManifest::default()
    };
    for rel in files {
        let to = install_dir.join(rel);
        match fs::symlink_metadata(&to) {
            Ok(m) if m.is_dir() => {
                return Err(InstallError::Unsafe(format!(
                    "{} — каталог, а в комплекте это файл",
                    to.display()
                )));
            }
            Ok(_) => manifest.replaced.push(rel.clone()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => manifest.added.push(rel.clone()),
            Err(e) => {
                return Err(InstallError::Io {
                    context: format!("проверка {}", to.display()),
                    source: e,
                });
            }
        }
        if !stage.join(rel).is_file() {
            return Err(InstallError::Archive(format!(
                "нет {} в распакованном комплекте",
                rel.display()
            )));
        }
    }
    manifest.replaced.sort();
    manifest.added.sort();
    manifest.format = MANIFEST_FORMAT;
    empty_dir(rollback_dir, Existing::Keep).map_err(io_err(format!(
        "каталог копии прежних файлов {}",
        rollback_dir.display()
    )))?;
    // копии с суммами; созданные подкаталоги — с `fsync` записи в родителе, каталоги копий — до
    // описи (M8.10 §9.2.1)
    let mut copy_dirs: BTreeSet<PathBuf> = BTreeSet::from([rollback_dir.to_path_buf()]);
    for rel in &manifest.replaced {
        let (from, copy) = (install_dir.join(rel), rollback_dir.join(rel));
        if let Some(parent) = copy.parent() {
            zam_core::fsx::create_dir_all_synced(parent)
                .map_err(io_err(format!("каталог {}", parent.display())))?;
            copy_dirs.insert(parent.to_path_buf());
        }
        let sum = copy_hashed(&from, &copy)?;
        manifest.sums.insert(rel.clone(), sum);
    }
    sync_dirs(copy_dirs.iter().map(PathBuf::as_path))?;
    write_manifest(&manifest)?;
    sweep_old(install_dir, files);
    // exe — последним: до конца замены на месте прежний, умеющий доводку
    let mut touched: BTreeSet<PathBuf> = BTreeSet::new();
    for rel in exe_last(files) {
        if interrupted() {
            return Err(InstallError::Interrupted);
        }
        let to = install_dir.join(rel);
        put_file(&stage.join(rel), &to)?;
        if let Some(parent) = to.parent() {
            touched.insert(parent.to_path_buf());
        }
    }
    sync_dirs(touched.iter().map(PathBuf::as_path))?;
    Ok(manifest)
}

/// Что [`empty_dir`] делает с уже существующим каталогом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Existing {
    /// Удалить и создать заново тем же способом, что и новый: прежний каталог (каталог загрузки,
    /// копия прежних файлов от прошлой задачи) мог остаться со слабыми правами.
    Recreate,
    /// Оставить сам каталог и его права, удалить содержимое; не каталог (файл, ссылка) — ошибка
    /// (копия прежних файлов в [`overlay`]: каталог уже создан помощником).
    Keep,
}

/// Пустой каталог `dir` (M8.10 §11: прежние `apply::fresh_dir` и `install::clear_dir`). Нет
/// каталога — создаётся с родителями; Windows — сразу с защищённым DACL
/// (`vault::acl::create_private_dir`): помощник LocalSystem выполняет из каталога загрузки exe
/// (`stage`) и возвращает файлы из копии прежних. Есть — по `existing` ([`Existing`]). Сам путь
/// `dir` в текст ошибки не входит — его называет вызывающий.
pub(crate) fn empty_dir(dir: &Path, existing: Existing) -> io::Result<()> {
    match existing {
        Existing::Recreate => match fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        },
        Existing::Keep => match fs::symlink_metadata(dir) {
            Ok(m) if m.is_dir() => {
                for e in fs::read_dir(dir)? {
                    let e = e?;
                    let p = e.path();
                    let res = if e.file_type().is_ok_and(|t| t.is_dir()) {
                        fs::remove_dir_all(&p)
                    } else {
                        fs::remove_file(&p)
                    };
                    res.map_err(|e| {
                        io::Error::new(e.kind(), format!("удаление {}: {e}", p.display()))
                    })?;
                }
                return Ok(());
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "не каталог (файл или ссылка)",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        },
    }
    if let Some(p) = dir.parent() {
        fs::create_dir_all(p)?;
    }
    #[cfg(windows)]
    {
        crate::vault::acl::create_private_dir(dir)
    }
    #[cfg(not(windows))]
    {
        fs::create_dir(dir)
    }
}

/// Опись в `<dir>/rollback.json` (через временный файл, `sync_all`, `rename`, затем `fsync`
/// каталога копий — M8.10 §9.2.1).
fn write_manifest(m: &RollbackManifest) -> Result<(), InstallError> {
    let path = m.dir.join(MANIFEST_FILE);
    let tmp = temp_beside(&path);
    let body = serde_json::to_vec_pretty(m).map_err(|e| InstallError::Io {
        context: "опись отката".into(),
        source: io::Error::other(e),
    })?;
    let res = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)?;
        zam_core::fsx::sync_dir(&m.dir)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map_err(io_err(format!("запись {}", path.display())))
}

/// Опись v2: размер и SHA-256 каждой копии `replaced` сходятся с [`RollbackManifest::sums`]
/// (суммы нет — тоже не сходится). Первая несошедшаяся копия — [`InstallError::Corrupt`] с её
/// путём. Опись v1 — без сверки. Откат помощника и доводка зовут сверку и до отката баз: копия
/// повреждена — не трогаются ни базы, ни файлы (§9.2.1; волна исправлений M8.10).
pub(crate) fn verify_copies(manifest: &RollbackManifest) -> Result<(), InstallError> {
    if manifest.format < MANIFEST_FORMAT {
        return Ok(());
    }
    for rel in &manifest.replaced {
        let copy = manifest.dir.join(rel);
        let ok = match (manifest.sums.get(rel), fs::metadata(&copy)) {
            (Some(want), Ok(m)) if m.is_file() && m.len() == want.size => {
                file_sum(&copy).is_ok_and(|got| got == *want)
            }
            _ => false,
        };
        if !ok {
            return Err(InstallError::Corrupt(copy));
        }
    }
    Ok(())
}

/// Возвращает каталог установки по описи `manifest`. Опись v2 — сначала сверка всех копий
/// (`verify_copies`): не сошлось — ни один файл не тронут, [`InstallError::Corrupt`]
/// **[решение исполнителя M8.10: сверка до первого возврата, а не по файлу — иначе часть файлов
/// вернулась бы, а повреждённый остался новым]**. Затем заменённые возвращаются из копий
/// (`zam-server(.exe)` — первым: с этого момента на месте прежний exe, умеющий доводку;
/// Windows, exe занят — он уходит в `<имя>.old-<n>`), добавленные удаляются (нет — не ошибка);
/// после — `fsync` затронутых каталогов. Сбой одного файла не останавливает прочие; ошибка
/// перечисляет все.
pub fn restore(manifest: &RollbackManifest, install_dir: &Path) -> Result<(), InstallError> {
    verify_copies(manifest)?;
    let mut problems = Vec::new();
    let mut touched: BTreeSet<PathBuf> = BTreeSet::new();
    let mut note_dir = |p: &Path| {
        if let Some(d) = p.parent() {
            touched.insert(d.to_path_buf());
        }
    };
    for rel in exe_first(&manifest.replaced) {
        let to = install_dir.join(rel);
        match put_file(&manifest.dir.join(rel), &to) {
            Ok(()) => note_dir(&to),
            Err(e) => problems.push(e.to_string()),
        }
    }
    for rel in &manifest.added {
        let p = install_dir.join(rel);
        match fs::remove_file(&p) {
            Ok(()) => note_dir(&p),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                // занятый новый файл (Windows) — в сторону: на его месте файла быть не должно
                if cfg!(windows) && p.is_file() && fs::rename(&p, old_name(&p)).is_ok() {
                    note_dir(&p);
                    continue;
                }
                problems.push(format!("удаление {}: {e}", p.display()));
            }
        }
    }
    if let Err(e) = sync_dirs(touched.iter().map(PathBuf::as_path)) {
        problems.push(e.to_string());
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(InstallError::Io {
            context: format!("возврат прежних файлов: {}", problems.join("; ")),
            source: io::Error::other("не все файлы возвращены"),
        })
    }
}

/// Удаляет остатки `<имя>.old-<n>` файлов `files` каталога установки (занятые — пропускаются).
pub fn sweep_old(install_dir: &Path, files: &[PathBuf]) {
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    for rel in files {
        let p = install_dir.join(rel);
        if let (Some(d), Some(n)) = (p.parent(), p.file_name()) {
            dirs.insert(d.to_path_buf());
            names.insert(n.to_string_lossy().into_owned());
        }
    }
    for d in dirs {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let leftover = n.rsplit_once(".old-").is_some_and(|(base, num)| {
                names.contains(base) && !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
            });
            if leftover && e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const TOP: &str = "zam-server-0.0.34-m9-linux-x64-cpu";

    /// Запись тестового архива: путь как есть (без проверок построителя), байты, права, вид.
    struct Item<'a> {
        path: &'a str,
        data: &'a [u8],
        mode: u32,
        kind: Kind,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        File,
        Dir,
        Symlink,
        Hardlink,
    }

    fn file<'a>(path: &'a str, data: &'a [u8]) -> Item<'a> {
        Item {
            path,
            data,
            mode: 0o644,
            kind: Kind::File,
        }
    }

    /// tar.gz из записей; имя пишется прямо в заголовок GNU (`set_path` не пропустил бы `..`).
    fn tar_gz(path: &Path, items: &[Item]) {
        let gz =
            flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for it in items {
            let mut h = tar::Header::new_gnu();
            let name = &mut h.as_gnu_mut().unwrap().name;
            name[..it.path.len()].copy_from_slice(it.path.as_bytes());
            h.set_mode(it.mode);
            match it.kind {
                Kind::File => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(it.data.len() as u64);
                }
                Kind::Dir => {
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_size(0);
                }
                Kind::Symlink | Kind::Hardlink => {
                    h.set_entry_type(if it.kind == Kind::Symlink {
                        tar::EntryType::Symlink
                    } else {
                        tar::EntryType::Link
                    });
                    h.set_size(0);
                    h.set_link_name("../../etc/passwd").unwrap_or_else(|_| {
                        let l = &mut h.as_gnu_mut().unwrap().linkname;
                        l[..4].copy_from_slice(b"/etc");
                    });
                }
            }
            h.set_cksum();
            let data: &[u8] = if it.kind == Kind::File { it.data } else { &[] };
            b.append(&h, data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }

    /// zip из записей (имя — как есть); ссылка — запись с правами `S_IFLNK`.
    fn zip_file(path: &Path, items: &[Item]) {
        let mut z = zip::ZipWriter::new(File::create(path).unwrap());
        for it in items {
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(it.mode);
            match it.kind {
                Kind::Dir => z.add_directory(it.path, o).unwrap(),
                Kind::File => {
                    z.start_file(it.path, o).unwrap();
                    z.write_all(it.data).unwrap();
                }
                Kind::Symlink | Kind::Hardlink => {
                    z.add_symlink(it.path, "../../etc/passwd", o).unwrap();
                }
            }
        }
        z.finish().unwrap();
    }

    fn work(name: &str) -> PathBuf {
        crate::test_util::dir_in_target(&format!("update-install-{name}"))
    }

    fn rel(s: &str) -> PathBuf {
        s.split('/').collect()
    }

    /// Пути наружу, абсолютные, с диском, ссылки и архив без верхнего каталога — отказ; рядом с
    /// каталогом распаковки ничего не появилось.
    #[test]
    fn extract_rejects_escape_and_wrong_root() {
        let w = work("reject");
        let ok = format!("{TOP}/ok.txt");
        let escapes = [
            "../x".to_string(),
            "/etc/x".to_string(),
            "C:/x".to_string(),
            "C:\\x".to_string(),
            format!("{TOP}/../../x"),
            format!("{TOP}/a/../../../x"),
            format!("{TOP}\\..\\..\\x"),
            format!("{TOP}/ads.txt:evil"),
        ];
        for (fmt, ext) in [("tar", "tar.gz"), ("zip", "zip")] {
            for (i, bad) in escapes.iter().enumerate() {
                let a = w.join(format!("bad-{i}.{ext}"));
                let items = [file(&ok, b"ok"), file(bad, b"evil")];
                if fmt == "tar" {
                    tar_gz(&a, &items);
                } else {
                    zip_file(&a, &items);
                }
                let dest = w.join(format!("stage-{fmt}-{i}"));
                let e = stage(&a, TOP, &dest).unwrap_err();
                assert!(matches!(e, InstallError::Unsafe(_)), "{fmt} {bad}: {e}");
                assert!(!w.join("x").exists() && !w.parent().unwrap().join("x").exists());
            }
            // ссылки — отказ
            for kind in [Kind::Symlink, Kind::Hardlink] {
                if fmt == "zip" && kind == Kind::Hardlink {
                    continue;
                }
                let a = w.join(format!("link.{ext}"));
                let link = format!("{TOP}/lib.so");
                let items = [Item {
                    path: &link,
                    data: b"",
                    mode: 0o777,
                    kind,
                }];
                if fmt == "tar" {
                    tar_gz(&a, &items);
                } else {
                    zip_file(&a, &items);
                }
                let e = stage(&a, TOP, &w.join(format!("stage-{fmt}-link"))).unwrap_err();
                assert!(matches!(e, InstallError::Unsafe(_)), "{fmt}: {e}");
            }
            // нет верхнего каталога: файлы прямо в корне архива или под другим именем
            for name in ["zam-server", "zam-server-0.0.33-linux-x64-cpu/zam-server"] {
                let a = w.join(format!("noroot.{ext}"));
                let items = [file(name, b"x")];
                if fmt == "tar" {
                    tar_gz(&a, &items);
                } else {
                    zip_file(&a, &items);
                }
                let e = stage(&a, TOP, &w.join(format!("stage-{fmt}-noroot"))).unwrap_err();
                assert!(
                    matches!(e, InstallError::Unsafe(ref m) if m.contains(TOP)),
                    "{fmt} {name}: {e}"
                );
            }
            // пустой архив — тоже нет верхнего каталога
            let a = w.join(format!("empty.{ext}"));
            if fmt == "tar" {
                tar_gz(&a, &[]);
            } else {
                zip_file(&a, &[]);
            }
            assert!(stage(&a, TOP, &w.join(format!("stage-{fmt}-empty"))).is_err());
        }
        // не архив
        let a = w.join("junk.zip");
        std::fs::write(&a, b"not a zip").unwrap();
        assert!(matches!(
            stage(&a, TOP, &w.join("stage-junk")).unwrap_err(),
            InstallError::Archive(_)
        ));
    }

    /// Каталог верхнего уровня снимается, подкаталоги сохраняются, права Unix — `0o755` у
    /// исполняемых, `0o644` у прочих; повтор распаковки — каталог создаётся заново.
    #[test]
    fn stage_strips_top_dir_keeps_modes() {
        let w = work("strip");
        let top_dir = format!("{TOP}/");
        let exe = format!("{TOP}/zam-server");
        let toml = format!("{TOP}/deploy/models.toml");
        let lic = format!("{TOP}/./LICENSES/A.txt");
        for (fmt, ext) in [("tar", "tar.gz"), ("zip", "zip")] {
            let a = w.join(format!("ok.{ext}"));
            let items = [
                Item {
                    path: &top_dir,
                    data: b"",
                    mode: 0o755,
                    kind: Kind::Dir,
                },
                Item {
                    path: &exe,
                    data: b"\x7fELF new",
                    mode: 0o755,
                    kind: Kind::File,
                },
                file(&toml, b"models"),
                file(&lic, b"license"),
            ];
            if fmt == "tar" {
                tar_gz(&a, &items);
            } else {
                zip_file(&a, &items);
            }
            let dest = w.join(format!("stage-{fmt}"));
            std::fs::create_dir_all(dest.join("stale")).unwrap();
            std::fs::write(dest.join("stale").join("old.txt"), b"x").unwrap();
            let files = stage(&a, TOP, &dest).unwrap();
            assert_eq!(
                files,
                vec![
                    rel("LICENSES/A.txt"),
                    rel("deploy/models.toml"),
                    rel("zam-server")
                ],
                "{fmt}"
            );
            assert_eq!(
                std::fs::read(dest.join("zam-server")).unwrap(),
                b"\x7fELF new"
            );
            assert_eq!(
                std::fs::read(dest.join("deploy").join("models.toml")).unwrap(),
                b"models"
            );
            assert!(
                !dest.join("stale").exists(),
                "{fmt}: прежний stage не удалён"
            );
            assert!(!dest.join(TOP).exists());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode(&dest.join("zam-server")), 0o755, "{fmt}");
                assert_eq!(
                    mode(&dest.join("deploy").join("models.toml")),
                    0o644,
                    "{fmt}"
                );
            }
        }
    }

    /// Замена с описью и возврат: заменённые возвращены побайтно, добавленные удалены, файлы не
    /// из комплекта (`config.toml`, `data/x`) не тронуты; опись читается из каталога копий.
    #[test]
    fn overlay_and_restore_roundtrip() {
        let w = work("overlay");
        let (inst, st, rb) = (
            w.join("install"),
            w.join("stage"),
            w.join("rollback-0.0.33"),
        );
        let put = |root: &Path, p: &str, b: &[u8]| {
            let f = root.join(rel(p));
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b).unwrap();
        };
        put(&inst, "zam-server", b"old exe");
        put(&inst, "lib/libonnxruntime.so", b"old lib");
        put(&inst, "config.toml", b"cfg");
        put(&inst, "data/x", b"data");
        put(&st, "zam-server", b"new exe");
        put(&st, "lib/libonnxruntime.so", b"new lib");
        put(&st, "deploy/models.toml", b"new manifest");
        // прежний каталог копий той же версии — заменяется
        put(&rb, "stale.txt", b"x");
        let files = vec![
            rel("deploy/models.toml"),
            rel("lib/libonnxruntime.so"),
            rel("zam-server"),
        ];
        let m = overlay(&st, &files, &inst, &rb, &|| false).unwrap();
        assert_eq!(
            m.replaced,
            vec![rel("lib/libonnxruntime.so"), rel("zam-server")]
        );
        assert_eq!(m.added, vec![rel("deploy/models.toml")]);
        assert_eq!(m.dir, rb);
        assert_eq!(std::fs::read(inst.join("zam-server")).unwrap(), b"new exe");
        assert_eq!(
            std::fs::read(inst.join(rel("lib/libonnxruntime.so"))).unwrap(),
            b"new lib"
        );
        assert_eq!(
            std::fs::read(inst.join(rel("deploy/models.toml"))).unwrap(),
            b"new manifest"
        );
        assert_eq!(std::fs::read(rb.join("zam-server")).unwrap(), b"old exe");
        assert!(!rb.join("stale.txt").exists());
        assert_eq!(read_manifest(&rb).unwrap().as_ref(), Some(&m));
        // временных файлов замены не осталось
        let leftovers: Vec<_> = std::fs::read_dir(&inst)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("zam-new"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        for (p, b) in [("config.toml", &b"cfg"[..]), ("data/x", b"data")] {
            assert_eq!(std::fs::read(inst.join(rel(p))).unwrap(), b, "{p}");
        }

        restore(&m, &inst).unwrap();
        assert_eq!(std::fs::read(inst.join("zam-server")).unwrap(), b"old exe");
        assert_eq!(
            std::fs::read(inst.join(rel("lib/libonnxruntime.so"))).unwrap(),
            b"old lib"
        );
        assert!(!inst.join(rel("deploy/models.toml")).exists());
        for (p, b) in [("config.toml", &b"cfg"[..]), ("data/x", b"data")] {
            assert_eq!(std::fs::read(inst.join(rel(p))).unwrap(), b, "{p}");
        }
        // повторный возврат безопасен (добавленных уже нет)
        restore(&m, &inst).unwrap();
        assert_eq!(std::fs::read(inst.join("zam-server")).unwrap(), b"old exe");
        // нет описи — None
        assert!(read_manifest(&w.join("nope")).unwrap().is_none());
    }

    /// Каталог на месте файла комплекта — отказ до замены (опись не пишется).
    #[test]
    fn overlay_refuses_dir_in_place_of_file() {
        let w = work("overlay-dir");
        let (inst, st, rb) = (w.join("install"), w.join("stage"), w.join("rollback"));
        std::fs::create_dir_all(inst.join("zam-server")).unwrap();
        std::fs::create_dir_all(&st).unwrap();
        std::fs::write(st.join("zam-server"), b"new").unwrap();
        assert!(overlay(&st, &[rel("zam-server")], &inst, &rb, &|| false).is_err());
        assert!(read_manifest(&rb).unwrap().is_none());
    }

    /// Сигнал между файлами (S4): замена останавливается перед следующим файлом, опись уже на
    /// месте — возврат по ней даёт прежний каталог установки.
    #[test]
    fn overlay_stops_between_files_on_interrupt() {
        let w = work("overlay-interrupt");
        let (inst, st, rb) = (w.join("install"), w.join("stage"), w.join("rollback"));
        for (root, tag) in [(&inst, "old"), (&st, "new")] {
            std::fs::create_dir_all(root.join("lib")).unwrap();
            for f in ["a", "b", "c"] {
                std::fs::write(root.join("lib").join(f), format!("{tag} {f}")).unwrap();
            }
        }
        std::fs::write(st.join("added"), b"new added").unwrap();
        let files = vec![rel("added"), rel("lib/a"), rel("lib/b"), rel("lib/c")];
        // сигнал приходит после второго файла
        let calls = std::cell::Cell::new(0);
        let stop = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        let e = overlay(&st, &files, &inst, &rb, &stop).unwrap_err();
        assert!(matches!(e, InstallError::Interrupted), "{e}");
        assert_eq!(calls.get(), 3);
        assert_eq!(std::fs::read(inst.join("added")).unwrap(), b"new added");
        assert_eq!(std::fs::read(inst.join(rel("lib/a"))).unwrap(), b"new a");
        assert_eq!(std::fs::read(inst.join(rel("lib/b"))).unwrap(), b"old b");
        let m = read_manifest(&rb)
            .unwrap()
            .expect("опись записана до первой замены");
        restore(&m, &inst).unwrap();
        assert!(!inst.join("added").exists());
        for f in ["a", "b", "c"] {
            assert_eq!(
                std::fs::read(inst.join("lib").join(f)).unwrap(),
                format!("old {f}").as_bytes()
            );
        }
    }

    /// Каталог установки `inst` и комплект `st` с exe и двумя файлами; `files` — порядок комплекта
    /// (exe — первым по имени, как `stage` отдаёт его после `LICENSES/…` и `README…`).
    fn exe_stand(name: &str) -> (PathBuf, PathBuf, PathBuf, Vec<PathBuf>) {
        let w = work(name);
        let (inst, st, rb) = (w.join("install"), w.join("stage"), w.join("rollback"));
        let exe = super::super::apply::exe_name();
        for (root, tag) in [(&inst, "old"), (&st, "new")] {
            std::fs::create_dir_all(root.join("lib")).unwrap();
            std::fs::write(root.join(exe), format!("{tag} exe")).unwrap();
            std::fs::write(root.join("README-install.md"), format!("{tag} readme")).unwrap();
            std::fs::write(root.join("lib").join("a"), format!("{tag} a")).unwrap();
        }
        let files = vec![rel(exe), rel("README-install.md"), rel("lib/a")];
        (inst, st, rb, files)
    }

    /// M8.10 §9.2.1: `overlay` кладёт `zam-server(.exe)` последним — прерывание на n−1-м файле
    /// (n−1 файлов заменены) оставляет прежний exe; `restore` возвращает exe первым, опись v2
    /// несёт размер и SHA-256 каждой копии.
    #[test]
    fn overlay_exe_last_restore_first() {
        let (inst, st, rb, files) = exe_stand("exe-order");
        let exe = rel(super::super::apply::exe_name());
        let n = files.len();
        let calls = std::cell::Cell::new(0);
        let stop = || {
            calls.set(calls.get() + 1);
            calls.get() == n
        };
        let e = overlay(&st, &files, &inst, &rb, &stop).unwrap_err();
        assert!(matches!(e, InstallError::Interrupted), "{e}");
        assert_eq!(std::fs::read(inst.join(&exe)).unwrap(), b"old exe");
        assert_eq!(
            std::fs::read(inst.join("README-install.md")).unwrap(),
            b"new readme"
        );
        assert_eq!(std::fs::read(inst.join(rel("lib/a"))).unwrap(), b"new a");
        let m = read_manifest(&rb).unwrap().unwrap();
        assert_eq!(m.format, MANIFEST_FORMAT);
        assert_eq!(
            m.sums.get(&exe),
            Some(&FileSum {
                size: 7,
                sha256: crate::backup::manifest::hex(&Sha256::digest(b"old exe")),
            })
        );
        assert_eq!(m.sums.len(), n);
        // порядок: замена — exe последним, возврат — первым
        assert_eq!(exe_last(&files).last(), Some(&&exe));
        assert_eq!(exe_first(&m.replaced).first(), Some(&&exe));
        restore(&m, &inst).unwrap();
        for (p, b) in [
            (exe.clone(), &b"old exe"[..]),
            (rel("README-install.md"), b"old readme"),
            (rel("lib/a"), b"old a"),
        ] {
            assert_eq!(std::fs::read(inst.join(&p)).unwrap(), b, "{}", p.display());
        }
        // без прерывания exe тоже заменён
        let m = overlay(&st, &files, &inst, &rb, &|| false).unwrap();
        assert_eq!(std::fs::read(inst.join(&exe)).unwrap(), b"new exe");
        restore(&m, &inst).unwrap();
        assert_eq!(std::fs::read(inst.join(&exe)).unwrap(), b"old exe");
    }

    /// M8.10 §9.2.1: копия не сходится с описью v2 (содержимое или размер) — возврат не начат:
    /// ни один файл установки не тронут, ошибка «копия <путь> повреждена: возврат файлов не начат,
    /// файлы установки им не тронуты — сервер не запускать».
    #[test]
    fn manifest_v2_sum_mismatch_refuses() {
        let (inst, st, rb, files) = exe_stand("sum-mismatch");
        let m = overlay(&st, &files, &inst, &rb, &|| false).unwrap();
        let copy = rb.join(rel("lib/a"));
        for bad in [&b"old b"[..], b"old a, but longer"] {
            std::fs::write(&copy, bad).unwrap();
            let e = restore(&m, &inst).unwrap_err();
            assert!(matches!(&e, InstallError::Corrupt(p) if *p == copy), "{e}");
            assert_eq!(
                e.to_string(),
                format!(
                    "копия {} повреждена: возврат файлов не начат, файлы установки им не тронуты \
                     — сервер не запускать",
                    copy.display()
                )
            );
            for f in &files {
                let want = std::fs::read(st.join(f)).unwrap();
                assert_eq!(
                    std::fs::read(inst.join(f)).unwrap(),
                    want,
                    "{}",
                    f.display()
                );
            }
        }
        // копии нет — тоже повреждена
        std::fs::remove_file(&copy).unwrap();
        assert!(matches!(restore(&m, &inst), Err(InstallError::Corrupt(_))));
    }

    /// Опись v1 (0.0.33–0.0.34: без `format` и `sums`) читается и возвращается без сверки; поля
    /// v2 старый читатель пропускает (без `deny_unknown_fields`).
    #[test]
    fn manifest_v1_restores_without_sums() {
        let (inst, st, rb, files) = exe_stand("manifest-v1");
        let m = overlay(&st, &files, &inst, &rb, &|| false).unwrap();
        let v1 = serde_json::json!({ "replaced": m.replaced, "added": m.added });
        std::fs::write(rb.join(MANIFEST_FILE), serde_json::to_vec(&v1).unwrap()).unwrap();
        // копия изменена — у v1 сверять не с чем, возврат идёт
        std::fs::write(rb.join(rel("lib/a")), b"edited copy").unwrap();
        let v1m = read_manifest(&rb).unwrap().unwrap();
        assert_eq!((v1m.format, v1m.sums.len()), (0, 0));
        restore(&v1m, &inst).unwrap();
        assert_eq!(
            std::fs::read(inst.join(rel("lib/a"))).unwrap(),
            b"edited copy"
        );
        assert_eq!(
            std::fs::read(inst.join("README-install.md")).unwrap(),
            b"old readme"
        );
        // опись v2 — разбор старым читателем (только `replaced`, `added`)
        #[derive(serde::Deserialize)]
        struct OldManifest {
            replaced: Vec<PathBuf>,
            added: Vec<PathBuf>,
        }
        let body = serde_json::to_vec(&m).unwrap();
        let old: OldManifest = serde_json::from_slice(&body).unwrap();
        assert_eq!((old.replaced, old.added), (m.replaced, m.added));
    }

    /// M8.10 §11 (F11): `empty_dir` — каталога нет — создаётся (с родителями) в обоих режимах;
    /// есть — пустеет; `Recreate` пересоздаёт его (Windows: прежний слабый DACL — открыт
    /// пользователям — сменяется защищённым), `Keep` оставляет сам каталог с его правами; не
    /// каталог при `Keep` — `NotADirectory`, файл не тронут.
    #[test]
    fn empty_dir_recreate_and_keep() {
        let d = crate::test_util::dir_in_target("update-install-empty-dir");
        let is_empty_dir = |p: &Path| p.is_dir() && fs::read_dir(p).unwrap().next().is_none();
        for mode in [Existing::Recreate, Existing::Keep] {
            let dir = d.join(format!("{mode:?}")).join("x");
            empty_dir(&dir, mode).unwrap();
            assert!(is_empty_dir(&dir), "{mode:?}: создан");
            fs::create_dir(dir.join("sub")).unwrap();
            fs::write(dir.join("sub").join("f"), b"x").unwrap();
            fs::write(dir.join("f"), b"x").unwrap();
            // прежний каталог со слабыми правами (каталог данных 0.0.33 открыт пользователям)
            #[cfg(windows)]
            {
                use crate::vault::acl;
                acl::set_dacl_for_test(&dir, "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;BU)");
                assert!(!acl::foreign_readers(&dir).unwrap().is_empty());
            }
            empty_dir(&dir, mode).unwrap();
            assert!(is_empty_dir(&dir), "{mode:?}: пуст");
            #[cfg(windows)]
            assert_eq!(
                crate::vault::acl::foreign_readers(&dir).unwrap().is_empty(),
                mode == Existing::Recreate,
                "{mode:?}: Recreate — защищённый DACL, Keep — прежний"
            );
        }
        let file = d.join("file");
        fs::write(&file, b"x").unwrap();
        let e = empty_dir(&file, Existing::Keep).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotADirectory, "{e}");
        assert_eq!(fs::read(&file).unwrap(), b"x");
    }
}
