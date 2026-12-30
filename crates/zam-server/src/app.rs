//! Состояние приложения и сборка роутера.
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, Predicate};
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;
use zam_core::Id;
use zam_store::{DataDir, SystemStore, UserDbs};

use crate::auth::AuthState;
use crate::config::{AdminSecret, ServerConfig};
use crate::error::not_found;
use crate::index_state::IndexRuntime;
use crate::maintenance::Maintenance;
use crate::rerank::RerankSlot;
use crate::vault::VaultKeys;
use crate::{api, bootstrap, ml, web};

/// Git-хэш сборки (см. build.rs).
pub const GIT_SHA: &str = env!("ZAM_GIT_SHA");

/// Общее состояние; дёшево клонируется.
#[derive(Clone)]
pub struct AppState {
    pub(crate) clean_steps: Arc<crate::api::proxy_steps::CleanSteps>,
    pub(crate) context_receipts: Arc<crate::api::context_receipts::Book>,
    pub(crate) observations: Arc<crate::api::observations::Book>,
    /// Конфигурация запуска. Секцию `[works]` читают через [`AppState::works`]: значения из
    /// WebUI администратора сильнее файла (M7.6 §9.9), `cfg.works` — только файл.
    pub cfg: Arc<ServerConfig>,
    /// Действующая секция `[works]`: файл и значения из WebUI администратора
    /// ([`crate::works::server_settings::LiveWorks`], M7.6 §9.9).
    pub works_cfg: Arc<crate::works::server_settings::LiveWorks>,
    /// Владелец лока каталога данных: живёт, пока жив любой клон состояния.
    pub data_dir: Arc<DataDir>,
    pub admin_hash: Arc<String>,
    /// Пользователь администратора (неизменен после первого запуска).
    pub admin_id: Id,
    pub auth: Arc<AuthState>,
    pub system: SystemStore,
    pub users: UserDbs,
    pub started_at: Instant,
    /// Версия работающего сервера: `zam_core::version::running` (в отладочной сборке — подмена
    /// тестов обновления, M8.9 решение R1).
    pub version: &'static str,
    /// Проверка выпусков на GitHub (M8.9 §4): итог для `GET /admin/update`, «Проверить сейчас»;
    /// фоновая запускается в `run_with`, останавливается в [`AppState::shutdown`].
    pub update: Arc<crate::update::checker::UpdateChecker>,
    /// Как запущен сервер (`run_with`; у [`build`] — консоль): режим и кнопка «Обновить»
    /// (M8.9 §5.1, [`crate::update::job::detect_mode`]).
    pub run_mode: crate::RunMode,
    /// Файл конфигурации запуска (абсолютный путь; у [`build`] и `serve` без `--config` —
    /// `None`): его получает помощник обновления на Windows (`--config`, M8.9 §5.3 п. 3), по нему
    /// подсказки страницы «Обновление» печатают `service install --config …`.
    pub config_file: Option<Arc<std::path::Path>>,
    /// Начало задачи обновления (`POST /admin/update/apply`): проверка `status.json` и его
    /// запись — по одной (M8.9 §5.3 п. 1).
    pub update_apply: Arc<std::sync::Mutex<()>>,
    /// Версии клиентов `zam` по машинам (M8.9 §6.1): учёт — слой версии ответа над всем
    /// роутером, список — `GET /admin/update`.
    pub clients: Arc<crate::update::clients::ClientRegistry>,
    /// Кэш HTML заметок (см. [`api::render::RenderCache`]).
    pub render_cache: api::render::RenderCache,
    /// Поколения ссылок для ключа кэша рендера.
    pub render_gen: Arc<api::render::RenderGenerations>,
    /// Модель, Qdrant и воркер индексации.
    pub index: Arc<IndexRuntime>,
    /// Конвейер индексации вложений (M5): разбор в рабочих процессах, чанки, задания точек.
    pub docs: Arc<crate::docs::DocIndexer>,
    /// Превью вложений (M5): свой пул рабочих процессов и кэш `previews/`.
    pub previews: Arc<crate::docs::Previews>,
    /// Реранкер `rerank=on` (загружается при первом таком запросе).
    pub rerank: Arc<RerankSlot>,
    /// Ключи Vault (§7.6): мастер-ключ, ключи пользователей, состояние блокировки.
    pub vault: Arc<VaultKeys>,
    /// Воркер обслуживания (срок хранения сессий); снимается с последней копией состояния.
    pub maintenance: Arc<Maintenance>,
    /// Ночной исполнитель внутренних работ и проверки (M7.3 §6.1 п. 5,
    /// [`crate::works::NightRunner`]): создаётся до сборки состояния, запускается после неё;
    /// останавливается первым в [`AppState::shutdown`].
    pub night: Arc<crate::works::NightRunner>,
    pub(crate) chats: Arc<crate::api::chat::Chats>,
    pub(crate) assignments: Arc<crate::api::human::Assignments>,
    /// Слоты обращений к подключённой модели (M7.3 §6.2 п. 7; M8.10 §3.1): фоновая полоса
    /// `[works] max_parallel` и интерактивная `[works] preprocess_parallel` на сервер, у
    /// пользователя — одно обращение работ, реестр обращений по точке и кэш ёмкости сервера
    /// модели ([`crate::works::slots::CallSlots`]).
    pub model_calls: Arc<crate::works::slots::CallSlots>,
    /// Копия в процессе сервера (M7 §5.6): замок, общий у страницы «Копии»
    /// (`POST /admin/backups`) и автокопии воркера обслуживания (клон — в `Maintenance::start`),
    /// идущая копия, последний итог и кэш сводок описей.
    pub backups: Arc<crate::backup::runner::BackupRunner>,
    /// Очистка истории из WebUI (M8.2 §2.4): замок одной очистки, идущая и последний итог.
    pub purge: Arc<crate::purge::PurgeRunner>,
    /// Кэш словаря доменных терминов по базам (M4.5, [`crate::glossary`]).
    pub glossary: Arc<crate::glossary::GlossaryCache>,
    /// Кэш настроек пользователей (M6.6 §5.3, [`api::user_settings::UserFlagsCache`]): `/recall`
    /// и режим идей владельца базы; `PATCH` настроек сбрасывает запись пользователя.
    pub user_flags: Arc<api::user_settings::UserFlagsCache>,
    /// Умолчание справки локальной модели у пользователей без своего выбора (M8.10 §17.5,
    /// [`crate::preprocess::settings::PRE_DEFAULT_KEY`]): читается при старте, `PATCH
    /// /admin/settings` меняет его сразу ([`AppState::preprocess_default`],
    /// [`AppState::set_preprocess_default`]).
    preprocess_default: Arc<DefaultFlag>,
    /// Умолчание посредника памяти «включать при подключении проекта» (M9.1 §6.1,
    /// [`zam_core::proxy::DEFAULT_ENABLED_KEY`]): читается при старте (нет строки — `false`),
    /// `PATCH /admin/settings` меняет его сразу ([`AppState::proxy_default`],
    /// [`AppState::set_proxy_default`]); клиенту — полем `proxy` ответа `GET /agent-setup`.
    proxy_default: Arc<DefaultFlag>,
    /// Замки правки списка подключений (M8.10 §17.6г, строка `models`) — по пользователю:
    /// `PATCH {models}` читает список, проверяет подключение (Vault, DNS) и пишет весь список —
    /// две правки одного пользователя одновременно (он и администратор) не теряют одна другую, а
    /// медленный DNS одного не задерживает правки других (рецензия C Minor 4).
    pub models_write: Arc<crate::works::models::WriteLocks>,
    /// Кэш векторов единиц проверки похожих (`POST /entries/similar`, волна исправлений M8.10):
    /// по узлу и ревизии — соседние записи одного переноса памяти находят те же заметки и правила.
    pub similar_units: Arc<api::similar::UnitCache>,
    /// Разрешения на большие тела запросов (`POST /entries` с отчётом MCP, `/mcp`; M5.5).
    pub big_bodies: api::big_body::BigBodies,
    /// Версии компонентов `/health.components` (M7.4 §7.6 п. 4): версия внешнего Qdrant —
    /// узнаётся фоном при старте (`api::health::probe_external_qdrant`).
    pub components: Arc<api::health::Components>,
    /// Карта кода (M5.6 §7): пересчёты рангов (single-flight на решение), слоты и кэш входов
    /// ранжирования с фокусом.
    pub code: Arc<api::code::CodeRuntime>,
    /// Слоты экспорта пространства (M6 §12б.5): не больше
    /// [`api::transfer::export::EXPORT_SLOTS`] одновременно, занято — 503 с `Retry-After`.
    pub export_slots: Arc<tokio::sync::Semaphore>,
    /// Слоты сборки PDF заметки (M8.6, [`crate::api::nodes::export::PDF_SLOTS`]): память сборки —
    /// сотни МБ; занято — 503 с `Retry-After`.
    pub pdf_slots: Arc<tokio::sync::Semaphore>,
    /// Пользователи с идущим экспортом: не больше одного экспорта на пользователя.
    pub export_users: Arc<std::sync::Mutex<std::collections::HashSet<Id>>>,
    /// Сервер останавливается ([`AppState::begin_stop`]): долгие потоки ответа (экспорт)
    /// обрываются, чтобы штатная остановка HTTP не ждала их.
    pub stopping: Arc<std::sync::atomic::AtomicBool>,
    /// Идущие задачи экспорта: остановка ждёт их аудит `space.export.done` (не дольше 1 с).
    pub export_tasks: Arc<TaskCount>,
    /// Импорт пространства (M6 §12б.5): слоты приёма, очередь записи, задания в памяти
    /// ([`api::transfer::import::ImportRuntime`]).
    pub imports: Arc<api::transfer::import::ImportRuntime>,
    /// Идущие задания импорта: остановка ждёт их аудит `space.import.done` (вместе с
    /// экспортами, не дольше 1 с).
    pub import_tasks: Arc<TaskCount>,
    /// Точка остановки `POST /search` сразу после каналов FTS и векторного (фича `test-hooks`):
    /// тест задаёт порядок «поиск прочитал вектор → воркер проиндексировал → ответ».
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub search_hold: Arc<zam_index::test_hooks::Hold>,
    /// Задержка эмбеддинга и векторов явного фокуса `/read`, мс (фича `test-hooks`): тест отката
    /// по сроку `read.focus_timeout_ms` (M6 §6). 0 — без задержки.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub focus_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Пакетный эмбеддинг запросов фокуса (фича `test-hooks`, замер): 0 — по умолчанию
    /// (`read_focus::FOCUS_BATCH_DEFAULT`), 1 — включён, 2 — выключен.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub focus_batch: Arc<std::sync::atomic::AtomicU8>,
    /// Число эмбеддингов текстов `focus`, запущенных задачей фокуса (фича `test-hooks`).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub focus_embeds: Arc<std::sync::atomic::AtomicUsize>,
    /// Задержка шага сбора `/recall` под сроком сбора, мс (фича `test-hooks`): тест срока из
    /// тела `timeout_ms` (M6 §16 п. 19, CR-7). 0 — без задержки.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub recall_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Задержка векторного канала поиска, мс (фича `test-hooks`): канал идёт и без модели и
    /// Qdrant, ответ пуст — тест запаса срока сбора `/recall` на FTS (M8.9 T11). 0 — без
    /// задержки, обычный канал.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub vector_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Подмена режима запуска для кнопки «Обновить» (фича `test-hooks`): тест задачи обновления
    /// в процессе (`build` — консоль) делает кнопку доступной; не ключ конфигурации (M8.9).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub update_mode_override: Arc<std::sync::Mutex<Option<crate::update::job::Mode>>>,
}

impl AppState {
    /// Действующая секция `[works]` — снимок на одно обращение (файл конфигурации и значения из
    /// WebUI администратора, M7.6 §9.9): новое значение действует со следующего снимка.
    pub fn works(&self) -> Arc<crate::config::WorksSection> {
        self.works_cfg.get()
    }

    /// Умолчание справки локальной модели у пользователей без своего выбора (M8.10 §17.5).
    pub fn preprocess_default(&self) -> bool {
        self.preprocess_default.get()
    }

    /// Новое умолчание справки (`PATCH /admin/settings`, `DefaultFlag::set`). Возвращает
    /// прежнее значение.
    pub async fn set_preprocess_default(&self, to: bool) -> Result<bool, zam_store::StoreError> {
        self.preprocess_default
            .set(
                &self.system,
                crate::preprocess::settings::PRE_DEFAULT_KEY,
                to,
            )
            .await
    }

    /// Умолчание посредника памяти «включать при подключении проекта» (M9.1 §6.1).
    pub fn proxy_default(&self) -> bool {
        self.proxy_default.get()
    }

    /// Новое умолчание посредника памяти (`PATCH /admin/settings`, `DefaultFlag::set`).
    /// Возвращает прежнее значение.
    pub async fn set_proxy_default(&self, to: bool) -> Result<bool, zam_store::StoreError> {
        self.proxy_default
            .set(&self.system, zam_core::proxy::DEFAULT_ENABLED_KEY, to)
            .await
    }

    /// Штатная остановка фоновых частей. Фоновые задачи, держащие `Db` (соединения SQLite), и как
    /// каждая останавливается (финальное ревью M4, M-5):
    /// - проверка выпусков ([`crate::update::checker::UpdateChecker::stop`], M8.9) — баз не
    ///   держит, снимается до всех (запрос к GitHub дорабатывает в своём потоке не дольше 30 с);
    /// - ночной исполнитель ([`crate::works::NightRunner::stop`], M7.3) — **первым** из держателей
    ///   баз: признак остановки, ожидание шага ночи и учтённых ручных запусков не дольше 5 с,
    ///   затем снятие;
    ///   клон состояния ночи отпускается до остановки обслуживания и закрытия баз;
    /// - воркер обслуживания ([`Maintenance::stop`]) — с ожиданием конца задачи;
    /// - конвейер документов ([`crate::docs::DocIndexer::shutdown`]) — незаконченные разборы
    ///   ждём не дольше 5 с (задания вернутся в очередь при следующем запуске);
    /// - пул превью ([`crate::docs::Previews::shutdown`]) — закрывается, процессы завершаются
    ///   (ждём не дольше 3 с);
    /// - воркер индексации (`IndexRuntime::shutdown` → `Worker::shutdown`) — с ожиданием
    ///   текущей пачки;
    /// - фоновая задача открытия базы (перенарезка, дозаполнение рёбер, пересканирование
    ///   секретов; `zam_store::UserDbs`) — ждём перенарезку не дольше 10 с, затем выходим без
    ///   неё: задача может держать `Db` до выхода процесса и дорабатывает возобновляемо при
    ///   следующем открытии базы (идемпотентна, отметка в `meta`);
    /// - копия из WebUI (`POST /admin/backups`, [`crate::backup::runner`], M7 §5.6) — не ждём:
    ///   её задача держит клон `SystemStore` до конца копии и аудита `server.backup`, поток копии
    ///   дорабатывает до выхода процесса — как автокопия, чью задачу снимает
    ///   [`Maintenance::stop`]; брошенную сборку `*.partial` убирает следующая копия;
    /// - затем Qdrant (ожидание подтверждения WAL и остановка процесса).
    ///
    /// Поэтому «после `shutdown` соединений нет» верно для обслуживания и воркера индексации,
    /// но не для незаконченной задачи открытия базы и идущей копии из WebUI.
    /// Начало остановки: долгие потоки ответа (экспорт пространства) обрываются между файлами
    /// и кусками тела. Зовётся по сигналу остановки до штатного завершения HTTP.
    pub fn begin_stop(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Ждёт конца задач экспорта (обрыв по [`AppState::begin_stop`] и аудит
    /// `space.export.done`) не дольше `limit`; `true` — все закончились.
    pub async fn wait_exports(&self, limit: std::time::Duration) -> bool {
        let t0 = Instant::now();
        while self.export_tasks.running() + self.import_tasks.running() > 0 {
            if t0.elapsed() >= limit {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        true
    }

    pub async fn shutdown(&self) {
        // проверка выпусков баз не держит: снимается без ожидания запроса GitHub
        self.update.stop().await;
        self.night.stop().await;
        self.maintenance.stop().await;
        #[cfg(feature = "test-hooks")]
        crate::works::night::test_hooks::log_stop(self.night.serial(), "maintenance");
        self.docs.shutdown().await;
        self.previews.shutdown().await;
        self.index.shutdown(&self.system, &self.users).await;
    }
}

/// Откуда пришла команда остановки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopSource {
    /// Ctrl+C, SIGINT, SIGTERM, (Windows) Ctrl+Break — консоль, `systemctl stop`, NSSM.
    Signal,
    /// `Stop`/`Shutdown`/`Preshutdown` диспетчера служб Windows.
    Service,
}

impl std::fmt::Display for StopSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Signal => "сигнал",
            Self::Service => "менеджер служб",
        })
    }
}

/// Общий сигнал остановки сервера (§4.3): сигналы ОС и SCM ведут в один и тот же путь —
/// штатное завершение HTTP, затем [`AppState::shutdown`] (воркер, перечанковка, ожидание WAL
/// и остановка Qdrant). Срабатывает один раз; источник — первый.
#[derive(Clone, Default)]
pub struct ShutdownSignal {
    token: tokio_util::sync::CancellationToken,
    source: Arc<std::sync::OnceLock<StopSource>>,
}

impl ShutdownSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Запросить остановку (повторный вызов ничего не меняет).
    pub fn trigger(&self, source: StopSource) {
        let _ = self.source.set(source);
        self.token.cancel();
    }

    pub fn is_triggered(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Дождаться остановки; источник — первый [`Self::trigger`].
    pub async fn wait(&self) -> StopSource {
        self.token.cancelled().await;
        self.source.get().copied().unwrap_or(StopSource::Signal)
    }

    /// Перевести завершение `os` (сигналы ОС) в этот сигнал.
    pub fn watch(&self, os: impl std::future::Future<Output = ()> + Send + 'static) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = os => me.trigger(StopSource::Signal),
                () = me.token.cancelled() => {}
            }
        });
    }
}

/// Сигналы ОС штатной остановки: Ctrl+C/SIGINT, SIGTERM (unix), Ctrl+Break (Windows). Сбой
/// подписки на сигнал — не остановка: такой путь просто не срабатывает.
pub async fn os_stop_signals() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    // Windows: Ctrl+Break — штатная остановка процесса без окна консоли (его группе процессов
    // шлёт `GenerateConsoleCtrlEvent`: `cargo xtask bench --scenario first-start`, менеджеры
    // служб); Ctrl+C такой группе не доставляется.
    #[cfg(windows)]
    let term = async {
        match tokio::signal::windows::ctrl_break() {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(any(unix, windows)))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

/// Умолчание администратора — строка `settings` с bool и её значение в памяти: справка локальной
/// модели (M8.10 §17.5), посредник памяти (M9.1 §6.1). Значение — для чтения без замка
/// (`/recall`, `/agent-setup`), замок — для записи строки вместе со значением (`Self::set`).
/// Общий тип вместо копии для посредника **[решение исполнителя M9.1]**.
#[derive(Debug, Default)]
pub struct DefaultFlag {
    on: std::sync::atomic::AtomicBool,
    write: tokio::sync::Mutex<()>,
}

impl DefaultFlag {
    fn new(on: bool) -> DefaultFlag {
        DefaultFlag {
            on: std::sync::atomic::AtomicBool::new(on),
            write: tokio::sync::Mutex::new(()),
        }
    }

    fn get(&self) -> bool {
        self.on.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Новое значение `to` строки `key` (`PATCH /admin/settings`): строка `settings` и значение в
    /// памяти — под одним замком, «записать → выставить» (правка рецензии T13а M8.10, Minor B3:
    /// два одновременных `PATCH` не разводят их до перезапуска). Возвращает прежнее значение; не
    /// изменилось — без записи. Ошибка записи — значение в памяти прежнее.
    async fn set(
        &self,
        system: &SystemStore,
        key: &str,
        to: bool,
    ) -> Result<bool, zam_store::StoreError> {
        let _write = self.write.lock().await;
        let from = self.get();
        if from != to {
            system.set_setting(key, &to).await?;
            self.on.store(to, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(from)
    }
}

// Вручную: хэш пароля и пути не должны попадать в отладочный вывод.
/// Счётчик идущих задач ([`TaskCount::enter`] — на время задачи).
#[derive(Debug, Default)]
pub struct TaskCount(std::sync::atomic::AtomicUsize);

/// Задача идёт, пока жив.
pub struct TaskRunning(Arc<TaskCount>);

impl TaskCount {
    pub fn enter(self: Arc<Self>) -> TaskRunning {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        TaskRunning(self)
    }

    pub fn running(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for TaskRunning {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Результат первого запуска.
#[derive(Default)]
pub struct BootReport {
    /// Открытый текст первого токена администратора; `Some` только при создании.
    pub initial_token: Option<String>,
}

impl std::fmt::Debug for BootReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootReport")
            .field("initial_token", &self.initial_token.as_ref().map(|_| "***"))
            .finish()
    }
}

/// Собирает состояние и роутер. Глобальный subscriber не трогает.
pub async fn build(
    cfg: ServerConfig,
    env_password: Option<String>,
) -> anyhow::Result<(Router, AppState, BootReport)> {
    finish(prepare(cfg, env_password.as_deref())?).await
}

/// Фаза 1 запуска: пароль администратора и лок каталога данных.
pub(crate) struct Prepared {
    cfg: ServerConfig,
    admin_hash: String,
    pub(crate) data_dir: Arc<DataDir>,
    /// Режим запуска (`run_with`; [`prepare`] — консоль).
    pub(crate) run_mode: crate::RunMode,
    /// Файл конфигурации запуска (`run_with`; [`prepare`] — `None`).
    pub(crate) config_file: Option<std::path::PathBuf>,
}

/// Без побочных эффектов до проверки пароля; каталог создаётся только после неё.
pub(crate) fn prepare(cfg: ServerConfig, env_password: Option<&str>) -> anyhow::Result<Prepared> {
    let AdminSecret::Hash(admin_hash) = cfg.admin_secret(env_password)?;
    let data_dir = Arc::new(DataDir::open(&cfg.data_dir)?);
    // тела импорта прерванного процесса (M6 §12б.5)
    api::transfer::import::clean_incoming(data_dir.root());
    // истёкшие анализы импорта документов (M8.6)
    crate::docs::import::sweep_sync(&crate::docs::import::root(data_dir.root()), None);
    Ok(Prepared {
        cfg,
        admin_hash,
        data_dir,
        run_mode: crate::RunMode::Console,
        config_file: None,
    })
}

/// `system.db` при старте; изменённая выпущенная миграция — отказ старта текстом для человека
/// (M7.4 §7.1 п. 3).
fn open_system(dd: &DataDir) -> anyhow::Result<SystemStore> {
    SystemStore::open(dd).map_err(|e| match e {
        zam_store::StoreError::MigrationChanged { version, .. } => anyhow::anyhow!(
            "миграция {version} system.db изменилась после применения к этой базе: верните \
             выпуск, которым база обновлялась, или восстановите копию; подробности — zam-server \
             doctor"
        ),
        e => e.into(),
    })
}

/// Справка локальной модели при старте (M8.10 §17.5): шаг перехода — строки
/// `preprocess.enabled = false`, записанные до трёх положений (тогда «выключено» было умолчанием и
/// от выбора не отличалось), снимаются один раз под отметкой
/// [`crate::preprocess::settings::PRE_INHERIT_MARK`] — такие пользователи идут за умолчанием
/// сервера; не миграция схемы **[решение исполнителя M8.10]**: новая версия `system.db` закрыла бы
/// ручной откат выпуска. Возвращает умолчание сервера (нет строки или не прочитано —
/// [`crate::preprocess::settings::PRE_DEFAULT`]). Сбой — WARN, старт продолжается.
async fn preprocess_boot(system: &SystemStore) -> bool {
    use crate::preprocess::settings as pre;
    match system
        .once_delete_user_settings(
            pre::PRE_INHERIT_MARK,
            pre::PRE_ENABLED,
            &serde_json::Value::Bool(false),
        )
        .await
    {
        Ok(Some(n)) if n > 0 => tracing::info!(
            rows = n,
            "справка локальной модели: явные «выключено» прежних выпусков сняты — эти пользователи \
             идут за умолчанием сервера"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "справка локальной модели: шаг перехода не выполнен"),
    }
    system
        .get_setting::<bool>(pre::PRE_DEFAULT_KEY)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "умолчание справки локальной модели не прочитано: включена");
            None
        })
        .unwrap_or(pre::PRE_DEFAULT)
}

/// Умолчание посредника памяти при старте (M9.1 §6.1): строка `settings`
/// [`zam_core::proxy::DEFAULT_ENABLED_KEY`]; нет строки или не прочитана — `false` (сбой — WARN,
/// старт продолжается).
async fn proxy_boot(system: &SystemStore) -> bool {
    system
        .get_setting::<bool>(zam_core::proxy::DEFAULT_ENABLED_KEY)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "умолчание посредника памяти не прочитано: выключен");
            None
        })
        .unwrap_or(false)
}

/// Фаза 2: система, администратор, роутер.
pub(crate) async fn finish(p: Prepared) -> anyhow::Result<(Router, AppState, BootReport)> {
    let Prepared {
        cfg,
        admin_hash,
        data_dir,
        run_mode,
        config_file,
    } = p;
    // Модель — до первого открытия базы пользователя: перечанковка R1 и запись идут
    // точным счётчиком токенов модели (без второй копии токенизатора).
    let ml_cfg = cfg.clone();
    let ml_task = tokio::task::spawn_blocking(move || ml::load(&ml_cfg));
    // Qdrant — параллельно с загрузкой модели (секунды с HDD, CUDA): к её концу он уже
    // готов (§17). Без установленной модели не запускается — векторный индекс не нужен.
    let early_sup = if ml::model_installed(&cfg) {
        Some(IndexRuntime::start_supervisor(&cfg).await)
    } else {
        None
    };
    // паника загрузки (ORT, модель) не валит старт: сервер работает в режиме FTS-only
    let ml = match ml_task.await {
        Ok(m) => m,
        Err(e) => ml::MlLoad::failed(
            crate::index_state::DegradedReason::NoModel,
            format!("загрузка модели завершилась аварийно: {e}"),
        ),
    };
    // без эмбеддера — токенизатор установленной модели (если есть): чанки сразу точные
    ml::setup_chunker(&cfg, ml.embedder.as_deref());
    // срок годности признака копии `.zam-backup` для потоков контрольных точек баз (§12б.2)
    zam_store::set_backup_flag_max_age(cfg.backup.flag_max_age());
    // долговечность фиксаций SQLite (`server.durable_commits`, аудит A04) — до открытия баз
    zam_store::set_durable_commits(cfg.server.durable_commits);
    let system = open_system(&data_dir)?;
    let initial_token = bootstrap::ensure_admin_user(&system, &cfg.admin.login).await?;
    bootstrap::warn_legacy_human_tokens(&system).await;
    let admin_id = system
        .admin_user()
        .await?
        .ok_or_else(|| anyhow::anyhow!("администратор не найден после первого запуска"))?
        .id;
    // Фиктивный хэш — до приёма запросов: без оракула первого вызова.
    let auth = tokio::task::spawn_blocking(AuthState::new)
        .await?
        .map_err(|e| anyhow::anyhow!("не удалось подготовить проверку пароля: {e}"))?;
    // Vault: блокировка (ключ подменён или потерян) — не ошибка старта
    let vault = Arc::new(VaultKeys::load(&cfg, &system).await?);
    let users = UserDbs::new(data_dir.users_dir());
    // реестр решений — до индексации и приёма запросов (§11.6)
    bootstrap::register_solutions(&system, &users).await;
    let index = Arc::new(IndexRuntime::start(&cfg, ml, early_sup, &system, &users).await);
    // вложения извлекаются и без модели (FTS): конвейер не зависит от воркера индекса
    let mut ocr_reason =
        (!cfg.ocr.enabled || cfg.ocr.workers == 0).then(|| "ocr_disabled".to_string());
    let ocr = match crate::docs::ocr_runtime(&cfg) {
        Ok(runtime) => runtime,
        Err(e) => {
            tracing::warn!(error = %e, "OCR недоступен; остальные документы разбираются");
            ocr_reason = Some(e);
            None
        }
    };
    let docs = Arc::new(crate::docs::DocIndexer::start_with_ocr_reason(
        &cfg.docs,
        system.clone(),
        users.clone(),
        data_dir.blobs_dir(),
        ocr,
        ocr_reason,
        cfg.limits.note_max_bytes as u64,
    ));
    let previews = Arc::new(crate::docs::Previews::new(
        &cfg.docs,
        data_dir.previews_dir(),
    ));
    let rerank = Arc::new(RerankSlot::new(&cfg));
    let backups = Arc::new(crate::backup::runner::BackupRunner::default());
    let maintenance = Arc::new(Maintenance::start(
        system.clone(),
        users.clone(),
        cfg.cache.clone(),
        cfg.clone(),
        (*backups).clone(),
    ));
    // ночной исполнитель — до состояния (поле), запуск — после него: ночи нужны поиск и
    // `/recall` с `State<AppState>` (M7.3 §6.1 п. 5)
    let night = crate::works::NightRunner::idle();
    // `[works]`: файл и значения из WebUI администратора (M7.6 §9.9) — до слотов модели
    let works_cfg = {
        use crate::works::server_settings::{LiveWorks, SETTING_KEY, Stored};
        let row = system
            .get_setting::<serde_json::Value>(SETTING_KEY)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "настройки сервера внутренних работ (WebUI) не прочитаны: действует файл конфигурации");
                None
            });
        Arc::new(LiveWorks::new(
            cfg.works.clone(),
            Stored::from_row(row.as_ref()),
        ))
    };
    // справка локальной модели (M8.10 §17.5): умолчание сервера и одноразовый шаг перехода
    let preprocess_default = preprocess_boot(&system).await;
    // посредник памяти (M9.1 §6.1): умолчание администратора «включать при подключении проекта»
    let proxy_default = proxy_boot(&system).await;
    // локальные модели (M8.10 §17.6г п. 5): прежние `works.model`, `preprocess.model` — в список
    // подключений у пользователей без строки `models`
    crate::works::models::boot(&system).await;
    // проверка выпусков (M8.9 §4): своя версия, платформа сборки, сборка комплекта по каталогу
    // `zam-server` (`deploy/cuda.toml` — gpu); не определилась — проверки отвечают ошибкой
    // (M8.10 §11, D07)
    let version = zam_core::version::running(env!("CARGO_PKG_VERSION"));
    let flavor = crate::update::running_flavor();
    if let Err(e) = &flavor {
        tracing::warn!(error = %e, "сборка комплекта (cpu/gpu) не определена: проверка выпусков — с ошибкой");
    }
    let update = crate::update::checker::UpdateChecker::for_running(
        &cfg.update,
        version,
        zam_core::version::PLATFORM,
        flavor,
    );
    // итог задачи обновления (M8.9 §5.3): `server.update.result` один раз между перезапусками,
    // брошенная копия перед обновлением и зависшая задача — `failed` (режим — для подсказки)
    let setup = crate::update::job::Setup::running(config_file.as_deref());
    // M8.10 §10.2: служба Windows с установкой, данными или конфигурацией, открытыми на запись
    // не только администраторам, — одна строка WARN (итог проверки — в кэше `detect_mode`)
    if let crate::RunMode::WindowsService { name } = &run_mode
        && let Some(reason) = crate::update::job::acl_reason(&setup, &cfg, name)
    {
        tracing::warn!("{reason}");
    }
    crate::update::job::boot(
        &crate::update::update_dir(data_dir.root()),
        &system,
        &crate::update::job::detect_mode(&run_mode, &setup, &cfg),
        &setup,
        cfg.update.start_timeout_s,
    )
    .await;
    let state = AppState {
        clean_steps: Arc::default(),
        context_receipts: Arc::default(),
        observations: Arc::default(),
        update,
        run_mode,
        config_file: config_file.map(Arc::from),
        update_apply: Arc::default(),
        clients: Arc::default(),
        maintenance,
        night,
        chats: Arc::default(),
        assignments: Arc::default(),
        model_calls: Arc::new(crate::works::slots::CallSlots::new(
            works_cfg.get().max_parallel,
            works_cfg.get().preprocess_parallel,
        )),
        works_cfg,
        backups,
        purge: Arc::default(),
        glossary: Arc::default(),
        user_flags: Arc::default(),
        preprocess_default: Arc::new(DefaultFlag::new(preprocess_default)),
        proxy_default: Arc::new(DefaultFlag::new(proxy_default)),
        models_write: Arc::default(),
        similar_units: Arc::default(),
        code: Arc::default(),
        export_slots: Arc::new(tokio::sync::Semaphore::new(
            api::transfer::export::EXPORT_SLOTS,
        )),
        pdf_slots: Arc::new(tokio::sync::Semaphore::new(api::nodes::export::PDF_SLOTS)),
        export_users: Arc::default(),
        stopping: Arc::default(),
        export_tasks: Arc::default(),
        imports: Arc::default(),
        import_tasks: Arc::default(),
        // разрешения больших тел — из конфигурации (M7.4 §7.6 п. 6, решение 108)
        big_bodies: api::big_body::BigBodies::new(
            cfg.limits.big_body_permits,
            api::note_body_max(&cfg.limits),
        ),
        components: Arc::default(),
        users,
        index,
        docs,
        previews,
        rerank,
        vault,
        data_dir,
        system,
        admin_hash: Arc::new(admin_hash),
        admin_id,
        auth: Arc::new(auth),
        started_at: Instant::now(),
        version,
        render_cache: api::render::new_cache(),
        render_gen: Arc::default(),
        cfg: Arc::new(cfg),
        #[cfg(feature = "test-hooks")]
        search_hold: Arc::default(),
        #[cfg(feature = "test-hooks")]
        focus_delay_ms: Arc::default(),
        #[cfg(feature = "test-hooks")]
        focus_batch: Arc::default(),
        #[cfg(feature = "test-hooks")]
        focus_embeds: Arc::default(),
        #[cfg(feature = "test-hooks")]
        recall_delay_ms: Arc::default(),
        #[cfg(feature = "test-hooks")]
        vector_delay_ms: Arc::default(),
        #[cfg(feature = "test-hooks")]
        update_mode_override: Arc::default(),
    };
    // внутренние работы (M7.3 §6.1 п. 5): шаги старта — в фоне раннера (сборку и роутер не
    // задерживают), ночной цикл — при `[works] enabled`
    state
        .night
        .start(crate::works::NightCtx::new(state.clone()));
    // версия внешнего Qdrant для `/health.components` (M7.4 §7.6 п. 4) — фоном: старт не ждёт
    api::health::probe_external_qdrant(&state);
    let router = router(state.clone());
    Ok((router, state, BootReport { initial_token }))
}

fn router(state: AppState) -> Router {
    let base = state.cfg.server.base_path.clone();
    let stamp = api::update::Stamp::new(state.version, state.clients.clone());
    let index = web::Index::new(&base);
    let root = index.clone();
    let viewer = web::Index::viewer_pdf(&base);
    let api = api::router(&state)
        // MCP (§13.1) — под тем же `base_path`; его внутренний роутер — `api::router` без `/mcp`
        .merge(crate::mcp::router(&state))
        // просмотрщик PDF (M5): отдельный документ со своей CSP, встраивается в iframe WebUI
        .route(
            "/viewer/pdf",
            axum::routing::get(move || std::future::ready(viewer.response())),
        )
        .merge(web::assets_router())
        .fallback(move |m, u| web::fallback(index.clone(), m, u))
        .with_state(state);
    let app = if base.is_empty() {
        api
    } else {
        // `nest` не отдаёт «{base}/» вложенному роутеру — корень WebUI добавляем явно.
        Router::new()
            .route(
                &format!("{base}/"),
                axum::routing::get(move || std::future::ready(root.response())),
            )
            .nest(&base, api)
            .fallback(not_found)
    };
    // версия сервера в каждом ответе и учёт версий клиентов `zam` (M8.9 §6.1) — над всем
    // роутером: API, MCP, WebUI, `/downloads`, 404 вне `base_path`
    let app = app.layer(axum::middleware::from_fn_with_state(
        stamp,
        api::update::stamp,
    ));
    // Только метод, путь (без query: в ней может быть токен), статус и задержка.
    app.layer(
        TraceLayer::new_for_http()
            .make_span_with(|req: &axum::http::Request<_>| {
                tracing::info_span!("http", method = %req.method(), path = %req.uri().path())
            })
            .on_request(())
            .on_response(DefaultOnResponse::new().level(Level::INFO)),
    )
    .layer(CompressionLayer::new().compress_when(compress_predicate()))
}

/// Сжатие по умолчанию, кроме ответов с меткой [`api::blobs::NoCompress`]
/// (блобы: `Range` и медиа).
fn compress_predicate() -> impl Predicate {
    DefaultPredicate::new().and(
        |_: axum::http::StatusCode,
         _: axum::http::Version,
         _: &axum::http::HeaderMap,
         ext: &axum::http::Extensions| ext.get::<api::blobs::NoCompress>().is_none(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ctrl+C/SIGTERM и SCM ведут в один сигнал: кто первый — тот источник, ожидающие
    /// просыпаются одинаково, повтор ничего не меняет.
    #[tokio::test]
    async fn shutdown_signal_shared_by_ctrl_c_and_service() {
        // путь SCM
        let s = ShutdownSignal::new();
        let waiter = tokio::spawn({
            let s = s.clone();
            async move { s.wait().await }
        });
        assert!(!s.is_triggered());
        s.trigger(StopSource::Service);
        s.trigger(StopSource::Signal);
        assert_eq!(waiter.await.unwrap(), StopSource::Service);
        // путь сигнала ОС (вместо Ctrl+C — готовое будущее) через тот же сигнал
        let s = ShutdownSignal::new();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        s.watch(async move {
            let _ = rx.await;
        });
        let waiter = tokio::spawn({
            let s = s.clone();
            async move { s.wait().await }
        });
        tx.send(()).unwrap();
        assert_eq!(waiter.await.unwrap(), StopSource::Signal);
        // после SCM сигнал ОС источник не подменяет
        let s = ShutdownSignal::new();
        s.trigger(StopSource::Service);
        s.watch(std::future::ready(()));
        tokio::task::yield_now().await;
        assert_eq!(s.wait().await, StopSource::Service);
    }
}
