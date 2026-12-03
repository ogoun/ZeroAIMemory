//! Задача обновления сервера (M8.9 §5.1–§5.3): файлы задачи в рабочем каталоге обновления
//! ([`super::update_dir`]), режим запуска и запуск помощника на Windows. Общее у сервера
//! (`POST /admin/update/apply`, аудит при старте) и помощника `zam-server update apply`.
//!
//! - **`request.json`** ([`Request`], [`REQUEST_FILE`]) — запрос обновления `{version,
//!   requested_at, by}`: пишет сервер ([`write_request`]), берёт помощник ([`take_request`]:
//!   прочитать и удалить — иначе путь-юнит systemd запускал бы помощника снова). Помощник берёт
//!   из него **только версию** (§5.2), поэтому лишние поля не ошибка (без `deny_unknown_fields`).
//! - **`status.json`** ([`JobStatus`], [`STATUS_FILE`]) — ход задачи `{job, from, to, state,
//!   started_at, updated_at, message, error}`: сервер пишет `backup` и `requested`, помощник —
//!   дальше; состояния — [`JobState`] (`snake_case`), итоговые — `done`, `rolled_back`, `failed`.
//!   Испорченный файл читается как «задачи нет».
//! - Запись файлов — атомарно: временный файл в том же каталоге, `sync_all`, `rename` поверх
//!   (читатель — опрос WebUI раз в 3 с, помощник — видит файл целиком или прежний).
//! - **Режим запуска** ([`detect_mode`], §5.1): служба Windows (SCM) — кнопка есть; служба
//!   systemd (`INVOCATION_ID` и юнит из `/proc/self/cgroup`, как проверка таймаута остановки) —
//!   кнопка есть, если установлен помощник (`/etc/systemd/system/<имя>-update.path`), иначе
//!   причина «выполните один раз: sudo zam-server service install»; консоль, NSSM и прочее —
//!   нет, причина с командой `zam-server update apply`.
//! - **Итог задачи в аудите** ([`audit_result`]): `server.update.result {from, to, state, error}`
//!   за итоговый `status.json`, ещё не записанный в аудит, — ровно один раз между перезапусками
//!   (метка `audited-<задача>` в рабочем каталоге); пишут старт сервера ([`boot`]), опрос
//!   `GET /admin/update` и сбой задачи на сервере. `backup` при старте — копия брошена прежним
//!   процессом, задача — `failed`.
//! - **Помощник на Windows** ([`spawn_helper`], §5.3 п. 3): копия своего exe в
//!   `<update_dir>\bin\zam-server.exe` и запуск `update apply … --request` отсоединённым
//!   процессом. На Linux помощника запускает systemd по файлу запроса.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;
use zam_store::SystemStore;

use crate::RunMode;

/// Файл запроса обновления в рабочем каталоге.
pub const REQUEST_FILE: &str = "request.json";
/// Файл хода задачи в рабочем каталоге.
pub const STATUS_FILE: &str = "status.json";
/// Префикс метки «итог задачи записан в аудит».
const AUDITED_PREFIX: &str = "audited-";

/// Состояние задачи обновления (§5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Сервер снимает копию каталога данных перед обновлением.
    Backup,
    /// Запрос записан, ждёт помощника.
    Requested,
    Downloading,
    Verifying,
    Stopping,
    Installing,
    Starting,
    Done,
    RollingBack,
    RolledBack,
    Failed,
}

impl JobState {
    /// Итог задачи: `done`, `rolled_back`, `failed`.
    pub fn terminal(self) -> bool {
        matches!(
            self,
            JobState::Done | JobState::RolledBack | JobState::Failed
        )
    }
}

/// `status.json`: ход задачи. Время — UTC с микросекундами, как в API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStatus {
    pub job: String,
    /// Версия до обновления.
    pub from: String,
    /// Целевая версия.
    pub to: String,
    pub state: JobState,
    pub started_at: String,
    pub updated_at: String,
    /// Пояснение шага (у `requested` — имя копии перед обновлением).
    pub message: Option<String>,
    /// Причина `failed` и `rolled_back`.
    pub error: Option<String>,
}

/// `request.json`: запрос обновления до `version` (§5.3 п. 3). Помощник берёт только версию.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub version: String,
    pub requested_at: String,
    /// Кто запросил: `webui`.
    pub by: String,
}

/// `status.json` каталога `dir`; нет файла или он испорчен — `None` (испорченный — WARN).
pub fn read_status(dir: &Path) -> Option<JobStatus> {
    let path = dir.join(STATUS_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "ход обновления не прочитан");
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "ход обновления испорчен: задачи нет");
            None
        }
    }
}

/// Пишет `status.json` каталога `dir` атомарно (каталог создаётся).
pub fn write_status(dir: &Path, status: &JobStatus) -> io::Result<()> {
    write_json(dir, STATUS_FILE, status)
}

/// Пишет `request.json` каталога `dir` атомарно (каталог создаётся).
pub fn write_request(dir: &Path, req: &Request) -> io::Result<()> {
    write_json(dir, REQUEST_FILE, req)
}

/// Берёт запрос каталога `dir`: читает и удаляет файл. Нет файла — `None`; файл не разобран —
/// ошибка `InvalidData`, файл всё равно удалён (иначе путь-юнит запускал бы помощника снова).
pub fn take_request(dir: &Path) -> io::Result<Option<Request>> {
    let path = dir.join(REQUEST_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    std::fs::remove_file(&path)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{REQUEST_FILE}: {e}")))
}

/// JSON через временный файл в том же каталоге, `sync_all` и `rename` поверх прежнего.
fn write_json(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let body = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".{name}.{:016x}.tmp", rand::random::<u64>()));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, dir.join(name))
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Вид режима запуска для API (`mode.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModeKind {
    /// Служба systemd.
    Systemd,
    /// Служба Windows (SCM).
    Windows,
    /// Консоль, NSSM и прочее.
    Console,
}

/// Режим запуска и доступность кнопки «Обновить» (§5.1, §5.4 `mode`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mode {
    pub kind: ModeKind,
    /// Имя службы (systemd — без `.service`, SCM — имя службы).
    pub service: Option<String>,
    pub can_apply: bool,
    /// Почему кнопки нет и что сделать; у доступной — `None`.
    pub reason: Option<String>,
}

/// Путь-юнит помощника обновления службы `name` (`service install`, §5.1).
pub fn helper_path_unit(name: &str) -> PathBuf {
    PathBuf::from(format!("/etc/systemd/system/{name}-update.path"))
}

/// Причина режима консоли.
const CONSOLE_REASON: &str = "сервер запущен не службой (консоль, NSSM и т. п.): обновите \
     вручную или командой zam-server update apply --to <версия> (раздел «Обновление» в \
     deploy/README-install.md)";

/// Режим запуска процесса `run` (§5.1). Проверяет окружение и файлы при каждом вызове: помощник,
/// поставленный `sudo zam-server service install` без перезапуска сервера, виден сразу.
pub fn detect_mode(run: &RunMode) -> Mode {
    match run {
        RunMode::WindowsService { name } => Mode {
            kind: ModeKind::Windows,
            service: Some(name.clone()),
            can_apply: true,
            reason: None,
        },
        RunMode::Console => systemd_mode().unwrap_or_else(|| Mode {
            kind: ModeKind::Console,
            service: None,
            can_apply: false,
            reason: Some(CONSOLE_REASON.to_string()),
        }),
    }
}

/// Служба systemd: `INVOCATION_ID` и юнит `.service` из `/proc/self/cgroup` (как
/// `service::check_stop_timeout`); иначе `None`.
fn systemd_mode() -> Option<Mode> {
    std::env::var_os("INVOCATION_ID")?;
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let unit = crate::service::systemd::unit_from_cgroup(&cgroup)?;
    let name = unit.strip_suffix(".service")?.to_string();
    let helper = helper_path_unit(&name).is_file();
    let reason = (!helper).then(|| {
        let flag = if name == crate::service::DEFAULT_NAME {
            String::new()
        } else {
            format!(" --name {name}")
        };
        format!(
            "служба systemd {name} поставлена без помощника обновления (до 0.0.33): выполните \
             один раз: sudo zam-server service install{flag}"
        )
    });
    Some(Mode {
        kind: ModeKind::Systemd,
        service: Some(name),
        can_apply: helper,
        reason,
    })
}

/// Шаги задачи при старте сервера (см. модуль): брошенная копия (`backup`) — `failed`; итог,
/// ещё не записанный в аудит, — `server.update.result` и метка. Сбои — WARN, старт не прерывают.
pub async fn boot(dir: &Path, system: &SystemStore) {
    let Some(mut status) = read_status(dir) else {
        return;
    };
    if status.state == JobState::Backup {
        status.state = JobState::Failed;
        status.updated_at = zam_store::time::fmt_ts(zam_store::time::now());
        status.error = Some(
            "копия перед обновлением прервана: сервер перезапущен во время копии; обновление не \
             начато"
                .into(),
        );
        if let Err(e) = write_status(dir, &status) {
            tracing::warn!(error = %e, "брошенная задача обновления не отмечена как failed");
            return;
        }
    }
    audit_result(dir, system, &status).await;
}

/// Аудит `server.update.result {from, to, state, error}` итоговой задачи — ровно один раз:
/// задача не итоговая или уже записана — ничего. Метка `audited-<задача>` берётся атомарно
/// (`create_new`) **до** записи: одновременные вызовы (старт, опрос `GET /admin/update`, сбой
/// задачи на сервере) пишут аудит один раз; сбой записи аудита снимает метку (повтор при
/// следующем вызове), метку не создать — аудит не пишется (иначе — повтор на каждом опросе).
/// Прежние метки удаляются.
///
/// Зовётся при старте ([`boot`]) и при каждом `GET /admin/update`: помощник пишет `done` уже
/// после того, как новый сервер ответил на `/health`, — при старте нового сервера задача ещё
/// `starting`, её итог записывает опрос страницы (или следующий старт).
pub async fn audit_result(dir: &Path, system: &SystemStore, status: &JobStatus) {
    if !status.state.terminal() {
        return;
    }
    let marker = dir.join(audited_marker(&status.job));
    if marker.exists() {
        return;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return,
        Err(e) => {
            tracing::warn!(error = %e, "метка аудита итога обновления не записана: аудит отложен");
            return;
        }
    }
    let details = json!({
        "from": status.from,
        "to": status.to,
        "state": status.state,
        "error": status.error,
    });
    if let Err(e) = system
        .audit(
            "system",
            None,
            "server.update.result",
            Some(&status.job),
            None,
            details,
        )
        .await
    {
        tracing::warn!(error = %e, "аудит server.update.result не записан");
        let _ = std::fs::remove_file(&marker);
        return;
    }
    let own = marker.file_name().map(std::ffi::OsStr::to_os_string);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            if n.to_string_lossy().starts_with(AUDITED_PREFIX) && Some(&n) != own.as_ref() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Имя метки задачи `job`: символы вне `[A-Za-z0-9_-]` — `_`, не длиннее 64.
fn audited_marker(job: &str) -> String {
    let safe: String = job
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{AUDITED_PREFIX}{safe}")
}

/// Помощник на Windows (§5.3 п. 3): копия своего exe в `<dir>\bin\zam-server.exe` (exe каталога
/// установки заменяется во время обновления, копия — нет) и запуск `bin\zam-server.exe update
/// apply --config <конфиг> --service <имя> --install-dir <каталог exe> --request` отсоединённым
/// процессом без окна (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`,
/// пустые потоки): он переживает остановку службы. Рабочий каталог — каталог установки, как у
/// службы (`service run` переходит в каталог exe): относительный `data_dir` конфигурации
/// помощник разрешает так же, как сервер **[решение исполнителя M8.9]**. Задание процесса,
/// запрещающее выход из него, — повтор без `CREATE_BREAKAWAY_FROM_JOB` **[решение исполнителя
/// M8.9]**: службы SCM в задании обычно не живут, а помощник и без флага переживает остановку
/// службы.
#[cfg(windows)]
pub fn spawn_helper(dir: &Path, config: &Path, service: &str) -> io::Result<()> {
    spawn_helper_from(&std::env::current_exe()?, dir, config, service)
}

/// [`spawn_helper`] с копией `exe` (тест — безвредный системный exe вместо самого теста).
#[cfg(windows)]
fn spawn_helper_from(exe: &Path, dir: &Path, config: &Path, service: &str) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const ERROR_ACCESS_DENIED: i32 = 5;
    let install = exe
        .parent()
        .ok_or_else(|| io::Error::other("каталог zam-server не найден"))?;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin)?;
    let helper = bin.join("zam-server.exe");
    std::fs::copy(exe, &helper)?;
    let spawn = |flags: u32| {
        Command::new(&helper)
            .args(["update", "apply", "--config"])
            .arg(config)
            .arg("--service")
            .arg(service)
            .arg("--install-dir")
            .arg(install)
            .arg("--request")
            .current_dir(install)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match spawn(base | CREATE_BREAKAWAY_FROM_JOB) {
        Ok(_) => Ok(()),
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            tracing::warn!(error = %e, "помощник обновления: выход из задания процесса запрещён — запуск без него");
            spawn(base).map(drop)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_name_is_safe() {
        assert_eq!(audited_marker("01ABC-def_9"), "audited-01ABC-def_9");
        assert_eq!(audited_marker("../x y"), "audited-___x_y");
        assert_eq!(
            audited_marker(&"я".repeat(100)).len(),
            "audited-".len() + 64
        );
    }

    /// Помощник Windows: копия exe в `<dir>\bin\zam-server.exe` и запуск с флагами §5.3 п. 3
    /// (`CreateProcess` их принимает; задание без выхода — повтор без него). Вместо exe теста —
    /// `whoami.exe`: незнакомые аргументы, выход с ошибкой, ничего не меняет.
    #[cfg(windows)]
    #[test]
    fn helper_copied_and_started_detached() {
        let d = crate::test_util::dir_in_target("update-helper-spawn");
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let src = PathBuf::from(root).join("System32").join("whoami.exe");
        spawn_helper_from(&src, &d, Path::new("C:\\zam\\config.toml"), "zam-test").unwrap();
        let copy = d.join("bin").join("zam-server.exe");
        assert_eq!(
            std::fs::metadata(&copy).unwrap().len(),
            std::fs::metadata(&src).unwrap().len()
        );
    }
}
