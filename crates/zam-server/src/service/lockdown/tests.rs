//! Тесты прав каталогов (M8.10 §10): только каталоги, созданные тестами в `target`.
use super::apply::run;
use super::check::{object_issues, update_reason};
use super::preflight::preflight_in;
use super::targets::update_targets;
use super::*;
use crate::config::ServerConfig;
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

/// Рецензия T4, раунд 2, M3: итоговый путь ключа не прочитан не из-за прав — `Fix::Manual`
/// (без команды `service install`, которая такой ключ пропускает); отказ в доступе — `Install`.
#[test]
fn key_path_unreadable_fix_kind() {
    use super::check::key_path_fix;
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert_eq!(key_path_fix(&denied), (Fix::Install, true));
    let other = std::io::Error::other("GetFinalPathNameByHandleW не поддерживается");
    assert_eq!(key_path_fix(&other), (Fix::Manual, false));
}

/// Рецензия T4, раунд 2, M1: файл ключа в каталоге цели — своя политика её обхода (обход не
/// меняет его владельца и DACL; решение — только у `key_file`), у самого ключа своей политики нет.
#[test]
fn key_inside_target_is_own_policy() {
    let d = test_dir("lockdown-key-own-policy");
    let data = d.join("data");
    let key = data.join("master.key");
    let ts = vec![
        Target {
            part: Part::Data,
            path: data.clone(),
            sddl: Some(DATA_DIR_SDDL),
        },
        Target {
            part: Part::Key,
            path: key.clone(),
            sddl: None,
        },
        Target {
            part: Part::Config,
            path: d.join("config.toml"),
            sddl: Some(acl::CONFIG_SDDL),
        },
    ];
    let skip = super::targets::own_policy(&ts, &ts[0]);
    assert_eq!(skip, vec![super::key(&key)]);
    assert!(super::targets::own_policy(&ts, &ts[1]).is_empty());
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
    let lines = run(&ts, false, false, me).unwrap();
    // рецензия T4, Minor 4: вложенная цель защищается раньше содержащей — разнос наследования
    // от корня установки останавливается на её защищённом DACL
    let at = |head: &str| lines.iter().position(|l| l.starts_with(head)).unwrap();
    assert!(at("каталог данных") < at("каталог установки"), "{lines:?}");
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
    // явная запись учётной записи процесса, не `OWNER RIGHTS`: ошибка `doctor` у `inst` не
    // зависит от владельца (повышенный процесс создаёт каталог с владельцем BA; рецензия T4,
    // Important 1)
    acl::protect(&inst, closed(), false).unwrap();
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
    // doctor (без доверия процессу): явная запись пользователя — ошибка
    let f = check(&ts, false);
    assert!(
        f.iter()
            .any(|x| x.part == Part::Install && x.error && same(&x.path, &inst))
    );
    // рецензия T4, Important 1: ошибка у `inst` не зависит от владельца — повышенный процесс
    // (CI, F31) создаёт каталог с владельцем BUILTIN\Administrators
    let mut s = acl::security(&inst).unwrap();
    s.owner = acl::SID_ADMINS.to_string();
    assert!(!object_issues(&s, None, false).0.is_empty(), "{s:?}");
}

/// Закрытый каталог теста: SYSTEM, администраторы и учётная запись процесса явной записью (не
/// `OWNER RIGHTS`: каталог, созданный повышенным процессом, — владелец BA, — следующий прогон
/// без повышения тоже удаляет).
fn closed() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let me = acl::process_sid().unwrap();
        format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{me})")
    })
}

/// Граница подъёма по предкам — каталог теста `d` с закрытыми правами: предки выше (каталоги
/// сборки, том) у машин разные.
fn bounded(d: &Path) {
    acl::protect(d, closed(), false).unwrap();
    let fin = acl::final_path(d).ok();
    TOP.with(|t| *t.borrow_mut() = std::iter::once(d.to_path_buf()).chain(fin).collect());
}

/// Каталог как корень системного тома по умолчанию: «Прошедшие проверку» создают в нём
/// каталоги (AD), «Изменение» у них — только для наследников (IO).
fn volume_like(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    acl::protect(
        dir,
        &format!("{}(A;OICIIO;0x1301bf;;;AU)(A;;0x4;;;AU)", closed()),
        false,
    )
    .unwrap();
}

/// Рецензия T4, Important 2: данные в `C:\ZeroAIMemory\data`, предок `C:\ZeroAIMemory`
/// унаследовал «Изменение» для AU от корня тома — причина режима без кнопки и отказ помощника
/// называют предка и действие, а не `service install` (он предков не меняет).
#[test]
fn ancestor_writable_reason_names_ancestor() {
    let d = test_dir("lockdown-ancestor");
    bounded(&d);
    let vol = d.join("C");
    volume_like(&vol);
    let zam = vol.join("ZeroAIMemory");
    std::fs::create_dir(&zam).unwrap();
    let data = zam.join("data");
    acl::create_dir_with(&data, closed()).unwrap();
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let config = inst.join("config.toml");
    std::fs::write(&config, b"").unwrap();
    acl::protect(&config, "D:P(A;;FA;;;OW)(A;;FA;;;SY)", false).unwrap();
    let cfg = cfg_with(data.to_str().unwrap());
    let zam_s = zam.display().to_string();
    let r = no_button_reason(&inst, &config, &cfg, "zam-test").unwrap();
    assert!(
        r.contains(&zam_s)
            && r.contains(&au_name())
            && r.contains("service install предков не меняет")
            && !r.contains("выполните в консоли администратора"),
        "{r}"
    );
    let h = helper_refusal(&inst, &config, &data, "CMD").unwrap();
    assert!(
        h.starts_with("помощник обновления не запущен: ")
            && h.contains(&zam_s)
            && h.contains("service install предков не меняет")
            && !h.contains("выполните CMD"),
        "{h}"
    );
}

/// Рецензия T4, Important 2: промежуточный каталог, который создаст `service install`
/// (`C:\ZeroAIMemory` для данных `C:\ZeroAIMemory\data`), унаследует «Изменение» для AU от
/// корня тома: `--print` предупреждает заранее, после изменений — проверка созданного каталога.
#[test]
fn created_parent_inherits_foreign_write_warned() {
    let d = test_dir("lockdown-created");
    bounded(&d);
    let vol = d.join("C");
    volume_like(&vol);
    let zam = vol.join("ZeroAIMemory");
    let data = zam.join("data");
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let ts = vec![
        Target {
            part: Part::Install,
            path: inst.clone(),
            sddl: Some(closed()),
        },
        Target {
            part: Part::Data,
            path: data.clone(),
            sddl: Some(closed()),
        },
    ];
    let me = acl::process_sid();
    let zam_s = zam.display().to_string();
    let warned = |lines: &[String], what: &str| {
        lines.iter().any(|l| {
            l.starts_with(what)
                && l.contains(&zam_s)
                && l.contains("service install предков не меняет")
        })
    };
    let plan = run(&ts, true, false, me).unwrap();
    assert!(warned(&plan, "предупреждение:"), "{plan:?}");
    assert!(
        warned(&plan, "кнопка обновления будет недоступна:"),
        "{plan:?}"
    );
    assert!(!zam.exists(), "--print ничего не создаёт");
    let lines = run(&ts, false, false, me).unwrap();
    assert!(data.is_dir() && is_dacl(&data, closed()));
    assert!(warned(&lines, "предупреждение:"), "{lines:?}");
    assert!(
        warned(&lines, "кнопка обновления будет недоступна:"),
        "{lines:?}"
    );
}

/// Рецензия T4, Minor 2: прогноз «кнопка будет недоступна» — те же условия, что у
/// `no_button_reason` (установка, данные, конфигурация): открытый предок каталога моделей —
/// только предупреждение.
#[test]
fn forecast_matches_no_button_reason() {
    let d = test_dir("lockdown-forecast");
    bounded(&d);
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let open = d.join("open");
    std::fs::create_dir(&open).unwrap();
    au_modify(&open);
    let models = open.join("models");
    let ts = vec![
        Target {
            part: Part::Install,
            path: inst.clone(),
            sddl: Some(closed()),
        },
        Target {
            part: Part::Models,
            path: models,
            sddl: Some(closed()),
        },
    ];
    let plan = run(&ts, true, false, acl::process_sid()).unwrap();
    assert!(
        plan.iter()
            .any(|l| l.starts_with("предупреждение:") && l.contains(&open.display().to_string())),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|l| l.starts_with("кнопка обновления")),
        "{plan:?}"
    );
}

/// Рецензия T4, Minor 3 (поведение ОС, i:01M93QBFP6E6R92CXRXJ5B91CX): защита корня с junction
/// внутри не разносит наследование в цель ссылки; права по пути-ссылке — права самой ссылки,
/// поэтому корень цели — ссылка — ошибка проверки.
#[test]
fn protect_does_not_follow_junction() {
    let d = test_dir("lockdown-marta");
    let root = d.join("root");
    let outside = d.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let victim = outside.join("victim.txt");
    std::fs::write(&victim, b"x").unwrap();
    let link = root.join("link");
    junction(&link, &outside);
    let (o0, v0) = (acl::sddl(&outside).unwrap(), acl::sddl(&victim).unwrap());
    acl::protect(&root, closed(), false).unwrap();
    assert_eq!(acl::sddl(&outside).unwrap(), o0);
    assert_eq!(acl::sddl(&victim).unwrap(), v0);
    assert_ne!(
        acl::security(&link).unwrap(),
        acl::security(&outside).unwrap(),
        "по пути-ссылке читаются права самой ссылки"
    );
    let t = Target {
        part: Part::Install,
        path: link.clone(),
        sddl: Some(closed()),
    };
    let f = check_with(&[t], false, Trust::Process);
    assert!(
        f.iter()
            .any(|x| x.error && same(&x.path, &link) && x.text.contains("ссылка")),
        "{f:?}"
    );
    std::fs::remove_dir(&link).unwrap();
}

/// Рецензия T4, Minor 7: файл ключа вне данных — жёсткая ссылка на чужой файл: предупреждение
/// и пропуск, DACL файла по ссылке не меняется.
#[test]
fn key_hardlink_outside_skipped() {
    let d = test_dir("lockdown-key-link");
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let keys = d.join("keys");
    let other = d.join("other");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let victim = other.join("victim.txt");
    std::fs::write(&victim, b"x").unwrap();
    acl::protect(&victim, "D:P(A;;FA;;;OW)(A;;FR;;;BU)", false).unwrap();
    let key = keys.join("master.key");
    std::fs::hard_link(&victim, &key).unwrap();
    let ts = vec![
        Target {
            part: Part::Install,
            path: inst.clone(),
            sddl: Some(closed()),
        },
        Target {
            part: Part::Key,
            path: key.clone(),
            sddl: None,
        },
    ];
    let v0 = acl::sddl(&victim).unwrap();
    let lines = run(&ts, false, false, acl::process_sid()).unwrap();
    assert_eq!(acl::sddl(&victim).unwrap(), v0, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&key.display().to_string()) && l.contains("жёсткая ссылка")),
        "{lines:?}"
    );
}

/// Рецензия T4, Minor 9 (F28): путь цели через junction — предупреждение «итоговый путь после
/// ссылок» без прогноза режима без кнопки (в проверке это тоже `warn`).
#[test]
fn final_path_through_junction_warned() {
    let d = test_dir("lockdown-final");
    bounded(&d);
    let real = d.join("real");
    std::fs::create_dir(&real).unwrap();
    let inst_real = real.join("inst");
    acl::create_dir_with(&inst_real, closed()).unwrap();
    let lnk = d.join("lnk");
    junction(&lnk, &real);
    let ts = vec![Target {
        part: Part::Install,
        path: lnk.join("inst"),
        sddl: Some(closed()),
    }];
    let pre = preflight_in(&ts, &d.join("Users"), false, acl::process_sid());
    assert!(pre.refusals.is_empty(), "{pre:?}");
    assert!(
        pre.warnings
            .iter()
            .any(|w| w.contains("итоговый путь после ссылок")
                && w.contains(&inst_real.display().to_string())),
        "{pre:?}"
    );
    assert_eq!(pre.no_button, None, "{pre:?}");
    std::fs::remove_dir(&lnk).unwrap();
}

/// Рецензия T4, Minor 9: причина режима без кнопки — профиль раньше чужой записи самой цели.
#[test]
fn update_reason_profile_first() {
    let d = test_dir("lockdown-reason-profile");
    bounded(&d);
    let profiles = d.join("Users");
    let inst = profiles.join("u").join("zam");
    std::fs::create_dir_all(&inst).unwrap();
    au_modify(&inst);
    let ts = vec![Target {
        part: Part::Install,
        path: inst.clone(),
        sddl: Some(closed()),
    }];
    let me = acl::process_sid();
    let r = update_reason(&ts, &profiles, me, &|| "W".to_string());
    assert_eq!(r, Some(profile_text(&inst)));
    let r = update_reason(&ts, &d.join("Other"), me, &|| "W".to_string());
    assert_eq!(r.as_deref(), Some("W"));
}

/// Цели «установка + файл ключа вне данных».
fn with_key(inst: &Path, key: &Path) -> Vec<Target> {
    vec![
        Target {
            part: Part::Install,
            path: inst.to_path_buf(),
            sddl: Some(closed()),
        },
        Target {
            part: Part::Key,
            path: key.to_path_buf(),
            sddl: None,
        },
    ]
}

/// Строка «предупреждение: … файл ключа за ссылкой …» о ключе `key`.
fn key_link_skipped(lines: &[String], key: &Path) -> bool {
    lines.iter().any(|l| {
        l.starts_with("предупреждение:")
            && l.contains(&key.display().to_string())
            && l.contains("файл ключа за ссылкой")
    })
}

/// Рецензия T4, N1: junction в пути к файлу ключа вне данных (`<d>\lnk\keys\master.key`,
/// `lnk` → `real`) — предупреждение и пропуск (план и настоящий прогон): права файла за ссылкой
/// не меняются; проверка — `error` «файл ключа за ссылкой».
#[test]
fn key_junction_in_path_skipped() {
    let d = test_dir("lockdown-key-junction");
    bounded(&d);
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let real = d.join("real");
    std::fs::create_dir_all(real.join("keys")).unwrap();
    let victim = real.join("keys").join("master.key");
    std::fs::write(&victim, b"k").unwrap();
    acl::protect(&victim, "D:P(A;;FA;;;OW)(A;;FR;;;BU)", false).unwrap();
    let lnk = d.join("lnk");
    junction(&lnk, &real);
    let key = lnk.join("keys").join("master.key");
    let ts = with_key(&inst, &key);
    let me = acl::process_sid();
    let v0 = acl::sddl(&victim).unwrap();
    let plan = run(&ts, true, false, me).unwrap();
    assert!(key_link_skipped(&plan, &key), "{plan:?}");
    let lines = run(&ts, false, false, me).unwrap();
    assert_eq!(acl::sddl(&victim).unwrap(), v0, "{lines:?}");
    assert!(key_link_skipped(&lines, &key), "{lines:?}");
    let f = check_with(&ts, false, Trust::Process);
    assert!(
        f.iter().any(|x| x.part == Part::Key
            && x.error
            && same(&x.path, &key)
            && x.text.contains("файл ключа за ссылкой")),
        "{f:?}"
    );
    std::fs::remove_dir(&lnk).unwrap();
}

/// Рецензия T4, N1: сам файл ключа — символьная ссылка на чужой файл — предупреждение и пропуск,
/// права файла-цели не меняются. Символьная ссылка на файл без повышения не создаётся (нет
/// `SeCreateSymbolicLinkPrivilege` и режима разработчика) — тогда пропуск с причиной.
#[test]
fn key_symlink_skipped() {
    let d = test_dir("lockdown-key-symlink");
    bounded(&d);
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let other = d.join("other");
    let keys = d.join("keys");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(&keys).unwrap();
    let victim = other.join("victim.txt");
    std::fs::write(&victim, b"x").unwrap();
    acl::protect(&victim, "D:P(A;;FA;;;OW)(A;;FR;;;BU)", false).unwrap();
    let key = keys.join("master.key");
    if let Err(e) = std::os::windows::fs::symlink_file(&victim, &key) {
        assert!(
            !acl::is_elevated(),
            "повышенный процесс: символьная ссылка не создана: {e}"
        );
        eprintln!(
            "пропуск: символьная ссылка на файл не создаётся без повышения или режима \
             разработчика ({e})"
        );
        return;
    }
    let ts = with_key(&inst, &key);
    let me = acl::process_sid();
    let v0 = acl::sddl(&victim).unwrap();
    let lines = run(&ts, false, false, me).unwrap();
    assert_eq!(acl::sddl(&victim).unwrap(), v0, "{lines:?}");
    assert!(key_link_skipped(&lines, &key), "{lines:?}");
    let f = check_with(&ts, false, Trust::Process);
    assert!(
        f.iter().any(|x| x.part == Part::Key
            && x.error
            && same(&x.path, &key)
            && x.text.contains("файл ключа за ссылкой")),
        "{f:?}"
    );
    std::fs::remove_file(&key).unwrap();
}

/// Рецензия T4, N1 (логика решения): владелец файла ключа меняется на администраторов, только
/// если это учётная запись, запустившая `service install`; доверенный (SYSTEM, администраторы,
/// TrustedInstaller) не меняется; любой другой — отказ (ключ мог быть подменён).
#[test]
fn key_owner_decision() {
    let user = "S-1-5-21-1-2-3-1001";
    let other = "S-1-5-21-1-2-3-1002";
    for sid in [acl::SID_SYSTEM, acl::SID_ADMINS, acl::SID_TRUSTED_INSTALLER] {
        assert_eq!(key_owner(sid, None, Some(user)), KeyOwner::Keep, "{sid}");
    }
    // `me` — доверенный SID тестов без повышения
    assert_eq!(key_owner(user, Some(user), Some(user)), KeyOwner::Keep);
    assert_eq!(key_owner(user, None, Some(user)), KeyOwner::Admins);
    assert_eq!(key_owner(other, None, Some(user)), KeyOwner::Refuse);
    assert_eq!(key_owner(other, None, None), KeyOwner::Refuse);
}

/// Рецензия T4, N1: файл ключа вне данных с чужим владельцем («Пользователи») — `service
/// install` его не меняет (строка «ошибка: … владелец файла ключа …»), проверка — `error` с тем
/// же текстом. Чужого владельца ставит только повышенный процесс.
#[test]
fn key_foreign_owner_refused() {
    if !elevated() {
        return;
    }
    let d = test_dir("lockdown-key-owner");
    bounded(&d);
    let inst = d.join("inst");
    acl::create_dir_with(&inst, closed()).unwrap();
    let keys = d.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    let key = keys.join("master.key");
    std::fs::write(&key, b"k").unwrap();
    acl::enable_privileges(&["SeTakeOwnershipPrivilege", "SeRestorePrivilege"]).unwrap();
    acl::protect(&key, KEY_FILE_SDDL, false).unwrap();
    acl::set_owner_for_test(&key, "S-1-5-32-545").unwrap();
    let ts = with_key(&inst, &key);
    let k0 = acl::sddl(&key).unwrap();
    let lines = run(&ts, false, true, None).unwrap();
    assert_eq!(acl::sddl(&key).unwrap(), k0, "{lines:?}");
    let owner = acl::account_name("S-1-5-32-545");
    assert!(
        lines.iter().any(|l| l.starts_with("ошибка:")
            && l.contains(&key.display().to_string())
            && l.contains(&format!("владелец файла ключа {owner}"))
            && l.contains("не подменён")),
        "{lines:?}"
    );
    let f = check(&ts, false);
    assert!(
        f.iter().any(|x| x.part == Part::Key
            && x.error
            && x.text.contains(&format!("владелец файла ключа {owner}"))),
        "{f:?}"
    );
    acl::set_owner_admins(&key).unwrap();
    release(&inst);
}

/// Раунд 1 рецензии T5, Minor 5 (рецензия T4, раунд 2, M1): файл ключа с чужим владельцем
/// («Пользователи») внутри каталога данных — обход каталога не меняет ни владельца, ни DACL
/// ключа (своя политика обхода), `service install` — строка «ошибка: … владелец файла ключа …»;
/// каталог данных закрыт. Чужого владельца ставит только повышенный процесс.
#[test]
fn key_in_data_foreign_owner_untouched() {
    if !elevated() {
        return;
    }
    let d = test_dir("lockdown-key-in-data");
    bounded(&d);
    let data = d.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("system.db"), b"db").unwrap();
    let key = data.join("master.key");
    std::fs::write(&key, b"k").unwrap();
    acl::enable_privileges(&["SeTakeOwnershipPrivilege", "SeRestorePrivilege"]).unwrap();
    acl::protect(&key, KEY_FILE_SDDL, false).unwrap();
    acl::set_owner_for_test(&key, "S-1-5-32-545").unwrap();
    let ts = vec![
        Target {
            part: Part::Data,
            path: data.clone(),
            sddl: Some(closed()),
        },
        Target {
            part: Part::Key,
            path: key.clone(),
            sddl: None,
        },
    ];
    let k0 = acl::sddl(&key).unwrap();
    let lines = run(&ts, false, true, None).unwrap();
    assert_eq!(acl::sddl(&key).unwrap(), k0, "{lines:?}");
    let owner = acl::account_name("S-1-5-32-545");
    assert!(
        lines.iter().any(|l| l.starts_with("ошибка:")
            && l.contains(&key.display().to_string())
            && l.contains(&format!("владелец файла ключа {owner}"))),
        "{lines:?}"
    );
    assert!(is_dacl(&data, closed()), "{}", dacl(&data));
    assert_eq!(acl::security(&data).unwrap().owner, acl::SID_ADMINS);
    acl::set_owner_admins(&key).unwrap();
    release(&data);
}

/// Рецензия T4, N3: корень цели — ссылка: причина режима без кнопки и отказ помощника — текст о
/// ссылке с действием, без команды `service install` (такой корень он не закрывает).
#[test]
fn link_root_reason_without_install() {
    let d = test_dir("lockdown-link-root");
    bounded(&d);
    let real = d.join("real");
    acl::create_dir_with(&real, closed()).unwrap();
    let inst = d.join("inst");
    junction(&inst, &real);
    let config = d.join("config.toml");
    std::fs::write(&config, b"").unwrap();
    let data = d.join("data");
    acl::create_dir_with(&data, closed()).unwrap();
    let ts = update_targets(&inst, &config, &data);
    let me = acl::process_sid();
    let r = update_reason(&ts, &d.join("Users"), me, &|| "W".to_string()).unwrap();
    assert!(
        r != "W" && r.contains(&inst.display().to_string()) && r.contains("укажите настоящий"),
        "{r}"
    );
    let h = helper_refusal(&inst, &config, &data, "CMD").unwrap();
    assert!(
        h.contains(&inst.display().to_string())
            && h.contains("укажите настоящий")
            && !h.contains("выполните CMD"),
        "{h}"
    );
    std::fs::remove_dir(&inst).unwrap();
}

/// Рецензия T4, N4: создаваемый каталог в корне тома (`C:\ZeroAIMemory`) — совет создать его
/// заранее или выбрать `C:\ProgramData\ZeroAIMemory`, а не менять права корня тома; у
/// обычного родителя — прежнее действие.
#[test]
fn created_text_volume_root() {
    let t = created_text(Path::new(r"C:\ZeroAIMemory"), Path::new(r"C:\"), "X");
    assert!(
        t.contains(r"C:\ProgramData\ZeroAIMemory") && !t.contains("уберите право записи"),
        "{t}"
    );
    let t = created_text(Path::new(r"C:\a\b"), Path::new(r"C:\a"), "X");
    assert!(t.contains(r"уберите право записи у X на C:\a"), "{t}");
}
