//! Векторы единиц кандидатов проверки похожих (волна исправлений M8.10; замер владельца
//! i:01M95Z6BT9EQ4BEBDQZ1NSE87R: на настоящих файлах памяти запрос шёл 64–73 с, повтор того же
//! тела — 0,5 с: время уходило на признак «единицы» — до [`super::features::UNITS_MAX`]
//! фрагментов на кандидата-правило или заметку, `embed_query` по одному, общий LRU эмбеддера на
//! 1024 запроса, а клиент рвал запрос по сроку, и сервер досчитывал брошенное).
//!
//! - **Кэш** [`UnitCache`] (`AppState::similar_units`): векторы единиц по (узел, ревизия) —
//!   соседние записи одного переноса находят те же заметки и правила; ёмкость —
//!   [`CACHE_UNITS`] векторов (вытесняются давно не нужные узлы). Новая ревизия узла — новая
//!   запись кэша, прежняя уходит по сроку давности.
//! - **Счёт** — по одному `embed_query` на единицу, которой нет в кэше: пакетный путь эмбеддера
//!   (`embed_queries`, паддинг батча) даёт не те же векторы, что одиночный, а пороги калибровки
//!   сняты на одиночных **[решение исполнителя волны M8.10]**; одинаковая единица у разных
//!   кандидатов считается один раз. Кандидаты — в порядке вызывающего (сильнейшие первыми).
//! - **Бюджет** [`UNITS_BUDGET`]: после срока единицы не считаются — у оставшихся кандидатов
//!   признака нет (то, что уже в кэше, отдаётся), вызывающий не пишет `units` в `checks`, вердикт
//!   — по остальным признакам. Запрос брошен клиентом ([`Abandon`]) — счёт останавливается на
//!   следующей единице, а не досчитывается.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;
use zam_core::Id;

/// Срок признака «единицы» одного запроса: дальше — без него.
pub const UNITS_BUDGET: Duration = Duration::from_secs(10);
/// Векторов единиц в кэше — не больше (bge-m3: 1024 числа, 4 КиБ на вектор — до 32 МиБ; узлов
/// одного переноса памяти — сотни, по десятку-другому единиц).
pub const CACHE_UNITS: usize = 8192;

/// Вектор единицы.
pub type UnitVec = Arc<Vec<f32>>;

/// Кандидат на признак: узел и его ревизия (ключ кэша) и единицы ([`super::features::units`]).
#[derive(Debug, Clone)]
pub struct UnitJob {
    pub node: (Id, i64),
    pub units: Vec<String>,
}

/// Итог счёта: у каждого задания — векторы его единиц (`None` — срок или отмена до счёта
/// недостающих), `complete` — все задания с векторами, `embedded` — вызовов эмбеддера.
#[derive(Debug, Default)]
pub struct UnitsOut {
    pub vecs: Vec<Option<Vec<(String, UnitVec)>>>,
    pub complete: bool,
    pub embedded: usize,
}

/// Кэш векторов единиц по (узел, ревизия) с вытеснением давно не нужных узлов (см. модуль).
pub struct UnitCache {
    inner: Mutex<CacheInner>,
}

struct CacheInner {
    lru: LruCache<(Id, i64), HashMap<String, UnitVec>>,
    units: usize,
    cap: usize,
}

impl UnitCache {
    /// Кэш на `cap` векторов (не меньше одного).
    pub fn new(cap: usize) -> UnitCache {
        UnitCache {
            inner: Mutex::new(CacheInner {
                lru: LruCache::unbounded(),
                units: 0,
                cap: cap.max(1),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Векторы единиц `units` узла `key`, что есть в кэше (узел становится свежим).
    fn get(&self, key: (Id, i64), units: &[String]) -> HashMap<String, UnitVec> {
        let mut g = self.lock();
        let Some(m) = g.lru.get(&key) else {
            return HashMap::new();
        };
        units
            .iter()
            .filter_map(|u| m.get(u).map(|v| (u.clone(), v.clone())))
            .collect()
    }

    /// Кладёт векторы `vecs` узла `key`; сверх ёмкости — вытесняет давно не нужные узлы (сам
    /// `key` — последним).
    fn put(&self, key: (Id, i64), vecs: Vec<(String, UnitVec)>) {
        let mut g = self.lock();
        let g = &mut *g;
        let mut added = 0usize;
        {
            let m = g.lru.get_or_insert_mut(key, HashMap::new);
            for (u, v) in vecs {
                if m.insert(u, v).is_none() {
                    added += 1;
                }
            }
        }
        g.units += added;
        while g.units > g.cap {
            let Some((_, m)) = g.lru.pop_lru() else {
                g.units = 0;
                break;
            };
            g.units = g.units.saturating_sub(m.len());
        }
    }

    /// Векторов в кэше (тесты).
    pub fn len(&self) -> usize {
        self.lock().units
    }

    /// Кэш пуст (тесты).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for UnitCache {
    fn default() -> Self {
        UnitCache::new(CACHE_UNITS)
    }
}

impl std::fmt::Debug for UnitCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnitCache")
            .field("units", &self.len())
            .finish_non_exhaustive()
    }
}

/// Отметка «запрос брошен»: обработчик держит [`AbandonGuard`]; клиент оборвал запрос — axum
/// бросает будущее обработчика, страж ставит отметку, счёт в блокирующем потоке её видит.
#[derive(Debug, Clone, Default)]
pub struct Abandon(Arc<AtomicBool>);

impl Abandon {
    /// Отметка и страж, который ставит её при выходе из обработчика.
    pub fn new() -> (Abandon, AbandonGuard) {
        let a = Abandon::default();
        let g = AbandonGuard(a.clone());
        (a, g)
    }

    /// Запрос брошен (или обработчик уже вышел).
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Страж [`Abandon`]: при `drop` ставит отметку.
#[derive(Debug)]
pub struct AbandonGuard(Abandon);

impl Drop for AbandonGuard {
    fn drop(&mut self) {
        (self.0).0.store(true, Ordering::Release);
    }
}

/// Векторы единиц заданий `jobs` (см. модуль): из кэша `cache`, недостающие — `embed` по одному
/// до срока `until` и пока запрос не брошен (`stop`); посчитанное кладётся в кэш. Сбой эмбеддера
/// — ошибка (вызывающий — без признака и `degraded`).
pub fn unit_vectors<E>(
    jobs: &[UnitJob],
    cache: &UnitCache,
    embed: &mut dyn FnMut(&str) -> Result<Vec<f32>, E>,
    until: Instant,
    stop: &Abandon,
) -> Result<UnitsOut, E> {
    let mut out = UnitsOut {
        vecs: Vec::with_capacity(jobs.len()),
        complete: true,
        embedded: 0,
    };
    // посчитанное этим запросом: одинаковая единица у разных кандидатов — один вызов
    let mut fresh: HashMap<String, UnitVec> = HashMap::new();
    let mut late = false;
    for job in jobs {
        let mut have = cache.get(job.node, &job.units);
        let mut added: Vec<(String, UnitVec)> = Vec::new();
        let mut cut = false;
        for u in &job.units {
            if have.contains_key(u) {
                continue;
            }
            if let Some(v) = fresh.get(u) {
                have.insert(u.clone(), v.clone());
                added.push((u.clone(), v.clone()));
                continue;
            }
            if late || Instant::now() >= until || stop.is_set() {
                late = true;
                cut = true;
                break;
            }
            let v: UnitVec = Arc::new(embed(u)?);
            out.embedded += 1;
            fresh.insert(u.clone(), v.clone());
            have.insert(u.clone(), v.clone());
            added.push((u.clone(), v));
        }
        if !added.is_empty() {
            cache.put(job.node, added);
        }
        if cut {
            out.complete = false;
            out.vecs.push(None);
            continue;
        }
        out.vecs.push(Some(
            job.units
                .iter()
                .filter_map(|u| have.get(u).map(|v| (u.clone(), v.clone())))
                .collect(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(node: Id, rev: i64, units: &[&str]) -> UnitJob {
        UnitJob {
            node: (node, rev),
            units: units.iter().map(|u| u.to_string()).collect(),
        }
    }

    /// Вектор-«отпечаток» единицы: длина текста.
    fn vec_of(u: &str) -> Vec<f32> {
        vec![u.len() as f32]
    }

    /// Волна исправлений M8.10: повторный запрос с теми же кандидатами эмбеддер не зовёт —
    /// векторы из кэша (те же); одинаковая единица у двух кандидатов — один вызов; новая ревизия
    /// узла — счёт заново.
    #[test]
    fn cache_serves_repeat_without_embedder() {
        let cache = UnitCache::new(100);
        let (a, b) = (Id::new(), Id::new());
        let jobs = [
            job(a, 1, &["первая единица текста", "общая единица двух"]),
            job(b, 3, &["общая единица двух", "своя единица b"]),
        ];
        let far = Instant::now() + Duration::from_secs(3600);
        let calls = std::cell::Cell::new(0usize);
        let mut embed = |u: &str| -> Result<Vec<f32>, ()> {
            calls.set(calls.get() + 1);
            Ok(vec_of(u))
        };
        let first = unit_vectors(&jobs, &cache, &mut embed, far, &Abandon::default()).unwrap();
        assert!(first.complete);
        assert_eq!(first.embedded, 3, "общая единица — один вызов");
        assert_eq!(calls.get(), 3);
        assert_eq!(cache.len(), 4, "у каждого узла — свои записи");
        let again = unit_vectors(&jobs, &cache, &mut embed, far, &Abandon::default()).unwrap();
        assert_eq!(again.embedded, 0, "повтор — без эмбеддера");
        assert_eq!(calls.get(), 3);
        assert!(again.complete);
        for (x, y) in first.vecs.iter().zip(&again.vecs) {
            let (x, y) = (x.as_ref().unwrap(), y.as_ref().unwrap());
            assert_eq!(x.len(), y.len());
            for ((ux, vx), (uy, vy)) in x.iter().zip(y) {
                assert_eq!((ux, vx.as_slice()), (uy, vy.as_slice()));
            }
        }
        // новая ревизия узла — счёт заново
        let next = unit_vectors(
            &[job(a, 2, &["первая единица текста"])],
            &cache,
            &mut embed,
            far,
            &Abandon::default(),
        )
        .unwrap();
        assert_eq!(next.embedded, 1);
    }

    /// Волна исправлений M8.10: срок соблюдается — после срока эмбеддер не зовётся, у
    /// оставшихся кандидатов признака нет (`None`), итог неполный; то, что уже в кэше, отдаётся и
    /// после срока. Брошенный запрос — счёт сразу останавливается.
    #[test]
    fn budget_and_abandon_stop_counting() {
        let cache = UnitCache::new(100);
        let ids: Vec<Id> = (0..4).map(|_| Id::new()).collect();
        let cached = job(ids[3], 1, &["единица из кэша уже"]);
        let far = Instant::now() + Duration::from_secs(3600);
        let mut ok = |u: &str| -> Result<Vec<f32>, ()> { Ok(vec_of(u)) };
        unit_vectors(
            std::slice::from_ref(&cached),
            &cache,
            &mut ok,
            far,
            &Abandon::default(),
        )
        .unwrap();
        // подставной медленный эмбеддер: первые две единицы — сразу, третья — 1,5 с при сроке 1 с
        let jobs = [
            job(ids[0], 1, &["единица номер один", "единица номер два"]),
            job(ids[1], 1, &["единица номер три", "единица номер четыре"]),
            job(ids[2], 1, &["единица номер пять", "единица номер шесть"]),
            cached,
        ];
        let mut calls = 0usize;
        let mut slow = |u: &str| -> Result<Vec<f32>, ()> {
            calls += 1;
            if calls == 3 {
                std::thread::sleep(Duration::from_millis(1500));
            }
            Ok(vec_of(u))
        };
        let t0 = Instant::now();
        let out = unit_vectors(
            &jobs,
            &cache,
            &mut slow,
            t0 + Duration::from_secs(1),
            &Abandon::default(),
        )
        .unwrap();
        assert!(!out.complete);
        assert_eq!(calls, 3, "после срока эмбеддер не зовётся");
        assert_eq!(out.embedded, 3);
        assert!(out.vecs[0].is_some(), "первый кандидат успел");
        assert!(out.vecs[1].is_none(), "четвёртая единица — после срока");
        assert!(out.vecs[2].is_none(), "после срока — без признака");
        // посчитанная до срока единица второго кандидата — в кэше
        assert_eq!(cache.len(), 4);
        assert_eq!(
            out.vecs[3].as_ref().map(Vec::len),
            Some(1),
            "из кэша — и после срока"
        );
        // брошенный запрос: ни одного вызова
        let (stop, guard) = Abandon::new();
        drop(guard);
        let mut never = |_: &str| -> Result<Vec<f32>, ()> { panic!("запрос брошен") };
        let out = unit_vectors(
            &[job(Id::new(), 1, &["совсем новая единица"])],
            &cache,
            &mut never,
            far,
            &stop,
        )
        .unwrap();
        assert!(!out.complete && out.vecs[0].is_none() && out.embedded == 0);
    }

    /// Ёмкость: сверх неё вытесняются давно не нужные узлы.
    #[test]
    fn cache_evicts_oldest_nodes() {
        let cache = UnitCache::new(3);
        let (a, b) = (Id::new(), Id::new());
        let far = Instant::now() + Duration::from_secs(3600);
        let mut ok = |u: &str| -> Result<Vec<f32>, ()> { Ok(vec_of(u)) };
        let stop = Abandon::default();
        unit_vectors(
            &[job(a, 1, &["a один", "a два"])],
            &cache,
            &mut ok,
            far,
            &stop,
        )
        .unwrap();
        unit_vectors(
            &[job(b, 1, &["b один", "b два"])],
            &cache,
            &mut ok,
            far,
            &stop,
        )
        .unwrap();
        assert_eq!(cache.len(), 2, "узел a вытеснен");
        let again = unit_vectors(
            &[job(b, 1, &["b один", "b два"])],
            &cache,
            &mut ok,
            far,
            &stop,
        )
        .unwrap();
        assert_eq!(again.embedded, 0);
        let a_again = unit_vectors(
            &[job(a, 1, &["a один", "a два"])],
            &cache,
            &mut ok,
            far,
            &stop,
        )
        .unwrap();
        assert_eq!(a_again.embedded, 2);
    }
}
