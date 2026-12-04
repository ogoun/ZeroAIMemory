//! Версии клиентов `zam` по машинам (M8.9 §6.1): `AppState::clients`, список `clients` в
//! `GET /admin/update` (§5.4) — кто ещё не обновился.
//!
//! - Запись — по каждому ответу сервера, кроме 401/403 (слой версии в `app.rs`): ключ —
//!   `X-Zam-Machine` (нет или пустое — [`NO_NAME`]), значение — версия и платформа из
//!   `X-Zam-Client` ([`zam_core::version::parse_client_header`]: неверное значение не
//!   учитывается) и время ответа.
//! - Только в памяти процесса, до [`CAPACITY`] машин: новая сверх предела вытесняет ту, что
//!   дольше всех не обращалась. Перезапуск сервера — список наполняется заново по запросам.
//! - Только для показа: доступа и поведения сервера не меняет.
//!
//! **[решение исполнителя M8.9]**: имя машины, негодное для атрибуции (длиннее 128 символов или с
//! управляющими символами, [`zam_core::valid_machine`]), или с невидимыми символами и символами
//! направления письма (U+202E и др., [`zam_core::text::is_invisible`]: подменяют вид имени в
//! списке) не учитывается — а не сводится к «без имени»: такой заголовок шлёт не `zam`, и он не
//! должен перезаписывать запись машин без имени.

use std::num::NonZeroUsize;
use std::sync::{Mutex, PoisonError};

use serde::Serialize;
use zam_store::time::{fmt_ts, now};

/// Предел машин в списке (§6.1).
pub const CAPACITY: usize = 512;

/// Машина без `X-Zam-Machine`.
pub const NO_NAME: &str = "без имени";

/// Машина и её клиент `zam` в последнем учтённом запросе.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientSeen {
    pub machine: String,
    /// Версия клиента без `v` (как её печатает `zam_core::version::Version`).
    pub version: String,
    /// Платформа сборки клиента (`windows-x64|linux-x64`).
    pub platform: String,
    /// Время ответа — UTC с микросекундами, как в остальном API.
    pub last_seen: String,
}

/// Реестр версий клиентов (см. модуль).
#[derive(Debug)]
pub struct ClientRegistry {
    seen: Mutex<lru::LruCache<String, ClientSeen>>,
}

impl Default for ClientRegistry {
    fn default() -> Self {
        Self::with_capacity(CAPACITY)
    }
}

impl ClientRegistry {
    /// Реестр на `cap` машин (не меньше одной).
    pub fn with_capacity(cap: usize) -> Self {
        let cap = NonZeroUsize::new(cap).unwrap_or(NonZeroUsize::MIN);
        ClientRegistry {
            seen: Mutex::new(lru::LruCache::new(cap)),
        }
    }

    /// Учитывает запрос машины `machine` (значение `X-Zam-Machine`) с заголовком клиента
    /// `header` (значение `X-Zam-Client`). Неверный заголовок или имя машины — без записи.
    pub fn note(&self, machine: Option<&str>, header: &str) {
        let Some((version, platform)) = zam_core::version::parse_client_header(header) else {
            return;
        };
        let machine = match machine.map(str::trim).filter(|m| !m.is_empty()) {
            None => NO_NAME.to_string(),
            Some(m) => match zam_core::valid_machine(m.to_string())
                .filter(|m| !m.chars().any(zam_core::text::is_invisible))
            {
                Some(m) => m,
                None => return,
            },
        };
        let seen = ClientSeen {
            machine: machine.clone(),
            version,
            platform,
            last_seen: fmt_ts(now()),
        };
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(machine, seen);
    }

    /// Машины — недавние первыми.
    pub fn list(&self) -> Vec<ClientSeen> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(_, v)| v.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_by_machine_with_eviction() {
        let r = ClientRegistry::with_capacity(2);
        r.note(Some("a"), "zam/0.0.33-m8.9 (windows-x64)");
        r.note(None, "zam/v0.0.32 (linux-x64)");
        r.note(Some("  "), "zam/0.0.31 (linux-x64)");
        // неверные — без записи
        r.note(Some("b"), "curl/8.0");
        r.note(Some("bad\u{7}name"), "zam/1.0.0 (linux-x64)");
        r.note(Some(&"x".repeat(129)), "zam/1.0.0 (linux-x64)");
        // символы направления письма и невидимые (U+202E, U+200B) подменяют вид имени в списке
        r.note(Some("evil\u{202E}exe.cod"), "zam/1.0.0 (linux-x64)");
        r.note(Some("a\u{200B}"), "zam/1.0.0 (linux-x64)");
        let l = r.list();
        assert_eq!(l.len(), 2);
        assert_eq!(
            (l[0].machine.as_str(), l[0].version.as_str()),
            (NO_NAME, "0.0.31")
        );
        assert_eq!(
            (l[1].machine.as_str(), l[1].platform.as_str()),
            ("a", "windows-x64")
        );
        // третья машина вытесняет давнюю («без имени» обращалась позже «a»)
        r.note(Some("c"), "zam/0.0.34 (linux-x64)");
        let names: Vec<_> = r.list().into_iter().map(|c| c.machine).collect();
        assert_eq!(names, ["c", NO_NAME]);
    }
}
