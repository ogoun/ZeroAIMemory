//! Задача обновления сервера (M8.9 §5.1–§5.3): файлы задачи в рабочем каталоге обновления
//! ([`super::update_dir`]), режим запуска и запуск помощника на Windows. Общее у сервера
//! (`POST /admin/update/apply`, аудит при старте) и помощника `zam-server update apply`.
//!
//! - **`request.json`** ([`Request`], [`REQUEST_FILE`]) — запрос обновления `{version,
//!   requested_at, by}`: пишет сервер ([`write_request`]), берёт помощник ([`take_request`]:
//!   прочитать и удалить — иначе путь-юнит systemd запускал бы помощника снова). Помощник берёт
//!   из него **только версию** (§5.2), поэтому лишние поля не ошибка (без `deny_unknown_fields`).
//! - **`status.json`** ([`JobStatus`], [`STATUS_FILE`]) — ход задачи `{job, from, to, state,
//!   started_at, updated_at, message, error, backup?}`: сервер пишет `backup` и `requested`
//!   (имя копии перед обновлением — в поле `backup`), помощник — дальше; состояния — [`JobState`]
//!   (`snake_case`), итоговые — `done`, `rolled_back`, `failed`. Испорченный файл читается как
//!   «задачи нет».
//! - Запись файлов — атомарно: временный файл в том же каталоге, `sync_all`, `rename` поверх
//!   (читатель — опрос WebUI раз в 3 с, помощник — видит файл целиком или прежний); итог задачи
//!   — с повтором `rename` на занятость ([`write_final_status`]).
//! - **Ссылки, каналы и размер** (ревью T4, Critical 1; финальный обзор): каталог принадлежит
//!   пользователю службы, а читает и пишет его и помощник от root (с правами владельца —
//!   `super::fsowner`). Вторая линия здесь: файлы задачи и журнал [`LOG_FILE`] открываются с
//!   `O_NOFOLLOW | O_NONBLOCK` и проверкой открытого дескриптора «обычный файл»
//!   ([`open_task_file`]: подложенная ссылка — ошибка, цель не трогается; канал FIFO — ошибка
//!   за доли секунды, а не вечное ожидание), временный файл — только новый (`create_new`),
//!   `request.json` и `status.json` читаются не больше [`FILE_MAX`] байт (ссылка на `/dev/zero`
//!   или огромный файл не съедает память).
//! - **Режим запуска** ([`detect_mode`], §5.1): служба Windows (SCM) с `--config` — кнопка
//!   есть, без него — причина с полной командой `service install`; установка, данные или
//!   конфигурация доступны на запись не только администраторам, профиль пользователя, том без
//!   прав — причина M8.10 §10.3 (`service::lockdown::no_button_reason`, итог кэшируется на
//!   [`ACL_CACHE`]: страница опрашивает раз в 3 с); служба
//!   systemd (`INVOCATION_ID` и юнит из `/proc/self/cgroup`, как проверка таймаута остановки) —
//!   кнопка есть, если установлен помощник (`/etc/systemd/system/<имя>-update.path`), иначе
//!   причина с полной командой `sudo <exe> service install --name … --user … --config …`
//!   ([`Setup::install_command`]); консоль, NSSM и прочее — нет, причина с командой
//!   `zam-server update apply`.
//! - **Итог задачи в аудите** ([`audit_result`]): `server.update.result {from, to, state, error,
//!   backup}` за итоговый `status.json`, ещё не записанный в аудит, — ровно один раз между
//!   перезапусками (метка `audited-<задача>` в рабочем каталоге — JSON `{state, at}`: `pending`
//!   до записи аудита, `done` после; M8.10 §11, D12; появляется сразу с телом — жёсткая ссылка на
//!   записанный временный файл, [`claim_audit`]; без жёстких ссылок — см. [`Publish::New`]);
//!   пишут старт сервера ([`boot`]), опрос
//!   `GET /admin/update`, `POST /admin/update/apply` (итог прошлой задачи) и сбой задачи на
//!   сервере. Метка `pending` старше [`PENDING_RETRY_MIN`] мин (процесс упал между меткой и
//!   записью) — повтор аудита при старте. Пустая или неразборная метка (так писал 0.0.33) —
//!   «записано». После записи удаляются метки только задач старше своей (D19). `backup` при
//!   старте — копия брошена прежним процессом, задача — `failed`; во время работы — копия в этом
//!   процессе не идёт дольше [`BACKUP_IDLE_S`] с ([`expire_backup`], D23).
//! - **Зависшая задача** ([`stale`], [`expire_stale`]; решение координатора, ревью T3): помощник
//!   не взял запрос (`requested`, `request.json` на месте) дольше [`PICKUP_TIMEOUT_MIN`] мин или
//!   шаг помощника (`requested` без файла запроса, `downloading` … `rolling_back`) без хода
//!   (`updated_at`) дольше `start_timeout_s` + [`SILENCE_GRACE_H`] ч — задача `failed` с
//!   причиной и подсказкой (файл запроса удаляется; шаг, на котором замена файлов могла
//!   начаться, — с путём описи отката [`Setup::rollback_manifest`]), итог — в аудит как обычно.
//!   Проверка — при
//!   старте, в `GET /admin/update` и в `POST /admin/update/apply` перед отказом 409: зависшая
//!   задача не держит кнопку вечно; в `detail` отказа — когда задачу сочтут зависшей
//!   ([`running_detail`]). `backup` здесь не судится: брошенную копию снимают старт ([`boot`]),
//!   опрос и кнопка ([`expire_backup`], D23).
//! - **Помощник на Windows** (`spawn_helper`, только Windows; §5.3 п. 3): копия своего exe в
//!   `<update_dir>\bin\zam-server.exe` (каталог `bin` — новый, с DACL «SYSTEM, администраторы,
//!   создатель», M8.9 §5.2) и запуск `update apply … --request` отсоединённым процессом. На Linux
//!   помощника запускает systemd по файлу запроса. Сам помощник — `super::apply`.

use std::fs::File;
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
/// Замок записи `status.json` в рабочем каталоге (M8.10 T5, раунд 1 рецензии): сервер и
/// помощник пишут ход только под ним.
pub const STATUS_LOCK_FILE: &str = "status.lock";
/// Журнал помощника в рабочем каталоге (§5.3).
pub const LOG_FILE: &str = "update.log";
/// Предел `request.json` и `status.json`, байт: больше — файл не читается.
pub const FILE_MAX: u64 = 64 << 10;
/// Предел недоверенной строки в журнале помощника и в тексте человеку ([`shown`]), символов.
pub const SHOWN_MAX: usize = 300;
/// Префикс метки «итог задачи записан в аудит».
const AUDITED_PREFIX: &str = "audited-";
/// Метка аудита `pending` старше этого (мин) — процесс упал между меткой и записью аудита: старт
/// сервера ([`boot`]) пишет итог снова (M8.10 §11, D12).
pub const PENDING_RETRY_MIN: i64 = 10;
/// Задача `backup`, а копия в этом процессе не идёт дольше этого (с) — копию бросили:
/// [`expire_backup`] (M8.10 §11, D23).
pub const BACKUP_IDLE_S: i64 = 60;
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
    /// Имя копии каталога данных перед обновлением (`[update] backup = true`; в каталоге копий).
    /// Пишет сервер после копии; помощник переписывает задачу целиком и переносит его до итога.
    /// Нет копии — поля нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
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

/// Пишет `status.json` каталога `dir` атомарно (каталог создаётся) под замком
/// [`STATUS_LOCK_FILE`].
pub fn write_status(dir: &Path, status: &JobStatus) -> io::Result<()> {
    let _lock = lock_status(dir)?;
    write_json(dir, STATUS_FILE, status)
}

/// Предел ожидания замка `status.json`: запись хода — чтение и запись с `sync_all` (итог — с
/// повтором `rename` до 10 с); дольше — другой писатель завис.
const STATUS_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Замок записи `status.json` каталога `dir` (M8.10 T5, раунд 1 рецензии): исключительный замок
/// (`flock`, `LockFileEx`) файла [`STATUS_LOCK_FILE`] — файл создаётся пустым; ссылка или не
/// обычный файл на его месте — ошибка, как у прочих файлов каталога. Занят — ожидание до
/// [`STATUS_LOCK_WAIT`], затем `TimedOut`. Снимается закрытием файла (и гибелью процесса).
/// Сервер и помощник берут его на каждую запись хода; сверка и запись ([`update_status`]) — под
/// одним замком: запись другого процесса между ними невозможна.
fn lock_status(dir: &Path) -> io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(STATUS_LOCK_FILE);
    let f = open_regular(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        &path,
        false,
    )?;
    let t0 = std::time::Instant::now();
    let mut pause = std::time::Duration::from_millis(2);
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) if t0.elapsed() < STATUS_LOCK_WAIT => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(std::time::Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "замок {} занят дольше {} с",
                        path.display(),
                        STATUS_LOCK_WAIT.as_secs()
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Сверка и запись хода под одним замком [`STATUS_LOCK_FILE`] (M8.10 T5, раунд 1 рецензии):
/// `decide` получает ход на диске (нет или испорчен — `None`) и решает, что записать (`None` —
/// ничего) и что вернуть. Итог (`done | rolled_back | failed`) — с повтором `rename` на
/// занятость, как [`write_final_status`].
pub fn update_status<T>(
    dir: &Path,
    decide: impl FnOnce(Option<JobStatus>) -> (Option<JobStatus>, T),
) -> io::Result<T> {
    let _lock = lock_status(dir)?;
    let (next, out) = decide(read_status(dir));
    if let Some(s) = next {
        let publish = if s.state.terminal() {
            Publish::ReplaceRetry
        } else {
            Publish::Replace
        };
        write_json_with(dir, STATUS_FILE, &s, publish)?;
    }
    Ok(out)
}

/// Подмена хода (сравнение с подменой под замком, [`update_status`]): на диске всё ещё
/// `expected` (`None` — файла нет) — пишется `new`, `Ok(Ok(()))`; иначе ничего не пишется,
/// `Ok(Err(ход на диске))`.
pub fn replace_status_if(
    dir: &Path,
    expected: Option<&JobStatus>,
    new: &JobStatus,
) -> io::Result<Result<(), Option<JobStatus>>> {
    update_status(dir, |disk| {
        if disk.as_ref() == expected {
            (Some(new.clone()), Ok(()))
        } else {
            (None, Err(disk))
        }
    })
}

/// Снятие задачи `was` ходом `failed` ([`replace_status_if`]): записано — `failed`; ход на диске
/// изменился после чтения (помощник записал ход, задача началась) — он, без записи; сбой — WARN
/// `what` и прежний `was`.
fn expire_to(dir: &Path, was: JobStatus, failed: JobStatus, what: &str) -> JobStatus {
    match replace_status_if(dir, Some(&was), &failed) {
        Ok(Ok(())) => {
            let error = failed.error.as_deref().unwrap_or("");
            tracing::warn!(job = %was.job, error = %error, "{what}: failed");
            failed
        }
        Ok(Err(disk)) => {
            tracing::info!(job = %was.job, "{what}: ход изменился после чтения — не снимается");
            disk.unwrap_or(was)
        }
        Err(e) => {
            tracing::warn!(error = %e, "{what}: итог failed не записан");
            was
        }
    }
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

/// Флаги открытия файлов каталога данных (Unix): `O_NONBLOCK` — канал (FIFO) без второй стороны
/// не вешает открытие (чтение открывается сразу, запись — ошибка `ENXIO`), `follow = false` —
/// ещё и `O_NOFOLLOW` (ссылка в последнем компоненте пути — ошибка `ELOOP`). Обычному файлу
/// `O_NONBLOCK` ничего не меняет. Windows: ссылки создаёт только администратор, каналов в
/// файловой системе нет — как есть.
fn guarded(o: &mut std::fs::OpenOptions, follow: bool) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let nofollow = if follow { 0 } else { libc::O_NOFOLLOW };
        o.custom_flags(libc::O_NONBLOCK | nofollow)
    }
    #[cfg(not(unix))]
    {
        let _ = follow;
        o
    }
}

/// Открывает `path` с [`guarded`] и по открытому дескриптору (`fstat`) проверяет, что это
/// обычный файл: канал, устройство, сокет — `InvalidData`. Каталог данных принадлежит
/// пользователю службы: подложенный им FIFO на месте `update.log` или `status.json` вешал бы
/// помощника от root навсегда (служба остановлена, отката нет; финальный обзор M8.9).
fn open_regular(o: &mut std::fs::OpenOptions, path: &Path, follow: bool) -> io::Result<File> {
    let f = guarded(o, follow).open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} — не обычный файл (канал, устройство или сокет)",
                path.display()
            ),
        ));
    }
    Ok(f)
}

/// Файл задачи (`request.json`, `status.json`, `update.log`): без перехода по ссылке, только
/// обычный файл, без зависания на канале ([`open_regular`]).
pub fn open_task_file(o: &mut std::fs::OpenOptions, path: &Path) -> io::Result<File> {
    open_regular(o, path, false)
}

/// Файл каталога данных на чтение — только обычный файл, без зависания на канале; ссылка
/// разыменуется, как у самого сервера (замок `.zam.lock` и его дубль —
/// `zam_store::lock_mark_with`).
pub fn open_data_file(path: &Path) -> io::Result<File> {
    open_regular(std::fs::OpenOptions::new().read(true), path, true)
}

/// Файл задачи целиком, не больше [`FILE_MAX`] байт, без перехода по ссылке, только обычный
/// файл ([`open_task_file`]); больше — `InvalidData`.
pub fn read_small(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let f = open_task_file(std::fs::OpenOptions::new().read(true), path)?;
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

/// Дописывает `text` в журнал помощника `<dir>/update.log` (каталог создаётся; ссылка или канал
/// на месте журнала — ошибка за доли секунды, цель ссылки не трогается).
pub fn append_log(dir: &Path, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut f = open_task_file(
        std::fs::OpenOptions::new().create(true).append(true),
        &dir.join(LOG_FILE),
    )?;
    f.write_all(text.as_bytes())
}

/// Журнал помощника больше `max` байт — уходит в `update.log.1` (`rename` ссылку не разыменует).
pub fn rotate_log(dir: &Path, max: u64) {
    let path = dir.join(LOG_FILE);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > max) {
        let _ = std::fs::rename(&path, dir.join(format!("{LOG_FILE}.1")));
    }
}

/// Недоверенная строка (версия из `request.json`, поля `status.json` — их пишет пользователь
/// службы) для журнала помощника от root и для терминала (`update status`): без управляющих
/// символов (Cc: перевод строки подделал бы строку журнала, ESC — команду терминала), без
/// невидимых и символов направления письма (Cf, U+202E — [`zam_core::text::is_invisible`]), не
/// длиннее [`SHOWN_MAX`] символов (длиннее — обрезка с «…»).
pub fn shown(s: &str) -> String {
    let mut kept = s
        .chars()
        .filter(|&c| !c.is_control() && !zam_core::text::is_invisible(c));
    let mut out: String = kept.by_ref().take(SHOWN_MAX).collect();
    if kept.next().is_some() {
        out.push('…');
    }
    out
}

/// Итог задачи (`done | rolled_back | failed`) в `status.json` каталога `dir` — как
/// [`write_status`], но `rename` поверх прежнего с повтором на занятость (Windows: антивирус или
/// индексатор ненадолго держит только что записанный файл; `zam_core::fsx::rename_retry`, паузы
/// от 50 мс, в сумме до 10 с): итог — последняя запись помощника, без повтора она пропала бы, и
/// задача осталась бы на последнем шаге до снятия зависшей.
pub fn write_final_status(dir: &Path, status: &JobStatus) -> io::Result<()> {
    let _lock = lock_status(dir)?;
    write_json_with(dir, STATUS_FILE, status, Publish::ReplaceRetry)
}

/// JSON через временный файл в том же каталоге, `sync_all` и `rename` поверх прежнего (ссылка на
/// месте файла заменяется, её цель не трогается).
fn write_json(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    write_json_with(dir, name, value, Publish::Replace)
}

/// Как [`write_json_with`] ставит записанный временный файл на место.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Publish {
    /// `rename` поверх прежнего.
    Replace,
    /// `rename` поверх прежнего с повтором на занятость ([`write_final_status`]).
    ReplaceRetry,
    /// Только новый файл ([`claim_audit`]): жёсткая ссылка на временный файл (`link`,
    /// `CreateHardLinkW`) — файл появляется сразу с телом, на месте уже есть файл или ссылка —
    /// `AlreadyExists`, как у `create_new`; временный файл затем удаляется. Файловая система без
    /// жёстких ссылок (FAT, часть сетевых) — `create_new` и запись тела: там окно пустого файла
    /// остаётся **[решение исполнителя M8.10]** — `rename` без замены есть не везде
    /// (`renameat2` с `RENAME_NOREPLACE` — не на всех файловых системах Linux, в std его нет).
    New,
}

#[cfg(test)]
thread_local! {
    /// Тест: «процесс падает» (паника) после записи временного файла, до того как он встал на
    /// место ([`write_json_with`]).
    static CRASH_BEFORE_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`write_json`] со способом публикации `publish` ([`Publish`]).
fn write_json_with(
    dir: &Path,
    name: &str,
    value: &impl Serialize,
    publish: Publish,
) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let body = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".{name}.{:016x}.tmp", rand::random::<u64>()));
    let path = dir.join(name);
    let res = (|| {
        // только новый файл: подложенный заранее (и ссылка) — ошибка
        let mut f = guarded(
            std::fs::OpenOptions::new().write(true).create_new(true),
            false,
        )
        .open(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        #[cfg(test)]
        assert!(
            !CRASH_BEFORE_PUBLISH.get(),
            "тест: сбой до публикации {name}"
        );
        match publish {
            Publish::Replace => std::fs::rename(&tmp, &path),
            Publish::ReplaceRetry => zam_core::fsx::rename_retry(&tmp, &path, |_, _, _| {}),
            Publish::New => link_new(&tmp, &path, &body),
        }
    })();
    if res.is_err() || publish == Publish::New {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// [`Publish::New`]: `path` — жёсткая ссылка на готовый `tmp`; без жёстких ссылок —
/// `create_new` и `body` (не записано — созданный файл удаляется: пустой остался бы навсегда).
/// Переход на запасной путь — WARN (раунд 1 рецензии T3, Minor 1): гарантия «метка сразу с
/// телом» на такой файловой системе ослаблена, а метку берут один раз на задачу — шума нет.
fn link_new(tmp: &Path, path: &Path, body: &[u8]) -> io::Result<()> {
    match std::fs::hard_link(tmp, path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %path.display(),
                "жёсткая ссылка не создана: метка пишется create_new — упавший посреди записи \
                 процесс оставит пустую метку"
            );
            let mut f = guarded(
                std::fs::OpenOptions::new().write(true).create_new(true),
                false,
            )
            .open(path)?;
            let written = f.write_all(body).and_then(|()| f.sync_all());
            if written.is_err() {
                drop(f);
                let _ = std::fs::remove_file(path);
            }
            written
        }
    }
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

/// Путь-юнит помощника обновления службы `name` (`service install`, §5.1): первый из
/// [`crate::service::systemd::update_unit_paths`].
pub fn helper_path_unit(name: &str) -> PathBuf {
    let [path, ..] = crate::service::systemd::update_unit_paths(name);
    path
}

/// Причина режима консоли: обновить вручную или командой `zam-server update apply`.
pub const CONSOLE_REASON: &str = "сервер запущен не службой (консоль, NSSM и т. п.): обновите \
     вручную или командой zam-server update apply --to <версия> (раздел «Обновление» в \
     deploy/README-install.md)";

/// Как поставлен работающий сервер — для подсказок с командой `service install` (§5.1) и пути
/// описи отката в причине прерванной задачи: свой exe (его каталог — каталог установки), файл
/// конфигурации запуска (`--config`) и пользователь процесса (Linux; у службы systemd — её
/// `User=`). Неизвестное подставляется значением по умолчанию `service install`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setup {
    pub exe: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub user: Option<String>,
}

impl Setup {
    /// Работающий процесс: свой exe, файл конфигурации запуска `config`, пользователь процесса.
    pub fn running(config: Option<&Path>) -> Setup {
        Setup {
            exe: std::env::current_exe().ok(),
            config: config.map(Path::to_path_buf),
            user: super::fsowner::own_user(),
        }
    }

    /// Полная команда `service install` службы `name` (финальный обзор M8.9): все ключи явно, с
    /// теми же `--name`, `--user` (systemd) и `--config`, что у работающего процесса, — иначе
    /// повторный `service install` записал бы `User=zam` или отказал бы без своего конфига.
    /// Неизвестный конфиг — путь по умолчанию `service install` (systemd —
    /// `/etc/zeroaimemory/config.toml`, Windows — `config.toml` рядом с exe), неизвестный
    /// пользователь — `zam`. systemd — через `sudo`; служба Windows — из консоли администратора и
    /// «затем перезапустите службу» (режим и конфиг служба берёт при запуске). Пути с пробелами
    /// и особыми символами — в кавычках ([`quote_arg`]).
    pub fn install_command(&self, kind: ModeKind, name: &str) -> String {
        let windows = kind == ModeKind::Windows;
        let (exe, config) = self.exe_and_config(windows);
        let q = |p: &Path| quote_arg(&p.display().to_string(), windows);
        if windows {
            let exe = q(&exe);
            format!(
                "{exe} service install --name {name} --config {} (из консоли администратора), \
                 затем перезапустите службу: {exe} service stop --name {name} и {exe} service \
                 start --name {name}",
                q(&config)
            )
        } else {
            let user = self
                .user
                .clone()
                .unwrap_or_else(|| crate::service::DEFAULT_USER.to_string());
            format!(
                "sudo {} service install --name {name} --user {} --config {}",
                q(&exe),
                quote_arg(&user, false),
                q(&config)
            )
        }
    }

    /// Свой exe и файл конфигурации; неизвестные — значения по умолчанию `service install`
    /// (systemd — `/etc/zeroaimemory/config.toml`, Windows — `config.toml` рядом с exe).
    fn exe_and_config(&self, windows: bool) -> (PathBuf, PathBuf) {
        let exe = self.exe.clone().unwrap_or_else(|| {
            PathBuf::from(if windows {
                "zam-server.exe"
            } else {
                "zam-server"
            })
        });
        let config = self.config.clone().unwrap_or_else(|| {
            if windows {
                exe.parent().unwrap_or(Path::new("")).join("config.toml")
            } else {
                PathBuf::from("/etc/zeroaimemory/config.toml")
            }
        });
        (exe, config)
    }

    /// Команда доводки прерванного обновления (M8.10 §9.2.4) по режиму `kind` службы `service`:
    /// systemd — `sudo <exe> update apply --config <c> --service <имя> --recover --restart`,
    /// служба Windows — то же без `sudo`, из консоли администратора; консоль (и служба без
    /// имени) — `<exe> update apply --config <c> --no-service --recover` после остановки
    /// сервера. Пути — как у [`Self::install_command`].
    pub fn recover_command(&self, kind: ModeKind, service: Option<&str>) -> String {
        // консоль — по своей ОС; служба — по своему виду
        let windows = match kind {
            ModeKind::Windows => true,
            ModeKind::Systemd => false,
            ModeKind::Console => cfg!(windows),
        };
        let (exe, config) = self.exe_and_config(windows);
        let q = |p: &Path| quote_arg(&p.display().to_string(), windows);
        let head = format!("{} update apply --config {}", q(&exe), q(&config));
        match (kind, service) {
            (ModeKind::Systemd, Some(name)) => format!(
                "sudo {head} --service {} --recover --restart",
                quote_arg(name, false)
            ),
            (ModeKind::Windows, Some(name)) => format!(
                "{head} --service {} --recover --restart (из консоли администратора)",
                quote_arg(name, true)
            ),
            _ => format!("{head} --no-service --recover (после остановки сервера)"),
        }
    }

    /// Опись отката задачи с версией до обновления `from`: `<рабочий каталог
    /// помощника>/rollback-<from>/rollback.json` (`super::apply::work_dir`: Linux —
    /// `<каталог установки>/.update`, Windows — каталог обновления `update_dir`); каталог установки
    /// — каталог своего exe. Exe неизвестен — `None`.
    pub fn rollback_manifest(&self, update_dir: &Path, from: &str) -> Option<PathBuf> {
        let install = self.exe.as_deref()?.parent()?;
        Some(super::apply::rollback_manifest(
            &super::apply::work_dir(install, update_dir),
            from,
        ))
    }
}

/// Слово командной строки для подсказки человеку: без пробелов и особых символов — как есть;
/// иначе Linux — в одинарных кавычках (`'` внутри — `'\''`), Windows — в двойных.
pub fn quote_arg(s: &str, windows: bool) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || "/._-:+=@,".contains(c) || (windows && c == '\\'));
    if plain {
        s.to_string()
    } else if windows {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Срок кэша проверки прав Windows в [`detect_mode`] (M8.10 §10.2) **[решение исполнителя
/// M8.10]**.
pub const ACL_CACHE: std::time::Duration = std::time::Duration::from_secs(60);

/// Причина режима без кнопки по правам Windows (M8.10 §10.2–§10.3) службы `name`: установка
/// (каталог `setup.exe`), данные `cfg.data_dir`, конфигурация `setup.config`; итог — из кэша на
/// [`ACL_CACHE`] по этим путям. Нет exe или конфигурации — `None` (проверять нечего). Не
/// Windows — всегда `None`.
pub fn acl_reason(setup: &Setup, cfg: &crate::config::ServerConfig, name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        use std::time::Instant;
        type Entry = (Instant, (PathBuf, PathBuf, PathBuf, String), Option<String>);
        static CACHE: Mutex<Option<Entry>> = Mutex::new(None);
        let exe_dir = setup.exe.as_deref()?.parent()?.to_path_buf();
        let config = setup.config.clone()?;
        let key = (exe_dir, config, cfg.data_dir.clone(), name.to_string());
        let mut c = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, k, r)) = c.as_ref()
            && *k == key
            && at.elapsed() < ACL_CACHE
        {
            return r.clone();
        }
        let r = crate::service::lockdown::no_button_reason(&key.0, &key.1, cfg, name);
        *c = Some((Instant::now(), key, r.clone()));
        r
    }
    #[cfg(not(windows))]
    {
        let _ = (setup, cfg, name);
        None
    }
}

/// Режим запуска процесса `run` (§5.1); `setup` — для команды `service install` в причине,
/// `cfg` — каталог данных для проверки прав Windows ([`acl_reason`]). Проверяет окружение и
/// файлы при каждом вызове (права Windows — не чаще [`ACL_CACHE`]): помощник, поставленный
/// `service install` без перезапуска сервера, виден сразу. Служба Windows без файла
/// конфигурации (`setup.config` — `None`) — без кнопки: помощнику нужен `--config`; причина — с
/// полной командой `service install` ([`Setup::install_command`]); установка, данные или
/// конфигурация открыты на запись — без кнопки с причиной M8.10 §10.3.
pub fn detect_mode(run: &RunMode, setup: &Setup, cfg: &crate::config::ServerConfig) -> Mode {
    match run {
        RunMode::WindowsService { name } if setup.config.is_none() => Mode {
            kind: ModeKind::Windows,
            service: Some(name.clone()),
            can_apply: false,
            reason: Some(format!(
                "служба запущена без --config: выполните {}",
                setup.install_command(ModeKind::Windows, name)
            )),
        },
        RunMode::WindowsService { name } => {
            let reason = acl_reason(setup, cfg, name);
            Mode {
                kind: ModeKind::Windows,
                service: Some(name.clone()),
                can_apply: reason.is_none(),
                reason,
            }
        }
        RunMode::Console => systemd_mode(setup).unwrap_or_else(|| Mode {
            kind: ModeKind::Console,
            service: None,
            can_apply: false,
            reason: Some(CONSOLE_REASON.to_string()),
        }),
    }
}

/// Служба systemd: `INVOCATION_ID` и юнит `.service` из `/proc/self/cgroup` (как
/// `service::check_stop_timeout`); иначе `None`.
fn systemd_mode(setup: &Setup) -> Option<Mode> {
    std::env::var_os("INVOCATION_ID")?;
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let unit = crate::service::systemd::unit_from_cgroup(&cgroup)?;
    let name = unit.strip_suffix(".service")?.to_string();
    let helper = helper_path_unit(&name).is_file();
    let reason = (!helper).then(|| systemd_reason(&name, setup));
    Some(Mode {
        kind: ModeKind::Systemd,
        service: Some(name),
        can_apply: helper,
        reason,
    })
}

/// Причина режима службы systemd `name` без помощника обновления.
fn systemd_reason(name: &str, setup: &Setup) -> String {
    format!(
        "служба systemd {name} поставлена без помощника обновления (до 0.0.33): выполните один \
         раз: {}",
        setup.install_command(ModeKind::Systemd, name)
    )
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

/// Имя состояния, как в `status.json` (`snake_case`, `rolling_back`); одно на сервер и помощника.
pub fn state_name(s: JobState) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{s:?}"))
}

/// Подсказка причины [`Stale::NotPickedUp`]: служба systemd — путь-юнит помощника и полная
/// команда его установки ([`Setup::install_command`]); прочее (служба Windows и др.) — журнал
/// помощника.
fn pickup_hint(mode: &Mode, setup: &Setup, dir: &Path) -> String {
    match (mode.kind, mode.service.as_deref()) {
        (ModeKind::Systemd, Some(name)) => {
            let [path_unit, ..] = crate::service::systemd::update_unit_names(name);
            format!(
                "проверьте systemctl status {path_unit} и выполните {}",
                setup.install_command(ModeKind::Systemd, name)
            )
        }
        _ => format!("см. {}", dir.join(LOG_FILE).display()),
    }
}

/// Снимает зависшую задачу ([`stale`] на `now`): `status.json` — `failed` с причиной (подсказка
/// по режиму `mode` и установке `setup`; шаг, на котором замена файлов могла начаться
/// (`installing`, `starting`, `rolling_back`), — с путём описи отката). У [`Stale::NotPickedUp`]
/// файл запроса удаляется **до** записи итога: файла уже нет — помощник взял запрос только что,
/// задача не снимается. Итог — новый ход задачи либо прежний (не зависла или итог не записан —
/// WARN). Аудит итога — у вызывающего ([`audit_result`]). Вызывающий на сервере держит замок
/// начала задачи (`AppState::update_apply`): снятие не перепишет задачу, начатую одновременно.
pub fn expire_stale(
    dir: &Path,
    status: JobStatus,
    mode: &Mode,
    setup: &Setup,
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
                pickup_hint(mode, setup, dir)
            )
        }
        Stale::Silent => {
            let replacing = matches!(
                status.state,
                JobState::Installing | JobState::Starting | JobState::RollingBack
            );
            let manifest = replacing
                .then(|| setup.rollback_manifest(dir, &status.from))
                .flatten()
                .map(|m| {
                    format!(
                        "; замена файлов могла начаться — прежние файлы и их опись: {}",
                        m.display()
                    )
                })
                .unwrap_or_default();
            // M8.10 §9.2.4: помощник мог погибнуть посреди замены — команда доводки
            format!(
                "задача обновления прервана: помощник не сообщал о ходе с {}; проверьте службу и \
                 {}{manifest}; если обновление прервано посреди замены файлов — доведите его: {}",
                status.updated_at,
                dir.join(LOG_FILE).display(),
                setup.recover_command(mode.kind, mode.service.as_deref())
            )
        }
    };
    let failed = JobStatus {
        state: JobState::Failed,
        updated_at: fmt_ts(now),
        error: Some(error),
        ..status.clone()
    };
    expire_to(dir, status, failed, "задача обновления зависла")
}

/// Шаги задачи при старте сервера (см. модуль): брошенная копия (`backup`) — `failed`; зависшая
/// задача ([`expire_stale`]; `mode` и `setup` — для подсказки) — `failed`; итог, ещё не
/// записанный в аудит, — `server.update.result` и метка. Сбои — WARN, старт не прерывают.
pub async fn boot(
    dir: &Path,
    system: &SystemStore,
    mode: &Mode,
    setup: &Setup,
    start_timeout_s: u64,
) {
    let Some(mut status) = read_status(dir) else {
        return;
    };
    let now = zam_store::time::now();
    if status.state == JobState::Backup {
        let failed = JobStatus {
            state: JobState::Failed,
            updated_at: fmt_ts(now),
            error: Some(
                "копия перед обновлением прервана: сервер перезапущен во время копии; обновление \
                 не начато"
                    .into(),
            ),
            ..status.clone()
        };
        status = expire_to(
            dir,
            status,
            failed,
            "задача обновления: копия брошена при старте",
        );
        if status.state == JobState::Backup {
            return;
        }
    }
    let status = expire_stale(dir, status, mode, setup, start_timeout_s, now);
    sweep_audit_tmp(dir, now);
    // повтор `pending` — только здесь: опрос страницы мог застать аудит, идущий в этом же процессе
    if let Some(claim) = claim_audit(dir, &status, true, now) {
        write_claimed(system, &status, claim).await;
    }
}

/// Уборка временных файлов меток аудита `.audited-<задача>.<n>.tmp` (раунд 1 рецензии T3,
/// Minor 3): процесс, упавший между записью и публикацией, оставляет такой файл навсегда (уборка
/// меток берёт только `audited-`). Удаляются только старше [`PENDING_RETRY_MIN`] мин на `now`:
/// запись метки столько не длится — записываемый сейчас файл не трогается. Сбои — без ошибки.
fn sweep_audit_tmp(dir: &Path, now: Timestamp) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let limit = std::time::Duration::from_secs(u64::try_from(PENDING_RETRY_MIN).unwrap_or(0) * 60);
    let now = std::time::SystemTime::from(now);
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !(n.starts_with(&format!(".{AUDITED_PREFIX}")) && n.ends_with(".tmp")) {
            continue;
        }
        let old = e
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > limit);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Задача `backup`, а копия в этом процессе не идёт (`copy_running` — замок копий занят) дольше
/// [`BACKUP_IDLE_S`] с от `updated_at` задачи и конца последней копии процесса (`last_finished`)
/// — копию бросила задача, упавшая на сервере: `failed` «копия перед обновлением прервана»
/// (M8.10 §11, D23). Итог — новый ход задачи либо прежний (не брошена или итог не записан —
/// WARN). Аудит итога — у вызывающего. Вызывающий держит замок начала задачи.
pub fn expire_backup(
    dir: &Path,
    status: JobStatus,
    copy_running: bool,
    last_finished: Option<Timestamp>,
    now: Timestamp,
) -> JobStatus {
    if status.state != JobState::Backup || copy_running {
        return status;
    }
    let quiet_from = [parse_ts(&status.updated_at).ok(), last_finished]
        .into_iter()
        .flatten()
        .max();
    let Some(from) = quiet_from else {
        return status;
    };
    if now.duration_since(from) <= SignedDuration::from_secs(BACKUP_IDLE_S) {
        return status;
    }
    let error = format!(
        "копия перед обновлением прервана: копия не идёт дольше {} мин; обновление не начато",
        BACKUP_IDLE_S / 60
    );
    let failed = JobStatus {
        state: JobState::Failed,
        updated_at: fmt_ts(now),
        error: Some(error),
        ..status.clone()
    };
    expire_to(dir, status, failed, "задача обновления: копия брошена")
}

/// Аудит `server.update.result {from, to, state, error, backup}` итоговой задачи (`backup` — имя
/// копии перед обновлением или `null`) — ровно один раз: задача не итоговая или уже записана —
/// ничего ([`claim_audit`] без повтора `pending`, затем [`write_claimed`]).
///
/// Зовётся при старте ([`boot`]) и при каждом `GET /admin/update`: помощник пишет `done` уже
/// после того, как новый сервер ответил на `/health`, — при старте нового сервера задача ещё
/// `starting`, её итог записывает опрос страницы (или следующий старт).
pub async fn audit_result(dir: &Path, system: &SystemStore, status: &JobStatus) {
    let (d, s) = (dir.to_path_buf(), status.clone());
    let now = zam_store::time::now();
    let claim = match tokio::task::spawn_blocking(move || claim_audit(&d, &s, false, now)).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "метка аудита итога обновления не проверена");
            None
        }
    };
    if let Some(claim) = claim {
        write_claimed(system, status, claim).await;
    }
}

/// Метка аудита итога (`audited-<задача>`, M8.10 §11, D12).
#[derive(Debug, Serialize, Deserialize)]
struct AuditMark {
    state: MarkState,
    at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MarkState {
    /// Аудит начат: метка поставлена, запись ещё не подтверждена.
    Pending,
    /// `server.update.result` записан.
    Done,
}

/// Что метка говорит об аудите задачи.
enum Marked {
    /// Метки нет.
    Free,
    /// `pending` с этого момента.
    Pending(Timestamp),
    /// Записано: `done`, а также пустая, не JSON, неизвестное состояние или время (метки 0.0.33
    /// — пустой файл, M8.10 F26) и метка, которую не прочитать.
    Done,
}

fn read_mark(path: &Path) -> Marked {
    let bytes = match read_small(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Marked::Free,
        Err(_) => return Marked::Done,
    };
    match serde_json::from_slice::<AuditMark>(&bytes) {
        Ok(AuditMark {
            state: MarkState::Pending,
            at,
        }) => parse_ts(&at).map_or(Marked::Done, Marked::Pending),
        _ => Marked::Done,
    }
}

/// Право записать итог задачи в аудит ([`claim_audit`]): метка `pending` поставлена; итог —
/// [`AuditClaim::done`] или [`AuditClaim::release`].
#[derive(Debug)]
pub struct AuditClaim {
    dir: PathBuf,
    name: String,
}

impl AuditClaim {
    /// Аудит записан: метка — `done` (атомарно); удаляются метки только задач старше своей
    /// (порядок id — порядок создания, M8.10 §11, D19): метку новой задачи, итог которой пишется
    /// одновременно, уборка не трогает.
    pub fn done(self) {
        let mark = AuditMark {
            state: MarkState::Done,
            at: fmt_ts(zam_store::time::now()),
        };
        if let Err(e) = write_json(&self.dir, &self.name, &mark) {
            tracing::warn!(error = %e, "метка аудита итога обновления не отмечена done");
        }
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(AUDITED_PREFIX) && n < self.name {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Аудит не записан: метка снимается — повтор при следующем вызове.
    pub fn release(self) {
        let _ = std::fs::remove_file(self.dir.join(&self.name));
    }
}

/// Блокирующая часть [`audit_result`]: итоговую задачу `status` нужно записать в аудит — метка
/// `pending` поставлена этим вызовом (только новый файл, [`Publish::New`] — одновременные вызовы
/// берут её один раз). Метка `done` или неразборная — ничего; `pending` — только при
/// `retry_pending` (старт сервера) и старше [`PENDING_RETRY_MIN`] мин на `now`. Метку не создать
/// — WARN, ничего (иначе — повтор на каждом опросе). Метка появляется сразу с телом (жёсткая
/// ссылка на записанный временный файл): упавший посреди записи процесс не оставляет пустой
/// метки, которая читалась бы как «записано» (раунд 1 рецензии T3, Minor 2) — при жёстких
/// ссылках; без них — см. [`Publish::New`] (переход на запасной путь — WARN).
pub fn claim_audit(
    dir: &Path,
    status: &JobStatus,
    retry_pending: bool,
    now: Timestamp,
) -> Option<AuditClaim> {
    if !status.state.terminal() {
        return None;
    }
    let name = audited_marker(&status.job);
    let path = dir.join(&name);
    let pending = AuditMark {
        state: MarkState::Pending,
        at: fmt_ts(now),
    };
    let claim = || AuditClaim {
        dir: dir.to_path_buf(),
        name: name.clone(),
    };
    match read_mark(&path) {
        Marked::Done => None,
        Marked::Pending(at) => {
            let old = now.duration_since(at) > SignedDuration::from_mins(PENDING_RETRY_MIN);
            if !(retry_pending && old) {
                return None;
            }
            tracing::warn!(job = %status.job, "аудит итога обновления не подтверждён прежним процессом — повтор");
            match write_json(dir, &name, &pending) {
                Ok(()) => Some(claim()),
                Err(e) => {
                    tracing::warn!(error = %e, "метка аудита итога обновления не записана");
                    None
                }
            }
        }
        Marked::Free => match write_json_with(dir, &name, &pending, Publish::New) {
            Ok(()) => Some(claim()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
            Err(e) => {
                tracing::warn!(error = %e, "метка аудита итога обновления не записана: аудит отложен");
                None
            }
        },
    }
}

/// Запись `server.update.result` по метке `claim` ([`claim_audit`]): успех — метка `done`, сбой —
/// метка снимается (WARN). Файлы меток — в блокирующем потоке. Обработчик запроса зовёт
/// [`claim_audit`] и её не сам, а в задаче tokio (`tokio::spawn`): обработчик, снятый обрывом
/// соединения, бросил бы метку `pending` до перезапуска (раунд 1 рецензии T3, Minor 1).
pub async fn write_claimed(system: &SystemStore, status: &JobStatus, claim: AuditClaim) {
    let details = json!({
        "from": status.from,
        "to": status.to,
        "state": status.state,
        "error": status.error,
        "backup": status.backup,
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
        let _ = tokio::task::spawn_blocking(move || claim.release()).await;
        return;
    }
    let _ = tokio::task::spawn_blocking(move || claim.done()).await;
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
    spawn_helper_from(
        &std::env::current_exe()?,
        dir,
        config,
        service,
        &["--request"],
    )
}

/// Доводка прерванного обновления сторожем службы Windows (M8.10 §9.2.6): тот же запуск, что
/// у [`spawn_helper`], с ключами `--recover --restart` вместо `--request`.
#[cfg(windows)]
pub fn spawn_recover(dir: &Path, config: &Path, service: &str) -> io::Result<()> {
    spawn_helper_from(
        &std::env::current_exe()?,
        dir,
        config,
        service,
        &["--recover", "--restart"],
    )
}

/// [`spawn_helper`] с копией `exe` (тест — безвредный системный exe вместо самого теста) и
/// аргументами режима помощника `mode_args` после общих (`--request`; M8.10 F21 — общий запуск
/// для других режимов). Прежний `bin` занят (помощник ещё работает: Windows не удаляет открытый
/// exe, [`helper_busy`]) — ошибка с текстом для человека (M8.10 §11, D16), ошибка ОС — в WARN;
/// прочий отказ удалить `bin` — с путём и исходным текстом ОС.
#[cfg(windows)]
pub(crate) fn spawn_helper_from(
    exe: &Path,
    dir: &Path,
    config: &Path,
    service: &str,
    mode_args: &[&str],
) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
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
    let helper = bin.join("zam-server.exe");
    match std::fs::remove_dir_all(&bin) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) if helper_busy(&e, &helper) => {
            tracing::warn!(error = %e, bin = %bin.display(), "помощник обновления: прежний каталог bin занят");
            return Err(io::Error::new(
                e.kind(),
                format!(
                    "прежний помощник ещё работает ({} занят); дождитесь его итога",
                    bin.display()
                ),
            ));
        }
        Err(e) => {
            return Err(io::Error::new(
                e.kind(),
                format!("прежний каталог помощника {} не удалён: {e}", bin.display()),
            ));
        }
    }
    crate::vault::acl::create_private_dir(&bin)?;
    std::fs::copy(exe, &helper)?;
    let spawn = |flags: u32| {
        Command::new(&helper)
            .args(["update", "apply", "--config"])
            .arg(config)
            .arg("--service")
            .arg(service)
            .arg("--install-dir")
            .arg(install)
            .args(mode_args)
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

/// Код Windows `ERROR_ACCESS_DENIED`.
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;
/// Код Windows `ERROR_SHARING_VIOLATION`.
#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;

/// Отказ `e` удалить каталог `bin` — занятость прежним помощником (раунд 1 рецензии T3, Minor 4;
/// коды — пробой на Windows 11): файл в `bin` открыт другим процессом без общего удаления —
/// `ERROR_SHARING_VIOLATION` (32); exe работающего процесса Windows не удаляет с
/// `ERROR_ACCESS_DENIED` (5), но тот же код даёт и запрет DACL — поэтому 5 — занятость, только
/// если exe помощника `helper` не открыть на запись с кодом 32 (образ работающего процесса;
/// при запрете DACL — снова 5) **[решение исполнителя M8.10]**. Прочее — не занятость.
#[cfg(windows)]
fn helper_busy(e: &io::Error, helper: &Path) -> bool {
    match e.raw_os_error() {
        Some(ERROR_SHARING_VIOLATION) => true,
        Some(ERROR_ACCESS_DENIED) => std::fs::OpenOptions::new()
            .write(true)
            .open(helper)
            .is_err_and(|w| w.raw_os_error() == Some(ERROR_SHARING_VIOLATION)),
        _ => false,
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
            backup: None,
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

    /// Установка сервера в тестах подсказок: exe в каталоге с пробелом, свой конфиг и
    /// пользователь службы.
    fn setup() -> Setup {
        Setup {
            exe: Some(PathBuf::from("/opt/zam dir/zam-server")),
            config: Some(PathBuf::from("/etc/zam/config.toml")),
            user: Some("zamsvc".into()),
        }
    }

    /// Финальный обзор M8.9: команда `service install` в подсказках — полная (`--name`, `--user`,
    /// `--config` явно, пути в кавычках); неизвестное — значения по умолчанию `service install`;
    /// служба Windows — без `--user`, из консоли администратора и с перезапуском службы.
    #[test]
    fn install_command_is_complete() {
        assert_eq!(
            setup().install_command(ModeKind::Systemd, "zam-x"),
            "sudo '/opt/zam dir/zam-server' service install --name zam-x --user zamsvc --config \
             /etc/zam/config.toml"
        );
        assert_eq!(
            Setup::default().install_command(ModeKind::Systemd, crate::service::DEFAULT_NAME),
            "sudo zam-server service install --name zam-server --user zam --config \
             /etc/zeroaimemory/config.toml"
        );
        let win = Setup {
            exe: Some(PathBuf::from(r"C:\Program Files\ZAM\zam-server.exe")),
            config: None,
            user: None,
        };
        let w = win.install_command(ModeKind::Windows, "zam-x");
        let exe = r#""C:\Program Files\ZAM\zam-server.exe""#;
        // конфиг по умолчанию — рядом с exe (разбор пути — по правилам ОС теста)
        let beside = win
            .exe
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""));
        let cfg = quote_arg(&beside.join("config.toml").display().to_string(), true);
        assert!(
            w.starts_with(&format!(
                "{exe} service install --name zam-x --config {cfg} (из консоли администратора)"
            )),
            "{w}"
        );
        assert!(
            w.ends_with(&format!(
                "затем перезапустите службу: {exe} service stop --name zam-x и {exe} service \
                 start --name zam-x"
            )),
            "{w}"
        );
        assert!(!w.contains("--user") && !w.contains("sudo"), "{w}");
        // кавычки — только там, где нужны
        assert_eq!(
            quote_arg("/opt/zam/zam-server", false),
            "/opt/zam/zam-server"
        );
        assert_eq!(quote_arg("/srv/it's", false), r"'/srv/it'\''s'");
        assert_eq!(
            quote_arg(r"C:\zam\config.toml", true),
            r"C:\zam\config.toml"
        );
        assert_eq!(quote_arg("", false), "''");
    }

    /// Снятие зависшей задачи: `failed` с причиной и подсказкой по режиму (полная команда
    /// `service install`), файл запроса удалён; шаг, на котором замена файлов могла начаться, — с
    /// путём описи отката; не зависшая — без изменений и без записи.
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
        let setup = setup();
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
        assert_eq!(
            expire_stale(&d, fresh.clone(), &systemd, &setup, 900, now),
            fresh
        );
        assert!(read_status(&d).is_none());
        assert!(d.join(REQUEST_FILE).exists());
        // (a) служба systemd — путь-юнит и полная команда установки помощника
        let old = job_at(Requested, AT);
        write_status(&d, &old).unwrap();
        let got = expire_stale(&d, old.clone(), &systemd, &setup, 900, now);
        assert_eq!(got.state, Failed);
        assert_eq!(got.updated_at, "2026-12-03T10:11:00.000000Z");
        let e = got.error.clone().unwrap();
        assert!(
            e.starts_with("помощник обновления не взял запрос за 10 мин: "),
            "{e}"
        );
        assert!(
            e.contains("systemctl status zam-x-update.path")
                && e.ends_with(&setup.install_command(ModeKind::Systemd, "zam-x")),
            "{e}"
        );
        assert!(!d.join(REQUEST_FILE).exists());
        assert_eq!(read_status(&d).unwrap(), got);
        // (a) служба Windows — журнал помощника; снимается ход, прочитанный с диска (раунд 1
        // рецензии T5: сравнение с подменой)
        write_request(&d, &req).unwrap();
        write_status(&d, &old).unwrap();
        let e = expire_stale(&d, old, &svc(ModeKind::Windows, "zam-x"), &setup, 900, now)
            .error
            .unwrap();
        assert!(e.ends_with(&format!("см. {log}")), "{e}");
        assert!(!d.join(REQUEST_FILE).exists());
        // (b) шаг помощника без хода: до замены файлов — без описи отката
        let late = ts("2026-12-03T13:01:01Z");
        write_status(&d, &job_at(Downloading, AT)).unwrap();
        let got = expire_stale(&d, job_at(Downloading, AT), &systemd, &setup, 60, late);
        assert_eq!(got.state, Failed);
        let recover = setup.recover_command(ModeKind::Systemd, Some("zam-x"));
        assert_eq!(
            got.error.unwrap(),
            format!(
                "задача обновления прервана: помощник не сообщал о ходе с {AT}; проверьте службу \
                 и {log}; если обновление прервано посреди замены файлов — доведите его: \
                 {recover}"
            )
        );
        assert_eq!(read_status(&d).unwrap().state, Failed);
        // замена файлов могла начаться — путь описи отката `rollback-<from>/rollback.json`
        let manifest = setup.rollback_manifest(&d, "0.0.33").unwrap();
        assert!(manifest.ends_with(Path::new("rollback-0.0.33").join("rollback.json")));
        for s in [Installing, Starting, RollingBack] {
            write_status(&d, &job_at(s, AT)).unwrap();
            let e = expire_stale(&d, job_at(s, AT), &systemd, &setup, 60, late)
                .error
                .unwrap();
            assert!(
                e.contains(&format!(
                    "; замена файлов могла начаться — прежние файлы и их опись: {}; ",
                    manifest.display()
                )),
                "{s:?}: {e}"
            );
        }
        // exe неизвестен — без описи
        assert_eq!(Setup::default().rollback_manifest(&d, "0.0.33"), None);
    }

    /// M8.10 §9.2.4: причина зависшей задачи (`Silent`) дополняется командой доводки по режиму:
    /// systemd — через `sudo` с `--service <имя> --recover --restart`, служба Windows — из
    /// консоли администратора, консоль — `--no-service --recover` после остановки сервера.
    #[test]
    fn expire_stale_reason_has_recover_command() {
        let d = crate::test_util::dir_in_target("update-expire-recover");
        let late = ts("2026-12-03T13:01:01Z");
        let setup = setup();
        let mode = |kind, service: Option<&str>| Mode {
            kind,
            service: service.map(str::to_string),
            can_apply: kind != ModeKind::Console,
            reason: None,
        };
        let head = |windows: bool| {
            let (exe, config) = setup.exe_and_config(windows);
            let q = |p: &Path| quote_arg(&p.display().to_string(), windows);
            format!("{} update apply --config {}", q(&exe), q(&config))
        };
        assert!(head(false).starts_with("'/opt/zam dir/zam-server' update apply"));
        for (m, want) in [
            (
                mode(ModeKind::Systemd, Some("zam-x")),
                format!("sudo {} --service zam-x --recover --restart", head(false)),
            ),
            (
                mode(ModeKind::Windows, Some("zam-x")),
                format!(
                    "{} --service zam-x --recover --restart (из консоли администратора)",
                    head(true)
                ),
            ),
            (
                mode(ModeKind::Console, None),
                format!(
                    "{} --no-service --recover (после остановки сервера)",
                    head(cfg!(windows))
                ),
            ),
        ] {
            // снимается ход, прочитанный с диска (раунд 1 рецензии T5: сравнение с подменой)
            write_status(&d, &job_at(Installing, AT)).unwrap();
            let e = expire_stale(&d, job_at(Installing, AT), &m, &setup, 60, late)
                .error
                .unwrap();
            assert!(
                e.ends_with(&format!(
                    "; если обновление прервано посреди замены файлов — доведите его: {want}"
                )),
                "{e}"
            );
            assert!(e.contains("--recover"), "{e}");
        }
    }

    /// Раунд 1 рецензии T3, Minor 3: брошенные временные файлы меток аудита старше
    /// `PENDING_RETRY_MIN` удаляются при старте, свежие (запись идёт) и прочие файлы — нет.
    #[test]
    fn audit_tmp_swept_by_age() {
        let d = crate::test_util::dir_in_target("update-audit-tmp-sweep");
        let now = ts("2026-12-03T10:30:00Z");
        let at = |s: &str| std::time::SystemTime::from(ts(s));
        let files = [
            (".audited-j1.00ab.tmp", "2026-12-03T10:00:00Z", false),
            (".audited-j2.00cd.tmp", "2026-12-03T10:25:00Z", true),
            ("audited-j1", "2026-12-03T10:00:00Z", true),
            (".status.json.00ef.tmp", "2026-12-03T10:00:00Z", true),
        ];
        for (name, mtime, _) in files {
            let p = d.join(name);
            std::fs::write(&p, b"{}").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(at(mtime))
                .unwrap();
        }
        sweep_audit_tmp(&d, now);
        for (name, _, kept) in files {
            assert_eq!(d.join(name).exists(), kept, "{name}");
        }
        sweep_audit_tmp(&d.join("нет"), now);
    }

    /// Итог задачи пишется так же, как ход (с повтором `rename` на занятость — Windows).
    #[test]
    fn final_status_written() {
        let d = crate::test_util::dir_in_target("update-final-status");
        let mut s = sample_status();
        s.state = Done;
        s.backup = Some("2026-12-03_100000-1".into());
        write_final_status(&d, &s).unwrap();
        assert_eq!(read_status(&d), Some(s));
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != STATUS_LOCK_FILE)
            .collect();
        assert_eq!(names, [STATUS_FILE], "{names:?}");
    }

    /// S7: недоверенная строка в журнал и терминал — без управляющих, невидимых и символов
    /// направления письма, не длиннее [`SHOWN_MAX`] символов.
    #[test]
    fn shown_strips_controls_and_bidi() {
        assert_eq!(shown("0.0.34"), "0.0.34");
        assert_eq!(
            shown("0.0.34\n2026-12-04 done: подделка\r\u{1b}[2J"),
            "0.0.342026-12-04 done: подделка[2J"
        );
        assert_eq!(shown("evil\u{202E}gpj.exe\u{200B}\u{2066}"), "evilgpj.exe");
        assert_eq!(shown(&"я".repeat(SHOWN_MAX)), "я".repeat(SHOWN_MAX));
        let long = shown(&format!("{}x\n", "я".repeat(SHOWN_MAX)));
        assert_eq!(long, format!("{}…", "я".repeat(SHOWN_MAX)));
        // вырезанные символы не считаются в предел
        let padded = format!("{}{}", "\u{7}".repeat(500), "a".repeat(SHOWN_MAX));
        assert_eq!(shown(&padded), "a".repeat(SHOWN_MAX));
        assert_eq!(shown(""), "");
    }

    /// S6: поле `backup` — только если есть; старый `status.json` без него читается.
    #[test]
    fn backup_field_optional() {
        let s = sample_status();
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("backup").is_none(), "{v}");
        let back: JobStatus = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);
        let with = JobStatus {
            backup: Some("2026-12-03_100000".into()),
            ..s
        };
        let v = serde_json::to_value(&with).unwrap();
        assert_eq!(v["backup"], "2026-12-03_100000");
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
        spawn_helper_from(
            &src,
            &d,
            Path::new("C:\\zam\\config.toml"),
            "zam-test",
            &["--request"],
        )
        .unwrap();
        let copy = d.join("bin").join("zam-server.exe");
        assert_eq!(
            std::fs::metadata(&copy).unwrap().len(),
            std::fs::metadata(&src).unwrap().len()
        );
    }

    /// M8.10 §11, D16: прежний помощник ещё работает — файл в `<dir>\bin` открыт без общего
    /// доступа (`ERROR_SHARING_VIOLATION`, 32; работающий exe — `running_helper_bin_text`):
    /// новый помощник не запускается, причина — человеческим текстом с путём `bin`, а не ошибкой
    /// ОС; файл не тронут.
    #[cfg(windows)]
    #[test]
    fn busy_helper_bin_text() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = crate::test_util::dir_in_target("update-helper-busy");
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let held = bin.join("zam-server.exe");
        std::fs::write(&held, b"old helper").unwrap();
        let open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&held)
            .unwrap();
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let src = PathBuf::from(root).join("System32").join("whoami.exe");
        let e = spawn_helper_from(
            &src,
            &d,
            Path::new("C:\\zam\\config.toml"),
            "zam-test",
            &["--request"],
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "прежний помощник ещё работает ({} занят); дождитесь его итога",
                bin.display()
            )
        );
        drop(open);
        assert_eq!(std::fs::read(&held).unwrap(), b"old helper");
    }

    /// Процесс теста, снимаемый при выходе из области (и при панике).
    #[cfg(windows)]
    struct Killed(std::process::Child);

    #[cfg(windows)]
    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// D16 с настоящим процессом (раунд 1 рецензии T3, Minor 4): exe работающего помощника
    /// Windows не удаляет с `ERROR_ACCESS_DENIED` (5), а не 32, как у открытого файла, — текст
    /// тот же. Вместо помощника — копия `PING.EXE` (живёт ~30 с; снимается после проверки).
    #[cfg(windows)]
    #[test]
    fn running_helper_bin_text() {
        let d = crate::test_util::dir_in_target("update-helper-running");
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let old = bin.join("zam-server.exe");
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let sys32 = PathBuf::from(root).join("System32");
        std::fs::copy(sys32.join("PING.EXE"), &old).unwrap();
        let running = Killed(
            std::process::Command::new(&old)
                .args(["-n", "30", "127.0.0.1"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        // код ОС — тот, ради которого проверка: работающий exe не удаляется с кодом 5
        assert_eq!(
            std::fs::remove_file(&old).unwrap_err().raw_os_error(),
            Some(ERROR_ACCESS_DENIED)
        );
        let e = spawn_helper_from(
            &sys32.join("whoami.exe"),
            &d,
            Path::new("C:\\zam\\config.toml"),
            "zam-test",
            &["--request"],
        )
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "прежний помощник ещё работает ({} занят); дождитесь его итога",
                bin.display()
            )
        );
        drop(running);
        assert!(old.exists(), "exe прежнего помощника не тронут");
    }

    /// Отказ удалить `bin` не от занятости (раунд 1 рецензии T3, Minor 4): DACL запрещает
    /// удаление (тот же `ERROR_ACCESS_DENIED`, 5, что у работающего exe), помощник не запущен —
    /// ошибка с путём и исходным текстом ОС, а не «прежний помощник ещё работает». Запрет
    /// снимается и при панике.
    #[cfg(windows)]
    #[test]
    fn bin_denied_keeps_os_error() {
        /// `icacls <путь> <аргументы>`: успех — иначе паника.
        fn icacls(path: &Path, args: &[&str]) {
            let st = std::process::Command::new("icacls")
                .arg(path)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(st.success(), "icacls {} {args:?}: {st}", path.display());
        }
        /// Снимает запреты «Все» с путей (каталог — первым).
        struct Undeny(Vec<PathBuf>);
        impl Drop for Undeny {
            fn drop(&mut self) {
                for p in &self.0 {
                    let _ = std::process::Command::new("icacls")
                        .arg(p)
                        .args(["/remove:d", "*S-1-1-0"])
                        .stdout(std::process::Stdio::null())
                        .status();
                }
            }
        }
        let d = crate::test_util::dir_in_target("update-helper-denied");
        let bin = d.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let old = bin.join("zam-server.exe");
        std::fs::write(&old, b"old helper").unwrap();
        let _undo = Undeny(vec![bin.clone(), old.clone()]);
        // «Все»: удалять файл и удалять в каталоге запрещено
        icacls(&old, &["/deny", "*S-1-1-0:(D)"]);
        icacls(&bin, &["/deny", "*S-1-1-0:(DC)"]);
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let src = PathBuf::from(root).join("System32").join("whoami.exe");
        let e = spawn_helper_from(
            &src,
            &d,
            Path::new("C:\\zam\\config.toml"),
            "zam-test",
            &["--request"],
        )
        .unwrap_err();
        let t = e.to_string();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{t}");
        let head = format!("прежний каталог помощника {} не удалён: ", bin.display());
        assert!(t.starts_with(&head), "{t}");
        assert!(t.ends_with("(os error 5)"), "{t}");
    }

    /// Метка аудита итога задачи `job` в каталоге `d`: её JSON (`None` — метки нет).
    fn marker_of(d: &Path, job: &str) -> Option<serde_json::Value> {
        let raw = std::fs::read(d.join(audited_marker(job))).ok()?;
        Some(serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null))
    }

    /// Хранилище аудита в каталоге `d` и записи `server.update.result` по задаче `job`.
    async fn results(sys: &SystemStore, job: &str) -> usize {
        sys.list_audit(100, None)
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.action == "server.update.result" && r.target.as_deref() == Some(job))
            .count()
    }

    /// Итоговая задача `job` (`done`).
    fn done_job(job: &str) -> JobStatus {
        JobStatus {
            job: job.into(),
            state: Done,
            ..sample_status()
        }
    }

    /// M8.10 §11, D12 (и F26): метка — JSON `{state, at}`; `pending` ставится до записи аудита,
    /// `done` — после; `pending` — повтор только при старте и только старше 10 мин; пустая или
    /// не JSON метка (0.0.33) — `done`, повтора нет.
    #[tokio::test]
    async fn audit_marker_pending_done_and_boot_retry() {
        let d = crate::test_util::dir_in_target("update-audit-marker");
        let dd = zam_store::DataDir::open(&d.join("data")).unwrap();
        let sys = SystemStore::open(&dd).unwrap();
        let upd = d.join("update");
        let j = done_job("01JOBDONE0000000000000000A");
        write_status(&upd, &j).unwrap();
        // обычный аудит: одна запись, метка — done
        audit_result(&upd, &sys, &j).await;
        audit_result(&upd, &sys, &j).await;
        assert_eq!(results(&sys, &j.job).await, 1);
        let m = marker_of(&upd, &j.job).unwrap();
        assert_eq!(m["state"], "done", "{m}");
        assert!(parse_ts(m["at"].as_str().unwrap()).is_ok(), "{m}");

        // процесс упал между меткой и записью аудита: метка pending
        let k = done_job("01JOBPEND0000000000000000B");
        write_status(&upd, &k).unwrap();
        let pending = |at: Timestamp| {
            let body = json!({"state": "pending", "at": fmt_ts(at)}).to_string();
            std::fs::write(upd.join(audited_marker(&k.job)), body).unwrap();
        };
        let now = zam_store::time::now();
        // опрос страницы pending не повторяет: аудит, возможно, идёт в этом процессе
        pending(now - SignedDuration::from_mins(30));
        audit_result(&upd, &sys, &k).await;
        assert_eq!(results(&sys, &k.job).await, 0);
        // старт: pending моложе 10 мин — не повторяется
        let (mode, setup) = (
            Mode {
                kind: ModeKind::Console,
                service: None,
                can_apply: false,
                reason: None,
            },
            Setup::default(),
        );
        pending(now - SignedDuration::from_mins(9));
        boot(&upd, &sys, &mode, &setup, 900).await;
        assert_eq!(results(&sys, &k.job).await, 0);
        assert_eq!(marker_of(&upd, &k.job).unwrap()["state"], "pending");
        // старт: старше 10 мин — повтор, метка done; следующий старт — без записи
        pending(now - SignedDuration::from_mins(11));
        boot(&upd, &sys, &mode, &setup, 900).await;
        assert_eq!(results(&sys, &k.job).await, 1);
        assert_eq!(marker_of(&upd, &k.job).unwrap()["state"], "done");
        boot(&upd, &sys, &mode, &setup, 900).await;
        assert_eq!(results(&sys, &k.job).await, 1);

        // метки 0.0.33 — пустой файл; не JSON — тоже «записано»: повтора нет ни при старте, ни
        // в опросе
        for (i, body) in ["", "не json", "[1]"].into_iter().enumerate() {
            let old = done_job(&format!("01JOBOLD{i}00000000000000000C"));
            write_status(&upd, &old).unwrap();
            std::fs::write(upd.join(audited_marker(&old.job)), body).unwrap();
            boot(&upd, &sys, &mode, &setup, 900).await;
            audit_result(&upd, &sys, &old).await;
            assert_eq!(results(&sys, &old.job).await, 0, "{body:?}");
        }
    }

    /// Раунд 1 рецензии T3, Minor 2: метка аудита появляется сразу с телом. Процесс, упавший
    /// посреди её записи, не оставляет пустой метки (по F26 — «записано», итог потерян бы
    /// навсегда): метки нет, следующий вызов берёт право записи. Одновременные вызовы берут право
    /// один раз, и читатель ни разу не видит метку пустой или неполной.
    #[test]
    fn audit_marker_never_empty() {
        let d = crate::test_util::dir_in_target("update-audit-no-empty");
        let now = zam_store::time::now();
        let j = done_job("01JOBCRASH000000000000000D");
        CRASH_BEFORE_PUBLISH.set(true);
        let crashed = std::panic::catch_unwind(|| claim_audit(&d, &j, false, now));
        CRASH_BEFORE_PUBLISH.set(false);
        assert!(crashed.is_err(), "сбой до публикации не сработал");
        assert!(marker_of(&d, &j.job).is_none(), "пустой метки нет");
        let claim = claim_audit(&d, &j, false, now).expect("метки нет — право записи");
        assert_eq!(marker_of(&d, &j.job).unwrap()["state"], "pending");
        assert!(claim_audit(&d, &j, false, now).is_none());
        claim.done();
        assert_eq!(marker_of(&d, &j.job).unwrap()["state"], "done");

        // гонка: 4 вызова на задачу, читатель метки — всё время записи
        for i in 0..20 {
            let j = done_job(&format!("01JOBRACE{i:02}0000000000000000E"));
            let path = d.join(audited_marker(&j.job));
            let stop = std::sync::atomic::AtomicBool::new(false);
            let won = std::thread::scope(|s| {
                let reader = s.spawn(|| {
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Ok(b) = std::fs::read(&path) {
                            let m: serde_json::Value = serde_json::from_slice(&b)
                                .unwrap_or_else(|e| panic!("метка {b:?}: {e}"));
                            assert!(m["state"].is_string(), "{m}");
                        }
                    }
                });
                let claims: Vec<_> = (0..4)
                    .map(|_| s.spawn(|| claim_audit(&d, &j, false, now)))
                    .collect();
                let joined: Vec<_> = claims.into_iter().map(|c| c.join()).collect();
                // читатель останавливается до разбора итогов: паника вызова не вешает тест
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                assert!(reader.join().is_ok(), "читатель видел неполную метку");
                joined
                    .into_iter()
                    .filter_map(|c| c.unwrap())
                    .collect::<Vec<_>>()
            });
            assert_eq!(won.len(), 1, "право записи — одно ({i})");
            assert_eq!(marker_of(&d, &j.job).unwrap()["state"], "pending");
        }
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        // временный файл упавшего вызова остаётся (как у прочих файлов задачи), остальные удалены
        assert_eq!(left.len(), 1, "{left:?}");
    }

    /// M8.10 §11, D19: после записи итога удаляются только метки задач старше своей (порядок
    /// id — порядок создания): метка новой задачи, итог которой пишется одновременно, остаётся —
    /// второго `server.update.result` по ней нет.
    #[tokio::test]
    async fn audited_sweep_keeps_newer_jobs() {
        let d = crate::test_util::dir_in_target("update-audit-sweep");
        let dd = zam_store::DataDir::open(&d.join("data")).unwrap();
        let sys = SystemStore::open(&dd).unwrap();
        let upd = d.join("update");
        let (older, mid, newer) = (
            "01AAAAAAAAAAAAAAAAAAAAAAAA",
            "01BBBBBBBBBBBBBBBBBBBBBBBB",
            "01CCCCCCCCCCCCCCCCCCCCCCCC",
        );
        std::fs::create_dir_all(&upd).unwrap();
        for j in [older, newer] {
            let body = json!({"state": "done", "at": fmt_ts(zam_store::time::now())});
            std::fs::write(upd.join(audited_marker(j)), body.to_string()).unwrap();
        }
        audit_result(&upd, &sys, &done_job(mid)).await;
        assert_eq!(results(&sys, mid).await, 1);
        assert!(marker_of(&upd, older).is_none(), "старшая метка удалена");
        assert_eq!(marker_of(&upd, newer).unwrap()["state"], "done");
        assert_eq!(marker_of(&upd, mid).unwrap()["state"], "done");
        // итог новой задачи не пишется второй раз
        audit_result(&upd, &sys, &done_job(newer)).await;
        assert_eq!(results(&sys, newer).await, 0);
    }

    /// M8.10 §11, D23: задача `backup`, а копия в этом процессе не идёт дольше минуты (замок
    /// копий свободен) — `failed` «копия перед обновлением прервана»; копия идёт или кончилась
    /// меньше минуты назад — задача не трогается.
    #[test]
    fn expire_backup_when_copy_idle() {
        let d = crate::test_util::dir_in_target("update-expire-backup");
        let job = job_at(Backup, AT);
        let now = ts("2026-12-03T10:01:01Z");
        // копия идёт — не трогается, как бы давно ни было
        assert_eq!(expire_backup(&d, job.clone(), true, None, now), job);
        // копия кончилась 30 с назад — ещё нет
        let recent = Some(ts("2026-12-03T10:00:31Z"));
        assert_eq!(expire_backup(&d, job.clone(), false, recent, now), job);
        assert!(read_status(&d).is_none(), "ничего не записано");
        // ровно минута от начала — ещё нет
        let edge = ts("2026-12-03T10:01:00Z");
        assert_eq!(expire_backup(&d, job.clone(), false, None, edge), job);
        // копий в процессе не было, задача — дольше минуты (снимается ход, прочитанный с диска)
        write_status(&d, &job).unwrap();
        let got = expire_backup(&d, job.clone(), false, None, now);
        assert_eq!(got.state, Failed);
        assert_eq!(got.updated_at, "2026-12-03T10:01:01.000000Z");
        let e = got.error.clone().unwrap();
        assert!(e.starts_with("копия перед обновлением прервана"), "{e}");
        assert_eq!(read_status(&d), Some(got));
        // копия кончилась дольше минуты назад
        write_status(&d, &job).unwrap();
        let old = Some(ts("2026-12-03T10:00:00Z"));
        assert_eq!(
            expire_backup(&d, job.clone(), false, old, now).state,
            Failed
        );
        // не `backup` — не трогается
        let req = job_at(Requested, AT);
        assert_eq!(expire_backup(&d, req.clone(), false, None, now), req);
    }

    /// Раунд 1 рецензии T5 (гонка `touch`): зависшая задача снимается, только если на диске всё
    /// ещё тот ход, по которому её сочли зависшей. Ход, записанный помощником после чтения, не
    /// затирается: сравнение с подменой под замком `status.json`; итог — ход на диске.
    #[test]
    fn expire_keeps_status_changed_since_read() {
        let d = crate::test_util::dir_in_target("update-expire-cas");
        let mode = Mode {
            kind: ModeKind::Systemd,
            service: Some("zam-x".into()),
            can_apply: true,
            reason: None,
        };
        let late = ts("2026-12-03T13:01:01Z");
        // помощник молчал, но после чтения сервером записал ход
        let stale = job_at(Installing, AT);
        let touched = job_at(Installing, "2026-12-03T13:01:00.000000Z");
        write_status(&d, &touched).unwrap();
        let got = expire_stale(&d, stale, &mode, &setup(), 60, late);
        assert_eq!(read_status(&d), Some(touched.clone()), "ход не затёрт");
        assert_eq!(got, touched);
        // копия перед обновлением: то же
        let idle = job_at(Backup, AT);
        let moved = job_at(Backup, "2026-12-03T13:01:00.000000Z");
        write_status(&d, &moved).unwrap();
        let got = expire_backup(&d, idle, false, None, late);
        assert_eq!(read_status(&d), Some(moved.clone()), "ход не затёрт");
        assert_eq!(got, moved);
        // на диске тот же ход — снимается
        let stale = job_at(Installing, AT);
        write_status(&d, &stale).unwrap();
        let got = expire_stale(&d, stale, &mode, &setup(), 60, late);
        assert_eq!(got.state, Failed);
        assert_eq!(read_status(&d), Some(got));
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
            backup: None,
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
        assert!(append_log(&upd, "строка\n").is_err());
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

    /// Финальный обзор M8.9 (S1): канал (FIFO), подложенный пользователем службы на месте
    /// `update.log`, `status.json`, `request.json` или замка каталога данных, не вешает помощника:
    /// дописывание журнала, чтение хода и запроса, метка замка — ошибка (или «нет») за доли
    /// секунды. Без второй стороны канала: открытие на запись без читателя — `ENXIO`, на чтение —
    /// сразу, а проверка открытого дескриптора отказывает «не обычный файл».
    #[cfg(unix)]
    #[test]
    fn task_files_refuse_fifo_without_hanging() {
        use std::time::{Duration, Instant};
        let d = crate::test_util::dir_in_target("update-job-fifo");
        let upd = d.join("update");
        std::fs::create_dir_all(&upd).unwrap();
        let mkfifo = |p: &Path| {
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: mkfifo читает только строку пути, права — 0600
            assert_eq!(
                unsafe { libc::mkfifo(c.as_ptr(), 0o600) },
                0,
                "{}",
                p.display()
            );
        };
        for name in [LOG_FILE, STATUS_FILE, REQUEST_FILE] {
            mkfifo(&upd.join(name));
        }
        mkfifo(&d.join(".zam.lock"));
        let t = Instant::now();
        let e = append_log(&upd, "строка\n").unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(
            matches!(e.raw_os_error(), Some(libc::ENXIO)) || e.kind() == io::ErrorKind::InvalidData,
            "{e}"
        );
        let e = read_small(&upd.join(STATUS_FILE)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        assert!(e.to_string().contains("не обычный файл"), "{e}");
        assert_eq!(read_status(&upd), None);
        assert!(take_request(&upd).is_err());
        // замок каталога данных с открытием помощника — «не открылся», а не ожидание писателя
        assert_eq!(zam_store::lock_mark_with(&d, open_data_file), None);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    /// M8.10 §10.2–§10.3: служба Windows, каталог установки доступен на запись «Прошедшим
    /// проверку» — режим без кнопки с причиной и командой `service install` (exe — в кавычках);
    /// итог кэшируется: второй вызов в пределах 60 с ACL не читает.
    #[cfg(windows)]
    #[test]
    fn detect_mode_windows_foreign_write_no_button() {
        use crate::vault::acl;
        let inst = std::path::absolute(crate::test_util::dir_in_target("job-acl-mode")).unwrap();
        let me = acl::process_sid().unwrap();
        acl::protect(
            &inst,
            &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{me})(A;OICI;0x1301bf;;;AU)"),
            false,
        )
        .unwrap();
        let config = inst.join("config.toml");
        std::fs::write(&config, b"").unwrap();
        let exe = inst.join("zam-server.exe");
        let setup = Setup {
            exe: Some(exe.clone()),
            config: Some(config.clone()),
            user: None,
        };
        let cfg = crate::config::ServerConfig {
            data_dir: PathBuf::from("data"),
            ..crate::config::ServerConfig::default()
        };
        let svc = RunMode::WindowsService {
            name: "zam-test".into(),
        };
        let reads = || acl::SD_READS.with(|c| c.get());
        let m = detect_mode(&svc, &setup, &cfg);
        assert_eq!(m.kind, ModeKind::Windows);
        assert!(!m.can_apply);
        let r = m.reason.unwrap();
        assert!(
            r.starts_with(
                "каталог установки, данных или файл конфигурации доступны на запись не только \
                 администраторам: выполните в консоли администратора"
            ) && r.contains(&format!(
                "\"{}\" service install --name zam-test",
                exe.display()
            )),
            "{r}"
        );
        let n = reads();
        assert!(n > 0);
        let m2 = detect_mode(&svc, &setup, &cfg);
        assert_eq!(m2.reason.as_deref(), Some(r.as_str()));
        assert_eq!(reads(), n, "второй вызов — из кэша, ACL не читается");
    }
}
