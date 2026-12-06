//! Тесты юнитов systemd: рендер, шаблоны комплекта, `install` и `uninstall` (M4, M8.9, M8.10).
use super::*;

fn params(user: Option<&str>, rw: &str) -> UnitParams {
    UnitParams {
        exe: PathBuf::from("/opt/zeroaimemory/zam-server"),
        config: PathBuf::from("/etc/zeroaimemory/config.toml"),
        user: user.map(String::from),
        rw_paths: vec![PathBuf::from(rw)],
        rw_optional: Vec::new(),
        timeout: Duration::from_secs(94),
    }
}

/// M8.10 §10.2: exe юнита службы читается из `ExecStart=… serve` обратно (кавычки, `$$`,
/// `%%`); юнит помощника (`update apply`) — не служба.
#[test]
fn exec_start_serve_round_trip() {
    for exe in [
        "/opt/zeroaimemory/zam-server",
        "/opt/zam 1$/100%/zam-server",
    ] {
        let mut p = params(None, "/var/lib/zeroaimemory");
        p.exe = PathBuf::from(exe);
        p.config = PathBuf::from(format!("{exe} \"конфиг\".toml"));
        let unit = render_unit(&p).unwrap();
        assert_eq!(exec_start_serve(&unit).as_deref(), Some(exe), "{unit}");
        // рецензия T4, Minor 10: `doctor` берёт `--config` службы
        assert_eq!(exec_start_config(&unit), Some(p.config.clone()), "{unit}");
    }
    let helper = "[Service]\nExecStart=/opt/z/zam-server update apply --config /c\n";
    assert_eq!(exec_start_serve(helper), None);
    assert_eq!(exec_start_serve("[Unit]\n"), None);
}

/// Шаблон комплекта согласован с формулой R4 и остановкой по SIGTERM.
#[test]
fn template_matches_formula() {
    let def = crate::config::ServerConfig::default();
    let t = super::super::stop_timeout(def.qdrant.shutdown_flush_wait_ms).as_secs();
    assert!(
        TEMPLATE.lines().any(|l| l == format!("TimeoutStopSec={t}")),
        "{TEMPLATE}"
    );
    assert!(TEMPLATE.lines().any(|l| l == "KillSignal=SIGTERM"));
    assert!(TEMPLATE.lines().any(|l| l == "Restart=on-failure"));
}

#[test]
fn render_substitutes_fields() {
    let u = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
    for want in [
        "User=zam",
        "Group=zam",
        "WorkingDirectory=/opt/zeroaimemory",
        "ExecStart=/opt/zeroaimemory/zam-server serve --config /etc/zeroaimemory/config.toml",
        "TimeoutStopSec=94",
        "KillSignal=SIGTERM",
        "ReadWritePaths=/var/lib/zeroaimemory",
        "ProtectHome=true",
    ] {
        assert!(u.lines().any(|l| l == want), "{want}\n{u}");
    }
    // свой пользователь — без Group (основная группа), данные в /home — read-only
    let u = render_unit(&params(Some("alice"), "/home/alice/zam")).unwrap();
    assert!(u.lines().any(|l| l == "User=alice"), "{u}");
    assert!(!u.lines().any(|l| l.starts_with("Group=")), "{u}");
    assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
    assert!(render_unit(&params(Some("a b"), "/x")).is_err());
    assert!(render_unit(&params(Some("a\nExecStartPre=/bin/x"), "/x")).is_err());
}

#[test]
fn render_quotes_paths() {
    let mut p = params(None, "/srv/zam data");
    p.config = PathBuf::from("/etc/zam 100%/config.toml");
    let u = render_unit(&p).unwrap();
    assert!(
        u.lines().any(|l| l
            == "ExecStart=/opt/zeroaimemory/zam-server serve --config \"/etc/zam 100%%/config.toml\""),
        "{u}"
    );
    assert!(
        u.lines().any(|l| l == "ReadWritePaths=\"/srv/zam data\""),
        "{u}"
    );
    p.config = PathBuf::from("/etc/x\n/config.toml");
    assert!(render_unit(&p).is_err());
}

/// I-4: `WorkingDirectory` без кавычек (`%` → `%%`), `ExecStart` — `$` → `$$`, пути с
/// пробелом — в кавычках; exe в `/home` — `ProtectHome=read-only` (M-1).
#[test]
fn render_escapes_specifiers_and_dollar() {
    let mut p = params(None, "/var/lib/zam 50%");
    p.exe = PathBuf::from("/opt/zam $x 10%/zam-server");
    p.config = PathBuf::from("/etc/zam/$HOME.toml");
    let u = render_unit(&p).unwrap();
    assert!(
        u.lines().any(|l| l == "WorkingDirectory=/opt/zam $x 10%%"),
        "{u}"
    );
    assert!(
        u.lines().any(|l| l
            == "ExecStart=\"/opt/zam $$x 10%%/zam-server\" serve --config /etc/zam/$$HOME.toml"),
        "{u}"
    );
    assert!(
        u.lines()
            .any(|l| l == "ReadWritePaths=\"/var/lib/zam 50%%\""),
        "{u}"
    );
    assert!(u.lines().any(|l| l == "ProtectHome=true"), "{u}");
    // exe, конфиг или рабочий каталог в /home — read-only
    for (exe, cfg) in [
        ("/home/a/zam/zam-server", "/etc/zam.toml"),
        ("/opt/zam/zam-server", "/root/zam.toml"),
    ] {
        let mut p = params(None, "/var/lib/zeroaimemory");
        p.exe = PathBuf::from(exe);
        p.config = PathBuf::from(cfg);
        let u = render_unit(&p).unwrap();
        assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
    }
    // M-5: пользователь не может начинаться с «-»
    assert!(render_unit(&params(Some("-x"), "/x")).is_err());
}

/// Параметры помощника по умолчанию комплекта, служба `zam-x`.
fn helper(systemd: Option<u32>) -> HelperParams<'static> {
    HelperParams {
        name: "zam-x",
        exe: Path::new("/opt/zeroaimemory/zam-server"),
        config: Path::new("/etc/zeroaimemory/config.toml"),
        install_dir: Path::new("/opt/zeroaimemory"),
        data_dir: Path::new("/var/lib/zeroaimemory"),
        key_dir: None,
        start_timeout_s: 900,
        systemd,
    }
}

/// Блок песочницы M8.10 §9.1 при путях по умолчанию и systemd 257 — дословно, по порядку.
const SANDBOX_257: &[&str] = &[
    "UMask=0022",
    "NoNewPrivileges=yes",
    "ProtectSystem=strict",
    "ReadWritePaths=/opt/zeroaimemory /var/lib/zeroaimemory /etc/systemd/system",
    "ProtectHome=yes",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "ProtectKernelTunables=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelLogs=yes",
    "ProtectControlGroups=yes",
    "ProtectClock=yes",
    "ProtectHostname=yes",
    "RestrictNamespaces=yes",
    "RestrictRealtime=yes",
    "RestrictSUIDSGID=yes",
    "LockPersonality=yes",
    "MemoryDenyWriteExecute=yes",
    "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
    "SystemCallArchitectures=native",
    "SystemCallFilter=@system-service",
    "SystemCallErrorNumber=EPERM",
    "CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN CAP_DAC_OVERRIDE \
     CAP_DAC_READ_SEARCH CAP_FOWNER",
];

/// Строка юнита `unit` с ключом `key` (первая).
fn line_of<'a>(unit: &'a str, key: &str) -> Option<&'a str> {
    unit.lines().find(|l| l.split('=').next() == Some(key))
}

/// M8.9 §5.1: юниты помощника обновления — имена от имени службы, запрос в каталоге данных,
/// `update apply … --request`, oneshot на 3 ч, на откат при остановке — `start_timeout_s` +
/// откат баз 60 мин + 5 мин (M8.9 T11, раунд правок 1; SIGTERM — только помощнику);
/// экранирование — как у юнита службы.
#[test]
fn update_units_render() {
    let u = render_update_units(&helper(Some(257))).unwrap();
    for want in [
        "PathExists=/var/lib/zeroaimemory/update/request.json",
        "Unit=zam-x-update.service",
        "WantedBy=paths.target",
    ] {
        assert!(u.path.lines().any(|l| l == want), "{want}\n{}", u.path);
    }
    for want in [
        "Type=oneshot",
        "WorkingDirectory=/opt/zeroaimemory",
        "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
         /etc/zeroaimemory/config.toml --service zam-x --request",
        "TimeoutStartSec=3h",
        // сигнал посреди замены: время на откат (ожидание /health прежней версии до
        // start_timeout_s, откат баз до 60 мин и 5 мин запаса), SIGTERM — только помощнику
        "TimeoutStopSec=4800",
        "KillMode=mixed",
    ] {
        assert!(
            u.service.lines().any(|l| l == want),
            "{want}\n{}",
            u.service
        );
    }
    // шапка шаблона в готовый юнит не попадает
    assert!(
        u.path.starts_with("# Создан `zam-server service install`"),
        "{}",
        u.path
    );
    assert!(!u.service.contains("Шаблон помощника"), "{}", u.service);
    // одно место имён (рецензия T6, Minor 5): пути, подстановки, install и uninstall
    assert_eq!(
        update_unit_names("zam-x"),
        [
            "zam-x-update.path",
            "zam-x-update.service",
            "zam-x-update-recover.service",
            "zam-x-update-rescue.service",
        ]
    );
    assert_eq!(
        line_of(&u.service, "OnFailure"),
        Some("OnFailure=zam-x-update-rescue.service")
    );
    assert_eq!(
        update_unit_paths("zam-x"),
        [
            PathBuf::from("/etc/systemd/system/zam-x-update.path"),
            PathBuf::from("/etc/systemd/system/zam-x-update.service"),
            PathBuf::from("/etc/systemd/system/zam-x-update-recover.service"),
            PathBuf::from("/etc/systemd/system/zam-x-update-rescue.service"),
        ]
    );
    // имя путь-юнита — то, что проверяет режим запуска сервера (кнопка «Обновить»)
    assert_eq!(
        update_unit_paths("zam-x")[0],
        crate::update::job::helper_path_unit("zam-x")
    );
    // пробелы, `%` и `$` — как в юните службы
    let p = HelperParams {
        name: "zam",
        exe: Path::new("/opt/zam $x/zam-server"),
        config: Path::new("/etc/zam 100%/config.toml"),
        install_dir: Path::new("/opt/zam $x"),
        data_dir: Path::new("/srv/zam 50%"),
        ..helper(Some(257))
    };
    let u = render_update_units(&p).unwrap();
    assert!(
        u.path
            .lines()
            .any(|l| l == "PathExists=/srv/zam 50%%/update/request.json"),
        "{}",
        u.path
    );
    assert!(
        u.service.lines().any(|l| l
            == "ExecStart=\"/opt/zam $$x/zam-server\" update apply --config \
                \"/etc/zam 100%%/config.toml\" --service zam --request"),
        "{}",
        u.service
    );
    assert!(
        u.service
            .lines()
            .any(|l| l == "WorkingDirectory=/opt/zam $x"),
        "{}",
        u.service
    );
    // перевод строки в пути и недопустимое имя службы — отказ
    for bad in [
        HelperParams {
            data_dir: Path::new("/var/lib/x\nExecStartPre=/bin/sh"),
            ..helper(None)
        },
        HelperParams {
            install_dir: Path::new("/opt/x\nExecStartPre=/bin/sh"),
            ..helper(None)
        },
        HelperParams {
            key_dir: Some(Path::new("/etc/k\nExecStartPre=/bin/sh")),
            ..helper(None)
        },
        HelperParams {
            name: "zam x",
            ..helper(None)
        },
    ] {
        assert!(render_update_units(&bad).is_err(), "{bad:?}");
    }
    // срок остановки — по `start_timeout_s`: долгий запуск — дольше ждать при откате
    let long = render_update_units(&HelperParams {
        start_timeout_s: 7200,
        ..helper(None)
    })
    .unwrap();
    assert!(
        long.service.lines().any(|l| l == "TimeoutStopSec=11100"),
        "{}",
        long.service
    );
    assert_eq!(update_stop_timeout(60), Duration::from_secs(3960));
    // умолчание `start_timeout_s` (15 мин) — 80 мин
    let def = crate::config::ServerConfig::default()
        .update
        .start_timeout_s;
    assert_eq!(def, 900);
    assert_eq!(update_stop_timeout(def), Duration::from_secs(80 * 60));
    assert_eq!(update_stop_timeout(901), Duration::from_secs(4801));
    // шаблоны комплекта — с тем же сроком и видом, что в спецификации (ручная установка без
    // `service install` — 80 мин = 4800 с при умолчании `start_timeout_s`)
    assert!(
        UPDATE_SERVICE_TEMPLATE
            .lines()
            .any(|l| l == "TimeoutStartSec=3h")
    );
    assert!(
        UPDATE_SERVICE_TEMPLATE
            .lines()
            .any(|l| l == "TimeoutStopSec=4800")
    );
    assert!(
        UPDATE_PATH_TEMPLATE
            .lines()
            .any(|l| l == "WantedBy=paths.target")
    );
}

/// M8.10 §9.1: блок песочницы — каждая строка спецификации, по порядку и один раз, у
/// помощника, `-recover` и `-rescue` одинаковый; запрещённого (`PrivateUsers`, `ProcSubset`,
/// `~@privileged`, `PrivateNetwork`, `ProtectSystem=full`) нет; у помощника ещё `OnFailure` и
/// `RequiresMountsFor`; каталог ключа вне данных — с `-`; путь-юнит без песочницы.
#[test]
fn update_units_sandbox_block() {
    let p = helper(Some(257));
    assert_eq!(sandbox_block(&p), SANDBOX_257);
    let u = render_update_units(&p).unwrap();
    for (what, text) in [
        ("помощник", &u.service),
        ("-recover", &u.recover),
        ("-rescue", &u.rescue),
    ] {
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| *l == SANDBOX_257[0])
            .unwrap_or_else(|| panic!("{what}: нет блока\n{text}"));
        assert_eq!(
            lines.get(at..at + SANDBOX_257.len()),
            Some(SANDBOX_257),
            "{what}\n{text}"
        );
        for l in SANDBOX_257 {
            assert_eq!(
                lines.iter().filter(|x| *x == l).count(),
                1,
                "{what}: {l}\n{text}"
            );
        }
        for bad in [
            "PrivateUsers",
            "ProcSubset",
            "~@privileged",
            "~@setuid",
            "PrivateNetwork",
            "IPAddressDeny",
            "ProtectSystem=full",
        ] {
            assert!(!text.contains(bad), "{what}: {bad}\n{text}");
        }
    }
    assert!(
        u.service
            .lines()
            .any(|l| l == "OnFailure=zam-x-update-rescue.service"),
        "{}",
        u.service
    );
    assert!(
        u.service
            .lines()
            .any(|l| l == "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory"),
        "{}",
        u.service
    );
    assert!(!u.recover.contains("OnFailure=") && !u.rescue.contains("OnFailure="));
    assert!(!u.path.contains("ProtectSystem"), "{}", u.path);
    let p = HelperParams {
        key_dir: Some(Path::new("/etc/zeroaimemory/keys")),
        ..helper(Some(257))
    };
    assert_eq!(
        sandbox_block(&p)[3],
        "ReadWritePaths=/opt/zeroaimemory /var/lib/zeroaimemory -/etc/zeroaimemory/keys \
         /etc/systemd/system"
    );
}

/// M8.10 §9.1: пути записи и монтирования помощника — через `quote` (пробелы — в кавычках,
/// `%` → `%%`), необязательный каталог ключа — `-` внутри слова; условие доводки и
/// `ExecStart` — тем же экранированием, что у юнита службы.
#[test]
fn update_units_rw_paths_quoted() {
    let p = HelperParams {
        name: "zam",
        exe: Path::new("/opt/zam 10%/zam-server"),
        config: Path::new("/etc/zam/config.toml"),
        install_dir: Path::new("/opt/zam 10%"),
        data_dir: Path::new("/srv/zam data"),
        key_dir: Some(Path::new("/etc/zam keys")),
        ..helper(Some(257))
    };
    let want = "ReadWritePaths=\"/opt/zam 10%%\" \"/srv/zam data\" \"-/etc/zam keys\" \
                /etc/systemd/system";
    assert!(sandbox_block(&p).iter().any(|l| l == want));
    let u = render_update_units(&p).unwrap();
    for (what, text) in [
        ("помощник", &u.service),
        ("-recover", &u.recover),
        ("-rescue", &u.rescue),
    ] {
        assert!(text.lines().any(|l| l == want), "{what}\n{text}");
        assert!(
            text.lines()
                .any(|l| l == "RequiresMountsFor=\"/opt/zam 10%%\" \"/srv/zam data\""),
            "{what}\n{text}"
        );
    }
    for text in [&u.recover, &u.rescue] {
        assert_eq!(
            line_of(text, "ConditionPathExists"),
            Some("ConditionPathExists=/opt/zam 10%%/.update/pending.json"),
            "{text}"
        );
    }
    assert_eq!(
        line_of(&u.recover, "ExecStart"),
        Some(
            "ExecStart=\"/opt/zam 10%%/zam-server\" update apply --config \
             /etc/zam/config.toml --service zam --recover"
        )
    );
    assert_eq!(
        line_of(&u.recover, "WorkingDirectory"),
        Some("WorkingDirectory=/opt/zam 10%%")
    );
}

/// M8.10 §9.1: любой путь помощника в `/home`, `/root` или `/run/user` — `ProtectHome=
/// read-only` (иначе он скрыт и помощник не запустится), у всех трёх юнитов; иначе — `yes`.
#[test]
fn update_units_protect_home_read_only() {
    let cases: [(&str, &str, &str, Option<&str>); 5] = [
        ("/home/a/zam", "/etc/zam.toml", "/var/lib/zam", None),
        ("/opt/zam", "/root/zam.toml", "/var/lib/zam", None),
        ("/opt/zam", "/etc/zam.toml", "/home/zam/data", None),
        (
            "/opt/zam",
            "/etc/zam.toml",
            "/var/lib/zam",
            Some("/run/user/0/keys"),
        ),
        ("/root", "/etc/zam.toml", "/var/lib/zam", None),
    ];
    for (inst, config, data, key) in cases {
        let exe = PathBuf::from(format!("{inst}/zam-server"));
        let p = HelperParams {
            exe: &exe,
            config: Path::new(config),
            install_dir: Path::new(inst),
            data_dir: Path::new(data),
            key_dir: key.map(Path::new),
            ..helper(Some(257))
        };
        let u = render_update_units(&p).unwrap();
        for text in [&u.service, &u.recover, &u.rescue] {
            assert_eq!(
                line_of(text, "ProtectHome"),
                Some("ProtectHome=read-only"),
                "{inst} {config} {data} {key:?}\n{text}"
            );
        }
    }
    // `/homework` — не `/home`
    let p = HelperParams {
        data_dir: Path::new("/homework/zam"),
        ..helper(Some(257))
    };
    assert!(sandbox_block(&p).iter().any(|l| l == "ProtectHome=yes"));
}

/// M8.10 §9.1: `CAP_SYS_ADMIN` — только при systemd < 256 и при неразобранной версии; прочие
/// права — всегда.
#[test]
fn cap_sys_admin_by_systemd_version() {
    for (version, admin) in [
        (Some(219), true),
        (Some(255), true),
        (None, true),
        (Some(256), false),
        (Some(257), false),
    ] {
        let block = sandbox_block(&helper(version));
        let caps = block
            .iter()
            .find_map(|l| l.strip_prefix("CapabilityBoundingSet="))
            .expect("CapabilityBoundingSet");
        let caps: Vec<&str> = caps.split_whitespace().collect();
        assert_eq!(
            caps.contains(&"CAP_SYS_ADMIN"),
            admin,
            "{version:?}: {caps:?}"
        );
        for c in [
            "CAP_SETUID",
            "CAP_SETGID",
            "CAP_KILL",
            "CAP_CHOWN",
            "CAP_DAC_OVERRIDE",
            "CAP_DAC_READ_SEARCH",
            "CAP_FOWNER",
        ] {
            assert!(caps.contains(&c), "{version:?}: {c}");
        }
        // у всех трёх юнитов — тот же набор
        let u = render_update_units(&helper(version)).unwrap();
        for text in [&u.service, &u.recover, &u.rescue] {
            assert_eq!(text.contains("CAP_SYS_ADMIN"), admin, "{version:?}\n{text}");
        }
    }
}

/// M8.10 §9.1: версия systemd — из первой строки `systemctl --version`; не разобрана — `None`.
#[test]
fn parse_systemd_version_first_line() {
    for (line, want) in [
        ("systemd 257 (257.4-1)", Some(257)),
        ("systemd 255 (255.4-1ubuntu8.6)", Some(255)),
        ("systemd 252 (252.33-1~deb12u1)", Some(252)),
        ("systemd 239 (239-58.el8)", Some(239)),
        ("  systemd 256\n", Some(256)),
        ("systemd 258~rc1", Some(258)),
        ("", None),
        ("systemd", None),
        ("systemd x (y)", None),
        ("libsystemd 257", None),
        (
            "System has not been booted with systemd as init system",
            None,
        ),
    ] {
        assert_eq!(parse_systemd_version(line), want, "{line:?}");
    }
}

/// Тело юнита без шапки комментариев.
fn body(text: &str) -> Vec<&str> {
    text.lines().skip_while(|l| l.starts_with('#')).collect()
}

/// M8.10 §9.2.5: файлы комплекта `deploy/systemd/*` — рендер путей по умолчанию (служба
/// `zam-server`, `/opt/zeroaimemory`, `/etc/zeroaimemory/config.toml`,
/// `/var/lib/zeroaimemory`, `start_timeout_s` 900; версия systemd не известна — с
/// `CAP_SYS_ADMIN`, годится любой systemd) **[решение исполнителя M8.10]**; каждый юнит
/// каталога сверён с рендером, других юнитов в нём нет. Сверяются только файлы юнитов (по
/// типу systemd в расширении): посторонние файлы рабочей копии (`.orig`, резервные копии
/// редактора) тест не роняют (рецензия T6, Minor 4).
#[test]
fn templates_match_render() {
    let u = render_update_units(&HelperParams {
        name: "zam-server",
        ..helper(None)
    })
    .unwrap();
    let [path_file, service_file, recover_file, rescue_file] =
        update_unit_names(super::super::DEFAULT_NAME);
    let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
    let checked = [
        (path_file, UPDATE_PATH_TEMPLATE, &u.path),
        (service_file, UPDATE_SERVICE_TEMPLATE, &u.service),
        (recover_file, UPDATE_RECOVER_TEMPLATE, &u.recover),
        (rescue_file, UPDATE_RESCUE_TEMPLATE, &u.rescue),
        ("zam-server.service".to_string(), TEMPLATE, &unit),
    ];
    for (file, template, text) in &checked {
        assert_eq!(body(template), body(text), "{file}");
    }
    const UNIT_TYPES: [&str; 11] = [
        "service",
        "socket",
        "device",
        "mount",
        "automount",
        "swap",
        "target",
        "path",
        "timer",
        "slice",
        "scope",
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/systemd");
    let mut units: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| UNIT_TYPES.contains(&e))
        })
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    units.sort();
    let mut want: Vec<String> = checked.iter().map(|(f, _, _)| f.clone()).collect();
    want.sort();
    assert_eq!(
        units, want,
        "юниты deploy/systemd без сверки с рендером или без файла"
    );
}

/// M8.10 §9.2.5: `-recover` — перед каждым запуском службы и помощника, только при записи о
/// намерении, oneshot без `RemainAfterExit` (иначе следующий запуск службы его не повторит),
/// `--recover` без `--restart`, 70 мин, `RequiredBy` службы; `-rescue` — то же условие,
/// `--recover --restart`, сроки — как `TimeoutStopSec` помощника, `KillMode=mixed`, без
/// `[Install]` и без `Before=` службы (сам её запускает).
#[test]
fn recover_and_rescue_units() {
    let u = render_update_units(&helper(Some(257))).unwrap();
    for want in [
        "ConditionPathExists=/opt/zeroaimemory/.update/pending.json",
        "Before=zam-x.service zam-x-update.service",
        "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory",
        "Type=oneshot",
        "WorkingDirectory=/opt/zeroaimemory",
        "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
         /etc/zeroaimemory/config.toml --service zam-x --recover",
        "TimeoutStartSec=70min",
        "UMask=0022",
        "[Install]",
        "RequiredBy=zam-x.service",
    ] {
        assert!(
            u.recover.lines().any(|l| l == want),
            "{want}\n{}",
            u.recover
        );
    }
    for bad in ["RemainAfterExit", "--restart", "OnFailure=", "WantedBy="] {
        assert!(!u.recover.contains(bad), "{bad}\n{}", u.recover);
    }
    for want in [
        "ConditionPathExists=/opt/zeroaimemory/.update/pending.json",
        "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory",
        "Type=oneshot",
        "WorkingDirectory=/opt/zeroaimemory",
        "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
         /etc/zeroaimemory/config.toml --service zam-x --recover --restart",
        "TimeoutStartSec=4800",
        "TimeoutStopSec=4800",
        "KillMode=mixed",
        "UMask=0022",
    ] {
        assert!(u.rescue.lines().any(|l| l == want), "{want}\n{}", u.rescue);
    }
    for bad in ["RemainAfterExit", "[Install]", "Before=", "OnFailure="] {
        assert!(!u.rescue.contains(bad), "{bad}\n{}", u.rescue);
    }
    // сроки `-rescue` — как `TimeoutStopSec` помощника и при другом `start_timeout_s`
    let long = render_update_units(&HelperParams {
        start_timeout_s: 7200,
        ..helper(Some(257))
    })
    .unwrap();
    for (text, key) in [
        (&long.service, "TimeoutStopSec"),
        (&long.rescue, "TimeoutStartSec"),
        (&long.rescue, "TimeoutStopSec"),
    ] {
        assert_eq!(
            line_of(text, key),
            Some(format!("{key}=11100").as_str()),
            "{text}"
        );
    }
    // 70 мин покрывают предел отката баз
    assert!(crate::update::apply::ROLLBACK_DBS_LIMIT < RECOVER_START_TIMEOUT);
    // условие — тот же файл, что пишет помощник (Linux: `<установка>/.update/pending.json`)
    #[cfg(unix)]
    assert_eq!(
        crate::update::apply::work_dir(Path::new("/opt/zeroaimemory"), Path::new("/x"))
            .join(crate::update::apply::pending::PENDING_FILE),
        PathBuf::from("/opt/zeroaimemory/.update/pending.json")
    );
}

/// M8.10 §9.3 (D30): порядок `service uninstall` — путь-юнит, помощник, доводки `-rescue` и
/// `-recover`, ещё раз путь-юнит (рецензия T6, Important 1 и наблюдение 1 повторной рецензии),
/// `-recover`, служба, пять файлов юнитов, `daemon-reload`.
#[test]
fn uninstall_steps_order() {
    use UninstallStep::*;
    let [path, service, recover, rescue] = update_unit_paths("zam-x");
    assert_eq!(
        uninstall_steps("zam-x"),
        vec![
            DisableNow("zam-x-update.path".into()),
            StopIfActive("zam-x-update.service".into()),
            WaitInactive("zam-x-update-rescue.service".into()),
            WaitInactive("zam-x-update-recover.service".into()),
            DisableNow("zam-x-update.path".into()),
            Disable("zam-x-update-recover.service".into()),
            DisableNow("zam-x.service".into()),
            Remove(vec![unit_path("zam-x"), path, service, recover, rescue]),
            DaemonReload,
        ]
    );
}

/// Review Focus 3, Ruling F12: помощник убит по `TimeoutStopSec`, `OnFailure` поставил
/// `-rescue` — uninstall ждёт доводку (не `stop`: остановка отменила бы её задание) после
/// остановки помощника и до `disable --now` службы; потом удаляются все юниты. Откат
/// помощника и доводка возвращают прежние юниты (`service install` снова включает путь-юнит,
/// `-recover` и службу) — каждый из них выключается шагом после ожидания и до удаления
/// файлов: после uninstall не остаётся ни одного юнита (рецензия T6, Important 1). Доводка
/// занята и тогда, когда её запуск только поставлен (`Job=`); состояние не узнать — `None`.
#[test]
fn uninstall_steps_wait_rescue() {
    use UninstallStep::*;
    let steps = uninstall_steps("zam");
    let at = |s: UninstallStep| steps.iter().position(|x| *x == s).expect("шаг");
    let helper = at(StopIfActive("zam-update.service".into()));
    let rescue = at(WaitInactive("zam-update-rescue.service".into()));
    let service = at(DisableNow("zam.service".into()));
    let remove = steps
        .iter()
        .position(|s| matches!(s, Remove(_)))
        .expect("Remove");
    assert!(
        helper < rescue && rescue < service && service < remove,
        "{steps:?}"
    );
    // путь-юнит: первый `disable --now` — до остановки помощника (D30), последний — после
    // ожидания доводки
    let path_unit = DisableNow("zam-update.path".into());
    assert!(at(path_unit.clone()) < helper, "{steps:?}");
    let last_path = steps
        .iter()
        .rposition(|x| *x == path_unit)
        .expect("путь-юнит");
    assert!(rescue < last_path && last_path < remove, "{steps:?}");
    // всё, что включает `service install`, выключается после ожидания доводки
    for unit in [
        "zam-update.path",
        "zam-update-recover.service",
        "zam.service",
    ] {
        let off = steps
            .iter()
            .rposition(|s| matches!(s, DisableNow(u) | Disable(u) if u.as_str() == unit));
        assert!(
            off.is_some_and(|i| rescue < i && i < remove),
            "{unit}: {steps:?}"
        );
    }
    for s in &steps {
        if let StopIfActive(u) | DisableNow(u) | Disable(u) = s {
            assert!(!u.contains("rescue"), "{s:?}");
        }
    }
    let Remove(files) = &steps[remove] else {
        unreachable!()
    };
    let mut want: Vec<PathBuf> = update_unit_paths("zam").to_vec();
    want.push(unit_path("zam"));
    for f in &want {
        assert!(files.contains(f), "{f:?}: {files:?}");
    }
    assert_eq!(files.len(), 5);
    assert_eq!(steps.last(), Some(&DaemonReload));
    // занята: идёт (oneshot — activating), поставлен запуск, останавливается; без
    // `ActiveState` (systemctl show не ответил) — не известно, а не «свободна»
    for (show, busy) in [
        ("ActiveState=activating\nJob=\n", Some(true)),
        ("ActiveState=inactive\nJob=42\n", Some(true)),
        ("Job=7\nActiveState=inactive", Some(true)),
        ("ActiveState=deactivating\n", Some(true)),
        ("ActiveState=active\n", Some(true)),
        ("ActiveState=inactive\nJob=\n", Some(false)),
        ("ActiveState=failed\nJob=\n", Some(false)),
        ("ActiveState=inactive\n", Some(false)),
        ("", None),
        ("Job=7\n", None),
        ("TimeoutStopUSec=1h 20min\n", None),
    ] {
        assert_eq!(unit_busy(show), busy, "{show:?}");
    }
    // предел ожидания — срок запуска, срок остановки и минута; не разобраны — наибольшие
    assert_eq!(
        recovery_wait_limit("TimeoutStartUSec=1h 20min\nTimeoutStopUSec=1h 20min\n"),
        Duration::from_secs(4800 * 2 + 60)
    );
    assert_eq!(
        recovery_wait_limit(""),
        update_stop_timeout(7200) * 2 + Duration::from_secs(60)
    );
}

/// Наблюдение 1 повторной рецензии T6 (Ruling контроллера, раунд правок 2): `-recover`
/// запускается стартом службы при записи о намерении и в откате тоже возвращает прежние юниты
/// (`service install` снова включает путь-юнит, `-recover` и службу). uninstall ждёт и её — без
/// `stop` и без `disable --now` до ожидания (Ruling F12) — после остановки помощника; путь-юнит,
/// `-recover` и служба выключаются после всех ожиданий, последними шагами перед удалением
/// файлов. Предел ожидания `-recover` — её 70 мин запуска, срок остановки и минута.
#[test]
fn uninstall_steps_wait_recover() {
    use UninstallStep::*;
    let steps = uninstall_steps("zam");
    let at = |s: UninstallStep| steps.iter().position(|x| *x == s).expect("шаг");
    let helper = at(StopIfActive("zam-update.service".into()));
    let recover = at(WaitInactive("zam-update-recover.service".into()));
    assert!(helper < recover, "{steps:?}");
    let last_wait = steps
        .iter()
        .rposition(|s| matches!(s, WaitInactive(_)))
        .expect("ожидание");
    let remove = steps
        .iter()
        .position(|s| matches!(s, Remove(_)))
        .expect("Remove");
    // `-recover` до своего ожидания не останавливается и не выключается
    for s in &steps[..recover] {
        if let StopIfActive(u) | DisableNow(u) | Disable(u) = s {
            assert!(!u.contains("recover"), "{s:?}");
        }
    }
    // после последнего ожидания и до удаления файлов — ровно выключение того, что включает
    // `service install`
    let mut tail: Vec<&str> = steps[last_wait + 1..remove]
        .iter()
        .map(|s| match s {
            DisableNow(u) | Disable(u) => u.as_str(),
            other => panic!("после ожиданий — только выключение: {other:?}"),
        })
        .collect();
    tail.sort_unstable();
    assert_eq!(
        tail,
        [
            "zam-update-recover.service",
            "zam-update.path",
            "zam.service"
        ],
        "{steps:?}"
    );
    assert_eq!(
        recovery_wait_limit("TimeoutStartUSec=1h 10min\nTimeoutStopUSec=1min 30s\n"),
        Duration::from_secs(4200 + 90 + 60)
    );
}

/// M8.10 §9.2.5: повторный `service install` пишет только изменённые юниты; ни один не
/// изменился — без записи и без `daemon-reload`.
#[test]
fn plan_writes_skips_unchanged_and_reload() {
    let units = vec![
        (PathBuf::from("/u/a.service"), "A".to_string()),
        (PathBuf::from("/u/b.service"), "B".to_string()),
    ];
    let (w, reload) = plan_writes(&units, &|_| None);
    assert_eq!(w, units);
    assert!(reload);
    let same = |p: &Path| units.iter().find(|(q, _)| q == p).map(|(_, t)| t.clone());
    let (w, reload) = plan_writes(&units, &same);
    assert!(w.is_empty());
    assert!(!reload);
    let one = |p: &Path| {
        if p == Path::new("/u/b.service") {
            Some("старый".to_string())
        } else {
            same(p)
        }
    };
    let (w, reload) = plan_writes(&units, &one);
    assert_eq!(w, vec![units[1].clone()]);
    assert!(reload);
    // рендер детерминирован: те же параметры — те же файлы, записи нет
    let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
    let first = install_files(
        "zam-x",
        &unit,
        &render_update_units(&helper(Some(257))).unwrap(),
    );
    let again = install_files(
        "zam-x",
        &unit,
        &render_update_units(&helper(Some(257))).unwrap(),
    );
    let disk = |p: &Path| first.iter().find(|(q, _)| q == p).map(|(_, t)| t.clone());
    assert_eq!(plan_writes(&again, &disk), (Vec::new(), false));
    // сменилась версия systemd (257 → 255) — переписываются три юнита с песочницей
    let older = install_files(
        "zam-x",
        &unit,
        &render_update_units(&helper(Some(255))).unwrap(),
    );
    let (w, reload) = plan_writes(&older, &disk);
    assert_eq!(w.len(), 3, "{w:?}");
    assert!(reload);
}

/// Рецензия T6, Minor 1: файлы на диске не изменились, но прошлый `install` прервался до
/// `daemon-reload` — PID 1 держит старые юниты (`NeedDaemonReload=yes` хоть у одного из
/// пяти), перезагрузка нужна; у всех `no`, пустой вывод — не нужна (решают записи и `enable`).
#[test]
fn need_daemon_reload_from_show() {
    let all_no = "NeedDaemonReload=no\n\nNeedDaemonReload=no\n\nNeedDaemonReload=no\n";
    assert!(!need_daemon_reload(all_no));
    assert!(!need_daemon_reload(""));
    assert!(need_daemon_reload(
        "NeedDaemonReload=no\n\nNeedDaemonReload=yes\n\nNeedDaemonReload=no\n"
    ));
    assert!(need_daemon_reload("  NeedDaemonReload=yes  \n"));
    assert!(!need_daemon_reload("NeedDaemonReload=yesterday\n"));
}

/// M8.10 §9.2.5: `--print` — все пять юнитов под строками с путями (служба, путь-юнит,
/// помощник, `-recover`, `-rescue`); `install` пишет юниты помощника и доводки раньше юнита
/// службы.
#[test]
fn install_print_shows_all_units() {
    let u = render_update_units(&helper(Some(257))).unwrap();
    let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
    let out = print_units("zam-x", &unit, &u);
    let mut last = 0;
    for (file, text) in [
        ("zam-x.service", &unit),
        ("zam-x-update.path", &u.path),
        ("zam-x-update.service", &u.service),
        ("zam-x-update-recover.service", &u.recover),
        ("zam-x-update-rescue.service", &u.rescue),
    ] {
        let block = format!("# --- /etc/systemd/system/{file} ---\n{text}");
        let at = out.find(&block).unwrap_or_else(|| panic!("{file}\n{out}"));
        assert!(at >= last, "{file}: порядок\n{out}");
        last = at;
    }
    assert_eq!(out.matches("# --- /etc/systemd/system/").count(), 5);
    let files = install_files("zam-x", &unit, &u);
    assert_eq!(files.len(), 5);
    assert_eq!(files.last(), Some(&(unit_path("zam-x"), unit.clone())));
    let [_, service, _, rescue] = update_unit_paths("zam-x");
    let pos = |p: &PathBuf| files.iter().position(|(q, _)| q == p).unwrap();
    assert!(pos(&rescue) < pos(&unit_path("zam-x")));
    assert!(pos(&service) < pos(&unit_path("zam-x")));
}

/// M8.10 §9.4 (F5): необязательные каталоги юнита службы (ключ и `[backup] dir` вне данных) —
/// в `ReadWritePaths` с `-`, через `quote`; в `/home` — `ProtectHome=read-only`.
#[test]
fn service_unit_optional_rw_paths() {
    let mut p = params(None, "/var/lib/zeroaimemory");
    p.rw_optional = vec![
        PathBuf::from("/etc/zeroaimemory/keys"),
        PathBuf::from("/srv/zam backups"),
    ];
    let u = render_unit(&p).unwrap();
    assert_eq!(
        line_of(&u, "ReadWritePaths"),
        Some(
            "ReadWritePaths=/var/lib/zeroaimemory -/etc/zeroaimemory/keys \
             \"-/srv/zam backups\""
        ),
        "{u}"
    );
    assert_eq!(line_of(&u, "ProtectHome"), Some("ProtectHome=true"));
    p.rw_optional = vec![PathBuf::from("/home/zam/backups")];
    let u = render_unit(&p).unwrap();
    assert_eq!(line_of(&u, "ProtectHome"), Some("ProtectHome=read-only"));
    p.rw_optional = vec![PathBuf::from("/srv/x\nExecStartPre=/bin/sh")];
    assert!(render_unit(&p).is_err());
}

/// Состояние службы для раннего отката (§5.3 п. 6): упала, перезапускается после сбоя или
/// вышла — «упала»; работает или запускается — нет.
#[test]
fn unit_failed_from_show() {
    for (out, want) in [
        ("ActiveState=active\nSubState=running\n", false),
        ("ActiveState=activating\nSubState=start\n", false),
        ("ActiveState=failed\nSubState=failed\n", true),
        ("ActiveState=activating\nSubState=auto-restart\n", true),
        ("ActiveState=inactive\nSubState=dead\n", true),
        ("SubState=running\nActiveState=active", false),
        ("", false),
    ] {
        assert_eq!(unit_failed(out), want, "{out:?}");
    }
}

/// Пользователь службы для повторного `service install` помощником: `User=` из
/// `systemctl show`; пусто — пользователь по умолчанию.
#[test]
fn unit_user_from_show() {
    assert_eq!(unit_user("zam\n").as_deref(), Some("zam"));
    assert_eq!(unit_user(" alice ").as_deref(), Some("alice"));
    assert_eq!(unit_user("\n"), None);
    assert_eq!(unit_user("a b"), None);
}

/// M-4: коды `systemctl` сопоставляются явно; `3` — не «нет прав».
#[test]
fn systemctl_codes_mapped() {
    use super::super::{EXIT_DENIED, EXIT_FAILED};
    assert!(map_systemctl(&["status", "zam"], Some(0)).is_ok());
    assert!(map_systemctl(&["status", "zam"], Some(3)).is_ok());
    let e = map_systemctl(&["status", "zam"], Some(4)).unwrap_err();
    assert_eq!(e.code, EXIT_FAILED);
    assert!(e.message.contains("не установлена"), "{}", e.message);
    assert_eq!(
        map_systemctl(&["start", "zam"], Some(4)).unwrap_err().code,
        EXIT_DENIED
    );
    assert_eq!(
        map_systemctl(&["start", "zam"], Some(3)).unwrap_err().code,
        EXIT_FAILED
    );
    assert_eq!(
        map_systemctl(&["stop", "zam"], Some(5)).unwrap_err().code,
        EXIT_FAILED
    );
    assert_eq!(
        map_systemctl(&["stop", "zam"], None).unwrap_err().code,
        EXIT_FAILED
    );
}

#[test]
fn timespan_parsed() {
    assert_eq!(parse_timespan("1min 34s"), Some(Duration::from_secs(94)));
    assert_eq!(parse_timespan("90s\n"), Some(Duration::from_secs(90)));
    assert_eq!(parse_timespan("2min 20s"), Some(Duration::from_secs(140)));
    assert_eq!(parse_timespan("500ms"), Some(Duration::from_millis(500)));
    assert_eq!(parse_timespan("1h"), Some(Duration::from_secs(3600)));
    assert_eq!(parse_timespan("infinity"), Some(Duration::MAX));
    assert_eq!(parse_timespan(""), None);
    assert_eq!(parse_timespan("abc"), None);
}

#[test]
fn unit_name_from_cgroup() {
    assert_eq!(
        unit_from_cgroup("0::/system.slice/zam-server.service\n").as_deref(),
        Some("zam-server.service")
    );
    assert_eq!(
        unit_from_cgroup(
            "12:pids:/system.slice/zam2.service\n1:name=systemd:/system.slice/zam2.service"
        )
        .as_deref(),
        Some("zam2.service")
    );
    assert_eq!(
        unit_from_cgroup("0::/user.slice/user-1000.slice/session-3.scope"),
        None
    );
}

/// M8.10 §11, D18 (г): процесс под менеджером пользователя (`user@N.service`) — не служба
/// системы: ни сам менеджер, ни юниты пользователя под ним (`systemctl --user`) службой
/// `zam-server` не считаются.
#[test]
fn unit_from_cgroup_skips_user_manager() {
    for cg in [
        "0::/user.slice/user-1000.slice/user@1000.service/app.slice/zam-server.service\n",
        "0::/user.slice/user-1000.slice/user@1000.service\n",
        "1:name=systemd:/user.slice/user-0.slice/user@0.service/zam.service",
    ] {
        assert_eq!(unit_from_cgroup(cg), None, "{cg}");
    }
    // служба системы с «user@» не в пути — по-прежнему служба
    assert_eq!(
        unit_from_cgroup("0::/system.slice/zam-user.service").as_deref(),
        Some("zam-user.service")
    );
}
