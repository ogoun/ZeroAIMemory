//! Задача помощника обновления целиком (M8.9 §5.3; раскладка — M8.10 §11, M4): [`execute`] —
//! конфигурация, замок, взятие задачи (шаг 1), ход шагов замены (4–6) и итог; паника — итог
//! прерванной задачи (`undo`). Подготовка комплекта (шаги 2–3) — `prepare`, откат — `undo`.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use zam_core::version::{self, Version};
use zam_store::time::{fmt_ts, now, parse_ts};

use super::env::{Env, Log};
use super::jobfile::{Beat, JobFile, Progress, job_file};
use super::prepare::Prepared;
use super::probe::probe_version;
use super::signals::{SIGNAL, signal_reason};
use super::{
    ApplyArgs, LOCK_FILE, Outcome, POLL, ROLLBACK_RESERVE, Source, beat_every, job_limit,
    rollback_dir,
};
use crate::update::control::ServiceControl;
use crate::update::install::{self, Existing};
use crate::update::job::{self, JobState, JobStatus, state_name};

/// Сбой шага.
pub(super) enum Stop {
    /// Причина `failed`.
    Fail(String),
    /// Задача перехвачена — работа прекращается.
    Foreign(String),
    /// Прервано сигналом (номер) — итог, как после паники ([`Helper::abandon`]).
    Signal(i32),
}

pub(super) type Step<T> = Result<T, Stop>;

impl Stop {
    /// Причина текстом (сигнал — «прервано сигналом …»).
    pub(super) fn text(self) -> String {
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
pub(super) enum Halt {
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
pub(super) struct Helper<'a> {
    pub(super) env: Env,
    pub(super) args: &'a ApplyArgs,
    pub(super) ctl: &'a dyn ServiceControl,
    pub(super) health: &'a dyn Fn(&Version) -> bool,
    pub(super) log: Log,
    pub(super) job: Arc<Mutex<JobFile>>,
    pub(super) progress: Mutex<Progress>,
    pub(super) start_timeout: Duration,
    pub(super) t0: Instant,
    /// Начало задачи: копии миграции `*.bak-v<N>` не раньше него — этой задачи.
    pub(super) since: SystemTime,
    pub(super) installed: Version,
}

/// Помощник целиком (см. модуль `update::apply`); окружение слоя `ZAM_*` конфигурации —
/// окружение процесса.
pub fn execute(
    args: &ApplyArgs,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> Outcome {
    execute_in(args, None, ctl, health)
}

/// [`execute`] с окружением слоя `ZAM_*` конфигурации `env` вместо окружения процесса — для
/// интеграционных тестов (фича `test-hooks`): `ZAM_*` окружения теста (например
/// `ZAM_REQUIRE_ML` в CI) — не ключи конфигурации помощника.
#[cfg(feature = "test-hooks")]
pub fn execute_with_env(
    args: &ApplyArgs,
    env: Vec<(String, String)>,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> Outcome {
    execute_in(args, Some(&env), ctl, health)
}

/// Помощник целиком (см. модуль `update::apply`); `env` — окружение слоя `ZAM_*` конфигурации,
/// `None` — окружение процесса ([`Env::load`]). `health` — не `&Health` (`super::Health`): в
/// псевдониме `dyn` подразумевается `'static`, а [`execute`] принимает проверку с любым сроком
/// жизни.
fn execute_in(
    args: &ApplyArgs,
    env: Option<&[(String, String)]>,
    ctl: &dyn ServiceControl,
    health: &dyn Fn(&Version) -> bool,
) -> Outcome {
    let t0 = Instant::now();
    let env = match Env::load(args, env) {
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

impl Helper<'_> {
    pub(super) fn job(&self) -> std::sync::MutexGuard<'_, JobFile> {
        self.job.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn progress(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Шаг: запись хода (`message`) и строка журнала. Пришёл сигнал — шаг не начинается.
    pub(super) fn step(&self, state: JobState, message: String) -> Result<(), Halt> {
        if let Some(n) = self.interrupted() {
            return Err(Halt::Signal(n));
        }
        self.log.line(&format!("{}: {message}", state_name(state)));
        let r = self.job().write(state, Some(message), None);
        r.map_err(Halt::Foreign)
    }

    /// Сигнал, прервавший помощника (номер); во время отката — `None` (откат доводится до конца).
    pub(super) fn interrupted(&self) -> Option<i32> {
        if self.progress().recovering {
            return None;
        }
        let flag = self.args.interrupt.as_deref().unwrap_or(&SIGNAL);
        let n = flag.load(Ordering::SeqCst);
        (n != 0).then_some(n)
    }

    /// Фоновый ход (`updated_at` раз в [`BEAT_EVERY`](super::BEAT_EVERY); в тестах — шов
    /// `BEAT_EVERY_MS`) на время долгого шага.
    pub(super) fn beat(&self) -> Beat {
        let job = Arc::clone(&self.job);
        let every = beat_every();
        let (tx, rx) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(every) {
                job.lock().unwrap_or_else(PoisonError::into_inner).touch();
            }
        });
        Beat {
            stop: Some(tx),
            handle: Some(handle),
        }
    }

    /// Осталось до общего срока задачи.
    pub(super) fn remaining(&self) -> Duration {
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
        if let Err(e) = install::empty_dir(&rollback_dir, Existing::Recreate) {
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

    /// Ждёт `/health` версии `v` до `limit`; служба упала — сразу ошибка, сигнал (кроме отката)
    /// — [`Stop::Signal`].
    pub(super) fn wait_healthy(&self, v: &Version, limit: Duration) -> Step<()> {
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
    pub(super) fn fail(&self, error: String) -> Outcome {
        self.log.line(&format!("failed: {error}"));
        self.finish(JobState::Failed, None, Some(error))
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
    pub(super) fn finish(
        &self,
        state: JobState,
        message: Option<String>,
        error: Option<String>,
    ) -> Outcome {
        self.progress().finished = true;
        let mut j = self.job();
        match j.write(state, message, error) {
            Ok(()) => Outcome::Job(j.status.clone()),
            Err(e) => Outcome::Refused(format!("работа прекращена: {e}")),
        }
    }
}
