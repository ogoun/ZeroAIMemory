//! Windows: права каталогов установки, данных и `config.toml` (M8.10 §10).
//!
//! **Цели** ([`targets`], модуль `targets`): каталог установки (каталог exe), каталог данных,
//! `[ml] models_dir` и `[backup] dir` вне данных, файл `[vault] master_key_file` (только
//! проверка), `--config`. У каждой — свой защищённый DACL (`vault::acl::*_SDDL`), владелец —
//! BUILTIN\Administrators.
//!
//! **`service install`** ([`apply`], модуль `apply`, §10.1): сначала предпроверки без изменений
//! ([`preflight`], модуль `preflight`: ФС с ACL, сам каталог не ссылка, итоговый путь, предки до
//! корня тома, профиль пользователя, ссылки и жёсткие ссылки наружу в дереве); ссылки в дереве и
//! жёсткие ссылки наружу — отказ со списком, остальное — предупреждение и режим без кнопки
//! обновления. Затем привилегии, корень (владелец и защищённый DACL; наследуемые записи система
//! разносит сама) и свой обход потомков: недоверенный владелец → BA, явные записи чужим → пустой
//! незащищённый DACL (только унаследованные), защищённые DACL из доверенных SID (`master.key`,
//! `update\bin`) не трогаются, вложенные цели — своей политикой. Корень уже в нужном виде — обход
//! не делается.
//!
//! **Проверки** ([`check`], модуль `check`, §10.2): `doctor` (`acl:*`), режим без кнопки
//! `update::job::detect_mode` и WARN при старте службы ([`no_button_reason`]), отказ помощника
//! обновления ([`helper_refusal`]) — одна функция: корень, его наследуемые записи, предки;
//! `--full` — обход.
//!
//! Здесь — общее для модулей: сравнение путей, тексты §10.3, предки, обход дерева без ссылок.
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::vault::acl::{self, Security};

mod apply;
mod check;
mod preflight;
mod targets;
#[cfg(test)]
mod tests;

pub use apply::{apply, closed_text};
pub use check::{Finding, Trust, check, check_with, helper_refusal, no_button_reason};
pub use preflight::{Preflight, preflight};
pub use targets::{Part, Target, targets};

#[cfg(test)]
thread_local! {
    /// Объектов, посещённых обходом дерева в этом потоке (тест повторного `service install`).
    static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Верхняя граница подъёма по предкам в тестах (каталог теста и его итоговый путь): предки
    /// выше — каталоги сборки и том — не проверяются, их права у разных машин разные.
    static TOP: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Предок `a` выше границы теста ([`TOP`]); вне тестов — никогда.
fn above_top(a: &Path) -> bool {
    #[cfg(test)]
    return TOP.with(|t| {
        let t = t.borrow();
        !t.is_empty() && !t.iter().any(|top| inside(a, top))
    });
    #[cfg(not(test))]
    {
        let _ = a;
        false
    }
}

fn visit() {
    #[cfg(test)]
    VISITED.with(|c| c.set(c.get() + 1));
}

/// Путь строкой в нижнем регистре без `\\?\` — для сравнений (NTFS не различает регистр).
fn key(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    PathBuf::from(s.trim_end_matches('\\').to_lowercase())
}

/// `p` лежит внутри `dir` или совпадает с ним (без учёта регистра).
fn inside(p: &Path, dir: &Path) -> bool {
    key(p).starts_with(key(dir))
}

fn same(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

/// Текст §10.3: установка в профиле пользователя.
pub fn profile_text(path: &Path) -> String {
    format!(
        "zam-server установлен в профиль пользователя ({}): владелец профиля может подменить \
         файлы службы. Перенесите установку в C:\\Program Files\\ZeroAIMemory, данные — в \
         C:\\ProgramData\\ZeroAIMemory; до переноса обновление кнопкой недоступно",
        path.display()
    )
}

/// Том без хранимых прав **[решение исполнителя M8.10]** (§10.1 п. 1: FAT, exFAT, сетевой ресурс).
pub fn fs_text(path: &Path) -> String {
    format!(
        "том {} не хранит права файлов (FAT, exFAT или сетевой ресурс): каталог установки, данных \
         или файл конфигурации не закрыть от записи. Перенесите установку на том NTFS; до переноса \
         обновление кнопкой недоступно",
        path.display()
    )
}

/// Начало текста §10.3 о чужой записи (без команды).
const WRITE_TEXT: &str =
    "каталог установки, данных или файл конфигурации доступны на запись не только администраторам";

/// Текст §10.3 с командой: путь exe — всегда в кавычках.
pub fn write_text(exe: &Path, config: &Path, name: &str) -> String {
    format!(
        "{WRITE_TEXT}: выполните в консоли администратора \"{}\" service install --name {name} \
         --config {}, затем перезапустите службу",
        exe.display(),
        crate::update::job::quote_arg(&config.display().to_string(), true)
    )
}

/// Действие для предка с чужой записью (рецензия T4, решение контроллера): `service install`
/// предков не меняет — убрать запись или перенести установку. `owner` — недоверенный владелец
/// предка (его право менять DACL снимает только смена владельца).
fn ancestor_action(path: &Path, who: &str, owner: Option<&str>) -> String {
    let own = owner
        .map(|o| format!(" (владелец {o} — смените владельца на Администраторов)"))
        .unwrap_or_default();
    format!(
        "уберите право записи у {who} на {p}{own} или перенесите установку/данные в каталог, \
         закрытый для пользователей; service install предков не меняет",
        p = path.display()
    )
}

/// Текст о каталоге-предке `path` с чужой записью `who` (`doctor`, причина режима без кнопки,
/// отказ помощника, предупреждение `service install`).
pub fn ancestor_text(path: &Path, who: &str, owner: Option<&str>) -> String {
    format!(
        "каталог-предок {} доступен на запись {who}: {}",
        path.display(),
        ancestor_action(path, who, owner)
    )
}

/// Текст о промежуточном каталоге `first`, который создаст `service install` (§10.1 п. 3): он
/// унаследует от `parent` запись для `who`.
pub fn created_text(first: &Path, parent: &Path, who: &str) -> String {
    format!(
        "каталог-предок {} будет создан и унаследует от {} право записи для {who}: создайте его \
         заранее с закрытыми правами, {}",
        first.display(),
        parent.display(),
        ancestor_action(parent, who, None)
    )
}

/// Каталог профилей пользователей — путь внутри профиля.
fn in_profile_of(path: &Path, profiles: &Path) -> bool {
    inside(path, profiles) && !same(path, profiles)
}

/// [`in_profile`] с каталогом профилей `profiles`.
fn in_profile_in(path: &Path, profiles: &Path) -> bool {
    in_profile_of(path, profiles)
        || acl::final_path(path).is_ok_and(|f| in_profile_of(&f, profiles))
}

/// Путь (или его итоговый путь после ссылок) лежит в профиле пользователя (каталог профилей —
/// `ProfilesDirectory` реестра, [`acl::profiles_dir`]).
pub fn in_profile(path: &Path) -> bool {
    in_profile_in(path, acl::profiles_dir())
}

/// Явная (не унаследованная) разрешающая запись недоверенному SID с правами из `mask` при
/// владельце `owner` (после смены владельца — новый); NULL DACL — да.
fn explicit_grant(owner: &str, s: &Security, mask: u32, me: Option<&str>) -> bool {
    match &s.dacl {
        None => true,
        Some(aces) => {
            let explicit: Vec<acl::Ace> = aces
                .iter()
                .filter(|a| a.flags & acl::INHERITED == 0)
                .cloned()
                .collect();
            !acl::untrusted(owner, &explicit, mask, true, me).is_empty()
        }
    }
}

/// Записанные и итоговые пути корней целей с SDDL — «внутри дерева» для жёстких ссылок.
fn link_trees(targets: &[Target]) -> Vec<PathBuf> {
    targets
        .iter()
        .filter(|t| t.sddl.is_some())
        .flat_map(|t| std::iter::once(t.path.clone()).chain(acl::final_path(&t.path).ok()))
        .collect()
}

/// Имена файла `path` вне `trees`, если у него несколько жёстких ссылок; одна ссылка — пусто.
fn outside_names(path: &Path, trees: &[PathBuf]) -> io::Result<Vec<String>> {
    if !acl::link_count(path).is_ok_and(|n| n > 1) {
        return Ok(Vec::new());
    }
    Ok(acl::link_names(path)?
        .iter()
        .filter(|n| !trees.iter().any(|t| inside(n, t)))
        .map(|n| n.display().to_string())
        .collect())
}

/// Строка отказа: жёсткая ссылка с именами `names` вне дерева.
fn outside_text(path: &Path, names: &[String]) -> String {
    format!(
        "{} — жёсткая ссылка за пределами дерева: {}",
        path.display(),
        names.join(", ")
    )
}

/// Ближайший существующий путь (сам `path` или предок).
fn existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.exists())
}

/// Учётные записи SID строкой через запятую.
fn names(sids: &[String]) -> String {
    sids.iter()
        .map(|s| acl::account_name(s))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Чужая запись у предка: недоверенные SID (владелец — первым) и недоверенный владелец.
struct AncestorIssue {
    who: Vec<String>,
    owner: Option<String>,
}

impl AncestorIssue {
    /// [`ancestor_text`] предка `path`.
    fn text(&self, path: &Path) -> String {
        let owner = self.owner.as_deref().map(acl::account_name);
        ancestor_text(path, &names(&self.who), owner.as_deref())
    }
}

/// Чужая запись у предка (§10.1 п. 1): владелец не доверенный (кроме `me`) или разрешающая
/// запись чужому с [`acl::ANCESTOR_MASK`] (записи только для наследников не применяются).
/// `None` — предок в порядке.
fn ancestor_issue(s: &Security, me: Option<&str>) -> Option<AncestorIssue> {
    let trusted = |sid: &str| acl::trusted_owner(sid) || me == Some(sid);
    let owner = (!trusted(&s.owner)).then(|| s.owner.clone());
    let mut who: Vec<String> = owner.iter().cloned().collect();
    match &s.dacl {
        None => who.push(acl::SID_EVERYONE.to_string()),
        Some(aces) => {
            for sid in acl::untrusted(&s.owner, aces, acl::ANCESTOR_MASK, false, me) {
                if !who.contains(&sid) {
                    who.push(sid);
                }
            }
        }
    }
    (!who.is_empty()).then_some(AncestorIssue { who, owner })
}

/// Первый недостающий каталог пути `path` (его создаст `service install`, §10.1 п. 3) и его
/// существующий родитель; родитель `path` есть — `None` (промежуточных каталогов не будет).
fn first_missing(path: &Path) -> Option<(&Path, &Path)> {
    let parent = path.parent()?;
    if parent.exists() {
        return None;
    }
    let mut first = parent;
    while let Some(p) = first.parent() {
        if p.exists() {
            return Some((first, p));
        }
        first = p;
    }
    None
}

/// Промежуточный каталог, который создаст `service install` для `path`, унаследует запись
/// недоверенным от существующего родителя: текст [`created_text`]; нет — `None`.
fn created_issue(path: &Path, me: Option<&str>) -> Option<(PathBuf, String)> {
    let (first, parent) = first_missing(path)?;
    if above_top(parent) {
        return None;
    }
    let s = acl::security(parent).ok()?;
    let who = acl::inherited_by_subdir(s.dacl.as_deref()?, acl::ANCESTOR_MASK, me);
    (!who.is_empty()).then(|| {
        (
            first.to_path_buf(),
            created_text(first, parent, &names(&who)),
        )
    })
}

/// Предки `path` (без него) до корня тома — и записанного пути, и итогового; подъём
/// останавливается на корне другой цели-каталога `stop` (его предков проверяет своя цель).
fn ancestors(path: &Path, stop: &[&Path]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen = HashSet::new();
    let fin = acl::final_path(path).ok();
    for start in std::iter::once(path.to_path_buf()).chain(fin) {
        for a in start.ancestors().skip(1) {
            if stop.iter().any(|s| same(s, a)) || above_top(a) {
                break;
            }
            if a.exists() && seen.insert(key(a)) {
                out.push(a.to_path_buf());
            }
        }
    }
    out
}

/// Обход без перехода по ссылкам: каждый объект под `dir` (без него), кроме поддеревьев
/// `skip`. `f` получает путь и `symlink_metadata`; ошибка чтения каталога — в `errors`.
fn walk(
    dir: &Path,
    skip: &[PathBuf],
    errors: &mut Vec<String>,
    f: &mut dyn FnMut(&Path, &std::fs::Metadata) -> io::Result<()>,
) -> io::Result<()> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            errors.push(format!("{}: {e}", dir.display()));
            return Ok(());
        }
    };
    for entry in rd {
        let p = match entry {
            Ok(e) => e.path(),
            Err(e) => {
                errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        visit();
        if skip.contains(&key(&p)) {
            continue;
        }
        let md = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) => {
                errors.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        f(&p, &md)?;
        if md.is_dir() && !is_reparse(&md) {
            walk(&p, skip, errors, f)?;
        }
    }
    Ok(())
}

fn is_reparse(md: &std::fs::Metadata) -> bool {
    std::os::windows::fs::MetadataExt::file_attributes(md) & acl::ATTR_REPARSE_POINT != 0
}
