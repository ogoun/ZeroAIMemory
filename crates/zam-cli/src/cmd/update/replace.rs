//! Замена исполняемого файла `zam` загруженным (M8.9 §6.2 п. 6).
//!
//! - **Загрузка** — `<имя>.new.<pid>[.exe]` рядом с клиентом ([`new_path`]): своё имя у каждого
//!   процесса (замок обновления — в домашнем каталоге, и два процесса с разными домашними
//!   каталогами иначе писали бы один файл). Брошенные загрузки прерванных обновлений старше часа
//!   удаляет [`cleanup_downloads`] (все ОС).
//! - **Linux** (и прочие unix): `rename(zam.new.<pid>, zam)` поверх — атомарно; работающий процесс
//!   держит прежний inode до выхода.
//! - **Windows**: работающий exe не перезаписать и не удалить, но переименовать можно (образ
//!   открыт загрузчиком с разрешением удаления-переименования). Порядок: (1) загрузка →
//!   `<имя>.new.<pid>.ready.exe` с повтором на занятость (`zam_core::fsx::rename_retry`: антивирус
//!   проверяет только что записанный exe — ожидание проходит, пока `zam.exe` ещё на месте);
//!   (2) `zam.exe` → `zam.old.exe` (имя занято работающей копией прошлого обновления —
//!   `zam.old-<n>.exe`, n = 1..=9); (3) `….ready.exe` → `zam.exe` (с повтором); сбой (3) —
//!   (4) отложенная копия обратно на место, загрузка удаляется. Сбой и (4) — `zam.exe` нет:
//!   ни отложенная копия, ни загрузка не удаляются, причина называет, что переименовать
//!   ([`ReplaceError`]). Отложенные копии удаляет [`cleanup_old`] при следующем `zam update`,
//!   дошедшем до сервера (и автообновлении — оно тоже `zam update`), под замком обновления
//!   ([`cleanup_old_locked`], M8.10 §11, D49: копию идущего обновления ждёт откат). Только на
//!   Windows и только
//!   `*.exe`: на Linux `zam.old*` обновление не создаёт, а уборка при каждом вызове удаляла бы
//!   ручную копию человека (`mv zam zam.old`) — решение контроллера, ревью задачи 5.
//!
//! Имена — от имени exe (`<имя>.new.<pid>[.exe]`, `<имя>.old[-<n>].exe`): у `zam[.exe]` — имена
//! §6.2 **[решение исполнителя M8.9]**: переименованный человеком клиент обновляется так же.
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Наибольший номер запасного имени отложенной копии (`<имя>.old-<n>.exe`).
#[cfg(windows)]
const OLD_SLOTS: u32 = 9;

/// Возраст брошенной загрузки, после которого её удаляет [`cleanup_downloads`]: моложе — может
/// идти обновление другого процесса (с другим домашним каталогом).
pub const STALE_DOWNLOAD: Duration = Duration::from_secs(3600);

/// Имя исполняемого файла `exe` без расширения и расширение с точкой (`.exe` или пусто).
fn stem_ext(exe: &Path) -> (String, String) {
    let stem = exe
        .file_stem()
        .map_or_else(|| "zam".into(), |s| s.to_string_lossy().into_owned());
    let ext = exe
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (stem, ext)
}

/// Путь загрузки процесса `pid` рядом с `exe`: `zam.new.<pid>[.exe]` (§6.2 п. 5).
pub fn new_path(exe: &Path, pid: u32) -> PathBuf {
    let (stem, ext) = stem_ext(exe);
    exe.with_file_name(format!("{stem}.new.{pid}{ext}"))
}

/// Windows: промежуточное имя загрузки `new` перед заменой: `<имя>.new.<pid>.ready.exe`.
#[cfg(windows)]
fn ready_path(new: &Path) -> PathBuf {
    let (stem, ext) = stem_ext(new);
    new.with_file_name(format!("{stem}.ready{ext}"))
}

/// Процесс загрузки по имени файла: `<stem>.new.<pid>[.ready]<ext>` — `pid`; иное — `None`.
fn download_pid(name: &str, stem: &str, ext: &str) -> Option<u32> {
    let rest = name
        .strip_prefix(stem)?
        .strip_prefix(".new.")?
        .strip_suffix(ext)?;
    let digits = rest.strip_suffix(".ready").unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Windows: имена отложенной копии по очереди: `zam.old.exe`, `zam.old-1.exe` … `zam.old-9.exe`.
#[cfg(windows)]
fn old_paths(exe: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let (stem, _) = stem_ext(exe);
    std::iter::once(format!("{stem}.old.exe"))
        .chain((1..=OLD_SLOTS).map(move |n| format!("{stem}.old-{n}.exe")))
        .map(move |n| exe.with_file_name(n))
}

/// Имя отложенной копии клиента без расширения (`<основа>.old` или `<основа>.old-<цифры>`) —
/// `<основа>`; иное — `None`. Одно распознавание для уборки копий ([`cleanup_old`]) и для сверки
/// процессов посредника памяти: работающий `zam` после замены — уже `zam.old` (решение
/// контроллера M9.1).
pub fn old_copy_base(stem: &str) -> Option<&str> {
    let (base, tail) = stem.rsplit_once(".old")?;
    let numbered = |t: &str| {
        t.strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    (!base.is_empty() && (tail.is_empty() || numbered(tail))).then_some(base)
}

/// Windows: имя файла — отложенная копия клиента `stem`: `<stem>.old.exe` или
/// `<stem>.old-<цифры>.exe` ([`old_copy_base`]).
#[cfg(windows)]
fn is_old_name(name: &str, stem: &str) -> bool {
    name.strip_suffix(".exe").and_then(old_copy_base) == Some(stem)
}

/// Сбой замены ([`install_new`]).
#[derive(Debug)]
pub struct ReplaceError {
    pub error: io::Error,
    /// Двойной сбой (Windows): на месте клиента ничего нет — `(прежний zam, загруженный)`; оба
    /// файла остаются, вызывающий загрузку не удаляет.
    pub lost: Option<(PathBuf, PathBuf)>,
    /// Имя файла клиента (`zam.exe`) — для текста восстановления.
    exe_name: String,
}

impl std::fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)?;
        if let Some((aside, ready)) = &self.lost {
            let name = &self.exe_name;
            write!(
                f,
                "; {name} нет на месте — восстановите: переименуйте {} в {name} (прежний zam; \
                 загруженный новый — {})",
                aside.display(),
                ready.display()
            )?;
        }
        Ok(())
    }
}

/// Поставить загруженный `new` на место `exe` (см. модуль). Ошибка без [`ReplaceError::lost`] —
/// `exe` на месте и прежний (Windows — после отката); `new`, если он ещё есть, удаляет
/// вызывающий (промежуточный файл Windows удалён здесь). С `lost` — `exe` нет, ничего не удалять.
pub fn install_new(exe: &Path, new: &Path) -> Result<(), ReplaceError> {
    #[cfg(windows)]
    {
        install_with(exe, new, &mut |op, from, to| match op {
            // отложить работающий exe — одна попытка на имя: занято — следующее имя
            Op::Aside => std::fs::rename(from, to),
            Op::Ready | Op::Place | Op::Back => zam_core::fsx::rename_retry(from, to, |_, _, _| {}),
        })
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(new, exe).map_err(|error| ReplaceError {
            error,
            lost: None,
            exe_name: file_name(exe),
        })
    }
}

/// Имя файла пути (для текста).
fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Шаг замены на Windows ([`install_with`]): (1) загрузка — промежуточное имя, (2) клиент —
/// отложенная копия, (3) загрузка — на место клиента, (4) откат: отложенная копия — на место.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Ready,
    Aside,
    Place,
    Back,
}

/// [`install_new`] Windows с переименованием `rename(шаг, откуда, куда)` (шов тестов).
#[cfg(windows)]
fn install_with(
    exe: &Path,
    new: &Path,
    rename: &mut dyn FnMut(Op, &Path, &Path) -> io::Result<()>,
) -> Result<(), ReplaceError> {
    let fail = |error: io::Error| ReplaceError {
        error,
        lost: None,
        exe_name: file_name(exe),
    };
    let ready = ready_path(new);
    rename(Op::Ready, new, &ready).map_err(fail)?;
    let aside = match set_aside(exe, rename) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_file(&ready);
            return Err(fail(e));
        }
    };
    let Err(e) = rename(Op::Place, &ready, exe) else {
        return Ok(());
    };
    // откат: прежний клиент — на место (тоже с повтором: файл только что переименован)
    if rename(Op::Back, &aside, exe).is_ok() {
        let _ = std::fs::remove_file(&ready);
        return Err(fail(e));
    }
    Err(ReplaceError {
        error: e,
        lost: Some((aside, ready)),
        exe_name: file_name(exe),
    })
}

/// Windows: работающий `exe` — под первое свободное имя отложенной копии ([`old_paths`]); имя
/// занято (работающая копия прошлого обновления) — следующее. Все заняты — последняя ошибка.
#[cfg(windows)]
fn set_aside(
    exe: &Path,
    rename: &mut dyn FnMut(Op, &Path, &Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let mut last = None;
    for p in old_paths(exe) {
        match rename(Op::Aside, exe, &p) {
            Ok(()) => return Ok(p),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("нет имени для прежнего zam")))
}

/// Удалить отложенные копии прошлых обновлений рядом с `exe` (Windows: `zam.old.exe`,
/// `zam.old-<n>.exe`); занятые (копия ещё работает) и прочие ошибки — молча пропустить: удалятся
/// в следующий раз. На прочих ОС — ничего (см. модуль).
fn cleanup_old(exe: &Path) {
    #[cfg(windows)]
    {
        let Some(dir) = exe.parent() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let (stem, _) = stem_ext(exe);
        for e in entries.flatten() {
            let name = e.file_name();
            if is_old_name(&name.to_string_lossy(), &stem) && e.path() != exe {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = exe;
}

/// [`cleanup_old`] под замком обновления `~/.zeroaimemory/update.lock` домашнего каталога `home`
/// (M8.10 §11, D49): идущее обновление другого процесса держит свою отложенную копию для отката
/// (сбой постановки загрузки — копия возвращается на место), удалять её посреди замены нельзя.
/// Замок занят или не открывается — уборки нет до следующего `zam update`; `true` — уборка
/// прошла. Замок отпускается сразу после уборки.
pub fn cleanup_old_locked(home: &Path, exe: &Path) -> bool {
    match super::state::try_lock(home) {
        Ok(Some(_lock)) => {
            cleanup_old(exe);
            true
        }
        Ok(None) | Err(_) => false,
    }
}

/// Удалить брошенные загрузки прерванных обновлений рядом с `exe`
/// (`<имя>.new.<pid>[.ready][.exe]`, кроме своей — `own_pid`) старше [`STALE_DOWNLOAD`] на момент
/// `now`; моложе, занятые и прочие ошибки — молча пропустить. Все ОС.
pub fn cleanup_downloads(exe: &Path, own_pid: u32, now: SystemTime) {
    let Some(dir) = exe.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let (stem, ext) = stem_ext(exe);
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = download_pid(&name, &stem, &ext) else {
            continue;
        };
        let stale = e
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|m| m.modified().ok())
            .is_some_and(|t| now.duration_since(t).unwrap_or_default() > STALE_DOWNLOAD);
        if pid != own_pid && stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-update-replace")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Имя клиента ОС.
    const EXE: &str = if cfg!(windows) { "zam.exe" } else { "zam" };

    fn text(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// §6.2 п. 5: загрузка — `zam.new.<pid>[.exe]` рядом с клиентом; имя загрузки разбирается
    /// только в своём виде.
    #[test]
    fn new_path_next_to_exe() {
        let d = Path::new("inst");
        assert_eq!(new_path(&d.join("zam.exe"), 42), d.join("zam.new.42.exe"));
        assert_eq!(new_path(&d.join("zam"), 7), d.join("zam.new.7"));
        assert_eq!(download_pid("zam.new.42.exe", "zam", ".exe"), Some(42));
        assert_eq!(
            download_pid("zam.new.42.ready.exe", "zam", ".exe"),
            Some(42)
        );
        assert_eq!(download_pid("zam.new.7", "zam", ""), Some(7));
        for bad in [
            "zam.new.exe",
            "zam.new..exe",
            "zam.new.x1.exe",
            "zam.new.1.ready.ready.exe",
            "zam.new.1.exe.bak",
            "other.new.1.exe",
            "zam.old.exe",
        ] {
            assert_eq!(download_pid(bad, "zam", ".exe"), None, "{bad}");
        }
    }

    /// C3: брошенные загрузки старше часа удаляются (и промежуточные `.ready`), своя, свежая и
    /// прочие файлы — нет.
    #[test]
    fn cleanup_downloads_removes_stale_only() {
        let d = tmp("downloads");
        let exe = d.join(EXE);
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let stale = [format!("zam.new.11{ext}"), format!("zam.new.12.ready{ext}")];
        let kept = [
            EXE.to_string(),
            format!("zam.new.99{ext}"),
            format!("zam.new.13{ext}"),
            format!("zam.new.x{ext}"),
            "notes.txt".to_string(),
        ];
        for n in stale.iter().chain(&kept) {
            std::fs::write(d.join(n), "x").unwrap();
        }
        let now = SystemTime::now() + STALE_DOWNLOAD + Duration::from_secs(60);
        // свежая (13) — моложе часа на момент `now`
        std::fs::File::options()
            .write(true)
            .open(d.join(format!("zam.new.13{ext}")))
            .unwrap()
            .set_modified(now - Duration::from_secs(60))
            .unwrap();
        // своя (99) — не трогается, сколько бы ей ни было
        cleanup_downloads(&exe, 99, now);
        for n in &stale {
            assert!(!d.join(n).exists(), "{n}");
        }
        for n in &kept {
            assert!(d.join(n).exists(), "{n}");
        }
    }

    /// §6.2 п. 6, Windows: открытый (как образ работающего процесса — чтение, удаление и
    /// переименование другим разрешены) `zam.exe` переименован в `zam.old.exe`, загрузка — на
    /// его месте; `zam.old.exe` занят (открыт без разрешения удаления) — `zam.old-1.exe`.
    #[cfg(windows)]
    #[test]
    fn replace_windows_renames_running_exe() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_DELETE: u32 = 0x4;
        let open = |p: &Path, share: u32| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(share)
                .open(p)
                .unwrap()
        };
        let d = tmp("windows");
        let exe = d.join("zam.exe");
        let new = new_path(&exe, 5);
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        let running = open(&exe, FILE_SHARE_READ | FILE_SHARE_DELETE);
        install_new(&exe, &new).unwrap();
        assert_eq!(text(&exe), "new");
        assert_eq!(text(&d.join("zam.old.exe")), "old");
        assert!(!new.exists());
        assert!(!ready_path(&new).exists());

        // копия прошлого обновления ещё работает и держит `zam.old.exe`
        let busy = open(&d.join("zam.old.exe"), FILE_SHARE_READ);
        let running2 = open(&exe, FILE_SHARE_READ | FILE_SHARE_DELETE);
        std::fs::write(&new, "newer").unwrap();
        install_new(&exe, &new).unwrap();
        assert_eq!(text(&exe), "newer");
        assert_eq!(text(&d.join("zam.old.exe")), "old");
        assert_eq!(text(&d.join("zam.old-1.exe")), "new");

        // занятая копия при уборке пропускается молча, свободная удаляется
        cleanup_old(&exe);
        assert!(d.join("zam.old.exe").exists(), "занята — пропущена");
        drop((running, busy, running2));
        cleanup_old(&exe);
        assert!(!d.join("zam.old.exe").exists());
        assert!(!d.join("zam.old-1.exe").exists());
        assert_eq!(text(&exe), "newer");
    }

    /// C2, Windows: сбой постановки загрузки на место — откат, загрузка удалена; сбой и отката —
    /// `zam.exe` нет, отложенная копия и загрузка целы, причина называет, что переименовать; сбой
    /// промежуточного имени — ничего не тронуто.
    #[cfg(windows)]
    #[test]
    fn replace_windows_double_failure_keeps_both() {
        let real = |op: Op, from: &Path, to: &Path| -> io::Result<()> {
            let _ = op;
            std::fs::rename(from, to)
        };
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "занят");
        let setup = |name: &str| {
            let d = tmp(name);
            let exe = d.join("zam.exe");
            let new = new_path(&exe, 5);
            std::fs::write(&exe, "old").unwrap();
            std::fs::write(&new, "new").unwrap();
            (d, exe, new)
        };

        // (3) не удалась — откат
        let (d, exe, new) = setup("place-fail");
        let e = install_with(&exe, &new, &mut |op, f, t| {
            if op == Op::Place {
                Err(denied())
            } else {
                real(op, f, t)
            }
        })
        .unwrap_err();
        assert!(e.lost.is_none(), "{e}");
        assert_eq!(text(&exe), "old");
        assert_eq!(names(&d), ["zam.exe"]);

        // (3) и (4) не удались — обе копии на месте, текст восстановления
        let (d, exe, new) = setup("double-fail");
        let e = install_with(&exe, &new, &mut |op, f, t| {
            if matches!(op, Op::Place | Op::Back) {
                Err(denied())
            } else {
                real(op, f, t)
            }
        })
        .unwrap_err();
        let (aside, ready) = e.lost.clone().expect("двойной сбой");
        assert!(!exe.exists());
        assert_eq!(aside, d.join("zam.old.exe"));
        assert_eq!(text(&aside), "old");
        assert_eq!(ready, d.join("zam.new.5.ready.exe"));
        assert_eq!(text(&ready), "new");
        let msg = e.to_string();
        assert!(
            msg.contains(&format!(
                "zam.exe нет на месте — восстановите: переименуйте {} в zam.exe",
                aside.display()
            )),
            "{msg}"
        );

        // (1) не удалась — клиент и загрузка как были
        let (d, exe, new) = setup("ready-fail");
        let mut steps = Vec::new();
        let e = install_with(&exe, &new, &mut |op, _, _| {
            steps.push(op);
            Err(denied())
        })
        .unwrap_err();
        assert!(e.lost.is_none());
        assert_eq!(steps, [Op::Ready]);
        assert_eq!(names(&d), ["zam.exe", "zam.new.5.exe"]);
    }

    /// Linux: `rename` поверх; работающий процесс держит прежний файл.
    #[cfg(unix)]
    #[test]
    fn replace_unix_renames_over() {
        let d = tmp("unix");
        let exe = d.join("zam");
        let new = new_path(&exe, 5);
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        let held = std::fs::File::open(&exe).unwrap();
        install_new(&exe, &new).unwrap();
        assert_eq!(text(&exe), "new");
        assert!(!new.exists());
        let mut s = String::new();
        std::io::Read::read_to_string(&mut &held, &mut s).unwrap();
        assert_eq!(s, "old");
    }

    /// Сбой постановки загрузки (её нет) — клиент на месте и прежний, отложенной копии нет
    /// (Windows — первое же переименование не удалось).
    #[test]
    fn install_new_rolls_back_on_failure() {
        let d = tmp("rollback");
        let exe = d.join(EXE);
        std::fs::write(&exe, "old").unwrap();
        let e = install_new(&exe, &new_path(&exe, 1)).unwrap_err();
        assert!(e.lost.is_none(), "{e}");
        assert_eq!(text(&exe), "old");
        assert_eq!(names(&d), vec![EXE.to_string()]);
    }

    /// Уборка, Windows: только `<имя>.old[-<цифры>].exe`; прочее рядом не трогается.
    #[cfg(windows)]
    #[test]
    fn cleanup_old_removes_only_old_copies() {
        let d = tmp("cleanup");
        let exe = d.join(EXE);
        let gone = ["zam.old.exe", "zam.old-2.exe"];
        let kept = [
            EXE,
            "zam.old-x.exe",
            "zam.old-.exe",
            "zam.old.exe.bak",
            "zam.old",
            "other.old.exe",
            "zam.new.exe",
        ];
        for n in gone.iter().chain(&kept) {
            std::fs::write(d.join(n), "x").unwrap();
        }
        cleanup_old(&exe);
        for n in &gone {
            assert!(!d.join(n).exists(), "{n}");
        }
        for n in &kept {
            assert!(d.join(n).exists(), "{n}");
        }
    }

    /// M8.10 §11, D49: уборка отложенных копий — под замком обновления. Замок держит идущее
    /// обновление — копии целы (их ждёт откат), `false`; замок не открывается (на его месте —
    /// каталог) — тоже без уборки; замок свободен — уборка (на Windows копии удалены, на прочих
    /// ОС уборка ничего не делает) и замок после неё снова свободен.
    #[test]
    fn cleanup_old_under_lock() {
        use super::super::state;
        let d = tmp("cleanup-locked");
        let home = d.join("home");
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join(EXE);
        std::fs::write(&exe, "x").unwrap();
        let old = bin.join("zam.old.exe");
        std::fs::write(&old, "old").unwrap();
        let held = state::try_lock(&home).unwrap().expect("замок свободен");
        assert!(!cleanup_old_locked(&home, &exe), "замок занят");
        assert!(old.exists(), "копия для отката цела");
        drop(held);
        assert!(cleanup_old_locked(&home, &exe));
        assert_eq!(!old.exists(), cfg!(windows), "уборка — только на Windows");
        assert!(state::try_lock(&home).unwrap().is_some(), "замок отпущен");
        // замок не открывается — без уборки
        std::fs::write(&old, "old").unwrap();
        let bad = d.join("bad-home");
        std::fs::create_dir_all(state::lock_path(&bad)).unwrap();
        assert!(!cleanup_old_locked(&bad, &exe));
        assert!(old.exists());
        assert_eq!(text(&exe), "x");
    }

    /// Уборка на Linux — ничего: обновление `zam.old*` не создаёт, а `zam.old` рядом — ручная
    /// копия человека.
    #[cfg(not(windows))]
    #[test]
    fn cleanup_old_is_noop_off_windows() {
        let d = tmp("cleanup");
        let exe = d.join(EXE);
        let names = [EXE, "zam.old", "zam.old-2", "zam.old.exe"];
        for n in names {
            std::fs::write(d.join(n), "x").unwrap();
        }
        cleanup_old(&exe);
        for n in names {
            assert!(d.join(n).exists(), "{n}");
        }
    }

    /// Решение контроллера M9.1: одно распознавание имени отложенной копии — для уборки и для
    /// сверки процессов посредника (`zam.old`, `zam.old-3` → `zam`; прочее — не копия).
    #[test]
    fn old_copy_base_names() {
        assert_eq!(old_copy_base("zam.old"), Some("zam"));
        assert_eq!(old_copy_base("zam.old-3"), Some("zam"));
        assert_eq!(old_copy_base("zam-1a2b.old"), Some("zam-1a2b"));
        assert_eq!(old_copy_base("zam.old.old"), Some("zam.old"));
        for n in [
            "zam",
            "zam.older",
            "zam.old-x",
            "zam.old-",
            ".old",
            "zam.new.1",
        ] {
            assert_eq!(old_copy_base(n), None, "{n}");
        }
    }
}
