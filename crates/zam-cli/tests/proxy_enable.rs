//! `zam proxy enable|disable` и `zam init --proxy` (M9.1 §4.1, §4.2, задача 9): адрес посредника
//! в настройках Claude Code, Codex и Kimi Code, прежние значения в `agents.json` и возврат
//! побайтно.
//!
//! Безопасность: у каждого теста свой домашний каталог (`HOME`, `USERPROFILE`; каталоги агентов
//! `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `KIMI_CODE_HOME` и `ZAM_CODEX_BIN` снимает
//! `common::zam_cmd`), `codex` — заглушка через `ZAM_CODEX_BIN`: настоящие настройки агентов и
//! настоящий `codex` не трогаются.
mod common;

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use assert_cmd::Command;
use serde_json::{Value, json};

const CLAUDE: &str = include_str!("fixtures/proxy/agents/claude_settings.json");
const CODEX: &str = include_str!("fixtures/proxy/agents/codex_config.toml");
const KIMI: &str = include_str!("fixtures/proxy/agents/kimi_config.toml");
const BOM: &str = "\u{feff}";
const CLAUDE_FILE: &str = ".claude/settings.json";
const CODEX_FILE: &str = ".codex/config.toml";
const KIMI_FILE: &str = ".kimi-code/config.toml";
const AGENTS_FILE: &str = ".zeroaimemory/proxy/agents.json";

/// Текст фикстуры с LF (рабочая копия могла получить CRLF).
fn lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Текст фикстуры с BOM и CRLF (П9).
fn bom_crlf(s: &str) -> String {
    format!("{BOM}{}", lf(s).replace('\n', "\r\n"))
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn ok(o: &Output) {
    assert!(o.status.success(), "stdout: {}\nstderr: {}", out(o), err(o));
}

/// Каталог теста `<CARGO_TARGET_TMPDIR>/proxy-enable-<имя>`: `home` — домашний, `repo` — проект.
struct Home {
    base: PathBuf,
}

impl Home {
    fn new(name: &str) -> Home {
        let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("proxy-enable-{name}"));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("home")).unwrap();
        Home { base }
    }

    fn home(&self) -> PathBuf {
        self.base.join("home")
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.home().join(rel)
    }

    fn put(&self, rel: &str, text: impl AsRef<[u8]>) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn bytes(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.path(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn text(&self, rel: &str) -> String {
        String::from_utf8(self.bytes(rel)).unwrap()
    }

    /// `zam` с домашним каталогом теста.
    fn cmd(&self) -> Command {
        let mut c = common::zam_cmd();
        c.env("HOME", self.home())
            .env("USERPROFILE", self.home())
            .env("COMPUTERNAME", "proxy-box")
            .env("HOSTNAME", "proxy-box")
            .current_dir(self.home());
        c
    }

    fn zam(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    /// `zam` с заглушкой `codex` `stub`.
    fn zam_codex(&self, stub: &Path, args: &[&str]) -> Output {
        self.cmd()
            .env("ZAM_CODEX_BIN", stub)
            .args(args)
            .output()
            .unwrap()
    }

    /// Ключ установки посредника.
    fn key(&self) -> String {
        std::fs::read_to_string(self.path(".zeroaimemory/proxy/key"))
            .unwrap()
            .trim()
            .to_string()
    }

    /// `agents.json` (нет файла — `null`).
    fn agents(&self) -> Value {
        std::fs::read_to_string(self.path(AGENTS_FILE))
            .map(|t| serde_json::from_str(&t).unwrap())
            .unwrap_or(Value::Null)
    }

    /// Заглушка `codex`: `login status` пишет в stderr строку входа ChatGPT (`chatgpt`) или «Not
    /// logged in» с кодом 1.
    fn codex_stub(&self, chatgpt: bool) -> PathBuf {
        let dir = self.base.join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        let (line, code) = if chatgpt {
            ("Logged in using ChatGPT", 0)
        } else {
            ("Not logged in", 1)
        };
        #[cfg(windows)]
        {
            let p = dir.join("codex.cmd");
            std::fs::write(
                &p,
                format!("@echo off\r\necho {line} 1>&2\r\nexit /b {code}\r\n"),
            )
            .unwrap();
            p
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join("codex");
            std::fs::write(&p, format!("#!/bin/sh\necho '{line}' >&2\nexit {code}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        }
    }
}

/// Позиция `needle` в `text` (нет — паника с текстом).
fn at(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("нет {needle}: {text}"))
}

/// §4.1: Claude Code — `ANTHROPIC_BASE_URL` посредника, `CLAUDE_CODE_GATEWAY_HINT_HEADERS = "1"`,
/// `NO_PROXY` и `no_proxy` — прежний список и петля (решение контроллера M9.1); прочие ключи, их
/// порядок и отступ — как в файле, новые — в конце `env`; копия до включения и прежние значения в
/// `agents.json`. Без установленных агентов — код 1.
#[test]
fn proxy_enable_claude_writes_env() {
    let h = Home::new("claude");
    let o = h.zam(&["proxy", "enable"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("не найден ни один агент"), "{}", err(&o));
    let o = h.zam(&["proxy", "enable", "codex"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("Codex не найден"), "{}", err(&o));

    h.put(CLAUDE_FILE, lf(CLAUDE));
    let o = h.zam(&["proxy", "enable", "claude"]);
    ok(&o);
    assert!(out(&o).contains("Claude Code:"), "{}", out(&o));
    let key = h.key();
    assert_eq!(key.len(), 32, "{key}");
    let text = h.text(CLAUDE_FILE);
    let j: Value = serde_json::from_str(&text).unwrap();
    let env = &j["env"];
    assert_eq!(
        env["ANTHROPIC_BASE_URL"],
        format!("http://127.0.0.1:7811/k/{key}/claude")
    );
    assert_eq!(env["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "1");
    assert_eq!(env["NO_PROXY"], "corp.example,127.0.0.1,localhost");
    assert_eq!(env["no_proxy"], "corp.example,127.0.0.1,localhost");
    assert_eq!(env["DISABLE_TELEMETRY"], "1");
    let order = [
        "\"$schema\"",
        "\"env\"",
        "\"DISABLE_TELEMETRY\"",
        "\"NO_PROXY\"",
        "\"ANTHROPIC_BASE_URL\"",
        "\"CLAUDE_CODE_GATEWAY_HINT_HEADERS\"",
        "\"no_proxy\"",
        "\"permissions\"",
        "\"model\"",
        "\"statusLine\"",
    ];
    for w in order.windows(2) {
        assert!(
            at(&text, w[0]) < at(&text, w[1]),
            "{} < {}: {text}",
            w[0],
            w[1]
        );
    }
    assert!(
        text.contains("\n  \"env\": {\n    \"DISABLE_TELEMETRY\": \"1\","),
        "отступ файла: {text}"
    );
    assert_eq!(
        h.bytes(&format!("{CLAUDE_FILE}.zam-proxy.bak")),
        lf(CLAUDE).into_bytes()
    );
    let a = h.agents();
    assert_eq!(a["port"], 7811, "{a}");
    let c = &a["agents"]["claude-code"];
    assert_eq!(c["enabled"], true, "{a}");
    assert_eq!(c["saved"]["env.NO_PROXY"], "corp.example", "{a}");
    assert_eq!(c["saved"]["env.no_proxy"], Value::Null, "{a}");
    assert_eq!(c["saved"]["env.ANTHROPIC_BASE_URL"], Value::Null, "{a}");
    assert_eq!(c["upstream"], Value::Null, "{a}");
}

/// §4.1: Codex — окончание адреса по виду входа из `codex login status` (заглушка
/// `ZAM_CODEX_BIN`): ChatGPT — `/backend-api/codex`, иначе `/v1`; вывод `codex` не печатается;
/// файл — тот же, с одной новой строкой после верхних ключей. Свой `openai_base_url` пользователя
/// — вышестоящий адрес и окончание без запуска `codex`.
#[test]
fn proxy_enable_codex_chatgpt_suffix() {
    for (name, chatgpt, tail) in [
        ("codex-chatgpt", true, "/codex/backend-api/codex"),
        ("codex-apikey", false, "/codex/v1"),
    ] {
        let h = Home::new(name);
        h.put(CODEX_FILE, lf(CODEX));
        let stub = h.codex_stub(chatgpt);
        let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
        ok(&o);
        for s in [out(&o), err(&o)] {
            assert!(
                !s.contains("Logged in") && !s.contains("Not logged"),
                "вывод codex не печатается: {s}"
            );
        }
        let url = format!("http://127.0.0.1:7811/k/{}{tail}", h.key());
        let want = lf(CODEX).replacen(
            "\n\n[projects",
            &format!("\nopenai_base_url = \"{url}\"\n\n[projects"),
            1,
        );
        assert_eq!(h.text(CODEX_FILE), want, "{name}");
        let a = h.agents();
        assert_eq!(a["agents"]["codex"]["upstream"], Value::Null, "{a}");
        assert_eq!(
            a["agents"]["codex"]["saved"]["openai_base_url"],
            Value::Null
        );
    }
    // свой адрес пользователя: `codex` не запускается (путь заглушки не существует)
    let h = Home::new("codex-own");
    let own = "https://gw.example/backend-api/codex";
    h.put(
        CODEX_FILE,
        format!("openai_base_url = \"{own}\"\n{}", lf(CODEX)),
    );
    let o = h.zam_codex(&h.base.join("no-codex"), &["proxy", "enable", "codex"]);
    ok(&o);
    let doc: toml::Table = toml::from_str(&h.text(CODEX_FILE)).unwrap();
    assert_eq!(
        doc["openai_base_url"].as_str().unwrap(),
        format!(
            "http://127.0.0.1:7811/k/{}/codex/backend-api/codex",
            h.key()
        )
    );
    assert_eq!(h.agents()["agents"]["codex"]["upstream"], own);
}

/// §4.1: прокси в `CODEX_HOME/.env` без петли в `NO_PROXY` — код 1 с путём и строкой для `.env`,
/// без значений прокси; `config.toml` не изменён, копии и записи агента нет. С петлёй — включение.
#[test]
fn proxy_enable_codex_env_proxy_blocks() {
    let h = Home::new("codex-env");
    h.put(CODEX_FILE, lf(CODEX));
    let secret = ["s3", "cr3t", "-pw"].concat();
    let line = format!("HTTPS_PROXY=http://user:{secret}@proxy.example:3128\n");
    h.put(".codex/.env", &line);
    let stub = h.codex_stub(true);
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let e = err(&o);
    assert!(e.contains("NO_PROXY=127.0.0.1,localhost"), "{e}");
    assert!(e.contains("zam этот файл не правит: в нём секреты"), "{e}");
    assert!(
        e.contains(&h.path(".codex").join(".env").display().to_string()),
        "{e}"
    );
    for s in [e.as_str(), &out(&o)] {
        assert!(!s.contains(&secret) && !s.contains("proxy.example"), "{s}");
    }
    assert_eq!(h.text(CODEX_FILE), lf(CODEX));
    assert!(!h.path(&format!("{CODEX_FILE}.zam-proxy.bak")).exists());
    assert_eq!(h.agents()["agents"]["codex"], Value::Null);
    // петля в `NO_PROXY` файла — включается
    h.put(
        ".codex/.env",
        format!("{line}NO_PROXY=127.0.0.1,localhost\n"),
    );
    ok(&h.zam_codex(&stub, &["proxy", "enable", "codex"]));
    assert!(h.text(CODEX_FILE).contains("openai_base_url"));
    assert!(
        !std::fs::read_to_string(h.path(AGENTS_FILE))
            .unwrap()
            .contains(&secret)
    );
}

/// §4.1: Kimi Code — `[providers."zam-kimi"]` — копия провайдера подписки с `oauth` и адресом
/// посредника; алиасы `zam/…` с `provider = "zam-kimi"` и « (zam)»; `default_model` переключён;
/// `[[hooks]]`, провайдер и алиасы подписки целы; в `agents.json` — хост, без содержимого таблиц.
#[test]
fn proxy_enable_kimi_provider_aliases() {
    let h = Home::new("kimi");
    h.put(KIMI_FILE, lf(KIMI));
    ok(&h.zam(&["proxy", "enable", "kimi"]));
    let key = h.key();
    let text = h.text(KIMI_FILE);
    let doc: toml::Table = toml::from_str(&text).unwrap();
    let before: toml::Table = toml::from_str(&lf(KIMI)).unwrap();
    let managed = &before["providers"]["managed:kimi-code"];
    assert_eq!(doc["providers"]["managed:kimi-code"], *managed);
    let zp = &doc["providers"]["zam-kimi"];
    assert_eq!(
        zp["base_url"].as_str().unwrap(),
        format!("http://127.0.0.1:7811/k/{key}/kimi/api.kimi.example/coding/v1")
    );
    assert_eq!(zp["oauth"], managed["oauth"]);
    assert_eq!(zp["type"], managed["type"]);
    assert_eq!(zp["api_key"], managed["api_key"]);
    let models = before["models"].as_table().unwrap();
    assert_eq!(models.len(), 6);
    for (name, m) in models {
        assert_eq!(doc["models"][name.as_str()], *m, "{name}");
        let short = name.strip_prefix("kimi-code/").unwrap();
        let z = doc["models"][format!("zam/{short}").as_str()]
            .as_table()
            .unwrap();
        assert_eq!(z["provider"].as_str(), Some("zam-kimi"), "{name}");
        assert_eq!(
            z["display_name"].as_str().unwrap(),
            format!("{} (zam)", m["display_name"].as_str().unwrap())
        );
        for (k, v) in m.as_table().unwrap() {
            if k != "provider" && k != "display_name" {
                assert_eq!(&z[k], v, "{name}.{k}");
            }
        }
    }
    assert_eq!(doc["default_model"].as_str(), Some("zam/kimi-for-coding"));
    for k in ["hooks", "thinking", "services"] {
        assert_eq!(doc[k], before[k], "{k}");
    }
    assert!(
        at(&text, "[providers.zam-kimi]") < at(&text, "[models."),
        "провайдер посредника — за провайдером подписки: {text}"
    );
    let a = h.agents();
    let k = &a["agents"]["kimi-code"];
    assert_eq!(
        k["kimi_hosts"],
        json!({"api.kimi.example": "https://api.kimi.example"})
    );
    assert_eq!(k["saved"]["default_model"], "kimi-code/kimi-for-coding");
    let raw = std::fs::read_to_string(h.path(AGENTS_FILE)).unwrap();
    assert!(!raw.contains("oauth/kimi-code"), "содержимое таблиц: {raw}");
}

/// §4.1, П9: все три агента — включить, выключить: файлы побайтно как до включения (LF, а также
/// BOM и CRLF — их сохраняет и включение), копии убраны; записи агентов выключены, хосты Kimi —
/// для идущих сессий.
#[test]
fn proxy_disable_roundtrip_bytes() {
    let variants: [(&str, fn(&str) -> String); 2] =
        [("roundtrip-lf", lf), ("roundtrip-bom-crlf", bom_crlf)];
    for (name, conv) in variants {
        let h = Home::new(name);
        let files = [
            (CLAUDE_FILE, conv(CLAUDE)),
            (CODEX_FILE, conv(CODEX)),
            (KIMI_FILE, conv(KIMI)),
        ];
        for (rel, t) in &files {
            h.put(rel, t);
        }
        let stub = h.codex_stub(true);
        ok(&h.zam_codex(&stub, &["proxy", "enable", "all"]));
        for (rel, t) in &files {
            let now = h.text(rel);
            assert_ne!(&now, t, "{name} {rel}: изменён");
            if t.starts_with(BOM) {
                assert!(now.starts_with(BOM), "{name} {rel}: BOM");
                assert!(
                    !now.replace("\r\n", "").contains('\n'),
                    "{name} {rel}: только CRLF"
                );
            }
        }
        ok(&h.zam(&["proxy", "disable"]));
        for (rel, t) in &files {
            assert_eq!(h.bytes(rel), t.as_bytes(), "{name} {rel}: побайтно");
            assert!(
                !h.path(&format!("{rel}.zam-proxy.bak")).exists(),
                "{name} {rel}: копия убрана"
            );
        }
        let a = h.agents();
        for n in ["claude-code", "codex", "kimi-code"] {
            assert_eq!(a["agents"][n]["enabled"], false, "{name} {n}: {a}");
        }
        assert_eq!(
            a["agents"]["kimi-code"]["kimi_hosts"]["api.kimi.example"],
            "https://api.kimi.example"
        );
    }
}

/// Review Focus 2: после включения пользователь сменил `ANTHROPIC_BASE_URL` — `disable` его не
/// трогает и предупреждает; прочие наши ключи возвращены (`CLAUDE_CODE_GATEWAY_HINT_HEADERS` и
/// `no_proxy` — убраны, `NO_PROXY` — прежний).
#[test]
fn proxy_disable_keeps_user_edit() {
    let h = Home::new("user-edit");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    ok(&h.zam(&["proxy", "enable", "claude"]));
    let ours = format!("http://127.0.0.1:7811/k/{}/claude", h.key());
    let edited = h
        .text(CLAUDE_FILE)
        .replace(&ours, "https://gw.example/anthropic");
    h.put(CLAUDE_FILE, &edited);
    let o = h.zam(&["proxy", "disable", "claude"]);
    ok(&o);
    assert!(
        err(&o).contains("ключ env.ANTHROPIC_BASE_URL изменён после включения — не трогаю"),
        "{}",
        err(&o)
    );
    let j: Value = serde_json::from_str(&h.text(CLAUDE_FILE)).unwrap();
    let env = &j["env"];
    assert_eq!(
        env["ANTHROPIC_BASE_URL"], "https://gw.example/anthropic",
        "{j}"
    );
    assert!(env.get("CLAUDE_CODE_GATEWAY_HINT_HEADERS").is_none(), "{j}");
    assert!(env.get("no_proxy").is_none(), "{j}");
    assert_eq!(env["NO_PROXY"], "corp.example", "{j}");
    assert_eq!(env["DISABLE_TELEMETRY"], "1", "{j}");
    assert_eq!(j["model"], "opus", "{j}");
    assert_eq!(h.agents()["agents"]["claude-code"]["enabled"], false);
}

/// §4.1: повтор `enable` без изменений не меняет ни файлы агентов, ни `agents.json`; смена
/// `[proxy] port` и ключа установки переписывает адреса всех агентов; прежние значения
/// переживают повторы — `disable` возвращает файлы побайтно.
#[test]
fn proxy_enable_idempotent_port_change() {
    let h = Home::new("idempotent");
    let rels = [CLAUDE_FILE, CODEX_FILE, KIMI_FILE];
    for (rel, t) in rels.iter().zip([CLAUDE, CODEX, KIMI]) {
        h.put(rel, lf(t));
    }
    let stub = h.codex_stub(true);
    let enable = || {
        let o = h.zam_codex(&stub, &["proxy", "enable"]);
        ok(&o);
        o
    };
    enable();
    let first: Vec<Vec<u8>> = rels.iter().map(|r| h.bytes(r)).collect();
    let agents_first = h.bytes(AGENTS_FILE);
    let o = enable();
    for (r, b) in rels.iter().zip(&first) {
        assert_eq!(&h.bytes(r), b, "{r}: повтор без изменений");
    }
    assert_eq!(h.bytes(AGENTS_FILE), agents_first);
    assert_eq!(
        out(&o).matches("уже через посредник").count(),
        3,
        "{}",
        out(&o)
    );
    // смена порта
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    enable();
    let key = h.key();
    let base = format!("http://127.0.0.1:7822/k/{key}");
    for (r, tail) in rels.iter().zip([
        "/claude",
        "/codex/backend-api/codex",
        "/kimi/api.kimi.example/coding/v1",
    ]) {
        let t = h.text(r);
        assert!(t.contains(&format!("{base}{tail}\"")), "{r}: {t}");
        assert!(!t.contains("127.0.0.1:7811"), "{r}: {t}");
    }
    assert_eq!(h.agents()["port"], 7822);
    // смена ключа установки
    std::fs::remove_file(h.path(".zeroaimemory/proxy/key")).unwrap();
    enable();
    let key2 = h.key();
    assert_ne!(key2, key);
    for r in rels {
        let t = h.text(r);
        assert!(t.contains(&key2) && !t.contains(&key), "{r}: {t}");
    }
    ok(&h.zam(&["proxy", "disable"]));
    for (rel, t) in rels.iter().zip([CLAUDE, CODEX, KIMI]) {
        assert_eq!(h.text(rel), lf(t), "{rel}: побайтно после повторов");
    }
}

/// Сбой между записью файла и `agents.json`: в файле уже адрес посредника, записи агента нет —
/// адрес не становится ни прежним значением, ни вышестоящим адресом (петля), копии нет;
/// `disable` убирает наши ключи.
#[test]
fn proxy_enable_loop_url_not_saved() {
    let h = Home::new("loop-url");
    let looped = format!("http://127.0.0.1:7811/k/{}/claude", "ab".repeat(16));
    h.put(
        CLAUDE_FILE,
        format!("{{\n  \"env\": {{\n    \"ANTHROPIC_BASE_URL\": \"{looped}\"\n  }}\n}}\n"),
    );
    ok(&h.zam(&["proxy", "enable", "claude"]));
    let a = h.agents();
    let c = &a["agents"]["claude-code"];
    assert_eq!(c["upstream"], Value::Null, "{a}");
    assert_eq!(c["saved"]["env.ANTHROPIC_BASE_URL"], Value::Null, "{a}");
    assert_eq!(c["backup"], "", "{a}");
    assert!(!h.path(&format!("{CLAUDE_FILE}.zam-proxy.bak")).exists());
    ok(&h.zam(&["proxy", "disable", "claude"]));
    let j: Value = serde_json::from_str(&h.text(CLAUDE_FILE)).unwrap();
    assert_eq!(j["env"], json!({}), "{j}");
}

/// §4.2: `zam init --agent codex` — умолчание администратора `proxy.default_enabled` из
/// `GET /agent-setup` (заглушка): `true` — Codex включён, повтор — «уже включён»; `--proxy off`
/// — не включён; `false` — «не включён (умолчание сервера)», `--proxy on` сильнее.
#[test]
fn init_proxy_default_from_server() {
    let default_on = Arc::new(AtomicBool::new(true));
    let served = Arc::new(OnceLock::<String>::new());
    let (on2, served2) = (default_on.clone(), served.clone());
    let (url, _seen) =
        common::stub_body(Arc::new(move |m: &str, path: &str, _: usize, _: &Value| {
            let z = std::time::Duration::ZERO;
            if m == "GET" && path.starts_with("/api/v1/agent-setup") {
                let block = format!(
                    "<!-- zeroaimemory:begin v3 -->\nПамять проекта.\nZeroAIMemoryUrl={}\n\
                     <!-- zeroaimemory:end -->\n",
                    served2.get().cloned().unwrap_or_default()
                );
                let body = json!({
                    "block": block,
                    "proxy": {"default_enabled": on2.load(Ordering::SeqCst)}
                });
                return (200, body.to_string(), z);
            }
            (201, "{}".to_string(), z)
        }));
    served.set(url.clone()).unwrap();
    let init = |h: &Home, extra: &[&str]| {
        let repo = h.base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let stub = h.codex_stub(true);
        h.cmd()
            .env("ZAM_CODEX_BIN", &stub)
            .current_dir(&repo)
            .args(["init", "--url", url.as_str(), "--token", "zam_test"])
            .args(["--agent", "codex"])
            .args(["--yes", "--no-hooks", "--no-mcp", "--keep-agent-memory"])
            .args(extra)
            .output()
            .unwrap()
    };
    let fresh = |name: &str| {
        let h = Home::new(name);
        h.put(CODEX_FILE, lf(CODEX));
        h
    };
    // умолчание сервера — включать
    let h = fresh("init-default-on");
    let o = init(&h, &[]);
    ok(&o);
    assert!(out(&o).contains("Посредник памяти: включён"), "{}", out(&o));
    let url_codex = format!(
        "openai_base_url = \"http://127.0.0.1:7811/k/{}/codex/backend-api/codex\"",
        h.key()
    );
    assert!(
        h.text(CODEX_FILE).contains(&url_codex),
        "{}",
        h.text(CODEX_FILE)
    );
    assert_eq!(h.agents()["agents"]["codex"]["enabled"], true);
    let o = init(&h, &[]);
    ok(&o);
    assert!(
        out(&o).contains("Посредник памяти: уже включён"),
        "{}",
        out(&o)
    );
    // `--proxy off` — не включать
    let h = fresh("init-flag-off");
    let o = init(&h, &["--proxy", "off"]);
    ok(&o);
    assert!(
        out(&o).contains("Посредник памяти: не включён"),
        "{}",
        out(&o)
    );
    assert_eq!(h.text(CODEX_FILE), lf(CODEX));
    assert_eq!(h.agents()["agents"]["codex"], Value::Null);
    // умолчание сервера — не включать; `--proxy on` сильнее
    default_on.store(false, Ordering::SeqCst);
    let h = fresh("init-default-off");
    let o = init(&h, &[]);
    ok(&o);
    assert!(
        out(&o).contains("Посредник памяти: не включён (умолчание сервера)"),
        "{}",
        out(&o)
    );
    assert_eq!(h.text(CODEX_FILE), lf(CODEX));
    let o = init(&h, &["--proxy", "on"]);
    ok(&o);
    assert!(out(&o).contains("Посредник памяти: включён"), "{}", out(&o));
    assert!(h.text(CODEX_FILE).contains("openai_base_url"));
}
