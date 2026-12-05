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
//! повторный сигнал помощника не завершает, дочерние процессы (`systemctl`, `service install`, `zam-server rollback`) идут в
//! своей группе процессов (`crate::service::children_in_own_group`) — Ctrl+C и обрыв SSH их не
//! задевают; под systemd юнит помощника даёт на откат `TimeoutStopSec` = `start_timeout_s` +
//! предел отката баз ([`ROLLBACK_DBS_LIMIT`]) + 5 мин (`KillMode=mixed`,
//! `crate::service::systemd::update_stop_timeout`). Строки хода в stderr при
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
//! Решения исполнителя M8.9 — в комментариях по месту.

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use zam_core::version::{self, PLATFORM, TEST_VERSION_ENV, Version};
use zam_store::time::{fmt_ts, now, parse_ts};

use super::control::ServiceControl;
use super::fsowner::{self, Owner};
use super::install::{self, RollbackManifest};
use super::job::{self, JobState, JobStatus, state_name};
use super::releases;
use crate::config::{CliOverrides, ServerConfig};

/// Замок помощника в рабочем каталоге: один помощник на установку.
pub const LOCK_FILE: &str = "apply.lock";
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
/// Период обновления `updated_at` на долгих шагах: живой ход для `update status` и WebUI (сервер
/// снимает шаг без хода дольше `start_timeout_s` + 3 ч, `job::stale`).
pub const BEAT_EVERY: Duration = Duration::from_secs(30);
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

/// Номер сигнала, прервавшего помощника (Unix: SIGTERM, SIGINT, SIGHUP — обработчики ставит
/// [`cli`]); 0 — не было. Тесты подставляют свой флаг ([`ApplyArgs::interrupt`]).
static SIGNAL: AtomicI32 = AtomicI32::new(0);

/// Сроки пробы распакованного сервера, начатой в `now` при сроке подготовки `deadline` (W6.1):
/// сама проба — до `now + PROBE_TIMEOUT`, её поток ждётся до большего из `deadline` и конца пробы
/// с запасом [`PROBE_SPARE`]. Проба у края срока подготовки продлевает его — текст отказа шага
/// называет этот срок от начала помощника ([`span_text`]: «51 мин 5 с», если проба началась за
/// минуту до края 50 мин).
fn probe_window(deadline: Instant, now: Instant) -> (Instant, Instant) {
    let probe_until = now + PROBE_TIMEOUT;
    (probe_until, deadline.max(probe_until + PROBE_SPARE))
}

/// Срок для человека: «N мин», «N с» или «N мин M с» (доли секунды отбрасываются).
fn span_text(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 60, s % 60) {
        (0, s) => format!("{s} с"),
        (m, 0) => format!("{m} мин"),
        (m, s) => format!("{m} мин {s} с"),
    }
}

/// Имя сигнала по номеру (Linux): 15 — SIGTERM, 2 — SIGINT, 1 — SIGHUP.
pub fn signal_name(n: i32) -> String {
    match n {
        15 => "SIGTERM".into(),
        2 => "SIGINT".into(),
        1 => "SIGHUP".into(),
        n => format!("сигнал {n}"),
    }
}

/// Причина итога задачи, прерванной сигналом `n`.
fn signal_reason(n: i32) -> String {
    format!(
        "прервано сигналом {} (остановка помощника или выключение системы)",
        signal_name(n)
    )
}

/// Обработчики SIGTERM, SIGINT, SIGHUP помощника (Unix): номер сигнала — в [`SIGNAL`], задачу до
/// итога доводит сам помощник. `SA_RESTART`: ожидание дочерних процессов (`systemctl`,
/// `zam-server rollback`), чтение и запись не обрываются ошибкой `EINTR`. Повторный сигнал
/// процесс не завершает; дочерние процессы — в своей группе (сигналы терминала их не задевают):
/// откат сигналом не прерывается — его обрывает только SIGKILL (под systemd — по
/// `TimeoutStopSec` юнита помощника).
#[cfg(unix)]
fn install_signal_handlers() -> std::io::Result<()> {
    extern "C" fn on_signal(sig: libc::c_int) {
        // в обработчике — только атомарная запись (безопасна для сигналов)
        SIGNAL.store(sig, Ordering::SeqCst);
    }
    let handler: extern "C" fn(libc::c_int) = on_signal;
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: sigaction — структура C, нули допустимы; маска пустая; обработчик только
        // пишет атомарную переменную
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Откуда задача.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Запрос сервера `<data_dir>/update/request.json` (кнопка «Обновить»).
    Request,
    /// Версия из консоли (`--to <V>`).
    To(Version),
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
    /// Окружение слоя `ZAM_*` конфигурации; `None` — окружение процесса (тесты передают своё:
    /// `ZAM_*` окружения теста, например `ZAM_REQUIRE_ML` в CI, — не ключи конфигурации).
    pub env: Option<Vec<(String, String)>>,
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
}

impl Outcome {
    /// Код выхода `update apply`: 0 — `done` или делать нечего, 1 — прочее.
    pub fn exit_code(&self) -> i32 {
        match self {
            Outcome::Job(s) if s.state == JobState::Done => 0,
            Outcome::Idle(_) => 0,
            _ => 1,
        }
    }
}

/// Помощник целиком (см. модуль): итог задачи. «Делать нечего» — `status.json` как есть (нет —
/// пустая задача `done` с причиной в `message`); отказ — пустая задача `failed` с причиной.
pub fn run(
    args: &ApplyArgs,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> JobStatus {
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
    match execute(args, ctl, health) {
        Outcome::Job(s) => s,
        Outcome::Idle(r) => blank(JobState::Done, Some(r), None),
        Outcome::Refused(r) => blank(JobState::Failed, None, Some(r)),
    }
}

/// Имя исполняемого файла сервера.
pub fn exe_name() -> &'static str {
    if cfg!(windows) {
        "zam-server.exe"
    } else {
        "zam-server"
    }
}

/// Рабочий каталог помощника: Linux — `<install_dir>/.update` (root, службе недоступен), прочие —
/// `<update_dir>` (`<data_dir>/update`).
pub fn work_dir(install_dir: &Path, update_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        update_dir.to_path_buf()
    } else {
        install_dir.join(".update")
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

/// `https://`, или (только отладочная сборка) `http://` на петле (`zam_fetch::is_loopback`) —
/// адрес, которому помощник доверяет (§5.2).
pub fn trusted_url(url: &str) -> bool {
    let has = |p: &str| {
        url.get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    };
    // http:// на петле — только отладочная сборка (тесты с поддельным API); выпускная — только
    // https:// (ревью T4, Important 2)
    has("https://") || (cfg!(debug_assertions) && has("http://") && zam_fetch::is_loopback(url))
}

/// Адрес `/health` сервера по конфигурации: `0.0.0.0`/`[::]` — петля того же семейства.
pub fn health_url(cfg: &ServerConfig) -> String {
    let bind = cfg.server.bind;
    let ip = match bind.ip() {
        std::net::IpAddr::V4(a) if a.is_unspecified() => {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
        std::net::IpAddr::V6(a) if a.is_unspecified() => {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        }
        ip => ip,
    };
    let addr = std::net::SocketAddr::new(ip, bind.port());
    format!("http://{addr}{}/api/v1/health", cfg.server.base_path)
}

/// Проверка `/health` по адресу `url`: версия ответа равна ожидаемой (срок запроса 5 с, без
/// прокси).
pub fn health_check(url: &str) -> impl Fn(&Version) -> bool + use<> {
    let url = url.to_string();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .proxy(None)
        .build()
        .into();
    move |want: &Version| {
        let Ok(resp) = agent.get(&url).call() else {
            return false;
        };
        let Ok(body) = resp.into_body().with_config().limit(1 << 20).read_to_vec() else {
            return false;
        };
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["version"].as_str().and_then(version::parse))
            .is_some_and(|got| got == *want)
    }
}

/// Предел ожидания дочернего `zam-server rollback` при откате баз (M8.9 T11): защита от
/// зависания — FIFO или зависшая сетевая ФС вместо файла базы, замок, который не отпускается.
/// Обычный откат даже большой базы (копия миграции переименовывается на место) укладывается с
/// большим запасом. По истечении процесс убивается, итог задачи — отказ с этим сроком.
pub(crate) const ROLLBACK_DBS_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Итог дочернего процесса со сроком ([`output_within`]): `status` — `None`, если процесс не
/// уложился и убит; вывод — что успел написать.
struct LimitedOutput {
    status: Option<std::process::ExitStatus>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Запуск пробы `cmd` (`what` — как её назвать в ошибке) с выводом в память (первые 4 КиБ stdout)
/// и ожиданием выхода до `until`: опрос раз в 20 мс; срок вышел или `stop()` — процесс убивается
/// (`kill` и `wait`) и ошибка «не ответил за N с» или «прервано сигналом». Итог — код выхода и
/// вывод.
fn probe_output(
    mut cmd: Command,
    what: &str,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<(std::process::ExitStatus, String), String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{what} не запущен: {e}"))?;
    let mut out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = std::io::Read::read_to_string(&mut std::io::Read::take(o, 4096), &mut s);
        }
        s
    });
    let t0 = Instant::now();
    let status = loop {
        let halt = match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if stop() => " прервано сигналом".to_string(),
            Ok(None) if Instant::now() >= until => {
                let s = (t0.elapsed().as_millis() + 500) / 1000;
                format!(" не ответил за {s} с")
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) => format!(": {e}"),
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{what}{halt}"));
    };
    Ok((status, reader.join().unwrap_or_default()))
}

/// Запускает `cmd` (stdout и stderr — в память, читаются отдельными потоками) и ждёт выхода до
/// `limit`; не уложился — процесс убивается (`kill` и `wait`), `status` — `None`. Потоки чтения
/// ждутся до закрытия каналов: процесс без своих дочерних (`zam-server rollback` их не запускает)
/// закрывает их с выходом; внук, унаследовавший канал, держал бы ожидание до своего выхода.
fn output_within(cmd: &mut Command, limit: Duration) -> std::io::Result<LimitedOutput> {
    fn drain<R: std::io::Read + Send + 'static>(p: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut p) = p {
                let _ = p.read_to_end(&mut v);
            }
            v
        })
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            res => {
                let _ = child.kill();
                let _ = child.wait();
                res?;
                break None;
            }
        }
    };
    Ok(LimitedOutput {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// Версия исполняемого файла сервера: `exe --version` (`zam-server X (sha)`, имя программы
/// снимается) без тестовой подмены версии вызывающего (`TEST_VERSION_ENV`), срок
/// [`PROBE_TIMEOUT`]; сигнал помощника ([`SIGNAL`]) прерывает пробу с убийством процесса.
pub fn probe_version(exe: &Path) -> Result<Version, String> {
    probe_version_until(exe, Instant::now() + PROBE_TIMEOUT, &|| {
        SIGNAL.load(Ordering::SeqCst) != 0
    })
}

/// [`probe_version`] до момента `until`; `stop` — флаг прерывания (сигнал помощника),
/// опрашивается в цикле ожидания. Срок вышел или флаг поднят — процесс пробы убивается (`kill` и
/// `wait`), а не бросается живым (M8.9, волна правок стыков, W6.2: зависший `--version` пережил
/// бы помощника).
pub fn probe_version_until(
    exe: &Path,
    until: Instant,
    stop: &dyn Fn() -> bool,
) -> Result<Version, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .env_remove(TEST_VERSION_ENV)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = exe.parent() {
        cmd.current_dir(d);
    }
    let what = format!("{} --version", exe.display());
    let (status, text) = probe_output(cmd, &what, until, stop)?;
    if !status.success() {
        return Err(format!("{} --version завершился с {status}", exe.display()));
    }
    let line = text.lines().next().unwrap_or("").trim();
    line.split_once(' ')
        .and_then(|(_, rest)| version::parse(rest))
        .ok_or_else(|| format!("{} --version: не версия «{line}»", exe.display()))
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

/// Сумма размеров файлов `files` (пути относительно `root`); нет файла — 0.
pub fn files_size(root: &Path, files: &[PathBuf]) -> u64 {
    files
        .iter()
        .filter_map(|rel| std::fs::symlink_metadata(root.join(rel)).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .fold(0, u64::saturating_add)
}

/// Место для замены файлов (после распаковки, до остановки службы): `(каталог, нужно байт)`. Том
/// установки — новые файлы (`stage`, `stage_bytes`: каждый ложится рядом с целью временным файлом)
/// и заменяемые прежние (`replaced_bytes`: Linux — их копия в `<установка>/.update`, Windows —
/// занятый файл уходит в `*.old-<n>`); том рабочего каталога — копия прежних. К каждому —
/// [`SPACE_RESERVE`]. Каталоги на одном томе — решает больший итог (у тома установки он не меньше).
pub fn space_plan(
    install: &Path,
    work: &Path,
    stage_bytes: u64,
    replaced_bytes: u64,
) -> [(PathBuf, u64); 2] {
    [
        (
            install.to_path_buf(),
            stage_bytes
                .saturating_add(replaced_bytes)
                .saturating_add(SPACE_RESERVE),
        ),
        (
            work.to_path_buf(),
            replaced_bytes.saturating_add(SPACE_RESERVE),
        ),
    ]
}

/// Не хватает места на томе каталога `dir`: свободно `free`, нужно `need` байт — причина `failed`.
pub fn short_of_space(dir: &Path, free: u64, need: u64) -> Option<String> {
    let mb = |b: u64| b.div_ceil(1 << 20);
    (free < need).then(|| {
        format!(
            "мало места на томе {}: свободно {} МБ, для замены файлов нужно не меньше {} МБ (новые \
             файлы, копия заменяемых и запас {} МБ) — служба не останавливалась",
            dir.display(),
            free >> 20,
            mb(need),
            SPACE_RESERVE >> 20
        )
    })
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
    if let Err(e) = install_signal_handlers() {
        eprintln!(
            "предупреждение: обработчики сигналов не поставлены ({e}): сигнал остановки посреди \
             замены файлов завершит помощника без отката"
        );
    }
    crate::service::children_in_own_group();
    let env = Env::load(args);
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
            return 1;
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
    }
    out.exit_code()
}

/// Конфигурация и пути помощника.
struct Env {
    cfg: ServerConfig,
    config: PathBuf,
    install_dir: PathBuf,
    data_dir: PathBuf,
    update_dir: PathBuf,
    work: PathBuf,
    /// Linux от root: владелец каталога данных — с его правами файловой системы помощник трогает
    /// `<data_dir>/update/` и метки каталога данных, от его имени — откат баз (`super::fsowner`).
    owner: Option<Owner>,
}

impl Env {
    /// Linux от root — сначала доверие (ревью T4, Important 2; финальный обзор): файл
    /// конфигурации, каталог установки, `zam-server` в нём (root его запускает: проба версии,
    /// `service install`, откат баз) и все каталоги их путей — root и закрыты на запись группе и
    /// прочим (`fsowner::check_root_owned`); каталог данных — не root (`fsowner::data_owner`).
    /// Иначе — отказ до любого действия (ничего не пишется).
    fn load(args: &ApplyArgs) -> Result<Env, String> {
        let config = std::path::absolute(&args.config)
            .map_err(|e| format!("путь конфигурации {}: {e}", args.config.display()))?;
        let install_dir = match &args.install_dir {
            Some(d) => d.clone(),
            None => std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .ok_or("каталог zam-server не найден: укажите --install-dir")?,
        };
        let install_dir = std::path::absolute(&install_dir)
            .map_err(|e| format!("каталог установки {}: {e}", install_dir.display()))?;
        #[cfg(unix)]
        if fsowner::is_root() {
            fsowner::check_root_owned(&config)?;
            fsowner::check_root_owned(&install_dir)?;
            fsowner::check_root_owned(&install_dir.join(exe_name()))?;
        }
        let env: Vec<(String, String)> = match &args.env {
            Some(e) => e.clone(),
            // `vars()` паникует на не-Unicode значении: такие переменные пропускаются
            None => std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
        };
        let cfg = crate::config::load(Some(&config), &env, &CliOverrides::default())
            .map_err(|e| format!("конфигурация {}: {e}", config.display()))?;
        // относительный `data_dir` — от каталога установки, как у службы (её рабочий каталог)
        let data_dir = crate::service::absolute_in(&install_dir, &cfg.data_dir);
        let update_dir = super::update_dir(&data_dir);
        let work = work_dir(&install_dir, &update_dir);
        let owner = fsowner::data_owner(&data_dir)?;
        Ok(Env {
            cfg,
            config,
            install_dir,
            data_dir,
            update_dir,
            work,
            owner,
        })
    }

    fn exe(&self) -> PathBuf {
        self.install_dir.join(exe_name())
    }

    /// Операция с файлами каталога данных — с правами его владельца (`fsowner::run_as`).
    fn fs<T>(&self, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
        fsowner::run_as(self.owner, f)
    }
}

/// Журнал помощника `<data_dir>/update/update.log` (дописывается с правами владельца каталога
/// данных, ссылка на месте журнала не разыменуется; строки — и в stderr).
#[derive(Clone)]
struct Log {
    dir: PathBuf,
    owner: Option<Owner>,
}

impl Log {
    fn new(env: &Env) -> Log {
        let log = Log {
            dir: env.update_dir.clone(),
            owner: env.owner,
        };
        let _ = fsowner::run_as(log.owner, || {
            job::rotate_log(&log.dir, LOG_MAX);
            Ok(())
        });
        log
    }

    /// Строка хода: в stderr и в журнал. Запись в stderr — без паники (`eprint!` паникует на
    /// ошибке записи): терминал оборван (SSH, закрытое окно) — строка только в журнале, задача
    /// доводится до итога.
    fn line(&self, msg: &str) {
        use std::io::Write as _;
        let text = format!("{} {msg}\n", fmt_ts(now()));
        let _ = std::io::stderr().write_all(text.as_bytes());
        if let Err(e) = fsowner::run_as(self.owner, || job::append_log(&self.dir, &text)) {
            let _ = writeln!(
                std::io::stderr(),
                "журнал помощника {} не дописан: {e}",
                self.dir.display()
            );
        }
    }
}

/// `status.json` своей задачи: каждая запись — после проверки, что задача ещё своя; чтение и
/// запись — с правами владельца каталога данных.
struct JobFile {
    dir: PathBuf,
    status: JobStatus,
    owner: Option<Owner>,
    log: Log,
    /// Задача перехвачена (другая задача или `failed` не помощником): почему.
    foreign: Option<String>,
    /// Файла ещё нет (консольная задача до первой записи).
    fresh: bool,
}

impl JobFile {
    /// Своя ли ещё задача на диске (см. модуль).
    fn check(&mut self) -> Result<(), String> {
        if let Some(f) = &self.foreign {
            return Err(f.clone());
        }
        if self.fresh {
            return Ok(());
        }
        let on_disk = fsowner::run_as(self.owner, || Ok(job::read_status(&self.dir)));
        let why = match on_disk {
            Err(e) => Some(format!("status.json не прочитан: {e}")),
            Ok(None) => Some("status.json пропал или испорчен".to_string()),
            Ok(Some(d)) if d.job != self.status.job => Some(format!(
                "в status.json другая задача {} ({})",
                job::shown(&d.job),
                state_name(d.state)
            )),
            Ok(Some(d)) if d.state.terminal() => Some(format!(
                "задачу завершил не помощник ({}): {}",
                state_name(d.state),
                job::shown(&d.error.unwrap_or_default())
            )),
            Ok(Some(_)) => None,
        };
        if let Some(w) = why {
            self.log.line(&format!(
                "задача {} перехвачена: {w}",
                job::shown(&self.status.job)
            ));
            self.foreign = Some(w.clone());
            return Err(w);
        }
        Ok(())
    }

    /// Новый ход: шаг, пояснение, ошибка (`updated_at` — сейчас). Задача не своя — `Err`, ничего
    /// не пишется. Сбой записи — строка журнала, ход продолжается.
    fn write(
        &mut self,
        state: JobState,
        message: Option<String>,
        error: Option<String>,
    ) -> Result<(), String> {
        self.check()?;
        self.status.state = state;
        self.status.message = message;
        self.status.error = error;
        self.status.updated_at = fmt_ts(now());
        self.save();
        Ok(())
    }

    /// Тот же шаг, новое `updated_at` (ход долгого шага).
    fn touch(&mut self) {
        if self.check().is_ok() {
            self.status.updated_at = fmt_ts(now());
            self.save();
        }
    }

    /// Запись хода; итог (`done | rolled_back | failed`) — с повтором `rename` на занятость
    /// (`job::write_final_status`).
    fn save(&mut self) {
        let wrote = fsowner::run_as(self.owner, || {
            if self.status.state.terminal() {
                job::write_final_status(&self.dir, &self.status)
            } else {
                job::write_status(&self.dir, &self.status)
            }
        });
        match wrote {
            Ok(()) => self.fresh = false,
            Err(e) => self.log.line(&format!("status.json не записан: {e}")),
        }
    }
}

/// Фоновый ход долгого шага: раз в [`BEAT_EVERY`] — `updated_at`; останавливается при сбросе.
struct Beat {
    stop: Option<mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Beat {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Что уже сделано — для итога после паники.
#[derive(Debug, Default, Clone)]
struct Progress {
    /// Служба останавливалась (или остановка начата).
    stopped: bool,
    /// Каталог копии прежних файлов: замена могла начаться.
    rollback_dir: Option<PathBuf>,
    /// Идёт откат (или возврат службы): сигнал его не прерывает.
    recovering: bool,
    /// Итог записан.
    finished: bool,
}

/// Сбой шага.
enum Stop {
    /// Причина `failed`.
    Fail(String),
    /// Задача перехвачена — работа прекращается.
    Foreign(String),
    /// Прервано сигналом (номер) — итог, как после паники ([`Helper::abandon`]).
    Signal(i32),
}

type Step<T> = Result<T, Stop>;

impl Stop {
    /// Причина текстом (сигнал — «прервано сигналом …»).
    fn text(self) -> String {
        match self {
            Stop::Fail(e) | Stop::Foreign(e) => e,
            Stop::Signal(n) => signal_reason(n),
        }
    }
}

impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Fail(s)
    }
}

/// Шаг не записан ([`Helper::step`]): задача перехвачена или пришёл сигнал.
enum Halt {
    Foreign(String),
    Signal(i32),
}

impl From<Halt> for Stop {
    fn from(h: Halt) -> Stop {
        match h {
            Halt::Foreign(e) => Stop::Foreign(e),
            Halt::Signal(n) => Stop::Signal(n),
        }
    }
}

/// Помощник с конфигурацией, службой и задачей.
struct Helper<'a> {
    env: Env,
    args: &'a ApplyArgs,
    ctl: &'a dyn ServiceControl,
    health: &'a dyn Fn(&Version) -> bool,
    log: Log,
    job: Arc<Mutex<JobFile>>,
    progress: Mutex<Progress>,
    start_timeout: Duration,
    t0: Instant,
    /// Начало задачи: копии миграции `*.bak-v<N>` не раньше него — этой задачи.
    since: SystemTime,
    installed: Version,
}

/// Помощник целиком (см. модуль).
pub fn execute(
    args: &ApplyArgs,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> Outcome {
    let t0 = Instant::now();
    let env = match Env::load(args) {
        Ok(e) => e,
        Err(e) => return Outcome::Refused(e),
    };
    let log = Log::new(&env);
    // от root: владелец каталога данных — пользователь службы (его правами помощник там действует)
    if let Some(o) = env.owner
        && let Err(why) = ctl.check_data_owner(&env.data_dir, o)
    {
        return not_started(&env, args, &log, why);
    }
    let _lock = match lock(&env) {
        Ok(Some(l)) => l,
        Ok(None) => {
            let why = "другой помощник обновления уже работает (apply.lock занят)";
            return not_started(&env, args, &log, why.into());
        }
        Err(e) => {
            let why = format!(
                "рабочий каталог или замок помощника {}: {e}",
                env.work.display()
            );
            return not_started(&env, args, &log, why);
        }
    };
    let begun = match begin(&env, args, &log) {
        Ok(b) => b,
        Err(out) => return *out,
    };
    let start_timeout = args
        .start_timeout
        .unwrap_or(Duration::from_secs(env.cfg.update.start_timeout_s));
    let job = Arc::new(Mutex::new(begun.job));
    let h = Helper {
        env,
        args,
        ctl,
        health,
        log: log.clone(),
        job,
        progress: Mutex::new(Progress::default()),
        start_timeout,
        t0,
        since: begun.since,
        installed: begun.installed,
    };
    let target = begun.target;
    match std::panic::catch_unwind(AssertUnwindSafe(|| h.flow(target))) {
        Ok(out) => out,
        Err(p) => {
            let what = p
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "без описания".into());
            h.abandon(format!("внутренняя ошибка помощника обновления: {what}"))
        }
    }
}

/// Замок `apply.lock` рабочего каталога; занят — `None`. Linux: рабочий каталог — `0700`, не
/// ссылка, свой.
fn lock(env: &Env) -> std::io::Result<Option<std::fs::File>> {
    prepare_work(&env.work)?;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(env.work.join(LOCK_FILE))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Рабочий каталог: Linux — `0700`, каталог (не ссылка), владелец — этот процесс; прочие —
/// создать.
fn prepare_work(work: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(work)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let m = std::fs::symlink_metadata(work)?;
        // SAFETY: geteuid без аргументов и побочных эффектов
        let me = unsafe { libc::geteuid() };
        if !m.is_dir() || m.uid() != me {
            return Err(std::io::Error::other(format!(
                "{} — не свой каталог (ссылка или чужой владелец)",
                work.display()
            )));
        }
        std::fs::set_permissions(work, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Задача не начата (владелец каталога данных — не пользователь службы; замок занят — идёт
/// другой помощник; рабочий каталог или замок недоступны).
/// Запрос сервера всё равно берётся (иначе путь-юнит запускал бы помощника снова и снова, пока
/// systemd не остановит его пределом запусков); его задача (`requested` этой версии) — `failed`
/// с причиной **[решение исполнителя M8.9]**.
fn not_started(env: &Env, args: &ApplyArgs, log: &Log, why: String) -> Outcome {
    log.line(&why);
    if args.source != Source::Request {
        return Outcome::Refused(why);
    }
    let failed = env.fs(|| {
        let req = job::take_request(&env.update_dir).unwrap_or_else(|_| {
            // неразборный или не прочитанный запрос — тоже удалить (ссылка удаляется сама)
            let _ = std::fs::remove_file(env.update_dir.join(job::REQUEST_FILE));
            None
        });
        if let Some(req) = req
            && let Some(mut s) = job::read_status(&env.update_dir)
            && s.state == JobState::Requested
            && s.to == req.version
        {
            s.state = JobState::Failed;
            s.updated_at = fmt_ts(now());
            s.error = Some(format!("обновление не начато: {why}"));
            // итог — с повтором `rename` на занятость (Windows: сервер читает status.json)
            job::write_final_status(&env.update_dir, &s)?;
            return Ok(Some(s));
        }
        Ok(None)
    });
    match failed {
        Ok(Some(s)) => Outcome::Job(s),
        Ok(None) => Outcome::Refused(why),
        Err(e) => {
            log.line(&format!("status.json не записан: {e}"));
            Outcome::Refused(why)
        }
    }
}

/// Начатая задача.
struct Begun {
    job: JobFile,
    /// Целевая версия: разобрана, новее установленной; `Err` — причина `failed`.
    target: Result<Version, String>,
    installed: Version,
    since: SystemTime,
}

/// Шаг 1 (§5.3): задача. Запрос — прочитать и удалить, своя задача (`requested` этой версии) —
/// сразу `downloading`; консоль — своя задача, если не идёт другая.
fn begin(env: &Env, args: &ApplyArgs, log: &Log) -> Result<Begun, Box<Outcome>> {
    let dir = &env.update_dir;
    let started = SystemTime::now();
    let idle = |why: String| Err(Box::new(Outcome::Idle(why)));
    let (mut file, target_str, probed) = match &args.source {
        Source::Request => {
            let req = match env.fs(|| job::take_request(dir)) {
                Ok(Some(r)) => r,
                Ok(None) => return idle("запроса обновления нет".into()),
                Err(e) => {
                    // неразборный запрос удаляется: путь-юнит не запускал бы помощника снова
                    let _ = env.fs(|| std::fs::remove_file(dir.join(job::REQUEST_FILE)));
                    let why = format!("запрос обновления не прочитан: {e}");
                    log.line(&why);
                    return match env.fs(|| Ok(job::read_status(dir))).ok().flatten() {
                        Some(s) if s.state == JobState::Requested => {
                            let mut f = job_file(env, s, log, false);
                            let _ = f.write(JobState::Failed, None, Some(why));
                            Err(Box::new(Outcome::Job(f.status)))
                        }
                        _ => idle(why),
                    };
                }
            };
            match env.fs(|| Ok(job::read_status(dir))).ok().flatten() {
                Some(s) if s.state == JobState::Requested && s.to == req.version => {
                    log.line(&format!(
                        "задача {}: запрос обновления до {} взят",
                        job::shown(&s.job),
                        job::shown(&req.version)
                    ));
                    (job_file(env, s, log, false), req.version, None)
                }
                other => {
                    let what = match other {
                        Some(s) => format!(
                            "в status.json задача {} ({}, до {})",
                            job::shown(&s.job),
                            state_name(s.state),
                            job::shown(&s.to)
                        ),
                        None => "status.json нет".into(),
                    };
                    let why = format!(
                        "запрос обновления до {} без своей задачи ({what}) — удалён без действий",
                        job::shown(&req.version)
                    );
                    log.line(&why);
                    return idle(why);
                }
            }
        }
        Source::To(v) => {
            let current = env
                .fs(|| Ok(job::read_status(dir)))
                .map_err(|e| Box::new(Outcome::Refused(format!("status.json: {e}"))))?;
            if let Some(s) = current
                && !s.state.terminal()
            {
                return Err(Box::new(Outcome::Refused(format!(
                    "обновление уже идёт (задача {}, шаг {} с {}): дождитесь его конца — \
                     zam-server update status",
                    job::shown(&s.job),
                    state_name(s.state),
                    job::shown(&s.updated_at)
                ))));
            }
            let installed = probe_version(&env.exe())
                .map_err(|e| Box::new(Outcome::Refused(format!("установленный сервер: {e}"))))?;
            let ts = fmt_ts(now());
            let s = JobStatus {
                job: zam_core::Id::new().to_string(),
                from: installed.to_string(),
                to: v.to_string(),
                state: JobState::Downloading,
                started_at: ts.clone(),
                updated_at: ts,
                message: None,
                error: None,
                backup: None,
            };
            log.line(&format!("задача {}: обновление до {v} из консоли", s.job));
            (job_file(env, s, log, true), v.to_string(), Some(installed))
        }
    };
    // взяв запрос — сразу свой ход, чтобы сервер не снял `requested` как невзятый
    if let Err(e) = file.write(
        JobState::Downloading,
        Some(format!("проверка версии {}", job::shown(&target_str))),
        None,
    ) {
        return Err(Box::new(Outcome::Refused(e)));
    }
    let since = match parse_ts(&file.status.started_at) {
        Ok(t) => SystemTime::from(t).min(started),
        Err(_) => started,
    };
    let installed = match probed.map_or_else(|| probe_version(&env.exe()), Ok) {
        Ok(v) => v,
        Err(e) => {
            let why = format!("установленный сервер не ответил: {e}");
            log.line(&why);
            let _ = file.write(JobState::Failed, None, Some(why));
            return Err(Box::new(Outcome::Job(file.status)));
        }
    };
    let target = match version::parse(&target_str) {
        None => Err(format!(
            "в запросе не версия: «{}»",
            job::shown(&target_str)
        )),
        Some(t) if t <= installed => Err(format!(
            "версия {t} не новее установленной {installed}: понижение и повтор не выполняются"
        )),
        Some(t) => Ok(t),
    };
    Ok(Begun {
        job: file,
        target,
        installed,
        since,
    })
}

fn job_file(env: &Env, status: JobStatus, log: &Log, fresh: bool) -> JobFile {
    JobFile {
        dir: env.update_dir.clone(),
        status,
        owner: env.owner,
        log: log.clone(),
        foreign: None,
        fresh,
    }
}

/// Готовый к замене комплект.
struct Prepared {
    stage: PathBuf,
    files: Vec<PathBuf>,
    download: PathBuf,
}

impl Helper<'_> {
    fn job(&self) -> std::sync::MutexGuard<'_, JobFile> {
        self.job.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn progress(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Шаг: запись хода (`message`) и строка журнала. Пришёл сигнал — шаг не начинается.
    fn step(&self, state: JobState, message: String) -> Result<(), Halt> {
        if let Some(n) = self.interrupted() {
            return Err(Halt::Signal(n));
        }
        self.log.line(&format!("{}: {message}", state_name(state)));
        let r = self.job().write(state, Some(message), None);
        r.map_err(Halt::Foreign)
    }

    /// Сигнал, прервавший помощника (номер); во время отката — `None` (откат доводится до конца).
    fn interrupted(&self) -> Option<i32> {
        if self.progress().recovering {
            return None;
        }
        let flag = self.args.interrupt.as_deref().unwrap_or(&SIGNAL);
        let n = flag.load(Ordering::SeqCst);
        (n != 0).then_some(n)
    }

    /// Фоновый ход (`updated_at` раз в [`BEAT_EVERY`]) на время долгого шага.
    fn beat(&self) -> Beat {
        let job = Arc::clone(&self.job);
        let (tx, rx) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(BEAT_EVERY) {
                job.lock().unwrap_or_else(PoisonError::into_inner).touch();
            }
        });
        Beat {
            stop: Some(tx),
            handle: Some(handle),
        }
    }

    /// Осталось до общего срока задачи.
    fn remaining(&self) -> Duration {
        job_limit(self.start_timeout).saturating_sub(self.t0.elapsed())
    }

    /// Ход целиком; итог — терминальное состояние или отказ.
    fn flow(&self, target: Result<Version, String>) -> Outcome {
        let target = match target {
            Ok(t) => t,
            Err(e) => return self.fail(e),
        };
        let prepared = match self.prepare(&target) {
            Ok(p) => p,
            Err(Stop::Fail(e)) => return self.fail(e),
            Err(Stop::Foreign(e)) => return self.foreign(e, None),
            Err(Stop::Signal(n)) => return self.abandon(signal_reason(n)),
        };
        // до остановки службы: каталоги комплекта в каталоге установки и место для замены
        if let Err(e) = self.ready_to_replace(&prepared) {
            let _ = std::fs::remove_dir_all(&prepared.download);
            return self.fail(e);
        }
        // шаг 4: остановка
        if let Err(h) = self.step(
            JobState::Stopping,
            "остановка службы (сервер дожидается записи индекса)".into(),
        ) {
            return self.stopped_out(h.into(), false);
        }
        self.progress().stopped = true;
        let stopped = {
            let _b = self.beat();
            self.ctl.stop()
        };
        if let Err(e) = stopped {
            return self.stopped_out(Stop::Fail(format!("служба не остановлена: {e}")), true);
        }
        // шаг 5: замена файлов; путь описи отката — в пояснении шага и в журнале: по нему
        // прежние файлы возвращают вручную, если помощник не довёл задачу до итога
        let rollback_dir = rollback_dir(&self.env.work, &self.installed.to_string());
        if let Err(h) = self.step(
            JobState::Installing,
            format!(
                "замена файлов {} → {target}; опись отката — {}",
                self.installed,
                rollback_dir.join(install::MANIFEST_FILE).display()
            ),
        ) {
            return self.stopped_out(h.into(), true);
        }
        if let Err(e) = fresh_dir(&rollback_dir) {
            return self.stopped_out(
                Stop::Fail(format!("каталог копии прежних файлов: {e}")),
                true,
            );
        }
        self.progress().rollback_dir = Some(rollback_dir.clone());
        let overlaid = {
            let _b = self.beat();
            install::overlay(
                &prepared.stage,
                &prepared.files,
                &self.env.install_dir,
                &rollback_dir,
                &|| self.interrupted().is_some(),
            )
        };
        let manifest = match overlaid {
            Ok(m) => m,
            Err(e) => {
                // сигнал между файлами — откат по описи, как после паники
                if let Some(out) = self.on_signal() {
                    return out;
                }
                let why = format!("файлы не заменены: {e}");
                return match install::load_manifest(&rollback_dir) {
                    // замена могла начаться — откат по описи
                    Some(m) => self.rollback(&target, Some(&m), why),
                    None => self.stopped_out(Stop::Fail(why), true),
                };
            }
        };
        self.log.line(&format!(
            "заменено {}, добавлено {}; копия прежних — {}",
            manifest.replaced.len(),
            manifest.added.len(),
            rollback_dir.display()
        ));
        let units = self.ctl.refresh_units(&self.env.exe());
        if let Some(out) = self.on_signal() {
            return out;
        }
        if let Err(e) = units {
            return self.rollback(
                &target,
                Some(&manifest),
                format!("юниты службы не обновлены: {e}"),
            );
        }
        if self.args.no_service {
            return self.done(
                &target,
                &prepared,
                &rollback_dir,
                format!(
                    "файлы заменены: {} → {target}; сервер не служба (--no-service) — \
                     запустите его",
                    self.installed
                ),
            );
        }
        // шаг 6: запуск и /health
        if let Err(h) = self.step(
            JobState::Starting,
            format!("запуск {target}, ожидание /health"),
        ) {
            return match h {
                Halt::Foreign(e) => self.foreign(e, Some(&manifest)),
                Halt::Signal(n) => self.abandon(signal_reason(n)),
            };
        }
        let started = {
            let _b = self.beat();
            self.ctl.start()
        };
        if let Some(out) = self.on_signal() {
            return out;
        }
        if let Err(e) = started {
            return self.rollback(
                &target,
                Some(&manifest),
                format!("служба с версией {target} не запустилась: {e}"),
            );
        }
        let limit = self
            .start_timeout
            .min(self.remaining().saturating_sub(ROLLBACK_RESERVE))
            .max(Duration::from_secs(1));
        match self.wait_healthy(&target, limit) {
            Ok(()) => {}
            Err(Stop::Signal(n)) => return self.abandon(signal_reason(n)),
            Err(stop) => return self.rollback(&target, Some(&manifest), stop.text()),
        }
        self.done(
            &target,
            &prepared,
            &rollback_dir,
            format!("обновлено: {} → {target}", self.installed),
        )
    }

    /// Пришёл сигнал — итог, как после паники ([`Self::abandon`]); нет — `None`.
    fn on_signal(&self) -> Option<Outcome> {
        self.interrupted().map(|n| self.abandon(signal_reason(n)))
    }

    /// До остановки службы, после распаковки: от root — каталоги комплекта внутри каталога
    /// установки (`fsowner::check_install_dirs`: настоящий каталог root без записи группе и
    /// прочим); место на томах установки и рабочего каталога ([`space_plan`]). Свободное место
    /// не узнать — строка журнала, замена идёт.
    fn ready_to_replace(&self, p: &Prepared) -> Result<(), String> {
        #[cfg(unix)]
        if fsowner::is_root() {
            fsowner::check_install_dirs(&self.env.install_dir, &p.files)?;
        }
        let stage = files_size(&p.stage, &p.files);
        let replaced = files_size(&self.env.install_dir, &p.files);
        for (dir, need) in space_plan(&self.env.install_dir, &self.env.work, stage, replaced) {
            match fs4::available_space(&dir) {
                Ok(free) => {
                    if let Some(why) = short_of_space(&dir, free, need) {
                        return Err(why);
                    }
                }
                Err(e) => self
                    .log
                    .line(&format!("свободное место {}: {e}", dir.display())),
            }
        }
        Ok(())
    }

    /// Шаги 2–3: адреса, выпуск, место, загрузка, проверка, распаковка, проба версии.
    fn prepare(&self, target: &Version) -> Step<Prepared> {
        let cfg = &self.env.cfg.update;
        if !trusted_url(&cfg.api_url) {
            return Err(Stop::Fail(format!(
                "[update] api_url {} — не https://: помощник \
                 обновления ему не доверяет",
                cfg.api_url
            )));
        }
        let deadline = self.t0 + PREPARE_LIMIT.min(self.remaining());
        self.step(
            JobState::Downloading,
            format!("выпуск v{target} на GitHub ({})", cfg.repo),
        )?;
        // в своём потоке с опросом сигнала, как загрузка: круг повторов — до 5 мин, сигнал
        // прерывает шаг сразу (служба ещё не тронута — отказ без отката)
        let (api, repo, v) = (cfg.api_url.clone(), cfg.repo.clone(), target.clone());
        let rel = self
            .polled(
                &format!("запрос выпуска v{target} на GitHub"),
                deadline,
                move || releases::by_tag(&api, &repo, &v),
            )?
            .map_err(|e| format!("выпуск v{target}: {e}"))?;
        let flavor = super::flavor(&self.env.install_dir);
        let name = releases::asset_name(target, PLATFORM, flavor);
        let archive = rel
            .asset(&name)
            .ok_or_else(|| format!("в выпуске v{target} нет комплекта {name}"))?
            .clone();
        let sums = rel
            .asset(releases::SUMS_NAME)
            .ok_or_else(|| format!("в выпуске v{target} нет {}", releases::SUMS_NAME))?
            .clone();
        for a in [&archive, &sums] {
            if !trusted_url(&a.url) {
                return Err(Stop::Fail(format!(
                    "ссылка файла {} — не https://: {}",
                    a.name, a.url
                )));
            }
        }
        if sums.size > SUMS_MAX {
            return Err(Stop::Fail(format!(
                "{} больше {} КиБ",
                releases::SUMS_NAME,
                SUMS_MAX >> 10
            )));
        }
        let need = archive.size.saturating_mul(3);
        for d in [&self.env.install_dir, &self.env.work] {
            match fs4::available_space(d) {
                Ok(free) if free < need => {
                    return Err(Stop::Fail(format!(
                        "мало места на томе {}: свободно {} МБ, нужно не меньше {} МБ (три \
                         размера комплекта)",
                        d.display(),
                        free >> 20,
                        need >> 20
                    )));
                }
                Ok(_) => {}
                Err(e) => self
                    .log
                    .line(&format!("свободное место {}: {e}", d.display())),
            }
        }
        // прежние загрузки (прерванные задачи) — не нужны
        sweep_downloads(&self.env.work);
        let download = self.env.work.join(target.to_string());
        fresh_dir(&download).map_err(|e| format!("каталог загрузки: {e}"))?;
        let res = self.fetch_and_verify(target, &rel_files(&archive, &sums), &download, deadline);
        if res.is_err() {
            let _ = std::fs::remove_dir_all(&download);
        }
        res
    }

    /// Загрузка `SHA256SUMS` и архива, сверка, распаковка, проба версии.
    fn fetch_and_verify(
        &self,
        target: &Version,
        files: &(releases::Asset, releases::Asset),
        download: &Path,
        deadline: Instant,
    ) -> Step<Prepared> {
        let (archive, sums) = files;
        self.step(
            JobState::Downloading,
            format!("загрузка {} ({} МБ)", archive.name, archive.size >> 20),
        )?;
        let sums_path = download.join(releases::SUMS_NAME);
        self.fetch(&sums.url, &sums_path, sums.size, deadline)?;
        let archive_path = download.join(&archive.name);
        self.fetch(&archive.url, &archive_path, archive.size, deadline)?;
        self.step(
            JobState::Verifying,
            format!("проверка SHA-256 и распаковка {}", archive.name),
        )?;
        let text = std::fs::read_to_string(&sums_path)
            .map_err(|e| format!("{}: {e}", releases::SUMS_NAME))?;
        let want = releases::parse_sha256sums(&text)
            .remove(&archive.name)
            .ok_or_else(|| format!("в {} нет суммы {}", releases::SUMS_NAME, archive.name))?;
        let actual = {
            let _b = self.beat();
            zam_fetch::sha256_file(&archive_path).map_err(|e| e.to_string())?
        };
        if actual != want {
            return Err(Stop::Fail(format!(
                "SHA-256 {} не совпал с {}: ожидалось {want}, получено {actual}",
                archive.name,
                releases::SUMS_NAME
            )));
        }
        if Instant::now() >= deadline {
            return Err(Stop::Fail("подготовка не уложилась в срок".into()));
        }
        let top = archive
            .name
            .strip_suffix(".zip")
            .or_else(|| archive.name.strip_suffix(".tar.gz"))
            .unwrap_or(&archive.name)
            .to_string();
        let stage = download.join("stage");
        let files = {
            let _b = self.beat();
            install::stage(&archive_path, &top, &stage).map_err(|e| e.to_string())?
        };
        let _ = std::fs::remove_file(&archive_path);
        // проба — до [`PROBE_TIMEOUT`] (2 мин) от этого момента, даже если распаковка кончилась у
        // края срока подготовки: исправный комплект не теряется из-за срока (M8.9, волна правок
        // стыков, W6.1); поток пробы ждётся с запасом [`PROBE_SPARE`] на `kill` и `wait`. В своём
        // потоке с ходом и опросом сигнала, как загрузка (служба ещё не тронута — сигнал
        // прерывает шаг без отката); процесс пробы при сигнале и по сроку убивается (W6.2)
        let exe = stage.join(exe_name());
        let (probe_until, wait_until) = probe_window(deadline, Instant::now());
        let stop = self.stop_flag();
        let staged = self
            .polled_settle(
                "проба версии распакованного сервера",
                wait_until,
                Some(PROBE_SPARE),
                move || probe_version_until(&exe, probe_until, &stop),
            )?
            .map_err(|e| format!("распакованный сервер: {e}"))?;
        if staged != *target {
            return Err(Stop::Fail(format!(
                "распакованный сервер называет версию {staged}, а не {target}"
            )));
        }
        self.log.line(&format!(
            "комплект проверен: {} файлов, версия {staged}",
            files.len()
        ));
        Ok(Prepared {
            stage,
            files,
            download: download.to_path_buf(),
        })
    }

    /// Загрузка `url` в `dest` с размером `size` в отдельном потоке: срок `deadline`, ход
    /// [`Beat`]; сигнал проверяется раз в [`POLL`]. Сбой сети, 5xx, оборванное тело — до трёх
    /// повторов с начала через 2, 5 и 10 с (`zam_fetch::download_with_retry`, M8.9 T11). Поток
    /// загрузки по сроку и сигналу не ждётся (обрывается выходом помощника).
    fn fetch(&self, url: &str, dest: &Path, size: u64, deadline: Instant) -> Step<()> {
        let (u, d) = (url.to_string(), dest.to_path_buf());
        self.polled(&format!("загрузка {url}"), deadline, move || {
            zam_fetch::download_with_retry(&u, &d, Some(size), &zam_fetch::DOWNLOAD_RETRY_PAUSES)
        })?
        .map_err(|e| Stop::Fail(e.to_string()))
    }

    /// Блокирующий шаг `f` подготовки (запрос выпуска, загрузка) в своём потоке, с фоновым ходом
    /// ([`Beat`]) и опросом флага сигнала раз в [`POLL`]: сигнал — [`Stop::Signal`] сразу (поток
    /// дорабатывает впустую, служба ещё не тронута), срок `deadline` вышел или поток кончился без
    /// итога — отказ «`what`: не уложилось в <срок от начала помощника>» (M8.9, волна правок
    /// стыков, W6.1: фактический срок, а не всегда «50 мин»).
    fn polled<T: Send + 'static>(
        &self,
        what: &str,
        deadline: Instant,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Step<T> {
        self.polled_settle(what, deadline, None, f)
    }

    /// [`Applier::polled`]; `settle` — сколько ждать поток после сигнала (проба убивает свой
    /// процесс сама и выходит за доли секунды — помощник не выходит раньше неё, W6.2).
    fn polled_settle<T: Send + 'static>(
        &self,
        what: &str,
        deadline: Instant,
        settle: Option<Duration>,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Step<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        let _b = self.beat();
        loop {
            if let Some(n) = self.interrupted() {
                if let Some(s) = settle {
                    let _ = rx.recv_timeout(s);
                }
                return Err(Stop::Signal(n));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left.min(POLL)) {
                Ok(r) => return Ok(r),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(_) => {
                    let limit = deadline.saturating_duration_since(self.t0);
                    return Err(Stop::Fail(format!(
                        "{what}: не уложилось в {}",
                        span_text(limit)
                    )));
                }
            }
        }
    }

    /// Флаг прерывания для потока шага ([`Applier::interrupted`] без учёта отката — шаги
    /// подготовки идут до остановки службы): флаг теста или [`SIGNAL`].
    fn stop_flag(&self) -> impl Fn() -> bool + Send + 'static {
        let flag = self.args.interrupt.clone();
        move || match &flag {
            Some(f) => f.load(Ordering::SeqCst) != 0,
            None => SIGNAL.load(Ordering::SeqCst) != 0,
        }
    }

    /// Ждёт `/health` версии `v` до `limit`; служба упала — сразу ошибка, сигнал (кроме отката)
    /// — [`Stop::Signal`].
    fn wait_healthy(&self, v: &Version, limit: Duration) -> Step<()> {
        let _b = self.beat();
        let t = Instant::now();
        loop {
            if let Some(n) = self.interrupted() {
                return Err(Stop::Signal(n));
            }
            if (self.health)(v) {
                return Ok(());
            }
            if self.ctl.failed() {
                return Err(Stop::Fail(format!(
                    "служба с версией {v} упала при запуске"
                )));
            }
            if t.elapsed() >= limit {
                return Err(Stop::Fail(format!(
                    "версия {v} не ответила на /health за {} с",
                    limit.as_secs()
                )));
            }
            std::thread::sleep(POLL);
        }
    }

    /// Итог `failed` до остановки службы (файлы не тронуты).
    fn fail(&self, error: String) -> Outcome {
        self.log.line(&format!("failed: {error}"));
        self.finish(JobState::Failed, None, Some(error))
    }

    /// Сбой после начала остановки, до замены файлов: служба запускается снова, итог `failed`
    /// (`stopped` — остановка уже была); не запустилась — это дописывается к причине. Сигнал —
    /// итог, как после паники ([`Self::abandon`]).
    fn stopped_out(&self, stop: Stop, stopped: bool) -> Outcome {
        match stop {
            Stop::Signal(n) => self.abandon(signal_reason(n)),
            Stop::Fail(e) => {
                let note = self.restart(stopped);
                self.fail(format!("{e}{note}"))
            }
            Stop::Foreign(e) => {
                self.restart(stopped);
                Outcome::Refused(format!("работа прекращена: {e}"))
            }
        }
    }

    /// Запуск службы снова после остановки без замены файлов (`stopped`; не служба — ничего).
    /// Итог — заметка к причине: пусто или «; служба после этого не запустилась: …».
    fn restart(&self, stopped: bool) -> String {
        if !stopped || self.args.no_service {
            return String::new();
        }
        self.progress().recovering = true;
        match self.ctl.start() {
            Ok(()) => {
                self.log.line("служба запущена снова (файлы не тронуты)");
                String::new()
            }
            Err(e) => {
                self.log.line(&format!("служба не запущена снова: {e}"));
                format!("; служба после этого не запустилась: {e}")
            }
        }
    }

    /// Задача перехвачена: работа прекращается; файлы уже заменены — откат без записи хода.
    fn foreign(&self, why: String, manifest: Option<&RollbackManifest>) -> Outcome {
        self.log.line(&format!("работа прекращена: {why}"));
        if let Some(m) = manifest {
            let (ok, notes) = self.undo(Some(m), &self.installed.clone());
            self.log.line(&format!(
                "откат без записи хода: {}{}",
                if ok {
                    "прежняя версия отвечает"
                } else {
                    "прежняя версия не ответила"
                },
                join_notes(&notes)
            ));
        }
        self.progress().finished = true;
        Outcome::Refused(format!("работа прекращена: {why}"))
    }

    /// Итог `done`: загрузка и `stage` удаляются, копия прежней версии остаётся одна.
    fn done(
        &self,
        target: &Version,
        prepared: &Prepared,
        rollback_dir: &Path,
        message: String,
    ) -> Outcome {
        let _ = std::fs::remove_dir_all(&prepared.download);
        if let Ok(rd) = std::fs::read_dir(&self.env.work) {
            for e in rd.flatten() {
                let p = e.path();
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with("rollback-") && p != rollback_dir {
                    let _ = std::fs::remove_dir_all(&p);
                }
            }
        }
        install::sweep_old(&self.env.install_dir, &prepared.files);
        self.log.line(&format!("done: {message} (версия {target})"));
        self.finish(JobState::Done, Some(message), None)
    }

    /// Пишет итог; задача перехвачена — отказ.
    fn finish(&self, state: JobState, message: Option<String>, error: Option<String>) -> Outcome {
        self.progress().finished = true;
        let mut j = self.job();
        match j.write(state, message, error) {
            Ok(()) => Outcome::Job(j.status.clone()),
            Err(e) => Outcome::Refused(format!("работа прекращена: {e}")),
        }
    }

    /// Шаг 8 (§5.3): откат после замены файлов. `rolled_back` — прежняя версия отвечает, иначе
    /// `failed`; причина — `reason` и заметки шагов отката.
    fn rollback(
        &self,
        target: &Version,
        manifest: Option<&RollbackManifest>,
        reason: String,
    ) -> Outcome {
        self.log.line(&format!("rolling_back: {reason}"));
        let installed = self.installed.clone();
        // замок `status.json` отпускается до отката: фоновый ход шагов отката берёт его же
        let wrote = self.job().write(
            JobState::RollingBack,
            Some(format!("откат {target} → {installed}: {reason}")),
            None,
        );
        if let Err(why) = wrote {
            return self.foreign(why, manifest);
        }
        let (ok, notes) = self.undo(manifest, &installed);
        let tail = join_notes(&notes);
        if ok {
            self.log.line(&format!(
                "rolled_back: прежняя версия {installed} отвечает{tail}"
            ));
            self.finish(JobState::RolledBack, None, Some(format!("{reason}{tail}")))
        } else {
            let e = format!("откат не удался{tail}; причина обновления: {reason}");
            self.log.line(&format!("failed: {e}"));
            self.finish(JobState::Failed, None, Some(e))
        }
    }

    /// Действия отката: остановка, базы (копии миграции этой задачи — новым бинарником), файлы по
    /// описи, прежние юниты, запуск и `/health` прежней версии. Итог — (прежняя версия отвечает
    /// или сервер не служба и файлы возвращены, заметки сбоев). Сигнал откат не прерывает.
    fn undo(
        &self,
        manifest: Option<&RollbackManifest>,
        installed: &Version,
    ) -> (bool, Vec<String>) {
        self.progress().recovering = true;
        let mut notes = Vec::new();
        {
            let _b = self.beat();
            if let Err(e) = self.ctl.stop() {
                notes.push(format!("остановка: {e}"));
            }
        }
        match self.rollback_dbs() {
            Ok(Some(line)) => self.log.line(&line),
            Ok(None) => {}
            Err(e) => notes.push(format!("базы не откачены: {e}")),
        }
        let mut files_ok = true;
        if let Some(m) = manifest {
            match install::restore(m, &self.env.install_dir) {
                Ok(()) => self.log.line("прежние файлы возвращены"),
                Err(e) => {
                    files_ok = false;
                    notes.push(e.to_string());
                }
            }
        }
        if let Err(e) = self.ctl.refresh_units(&self.env.exe()) {
            notes.push(format!("прежние юниты: {e}"));
        }
        if self.args.no_service {
            return (files_ok, notes);
        }
        let started = {
            let _b = self.beat();
            self.ctl.start()
        };
        if let Err(e) = started {
            notes.push(format!("запуск прежней версии: {e}"));
            return (false, notes);
        }
        let limit = self
            .start_timeout
            .min(self.remaining().saturating_sub(Duration::from_secs(60)))
            .max(Duration::from_secs(30));
        match self.wait_healthy(installed, limit) {
            Ok(()) => (true, notes),
            Err(stop) => {
                notes.push(stop.text());
                (false, notes)
            }
        }
    }

    /// Откат баз, если в эту задачу появились копии миграции (`users/*.db.bak-v<N>`,
    /// `system.db.bak-v<M>` с `mtime` не раньше начала задачи): `zam-server rollback --config …
    /// --to v<N> [--system v<M>] --yes` **новым** бинарником каталога установки (до возврата
    /// файлов), рабочий каталог — каталог установки; Linux от root — с uid/gid владельца каталога
    /// данных. Копий нет — `None`. Копии баз пользователей разных схем — ошибка (откат вручную).
    fn rollback_dbs(&self) -> Result<Option<String>, String> {
        let data = &self.env.data_dir;
        let (users, system) = self
            .env
            .fs(|| {
                let users = fresh_baks(&data.join("users"), ".db.bak-v", self.since);
                let system = fresh_baks(data, "system.db.bak-v", self.since)
                    .into_iter()
                    .max();
                Ok((users, system))
            })
            .map_err(|e| format!("копии миграции не просмотрены: {e}"))?;
        if users.is_empty() && system.is_none() {
            return Ok(None);
        }
        if users.len() > 1 {
            return Err(format!(
                "копии миграции баз пользователей разных схем {users:?}: откатите вручную \
                 (zam-server rollback)"
            ));
        }
        // копий баз пользователей нет — их схема не менялась: схема прежней версии (этот
        // помощник — прежний бинарник), базы на ней пропускаются откатом
        let n = users
            .first()
            .copied()
            .unwrap_or(zam_store::USER_MIGRATIONS.len() as u32);
        let mut cmd = Command::new(self.env.exe());
        cmd.args(["rollback", "--config"])
            .arg(&self.env.config)
            .arg("--to")
            .arg(format!("v{n}"));
        if let Some(m) = system {
            cmd.arg("--system").arg(format!("v{m}"));
        }
        cmd.arg("--yes")
            .current_dir(&self.env.install_dir)
            .env_remove(TEST_VERSION_ENV)
            .stdin(Stdio::null());
        crate::service::prepare_child(&mut cmd);
        // от root базы открывает только владелец каталога данных (не root — `Env::load`); без
        // него от root — отказ
        #[cfg(unix)]
        match self.env.owner {
            Some(o) if o.uid != 0 && o.gid != 0 => {
                use std::os::unix::process::CommandExt;
                cmd.uid(o.uid).gid(o.gid);
            }
            _ if fsowner::is_root() => {
                return Err(
                    "откат баз от root без владельца каталога данных не выполняется".into(),
                );
            }
            _ => {}
        }
        let what = format!(
            "откат баз: zam-server rollback --to v{n}{}",
            system
                .map(|m| format!(" --system v{m}"))
                .unwrap_or_default()
        );
        self.log.line(&what);
        let out = {
            let _b = self.beat();
            output_within(&mut cmd, ROLLBACK_DBS_LIMIT).map_err(|e| format!("{what}: {e}"))?
        };
        for l in String::from_utf8_lossy(&out.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&out.stderr).lines())
        {
            self.log.line(&format!("  {l}"));
        }
        match out.status {
            Some(st) if st.success() => Ok(Some(format!("{what}: выполнен"))),
            Some(st) => Err(format!("{what}: завершился с {st}")),
            None => Err(format!(
                "{what}: не завершился за {} мин и остановлен — проверьте базы и откатите \
                 вручную (zam-server rollback)",
                ROLLBACK_DBS_LIMIT.as_secs() / 60
            )),
        }
    }

    /// Итог прерванной задачи — после паники или сигнала остановки (`why` — причина): файлы
    /// могли быть заменены — `rolling_back`, возврат по описи и запуск прежней версии; служба
    /// останавливалась — запуск; `failed` с причиной и заметками отката. Сам откат сигналом не
    /// прерывается.
    fn abandon(&self, why: String) -> Outcome {
        self.log.line(&why);
        let progress = {
            let mut p = self.progress();
            p.recovering = true;
            p.clone()
        };
        if progress.finished {
            return Outcome::Refused(why);
        }
        let mut notes = Vec::new();
        let tidy = std::panic::catch_unwind(AssertUnwindSafe(|| {
            if let Some(m) = progress
                .rollback_dir
                .as_deref()
                .and_then(install::load_manifest)
            {
                // замок задачи — отдельно: чтение цели и запись хода под одним замком
                let to = job::shown(&self.job().status.to);
                let message = format!("откат {to} → {}: {why}", self.installed);
                let _ = self.job().write(JobState::RollingBack, Some(message), None);
                let (ok, n) = self.undo(Some(&m), &self.installed.clone());
                notes.extend(n);
                notes.push(if ok {
                    "прежние файлы возвращены, прежняя версия отвечает".into()
                } else {
                    "откат после сбоя не удался".into()
                });
            } else if progress.stopped
                && !self.args.no_service
                && let Err(e) = self.ctl.start()
            {
                notes.push(format!("служба не запущена снова: {e}"));
            }
        }));
        if tidy.is_err() {
            notes.push("сбой и при откате".into());
        }
        let e = format!("{why}{}", join_notes(&notes));
        self.log.line(&format!("failed: {e}"));
        self.finish(JobState::Failed, None, Some(e))
    }
}

/// Заметки шагов отката одной строкой (`; …`).
fn join_notes(notes: &[String]) -> String {
    if notes.is_empty() {
        String::new()
    } else {
        format!("; {}", notes.join("; "))
    }
}

/// Пара (архив, `SHA256SUMS`).
fn rel_files(
    archive: &releases::Asset,
    sums: &releases::Asset,
) -> (releases::Asset, releases::Asset) {
    (archive.clone(), sums.clone())
}

/// Номера схем копий миграции `<…><marker><N>` каталога `dir` с `mtime` не раньше `since`.
fn fresh_baks(dir: &Path, marker: &str, since: SystemTime) -> Vec<u32> {
    let mut out: Vec<u32> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let num = n.rsplit_once(marker).map(|(_, v)| v.to_string())?;
            let v: u32 = num.parse().ok()?;
            let fresh = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|t| t >= since);
            (fresh && e.file_type().is_ok_and(|t| t.is_file())).then_some(v)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Каталоги прежних загрузок рабочего каталога (имя — версия) — удаляются.
fn sweep_downloads(work: &Path) {
    let Ok(rd) = std::fs::read_dir(work) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if version::parse(&n).is_some_and(|v| v.to_string() == n)
            && e.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Новый пустой каталог `dir` (прежний удаляется); Windows — сразу с защищённым DACL
/// (`vault::acl::create_private_dir`): помощник LocalSystem выполняет из него exe (`stage`) и
/// возвращает из него файлы (копия прежних).
fn fresh_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(p) = dir.parent() {
        std::fs::create_dir_all(p)?;
    }
    #[cfg(windows)]
    {
        crate::vault::acl::create_private_dir(dir)
    }
    #[cfg(not(windows))]
    {
        std::fs::create_dir(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Процесс зависшей пробы (`ping -n 30` на Windows, `sleep 30` на Unix).
    fn hung() -> Command {
        if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        }
    }

    /// M8.9, волна правок стыков, W6.2: зависшая проба по сроку и по сигналу убивается (`kill` и
    /// `wait` — до возврата), а не остаётся жить; ошибка называет причину и фактический срок.
    /// Сроки — доли секунды вместо 2 мин.
    #[test]
    fn probe_kills_hung_child_on_deadline_and_signal() {
        let t0 = Instant::now();
        let e = probe_output(
            hung(),
            "проба",
            Instant::now() + Duration::from_millis(400),
            &|| false,
        )
        .unwrap_err();
        assert!(e.starts_with("проба не ответил за "), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        let flag = Arc::new(AtomicI32::new(0));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            f2.store(15, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let e = probe_output(
            hung(),
            "проба",
            Instant::now() + Duration::from_secs(60),
            &|| flag.load(Ordering::SeqCst) != 0,
        )
        .unwrap_err();
        assert_eq!(e, "проба прервано сигналом");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
        // быстрая проба — код выхода и вывод
        let mut ok = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo zam-server 0.0.33"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "echo zam-server 0.0.33"]);
            c
        };
        ok.stdin(Stdio::null());
        let (st, out) =
            probe_output(ok, "проба", Instant::now() + PROBE_TIMEOUT, &|| false).unwrap();
        assert!(st.success());
        assert!(out.starts_with("zam-server 0.0.33"), "{out}");
    }

    /// W6.1: срок в тексте отказа шага — фактический и от начала помощника (`deadline − t0` в
    /// [`Applier::polled_settle`]), не длительность самой пробы (доправка волны стыков, m4). Проба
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
        let (until, wait) = probe_window(deadline, early);
        assert_eq!(until, early + PROBE_TIMEOUT);
        assert_eq!(span_text(wait - t0), "50 мин");
        let late = deadline - Duration::from_secs(60);
        let (until, wait) = probe_window(deadline, late);
        assert_eq!(until, late + PROBE_TIMEOUT, "проба — полные 120 с");
        assert_eq!(span_text(wait - t0), "51 мин 5 с");
    }

    /// M8.9 T11 (Приложение 8): откат баз ждётся со сроком — уложился: код выхода и вывод;
    /// не уложился: процесс убит быстро, `status` — `None`, успевший вывод сохранён. Срок —
    /// щедрый (60 мин): защита от зависания, а не предел обычного отката.
    #[test]
    fn output_within_kills_hung_child() {
        assert_eq!(ROLLBACK_DBS_LIMIT, Duration::from_secs(3600));
        let (mut fast, mut slow) = if cfg!(windows) {
            let mut f = Command::new("cmd");
            f.args(["/C", "echo готово"]);
            // ping сам по себе (без cmd): убийство процесса закрывает его каналы
            let mut s = Command::new("ping");
            s.args(["-n", "30", "127.0.0.1"]);
            (f, s)
        } else {
            let mut f = Command::new("sh");
            f.args(["-c", "echo готово"]);
            // exec: тот же процесс, убийство закрывает каналы
            let mut s = Command::new("sh");
            s.args(["-c", "echo начало; exec sleep 30"]);
            (f, s)
        };
        let out = output_within(&mut fast, Duration::from_secs(30)).unwrap();
        assert!(out.status.is_some_and(|s| s.success()));
        assert!(!out.stdout.is_empty());
        let t0 = Instant::now();
        let out = output_within(&mut slow, Duration::from_millis(500)).unwrap();
        assert!(out.status.is_none(), "не уложился — убит");
        assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
    }

    /// §5.2: доверенные адреса — https://; http:// на петле — только в отладочной сборке
    /// (выпускная его не принимает, ревью T4 Important 2).
    #[test]
    fn trusted_url_https_or_loopback() {
        for ok in ["https://api.github.com", "HTTPS://example.com/x"] {
            assert!(trusted_url(ok), "{ok}");
        }
        for lo in [
            "http://127.0.0.1:9000/api",
            "http://localhost/x",
            "http://[::1]:80/",
        ] {
            assert_eq!(trusted_url(lo), cfg!(debug_assertions), "{lo}");
        }
        for bad in [
            "http://api.github.com",
            "http://127.0.0.1.evil.com/",
            "ftp://127.0.0.1/",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!trusted_url(bad), "{bad}");
        }
    }

    /// Адрес `/health`: `0.0.0.0` и `[::]` — петля своего семейства, `base_path` — перед `/api`.
    #[test]
    fn health_url_from_bind_and_base_path() {
        let mut c = ServerConfig::default();
        c.server.bind = "0.0.0.0:7700".parse().unwrap();
        assert_eq!(health_url(&c), "http://127.0.0.1:7700/api/v1/health");
        c.server.bind = "[::]:7701".parse().unwrap();
        c.server.base_path = "/zam".into();
        assert_eq!(health_url(&c), "http://[::1]:7701/zam/api/v1/health");
        c.server.bind = "192.168.0.5:80".parse().unwrap();
        assert_eq!(health_url(&c), "http://192.168.0.5:80/zam/api/v1/health");
    }

    /// Копии миграции этой задачи: только файлы с `mtime` не раньше начала, номера без повторов.
    #[test]
    fn fresh_baks_by_marker_and_time() {
        let d = crate::test_util::dir_in_target("update-apply-baks");
        let users = d.join("users");
        std::fs::create_dir_all(&users).unwrap();
        for f in ["a.db.bak-v7", "b.db.bak-v7", "c.db", "d.db.bak-vx"] {
            std::fs::write(users.join(f), b"x").unwrap();
        }
        std::fs::create_dir(users.join("e.db.bak-v9")).unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        assert_eq!(fresh_baks(&users, ".db.bak-v", past), vec![7]);
        let future = SystemTime::now() + Duration::from_secs(3600);
        assert!(fresh_baks(&users, ".db.bak-v", future).is_empty());
        assert!(fresh_baks(&d.join("нет"), ".db.bak-v", past).is_empty());
    }

    /// S9: место для замены — новые файлы, копия заменяемых и запас на томе установки; копия и
    /// запас на томе рабочего каталога; не хватает — причина с цифрами, до остановки службы.
    #[test]
    fn space_plan_counts_new_and_replaced() {
        let d = crate::test_util::dir_in_target("update-apply-space");
        let (inst, stage) = (d.join("install"), d.join("stage"));
        for (root, n) in [(&inst, 1000usize), (&stage, 3000)] {
            std::fs::create_dir_all(root.join("lib")).unwrap();
            std::fs::write(root.join("zam-server"), vec![0u8; n]).unwrap();
        }
        std::fs::write(stage.join("lib").join("new.so"), vec![0u8; 500]).unwrap();
        let files = vec![
            PathBuf::from("zam-server"),
            ["lib", "new.so"].iter().collect::<PathBuf>(),
        ];
        // заменяется только существующий; нового в установке ещё нет
        assert_eq!(files_size(&inst, &files), 1000);
        assert_eq!(files_size(&stage, &files), 3500);
        let work = d.join("work");
        let plan = space_plan(&inst, &work, 3500, 1000);
        assert_eq!(plan[0], (inst.clone(), 4500 + SPACE_RESERVE));
        assert_eq!(plan[1], (work, 1000 + SPACE_RESERVE));
        let need = 300 << 20;
        assert_eq!(short_of_space(&inst, need, need), None);
        let e = short_of_space(&inst, need - 1, need).unwrap();
        assert!(
            e.contains("свободно 299 МБ") && e.contains("не меньше 300 МБ"),
            "{e}"
        );
        assert!(e.contains("служба не останавливалась"), "{e}");
    }

    /// Имена сигналов в причине итога; путь описи отката — в рабочем каталоге помощника.
    #[test]
    fn signal_names_and_manifest_path() {
        assert_eq!(signal_name(15), "SIGTERM");
        assert_eq!(signal_name(2), "SIGINT");
        assert_eq!(signal_name(1), "SIGHUP");
        assert_eq!(signal_name(9), "сигнал 9");
        assert!(signal_reason(15).starts_with("прервано сигналом SIGTERM"));
        let w = Path::new("work");
        assert_eq!(
            rollback_manifest(w, "0.0.33"),
            w.join("rollback-0.0.33").join("rollback.json")
        );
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
