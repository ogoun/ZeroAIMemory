//! Проверка прав целей (§10.2): `doctor` (`acl:*`), причина режима без кнопки и отказ помощника
//! обновления.
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use super::preflight::tree_links;
use super::targets::{other_dirs, own_policy, update_targets};
use super::{
    Part, Target, ancestor_issue, ancestors, existing, fs_text, in_profile, in_profile_of, inside,
    is_reparse, key, names, profile_text, same, walk, write_text,
};
use crate::config::ServerConfig;
use crate::vault::acl::{self, INHERITED, Security};

/// Сколько примеров показывает строка проверки обхода.
const FIRST: usize = 5;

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
