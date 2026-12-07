//! Проверка прав целей (§10.2): `doctor` (`acl:*`), причина режима без кнопки и отказ помощника
//! обновления.
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use super::preflight::tree_links;
use super::targets::{other_dirs, own_policy, update_targets};
use super::{
    KeyOwner, Part, Target, ancestor_issue, ancestors, existing, explicit_grant, fs_text,
    in_profile_in, in_profile_of, inside, is_reparse, key, key_link, key_link_text, key_owner,
    key_owner_text, link_trees, names, profile_text, same, walk, write_text,
};
use crate::config::ServerConfig;
use crate::vault::acl::{self, Security};

/// Сколько примеров показывает строка проверки обхода.
const FIRST: usize = 5;

/// Чем исправляется замечание: от этого — совет (§10.2–§10.3; рецензия T4, Important 2 и N3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// `service install`: его команда — отдельной строкой `doctor` или причиной режима без
    /// кнопки (`write_text`).
    Install,
    /// Предок цели: `service install` его не меняет; текст — полный, с путём и действием
    /// (`ancestor_text`).
    Ancestor,
    /// Сам объект, но `service install` его не исправит — корень-ссылка (он её отклоняет), файл
    /// ключа за ссылкой или с чужим владельцем (он их пропускает): текст — с действием, без
    /// команды.
    Manual,
}

/// Замечание проверки прав.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub part: Part,
    /// Объект: корень, файл установки, предок или объект дерева.
    pub path: PathBuf,
    /// `error` — чужая запись или недоверенный владелец; иначе `warn`.
    pub error: bool,
    /// Чем исправляется.
    pub fix: Fix,
    /// Права не прочитаны: нет доступа (неповышенный процесс после `service install`).
    pub denied: bool,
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
pub(super) fn object_issues(
    s: &Security,
    me: Option<&str>,
    readers: bool,
) -> (Vec<String>, Vec<String>) {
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

/// Ошибка чтения прав — нет доступа.
fn denied(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
}

/// Исправление для нечитаемого итогового пути ключа: отказ в доступе — `service install`
/// (повышенный прогон прочитает), прочее — вручную: `service install` такой ключ пропускает с
/// предупреждением, совет с его командой водил бы по кругу (рецензия T4, раунд 2, M3).
pub(super) fn key_path_fix(e: &io::Error) -> (Fix, bool) {
    if denied(e) {
        (Fix::Install, true)
    } else {
        (Fix::Manual, false)
    }
}

/// Проверка прав целей (§10.2, `doctor`): корень (и файлы установки), его наследуемые записи,
/// предки; `full` — обход дерева со ссылками. Чужая запись или недоверенный владелец — `error`
/// (и у файла ключа; у предков ключа вне данных — предупреждение: §10.1 их только проверяет),
/// чужое чтение конфигурации, данных, копий и ключа — предупреждение. Корень цели — ссылка:
/// права читались бы у самой ссылки, а не у каталога, — `error` ([`Fix::Manual`]). Файл ключа
/// за ссылкой или с чужим владельцем (не учётная запись процесса — та, что запустит `service
/// install`) — `error` с действием ([`Fix::Manual`]). Нет объекта — нет замечаний.
pub fn check(targets: &[Target], full: bool) -> Vec<Finding> {
    check_in(targets, full, Trust::Admins.me())
}

/// [`check`] с доверием `trust`.
pub fn check_with(targets: &[Target], full: bool, trust: Trust) -> Vec<Finding> {
    check_in(targets, full, trust.me())
}

/// [`check`] с дополнительно доверенным SID `me`: сначала объекты всех целей, затем предки и
/// обход (первое замечание — о самом объекте, а не о предке).
pub(super) fn check_in(targets: &[Target], full: bool, me: Option<&str>) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut push = |part: Part, path: &Path, error: bool, kind: (Fix, bool), text: String| {
        out.push(Finding {
            part,
            path: path.to_path_buf(),
            error,
            fix: kind.0,
            denied: kind.1,
            text,
        })
    };
    const OBJECT: (Fix, bool) = (Fix::Install, false);
    const MANUAL: (Fix, bool) = (Fix::Manual, false);
    for t in targets {
        if t.part == Part::Key {
            // файл ключа за ссылкой: права по пути — не права ключа (рецензия T4, N1)
            match key_link(t, targets) {
                Ok(None) => {}
                Ok(Some(why)) => {
                    push(t.part, &t.path, true, MANUAL, key_link_text(&why));
                    continue;
                }
                Err(e) => {
                    let text = format!("итоговый путь не прочитан: {e}");
                    push(t.part, &t.path, true, key_path_fix(&e), text);
                    continue;
                }
            }
        }
        for o in objects(t) {
            if same(&o, &t.path) && acl::reparse_point(&o).unwrap_or(false) {
                // по пути-ссылке читаются права самой ссылки (рецензия T4, Minor 3);
                // `service install` такой корень отклоняет — совет без его команды (N3)
                push(
                    t.part,
                    &o,
                    true,
                    MANUAL,
                    "ссылка (точка повторной обработки): права каталога за ней не проверены — \
                     укажите настоящий каталог (service install ссылку не закрывает)"
                        .to_string(),
                );
                continue;
            }
            let s = match acl::security(&o) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    let kind = (Fix::Install, denied(&e));
                    push(t.part, &o, true, kind, format!("права не прочитаны: {e}"));
                    continue;
                }
            };
            // чужой владелец ключа (не запустивший `service install`) — ключ мог быть подменён,
            // `service install` его не меняет (рецензия T4, N1)
            if t.part == Part::Key
                && key_owner(&s.owner, me, acl::process_sid()) == KeyOwner::Refuse
            {
                let text = key_owner_text(&o, &acl::account_name(&s.owner));
                push(t.part, &o, true, MANUAL, text);
                continue;
            }
            let (write, read) = object_issues(&s, me, t.part.private());
            if !write.is_empty() {
                let text = format!("доступен на запись {}", names(&write));
                push(t.part, &o, true, OBJECT, text);
            }
            if !read.is_empty() {
                let text = format!("доступен на чтение {}", names(&read));
                push(t.part, &o, false, OBJECT, text);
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
                push(t.part, &t.path, false, OBJECT, profile_text(&t.path));
            }
            // у файла ключа итоговый путь проверен выше ([`key_link`])
            if t.part != Part::Key
                && let Ok(f) = acl::final_path(&t.path)
                && !same(&f, &t.path)
            {
                let text = format!("итоговый путь после ссылок — {}", f.display());
                push(t.part, &t.path, false, OBJECT, text);
            }
            // у файла первый предок — его каталог (переименование подменяет файл)
            for a in ancestors(&t.path, &other_dirs(targets, t)) {
                if !seen.insert(format!("a:{}", key(&a).display())) {
                    continue;
                }
                match acl::security(&a) {
                    Ok(s) => {
                        if let Some(i) = ancestor_issue(&s, me) {
                            push(t.part, &a, error, (Fix::Ancestor, false), i.text(&a));
                        }
                    }
                    Err(e) => {
                        let text =
                            format!("каталог-предок {}: права не прочитаны: {e}", a.display());
                        push(t.part, &a, error, (Fix::Ancestor, denied(&e)), text);
                    }
                }
            }
        }
        if full && t.part.dir() && t.sddl.is_some() {
            tree_findings(targets, t, me, &mut |part, path, error, text| {
                push(part, path, error, OBJECT, text)
            });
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
    let skip = own_policy(targets, t);
    let links = tree_links(&t.path, &skip, &link_trees(targets));
    let mut bad: Vec<String> = Vec::new();
    let mut errors = Vec::new();
    let _ = walk(&t.path, &skip, &mut errors, &mut |p, md| {
        if is_reparse(md) {
            return Ok(());
        }
        if let Ok(s) = acl::security(p) {
            let trusted = acl::trusted_owner(&s.owner) || me == Some(s.owner.as_str());
            if !trusted || explicit_grant(&s.owner, &s, acl::WRITE_MASK, me) {
                bad.push(p.display().to_string());
            }
        }
        Ok(())
    });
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

/// Причина режима без кнопки по целям обновления `ts` (§10.2–§10.3) — одна для
/// `detect_mode`, WARN при старте и итога `service install`: профиль (каталог профилей
/// `profiles`), том без прав, корень цели — ссылка (её `service install` отклоняет — текст с
/// действием, раньше его команды; рецензия T4, N3), чужая запись самих целей — `write()` (текст
/// с командой `service install`), затем предок с чужой записью — текст о самом верхнем таком
/// предке (его исправление снимает и унаследованное ниже; рецензия T4, Important 2). `None` —
/// кнопка есть.
pub(super) fn update_reason(
    ts: &[Target],
    profiles: &Path,
    me: Option<&str>,
    write: &dyn Fn() -> String,
) -> Option<String> {
    if let Some(t) = ts.iter().find(|t| in_profile_in(&t.path, profiles)) {
        return Some(profile_text(&t.path));
    }
    for t in ts {
        if let Some(e) = existing(&t.path)
            && let Ok(false) = acl::persistent_acls(e)
        {
            return Some(fs_text(
                &acl::volume_root(e).unwrap_or_else(|_| e.to_path_buf()),
            ));
        }
    }
    let found = check_in(ts, false, me);
    if let Some(f) = found.iter().find(|f| f.error && f.fix == Fix::Manual) {
        return Some(format!(
            "{} {}: {}",
            f.part.noun(),
            f.path.display(),
            f.text
        ));
    }
    if found.iter().any(|f| f.error && f.fix == Fix::Install) {
        return Some(write());
    }
    found
        .into_iter()
        .filter(|f| f.error && f.fix == Fix::Ancestor)
        .min_by_key(|f| f.path.components().count())
        .map(|f| f.text)
}

/// Причина режима без кнопки обновления на Windows (§10.2–§10.3) для `detect_mode` и WARN при
/// старте службы ([`update_reason`] по установке, данным и конфигурации; доверие — учётная
/// запись процесса, [`Trust::Process`]). `None` — кнопка есть.
pub fn no_button_reason(
    exe_dir: &Path,
    config: &Path,
    cfg: &ServerConfig,
    name: &str,
) -> Option<String> {
    let ts = update_targets(exe_dir, config, &cfg.data_dir);
    update_reason(&ts, acl::profiles_dir(), Trust::Process.me(), &|| {
        write_text(
            &exe_dir.join(crate::update::apply::exe_name()),
            config,
            name,
        )
    })
}

/// Отказ помощника обновления на Windows (§10.2–§10.3): первое замечание об установке,
/// `zam-server.exe`, данных, конфигурации — «помощник обновления не запущен: <объект>
/// доступен на запись <учётная запись> — выполните <команда>»; о предке — текст предка с
/// действием (`service install` предков не меняет), о корне-ссылке — объект и текст с действием
/// без команды (рецензия T4, N3). `None` — можно.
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
    Some(match f.fix {
        Fix::Ancestor => format!("помощник обновления не запущен: {}", f.text),
        Fix::Manual => format!(
            "помощник обновления не запущен: {} {}",
            f.path.display(),
            f.text
        ),
        Fix::Install => format!(
            "помощник обновления не запущен: {} {} — выполните {command}",
            f.path.display(),
            f.text
        ),
    })
}
