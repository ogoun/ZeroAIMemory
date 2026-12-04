//! Метка недоступности сервера у хуков (M8.9 T10). Соединение не установилось за срок — хост
//! молчит, а не отказал ([`crate::client::CliError::is_connect_timeout`]) — хук пишет в кэш
//! проекта метку [`FILE`] с адресом сервера и временем. Пока метка свежая (моложе [`TTL`]),
//! сетевые хуки делают одну попытку: окно соединения не больше [`CONNECT_MAX`], без повторов при
//! сбое сети, срок ответа прежний. Ответ сервера (кроме 502, 503, 504) снимает метку. Так щедрые
//! сроки хуков не превращаются в ожидание всего бюджета на каждом событии при выключенном
//! сервере. Об установке метки — одна строка в `hooks.log` (на каждом хуке не повторяется).
//!
//! Отказ соединения (служба остановлена, хост жив) метку не ставит: он приходит сразу, и хук
//! повторяет его в своём бюджете — так переживается перезапуск сервера.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::cache::{read_json_file, write_json_file};
use super::journal::Timestamp;
use super::{Env, log_line};
use crate::client::{Reach, Single};

/// Файл метки в кэше проекта.
pub const FILE: &str = "unreachable.json";
/// Срок жизни метки.
pub const TTL: Duration = Duration::from_secs(60);
/// Окно соединения, пока метка свежая.
pub const CONNECT_MAX: Duration = Duration::from_millis(1000);

/// Содержимое метки: адрес сервера и время установки (мс эпохи Unix).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    server: String,
    at_ms: u64,
}

/// Наблюдатель доступности сервера хука ([`Reach`]): метка [`FILE`] в кэше проекта.
#[derive(Debug, Clone)]
pub struct HookReach {
    path: PathBuf,
    server: String,
    log: PathBuf,
    source: &'static str,
}

impl HookReach {
    /// Наблюдатель хука `env` для сервера `server`.
    pub fn new(env: &Env, server: &str) -> HookReach {
        HookReach {
            path: env.cache_dir().join(FILE),
            server: server.to_string(),
            log: env.log_path(),
            source: env.kind.as_str(),
        }
    }

    /// Для [`crate::client::Client::set_reach`].
    pub fn shared(env: &Env, server: &str) -> Arc<dyn Reach> {
        Arc::new(HookReach::new(env, server))
    }

    /// Метка этого сервера моложе [`TTL`].
    pub fn fresh(&self) -> bool {
        self.fresh_at(Timestamp::now().0)
    }

    fn fresh_at(&self, now_ms: u64) -> bool {
        read_json_file::<Mark>(&self.path)
            .ok()
            .flatten()
            .is_some_and(|m| {
                m.server == self.server
                    && now_ms.saturating_sub(m.at_ms) < TTL.as_millis() as u64
                    && m.at_ms <= now_ms.saturating_add(TTL.as_millis() as u64)
            })
    }
}

impl Reach for HookReach {
    fn single(&self) -> Option<Single> {
        self.fresh().then_some(Single {
            connect_max: Some(CONNECT_MAX),
        })
    }

    fn connect_timed_out(&self) {
        let was = self.fresh();
        let mark = Mark {
            server: self.server.clone(),
            at_ms: Timestamp::now().0,
        };
        if write_json_file(&self.path, &mark).is_ok() && !was {
            log_line(
                &self.log,
                self.source,
                &format!(
                    "сервер {} не ответил на соединение: метка недоступности на {} с — хуки \
                     делают одну попытку с окном соединения {} мс",
                    self.server,
                    TTL.as_secs(),
                    CONNECT_MAX.as_millis()
                ),
            );
        }
    }

    fn round_failed(&self) {}

    fn reached(&self) {
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hook::{Agent, Kind};

    fn env(name: &str) -> Env {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-reach")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        Env::new(
            Kind::Prompt,
            Agent::Claude,
            std::time::Instant::now(),
            root.clone(),
            root.join("home"),
        )
    }

    fn log_lines(e: &Env) -> usize {
        std::fs::read_to_string(e.log_path())
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("метка недоступности"))
            .count()
    }

    /// M8.9 T10 (красный шаг): срок соединения ставит метку — одна попытка с окном 1 с и одна
    /// строка в журнал; повторная установка строку не повторяет; ответ сервера снимает метку;
    /// метка другого сервера и старше 60 с не действует.
    #[test]
    fn mark_set_logged_once_and_cleared() {
        let e = env("mark");
        let r = HookReach::new(&e, "http://10.0.0.1:7700");
        assert_eq!(r.single(), None);
        r.connect_timed_out();
        assert_eq!(
            r.single(),
            Some(Single {
                connect_max: Some(Duration::from_millis(1000))
            })
        );
        assert_eq!(log_lines(&e), 1);
        r.connect_timed_out();
        assert_eq!(log_lines(&e), 1, "строка — только при установке");
        let other = HookReach::new(&e, "http://10.0.0.2:7700");
        assert_eq!(other.single(), None, "метка другого сервера");
        let now = Timestamp::now().0;
        assert!(r.fresh_at(now + 59_000));
        assert!(!r.fresh_at(now + 60_000), "TTL 60 с");
        r.round_failed();
        assert!(r.fresh());
        r.reached();
        assert_eq!(r.single(), None);
        assert!(!e.cache_dir().join(FILE).exists());
        r.reached();
    }
}
