//! Метка недоступности сервера у хуков (M8.9 T10; модель — [`crate::client::retry`]). Сервер
//! недоступен ([`Reach::unreachable`]), когда хост не ответил на соединение в полном окне попытки
//! (не меньше [`crate::client::SILENT_MIN`]) или когда каждая попытка круга повторов хука — сбой
//! до отправки (отказ, сброс при соединении, имя не разрешилось) или ответ 502, 503, 504 (за
//! обратным прокси, например Traefik, остановленная служба отвечает так), а круг длился не меньше
//! [`crate::client::ROUND_MIN`]. Тогда хук пишет в кэш проекта метку [`FILE`] с адресом сервера и
//! временем, а в `hooks.log` — строку с причиной («хост не отвечает», «служба не принимает
//! соединения», «служба за прокси не отвечает (502–504)» — если в круге был хоть один такой
//! ответ). Пока метка свежая (моложе [`TTL`]), сетевые хуки делают одну попытку: окно
//! соединения не больше [`CONNECT_MAX`], без повторов при сбое сети, срок ответа прежний. Такая
//! попытка метку не ставит и не продлевает: после [`TTL`] следующий хук снова делает полный круг
//! повторов. Ответ сервера (кроме 502, 503, 504) снимает метку.
//!
//! Так при выключенном сервере щедрые сроки хуков не превращаются в ожидание всего бюджета на
//! каждом событии, а перезапуск сервера при обновлении первый хук ждёт своим кругом повторов
//! (10–30 с; старт доносит `zam hook late`).
//!
//! Строка в журнал — только при установке метки поверх несвежей. Файл метки пишется без замка:
//! два хука, увидевшие недоступность одновременно, могут записать две строки.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::cache::{read_json_file, write_json_file};
use super::journal::Timestamp;
use super::{Env, log_line};
use crate::client::{Down, NoContact, Reach, Single};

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

/// Длительность простыми словами: секунды с одним знаком после запятой.
fn secs(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64()).replace('.', ",")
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

    /// Метка этого сервера моложе [`TTL`]; битый файл — метки нет.
    pub fn fresh(&self) -> bool {
        self.fresh_at(Timestamp::now().0)
    }

    /// [`HookReach::fresh`] на момент `now_ms`: метка из будущего дальше [`TTL`] (часы
    /// переведены назад) — не свежая.
    fn fresh_at(&self, now_ms: u64) -> bool {
        let ttl = TTL.as_millis() as u64;
        read_json_file::<Mark>(&self.path)
            .ok()
            .flatten()
            .is_some_and(|m| {
                m.server == self.server
                    && now_ms.saturating_sub(m.at_ms) < ttl
                    && m.at_ms <= now_ms.saturating_add(ttl)
            })
    }
}

impl Reach for HookReach {
    fn single(&self) -> Option<Single> {
        self.fresh().then_some(Single {
            connect_max: Some(CONNECT_MAX),
        })
    }

    fn unreachable(&self, down: Down) {
        let was = self.fresh();
        let mark = Mark {
            server: self.server.clone(),
            at_ms: Timestamp::now().0,
        };
        if write_json_file(&self.path, &mark).is_ok() && !was {
            let seen = match down.why {
                NoContact::Timeout => {
                    format!("соединение не установилось за {} с", secs(down.after))
                }
                NoContact::Gateway => format!("{} с повторов", secs(down.after)),
                _ => format!("{} с повторов без ответа", secs(down.after)),
            };
            log_line(
                &self.log,
                self.source,
                &format!(
                    "сервер {}: {}, {seen} — метка недоступности на {} с: хуки делают одну \
                     попытку с окном соединения {} мс",
                    self.server,
                    down.why,
                    TTL.as_secs(),
                    CONNECT_MAX.as_millis()
                ),
            );
        }
    }

    fn reached(&self) {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => log_line(
                &self.log,
                self.source,
                &format!("метка недоступности {} не снята: {e}", self.path.display()),
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Client, Retry, Timeouts};
    use crate::cmd::hook::{Agent, Kind};
    use std::time::Instant;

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

    fn log_lines(e: &Env) -> Vec<String> {
        std::fs::read_to_string(e.log_path())
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("метка недоступности"))
            .map(str::to_string)
            .collect()
    }

    fn down(why: NoContact, ms: u64) -> Down {
        Down {
            why,
            after: Duration::from_millis(ms),
        }
    }

    fn mark_at(e: &Env, server: &str, at_ms: u64) {
        let m = Mark {
            server: server.to_string(),
            at_ms,
        };
        write_json_file(&e.cache_dir().join(FILE), &m).unwrap();
    }

    fn mark_of(e: &Env) -> Option<Mark> {
        read_json_file::<Mark>(&e.cache_dir().join(FILE))
            .ok()
            .flatten()
    }

    /// Адрес закрытого порта 127.0.0.1.
    fn closed_port() -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        url
    }

    /// Клиент хука со сроком `ms` и меткой хука `e`.
    fn client(e: &Env, url: &str, ms: u64) -> Client {
        let mut c = Client::with_timeouts(
            url,
            "t",
            None,
            Timeouts::Deadline(Instant::now() + Duration::from_millis(ms)),
        );
        c.set_retry(Retry::Hook);
        c.set_reach(Some(HookReach::shared(e, url)));
        c
    }

    /// M8.9 T10 (красный шаг; ревью T10, B-I1): недоступность ставит метку — одна попытка с окном
    /// 1 с и одна строка в журнал с причиной; повторная установка строку не повторяет; ответ
    /// сервера снимает метку; метка другого сервера и старше 60 с не действует.
    #[test]
    fn mark_set_logged_once_and_cleared() {
        let e = env("mark");
        let r = HookReach::new(&e, "http://10.0.0.1:7700");
        assert_eq!(r.single(), None);
        r.unreachable(down(NoContact::Timeout, 9_900));
        assert_eq!(
            r.single(),
            Some(Single {
                connect_max: Some(Duration::from_millis(1000))
            })
        );
        let lines = log_lines(&e);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains(
                "сервер http://10.0.0.1:7700: хост не отвечает, соединение не установилось за \
                 9,9 с — метка недоступности на 60 с"
            ),
            "{lines:?}"
        );
        r.unreachable(down(NoContact::Refused, 6_000));
        assert_eq!(log_lines(&e).len(), 1, "строка — только при установке");
        let other = HookReach::new(&e, "http://10.0.0.2:7700");
        assert_eq!(other.single(), None, "метка другого сервера");
        let now = Timestamp::now().0;
        assert!(r.fresh_at(now + 59_000));
        assert!(!r.fresh_at(now + 60_000), "TTL 60 с");
        r.reached();
        assert_eq!(r.single(), None);
        assert!(!e.cache_dir().join(FILE).exists());
        r.reached();
        assert_eq!(log_lines(&e).len(), 1, "снятие снятой метки — без строки");
        // причина «служба»
        r.unreachable(down(NoContact::Refused, 5_200));
        let lines = log_lines(&e);
        assert!(
            lines[1].contains(
                "служба не принимает соединения, 5,2 с повторов без ответа — метка \
                 недоступности"
            ),
            "{lines:?}"
        );
        // причина «служба за прокси» (раунд правок 2)
        r.reached();
        r.unreachable(down(NoContact::Gateway, 5_300));
        let lines = log_lines(&e);
        assert!(
            lines[2].contains(
                "сервер http://10.0.0.1:7700: служба за прокси не отвечает (502–504), 5,3 с \
                 повторов — метка недоступности на 60 с"
            ),
            "{lines:?}"
        );
    }

    /// Ревью T10, B-m10: битый файл метки — метки нет; метка из будущего дальше TTL (часы
    /// переведены назад) — не свежая, ближе — свежая.
    #[test]
    fn broken_or_future_mark_is_not_fresh() {
        let e = env("broken");
        let url = "http://10.0.0.1:7700";
        let r = HookReach::new(&e, url);
        std::fs::create_dir_all(e.cache_dir()).unwrap();
        std::fs::write(e.cache_dir().join(FILE), b"{not json").unwrap();
        assert_eq!(r.single(), None);
        let now = Timestamp::now().0;
        mark_at(&e, url, now + 61_000);
        assert!(!r.fresh_at(now), "дальше now + TTL");
        mark_at(&e, url, now + 30_000);
        assert!(r.fresh_at(now));
    }

    /// Ревью T10, B-I1 и A-I1: под меткой — одна попытка с окном не больше 1 с; отказ закрытого
    /// порта метку не продлевает (время установки прежнее) и строки не пишет.
    #[test]
    fn refusal_under_mark_does_not_extend_it() {
        let e = env("under");
        let url = closed_port();
        let at = Timestamp::now().0 - 30_000;
        mark_at(&e, &url, at);
        let t0 = Instant::now();
        let err = client(&e, &url, 8_000).get("/x", &[]).unwrap_err();
        assert!(err.is_network(), "{err}");
        assert!(
            t0.elapsed() < Duration::from_millis(1_900),
            "одна попытка с окном 1 с: {:?}",
            t0.elapsed()
        );
        assert_eq!(mark_of(&e).map(|m| m.at_ms), Some(at), "TTL не продлён");
        assert!(log_lines(&e).is_empty());
    }

    /// Ревью T10, B-I1: круг хука из одних отказов (порт закрыт) не короче 5 с ставит метку с
    /// причиной «служба не принимает соединения»; круг короче — нет. Срок 8,4 с: unix — попытки в
    /// 0; 0,2; 0,7; 1,7; 3,7 и ≈ 5,1 с; Windows (отказ через ≈ 2 с) — круг ≈ 6,7 с. Срок 2 с —
    /// одна попытка.
    #[test]
    fn refused_round_sets_mark() {
        let e = env("round");
        let url = closed_port();
        let err = client(&e, &url, 2_000).get("/x", &[]).unwrap_err();
        assert!(err.is_network(), "{err}");
        assert_eq!(mark_of(&e), None, "короткий круг — не метка");
        let t0 = Instant::now();
        let err = client(&e, &url, 8_400).get("/x", &[]).unwrap_err();
        assert!(err.is_before_send(), "{err}");
        assert!(mark_of(&e).is_some(), "круг {:?} — метка", t0.elapsed());
        let lines = log_lines(&e);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("служба не принимает соединения"),
            "{lines:?}"
        );
    }

    /// Заглушка прокси: на каждое соединение — ответ 503 (служба за прокси остановлена).
    fn proxy_503() -> String {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let mut r = BufReader::new(conn.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                let mut c = conn;
                let _ = c.write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        url
    }

    /// Раунд правок 2 (решение контроллера): за прокси остановленная служба отвечает 503 — круг
    /// хука из таких ответов не короче 5 с ставит метку с причиной «служба за прокси не отвечает
    /// (502–504)»; круг короче — нет; под меткой — одна попытка.
    #[test]
    fn gateway_round_sets_mark() {
        let e = env("gateway");
        let url = proxy_503();
        let err = client(&e, &url, 2_000).get("/x", &[]).unwrap_err();
        assert_eq!(err.http_status(), Some(503));
        assert_eq!(mark_of(&e), None, "короткий круг — не метка");
        let t0 = Instant::now();
        let err = client(&e, &url, 8_400).get("/x", &[]).unwrap_err();
        assert_eq!(err.http_status(), Some(503));
        assert!(mark_of(&e).is_some(), "круг {:?} — метка", t0.elapsed());
        let lines = log_lines(&e);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("служба за прокси не отвечает (502–504)"),
            "{lines:?}"
        );
        let t0 = Instant::now();
        let _ = client(&e, &url, 8_400).get("/x", &[]);
        assert!(
            t0.elapsed() < Duration::from_millis(1_000),
            "под меткой — одна попытка: {:?}",
            t0.elapsed()
        );
    }
}
