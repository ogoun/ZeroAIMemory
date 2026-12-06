//! Слоты обращений к подключённой модели (§6.2 п. 7; M8.10 §3.1): две полосы и реестр идущих
//! обращений по конечной точке.
//!
//! - **Полосы** ([`Lane`], [`CallSlots`]): фоновая (`[works] max_parallel`) — ночь, ручной
//!   запуск, «Объяснить», проверка подключения внутренних работ; интерактивная (`[works]
//!   preprocess_parallel`) — справка препроцессинга запроса и проверка его подключения. Предел
//!   полосы меняет администратор без перезапуска; снижение при занятых слотах гасится при их
//!   возврате ([`ModelSlot`]).
//! - **Реестр точек** ([`PointKey`], [`PointGuard`]): идущие обращения обеих полос по схеме,
//!   закреплённому адресу и модели; при известной ёмкости сервера модели ([`super::props`])
//!   препроцессинг ждёт место на точке ([`CallSlots::enter_within`]).
//! - Слот берут исполнитель пакета и проверка подключения ([`super::exec::slot`],
//!   [`super::exec::slot_in`]) и препроцессинг (`preprocess::client`, интерактивная полоса не
//!   дольше своего срока ожидания); запись в реестре делает вызов ([`super::exec::call`]) или
//!   вызывающий до него ([`super::exec::call_in`]).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zam_core::Id;

use super::conn::Prepared;

/// Полоса слотов обращений к модели (M8.10 §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Фоновая — `[works] max_parallel`: ночь, ручной запуск, «Объяснить», проверка подключения
    /// внутренних работ.
    Background,
    /// Интерактивная — `[works] preprocess_parallel`: справка препроцессинга запроса и проверка
    /// подключения препроцессинга.
    Interactive,
}

/// Слоты обращений к модели (§6.2 п. 7; M8.10 §3.1): две полосы — фоновая (не больше
/// `max_parallel` на сервер) и интерактивная (не больше `preprocess_parallel`), у пользователя —
/// одно обращение работ (замок держится всё выполнение пакета или проверку подключения;
/// препроцессинг его не берёт, M8.4). Предел каждой полосы меняет администратор без перезапуска
/// ([`CallSlots::resize`], [`CallSlots::resize_interactive`], M7.6 §9.9): рост — новые
/// разрешения сразу, снижение — свободные изымаются сразу, занятые — когда их вернут идущие
/// обращения (долг [`SlotsCap::debt`]).
///
/// Реестр идущих обращений по конечной точке ([`PointKey`]; M8.10 §3.1): обращение обеих полос
/// записано в нём на время запроса ([`CallSlots::enter`], [`super::exec::call`]); обращения к
/// другому хосту или модели друг друга не учитывают. Ёмкость точки — [`super::props`] (кэш —
/// [`CallSlots::props`]).
pub struct CallSlots {
    background: LaneSlots,
    interactive: LaneSlots,
    users: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
    points: Arc<Points>,
    props: super::props::PropsCache,
}

/// Действующий предел слотов полосы и долг снижения.
#[derive(Debug, Default)]
struct SlotsCap {
    /// Предел полосы (`max_parallel` или `preprocess_parallel`).
    cap: usize,
    /// Разрешений ещё изъять: были заняты, когда предел снизили.
    debt: usize,
}

/// Семафор полосы и её предел с долгом снижения.
struct LaneSlots {
    sem: Arc<tokio::sync::Semaphore>,
    cap: Arc<Mutex<SlotsCap>>,
}

impl LaneSlots {
    fn new(limit: u32) -> LaneSlots {
        let n = usize::try_from(limit.max(1)).unwrap_or(1);
        LaneSlots {
            sem: Arc::new(tokio::sync::Semaphore::new(n)),
            cap: Arc::new(Mutex::new(SlotsCap { cap: n, debt: 0 })),
        }
    }

    /// Новый предел: рост гасит долг, остаток — новые разрешения; снижение изымает свободные, а
    /// занятые — долгом при возврате.
    fn resize(&self, limit: u32) {
        let n = usize::try_from(limit.max(1)).unwrap_or(1);
        let mut c = self.cap.lock().unwrap_or_else(|e| e.into_inner());
        if n > c.cap {
            let mut add = n - c.cap;
            let pay = add.min(c.debt);
            c.debt -= pay;
            add -= pay;
            self.sem.add_permits(add);
        } else if n < c.cap {
            let cut = c.cap - n;
            let forgot = self.sem.forget_permits(cut);
            c.debt += cut - forgot;
        }
        c.cap = n;
    }

    fn available(&self) -> usize {
        self.sem.available_permits()
    }

    fn slot(&self, permit: tokio::sync::OwnedSemaphorePermit) -> ModelSlot {
        ModelSlot {
            permit: Some(permit),
            cap: self.cap.clone(),
        }
    }
}

/// Слот обращения к модели ([`super::exec::slot`], [`CallSlots::interactive_within`]): возврат
/// разрешения —
/// с учётом долга снижения предела своей полосы.
pub(crate) struct ModelSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    cap: Arc<Mutex<SlotsCap>>,
}

impl Drop for ModelSlot {
    fn drop(&mut self) {
        let Some(p) = self.permit.take() else {
            return;
        };
        let mut c = self.cap.lock().unwrap_or_else(|e| e.into_inner());
        if c.debt > 0 {
            c.debt -= 1;
            p.forget();
        }
    }
}

/// Ключ конечной точки (M8.10 §3.1): схема, IP и порт закреплённого адреса (первый адрес
/// проверенного маршрута, `route.addrs[0]`) и модель.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointKey {
    scheme: String,
    addr: SocketAddr,
    model: String,
}

impl PointKey {
    /// Ключ точки подключения; у маршрута без адресов — `None`.
    pub fn of(p: &Prepared) -> Option<PointKey> {
        Some(PointKey {
            scheme: p.route.base.scheme.clone(),
            addr: *p.route.addrs.first()?,
            model: p.conn.model.clone(),
        })
    }
}

/// Идущие обращения по точкам и сигнал «точка освободилась».
#[derive(Debug, Default)]
struct Points {
    running: Mutex<HashMap<PointKey, u32>>,
    freed: tokio::sync::Notify,
}

/// Запись обращения в реестре точек ([`CallSlots::enter`]): уничтожение уменьшает счёт и будит
/// ждущих ([`CallSlots::wait_point`]). Живёт до конца запроса — в потоке вызова
/// ([`super::exec::call`]).
pub(crate) struct PointGuard {
    points: Arc<Points>,
    key: PointKey,
}

impl Drop for PointGuard {
    fn drop(&mut self) {
        {
            let mut m = self
                .points
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(n) = m.get_mut(&self.key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    m.remove(&self.key);
                }
            }
        }
        self.points.freed.notify_waiters();
    }
}

impl CallSlots {
    /// Полосы с пределами `max_parallel` (фоновая) и `preprocess_parallel` (интерактивная).
    pub fn new(max_parallel: u32, preprocess_parallel: u32) -> CallSlots {
        CallSlots {
            background: LaneSlots::new(max_parallel),
            interactive: LaneSlots::new(preprocess_parallel),
            users: Mutex::new(HashMap::new()),
            points: Arc::default(),
            props: super::props::PropsCache::default(),
        }
    }

    /// Новый предел фоновой полосы (`max_parallel` из WebUI администратора): со следующего
    /// обращения; идущие обращения дорабатывают. Интерактивную не трогает.
    pub fn resize(&self, max_parallel: u32) {
        self.background.resize(max_parallel);
    }

    /// Новый предел интерактивной полосы (`preprocess_parallel` из WebUI администратора) — та же
    /// логика долга, что у [`CallSlots::resize`]; фоновую не трогает.
    pub fn resize_interactive(&self, preprocess_parallel: u32) {
        self.interactive.resize(preprocess_parallel);
    }

    /// Свободных слотов фоновой полосы сейчас (тесты и отладка).
    pub fn available(&self) -> usize {
        self.background.available()
    }

    /// Свободных слотов интерактивной полосы сейчас (тесты и отладка).
    pub fn available_interactive(&self) -> usize {
        self.interactive.available()
    }

    /// Интерактивное разрешение — ждать не дольше `wait` (M8.10 §3.1 п. 2); нет — `None`.
    /// Свободное разрешение берётся и при нулевом `wait`.
    pub(crate) async fn interactive_within(&self, wait: Duration) -> Option<ModelSlot> {
        let sem = self.interactive.sem.clone();
        match tokio::time::timeout(wait, sem.acquire_owned()).await {
            Ok(Ok(p)) => Some(self.interactive.slot(p)),
            _ => None,
        }
    }

    /// Слот полосы `lane` без предела ожидания (остановку сервера ждёт вызывающий —
    /// [`super::exec::slot_in`]); семафор закрыт — `None`.
    pub(crate) async fn acquire(&self, lane: Lane) -> Option<ModelSlot> {
        let lane = match lane {
            Lane::Background => &self.background,
            Lane::Interactive => &self.interactive,
        };
        let permit = lane.sem.clone().acquire_owned().await.ok()?;
        Some(lane.slot(permit))
    }

    /// Кэш ёмкости точек ([`super::props::capacity`]).
    pub fn props(&self) -> &super::props::PropsCache {
        &self.props
    }

    /// Идущих обращений к точке `key` сейчас (обе полосы).
    pub fn running(&self, key: &PointKey) -> u32 {
        self.points
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    /// Обращение к точке `key` записано в реестр до уничтожения записи (обе полосы, без
    /// ожидания).
    pub(crate) fn enter(&self, key: &PointKey) -> PointGuard {
        *self
            .points
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_insert(0) += 1;
        PointGuard {
            points: self.points.clone(),
            key: key.clone(),
        }
    }

    /// Запись в реестр, только если идущих обращений к точке меньше `cap` (проверка и запись — под
    /// одним замком).
    fn try_enter(&self, key: &PointKey, cap: u32) -> Option<PointGuard> {
        {
            let mut m = self
                .points
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let n = m.entry(key.clone()).or_insert(0);
            if *n >= cap {
                if *n == 0 {
                    m.remove(key);
                }
                return None;
            }
            *n += 1;
        }
        Some(PointGuard {
            points: self.points.clone(),
            key: key.clone(),
        })
    }

    /// Ждёт, пока идущих обращений к точке станет меньше `cap`, не дольше `until` (M8.10 §3.1
    /// п. 3): `true` — место есть, `false` — срок вышел.
    pub(crate) async fn wait_point(
        &self,
        key: &PointKey,
        cap: u32,
        until: tokio::time::Instant,
    ) -> bool {
        loop {
            // подписка — до проверки: освобождение между проверкой и ожиданием не теряется
            let freed = self.points.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if self.running(key) < cap {
                return true;
            }
            if tokio::time::timeout_at(until, freed).await.is_err() {
                return false;
            }
        }
    }

    /// Место на точке и запись в реестр, не дольше `until` ([`CallSlots::wait_point`]; место
    /// перехватили между ожиданием и записью — ожидание продолжается до того же срока).
    pub(crate) async fn enter_within(
        &self,
        key: &PointKey,
        cap: u32,
        until: tokio::time::Instant,
    ) -> Option<PointGuard> {
        loop {
            if !self.wait_point(key, cap, until).await {
                return None;
            }
            if let Some(g) = self.try_enter(key, cap) {
                return Some(g);
            }
        }
    }

    pub(crate) fn user(&self, user: Id) -> Arc<tokio::sync::Mutex<()>> {
        self.users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(user)
            .or_default()
            .clone()
    }
}

impl std::fmt::Debug for CallSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallSlots")
            .field("background_free", &self.background.available())
            .field("interactive_free", &self.interactive.available())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// Слот фоновой полосы без ожидания (занятой полосы тест не ждёт).
    fn take(s: &CallSlots) -> ModelSlot {
        s.background
            .slot(s.background.sem.clone().try_acquire_owned().unwrap())
    }

    fn key(scheme: &str, addr: &str, model: &str) -> PointKey {
        PointKey {
            scheme: scheme.into(),
            addr: addr.parse().unwrap(),
            model: model.into(),
        }
    }

    /// `max_parallel` без перезапуска (M7.6 §9.9): рост — разрешения сразу; снижение при занятых
    /// слотах — свободные изымаются сразу, занятые — при возврате (долг), рост гасит долг.
    #[tokio::test]
    async fn call_slots_resize() {
        let s = CallSlots::new(2, 2);
        s.resize(4);
        assert_eq!(s.available(), 4);
        let (a, b, c) = (take(&s), take(&s), take(&s));
        // 3 заняты, 1 свободен: снижение до 1 — свободный изъят, долг 2
        s.resize(1);
        assert_eq!(s.available(), 0);
        drop(a);
        drop(b);
        assert_eq!(s.available(), 0, "возвращённые в долг не идут");
        drop(c);
        assert_eq!(s.available(), 1);
        let d = take(&s);
        s.resize(3);
        assert_eq!(s.available(), 2);
        // снижение при одном занятом гасится возвратом, рост до прежнего — без лишних
        s.resize(1);
        assert_eq!(s.available(), 0);
        s.resize(2);
        assert_eq!(s.available(), 1);
        drop(d);
        assert_eq!(s.available(), 2);
    }

    /// M8.10 §3.1: интерактивная полоса не ждёт занятую фоновую (ночной вызов держит слот), у неё
    /// свой предел; занята сама — ожидание не дольше заданного и отказ.
    #[tokio::test]
    async fn interactive_lane_ignores_busy_background() {
        let s = CallSlots::new(1, 2);
        let night = take(&s);
        assert_eq!(s.available(), 0);
        let a = s
            .interactive_within(Duration::ZERO)
            .await
            .expect("фоновая занята — интерактивная свободна");
        let b = s
            .interactive_within(Duration::from_millis(10))
            .await
            .expect("второе интерактивное разрешение");
        assert_eq!(s.available_interactive(), 0);
        let started = Instant::now();
        assert!(
            s.interactive_within(Duration::from_millis(100))
                .await
                .is_none()
        );
        assert!(
            started.elapsed() >= Duration::from_millis(90),
            "{:?}",
            started.elapsed()
        );
        drop(a);
        assert_eq!(s.available_interactive(), 1);
        assert!(s.interactive_within(Duration::ZERO).await.is_some());
        drop((b, night));
        assert_eq!((s.available(), s.available_interactive()), (1, 2));
    }

    /// M8.10 §3.1, §3.2: `resize` фоновой полосы не трогает интерактивную, `resize_interactive` —
    /// фоновую; долг снижения — у каждой полосы свой.
    #[tokio::test]
    async fn resize_background_keeps_interactive() {
        let s = CallSlots::new(1, 2);
        s.resize(4);
        assert_eq!((s.available(), s.available_interactive()), (4, 2));
        let i = s.interactive_within(Duration::ZERO).await.unwrap();
        // одно занято: свободное изъято сразу, занятое — без долга (предел 1)
        s.resize_interactive(1);
        assert_eq!((s.available(), s.available_interactive()), (4, 0));
        s.resize(1);
        assert_eq!((s.available(), s.available_interactive()), (1, 0));
        drop(i);
        assert_eq!((s.available(), s.available_interactive()), (1, 1));
        s.resize_interactive(8);
        assert_eq!((s.available(), s.available_interactive()), (1, 8));
        s.resize(3);
        assert_eq!((s.available(), s.available_interactive()), (3, 8));
    }

    /// M8.10 §3.1: реестр — по ключу точки (схема, IP и порт, модель): другая модель, хост, порт
    /// или схема — другая точка; запись снимается при уничтожении, пустые точки не копятся. Ключ
    /// подключения — первый адрес маршрута и модель; маршрут без адресов — без ключа.
    #[test]
    fn points_by_key_host_and_model() {
        let s = CallSlots::new(1, 2);
        let a = key("http", "192.168.0.117:8080", "qwen");
        let others = [
            key("http", "192.168.0.117:8080", "llama"),
            key("http", "192.168.0.118:8080", "qwen"),
            key("http", "192.168.0.117:8081", "qwen"),
            key("https", "192.168.0.117:8080", "qwen"),
        ];
        let g1 = s.enter(&a);
        let g2 = s.enter(&a);
        assert_eq!(s.running(&a), 2);
        for o in &others {
            assert_eq!(s.running(o), 0, "{o:?}");
        }
        let g3 = s.enter(&others[0]);
        assert_eq!((s.running(&a), s.running(&others[0])), (2, 1));
        drop(g1);
        assert_eq!(s.running(&a), 1);
        drop((g2, g3));
        assert_eq!((s.running(&a), s.running(&others[0])), (0, 0));
        assert!(s.points.running.lock().unwrap().is_empty());
        // ключ подключения: схема адреса, первый адрес маршрута, модель
        let route = |addrs: &[&str]| crate::works::egress::Route {
            base: crate::works::egress::BaseUrl {
                scheme: "http".into(),
                host: "llm.lan".into(),
                port: 8080,
                path: "/v1".into(),
            },
            addrs: addrs.iter().map(|x| x.parse().unwrap()).collect(),
            reach: crate::works::egress::Reach::Lan,
            external: false,
        };
        let p = Prepared::for_test(
            "openai",
            "qwen",
            route(&["192.168.0.117:8080", "192.168.0.118:8080"]),
        );
        assert_eq!(PointKey::of(&p), Some(a));
        assert_eq!(
            PointKey::of(&Prepared::for_test("openai", "qwen", route(&[]))),
            None
        );
    }

    /// M8.10 §3.1 п. 3: ёмкость точки заполнена — ожидание до срока и отказ (`busy` у
    /// вызывающего), реестр не тронут; точка освободилась за время ожидания — место сразу;
    /// ёмкость больше идущих — без ожидания.
    #[tokio::test]
    async fn known_capacity_full_waits_then_busy() {
        let s = CallSlots::new(1, 2);
        let k = key("http", "127.0.0.1:8080", "m");
        let night = s.enter(&k);
        let g = s
            .enter_within(&k, 2, tokio::time::Instant::now())
            .await
            .expect("ёмкость 2, идёт одно — место есть");
        assert_eq!(s.running(&k), 2);
        drop(g);
        let started = Instant::now();
        let until = tokio::time::Instant::now() + Duration::from_millis(200);
        assert!(!s.wait_point(&k, 1, until).await);
        assert!(s.enter_within(&k, 1, until).await.is_none());
        assert!(
            started.elapsed() >= Duration::from_millis(190),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(s.running(&k), 1, "отказ в реестр не пишет");
        // ночной вызов кончился через 50 мс — место за время ожидания
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(night);
        });
        let started = Instant::now();
        let g = s
            .enter_within(&k, 1, tokio::time::Instant::now() + Duration::from_secs(5))
            .await
            .expect("место после освобождения");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(s.running(&k), 1);
        release.await.unwrap();
        drop(g);
        assert_eq!(s.running(&k), 0);
    }
}
