//! Задача помощника обновления целиком (M8.9 §5.3; раскладка — M8.10 §11, M4): [`execute`] —
//! конфигурация, замок и взятие задачи (шаг 1, `begin`), ход шагов замены (4–6) и итог; паника —
//! итог прерванной задачи (`undo`). Подготовка комплекта (шаги 2–3) — `prepare`, откат — `undo`.
//! Запись о намерении (`pending`, M8.10 §9.2.2) — перед каждым шагом замены; найденная запись
//! прежней задачи доводится (`recover`) до взятия новой; доводка `--recover` — там же.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use zam_core::version::Version;
use zam_store::time::{fmt_ts, now};

use super::begin::{begin, lock, not_started};
use super::env::{Env, Log, service_user};
use super::jobfile::{Beat, JobFile, Progress};
use super::pending::{self, PENDING_FORMAT, Pending, Phase};
use super::prepare::Prepared;
use super::recover;
use super::signals::{SIGNAL, signal_reason};
use super::{
    ApplyArgs, Outcome, POLL, ROLLBACK_RESERVE, Source, beat_every, job_limit, rollback_dir,
};
use crate::update::control::ServiceControl;
use crate::update::install::{self, Existing};
use crate::update::job::{JobState, state_name};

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
    /// Запись о намерении этой задачи (M8.10 §9.2.2): `None` — ещё не начата (до остановки
    /// службы); шаг переписывается [`Helper::phase`].
    pub(super) pending: Mutex<Option<Pending>>,
}

/// Тестовый шов аварии ([`super::TEST_CRASH_ENV`], только отладочная сборка): `abort` после
/// k-го заменённого файла; выпускная сборка — всегда `None`.
fn crash_point() -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        std::env::var(super::TEST_CRASH_ENV)
            .ok()?
            .strip_prefix("replacing:")?
            .parse()
            .ok()
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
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
    if let Source::Recover { .. } = args.source {
        return recover::execute(args, env, ctl, health).0;
    }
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
    // M8.10 §9.2.4: запись прерванной задачи — сначала доводка (с управлением службой, если не
    // `--no-service`); файлы не согласованы — задача не начинается
    if pending::read_pending(&env.work) != pending::Read::None {
        let manage = !args.no_service;
        let cx = recover::Ctx {
            env: &env,
            args,
            log: &log,
            ctl,
            health,
            t0,
        };
        let (out, _) = recover::run(&cx, manage, false);
        if let Outcome::Recovered {
            message,
            consistent: false,
        } = out
        {
            let why = format!("прерванное обновление не доведено: {message}");
            return not_started(&env, args, &log, why);
        }
    }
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
        pending: Mutex::new(None),
    };
    let target = begun.target;
    let started_at = begun.started_at;
    let out = match std::panic::catch_unwind(AssertUnwindSafe(|| h.flow(target, &started_at))) {
        Ok(out) => out,
        Err(p) => h.abandon(format!(
            "внутренняя ошибка помощника обновления: {}",
            super::panic_text(&*p)
        )),
    };
    h.drop_pending();
    out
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

    /// Запись о намерении с шагом `phase` (M8.10 §9.2.2): записи нет (задача не дошла до
    /// остановки) — ничего. Сбой — текст для причины.
    pub(super) fn phase(&self, phase: Phase) -> Result<(), String> {
        let mut g = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(p) = g.as_mut() else {
            return Ok(());
        };
        p.phase = phase;
        p.phase_at = fmt_ts(now());
        pending::write_pending(&self.env.work, p).map_err(|e| {
            format!(
                "запись о намерении {} (шаг {}) не записана: {e}",
                self.env.work.join(pending::PENDING_FILE).display(),
                phase.name()
            )
        })
    }

    /// После итога задачи: запись о намерении удаляется (M8.10 §9.2.2); файлы установки могут
    /// быть смешаны (`Progress::mixed`: возврат прежних файлов не удался или не начат) — остаётся
    /// с шагом `units` (`Self::files_mixed`): доводка при следующем старте повторит возврат
    /// файлов и, пока он не удался, не даст службе запуститься (код 1).
    fn drop_pending(&self) {
        let started = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        if !started {
            return;
        }
        if self.progress().mixed {
            self.log.line(&format!(
                "запись о намерении {} оставлена: файлы установки не согласованы",
                self.env.work.join(pending::PENDING_FILE).display()
            ));
            return;
        }
        if let Err(e) = pending::remove_pending(&self.env.work) {
            self.log
                .line(&format!("запись о намерении не удалена: {e}"));
        }
    }

    /// Ход целиком; итог — терминальное состояние или отказ. `started_at` — начало задачи по
    /// часам помощника (`pending.started_at`).
    fn flow(&self, target: Result<Version, String>, started_at: &str) -> Outcome {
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
        // запись о намерении — до остановки службы (M8.10 §9.2.2); не записалась — `failed`,
        // служба не тронута
        let installed = self.installed.to_string();
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(Pending {
            format: PENDING_FORMAT,
            job: self.job().status.job.clone(),
            from: installed.clone(),
            to: target.to_string(),
            phase: Phase::Stopping,
            phase_at: String::new(),
            started_at: started_at.to_string(),
            boot_id: pending::boot_id(),
            rollback_dir: format!("rollback-{installed}"),
            service: (!self.args.no_service).then(|| {
                self.args
                    .service
                    .clone()
                    .unwrap_or_else(|| crate::service::DEFAULT_NAME.to_string())
            }),
            user: service_user(self.args),
        });
        if let Err(e) = self.phase(Phase::Stopping) {
            *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = None;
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
        if let Err(e) = self.phase(Phase::Replacing) {
            return self.stopped_out(Stop::Fail(e), true);
        }
        self.progress().rollback_dir = Some(rollback_dir.clone());
        let crash = crash_point();
        let put = std::cell::Cell::new(0usize);
        let overlaid = {
            let _b = self.beat();
            install::overlay(
                &prepared.stage,
                &prepared.files,
                &self.env.install_dir,
                &rollback_dir,
                &|| {
                    // перед каждым файлом: заменено столько, сколько было вызовов до этого
                    if crash == Some(put.get()) {
                        std::process::abort();
                    }
                    put.set(put.get() + 1);
                    self.interrupted().is_some()
                },
            )
        };
        if overlaid.is_ok() && crash == Some(put.get()) {
            std::process::abort();
        }
        let manifest = match overlaid {
            Ok(m) => m,
            Err(e) => {
                // сигнал между файлами — откат по описи, как после паники
                if let Some(out) = self.on_signal() {
                    return out;
                }
                let why = format!("файлы не заменены: {e}");
                return match install::read_manifest(&rollback_dir) {
                    // замена могла начаться — откат по описи
                    Ok(Some(m)) => self.rollback(&target, Some(&m), why),
                    // описи нет — замена не начиналась
                    Ok(None) => self.stopped_out(Stop::Fail(why), true),
                    // опись не разобрана — файлы могут быть смешаны: служба не запускается,
                    // запись о намерении остаётся (раунд 1 рецензии T5, Minor 1)
                    Err(bad) => {
                        self.files_mixed();
                        self.fail(format!(
                            "{why}; опись отката {} {bad}: файлы установки могут быть смешаны — \
                             сервер не запускать, восстановите комплект {} вручную",
                            rollback_dir.join(install::MANIFEST_FILE).display(),
                            self.installed
                        ))
                    }
                };
            }
        };
        self.log.line(&format!(
            "заменено {}, добавлено {}; копия прежних — {}",
            manifest.replaced.len(),
            manifest.added.len(),
            rollback_dir.display()
        ));
        if let Err(e) = self.phase(Phase::Units) {
            return self.rollback(&target, Some(&manifest), e);
        }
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
            self.commit();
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
        // шаг 6: запуск и /health; запись о намерении — до запуска новой версии
        if let Err(e) = self.phase(Phase::Starting) {
            return self.rollback(&target, Some(&manifest), e);
        }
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
        self.commit();
        self.done(
            &target,
            &prepared,
            &rollback_dir,
            format!("обновлено: {} → {target}", self.installed),
        )
    }

    /// Шаг `committed` (новая версия ответила или сервер не служба): сбой записи — только в
    /// журнал (итог `done` всё равно пишется, запись удаляется после него).
    fn commit(&self) {
        if let Err(e) = self.phase(Phase::Committed) {
            self.log.line(&e);
        }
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

    /// Итог `failed` с причиной `error` (и в журнал помощника). Что с файлами установки и службой,
    /// говорит сама причина — её пишет вызывающий: до остановки службы файлы не тронуты; после
    /// любого сбоя от начала остановки до замены файлов служба запущена снова
    /// ([`Self::stopped_out`]); опись отката не разобрана, копия повреждена или возврат файлов в
    /// откате не удался — файлы могут быть смешаны (`mixed`, [`Self::files_mixed`]), служба не
    /// запускается.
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
