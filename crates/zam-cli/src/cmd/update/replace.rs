//! Замена исполняемого файла `zam` загруженным (M8.9 §6.2 п. 6).
//!
//! - **Linux** (и прочие unix): `rename(zam.new, zam)` поверх — атомарно; работающий процесс
//!   держит прежний inode до выхода.
//! - **Windows**: работающий exe не перезаписать и не удалить, но переименовать можно (образ
//!   открыт загрузчиком с разрешением удаления-переименования). `zam.exe` → `zam.old.exe`
//!   (имя занято работающей копией прошлого обновления — `zam.old-<n>.exe`, n = 1..=9), затем
//!   `zam.new.exe` → `zam.exe` (с повтором на занятость антивирусом —
//!   `zam_core::fsx::rename_retry`); сбой второго переименования — первое откатывается.
//!   Отложенные копии удаляет [`cleanup_old`] при следующем `zam update`, дошедшем до сервера (и
//!   автообновлении — оно тоже `zam update`). Только на Windows и только `*.exe`: на Linux
//!   `zam.old*` обновление не создаёт, а уборка при каждом вызове удаляла бы ручную копию
//!   человека (`mv zam zam.old`) — решение контроллера, ревью задачи 5.
//!
//! Имена — от имени exe (`<имя>.new[.exe]`, `<имя>.old[-<n>].exe`): у `zam[.exe]` — ровно имена
//! §6.2 **[решение исполнителя M8.9]**: переименованный человеком клиент обновляется так же.
use std::io;
use std::path::{Path, PathBuf};

/// Наибольший номер запасного имени отложенной копии (`<имя>.old-<n>.exe`).
#[cfg(windows)]
const OLD_SLOTS: u32 = 9;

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

/// Путь загрузки рядом с `exe`: `zam.new[.exe]` (§6.2 п. 5).
pub fn new_path(exe: &Path) -> PathBuf {
    let (stem, ext) = stem_ext(exe);
    exe.with_file_name(format!("{stem}.new{ext}"))
}

/// Windows: имена отложенной копии по очереди: `zam.old.exe`, `zam.old-1.exe` … `zam.old-9.exe`.
#[cfg(windows)]
fn old_paths(exe: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let (stem, _) = stem_ext(exe);
    std::iter::once(format!("{stem}.old.exe"))
        .chain((1..=OLD_SLOTS).map(move |n| format!("{stem}.old-{n}.exe")))
        .map(move |n| exe.with_file_name(n))
}

/// Windows: имя файла — отложенная копия клиента `stem`: `<stem>.old.exe` или
/// `<stem>.old-<цифры>.exe`.
#[cfg(windows)]
fn is_old_name(name: &str, stem: &str) -> bool {
    let Some(rest) = name
        .strip_prefix(stem)
        .and_then(|r| r.strip_prefix(".old"))
        .and_then(|r| r.strip_suffix(".exe"))
    else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Поставить загруженный `new` на место `exe` (см. модуль). Ошибка — `exe` на месте и прежний
/// (Windows — после отката), `new` остаётся: его удаляет вызывающий.
pub fn install_new(exe: &Path, new: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let aside = set_aside(exe)?;
        if let Err(e) = zam_core::fsx::rename_retry(new, exe, |_, _, _| {}) {
            // откат: прежний клиент — на место (тоже с повтором: файл только что переименован)
            let _ = zam_core::fsx::rename_retry(&aside, exe, |_, _, _| {});
            return Err(e);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(new, exe)
    }
}

/// Windows: работающий `exe` — под первое свободное имя отложенной копии ([`old_paths`]); имя
/// занято (работающая копия прошлого обновления) — следующее. Все заняты — последняя ошибка.
#[cfg(windows)]
fn set_aside(exe: &Path) -> io::Result<PathBuf> {
    let mut last = None;
    for p in old_paths(exe) {
        match std::fs::rename(exe, &p) {
            Ok(()) => return Ok(p),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("нет имени для прежнего zam")))
}

/// Удалить отложенные копии прошлых обновлений рядом с `exe` (Windows: `zam.old.exe`,
/// `zam.old-<n>.exe`); занятые (копия ещё работает) и прочие ошибки — молча пропустить: удалятся
/// в следующий раз. На прочих ОС — ничего (см. модуль).
pub fn cleanup_old(exe: &Path) {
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

    /// §6.2 п. 5: загрузка — `zam.new[.exe]` рядом с клиентом.
    #[test]
    fn new_path_next_to_exe() {
        let d = Path::new("inst");
        assert_eq!(new_path(&d.join("zam.exe")), d.join("zam.new.exe"));
        assert_eq!(new_path(&d.join("zam")), d.join("zam.new"));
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
        let new = d.join("zam.new.exe");
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        let running = open(&exe, FILE_SHARE_READ | FILE_SHARE_DELETE);
        install_new(&exe, &new).unwrap();
        assert_eq!(text(&exe), "new");
        assert_eq!(text(&d.join("zam.old.exe")), "old");
        assert!(!new.exists());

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

    /// Linux: `rename` поверх; работающий процесс держит прежний файл.
    #[cfg(unix)]
    #[test]
    fn replace_unix_renames_over() {
        let d = tmp("unix");
        let exe = d.join("zam");
        let new = d.join("zam.new");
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
    /// (Windows — первое переименование откатано).
    #[test]
    fn install_new_rolls_back_on_failure() {
        let d = tmp("rollback");
        let exe = d.join(EXE);
        std::fs::write(&exe, "old").unwrap();
        assert!(install_new(&exe, &new_path(&exe)).is_err());
        assert_eq!(text(&exe), "old");
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, vec![EXE.to_string()]);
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
}
