//! Цели политики прав (§10.1): части установки, их пути и SDDL; вложенные цели и «корень уже
//! в нужном виде».
use std::path::{Path, PathBuf};

use super::{inside, key, same};
use crate::config::ServerConfig;
use crate::service::absolute_in;
use crate::vault::acl;

/// Часть установки — код строки `doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Install,
    Config,
    Data,
    Models,
    Backups,
    Key,
}

impl Part {
    /// Код строки `doctor`.
    pub fn code(self) -> &'static str {
        match self {
            Part::Install => "acl:install",
            Part::Config => "acl:config",
            Part::Data => "acl:data",
            Part::Models => "acl:models",
            Part::Backups => "acl:backups",
            Part::Key => "acl:key",
        }
    }

    /// Название для человека.
    pub fn noun(self) -> &'static str {
        match self {
            Part::Install => "каталог установки",
            Part::Config => "файл конфигурации",
            Part::Data => "каталог данных",
            Part::Models => "каталог моделей",
            Part::Backups => "каталог копий",
            Part::Key => "файл мастер-ключа",
        }
    }

    /// Цель — каталог.
    pub(super) fn dir(self) -> bool {
        !matches!(self, Part::Config | Part::Key)
    }

    /// Чужое чтение — предупреждение (конфигурация, данные, копии, ключ; установку и модели
    /// пользователи читают законно).
    pub(super) fn private(self) -> bool {
        matches!(self, Part::Config | Part::Data | Part::Backups | Part::Key)
    }

    /// Часть, которой доверяют помощник обновления и кнопка (§10.2): установка, данные,
    /// конфигурация ([`update_targets`]).
    pub(super) fn update(self) -> bool {
        matches!(self, Part::Install | Part::Data | Part::Config)
    }
}

/// Объект политики прав.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub part: Part,
    /// Абсолютный путь (файл — для `Config`, `Key`).
    pub path: PathBuf,
    /// Защищённый DACL цели; `None` — файл ключа (`Key`): своего SDDL нет, владелец и права файла
    /// — отдельно, кроме ключа за ссылкой или с чужим владельцем (`apply::key_file`).
    pub sddl: Option<&'static str>,
}

/// Цели установки (§10.1): установка, данные, модели и копии вне данных, ключ, конфигурация.
/// Относительные пути конфигурации — от каталога установки (рабочий каталог службы).
pub fn targets(exe_dir: &Path, config: &Path, cfg: &ServerConfig) -> Vec<Target> {
    let data = absolute_in(exe_dir, &cfg.data_dir);
    let models = absolute_in(exe_dir, &cfg.ml.models_dir(&data));
    let backups = absolute_in(exe_dir, &cfg.backup.dir(&data));
    let key_file = absolute_in(exe_dir, &crate::vault::keys::master_key_path(cfg));
    let mut out = vec![
        Target {
            part: Part::Install,
            path: exe_dir.to_path_buf(),
            sddl: Some(acl::INSTALL_DIR_SDDL),
        },
        Target {
            part: Part::Data,
            path: data.clone(),
            sddl: Some(acl::DATA_DIR_SDDL),
        },
    ];
    if !inside(&models, &data) {
        out.push(Target {
            part: Part::Models,
            path: models,
            sddl: Some(acl::INSTALL_DIR_SDDL),
        });
    }
    if !inside(&backups, &data) {
        out.push(Target {
            part: Part::Backups,
            path: backups,
            sddl: Some(acl::DATA_DIR_SDDL),
        });
    }
    out.push(Target {
        part: Part::Key,
        path: key_file,
        sddl: None,
    });
    out.push(Target {
        part: Part::Config,
        path: absolute_in(exe_dir, config),
        sddl: Some(acl::CONFIG_SDDL),
    });
    out
}

/// Корни целей-каталогов, кроме `t`.
pub(super) fn other_dirs<'a>(targets: &'a [Target], t: &Target) -> Vec<&'a Path> {
    targets
        .iter()
        .filter(|o| o.part.dir() && o.part != t.part)
        .map(|o| o.path.as_path())
        .collect()
}

/// Своя политика внутри обхода `t`: другие цели (каталоги, конфигурация и файл ключа), лежащие в
/// нём. Файл ключа обход не трогает (рецензия T4, раунд 2, M1): иначе обход молча менял бы
/// недоверенного владельца ключа на BA, а план и `doctor` говорили бы «права не меняются» —
/// решение о ключе (владелец, DACL, отказ при чужом владельце) принимает только `apply::key_file`.
pub(super) fn own_policy(targets: &[Target], t: &Target) -> Vec<PathBuf> {
    targets
        .iter()
        .filter(|o| o.part != t.part)
        .filter(|o| inside(&o.path, &t.path) && !same(&o.path, &t.path))
        .map(|o| key(&o.path))
        .collect()
}

/// Корень цели уже в нужном виде (§10.1 п. 6): защищённый DACL ровно из записей её SDDL и (при
/// `owner`) владелец BUILTIN\Administrators.
pub(super) fn root_ok(t: &Target, owner: bool) -> bool {
    let Some(sddl) = t.sddl else { return false };
    let (Ok(have), Ok(want)) = (acl::security(&t.path), acl::sddl_security(sddl)) else {
        return false;
    };
    have.protected && have.dacl == want.dacl && (!owner || have.owner == acl::SID_ADMINS)
}

/// Цели, которым доверяют помощник обновления и кнопка (§10.2): установка (с `zam-server.exe`),
/// данные **[решение исполнителя M8.10]** (там `update\bin` и `stage` помощника), конфигурация.
pub(super) fn update_targets(exe_dir: &Path, config: &Path, data_dir: &Path) -> Vec<Target> {
    vec![
        Target {
            part: Part::Install,
            path: exe_dir.to_path_buf(),
            sddl: Some(acl::INSTALL_DIR_SDDL),
        },
        Target {
            part: Part::Data,
            path: absolute_in(exe_dir, data_dir),
            sddl: Some(acl::DATA_DIR_SDDL),
        },
        Target {
            part: Part::Config,
            path: absolute_in(exe_dir, config),
            sddl: Some(acl::CONFIG_SDDL),
        },
    ]
}
