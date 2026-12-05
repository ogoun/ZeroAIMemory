//! Управление службой для помощника обновления (M8.9 §5.3 шаги 4–6, 8): остановка, запуск,
//! «служба упала» и обновление юнитов — [`ServiceControl`] с тремя реализациями:
//!
//! - [`Systemd`] — `systemctl stop|start <имя>.service` (остановка ждёт штатного выхода до
//!   `TimeoutStopSec`), упала — `ActiveState` `failed`/`inactive` или перезапуск после сбоя
//!   (`service::systemd::unit_failed`); юниты — новым бинарником `zam-server service install
//!   --config <c> --name <имя> [--user <пользователь>]` (пользователь — `User=` юнита службы:
//!   `systemctl show -p User` **[решение исполнителя M8.9]**). Помощник от root сверяет с этим
//!   пользователем владельца каталога данных ([`ServiceControl::check_data_owner`]).
//! - [`Scm`] — служба Windows: `service::windows::{stop, start}` (ожидание остановки до 150 с,
//!   запуска — до предела старта службы), упала — `Stopped`; юниты не нужны (путь exe не меняется).
//! - [`NoService`] — сервер не служба (`--no-service`, §5.3): «остановка» — только проверка, что
//!   замок каталога данных свободен (сервер остановлен), запуск — ничего.
//!
//! Тесты подставляют свою реализацию (`tests/update_apply.rs`: настоящий `zam-server serve` из
//! каталога установки теста).

use std::path::{Path, PathBuf};
use std::process::Command;

/// Служба, которую обновляет помощник. Ошибки — текст для журнала и `status.json`.
pub trait ServiceControl {
    /// Остановить службу и дождаться выхода сервера.
    fn stop(&self) -> Result<(), String>;
    /// Запустить службу (готовность — по `/health`, её проверяет помощник).
    fn start(&self) -> Result<(), String>;
    /// Служба уже упала после запуска (ранний откат, не дожидаясь срока `/health`).
    fn failed(&self) -> bool;
    /// Обновить юниты бинарником `exe` каталога установки (Linux — `service install`; прочие —
    /// ничего).
    fn refresh_units(&self, exe: &Path) -> Result<(), String>;
    /// Помощник от root: владелец каталога данных `data_dir` (`owner`) — пользователь службы
    /// (systemd — `User=` юнита; финальный обзор M8.9). Иначе — причина отказа с командой.
    /// По умолчанию — проверять нечего.
    fn check_data_owner(
        &self,
        data_dir: &Path,
        owner: super::fsowner::Owner,
    ) -> Result<(), String> {
        let _ = (data_dir, owner);
        Ok(())
    }
}

/// Служба systemd `name` (без `.service`), конфиг юнита и пользователь службы (`None` — по
/// умолчанию `service install`).
#[derive(Debug, Clone)]
pub struct Systemd {
    pub name: String,
    pub config: PathBuf,
    pub user: Option<String>,
}

impl Systemd {
    /// Служба `name` с пользователем из её юнита (`systemctl show -p User`).
    pub fn detect(name: &str, config: &Path) -> Systemd {
        #[cfg(unix)]
        let user = crate::service::systemd::service_user(name);
        #[cfg(not(unix))]
        let user = None;
        Systemd {
            name: name.to_string(),
            config: config.to_path_buf(),
            user,
        }
    }
}

/// Вывод дочерней команды для текста ошибки: последние строки stderr и stdout.
fn tail_of(out: &std::process::Output) -> String {
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join(" | ")
}

/// `exe service install --config <config> --name <name> [--user <user>]` (Linux): юниты службы и
/// помощника заново — из шаблонов того бинарника, который сейчас в каталоге установки.
pub fn service_install(
    exe: &Path,
    config: &Path,
    name: &str,
    user: Option<&str>,
) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.args(["service", "install", "--config"])
        .arg(config)
        .args(["--name", name]);
    if let Some(u) = user {
        cmd.args(["--user", u]);
    }
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    crate::service::prepare_child(&mut cmd);
    let out = cmd
        .env_remove(zam_core::version::TEST_VERSION_ENV)
        .output()
        .map_err(|e| format!("{} service install: {e}", exe.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "service install завершился с {}: {}",
            out.status,
            tail_of(&out)
        ))
    }
}

impl ServiceControl for Systemd {
    fn stop(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            crate::service::systemd::stop(&self.name).map_err(|e| e.message)
        }
        #[cfg(not(unix))]
        {
            Err("служба systemd — только на Linux".into())
        }
    }

    fn start(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            crate::service::systemd::start(&self.name).map_err(|e| e.message)
        }
        #[cfg(not(unix))]
        {
            Err("служба systemd — только на Linux".into())
        }
    }

    fn failed(&self) -> bool {
        #[cfg(unix)]
        {
            crate::service::systemd::service_failed(&self.name)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    fn refresh_units(&self, exe: &Path) -> Result<(), String> {
        service_install(exe, &self.config, &self.name, self.user.as_deref())
    }

    /// Пользователь службы — `User=` юнита, нет — тот, кого запишет повторный `service install`
    /// ([`crate::service::DEFAULT_USER`]); uid — из базы пользователей (`getpwnam_r`).
    fn check_data_owner(
        &self,
        data_dir: &Path,
        owner: super::fsowner::Owner,
    ) -> Result<(), String> {
        let user = self.user.as_deref().unwrap_or(crate::service::DEFAULT_USER);
        super::fsowner::check_service_owner(
            data_dir,
            owner,
            user,
            super::fsowner::user_account(user),
        )
    }
}

/// Служба Windows (SCM) `name`.
#[derive(Debug, Clone)]
pub struct Scm {
    pub name: String,
}

impl ServiceControl for Scm {
    fn stop(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            crate::service::windows::stop(&self.name).map_err(|e| e.message)
        }
        #[cfg(not(windows))]
        {
            Err("служба Windows — только на Windows".into())
        }
    }

    fn start(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            crate::service::windows::start(&self.name).map_err(|e| e.message)
        }
        #[cfg(not(windows))]
        {
            Err("служба Windows — только на Windows".into())
        }
    }

    fn failed(&self) -> bool {
        #[cfg(windows)]
        {
            crate::service::windows::stopped(&self.name).unwrap_or(false)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    fn refresh_units(&self, _exe: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// Сервер не служба (`--no-service`): помощник требует, чтобы он был остановлен, и не запускает
/// его.
#[derive(Debug, Clone)]
pub struct NoService {
    pub data_dir: PathBuf,
}

impl ServiceControl for NoService {
    fn stop(&self) -> Result<(), String> {
        // от root замок и метки каталога данных читаются правами его владельца (`fsowner`) и
        // только как обычные файлы: канал (FIFO) на их месте не вешает помощника
        // не служба: пользователя службы нет — в подсказке пользователь по умолчанию
        let owner = super::fsowner::data_owner(&self.data_dir, || None)?;
        let mark = super::fsowner::run_as(owner, || {
            Ok(zam_store::lock_mark_with(
                &self.data_dir,
                super::job::open_data_file,
            ))
        })
        .map_err(|e| format!("замок каталога данных не проверен: {e}"))?;
        match mark {
            None => Ok(()),
            Some(m) => Err(format!(
                "каталог данных {} занят ({}): остановите zam-server и повторите команду",
                self.data_dir.display(),
                match m {
                    zam_store::LockMark::Serve => "работает сервер или его команда",
                    zam_store::LockMark::Restore => "идёт восстановление",
                    zam_store::LockMark::Rollback => "идёт откат баз",
                }
            )),
        }
    }

    fn start(&self) -> Result<(), String> {
        Ok(())
    }

    fn failed(&self) -> bool {
        false
    }

    fn refresh_units(&self, _exe: &Path) -> Result<(), String> {
        Ok(())
    }
}
