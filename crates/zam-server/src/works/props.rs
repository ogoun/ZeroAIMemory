//! Ёмкость сервера модели (M8.10 §3.1) **[решение исполнителя M8.10]**: число слотов llama.cpp
//! `llama-server` — поле `total_slots` ответа `GET <схема>://<хост>:<порт>/props`.
//!
//! - Спрашивается только OpenAI-совместимое подключение в LAN или на петле (то же правило, что
//!   `chat_template_kwargs.enable_thinking` препроцессинга,
//!   [`crate::preprocess::client::call_conn`]); облака и прочие — ёмкость «не ограничена»
//!   (`None`) без запроса ([`point`]).
//! - Кэш на ключ точки ([`PointKey`]) — [`PROPS_TTL`]; неудача (нет `/props`, не 2xx, не JSON, нет
//!   поля, сбой соединения) кэшируется как «неизвестно». Запись старше срока (или её нет)
//!   обновляет вызывающий: препроцессинг — в фоне после аудита `works.model.key_use` своего
//!   запуска ([`refresh_later`]), проба подключения — с ожиданием, после своего аудита
//!   ([`refresh`]).
//! - Запрос — тем же маршрутом и с ключом Vault подключения
//!   ([`super::model::props_blocking`]), срок [`PROPS_TIMEOUT`], в отвязанном потоке
//!   `std::thread` (выход процесса он не держит).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::conn::Prepared;
use super::model::Protocol;
use super::slots::PointKey;
use crate::app::AppState;

/// Срок записи кэша ёмкости.
pub const PROPS_TTL: Duration = Duration::from_secs(600);
/// Срок запроса `/props`.
pub const PROPS_TIMEOUT: Duration = Duration::from_secs(2);
/// Запас ожидания ответа потока запроса сверх [`PROPS_TIMEOUT`].
const PROPS_WAIT_SLACK: Duration = Duration::from_millis(500);

/// Число слотов из ответа `/props`: целое `total_slots` ≥ 1; иначе — `None` («неизвестно»).
pub fn parse_total_slots(body: &Value) -> Option<u32> {
    body.get("total_slots")?
        .as_u64()
        .filter(|n| *n >= 1)
        .and_then(|n| u32::try_from(n).ok())
}

/// Точка подключения, у которой спрашивают `/props`: OpenAI-совместимое подключение не вне LAN;
/// иначе — `None` (ёмкость «не ограничена», запроса нет).
pub fn point(p: &Prepared) -> Option<PointKey> {
    if p.conn.proto() != Some(Protocol::OpenAi) || p.route.external {
        return None;
    }
    PointKey::of(p)
}

/// Запись кэша.
#[derive(Debug, Clone, Copy)]
struct Entry {
    /// Слотов у сервера; `None` — неизвестно.
    slots: Option<u32>,
    /// Когда получено; `None` — ещё не спрашивали.
    at: Option<Instant>,
    /// Номер идущего обновления ([`PropsCache::begin`]); `None` — не идёт.
    refreshing: Option<u64>,
}

/// Записи и счётчик номеров обновлений.
#[derive(Debug, Default)]
struct Inner {
    map: HashMap<PointKey, Entry>,
    next: u64,
}

/// Кэш ёмкости точек (общий у процесса — [`super::slots::CallSlots::props`]).
#[derive(Debug, Clone, Default)]
pub struct PropsCache {
    inner: Arc<Mutex<Inner>>,
}

/// Идущее обновление точки ([`PropsCache::begin`]). Уничтожение без итога — проба брошена
/// (вкладку закрыли), поток запроса упал — снимает флаг «обновление идёт»: следующая справка
/// обновит ёмкость сама. Флаг более позднего обновления той же точки не трогает.
struct Refreshing {
    cache: PropsCache,
    key: PointKey,
    id: u64,
}

impl Drop for Refreshing {
    fn drop(&mut self) {
        let mut g = self.cache.lock();
        if let Some(e) = g.map.get_mut(&self.key)
            && e.refreshing == Some(self.id)
        {
            e.refreshing = None;
        }
    }
}

/// Ёмкость точки из кэша ([`capacity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    /// Слотов у сервера модели; `None` — неизвестно или не ограничена.
    pub slots: Option<u32>,
    /// Записи нет или она старше [`PROPS_TTL`], и обновление не идёт: вызывающий обновляет.
    pub stale: bool,
}

impl PropsCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ёмкость точки `key` на момент `now`.
    pub fn lookup_at(&self, key: &PointKey, now: Instant) -> Capacity {
        match self.lock().map.get(key) {
            None => Capacity {
                slots: None,
                stale: true,
            },
            Some(e) => Capacity {
                slots: e.slots,
                stale: e.refreshing.is_none()
                    && e.at
                        .is_none_or(|at| now.saturating_duration_since(at) >= PROPS_TTL),
            },
        }
    }

    /// Ночь не начинает обновление и не опирается на старое число мест,
    /// даже если справка уже обновляет запись в соседнем потоке.
    pub(super) fn night_capacity(&self, key: &PointKey, now: Instant) -> u32 {
        self.lock()
            .map
            .get(key)
            .filter(|e| {
                e.at.is_some_and(|at| now.saturating_duration_since(at) < PROPS_TTL)
            })
            .and_then(|e| e.slots)
            .unwrap_or(1)
    }

    /// Начать обновление точки: страж обновления; `None` — уже идёт.
    fn begin(&self, key: &PointKey) -> Option<Refreshing> {
        let mut g = self.lock();
        let id = g.next;
        g.next += 1;
        let e = g.map.entry(key.clone()).or_insert(Entry {
            slots: None,
            at: None,
            refreshing: None,
        });
        if e.refreshing.is_some() {
            return None;
        }
        e.refreshing = Some(id);
        Some(Refreshing {
            cache: self.clone(),
            key: key.clone(),
            id,
        })
    }

    /// Итог запроса (`None` — неизвестно) на момент `now`; обновление закончено.
    pub fn store_at(&self, key: &PointKey, slots: Option<u32>, now: Instant) {
        self.lock().map.insert(
            key.clone(),
            Entry {
                slots,
                at: Some(now),
                refreshing: None,
            },
        );
    }

    /// Записей в кэше (тесты).
    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    /// Кэш пуст (тесты).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Ёмкость точки подключения `p` из кэша процесса (без запроса): облако и не OpenAI —
/// «не ограничена», без обновления. Без пользователя и без своего аудита: устаревшую запись
/// вызывающий обновляет после аудита `key_use` своего запуска ([`refresh_later`]) **[решение
/// исполнителя M8.10]**.
pub fn capacity(st: &AppState, p: &Prepared) -> Capacity {
    match point(p) {
        None => Capacity {
            slots: None,
            stale: false,
        },
        Some(k) => st.model_calls.props().lookup_at(&k, Instant::now()),
    }
}

/// Запрос `/props` и разбор — в отвязанном потоке; итог — в `done`. Поток не запустился —
/// `false` (`done` не вызывается).
fn spawn_fetch(p: &Prepared, done: impl FnOnce(Option<u32>) + Send + 'static) -> bool {
    let (conn, route, key) = (p.conn.clone(), p.route.clone(), p.key_clone());
    let spawned = std::thread::Builder::new()
        .name("works-model-props".into())
        .spawn(move || {
            let v = super::model::props_blocking(
                &conn,
                &route,
                key.as_ref().map(|k| k.as_str()),
                PROPS_TIMEOUT,
            );
            done(v.as_ref().and_then(parse_total_slots));
        });
    match spawned {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(error = %e, "внутренние работы: поток запроса /props не запустился");
            false
        }
    }
}

/// Фоновое обновление ёмкости точки `p` (препроцессинг — после аудита `key_use` своего запуска):
/// без ожидания; уже идёт или точка не спрашивается — ничего. Поток не запустился или упал —
/// страж снимает флаг, обновит следующая справка.
pub fn refresh_later(cache: &PropsCache, p: &Prepared) {
    let Some(key) = point(p) else {
        return;
    };
    let Some(guard) = cache.begin(&key) else {
        return;
    };
    let c = cache.clone();
    spawn_fetch(p, move |slots| {
        c.store_at(&guard.key, slots, Instant::now());
        drop(guard);
    });
}

/// Обновление ёмкости точки `p` с ожиданием (проба подключения — после своего аудита
/// `key_use`): итог запроса, он же — в кэше; точка не спрашивается — `None` без запроса.
pub async fn refresh(cache: &PropsCache, p: &Prepared) -> Option<u32> {
    let key = point(p)?;
    // проба брошена до итога — страж снимает флаг (идёт фоновое — проба спрашивает всё равно)
    let _guard = cache.begin(&key);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let slots = if spawn_fetch(p, move |slots| {
        let _ = tx.send(slots);
    }) {
        tokio::time::timeout(PROPS_TIMEOUT + PROPS_WAIT_SLACK, rx)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    } else {
        None
    };
    cache.store_at(&key, slots, Instant::now());
    slots
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::works::egress::{BaseUrl, Reach, Route};

    fn route(host: &str, addr: &str, external: bool) -> Route {
        Route {
            base: BaseUrl {
                scheme: "http".into(),
                host: host.into(),
                port: 8080,
                path: "/v1".into(),
            },
            addrs: vec![addr.parse().unwrap()],
            reach: if external {
                Reach::External
            } else {
                Reach::Lan
            },
            external,
        }
    }

    /// `total_slots` — целое ≥ 1; ноль, отрицательное, дробное, строка, нет поля, не объект —
    /// «неизвестно».
    #[test]
    fn parse_total_slots() {
        assert_eq!(
            super::parse_total_slots(&json!({"total_slots": 4})),
            Some(4)
        );
        assert_eq!(
            super::parse_total_slots(&json!({"total_slots": 1, "n_ctx": 8192})),
            Some(1)
        );
        for bad in [
            json!({"total_slots": 0}),
            json!({"total_slots": -1}),
            json!({"total_slots": 1.5}),
            json!({"total_slots": "4"}),
            json!({"total_slots": null}),
            json!({"total_slots": 1_u64 << 40}),
            json!({"default_generation_settings": {}}),
            json!([1, 2]),
            json!("total_slots"),
        ] {
            assert_eq!(super::parse_total_slots(&bad), None, "{bad}");
        }
    }

    /// Неудача кэшируется как «неизвестно» на 10 мин: до срока обновлять не надо, после —
    /// надо, пока обновление идёт — не надо второй раз; итог обновления заменяет запись.
    /// Облако и не OpenAI не спрашиваются: точки нет, кэш не тронут, запроса нет.
    #[tokio::test]
    async fn unknown_cached_10min_cloud_not_asked() {
        let cache = PropsCache::default();
        let lan = Prepared::for_test(
            "openai",
            "qwen",
            route("192.168.0.117", "192.168.0.117:8080", false),
        );
        let key = point(&lan).expect("OpenAI в LAN спрашивается");
        let t0 = Instant::now();
        assert_eq!(
            cache.lookup_at(&key, t0),
            Capacity {
                slots: None,
                stale: true
            }
        );
        cache.store_at(&key, None, t0);
        let at = |s| t0 + Duration::from_secs(s);
        assert_eq!(
            cache.lookup_at(&key, at(599)),
            Capacity {
                slots: None,
                stale: false
            }
        );
        assert_eq!(
            cache.lookup_at(&key, at(600)),
            Capacity {
                slots: None,
                stale: true
            }
        );
        let guard = cache.begin(&key).expect("обновление начато");
        assert!(cache.begin(&key).is_none(), "обновление уже идёт");
        assert!(!cache.lookup_at(&key, at(700)).stale);
        cache.store_at(&key, Some(4), at(700));
        drop(guard);
        assert_eq!(
            cache.lookup_at(&key, at(1299)),
            Capacity {
                slots: Some(4),
                stale: false
            }
        );
        assert_eq!(
            cache.lookup_at(&key, at(1300)),
            Capacity {
                slots: Some(4),
                stale: true
            }
        );
        assert_eq!(cache.night_capacity(&key, at(1299)), 4);
        assert_eq!(cache.night_capacity(&key, at(1300)), 1);
        let guard = cache.begin(&key).unwrap();
        assert_eq!(cache.night_capacity(&key, at(1301)), 1);
        drop(guard);
        // облако и Anthropic: точки нет — ни записи, ни запроса
        let cloud = Prepared::for_test(
            "openai",
            "gpt",
            route("api.example.com", "203.0.113.7:8080", true),
        );
        let anthropic = Prepared::for_test(
            "anthropic",
            "claude",
            route("192.168.0.117", "192.168.0.117:8080", false),
        );
        let other = PropsCache::default();
        for p in [&cloud, &anthropic] {
            assert_eq!(point(p), None);
            refresh_later(&other, p);
            assert_eq!(refresh(&other, p).await, None);
        }
        assert!(other.is_empty());
    }

    /// Обновление брошено без итога (проба отменена, поток упал) — страж снимает флаг «идёт»:
    /// запись снова устаревшая, следующая справка обновит сама. Страж старого обновления флаг
    /// более позднего не снимает.
    #[test]
    fn abandoned_refresh_clears_flag() {
        let cache = PropsCache::default();
        let p = Prepared::for_test(
            "openai",
            "qwen",
            route("192.168.0.117", "192.168.0.117:8080", false),
        );
        let key = point(&p).unwrap();
        let t0 = Instant::now();
        let g = cache.begin(&key).expect("первое обновление");
        assert!(cache.begin(&key).is_none());
        assert!(!cache.lookup_at(&key, t0).stale, "обновление идёт");
        drop(g);
        assert_eq!(
            cache.lookup_at(&key, t0),
            Capacity {
                slots: None,
                stale: true
            },
            "флаг снят"
        );
        // итог первого записан раньше его стража, второе уже идёт — страж первого его не снимает
        let g1 = cache.begin(&key).unwrap();
        cache.store_at(&key, Some(2), t0);
        let g2 = cache.begin(&key).expect("после итога — новое обновление");
        drop(g1);
        assert!(cache.begin(&key).is_none(), "второе обновление ещё идёт");
        assert_eq!(cache.lookup_at(&key, t0).slots, Some(2));
        drop(g2);
        assert!(cache.begin(&key).is_some());
    }
}
