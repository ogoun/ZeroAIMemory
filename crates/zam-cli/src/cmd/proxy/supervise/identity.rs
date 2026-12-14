use super::*;

/// Процесс из `run.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Надзиратель (`supervisor_pid`, `supervisor_created`).
    Supervisor,
    /// `serve` (`serve_pid`, `serve_created`).
    Serve,
}

/// Итог сверки процесса из `run.json` ([`own`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owned {
    /// Свой живой процесс.
    Own,
    /// Живого процесса с этим pid нет.
    Gone,
    /// pid точно у другого процесса — другое имя, другое время создания, запись другой загрузки:
    /// свой процесс вышел, как при [`Owned::Gone`]. Не трогать; причина — для журнала.
    Foreign(String),
    /// Сверить нельзя — тики запуска только у одной стороны, имя или время создания не
    /// читаются: процесс может быть своим. Не трогать; причина — для журнала, человеку —
    /// предупреждение (решение контроллера M9.1, рецензия задачи 10).
    Unverified(String),
}

/// Запись `run.json` о процессе для сверки ([`judge`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Recorded {
    /// Время создания процесса.
    pub(super) mark: StartMark,
    /// Метка среды и загрузки записи ([`procs::host_id`]) совпала с нынешней: тики — от той же
    /// загрузки; `None` — сравнить нельзя (метки нет в `run.json` или её не дала система).
    pub(super) same_boot: Option<bool>,
    /// Время записи `run.json` (`started_at`), секунды Unix.
    pub(super) started: Option<i64>,
}

/// Сверка процесса `p` (`None` — его нет) с записью `run.json` `rec` (модуль, решение контроллера
/// M9.1): имя — имя этого `zam` `me` с точностью до отложенной копии ([`old_copy_base`]); время
/// создания — записанное ([`StartMark::same`]: тики — точное равенство, только в той же загрузке;
/// без тиков — мс с допуском [`CREATED_SLACK_MS`]). Записи времени нет вовсе (прежний `run.json`),
/// а тиков у процесса нет — по времени записи `started` (доли секунды отброшены): надзиратель
/// создан не позже, `serve` — не раньше чем за [`READY_WAIT`] до неё. Другое имя, несовпавшее
/// время, запись другой загрузки — точно чужой ([`Owned::Foreign`]); тики только у одной
/// стороны, имя или время не прочитались — сверить нельзя ([`Owned::Unverified`]). Если неизвестна
/// метка загрузки, но обе стороны дали миллисекунды, используется их сравнение с допуском; без них —
/// тоже [`Owned::Unverified`] (решение контроллера M9.1, рецензия задачи 11).
pub(super) fn judge(p: Option<&ProcInfo>, me: &str, rec: &Recorded, role: Role) -> Owned {
    let Some(p) = p else {
        return Owned::Gone;
    };
    let Some(name) = p.name.as_deref() else {
        return Owned::Unverified("имя процесса не читается".to_string());
    };
    fn base(n: &str) -> &str {
        old_copy_base(n).unwrap_or(n)
    }
    if base(name) != base(me) {
        return Owned::Foreign(format!("это процесс {name}"));
    }
    let probed = StartMark::of(p);
    if rec.mark.ticks.is_some() && probed.ticks.is_some() {
        // тики сравнимы только в одной загрузке; метка неизвестна — не «другая загрузка»
        // **[решение контроллера M9.1]**
        match rec.same_boot {
            Some(true) => {}
            Some(false) => return Owned::Foreign("run.json другой загрузки системы".to_string()),
            None if rec.mark.ms.is_some() && probed.ms.is_some() => {
                // Урезанный Linux не даёт метку загрузки: миллисекунды — запасной путь, тики без
                // подтверждённой общей загрузки не сравниваются.
                let a = rec.mark.ms.unwrap();
                let b = probed.ms.unwrap();
                return if a.abs_diff(b) <= CREATED_SLACK_MS {
                    Owned::Own
                } else {
                    Owned::Foreign("время создания не совпадает с run.json".to_string())
                };
            }
            None => {
                return Owned::Unverified(
                    "метка загрузки системы неизвестна (run.json или система)".to_string(),
                );
            }
        }
    }
    let ok = if rec.mark == StartMark::default() && probed.ticks.is_none() {
        let Some(at) = probed.ms else {
            return Owned::Unverified("время создания процесса не читается".to_string());
        };
        let Some(s) = rec.started.and_then(|s| u64::try_from(s).ok()) else {
            return Owned::Unverified("в run.json нет времени создания и записи".to_string());
        };
        let at_ms = s.saturating_mul(1000);
        let latest = at_ms + 1000 + CREATED_SLACK_MS;
        let earliest = at_ms.saturating_sub(READY_WAIT.as_millis() as u64 + CREATED_SLACK_MS);
        match role {
            Role::Supervisor => at <= latest,
            Role::Serve => (earliest..=latest).contains(&at),
        }
    } else {
        match rec.mark.same(&probed, CREATED_SLACK_MS) {
            Some(same) => same,
            None if rec.mark.ticks.is_some() != probed.ticks.is_some() => {
                return Owned::Unverified(
                    "тики запуска есть только у одной стороны (run.json или процесс)".to_string(),
                );
            }
            None => return Owned::Unverified("время создания процесса не читается".to_string()),
        }
    };
    if ok {
        Owned::Own
    } else {
        Owned::Foreign("время создания не совпадает с run.json".to_string())
    }
}

/// Процесс `role` из `run.json` `run` — свой (модуль; [`judge`] с именем этого `zam` и нынешней
/// меткой загрузки).
pub fn own(run: &RunInfo, role: Role) -> Owned {
    let (pid, mark) = match role {
        Role::Supervisor => match run.supervisor_pid {
            Some(p) => (p, run.supervisor_mark()),
            None => return Owned::Gone,
        },
        Role::Serve => (run.serve_pid, run.serve_mark()),
    };
    let Some(me) = procs::own_exe().ok().as_deref().and_then(procs::exe_name) else {
        return Owned::Unverified("путь к этому zam неизвестен".to_string());
    };
    let rec = Recorded {
        mark,
        same_boot: run
            .host
            .as_ref()
            .zip(procs::host_id())
            .map(|(rec, now)| *rec == now),
        started: zam_core::time::unix_secs(&run.started_at),
    };
    judge(procs::probe(pid).as_ref(), &me, &rec, role)
}

/// Причина в предупреждении человеку о процессе из `run.json`, который не тронут.
pub(super) const UNKNOWN_PROC: &str = "процесс не опознан — см. ~/.zeroaimemory/logs/proxy.log";

/// Строка журнала о процессе из `run.json`, который не тронут ([`Owned::Foreign`],
/// [`Owned::Unverified`]).
pub(super) fn untouched(paths: &ProxyPaths, what: &str, pid: u32, why: &str) {
    log(
        paths,
        &format!("{what} pid {pid} из run.json не тронут: {why}"),
    );
}

/// `run.json`, у которого `serve` — свой живой процесс ([`own`]).
pub fn live_run(paths: &ProxyPaths) -> Option<RunInfo> {
    read_run(paths).filter(|r| own(r, Role::Serve) == Owned::Own)
}
