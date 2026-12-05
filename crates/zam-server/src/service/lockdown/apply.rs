//! `service install` (§10.1 п. 2–6): привилегии, корни целей, обход потомков, строки «было →
//! стало» и текст «права закрыты».
use std::io;
use std::path::{Path, PathBuf};

use super::preflight::preflight_in;
use super::targets::{own_policy, root_ok};
use super::{Target, is_reparse, names, walk};
use crate::service::ServiceError;
use crate::vault::acl::{self, INHERITED, Security};

/// Счётчики обхода `apply`.
#[derive(Default)]
struct Fixed {
    owners: usize,
    dacls: usize,
}

/// Явная разрешающая запись чужому SID (любые права) — после смены владельца.
fn explicit_foreign(owner: &str, s: &Security, me: Option<&str>) -> bool {
    match &s.dacl {
        None => true,
        Some(aces) => {
            let explicit: Vec<acl::Ace> = aces
                .iter()
                .filter(|a| a.flags & INHERITED == 0)
                .cloned()
                .collect();
            !acl::untrusted(owner, &explicit, u32::MAX, true, me).is_empty()
        }
    }
}

/// Потомки корня `t` (§10.1 п. 4): недоверенный владелец → BA (при `owner`); явные записи
/// чужим → пустой незащищённый DACL; защищённые DACL из доверенных SID и поддеревья своей
/// политики — без изменений. Ссылка, появившаяся после предпроверки, — ошибка.
fn fix_tree(t: &Target, skip: &[PathBuf], owner: bool, me: Option<&str>) -> io::Result<Fixed> {
    let mut fixed = Fixed::default();
    let mut errors = Vec::new();
    walk(&t.path, skip, &mut errors, &mut |p, md| {
        if is_reparse(md) {
            return Err(io::Error::other(format!(
                "{} — ссылка появилась после предпроверки",
                p.display()
            )));
        }
        let s = acl::security(p).map_err(|e| io::Error::other(format!("{}: {e}", p.display())))?;
        let mut own = s.owner.clone();
        if owner && !(acl::trusted_owner(&own) || me == Some(own.as_str())) {
            acl::set_owner_admins(p)
                .map_err(|e| io::Error::other(format!("{}: владелец: {e}", p.display())))?;
            own = acl::SID_ADMINS.to_string();
            fixed.owners += 1;
        }
        if explicit_foreign(&own, &s, me) {
            acl::reset_to_inherited(p)
                .map_err(|e| io::Error::other(format!("{}: DACL: {e}", p.display())))?;
            fixed.dacls += 1;
        }
        Ok(())
    })?;
    if let Some(e) = errors.first() {
        return Err(io::Error::other(format!("не прочитан: {e}")));
    }
    Ok(fixed)
}

/// SDDL объекта для строк «было → стало».
fn sddl_or(path: &Path) -> String {
    acl::sddl(path).unwrap_or_else(|e| format!("(не прочитан: {e})"))
}

/// `service install` (§10.1): предпроверки, затем (кроме `print`) привилегии, корни и обход.
/// Строки «было → стало» по целям (с `print` — план без изменений); предупреждения предпроверки
/// — первыми, с приставкой «предупреждение:». Отказ предпроверки — ошибка, ничего не изменено.
pub fn apply(targets: &[Target], print: bool) -> Result<Vec<String>, ServiceError> {
    run(targets, print, true, None)
}

/// [`apply`]; `owner` — менять владельца на BA (нужна повышенная консоль), `me` — дополнительно
/// доверенный SID (тесты без повышения).
pub(super) fn run(
    targets: &[Target],
    print: bool,
    owner: bool,
    me: Option<&str>,
) -> Result<Vec<String>, ServiceError> {
    let pre = preflight_in(targets, acl::profiles_dir(), owner, me);
    if !pre.refusals.is_empty() {
        return Err(ServiceError::failed(format!(
            "права не закрыты, ничего не изменено — уберите ссылки или перенесите установку:\n  {}",
            pre.refusals.join("\n  ")
        )));
    }
    let mut lines: Vec<String> = pre
        .warnings
        .iter()
        .map(|w| format!("предупреждение: {w}"))
        .collect();
    if let Some(r) = &pre.no_button {
        lines.push(format!("кнопка обновления будет недоступна: {r}"));
    }
    if !print && owner {
        acl::enable_privileges(&["SeTakeOwnershipPrivilege", "SeRestorePrivilege"]).map_err(
            |e| {
                ServiceError::denied(format!(
                    "привилегии смены владельца: {e} — запустите PowerShell «от имени \
                     администратора»"
                ))
            },
        )?;
    }
    let fail = |t: &Target, e: io::Error| {
        ServiceError::failed(format!("{} {}: {e}", t.part.noun(), t.path.display()))
    };
    for t in targets {
        let head = format!("{} {}", t.part.noun(), t.path.display());
        let Some(sddl) = t.sddl else {
            // ключ: прежний `restrict_to_owner`, если его читают чужие; каталог не меняется
            if t.path.is_file() {
                match acl::foreign_readers(&t.path) {
                    Ok(r) if !r.is_empty() && print => lines.push(format!(
                        "{head}: читают {} — будет только владелец, SYSTEM и администраторы",
                        names(&r)
                    )),
                    Ok(r) if !r.is_empty() => {
                        let before = sddl_or(&t.path);
                        acl::restrict_to_owner(&t.path).map_err(|e| fail(t, e))?;
                        lines.push(format!("{head}: было {before}, стало {}", sddl_or(&t.path)));
                    }
                    Ok(_) => lines.push(format!("{head}: без изменений")),
                    Err(e) => lines.push(format!("{head}: права не прочитаны: {e}")),
                }
            }
            continue;
        };
        if !t.path.exists() {
            if !t.part.dir() {
                continue;
            }
            if print {
                lines.push(format!("{head}: нет — будет создан, O:BA{sddl}"));
                continue;
            }
            if let Some(parent) = t.path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| fail(t, e))?;
            }
            acl::create_dir_with(&t.path, sddl).map_err(|e| fail(t, e))?;
            if owner {
                acl::set_owner_admins(&t.path).map_err(|e| fail(t, e))?;
            }
            lines.push(format!("{head}: создан, {}", sddl_or(&t.path)));
            continue;
        }
        if root_ok(t, owner) {
            lines.push(format!("{head}: уже закрыт, обход не нужен"));
            continue;
        }
        let before = sddl_or(&t.path);
        if print {
            lines.push(format!("{head}: было {before}, станет O:BA{sddl}"));
            continue;
        }
        acl::protect(&t.path, sddl, owner).map_err(|e| fail(t, e))?;
        let mut line = format!("{head}: было {before}, стало {}", sddl_or(&t.path));
        if t.part.dir() {
            let f = fix_tree(t, &own_policy(targets, t), owner, me).map_err(|e| fail(t, e))?;
            line.push_str(&format!(
                "; в дереве: владелец сменён у {}, явные записи сняты у {}",
                f.owners, f.dacls
            ));
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Текст §10.3 после `service install`: что закрыто и что это меняет для администратора.
pub fn closed_text(targets: &[Target]) -> String {
    let list: Vec<String> = targets
        .iter()
        .filter(|t| t.sddl.is_some() && t.path.exists())
        .map(|t| format!("{} {}", t.part.noun(), t.path.display()))
        .collect();
    format!(
        "права закрыты: {}. Каталог данных теперь доступен только SYSTEM и администраторам — для \
         zam-server doctor, backup, правки config.toml откройте PowerShell от имени \
         администратора. Если каталог раньше был открыт пользователям, сверьте файлы установки с \
         SHA256SUMS выпуска или переустановите из архива",
        list.join(", ")
    )
}
