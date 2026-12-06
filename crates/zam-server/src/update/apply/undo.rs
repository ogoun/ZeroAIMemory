//! Откат и итог прерванной задачи помощника обновления (M8.9 §5.3 шаг 8; раскладка — M8.10 §11,
//! M4): возврат службы без замены файлов, откат после замены (базы — копиями миграции новым
//! бинарником, файлы — по описи, прежние юниты, запуск и `/health` прежней версии), итог после
//! паники или сигнала. Сам откат сигналом не прерывается.
//!
//! **Смешанные файлы** (§9.2.1; волна исправлений M8.10, рецензия A Important 1). Копии прежних
//! файлов сверяются до отката баз: повреждённая — не трогаются ни базы, ни файлы. Копия
//! повреждена или возврат файлов не удался — служба не запускается, запись о намерении остаётся
//! с шагом `units` ([`Helper::files_mixed`]): доводка при любом итоге задачи повторяет только
//! возврат файлов и юниты (без повторного отката баз) и, пока он не удался, отвечает кодом 1.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use zam_core::version::{TEST_VERSION_ENV, Version};

use super::flow::{Helper, Stop};
use super::pending::Phase;
use super::probe::output_within;
use super::signals::signal_reason;
use super::{Outcome, ROLLBACK_DBS_LIMIT};
#[cfg(unix)]
use crate::update::fsowner;
use crate::update::install::{self, RollbackManifest};
use crate::update::job::{self, JobState};

impl Helper<'_> {
    /// Сбой после начала остановки, до замены файлов: служба запускается снова, итог `failed`
    /// (`stopped` — остановка уже была); не запустилась — это дописывается к причине. Сигнал —
    /// итог, как после паники ([`Self::abandon`]).
    pub(super) fn stopped_out(&self, stop: Stop, stopped: bool) -> Outcome {
        match stop {
            Stop::Signal(n) => self.abandon(signal_reason(n)),
            Stop::Fail(e) => {
                let note = self.restart(stopped);
                self.fail(format!("{e}{note}"))
            }
            Stop::Foreign(e) => {
                self.restart(stopped);
                Outcome::Refused(format!("работа прекращена: {e}"))
            }
        }
    }

    /// Запуск службы снова после остановки без замены файлов (`stopped`; не служба — ничего).
    /// Итог — заметка к причине: пусто или «; служба после этого не запустилась: …».
    fn restart(&self, stopped: bool) -> String {
        if !stopped || self.args.no_service {
            return String::new();
        }
        self.progress().recovering = true;
        match self.ctl.start() {
            Ok(()) => {
                self.log.line("служба запущена снова (файлы не тронуты)");
                String::new()
            }
            Err(e) => {
                self.log.line(&format!("служба не запущена снова: {e}"));
                format!("; служба после этого не запустилась: {e}")
            }
        }
    }

    /// Задача перехвачена: работа прекращается; файлы уже заменены — откат без записи хода.
    pub(super) fn foreign(&self, why: String, manifest: Option<&RollbackManifest>) -> Outcome {
        self.log.line(&format!("работа прекращена: {why}"));
        if let Some(m) = manifest {
            self.phase_rolling_back();
            let (ok, notes) = self.undo(Some(m));
            self.log.line(&format!(
                "откат без записи хода: {}{}",
                if ok {
                    "прежняя версия отвечает"
                } else {
                    "прежняя версия не ответила"
                },
                join_notes(&notes)
            ));
        }
        self.progress().finished = true;
        Outcome::Refused(format!("работа прекращена: {why}"))
    }

    /// Шаг 8 (§5.3): откат после замены файлов. `rolled_back` — прежняя версия отвечает, иначе
    /// `failed`; причина — `reason` и заметки шагов отката.
    pub(super) fn rollback(
        &self,
        target: &Version,
        manifest: Option<&RollbackManifest>,
        reason: String,
    ) -> Outcome {
        self.log.line(&format!("rolling_back: {reason}"));
        let installed = self.installed.clone();
        // замок `status.json` отпускается до отката: фоновый ход шагов отката берёт его же
        let wrote = self.job().write(
            JobState::RollingBack,
            Some(format!("откат {target} → {installed}: {reason}")),
            None,
        );
        if let Err(why) = wrote {
            return self.foreign(why, manifest);
        }
        self.phase_rolling_back();
        let (ok, notes) = self.undo(manifest);
        let tail = join_notes(&notes);
        if ok {
            self.log.line(&format!(
                "rolled_back: прежняя версия {installed} отвечает{tail}"
            ));
            self.finish(JobState::RolledBack, None, Some(format!("{reason}{tail}")))
        } else {
            let e = format!("откат не удался{tail}; причина обновления: {reason}");
            self.log.line(&format!("failed: {e}"));
            self.finish(JobState::Failed, None, Some(e))
        }
    }

    /// Шаг `rolling_back` записи о намерении — до отката (M8.10 §9.2.2); сбой записи откат не
    /// останавливает — только строка журнала.
    fn phase_rolling_back(&self) {
        if let Err(e) = self.phase(Phase::RollingBack) {
            self.log.line(&e);
        }
    }

    /// Действия отката: остановка, сверка копий описи, базы (копии миграции этой задачи — новым
    /// бинарником), файлы по описи, прежние юниты, запуск и `/health` прежней версии. Итог —
    /// (прежняя версия отвечает или сервер не служба и файлы возвращены, заметки сбоев). Копия
    /// повреждена — ни базы, ни файлы не трогаются; она или возврат файлов не удались — служба не
    /// запускается, файлы смешаны ([`Self::files_mixed`]). Сигнал откат не прерывает.
    fn undo(&self, manifest: Option<&RollbackManifest>) -> (bool, Vec<String>) {
        self.progress().recovering = true;
        let mut notes = Vec::new();
        {
            let _b = self.beat();
            if let Err(e) = self.ctl.stop() {
                notes.push(format!("остановка: {e}"));
            }
        }
        // сверка копий — до отката баз: при повреждённой базы уже были бы на прежней схеме, а
        // файлы остались бы новыми
        if let Some(m) = manifest
            && let Err(e) = install::verify_copies(m)
        {
            self.files_mixed();
            notes.push(format!("{e}; базы не откачены"));
            notes.push(self.mixed_note());
            return (false, notes);
        }
        match self.rollback_dbs() {
            Ok(Some(line)) => self.log.line(&line),
            Ok(None) => {}
            Err(e) => notes.push(format!("базы не откачены: {e}")),
        }
        if let Some(m) = manifest {
            match install::restore(m, &self.env.install_dir) {
                Ok(()) => self.log.line("прежние файлы возвращены"),
                Err(e) => {
                    self.files_mixed();
                    notes.push(e.to_string());
                    notes.push(self.mixed_note());
                    return (false, notes);
                }
            }
        }
        if let Err(e) = self.ctl.refresh_units(&self.env.exe()) {
            notes.push(format!("прежние юниты: {e}"));
        }
        match self.start_prior() {
            None => (true, notes),
            Some(Ok(())) => (true, notes),
            Some(Err(e)) => {
                notes.push(e);
                (false, notes)
            }
        }
    }

    /// Файлы установки могут быть смешаны (возврат по описи не удался или не начат: копия
    /// повреждена, опись не разобрана, сбой посреди возврата): `Progress::mixed` — запись о
    /// намерении остаётся после итога, её шаг — `units`: доводка при любом итоге задачи
    /// повторит только возврат файлов и юниты, без повторного отката баз, и до удачного возврата
    /// отвечает кодом 1 (юнит `-recover` и служба Windows сервер не запускают). Сбой записи шага —
    /// строка журнала (запись остаётся с прежним шагом).
    pub(super) fn files_mixed(&self) {
        self.progress().mixed = true;
        if let Err(e) = self.phase(Phase::Units) {
            self.log.line(&e);
        }
    }

    /// Заметка к причине: служба не запускается, файлы установки смешаны.
    fn mixed_note(&self) -> String {
        format!(
            "служба не запущена: файлы установки могут быть смешаны — сервер не запускать, \
             восстановите комплект {} вручную или повторите доводку (update apply --recover)",
            self.installed
        )
    }

    /// С управлением службой — запуск и `/health` прежней версии (откат и доводка): `None` — не
    /// управляем, иначе итог (ошибка — текстом).
    pub(super) fn start_prior(&self) -> Option<Result<(), String>> {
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

    /// Откат баз, если в эту задачу появились копии миграции (`users/*.db.bak-v<N>`,
    /// `system.db.bak-v<M>` с `mtime` не раньше начала задачи): `zam-server rollback --config …
    /// --to v<N> [--system v<M>] --yes` **новым** бинарником каталога установки (до возврата
    /// файлов), рабочий каталог — каталог установки; Linux от root — с uid/gid владельца каталога
    /// данных. Копий нет — `None`. Копии баз пользователей разных схем — ошибка (откат вручную).
    pub(super) fn rollback_dbs(&self) -> Result<Option<String>, String> {
        let data = &self.env.data_dir;
        let (users, system) = self
            .env
            .fs(|| {
                let users = fresh_baks(&data.join("users"), ".db.bak-v", self.since);
                let system = fresh_baks(data, "system.db.bak-v", self.since)
                    .into_iter()
                    .max();
                Ok((users, system))
            })
            .map_err(|e| format!("копии миграции не просмотрены: {e}"))?;
        if users.is_empty() && system.is_none() {
            return Ok(None);
        }
        if users.len() > 1 {
            return Err(format!(
                "копии миграции баз пользователей разных схем {users:?}: откатите вручную \
                 (zam-server rollback)"
            ));
        }
        // копий баз пользователей нет — их схема не менялась: схема прежней версии (этот
        // помощник — прежний бинарник), базы на ней пропускаются откатом
        let n = users
            .first()
            .copied()
            .unwrap_or(zam_store::USER_MIGRATIONS.len() as u32);
        let mut cmd = Command::new(self.env.exe());
        cmd.args(["rollback", "--config"])
            .arg(&self.env.config)
            .arg("--to")
            .arg(format!("v{n}"));
        if let Some(m) = system {
            cmd.arg("--system").arg(format!("v{m}"));
        }
        cmd.arg("--yes")
            .current_dir(&self.env.install_dir)
            .env_remove(TEST_VERSION_ENV)
            .stdin(Stdio::null());
        // слой `ZAM_*` помощника, переданный вместо окружения процесса (тесты), — и дочернему
        // откату: иначе он читал бы конфигурацию с `ZAM_*` окружения теста
        if let Some(layer) = &self.env.layer {
            for (k, _) in std::env::vars_os() {
                if k.to_str().is_some_and(|k| k.starts_with("ZAM_")) {
                    cmd.env_remove(k);
                }
            }
            cmd.envs(layer.iter().map(|(k, v)| (k, v)));
        }
        crate::service::prepare_child(&mut cmd);
        // от root базы открывает только владелец каталога данных (не root — `Env::load`); без
        // него от root — отказ
        #[cfg(unix)]
        match self.env.owner {
            Some(o) if o.uid != 0 && o.gid != 0 => {
                use std::os::unix::process::CommandExt;
                cmd.uid(o.uid).gid(o.gid);
            }
            _ if fsowner::is_root() => {
                return Err(
                    "откат баз от root без владельца каталога данных не выполняется".into(),
                );
            }
            _ => {}
        }
        let what = format!(
            "откат баз: zam-server rollback --to v{n}{}",
            system
                .map(|m| format!(" --system v{m}"))
                .unwrap_or_default()
        );
        self.log.line(&what);
        let out = {
            let _b = self.beat();
            output_within(&mut cmd, ROLLBACK_DBS_LIMIT).map_err(|e| format!("{what}: {e}"))?
        };
        for l in String::from_utf8_lossy(&out.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&out.stderr).lines())
        {
            self.log.line(&format!("  {l}"));
        }
        match out.status {
            Some(st) if st.success() => Ok(Some(format!("{what}: выполнен"))),
            Some(st) => Err(format!("{what}: завершился с {st}")),
            None => Err(format!(
                "{what}: не завершился за {} мин и остановлен — проверьте базы и откатите \
                 вручную (zam-server rollback)",
                ROLLBACK_DBS_LIMIT.as_secs() / 60
            )),
        }
    }

    /// Итог прерванной задачи — после паники или сигнала остановки (`why` — причина): файлы
    /// могли быть заменены — `rolling_back`, возврат по описи и запуск прежней версии; служба
    /// останавливалась — запуск; `failed` с причиной и заметками отката. Сам откат сигналом не
    /// прерывается.
    pub(super) fn abandon(&self, why: String) -> Outcome {
        self.log.line(&why);
        let progress = {
            let mut p = self.progress();
            p.recovering = true;
            p.clone()
        };
        if progress.finished {
            return Outcome::Refused(why);
        }
        let mut notes = Vec::new();
        // возврат по описи начат: паника посреди него оставляет файлы смешанными
        let restoring = std::cell::Cell::new(false);
        let tidy = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let manifest = progress
                .rollback_dir
                .as_deref()
                .map(install::read_manifest)
                .unwrap_or(Ok(None));
            if let Err(bad) = &manifest {
                // опись не разобрана — файлы могут быть смешаны: служба не запускается, запись о
                // намерении остаётся (раунд 1 рецензии T5, Minor 1)
                self.files_mixed();
                notes.push(format!(
                    "опись отката {bad}: прежние файлы не возвращены, файлы установки могут быть \
                     смешаны — сервер не запускать"
                ));
            } else if let Ok(Some(m)) = manifest {
                // замок задачи — отдельно: чтение цели и запись хода под одним замком
                let to = job::shown(&self.job().status.to);
                let message = format!("откат {to} → {}: {why}", self.installed);
                let _ = self.job().write(JobState::RollingBack, Some(message), None);
                self.phase_rolling_back();
                restoring.set(true);
                let (ok, n) = self.undo(Some(&m));
                notes.extend(n);
                notes.push(if ok {
                    "прежние файлы возвращены, прежняя версия отвечает".into()
                } else {
                    "откат после сбоя не удался".into()
                });
            } else if progress.stopped
                && !self.args.no_service
                && let Err(e) = self.ctl.start()
            {
                notes.push(format!("служба не запущена снова: {e}"));
            }
        }));
        if tidy.is_err() {
            notes.push("сбой и при откате".into());
            if restoring.get() {
                self.files_mixed();
                notes.push(self.mixed_note());
            }
        }
        let e = format!("{why}{}", join_notes(&notes));
        self.log.line(&format!("failed: {e}"));
        self.finish(JobState::Failed, None, Some(e))
    }
}

/// Заметки шагов отката одной строкой (`; …`).
fn join_notes(notes: &[String]) -> String {
    if notes.is_empty() {
        String::new()
    } else {
        format!("; {}", notes.join("; "))
    }
}

/// Номера схем копий миграции `<…><marker><N>` каталога `dir` с `mtime` не раньше `since`.
fn fresh_baks(dir: &Path, marker: &str, since: SystemTime) -> Vec<u32> {
    let mut out: Vec<u32> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let num = n.rsplit_once(marker).map(|(_, v)| v.to_string())?;
            let v: u32 = num.parse().ok()?;
            let fresh = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|t| t >= since);
            (fresh && e.file_type().is_ok_and(|t| t.is_file())).then_some(v)
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Копии миграции этой задачи: только файлы с `mtime` не раньше начала, номера без повторов.
    #[test]
    fn fresh_baks_by_marker_and_time() {
        let d = crate::test_util::dir_in_target("update-apply-baks");
        let users = d.join("users");
        std::fs::create_dir_all(&users).unwrap();
        for f in ["a.db.bak-v7", "b.db.bak-v7", "c.db", "d.db.bak-vx"] {
            std::fs::write(users.join(f), b"x").unwrap();
        }
        std::fs::create_dir(users.join("e.db.bak-v9")).unwrap();
        let past = SystemTime::now() - Duration::from_secs(3600);
        assert_eq!(fresh_baks(&users, ".db.bak-v", past), vec![7]);
        let future = SystemTime::now() + Duration::from_secs(3600);
        assert!(fresh_baks(&users, ".db.bak-v", future).is_empty());
        assert!(fresh_baks(&d.join("нет"), ".db.bak-v", past).is_empty());
    }
}
