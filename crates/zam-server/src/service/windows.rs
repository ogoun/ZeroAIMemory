//! Служба Windows (SCM, §13.3, §16.2).
//!
//! `install` регистрирует службу (`OwnProcess`, автозапуск, LocalSystem,
//! `binPath = "<exe>" service run --config <абсолютный путь>`, описание, восстановление —
//! перезапуск через 10 с, три раза; таймаут `Preshutdown` — [`super::stop_timeout`]).
//! `run` — точка входа SCM: `service_dispatcher::start`, команды `Stop`/`Shutdown`/`Preshutdown`
//! ведут в общий сигнал остановки сервера; пока идёт остановка — `StopPending` с `wait_hint`
//! 10 с и `checkpoint`, растущим каждые 2 с до выхода (R4).
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use super::{ServiceError, validate_name};
use crate::config::CliOverrides;
use crate::{RunMode, RunOptions, ShutdownSignal, StopSource};

/// `ERROR_ACCESS_DENIED`.
const ACCESS_DENIED: i32 = 5;
/// `ERROR_SERVICE_DOES_NOT_EXIST`.
const DOES_NOT_EXIST: i32 = 1060;
/// `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`: процесс запущен не диспетчером служб.
const NOT_FROM_SCM: i32 = 1063;
/// `wait_hint` состояний `StartPending`/`StopPending` (R4).
const WAIT_HINT: Duration = Duration::from_secs(10);
/// Период роста `checkpoint` (R4).
const CHECKPOINT_EVERY: Duration = Duration::from_secs(2);
/// Восстановление: перезапуск через 10 с, три раза; счётчик сбоев сбрасывается через сутки.
const RESTART_DELAY: Duration = Duration::from_secs(10);
const RESTARTS: usize = 3;
const RESET_PERIOD: Duration = Duration::from_secs(86_400);
/// Описание службы в оснастке «Службы».
const DESCRIPTION: &str = "Сервер ZeroAIMemory: память для ИИ-агентов (REST, MCP, WebUI)";
/// Файл ошибки старта службы до журнала сервера (рядом с exe или в `data_dir/logs`).
pub const START_ERROR_FILE: &str = "zam-server-service-error.log";

fn os_err(e: &windows_service::Error) -> Option<i32> {
    match e {
        windows_service::Error::Winapi(io) => io.raw_os_error(),
        _ => None,
    }
}

/// Ошибка вызова SCM: нет прав — код 3, нет службы — код 1 с понятным текстом.
fn scm_err(what: &str, name: &str, e: windows_service::Error) -> ServiceError {
    match os_err(&e) {
        Some(ACCESS_DENIED) => ServiceError::denied(format!(
            "{what}: нужны права администратора — запустите PowerShell или cmd «от имени администратора»"
        )),
        Some(DOES_NOT_EXIST) => ServiceError::failed(format!("служба «{name}» не установлена")),
        _ => {
            let detail = match &e {
                windows_service::Error::Winapi(io) => io.to_string(),
                other => other.to_string(),
            };
            ServiceError::failed(format!("{what}: {detail}"))
        }
    }
}

fn manager(
    access: ServiceManagerAccess,
    what: &str,
    name: &str,
) -> Result<ServiceManager, ServiceError> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|e| scm_err(what, name, e))
}

/// Параметры регистрации службы.
#[derive(Debug, Clone)]
pub struct InstallPlan {
    pub name: String,
    pub exe: PathBuf,
    pub config: PathBuf,
    pub timeout: Duration,
    /// Предел запуска по конфигу ([`super::start_limit`]) — для описания `--print`.
    pub start_limit: Duration,
    pub logs_dir: PathBuf,
    /// Строки прав каталогов «было → стало» (M8.10 §10.1; `--print` — план) — в описание.
    pub acl: Vec<String>,
}

impl InstallPlan {
    fn launch_arguments(&self) -> Vec<OsString> {
        vec![
            "service".into(),
            "run".into(),
            "--config".into(),
            self.config.clone().into_os_string(),
        ]
    }

    /// Описание для `--print`: что будет зарегистрировано; права каталогов — строками
    /// `права: …` (M8.10 §10.1).
    pub fn describe(&self) -> String {
        let mut acl = String::new();
        for l in &self.acl {
            acl.push_str(&format!("права: {l}\n"));
        }
        acl + &format!(
            "служба: {name} ({display})\n\
             binPath: \"{exe}\" service run --config \"{cfg}\"\n\
             запуск: автоматически, учётная запись LocalSystem, тип OwnProcess\n\
             восстановление: перезапуск через {rd} с, {n} раза (счётчик сбоев сбрасывается через сутки)\n\
             таймаут остановки (Preshutdown): {t} с; StopPending: wait_hint {wh} с, checkpoint каждые {cp} с\n\
             пределы: запуск {sl} с (по [update] start_timeout_s + 60 с, не меньше 1800 с), остановка {t} с — дольше: ERROR и перезапуск службы\n\
             журнал: {logs}\n",
            name = self.name,
            display = display_name(&self.name),
            exe = self.exe.display(),
            cfg = self.config.display(),
            rd = RESTART_DELAY.as_secs(),
            n = RESTARTS,
            t = self.timeout.as_secs(),
            wh = WAIT_HINT.as_secs(),
            cp = CHECKPOINT_EVERY.as_secs(),
            sl = self.start_limit.as_secs(),
            logs = self.logs_dir.display(),
        )
    }
}

fn display_name(name: &str) -> String {
    if name == super::DEFAULT_NAME {
        "ZeroAIMemory".into()
    } else {
        format!("ZeroAIMemory ({name})")
    }
}

/// Предел `StartPending` до чтения конфигурации: загрузка модели с HDD, CUDA, первая
/// перенарезка, миграция баз после обновления; дольше — сторожевой таймер считает старт
/// зависшим (ERROR, `Stopped` с ошибкой, восстановление SCM). Прочитав конфигурацию, служба
/// ставит предел [`super::start_limit`] по `[update] start_timeout_s` — не меньше этого
/// (M8.9 T11).
pub const START_LIMIT: Duration = super::START_LIMIT_MIN;

/// Таймаут `Preshutdown` открытой службы.
fn query_preshutdown(service: &Service) -> Result<Duration, String> {
    use windows::Win32::System::Services::{
        QueryServiceConfig2W, SC_HANDLE, SERVICE_CONFIG_PRESHUTDOWN_INFO, SERVICE_PRESHUTDOWN_INFO,
    };
    let mut buf = [0u8; std::mem::size_of::<SERVICE_PRESHUTDOWN_INFO>()];
    let mut needed = 0u32;
    // SAFETY: буфер нужного размера, дескриптор жив.
    unsafe {
        QueryServiceConfig2W(
            SC_HANDLE(service.raw_handle() as _),
            SERVICE_CONFIG_PRESHUTDOWN_INFO,
            Some(&mut buf),
            &mut needed,
        )
    }
    .map_err(|e| format!("QueryServiceConfig2W: {e}"))?;
    Ok(Duration::from_millis(u64::from(u32::from_ne_bytes(buf))))
}

/// Таймаут остановки собственной службы — для проверки при старте.
pub(super) fn preshutdown_timeout(name: &str) -> Result<Duration, String> {
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("SCM: {e:?}"))?;
    let s = m
        .open_service(name, ServiceAccess::QUERY_CONFIG)
        .map_err(|e| format!("служба {name}: {e:?}"))?;
    query_preshutdown(&s)
}

/// Регистрирует службу или обновляет параметры уже зарегистрированной (повторный `install`
/// исправляет таймаут после смены `qdrant.shutdown_flush_wait_ms`).
pub fn install(plan: &InstallPlan) -> Result<(), ServiceError> {
    validate_name(&plan.name)?;
    let what = "регистрация службы";
    let m = manager(
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        what,
        &plan.name,
    )?;
    let info = ServiceInfo {
        name: plan.name.clone().into(),
        display_name: display_name(&plan.name).into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: plan.exe.clone(),
        launch_arguments: plan.launch_arguments(),
        dependencies: vec![],
        account_name: None,
        account_password: None,
    };
    // START — для действия восстановления «перезапуск»
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START;
    let (service, updated) = match m.open_service(&plan.name, access) {
        Ok(s) => {
            s.change_config(&info)
                .map_err(|e| scm_err(what, &plan.name, e))?;
            (s, true)
        }
        Err(e) if os_err(&e) == Some(DOES_NOT_EXIST) => (
            m.create_service(&info, access)
                .map_err(|e| scm_err(what, &plan.name, e))?,
            false,
        ),
        Err(e) => return Err(scm_err(what, &plan.name, e)),
    };
    service
        .set_description(DESCRIPTION)
        .map_err(|e| scm_err(what, &plan.name, e))?;
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(RESET_PERIOD),
            reboot_msg: None,
            command: None,
            actions: Some(vec![
                ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: RESTART_DELAY,
                };
                RESTARTS
            ]),
        })
        .map_err(|e| scm_err(what, &plan.name, e))?;
    // выход с ненулевым кодом (сбой старта) — тоже сбой для восстановления
    service
        .set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| scm_err(what, &plan.name, e))?;
    service
        .set_preshutdown_timeout(plan.timeout)
        .map_err(|e| scm_err(what, &plan.name, e))?;
    println!(
        "{} служба «{}»",
        if updated {
            "обновлена"
        } else {
            "зарегистрирована"
        },
        plan.name
    );
    print!("{}", plan.describe());
    if updated {
        println!(
            "параметры применятся при следующем запуске: zam-server service stop, затем start"
        );
    } else {
        println!("запуск: zam-server service start --name {}", plan.name);
    }
    Ok(())
}

/// Ждёт, пока `pending(состояние, прошло)` истинно; `None` — истёк `limit`.
fn wait_state(
    s: &Service,
    limit: Duration,
    pending: impl Fn(ServiceState, Duration) -> bool,
) -> Result<Option<ServiceStatus>, windows_service::Error> {
    let t0 = Instant::now();
    loop {
        let st = s.query_status()?;
        if !pending(st.current_state, t0.elapsed()) {
            return Ok(Some(st));
        }
        if t0.elapsed() > limit {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Предел ожидания остановки из командной строки: наибольший таймаут R4 (140 с) и запас.
const STOP_WAIT_LIMIT: Duration = Duration::from_secs(150);
/// Предел ожидания запуска из командной строки: наибольший предел запуска службы
/// ([`super::start_limit`] при `start_timeout_s` = 7200 — 7260 с) и запас. Настоящая граница —
/// сторожевой таймер службы: зависший старт он переводит в `Stopped`, и команда видит отказ.
const START_WAIT_LIMIT: Duration = Duration::from_secs(7260 + 10);
/// Окно после `stop()`, в котором `Running` — ещё не принятая остановка, а не отказ: SCM
/// отвечает на `ControlService` состоянием, которое служба успела сообщить.
const STOP_ACCEPT_GRACE: Duration = Duration::from_secs(5);

/// Остановка ещё идёт: `StopPending`, а сразу после `stop()` — и `Running`.
fn stop_in_progress(state: ServiceState, elapsed: Duration) -> bool {
    state == ServiceState::StopPending
        || (state == ServiceState::Running && elapsed < STOP_ACCEPT_GRACE)
}

fn stop_and_wait(s: &Service, name: &str) -> Result<(), ServiceError> {
    let st = s
        .query_status()
        .map_err(|e| scm_err("состояние службы", name, e))?;
    if st.current_state == ServiceState::Stopped {
        return Ok(());
    }
    if st.current_state != ServiceState::StopPending {
        s.stop().map_err(|e| scm_err("остановка службы", name, e))?;
    }
    println!("остановка «{name}»: сервер дожидается записи индекса и останавливает Qdrant…");
    match wait_state(s, STOP_WAIT_LIMIT, stop_in_progress)
        .map_err(|e| scm_err("остановка службы", name, e))?
    {
        Some(st) if st.current_state == ServiceState::Stopped => Ok(()),
        Some(st) => Err(ServiceError::failed(format!(
            "служба «{name}» в состоянии {:?}",
            st.current_state
        ))),
        None => Err(ServiceError::failed(format!(
            "служба «{name}» не остановилась за {} с",
            STOP_WAIT_LIMIT.as_secs()
        ))),
    }
}

pub fn uninstall(name: &str) -> Result<(), ServiceError> {
    validate_name(name)?;
    let what = "удаление службы";
    let m = manager(ServiceManagerAccess::CONNECT, what, name)?;
    let s = m
        .open_service(
            name,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .map_err(|e| scm_err(what, name, e))?;
    stop_and_wait(&s, name)?;
    s.delete().map_err(|e| scm_err(what, name, e))?;
    println!("служба «{name}» удалена");
    Ok(())
}

pub fn start(name: &str) -> Result<(), ServiceError> {
    validate_name(name)?;
    let what = "запуск службы";
    let m = manager(ServiceManagerAccess::CONNECT, what, name)?;
    let s = m
        .open_service(name, ServiceAccess::QUERY_STATUS | ServiceAccess::START)
        .map_err(|e| scm_err(what, name, e))?;
    let st = s.query_status().map_err(|e| scm_err(what, name, e))?;
    if st.current_state == ServiceState::Running {
        println!("служба «{name}» уже работает");
        return Ok(());
    }
    s.start::<&OsStr>(&[]).map_err(|e| scm_err(what, name, e))?;
    match wait_state(&s, START_WAIT_LIMIT, |st, _| {
        st == ServiceState::StartPending
    })
    .map_err(|e| scm_err(what, name, e))?
    {
        Some(st) if st.current_state == ServiceState::Running => {
            println!(
                "служба «{name}» запущена (pid {})",
                st.process_id.unwrap_or(0)
            );
            Ok(())
        }
        Some(st) => Err(ServiceError::failed(format!(
            "служба «{name}» не запустилась ({:?}, код {:?}): журнал — data_dir\\logs, \
             ошибка до журнала — {START_ERROR_FILE} рядом с zam-server.exe",
            st.current_state, st.exit_code
        ))),
        None => Err(ServiceError::failed(format!(
            "служба «{name}» не перешла в «работает» за {} с",
            START_WAIT_LIMIT.as_secs()
        ))),
    }
}

pub fn stop(name: &str) -> Result<(), ServiceError> {
    validate_name(name)?;
    let what = "остановка службы";
    let m = manager(ServiceManagerAccess::CONNECT, what, name)?;
    let s = m
        .open_service(name, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)
        .map_err(|e| scm_err(what, name, e))?;
    stop_and_wait(&s, name)?;
    println!("служба «{name}» остановлена");
    Ok(())
}

/// Служба остановлена (`Stopped`) — для раннего отката помощника обновления (M8.9 §5.3 п. 6:
/// служба упала при запуске новой версии).
pub fn stopped(name: &str) -> Result<bool, ServiceError> {
    validate_name(name)?;
    let what = "состояние службы";
    let m = manager(ServiceManagerAccess::CONNECT, what, name)?;
    let s = m
        .open_service(name, ServiceAccess::QUERY_STATUS)
        .map_err(|e| scm_err(what, name, e))?;
    let st = s.query_status().map_err(|e| scm_err(what, name, e))?;
    Ok(st.current_state == ServiceState::Stopped)
}

/// Служба `name` зарегистрирована в SCM (M8.10 §10.2: помощник обновления проверяет права
/// установки только при установленной службе). Нет такой службы — `false`; прочие ошибки SCM —
/// `true`: проверка прав не пропускается из-за сбоя запроса.
pub fn installed(name: &str) -> bool {
    if validate_name(name).is_err() {
        return false;
    }
    match ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .and_then(|m| m.open_service(name, ServiceAccess::QUERY_STATUS))
    {
        Ok(_) => true,
        Err(e) => os_err(&e) != Some(DOES_NOT_EXIST),
    }
}

/// Первое слово командной строки `binPath` службы: путь в кавычках или до пробела.
fn bin_exe(bin_path: &str) -> &str {
    let s = bin_path.trim_start();
    match s.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => s.split(' ').next().unwrap_or(s),
    }
}

/// Путь после `--config` в командной строке `binPath` (в кавычках или до пробела).
fn bin_config(bin_path: &str) -> Option<PathBuf> {
    let rest = bin_path.split_once(" --config ")?.1.trim_start();
    let word = match rest.strip_prefix('"') {
        Some(q) => q.split('"').next().unwrap_or(q),
        None => rest.split(' ').next().unwrap_or(rest),
    };
    (!word.is_empty()).then(|| PathBuf::from(word))
}

/// Служба SCM, чей `binPath` запускает `exe` (M8.10 §10.2: `doctor acl:*` — только у
/// установленной службы), с `--config` её `binPath`. Перечисление служб Win32
/// (`EnumServicesStatusExW`) и их `binPath` (`QueryServiceConfigW`); не нашлась или SCM
/// недоступен — `None`.
pub fn installed_for(exe: &Path) -> Option<super::Installed> {
    use windows::Win32::System::Services::{
        CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW,
        OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW, SC_ENUM_PROCESS_INFO,
        SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL,
        SERVICE_WIN32,
    };
    use windows::core::PCWSTR;
    let want = exe.to_string_lossy().to_lowercase();
    // SAFETY: дескрипторы SCM и служб закрываются CloseServiceHandle; буферы — `u64` (выравнивание
    // структур), размеры — из первого вызова; строки структур указывают внутрь буферов и
    // читаются до их освобождения
    unsafe {
        let scm = OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        )
        .ok()?;
        let mut names: Vec<Vec<u16>> = Vec::new();
        let mut resume = 0u32;
        loop {
            let (mut need, mut count) = (0u32, 0u32);
            let _ = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                None,
                &mut need,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            );
            if need == 0 {
                break;
            }
            let mut buf = vec![0u64; (need as usize).div_ceil(8)];
            let bytes =
                std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
            let r = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(bytes),
                &mut need,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            );
            let list = std::slice::from_raw_parts(
                buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                count as usize,
            );
            for e in list {
                let mut w = e.lpServiceName.as_wide().to_vec();
                w.push(0);
                names.push(w);
            }
            if r.is_ok() || resume == 0 {
                break;
            }
        }
        let mut found = None;
        for n in &names {
            let Ok(h) = OpenServiceW(scm, PCWSTR(n.as_ptr()), SERVICE_QUERY_CONFIG) else {
                continue;
            };
            let mut need = 0u32;
            let _ = QueryServiceConfigW(h, None, 0, &mut need);
            let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
            let cfg = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            let ok = QueryServiceConfigW(h, Some(cfg), (buf.len() * 8) as u32, &mut need).is_ok();
            let _ = CloseServiceHandle(h);
            if !ok || (*cfg).lpBinaryPathName.is_null() {
                continue;
            }
            let bin = (*cfg).lpBinaryPathName.to_string().unwrap_or_default();
            if bin_exe(&bin).to_lowercase() == want {
                found = Some(super::Installed {
                    name: String::from_utf16_lossy(&n[..n.len() - 1]),
                    config: bin_config(&bin),
                });
                break;
            }
        }
        let _ = CloseServiceHandle(scm);
        found
    }
}

pub fn status(name: &str) -> Result<(), ServiceError> {
    validate_name(name)?;
    let what = "состояние службы";
    let m = manager(ServiceManagerAccess::CONNECT, what, name)?;
    let s = m
        .open_service(
            name,
            ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG,
        )
        .map_err(|e| scm_err(what, name, e))?;
    let st = s.query_status().map_err(|e| scm_err(what, name, e))?;
    let state = match st.current_state {
        ServiceState::Running => "работает",
        ServiceState::Stopped => "остановлена",
        ServiceState::StartPending => "запускается",
        ServiceState::StopPending => "останавливается",
        _ => "приостановлена",
    };
    println!("служба: {name}");
    match st.process_id {
        Some(pid) if pid != 0 => println!("состояние: {state} (pid {pid})"),
        _ => println!("состояние: {state}"),
    }
    if let Ok(c) = s.query_config() {
        println!("binPath: {}", c.executable_path.display());
    }
    match query_preshutdown(&s) {
        Ok(t) => println!("таймаут остановки (Preshutdown): {} с", t.as_secs()),
        Err(e) => println!("таймаут остановки (Preshutdown): не определён ({e})"),
    }
    Ok(())
}

/// Параметры `service run`.
#[derive(Debug, Clone, Default)]
pub struct RunArgs {
    pub config: Option<PathBuf>,
    pub cli: CliOverrides,
}

static RUN_ARGS: OnceLock<RunArgs> = OnceLock::new();

windows_service::define_windows_service!(ffi_service_main, service_main);

/// Точка входа SCM. Из консоли — ошибка «запускается только менеджером служб», код 2.
pub fn run(args: RunArgs) -> Result<(), ServiceError> {
    let _ = RUN_ARGS.set(args);
    // имя для OwnProcess диспетчер не сверяет; своё имя служба получает в аргументах main
    service_dispatcher::start(super::DEFAULT_NAME, ffi_service_main).map_err(|e| {
        if os_err(&e) == Some(NOT_FROM_SCM) {
            ServiceError::usage(
                "`zam-server service run` запускается только менеджером служб Windows: \
                 используйте `zam-server service start` или `zam-server serve`",
            )
        } else {
            ServiceError::failed(format!("диспетчер служб: {e:?}"))
        }
    })
}

/// Что сообщить SCM на очередном шаге сторожевого таймера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tick {
    /// Состояние ожидания: сообщить его с этим `checkpoint`.
    Report(ServiceState, u32),
    /// `Running`: сообщать нечего.
    Idle,
    /// Предел ожидания истёк в этом состоянии: ERROR, `Stopped` с ошибкой, выход процесса.
    Expired(ServiceState),
    /// `Stopped`: таймер завершается.
    Done,
}

/// Состояние службы для SCM без обращения к SCM (проверяется unit-тестами): переходы,
/// `checkpoint` и пределы ожидания — `StartPending` не дольше [`START_LIMIT`], `StopPending`
/// не дольше `stop_timeout(qdrant.shutdown_flush_wait_ms)` (R4).
#[derive(Debug)]
struct Progress {
    state: ServiceState,
    checkpoint: u32,
    since: Instant,
    start_limit: Duration,
    stop_limit: Duration,
}

impl Progress {
    fn new(now: Instant, start_limit: Duration, stop_limit: Duration) -> Self {
        Self {
            state: ServiceState::StartPending,
            checkpoint: 1,
            since: now,
            start_limit,
            stop_limit,
        }
    }

    /// Переход; `None` — не допускается (из `Stopped` назад, `StopPending` → `Running`,
    /// повтор того же состояния).
    fn transition(&mut self, to: ServiceState, now: Instant) -> Option<(ServiceState, u32)> {
        let refused = self.state == ServiceState::Stopped
            || self.state == to
            || (self.state == ServiceState::StopPending && to == ServiceState::Running);
        if refused {
            return None;
        }
        self.state = to;
        self.checkpoint = 1;
        self.since = now;
        Some((to, 1))
    }

    /// `StartPending` — часы с `now` и предел `start_limit`; прочие состояния — только предел.
    fn rearm(&mut self, now: Instant, start_limit: Duration) {
        self.start_limit = start_limit;
        if self.state == ServiceState::StartPending {
            self.since = now;
        }
    }

    fn tick(&mut self, now: Instant) -> Tick {
        let limit = match self.state {
            ServiceState::Stopped => return Tick::Done,
            ServiceState::StartPending => self.start_limit,
            ServiceState::StopPending => self.stop_limit,
            _ => return Tick::Idle,
        };
        if now.duration_since(self.since) > limit {
            let was = self.state;
            self.state = ServiceState::Stopped;
            return Tick::Expired(was);
        }
        self.checkpoint = self.checkpoint.wrapping_add(1);
        Tick::Report(self.state, self.checkpoint)
    }
}

/// Отчёт о состоянии в SCM и сторожевой таймер: в состояниях ожидания `checkpoint` растёт
/// каждые 2 с до предела, после предела — ERROR, `Stopped` с кодом ошибки и выход процесса
/// (SCM запускает восстановление).
struct Reporter {
    handle: ServiceStatusHandle,
    progress: Mutex<Progress>,
    /// Куда писать ошибку предела (каталог данных, когда конфиг прочитан).
    data_dir: Mutex<Option<PathBuf>>,
}

/// Код `ServiceSpecific` при истечении предела ожидания.
const EXIT_HUNG: u32 = 2;

impl Reporter {
    fn send(&self, state: ServiceState, checkpoint: u32, exit: ServiceExitCode) {
        let pending = matches!(
            state,
            ServiceState::StartPending | ServiceState::StopPending
        );
        let _ = self.handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::PRESHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: exit,
            checkpoint: if pending { checkpoint } else { 0 },
            wait_hint: if pending { WAIT_HINT } else { Duration::ZERO },
            process_id: None,
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, state: ServiceState, exit: ServiceExitCode) {
        let mut g = self.lock();
        if let Some((st, cp)) = g.transition(state, Instant::now()) {
            self.send(st, cp, exit);
        }
    }

    /// Предел остановки — по конфигу (до его чтения — наибольший, 140 с).
    fn set_stop_limit(&self, limit: Duration) {
        self.lock().stop_limit = limit;
    }

    /// Предел запуска — по конфигу ([`super::start_limit`]; до его чтения — [`START_LIMIT`]).
    fn set_start_limit(&self, limit: Duration) {
        self.lock().start_limit = limit;
    }

    /// После доводки обновления (M8.10 §9.2.6): предел запуска `limit` и его часы — с этого
    /// момента (доводка не съедает срок запуска сервера).
    fn rearm(&self, limit: Duration) {
        self.lock().rearm(Instant::now(), limit);
    }

    fn watchdog(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(CHECKPOINT_EVERY);
                let mut g = me.lock();
                match g.tick(Instant::now()) {
                    Tick::Done => return,
                    Tick::Idle => {}
                    Tick::Report(st, cp) => me.send(st, cp, ServiceExitCode::NO_ERROR),
                    Tick::Expired(was) => {
                        let (what, limit) = if was == ServiceState::StartPending {
                            ("запуск", g.start_limit)
                        } else {
                            ("остановка", g.stop_limit)
                        };
                        let msg = format!(
                            "{what} службы не завершилась за {} с: служба помечена остановленной \
                             с ошибкой, процесс завершается (менеджер служб перезапустит её)",
                            limit.as_secs()
                        );
                        tracing::error!("{msg}");
                        let dir = me.data_dir.lock().ok().and_then(|d| d.clone());
                        write_start_error(dir.as_deref(), &msg);
                        me.send(
                            ServiceState::Stopped,
                            0,
                            ServiceExitCode::ServiceSpecific(EXIT_HUNG),
                        );
                        drop(g);
                        std::process::exit(i32::try_from(EXIT_HUNG).unwrap_or(1));
                    }
                }
            }
        });
    }
}

fn service_main(arguments: Vec<OsString>) {
    let name = arguments
        .first()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| super::DEFAULT_NAME.to_string());
    let args = RUN_ARGS.get().cloned().unwrap_or_default();
    let signal = ShutdownSignal::new();
    let handler_signal = signal.clone();
    // обработчик регистрируется раньше, чем появляется отчёт (ему нужен дескриптор статуса)
    let cell: Arc<OnceLock<Arc<Reporter>>> = Arc::new(OnceLock::new());
    let handler_cell = Arc::clone(&cell);
    let handle = match service_control_handler::register(&name, move |c| match c {
        ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => {
            // StopPending — синхронно, до возврата SCM: `service stop` сразу видит остановку
            if let Some(r) = handler_cell.get() {
                r.set(ServiceState::StopPending, ServiceExitCode::NO_ERROR);
            }
            handler_signal.trigger(StopSource::Service);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    }) {
        Ok(h) => h,
        Err(e) => {
            write_start_error(None, &format!("регистрация обработчика SCM: {e:?}"));
            return;
        }
    };
    let reporter = Arc::new(Reporter {
        handle,
        progress: Mutex::new(Progress::new(
            Instant::now(),
            START_LIMIT,
            super::stop_timeout(60_000),
        )),
        data_dir: Mutex::new(None),
    });
    let _ = cell.set(Arc::clone(&reporter));
    reporter.send(ServiceState::StartPending, 1, ServiceExitCode::NO_ERROR);
    reporter.watchdog();
    let code = match serve(&name, args, signal, &reporter) {
        Ok(()) => ServiceExitCode::NO_ERROR,
        Err(code) => ServiceExitCode::ServiceSpecific(code),
    };
    reporter.set(ServiceState::Stopped, code);
}

/// Конфиг, рабочий каталог (каталог exe — как `WorkingDirectory` юнита), доводка прерванного
/// обновления (M8.10 §9.2.6), сервер до общего сигнала остановки. Ошибка — в журнал сервера или
/// в [`START_ERROR_FILE`]; `Err` — код `ServiceSpecific` (1 — сбой, доводка вернула прежний exe —
/// `update::apply::EXIT_RECOVERED`).
fn serve(
    name: &str,
    args: RunArgs,
    signal: ShutdownSignal,
    reporter: &Arc<Reporter>,
) -> Result<(), u32> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    if let Some(d) = &exe_dir {
        let _ = std::env::set_current_dir(d);
    }
    let cfg = match super::load_config(args.config.as_deref(), &args.cli) {
        Ok(c) => c,
        Err(e) => {
            write_start_error(None, &e.message);
            return Err(1);
        }
    };
    let data_dir = cfg.data_dir.clone();
    let start_limit = super::start_limit(cfg.update.start_timeout_s);
    reporter.set_stop_limit(super::stop_timeout(cfg.qdrant.shutdown_flush_wait_ms));
    reporter.set_start_limit(start_limit);
    if let Ok(mut d) = reporter.data_dir.lock() {
        *d = Some(data_dir.clone());
    }
    // M8.10 §9.2.6: доводка прерванного обновления — до сервера, без управления службой (служба —
    // этот процесс); долгий откат баз — под пределом `StartPending` не меньше
    // `RECOVER_START_LIMIT`, после — часы запуска сервера заново
    if let Some(config) = args
        .config
        .as_deref()
        .and_then(|p| std::path::absolute(p).ok())
    {
        use crate::update::apply::{RECOVER_START_LIMIT, StartDecision, at_service_start};
        reporter.set_start_limit(start_limit.max(RECOVER_START_LIMIT));
        let decision = at_service_start(&config, name, &data_dir);
        reporter.rearm(start_limit);
        match decision {
            StartDecision::Proceed => {}
            StartDecision::Restart(code) => {
                write_start_error(
                    Some(&data_dir),
                    "обновление было прервано: прежние файлы возвращены, служба остановлена, \
                     чтобы менеджер служб запустил её прежней версией (журнал — \
                     data_dir\\update\\update.log)",
                );
                return Err(u32::try_from(code).unwrap_or(1));
            }
            StartDecision::Failed(msg) => {
                write_start_error(Some(&data_dir), &msg);
                return Err(1);
            }
            StartDecision::Logged(msg) => {
                write_start_error(Some(&data_dir), &format!("{msg} (служба запускается)"));
            }
        }
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            write_start_error(Some(&data_dir), &format!("runtime: {e}"));
            return Err(1);
        }
    };
    let pw = std::env::var("ZAM_ADMIN_PASSWORD").ok();
    let ready = Arc::clone(reporter);
    // конфиг — помощнику обновления (M8.9 §5.3 п. 3); рабочий каталог — уже каталог exe
    let config = args
        .config
        .as_deref()
        .and_then(|p| std::path::absolute(p).ok());
    let res = rt.block_on(crate::run_with(
        cfg,
        pw,
        RunOptions {
            mode: RunMode::WindowsService {
                name: name.to_string(),
            },
            config,
            signal,
            on_ready: Some(Box::new(move || {
                ready.set(ServiceState::Running, ServiceExitCode::NO_ERROR)
            })),
        },
    ));
    // фоновые задачи после штатной остановки уже завершены; зависшие не держат выход
    rt.shutdown_timeout(Duration::from_secs(5));
    res.map_err(|e| {
        tracing::error!(error = %format!("{e:#}"), "служба остановлена с ошибкой");
        write_start_error(Some(&data_dir), &format!("{e:#}"));
        1
    })
}

/// Ошибка, которую некуда больше написать (консоли нет): `data_dir/logs/` или рядом с exe.
fn write_start_error(data_dir: Option<&Path>, msg: &str) {
    use std::io::Write;
    let dir = data_dir
        .map(|d| d.join("logs"))
        .filter(|d| std::fs::create_dir_all(d).is_ok())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        });
    let Some(dir) = dir else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(START_ERROR_FILE))
    {
        let _ = writeln!(f, "{} {msg}", jiff::Timestamp::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §9.2.6: доводка обновления в `StartPending` — под пределом не меньше
    /// `RECOVER_START_LIMIT` (70 мин), после неё предел запуска и его часы — заново.
    #[test]
    fn watchdog_rearm_after_recovery() {
        use crate::update::apply::RECOVER_START_LIMIT;
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let limit = super::super::start_limit(900);
        let mut p = Progress::new(t0, limit.max(RECOVER_START_LIMIT), Duration::from_secs(60));
        // долгий откат баз: дольше обычного предела запуска, но в пределе доводки
        let done = limit.as_secs() + 600;
        assert!(done < RECOVER_START_LIMIT.as_secs());
        assert!(matches!(
            p.tick(s(done)),
            Tick::Report(ServiceState::StartPending, _)
        ));
        p.rearm(s(done), limit);
        let last = done + limit.as_secs();
        assert!(matches!(
            p.tick(s(last)),
            Tick::Report(ServiceState::StartPending, _)
        ));
        assert_eq!(
            p.tick(s(last + 1)),
            Tick::Expired(ServiceState::StartPending)
        );
        // не `StartPending` — часы не трогаются
        let mut q = Progress::new(t0, limit, Duration::from_secs(60));
        q.transition(ServiceState::Running, s(1));
        q.rearm(s(500), limit);
        assert_eq!(q.since, s(1));
    }

    /// Сторожевой таймер: `checkpoint` растёт в состояниях ожидания до предела, после — истечение
    /// и `Stopped`; переходы назад не допускаются (I-3).
    #[test]
    fn watchdog_limits_pending_states() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let stop = super::super::stop_timeout(14_000);
        let mut p = Progress::new(t0, START_LIMIT, stop);
        assert_eq!(p.tick(s(2)), Tick::Report(ServiceState::StartPending, 2));
        assert_eq!(p.tick(s(4)), Tick::Report(ServiceState::StartPending, 3));
        // старт завершён: Running — сообщать нечего
        assert_eq!(
            p.transition(ServiceState::Running, s(10)),
            Some((ServiceState::Running, 1))
        );
        assert_eq!(p.tick(s(1000)), Tick::Idle);
        // остановка: checkpoint растёт не дольше stop_timeout
        assert_eq!(
            p.transition(ServiceState::StopPending, s(1000)),
            Some((ServiceState::StopPending, 1))
        );
        // повтор (обработчик SCM и сигнал) — без второго отчёта; назад в Running — нельзя
        assert_eq!(p.transition(ServiceState::StopPending, s(1001)), None);
        assert_eq!(p.transition(ServiceState::Running, s(1001)), None);
        assert_eq!(p.tick(s(1002)), Tick::Report(ServiceState::StopPending, 2));
        assert_eq!(
            p.tick(s(1000 + stop.as_secs())),
            Tick::Report(ServiceState::StopPending, 3)
        );
        assert_eq!(
            p.tick(s(1001 + stop.as_secs())),
            Tick::Expired(ServiceState::StopPending)
        );
        assert_eq!(p.tick(s(2000)), Tick::Done);
        assert_eq!(p.transition(ServiceState::Running, s(2000)), None);

        // зависший старт — истечение после START_LIMIT (1800 с, M8.9 T11: не 300 с)
        assert_eq!(START_LIMIT, Duration::from_secs(1800));
        let mut p = Progress::new(t0, START_LIMIT, stop);
        assert!(matches!(p.tick(s(300)), Tick::Report(..)));
        assert!(matches!(p.tick(s(START_LIMIT.as_secs())), Tick::Report(..)));
        assert_eq!(
            p.tick(s(START_LIMIT.as_secs() + 1)),
            Tick::Expired(ServiceState::StartPending)
        );
        // предел по конфигу: `start_timeout_s` 7200 — старт ждёт 7260 с (миграция после
        // обновления не упирается в предел службы раньше, чем помощник перестанет ждать /health)
        let long = super::super::start_limit(7200);
        let mut p = Progress::new(t0, START_LIMIT, stop);
        p.start_limit = long;
        assert!(matches!(p.tick(s(7260)), Tick::Report(..)));
        assert_eq!(p.tick(s(7261)), Tick::Expired(ServiceState::StartPending));
        assert!(START_WAIT_LIMIT > long);
        // штатный выход
        let mut p = Progress::new(t0, START_LIMIT, stop);
        p.transition(ServiceState::Running, s(5));
        p.transition(ServiceState::StopPending, s(6));
        assert_eq!(
            p.transition(ServiceState::Stopped, s(20)),
            Some((ServiceState::Stopped, 1))
        );
        assert_eq!(p.tick(s(22)), Tick::Done);
    }

    /// Сразу после `stop()` служба может ещё числиться `Running` — это ожидание, не отказ (I-2).
    #[test]
    fn running_right_after_stop_is_pending() {
        assert!(stop_in_progress(
            ServiceState::StopPending,
            Duration::from_secs(100)
        ));
        assert!(stop_in_progress(
            ServiceState::Running,
            Duration::from_secs(1)
        ));
        assert!(!stop_in_progress(ServiceState::Running, STOP_ACCEPT_GRACE));
        assert!(!stop_in_progress(ServiceState::Stopped, Duration::ZERO));
    }

    #[test]
    fn plan_describes_registration() {
        let p = InstallPlan {
            name: "zam-server".into(),
            exe: PathBuf::from(r"C:\ZeroAIMemory\zam-server.exe"),
            config: PathBuf::from(r"C:\ZeroAIMemory\config.toml"),
            timeout: super::super::stop_timeout(14_000),
            start_limit: super::super::start_limit(900),
            logs_dir: PathBuf::from(r"C:\ZeroAIMemory\data\logs"),
            acl: vec![r"каталог установки C:\ZeroAIMemory: уже закрыт, обход не нужен".into()],
        };
        let d = p.describe();
        assert!(
            d.starts_with(r"права: каталог установки C:\ZeroAIMemory: уже закрыт"),
            "{d}"
        );
        assert!(d.contains("пределы: запуск 1800 с"), "{d}");
        // первое слово binPath — путь exe (в кавычках или до пробела)
        assert_eq!(
            bin_exe(r#""C:\Program Files\Z\zam-server.exe" service run --config "C:\c.toml""#),
            r"C:\Program Files\Z\zam-server.exe"
        );
        assert_eq!(bin_exe(r"C:\Windows\x.exe -k netsvcs"), r"C:\Windows\x.exe");
        // рецензия T4, Minor 10: `doctor` без `--config` берёт конфигурацию службы
        assert_eq!(
            bin_config(
                r#""C:\Program Files\Z\zam-server.exe" service run --config "C:\a b\c.toml""#
            ),
            Some(PathBuf::from(r"C:\a b\c.toml"))
        );
        assert_eq!(
            bin_config(r"C:\Z\zam-server.exe service run --config C:\c.toml"),
            Some(PathBuf::from(r"C:\c.toml"))
        );
        assert_eq!(bin_config(r"C:\Windows\x.exe -k netsvcs"), None);
        assert!(installed_for(Path::new(r"C:\нет\zam-server.exe")).is_none());
        assert!(!installed("zam-server-test-not-registered"));
        assert!(
            d.contains(r#"binPath: "C:\ZeroAIMemory\zam-server.exe" service run --config "C:\ZeroAIMemory\config.toml""#),
            "{d}"
        );
        assert!(d.contains("Preshutdown): 94 с"), "{d}");
        assert!(d.contains("wait_hint 10 с, checkpoint каждые 2 с"), "{d}");
        assert_eq!(
            p.launch_arguments(),
            vec![
                OsString::from("service"),
                "run".into(),
                "--config".into(),
                r"C:\ZeroAIMemory\config.toml".into()
            ]
        );
        assert_eq!(display_name("zam-server"), "ZeroAIMemory");
        assert_eq!(display_name("zam2"), "ZeroAIMemory (zam2)");
    }
}
