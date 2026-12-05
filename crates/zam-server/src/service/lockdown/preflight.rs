//! Предпроверки `service install` (§10.1 п. 1) — только чтение: отказы (ссылки, жёсткие
//! ссылки наружу, запрещённые корни) и предупреждения с причиной режима без кнопки.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::targets::{other_dirs, own_policy, root_ok};
use super::{
    Target, WRITE_TEXT, ancestor_issue, ancestors, existing, fs_text, in_profile_of, inside,
    is_reparse, key, names, profile_text, same, walk,
};
use crate::vault::acl;

/// Итог предпроверок `service install` (§10.1 п. 1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preflight {
    /// Предупреждения: установка продолжается.
    pub warnings: Vec<String>,
    /// Отказы: ничего не меняется.
    pub refusals: Vec<String>,
    /// Причина режима без кнопки обновления после установки (профиль, ФС без ACL, предки).
    pub no_button: Option<String>,
}

/// Причина режима без кнопки — с приоритетом: профиль, ФС, чужая запись.
fn rank(no_button: &mut Option<(u8, String)>, r: u8, text: String) {
    if no_button.as_ref().is_none_or(|(have, _)| r < *have) {
        *no_button = Some((r, text));
    }
}

/// Корень, который закрывать нельзя **[решение исполнителя M8.10]**: корень тома, системные
/// каталоги (`%SystemRoot%` и всё в нём, `Program Files`, `ProgramData`, каталог профилей) и их
/// предки, профиль целиком.
fn forbidden_root(path: &Path, profiles: &Path) -> Option<String> {
    if path.parent().is_none() || acl::volume_root(path).is_ok_and(|r| same(&r, path)) {
        return Some(format!("{} — корень тома", path.display()));
    }
    let sys: Vec<PathBuf> = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ]
    .iter()
    .filter_map(std::env::var_os)
    .map(PathBuf::from)
    .chain(std::iter::once(profiles.to_path_buf()))
    .collect();
    let windir = std::env::var_os("SystemRoot").map(PathBuf::from);
    if sys.iter().any(|s| inside(s, path)) || windir.is_some_and(|w| inside(path, &w)) {
        return Some(format!("{} — системный каталог", path.display()));
    }
    if path.parent().is_some_and(|p| same(p, profiles)) {
        return Some(format!("{} — профиль пользователя целиком", path.display()));
    }
    None
}

/// Ссылки и жёсткие ссылки наружу в дереве `root` (§10.1 п. 1): точки повторной обработки,
/// имена файла вне `trees` (итоговые пути корней целей); ошибки чтения — тоже отказ.
pub(super) fn tree_links(root: &Path, skip: &[PathBuf], trees: &[PathBuf]) -> Vec<String> {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    let _ = walk(root, skip, &mut errors, &mut |p, md| {
        if is_reparse(md) {
            out.push(format!(
                "{} — ссылка (точка повторной обработки)",
                p.display()
            ));
        } else if md.is_file() && acl::link_count(p).is_ok_and(|n| n > 1) {
            match acl::link_names(p) {
                Ok(all) => {
                    let outside: Vec<String> = all
                        .iter()
                        .filter(|n| !trees.iter().any(|t| inside(n, t)))
                        .map(|n| n.display().to_string())
                        .collect();
                    if !outside.is_empty() {
                        out.push(format!(
                            "{} — жёсткая ссылка за пределами дерева: {}",
                            p.display(),
                            outside.join(", ")
                        ));
                    }
                }
                Err(e) => out.push(format!("{}: имена жёсткой ссылки: {e}", p.display())),
            }
        }
        Ok(())
    });
    out.extend(errors.into_iter().map(|e| format!("не прочитан: {e}")));
    out
}

/// Предпроверки `service install` (§10.1 п. 1) — только чтение.
pub fn preflight(targets: &[Target]) -> Preflight {
    preflight_in(targets, acl::profiles_dir(), true, None)
}

/// [`preflight`] с каталогом профилей `profiles`; `owner` — корень в нужном виде требует
/// владельца BA; `me` — дополнительно доверенный SID (тесты без повышения).
pub(super) fn preflight_in(
    targets: &[Target],
    profiles: &Path,
    owner: bool,
    me: Option<&str>,
) -> Preflight {
    let mut p = Preflight::default();
    let mut no_button: Option<(u8, String)> = None;
    // итоговые пути корней: имена жёстких ссылок — настоящие пути тома
    let trees: Vec<PathBuf> = targets
        .iter()
        .filter(|t| t.sddl.is_some())
        .flat_map(|t| {
            let fin = acl::final_path(&t.path).ok();
            std::iter::once(t.path.clone()).chain(fin)
        })
        .collect();
    let mut seen = HashSet::new();
    for t in targets {
        if t.sddl.is_some()
            && let Some(why) = forbidden_root(&t.path, profiles)
        {
            p.refusals.push(format!("{}: {why}", t.part.noun()));
            continue;
        }
        let fin = acl::final_path(&t.path).ok();
        if in_profile_of(&t.path, profiles)
            || fin.as_deref().is_some_and(|f| in_profile_of(f, profiles))
        {
            let text = profile_text(&t.path);
            if seen.insert("profile".to_string()) {
                p.warnings.push(text.clone());
            }
            rank(&mut no_button, 0, text);
        }
        if let Some(e) = existing(&t.path)
            && let Ok(false) = acl::persistent_acls(e)
        {
            let root = acl::volume_root(e).unwrap_or_else(|_| e.to_path_buf());
            let text = fs_text(&root);
            if seen.insert(format!("fs:{}", key(&root).display())) {
                p.warnings.push(text.clone());
            }
            rank(&mut no_button, 1, text);
        }
        for a in ancestors(&t.path, &other_dirs(targets, t)) {
            if !seen.insert(format!("anc:{}", key(&a).display())) {
                continue;
            }
            let issue = match acl::security(&a) {
                Ok(s) => {
                    ancestor_issue(&s, me).map(|w| format!("доступен на запись {}", names(&w)))
                }
                Err(e) => Some(format!("права не прочитаны: {e}")),
            };
            if let Some(why) = issue {
                p.warnings.push(format!(
                    "предок пути «{}» {}: {why} — его могут переименовать и подменить",
                    t.part.noun(),
                    a.display()
                ));
                rank(&mut no_button, 2, WRITE_TEXT.to_string());
            }
        }
        if !t.path.exists() {
            continue;
        }
        if acl::reparse_point(&t.path).unwrap_or(false) {
            let text = format!(
                "{} {} — ссылка (точка повторной обработки)",
                t.part.noun(),
                t.path.display()
            );
            // ключ не меняется — только предупреждение
            if t.sddl.is_none() {
                p.warnings.push(text);
                continue;
            }
            p.refusals.push(text);
            continue;
        }
        if let Some(f) = &fin
            && !same(f, &t.path)
        {
            p.warnings.push(format!(
                "{} {}: итоговый путь после ссылок — {}",
                t.part.noun(),
                t.path.display(),
                f.display()
            ));
            rank(&mut no_button, 2, WRITE_TEXT.to_string());
        }
        if t.sddl.is_none() || root_ok(t, owner) {
            continue;
        }
        if t.part.dir() {
            p.refusals
                .extend(tree_links(&t.path, &own_policy(targets, t), &trees));
        } else if acl::link_count(&t.path).is_ok_and(|n| n > 1) {
            let outside: Vec<String> = acl::link_names(&t.path)
                .unwrap_or_default()
                .iter()
                .filter(|n| !trees.iter().any(|r| inside(n, r)))
                .map(|n| n.display().to_string())
                .collect();
            if !outside.is_empty() {
                p.refusals.push(format!(
                    "{} — жёсткая ссылка за пределами дерева: {}",
                    t.path.display(),
                    outside.join(", ")
                ));
            }
        }
    }
    p.no_button = no_button.map(|(_, t)| t);
    p
}
