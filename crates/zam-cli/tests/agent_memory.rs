//! Встроенная память агентов (M8.7 §7, §9): `zam agent-memory import|status`, перенос и
//! выключение в `zam init`, строка `zam status` — против настоящего zam-server в процессе
//! тестов. Проект и «домашний» каталог (память Claude Code, Qwen Code …) — во временном
//! каталоге целей сборки; переменные агентов разработчика снимает [`common::zam_cmd`]
//! (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `QWEN_*`, `GEMINI_CLI_HOME`, `XDG_DATA_HOME`). Настоящие
//! `~/.claude`, `~/.codex`, `~/.qwen`, `~/.gemini` и файлы репозитория не читаются и не пишутся.
//!
//! Release: срок ожидания похожих `ZAM_TEST_SIMILAR_WAIT_MS` читает только отладочная сборка
//! (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12) — тест на нём в release пропускается (`ignore`,
//! решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z).
mod common;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use serde_json::{Value, json};
use zam_server::build;
use zam_server::config::ServerConfig;
use zam_store::Access;

const G: &str = "01937a00-0000-7000-8000-0000000000a7";

fn tmp(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-agentmem-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Сервер в фоновом потоке: адрес и токен `rw`; `note_max` — предел тела записи (`None` —
/// умолчание).
fn start(name: &str, note_max: Option<usize>) -> (String, String) {
    start_with(name, note_max, false)
}

/// [`start`]; `rules_write` — агенту открыта запись в Rules (`rules.agent_write`).
fn start_with(name: &str, note_max: Option<usize>, rules_write: bool) -> (String, String) {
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
            if let Some(n) = note_max {
                cfg.limits.note_max_bytes = n;
            }
            let (app, st, _) = build(cfg, Some("pw".into())).await.unwrap();
            if rules_write {
                st.system
                    .set_setting("rules.agent_write", &true)
                    .await
                    .unwrap();
            }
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

/// Имя каталога проекта Claude Code (и `sanitizeCwd` Qwen Code с `lower`): символы вне
/// `[A-Za-z0-9]` — `-`.
fn slug(p: &Path, lower: bool) -> String {
    let s: String = p
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if lower { s.to_lowercase() } else { s }
}

struct Proj {
    url: String,
    token: String,
    repo: PathBuf,
    home: PathBuf,
}

impl Proj {
    fn new(name: &str, url: &str, token: &str) -> Proj {
        let root = tmp(name);
        let repo = root.join("repo");
        let home = root.join("home");
        // корень git — сам проект (иначе корнем стал бы репозиторий ZeroAIMemory)
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Proj {
            url: url.into(),
            token: token.into(),
            repo,
            home,
        }
    }

    /// Решение проекта без `zam init` (для `zam agent-memory import`).
    fn solution(&self) {
        std::fs::create_dir_all(self.repo.join(".zeroaimemory")).unwrap();
        std::fs::write(
            self.repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Память агентов\"\n"),
        )
        .unwrap();
    }

    fn cmd(&self) -> Command {
        let mut c = common::zam_cmd();
        c.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("COMPUTERNAME", "am-box")
            .env("HOSTNAME", "am-box")
            .current_dir(&self.repo);
        c
    }

    /// `zam <args>` с адресом и токеном.
    fn zam(&self, args: &[&str]) -> Output {
        let mut c = self.cmd();
        c.args(args)
            .args(["--url", &self.url, "--token", &self.token]);
        c.output().unwrap()
    }

    fn init(&self, extra: &[&str], stdin: &str) -> Output {
        let mut c = self.cmd();
        c.args(["init", "--url", &self.url, "--token", &self.token])
            .args(extra)
            .write_stdin(stdin.to_string());
        c.output().unwrap()
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.repo.join(rel)).unwrap_or_default()
    }

    /// Каталог памяти Claude Code проекта.
    fn claude_mem(&self) -> PathBuf {
        let d = self
            .home
            .join(".claude/projects")
            .join(slug(&self.repo, false))
            .join("memory");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Каталог памяти Qwen Code проекта.
    fn qwen_mem(&self) -> PathBuf {
        let d = self
            .home
            .join(".qwen/projects")
            .join(slug(&self.repo, cfg!(windows)))
            .join("memory");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Записи insight решения проекта (`solution.toml`; `global` — Knowledge); решение ещё не
    /// зарегистрировано (404) — записей нет.
    fn insights(&self, global: bool) -> Vec<Value> {
        let mut a = vec!["insight", "list", "--all", "--json"];
        if global {
            a.push("--global");
        }
        let o = self.zam(&a);
        if o.status.code() == Some(5) {
            return Vec::new();
        }
        assert!(o.status.success(), "{}", err(&o));
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        v["items"].as_array().cloned().unwrap_or_default()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        out(o),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Память Claude Code: `feedback`, `user`, `reference` и файл без frontmatter.
fn claude_memory(p: &Proj) {
    let m = p.claude_mem();
    std::fs::write(m.join("MEMORY.md"), "- [a](feedback_tests.md)\n").unwrap();
    std::fs::write(
        m.join("feedback_tests.md"),
        "---\nname: feedback_tests\ndescription: Интеграционные тесты — на настоящей базе\nmetadata:\n  type: feedback\n---\n\nМоки скрыли сбой миграции.\n",
    )
    .unwrap();
    std::fs::write(
        m.join("user_role.md"),
        "---\nname: user_role\ndescription: Пользователь — исследователь данных\ntype: user\n---\nПишет на Rust и Python.\n",
    )
    .unwrap();
    std::fs::write(
        m.join("reference_dash.md"),
        "---\nname: reference_dash\ndescription: Дашборд задержек — grafana/api-latency\ntype: reference\n---\nСмотреть при правке запросов.\n",
    )
    .unwrap();
    std::fs::write(m.join("draft.md"), "черновик без заголовка\n").unwrap();
}

/// §7.2, §9: `--dry-run` без записи; перенос с сопоставлением типов и полей; повтор — дубли по
/// реестру; файлы агента не меняются; `status` — каталог, записи, перенесённые, ключ.
#[test]
fn import_dry_run_registry_and_status() {
    let (url, tok) = start("import", None);
    let p = Proj::new("import", &url, &tok);
    p.solution();
    claude_memory(&p);
    let before = std::fs::read_to_string(p.claude_mem().join("feedback_tests.md")).unwrap();

    let o = p.zam(&["agent-memory", "import", "--dry-run"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("будет перенесено 3, возможных дублей 0, дублей 0, пропущено 1, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("«Интеграционные тесты — на настоящей базе» → insight decision, решение"),
        "{s}"
    );
    assert!(
        s.contains("«Пользователь — исследователь данных» → insight discovery, Knowledge"),
        "{s}"
    );
    assert!(s.contains("draft.md — нет frontmatter"), "{s}");
    assert!(!p.repo.join(".zeroaimemory/agent-memory.json").exists());
    assert!(p.insights(false).is_empty());

    let o = p.zam(&["agent-memory", "import"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 3, возможных дублей 0, дублей 0, пропущено 1, ошибок 0"),
        "{s}"
    );
    let sol = p.insights(false);
    assert_eq!(sol.len(), 2, "{sol:?}");
    let fb = sol
        .iter()
        .find(|e| e["title"] == "Интеграционные тесты — на настоящей базе")
        .expect("feedback");
    assert_eq!(fb["data"]["kind"], "decision");
    assert_eq!(fb["tags"], json!(["agent-memory", "claude", "feedback"]));
    let refe = sol
        .iter()
        .find(|e| e["title"] == "Дашборд задержек — grafana/api-latency")
        .expect("reference");
    assert_eq!(refe["data"]["kind"], "discovery");
    let know = p.insights(true);
    let user = know
        .iter()
        .find(|e| e["title"] == "Пользователь — исследователь данных")
        .expect("user — в Knowledge");
    assert_eq!(user["data"]["kind"], "discovery");
    // тело и строка источника — в карточке записи
    let id = fb["id"].as_str().unwrap();
    let o = p.zam(&["insight", "show", id, "--json"]);
    let card: Value = serde_json::from_slice(&o.stdout).unwrap();
    let body = card["body"].as_str().unwrap();
    assert!(body.starts_with("Моки скрыли сбой миграции."), "{body}");
    assert!(
        body.contains("Источник: встроенная память Claude Code, ~/.claude/projects/")
            && body.ends_with("/memory/feedback_tests.md"),
        "{body}"
    );
    // реестр: хэш → id
    let reg: Value = serde_json::from_str(&p.read(".zeroaimemory/agent-memory.json")).unwrap();
    assert_eq!(reg["version"], 1);
    assert_eq!(reg["entries"].as_object().unwrap().len(), 3);
    assert!(
        reg["entries"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v["id"] == id && v["agent"] == "claude")
    );

    // повтор — без записи, дубли со ссылками
    let o = p.zam(&["agent-memory", "import"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 0, возможных дублей 0, дублей 3, пропущено 1, ошибок 0"),
        "{s}"
    );
    assert!(s.contains(&format!("уже перенесено: i:{id}")), "{s}");
    assert_eq!(p.insights(false).len(), 2);
    // файлы агента не меняются и не удаляются
    assert_eq!(
        std::fs::read_to_string(p.claude_mem().join("feedback_tests.md")).unwrap(),
        before
    );
    assert!(p.claude_mem().join("draft.md").is_file());

    // состояние без сервера
    let mut c = p.cmd();
    let o = c.args(["agent-memory", "status"]).output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("Claude Code: память ~/.claude/projects/")
            && s.contains("— записей 3, перенесено 3; включена — выключить: zam init (или autoMemoryEnabled = false в .claude/settings.local.json)"),
        "{s}"
    );
    // чужим агентам (без памяти и каталога) строк нет
    assert!(!s.contains("Codex") && !s.contains("Qwen"), "{s}");
    let mut c = p.cmd();
    let o = c
        .args(["agent-memory", "status", "--json", "--agent", "claude"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["agents"][0]["state"], "on");
    assert_eq!(v["agents"][0]["memory"]["transferred"], 3);
    let status = |json: bool| {
        let mut c = p.cmd();
        c.env_remove("ZAM_LANG")
            .args(["agent-memory", "status", "--agent", "claude"]);
        if json {
            c.arg("--json");
        }
        let result = c.output().unwrap();
        assert!(result.status.success());
        result
    };
    assert_eq!(status(true).stdout, o.stdout);
    let en = String::from_utf8(status(false).stdout).unwrap();
    assert!(
        en.contains("3 imported") && en.contains("Disable via zam init"),
        "{en}"
    );
}

/// §7.2, §9: 409 дубля insight сервера — дубль со ссылкой на кандидата, хэш в реестре.
#[test]
fn server_duplicate_is_linked() {
    let (url, tok) = start("dup", None);
    let p = Proj::new("dup", &url, &tok);
    p.solution();
    let m = p.claude_mem();
    std::fs::write(
        m.join("project_goal.md"),
        "---\nname: project_goal\ndescription: Цель — выпуск к пятнице\ntype: project\n---\nПотом заморозка.\n",
    )
    .unwrap();
    let mut c = p.cmd();
    let o = c
        .args([
            "log",
            "insight",
            "--kind",
            "decision",
            "--title",
            "Цель — выпуск к пятнице",
            "--url",
            &p.url,
            "--token",
            &p.token,
        ])
        .write_stdin("Уже записано вручную.")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let existing = out(&o).trim().split('@').next().unwrap().to_string();

    let o = p.zam(&["agent-memory", "import", "--agent", "claude"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 0, возможных дублей 0, дублей 1, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains(&format!("похожая запись уже есть: i:{existing}")),
        "{s}"
    );
    assert_eq!(p.insights(false).len(), 1);
    let reg: Value = serde_json::from_str(&p.read(".zeroaimemory/agent-memory.json")).unwrap();
    assert!(
        reg["entries"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v["id"] == existing.as_str())
    );
}

/// §7.2: `zam init` — сначала перенос, затем выключение по проекту; чужие ключи и комментарии
/// настроек на месте; чужим агентам файлы не создаются; повтор — без дублей и без изменений
/// файлов; `zam status` — строка о памяти. Codex — с пометкой о доверенном проекте.
#[test]
fn init_imports_then_disables() {
    let (url, tok) = start("init", None);
    let p = Proj::new("init", &url, &tok);
    claude_memory(&p);
    // Qwen Code: каталог в проекте с настройками и память
    std::fs::create_dir_all(p.repo.join(".qwen")).unwrap();
    std::fs::write(
        p.repo.join(".qwen/settings.json"),
        "{\n  \"theme\": \"dark\",\n  \"memory\": {\n    \"enableManagedAutoMemory\": true\n  }\n}\n",
    )
    .unwrap();
    let q = p.qwen_mem();
    std::fs::create_dir_all(q.join("pinned")).unwrap();
    std::fs::write(
        q.join("pinned/arch.md"),
        "---\nname: arch\ndescription: Архитектура — три слоя\ntype: reference\n---\nAPI, сервис, хранилище.\n",
    )
    .unwrap();
    // Codex: проектный config.toml с комментариями
    std::fs::create_dir_all(p.repo.join(".codex")).unwrap();
    std::fs::write(
        p.repo.join(".codex/config.toml"),
        "# мой конфиг\nmodel = \"gpt\" # модель\n",
    )
    .unwrap();

    let o = p.init(&["--yes", "--agent", "both"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(s.contains("Встроенная память агентов:"), "{s}");
    assert!(
        s.contains("Встроенная память Claude Code (~/.claude/projects/")
            && s.contains("перенесено 3, возможных дублей 0, дублей 0, пропущено 1, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("Встроенная память Qwen Code (~/.qwen/projects/")
            && s.contains("перенесено 1, возможных дублей 0, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains(
            "Claude Code: встроенная память выключена — autoMemoryEnabled = false в \
             .claude/settings.local.json."
        ),
        "{s}"
    );
    assert!(
        s.contains("Codex: встроенная память выключена — [features] memories = false")
            && s.contains("доверенном проекте"),
        "{s}"
    );
    assert!(s.contains("создан   .claude/settings.local.json"), "{s}");
    assert_eq!(
        p.read(".claude/settings.local.json"),
        "{\n  \"autoMemoryEnabled\": false\n}\n"
    );
    assert_eq!(
        p.read(".qwen/settings.json"),
        "{\n  \"theme\": \"dark\",\n  \"memory\": {\n    \"enableManagedAutoMemory\": false,\n    \"enableManagedAutoDream\": false\n  }\n}\n"
    );
    let codex = p.read(".codex/config.toml");
    assert!(
        codex.starts_with("# мой конфиг\nmodel = \"gpt\" # модель\n")
            && codex.contains("[features]\nmemories = false\n")
            && codex.contains("[memories]\ngenerate_memories = false\nuse_memories = false\n"),
        "{codex}"
    );
    // чужим агентам файлы не создаются
    for f in [".gemini", "opencode.json", ".kimi-code", ".cursor"] {
        assert!(!p.repo.join(f).exists(), "{f}");
    }
    assert!(
        p.read(".zeroaimemory/.gitignore")
            .contains("agent-memory.json"),
        "реестр — личный, вне git"
    );
    let entries = p.insights(false).len() + p.insights(true).len();
    assert_eq!(entries, 4);

    // повтор: дубли по реестру, файлы актуальны, память уже выключена
    let o = p.init(&["--yes", "--agent", "both"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(s.contains("Файлы проекта актуальны."), "{s}");
    assert!(
        s.contains("перенесено 0, возможных дублей 0, дублей 3, пропущено 1, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("Claude Code: встроенная память выключена (.claude/settings.local.json)."),
        "{s}"
    );
    assert_eq!(p.insights(false).len() + p.insights(true).len(), entries);

    // zam status — строка о встроенной памяти
    let o = p.zam(&["status"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("Встроенная память Claude Code: выключена (.claude/settings.local.json)"),
        "{s}"
    );
    assert!(
        s.contains("Встроенная память Qwen Code: выключена (.qwen/settings.json)"),
        "{s}"
    );
    assert!(
        s.contains("Встроенная память Codex: выключена (.codex/config.toml); Codex читает"),
        "{s}"
    );
}

/// §7.2, §9: ошибка переноса (тело больше предела сервера) — память агента остаётся включённой,
/// вывод говорит, что повторить; после исправления повтор выключает.
#[test]
fn init_error_keeps_memory_on() {
    let (url, tok) = start("err", Some(2048));
    let p = Proj::new("err", &url, &tok);
    let m = p.claude_mem();
    std::fs::write(
        m.join("project_big.md"),
        format!(
            "---\nname: big\ndescription: Большая запись\ntype: project\n---\n{}\n",
            "длинный текст ".repeat(400)
        ),
    )
    .unwrap();
    let o = p.init(&["--yes"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 0, возможных дублей 0, дублей 0, пропущено 0, ошибок 1"),
        "{s}"
    );
    assert!(s.contains("ошибка: ~/.claude/projects/"), "{s}");
    assert!(s.contains("HTTP 413"), "{s}");
    assert!(
        s.contains(
            "Claude Code: встроенная память не выключена — при переносе ошибок 1; исправьте \
             причину и повторите zam init"
        ),
        "{s}"
    );
    assert!(!p.repo.join(".claude/settings.local.json").exists());

    // отдельная команда — код выхода ошибки
    let o = p.zam(&["agent-memory", "import"]);
    assert!(!o.status.success(), "{}", err(&o));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("перенос не завершён: ошибок 1"),
        "{}",
        err(&o)
    );

    // запись стала короче — повтор переносит и выключает
    std::fs::write(
        m.join("project_big.md"),
        "---\nname: big\ndescription: Большая запись\ntype: project\n---\nкоротко\n",
    )
    .unwrap();
    let o = p.init(&["--yes"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 1, возможных дублей 0, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert_eq!(
        p.read(".claude/settings.local.json"),
        "{\n  \"autoMemoryEnabled\": false\n}\n"
    );
}

/// `--keep-agent-memory` — ни переноса, ни выключения; без `--yes` и с отказом — перенос есть,
/// выключения нет (файл агента не записан), совет повторить с `--yes`.
#[test]
fn init_keep_and_declined() {
    let (url, tok) = start("keep", None);
    let p = Proj::new("keep", &url, &tok);
    claude_memory(&p);
    let o = p.init(&["--yes", "--keep-agent-memory"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(!s.contains("Встроенная память"), "{s}");
    assert!(!p.repo.join(".claude/settings.local.json").exists());
    assert!(!p.repo.join(".zeroaimemory/agent-memory.json").exists());
    assert!(p.insights(false).is_empty());

    // отказ на вопрос о файлах агента: список включает выключение памяти
    let o = p.init(&[], "n\n");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains(
            ".claude/settings.local.json (выключение встроенной памяти Claude Code — после \
             переноса её записей)"
        ),
        "{s}"
    );
    assert!(
        s.contains("Claude Code: встроенная память не выключена (autoMemoryEnabled = false в .claude/settings.local.json) — повторите zam init с --yes."),
        "{s}"
    );
    assert!(s.contains("перенесено 3"), "{s}");
    assert!(!p.repo.join(".claude/settings.local.json").exists());
}

/// Gemini CLI — выключение Auto Memory и примечание про приватный MEMORY.md; Copilot — только
/// совет; OpenCode с JSONC — файл не трогается, вывод называет ключ.
#[test]
fn init_advice_and_unparsable_settings() {
    let (url, tok) = start("advice", None);
    let p = Proj::new("advice", &url, &tok);
    std::fs::create_dir_all(p.repo.join(".gemini")).unwrap();
    std::fs::create_dir_all(p.repo.join(".github")).unwrap();
    std::fs::write(
        p.repo.join(".github/copilot-instructions.md"),
        "# правила\n",
    )
    .unwrap();
    let jsonc = "{\n  // мой комментарий\n  \"model\": \"x\"\n}\n";
    std::fs::write(p.repo.join("opencode.jsonc"), jsonc).unwrap();
    let o = p.init(&["--yes"], "");
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(
        s.contains("Gemini CLI: встроенная память выключена — experimental.autoMemory = false в .gemini/settings.json (запись модели в приватный MEMORY.md"),
        "{s}"
    );
    assert_eq!(
        p.read(".gemini/settings.json"),
        "{\n  \"experimental\": {\n    \"autoMemory\": false\n  }\n}\n"
    );
    assert!(
        s.contains("GitHub Copilot: по проекту не выключается — Copilot Memory хранится в облаке GitHub — выключите в Repository Settings → Copilot → Memory"),
        "{s}"
    );
    assert!(
        e.contains("OpenCode: встроенная память не выключена — opencode.jsonc: некорректный JSON")
            && e.contains("впишите сами experimental.home_memory = false в opencode.jsonc"),
        "{e}"
    );
    assert_eq!(p.read("opencode.jsonc"), jsonc);
    assert!(!p.repo.join("opencode.json").exists());
}

/// Память Claude Code для проверки похожих: правило Rules, решение в Knowledge и новая запись.
fn similar_memory(p: &Proj) {
    let m = p.claude_mem();
    std::fs::write(
        m.join("feedback_git.md"),
        "---\nname: feedback_git\ndescription: Коммить только явные пути\ntype: feedback\n---\nНикогда git commit -a: в дереве работает другой исполнитель.\n",
    )
    .unwrap();
    std::fs::write(
        m.join("feedback_autonomy.md"),
        "---\nname: feedback_autonomy\ndescription: Работать без остановок\ntype: feedback\n---\nВопросы — списком в конце.\n",
    )
    .unwrap();
    std::fs::write(
        m.join("project_goal.md"),
        "---\nname: project_goal\ndescription: Новая цель — выпуск к пятнице\ntype: project\n---\nПотом заморозка.\n",
    )
    .unwrap();
}

/// M8.7, задача 6: проверка похожих на сервере — и в `--dry-run`. Сервер тестов без модели:
/// похожие — по заголовкам (правило Rules с тем же первым заголовком, решение в Knowledge),
/// строка о проверке по заголовкам. Возможный дубль не пишется и не вносится в реестр, повтор
/// показывает его снова; `--include-similar` пишет с пометкой; `--json` — кандидаты.
#[test]
fn import_possible_duplicates_shown_not_written() {
    let (url, tok) = start_with("similar", None, true);
    let p = Proj::new("similar", &url, &tok);
    p.solution();
    let mut c = p.cmd();
    let o = c
        .args(["write", "rules:git", "--url", &p.url, "--token", &p.token])
        .write_stdin("# Коммить только явные пути\n\nБез git commit -a и add -A.\n")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let mut c = p.cmd();
    let o = c
        .args([
            "log",
            "insight",
            "--kind",
            "decision",
            "--scope",
            "global",
            "--title",
            "Работать без остановок",
            "--url",
            &p.url,
            "--token",
            &p.token,
        ])
        .write_stdin("Вопросы копить и отдавать списком в конце.")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let decision = out(&o).trim().split('@').next().unwrap().to_string();
    similar_memory(&p);

    // план: решения ещё нет на сервере — похожие ищутся в Knowledge и Rules
    let o = p.zam(&["agent-memory", "import", "--dry-run"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("будет перенесено 1, возможных дублей 2, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("  + «Новая цель — выпуск к пятнице» → insight decision, решение"),
        "{s}"
    );
    assert!(
        s.contains("  возможный дубль: «Коммить только явные пути» ← ~/.claude/projects/"),
        "{s}"
    );
    assert!(
        s.contains("правило Rules/git «Коммить только явные пути» — тот же заголовок (n:"),
        "{s}"
    );
    assert!(
        s.contains(&format!(
            "решение в Knowledge «Работать без остановок» — тот же заголовок (i:{decision})"
        )),
        "{s}"
    );
    assert!(
        s.contains("Возможные дубли не перенесены — сравните их с найденным; перенести всё равно: zam agent-memory import --include-similar"),
        "{s}"
    );
    assert!(
        s.contains("Похожие проверены без модели эмбеддингов — по заголовкам и словам"),
        "{s}"
    );
    assert!(!p.repo.join(".zeroaimemory/agent-memory.json").exists());
    assert!(p.insights(false).is_empty());

    // --json: кандидаты как их прислал сервер
    let o = p.zam(&["agent-memory", "import", "--dry-run", "--json"]);
    assert!(o.status.success(), "{}", err(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["similar_check"], "degraded", "{v}");
    let sim = v["agents"][0]["similar"].as_array().unwrap();
    assert_eq!(sim.len(), 2, "{v}");
    let git = sim
        .iter()
        .find(|x| x["title"] == "Коммить только явные пути")
        .unwrap();
    assert_eq!(git["candidates"][0]["kind"], "rule", "{v}");
    assert_eq!(git["candidates"][0]["path"], "git", "{v}");
    assert!(
        git["candidates"][0]["ref"]
            .as_str()
            .unwrap()
            .starts_with("n:")
    );
    assert_eq!(v["agents"][0]["planned"].as_array().unwrap().len(), 1);

    // перенос: возможные дубли не пишутся и не вносятся в реестр
    let o = p.zam(&["agent-memory", "import"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 1, возможных дублей 2, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert_eq!(p.insights(false).len(), 1);
    let reg: Value = serde_json::from_str(&p.read(".zeroaimemory/agent-memory.json")).unwrap();
    assert_eq!(reg["entries"].as_object().unwrap().len(), 1);
    // повтор: перенесённое — дубль по реестру, возможные дубли — снова человеку
    let o = p.zam(&["agent-memory", "import"]);
    let s = out(&o);
    assert!(
        s.contains("перенесено 0, возможных дублей 2, дублей 1, пропущено 0, ошибок 0"),
        "{s}"
    );

    // --include-similar: пишет всё равно, кандидаты — под записью
    let o = p.zam(&["agent-memory", "import", "--include-similar"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 2, возможных дублей 0, дублей 1, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("похожее (1), переносится по --include-similar:"),
        "{s}"
    );
    assert_eq!(p.insights(false).len(), 3);
    let reg: Value = serde_json::from_str(&p.read(".zeroaimemory/agent-memory.json")).unwrap();
    assert_eq!(reg["entries"].as_object().unwrap().len(), 3);

    // порог вне пределов — ошибка ввода до сервера
    let o = p.zam(&["agent-memory", "import", "--dry-run", "--min-score", "0.2"]);
    assert!(!o.status.success(), "{}", err(&o));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("--min-score: от 0.5 до 1"),
        "{}",
        err(&o)
    );
}

/// M8.7, задача 6: сервер старше 0.0.28 (нет `entries_similar`, 404 на проверку похожих) —
/// прежнее поведение и одна строка «обновите»; проверка не повторяется на каждой записи.
#[test]
fn import_old_server_without_similar_check() {
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, _: &Value| {
            let z = std::time::Duration::ZERO;
            match (m, path) {
                ("GET", "/api/v1/health") => (
                    200,
                    r#"{"status":"ok","version":"0.0.27-m8.6","features":["m6"]}"#.to_string(),
                    z,
                ),
                (_, p) if p.ends_with("/entries/similar") => (
                    404,
                    r#"{"type":"about:blank","title":"Not Found","status":404}"#.to_string(),
                    z,
                ),
                ("POST", p) if p.ends_with("/entries") => (
                    201,
                    r#"{"id":"01M8OLDSERVER0000000000000","kind":"insight"}"#.to_string(),
                    z,
                ),
                _ => (201, "{}".to_string(), z),
            }
        },
    ));
    let p = Proj::new("oldsrv", &url, "zam_test");
    p.solution();
    similar_memory(&p);
    let o = p.zam(&["agent-memory", "import", "--dry-run"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("будет перенесено 3, возможных дублей 0, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(
        s.contains("Сервер без проверки похожих — обновите zam-server до 0.0.28"),
        "{s}"
    );
    let asked = |seen: &common::Seen| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _)| p.ends_with("/entries/similar"))
            .count()
    };
    assert_eq!(asked(&seen), 1);
    // перенос — как раньше: запись без проверки похожих
    let o = p.zam(&["agent-memory", "import"]);
    assert!(o.status.success(), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 3, возможных дублей 0, дублей 0, пропущено 0, ошибок 0"),
        "{s}"
    );
    assert!(s.contains("обновите zam-server до 0.0.28"), "{s}");
    assert_eq!(asked(&seen), 2);
}

/// Проверка M8.10, цикл 1 (хотфикс 0b9390a9 без теста): 3 срока проверки похожих подряд прерывают
/// перенос; ошибка не-срока (422) счёт сбрасывает; после прерывания запросов нет, запись вне
/// реестра — в «не перенесено ещё N», а перенесённая прежде (реестр) — дубль, не в N; код выхода —
/// первой ошибки (срок — 2). Срок проверки — подмена `ZAM_TEST_SIMILAR_WAIT_MS` (1 с: 300 мс мало
/// под нагрузкой параллельного прогона — проверка 2, F4), ответ заглушки — через 5 с. Тест идёт
/// около 5 с: четыре срока по 1 с и два запуска `zam`.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn import_stops_after_similar_timeouts() {
    let p = Proj::new("stop", "http://127.0.0.1:9", "zam_test");
    p.solution();
    let mem = p.claude_mem();
    let file = |n: u32| {
        std::fs::write(
            mem.join(format!("m{n}.md")),
            format!(
                "---\nname: m{n}\ndescription: Запись номер {n}\ntype: feedback\n---\nТекст {n}.\n"
            ),
        )
        .unwrap();
    };
    let import = |url: &str| {
        p.cmd()
            .args([
                "agent-memory",
                "import",
                "--url",
                url,
                "--token",
                "zam_test",
            ])
            .env("ZAM_TEST_SIMILAR_WAIT_MS", "1000")
            .output()
            .unwrap()
    };
    // m7 перенесена прежде — в реестре
    file(7);
    let (fast, _) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, _: &Value| {
            let z = std::time::Duration::ZERO;
            match (m, path) {
                (_, p) if p.ends_with("/entries/similar") => {
                    (200, r#"{"candidates":[]}"#.to_string(), z)
                }
                ("POST", p) if p.ends_with("/entries") => (
                    201,
                    r#"{"id":"01M9TIMEOUTS00000000000007","kind":"insight"}"#.to_string(),
                    z,
                ),
                _ => (200, "{}".to_string(), z),
            }
        },
    ));
    let o = import(&fast);
    assert!(o.status.success(), "{}", err(&o));
    assert!(
        out(&o).contains("перенесено 1, возможных дублей 0, дублей 0, пропущено 0, ошибок 0."),
        "{}",
        err(&o)
    );
    let reg = p.read(".zeroaimemory/agent-memory.json");
    assert!(reg.contains("01M9TIMEOUTS00000000000007"), "{reg}");
    for n in 1..=6 {
        file(n);
    }
    // проверка похожих: m1 — срок, m2 — 422, m3–m5 — сроки (третий подряд — прерывание)
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, n: usize, _: &Value| {
            let z = std::time::Duration::ZERO;
            match (m, path) {
                (_, p) if p.ends_with("/entries/similar") && n == 1 => (
                    422,
                    r#"{"type":"about:blank","title":"Unprocessable","status":422,"detail":"нет"}"#
                        .to_string(),
                    z,
                ),
                (_, p) if p.ends_with("/entries/similar") => (
                    200,
                    r#"{"candidates":[]}"#.to_string(),
                    std::time::Duration::from_secs(5),
                ),
                ("POST", p) if p.ends_with("/entries") => (
                    201,
                    r#"{"id":"01M9TIMEOUTS00000000000001","kind":"insight"}"#.to_string(),
                    z,
                ),
                _ => (200, "{}".to_string(), z),
            }
        },
    ));
    let o = import(&url);
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
    let s = out(&o);
    assert!(
        s.contains("перенесено 0, возможных дублей 0, дублей 1, пропущено 0, ошибок 6."),
        "{s}"
    );
    assert!(
        s.contains("— уже перенесено: i:01M9TIMEOUTS00000000000007\n"),
        "{s}"
    );
    assert_eq!(
        s.matches("m2.md — HTTP 422: нет (HTTP 422)\n").count(),
        1,
        "{s}"
    );
    assert!(
        s.contains(
            "  ошибка: - — проверка похожих не ответила 3 раза подряд (срок 1000 мс) — перенос \
             прерван, не перенесено ещё 1; повторите позже: zam agent-memory import\n"
        ),
        "{s}"
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("перенос не завершён: ошибок 6"),
        "{}",
        err(&o)
    );
    let calls = seen.lock().unwrap();
    let similar = calls
        .iter()
        .filter(|(_, p, _)| p.ends_with("/entries/similar"))
        .count();
    assert_eq!(similar, 5, "m6 и m7 не спрашиваются");
    assert!(
        !calls
            .iter()
            .any(|(m, p, _)| m == "POST" && p.ends_with("/entries")),
        "записей нет"
    );
    drop(calls);
    assert_eq!(p.read(".zeroaimemory/agent-memory.json"), reg);
}
