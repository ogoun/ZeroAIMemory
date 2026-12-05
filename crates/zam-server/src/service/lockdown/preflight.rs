//! Предпроверки `service install` (§10.1 п. 1) — только чтение: отказы (ссылки, жёсткие
//! ссылки наружу, запрещённые корни) и предупреждения с прогнозом режима без кнопки.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::targets::{other_dirs, own_policy, root_ok};
use super::{
    Target, ancestor_issue, ancestors, created_issue, existing, fs_text, in_profile_in, inside,
    is_reparse, key, link_trees, outside_names, outside_text, profile_text, same, walk,
};
use crate::vault::acl;

/// Итог предпроверок `service install` (§10.1 п. 1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preflight {
    /// Предупреждения: установка продолжается.
    pub warnings: Vec<String>,
    /// Отказы: ничего не меняется.
    pub refusals: Vec<String>,
    /// Прогноз режима без кнопки обновления после установки — условия `no_button_reason` по
    /// установке, данным и конфигурации (профиль, том без прав, предок с чужой записью, в том
    /// числе каталог, который будет создан), кроме чужой записи самих целей: её исправит
    /// `service install` (рецензия T4, Minor 2).
    pub no_button: Option<String>,
}

/// Прогноз режима без кнопки: приоритет `rank` (профиль, том, предок), среди предков — самый
/// верхний (`depth` — число частей пути: его исправление снимает и унаследованное ниже).
#[derive(Default)]
struct Forecast(Option<(u8, usize, String)>);

impl Forecast {
    fn offer(&mut self, rank: u8, depth: usize, text: String) {
        if self
            .0
            .as_ref()
            .is_none_or(|(r, d, _)| (rank, depth) < (*r, *d))
        {
            self.0 = Some((rank, depth, text));
        }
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
        } else if md.is_file() {
            match outside_names(p, trees) {
                Ok(names) if !names.is_empty() => out.push(outside_text(p, &names)),
                Ok(_) => {}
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
    let mut forecast = Forecast::default();
    // итоговые пути корней: имена жёстких ссылок — настоящие пути тома
    let trees = link_trees(targets);
    let mut seen = HashSet::new();
    for t in targets {
        if t.sddl.is_some()
            && let Some(why) = forbidden_root(&t.path, profiles)
        {
            p.refusals.push(format!("{}: {why}", t.part.noun()));
            continue;
        }
        let update = t.part.update();
        if in_profile_in(&t.path, profiles) {
            let text = profile_text(&t.path);
            if seen.insert("profile".to_string()) {
                p.warnings.push(text.clone());
            }
            if update {
                forecast.offer(0, 0, text);
            }
        }
        if let Some(e) = existing(&t.path)
            && let Ok(false) = acl::persistent_acls(e)
        {
            let root = acl::volume_root(e).unwrap_or_else(|_| e.to_path_buf());
            let text = fs_text(&root);
            if seen.insert(format!("fs:{}", key(&root).display())) {
                p.warnings.push(text.clone());
            }
            if update {
                forecast.offer(1, 0, text);
            }
        }
        for a in ancestors(&t.path, &other_dirs(targets, t)) {
            if !seen.insert(format!("anc:{}", key(&a).display())) {
                continue;
            }
            let text = match acl::security(&a) {
                Ok(s) => ancestor_issue(&s, me).map(|i| i.text(&a)),
                Err(e) => Some(format!(
                    "каталог-предок {}: права не прочитаны: {e}",
                    a.display()
                )),
            };
            if let Some(text) = text {
                p.warnings.push(format!("{}: {text}", t.part.noun()));
                if update {
                    forecast.offer(2, a.components().count(), text);
                }
            }
        }
        // §10.1 п. 3: каталог цели создаётся вместе с недостающими предками — они унаследуют
        // записи существующего родителя (рецензия T4, Important 2)
        if t.sddl.is_some()
            && t.part.dir()
            && let Some((first, text)) = created_issue(&t.path, me)
            && seen.insert(format!("new:{}", key(&first).display()))
        {
            p.warnings.push(format!("{}: {text}", t.part.noun()));
            if update {
                forecast.offer(2, first.components().count(), text);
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
        if let Ok(f) = acl::final_path(&t.path)
            && !same(&f, &t.path)
        {
            // как в проверке (§10.2): итоговый путь — предупреждение, не причина режима
            p.warnings.push(format!(
                "{} {}: итоговый путь после ссылок — {}",
                t.part.noun(),
                t.path.display(),
                f.display()
            ));
        }
        if t.sddl.is_none() || root_ok(t, owner) {
            continue;
        }
        if t.part.dir() {
            p.refusals
                .extend(tree_links(&t.path, &own_policy(targets, t), &trees));
        } else if let Ok(names) = outside_names(&t.path, &trees)
            && !names.is_empty()
        {
            p.refusals.push(outside_text(&t.path, &names));
        }
    }
    p.no_button = forecast.0.map(|(_, _, t)| t);
    p
}
