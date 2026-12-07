//! Помощник обновления `zam-server update apply` (M8.9 §5.2–§5.3): берёт задачу (запрос сервера
//! `request.json` или `--to <V>` из консоли), сам читает выпуск на GitHub, качает и проверяет
//! комплект, останавливает службу, заменяет файлы с описью отката, обновляет юниты, запускает
//! службу и ждёт `/health` новой версии; сбой запуска — откат (базы — копиями миграции новым
//! бинарником, файлы — по описи, прежние юниты, запуск и `/health` прежней версии).
//!
//! **Доверие (§5.2, решения контроллера).** Из запроса берётся только версия (лишние поля
//! игнорируются), только новее установленной (проба `<install_dir>/zam-server --version`; иначе
//! `failed`, ни один файл не тронут). `api_url` и ссылки архивов — `https://` (`http://` на
//! петле — только в отладочной сборке, для тестов). Размер — из API, SHA-256 — из `SHA256SUMS`
//! выпуска, распакованный `stage/zam-server --version` должен назвать целевую версию.
//!
//! **Linux от root** (`super::fsowner`; ревью T4, финальный обзор): первым делом — сброс
//! дополнительных групп root (`setgroups(0)`, под `sudo` они остаются). Конфигурация, каталог
//! установки, `zam-server` в нём и все каталоги их путей — root без записи группе и прочим,
//! каталог данных — не root и (служба systemd) принадлежит пользователю службы (`User=` юнита),
//! иначе отказ до любого действия; перед остановкой службы — то же для каталогов комплекта внутри
//! каталога установки (настоящий каталог, не ссылка). Рабочий каталог — `<install_dir>/.update`
//! (`0700`, службе недоступен). Файлы
//! `<data_dir>/update/` (`status.json`, `update.log`, `request.json`) поток трогает только с
//! правами файловой системы владельца каталога данных (`setfsuid`/`setfsgid` на время операции;
//! `O_NOFOLLOW` и предел чтения — в `super::job`); откат баз — дочерний `zam-server rollback` с
//! его uid/gid; базы root не открывает. Windows: рабочий каталог — `<data_dir>\update`, каталоги
//! загрузки и копии прежних файлов создаются сразу с DACL «SYSTEM, администраторы, создатель»
//! (`vault::acl::create_private_dir`).
//!
//! **Ход и сервер.** `status.json` пишется на каждом шаге (`downloading` → `verifying` →
//! `stopping` → `installing` → `starting` → `done`; откат `rolling_back` → `rolled_back` |
//! `failed`), журнал — `<data_dir>/update/update.log`. Перед каждой записью `status.json`
//! перечитывается: другая задача или `failed`, записанный не помощником (сервер снял зависшую
//! задачу), — работа прекращается (файлы уже заменены — с откатом, без записи хода). На долгих
//! шагах (загрузка, проверка, остановка, ожидание `/health`) `updated_at` обновляется раз в
//! [`BEAT_EVERY`]. Взяв запрос, помощник первым делом пишет `downloading`; запрос без своей задачи
//! (`status.json` не `requested` этой версии) удаляется без действий (код 0).
//!
//! **Итог — всегда терминальный** (`done | rolled_back | failed`), в том числе при панике
//! ([`execute`] ловит её и доводит задачу: файлы заменены — возврат по описи и запуск, служба
//! остановлена — запуск) и при сигнале остановки (Unix: SIGTERM, SIGINT, SIGHUP — `systemctl
//! stop`, выключение системы, Ctrl+C): обработчик только ставит флаг, помощник проверяет его на
//! каждом шаге, в ожидании запроса выпуска, загрузки, пробы версии распакованного сервера и
//! `/health`, после остановки и запуска службы и между файлами замены — и идёт тем же путём, что
//! после паники, итог `failed` «прервано сигналом …». Сам откат сигналом не прерывается:
//! повторный сигнал помощника не завершает, дочерние процессы (`systemctl`, `service install`,
//! `zam-server rollback`) идут в своей группе процессов (`crate::service::children_in_own_group`)
//! — Ctrl+C и обрыв SSH их не задевают; под systemd юнит помощника даёт на откат
//! `TimeoutStopSec` = `start_timeout_s` + предел отката баз ([`ROLLBACK_DBS_LIMIT`]) + 5 мин
//! (`KillMode=mixed`, `crate::service::systemd::update_stop_timeout`). Строки хода в stderr при
//! оборванном терминале не роняют помощника (ошибка записи пропускается). Путь описи
//! отката (`rollback.json`) — в пояснении шага `installing`. Перед остановкой службы проверяется
//! место: новые файлы, копия заменяемых и запас ([`space_plan`]). Итоговая запись `status.json`
//! — с повтором на занятость (`job::write_final_status`). Недоверенные строки (`request.json`,
//! `status.json`) в журнал и терминал — через `job::shown`. Сроки: подготовка (загрузка и
//! проверка) — до [`PREPARE_LIMIT`]; проба `--version` — до [`PROBE_TIMEOUT`]; вся
//! задача — до [`job_limit`] (Linux — меньше `TimeoutStartSec=3h` юнита помощника, Windows —
//! `start_timeout_s` + 2 ч, меньше срока, после которого сервер снимает задачу); ожидание
//! `/health` новой версии — `start_timeout_s`, но с запасом [`ROLLBACK_RESERVE`] на откат.
//!
//! **Раскладка (M8.10 §11, M4).** `signals` — флаг и обработчики сигналов остановки; `probe` —
//! дочерние процессы со сроком (проба `--version`, откат баз); `env` — конфигурация, пути и
//! журнал помощника, доверенные адреса и `/health`; `jobfile` — `status.json` своей задачи,
//! фоновый ход и сделанное; `begin` — замок и взятие задачи; `flow` — задача целиком: шаги
//! замены и итог; `prepare` — выпуск, загрузка, проверка, место; `undo` — откат и итог
//! прерванной задачи; [`pending`] — запись о намерении `pending.json` (M8.10 §9.2.2);
//! `recover` — доводка прерванного обновления `--recover` (§9.2.3–§9.2.4, §9.2.6).
//!
//! **Запись о намерении (M8.10 §9.2.2).** Перед шагом, после которого файлы установки или базы
//! могут остаться смешанными (`stopping`, `replacing`, `units`, `starting`, `rolling_back`,
//! `committed`), помощник пишет `pending.json`; после итога — удаляет (возврат файлов не удался —
//! оставляет: доводка при следующем старте не даст службе запуститься со смешанными файлами).
//! Любой обычный `update apply`, взяв замок, сначала доводит найденную запись. Начало задачи
//! (`since` копий миграции) — часы помощника (`pending.started_at`), а не поле `status.json`,
//! которое пишет пользователь службы.
//! Публичные имена `update::apply::*` — реэкспортом отсюда. Слой `ZAM_*` конфигурации — из
//! окружения процесса; интеграционные тесты передают своё окружение (`execute_with_env`,
//! `run_with_env` — только с фичей `test-hooks`).
//!
//! Решения исполнителя M8.9 — в комментариях по месту.

mod begin;
mod env;
mod flow;
mod jobfile;
pub mod pending;
mod prepare;
mod probe;
mod recover;
mod signals;
mod undo;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicI32;
use std::time::Duration;

use zam_core::version::Version;
use zam_store::time::{fmt_ts, now};

pub use env::{WORK_DIR, exe_name, health_check, health_url, trusted_url, work_dir};
pub use flow::execute;
#[cfg(feature = "test-hooks")]
pub use flow::execute_with_env;
pub use prepare::{files_size, short_of_space, space_plan};
pub use probe::{probe_version, probe_version_until};
#[cfg(windows)]
pub use recover::at_service_start;
pub use recover::{
    EXIT_RECOVERED, RECOVER_START_LIMIT, RecoverAction, ServeGate, StartDecision, recover_plan,
    serve_block, serve_gate, start_decision,
};
pub use signals::signal_name;

use super::control::ServiceControl;
use super::fsowner;
use super::install;
use super::job::{self, JobState, JobStatus, state_name};
use env::Env;

/// Замок помощника в рабочем каталоге: один помощник на установку.
pub const LOCK_FILE: &str = "apply.lock";

/// Текст паники `p` (`catch_unwind`): `&str`, `String` или «без описания».
fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "без описания".into())
}
/// Тестовый шов аварии помощника **[решение исполнителя M8.10]** (только отладочная сборка):
/// `replacing:<k>` — `abort` после k-го заменённого файла (k = число файлов — после замены всех).
/// Шага `starting` у шва нет: в тестах помощник идёт с `--no-service`, где шаг недостижим
/// (раунд 1 рецензии T5, Minor 6); доводку с него проверяет запись этого шага.
pub const TEST_CRASH_ENV: &str = "ZAM_TEST_UPDATE_CRASH";
/// Срок пробы `zam-server --version`: 120 с (M8.9 T11, решение владельца «результат не терять из-за
/// таймаута»): Защитник Windows проверяет только что распакованный exe (~190 МБ) при первом запуске
/// дольше 10 с. Исправный exe отвечает сразу; зависший обнаружится через 2 мин. Пробы идут до
/// остановки службы: распакованный сервер — внутри срока подготовки [`PREPARE_LIMIT`], с ходом и
/// опросом сигнала; установленный — до начала задачи (`--to`) или сразу после её первого хода
/// (`--request`; сервер снимает шаг без хода лишь через `start_timeout_s` + 3 ч).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(120);
/// Запас ожидания потока пробы сверх [`PROBE_TIMEOUT`] (M8.9, волна правок стыков, W6.1): `kill`,
/// `wait` и поток чтения вывода после срока пробы. Им же ждётся поток пробы после сигнала — она
/// убивает свой процесс сама ([`probe_version_until`]).
pub const PROBE_SPARE: Duration = Duration::from_secs(5);
/// Ожидание потока загрузки после сигнала или срока (M8.10 §11, D29): загрузка бросает файл по
/// флагу остановки (между блоками тела и в паузах повторов), уборка каталога загрузки — после.
pub const FETCH_SETTLE: Duration = Duration::from_secs(10);
/// Период обновления `updated_at` на долгих шагах: живой ход для `update status` и WebUI (сервер
/// снимает шаг без хода дольше `start_timeout_s` + 3 ч, `job::stale`).
pub const BEAT_EVERY: Duration = Duration::from_secs(30);
/// Тестовый шов периода фонового хода (M8.10 §11, D31): не 0 — период в миллисекундах вместо
/// [`BEAT_EVERY`] (фича `test-hooks`; тест ставит его до запуска помощника).
#[cfg(feature = "test-hooks")]
pub static BEAT_EVERY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Период фонового хода: [`BEAT_EVERY`] или тестовый [`BEAT_EVERY_MS`].
fn beat_every() -> Duration {
    #[cfg(feature = "test-hooks")]
    {
        let ms = BEAT_EVERY_MS.load(std::sync::atomic::Ordering::SeqCst);
        if ms != 0 {
            return Duration::from_millis(ms);
        }
    }
    BEAT_EVERY
}
/// Срок подготовки (выпуск, загрузка, проверка, распаковка) **[решение исполнителя M8.9]**:
/// 340 МБ на канале 1 Мбит/с — 45 мин; дольше — `failed`, служба не тронута.
pub const PREPARE_LIMIT: Duration = Duration::from_secs(50 * 60);
/// Запас на откат после ожидания `/health` новой версии **[решение исполнителя M8.9]**.
pub const ROLLBACK_RESERVE: Duration = Duration::from_secs(20 * 60);
/// Предел `SHA256SUMS`, байт.
const SUMS_MAX: u64 = 1 << 20;
/// Предел журнала помощника: больше — прежний уходит в `update.log.1`.
const LOG_MAX: u64 = 1 << 20;
/// Период опроса `/health` и состояния службы.
const POLL: Duration = Duration::from_millis(500);
/// Запас свободного места сверх расчёта замены ([`space_plan`]), байт.
pub const SPACE_RESERVE: u64 = 64 << 20;
/// Предел ожидания дочернего `zam-server rollback` при откате баз (M8.9 T11): защита от
/// зависания — FIFO или зависшая сетевая ФС вместо файла базы, замок, который не отпускается.
/// Обычный откат даже большой базы (копия миграции переименовывается на место) укладывается с
/// большим запасом. По истечении процесс убивается, итог задачи — отказ с этим сроком.
pub(crate) const ROLLBACK_DBS_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Срок для человека: «N мин», «N с» или «N мин M с» (доли секунды отбрасываются).
fn span_text(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 60, s % 60) {
        (0, s) => format!("{s} с"),
        (m, 0) => format!("{m} мин"),
        (m, s) => format!("{m} мин {s} с"),
    }
}

/// Откуда задача.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Запрос сервера `<data_dir>/update/request.json` (кнопка «Обновить»).
    Request,
    /// Версия из консоли (`--to <V>`).
    To(Version),
    /// Доводка прерванного обновления (`--recover`, M8.10 §9.2.4): `restart` — с управлением
    /// службой (остановка, доводка, запуск и `/health` прежней версии), `force_rollback` —
    /// защитные строки таблицы §9.2.3 выполняют откат (только вручную).
    Recover { restart: bool, force_rollback: bool },
}

/// Аргументы `update apply`.
#[derive(Debug, Clone)]
pub struct ApplyArgs {
    /// Конфигурация сервера (Linux — та, что в юните помощника, root).
    pub config: PathBuf,
    /// Имя службы (`None` — по умолчанию `zam-server`).
    pub service: Option<String>,
    /// Каталог установки (`None` — каталог своего exe).
    pub install_dir: Option<PathBuf>,
    pub source: Source,
    /// Сервер не служба: помощник требует, чтобы он был остановлен, и не запускает его.
    pub no_service: bool,
    /// Тесты: срок `/health` новой версии вместо `[update] start_timeout_s` (решение R2: не ключ
    /// конфигурации).
    pub start_timeout: Option<Duration>,
    /// Флаг прерывания: номер сигнала, 0 — не было; `None` — флаг процесса (его ставят
    /// обработчики сигналов [`cli`]). Тесты ставят свой флаг из тестовой службы — как сигнал
    /// посреди шага.
    pub interrupt: Option<Arc<AtomicI32>>,
}

/// Итог помощника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Задача доведена до итога — её ход (`done`, `rolled_back`, `failed`).
    Job(JobStatus),
    /// Делать нечего: запроса нет или он без своей задачи (удалён) — код 0.
    Idle(String),
    /// Задача не начата или прекращена (конфигурация, замок, идёт другая задача, `status.json`
    /// перехвачен) — код 1.
    Refused(String),
    /// Доводка `--recover` выполнена или отказала до действий (M8.10 §9.2.4): итог человеку;
    /// `consistent` — файлы установки согласованы (иначе код 1 и запись о намерении остаётся).
    Recovered { message: String, consistent: bool },
}

impl Outcome {
    /// Код выхода `update apply`: 0 — `done`, делать нечего или доводка с согласованными файлами
    /// (M8.10 §9.2.4: код 1 юнита `-recover` не даёт службе стартовать), 1 — прочее.
    pub fn exit_code(&self) -> i32 {
        match self {
            Outcome::Job(s) if s.state == JobState::Done => 0,
            Outcome::Idle(_) => 0,
            Outcome::Recovered { consistent, .. } => i32::from(!consistent),
            _ => 1,
        }
    }
}

/// Замок помощника рабочего каталога `work` свободен (файла замка нет — тоже): открыть, взять
/// без ожидания и сразу отпустить. Не прочитан — занят (не мешать тому, кто его держит).
pub fn lock_free(work: &Path) -> bool {
    match std::fs::File::open(work.join(LOCK_FILE)) {
        Ok(f) => match f.try_lock() {
            Ok(()) => {
                let _ = f.unlock();
                true
            }
            Err(_) => false,
        },
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Помощник целиком (см. модуль): итог задачи. «Делать нечего» — `status.json` как есть (нет —
/// пустая задача `done` с причиной в `message`); отказ — пустая задача `failed` с причиной.
pub fn run(
    args: &ApplyArgs,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> JobStatus {
    job_status(execute(args, ctl, health))
}

/// [`run`] с окружением слоя `ZAM_*` конфигурации `env` вместо окружения процесса — для
/// интеграционных тестов (фича `test-hooks`, [`execute_with_env`]).
#[cfg(feature = "test-hooks")]
pub fn run_with_env(
    args: &ApplyArgs,
    env: Vec<(String, String)>,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> JobStatus {
    job_status(execute_with_env(args, env, ctl, health))
}

/// Итог помощника задачей для [`run`]: «делать нечего» — пустая задача `done` с причиной в
/// `message`, отказ — пустая задача `failed` с причиной.
fn job_status(out: Outcome) -> JobStatus {
    let blank = |state, message: Option<String>, error: Option<String>| {
        let ts = fmt_ts(now());
        JobStatus {
            job: String::new(),
            from: String::new(),
            to: String::new(),
            state,
            started_at: ts.clone(),
            updated_at: ts,
            message,
            error,
            backup: None,
        }
    };
    match out {
        Outcome::Job(s) => s,
        Outcome::Idle(r) => blank(JobState::Done, Some(r), None),
        Outcome::Refused(r) => blank(JobState::Failed, None, Some(r)),
        Outcome::Recovered {
            message,
            consistent: true,
        } => blank(JobState::Done, Some(message), None),
        Outcome::Recovered { message, .. } => blank(JobState::Failed, None, Some(message)),
    }
}

/// Общий срок задачи от старта помощника: Linux — `TimeoutStartSec=3h` юнита без 5 мин (итог
/// пишется до того, как systemd прервёт помощника); прочие — `start_timeout` + 2 ч (меньше срока
/// `start_timeout_s` + 3 ч, после которого сервер снимает задачу как прерванную).
pub fn job_limit(start_timeout: Duration) -> Duration {
    if cfg!(windows) {
        start_timeout + Duration::from_secs(2 * 3600)
    } else {
        Duration::from_secs(3 * 3600 - 5 * 60)
    }
}

/// Ход задачи человеку (`update status`): шаг, версии, время, пояснение и ошибка, копия перед
/// обновлением, журнал. Строки `status.json` — через [`job::shown`] (файл пишет пользователь
/// службы: управляющие символы не попадают в терминал).
pub fn status_text(status: Option<&JobStatus>, log: &Path) -> String {
    let Some(s) = status else {
        return format!(
            "обновлений сервера не было (нет status.json); журнал помощника — {}",
            log.display()
        );
    };
    let state = state_name(s.state);
    let sh = |v: &str| job::shown(v);
    let mut t = format!(
        "задача {}: {state}{}\nверсии: {} → {}\nначата: {}\nход: {}",
        sh(&s.job),
        if s.state.terminal() {
            " (итог)"
        } else {
            " (идёт)"
        },
        sh(&s.from),
        sh(&s.to),
        sh(&s.started_at),
        sh(&s.updated_at)
    );
    if let Some(m) = &s.message {
        t.push_str(&format!("\nпояснение: {}", sh(m)));
    }
    if let Some(e) = &s.error {
        t.push_str(&format!("\nошибка: {}", sh(e)));
    }
    if let Some(b) = &s.backup {
        t.push_str(&format!("\nкопия перед обновлением: {}", sh(b)));
    }
    t.push_str(&format!("\nжурнал помощника: {}", log.display()));
    t
}

/// Каталог копии прежних файлов версии `from` в рабочем каталоге помощника `work`.
pub fn rollback_dir(work: &Path, from: &str) -> PathBuf {
    work.join(format!("rollback-{from}"))
}

/// Опись отката (`rollback.json`) версии `from` в рабочем каталоге помощника `work`.
pub fn rollback_manifest(work: &Path, from: &str) -> PathBuf {
    rollback_dir(work, from).join(install::MANIFEST_FILE)
}

/// Проверка `/health`: отвечает ли сервер версией.
type Health = dyn Fn(&Version) -> bool;

/// `update apply` из командной строки: настоящая служба ([`super::control`]), `/health` по
/// конфигурации; печать итога; код выхода ([`Outcome::exit_code`]). Первым делом, до любых
/// потоков: сброс дополнительных групп root (`fsowner::drop_supplementary_groups`) и обработчики
/// сигналов остановки (Unix).
pub fn cli(args: &ApplyArgs) -> i32 {
    if let Err(e) = fsowner::drop_supplementary_groups() {
        eprintln!("ошибка: {e}");
        return 1;
    }
    #[cfg(unix)]
    if let Err(e) = signals::install_signal_handlers() {
        eprintln!(
            "предупреждение: обработчики сигналов не поставлены ({e}): сигнал остановки посреди \
             замены файлов завершит помощника без отката"
        );
    }
    crate::service::children_in_own_group();
    let env = Env::load(args, None);
    let (ctl, health): (Box<dyn ServiceControl>, Box<Health>) = match &env {
        Ok(e) => {
            let name = args
                .service
                .clone()
                .unwrap_or_else(|| crate::service::DEFAULT_NAME.to_string());
            let ctl: Box<dyn ServiceControl> = if args.no_service {
                Box::new(super::control::NoService {
                    data_dir: e.data_dir.clone(),
                })
            } else if cfg!(windows) {
                Box::new(super::control::Scm { name })
            } else {
                Box::new(super::control::Systemd::detect(&name, &e.config))
            };
            (ctl, Box::new(health_check(&health_url(&e.cfg))))
        }
        Err(msg) => {
            eprintln!("ошибка: {msg}");
            // доводка: код 1 — только несогласованные файлы установки (M8.10 §9.2.4, F3), иначе
            // юнит `-recover` не дал бы службе стартовать из-за конфигурации
            return i32::from(!matches!(args.source, Source::Recover { .. }));
        }
    };
    let out = execute(args, ctl.as_ref(), health.as_ref());
    match &out {
        Outcome::Job(s) => {
            let log = env
                .as_ref()
                .map(|e| e.update_dir.join(job::LOG_FILE))
                .unwrap_or_default();
            println!("{}", status_text(Some(s), &log));
        }
        Outcome::Idle(r) => println!("{r}"),
        Outcome::Refused(r) => eprintln!("ошибка: {r}"),
        Outcome::Recovered {
            message,
            consistent: true,
        } => println!("{message}"),
        Outcome::Recovered { message, .. } => eprintln!("ошибка: {message}"),
    }
    out.exit_code()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// W6.1: срок в тексте отказа шага — фактический и от начала помощника (`deadline − t0` в
    /// `Helper::polled_settle`), не длительность самой пробы (доправка волны стыков, m4). Проба
    /// в начале подготовки — срок подготовки «50 мин»; проба за минуту до края — полные 120 с и
    /// запас 5 с продлевают его до «51 мин 5 с».
    #[test]
    fn span_text_forms() {
        assert_eq!(span_text(PREPARE_LIMIT), "50 мин");
        assert_eq!(span_text(Duration::from_millis(3_005_700)), "50 мин 5 с");
        assert_eq!(span_text(Duration::from_secs(45)), "45 с");
        let t0 = Instant::now();
        let deadline = t0 + PREPARE_LIMIT;
        let early = t0 + Duration::from_secs(60);
        let (until, wait) = probe::probe_window(deadline, early);
        assert_eq!(until, early + PROBE_TIMEOUT);
        assert_eq!(span_text(wait - t0), "50 мин");
        let late = deadline - Duration::from_secs(60);
        let (until, wait) = probe::probe_window(deadline, late);
        assert_eq!(until, late + PROBE_TIMEOUT, "проба — полные 120 с");
        assert_eq!(span_text(wait - t0), "51 мин 5 с");
    }

    /// Общий срок задачи: Linux — меньше `TimeoutStartSec=3h` юнита, Windows — срок запуска + 2 ч.
    #[test]
    fn job_limit_fits_unit_and_server() {
        let st = Duration::from_secs(600);
        if cfg!(windows) {
            assert_eq!(job_limit(st), st + Duration::from_secs(7200));
        } else {
            assert!(job_limit(st) < Duration::from_secs(3 * 3600));
        }
        assert!(PREPARE_LIMIT + ROLLBACK_RESERVE < job_limit(Duration::ZERO));
    }

    /// Ход человеку: «идёт» у нетерминального шага, пояснение без ошибки.
    #[test]
    fn status_text_running_step() {
        let s = JobStatus {
            job: "j".into(),
            from: "0.0.33".into(),
            to: "0.0.34".into(),
            state: JobState::Downloading,
            started_at: "t0".into(),
            updated_at: "t1".into(),
            message: Some("загрузка".into()),
            error: None,
            backup: None,
        };
        let t = status_text(Some(&s), Path::new("update.log"));
        assert!(
            t.contains("downloading (идёт)") && t.contains("пояснение: загрузка"),
            "{t}"
        );
        assert!(!t.contains("ошибка"), "{t}");
    }
}
