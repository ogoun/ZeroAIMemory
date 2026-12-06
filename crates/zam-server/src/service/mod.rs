//! Режим службы (§13.3, §16.2): служба Windows (SCM) и юнит systemd.
//!
//! Тот же бинарник работает и службой, и обычным процессом. Под SCM точка входа —
//! `zam-server service run` ([`windows`]), под systemd — обычный `serve` из юнита
//! ([`systemd`]). Все пути остановки ведут в общий сигнал сервера ([`crate::ShutdownSignal`]).
//! Таймаут остановки службы — одна величина [`stop_timeout`] для юнита, SCM и проверки при
//! старте (R4, §4.3). Права каталогов установки, данных и `config.toml` на Windows —
//! `lockdown` (M8.10 §10: `service install`, `doctor acl:*`, режим без кнопки обновления).
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::RunMode;
use crate::config::{CliOverrides, ServerConfig};

#[cfg(windows)]
pub mod lockdown;
pub mod systemd;
#[cfg(windows)]
pub mod windows;

/// Имя службы по умолчанию.
pub const DEFAULT_NAME: &str = "zam-server";
/// Пользователь службы systemd по умолчанию (как в шаблоне `deploy/systemd`).
pub const DEFAULT_USER: &str = "zam";

/// Код выхода: команда не выполнена.
pub const EXIT_FAILED: u8 = 1;
/// Код выхода: неверный вызов (не та платформа, `run` из консоли, нет конфига).
pub const EXIT_USAGE: u8 = 2;
/// Код выхода: нет прав администратора (root).
pub const EXIT_DENIED: u8 = 3;

/// Ошибка команды `service` с кодом выхода процесса.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ServiceError {
    pub code: u8,
    pub message: String,
}

impl ServiceError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_FAILED,
            message: message.into(),
        }
    }
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_USAGE,
            message: message.into(),
        }
    }
    pub fn denied(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_DENIED,
            message: message.into(),
        }
    }
}

/// Предел запуска службы Windows не меньше этого (M8.9 T11): загрузка модели с HDD, CUDA,
/// перенарезка и миграция баз после обновления.
pub const START_LIMIT_MIN: Duration = Duration::from_secs(1800);
/// Запас предела запуска службы над `[update] start_timeout_s`: помощник обновления ждёт `/health`
/// новой версии до `start_timeout_s` — сторожевой таймер службы не должен снять её раньше.
pub const START_LIMIT_SLACK: Duration = Duration::from_secs(60);

/// Предел запуска службы Windows (`StartPending`) по `[update] start_timeout_s`:
/// `max(START_LIMIT_MIN, start_timeout_s + START_LIMIT_SLACK)` (M8.9 T11): долгая миграция после
/// обновления не упирается в предел службы раньше, чем помощник перестанет ждать `/health`.
pub fn start_limit(start_timeout_s: u64) -> Duration {
    START_LIMIT_MIN.max(Duration::from_secs(start_timeout_s).saturating_add(START_LIMIT_SLACK))
}

/// Дочерние процессы — в своей группе (ставит помощник обновления, `update apply`; M8.9 T11).
static OWN_GROUP: AtomicBool = AtomicBool::new(false);

/// С этого момента [`prepare_child`] ставит дочерним процессам свою группу (Unix): Ctrl+C и
/// SIGHUP терминала (обрыв SSH) бьют по группе переднего плана — по помощнику обновления,
/// который доводит задачу сам, — а не по `systemctl` и `zam-server rollback` посреди отката.
///
/// Группа ставится всегда, а не только при запуске помощника из консоли (отступление от брифа,
/// принято контроллером): под systemd (`KillMode=mixed`) SIGTERM остановки получает только сам
/// помощник, а SIGKILL по сроку `TimeoutStopSec` systemd шлёт всей cgroup — своя группа дочерних
/// процессов там ничего не меняет, а одно правило проще проверки терминала.
pub fn children_in_own_group() {
    OWN_GROUP.store(true, Ordering::SeqCst);
}

/// Подготовка дочернего процесса: после [`children_in_own_group`] — [`in_own_group`]; иначе — как
/// есть.
pub fn prepare_child(cmd: &mut std::process::Command) {
    if OWN_GROUP.load(Ordering::SeqCst) {
        in_own_group(cmd);
    }
}

/// Своя группа процессов дочернему `cmd` (Unix): лидер новой группы (`setpgid(0, 0)`) и пустой
/// stdin — из фоновой группы чтение терминала остановило бы процесс (SIGTTIN). Не Unix — как
/// есть. Чистая функция: тесты проверяют её, не трогая общий флаг процесса.
pub fn in_own_group(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0).stdin(std::process::Stdio::null());
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Таймаут остановки службы `T = max(90, ceil(shutdown_flush_wait_ms / 1000) + 80)` с
/// **[решение контроллера, R4]**: 80 с запаса — недоделанная пачка инференса (до 60 с),
/// перечанковка (до 10 с), SIGTERM Qdrant (до 10 с) — плюс ожидание подтверждения WAL Qdrant.
/// При умолчании 14 000 мс — 94 с, при максимуме 60 000 — 140 с. Одна функция для
/// `TimeoutStopSec` юнита, `Preshutdown` SCM и проверки при старте.
pub fn stop_timeout(shutdown_flush_wait_ms: u64) -> Duration {
    Duration::from_secs((shutdown_flush_wait_ms.div_ceil(1000) + 80).max(90))
}

/// Текст WARN, если таймаут остановки службы `actual` меньше [`stop_timeout`].
pub fn stop_timeout_warning(actual: Duration, shutdown_flush_wait_ms: u64) -> Option<String> {
    let need = stop_timeout(shutdown_flush_wait_ms);
    (actual < need).then(|| {
        format!(
            "таймаут остановки службы {} с меньше ожидания Qdrant {} с с запасом на остановку \
             (нужно не меньше {} с): выполните `zam-server service install` повторно",
            actual.as_secs(),
            shutdown_flush_wait_ms.div_ceil(1000),
            need.as_secs()
        )
    })
}

/// Текст WARN, если срок остановки установленного юнита помощника обновления `unit` (`actual`)
/// меньше нужного по `[update] start_timeout_s` ([`systemd::update_stop_timeout`]; M8.9 T11, раунд
/// правок 1): поднятый `start_timeout_s` без повторного `service install` — помощник, остановленный
/// посреди замены, не успеет откатиться до SIGKILL. `command` — полная команда `service install`
/// (`crate::update::job::Setup::install_command`).
pub fn update_stop_warning(
    unit: &str,
    actual: Duration,
    start_timeout_s: u64,
    command: &str,
) -> Option<String> {
    let need = systemd::update_stop_timeout(start_timeout_s);
    (actual < need).then(|| {
        format!(
            "срок остановки помощника обновления {unit} {} с меньше нужного {} с ([update] \
             start_timeout_s {start_timeout_s} с, откат баз до 60 мин и 5 мин запаса): \
             остановленный посреди замены помощник не успеет откатиться — выполните {command}",
            actual.as_secs(),
            need.as_secs()
        )
    })
}

/// Предел проверки таймаута службы при старте.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Проверка таймаута остановки при старте — только под службой (§13.3): под SCM —
/// `Preshutdown` собственной службы, под systemd (`INVOCATION_ID`) — `TimeoutStopUSec` юнита.
/// При ручном запуске проверки нет. Не удалось узнать таймаут — DEBUG, без WARN.
pub async fn check_stop_timeout(mode: &RunMode, shutdown_flush_wait_ms: u64) {
    let mode = mode.clone();
    // `systemctl show` или SCM не задерживают старт дольше [`PROBE_TIMEOUT`] (M-2)
    let task = tokio::task::spawn_blocking(move || probe_stop_timeout(&mode));
    let probed = match tokio::time::timeout(PROBE_TIMEOUT, task).await {
        Ok(r) => r.ok().flatten(),
        Err(_) => Some(Err(format!("нет ответа за {} с", PROBE_TIMEOUT.as_secs()))),
    };
    match probed {
        Some(Ok(actual)) => {
            if let Some(msg) = stop_timeout_warning(actual, shutdown_flush_wait_ms) {
                tracing::warn!("{msg}");
            } else {
                tracing::debug!(
                    secs = actual.as_secs(),
                    "таймаут остановки службы достаточен"
                );
            }
        }
        Some(Err(e)) => tracing::debug!(error = %e, "таймаут остановки службы не определён"),
        None => {}
    }
}

/// Проверка срока остановки юнита помощника обновления при старте (Linux; служба systemd с
/// поставленным помощником, `job::detect_mode`): `TimeoutStopUSec` юнита `<имя>-update.service`
/// меньше нужного — WARN [`update_stop_warning`] с полной командой `service install` (`setup` —
/// процесса, `cfg` — конфигурация сервера). Не служба systemd, помощника нет — проверки нет;
/// срок не узнать — DEBUG.
pub async fn check_update_stop_timeout(
    mode: &RunMode,
    cfg: std::sync::Arc<ServerConfig>,
    setup: crate::update::job::Setup,
) {
    use crate::update::job::{self, ModeKind};
    let mode = mode.clone();
    let start_timeout_s = cfg.update.start_timeout_s;
    // `systemctl show` не задерживает старт дольше [`PROBE_TIMEOUT`]
    let task = tokio::task::spawn_blocking(move || {
        let m = job::detect_mode(&mode, &setup, &cfg);
        let name = m
            .service
            .filter(|_| m.kind == ModeKind::Systemd && m.can_apply)?;
        let [_, unit, _, _] = systemd::update_unit_names(&name);
        let actual = systemd::probe_unit_timeout(&unit);
        Some((
            unit,
            actual,
            setup.install_command(ModeKind::Systemd, &name),
        ))
    });
    match tokio::time::timeout(PROBE_TIMEOUT, task).await {
        Ok(Ok(Some((unit, Ok(actual), command)))) => {
            match update_stop_warning(&unit, actual, start_timeout_s, &command) {
                Some(msg) => tracing::warn!("{msg}"),
                None => tracing::debug!(
                    unit,
                    secs = actual.as_secs(),
                    "срок остановки помощника обновления достаточен"
                ),
            }
        }
        Ok(Ok(Some((unit, Err(e), _)))) => {
            tracing::debug!(unit, error = %e, "срок остановки помощника обновления не определён");
        }
        Ok(_) => {}
        Err(_) => tracing::debug!(
            "срок остановки помощника обновления не определён: нет ответа за {} с",
            PROBE_TIMEOUT.as_secs()
        ),
    }
}

/// `None` — не служба (ручной запуск).
fn probe_stop_timeout(mode: &RunMode) -> Option<Result<Duration, String>> {
    match mode {
        #[cfg(windows)]
        RunMode::WindowsService { name } => Some(windows::preshutdown_timeout(name)),
        #[cfg(not(windows))]
        RunMode::WindowsService { .. } => None,
        RunMode::Console => {
            std::env::var_os("INVOCATION_ID")?;
            systemd::probe_own_timeout()
        }
    }
}

/// Имя службы: латиница, цифры, `_ . - @`, до 80 символов (подставляется в имя юнита и
/// параметры SCM — без пробелов и разделителей пути).
pub fn validate_name(name: &str) -> Result<(), ServiceError> {
    let ok = !name.is_empty()
        && !name.starts_with('-')
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-@".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(ServiceError::usage(format!(
            "недопустимое имя службы «{name}»: латиница, цифры и _ . - @, до 80 символов"
        )))
    }
}

/// Установленная служба exe ([`installed_for`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Имя службы.
    pub name: String,
    /// `--config` командной строки службы (`binPath` SCM, `ExecStart=` юнита); нет — `None`.
    pub config: Option<PathBuf>,
}

/// Установленная служба, которая запускает `exe` (M8.10 §10.2: проверки прав `doctor`
/// `acl:*`/`perm:*` — только у службы, конфигурация — её `--config`): Windows — служба SCM с
/// этим exe в `binPath`, прочие — юнит `/etc/systemd/system/<имя>.service` с
/// `ExecStart=<exe> serve`. Не нашлась — `None`.
pub fn installed_for(exe: &Path) -> Option<Installed> {
    #[cfg(windows)]
    {
        windows::installed_for(exe)
    }
    #[cfg(not(windows))]
    {
        systemd::unit_for_exe(exe)
    }
}

/// Каталог исполняемого файла (рабочий каталог службы).
pub fn exe_path() -> Result<PathBuf, ServiceError> {
    std::env::current_exe()
        .map_err(|e| ServiceError::failed(format!("путь к исполняемому файлу: {e}")))
}

/// Конфиг службы: явный путь, иначе `<каталог exe>\config.toml` (Windows) или
/// `/etc/zeroaimemory/config.toml` (Linux); абсолютный и существующий.
pub fn resolve_config(path: Option<&Path>, exe_dir: &Path) -> Result<PathBuf, ServiceError> {
    let p = match path {
        Some(p) => p.to_path_buf(),
        None if cfg!(windows) => exe_dir.join("config.toml"),
        None => PathBuf::from("/etc/zeroaimemory/config.toml"),
    };
    if !p.is_file() {
        return Err(ServiceError::usage(format!(
            "файл конфигурации не найден: {}; укажите --config",
            p.display()
        )));
    }
    std::path::absolute(&p).map_err(|e| ServiceError::failed(format!("путь {}: {e}", p.display())))
}

/// Конфигурация службы (файл → `ZAM_*` → флаги), как у `serve`.
pub fn load_config(
    config: Option<&Path>,
    cli: &CliOverrides,
) -> Result<ServerConfig, ServiceError> {
    // `vars()` паникует на не-Unicode значении: такие переменные пропускаются
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let cfg = crate::config::load(config, &env, cli)
        .map_err(|e| ServiceError::usage(format!("конфигурация: {e}")))?;
    zam_store::check_data_dir_len(&cfg.data_dir).map_err(|e| ServiceError::usage(e.to_string()))?;
    Ok(cfg)
}

/// Относительный путь конфига — от рабочего каталога службы (каталог exe).
pub fn absolute_in(base: &Path, p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    // без обращения к диску: каталога данных может ещё не быть
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Аргументы `service install`.
#[derive(Debug, Clone)]
pub struct InstallArgs {
    pub name: String,
    pub config: Option<PathBuf>,
    /// Пользователь службы (только Linux).
    pub user: Option<String>,
    /// Вывести юнит systemd / параметры SCM без установки.
    pub print: bool,
}

/// `service install`: юнит systemd или служба SCM с таймаутом остановки по конфигу.
pub fn install(a: InstallArgs) -> Result<(), ServiceError> {
    validate_name(&a.name)?;
    if cfg!(windows) && a.user.is_some() {
        return Err(ServiceError::usage(
            "--user — только для Linux: служба Windows работает под LocalSystem",
        ));
    }
    let exe = exe_path()?;
    let exe_dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    let config = resolve_config(a.config.as_deref(), &exe_dir)?;
    let cfg = load_config(Some(&config), &CliOverrides::default())?;
    warn_env_not_inherited(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()));
    #[cfg(windows)]
    {
        let timeout = stop_timeout(cfg.qdrant.shutdown_flush_wait_ms);
        // относительные пути конфига — от рабочего каталога службы (каталог exe)
        let data_dir = absolute_in(&exe_dir, &cfg.data_dir);
        // M8.10 §10.1: права каталогов установки, данных и config.toml — до регистрации
        // службы; предпроверки — до любых изменений, `--print` — план без изменений
        let targets = lockdown::targets(&exe_dir, &config, &cfg);
        let mut plan = windows::InstallPlan {
            name: a.name,
            exe,
            config,
            timeout,
            start_limit: start_limit(cfg.update.start_timeout_s),
            logs_dir: data_dir.join("logs"),
            acl: Vec::new(),
        };
        if a.print {
            plan.acl = lockdown::apply(&targets, true)?;
            print!("{}", plan.describe());
            return Ok(());
        }
        if !crate::vault::acl::is_elevated() {
            return Err(ServiceError::denied(
                "service install: нужны права администратора — запустите PowerShell или cmd «от \
                 имени администратора»",
            ));
        }
        // строки «было → стало» — сразу: права уже изменены, даже если регистрация в SCM не
        // удастся (рецензия T4, Minor 8); в описание плана они не повторяются
        for l in lockdown::apply(&targets, false)? {
            println!("права: {l}");
        }
        windows::install(&plan)?;
        println!("{}", lockdown::closed_text(&targets));
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // M8.10 §9.1: версия systemd — в рендер параметром (`CAP_SYS_ADMIN` при < 256)
        let version = systemd_version();
        if version.is_none() {
            eprintln!(
                "предупреждение: версия systemd не определена (systemctl --version) — помощнику \
                 обновления оставлено право CAP_SYS_ADMIN: без него systemd до 256 не даёт ему \
                 управлять службой"
            );
        }
        let (unit, helper) =
            systemd_units(&a.name, &exe, &config, a.user.as_deref(), &cfg, version)?;
        if a.print {
            // без root и без проверки пользователя: юниты для проверки на стенде (§14.3)
            print!("{}", systemd::print_units(&a.name, &unit, &helper));
            return Ok(());
        }
        #[cfg(unix)]
        {
            systemd::install(
                &a.name,
                &systemd::install_files(&a.name, &unit, &helper),
                a.user.as_deref().unwrap_or(DEFAULT_USER),
            )
        }
        #[cfg(not(unix))]
        {
            Err(ServiceError::usage("режим службы — только Windows и Linux"))
        }
    }
}

/// Каталоги конфигурации вне каталога данных, которым юнитам systemd нужна запись (Linux, M8.10
/// §9.1, §9.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideData {
    /// Каталог `[vault] master_key_file`, если он вне каталога данных.
    pub key_dir: Option<PathBuf>,
    /// `[backup] dir`, если он вне каталога данных (F5).
    pub backup_dir: Option<PathBuf>,
}

/// Каталоги ключа и копий вне каталога данных `data_dir` ([`OutsideData`]); относительные пути
/// конфигурации — от каталога установки `exe_dir` (рабочий каталог службы).
pub fn outside_data(exe_dir: &Path, data_dir: &Path, cfg: &ServerConfig) -> OutsideData {
    let outside = |p: PathBuf| (!p.starts_with(data_dir)).then_some(p);
    OutsideData {
        key_dir: cfg
            .vault
            .master_key_file
            .as_ref()
            .and_then(|k| outside(absolute_in(exe_dir, k.parent().unwrap_or(Path::new("."))))),
        backup_dir: outside(absolute_in(exe_dir, &cfg.backup.dir(data_dir))),
    }
}

/// Юниты systemd `service install` (Linux, M8.10 §9.2.5): юнит службы и четыре юнита помощника
/// обновления службы `name` (`exe` — `zam-server` каталога установки, `config` — его
/// конфигурация `cfg`, `user` — `User=` службы, `systemd` — версия systemd). Юнит службы пишет
/// в каталог данных и, с `-`, в каталог ключа и `[backup] dir` вне данных (§9.4, F5); помощник —
/// в каталоги установки, данных и ключа (§9.1; копии он не трогает). Чистая функция: `--print` и
/// установка выводят одно и то же.
pub fn systemd_units(
    name: &str,
    exe: &Path,
    config: &Path,
    user: Option<&str>,
    cfg: &ServerConfig,
    systemd: Option<u32>,
) -> Result<(String, systemd::HelperUnits), ServiceError> {
    let exe_dir = exe.parent().unwrap_or(Path::new("/"));
    // относительные пути конфига — от рабочего каталога службы (каталог exe)
    let data_dir = absolute_in(exe_dir, &cfg.data_dir);
    let outside = outside_data(exe_dir, &data_dir, cfg);
    let mut rw_optional: Vec<PathBuf> = Vec::new();
    for dir in [&outside.key_dir, &outside.backup_dir]
        .into_iter()
        .flatten()
    {
        if !rw_optional.contains(dir) {
            rw_optional.push(dir.clone());
        }
    }
    // M8.9 §5.1: юниты помощника обновления — рядом с юнитом службы; пользователя службы
    // помощник при повторном `service install` берёт из юнита (`systemctl show -p User`)
    let helper = systemd::render_update_units(&systemd::HelperParams {
        name,
        exe,
        config,
        install_dir: exe_dir,
        data_dir: &data_dir,
        key_dir: outside.key_dir.as_deref(),
        start_timeout_s: cfg.update.start_timeout_s,
        systemd,
    })?;
    let unit = systemd::render_unit(&systemd::UnitParams {
        exe: exe.to_path_buf(),
        config: config.to_path_buf(),
        user: user.map(String::from),
        rw_paths: vec![data_dir],
        rw_optional,
        timeout: stop_timeout(cfg.qdrant.shutdown_flush_wait_ms),
    })?;
    Ok((unit, helper))
}

/// Версия systemd по первой строке `systemctl --version` ([`systemd::parse_systemd_version`]);
/// `systemctl` нет или вывод не разобран — `None`.
#[cfg(not(windows))]
fn systemd_version() -> Option<u32> {
    let mut cmd = std::process::Command::new("systemctl");
    cmd.arg("--version");
    prepare_child(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    systemd::parse_systemd_version(text.lines().next()?)
}

/// Переменные `ZAM_*` окружения установки (кроме клиентских `ZAM_URL`/`ZAM_TOKEN`).
pub fn zam_env_names(keys: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = keys
        .filter(|k| k.to_ascii_uppercase().starts_with("ZAM_"))
        .filter(|k| !matches!(k.to_ascii_uppercase().as_str(), "ZAM_URL" | "ZAM_TOKEN"))
        .collect();
    v.sort();
    v
}

/// M-7: служба не наследует окружение консоли установки — `ZAM_*` (слой конфигурации,
/// `ZAM_ADMIN_PASSWORD`, `ZAM_MASTER_KEY`) ей не видны; таймаут посчитан с ними.
fn warn_env_not_inherited(keys: impl Iterator<Item = String>) {
    let names = zam_env_names(keys);
    if !names.is_empty() {
        eprintln!(
            "предупреждение: в окружении заданы {}: служба их не увидит — перенесите значения в \
             конфиг (секреты — [admin] password_hash, [vault] master_key_file)",
            names.join(", ")
        );
    }
}

/// Команда управления установленной службой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Uninstall,
    Start,
    Stop,
    Status,
}

pub fn control(what: Control, name: &str) -> Result<(), ServiceError> {
    validate_name(name)?;
    #[cfg(windows)]
    {
        match what {
            Control::Uninstall => windows::uninstall(name),
            Control::Start => windows::start(name),
            Control::Stop => windows::stop(name),
            Control::Status => windows::status(name),
        }
    }
    #[cfg(unix)]
    {
        match what {
            Control::Uninstall => systemd::uninstall(name),
            Control::Start => systemd::start(name),
            Control::Stop => systemd::stop(name),
            Control::Status => systemd::status(name),
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = what;
        Err(ServiceError::usage("режим службы — только Windows и Linux"))
    }
}

/// `service run` — точка входа SCM; на Linux служба запускается systemd командой `serve`.
pub fn run(config: Option<PathBuf>, cli: CliOverrides) -> Result<(), ServiceError> {
    #[cfg(windows)]
    {
        windows::run(windows::RunArgs { config, cli })
    }
    #[cfg(not(windows))]
    {
        let _ = (config, cli);
        Err(ServiceError::usage(
            "`zam-server service run` — точка входа службы Windows; на Linux служба \
             запускается systemd командой `zam-server serve` (zam-server service install)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R4: `max(90, ceil(ms/1000) + 80)`; при умолчании 14 000 — 94 с, при 60 000 — 140 с.
    #[test]
    fn stop_timeout_formula() {
        assert_eq!(stop_timeout(14_000), Duration::from_secs(94));
        assert_eq!(stop_timeout(60_000), Duration::from_secs(140));
        assert_eq!(stop_timeout(0), Duration::from_secs(90));
        assert_eq!(stop_timeout(10_000), Duration::from_secs(90));
        assert_eq!(stop_timeout(10_001), Duration::from_secs(91));
        let def = crate::config::ServerConfig::default();
        assert_eq!(
            stop_timeout(def.qdrant.shutdown_flush_wait_ms),
            Duration::from_secs(94)
        );
    }

    /// M8.9 T11 (идея w:01M8ZWHMEHEMQR2KE7VY6WVRBA): предел запуска службы Windows —
    /// `max(1800 с, start_timeout_s + 60 с)`; умолчание `start_timeout_s` (900) — 1800 с, верх
    /// диапазона (7200) — 7260 с.
    #[test]
    fn start_limit_covers_update_wait() {
        let s = Duration::from_secs;
        assert_eq!(start_limit(60), s(1800));
        assert_eq!(start_limit(900), s(1800));
        assert_eq!(start_limit(1740), s(1800));
        assert_eq!(start_limit(1741), s(1801));
        assert_eq!(start_limit(7200), s(7260));
        let def = crate::config::ServerConfig::default();
        assert!(start_limit(def.update.start_timeout_s) > s(def.update.start_timeout_s));
    }

    /// M8.9 T11 (Приложение 1; раунд правок 1, m6): после [`in_own_group`] дочерний процесс —
    /// лидер своей группы (pgid = pid): Ctrl+C и SIGHUP группы переднего плана терминала его не
    /// задевают; без неё — в группе родителя. Общий флаг процесса тест не трогает.
    #[cfg(target_os = "linux")]
    #[test]
    fn in_own_group_makes_group_leader() {
        let ids = |own: bool| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "echo $$ $(cut -d' ' -f5 /proc/$$/stat)"]);
            if own {
                in_own_group(&mut c);
            }
            let o = c.output().unwrap();
            let ids: Vec<u32> = String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            assert_eq!(ids.len(), 2, "{ids:?}");
            ids
        };
        let own = ids(true);
        assert_eq!(own[0], own[1], "pgid дочернего = его pid");
        let plain = ids(false);
        assert_ne!(plain[0], plain[1], "без своей группы — группа родителя");
    }

    /// M8.9 T11, раунд правок 1 (m8): срок остановки юнита помощника меньше нужного по
    /// `start_timeout_s` — WARN с полной командой `service install`; не меньше — тишина.
    #[test]
    fn update_stop_warning_with_install_command() {
        let cmd = "sudo zam-server service install --name zam --user zam --config \
                   /etc/zeroaimemory/config.toml";
        let w = update_stop_warning("zam-update.service", Duration::from_secs(1800), 900, cmd)
            .expect("1800 < 4800");
        assert!(
            w.contains("помощника обновления zam-update.service 1800 с меньше нужного 4800 с")
                && w.contains("start_timeout_s 900 с")
                && w.ends_with(cmd),
            "{w}"
        );
        assert!(update_stop_warning("u", Duration::from_secs(4800), 900, cmd).is_none());
        assert!(update_stop_warning("u", Duration::from_secs(4800), 901, cmd).is_some());
        assert!(update_stop_warning("u", Duration::MAX, 7200, cmd).is_none());
    }

    /// Проверка при старте: WARN с командой исправления, если таймаут службы короче нужного.
    #[test]
    fn timeout_check_warns_when_short() {
        let w = stop_timeout_warning(Duration::from_secs(90), 14_000).expect("90 < 94");
        assert!(
            w.contains("таймаут остановки службы 90 с меньше ожидания Qdrant 14 с")
                && w.contains("94 с")
                && w.contains("zam-server service install"),
            "{w}"
        );
        assert!(stop_timeout_warning(Duration::from_secs(94), 14_000).is_none());
        assert!(stop_timeout_warning(Duration::from_secs(140), 60_000).is_none());
        assert!(stop_timeout_warning(Duration::from_secs(139), 60_000).is_some());
        // NSSM по умолчанию — 1,5 с
        assert!(stop_timeout_warning(Duration::from_millis(1500), 0).is_some());
        assert!(stop_timeout_warning(Duration::MAX, 60_000).is_none());
    }

    #[test]
    fn names_validated() {
        for ok in ["zam-server", "zam_server2", "zam@x", "a.b"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "zam server",
            "zam/x",
            "zam\nx",
            "з",
            "-zam",
            &"a".repeat(81),
        ] {
            assert_eq!(validate_name(bad).unwrap_err().code, EXIT_USAGE, "{bad}");
        }
    }

    /// M-7: `ZAM_*` окружения установки перечисляются (клиентские `ZAM_URL`/`ZAM_TOKEN` — нет).
    #[test]
    fn zam_env_listed_for_warning() {
        let keys = [
            "PATH",
            "ZAM_DATA_DIR",
            "ZAM_URL",
            "zam_admin_password",
            "ZAM_TOKEN",
        ]
        .into_iter()
        .map(String::from);
        assert_eq!(
            zam_env_names(keys),
            vec!["ZAM_DATA_DIR".to_string(), "zam_admin_password".to_string()]
        );
    }

    #[test]
    fn absolute_in_normalizes() {
        let base = Path::new("/opt/zeroaimemory");
        assert_eq!(
            absolute_in(base, Path::new("./data")),
            PathBuf::from("/opt/zeroaimemory/data")
        );
        assert_eq!(
            absolute_in(base, Path::new("../x/data")),
            PathBuf::from("/opt/x/data")
        );
    }

    /// Слова `ReadWritePaths=` с `-` (необязательные пути): `-/путь` или в кавычках `"-/путь"`.
    fn optional_words(line: &str) -> usize {
        line.matches(" -").count() + line.matches(" \"-").count()
    }

    /// M8.10 §9.4 (F5): `[backup] dir` вне каталога данных — в `ReadWritePaths` юнита службы с
    /// `-`, как каталог мастер-ключа; внутри данных и по умолчанию — нет. Помощнику — каталог
    /// ключа, но не копий (§9.1). Ключ и копии в одном каталоге — одно слово.
    #[test]
    fn service_unit_rw_has_backup_dir() {
        let exe = Path::new("/opt/zam/zam-server");
        let base = exe.parent().unwrap();
        let config = Path::new("/etc/zam/config.toml");
        let mut cfg = ServerConfig {
            data_dir: PathBuf::from("data"),
            ..ServerConfig::default()
        };
        let data = absolute_in(base, Path::new("data"));
        let none = OutsideData {
            key_dir: None,
            backup_dir: None,
        };
        assert_eq!(outside_data(base, &data, &cfg), none);
        cfg.backup.dir = Some(PathBuf::from("data/old-backups"));
        cfg.vault.master_key_file = Some(PathBuf::from("data/keys/master.key"));
        assert_eq!(outside_data(base, &data, &cfg), none);
        cfg.backup.dir = Some(PathBuf::from("../backups"));
        cfg.vault.master_key_file = Some(PathBuf::from("../keys/master.key"));
        let keys = absolute_in(base, Path::new("../keys"));
        let backups = absolute_in(base, Path::new("../backups"));
        assert_eq!(
            outside_data(base, &data, &cfg),
            OutsideData {
                key_dir: Some(keys.clone()),
                backup_dir: Some(backups.clone()),
            }
        );
        let (unit, helper) = systemd_units("zam", exe, config, None, &cfg, Some(257)).unwrap();
        let want = systemd::render_unit(&systemd::UnitParams {
            exe: exe.to_path_buf(),
            config: config.to_path_buf(),
            user: None,
            rw_paths: vec![data.clone()],
            rw_optional: vec![keys, backups],
            timeout: stop_timeout(cfg.qdrant.shutdown_flush_wait_ms),
        })
        .unwrap();
        assert_eq!(unit, want);
        let rw = |text: &str| {
            text.lines()
                .find(|l| l.starts_with("ReadWritePaths="))
                .expect("ReadWritePaths")
                .to_string()
        };
        let (unit_rw, helper_rw) = (rw(&unit), rw(&helper.service));
        assert_eq!(optional_words(&unit_rw), 2, "{unit_rw}");
        assert_eq!(optional_words(&helper_rw), 1, "{helper_rw}");
        #[cfg(unix)]
        {
            assert_eq!(
                unit_rw,
                "ReadWritePaths=/opt/zam/data -/opt/keys -/opt/backups"
            );
            assert_eq!(
                helper_rw,
                "ReadWritePaths=/opt/zam /opt/zam/data -/opt/keys /etc/systemd/system"
            );
        }
        // ключ и копии в одном каталоге — одно слово
        cfg.backup.dir = Some(PathBuf::from("../keys"));
        let (unit, _) = systemd_units("zam", exe, config, None, &cfg, Some(257)).unwrap();
        assert_eq!(optional_words(&rw(&unit)), 1, "{unit}");
    }
}
