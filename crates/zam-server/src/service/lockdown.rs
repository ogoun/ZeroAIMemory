//! Windows: права каталогов установки, данных и `config.toml` (M8.10 §10).
//!
//! **Цели** ([`targets`]): каталог установки (каталог exe), каталог данных, `[ml] models_dir` и
//! `[backup] dir` вне данных, файл `[vault] master_key_file` (только проверка), `--config`. У
//! каждой — свой защищённый DACL (`vault::acl::*_SDDL`), владелец — BUILTIN\Administrators.
//!
//! **`service install`** ([`apply`], §10.1): сначала предпроверки без изменений
//! ([`preflight`]: ФС с ACL, сам каталог не ссылка, итоговый путь, предки до корня тома, профиль
//! пользователя, ссылки и жёсткие ссылки наружу в дереве); ссылки в дереве и жёсткие ссылки
//! наружу — отказ со списком, остальное — предупреждение и режим без кнопки обновления. Затем
//! привилегии, корень (владелец и защищённый DACL; наследуемые записи система разносит сама) и
//! свой обход потомков: недоверенный владелец → BA, явные записи чужим → пустой незащищённый DACL
//! (только унаследованные), защищённые DACL из доверенных SID (`master.key`, `update\bin`) не
//! трогаются, вложенные цели — своей политикой. Корень уже в нужном виде — обход не делается.
//!
//! **Проверки** ([`check`], §10.2): `doctor` (`acl:*`), режим без кнопки `update::job::detect_mode`
//! и WARN при старте службы ([`no_button_reason`]), отказ помощника обновления
//! ([`helper_refusal`]) — одна функция: корень, его наследуемые записи, предки; `--full` — обход.
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use super::{ServiceError, absolute_in};
use crate::config::ServerConfig;
use crate::vault::acl::{self, INHERITED, Security};

/// Сколько примеров показывает строка проверки обхода.
const FIRST: usize = 5;

#[cfg(test)]
thread_local! {
    /// Объектов, посещённых обходом дерева в этом потоке (тест повторного `service install`).
    static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn visit() {
    #[cfg(test)]
    VISITED.with(|c| c.set(c.get() + 1));
}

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
    fn dir(self) -> bool {
        !matches!(self, Part::Config | Part::Key)
    }

    /// Чужое чтение — предупреждение (конфигурация, данные, копии, ключ; установку и модели
    /// пользователи читают законно).
    fn private(self) -> bool {
        matches!(self, Part::Config | Part::Data | Part::Backups | Part::Key)
    }
}

/// Объект политики прав.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub part: Part,
    /// Абсолютный путь (файл — для `Config`, `Key`).
    pub path: PathBuf,
    /// Защищённый DACL цели; `None` — только проверка (`Key`).
    pub sddl: Option<&'static str>,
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

/// Причина режима без кнопки — с приоритетом: профиль, ФС, чужая запись.
fn rank(no_button: &mut Option<(u8, String)>, r: u8, text: String) {
    if no_button.as_ref().is_none_or(|(have, _)| r < *have) {
        *no_button = Some((r, text));
    }
}

/// Каталог профилей пользователей — путь внутри профиля.
fn in_profile_of(path: &Path, profiles: &Path) -> bool {
    inside(path, profiles) && !same(path, profiles)
}

/// Путь (или его итоговый путь после ссылок) лежит в профиле пользователя (каталог профилей —
/// `ProfilesDirectory` реестра, [`acl::profiles_dir`]).
pub fn in_profile(path: &Path) -> bool {
    let profiles = acl::profiles_dir();
    in_profile_of(path, profiles)
        || acl::final_path(path).is_ok_and(|f| in_profile_of(&f, profiles))
}

/// Ближайший существующий путь (сам `path` или предок).
fn existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.exists())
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

/// Учётные записи SID строкой через запятую.
fn names(sids: &[String]) -> String {
    sids.iter()
        .map(|s| acl::account_name(s))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Чужая запись у предка (§10.1 п. 1): владелец не доверенный (кроме `me`) или разрешающая
/// запись чужому с [`acl::ANCESTOR_MASK`] (записи только для наследников не применяются).
/// `None` — предок в порядке.
fn ancestor_issue(s: &Security, me: Option<&str>) -> Option<Vec<String>> {
    let trusted = |sid: &str| acl::trusted_owner(sid) || me == Some(sid);
    let mut who = Vec::new();
    if !trusted(&s.owner) {
        who.push(s.owner.clone());
    }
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
    (!who.is_empty()).then_some(who)
}

/// Предки `path` (без него) до корня тома — и записанного пути, и итогового; подъём
/// останавливается на корне другой цели-каталога `stop` (его предков проверяет своя цель).
fn ancestors(path: &Path, stop: &[&Path]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen = HashSet::new();
    let fin = acl::final_path(path).ok();
    for start in std::iter::once(path.to_path_buf()).chain(fin) {
        for a in start.ancestors().skip(1) {
            if stop.iter().any(|s| same(s, a)) {
                break;
            }
            if a.exists() && seen.insert(key(a)) {
                out.push(a.to_path_buf());
            }
        }
    }
    out
}

/// Корни целей-каталогов, кроме `t`.
fn other_dirs<'a>(targets: &'a [Target], t: &Target) -> Vec<&'a Path> {
    targets
        .iter()
        .filter(|o| o.part.dir() && o.part != t.part)
        .map(|o| o.path.as_path())
        .collect()
}

/// Своя политика внутри обхода `t`: другие цели (каталоги и конфигурация), лежащие в нём. Файл
/// ключа — не своя политика: обход меняет его недоверенного владельца на BA (ключ, созданный
/// запуском из консоли, перестаёт читаться этим пользователем), а защищённый DACL ключа из
/// доверенных SID не трогает.
fn own_policy(targets: &[Target], t: &Target) -> Vec<PathBuf> {
    targets
        .iter()
        .filter(|o| o.part != t.part && o.part != Part::Key)
        .filter(|o| inside(&o.path, &t.path) && !same(&o.path, &t.path))
        .map(|o| key(&o.path))
        .collect()
}

/// Корень цели уже в нужном виде (§10.1 п. 6): защищённый DACL ровно из записей её SDDL и (при
/// `owner`) владелец BUILTIN\Administrators.
fn root_ok(t: &Target, owner: bool) -> bool {
    let Some(sddl) = t.sddl else { return false };
    let (Ok(have), Ok(want)) = (acl::security(&t.path), acl::sddl_security(sddl)) else {
        return false;
    };
    have.protected && have.dacl == want.dacl && (!owner || have.owner == acl::SID_ADMINS)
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

/// Ссылки и жёсткие ссылки наружу в дереве `root` (§10.1 п. 1): точки повторной обработки,
/// имена файла вне `trees` (итоговые пути корней целей); ошибки чтения — тоже отказ.
fn tree_links(root: &Path, skip: &[PathBuf], trees: &[PathBuf]) -> Vec<String> {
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
fn preflight_in(targets: &[Target], profiles: &Path, owner: bool, me: Option<&str>) -> Preflight {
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
fn run(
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

/// Замечание проверки прав.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub part: Part,
    /// Объект: корень, файл установки, предок или объект дерева.
    pub path: PathBuf,
    /// `error` — чужая запись или недоверенный владелец; иначе `warn`.
    pub error: bool,
    /// Для человека: «доступен на запись <учётные записи>» и т. п.
    pub text: String,
}

/// Кому доверять, кроме SYSTEM, администраторов и TrustedInstaller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Никому (`doctor`).
    Admins,
    /// Учётной записи процесса (служба — SYSTEM; помощник из консоли администратора — он сам):
    /// правило `vault::acl::process_is_owner_or_trusted`.
    Process,
}

impl Trust {
    fn me(self) -> Option<&'static str> {
        match self {
            Trust::Admins => None,
            Trust::Process => acl::process_sid(),
        }
    }
}

/// Объекты проверки цели: корень; у установки ещё `zam-server.exe`, `*.dll`, `qdrant\` и его
/// файлы (§10.2).
fn objects(t: &Target) -> Vec<PathBuf> {
    let mut out = vec![t.path.clone()];
    if t.part == Part::Install {
        out.push(t.path.join(crate::update::apply::exe_name()));
        if let Ok(rd) = std::fs::read_dir(&t.path) {
            let mut dlls: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))
                .collect();
            dlls.sort();
            out.extend(dlls);
        }
        let q = t.path.join("qdrant");
        if q.is_dir() {
            out.push(q.clone());
            if let Ok(rd) = std::fs::read_dir(&q) {
                let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                files.sort();
                out.extend(files);
            }
        }
    }
    out
}

/// Владелец и записи объекта `s`: недоверенный владелец и чужая запись — «доступен на запись»
/// (владелец меняет DACL), чужое чтение (`readers`) — «доступен на чтение».
fn object_issues(s: &Security, me: Option<&str>, readers: bool) -> (Vec<String>, Vec<String>) {
    let trusted = |sid: &str| acl::trusted_owner(sid) || me == Some(sid);
    let mut write = Vec::new();
    if !trusted(&s.owner) {
        write.push(s.owner.clone());
    }
    let mut read = Vec::new();
    match &s.dacl {
        None => write.push(acl::SID_EVERYONE.to_string()),
        Some(aces) => {
            for sid in acl::untrusted(&s.owner, aces, acl::WRITE_MASK, true, me) {
                if !write.contains(&sid) {
                    write.push(sid);
                }
            }
            if readers {
                read = acl::untrusted(&s.owner, aces, acl::READ_MASK, true, me)
                    .into_iter()
                    .filter(|sid| !write.contains(sid))
                    .collect();
            }
        }
    }
    (write, read)
}

/// Проверка прав целей (§10.2, `doctor`): корень (и файлы установки), его наследуемые записи,
/// предки; `full` — обход дерева со ссылками. Чужая запись или недоверенный владелец — `error`
/// (у ключа — предупреждение: его каталог не меняется), чужое чтение конфигурации, данных,
/// копий и ключа — предупреждение. Нет объекта — нет замечаний.
pub fn check(targets: &[Target], full: bool) -> Vec<Finding> {
    check_with(targets, full, Trust::Admins)
}

/// [`check`] с доверием `trust`: сначала объекты всех целей, затем предки и обход (первое
/// замечание — о самом объекте, а не о предке).
pub fn check_with(targets: &[Target], full: bool, trust: Trust) -> Vec<Finding> {
    let me = trust.me();
    let mut out = Vec::new();
    let mut push = |part: Part, path: &Path, error: bool, text: String| {
        out.push(Finding {
            part,
            path: path.to_path_buf(),
            error,
            text,
        })
    };
    for t in targets {
        let error = t.part != Part::Key;
        for o in objects(t) {
            let s = match acl::security(&o) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    push(t.part, &o, error, format!("права не прочитаны: {e}"));
                    continue;
                }
            };
            let (write, read) = object_issues(&s, me, t.part.private());
            if !write.is_empty() {
                push(
                    t.part,
                    &o,
                    error,
                    format!("доступен на запись {}", names(&write)),
                );
            }
            if !read.is_empty() {
                push(
                    t.part,
                    &o,
                    false,
                    format!("доступен на чтение {}", names(&read)),
                );
            }
        }
    }
    let mut seen = HashSet::new();
    let profiles = acl::profiles_dir();
    for t in targets {
        let error = t.part != Part::Key;
        if !t.path.exists() {
            continue;
        }
        if t.part == Part::Key
            && targets
                .iter()
                .any(|o| o.part.dir() && t.path.parent().is_some_and(|p| inside(p, &o.path)))
        {
            // ключ в каталоге цели: каталог проверяет его цель
        } else {
            if in_profile_of(&t.path, profiles) && seen.insert(format!("p:{}", t.part.code())) {
                push(t.part, &t.path, false, profile_text(&t.path));
            }
            if let Ok(f) = acl::final_path(&t.path)
                && !same(&f, &t.path)
            {
                push(
                    t.part,
                    &t.path,
                    false,
                    format!("итоговый путь после ссылок — {}", f.display()),
                );
            }
            // у файла первый предок — его каталог (переименование подменяет файл)
            for a in ancestors(&t.path, &other_dirs(targets, t)) {
                if !seen.insert(format!("a:{}", key(&a).display())) {
                    continue;
                }
                match acl::security(&a) {
                    Ok(s) => {
                        if let Some(w) = ancestor_issue(&s, me) {
                            push(
                                t.part,
                                &a,
                                error,
                                format!("предок: доступен на запись {}", names(&w)),
                            );
                        }
                    }
                    Err(e) => push(
                        t.part,
                        &a,
                        error,
                        format!("предок: права не прочитаны: {e}"),
                    ),
                }
            }
        }
        if full && t.part.dir() && t.sddl.is_some() {
            tree_findings(targets, t, me, &mut push);
        }
    }
    out
}

/// Обход дерева цели `t` для `doctor --full`: ссылки, жёсткие ссылки наружу, недоверенные
/// владельцы, явная чужая запись — по строке на вид с числом и первыми примерами.
fn tree_findings(
    targets: &[Target],
    t: &Target,
    me: Option<&str>,
    push: &mut dyn FnMut(Part, &Path, bool, String),
) {
    let trees: Vec<PathBuf> = targets
        .iter()
        .filter(|o| o.sddl.is_some())
        .flat_map(|o| std::iter::once(o.path.clone()).chain(acl::final_path(&o.path).ok()))
        .collect();
    let links = tree_links(&t.path, &own_policy(targets, t), &trees);
    let mut bad: Vec<String> = Vec::new();
    let mut errors = Vec::new();
    let _ = walk(
        &t.path,
        &own_policy(targets, t),
        &mut errors,
        &mut |p, md| {
            if is_reparse(md) {
                return Ok(());
            }
            if let Ok(s) = acl::security(p) {
                let trusted = acl::trusted_owner(&s.owner) || me == Some(s.owner.as_str());
                if !trusted || explicit_write(&s, me) {
                    bad.push(p.display().to_string());
                }
            }
            Ok(())
        },
    );
    for (what, list) in [
        ("ссылки и жёсткие ссылки наружу", links),
        ("недоверенный владелец или явная чужая запись", bad),
    ] {
        if !list.is_empty() {
            let more = list.len().saturating_sub(FIRST);
            let mut text = format!("в дереве {what}: {}", list.len());
            text.push_str(&format!(" — {}", list[..list.len().min(FIRST)].join("; ")));
            if more > 0 {
                text.push_str(&format!(" и ещё {more}"));
            }
            push(t.part, &t.path, true, text);
        }
    }
}

/// Явная разрешающая запись чужому с правом записи.
fn explicit_write(s: &Security, me: Option<&str>) -> bool {
    match &s.dacl {
        None => true,
        Some(aces) => {
            let explicit: Vec<acl::Ace> = aces
                .iter()
                .filter(|a| a.flags & INHERITED == 0)
                .cloned()
                .collect();
            !acl::untrusted(&s.owner, &explicit, acl::WRITE_MASK, true, me).is_empty()
        }
    }
}

/// Цели, которым доверяют помощник обновления и кнопка (§10.2): установка (с `zam-server.exe`),
/// данные **[решение исполнителя M8.10]** (там `update\bin` и `stage` помощника), конфигурация.
fn update_targets(exe_dir: &Path, config: &Path, data_dir: &Path) -> Vec<Target> {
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

/// Причина режима без кнопки обновления на Windows (§10.2–§10.3) для `detect_mode` и WARN при
/// старте службы: профиль, том без прав, затем чужая запись в установку, данные, конфигурацию
/// или их предков (доверие — учётная запись процесса, [`Trust::Process`]). `None` — кнопка есть.
pub fn no_button_reason(
    exe_dir: &Path,
    config: &Path,
    cfg: &ServerConfig,
    name: &str,
) -> Option<String> {
    let ts = update_targets(exe_dir, config, &cfg.data_dir);
    if let Some(t) = ts.iter().find(|t| in_profile(&t.path)) {
        return Some(profile_text(&t.path));
    }
    for t in &ts {
        if let Some(e) = existing(&t.path)
            && let Ok(false) = acl::persistent_acls(e)
        {
            return Some(fs_text(
                &acl::volume_root(e).unwrap_or_else(|_| e.to_path_buf()),
            ));
        }
    }
    check_with(&ts, false, Trust::Process)
        .iter()
        .any(|f| f.error)
        .then(|| {
            write_text(
                &exe_dir.join(crate::update::apply::exe_name()),
                config,
                name,
            )
        })
}

/// Отказ помощника обновления на Windows (§10.2–§10.3): первое замечание об установке,
/// `zam-server.exe`, данных, конфигурации или их предках — «помощник обновления не запущен:
/// <объект> доступен на запись <учётная запись> — выполните <команда>». `None` — можно.
pub fn helper_refusal(
    exe_dir: &Path,
    config: &Path,
    data_dir: &Path,
    command: &str,
) -> Option<String> {
    let ts = update_targets(exe_dir, config, data_dir);
    let f = check_with(&ts, false, Trust::Process)
        .into_iter()
        .find(|f| f.error)?;
    let text = f.text.strip_prefix("предок: ").unwrap_or(&f.text);
    Some(format!(
        "помощник обновления не запущен: {} {text} — выполните {command}",
        f.path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::acl::{DATA_DIR_SDDL, INSTALL_DIR_SDDL, KEY_FILE_SDDL, PRIVATE_DIR_SDDL};

    /// Каталог теста — полный путь без `..`.
    fn test_dir(name: &str) -> PathBuf {
        std::path::absolute(crate::test_util::dir_in_target(name)).unwrap()
    }

    /// Смена владельца на BA требует повышенной консоли (F31): без неё — пропуск локально,
    /// в CI (`CI=true`, исполнитель Windows повышен) — паника.
    fn elevated() -> bool {
        if acl::is_elevated() {
            return true;
        }
        assert!(
            !std::env::var("CI").is_ok_and(|v| v == "true"),
            "CI: тест прав требует повышенной консоли"
        );
        eprintln!("пропуск: нужна повышенная консоль");
        false
    }

    /// Каталог теста снова доступен учётной записи процесса (следующий прогон без повышения
    /// удаляет его).
    fn release(dir: &Path) {
        let me = acl::process_sid().unwrap();
        acl::protect(
            dir,
            &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{me})"),
            false,
        )
        .unwrap();
    }

    fn dacl(path: &Path) -> String {
        let s = acl::sddl(path).unwrap();
        s[s.find("D:").unwrap()..].to_string()
    }

    /// Защищённый DACL объекта — ровно записи SDDL `sddl` (флаг `AI` система ставит сама).
    fn is_dacl(path: &Path, sddl: &str) -> bool {
        let (have, want) = (
            acl::security(path).unwrap(),
            acl::sddl_security(sddl).unwrap(),
        );
        have.protected && have.dacl == want.dacl
    }

    /// Имя «Прошедших проверку» (зависит от языка системы).
    fn au_name() -> String {
        acl::account_name("S-1-5-11")
    }

    fn visited() -> usize {
        VISITED.with(|c| c.get())
    }

    fn cfg_with(data: &str) -> ServerConfig {
        ServerConfig {
            data_dir: PathBuf::from(data),
            ..ServerConfig::default()
        }
    }

    /// Каталог с «Изменением» для «Прошедших проверку» (защищённый, как на `H:\` по умолчанию).
    fn au_modify(dir: &Path) {
        let me = acl::process_sid().unwrap();
        acl::protect(
            dir,
            &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{me})(A;OICI;0x1301bf;;;AU)"),
            false,
        )
        .unwrap();
    }

    /// `mklink /J link target` (без прав администратора).
    fn junction(link: &Path, target: &Path) {
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink /J: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// §10.1: каталог установки с «Изменением» для AU — после `service install` защищённый DACL
    /// установки без унаследованных записей, у AU и BU нет записи, владелец BA; явная запись
    /// «Все» у файла снята.
    #[test]
    fn protect_install_from_au_modify() {
        if !elevated() {
            return;
        }
        let d = test_dir("lockdown-au");
        let inst = d.join("inst");
        std::fs::create_dir(&inst).unwrap();
        au_modify(&inst);
        std::fs::write(inst.join("zam-server.exe"), b"x").unwrap();
        std::fs::write(inst.join("config.toml"), b"").unwrap();
        let f = inst.join("readme.txt");
        std::fs::write(&f, b"x").unwrap();
        acl::protect(&f, "D:(A;;FA;;;WD)", false).unwrap();
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        apply(&ts, false).unwrap();
        let s = dacl(&inst);
        assert!(s.starts_with("D:P") && !s.contains(";ID;"), "{s}");
        assert!(acl::foreign_writers(&inst).unwrap().is_empty(), "{s}");
        assert_eq!(acl::owner_sid(&inst).unwrap(), acl::SID_ADMINS);
        assert!(acl::foreign_writers(&f).unwrap().is_empty());
        assert!(!dacl(&f).contains(";;;WD)"), "{}", dacl(&f));
        assert!(
            check(&ts, true)
                .iter()
                .all(|x| !x.error || !inside(&x.path, &inst))
        );
        release(&inst);
    }

    /// §10.1 п. 1: junction в дереве — отказ со списком; ни корень, ни цель ссылки не меняются
    /// (без повышения: отказ — до привилегий).
    #[test]
    fn junction_in_tree_refused_target_untouched() {
        let d = test_dir("lockdown-junction");
        let inst = d.join("inst");
        let outside = d.join("outside");
        std::fs::create_dir_all(&inst).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), b"x").unwrap();
        junction(&inst.join("link"), &outside);
        let (inst_before, out_before) = (acl::sddl(&inst).unwrap(), acl::sddl(&outside).unwrap());
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        let pre = preflight(&ts);
        assert_eq!(pre.refusals.len(), 1, "{pre:?}");
        assert!(pre.refusals[0].contains("link") && pre.refusals[0].contains("ссылка"));
        let e = apply(&ts, false).unwrap_err();
        assert!(e.message.contains("ничего не изменено"), "{}", e.message);
        assert_eq!(acl::sddl(&inst).unwrap(), inst_before);
        assert_eq!(acl::sddl(&outside).unwrap(), out_before);
        assert!(
            !d.join("inst").join("data").exists(),
            "каталог данных не создан"
        );
        std::fs::remove_dir(inst.join("link")).unwrap();
    }

    /// §10.1 п. 1 **[решение исполнителя M8.10]**: жёсткая ссылка внутри дерева — можно, имя
    /// вне дерева — отказ с этим именем.
    #[test]
    fn hardlink_inside_ok_outside_refused() {
        let d = test_dir("lockdown-hardlink");
        let inst = d.join("inst");
        std::fs::create_dir_all(inst.join("sub")).unwrap();
        std::fs::write(inst.join("a"), b"x").unwrap();
        std::fs::hard_link(inst.join("a"), inst.join("sub").join("b")).unwrap();
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        assert!(preflight(&ts).refusals.is_empty(), "{:?}", preflight(&ts));
        let outside = d.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("c"), b"y").unwrap();
        std::fs::hard_link(outside.join("c"), inst.join("c")).unwrap();
        let pre = preflight(&ts);
        assert_eq!(pre.refusals.len(), 1, "{pre:?}");
        assert!(
            pre.refusals[0].contains("жёсткая ссылка")
                && pre.refusals[0].to_lowercase().contains(r"outside\c"),
            "{}",
            pre.refusals[0]
        );
        // в другой цели (копии вне данных) — тоже внутри обрабатываемого дерева
        let mut cfg = cfg_with("data");
        cfg.backup.dir = Some(outside.clone());
        let ts = targets(&inst, &inst.join("config.toml"), &cfg);
        assert!(preflight(&ts).refusals.is_empty(), "{:?}", preflight(&ts));
    }

    /// §10.1 п. 4: защищённые DACL из доверенных SID (`master.key`, `update\bin`) не меняются.
    #[test]
    fn master_key_and_update_bin_untouched() {
        if !elevated() {
            return;
        }
        let d = test_dir("lockdown-key");
        let inst = d.join("inst");
        let data = inst.join("data");
        std::fs::create_dir_all(data.join("update")).unwrap();
        au_modify(&inst);
        let key = data.join("master.key");
        std::fs::write(&key, b"k").unwrap();
        acl::protect(&key, KEY_FILE_SDDL, true).unwrap();
        let bin = data.join("update").join("bin");
        acl::create_dir_with(&bin, PRIVATE_DIR_SDDL).unwrap();
        acl::set_owner_admins(&bin).unwrap();
        std::fs::write(bin.join("zam-server.exe"), b"x").unwrap();
        let (k0, b0) = (acl::sddl(&key).unwrap(), acl::sddl(&bin).unwrap());
        std::fs::write(inst.join("config.toml"), b"").unwrap();
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        apply(&ts, false).unwrap();
        assert_eq!(acl::sddl(&key).unwrap(), k0);
        assert_eq!(acl::sddl(&bin).unwrap(), b0);
        release(&inst);
        release(&data);
        release(&bin);
    }

    /// §10.1: данные внутри установки — своя политика (только SYSTEM и администраторы, без
    /// чтения пользователями), установка — своя; конфигурация — без наследования.
    #[test]
    fn data_inside_install_own_policy() {
        if !elevated() {
            return;
        }
        let d = test_dir("lockdown-nested");
        let inst = d.join("inst");
        std::fs::create_dir_all(inst.join("data").join("users")).unwrap();
        au_modify(&inst);
        std::fs::write(inst.join("data").join("system.db"), b"x").unwrap();
        std::fs::write(inst.join("config.toml"), b"").unwrap();
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        apply(&ts, false).unwrap();
        assert!(is_dacl(&inst, INSTALL_DIR_SDDL), "{}", dacl(&inst));
        assert!(is_dacl(&inst.join("data"), DATA_DIR_SDDL));
        assert!(is_dacl(&inst.join("config.toml"), acl::CONFIG_SDDL));
        let db = dacl(&inst.join("data").join("system.db"));
        assert!(!db.contains(";;;BU)") && !db.contains(";;;AU)"), "{db}");
        release(&inst);
        release(&inst.join("data"));
    }

    /// §10.1 п. 1, §10.3: установка в профиле и предок с чужой записью — предупреждения
    /// (установка продолжается), причина режима без кнопки — текст о профиле.
    #[test]
    fn profile_ancestor_warns_no_button() {
        let d = test_dir("lockdown-profile");
        let profiles = d.join("Users");
        let home = profiles.join("u");
        let inst = home.join("zam");
        std::fs::create_dir_all(&inst).unwrap();
        au_modify(&home);
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        let pre = preflight_in(&ts, &profiles, true, None);
        assert!(pre.refusals.is_empty(), "{pre:?}");
        assert_eq!(pre.no_button.as_deref(), Some(profile_text(&inst).as_str()));
        assert!(
            pre.warnings
                .iter()
                .any(|w| w.contains("профиль пользователя"))
        );
        assert!(
            pre.warnings
                .iter()
                .any(|w| w.contains(&home.display().to_string()) && w.contains(&au_name())),
            "{:?}",
            pre.warnings
        );
        // профиль целиком закрывать нельзя
        let whole = targets(&home, &home.join("config.toml"), &cfg_with("data"));
        assert!(
            !preflight_in(&whole, &profiles, true, None)
                .refusals
                .is_empty()
        );
        assert!(in_profile_of(&inst, &profiles) && !in_profile_of(&profiles, &profiles));
    }

    /// §10.1 п. 6: повторный `service install` — корень в нужном виде, обход не делается
    /// (счётчик посещённых — 0). Без повышения — та же логика без смены владельца на
    /// SDDL с `OWNER RIGHTS` (иначе каталог закрылся бы от процесса теста).
    #[test]
    fn second_run_skips_walk() {
        let d = test_dir("lockdown-second");
        let inst = d.join("inst");
        std::fs::create_dir_all(inst.join("a").join("b")).unwrap();
        std::fs::write(inst.join("a").join("b").join("f"), b"x").unwrap();
        au_modify(&inst);
        let (ts, owner, me) = if elevated() {
            std::fs::write(inst.join("config.toml"), b"").unwrap();
            (
                targets(&inst, &inst.join("config.toml"), &cfg_with("data")),
                true,
                None,
            )
        } else {
            let t = Target {
                part: Part::Install,
                path: inst.clone(),
                sddl: Some("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)"),
            };
            (vec![t], false, acl::process_sid())
        };
        run(&ts, false, owner, me).unwrap();
        assert!(visited() > 0);
        VISITED.with(|c| c.set(0));
        let lines = run(&ts, false, owner, me).unwrap();
        assert_eq!(visited(), 0, "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("уже закрыт")), "{lines:?}");
        if owner {
            release(&inst);
            release(&inst.join("data"));
        }
    }

    /// Обход без смены владельца (логика §10.1 п. 4 без повышения): явная запись «Все» у
    /// файла — сброс к унаследованным; защищённый DACL из доверенных — без изменений; вложенная
    /// цель — своей политикой; `--print` ничего не меняет.
    #[test]
    fn walk_resets_explicit_foreign_keeps_trusted() {
        let d = test_dir("lockdown-walk");
        let inst = d.join("inst");
        std::fs::create_dir_all(inst.join("sub")).unwrap();
        au_modify(&inst);
        let f = inst.join("sub").join("f");
        std::fs::write(&f, b"x").unwrap();
        acl::protect(&f, "D:(A;;FA;;;WD)", false).unwrap();
        let k = inst.join("k");
        std::fs::write(&k, b"x").unwrap();
        acl::protect(&k, KEY_FILE_SDDL, false).unwrap();
        let nested = inst.join("nested");
        std::fs::create_dir(&nested).unwrap();
        acl::protect(&nested, "D:(A;OICI;FA;;;WD)", false).unwrap();
        let k0 = acl::sddl(&k).unwrap();
        let me = acl::process_sid();
        let root_sddl = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)";
        let ts = vec![
            Target {
                part: Part::Install,
                path: inst.clone(),
                sddl: Some(root_sddl),
            },
            Target {
                part: Part::Data,
                path: nested.clone(),
                sddl: Some("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)"),
            },
        ];
        let before = acl::sddl(&inst).unwrap();
        let plan = run(&ts, true, false, me).unwrap();
        assert!(plan.iter().any(|l| l.contains("станет")), "{plan:?}");
        assert_eq!(
            acl::sddl(&inst).unwrap(),
            before,
            "--print ничего не меняет"
        );
        run(&ts, false, false, me).unwrap();
        assert!(!dacl(&f).contains(";;;WD)"), "{}", dacl(&f));
        assert!(!acl::security(&f).unwrap().protected);
        assert_eq!(acl::sddl(&k).unwrap(), k0);
        assert!(
            is_dacl(&nested, "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)"),
            "{}",
            dacl(&nested)
        );
        assert!(!dacl(&inst).contains(";;;AU)"));
    }

    /// Review Focus 2: раскладка по умолчанию — данные внутри установки, поколения копий
    /// связаны жёсткими ссылками, `master.key` и `update\bin` с защищёнными DACL: `service
    /// install` проходит, ключ и `update\bin` не тронуты, повторный запуск дерево не обходит.
    #[test]
    fn lockdown_default_layout_hardlinked_backups() {
        let d = test_dir("lockdown-default");
        let inst = d.join("inst");
        let data = inst.join("data");
        let b1 = data.join("backups").join("2026-01-01_000000").join("blobs");
        let b2 = data.join("backups").join("2026-01-02_000000").join("blobs");
        std::fs::create_dir_all(&b1).unwrap();
        std::fs::create_dir_all(&b2).unwrap();
        std::fs::create_dir_all(data.join("update")).unwrap();
        std::fs::write(b1.join("ab"), b"blob").unwrap();
        std::fs::hard_link(b1.join("ab"), b2.join("ab")).unwrap();
        std::fs::write(inst.join("zam-server.exe"), b"x").unwrap();
        std::fs::write(inst.join("config.toml"), b"").unwrap();
        let ts = targets(&inst, &inst.join("config.toml"), &cfg_with("data"));
        // предпроверка без повышения: поколения связаны внутри дерева — не отказ
        assert!(preflight(&ts).refusals.is_empty(), "{:?}", preflight(&ts));
        if !elevated() {
            return;
        }
        au_modify(&inst);
        let key = data.join("master.key");
        std::fs::write(&key, b"k").unwrap();
        acl::protect(&key, KEY_FILE_SDDL, true).unwrap();
        let bin = data.join("update").join("bin");
        acl::create_dir_with(&bin, PRIVATE_DIR_SDDL).unwrap();
        acl::set_owner_admins(&bin).unwrap();
        let (k0, b0) = (acl::sddl(&key).unwrap(), acl::sddl(&bin).unwrap());
        apply(&ts, false).unwrap();
        assert_eq!(acl::sddl(&key).unwrap(), k0);
        assert_eq!(acl::sddl(&bin).unwrap(), b0);
        assert_eq!(std::fs::read(b2.join("ab")).unwrap(), b"blob");
        VISITED.with(|c| c.set(0));
        apply(&ts, false).unwrap();
        assert_eq!(visited(), 0);
        release(&inst);
        release(&data);
        release(&bin);
    }

    /// §10.2: проверка видит чужую запись корня (error) и чужое чтение конфигурации (warn);
    /// текст отказа помощника — дословно §10.3, первым — сам объект, а не предок.
    #[test]
    fn check_and_helper_refusal() {
        let d = test_dir("lockdown-check");
        let inst = d.join("inst");
        std::fs::create_dir_all(inst.join("data")).unwrap();
        let me = acl::process_sid().unwrap();
        acl::protect(
            &inst,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)",
            false,
        )
        .unwrap();
        let config = inst.join("config.toml");
        std::fs::write(&config, b"").unwrap();
        acl::protect(&config, "D:P(A;;FA;;;OW)(A;;FR;;;BU)", false).unwrap();
        let ts = update_targets(&inst, &config, Path::new("data"));
        let f = check_with(&ts, false, Trust::Process);
        assert!(
            f.iter()
                .any(|x| x.part == Part::Config && !x.error && x.text.contains("на чтение")),
            "{f:?}"
        );
        assert!(
            helper_refusal(&inst, &config, Path::new("data"), "CMD")
                .is_none_or(|r| !r.contains("config.toml"))
        );
        acl::protect(
            &config,
            &format!("D:P(A;;FA;;;{me})(A;;0x1301bf;;;AU)"),
            false,
        )
        .unwrap();
        let r = helper_refusal(&inst, &config, Path::new("data"), "CMD").unwrap();
        assert!(
            r.starts_with(&format!(
                "помощник обновления не запущен: {} доступен на запись ",
                config.display()
            )) && r.ends_with(" — выполните CMD")
                && r.contains(&au_name()),
            "{r}"
        );
        // doctor (без доверия процессу): владелец-пользователь — ошибка
        let f = check(&ts, false);
        assert!(
            f.iter()
                .any(|x| x.part == Part::Install && x.error && same(&x.path, &inst))
        );
    }
}
