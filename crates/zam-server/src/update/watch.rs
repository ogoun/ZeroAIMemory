//! Сторож прерванного обновления службы Windows (M8.10 §9.2.6, **[решение исполнителя M8.10]**).
//! Помощник Windows — отсоединённый процесс: погибни он без перезагрузки, аналога `OnFailure=`
//! systemd (юнит `-rescue`) нет. Сервер службы (LocalSystem), пока задача обновления не итоговая,
//! раз в [`WATCH_EVERY`] проверяет: замок помощника `apply.lock` свободен и есть доверенная запись
//! о намерении `pending.json` ([`due`]) — тогда запускает доводку `update apply --recover
//! --restart` тем же способом, что и помощника (`job::spawn_recover`). Окно потери данных при
//! неподтверждённой новой версии — минута, как на Linux.

use std::time::Duration;

use super::job::JobStatus;

/// Период проверки сторожа.
pub const WATCH_EVERY: Duration = Duration::from_secs(60);

/// Пора ли запускать доводку (чистая функция): задача обновления не итоговая (`status.json` есть),
/// замок помощника свободен (`lock_free`) и есть доверенная запись о намерении (`pending`).
pub fn due(status: Option<&JobStatus>, lock_free: bool, pending: bool) -> bool {
    lock_free && pending && status.is_some_and(|s| !s.state.terminal())
}

/// Запускает сторожа службы Windows `name` (`config` — конфигурация службы, `data_dir` — каталог
/// данных сервера) до сигнала остановки `signal`. Конфигурация не известна — сторожа нет (не с
/// чем запустить доводку).
#[cfg(windows)]
pub fn start(
    data_dir: &std::path::Path,
    config: Option<std::path::PathBuf>,
    name: String,
    signal: crate::ShutdownSignal,
) {
    let Some(config) = config else {
        return;
    };
    let Some(install) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
    else {
        return;
    };
    let dir = super::update_dir(data_dir);
    let work = super::apply::work_dir(&install, &dir);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = tokio::time::sleep(WATCH_EVERY) => {}
                _ = signal.wait() => return,
            }
            let (d, w) = (dir.clone(), work.clone());
            let fire = tokio::task::spawn_blocking(move || {
                let status = super::job::read_status(&d);
                let pending = matches!(
                    super::apply::pending::read_pending(&w),
                    super::apply::pending::Read::Trusted(_)
                );
                due(status.as_ref(), super::apply::lock_free(&w), pending)
            })
            .await
            .unwrap_or(false);
            if !fire {
                continue;
            }
            tracing::warn!(
                work = %work.display(),
                "обновление прервано (помощник не работает, запись о намерении на месте): \
                 запуск доводки update apply --recover --restart"
            );
            let (d, c, n) = (dir.clone(), config.clone(), name.clone());
            let spawned =
                tokio::task::spawn_blocking(move || super::job::spawn_recover(&d, &c, &n)).await;
            match spawned {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(error = %e, "доводка обновления не запущена"),
                Err(e) => tracing::warn!(error = %e, "доводка обновления не запущена"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::job::JobState;

    fn status(state: JobState) -> JobStatus {
        JobStatus {
            job: "j".into(),
            from: "0.0.34".into(),
            to: "0.0.35".into(),
            state,
            started_at: "t0".into(),
            updated_at: "t1".into(),
            message: None,
            error: None,
            backup: None,
        }
    }

    /// Доводка — только при свободном замке, доверенной записи и неитоговой задаче.
    #[test]
    fn due_only_with_free_lock_and_pending() {
        let running = status(JobState::Starting);
        assert!(due(Some(&running), true, true));
        assert!(!due(Some(&running), false, true), "помощник работает");
        assert!(!due(Some(&running), true, false), "записи нет");
        assert!(!due(None, true, true), "задачи нет");
        for st in [JobState::Done, JobState::Failed, JobState::RolledBack] {
            assert!(!due(Some(&status(st)), true, true), "{st:?}");
        }
        for st in [
            JobState::Requested,
            JobState::Downloading,
            JobState::Stopping,
            JobState::Installing,
            JobState::RollingBack,
        ] {
            assert!(due(Some(&status(st)), true, true), "{st:?}");
        }
    }
}
