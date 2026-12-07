//! Ход своей задачи обновления (M8.9 §5.3; раскладка — M8.10 §11, M4): [`JobFile`] пишет
//! `status.json` только своей задачи, [`Beat`] обновляет `updated_at` на долгих шагах,
//! [`Progress`] — что уже сделано, для итога после паники или сигнала.

use std::path::PathBuf;
use std::sync::mpsc;

use zam_store::time::{fmt_ts, now};

use super::env::{Env, Log};
use crate::update::fsowner::{self, Owner};
use crate::update::job::{self, JobState, JobStatus, state_name};

/// `status.json` своей задачи: каждая запись — после проверки, что задача ещё своя, сверка и
/// запись — под одним замком `status.json` (`job::update_status`; раунд 1 рецензии T5: запись
/// сервера между ними невозможна); чтение и запись — с правами владельца каталога данных.
pub(super) struct JobFile {
    dir: PathBuf,
    pub(super) status: JobStatus,
    owner: Option<Owner>,
    log: Log,
    /// Задача перехвачена (другая задача или `failed` не помощником): почему.
    foreign: Option<String>,
    /// Файла ещё нет (консольная задача до первой записи).
    fresh: bool,
    /// Тестовый шов: зовётся между сверкой задачи на диске и записью хода.
    #[cfg(test)]
    between: Option<Between>,
}

/// Тестовый шов [`JobFile`]: вызов с каталогом задачи между сверкой и записью хода.
#[cfg(test)]
type Between = Box<dyn Fn(&std::path::Path) + Send>;

impl JobFile {
    /// Почему задача на диске `disk` — не своя (см. модуль `update::apply`); `None` — своя.
    /// Консольная задача до первой записи (`fresh`, M8.10 §11, D28) — итог прошлой задачи или
    /// пусто — можно писать; неитоговая чужая — сервер начал задачу после ранней проверки
    /// (`begin`), консольная задача её не перезаписывает.
    fn foreign_on_disk(&self, disk: Option<&JobStatus>) -> Option<String> {
        match disk {
            None if self.fresh => None,
            Some(d) if self.fresh && d.state.terminal() => None,
            None => Some("status.json пропал или испорчен".to_string()),
            Some(d) if d.job != self.status.job => Some(format!(
                "в status.json другая задача {} ({})",
                job::shown(&d.job),
                state_name(d.state)
            )),
            Some(d) if d.state.terminal() => Some(format!(
                "задачу завершил не помощник ({}): {}",
                state_name(d.state),
                job::shown(d.error.as_deref().unwrap_or_default())
            )),
            Some(_) => None,
        }
    }

    /// Сверка задачи на диске и запись хода `next` — под одним замком `status.json`
    /// (`job::update_status`; итог — с повтором `rename` на занятость). Задача не своя — `Err`,
    /// ничего не пишется, строка «перехвачена» в журнал; дальше — отказ без чтения. Сбой замка
    /// или записи — строка журнала, ход продолжается: это не признак перехвата.
    fn commit(&mut self, next: JobStatus) -> Result<(), String> {
        if let Some(f) = &self.foreign {
            return Err(f.clone());
        }
        let res = fsowner::run_as(self.owner, || {
            job::update_status(&self.dir, |disk| {
                match self.foreign_on_disk(disk.as_ref()) {
                    Some(why) => (None, Some(why)),
                    None => {
                        #[cfg(test)]
                        if let Some(h) = &self.between {
                            h(&self.dir);
                        }
                        (Some(next.clone()), None)
                    }
                }
            })
        });
        match res {
            Ok(Some(why)) => {
                self.log.line(&format!(
                    "задача {} перехвачена: {why}",
                    job::shown(&self.status.job)
                ));
                self.foreign = Some(why.clone());
                Err(why)
            }
            Ok(None) => {
                self.status = next;
                self.fresh = false;
                Ok(())
            }
            Err(e) => {
                self.log.line(&format!("status.json не записан: {e}"));
                self.status = next;
                Ok(())
            }
        }
    }

    /// Новый ход: шаг, пояснение, ошибка (`updated_at` — сейчас). Задача не своя — `Err`, ничего
    /// не пишется. Сбой записи — строка журнала, ход продолжается.
    pub(super) fn write(
        &mut self,
        state: JobState,
        message: Option<String>,
        error: Option<String>,
    ) -> Result<(), String> {
        let next = JobStatus {
            state,
            message,
            error,
            updated_at: fmt_ts(now()),
            ..self.status.clone()
        };
        self.commit(next)
    }

    /// Тот же шаг, новое `updated_at` (ход долгого шага).
    pub(super) fn touch(&mut self) {
        let next = JobStatus {
            updated_at: fmt_ts(now()),
            ..self.status.clone()
        };
        let _ = self.commit(next);
    }
}

/// `status.json` задачи `status` в каталоге `<data_dir>/update` помощника; `fresh` — файла ещё
/// нет (консольная задача до первой записи).
pub(super) fn job_file(env: &Env, status: JobStatus, log: &Log, fresh: bool) -> JobFile {
    JobFile {
        dir: env.update_dir.clone(),
        status,
        owner: env.owner,
        log: log.clone(),
        foreign: None,
        fresh,
        #[cfg(test)]
        between: None,
    }
}

/// `status.json`, который не пишется (доводка `--recover`, M8.10 §9.2.4): в файле другая задача
/// или задача уже итоговая — ход и итог доводки только в журнал.
pub(super) fn silent_job_file(env: &Env, status: JobStatus, log: &Log) -> JobFile {
    JobFile {
        foreign: Some("итог задачи доводкой не пишется".into()),
        ..job_file(env, status, log, false)
    }
}

/// Фоновый ход долгого шага: раз в [`BEAT_EVERY`](super::BEAT_EVERY) — `updated_at`;
/// останавливается при сбросе.
pub(super) struct Beat {
    pub(super) stop: Option<mpsc::Sender<()>>,
    pub(super) handle: Option<std::thread::JoinHandle<()>>,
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
pub(super) struct Progress {
    /// Служба останавливалась (или остановка начата).
    pub(super) stopped: bool,
    /// Каталог копии прежних файлов: замена могла начаться.
    pub(super) rollback_dir: Option<PathBuf>,
    /// Идёт откат (или возврат службы): сигнал его не прерывает.
    pub(super) recovering: bool,
    /// Итог записан.
    pub(super) finished: bool,
    /// Возврат прежних файлов не удался: запись о намерении остаётся (M8.10 §9.2.2).
    pub(super) mixed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(job: &str, state: JobState) -> JobStatus {
        JobStatus {
            job: job.into(),
            from: "0.0.33".into(),
            to: "0.0.34".into(),
            state,
            started_at: "2026-12-03T10:00:00.000000Z".into(),
            updated_at: "2026-12-03T10:00:00.000000Z".into(),
            message: None,
            error: None,
            backup: None,
        }
    }

    fn fresh_file(dir: &std::path::Path) -> JobFile {
        JobFile {
            dir: dir.to_path_buf(),
            status: status("console", JobState::Downloading),
            owner: None,
            log: Log::in_dir(dir.to_path_buf()),
            foreign: None,
            fresh: true,
            between: None,
        }
    }

    /// M8.10 §11, D28: первая запись консольной задачи (`fresh`) перечитывает `status.json`:
    /// между ранней проверкой и записью сервер мог начать свою задачу — тогда консольная задача
    /// перехвачена и ничего не пишет; итоговый или отсутствующий `status.json` — запись идёт.
    #[test]
    fn fresh_write_rereads_status() {
        let d = crate::test_util::dir_in_target("update-jobfile-fresh");
        // сервер начал задачу в окне: `requested` чужой задачи
        let server = status("srv", JobState::Requested);
        job::write_status(&d, &server).unwrap();
        let mut f = fresh_file(&d);
        let e = f
            .write(JobState::Downloading, Some("проверка".into()), None)
            .unwrap_err();
        assert_eq!(e, "в status.json другая задача srv (requested)");
        assert_eq!(job::read_status(&d), Some(server));
        // и следующие записи — отказ, без нового чтения
        assert!(f.write(JobState::Failed, None, None).is_err());

        // итог прошлой задачи — запись идёт, дальше — обычная сверка своей задачи
        job::write_status(&d, &status("old", JobState::Failed)).unwrap();
        let mut f = fresh_file(&d);
        f.write(JobState::Downloading, None, None).unwrap();
        assert_eq!(job::read_status(&d).unwrap().job, "console");
        assert!(!f.fresh);
        // файла нет — тоже
        std::fs::remove_file(d.join(job::STATUS_FILE)).unwrap();
        let mut f = fresh_file(&d);
        f.write(JobState::Downloading, None, None).unwrap();
        assert_eq!(job::read_status(&d).unwrap().job, "console");
    }

    /// Замок `status.json` занят другим дескриптором (запись идёт).
    fn status_lock_held(dir: &std::path::Path) -> bool {
        std::fs::File::open(dir.join(job::STATUS_LOCK_FILE))
            .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
    }

    /// Раунд 1 рецензии T5 (гонка `touch`, i:01M942BCX9E0ERXFYBC79HFQ5R): запись другого процесса
    /// (сервер снял задачу и начал свою) между сверкой и записью хода не затирается — она ждёт
    /// замка `status.json` и ложится после хода; следующая запись замечает чужую задачу. Шов
    /// `between` пишет чужую задачу в другом потоке: замок занят — поток ждёт его, не занят —
    /// запись сразу.
    #[test]
    fn touch_never_overwrites_concurrent_write() {
        let d = crate::test_util::dir_in_target("update-jobfile-window");
        let own = status("job-1", JobState::Stopping);
        job::write_status(&d, &own).unwrap();
        let mut f = JobFile {
            status: own.clone(),
            fresh: false,
            ..fresh_file(&d)
        };
        let other = status("job-2", JobState::Requested);
        let writer: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>> =
            std::sync::Arc::default();
        {
            let (other, writer) = (other.clone(), std::sync::Arc::clone(&writer));
            f.between = Some(Box::new(move |dir: &std::path::Path| {
                let held = status_lock_held(dir);
                let (d, o) = (dir.to_path_buf(), other.clone());
                let h = std::thread::spawn(move || job::write_status(&d, &o).unwrap());
                if held {
                    *writer.lock().unwrap() = Some(h);
                } else {
                    h.join().unwrap();
                }
            }));
        }
        f.touch();
        f.between = None;
        if let Some(h) = writer.lock().unwrap().take() {
            h.join().unwrap();
        }
        assert_eq!(
            job::read_status(&d),
            Some(other.clone()),
            "запись сервера не затёрта"
        );
        let e = f.write(JobState::Installing, None, None).unwrap_err();
        assert_eq!(e, "в status.json другая задача job-2 (requested)");
        assert_eq!(job::read_status(&d), Some(other));
    }
}
