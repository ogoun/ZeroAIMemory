//! Юнит systemd (§13.3, §16.2): `zam-server service install` пишет
//! `/etc/systemd/system/<имя>.service` из шаблона `deploy/systemd/zam-server.service` с
//! таймаутом остановки по конфигу, `start|stop|status` — обёртки `systemctl`.
//!
//! M8.9 §5.1: тот же `service install` пишет юниты помощника обновления
//! ([`render_update_units`]: `<имя>-update.path` по файлу запроса `<data_dir>/update/request.json`
//! и oneshot `<имя>-update.service` — `zam-server update apply … --request` от root) и включает
//! путь-юнит; `service uninstall` удаляет и их. По наличию путь-юнита сервер решает, доступна ли
//! кнопка «Обновить» (`update::job::detect_mode`).
//!
//! Служба под systemd запускается обычным `serve` (`ExecStart`); остановка — `SIGTERM`
//! (`KillSignal=SIGTERM`), сервер понимает и SIGINT: оба ведут в общий сигнал остановки.
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ServiceError;

/// Шаблон юнита из комплекта (тот же файл, что `deploy/systemd/zam-server.service`).
pub const TEMPLATE: &str = include_str!("../../../../deploy/systemd/zam-server.service");

/// Параметры юнита.
#[derive(Debug, Clone)]
pub struct UnitParams {
    /// `zam-server` (абсолютный путь); его каталог — `WorkingDirectory`.
    pub exe: PathBuf,
    /// Конфиг (абсолютный путь) для `ExecStart … serve --config`.
    pub config: PathBuf,
    /// `User=`; `None` — пользователь шаблона `zam` (и `Group=zam`).
    pub user: Option<String>,
    /// `ReadWritePaths=`: каталог данных и, если вне его, каталог мастер-ключа Vault.
    pub rw_paths: Vec<PathBuf>,
    /// `TimeoutStopSec=` — [`super::stop_timeout`].
    pub timeout: Duration,
}

/// Путь юнита по имени службы.
pub fn unit_path(name: &str) -> PathBuf {
    PathBuf::from(format!("/etc/systemd/system/{name}.service"))
}

/// Строковое представление пути юнита: перевод строки в пути недопустим (ломает юнит).
fn path_str(p: &Path) -> Result<String, ServiceError> {
    let s = p.display().to_string();
    if s.contains(['\n', '\r']) {
        return Err(ServiceError::usage(format!(
            "перевод строки в пути недопустим: {s:?}"
        )));
    }
    Ok(s)
}

/// Значение без разбора на слова (`WorkingDirectory=`): только `%` → `%%` (спецификаторы
/// systemd); кавычки здесь были бы частью пути.
fn spec(s: &str) -> String {
    s.replace('%', "%%")
}

/// Слово списка (`ReadWritePaths=`): `%` → `%%`, в кавычках при пробелах, кавычках и `\`.
fn quote(s: &str) -> String {
    let s = spec(s);
    if s.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

/// Слово командной строки `ExecStart=`: как [`quote`] и `$` → `$$` (подстановка переменных).
fn exec_word(s: &str) -> String {
    quote(&s.replace('$', "$$"))
}

/// Слова `ExecStart=` юнита `unit` (обратное [`exec_word`]: кавычки, `\\`, `\"`, `$$`, `%%`);
/// строки нет — `None`.
fn exec_start_words(unit: &str) -> Option<Vec<String>> {
    let line = unit
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("ExecStart="))?;
    let mut words = Vec::new();
    let (mut w, mut quoted, mut any) = (String::new(), false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => w.extend(chars.next()),
            '"' => {
                quoted = !quoted;
                any = true;
                continue;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !w.is_empty() {
                    words.push(std::mem::take(&mut w));
                }
                any = false;
                continue;
            }
            c => w.push(c),
        }
        any = true;
    }
    if any || !w.is_empty() {
        words.push(w);
    }
    Some(
        words
            .into_iter()
            .map(|w| w.replace("$$", "$").replace("%%", "%"))
            .collect(),
    )
}

/// Первое слово `ExecStart=` юнита `unit`, если команда — `serve`; иначе `None`.
pub fn exec_start_serve(unit: &str) -> Option<String> {
    let words = exec_start_words(unit)?;
    (words.get(1).map(String::as_str) == Some("serve")).then(|| words[0].clone())
}

/// Слово после `--config` в `ExecStart=` юнита `unit`.
fn exec_start_config(unit: &str) -> Option<PathBuf> {
    let words = exec_start_words(unit)?;
    let at = words.iter().position(|w| w == "--config")?;
    words.get(at + 1).map(PathBuf::from)
}

/// Служба systemd, чей юнит `/etc/systemd/system/<имя>.service` запускает `exe serve`
/// (M8.10 §10.2: `doctor perm:*` — только у установленной службы), с `--config` юнита; нет —
/// `None`.
pub fn unit_for_exe(exe: &Path) -> Option<super::Installed> {
    let want = exe.display().to_string();
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir("/etc/systemd/system")
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            Some((name.strip_suffix(".service")?.to_string(), e.path()))
        })
        .collect();
    names.sort();
    names.into_iter().find_map(|(name, path)| {
        let text = std::fs::read_to_string(path).ok()?;
        (exec_start_serve(&text)? == want).then(|| super::Installed {
            name,
            config: exec_start_config(&text),
        })
    })
}

/// Путь в `/home`, `/root` или `/run/user` — скрыт `ProtectHome=true`.
fn under_home(x: &str) -> bool {
    ["/home", "/root", "/run/user"]
        .iter()
        .any(|h| x == *h || x.starts_with(&format!("{h}/")))
}

/// Юнит из шаблона: подставляются `User`/`Group`, `WorkingDirectory`, `ExecStart`,
/// `TimeoutStopSec`, `ReadWritePaths`. Если exe, конфиг, рабочий каталог или каталог данных
/// лежат в `/home`, `/root` или `/run/user` — `ProtectHome=read-only`: при `true` они скрыты
/// от службы (exe не запустится), а `read-only` оставляет их читаемыми, запись — только в
/// `ReadWritePaths` **[решение исполнителя, fix round 1, M-1]**.
pub fn render_unit(p: &UnitParams) -> Result<String, ServiceError> {
    if let Some(u) = &p.user {
        let ok = !u.is_empty()
            && !u.starts_with('-')
            && u.len() <= 64
            && u.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
        if !ok {
            return Err(ServiceError::usage(format!(
                "недопустимое имя пользователя «{u}»"
            )));
        }
    }
    let exe = path_str(&p.exe)?;
    let workdir = path_str(p.exe.parent().unwrap_or(Path::new("/")))?;
    let config = path_str(&p.config)?;
    let rw: Vec<String> = p
        .rw_paths
        .iter()
        .map(|x| path_str(x))
        .collect::<Result<_, _>>()?;
    let home = [&exe, &workdir, &config]
        .into_iter()
        .chain(rw.iter())
        .any(|x| under_home(x));
    let mut out = String::from(
        "# Создан `zam-server service install` из шаблона deploy/systemd/zam-server.service;\n\
         # после смены qdrant.shutdown_flush_wait_ms выполните install повторно.\n",
    );
    // шапка шаблона (как им пользоваться) в готовый юнит не попадает
    for line in TEMPLATE.lines().skip_while(|l| l.starts_with('#')) {
        let key = line.split('=').next().unwrap_or("");
        let replaced = match key {
            "User" => Some(format!(
                "User={}",
                p.user.as_deref().unwrap_or(super::DEFAULT_USER)
            )),
            // свой пользователь — его основная группа (Group= не задаётся)
            "Group" if p.user.as_deref().is_some_and(|u| u != super::DEFAULT_USER) => {
                continue;
            }
            "WorkingDirectory" => Some(format!("WorkingDirectory={}", spec(&workdir))),
            "ExecStart" => Some(format!(
                "ExecStart={} serve --config {}",
                exec_word(&exe),
                exec_word(&config)
            )),
            "TimeoutStopSec" => Some(format!("TimeoutStopSec={}", p.timeout.as_secs())),
            "ReadWritePaths" => Some(format!(
                "ReadWritePaths={}",
                rw.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" ")
            )),
            "ProtectHome" if home => Some("ProtectHome=read-only".to_string()),
            _ => None,
        };
        out.push_str(replaced.as_deref().unwrap_or(line));
        out.push('\n');
    }
    Ok(out)
}

/// Шаблон путь-юнита помощника обновления (`deploy/systemd/zam-server-update.path`, M8.9 §5.1).
pub const UPDATE_PATH_TEMPLATE: &str =
    include_str!("../../../../deploy/systemd/zam-server-update.path");
/// Шаблон помощника обновления (`deploy/systemd/zam-server-update.service`, M8.9 §5.1).
pub const UPDATE_SERVICE_TEMPLATE: &str =
    include_str!("../../../../deploy/systemd/zam-server-update.service");

/// Пути юнитов помощника обновления службы `name`: `(<имя>-update.path, <имя>-update.service)`.
/// Путь-юнит — тот, по которому сервер видит, что помощник установлен
/// (`update::job::helper_path_unit`).
pub fn update_unit_paths(name: &str) -> (PathBuf, PathBuf) {
    (
        PathBuf::from(format!("/etc/systemd/system/{name}-update.path")),
        PathBuf::from(format!("/etc/systemd/system/{name}-update.service")),
    )
}

/// Запас срока остановки помощника сверх ожидания `/health` и отката баз — на возврат файлов по
/// описи, запуск службы и запись итога.
pub const UPDATE_STOP_SPARE: Duration = Duration::from_secs(5 * 60);

/// Срок остановки помощника обновления (`TimeoutStopSec` юнита `<имя>-update.service`, M8.9 T11,
/// раунд правок 1): `start_timeout_s` + предел отката баз (`ROLLBACK_DBS_LIMIT`, 60 мин) +
/// [`UPDATE_STOP_SPARE`] (5 мин); по умолчанию (`start_timeout_s` 900) — 80 мин. Остановленный
/// посреди замены помощник откатывает файлы и базы (дочерний `zam-server rollback` — до 60 мин) и
/// ждёт `/health` прежней версии до `[update] start_timeout_s` — итог должен успеть записаться до
/// SIGKILL: срок поднят под худший случай отката, а не урезан.
pub fn update_stop_timeout(start_timeout_s: u64) -> Duration {
    Duration::from_secs(start_timeout_s)
        .saturating_add(crate::update::apply::ROLLBACK_DBS_LIMIT)
        .saturating_add(UPDATE_STOP_SPARE)
}

/// Юниты помощника обновления (M8.9 §5.1, **[решение исполнителя M8.9]**) из шаблонов комплекта:
/// путь-юнит `<имя>-update.path` (`PathExists=<data_dir>/update/request.json`,
/// `Unit=<имя>-update.service`) и oneshot `<имя>-update.service` (`ExecStart=<exe> update apply
/// --config <конфиг> --service <имя> --request`, `TimeoutStartSec=3h`, `TimeoutStopSec` —
/// [`update_stop_timeout`] по `start_timeout_s`, `KillMode=mixed` — сигнал остановки посреди
/// замены даёт помощнику время на откат). `WorkingDirectory` — каталог exe, как у службы:
/// относительный `data_dir` конфигурации помощник разрешает так же. Экранирование — как у
/// [`render_unit`]; перевод строки в пути, недопустимое имя — отказ.
pub fn render_update_units(
    name: &str,
    exe: &Path,
    config: &Path,
    data_dir: &Path,
    start_timeout_s: u64,
) -> Result<(String, String), ServiceError> {
    super::validate_name(name)?;
    let exe_s = path_str(exe)?;
    let workdir = path_str(exe.parent().unwrap_or(Path::new("/")))?;
    let config = path_str(config)?;
    let data = path_str(data_dir)?;
    let request = format!(
        "{}/update/{}",
        data.trim_end_matches('/'),
        crate::update::job::REQUEST_FILE
    );
    let render = |template: &str, file: &str, sub: &dyn Fn(&str) -> Option<String>| {
        let mut out =
            format!("# Создан `zam-server service install` из шаблона deploy/systemd/{file}.\n");
        for line in template.lines().skip_while(|l| l.starts_with('#')) {
            let key = line.split('=').next().unwrap_or("");
            out.push_str(sub(key).as_deref().unwrap_or(line));
            out.push('\n');
        }
        out
    };
    let path = render(
        UPDATE_PATH_TEMPLATE,
        "zam-server-update.path",
        &|key| match key {
            "PathExists" => Some(format!("PathExists={}", spec(&request))),
            "Unit" => Some(format!("Unit={name}-update.service")),
            _ => None,
        },
    );
    let service = render(
        UPDATE_SERVICE_TEMPLATE,
        "zam-server-update.service",
        &|key| match key {
            "WorkingDirectory" => Some(format!("WorkingDirectory={}", spec(&workdir))),
            "ExecStart" => Some(format!(
                "ExecStart={} update apply --config {} --service {name} --request",
                exec_word(&exe_s),
                exec_word(&config)
            )),
            "TimeoutStopSec" => Some(format!(
                "TimeoutStopSec={}",
                update_stop_timeout(start_timeout_s).as_secs()
            )),
            _ => None,
        },
    );
    Ok((path, service))
}

/// Служба упала (§5.3 п. 6: сразу откат) по выводу `systemctl show -p ActiveState -p SubState`:
/// `failed`, перезапуск после сбоя (`auto-restart`, `Restart=on-failure`) или вышла
/// (`inactive`). Пустой вывод — не известно, не «упала».
pub fn unit_failed(show: &str) -> bool {
    let get = |key: &str| {
        show.lines()
            .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
            .map(str::trim)
    };
    matches!(get("ActiveState"), Some("failed" | "inactive"))
        || get("SubState") == Some("auto-restart")
}

/// Пользователь службы из `systemctl show -p User --value`: пусто или не имя — `None`
/// (повторный `service install` возьмёт пользователя по умолчанию).
pub fn unit_user(show: &str) -> Option<String> {
    let u = show.trim();
    let ok = !u.is_empty()
        && !u.starts_with('-')
        && u.len() <= 64
        && u.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    ok.then(|| u.to_string())
}

/// Значение `TimeoutStopUSec` (`systemctl show`): `1min 34s`, `90s`, `500ms`, `infinity`.
pub fn parse_timespan(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s == "infinity" {
        return Some(Duration::MAX);
    }
    let mut total = Duration::ZERO;
    let mut any = false;
    for tok in s.split_whitespace() {
        let split = tok.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (num, unit) = tok.split_at(split);
        let n: f64 = num.parse().ok()?;
        let mult = match unit {
            "us" | "usec" | "µs" => 1e-6,
            "ms" | "msec" => 1e-3,
            "s" | "sec" => 1.0,
            "m" | "min" => 60.0,
            "h" | "hr" => 3600.0,
            "d" => 86_400.0,
            "w" => 604_800.0,
            _ => return None,
        };
        total += Duration::from_secs_f64(n * mult);
        any = true;
    }
    any.then_some(total)
}

/// Код выхода `systemctl` → результат команды `service` **[решение исполнителя, fix round 1,
/// M-4]**. `systemctl` следует LSB: у `status` 3 — «служба не работает» (не ошибка: состояние
/// уже напечатано), 4 — нет такого юнита; у остальных действий 4 — недостаточно прав
/// (код 3 «нет прав»), 5 — юнит не установлен. Прочее — код 1 с кодом `systemctl` в тексте.
pub fn map_systemctl(args: &[&str], code: Option<i32>) -> Result<(), ServiceError> {
    let cmd = args.join(" ");
    let status = args.first() == Some(&"status");
    match code {
        Some(0) => Ok(()),
        Some(3) if status => Ok(()),
        Some(4) if status => Err(ServiceError::failed(format!(
            "служба не установлена (systemctl {cmd}: код 4)"
        ))),
        Some(4) => Err(ServiceError::denied(format!(
            "systemctl {cmd}: недостаточно прав — запустите через sudo"
        ))),
        Some(5) => Err(ServiceError::failed(format!(
            "служба не установлена (systemctl {cmd}: код 5)"
        ))),
        Some(c) => Err(ServiceError::failed(format!(
            "systemctl {cmd} завершился с кодом {c}"
        ))),
        None => Err(ServiceError::failed(format!(
            "systemctl {cmd} прерван сигналом"
        ))),
    }
}

/// Имя юнита своего процесса из `/proc/self/cgroup` (`0::/system.slice/<имя>.service`). Путь под
/// менеджером пользователя (`…/user@<uid>.service/…`) — не служба системы: ни сам менеджер, ни
/// юнит `systemctl --user` под ним (M8.10 §11, D18 г) — `None`.
pub fn unit_from_cgroup(cgroup: &str) -> Option<String> {
    cgroup.lines().find_map(|l| {
        let path = l.rsplit(':').next()?;
        if path
            .split('/')
            .any(|c| c.starts_with("user@") && c.ends_with(".service"))
        {
            return None;
        }
        let last = path.rsplit('/').next()?;
        last.ends_with(".service").then(|| last.to_string())
    })
}

/// `TimeoutStopUSec` собственного юнита; `None` — не юнит `.service`.
#[cfg(unix)]
pub(super) fn probe_own_timeout() -> Option<Result<Duration, String>> {
    let cg = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let unit = unit_from_cgroup(&cg)?;
    Some(probe_unit_timeout(&unit))
}

#[cfg(not(unix))]
pub(super) fn probe_own_timeout() -> Option<Result<Duration, String>> {
    None
}

/// `TimeoutStopUSec` юнита `unit` по `systemctl show` (с учётом drop-in).
#[cfg(unix)]
pub(super) fn probe_unit_timeout(unit: &str) -> Result<Duration, String> {
    let out = std::process::Command::new("systemctl")
        .args(["show", "-p", "TimeoutStopUSec", "--value", unit])
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    let v = String::from_utf8_lossy(&out.stdout);
    parse_timespan(&v).ok_or_else(|| format!("TimeoutStopUSec {unit}: «{}»", v.trim()))
}

#[cfg(not(unix))]
pub(super) fn probe_unit_timeout(unit: &str) -> Result<Duration, String> {
    Err(format!("{unit}: systemd — только Linux"))
}

#[cfg(unix)]
pub use ops::*;

/// Команды `service` на Linux.
#[cfg(unix)]
mod ops {
    use std::process::Command;

    use super::super::{ServiceError, validate_name};
    use super::*;

    /// Эффективный uid из `/proc/self/status`.
    fn euid() -> Option<u32> {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = s.lines().find(|l| l.starts_with("Uid:"))?;
        line.split_whitespace().nth(2)?.parse().ok()
    }

    fn require_root(what: &str) -> Result<(), ServiceError> {
        if euid() == Some(0) {
            Ok(())
        } else {
            Err(ServiceError::denied(format!(
                "{what} требует прав root: запустите через sudo"
            )))
        }
    }

    /// `systemctl <args>`; код выхода — по [`map_systemctl`]. У помощника обновления — в своей
    /// группе процессов ([`super::super::prepare_child`]).
    pub fn systemctl(args: &[&str]) -> Result<(), ServiceError> {
        let mut cmd = Command::new("systemctl");
        cmd.args(args);
        super::super::prepare_child(&mut cmd);
        let st = cmd
            .status()
            .map_err(|e| ServiceError::failed(format!("systemctl: {e}")))?;
        map_systemctl(args, st.code())
    }

    /// Пишет юнит `path` атомарно (временный файл рядом и `rename`).
    fn write_unit(path: &Path, text: &str) -> Result<(), ServiceError> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    ServiceError::denied(format!("{}: {e}; запустите через sudo", path.display()))
                } else {
                    ServiceError::failed(format!("{}: {e}", path.display()))
                }
            })
    }

    /// Записать юнит службы и юниты помощника обновления (`helper` — путь-юнит и oneshot,
    /// [`render_update_units`]), `daemon-reload`, `enable` службы, `enable --now` путь-юнита.
    /// Пользователь должен существовать.
    pub fn install(
        name: &str,
        unit: &str,
        helper: &(String, String),
        user: &str,
    ) -> Result<(), ServiceError> {
        validate_name(name)?;
        require_root("установка службы")?;
        let known = Command::new("id")
            .args(["-u", user])
            .output()
            .is_ok_and(|o| o.status.success());
        if !known {
            return Err(ServiceError::usage(format!(
                "пользователь «{user}» не найден: создайте его (useradd --system …) или укажите --user"
            )));
        }
        let path = unit_path(name);
        let (path_unit, helper_service) = update_unit_paths(name);
        // помощник — до юнита службы: путь-юнит не запустит oneshot, которого ещё нет
        write_unit(&helper_service, &helper.1)?;
        write_unit(&path_unit, &helper.0)?;
        write_unit(&path, unit)?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", &format!("{name}.service")])?;
        systemctl(&["enable", "--now", &format!("{name}-update.path")])?;
        println!("юнит записан: {}", path.display());
        println!(
            "помощник обновления: {} и {}",
            path_unit.display(),
            helper_service.display()
        );
        println!(
            "служба включена; запуск: sudo systemctl start {name} (или zam-server service start)"
        );
        Ok(())
    }

    /// `disable --now` службы и путь-юнита помощника, удалить юниты, `daemon-reload`.
    pub fn uninstall(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        require_root("удаление службы")?;
        let path = unit_path(name);
        if !path.is_file() {
            return Err(ServiceError::failed(format!(
                "служба не установлена: нет {}",
                path.display()
            )));
        }
        let (path_unit, helper_service) = update_unit_paths(name);
        if path_unit.is_file() {
            // помощник — первым: запрос обновления больше не запустит его
            systemctl(&["disable", "--now", &format!("{name}-update.path")])?;
        }
        // остановка ждёт штатного выхода сервера (до TimeoutStopSec)
        systemctl(&["disable", "--now", &format!("{name}.service")])?;
        for p in [&path, &path_unit, &helper_service] {
            match std::fs::remove_file(p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ServiceError::failed(format!("{}: {e}", p.display()))),
            }
        }
        systemctl(&["daemon-reload"])?;
        println!("служба удалена: {}", path.display());
        Ok(())
    }

    /// Пользователь службы `name` (`systemctl show -p User --value`); нет — `None`.
    pub fn service_user(name: &str) -> Option<String> {
        let mut cmd = Command::new("systemctl");
        cmd.args(["show", "-p", "User", "--value", &format!("{name}.service")]);
        super::super::prepare_child(&mut cmd);
        let out = cmd.output().ok()?;
        unit_user(&String::from_utf8_lossy(&out.stdout))
    }

    /// Служба `name` упала ([`unit_failed`]); `systemctl` не ответил — нет.
    pub fn service_failed(name: &str) -> bool {
        let mut cmd = Command::new("systemctl");
        cmd.args([
            "show",
            "-p",
            "ActiveState",
            "-p",
            "SubState",
            &format!("{name}.service"),
        ]);
        super::super::prepare_child(&mut cmd);
        cmd.output()
            .is_ok_and(|o| unit_failed(&String::from_utf8_lossy(&o.stdout)))
    }

    pub fn start(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["start", &format!("{name}.service")])
    }

    pub fn stop(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["stop", &format!("{name}.service")])
    }

    pub fn status(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["status", "--no-pager", &format!("{name}.service")])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(user: Option<&str>, rw: &str) -> UnitParams {
        UnitParams {
            exe: PathBuf::from("/opt/zeroaimemory/zam-server"),
            config: PathBuf::from("/etc/zeroaimemory/config.toml"),
            user: user.map(String::from),
            rw_paths: vec![PathBuf::from(rw)],
            timeout: Duration::from_secs(94),
        }
    }

    /// M8.10 §10.2: exe юнита службы читается из `ExecStart=… serve` обратно (кавычки, `$$`,
    /// `%%`); юнит помощника (`update apply`) — не служба.
    #[test]
    fn exec_start_serve_round_trip() {
        for exe in [
            "/opt/zeroaimemory/zam-server",
            "/opt/zam 1$/100%/zam-server",
        ] {
            let mut p = params(None, "/var/lib/zeroaimemory");
            p.exe = PathBuf::from(exe);
            p.config = PathBuf::from(format!("{exe} \"конфиг\".toml"));
            let unit = render_unit(&p).unwrap();
            assert_eq!(exec_start_serve(&unit).as_deref(), Some(exe), "{unit}");
            // рецензия T4, Minor 10: `doctor` берёт `--config` службы
            assert_eq!(exec_start_config(&unit), Some(p.config.clone()), "{unit}");
        }
        let helper = "[Service]\nExecStart=/opt/z/zam-server update apply --config /c\n";
        assert_eq!(exec_start_serve(helper), None);
        assert_eq!(exec_start_serve("[Unit]\n"), None);
    }

    /// Шаблон комплекта согласован с формулой R4 и остановкой по SIGTERM.
    #[test]
    fn template_matches_formula() {
        let def = crate::config::ServerConfig::default();
        let t = super::super::stop_timeout(def.qdrant.shutdown_flush_wait_ms).as_secs();
        assert!(
            TEMPLATE.lines().any(|l| l == format!("TimeoutStopSec={t}")),
            "{TEMPLATE}"
        );
        assert!(TEMPLATE.lines().any(|l| l == "KillSignal=SIGTERM"));
        assert!(TEMPLATE.lines().any(|l| l == "Restart=on-failure"));
    }

    #[test]
    fn render_substitutes_fields() {
        let u = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
        for want in [
            "User=zam",
            "Group=zam",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server serve --config /etc/zeroaimemory/config.toml",
            "TimeoutStopSec=94",
            "KillSignal=SIGTERM",
            "ReadWritePaths=/var/lib/zeroaimemory",
            "ProtectHome=true",
        ] {
            assert!(u.lines().any(|l| l == want), "{want}\n{u}");
        }
        // свой пользователь — без Group (основная группа), данные в /home — read-only
        let u = render_unit(&params(Some("alice"), "/home/alice/zam")).unwrap();
        assert!(u.lines().any(|l| l == "User=alice"), "{u}");
        assert!(!u.lines().any(|l| l.starts_with("Group=")), "{u}");
        assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
        assert!(render_unit(&params(Some("a b"), "/x")).is_err());
        assert!(render_unit(&params(Some("a\nExecStartPre=/bin/x"), "/x")).is_err());
    }

    #[test]
    fn render_quotes_paths() {
        let mut p = params(None, "/srv/zam data");
        p.config = PathBuf::from("/etc/zam 100%/config.toml");
        let u = render_unit(&p).unwrap();
        assert!(
            u.lines().any(|l| l
                == "ExecStart=/opt/zeroaimemory/zam-server serve --config \"/etc/zam 100%%/config.toml\""),
            "{u}"
        );
        assert!(
            u.lines().any(|l| l == "ReadWritePaths=\"/srv/zam data\""),
            "{u}"
        );
        p.config = PathBuf::from("/etc/x\n/config.toml");
        assert!(render_unit(&p).is_err());
    }

    /// I-4: `WorkingDirectory` без кавычек (`%` → `%%`), `ExecStart` — `$` → `$$`, пути с
    /// пробелом — в кавычках; exe в `/home` — `ProtectHome=read-only` (M-1).
    #[test]
    fn render_escapes_specifiers_and_dollar() {
        let mut p = params(None, "/var/lib/zam 50%");
        p.exe = PathBuf::from("/opt/zam $x 10%/zam-server");
        p.config = PathBuf::from("/etc/zam/$HOME.toml");
        let u = render_unit(&p).unwrap();
        assert!(
            u.lines().any(|l| l == "WorkingDirectory=/opt/zam $x 10%%"),
            "{u}"
        );
        assert!(
            u.lines().any(|l| l
                == "ExecStart=\"/opt/zam $$x 10%%/zam-server\" serve --config /etc/zam/$$HOME.toml"),
            "{u}"
        );
        assert!(
            u.lines()
                .any(|l| l == "ReadWritePaths=\"/var/lib/zam 50%%\""),
            "{u}"
        );
        assert!(u.lines().any(|l| l == "ProtectHome=true"), "{u}");
        // exe, конфиг или рабочий каталог в /home — read-only
        for (exe, cfg) in [
            ("/home/a/zam/zam-server", "/etc/zam.toml"),
            ("/opt/zam/zam-server", "/root/zam.toml"),
        ] {
            let mut p = params(None, "/var/lib/zeroaimemory");
            p.exe = PathBuf::from(exe);
            p.config = PathBuf::from(cfg);
            let u = render_unit(&p).unwrap();
            assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
        }
        // M-5: пользователь не может начинаться с «-»
        assert!(render_unit(&params(Some("-x"), "/x")).is_err());
    }

    /// M8.9 §5.1: юниты помощника обновления — имена от имени службы, запрос в каталоге данных,
    /// `update apply … --request`, oneshot на 3 ч, на откат при остановке — `start_timeout_s` +
    /// откат баз 60 мин + 5 мин (M8.9 T11, раунд правок 1; SIGTERM — только помощнику);
    /// экранирование — как у юнита службы.
    #[test]
    fn update_units_render() {
        let (path, service) = render_update_units(
            "zam-x",
            Path::new("/opt/zeroaimemory/zam-server"),
            Path::new("/etc/zeroaimemory/config.toml"),
            Path::new("/var/lib/zeroaimemory/"),
            900,
        )
        .unwrap();
        for want in [
            "PathExists=/var/lib/zeroaimemory/update/request.json",
            "Unit=zam-x-update.service",
            "WantedBy=paths.target",
        ] {
            assert!(path.lines().any(|l| l == want), "{want}\n{path}");
        }
        for want in [
            "Type=oneshot",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
             /etc/zeroaimemory/config.toml --service zam-x --request",
            "TimeoutStartSec=3h",
            // сигнал посреди замены: время на откат (ожидание /health прежней версии до
            // start_timeout_s, откат баз до 60 мин и 5 мин запаса), SIGTERM — только помощнику
            "TimeoutStopSec=4800",
            "KillMode=mixed",
        ] {
            assert!(service.lines().any(|l| l == want), "{want}\n{service}");
        }
        // шапка шаблона в готовый юнит не попадает
        assert!(
            path.starts_with("# Создан `zam-server service install`"),
            "{path}"
        );
        assert!(!service.contains("Шаблон помощника"), "{service}");
        assert_eq!(
            update_unit_paths("zam-x"),
            (
                PathBuf::from("/etc/systemd/system/zam-x-update.path"),
                PathBuf::from("/etc/systemd/system/zam-x-update.service")
            )
        );
        // имя путь-юнита — то, что проверяет режим запуска сервера (кнопка «Обновить»)
        assert_eq!(
            update_unit_paths("zam-x").0,
            crate::update::job::helper_path_unit("zam-x")
        );
        // пробелы, `%` и `$` — как в юните службы
        let (path, service) = render_update_units(
            "zam",
            Path::new("/opt/zam $x/zam-server"),
            Path::new("/etc/zam 100%/config.toml"),
            Path::new("/srv/zam 50%"),
            900,
        )
        .unwrap();
        assert!(
            path.lines()
                .any(|l| l == "PathExists=/srv/zam 50%%/update/request.json"),
            "{path}"
        );
        assert!(
            service.lines().any(|l| l
                == "ExecStart=\"/opt/zam $$x/zam-server\" update apply --config \
                    \"/etc/zam 100%%/config.toml\" --service zam --request"),
            "{service}"
        );
        assert!(
            service.lines().any(|l| l == "WorkingDirectory=/opt/zam $x"),
            "{service}"
        );
        // перевод строки в пути и недопустимое имя службы — отказ
        assert!(
            render_update_units(
                "zam",
                Path::new("/opt/x/zam-server"),
                Path::new("/etc/x.toml"),
                Path::new("/var/lib/x\nExecStartPre=/bin/sh"),
                900
            )
            .is_err()
        );
        assert!(
            render_update_units(
                "zam x",
                Path::new("/opt/x/zam-server"),
                Path::new("/etc/x.toml"),
                Path::new("/var/lib/x"),
                900
            )
            .is_err()
        );
        // срок остановки — по `start_timeout_s`: долгий запуск — дольше ждать при откате
        let (_, long) = render_update_units(
            "zam",
            Path::new("/opt/x/zam-server"),
            Path::new("/etc/x.toml"),
            Path::new("/var/lib/x"),
            7200,
        )
        .unwrap();
        assert!(long.lines().any(|l| l == "TimeoutStopSec=11100"), "{long}");
        assert_eq!(update_stop_timeout(60), Duration::from_secs(3960));
        // умолчание `start_timeout_s` (15 мин) — 80 мин
        let def = crate::config::ServerConfig::default()
            .update
            .start_timeout_s;
        assert_eq!(def, 900);
        assert_eq!(update_stop_timeout(def), Duration::from_secs(80 * 60));
        assert_eq!(update_stop_timeout(901), Duration::from_secs(4801));
        // шаблоны комплекта — с тем же сроком и видом, что в спецификации (ручная установка без
        // `service install` — 80 мин при умолчании `start_timeout_s`)
        assert!(
            UPDATE_SERVICE_TEMPLATE
                .lines()
                .any(|l| l == "TimeoutStartSec=3h")
        );
        assert!(
            UPDATE_SERVICE_TEMPLATE
                .lines()
                .any(|l| l == "TimeoutStopSec=80min")
        );
        assert!(
            UPDATE_PATH_TEMPLATE
                .lines()
                .any(|l| l == "WantedBy=paths.target")
        );
    }

    /// Состояние службы для раннего отката (§5.3 п. 6): упала, перезапускается после сбоя или
    /// вышла — «упала»; работает или запускается — нет.
    #[test]
    fn unit_failed_from_show() {
        for (out, want) in [
            ("ActiveState=active\nSubState=running\n", false),
            ("ActiveState=activating\nSubState=start\n", false),
            ("ActiveState=failed\nSubState=failed\n", true),
            ("ActiveState=activating\nSubState=auto-restart\n", true),
            ("ActiveState=inactive\nSubState=dead\n", true),
            ("SubState=running\nActiveState=active", false),
            ("", false),
        ] {
            assert_eq!(unit_failed(out), want, "{out:?}");
        }
    }

    /// Пользователь службы для повторного `service install` помощником: `User=` из
    /// `systemctl show`; пусто — пользователь по умолчанию.
    #[test]
    fn unit_user_from_show() {
        assert_eq!(unit_user("zam\n").as_deref(), Some("zam"));
        assert_eq!(unit_user(" alice ").as_deref(), Some("alice"));
        assert_eq!(unit_user("\n"), None);
        assert_eq!(unit_user("a b"), None);
    }

    /// M-4: коды `systemctl` сопоставляются явно; `3` — не «нет прав».
    #[test]
    fn systemctl_codes_mapped() {
        use super::super::{EXIT_DENIED, EXIT_FAILED};
        assert!(map_systemctl(&["status", "zam"], Some(0)).is_ok());
        assert!(map_systemctl(&["status", "zam"], Some(3)).is_ok());
        let e = map_systemctl(&["status", "zam"], Some(4)).unwrap_err();
        assert_eq!(e.code, EXIT_FAILED);
        assert!(e.message.contains("не установлена"), "{}", e.message);
        assert_eq!(
            map_systemctl(&["start", "zam"], Some(4)).unwrap_err().code,
            EXIT_DENIED
        );
        assert_eq!(
            map_systemctl(&["start", "zam"], Some(3)).unwrap_err().code,
            EXIT_FAILED
        );
        assert_eq!(
            map_systemctl(&["stop", "zam"], Some(5)).unwrap_err().code,
            EXIT_FAILED
        );
        assert_eq!(
            map_systemctl(&["stop", "zam"], None).unwrap_err().code,
            EXIT_FAILED
        );
    }

    #[test]
    fn timespan_parsed() {
        assert_eq!(parse_timespan("1min 34s"), Some(Duration::from_secs(94)));
        assert_eq!(parse_timespan("90s\n"), Some(Duration::from_secs(90)));
        assert_eq!(parse_timespan("2min 20s"), Some(Duration::from_secs(140)));
        assert_eq!(parse_timespan("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_timespan("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_timespan("infinity"), Some(Duration::MAX));
        assert_eq!(parse_timespan(""), None);
        assert_eq!(parse_timespan("abc"), None);
    }

    #[test]
    fn unit_name_from_cgroup() {
        assert_eq!(
            unit_from_cgroup("0::/system.slice/zam-server.service\n").as_deref(),
            Some("zam-server.service")
        );
        assert_eq!(
            unit_from_cgroup(
                "12:pids:/system.slice/zam2.service\n1:name=systemd:/system.slice/zam2.service"
            )
            .as_deref(),
            Some("zam2.service")
        );
        assert_eq!(
            unit_from_cgroup("0::/user.slice/user-1000.slice/session-3.scope"),
            None
        );
    }

    /// M8.10 §11, D18 (г): процесс под менеджером пользователя (`user@N.service`) — не служба
    /// системы: ни сам менеджер, ни юниты пользователя под ним (`systemctl --user`) службой
    /// `zam-server` не считаются.
    #[test]
    fn unit_from_cgroup_skips_user_manager() {
        for cg in [
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/zam-server.service\n",
            "0::/user.slice/user-1000.slice/user@1000.service\n",
            "1:name=systemd:/user.slice/user-0.slice/user@0.service/zam.service",
        ] {
            assert_eq!(unit_from_cgroup(cg), None, "{cg}");
        }
        // служба системы с «user@» не в пути — по-прежнему служба
        assert_eq!(
            unit_from_cgroup("0::/system.slice/zam-user.service").as_deref(),
            Some("zam-user.service")
        );
    }
}
