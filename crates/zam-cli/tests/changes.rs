//! Буфер изменений (M8.5 §3 п. 6): `zam changes flush` и напоминание в дайджесте старта сессии —
//! против настоящего zam-server в том же процессе тестов; проекты — в `CARGO_TARGET_TMPDIR`.
mod common;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use zam_server::build;
use zam_server::config::ServerConfig;
use zam_store::Access;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e85";

fn tmp(name: &str) -> PathBuf {
    common::sandbox("cli-changes", name)
}

/// Сервер в фоновом потоке: адрес и токен `rw` пользователя «Анна».
fn start(name: &str) -> (String, String) {
    let data = tmp(&format!("{name}-data"));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut cfg = ServerConfig {
                data_dir: data,
                ..common::server_defaults()
            };
            // отладочная сборка: сервер не обрезает сбор дайджеста (бюджет — у клиента)
            cfg.recall.timeout_ms = 30_000;
            let (app, st, _) = build(cfg, Some("pw".into())).await.unwrap();
            let u = st.system.create_user("Анна", false).await.unwrap();
            let (_, t) = st.system.issue_token(u.id, "t", Access::Rw).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tx.send((url, t)).unwrap();
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    rx.recv().unwrap()
}

/// Проект: каталог с `solution.toml` и «домашний» каталог рядом (без фоновой карты кода).
struct Proj {
    url: String,
    token: String,
    root: PathBuf,
    home: PathBuf,
}

impl Proj {
    fn new(name: &str, url: &str, token: &str) -> Proj {
        let root = tmp(name);
        let home = root.parent().unwrap().join("home");
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            root.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Буфер\"\n"),
        )
        .unwrap();
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        Proj {
            url: url.into(),
            token: token.into(),
            root,
            home,
        }
    }

    fn cmd(&self) -> assert_cmd::Command {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", &self.url)
            .env("ZAM_TOKEN", &self.token)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .current_dir(&self.root);
        c
    }

    fn zam(&self, args: &[&str], stdin: &[u8]) -> Output {
        self.cmd()
            .args(args)
            .write_stdin(stdin.to_vec())
            .output()
            .unwrap()
    }

    /// `zam log changelog` с видом, заголовком, телом и ссылками на файлы; id записи.
    fn log(&self, kind: &str, title: &str, body: &str, files: &[&str]) -> String {
        let mut args = vec!["log", "changelog", "--kind", kind, "--title", title];
        for f in files {
            args.push("--ref");
            args.push(f);
        }
        let o = self.zam(&args, body.as_bytes());
        ok(&o).trim().split('@').next().unwrap().to_string()
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[track_caller]
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    /// `zam hook session-start` с `source` и щедрым бюджетом: текст дайджеста.
    fn session_start(&self, session: &str, source: &str) -> String {
        let ev = json!({
            "session_id": session,
            "transcript_path": self.root.join("t.jsonl"),
            "cwd": self.root,
            "hook_event_name": "SessionStart",
            "source": source,
        });
        let o = self
            .cmd()
            .env("ZAM_TEST_HOOK_BUDGET_MS", "20000")
            .args(["hook", "session-start", "--agent", "claude"])
            .write_stdin(ev.to_string().into_bytes())
            .output()
            .unwrap();
        let s = ok(&o);
        if s.trim().is_empty() {
            return String::new();
        }
        let v: Value = serde_json::from_str(&s).unwrap();
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ok(o: &Output) -> String {
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        out(o),
        String::from_utf8_lossy(&o.stderr)
    );
    out(o)
}

fn json_of(o: &Output) -> Value {
    serde_json::from_str(&ok(o)).unwrap_or_else(|e| panic!("не JSON ({e}): {}", out(o)))
}

/// `git <args>` в `cwd` без глобальной конфигурации пользователя.
fn git(cwd: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Тест",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// Сборка раздела: группировка по видам, текст дословно, точка — последний релиз, `--since`
/// по версии, дате и `all`.
#[test]
fn flush_groups_verbatim_since_release_and_date() {
    let (url, tok) = start("groups");
    let p = Proj::new("groups", &url, &tok);
    let old = p.log("feat", "До выпуска", "Старая фича.", &[]);
    ok(&p.zam(&["release", "add", "1.0"], b""));
    let feat = p.log(
        "feat",
        "Команда changes",
        "Собирает раздел из памяти.\nВторая строка абзаца.\n\nВторой абзац не нужен.",
        &[],
    );
    let fix = p.log("fix", "Починка BOM", "", &[]);
    let docs = p.log("docs", "Справка", "Раздел руководства.", &[]);
    let res = p.log("research", "Замер", "Итог замера.", &[]);
    let ops = p.log("ops", "Деплой", "", &[]);

    let s = ok(&p.zam(&["changes", "flush", "--no-docs"], b""));
    assert!(s.starts_with("Буфер изменений с выпуска 1.0 ("), "{s}");
    assert!(
        s.contains("записей 5, уже в CHANGELOG.md — 0, к внесению — 5."),
        "{s}"
    );
    let want = format!(
        "## [Unreleased]\n\n### Added\n\n- **Команда changes** — Собирает раздел из памяти. \
         Вторая строка абзаца. <!-- zam:c:{feat} -->\n\n### Changed\n\n- Деплой <!-- zam:c:{ops} \
         -->\n\n### Fixed\n\n- Починка BOM <!-- zam:c:{fix} -->\n\n### Documentation\n\n\
         - **Справка** — Раздел руководства. <!-- zam:c:{docs} -->\n\n### Research\n\n\
         - **Замер** — Итог замера. <!-- zam:c:{res} -->\n"
    );
    assert!(s.contains(&want), "{s}");
    assert!(!s.contains(&old), "запись до выпуска — не в буфере: {s}");

    // --since по версии — то же; all — и запись до выпуска; дата сегодня — тоже все
    let v = json_of(&p.zam(
        &["changes", "flush", "--since", "1.0", "--json", "--no-docs"],
        b"",
    ));
    assert_eq!(v["since"]["by"], "release");
    assert_eq!(v["pending"], 5);
    assert_eq!(v["entries"][0]["ref"], format!("c:{feat}").as_str());
    assert_eq!(v["entries"][0]["section"], "Added");
    let all = json_of(&p.zam(
        &["changes", "flush", "--since", "all", "--json", "--no-docs"],
        b"",
    ));
    assert_eq!(all["pending"], 6);
    assert_eq!(all["entries"][0]["id"], old.as_str());
    let today = zam_core::time::agent_date(&zam_core::time::rfc3339_from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
    ))
    .unwrap();
    let d = json_of(&p.zam(
        &["changes", "flush", "--since", &today, "--json", "--no-docs"],
        b"",
    ));
    assert_eq!(d["since"]["by"], "date");
    assert_eq!(d["pending"], 6);
    // неизвестная точка — код 6
    let bad = p.zam(&["changes", "flush", "--since", "нет-такого"], b"");
    assert_eq!(bad.status.code(), Some(6), "{}", out(&bad));
}

/// `--write`: вставка в `[Unreleased]` существующего файла с BOM и CRLF, прочее — байт в байт;
/// повтор не дублирует; новый файл — с LF.
#[test]
fn flush_write_idempotent_keeps_bom_crlf() {
    let (url, tok) = start("write");
    let p = Proj::new("write", &url, &tok);
    let a = p.log("feat", "Первое", "Текст.", &[]);
    let before = "\u{feff}# Журнал\r\n\r\n## [Unreleased]\r\n\r\n### Added\r\n\r\n- Руками\r\n\r\n\
                  ## [0.9] - 2026-01-01\r\n\r\n- Старое\r\n";
    p.write("CHANGELOG.md", before);
    let s = ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
    assert!(
        s.contains("CHANGELOG.md: в [Unreleased] внесено 1 запись."),
        "{s}"
    );
    let after = p.read("CHANGELOG.md");
    assert_eq!(
        after,
        format!(
            "\u{feff}# Журнал\r\n\r\n## [Unreleased]\r\n\r\n### Added\r\n\r\n- Руками\r\n\
             - **Первое** — Текст. <!-- zam:c:{a} -->\r\n\r\n## [0.9] - 2026-01-01\r\n\r\n\
             - Старое\r\n"
        )
    );
    // повтор — без изменений; новая запись — дописывается, прежняя не дублируется
    let s = ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
    assert!(s.contains("вносить нечего, файл не изменён"), "{s}");
    assert_eq!(p.read("CHANGELOG.md"), after);
    let b = p.log("fix", "Второе", "", &[]);
    ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
    let third = p.read("CHANGELOG.md");
    assert_eq!(third.matches(&format!("zam:c:{a}")).count(), 1, "{third}");
    assert!(
        third.contains(&format!(
            "\r\n\r\n### Fixed\r\n\r\n- Второе <!-- zam:c:{b} -->\r\n\r\n## [0.9]"
        )),
        "{third}"
    );
    // без --write записи уже в файле не показываются, с --all-entries — показываются
    let v = json_of(&p.zam(&["changes", "flush", "--json", "--no-docs"], b""));
    assert_eq!(v["pending"], 0);
    assert_eq!(v["already"], 2);
    assert!(v["markdown"].is_null(), "{v}");
    let v = json_of(&p.zam(
        &["changes", "flush", "--json", "--no-docs", "--all-entries"],
        b"",
    ));
    assert_eq!(v["entries"].as_array().unwrap().len(), 2);
    assert_eq!(v["entries"][0]["in_file"], true);

    // новый файл по пути — LF, без BOM
    ok(&p.zam(
        &[
            "changes",
            "flush",
            "--write",
            "docs/CHANGES.md",
            "--no-docs",
        ],
        b"",
    ));
    let fresh = p.read("docs/CHANGES.md");
    assert!(fresh.starts_with("# Журнал изменений\n"), "{fresh}");
    assert!(
        !fresh.contains('\r') && !fresh.starts_with('\u{feff}'),
        "{fresh:?}"
    );
    assert!(fresh.contains(&format!("zam:c:{a}")) && fresh.contains(&format!("zam:c:{b}")));
    // M8.10 §17.6в п. 3: путь `--write <файл>` запомнен — `flush` без пути сверяет и пишет его
    assert!(
        p.read(".zeroaimemory/config.toml")
            .contains("[changes]\nfile = \"docs/CHANGES.md\"\n"),
        "{}",
        p.read(".zeroaimemory/config.toml")
    );
    let c = p.log("feat", "Третье", "", &[]);
    let v = json_of(&p.zam(&["changes", "flush", "--json", "--no-docs"], b""));
    assert_eq!(
        (
            v["file"].as_str(),
            v["pending"].as_u64(),
            v["already"].as_u64()
        ),
        (Some("docs/CHANGES.md"), Some(1), Some(2)),
        "{v}"
    );
    ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
    assert!(p.read("docs/CHANGES.md").contains(&format!("zam:c:{c}")));
    assert!(!p.read("CHANGELOG.md").contains(&format!("zam:c:{c}")));
}

/// Символическая ссылка (или точка соединения Windows — без права на ссылки) `link` на каталог
/// `target` (его может и не быть — висячая ссылка); не создана — причина.
fn dir_link(target: &Path, link: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|e| format!("symlink: {e}"))
    }
    #[cfg(windows)]
    {
        // `mklink` разбирает `/…` внутри пути как ключ — полный путь с `\`
        let win = |p: &Path| {
            let full = match (p.parent().map(std::fs::canonicalize), p.file_name()) {
                (Some(Ok(dir)), Some(name)) => dir.join(name),
                _ => p.to_path_buf(),
            };
            let s = full.to_string_lossy().replace('/', "\\");
            s.strip_prefix(r"\\?\").map_or(s.clone(), str::to_string)
        };
        let Err(e) = std::os::windows::fs::symlink_dir(target, link) else {
            return Ok(());
        };
        let o = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(win(link))
            .arg(win(target))
            .output()
            .map_err(|m| format!("symlink_dir: {e}; mklink /J: {m}"))?;
        if o.status.success() {
            Ok(())
        } else {
            Err(format!(
                "symlink_dir: {e}; mklink /J: {:?}, {}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ))
        }
    }
}

/// Символическая ссылка `link` на файл `target` (на Windows — только с правом на ссылки); не
/// создана — причина.
fn file_link(target: &Path, link: &Path) -> Result<(), String> {
    #[cfg(unix)]
    let r = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let r = std::os::windows::fs::symlink_file(target, link);
    r.map_err(|e| format!("symlink: {e}"))
}

/// Проверки 2–3 M8.10 (F1, F2, G1): `[changes] file` чужого `.zeroaimemory/config.toml` не уводит
/// запись за пределы проекта — на Windows `\x` (от корня диска), `C:x` (от текущего каталога
/// диска), сетевые пути и путь устройства; везде — каталог-ссылка внутри проекта, ведущий наружу
/// (на Windows — точка соединения). `flush --write` без пути отказывает кодом 6 до запросов
/// (сервер недоступен — иначе был бы код 2), файла вне проекта нет.
#[test]
fn flush_refuses_remembered_path_escaping_root() {
    let p = Proj::new("escape", "http://127.0.0.1:9", "zam_test");
    let outside = tmp("escape-outside");
    let name = format!("zam-escape-{}.md", std::process::id());
    let mut cases: Vec<(String, Vec<PathBuf>)> = Vec::new();
    #[cfg(windows)]
    {
        // корень диска — и пути проекта как есть, и канонического (target/tmp бывает ссылкой)
        let drive = |r: &Path| r.components().take(2).collect::<PathBuf>().join(&name);
        let canon = std::fs::canonicalize(&p.root).unwrap();
        cases.push((format!(r"\{name}"), vec![drive(&p.root), drive(&canon)]));
        let c = format!("C:{name}");
        cases.push((
            c,
            vec![PathBuf::from(format!(r"C:\{name}")), p.root.join(&name)],
        ));
        // проверка 3 (G1): сетевые пути и путь устройства — отказ по тексту, без обращения к ним
        for unc in [
            r"\\127.0.0.1\zam-nope\",
            "//127.0.0.1/zam-nope/",
            r"\\?\UNC\127.0.0.1\zam-nope\",
            r"\\.\pipe\",
        ] {
            cases.push((format!("{unc}{name}"), Vec::new()));
        }
    }
    match dir_link(&outside, &p.root.join("out")) {
        Ok(()) => cases.push((format!("out/{name}"), vec![outside.join(&name)])),
        Err(e) => eprintln!("ссылка на каталог не создана ({e}) — случай со ссылкой пропущен"),
    }
    for (raw, targets) in &cases {
        // TOML-строка в одинарных кавычках — без экранирования `\`
        p.write(
            ".zeroaimemory/config.toml",
            &format!("[changes]\nfile = '{raw}'\n"),
        );
        let o = p.zam(&["changes", "flush", "--write", "--no-docs"], b"");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(6), "{raw}: {err}");
        assert!(err.contains("путь вне проекта"), "{raw}: {err}");
        for t in targets {
            assert!(!t.exists(), "{raw}: создан {}", t.display());
        }
    }
}

/// Проверка 3 M8.10 (G2–G4, M1): журнал по умолчанию `CHANGELOG.md` — ссылка наружу (на файл, на
/// каталог) или висячая (наружу и внутрь проекта): `flush --write` отказывает кодом 6 до
/// запросов — и без пути, и явным путём к той же ссылке (`--write CHANGELOG.md`), совет — другой
/// файл внутри проекта; снаружи ничего не изменено и не создано, ссылка не заменена файлом.
#[test]
fn flush_refuses_default_changelog_link() {
    let p = Proj::new("default-link", "http://127.0.0.1:9", "zam_test");
    let outside = tmp("default-link-outside");
    std::fs::write(outside.join("bashrc"), "export A=1\n").unwrap();
    let link = p.root.join("CHANGELOG.md");
    let cases = [
        ("файл снаружи", outside.join("bashrc"), false),
        ("каталог снаружи", outside.clone(), true),
        ("висячая наружу", outside.join("nope"), true),
        ("висячая внутрь", p.root.join("nowhere"), true),
    ];
    for (what, target, dir) in &cases {
        let _ = std::fs::remove_file(&link).or_else(|_| std::fs::remove_dir(&link));
        let made = if *dir {
            dir_link(target, &link)
        } else {
            file_link(target, &link)
        };
        if let Err(e) = made {
            eprintln!("{what}: ссылка не создана ({e}) — случай пропущен");
            continue;
        }
        // без пути и явным путём к той же ссылке (M1: совет отказа не ведёт к записи наружу)
        for write in [None, Some("CHANGELOG.md"), Some("./docs/../CHANGELOG.md")] {
            let mut args = vec!["changes", "flush", "--write"];
            args.extend(write);
            args.push("--no-docs");
            let o = p.zam(&args, b"");
            let err = String::from_utf8_lossy(&o.stderr);
            assert_eq!(o.status.code(), Some(6), "{what} {write:?}: {err}");
            assert!(
                err.contains("CHANGELOG.md — путь вне проекта")
                    && err.contains("укажите другой файл внутри проекта")
                    && !err.contains("передайте путь явно"),
                "{what} {write:?}: {err}"
            );
            assert_eq!(
                std::fs::read_to_string(outside.join("bashrc")).unwrap(),
                "export A=1\n",
                "{what} {write:?}"
            );
            let names: Vec<String> = std::fs::read_dir(&outside)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["bashrc"], "{what} {write:?}");
            assert!(!p.root.join("nowhere").exists(), "{what} {write:?}");
            let m = std::fs::symlink_metadata(&link).unwrap();
            assert!(
                m.file_type().is_symlink(),
                "{what} {write:?}: ссылка заменена"
            );
        }
    }
}

/// Проверка 3 M8.10: ссылка внутри проекта на место внутри проекта — не отказ. Запомненный путь
/// через каталог-ссылку (на Windows — точку соединения) и `CHANGELOG.md`-ссылка по умолчанию
/// пишут в свою цель, ссылка остаётся ссылкой.
#[test]
fn flush_writes_through_link_inside_root() {
    let (url, tok) = start("inner-link");
    let p = Proj::new("inner-link", &url, &tok);
    let a = p.log("feat", "Первое", "", &[]);
    let mark = format!("zam:c:{a}");
    let is_link = |rel: &str| {
        std::fs::symlink_metadata(p.root.join(rel)).is_ok_and(|m| m.file_type().is_symlink())
    };
    std::fs::create_dir_all(p.root.join("docs")).unwrap();
    match dir_link(&p.root.join("docs"), &p.root.join("docs2")) {
        Ok(()) => {
            p.write(
                ".zeroaimemory/config.toml",
                "[changes]\nfile = 'docs2/CHANGES.md'\n",
            );
            ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
            assert!(p.read("docs/CHANGES.md").contains(&mark));
            assert!(is_link("docs2"));
            // явный путь через ту же ссылку (M1: проверка явного пути внутри корня) — не отказ
            ok(&p.zam(
                &["changes", "flush", "--write", "docs2/NEW.md", "--no-docs"],
                b"",
            ));
            assert!(p.read("docs/NEW.md").contains(&mark));
            assert!(is_link("docs2"));
            std::fs::remove_file(p.root.join(".zeroaimemory/config.toml")).unwrap();
        }
        Err(e) => eprintln!("ссылка на каталог не создана ({e}) — случай пропущен"),
    }
    p.write("docs/CHANGELOG.md", "# Журнал\n");
    match file_link(
        &p.root.join("docs/CHANGELOG.md"),
        &p.root.join("CHANGELOG.md"),
    ) {
        Ok(()) => {
            ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
            assert!(p.read("docs/CHANGELOG.md").contains(&mark));
            assert!(is_link("CHANGELOG.md"));
        }
        Err(e) => eprintln!("ссылка на файл не создана ({e}) — случай пропущен"),
    }
}

/// Долг документации на подставном проекте: документы, упоминающие изменённые файлы, и заметка
/// памяти со ссылкой на изменённый файл — с причиной; журнал изменений и правленный в той же
/// записи документ — мимо.
#[test]
fn flush_doc_debt_on_fake_project() {
    let (url, tok) = start("debt");
    let p = Proj::new("debt", &url, &tok);
    p.write("src/engine.rs", "pub fn run() {}\n");
    p.write("README.md", "Движок — `src/engine.rs`, точка входа.\n");
    p.write("docs/arch.md", "# Архитектура\n\nСм. src/engine.rs:12.\n");
    p.write("docs/fresh.md", "src/engine.rs уже описан здесь.\n");
    p.write("docs/unrelated.md", "Про другое: src/engine.rsx.\n");
    p.write("CHANGELOG.md", "# Журнал\n\nsrc/engine.rs\n");
    // заметка памяти со ссылкой на файл
    let note = ok(&p.zam(
        &[
            "write",
            "Архитектура/Движок",
            "--ref",
            "src/engine.rs",
            "-m",
            "заметка",
        ],
        "# Движок\n\nКак устроен.\n".as_bytes(),
    ));
    let note_id = note.trim().split('@').next().unwrap().to_string();
    let e = p.log(
        "refactor",
        "Движок переписан",
        "Цикл событий.",
        &["src/engine.rs", "docs/fresh.md"],
    );
    let bare = p.log("other", "Без ссылок", "", &[]);
    let s = ok(&p.zam(&["changes", "flush"], b""));
    assert!(s.contains("## Документы к пересмотру\n"), "{s}");
    assert!(
        s.contains(&format!(
            "- `README.md` — упоминает `src/engine.rs` (c:{e})\n"
        )),
        "{s}"
    );
    assert!(
        s.contains(&format!(
            "- `docs/arch.md` — упоминает `src/engine.rs` (c:{e})\n"
        )),
        "{s}"
    );
    for skip in ["docs/fresh.md", "docs/unrelated.md", "`CHANGELOG.md` —"] {
        assert!(!s.contains(skip), "{skip}: {s}");
    }
    assert!(
        s.contains(&format!("- n:{note_id} «"))
            && s.contains(&format!("ссылается на `src/engine.rs` (c:{e})")),
        "{s}"
    );
    assert!(s.contains("Записей без `refs.files`: 1"), "{s}");
    assert!(!s.contains(&format!("c:{bare})")), "{s}");
    // JSON — те же документы
    let v = json_of(&p.zam(&["changes", "flush", "--json"], b""));
    let files: Vec<&str> = v["docs"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["README.md", "docs/arch.md"], "{v}");
    assert_eq!(
        v["docs"]["memory"][0]["id"],
        format!("n:{note_id}").as_str()
    );
    assert_eq!(v["docs"]["entries_without_files"], 1);
}

/// Напоминание в дайджесте старта: тишина вне ключевой точки (обычный коммит ветки, мало
/// записей), строка у тега на `HEAD` и у слияния в `main`, снова тишина после `--write`; на
/// `compact` — тишина.
#[test]
fn session_start_note_at_key_points_only() {
    let (url, tok) = start("note");
    let p = Proj::new("note", &url, &tok);
    git(&p.root, &["init", "-q", "-b", "main"]);
    git(&p.root, &["commit", "-q", "--allow-empty", "-m", "первый"]);
    let marker = "ZeroAIMemory: в буфере изменений";
    // записей нет — тишина и у ключевой точки
    git(&p.root, &["tag", "v0"]);
    assert!(!p.session_start("s-0", "startup").contains(marker));
    git(&p.root, &["commit", "-q", "--allow-empty", "-m", "второй"]);
    p.log("feat", "Фича", "", &[]);
    p.log("fix", "Починка", "", &[]);
    // обычный коммит основной ветки, 2 записи — тишина
    let c = p.session_start("s-1", "startup");
    assert!(!c.contains(marker), "{c}");
    // тег на HEAD, но журнала изменений нет — тишина (M8.10 §17.6в п. 3)
    git(&p.root, &["tag", "v1"]);
    assert!(!p.session_start("s-2a", "startup").contains(marker));
    // журнал есть, тег на HEAD — строка
    p.write("CHANGELOG.md", "# Журнал изменений\n");
    let c = p.session_start("s-2", "startup");
    assert!(
        c.contains("в буфере изменений 2 записи changelog, ещё не в CHANGELOG.md (на HEAD тег v1)"),
        "{c}"
    );
    assert!(c.contains("`zam changes flush`"), "{c}");
    // после сжатия — тишина (строка — только на старте новой сессии)
    assert!(!p.session_start("s-2", "compact").contains(marker));
    // слияние ветки в main — строка
    git(&p.root, &["checkout", "-q", "-b", "feature"]);
    git(&p.root, &["commit", "-q", "--allow-empty", "-m", "ветка"]);
    git(&p.root, &["checkout", "-q", "main"]);
    git(
        &p.root,
        &["merge", "-q", "--no-ff", "-m", "слияние", "feature"],
    );
    let c = p.session_start("s-3", "clear");
    assert!(c.contains("(слияние в main)"), "{c}");
    // после сброса в CHANGELOG.md — тишина
    ok(&p.zam(&["changes", "flush", "--write", "--no-docs"], b""));
    let c = p.session_start("s-4", "startup");
    assert!(!c.contains(marker), "{c}");
    // выпуск обнуляет буфер: новая запись после релиза — снова одна
    ok(&p.zam(&["release", "add", "1.0"], b""));
    p.log("feat", "После выпуска", "", &[]);
    let c = p.session_start("s-5", "startup");
    assert!(
        c.contains("в буфере изменений 1 запись changelog с выпуска 1.0, ещё не в"),
        "{c}"
    );
}

/// Полный протокол `zam guide --full` (ru, en): в разделе «Запись» — буфер изменений и `zam changes flush`.
#[test]
fn guide_writing_mentions_change_buffer() {
    let (url, tok) = start("guide");
    let p = Proj::new("guide", &url, &tok);
    for (lang, title, buffer) in [
        ("ru", "## Запись\n", "**Буфер изменений**"),
        ("en", "## Writing\n", "**Change buffer**"),
    ] {
        let g = ok(&p.zam(&["guide", "--full", "--lang", lang], b""));
        let sec = g
            .split(title)
            .nth(1)
            .unwrap()
            .split("\n## ")
            .next()
            .unwrap();
        assert!(sec.contains(buffer), "{lang}: {sec}");
        assert!(sec.contains("`zam changes flush`"), "{lang}: {sec}");
        assert!(sec.contains("`--write`"), "{lang}: {sec}");
    }
}
