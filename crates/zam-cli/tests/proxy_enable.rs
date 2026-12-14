//! `zam proxy enable|disable` и `zam init --proxy` (M9.1 §4.1, §4.2, задача 9): адрес посредника
//! в настройках Claude Code, Codex и Kimi Code, прежние значения в `agents.json` и возврат
//! побайтно.
//!
//! Безопасность: у каждого теста свой домашний каталог (`HOME`, `USERPROFILE`; каталоги агентов
//! `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `KIMI_CODE_HOME` и `ZAM_CODEX_BIN` снимает
//! `common::zam_cmd`), `codex` — заглушка через `ZAM_CODEX_BIN`: настоящие настройки агентов и
//! настоящий `codex` не трогаются. Release-сборка `zam` тестовых подмен не читает (ловушка
//! i:01M9B4J4VCEEYA2K7ENREM9Q12): включение записало бы настоящий автозапуск в HKCU владельца и
//! запустило бы надзирателя на порту 7811 — в release тесты файла пропускаются (`ignore`, решение
//! контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z); страховка — уборка надзирателя и `serve` в
//! `Drop` [`Home`] ([`common::proxy::reap`]).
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

/// Вариант текста фикстуры: имя домашнего каталога и преобразование ([`lf`], [`bom_crlf`]).
type Variant = (&'static str, fn(&str) -> String);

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
        if chatgpt {
            self.codex_stub_line("Logged in using ChatGPT", 0)
        } else {
            self.codex_stub_line("Not logged in", 1)
        }
    }

    /// Заглушка `codex`: `login status` пишет в stderr строку `line` и выходит с кодом `code`.
    fn codex_stub_line(&self, line: &str, code: i32) -> PathBuf {
        let dir = self.base.join("bin");
        std::fs::create_dir_all(&dir).unwrap();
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

impl Drop for Home {
    /// Надзиратель и `serve`, поднятые включением в release-сборке, — завершить (и при панике
    /// теста).
    fn drop(&mut self) {
        common::proxy::reap(&self.home());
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_codex_chatgpt_suffix() {
    // рецензия задачи 9, M5: входа нет — `/v1` и предупреждение войти и повторить
    let retry = "войдите в Codex и повторите zam proxy enable codex";
    for (name, line, code, tail) in [
        (
            "codex-chatgpt",
            "Logged in using ChatGPT",
            0,
            "/codex/backend-api/codex",
        ),
        (
            "codex-apikey",
            "Logged in using an API key - sk-zz9",
            0,
            "/codex/v1",
        ),
        ("codex-nologin", "Not logged in", 1, "/codex/v1"),
    ] {
        let h = Home::new(name);
        h.put(CODEX_FILE, lf(CODEX));
        let stub = h.codex_stub_line(line, code);
        let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
        ok(&o);
        for s in [out(&o), err(&o)] {
            assert!(
                !s.contains("Logged in") && !s.contains("Not logged") && !s.contains("sk-zz9"),
                "вывод codex не печатается: {s}"
            );
        }
        assert_eq!(
            err(&o).contains(retry),
            name == "codex-nologin",
            "{name}: {}",
            err(&o)
        );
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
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

/// §4.3 (решение контроллера M9.1 i:01M9B5DQ71EPKADBGVHSW6BCAN): прокси SOCKS в `.env` Codex —
/// `zam proxy enable` без агента включает Claude Code, а Codex нет (код 0, файл Codex побайтно
/// прежний, копии и записи нет); `enable codex` — код 1 без записи; адрес прокси, который не
/// разбирается, — тоже отказ (код 1), раньше проверки `NO_PROXY`. Уже включённый агент с прокси
/// SOCKS остаётся включённым с предупреждением. Значения прокси в выводе нет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn enable_refuses_socks_agent_proxy() {
    let h = Home::new("socks");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    h.put(CODEX_FILE, lf(CODEX));
    let secret = ["s0", "cks", "-pw"].concat();
    h.put(
        ".codex/.env",
        format!("ALL_PROXY=socks5://user:{secret}@socks.example:1080\n"),
    );
    let stub = h.codex_stub(true);
    let clean = |o: &Output| {
        for s in [err(o), out(o)] {
            assert!(!s.contains(&secret) && !s.contains("socks.example"), "{s}");
        }
    };
    let codex_untouched = || {
        assert_eq!(h.text(CODEX_FILE), lf(CODEX));
        assert!(!h.path(&format!("{CODEX_FILE}.zam-proxy.bak")).exists());
        assert_eq!(h.agents()["agents"]["codex"]["enabled"], Value::Null);
    };

    // без агента: Claude Code включён, Codex — нет, код 0
    let o = h.zam_codex(&stub, &["proxy", "enable"]);
    ok(&o);
    clean(&o);
    let all = format!("{}{}", out(&o), err(&o));
    assert!(all.contains("Codex: прокси агента SOCKS"), "{all}");
    assert!(all.contains("агент остаётся на прямом пути"), "{all}");
    assert!(
        all.contains(&h.path(".codex").join(".env").display().to_string()),
        "{all}"
    );
    codex_untouched();
    assert!(h.text(CLAUDE_FILE).contains("ANTHROPIC_BASE_URL"));
    assert_eq!(h.agents()["agents"]["claude-code"]["enabled"], true);

    // названный — код 1, файлы прежние
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    clean(&o);
    codex_untouched();

    // адрес прокси не разбирается — отказ, хотя петля в `NO_PROXY` есть
    h.put(
        ".codex/.env",
        "HTTPS_PROXY=ftp://h:21\nNO_PROXY=127.0.0.1,localhost\n",
    );
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let all = format!("{}{}", out(&o), err(&o));
    assert!(all.contains("адрес прокси агента не разбирается"), "{all}");
    codex_untouched();

    // уже включённый Claude Code с прокси SOCKS — остаётся включённым, с предупреждением
    let mut s: Value = serde_json::from_str(&h.text(CLAUDE_FILE)).unwrap();
    s["env"]["HTTPS_PROXY"] = json!(format!("socks5://user:{secret}@socks.example:1080"));
    h.put(CLAUDE_FILE, serde_json::to_string_pretty(&s).unwrap());
    let o = h.zam(&["proxy", "enable", "claude"]);
    ok(&o);
    clean(&o);
    let all = format!("{}{}", out(&o), err(&o));
    assert!(
        all.contains("ответ 502, если посредник видит тот же прокси"),
        "{all}"
    );
    assert_eq!(h.agents()["agents"]["claude-code"]["enabled"], true);

    // `zam init --agent both`: Claude Code включён, Codex — нет; с `--proxy on` — код 1 после
    // итога, без флага (умолчание сервера) — код 0
    let url = setup_server(Arc::new(AtomicBool::new(true)));
    for (name, extra, code) in [
        ("socks-init-on", &["--proxy", "on"][..], 1),
        ("socks-init-default", &[][..], 0),
    ] {
        let h = Home::new(name);
        h.put(CLAUDE_FILE, lf(CLAUDE));
        h.put(CODEX_FILE, lf(CODEX));
        h.put(
            ".codex/.env",
            format!("ALL_PROXY=socks5://user:{secret}@socks.example:1080\n"),
        );
        let o = zam_init(&h, &url, "both", extra);
        assert_eq!(o.status.code(), Some(code), "{name}: {}", err(&o));
        clean(&o);
        let all = format!("{}{}", out(&o), err(&o));
        assert!(all.contains("Codex: прокси агента SOCKS"), "{name}: {all}");
        assert!(
            out(&o).contains("Посредник памяти: включён"),
            "{name}: {all}"
        );
        assert_eq!(h.text(CODEX_FILE), lf(CODEX), "{name}");
        let a = h.agents();
        assert_eq!(a["agents"]["claude-code"]["enabled"], true, "{name}: {a}");
        assert_eq!(a["agents"]["codex"]["enabled"], Value::Null, "{name}: {a}");
    }
}

/// §4.1: Kimi Code — `[providers."zam-kimi"]` — копия провайдера подписки с `oauth` и адресом
/// посредника; алиасы `zam/…` с `provider = "zam-kimi"` и « (zam)»; `default_model` переключён;
/// `[[hooks]]`, провайдер и алиасы подписки целы; в `agents.json` — хост, без содержимого таблиц.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_kimi_provider_aliases() {
    let h = Home::new("kimi");
    let source = format!(
        "{}\n[models.\"kimi-code/k3\".overrides]\nmax_input_size = 150000\nreserved_context_size = 20000\n",
        lf(KIMI)
    );
    h.put(KIMI_FILE, &source);
    let o = h.zam(&["proxy", "enable", "kimi"]);
    ok(&o);
    let report = out(&o);
    for want in [
        "Kimi Code: новая сессия — kimi -m zam/kimi-for-coding; уже запущенный процесс не переключается",
        "Kimi Code: существующая сессия — kimi --session <id> -m zam/kimi-for-coding",
    ] {
        assert!(report.contains(want), "нет «{want}»: {report}");
    }
    let key = h.key();
    let text = h.text(KIMI_FILE);
    let doc: toml::Table = toml::from_str(&text).unwrap();
    let before: toml::Table = toml::from_str(&source).unwrap();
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
            if k == "provider" || k == "display_name" {
                continue;
            }
            if k == "overrides" {
                let expected = v.as_table().unwrap();
                if expected.len() == 1 && expected.contains_key("max_input_size") {
                    assert!(z.get(k).is_none(), "{name}.{k} не должна наследоваться");
                    continue;
                }
                let got = z[k].as_table().unwrap();
                assert!(got.get("max_input_size").is_none(), "{name}.{k}");
                for (key, value) in expected {
                    if key != "max_input_size" {
                        assert_eq!(&got[key], value, "{name}.{k}.{key}");
                    }
                }
                continue;
            }
            assert_eq!(&z[k], v, "{name}.{k}");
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_disable_roundtrip_bytes() {
    let variants: [Variant; 2] = [("roundtrip-lf", lf), ("roundtrip-bom-crlf", bom_crlf)];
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_disable_keeps_user_edit() {
    let h = Home::new("user-edit");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    ok(&h.zam(&["proxy", "enable", "claude"]));
    let ours = format!("http://127.0.0.1:7811/k/{}/claude", h.key());
    let edited = h
        .text(CLAUDE_FILE)
        .replace(&ours, "https://gw.example/anthropic");
    h.put(CLAUDE_FILE, &edited);
    let bak = h.path(&format!("{CLAUDE_FILE}.zam-proxy.bak"));
    assert!(bak.exists(), "копия первого включения");
    let o = h.zam(&["proxy", "disable", "claude"]);
    ok(&o);
    assert!(
        err(&o).contains("ключ env.ANTHROPIC_BASE_URL изменён после включения — не трогаю"),
        "{}",
        err(&o)
    );
    // рецензия задачи 9, раунд 2: возврат по ключам — копия не остаётся сиротой
    assert!(!bak.exists(), "копия убрана");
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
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
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn init_proxy_default_from_server() {
    let default_on = Arc::new(AtomicBool::new(true));
    let url = setup_server(default_on.clone());
    let init = |h: &Home, extra: &[&str]| zam_init(h, &url, "codex", extra);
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
    // рецензия задачи 9, M4: сменился порт — повтор переписывает адреса включённых
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let o = init(&h, &[]);
    ok(&o);
    assert!(
        out(&o).contains("Посредник памяти: уже включён"),
        "{}",
        out(&o)
    );
    assert!(
        h.text(CODEX_FILE).contains("http://127.0.0.1:7822/k/"),
        "{}",
        h.text(CODEX_FILE)
    );
    assert_eq!(h.agents()["port"], 7822);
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

/// Заглушка сервера: `GET /agent-setup` с блоком и `proxy.default_enabled` = `default_on`, прочее
/// — 201. Адрес заглушки.
fn setup_server(default_on: Arc<AtomicBool>) -> String {
    let served = Arc::new(OnceLock::<String>::new());
    let served2 = served.clone();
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
                    "proxy": {"default_enabled": default_on.load(Ordering::SeqCst)}
                });
                return (200, body.to_string(), z);
            }
            (201, "{}".to_string(), z)
        }));
    served.set(url.clone()).unwrap();
    url
}

/// `zam init --agent <agent>` без `--yes` в проекте `<каталог теста>/repo` с заглушкой `codex`
/// входа ChatGPT (stdin пуст — на вопросы ответ «нет»).
fn init_cmd(h: &Home, url: &str, agent: &str) -> Command {
    let repo = h.base.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let stub = h.codex_stub(true);
    let mut c = h.cmd();
    c.env("ZAM_CODEX_BIN", &stub)
        .current_dir(&repo)
        .args(["init", "--url", url, "--token", "zam_test"])
        .args(["--agent", agent])
        .args(["--no-hooks", "--no-mcp", "--keep-agent-memory"]);
    c
}

/// `zam init --agent <agent> --yes` ([`init_cmd`]) с флагами `extra`.
fn zam_init(h: &Home, url: &str, agent: &str, extra: &[&str]) -> Output {
    init_cmd(h, url, agent)
        .arg("--yes")
        .args(extra)
        .output()
        .unwrap()
}

/// Рецензия задачи 9, M8: `zam init --agent both --proxy on` — Claude Code и Codex; сбой
/// включения с `--proxy on` (прокси `.env` Codex без петли) — код 1 после итога, без флага
/// (умолчание сервера) — предупреждение и код 0.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn init_proxy_both_and_failure_code() {
    let url = setup_server(Arc::new(AtomicBool::new(true)));
    let h = Home::new("init-both");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    h.put(CODEX_FILE, lf(CODEX));
    let o = zam_init(&h, &url, "both", &["--proxy", "on"]);
    ok(&o);
    assert!(out(&o).contains("Посредник памяти: включён"), "{}", out(&o));
    let a = h.agents();
    for n in ["claude-code", "codex"] {
        assert_eq!(a["agents"][n]["enabled"], true, "{n}: {a}");
    }
    let key = h.key();
    assert!(h.text(CLAUDE_FILE).contains(&format!("/k/{key}/claude")));
    assert!(h.text(CODEX_FILE).contains(&format!("/k/{key}/codex/")));

    let secret = ["s3", "cr3t", "-pw"].concat();
    let line = format!("HTTPS_PROXY=http://user:{secret}@proxy.example:3128\n");
    for (name, extra, code) in [
        ("init-fail-on", &["--proxy", "on"][..], 1),
        ("init-fail-default", &[][..], 0),
    ] {
        let h = Home::new(name);
        h.put(CODEX_FILE, lf(CODEX));
        h.put(".codex/.env", &line);
        let o = zam_init(&h, &url, "codex", extra);
        assert_eq!(o.status.code(), Some(code), "{name}: {}", err(&o));
        assert!(
            out(&o).contains("Посредник памяти: не включён"),
            "{name}: {}",
            out(&o)
        );
        assert!(err(&o).contains("NO_PROXY=127.0.0.1,localhost"), "{name}");
        for s in [out(&o), err(&o)] {
            assert!(!s.contains(&secret), "{name}: {s}");
        }
        assert_eq!(h.text(CODEX_FILE), lf(CODEX), "{name}");
    }
}

/// Рецензия задачи 9, M8: свой `model_provider` Codex — предупреждение; возврат по ключам
/// (файл правили после включения): `openai_base_url` убран, правка пользователя на месте.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_codex_model_provider_and_revert_by_keys() {
    let h = Home::new("codex-keys");
    let own = format!("model_provider = \"azure\"\n{}", lf(CODEX));
    h.put(CODEX_FILE, &own);
    let stub = h.codex_stub(true);
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    ok(&o);
    assert!(
        err(&o).contains("выбран свой model_provider (azure)"),
        "{}",
        err(&o)
    );
    let added = "\n[profiles.fast]\nmodel = \"gpt-fast\"\n";
    h.put(CODEX_FILE, format!("{}{added}", h.text(CODEX_FILE)));
    let o = h.zam(&["proxy", "disable", "codex"]);
    ok(&o);
    assert!(out(&o).contains("прежние значения ключей"), "{}", out(&o));
    let text = h.text(CODEX_FILE);
    assert!(!text.contains("openai_base_url"), "{text}");
    let got: toml::Table = toml::from_str(&text).unwrap();
    let want: toml::Table = toml::from_str(&format!("{own}{added}")).unwrap();
    assert_eq!(got, want);
}

/// Рецензия задачи 9, I2 (решение контроллера M9.1): после включения — порог в
/// `[models."zam/k3".overrides]` (как `zam init --compact`) и `default_model` на другой `zam/…`;
/// повтор `enable` со сменой порта сохраняет и то и другое; `disable` по ключам — порог в алиасе
/// подписки, `default_model` — его алиас подписки, таблиц посредника и ссылок на них нет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_kimi_alias_edits_survive() {
    let h = Home::new("kimi-edits");
    h.put(KIMI_FILE, lf(KIMI));
    ok(&h.zam(&["proxy", "enable", "kimi"]));
    let edited = h.text(KIMI_FILE).replacen(
        "default_model = \"zam/kimi-for-coding\"",
        "default_model = \"zam/k3\"",
        1,
    );
    let ov = "\n[models.\"zam/k3\".overrides]\nmax_input_size = 120000\n";
    h.put(KIMI_FILE, format!("{edited}{ov}"));
    let bak = h.path(&format!("{KIMI_FILE}.zam-proxy.bak"));
    assert!(bak.exists(), "копия первого включения");
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let o = h.zam(&["proxy", "enable", "kimi"]);
    ok(&o);
    // рецензия задачи 9, раунд 2: файл менялся между включениями — копия (в ней бывает api_key)
    // забыта и удалена
    assert!(!bak.exists(), "копия убрана");
    assert_eq!(h.agents()["agents"]["kimi-code"]["backup"], "");
    let doc: toml::Table = toml::from_str(&h.text(KIMI_FILE)).unwrap();
    assert!(
        doc["providers"]["zam-kimi"]["base_url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:7822/k/"),
        "{doc}"
    );
    assert_eq!(doc["default_model"].as_str(), Some("zam/k3"));
    assert_eq!(
        doc["models"]["zam/k3"]["overrides"]["max_input_size"].as_integer(),
        Some(120000)
    );
    assert_eq!(
        h.agents()["agents"]["kimi-code"]["saved"]["default_model"],
        "kimi-code/k3"
    );
    let o = h.zam(&["proxy", "disable", "kimi"]);
    ok(&o);
    assert!(
        out(&o).contains("overrides алиаса zam/k3 перенесены"),
        "{}",
        out(&o)
    );
    let got: toml::Table = toml::from_str(&h.text(KIMI_FILE)).unwrap();
    let mut want: toml::Table = toml::from_str(&lf(KIMI)).unwrap();
    want.insert("default_model".into(), "kimi-code/k3".into());
    let mut limits = toml::Table::new();
    limits.insert("max_input_size".into(), 120000.into());
    want.get_mut("models")
        .and_then(|m| m.get_mut("kimi-code/k3"))
        .and_then(toml::Value::as_table_mut)
        .unwrap()
        .insert("overrides".into(), limits.into());
    assert_eq!(got, want, "таблиц посредника и висячих ссылок нет");
}

/// Рецензия задачи 9, M8: `default_model` не из подписки — не переключается (предупреждение);
/// выключение возвращает файл побайтно.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_kimi_default_model_not_subscription() {
    let h = Home::new("kimi-other-model");
    let text = lf(KIMI).replacen(
        "default_model = \"kimi-code/kimi-for-coding\"",
        "default_model = \"other/model\"",
        1,
    );
    h.put(KIMI_FILE, &text);
    let o = h.zam(&["proxy", "enable", "kimi"]);
    ok(&o);
    assert!(
        err(&o).contains("default_model (other/model) — не модель подписки"),
        "{}",
        err(&o)
    );
    let doc: toml::Table = toml::from_str(&h.text(KIMI_FILE)).unwrap();
    assert_eq!(doc["default_model"].as_str(), Some("other/model"));
    assert!(doc["models"].get("zam/k3").is_some());
    ok(&h.zam(&["proxy", "disable", "kimi"]));
    assert_eq!(h.text(KIMI_FILE), text);
}

/// Рецензия задачи 9, M3: `zam proxy enable` без агента пропускает Kimi Code без провайдера
/// подписки с предупреждением и включает остальных; названный `kimi` — код 1, файл не изменён.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_all_skips_kimi_without_subscription() {
    let h = Home::new("kimi-no-sub");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    let kimi = "default_model = \"mine\"\n\n[providers.mine]\ntype = \"openai\"\n";
    h.put(KIMI_FILE, kimi);
    let o = h.zam(&["proxy", "enable"]);
    ok(&o);
    assert!(
        err(&o).contains("нет таблицы [providers.\"managed:kimi-code\"] — пропущен"),
        "{}",
        err(&o)
    );
    assert_eq!(h.text(KIMI_FILE), kimi);
    let a = h.agents();
    assert_eq!(a["agents"]["claude-code"]["enabled"], true, "{a}");
    assert_eq!(a["agents"]["kimi-code"], Value::Null, "{a}");
    let o = h.zam(&["proxy", "enable", "kimi"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("managed:kimi-code"), "{}", err(&o));
    assert_eq!(h.text(KIMI_FILE), kimi);
}

/// Рецензия задачи 9, M4: смена порта при включении одного агента переписывает адреса всех
/// включённых; вид входа Codex — из прежнего адреса, без запуска `codex` (заглушки нет).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_partial_rewrites_all_on_port_change() {
    let h = Home::new("partial-port");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    h.put(CODEX_FILE, lf(CODEX));
    let stub = h.codex_stub(true);
    ok(&h.zam_codex(&stub, &["proxy", "enable", "claude"]));
    ok(&h.zam_codex(&stub, &["proxy", "enable", "codex"]));
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let o = h.zam_codex(&h.base.join("no-codex"), &["proxy", "enable", "claude"]);
    ok(&o);
    let key = h.key();
    assert!(
        h.text(CODEX_FILE).contains(&format!(
            "http://127.0.0.1:7822/k/{key}/codex/backend-api/codex"
        )),
        "{}",
        h.text(CODEX_FILE)
    );
    assert!(
        h.text(CLAUDE_FILE)
            .contains(&format!("http://127.0.0.1:7822/k/{key}/claude")),
        "{}",
        h.text(CLAUDE_FILE)
    );
    assert_eq!(h.agents()["port"], 7822);
    // ничего не сменилось — файлы не трогаются
    let before = h.bytes(CODEX_FILE);
    ok(&h.zam_codex(&h.base.join("no-codex"), &["proxy", "enable", "claude"]));
    assert_eq!(h.bytes(CODEX_FILE), before);
}

/// Рецензия задачи 9, раунд 2, A (решение контроллера M9.1): алиас `zam/k3`, изменённый не только
/// в `overrides`, выключение оставляет; повторное включение его не затирает — правка на месте,
/// недостающие ключи добавлены, предупреждение, прежнего значения у алиаса нет. Возврат по ключам
/// убирает копию.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_kimi_left_alias_survives_reenable() {
    let h = Home::new("kimi-left-alias");
    h.put(KIMI_FILE, lf(KIMI));
    ok(&h.zam(&["proxy", "enable", "kimi"]));
    let text = h.text(KIMI_FILE);
    let head = at(&text, "[models.\"zam/k3\"]");
    let (before, after) = text.split_at(head);
    let after = after.replacen("max_context_size = 131072", "max_context_size = 7", 1);
    h.put(KIMI_FILE, format!("{before}{after}"));
    let o = h.zam(&["proxy", "disable", "kimi"]);
    ok(&o);
    let doc: toml::Table = toml::from_str(&h.text(KIMI_FILE)).unwrap();
    assert_eq!(
        doc["models"]["zam/k3"]["max_context_size"].as_integer(),
        Some(7),
        "алиас оставлен: {doc}"
    );
    assert!(
        !h.path(&format!("{KIMI_FILE}.zam-proxy.bak")).exists(),
        "копия убрана"
    );
    let o = h.zam(&["proxy", "enable", "kimi"]);
    ok(&o);
    assert!(
        err(&o).contains("алиас zam/k3 остался с правками от прошлого включения"),
        "{}",
        err(&o)
    );
    let doc: toml::Table = toml::from_str(&h.text(KIMI_FILE)).unwrap();
    let k3 = &doc["models"]["zam/k3"];
    assert_eq!(k3["max_context_size"].as_integer(), Some(7), "{doc}");
    assert_eq!(k3["provider"].as_str(), Some("zam-kimi"), "{doc}");
    assert_eq!(k3["model"].as_str(), Some("k3"), "{doc}");
    let a = h.agents();
    let saved = a["agents"]["kimi-code"]["saved"].as_object().unwrap();
    assert_eq!(saved.get("models.\"zam/k3\""), Some(&Value::Null), "{a}");
}

/// Рецензия задачи 9, раунд 2, B (решение контроллера M9.1): Codex включён с `CODEX_HOME=X`;
/// после смены порта включение Claude Code без `CODEX_HOME` переписывает `X/config.toml`, а не
/// `~/.codex`. Прокси в `X/.env` без петли — предупреждение, Claude Code включается, порт в
/// `agents.json` прежний; без прокси — переписано. Названный `codex` без `CODEX_HOME` —
/// предупреждение «включён для X», файл X.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_stale_uses_recorded_file() {
    let h = Home::new("recorded-file");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    let x = h.base.join("codex-x");
    std::fs::create_dir_all(&x).unwrap();
    let x_config = x.join("config.toml");
    std::fs::write(&x_config, lf(CODEX)).unwrap();
    let stub = h.codex_stub(true);
    ok(&h.zam(&["proxy", "enable", "claude"]));
    let o = h
        .cmd()
        .env("CODEX_HOME", &x)
        .env("ZAM_CODEX_BIN", &stub)
        .args(["proxy", "enable", "codex"])
        .output()
        .unwrap();
    ok(&o);
    let a = h.agents();
    assert_eq!(
        a["agents"]["codex"]["file"],
        x_config.display().to_string(),
        "{a}"
    );
    let x_text = || std::fs::read_to_string(&x_config).unwrap();
    assert!(
        x_text().contains("http://127.0.0.1:7811/k/"),
        "{}",
        x_text()
    );
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");

    // прокси в X/.env без петли — Codex пропущен с предупреждением, Claude Code переписан
    let secret = ["s3", "cr3t", "-pw"].concat();
    let x_env = x.join(".env");
    std::fs::write(
        &x_env,
        format!("HTTPS_PROXY=http://user:{secret}@proxy.example:3128\n"),
    )
    .unwrap();
    let o = h.zam_codex(&stub, &["proxy", "enable", "claude"]);
    ok(&o);
    assert!(
        err(&o).contains("Codex: адреса посредника с прежним портом или ключом не обновлены"),
        "{}",
        err(&o)
    );
    assert!(
        err(&o).contains(&x_env.display().to_string()),
        "{}",
        err(&o)
    );
    for s in [out(&o), err(&o)] {
        assert!(!s.contains(&secret), "{s}");
    }
    assert!(h.text(CLAUDE_FILE).contains("http://127.0.0.1:7822/k/"));
    assert!(
        x_text().contains("http://127.0.0.1:7811/k/"),
        "{}",
        x_text()
    );
    assert_eq!(
        h.agents()["port"],
        7811,
        "порт — тот, что в адресах всех включённых"
    );

    // без прокси — переписан X/config.toml, ~/.codex не появился
    std::fs::remove_file(&x_env).unwrap();
    ok(&h.zam_codex(&stub, &["proxy", "enable", "claude"]));
    assert!(
        x_text().contains("http://127.0.0.1:7822/k/"),
        "{}",
        x_text()
    );
    assert_eq!(h.agents()["port"], 7822);
    assert!(!h.path(".codex").exists(), "~/.codex не создан");

    // названный codex без CODEX_HOME — файл X и предупреждение
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    ok(&o);
    assert!(
        err(&o).contains(&format!("Codex: включён для {}", x_config.display())),
        "{}",
        err(&o)
    );
    assert!(out(&o).contains("уже через посредник"), "{}", out(&o));
    assert!(!h.path(".codex").exists(), "~/.codex не создан");
}

/// Рецензия задачи 9, раунд 2, края M3 (решение контроллера M9.1): `zam proxy enable` без агента,
/// когда включать нечего (только Kimi Code без провайдера подписки), — код 1 без записи; уже
/// включённый Kimi Code, пропущенный при смене порта, оставляет порт в `agents.json` прежним.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_all_kimi_skip_edges() {
    let unfit = "default_model = \"mine\"\n\n[providers.mine]\ntype = \"openai\"\n";
    let h = Home::new("kimi-only-unfit");
    h.put(KIMI_FILE, unfit);
    let o = h.zam(&["proxy", "enable"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("не включён ни один агент"), "{}", err(&o));
    assert!(err(&o).contains("managed:kimi-code"), "{}", err(&o));
    assert_eq!(h.text(KIMI_FILE), unfit);
    assert_eq!(h.agents(), Value::Null);

    let h = Home::new("kimi-skip-keeps-port");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    h.put(KIMI_FILE, lf(KIMI));
    ok(&h.zam(&["proxy", "enable"]));
    assert_eq!(h.agents()["agents"]["kimi-code"]["enabled"], true);
    h.put(KIMI_FILE, unfit);
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let o = h.zam(&["proxy", "enable"]);
    ok(&o);
    assert!(err(&o).contains("— пропущен"), "{}", err(&o));
    assert!(h.text(CLAUDE_FILE).contains("http://127.0.0.1:7822/k/"));
    assert_eq!(h.text(KIMI_FILE), unfit);
    assert_eq!(
        h.agents()["port"],
        7811,
        "адреса Kimi Code — с прежним портом"
    );
}

/// Рецензия задачи 9, раунд 2: `zam init` без `--yes` при сменённом порте — файлы агентов не
/// подтверждены (stdin пуст — ответ «нет»): строка итога «уже включён (адреса посредника не
/// обновлены — повторите с --yes)», адреса и порт в `agents.json` прежние.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn init_proxy_stale_without_yes() {
    let url = setup_server(Arc::new(AtomicBool::new(true)));
    let h = Home::new("init-stale-no-yes");
    h.put(CODEX_FILE, lf(CODEX));
    ok(&zam_init(&h, &url, "codex", &["--proxy", "on"]));
    assert!(h.text(CODEX_FILE).contains("http://127.0.0.1:7811/k/"));
    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let o = init_cmd(&h, &url, "codex")
        .args(["--proxy", "on"])
        .output()
        .unwrap();
    ok(&o);
    assert!(
        out(&o).contains(
            "Посредник памяти: уже включён (адреса посредника не обновлены — повторите с --yes)"
        ),
        "{}",
        out(&o)
    );
    assert!(h.text(CODEX_FILE).contains("http://127.0.0.1:7811/k/"));
    assert_eq!(h.agents()["port"], 7811);
}

/// Рецензия задачи 9, раунд 2, a (решение контроллера M9.1): файла настроек включённого агента
/// нет — `disable` выключает агента, а копию файла до включения не удаляет (она — всё, что от
/// него осталось) и называет её путь; в `agents.json` ссылки на копию нет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_disable_missing_file_keeps_backup() {
    let h = Home::new("missing-file");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    ok(&h.zam(&["proxy", "enable", "claude"]));
    let bak = h.path(&format!("{CLAUDE_FILE}.zam-proxy.bak"));
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), lf(CLAUDE));
    std::fs::remove_file(h.path(CLAUDE_FILE)).unwrap();
    let o = h.zam(&["proxy", "disable", "claude"]);
    ok(&o);
    assert!(err(&o).contains("возвращать нечего"), "{}", err(&o));
    assert!(
        err(&o).contains("settings.json.zam-proxy.bak"),
        "{}",
        err(&o)
    );
    assert_eq!(
        std::fs::read_to_string(&bak).unwrap(),
        lf(CLAUDE),
        "копия цела"
    );
    let a = h.agents();
    assert_eq!(a["agents"]["claude-code"]["enabled"], false, "{a}");
    assert_eq!(a["agents"]["claude-code"]["backup"], "", "{a}");
    assert!(!h.path(CLAUDE_FILE).exists(), "файл не создан");
}

/// Рецензия задачи 9, раунд 2, b (решение контроллера M9.1): каталога файла включённого агента
/// нет — названный `enable` отказывает с кодом 1 и подсказкой выключить; при смене порта
/// неназванный пропускается с предупреждением, порт в `agents.json` прежний; каталог не создаётся.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: нет тестовых подмен — настоящий надзиратель, HKCU или ZAM_TEST_* (см. шапку файла)"
)]
fn proxy_enable_missing_agent_dir() {
    let h = Home::new("missing-dir");
    h.put(CLAUDE_FILE, lf(CLAUDE));
    h.put(CODEX_FILE, lf(CODEX));
    ok(&h.zam(&["proxy", "enable", "claude"]));
    std::fs::remove_dir_all(h.path(".claude")).unwrap();
    let o = h.zam(&["proxy", "enable", "claude"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("Claude Code: каталог"), "{}", err(&o));
    assert!(err(&o).contains("zam proxy disable claude"), "{}", err(&o));
    assert!(!h.path(".claude").exists(), "каталог не создан");

    h.put(".zeroaimemory/config.toml", "[proxy]\nport = 7822\n");
    let stub = h.codex_stub(true);
    let o = h.zam_codex(&stub, &["proxy", "enable", "codex"]);
    ok(&o);
    assert!(
        err(&o).contains("Claude Code: каталог")
            && err(&o).contains("адреса посредника не обновлены"),
        "{}",
        err(&o)
    );
    assert!(h.text(CODEX_FILE).contains("http://127.0.0.1:7822/k/"));
    assert!(!h.path(".claude").exists(), "каталог не создан");
    let a = h.agents();
    assert_eq!(a["agents"]["claude-code"]["enabled"], true, "{a}");
    assert_eq!(
        a["port"], 7811,
        "порт — тот, что в адресах всех включённых: {a}"
    );
}
