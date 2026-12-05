//! Тесты прав каталогов (M8.10 §10): только каталоги, созданные тестами в `target`.
use super::apply::run;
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
