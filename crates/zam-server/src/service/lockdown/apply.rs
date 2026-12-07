//! `service install` (§10.1 п. 2–6): привилегии, корни целей, обход потомков, файл ключа,
//! строки «было → стало», проверка после изменений и текст «права закрыты».
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use super::check::{Fix, check_in, object_issues, update_reason};
use super::preflight::preflight_in;
use super::targets::{own_policy, root_ok};
use super::{
    KeyOwner, Target, WRITE_TEXT, ancestors, explicit_grant, inside, is_reparse, key, key_link,
    key_link_text, key_owner, key_owner_text, names, walk,
};
use crate::service::ServiceError;
use crate::vault::acl;

/// Счётчики обхода `apply`.
#[derive(Default)]
struct Fixed {
    owners: usize,
    dacls: usize,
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
        // явная разрешающая запись чужому с любыми правами — после смены владельца
        if explicit_grant(&own, &s, u32::MAX, me) {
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

/// Файл ключа (§10.1, §10.2; цели без SDDL) — после каталогов; их обход ключ не трогает
/// (рецензия T4, раунд 2, M1: решение о ключе — только здесь): владелец — учётная запись,
/// запустившая `service install`, → BA (при `owner`), чужая запись или чтение →
/// [`acl::restrict_to_owner`]. До любых изменений (и в плане) — пропуск
/// (рецензия T4, N1): файл за ссылкой ([`key_link`]: права по пути ушли бы на файл за ней) и
/// жёсткая ссылка (DACL общий у всех имён; Minor 7) — предупреждение; чужой владелец
/// ([`KeyOwner::Refuse`]: ключ мог быть подменён) — ошибка. `quiet` — без строк «станет» и «без
/// изменений» (план ключа в каталоге цели — часть плана каталога). Нет файла — `None`.
fn key_file(
    t: &Target,
    targets: &[Target],
    print: bool,
    quiet: bool,
    owner: bool,
    me: Option<&str>,
) -> io::Result<Option<String>> {
    let head = format!("{} {}", t.part.noun(), t.path.display());
    match key_link(t, targets) {
        Ok(None) => {}
        Ok(Some(why)) => {
            return Ok(Some(format!(
                "предупреждение: {head}: {}; права не меняются",
                key_link_text(&why)
            )));
        }
        Err(e) => {
            return Ok(Some(format!(
                "предупреждение: {head}: итоговый путь не прочитан ({e}) — права не меняются"
            )));
        }
    }
    if !t.path.is_file() {
        return Ok(None);
    }
    let s = match acl::security(&t.path) {
        Ok(s) => s,
        Err(e) => return Ok(Some(format!("{head}: права не прочитаны: {e}"))),
    };
    let decision = key_owner(&s.owner, me, acl::process_sid());
    if decision == KeyOwner::Refuse {
        let text = key_owner_text(&t.path, &acl::account_name(&s.owner));
        return Ok(Some(format!("ошибка: {head}: {text}; права не меняются")));
    }
    let (write, read) = object_issues(&s, me, true);
    if write.is_empty() && read.is_empty() {
        return Ok((!quiet).then(|| format!("{head}: без изменений")));
    }
    if acl::link_count(&t.path).is_ok_and(|n| n > 1) {
        let all: Vec<String> = acl::link_names(&t.path)
            .unwrap_or_default()
            .iter()
            .map(|n| n.display().to_string())
            .collect();
        return Ok(Some(format!(
            "предупреждение: {head} — жёсткая ссылка (имена: {}): права общие у всех имён и не \
             меняются; замените ключ отдельной копией файла",
            all.join(", ")
        )));
    }
    let who: Vec<String> = write.iter().chain(&read).cloned().collect();
    if print {
        return Ok((!quiet).then(|| {
            format!(
                "{head}: доступен {} — станет: владелец BUILTIN\\Administrators, только SYSTEM \
                 и администраторы",
                names(&who)
            )
        }));
    }
    let before = sddl_or(&t.path);
    if owner && decision == KeyOwner::Admins {
        acl::set_owner_admins(&t.path)?;
    }
    let s = acl::security(&t.path)?;
    let (write, read) = object_issues(&s, me, true);
    if !(write.is_empty() && read.is_empty()) {
        acl::restrict_to_owner(&t.path)?;
    }
    Ok(Some(format!(
        "{head}: было {before}, стало {}",
        sddl_or(&t.path)
    )))
}

/// `service install` (§10.1): предпроверки, затем (кроме `print`) привилегии, корни и обход.
/// Строки «было → стало» по целям (с `print` — план без изменений); предупреждения предпроверки
/// — первыми, с приставкой «предупреждение:». Отказ предпроверки — ошибка, ничего не изменено.
pub fn apply(targets: &[Target], print: bool) -> Result<Vec<String>, ServiceError> {
    run(targets, print, true, None)
}

/// [`apply`]; `owner` — менять владельца на BA (нужна повышенная консоль), `me` — дополнительно
/// доверенный SID (тесты без повышения).
///
/// Порядок: вложенные цели — раньше содержащих (их защищённый DACL останавливает разнос
/// наследования от корня содержащей — каталог данных внутри установки не обходится дважды;
/// рецензия T4, Minor 4), файл ключа — последним. После изменений — проверка целей: предок,
/// созданный `service install` (промежуточный каталог), с чужой записью — предупреждение;
/// строка «кнопка обновления будет недоступна» — по тем же условиям, что у `detect_mode`
/// (рецензия T4, Important 2 и Minor 2). С `print` — прогноз предпроверки.
pub(super) fn run(
    targets: &[Target],
    print: bool,
    owner: bool,
    me: Option<&str>,
) -> Result<Vec<String>, ServiceError> {
    let profiles = acl::profiles_dir();
    let pre = preflight_in(targets, profiles, owner, me);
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
    if print {
        if let Some(r) = &pre.no_button {
            lines.push(format!("кнопка обновления будет недоступна: {r}"));
        }
    } else if owner {
        acl::enable_privileges(&["SeTakeOwnershipPrivilege", "SeRestorePrivilege"]).map_err(
            |e| {
                ServiceError::denied(format!(
                    "привилегии смены владельца: {e} — запустите PowerShell «от имени \
                     администратора»"
                ))
            },
        )?;
    }
    // предки до изменений: созданные `service install` проверяются после
    let existed: HashSet<PathBuf> = targets
        .iter()
        .flat_map(|t| ancestors(&t.path, &[]))
        .map(|a| key(&a))
        .collect();
    let fail = |t: &Target, e: io::Error| {
        ServiceError::failed(format!("{} {}: {e}", t.part.noun(), t.path.display()))
    };
    let mut order: Vec<&Target> = targets.iter().filter(|t| t.sddl.is_some()).collect();
    order.sort_by_key(|t| std::cmp::Reverse(t.path.components().count()));
    for t in order {
        let head = format!("{} {}", t.part.noun(), t.path.display());
        let Some(sddl) = t.sddl else { continue };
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
    for t in targets.iter().filter(|t| t.sddl.is_none()) {
        // ключ в каталоге цели: его наследуемые записи сменила защита каталога (обход сам ключ
        // не трогает); в плане — только предупреждения и ошибки
        let inside_dir = targets
            .iter()
            .any(|o| o.sddl.is_some() && o.part.dir() && inside(&t.path, &o.path));
        let quiet = print && inside_dir;
        if let Some(l) = key_file(t, targets, print, quiet, owner, me).map_err(|e| fail(t, e))? {
            lines.push(l);
        }
    }
    if !print {
        for f in check_in(targets, false, me)
            .into_iter()
            .filter(|f| f.error && f.fix == Fix::Ancestor && !existed.contains(&key(&f.path)))
        {
            lines.push(format!("предупреждение: {}: {}", f.part.noun(), f.text));
        }
        let ts: Vec<Target> = targets
            .iter()
            .filter(|t| t.part.update())
            .cloned()
            .collect();
        if let Some(r) = update_reason(&ts, profiles, me, &|| WRITE_TEXT.to_string()) {
            lines.push(format!("кнопка обновления будет недоступна: {r}"));
        }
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
