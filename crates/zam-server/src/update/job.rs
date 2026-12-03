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
//! - **Ссылки и размер** (ревью T4, Critical 1): каталог принадлежит пользователю службы, а
//!   читает и пишет его и помощник от root (с правами владельца — `super::fsowner`). Вторая
//!   линия здесь: файлы задачи и журнал [`LOG_FILE`] открываются с `O_NOFOLLOW` (подложенная
//!   ссылка на месте файла — ошибка, цель ссылки не трогается), временный файл — только новый
//!   (`create_new`), `request.json` и `status.json` читаются не больше [`FILE_MAX`] байт
//!   (ссылка на `/dev/zero` или огромный файл не съедает память).
//! - **Режим запуска** ([`detect_mode`], §5.1): служба Windows (SCM) — кнопка есть; служба
//!   systemd (`INVOCATION_ID` и юнит из `/proc/self/cgroup`, как проверка таймаута остановки) —
//!   кнопка есть, если установлен помощник (`/etc/systemd/system/<имя>-update.path`), иначе
//!   причина «выполните один раз: sudo zam-server service install»; консоль, NSSM и прочее —
//!   нет, причина с командой `zam-server update apply`.
//! - **Итог задачи в аудите** ([`audit_result`]): `server.update.result {from, to, state, error}`
//!   за итоговый `status.json`, ещё не записанный в аудит, — ровно один раз между перезапусками
//!   (метка `audited-<задача>` в рабочем каталоге); пишут старт сервера ([`boot`]), опрос
//!   `GET /admin/update`, `POST /admin/update/apply` (итог прошлой задачи) и сбой задачи на
//!   сервере. `backup` при старте — копия брошена прежним процессом, задача — `failed`.
//! - **Зависшая задача** ([`stale`], [`expire_stale`]; решение координатора, ревью T3): помощник
//!   не взял запрос (`requested`, `request.json` на месте) дольше [`PICKUP_TIMEOUT_MIN`] мин или
//!   шаг помощника (`requested` без файла запроса, `downloading` … `rolling_back`) без хода
//!   (`updated_at`) дольше `start_timeout_s` + [`SILENCE_GRACE_H`] ч — задача `failed` с
//!   причиной и подсказкой (файл запроса удаляется), итог — в аудит как обычно. Проверка — при
//!   старте, в `GET /admin/update` и в `POST /admin/update/apply` перед отказом 409: зависшая
//!   задача не держит кнопку вечно; в `detail` отказа — когда задачу сочтут зависшей
//!   ([`running_detail`]). `backup` не судится: копию снимает сам сервер, брошенную снимает
//!   [`boot`].
//! - **Помощник на Windows** ([`spawn_helper`], §5.3 п. 3): копия своего exe в
//!   `<update_dir>\bin\zam-server.exe` (каталог `bin` — новый, с DACL «SYSTEM, администраторы,
//!   создатель», M8.9 §5.2) и запуск `update apply … --request` отсоединённым процессом. На Linux
//!   помощника запускает systemd по файлу запроса. Сам помощник — `super::apply`.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::json;
use zam_store::SystemStore;
use zam_store::time::{fmt_ts, parse_ts};

use crate::RunMode;

/// Файл запроса обновления в рабочем каталоге.
pub const REQUEST_FILE: &str = "request.json";
/// Файл хода задачи в рабочем каталоге.
pub const STATUS_FILE: &str = "status.json";
/// Журнал помощника в рабочем каталоге (§5.3).
pub const LOG_FILE: &str = "update.log";
/// Предел `request.json` и `status.json`, байт: больше — файл не читается.
pub const FILE_MAX: u64 = 64 << 10;
/// Префикс метки «итог задачи записан в аудит».
const AUDITED_PREFIX: &str = "audited-";
/// Срок, за который помощник берёт запрос (`requested`, файл запроса на месте), мин.
pub const PICKUP_TIMEOUT_MIN: i64 = 10;
/// Запас сверх `start_timeout_s` для шага помощника без хода, ч.
pub const SILENCE_GRACE_H: i64 = 3;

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
    let bytes = match read_small(&path) {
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
/// Не прочитан (ссылка, больше [`FILE_MAX`]) — ошибка, файл на месте (его удаляет вызывающий).
pub fn take_request(dir: &Path) -> io::Result<Option<Request>> {
    let path = dir.join(REQUEST_FILE);
    let bytes = match read_small(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    std::fs::remove_file(&path)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{REQUEST_FILE}: {e}")))
}

/// Открытие без перехода по ссылке в последнем компоненте пути (Unix: `O_NOFOLLOW`; ссылка —
/// ошибка `ELOOP`). Windows: ссылки создаёт только администратор — как есть.
fn no_follow(o: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW)
    }
    #[cfg(not(unix))]
    {
        o
    }
}

/// Файл задачи целиком, не больше [`FILE_MAX`] байт, без перехода по ссылке; больше —
/// `InvalidData`.
pub fn read_small(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let f = no_follow(std::fs::OpenOptions::new().read(true)).open(path)?;
    let mut bytes = Vec::new();
    f.take(FILE_MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FILE_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} больше {} КиБ — не файл задачи",
                path.display(),
                FILE_MAX >> 10
            ),
        ));
    }
    Ok(bytes)
}

/// Дописывает `text` в журнал помощника `<dir>/update.log` (каталог создаётся; ссылка на месте
/// журнала — ошибка, её цель не трогается).
pub fn append_log(dir: &Path, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut f = no_follow(std::fs::OpenOptions::new().create(true).append(true))
        .open(dir.join(LOG_FILE))?;
    f.write_all(text.as_bytes())
}

/// Журнал помощника больше `max` байт — уходит в `update.log.1` (`rename` ссылку не разыменует).
pub fn rotate_log(dir: &Path, max: u64) {
    let path = dir.join(LOG_FILE);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > max) {
        let _ = std::fs::rename(&path, dir.join(format!("{LOG_FILE}.1")));
    }
}

/// JSON через временный файл в том же каталоге, `sync_all` и `rename` поверх прежнего (ссылка на
/// месте файла заменяется, её цель не трогается).
fn write_json(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let body = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".{name}.{:016x}.tmp", rand::random::<u64>()));
    let res = (|| {
        // только новый файл: подложенный заранее (и ссылка) — ошибка
        let mut f =
            no_follow(std::fs::OpenOptions::new().write(true).create_new(true)).open(&tmp)?;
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

/// Причина режима консоли: обновить вручную или командой `zam-server update apply`.
pub const CONSOLE_REASON: &str = "сервер запущен не службой (консоль, NSSM и т. п.): обновите \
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
        format!(
            "служба systemd {name} поставлена без помощника обновления (до 0.0.33): выполните \
             один раз: sudo zam-server service install{}",
            install_flag(&name)
        )
    });
    Some(Mode {
        kind: ModeKind::Systemd,
        service: Some(name),
        can_apply: helper,
        reason,
    })
}

/// Ключ `--name` команды `service install` для службы `name` (у службы по умолчанию — пусто).
fn install_flag(name: &str) -> String {
    if name == crate::service::DEFAULT_NAME {
        String::new()
    } else {
        format!(" --name {name}")
    }
}

/// Почему задача обновления считается зависшей ([`stale`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stale {
    /// `requested`, файл запроса на месте: помощник не взял запрос за [`PICKUP_TIMEOUT_MIN`] мин.
    NotPickedUp,
    /// Шаг помощника без хода дольше `start_timeout_s` + [`SILENCE_GRACE_H`] ч.
    Silent,
}

/// Правило устаревания задачи и его срок от `updated_at`; `None` — задача не судится: итог или
/// `backup` (копию снимает сам сервер, брошенную снимает [`boot`]). `requested` без файла
/// запроса — помощник уже взял запрос, но своего хода не записал: шаг помощника
/// **[решение исполнителя M8.9]**.
fn watch(
    status: &JobStatus,
    request_present: bool,
    start_timeout_s: u64,
) -> Option<(Stale, SignedDuration)> {
    match status.state {
        s if s.terminal() => None,
        JobState::Backup => None,
        JobState::Requested if request_present => Some((
            Stale::NotPickedUp,
            SignedDuration::from_mins(PICKUP_TIMEOUT_MIN),
        )),
        _ => {
            let start =
                SignedDuration::from_secs(i64::try_from(start_timeout_s).unwrap_or(i64::MAX));
            Some((
                Stale::Silent,
                start.saturating_add(SignedDuration::from_hours(SILENCE_GRACE_H)),
            ))
        }
    }
}

/// Зависла ли задача `status` на момент `now` (чистая функция; см. модуль): `request_present` —
/// файл запроса на месте, `start_timeout_s` — `[update] start_timeout_s`. Порог строгий («дольше
/// срока»); `updated_at` в будущем (часы) — не зависла. `updated_at` не разобран — зависла сразу:
/// пишут его только сервер и помощник через [`fmt_ts`], иначе испорченный файл держал бы кнопку
/// вечно (испорченный целиком `status.json` и так читается как «задачи нет»)
/// **[решение исполнителя M8.9]**.
pub fn stale(
    status: &JobStatus,
    request_present: bool,
    now: Timestamp,
    start_timeout_s: u64,
) -> Option<Stale> {
    let (kind, limit) = watch(status, request_present, start_timeout_s)?;
    match parse_ts(&status.updated_at) {
        Ok(at) => (now.duration_since(at) > limit).then_some(kind),
        Err(_) => Some(kind),
    }
}

/// Момент, после которого задачу сочтут зависшей ([`stale`]); `None` — не судится или
/// `updated_at` не разобран.
pub fn stale_after(
    status: &JobStatus,
    request_present: bool,
    start_timeout_s: u64,
) -> Option<Timestamp> {
    let (_, limit) = watch(status, request_present, start_timeout_s)?;
    deadline(status, limit)
}

/// `updated_at` + `limit`; время не разобрано — `None`.
fn deadline(status: &JobStatus, limit: SignedDuration) -> Option<Timestamp> {
    parse_ts(&status.updated_at).ok()?.checked_add(limit).ok()
}

/// Пояснение отказа 409 `/problems/update-running` за неитоговую задачу: что идёт и когда её
/// сочтут зависшей.
pub fn running_detail(status: &JobStatus, request_present: bool, start_timeout_s: u64) -> String {
    let head = format!(
        "обновление сервера до {} уже идёт (задача {}, шаг «{}» с {})",
        status.to,
        status.job,
        state_name(status.state),
        status.updated_at
    );
    let Some((kind, limit)) = watch(status, request_present, start_timeout_s) else {
        return format!(
            "{head}: сервер снимает копию каталога данных перед обновлением, дождитесь её конца"
        );
    };
    let tail = match (kind, deadline(status, limit)) {
        (Stale::NotPickedUp, Some(t)) => format!(
            "запрос ждёт помощника обновления; не возьмёт его до {} — задача будет снята \
             (failed) и кнопка снова доступна",
            fmt_ts(t)
        ),
        (Stale::Silent, Some(t)) => format!(
            "дождитесь конца; без хода помощника до {} задача будет считаться прерванной \
             (failed)",
            fmt_ts(t)
        ),
        (_, None) => "время хода не разобрано — задача будет снята при следующем опросе".into(),
    };
    format!("{head}: {tail}")
}

/// Имя состояния, как в `status.json` (`snake_case`).
fn state_name(s: JobState) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Подсказка причины [`Stale::NotPickedUp`]: служба systemd — путь-юнит помощника и его
/// установка; прочее (служба Windows и др.) — журнал помощника.
fn pickup_hint(mode: &Mode, dir: &Path) -> String {
    match (mode.kind, mode.service.as_deref()) {
        (ModeKind::Systemd, Some(name)) => format!(
            "проверьте systemctl status {name}-update.path и выполните sudo zam-server service \
             install{}",
            install_flag(name)
        ),
        _ => format!("см. {}", dir.join(LOG_FILE).display()),
    }
}

/// Снимает зависшую задачу ([`stale`] на `now`): `status.json` — `failed` с причиной (подсказка
/// по режиму `mode`). У [`Stale::NotPickedUp`] файл запроса удаляется **до** записи итога: файла
/// уже нет — помощник взял запрос только что, задача не снимается. Итог — новый ход задачи
/// либо прежний (не зависла или итог не записан — WARN). Аудит итога — у вызывающего
/// ([`audit_result`]). Вызывающий на сервере держит замок начала задачи (`AppState::update_apply`):
/// снятие не перепишет задачу, начатую одновременно.
pub fn expire_stale(
    dir: &Path,
    status: JobStatus,
    mode: &Mode,
    start_timeout_s: u64,
    now: Timestamp,
) -> JobStatus {
    let request = dir.join(REQUEST_FILE);
    let Some(kind) = stale(&status, request.exists(), now, start_timeout_s) else {
        return status;
    };
    let error = match kind {
        Stale::NotPickedUp => {
            match std::fs::remove_file(&request) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => return status,
                Err(e) => tracing::warn!(
                    error = %e,
                    path = %request.display(),
                    "запрос зависшей задачи обновления не удалён"
                ),
            }
            format!(
                "помощник обновления не взял запрос за {PICKUP_TIMEOUT_MIN} мин: {}",
                pickup_hint(mode, dir)
            )
        }
        Stale::Silent => format!(
            "задача обновления прервана: помощник не сообщал о ходе с {}; проверьте службу и {}",
            status.updated_at,
            dir.join(LOG_FILE).display()
        ),
    };
    tracing::warn!(job = %status.job, error = %error, "задача обновления зависла: failed");
    let failed = JobStatus {
        state: JobState::Failed,
        updated_at: fmt_ts(now),
        error: Some(error),
        ..status.clone()
    };
    if let Err(e) = write_status(dir, &failed) {
        tracing::warn!(error = %e, "зависшая задача обновления не отмечена как failed");
        return status;
    }
    failed
}

/// Шаги задачи при старте сервера (см. модуль): брошенная копия (`backup`) — `failed`; зависшая
/// задача ([`expire_stale`]; `mode` — для подсказки) — `failed`; итог, ещё не записанный в
/// аудит, — `server.update.result` и метка. Сбои — WARN, старт не прерывают.
pub async fn boot(dir: &Path, system: &SystemStore, mode: &Mode, start_timeout_s: u64) {
    let Some(mut status) = read_status(dir) else {
        return;
    };
    let now = zam_store::time::now();
    if status.state == JobState::Backup {
        status.state = JobState::Failed;
        status.updated_at = fmt_ts(now);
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
    let status = expire_stale(dir, status, mode, start_timeout_s, now);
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
    // M8.9 §5.2 (ревью T3): LocalSystem выполняет exe из `bin` — каталог каждый раз новый и
    // сразу с DACL «SYSTEM, администраторы, создатель» (`vault::acl::create_private_dir`):
    // подменить exe или подложить рядом библиотеку (порядок поиска DLL — сначала каталог exe)
    // пользователь с правом записи в каталог данных не может. Прежний `bin` удаляется; занят
    // (помощник ещё работает) — ошибка, задача не начинается.
    std::fs::create_dir_all(dir)?;
    let bin = dir.join("bin");
    match std::fs::remove_dir_all(&bin) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    crate::vault::acl::create_private_dir(&bin)?;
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

    use super::JobState::{
        Backup, Done, Downloading, Failed, Installing, Requested, RolledBack, RollingBack,
        Starting, Stopping, Verifying,
    };

    #[test]
    fn marker_name_is_safe() {
        assert_eq!(audited_marker("01ABC-def_9"), "audited-01ABC-def_9");
        assert_eq!(audited_marker("../x y"), "audited-___x_y");
        assert_eq!(
            audited_marker(&"я".repeat(100)).len(),
            "audited-".len() + 64
        );
    }

    /// Причина режима консоли — с командой обновления из консоли (проверка не зависит от того,
    /// запущен ли сам тест службой systemd).
    #[test]
    fn console_reason_names_the_command() {
        assert!(
            CONSOLE_REASON.contains("zam-server update apply"),
            "{CONSOLE_REASON}"
        );
        assert!(
            CONSOLE_REASON.contains("README-install"),
            "{CONSOLE_REASON}"
        );
    }

    /// Время задач в тестах устаревания.
    const AT: &str = "2026-12-03T10:00:00.000000Z";

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    /// Ход задачи `job-1` 0.0.33 → 0.0.34 в состоянии `state` с `updated_at`.
    fn job_at(state: JobState, updated_at: &str) -> JobStatus {
        JobStatus {
            job: "job-1".into(),
            from: "0.0.33".into(),
            to: "0.0.34".into(),
            state,
            started_at: "2026-12-03T09:00:00.000000Z".into(),
            updated_at: updated_at.into(),
            message: None,
            error: None,
        }
    }

    /// Итог и `backup` не судятся, как бы давно ни было.
    #[test]
    fn stale_skips_terminal_and_backup() {
        let late = ts("2027-12-03T10:00:00Z");
        for s in [Done, RolledBack, Failed, Backup] {
            for present in [false, true] {
                assert_eq!(stale(&job_at(s, AT), present, late, 900), None, "{s:?}");
                assert_eq!(stale_after(&job_at(s, AT), present, 900), None, "{s:?}");
            }
        }
    }

    /// `requested` с файлом запроса: дольше 10 мин — помощник не взял запрос; без файла —
    /// правило шага помощника.
    #[test]
    fn stale_requested_not_picked_up() {
        let j = job_at(Requested, AT);
        assert_eq!(stale(&j, true, ts("2026-12-03T10:09:59Z"), 900), None);
        assert_eq!(
            stale(&j, true, ts("2026-12-03T10:10:00Z"), 900),
            None,
            "ровно срок — ещё нет"
        );
        assert_eq!(
            stale(&j, true, ts("2026-12-03T10:10:01Z"), 900),
            Some(Stale::NotPickedUp)
        );
        assert_eq!(stale_after(&j, true, 900), Some(ts("2026-12-03T10:10:00Z")));
        // файла нет — помощник взял запрос: 900 с + 3 ч
        assert_eq!(stale(&j, false, ts("2026-12-03T10:10:01Z"), 900), None);
        assert_eq!(stale(&j, false, ts("2026-12-03T13:15:00Z"), 900), None);
        assert_eq!(
            stale(&j, false, ts("2026-12-03T13:15:01Z"), 900),
            Some(Stale::Silent)
        );
    }

    /// Шаги помощника: дольше `start_timeout_s` + 3 ч без хода — `Silent`.
    #[test]
    fn stale_helper_steps_silent() {
        for s in [
            Downloading,
            Verifying,
            Stopping,
            Installing,
            Starting,
            RollingBack,
        ] {
            let j = job_at(s, AT);
            // 900 с + 3 ч — 13:15:00
            assert_eq!(
                stale(&j, false, ts("2026-12-03T13:15:00Z"), 900),
                None,
                "{s:?}"
            );
            assert_eq!(
                stale(&j, false, ts("2026-12-03T13:15:01Z"), 900),
                Some(Stale::Silent),
                "{s:?}"
            );
            // файл запроса на месте шаг помощника не меняет
            assert_eq!(
                stale(&j, true, ts("2026-12-03T13:15:01Z"), 900),
                Some(Stale::Silent),
                "{s:?}"
            );
            // 7200 с + 3 ч — 15:00:00; 60 с + 3 ч — 13:01:00
            assert_eq!(stale(&j, false, ts("2026-12-03T14:59:59Z"), 7200), None);
            assert_eq!(
                stale(&j, false, ts("2026-12-03T15:00:01Z"), 7200),
                Some(Stale::Silent)
            );
            assert_eq!(stale_after(&j, false, 60), Some(ts("2026-12-03T13:01:00Z")));
        }
    }

    /// `updated_at` в будущем — не зависла; не разобран — зависла сразу, срока нет.
    #[test]
    fn stale_odd_times() {
        let now = ts("2026-12-03T10:00:00Z");
        let future = "2026-12-04T10:00:00.000000Z";
        assert_eq!(stale(&job_at(Downloading, future), false, now, 900), None);
        assert_eq!(stale(&job_at(Requested, future), true, now, 900), None);
        let bad = job_at(Requested, "вчера");
        assert_eq!(stale(&bad, true, now, 900), Some(Stale::NotPickedUp));
        assert_eq!(stale_after(&bad, true, 900), None);
        assert_eq!(
            stale(&job_at(Installing, ""), false, now, 900),
            Some(Stale::Silent)
        );
    }

    /// Пояснение 409: что идёт и когда задачу сочтут зависшей.
    #[test]
    fn running_detail_says_when_stale() {
        let d = running_detail(&job_at(Requested, AT), true, 900);
        assert!(
            d.contains("0.0.34") && d.contains("job-1") && d.contains("«requested»"),
            "{d}"
        );
        assert!(
            d.contains("ждёт помощника") && d.contains("до 2026-12-03T10:10:00.000000Z"),
            "{d}"
        );
        let d = running_detail(&job_at(Downloading, AT), false, 900);
        assert!(
            d.contains("«downloading»") && d.contains("до 2026-12-03T13:15:00.000000Z"),
            "{d}"
        );
        let d = running_detail(&job_at(Backup, AT), false, 900);
        assert!(d.contains("копию каталога данных"), "{d}");
        let d = running_detail(&job_at(Starting, "x"), false, 900);
        assert!(d.contains("не разобрано"), "{d}");
    }

    /// Снятие зависшей задачи: `failed` с причиной и подсказкой по режиму, файл запроса удалён;
    /// не зависшая — без изменений и без записи.
    #[test]
    fn expire_stale_marks_failed() {
        let d = crate::test_util::dir_in_target("update-expire-stale");
        let svc = |kind, name: &str| Mode {
            kind,
            service: Some(name.into()),
            can_apply: true,
            reason: None,
        };
        let systemd = svc(ModeKind::Systemd, "zam-x");
        let log = d.join(LOG_FILE).display().to_string();
        let now = ts("2026-12-03T10:11:00Z");
        let req = Request {
            version: "0.0.34".into(),
            requested_at: AT.into(),
            by: "webui".into(),
        };
        // не зависла — ничего не пишется, запрос на месте
        write_request(&d, &req).unwrap();
        let fresh = job_at(Requested, "2026-12-03T10:05:00.000000Z");
        assert_eq!(expire_stale(&d, fresh.clone(), &systemd, 900, now), fresh);
        assert!(read_status(&d).is_none());
        assert!(d.join(REQUEST_FILE).exists());
        // (a) служба systemd — путь-юнит и установка помощника
        let old = job_at(Requested, AT);
        write_status(&d, &old).unwrap();
        let got = expire_stale(&d, old.clone(), &systemd, 900, now);
        assert_eq!(got.state, Failed);
        assert_eq!(got.updated_at, "2026-12-03T10:11:00.000000Z");
        let e = got.error.clone().unwrap();
        assert!(
            e.starts_with("помощник обновления не взял запрос за 10 мин: "),
            "{e}"
        );
        assert!(
            e.contains("systemctl status zam-x-update.path")
                && e.ends_with("sudo zam-server service install --name zam-x"),
            "{e}"
        );
        assert!(!d.join(REQUEST_FILE).exists());
        assert_eq!(read_status(&d).unwrap(), got);
        // служба по умолчанию — без `--name`
        write_request(&d, &req).unwrap();
        let e = expire_stale(
            &d,
            old.clone(),
            &svc(ModeKind::Systemd, crate::service::DEFAULT_NAME),
            900,
            now,
        )
        .error
        .unwrap();
        assert!(e.ends_with("sudo zam-server service install"), "{e}");
        // (a) служба Windows — журнал помощника
        write_request(&d, &req).unwrap();
        let e = expire_stale(&d, old, &svc(ModeKind::Windows, "zam-x"), 900, now)
            .error
            .unwrap();
        assert!(e.ends_with(&format!("см. {log}")), "{e}");
        assert!(!d.join(REQUEST_FILE).exists());
        // (b) шаг помощника без хода
        let got = expire_stale(
            &d,
            job_at(Installing, AT),
            &systemd,
            60,
            ts("2026-12-03T13:01:01Z"),
        );
        assert_eq!(got.state, Failed);
        assert_eq!(
            got.error.unwrap(),
            format!(
                "задача обновления прервана: помощник не сообщал о ходе с {AT}; проверьте службу \
                 и {log}"
            )
        );
        assert_eq!(read_status(&d).unwrap().state, Failed);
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

    fn sample_status() -> JobStatus {
        JobStatus {
            job: "j".into(),
            from: "0.0.33".into(),
            to: "0.0.34".into(),
            state: Requested,
            started_at: "2026-12-03T10:00:00.000000Z".into(),
            updated_at: "2026-12-03T10:00:00.000000Z".into(),
            message: None,
            error: None,
        }
    }

    /// Ревью T4, Critical 1: `request.json` больше [`FILE_MAX`] не читается целиком — ошибка, а не
    /// память; `status.json` такого размера — «задачи нет».
    #[test]
    fn task_files_read_bounded() {
        let d = crate::test_util::dir_in_target("update-job-bounded");
        let big = vec![b' '; (FILE_MAX + 1) as usize];
        std::fs::write(d.join(REQUEST_FILE), &big).unwrap();
        let e = take_request(&d).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        assert!(d.join(REQUEST_FILE).exists(), "удаляет вызывающий");
        std::fs::write(d.join(STATUS_FILE), &big).unwrap();
        assert_eq!(read_status(&d), None);
        // в пределе — читается
        write_status(&d, &sample_status()).unwrap();
        assert_eq!(read_status(&d), Some(sample_status()));
    }

    /// Ревью T4, Critical 1: ссылка, подложенная пользователем службы на месте `update.log`,
    /// `status.json` или `request.json`, не разыменуется — цель (здесь — «чужой» файл) не
    /// меняется ни дописыванием журнала, ни записью хода, ни чтением задачи. Без root: проверяется
    /// слой `O_NOFOLLOW` и записи через `rename` (переключение прав — `fsowner`).
    #[cfg(unix)]
    #[test]
    fn task_files_do_not_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let d = crate::test_util::dir_in_target("update-job-nofollow");
        let victim = d.join("victim");
        let body = serde_json::to_vec_pretty(&sample_status()).unwrap();
        std::fs::write(&victim, &body).unwrap();
        let upd = d.join("update");
        std::fs::create_dir_all(&upd).unwrap();

        // журнал: ссылка — ошибка, цель без изменений
        symlink(&victim, upd.join(LOG_FILE)).unwrap();
        assert!(
            append_log(
                &upd,
                "строка
"
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&victim).unwrap(), body);
        // ротация ссылку не трогает (она не файл журнала)
        rotate_log(&upd, 0);
        assert_eq!(std::fs::read(&victim).unwrap(), body);

        // status.json: чтение по ссылке — «задачи нет»; запись заменяет ссылку, не цель
        symlink(&victim, upd.join(STATUS_FILE)).unwrap();
        assert_eq!(read_status(&upd), None);
        let mut s = sample_status();
        s.state = Failed;
        write_status(&upd, &s).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), body);
        let m = std::fs::symlink_metadata(upd.join(STATUS_FILE)).unwrap();
        assert!(m.file_type().is_file(), "ссылка заменена файлом");
        assert_eq!(read_status(&upd), Some(s));

        // request.json: ссылка — ошибка чтения, цель на месте; удаление снимает только ссылку
        symlink(&victim, upd.join(REQUEST_FILE)).unwrap();
        assert!(take_request(&upd).is_err());
        std::fs::remove_file(upd.join(REQUEST_FILE)).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), body);

        // /dev/zero по ссылке не читается вовсе
        symlink("/dev/zero", upd.join(REQUEST_FILE)).unwrap();
        assert!(take_request(&upd).is_err());
    }
}
