//! Сторож прерванного обновления службы Windows (M8.10 §9.2.6, **[решение исполнителя M8.10]**).
//! Помощник Windows — отсоединённый процесс: погибни он без перезагрузки, аналога `OnFailure=`
//! systemd (юнит `-rescue`) нет. Сервер службы (LocalSystem), пока задача обновления не итоговая,
//! раз в [`WATCH_EVERY`] проверяет: есть доверенная запись о намерении `pending.json` и замок
//! помощника `apply.lock` свободен ([`Watch::due`]) — тогда запускает доводку `update apply
//! --recover --restart` тем же способом, что и помощника (`job::spawn_recover`). Окно потери
//! данных при неподтверждённой новой версии — минута, как на Linux. Замок берётся на мгновение
//! только при неитоговой задаче и записи (иначе помощник, стартующий в эту миллисекунду, отказал
//! бы «замок занят»); доводка, не изменившая запись (например, отказ доверия), повторяется с
//! паузой, растущей вдвое до часа — каждый запуск копирует exe (раунд 1 рецензии T5, Minor 3).

use std::time::Duration;

use super::job::JobStatus;

/// Период проверки сторожа.
pub const WATCH_EVERY: Duration = Duration::from_secs(60);

/// Запись о намерении, по которой запускается доводка: задача, шаг и время шага.
pub type RecordKey = (String, &'static str, String);

/// Предел паузы между запусками доводки по той же записи, проверок (час при [`WATCH_EVERY`]).
const MAX_PAUSE: u32 = 60;

/// Состояние сторожа между проверками.
#[derive(Debug, Default)]
pub struct Watch {
    /// Запись последнего запуска доводки, число запусков по ней и проверок после последнего.
    last: Option<(RecordKey, u32, u32)>,
}

impl Watch {
    /// Пора ли запускать доводку на этой проверке: задача обновления не итоговая (`status.json`
    /// есть) и есть доверенная запись (`pending`) — только тогда спрашивается замок помощника
    /// (`lock_free`: берётся на мгновение); та же запись после n запусков — не раньше, чем через
    /// 2ⁿ проверок (не больше [`MAX_PAUSE`]); занятый замок — не запуск (следующая проверка
    /// спросит снова). Задача итоговая или записи нет — счёт сначала.
    pub fn due(
        &mut self,
        status: Option<&JobStatus>,
        pending: Option<RecordKey>,
        lock_free: impl FnOnce() -> bool,
    ) -> bool {
        let Some(key) = pending.filter(|_| status.is_some_and(|s| !s.state.terminal())) else {
            self.last = None;
            return false;
        };
        let launches = match &mut self.last {
            Some((k, n, since)) if *k == key => {
                *since += 1;
                if *since < pause(*n) {
                    return false;
                }
                *n
            }
            _ => 0,
        };
        if !lock_free() {
            return false;
        }
        self.last = Some((key, launches + 1, 0));
        true
    }
}

/// Пауза после `n` запусков по той же записи, проверок: 2ⁿ, не больше [`MAX_PAUSE`].
fn pause(n: u32) -> u32 {
    1u32.checked_shl(n).unwrap_or(u32::MAX).min(MAX_PAUSE)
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
        let mut watch = Some(Watch::default());
        loop {
            tokio::select! {
                () = tokio::time::sleep(WATCH_EVERY) => {}
                _ = signal.wait() => return,
            }
            let (d, w, mut state) = (dir.clone(), work.clone(), watch.take().unwrap_or_default());
            let (fire, state) = tokio::task::spawn_blocking(move || {
                use super::apply::pending::{Read, read_pending};
                let status = super::job::read_status(&d);
                let key = match read_pending(&w) {
                    Read::Trusted(p) => Some((p.job, p.phase.name(), p.phase_at)),
                    _ => None,
                };
                let fire = state.due(status.as_ref(), key, || super::apply::lock_free(&w));
                (fire, state)
            })
            .await
            .unwrap_or((false, Watch::default()));
            watch = Some(state);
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

    fn key(phase_at: &str) -> Option<RecordKey> {
        Some(("j".to_string(), "replacing", phase_at.to_string()))
    }

    /// Доводка — только при свободном замке, доверенной записи и неитоговой задаче.
    #[test]
    fn due_only_with_free_lock_and_pending() {
        let running = status(JobState::Starting);
        assert!(Watch::default().due(Some(&running), key("t"), || true));
        assert!(
            !Watch::default().due(Some(&running), key("t"), || false),
            "помощник работает"
        );
        assert!(
            !Watch::default().due(Some(&running), None, || true),
            "записи нет"
        );
        assert!(!Watch::default().due(None, key("t"), || true), "задачи нет");
        for st in [JobState::Done, JobState::Failed, JobState::RolledBack] {
            assert!(
                !Watch::default().due(Some(&status(st)), key("t"), || true),
                "{st:?}"
            );
        }
        for st in [
            JobState::Requested,
            JobState::Downloading,
            JobState::Stopping,
            JobState::Installing,
            JobState::RollingBack,
        ] {
            assert!(
                Watch::default().due(Some(&status(st)), key("t"), || true),
                "{st:?}"
            );
        }
    }

    /// Раунд 1 рецензии T5, Minor 3: замок помощника проверяется (берётся на мгновение) только
    /// при неитоговой задаче и доверенной записи; доводка по той же записи (не изменила её —
    /// например, отказ доверия) повторяется с паузой, растущей вдвое (2, 4, 8… проверок до часа):
    /// каждый запуск копирует exe; новая запись — сразу; занятый замок — не запуск.
    #[test]
    fn due_checks_lock_lazily_and_backs_off() {
        let running = status(JobState::Starting);
        let asked = std::cell::Cell::new(0);
        let free = || {
            asked.set(asked.get() + 1);
            true
        };
        let mut w = Watch::default();
        assert!(!w.due(Some(&running), None, free));
        assert!(!w.due(None, key("t1"), free));
        for st in [JobState::Done, JobState::Failed, JobState::RolledBack] {
            assert!(!w.due(Some(&status(st)), key("t1"), free), "{st:?}");
        }
        assert_eq!(asked.get(), 0, "замок не нужен — не берётся");
        // занятый замок — не запуск: следующая проверка пробует снова
        assert!(!w.due(Some(&running), key("t1"), || false));
        assert!(w.due(Some(&running), key("t1"), || true));
        // та же запись: пауза 2, затем 4 проверки
        let mut round = |n: usize| -> Vec<bool> {
            (0..n)
                .map(|_| w.due(Some(&running), key("t1"), || true))
                .collect()
        };
        assert_eq!(round(2), [false, true]);
        assert_eq!(round(4), [false, false, false, true]);
        // новая запись (доводка сменила шаг) — сразу
        assert!(w.due(Some(&running), key("t2"), || true));
        // задача стала итоговой — счёт сначала
        assert!(!w.due(Some(&status(JobState::Failed)), key("t2"), || true));
        assert!(w.due(Some(&running), key("t2"), || true));
    }
}
