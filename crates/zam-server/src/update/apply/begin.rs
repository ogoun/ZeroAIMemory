//! Взятие задачи помощником обновления (M8.9 §5.3 шаг 1; раскладка — M8.10 §11, M4): замок
//! `apply.lock` рабочего каталога, задача не начата (запрос всё равно берётся), начатая задача —
//! запрос сервера или версия из консоли.

use std::path::Path;
use std::time::SystemTime;

use zam_core::version::{self, Version};
use zam_store::time::{fmt_ts, now, parse_ts};

use super::env::{Env, Log};
use super::jobfile::{JobFile, job_file};
use super::probe::probe_version;
use super::{ApplyArgs, LOCK_FILE, Outcome, Source};
use crate::update::job::{self, JobState, JobStatus, state_name};

/// Замок `apply.lock` рабочего каталога; занят — `None`. Linux: рабочий каталог — `0700`, не
/// ссылка, свой.
pub(super) fn lock(env: &Env) -> std::io::Result<Option<std::fs::File>> {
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
pub(super) fn not_started(env: &Env, args: &ApplyArgs, log: &Log, why: String) -> Outcome {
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
        let Some(req) = req else {
            return Ok(None);
        };
        // сверка и итог — под замком `status.json` (итог — с повтором `rename` на занятость)
        job::update_status(&env.update_dir, |disk| match disk {
            Some(mut s) if s.state == JobState::Requested && s.to == req.version => {
                s.state = JobState::Failed;
                s.updated_at = fmt_ts(now());
                s.error = Some(format!("обновление не начато: {why}"));
                (Some(s.clone()), Some(s))
            }
            _ => (None, None),
        })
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
pub(super) struct Begun {
    pub(super) job: JobFile,
    /// Целевая версия: разобрана, новее установленной; `Err` — причина `failed`.
    pub(super) target: Result<Version, String>,
    pub(super) installed: Version,
    /// Начало задачи по часам помощника (M8.10 §9.2.2): копии миграции `*.bak-v<N>` не раньше
    /// него — этой задачи; оно же — `pending.started_at`.
    pub(super) since: SystemTime,
    pub(super) started_at: String,
}

/// Шаг 1 (§5.3): задача. Запрос — прочитать и удалить, своя задача (`requested` этой версии) —
/// сразу `downloading`; консоль — своя задача, если не идёт другая.
pub(super) fn begin(env: &Env, args: &ApplyArgs, log: &Log) -> Result<Begun, Box<Outcome>> {
    let dir = &env.update_dir;
    // часы помощника, а не `status.json` (его пишет пользователь службы, M8.10 §9.2.2); доли
    // микросекунды отброшены — `since` не позже `started_at`
    let started_at = fmt_ts(now());
    let since = parse_ts(&started_at).map_or_else(|_| SystemTime::now(), SystemTime::from);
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
        // доводку `execute_in` уводит в `recover` до замка и задачи
        Source::Recover { .. } => {
            return Err(Box::new(Outcome::Refused(
                "доводка — не задача обновления".into(),
            )));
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
        started_at,
    })
}
