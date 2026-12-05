//! Доводка прерванного обновления `update apply --recover` (M8.10 §9.2.3–§9.2.4, §9.2.6): по
//! записи о намерении (`super::pending`) и итогу задачи в `status.json` — чистое решение
//! [`recover_plan`], затем действие под замком `apply.lock`.
//!
//! - **Кто зовёт.** Linux — юниты `<имя>-update-recover` (перед каждым стартом службы, без
//!   `--restart`) и `<имя>-update-rescue` (помощник погиб, `--restart`); Windows — `service run`
//!   до запуска сервера ([`at_service_start`]) и сторож сервера (`super::super::watch`,
//!   `--restart`); любой обычный `update apply` (`--request`, `--to`) — сначала, взяв замок
//!   (`super::flow`). Вручную — человек.
//! - **Служба.** Без `--restart` службой не управляет (режим «перед запуском службы»); с ним —
//!   остановка до действий с файлами, затем запуск и `/health` прежней версии.
//! - **Коды выхода** (§9.2.4, решение контроллера F3, Review Focus 1). Код 1 — только файлы
//!   установки не приведены в согласованное состояние (повреждённая копия, возврат не удался,
//!   опись отката не разобрана на любом шаге или её нет на шаге `units` и позже, сбой внутри
//!   доводки) — тогда запись остаётся, и юнит `-recover` не даёт службе стартовать со смешанными
//!   файлами. Шаг `replacing` без описи — замена не начиналась (опись пишется до первой замены):
//!   «прервано до замены файлов», код 0. Всё прочее — код 0: нет записи, замок занят
//!   (`Idle`), конфигурация не читается, доверие не прошло, запись битая (отложена в
//!   `pending.json.bad`, ERROR) или чужая — строка «ошибка:»/«предупреждение:» в журнал.
//! - **Итог задачи.** `status.json` пишется, только если там эта задача (не итоговая; итоговая —
//!   только при `--force-rollback`) или файла нет; чужую задачу доводка не трогает.
//! - **Защитные строки** (новая версия могла работать: задача уже итоговая) не откатывают базы:
//!   запись уходит в `pending.json.held`, в журнал — команда `--recover --force-rollback`.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use zam_core::version::{self, Version};
use zam_store::time::{fmt_ts, now, parse_ts};

use super::begin::lock;
use super::env::{Env, Log};
use super::flow::Helper;
use super::jobfile::{Progress, job_file, silent_job_file};
use super::pending::{self, HELD_FILE, PENDING_FILE, Pending, Phase, Read};
use super::{ApplyArgs, Outcome, Source, lock_free, work_dir};
use crate::config::ServerConfig;
use crate::update::control::ServiceControl;
use crate::update::install;
use crate::update::job::{self, JobState, JobStatus};

/// Что делает доводка (таблица §9.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverAction {
    /// `stopping`: файлы не тронуты — `failed` «прервано до замены файлов».
    FailBeforeReplace,
    /// `replacing`, `units`: возврат файлов по описи со сверкой (при `units` — прежние юниты),
    /// базы не трогаются.
    RestoreFiles { units: bool },
    /// `starting`, `rolling_back` с неитоговой задачей (или `--force-rollback`): откат баз новым
    /// бинарником, возврат файлов, прежние юниты.
    RollbackAll,
    /// `starting`, задача итоговая: новая версия остаётся, ERROR с командой
    /// `--force-rollback`.
    KeepNew,
    /// `rolling_back`, задача итоговая: только убрать запись (повторный откат баз затёр бы
    /// данные прежней версии).
    DropRecord,
    /// `committed`: `done`, если задача ещё не итоговая.
    Commit,
}

impl RecoverAction {
    fn text(self) -> &'static str {
        match self {
            RecoverAction::FailBeforeReplace => "файлы не тронуты — итог failed",
            RecoverAction::RestoreFiles { units: false } => "возврат файлов по описи",
            RecoverAction::RestoreFiles { units: true } => {
                "возврат файлов по описи и прежние юниты"
            }
            RecoverAction::RollbackAll => "откат баз, возврат файлов и прежние юниты",
            RecoverAction::KeepNew => "задача уже итоговая — новая версия остаётся",
            RecoverAction::DropRecord => "задача уже итоговая — откат не повторяется",
            RecoverAction::Commit => "новая версия ответила — итог done",
        }
    }
}

/// Решение доводки (§9.2.3; чистая функция): шаг записи `p`, итог задачи — `status` этой
/// задачи (`status.json` с тем же `job`; чужой или нет — «не итоговый»), `force_rollback` —
/// защитные строки выполняют откат.
pub fn recover_plan(
    p: &Pending,
    status: Option<&JobStatus>,
    force_rollback: bool,
) -> RecoverAction {
    let terminal = status
        .filter(|s| s.job == p.job)
        .is_some_and(|s| s.state.terminal());
    match p.phase {
        Phase::Stopping => RecoverAction::FailBeforeReplace,
        Phase::Replacing => RecoverAction::RestoreFiles { units: false },
        Phase::Units => RecoverAction::RestoreFiles { units: true },
        Phase::Starting | Phase::RollingBack if !terminal || force_rollback => {
            RecoverAction::RollbackAll
        }
        Phase::Starting => RecoverAction::KeepNew,
        Phase::RollingBack => RecoverAction::DropRecord,
        Phase::Committed => RecoverAction::Commit,
    }
}

/// Что делать службе Windows после доводки в `service run` ([`at_service_start`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartDecision {
    /// Запускать сервер.
    Proceed,
    /// Свой exe возвращён прежним (работающий файл ушёл в `*.old-<n>`): `Stopped` с этим кодом
    /// — восстановление SCM запустит прежний exe.
    Restart(i32),
    /// Файлы не согласованы — `Stopped` с ошибкой, текст — в журнал ошибок службы.
    Failed(String),
}

/// Код `ServiceSpecific` службы, доведшей обновление и вернувшей прежний exe.
pub const EXIT_RECOVERED: i32 = 3;

/// Предел `StartPending` службы Windows на время доводки (§9.2.6: долгий откат баз): как
/// `TimeoutStartSec=70min` юнита `-recover` — откат баз до часа и возврат файлов
/// **[решение исполнителя M8.10]**.
pub const RECOVER_START_LIMIT: Duration = Duration::from_secs(70 * 60);

/// Доводка в `service run` до запуска сервера (§9.2.6): конфигурация службы `config`, имя
/// `name`, каталог данных `data_dir` (как в конфигурации; относительный — от каталога exe);
/// без управления службой (служба — сам этот процесс). Записи нет — [`StartDecision::Proceed`]
/// сразу, без чтения конфигурации и замка **[решение исполнителя M8.10: `data_dir` — третьим
/// аргументом, иначе каждый старт службы читал бы права установки ради проверки файла]**; замок
/// занят (помощник идёт и сам запускает службу) — тоже.
#[cfg(windows)]
pub fn at_service_start(config: &Path, name: &str, data_dir: &Path) -> StartDecision {
    let Some(install) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    else {
        return StartDecision::Proceed;
    };
    let data = crate::service::absolute_in(&install, data_dir);
    let work = work_dir(&install, &crate::update::update_dir(&data));
    if !work.join(PENDING_FILE).exists() {
        return StartDecision::Proceed;
    }
    let args = ApplyArgs {
        config: config.to_path_buf(),
        service: Some(name.to_string()),
        install_dir: None,
        source: Source::Recover {
            restart: false,
            force_rollback: false,
        },
        no_service: false,
        start_timeout: None,
        interrupt: None,
    };
    let ctl = crate::update::control::Scm {
        name: name.to_string(),
    };
    let (out, plan) = execute(&args, None, &ctl, &|_| false);
    let own = version::running(env!("CARGO_PKG_VERSION"));
    start_decision(own, plan.as_ref().map(|(p, a)| (p, *a)), &out)
}

/// Решение службы по итогу доводки (чистая часть [`at_service_start`]): файлы не согласованы —
/// отказ; файлы возвращены, а своя версия `own` — не прежняя (`pending.from`: работает
/// заменённый exe) — перезапуск прежним; иначе — запуск.
pub fn start_decision(
    own: &str,
    plan: Option<(&Pending, RecoverAction)>,
    out: &Outcome,
) -> StartDecision {
    match out {
        Outcome::Recovered {
            consistent: false,
            message,
        } => StartDecision::Failed(message.clone()),
        Outcome::Recovered { .. } => match plan {
            Some((p, RecoverAction::RestoreFiles { .. } | RecoverAction::RollbackAll))
                if !same_version(own, &p.from) =>
            {
                StartDecision::Restart(EXIT_RECOVERED)
            }
            _ => StartDecision::Proceed,
        },
        _ => StartDecision::Proceed,
    }
}

/// Версии равны по разбору (хвост git-хэша не важен); не разобрана — сравнение строк.
fn same_version(a: &str, b: &str) -> bool {
    match (version::parse(a), version::parse(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// `serve` из консоли (§9.2.6): доверенная запись о намерении и свободный замок — отказ старта
/// с командой `--recover` (текст); иначе `None`. Каталог установки — каталог своего exe, данные
/// — `cfg.data_dir` (как у самого `serve`), `config` — файл конфигурации запуска.
pub fn serve_block(cfg: &ServerConfig, config: Option<&Path>) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let install = exe.parent()?;
    let work = work_dir(install, &crate::update::update_dir(&cfg.data_dir));
    let Read::Trusted(p) = pending::read_pending(&work) else {
        return None;
    };
    if !lock_free(&work) {
        return None;
    }
    let windows = cfg!(windows);
    let config = config.map_or_else(
        || "<config.toml>".to_string(),
        |c| job::quote_arg(&c.display().to_string(), windows),
    );
    Some(format!(
        "сервер не запущен: обновление {} → {} (задача {}) прервано на шаге {} — запись о \
         намерении {}. Сначала доведите его: {} update apply --config {config} --no-service \
         --recover (служба — без --no-service, с --service <имя>; раздел «Если обновление \
         прервалось» в README-install)",
        job::shown(&p.from),
        job::shown(&p.to),
        job::shown(&p.job),
        p.phase.name(),
        work.join(PENDING_FILE).display(),
        job::quote_arg(&exe.display().to_string(), windows),
    ))
}

/// Записи о намерении нет.
const NOTHING: &str = "записи о прерванном обновлении нет — доводить нечего";

/// Отказ до доводки (конфигурация, владелец данных, рабочий каталог) — код 0 и строка «ошибка:»
/// (решение контроллера F3: юнит `-recover` не должен держать службу).
fn refused(log: Option<&Log>, why: String) -> Outcome {
    let message = format!("доводка прерванного обновления не выполнена: {why}");
    match log {
        Some(l) => l.line(&format!("ошибка: {message}")),
        None => eprintln!("ошибка: {message}"),
    }
    Outcome::Recovered {
        message,
        consistent: true,
    }
}

/// `update apply --recover` целиком: конфигурация, замок без ожидания, доводка (паника внутри —
/// файлы не согласованы, запись остаётся). Второе — запись и решение (для [`at_service_start`]).
pub(super) fn execute(
    args: &ApplyArgs,
    vars: Option<&[(String, String)]>,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> (Outcome, Option<(Pending, RecoverAction)>) {
    let t0 = Instant::now();
    let (restart, force) = match args.source {
        Source::Recover {
            restart,
            force_rollback,
        } => (restart, force_rollback),
        _ => (false, false),
    };
    let env = match Env::load(args, vars) {
        Ok(e) => e,
        Err(e) => return (refused(None, e), None),
    };
    // записи нет — ни журнала, ни замка (юнит `-recover` и служба Windows зовут доводку на
    // каждом старте)
    let held = force && env.work.join(HELD_FILE).exists();
    if !env.work.join(PENDING_FILE).exists() && !held {
        return (Outcome::Idle(NOTHING.into()), None);
    }
    let log = Log::new(&env);
    if let Some(o) = env.owner
        && let Err(why) = ctl.check_data_owner(&env.data_dir, o)
    {
        return (refused(Some(&log), why), None);
    }
    let _lock = match lock(&env) {
        Ok(Some(l)) => l,
        Ok(None) => {
            let why = "помощник работает (apply.lock занят): доводку сделает он";
            return (Outcome::Idle(why.into()), None);
        }
        Err(e) => {
            let why = format!(
                "рабочий каталог или замок помощника {}: {e}",
                env.work.display()
            );
            return (refused(Some(&log), why), None);
        }
    };
    let manage = restart && !args.no_service;
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| {
        run(&env, args, &log, ctl, health, t0, manage, force)
    }));
    match res {
        Ok(r) => r,
        Err(p) => {
            let what = p
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "без описания".into());
            let message = format!(
                "внутренняя ошибка доводки: {what} — запись о намерении сохранена, файлы \
                 установки могут быть смешаны"
            );
            log.line(&format!("ошибка: {message}"));
            (
                Outcome::Recovered {
                    message,
                    consistent: false,
                },
                None,
            )
        }
    }
}

/// Что делать с записью после действия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
    /// Удалить.
    Remove,
    /// Отложить в `pending.json.held` (защитные строки).
    Hold,
    /// Оставить: файлы не согласованы — доводка повторится при следующем старте.
    Keep,
}

/// Доводка под замком (вызывающий его держит): запись, решение, действие, итог. `manage` —
/// управлять службой (§9.2.4 `--restart`; обычный `update apply` без `--no-service`), `force` —
/// `--force-rollback` (берёт и отложенную запись `pending.json.held`).
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    env: &Env,
    args: &ApplyArgs,
    log: &Log,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
    t0: Instant,
    manage: bool,
    force: bool,
) -> (Outcome, Option<(Pending, RecoverAction)>) {
    // `--force-rollback` берёт и отложенную запись: она возвращается на место `pending.json`,
    // дальше — общий путь (шаг `rolling_back` переписывает ту же запись)
    if force
        && !env.work.join(PENDING_FILE).exists()
        && env.work.join(HELD_FILE).exists()
        && let Err(e) = pending::restore_held(&env.work)
    {
        let message = format!("отложенная запись о намерении не взята: {e}");
        log.line(&format!("ошибка: {message}"));
        let out = Outcome::Recovered {
            message,
            consistent: true,
        };
        return (out, None);
    }
    let p = match pending::read_pending(&env.work) {
        Read::None => return (Outcome::Idle(NOTHING.into()), None),
        Read::Trusted(p) => p,
        Read::Untrusted(why) => {
            let message = format!("запись о намерении не используется: {why}");
            log.line(&format!("предупреждение: {message}"));
            let out = Outcome::Recovered {
                message,
                consistent: true,
            };
            return (out, None);
        }
        Read::Bad(why) => {
            let aside = match pending::set_aside(&env.work, pending::BAD_FILE) {
                Ok(()) => format!("отложена в {}", env.work.join(pending::BAD_FILE).display()),
                Err(e) => format!("не отложена: {e}"),
            };
            let message = format!(
                "запись о намерении {} испорчена ({why}): {aside}; доводки нет — проверьте файлы \
                 установки (README-install, «Если обновление прервалось»)",
                env.work.join(PENDING_FILE).display()
            );
            log.line(&format!("ошибка: {message}"));
            let out = Outcome::Recovered {
                message,
                consistent: true,
            };
            return (out, None);
        }
    };
    if let (Some(was), Some(now_boot)) = (&p.boot_id, pending::boot_id())
        && *was != now_boot
    {
        log.line(&format!(
            "задача {} прервана перезагрузкой системы (шаг {})",
            job::shown(&p.job),
            p.phase.name()
        ));
    }
    let on_disk = env
        .fs(|| Ok(job::read_status(&env.update_dir)))
        .ok()
        .flatten();
    let own = on_disk.as_ref().filter(|s| s.job == p.job);
    let action = recover_plan(&p, own, force);
    log.line(&format!(
        "доводка задачи {} ({} → {}), шаг {}: {}",
        job::shown(&p.job),
        job::shown(&p.from),
        job::shown(&p.to),
        p.phase.name(),
        action.text()
    ));
    // запись проверена при чтении: версия и время разобраны
    let Some(installed) = version::parse(&p.from) else {
        let message = format!("версия «{}» записи не разобрана", job::shown(&p.from));
        let out = Outcome::Recovered {
            message,
            consistent: true,
        };
        return (out, None);
    };
    let since = parse_ts(&p.started_at).map_or(SystemTime::UNIX_EPOCH, SystemTime::from);
    let rewrite = action == RecoverAction::RollbackAll && force;
    let jf = match (&on_disk, own) {
        (_, Some(s)) if !s.state.terminal() => job_file(env, s.clone(), log, false),
        (_, Some(s)) if rewrite => job_file(env, s.clone(), log, true),
        (_, Some(s)) => silent_job_file(env, s.clone(), log),
        (None, None) => job_file(env, blank_status(&p), log, true),
        (Some(other), None) => {
            log.line(&format!(
                "в status.json другая задача {} — итог задачи {} не пишется",
                job::shown(&other.job),
                job::shown(&p.job)
            ));
            silent_job_file(env, blank_status(&p), log)
        }
    };
    let rargs = ApplyArgs {
        no_service: args.no_service || !manage,
        ..args.clone()
    };
    let managed = Managed { inner: ctl, manage };
    let start_timeout = args
        .start_timeout
        .unwrap_or(Duration::from_secs(env.cfg.update.start_timeout_s));
    let force_cmd = force_command(env, args, &p);
    let h = Helper {
        env: env.clone(),
        args: &rargs,
        ctl: &managed,
        health,
        log: log.clone(),
        job: Arc::new(Mutex::new(jf)),
        progress: Mutex::new(Progress {
            recovering: true,
            ..Progress::default()
        }),
        start_timeout,
        t0,
        since,
        installed,
        pending: Mutex::new(Some(p.clone())),
    };
    let (message, consistent, record) = h.recover(&p, action, &force_cmd);
    match record {
        Record::Remove => {
            if let Err(e) = pending::remove_pending(&env.work) {
                log.line(&format!("запись о намерении не удалена: {e}"));
            }
        }
        Record::Hold => {
            if let Err(e) = pending::set_aside(&env.work, HELD_FILE) {
                log.line(&format!("запись о намерении не отложена: {e}"));
            }
        }
        Record::Keep => {}
    }
    log.line(&format!("доводка: {message}"));
    let out = Outcome::Recovered {
        message,
        consistent,
    };
    (out, Some((p, action)))
}

/// Команда ручного отката защитных строк (§9.2.3): `update apply --config … --recover
/// --force-rollback`; служба — `--service <имя> --restart` (базы откатываются на остановленной
/// службе; Linux — через `sudo`), сервер не служба — `--no-service`.
fn force_command(env: &Env, args: &ApplyArgs, p: &Pending) -> String {
    let windows = cfg!(windows);
    let q = |s: &str| job::quote_arg(s, windows);
    let exe = q(&env.exe().display().to_string());
    let config = q(&env.config.display().to_string());
    let mode = if args.no_service {
        " --no-service".to_string()
    } else {
        let name = args
            .service
            .clone()
            .or_else(|| p.service.clone())
            .unwrap_or_else(|| crate::service::DEFAULT_NAME.to_string());
        format!(" --service {} --restart", q(&name))
    };
    let sudo = if windows { "" } else { "sudo " };
    format!("{sudo}{exe} update apply --config {config}{mode} --recover --force-rollback")
}

/// Задача записи `p` для `status.json`, которого нет.
fn blank_status(p: &Pending) -> JobStatus {
    JobStatus {
        job: p.job.clone(),
        from: p.from.clone(),
        to: p.to.clone(),
        state: JobState::Installing,
        started_at: p.started_at.clone(),
        updated_at: fmt_ts(now()),
        message: None,
        error: None,
        backup: None,
    }
}

/// Служба при доводке: без `manage` — остановка и запуск ничего не делают (режим «перед запуском
/// службы»: `systemctl stop` из юнита `-recover` отменил бы её запуск), юниты — как есть.
struct Managed<'a> {
    inner: &'a dyn ServiceControl,
    manage: bool,
}

impl ServiceControl for Managed<'_> {
    fn stop(&self) -> Result<(), String> {
        if self.manage {
            self.inner.stop()
        } else {
            Ok(())
        }
    }

    fn start(&self) -> Result<(), String> {
        if self.manage {
            self.inner.start()
        } else {
            Ok(())
        }
    }

    fn failed(&self) -> bool {
        self.manage && self.inner.failed()
    }

    fn refresh_units(&self, exe: &Path) -> Result<(), String> {
        self.inner.refresh_units(exe)
    }
}

/// Заметки шагов одной строкой (`; …`).
fn tail(notes: &[String]) -> String {
    if notes.is_empty() {
        String::new()
    } else {
        format!("; {}", notes.join("; "))
    }
}

impl Helper<'_> {
    /// Действие доводки `action` по записи `p` (`cmd` — команда ручного отката защитных строк):
    /// итог человеку, согласованы ли файлы, что делать с записью.
    fn recover(&self, p: &Pending, action: RecoverAction, cmd: &str) -> (String, bool, Record) {
        match action {
            RecoverAction::FailBeforeReplace => self.recover_untouched(p),
            RecoverAction::RestoreFiles { units } => self.recover_files(p, units, false),
            RecoverAction::RollbackAll => self.recover_files(p, true, true),
            RecoverAction::KeepNew => {
                let message = format!(
                    "обновление {} → {} (задача {}) прервано после запуска новой версии, а задача \
                     уже итоговая (новая версия могла работать часы): версия {} остаётся, базы \
                     не откатываются. Откатить вручную (данные после обновления потеряются): \
                     {cmd}",
                    job::shown(&p.from),
                    job::shown(&p.to),
                    job::shown(&p.job),
                    job::shown(&p.to)
                );
                self.log.line(&format!("ошибка: {message}"));
                (message, true, Record::Hold)
            }
            RecoverAction::DropRecord => {
                let message = format!(
                    "откат обновления {} → {} (задача {}) уже завершён — повторный откат баз затёр \
                     бы данные прежней версии и не выполняется; повторить вручную: {cmd}",
                    job::shown(&p.from),
                    job::shown(&p.to),
                    job::shown(&p.job)
                );
                self.log.line(&format!("предупреждение: {message}"));
                (message, true, Record::Hold)
            }
            RecoverAction::Commit => {
                let message = format!(
                    "обновлено: {} → {} (итог записан доводкой)",
                    job::shown(&p.from),
                    job::shown(&p.to)
                );
                let _ = self.finish(JobState::Done, Some(message.clone()), None);
                (message, true, Record::Remove)
            }
        }
    }

    /// `stopping` (и `replacing` без описи: опись пишется до первой замены): файлы не тронуты; с
    /// управлением — служба запускается снова и ждётся `/health` прежней версии.
    fn recover_untouched(&self, p: &Pending) -> (String, bool, Record) {
        let mut notes = Vec::new();
        if let Some(n) = self.restart_prior() {
            notes.push(n);
        }
        let message = format!(
            "обновление {} → {} прервано до замены файлов{}",
            job::shown(&p.from),
            job::shown(&p.to),
            tail(&notes)
        );
        let _ = self.finish(JobState::Failed, None, Some(message.clone()));
        (message, true, Record::Remove)
    }

    /// Возврат файлов по описи со сверкой (`dbs` — сначала откат баз новым бинарником, §9.2.3),
    /// прежние юниты (`units`), с управлением — остановка до и запуск с `/health` после. Описи нет
    /// на шаге `replacing` — замена не начиналась (`recover_untouched`); нет на шаге `units` и
    /// позже (файлы уже новые) или опись не разобрана на любом шаге — файлы не согласованы, запись
    /// остаётся (раунд 1 рецензии T5, Minor 1).
    fn recover_files(&self, p: &Pending, units: bool, dbs: bool) -> (String, bool, Record) {
        let dir = self.env.work.join(&p.rollback_dir);
        let path = dir.join(install::MANIFEST_FILE);
        let manifest = match install::read_manifest(&dir) {
            Ok(Some(m)) => m,
            Ok(None) if p.phase == Phase::Replacing => return self.recover_untouched(p),
            found => {
                let why = match found {
                    Err(e) => format!("опись отката {} {e}", path.display()),
                    _ => format!("опись отката {} не найдена", path.display()),
                };
                let message = format!(
                    "{why}: файлы установки {} не возвращены и могут быть смешаны — сервер не \
                     запускать, восстановите комплект {} вручную",
                    job::shown(&p.to),
                    job::shown(&p.from)
                );
                self.log.line(&format!("ошибка: {message}"));
                let _ = self.finish(JobState::Failed, None, Some(message.clone()));
                return (message, false, Record::Keep);
            }
        };
        let mut notes = Vec::new();
        if dbs {
            // запись и ход — «откат»: доводка, прерванная здесь, повторится тем же путём
            if let Err(e) = self.phase(Phase::RollingBack) {
                notes.push(e);
            }
            let message = format!(
                "откат {} → {}: обновление прервано",
                job::shown(&p.to),
                job::shown(&p.from)
            );
            let _ = self.job().write(JobState::RollingBack, Some(message), None);
        }
        {
            let _b = self.beat();
            if let Err(e) = self.ctl.stop() {
                notes.push(format!("остановка: {e}"));
            }
        }
        if dbs {
            match self.rollback_dbs() {
                Ok(Some(line)) => self.log.line(&line),
                Ok(None) => {}
                Err(e) => notes.push(format!("базы не откачены: {e}")),
            }
        }
        if let Err(e) = install::restore(&manifest, &self.env.install_dir) {
            let message = format!(
                "обновление {} → {} прервано; прежние файлы не возвращены: {e}{}",
                job::shown(&p.from),
                job::shown(&p.to),
                tail(&notes)
            );
            self.log.line(&format!("ошибка: {message}"));
            let _ = self.finish(JobState::Failed, None, Some(message.clone()));
            return (message, false, Record::Keep);
        }
        self.log.line("прежние файлы возвращены");
        if units && let Err(e) = self.ctl.refresh_units(&self.env.exe()) {
            notes.push(format!("прежние юниты: {e}"));
        }
        let healthy = match self.start_prior() {
            None => false,
            Some(Ok(())) => true,
            Some(Err(e)) => {
                notes.push(e);
                false
            }
        };
        let message = format!(
            "обновление {} → {} прервано; прежние файлы возвращены{}",
            job::shown(&p.from),
            job::shown(&p.to),
            tail(&notes)
        );
        let state = if healthy {
            JobState::RolledBack
        } else {
            JobState::Failed
        };
        let _ = self.finish(state, None, Some(message.clone()));
        (message, true, Record::Remove)
    }

    /// С управлением службой — запуск и `/health` прежней версии: `None` — не управляем, иначе
    /// итог (ошибка — текстом).
    fn start_prior(&self) -> Option<Result<(), String>> {
        if self.args.no_service {
            return None;
        }
        let started = {
            let _b = self.beat();
            self.ctl.start()
        };
        if let Err(e) = started {
            return Some(Err(format!("запуск прежней версии: {e}")));
        }
        let limit = self
            .start_timeout
            .min(self.remaining().saturating_sub(Duration::from_secs(60)))
            .max(Duration::from_secs(30));
        Some(
            self.wait_healthy(&self.installed, limit)
                .map_err(|s| s.text()),
        )
    }

    /// [`Self::start_prior`] для файлов, которые не трогались: заметка сбоя или `None`.
    fn restart_prior(&self) -> Option<String> {
        self.start_prior().and_then(Result::err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(phase: Phase) -> Pending {
        Pending {
            format: pending::PENDING_FORMAT,
            job: "job-1".into(),
            from: "0.0.34-m8.9.1".into(),
            to: "0.0.35-m8.10".into(),
            phase,
            phase_at: "2026-12-05T10:00:01.000000Z".into(),
            started_at: "2026-12-05T10:00:00.000000Z".into(),
            boot_id: None,
            rollback_dir: "rollback-0.0.34-m8.9.1".into(),
            service: Some("zam-server".into()),
            user: None,
        }
    }

    fn status(job: &str, state: JobState) -> JobStatus {
        JobStatus {
            job: job.into(),
            from: "0.0.34-m8.9.1".into(),
            to: "0.0.35-m8.10".into(),
            state,
            started_at: "t0".into(),
            updated_at: "t1".into(),
            message: None,
            error: None,
            backup: None,
        }
    }

    /// Таблица §9.2.3 целиком: каждая строка при любом итоге (нет `status.json`, этой задачи —
    /// идёт или итог, чужой — итог), две защитные строки и `--force-rollback`.
    #[test]
    fn plan_table() {
        use RecoverAction::*;
        let running = status("job-1", JobState::Starting);
        let done = status("job-1", JobState::Failed);
        let foreign_final = status("job-2", JobState::Failed);
        let foreign_running = status("job-2", JobState::Requested);
        let any: [Option<&JobStatus>; 5] = [
            None,
            Some(&running),
            Some(&done),
            Some(&foreign_final),
            Some(&foreign_running),
        ];
        for force in [false, true] {
            for s in any {
                let p = |ph| recover_plan(&rec(ph), s, force);
                assert_eq!(p(Phase::Stopping), FailBeforeReplace, "{s:?}");
                assert_eq!(p(Phase::Replacing), RestoreFiles { units: false }, "{s:?}");
                assert_eq!(p(Phase::Units), RestoreFiles { units: true }, "{s:?}");
                assert_eq!(p(Phase::Committed), Commit, "{s:?}");
            }
        }
        // не итоговая (нет, идёт, чужая — итоговая или нет) — откат всего
        for s in [
            None,
            Some(&running),
            Some(&foreign_final),
            Some(&foreign_running),
        ] {
            for ph in [Phase::Starting, Phase::RollingBack] {
                assert_eq!(
                    recover_plan(&rec(ph), s, false),
                    RollbackAll,
                    "{ph:?} {s:?}"
                );
            }
        }
        // защитные строки: итог этой задачи — без отката; с --force-rollback — откат
        assert_eq!(
            recover_plan(&rec(Phase::Starting), Some(&done), false),
            KeepNew
        );
        assert_eq!(
            recover_plan(&rec(Phase::RollingBack), Some(&done), false),
            DropRecord
        );
        for ph in [Phase::Starting, Phase::RollingBack] {
            assert_eq!(
                recover_plan(&rec(ph), Some(&done), true),
                RollbackAll,
                "{ph:?}"
            );
        }
        // итог done тоже итог
        let ok = status("job-1", JobState::Done);
        assert_eq!(
            recover_plan(&rec(Phase::Starting), Some(&ok), false),
            KeepNew
        );
    }

    /// §9.2.6 (M8.10 F18): решение службы Windows по итогу доводки — файлы не согласованы —
    /// отказ; файлы возвращены, а работает заменённый exe (своя версия ≠ `from`) — перезапуск
    /// прежним; свой exe прежний, новая версия осталась, итог записан, записи не было, замок
    /// занят — запуск.
    #[test]
    fn service_start_decision() {
        use RecoverAction::*;
        let p = rec(Phase::Units);
        let ok = Outcome::Recovered {
            message: "m".into(),
            consistent: true,
        };
        let bad = Outcome::Recovered {
            message: "копия повреждена".into(),
            consistent: false,
        };
        let new = "0.0.35-m8.10";
        let old = "0.0.34-m8.9.1";
        for a in [
            RestoreFiles { units: true },
            RestoreFiles { units: false },
            RollbackAll,
        ] {
            assert_eq!(
                start_decision(new, Some((&p, a)), &ok),
                StartDecision::Restart(EXIT_RECOVERED),
                "{a:?}"
            );
            assert_eq!(
                start_decision(old, Some((&p, a)), &ok),
                StartDecision::Proceed
            );
        }
        assert_eq!(
            start_decision(&format!("{old} (abc123)"), Some((&p, RollbackAll)), &ok),
            StartDecision::Proceed,
            "хвост git-хэша не важен"
        );
        for a in [KeepNew, DropRecord, Commit, FailBeforeReplace] {
            assert_eq!(
                start_decision(new, Some((&p, a)), &ok),
                StartDecision::Proceed,
                "{a:?}"
            );
        }
        assert_eq!(
            start_decision(new, Some((&p, RollbackAll)), &bad),
            StartDecision::Failed("копия повреждена".into())
        );
        assert_eq!(
            start_decision(new, None, &bad),
            StartDecision::Failed("копия повреждена".into())
        );
        for out in [Outcome::Idle("помощник работает".into()), ok.clone()] {
            assert_eq!(start_decision(new, None, &out), StartDecision::Proceed);
        }
    }
}
