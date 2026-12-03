//! Помощник обновления от root и файлы пользователя службы (M8.9 §5.2; ревью T4, Critical 1 и
//! Important 2).
//!
//! **Каталог данных — чужой.** `<data_dir>/update/` принадлежит пользователю службы (`zam`), и
//! всё, что помощник от root в нём делает (создание каталога, чтение и запись `status.json` через
//! временный файл, журнал `update.log`, чтение и удаление `request.json`, метки и замок каталога
//! данных), идёт с правами файловой системы владельца каталога данных: поток переключается
//! `setfsgid` → `setfsuid` на время операции ([`AsOwner`], [`as_owner`]). Ссылка, подложенная
//! пользователем службы (`update.log` → `/etc/shadow`, `update` → `/etc`), ведёт туда, куда ему
//! самому нельзя: запись от root по ней невозможна (при `fsuid` ≠ 0 ядро снимает с потока
//! `CAP_DAC_OVERRIDE`, `CAP_CHOWN`, `CAP_FOWNER`). `fsuid` — атрибут потока Linux (`setfsuid` не
//! рассылается другим потокам), поэтому переключение действует только на вызывающий поток;
//! смена проверяется повторным вызовом, не удалась — операция не выполняется. Владелец — root
//! (uid или gid 0) или не определён — помощник от root не работает ([`data_owner`]). Не root
//! (тесты, `--no-service` от владельца) — без переключения. Вторая линия — сами операции
//! (`update::job`): последний компонент открывается с `O_NOFOLLOW`, файлы задачи читаются с
//! пределом.
//!
//! **Конфигурация и каталог установки — только root** ([`check_root_owned`]): помощник от root
//! берёт из конфигурации `api_url`, `repo` и `data_dir` и запускает исполняемые файлы каталога
//! установки, поэтому файл конфигурации, каталог установки и каждый каталог на пути к ним (и до
//! разрешения ссылок, и после) принадлежат root и закрыты на запись группе и прочим; иначе —
//! отказ до любого действия.

use std::io;
use std::path::Path;

/// Владелец каталога данных (Linux): с его правами файловой системы помощник от root трогает
/// файлы каталога данных.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
}

/// Процесс работает от root (Unix, `euid` 0).
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid без аргументов и побочных эффектов
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Владелец каталога данных, с правами которого помощник от root трогает его файлы. Не root —
/// `Ok(None)` (переключать нечего). От root: каталог не найден, его владелец или группа — root,
/// система не Linux — отказ (помощник не работает).
pub fn data_owner(data_dir: &Path) -> Result<Option<Owner>, String> {
    if !is_root() {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(data_dir)
            .map_err(|e| format!("каталог данных {}: {e}", data_dir.display()))?;
        if !m.is_dir() {
            return Err(format!("{} — не каталог", data_dir.display()));
        }
        // gid 0 дал бы потоку права группы root — тоже отказ [решение исполнителя M8.9]
        if m.uid() == 0 || m.gid() == 0 {
            return Err(format!(
                "каталог данных {} принадлежит root (uid {}, gid {}): помощник обновления от root \
                 работает с файлами каталога данных только правами его владельца — передайте \
                 каталог пользователю службы (sudo chown -R zam:zam {})",
                data_dir.display(),
                m.uid(),
                m.gid(),
                data_dir.display()
            ));
        }
        Ok(Some(Owner {
            uid: m.uid(),
            gid: m.gid(),
        }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = data_dir;
        Err("помощник обновления от root работает только на Linux".into())
    }
}

/// Права файловой системы владельца каталога данных у вызывающего потока до сброса guard'а
/// (Linux от root); без владельца — ничего не меняется.
#[must_use = "права владельца действуют, пока guard жив"]
pub struct AsOwner {
    /// Прежние `fsuid` и `fsgid` потока (переключение было).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    prev: Option<(u32, u32)>,
}

/// Переключает поток на права файловой системы `owner` (`setfsgid`, затем `setfsuid`, каждое —
/// с проверкой повторным вызовом). `None` — ничего не меняется. Не удалось — ошибка, права
/// потока возвращены.
pub fn as_owner(owner: Option<Owner>) -> io::Result<AsOwner> {
    let Some(o) = owner else {
        return Ok(AsOwner { prev: None });
    };
    #[cfg(target_os = "linux")]
    {
        // SAFETY: setfsgid/setfsuid меняют только права файловой системы вызывающего потока и
        // возвращают прежнее значение; повторный вызов с тем же значением возвращает текущее.
        unsafe {
            let prev_gid = libc::setfsgid(o.gid) as u32;
            if libc::setfsgid(o.gid) as u32 != o.gid {
                libc::setfsgid(prev_gid);
                return Err(io::Error::other(format!(
                    "права группы {} для файлов каталога данных не получены (setfsgid)",
                    o.gid
                )));
            }
            let prev_uid = libc::setfsuid(o.uid) as u32;
            if libc::setfsuid(o.uid) as u32 != o.uid {
                libc::setfsuid(prev_uid);
                libc::setfsgid(prev_gid);
                return Err(io::Error::other(format!(
                    "права пользователя {} для файлов каталога данных не получены (setfsuid)",
                    o.uid
                )));
            }
            Ok(AsOwner {
                prev: Some((prev_uid, prev_gid)),
            })
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = o;
        Err(io::Error::other(
            "права владельца каталога данных переключаются только на Linux",
        ))
    }
}

impl Drop for AsOwner {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some((uid, gid)) = self.prev.take() {
            // SAFETY: как в as_owner; возврат прежних прав потока
            unsafe {
                libc::setfsuid(uid);
                libc::setfsgid(gid);
                if libc::setfsuid(uid) as u32 != uid || libc::setfsgid(gid) as u32 != gid {
                    // поток остался с правами владельца — меньшими, чем у root: дальнейшие
                    // операции root (замена файлов) не удадутся и уйдут в откат
                    eprintln!("права файловой системы потока не возвращены (setfsuid {uid})");
                }
            }
        }
    }
}

/// Операция `f` с правами владельца каталога данных (см. [`as_owner`]); переключение не
/// удалось — `f` не выполняется.
pub fn run_as<T>(owner: Option<Owner>, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _g = as_owner(owner)?;
    f()
}

/// Linux от root: `path` (файл или каталог) и каждый каталог на пути к нему — и как записано, и
/// после разрешения ссылок — принадлежат root и закрыты на запись группе и прочим (ссылки — только
/// владелец root). Иначе — причина отказа. Путь — абсолютный.
#[cfg(unix)]
pub fn check_root_owned(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let canon = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let written = path.ancestors().map(|p| (p, false));
    let resolved = canon.ancestors().map(|p| (p, true));
    for (p, follow) in written.chain(resolved) {
        if p.as_os_str().is_empty() {
            continue;
        }
        let m = if follow {
            std::fs::metadata(p)
        } else {
            std::fs::symlink_metadata(p)
        }
        .map_err(|e| format!("{}: {e}", p.display()))?;
        let why = if m.uid() != 0 {
            Some(format!("принадлежит uid {}", m.uid()))
        } else if !m.file_type().is_symlink() && m.mode() & 0o022 != 0 {
            Some(format!(
                "доступен на запись группе или прочим (права {:o})",
                m.mode() & 0o7777
            ))
        } else {
            None
        };
        if let Some(why) = why {
            return Err(format!(
                "{} {why}: помощник обновления от root доверяет конфигурации и каталогу установки, \
                 только если они и все каталоги пути принадлежат root и закрыты на запись группе и \
                 прочим (sudo chown root:root …, sudo chmod go-w …)",
                p.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Не root — переключения нет: владелец не нужен, операция выполняется как есть.
    #[test]
    fn non_root_runs_without_switch() {
        if is_root() {
            return;
        }
        let d = crate::test_util::dir_in_target("update-fsowner");
        assert_eq!(data_owner(&d).unwrap(), None);
        assert_eq!(run_as(None, || Ok(7)).unwrap(), 7);
    }

    /// Каталог, принадлежащий не root (каталог теста), — не доверенный; корень — доверенный.
    #[cfg(unix)]
    #[test]
    fn root_owned_check_rejects_user_dirs() {
        if is_root() {
            return;
        }
        let d = crate::test_util::dir_in_target("update-fsowner-trust");
        let f = d.join("config.toml");
        std::fs::write(&f, "x").unwrap();
        let e = check_root_owned(&f).unwrap_err();
        assert!(e.contains("принадлежит uid"), "{e}");
        assert!(check_root_owned(Path::new("/")).is_ok());
    }
}
