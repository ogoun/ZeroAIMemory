use super::*;

/// После выключения агентов (решение контроллера M9.1): включённых не осталось — автозапуск
/// снимается, надзиратель и `serve` останавливаются ([`stop_running`]); строки отчёта.
pub fn wind_down(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    if any_enabled(&paths) {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if let Err(e) = autostart::uninstall() {
        lines.push(format!("{WARN}{}", e.msg));
    }
    lines.extend(stop_running(home));
    lines
}

/// Строка отчёта: посредник остановлен (`serve` закрыл приём по `/_zam/drain`).
pub const STOPPED_DRAIN: &str =
    "Посредник памяти остановлен: идущие ответы агентам дообслуживаются";
/// Строка отчёта: остановлен только надзиратель (`serve` уже не работал).
pub const STOPPED: &str = "Посредник памяти остановлен";

/// Остановить надзирателя и `serve` по `run.json` (см. модуль; общая с `zam proxy stop` —
/// решение контроллера M9.1): строки отчёта; своего ничего не работает — пусто. Точно чужой
/// процесс ([`Owned::Foreign`]: свой вышел, pid достался другому) — только строка в журнал, как
/// у вышедшего; сверить нельзя ([`Owned::Unverified`]) — ещё и предупреждение человеку
/// (решение контроллера M9.1, рецензия задачи 10). Остановка без предупреждений — `run.json`
/// снимается ([`forget_run`]): иначе следующая остановка сверяла бы pid, доставшийся другому.
pub fn stop_running(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    let Some(run) = read_run(&paths) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    // предупреждений нет — `run.json` снимается; свой процесс остановлен этим вызовом
    let (mut clean, mut stopped) = (true, false);
    // надзиратель — первым: иначе после `drained` он поднял бы новый `serve`; завершается только
    // свой процесс (решение контроллера M9.1)
    if let Some(pid) = run.supervisor_pid.filter(|p| *p != std::process::id()) {
        match own(&run, Role::Supervisor) {
            Owned::Own => match procs::terminate(pid) {
                Ok(()) => {
                    log(&paths, &format!("надзиратель pid {pid} остановлен"));
                    stopped = true;
                }
                // уже вышел сам (служба systemd остановлена `disable --now`) — остановлен
                Err(_) if procs::probe(pid).is_none() => {
                    log(&paths, &format!("надзиратель pid {pid} уже остановлен"));
                }
                Err(e) => {
                    clean = false;
                    lines.push(format!(
                        "{WARN}надзиратель посредника (pid {pid}) не остановлен: {e}"
                    ));
                }
            },
            Owned::Gone => {}
            // свой вышел, pid у другого процесса — как вышедший, только журнал
            Owned::Foreign(why) => untouched(&paths, "надзиратель", pid, &why),
            // сверить нельзя — не трогается, но человек узнаёт (решение контроллера M9.1)
            Owned::Unverified(why) => {
                untouched(&paths, "надзиратель", pid, &why);
                clean = false;
                lines.push(format!(
                    "{WARN}надзиратель посредника (pid {pid}) не остановлен: {UNKNOWN_PROC}"
                ));
            }
        }
    }
    let pid = run.serve_pid;
    match own(&run, Role::Serve) {
        Owned::Own => match drain_serve(&paths, &run) {
            Ok(()) => {
                log(&paths, &format!("serve pid {pid}: остановка (drain)"));
                lines.push(STOPPED_DRAIN.to_string());
            }
            Err(e) => {
                clean = false;
                lines.push(format!(
                    "{WARN}посредник памяти не остановлен: {}",
                    e.reason()
                ));
            }
        },
        Owned::Gone => {
            if stopped {
                lines.push(STOPPED.to_string());
            }
        }
        // свой вышел, pid у другого процесса — как вышедший, только журнал
        Owned::Foreign(why) => {
            untouched(&paths, "serve", pid, &why);
            if stopped {
                lines.push(STOPPED.to_string());
            }
        }
        Owned::Unverified(why) => {
            untouched(&paths, "serve", pid, &why);
            clean = false;
            lines.push(format!(
                "{WARN}посредник памяти (pid {pid}) не остановлен: {UNKNOWN_PROC}"
            ));
        }
    }
    if clean {
        forget_run(&paths, &run);
    }
    lines
}

/// Почему `/_zam/drain` не прошёл ([`drain_serve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainError {
    /// Ключ управления не читается.
    Key,
    /// `serve` не принял запрос (статус не 202) или не ответил: причина.
    Request(String),
}

impl DrainError {
    /// Причина для человека, без секретов.
    pub fn reason(&self) -> String {
        match self {
            DrainError::Key => KEY_UNREADABLE.to_string(),
            DrainError::Request(why) => why.clone(),
        }
    }
}

/// `POST /_zam/drain` своему `serve` из `run.json` `run` (общий у `zam proxy stop` и `zam proxy
/// restart` — решение контроллера M9.1): 202 — `Ok`. Вызывающий сам проверяет, что `serve` свой.
pub fn drain_serve(paths: &ProxyPaths, run: &RunInfo) -> Result<(), DrainError> {
    let key = match control::read_key(paths) {
        Ok(Some(key)) => key,
        _ => return Err(DrainError::Key),
    };
    match control_request(run.port, &key, "POST", "/_zam/drain") {
        Ok((202, _)) => Ok(()),
        Ok((status, _)) => Err(DrainError::Request(format!("/_zam/drain ответил {status}"))),
        Err(e) => Err(DrainError::Request(e.to_string())),
    }
}

/// Снять `run.json` после остановки ([`stop_running`]): только если в нём всё ещё `run` — новый
/// `serve` (поднятый хуком сразу после остановки) свою запись не теряет. Сбой — строка в журнал.
///
/// Окно гонки (рецензия задачи 11, решение контроллера M9.1 — описать, не закрывать): между
/// сверкой и `remove_file` новый `serve`, поднятый хуком, может успеть записать свой `run.json`
/// — тогда снимется уже его запись. Окно — микросекунды, а новый `serve` появляется не раньше
/// старта нового надзирателя (сотни мс после остановки). Последствие не опасно: посредник
/// работает, но до следующей записи `run.json` (перезапуск `serve` надзирателем) `zam proxy
/// status` и `zam status` покажут «не запущен», а `zam proxy stop` его не найдёт; ключ чужому
/// процессу не уходит — без `run.json` команды по сети не ходят.
fn forget_run(paths: &ProxyPaths, run: &RunInfo) {
    if read_run(paths).as_ref() != Some(run) {
        return;
    }
    match std::fs::remove_file(paths.run_json()) {
        Ok(()) => log(paths, "run.json снят: посредник остановлен"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log(paths, &format!("run.json не снят: {e}")),
    }
}

/// После замены файла `zam update` (§9.5): работающий `serve` закрывает приём (`/_zam/drain`),
/// надзиратель запускает новый `serve` из нового файла. Сбои — только в журнал посредника.
pub fn after_update(home: &Path) {
    let paths = ProxyPaths::new(home);
    let Some(run) = live_run(&paths) else {
        return;
    };
    let res = match control::read_key(&paths) {
        Ok(Some(key)) => control_request_raw(run.port, &key, "POST", "/_zam/drain")
            .and_then(|reply| match reply.proof {
                ProofState::Valid => Ok(reply.status),
                // Только свой прежний serve после обновления мог не знать о подписи.
                ProofState::Missing if run.version != control::VERSION => Ok(reply.status),
                ProofState::Missing | ProofState::Invalid => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ответ без действительной подписи посредника",
                )),
            })
            .map_err(|e| e.to_string()),
        Ok(None) => Err("ключа нет".to_string()),
        Err(e) => Err(e.to_string()),
    };
    log(
        &paths,
        &match res {
            Ok(202) => format!("zam обновлён: serve pid {} закрывает приём", run.serve_pid),
            Ok(s) => format!("zam обновлён: /_zam/drain ответил {s}"),
            Err(e) => format!("zam обновлён: /_zam/drain не отправлен ({e})"),
        },
    );
}
