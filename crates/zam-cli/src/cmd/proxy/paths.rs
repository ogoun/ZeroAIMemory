//! Каталог посредника памяти `~/.zeroaimemory/proxy/` и журнал `~/.zeroaimemory/logs/proxy.log`
//! (M9.1 §10.3).
//!
//! - [`ProxyPaths`] — пути всех файлов посредника от домашнего каталога: ключ установки, включённые
//!   агенты, `run.json`, блокировки, аварийный возврат, регистрации, состояние сессий, спул.
//! - [`hex16`] — имя файла сессии в `reg/`, `sessions/`, `spool/`: первые 16 hex-символов
//!   `blake3("<агент>:<id сессии>")`.
//! - [`try_lock_file`] — исключительная блокировка файла без ожидания (`File::try_lock`, как
//!   `update.lock`): `serve.lock` здесь, `run.lock` — у надзирателя (задача 10).
use std::fs::File;
use std::path::{Path, PathBuf};

/// Пути посредника от домашнего каталога пользователя.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyPaths {
    /// `<home>/.zeroaimemory/proxy`.
    pub root: PathBuf,
}

impl ProxyPaths {
    pub fn new(home: &Path) -> ProxyPaths {
        ProxyPaths {
            root: home.join(".zeroaimemory").join("proxy"),
        }
    }

    /// Ключ установки (32 hex-символа).
    pub fn key(&self) -> PathBuf {
        self.root.join("key")
    }

    /// Включённые агенты и прежние значения их настроек.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 2"))]
    pub fn agents(&self) -> PathBuf {
        self.root.join("agents.json")
    }

    /// pid надзирателя и `serve`, порт, версия, время запуска.
    pub fn run_json(&self) -> PathBuf {
        self.root.join("run.json")
    }

    /// Блокировка единственного надзирателя `zam proxy run`.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 10"))]
    pub fn run_lock(&self) -> PathBuf {
        self.root.join("run.lock")
    }

    /// Блокировка единственного `zam proxy serve`.
    pub fn serve_lock(&self) -> PathBuf {
        self.root.join("serve.lock")
    }

    /// Причина аварийного возврата агентов на прямой путь.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 10"))]
    pub fn failed(&self) -> PathBuf {
        self.root.join("failed.json")
    }

    /// `failed.json` после обработки хуком.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 10"))]
    pub fn failed_handled(&self) -> PathBuf {
        self.root.join("failed.handled.json")
    }

    /// Регистрации сессий `reg/<hex16>.json`.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 6"))]
    pub fn reg_dir(&self) -> PathBuf {
        self.root.join("reg")
    }

    /// Состояние сессий `sessions/<hex16>.json`.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 5"))]
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    /// Неотправленные шаги `spool/<hex16>.jsonl`.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 6"))]
    pub fn spool_dir(&self) -> PathBuf {
        self.root.join("spool")
    }

    /// Журнал `~/.zeroaimemory/logs/proxy.log` (рядом с `hooks.log` пользователя).
    pub fn log(&self) -> PathBuf {
        self.root
            .parent()
            .unwrap_or(&self.root)
            .join("logs")
            .join("proxy.log")
    }
}

/// Имя файла сессии: первые 16 hex-символов `blake3("<агент>:<id сессии>")` (M9.1 §10.3).
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задачи 5 и 6"))]
pub fn hex16(agent: &str, session_id: &str) -> String {
    blake3::hash(format!("{agent}:{session_id}").as_bytes()).to_hex()[..16].to_string()
}

/// Исключительная блокировка файла `path` без ожидания (каталог создаётся): свободна — `Ok(Some)`,
/// открытый файл (блокировка держится, пока он открыт); занята другим процессом — `Ok(None)`; файл
/// не открывается — `Err`. Содержимое файла не читается; на Unix права `0600`.
pub fn try_lock_file(path: &Path) -> std::io::Result<Option<File>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let f = o.open(path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §10.3: `hex16` — 16 hex-символов в нижнем регистре, одно значение на агента и сессию; другой
    /// агент с той же сессией — другое имя.
    #[test]
    fn hex16_stable() {
        let a = hex16("codex", "s1");
        assert_eq!(a.len(), 16, "{a}");
        assert!(
            a.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{a}"
        );
        assert_eq!(a, hex16("codex", "s1"));
        assert_eq!(
            a,
            blake3::hash(b"codex:s1").to_hex()[..16].to_string(),
            "blake3(\"<агент>:<сессия>\")"
        );
        assert_ne!(a, hex16("claude-code", "s1"));
    }

    /// Пути — от `<home>/.zeroaimemory`: файлы посредника в `proxy/`, журнал — в `logs/`.
    #[test]
    fn paths_layout() {
        let home = Path::new("h");
        let p = ProxyPaths::new(home);
        let z = home.join(".zeroaimemory");
        let d = z.join("proxy");
        assert_eq!(p.root, d);
        for (got, name) in [
            (p.key(), "key"),
            (p.agents(), "agents.json"),
            (p.run_json(), "run.json"),
            (p.run_lock(), "run.lock"),
            (p.serve_lock(), "serve.lock"),
            (p.failed(), "failed.json"),
            (p.failed_handled(), "failed.handled.json"),
            (p.reg_dir(), "reg"),
            (p.sessions_dir(), "sessions"),
            (p.spool_dir(), "spool"),
        ] {
            assert_eq!(got, d.join(name));
        }
        assert_eq!(p.log(), z.join("logs").join("proxy.log"));
    }
}
