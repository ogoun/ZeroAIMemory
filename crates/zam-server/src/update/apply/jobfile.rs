//! Ход своей задачи обновления (M8.9 §5.3; раскладка — M8.10 §11, M4): [`JobFile`] пишет
//! `status.json` только своей задачи, [`Beat`] обновляет `updated_at` на долгих шагах,
//! [`Progress`] — что уже сделано, для итога после паники или сигнала.

use std::path::PathBuf;
use std::sync::mpsc;

use zam_store::time::{fmt_ts, now};

use super::env::{Env, Log};
use crate::update::fsowner::{self, Owner};
use crate::update::job::{self, JobState, JobStatus, state_name};

/// `status.json` своей задачи: каждая запись — после проверки, что задача ещё своя; чтение и
/// запись — с правами владельца каталога данных.
pub(super) struct JobFile {
    dir: PathBuf,
    pub(super) status: JobStatus,
    owner: Option<Owner>,
    log: Log,
    /// Задача перехвачена (другая задача или `failed` не помощником): почему.
    foreign: Option<String>,
    /// Файла ещё нет (консольная задача до первой записи).
    fresh: bool,
}

impl JobFile {
    /// Своя ли ещё задача на диске (см. модуль `update::apply`). Консольная задача до первой
    /// записи (`fresh`, M8.10 §11, D28) — `status.json` перечитывается тоже: итог прошлой задачи
    /// или пусто — можно писать; неитоговая чужая — сервер начал задачу после ранней проверки
    /// (`begin`), консольная задача её не перезаписывает.
    fn check(&mut self) -> Result<(), String> {
        if let Some(f) = &self.foreign {
            return Err(f.clone());
        }
        let on_disk = fsowner::run_as(self.owner, || Ok(job::read_status(&self.dir)));
        let why = match on_disk {
            Err(e) => Some(format!("status.json не прочитан: {e}")),
            Ok(None) if self.fresh => None,
            Ok(Some(d)) if self.fresh && d.state.terminal() => None,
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
    pub(super) fn write(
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
    pub(super) fn touch(&mut self) {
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
}
