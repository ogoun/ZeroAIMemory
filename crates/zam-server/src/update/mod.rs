//! Обновление сервера одним нажатием (M8.9): проверка выпусков на GitHub, задача обновления и
//! версии клиентов — §4–§6 спецификации `docs/specs/2026-12-03-m8.9-auto-update.md`.
//!
//! - [`releases`] — запрос к API выпусков (`GET {api_url}/repos/{repo}/releases`, заголовки §4,
//!   `ETag`/304, лимит 403/429), выбор кандидата ([`releases::pick`]), имя комплекта
//!   ([`releases::asset_name`]) и разбор `SHA256SUMS`; без состояния, блокирующий (`ureq`).
//! - [`checker`] — состояние проверки в памяти процесса ([`checker::UpdateChecker`],
//!   `AppState::update`): фоновая проверка (первая — через 2 мин после старта, дальше — раз в
//!   `[update] interval_hours`), «Проверить сейчас» не чаще раза в 60 с, итог для
//!   `GET /admin/update` (§5.4) и `zam-server update check`.
//! - [`job`] — файлы задачи (`request.json`, `status.json`), режим запуска и кнопка (§5.1),
//!   аудит итога при старте, запуск помощника на Windows (§5.3); API — `crate::api::update`.
//! - [`clients`] — версии клиентов `zam` по машинам (§6.1, `AppState::clients`).
//! - [`apply`] — помощник `zam-server update apply` (§5.2–§5.3): выпуск, загрузка и проверка,
//!   остановка службы, замена файлов, запуск и `/health`, откат; [`install`] — распаковка,
//!   замена файлов с описью отката и возврат по ней; [`control`] — служба (systemd, SCM, без
//!   службы); [`fsowner`] — помощник от root и файлы пользователя службы (права владельца
//!   каталога данных, доверие к конфигурации и каталогу установки).
//! - [`watch`] — сторож прерванного обновления службы Windows (M8.10 §9.2.6): помощник погиб,
//!   запись о намерении на месте — доводка `update apply --recover --restart`.
//!
//! Платформа — [`zam_core::version::PLATFORM`]; сборка комплекта — [`flavor`] каталога установки
//! (работающего сервера — [`running_flavor`]).
//! Рабочий каталог обновления — [`update_dir`].

pub mod apply;
pub mod checker;
pub mod clients;
pub mod control;
pub mod fsowner;
pub mod install;
pub mod job;
pub mod releases;
pub mod watch;

use std::path::{Path, PathBuf};

/// Сборка комплекта по каталогу установки (каталог `zam-server`): `gpu`, если в нём есть
/// `deploy/cuda.toml` (им gpu-комплект отличается от cpu, §2), иначе `cpu`.
pub fn flavor(install_dir: &Path) -> &'static str {
    if install_dir.join("deploy").join("cuda.toml").is_file() {
        "gpu"
    } else {
        "cpu"
    }
}

/// Сборка работающего сервера — [`flavor`] каталога его exe; одна для проверки в процессе
/// сервера и `zam-server update check` (M8.10 §11, D07). Каталог не найден — причина: проверка
/// выпусков тогда отвечает ошибкой, а не предлагает чужую сборку.
pub fn running_flavor() -> Result<&'static str, String> {
    crate::qdrant::exe_dir()
        .map(|d| flavor(&d))
        .map_err(|e| format!("каталог zam-server не найден: {e}"))
}

/// Рабочий каталог обновления: `<data_dir>/update` (загрузка комплекта, ход задачи, опись
/// отката — §5.3).
pub fn update_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flavor_by_cuda_manifest_and_update_dir() {
        let d = crate::test_util::dir_in_target("update-flavor");
        assert_eq!(flavor(&d), "cpu");
        // каталог с именем файла — не манифест
        std::fs::create_dir_all(d.join("deploy").join("cuda.toml")).unwrap();
        assert_eq!(flavor(&d), "cpu");
        std::fs::remove_dir(d.join("deploy").join("cuda.toml")).unwrap();
        std::fs::write(d.join("deploy").join("cuda.toml"), "").unwrap();
        assert_eq!(flavor(&d), "gpu");
        assert_eq!(
            update_dir(Path::new("data")),
            Path::new("data").join("update")
        );
    }
}
