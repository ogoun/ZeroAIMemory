//! Общее для тестов `zam-cli` (fix round 1 задачи 8 M4.5, инцидент полного прогона): запуск
//! дочернего `zam` с чистым окружением и временные каталоги с маркером проекта.
//!
//! - [`zam_cmd`] (долгоживущий процесс с трубами — [`zam_std`]) — `zam` без системного прокси,
//!   без переменных агента
//!   ([`zam_core::AGENT_ENV_VARS`]: `CLAUDECODE`, `CLAUDE_CODE_SESSION_ID`, переменные Codex),
//!   без клиентских (все [`zam_core::CLIENT_ENV_VARS`]) и
//!   без любых других `ZAM_*` процесса тестов; нужные значения тест задаёт сам после вызова.
//!   Потолок поиска файлов проекта (`ZAM_CEILING_DIRECTORIES`, [`ceilings`]) ставится заново:
//!   иначе `zam` из каталога теста находит `CLAUDE.md` и `.zeroaimemory/` репозитория, если он сам
//!   подключён к памяти (обкатка M6.5).
//!   Иначе `zam`, запущенный из сессии агента, писал бы в журнал этой сессии.
//! - [`sandbox`] — каталог теста `<CARGO_TARGET_TMPDIR>/<префикс>-<имя>/w`, а уровнем выше —
//!   файл `.git` (как у worktree, с несуществующим `gitdir`): корень проекта (`project_root`) не
//!   поднимается до корня репозитория ZeroAIMemory, даже когда `w` — «домашний» каталог теста
//!   (`.zeroaimemory/` домашнего каталога маркером не считается), а свой `.git` или
//!   `.zeroaimemory/` внутри `w` по-прежнему ближе. git в таком каталоге без своего репозитория
//!   отвечает ошибкой, как вне репозитория.
//! - [`repo_root`] и [`REPO_LITTER`] — для теста-сторожа чистоты корня репозитория.
//! - [`proxy`] — посредник памяти `zam proxy serve` процессом; [`upstream`] — заглушка
//!   вышестоящего API модели (M9.1). Надзиратель посредника хуками и `zam proxy enable` в тестах
//!   не запускается, аварийного возврата по `failed.json` нет ([`PROXY_RUN_ON`] — включить);
//!   автозапуск — в файл-заглушку ([`autostart_stub_dir`]). Эти подмены читает только
//!   отладочная сборка `zam` (и фича `test-hooks`; ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12): в
//!   release пропускаются (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z)
//!   тесты, где работает настоящий надзиратель (хук или включение с включённым агентом,
//!   `ensure`, `zam proxy run`) или читается и пишется автозапуск, и тесты, которые опираются на
//!   свои отладочные подмены и точки сбоя (см. шапки файлов); страховка — уборка в `Drop`
//!   песочниц ([`proxy::reap`]). Базовые `ZAM_TEST_LATE=0` и `ZAM_TEST_NET_RETRY=0` в release
//!   тоже не действуют: доставка с опозданием и повторы сети там включены.
#![allow(dead_code)]

pub mod proxy;
pub mod upstream;

use std::path::{Path, PathBuf};

use assert_cmd::Command;

/// Переменные системного прокси (снимаются: тесты ходят на 127.0.0.1).
pub const PROXY_VARS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

/// `zam` с чистым окружением (см. модуль).
pub fn zam_cmd() -> Command {
    clean_env(Command::cargo_bin("zam").unwrap())
}

/// `zam` долгоживущим процессом (`spawn` с трубами — посредник `zam proxy serve`, M9.1):
/// std-команда с той же программой и тем же чистым окружением, что у [`zam_cmd`].
pub fn zam_std() -> std::process::Command {
    std_of(zam_cmd())
}

/// [`zam_std`] по пути `exe` (копия `zam` в песочнице теста — тесты надзора посредника, M9.1).
pub fn zam_std_at(exe: &std::path::Path) -> std::process::Command {
    std_of(zam_cmd_at(exe))
}

/// std-команда с программой и окружением команды `c`.
fn std_of(c: Command) -> std::process::Command {
    let mut s = std::process::Command::new(c.get_program());
    for (k, v) in c.get_envs() {
        match v {
            Some(v) => s.env(k, v),
            None => s.env_remove(k),
        };
    }
    s
}

/// `zam` по пути `exe` (копия «установленного» клиента — тесты `zam update`, M8.9 §6.2) с тем же
/// чистым окружением, что у [`zam_cmd`].
pub fn zam_cmd_at(exe: &std::path::Path) -> Command {
    clean_env(Command::new(exe))
}

/// Чистое окружение дочернего `zam` (см. модуль).
fn clean_env(mut c: Command) -> Command {
    for k in PROXY_VARS {
        c.env_remove(k);
    }
    for k in zam_core::AGENT_ENV_VARS
        .iter()
        .chain(&zam_core::CLIENT_ENV_VARS)
    {
        c.env_remove(k);
    }
    for (k, _) in std::env::vars_os() {
        if let Some(k) = k.to_str()
            && k.starts_with("ZAM_")
        {
            c.env_remove(k);
        }
    }
    // корень данных Kimi Code (M8): без него — `<домашний тестов>/.kimi-code`, а не настоящий
    // `KIMI_CODE_HOME` разработчика (`zam init --agent kimi` пишет туда `config.toml`)
    c.env_remove(zam_core::KIMI_HOME_ENV);
    // каталоги настроек Claude Code и Codex (M8.4 §3: срок хука запроса у агента) — тоже не
    // разработчика
    for k in zam_core::AGENT_DIR_ENV_VARS {
        c.env_remove(k);
    }
    // корни встроенной памяти агентов (M8.7 §7): перенос `zam init` и `zam agent-memory` читает
    // только «домашний» каталог теста
    for k in zam_core::AGENT_MEMORY_ENV_VARS {
        c.env_remove(k);
    }
    // исполняемый `codex` для `zam proxy enable` (M9.1, решение контроллера): снимается явно, не
    // только как `ZAM_*` выше; тесты ставят заглушку сами
    c.env_remove("ZAM_CODEX_BIN");
    // свой адрес API Claude Code из окружения разработчика: `zam proxy enable claude` взял бы его
    // вышестоящим адресом (рецензия задачи 9 M9.1, M1)
    c.env_remove("ANTHROPIC_BASE_URL");
    // каталог проекта Claude Code: по нему хук ищет свой `ANTHROPIC_BASE_URL` проекта (M9.1 §4.1)
    // — снимается явно, не только как `AGENT_DIR_ENV_VARS` выше (решение контроллера M9.1
    // i:01M9BM7MK4EZHS44K8J039758T); тесты ставят его сами
    c.env_remove("CLAUDE_PROJECT_DIR");
    // потолок поиска — после очистки `ZAM_*`: иначе из каталогов тестов `zam` находит
    // `CLAUDE.md` и `.zeroaimemory/` репозитория, подключённого к памяти (обкатка M6.5)
    c.env(zam_core::CEILING_ENV, ceilings());
    // доставка с опозданием (M8.7 §2.4) — выключена: отсоединённый `zam hook late` держал бы exe
    // сборки до 60 с и слал бы заглушкам лишние `/recall`; её тесты включают её сами
    // ([`LATE_ON`])
    c.env("ZAM_TEST_LATE", "0");
    // Existing text contracts use Russian. Default-language cases explicitly
    // remove ZAM_LANG to test the product on a fresh machine.
    c.env("ZAM_LANG", "ru");
    // повторы при сбое сети и метка недоступности хуков (M8.9 T10) — выключены: тесты с
    // выключенной заглушкой ждали бы весь круг повторов; их тесты включают их сами
    // ([`NET_RETRY_ON`])
    c.env("ZAM_TEST_NET_RETRY", "0");
    // посредник памяти (M9.1, задача 10): хуки и `zam proxy enable` не запускают надзирателя —
    // иначе тест с включённым агентом оставлял бы процессы `zam proxy run`, — а хуки и команды не
    // делают аварийного возврата по `failed.json` (тест без подмены домашнего каталога не тронет
    // агентов владельца); тесты надзора включают их сами ([`PROXY_RUN_ON`])
    c.env("ZAM_TEST_PROXY_RUN", "0");
    // автозапуск надзирателя — в файл-заглушку: настоящий реестр (`HKCU\...\Run`) и
    // `systemctl --user` владельца не трогает ни один тест; свой каталог тест ставит сам
    c.env("ZAM_TEST_AUTOSTART_DIR", autostart_stub_dir());
    c
}

/// Общий каталог заглушки автозапуска тестов ([`clean_env`]).
pub fn autostart_stub_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("autostart-stub")
}

/// Переменная, с которой тест разрешает хукам и `zam proxy enable` запускать надзирателя
/// посредника, а хукам и командам — аварийный возврат (снимает `ZAM_TEST_PROXY_RUN=0` из
/// [`zam_cmd`]).
pub const PROXY_RUN_ON: (&str, &str) = ("ZAM_TEST_PROXY_RUN", "1");

/// Переменная, с которой тест включает доставку с опозданием (снимает `ZAM_TEST_LATE=0` из
/// [`zam_cmd`]).
pub const LATE_ON: (&str, &str) = ("ZAM_TEST_LATE", "1");

/// Переменная, с которой тест включает повторы при сбое сети и метку недоступности (снимает
/// `ZAM_TEST_NET_RETRY=0` из [`zam_cmd`]).
pub const NET_RETRY_ON: (&str, &str) = ("ZAM_TEST_NET_RETRY", "1");

/// Прежние бюджеты хуков §10.3 (до M8.7), мс: `session-start`, `subagent-start` — 300, `prompt`
/// и `post-tool` ошибки — 250, `checkpoint` — 100, `pre-tool` и `post-tool` успеха — 50.
///
/// Бюджет хука — таблица `Kind::budget_ms` (10–30 с), ограниченная сроком хука у агента минус
/// запас 1000 мс (срок неизвестен — 1700 мс). Замеры времени тестов идут **со сроками агента**
/// [`legacy_hook_env`] — срок = прежний бюджет + 1000 мс, и действующий бюджет хука равен
/// прежнему: механизм срока проверяется тем же путём, что в продукте (и в release без
/// `test-hooks`), быстрый путь с отвечающим сервером по-прежнему обязан уложиться в прежние
/// сотни мс, а серия с зависшим сервером идёт по 0,3 с, а не по 1,7–8 с.
pub fn legacy_budget_ms(kind: &str) -> u64 {
    match kind {
        "session-start" | "subagent-start" => 300,
        "checkpoint" => 100,
        "pre-tool" => 50,
        _ => 250,
    }
}

/// Каталог сроков хуков агента для замеров ([`legacy_budget_ms`]): `settings.json` Claude Code
/// (`CLAUDE_CONFIG_DIR`) и `hooks.json` Codex (`CODEX_HOME`) со сроками = прежний бюджет +
/// 1000 мс (запас `AGENT_MARGIN_MS`). Оба файла — уровня пользователя: `session-start` их не
/// поднимает (M8.9 T12 — только файлы, которые правит `zam init`), и сроки держатся весь прогон.
/// Свой на процесс тестов; пишется один раз.
pub fn legacy_hook_dir() -> &'static PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("hook-legacy-timeouts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let s = |kind: &str| (legacy_budget_ms(kind) + 1000) as f64 / 1000.0;
        let events: [(&str, &str, f64); 10] = [
            ("SessionStart", "session-start", s("session-start")),
            ("SubagentStart", "subagent-start", s("subagent-start")),
            ("UserPromptSubmit", "prompt", s("prompt")),
            ("PreToolUse", "pre-tool", 1.0),
            ("PostToolUse", "post-tool", 1.0),
            ("PostToolUseFailure", "post-tool", s("post-tool")),
            ("Stop", "checkpoint", s("checkpoint")),
            ("PreCompact", "checkpoint", s("checkpoint")),
            ("PostCompact", "checkpoint", s("checkpoint")),
            ("SessionEnd", "checkpoint", s("checkpoint")),
        ];
        let mut claude = serde_json::Map::new();
        let mut codex = serde_json::Map::new();
        for (event, kind, t) in events {
            claude.insert(
                event.into(),
                serde_json::json!([{"hooks": [{"type": "command", "command": "zam",
                    "args": ["hook", kind], "timeout": t}]}]),
            );
            // у Codex `PostToolUse` — и ошибка, и успех: срок ошибки
            let t = if event == "PostToolUse" {
                s("post-tool")
            } else {
                t
            };
            codex.insert(
                event.into(),
                serde_json::json!([{"hooks": [{"type": "command",
                    "command": format!("zam hook {kind} --agent codex"), "timeout": t}]}]),
            );
        }
        std::fs::write(
            d.join("settings.json"),
            serde_json::json!({"hooks": claude}).to_string(),
        )
        .unwrap();
        std::fs::write(
            d.join("hooks.json"),
            serde_json::json!({"hooks": codex}).to_string(),
        )
        .unwrap();
        d
    })
}

/// Переменные окружения хука для замеров времени ([`legacy_budget_ms`]): `CLAUDE_CONFIG_DIR`
/// и `CODEX_HOME` → [`legacy_hook_dir`].
pub fn legacy_hook_env() -> [(&'static str, &'static PathBuf); 2] {
    let d = legacy_hook_dir();
    [("CLAUDE_CONFIG_DIR", d), ("CODEX_HOME", d)]
}

/// Начало строки дайджеста «сроки хуков у агента старые» (M8.7 §2.2): её даёт `session-start`
/// со сроками [`legacy_hook_env`] (ниже «пола» клиента, M8.9 T10).
pub const HOOKS_STALE: &str = "ZeroAIMemory: сроки хуков ZeroAIMemory у агента старые";

/// Начало строки дайджеста «сроки хуков подняты» (M8.9 T12): `session-start` поднял сроки наших
/// хуков в файлах, которые правит `zam init`.
pub const HOOKS_RAISED: &str = "ZeroAIMemory: сроки хуков ZeroAIMemory подняты в ";

/// Сообщение человеку у Claude Code о поднятых сроках (M8.9 T12).
pub const HOOKS_RAISED_NOTE: &str =
    "ZeroAIMemory: сроки хуков обновлены — действуют со следующей сессии";

/// Метка копии автоподъёма (M8.9 T12): UTC `YYYYMMDDTHHMMSSZ`, возможно с `-N` (вторая копия за
/// ту же секунду).
pub fn is_copy_stamp(s: &str) -> bool {
    let st = s.split('-').next().unwrap_or("");
    let b = st.as_bytes();
    b.len() == 16
        && b[8] == b'T'
        && b[15] == b'Z'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
}

/// Строка дайджеста «подняты» (M8.9 T12, раунд правок 1, I2) для одного файла проекта `file` с
/// копией в кэше проекта: `.zeroaimemory/cache/backups/<copy><метка>` (`copy` —
/// `claude-settings.json.`).
pub fn is_raised_line(line: &str, file: &str, copy: &str) -> bool {
    let head = format!("{HOOKS_RAISED}{file} (прежние — .zeroaimemory/cache/backups/{copy}");
    line.strip_prefix(head.as_str())
        .and_then(|r| r.strip_suffix("); действуют со следующей сессии агента."))
        .is_some_and(is_copy_stamp)
}

/// Копии автоподъёма в кэше проекта `repo` с началом имени `copy`, по имени.
pub fn backups(repo: &Path, copy: &str) -> Vec<PathBuf> {
    let dir = repo.join(".zeroaimemory/cache/backups");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(copy))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Текст дайджеста без первых строк о сроках хуков — [`HOOKS_STALE`] (замеры со сроками
/// [`legacy_hook_env`]) и [`HOOKS_RAISED`] (M8.9 T12).
pub fn without_hooks_stale(text: &str) -> &str {
    let mut text = text;
    while text.starts_with(HOOKS_STALE) || text.starts_with(HOOKS_RAISED) {
        text = text.split_once('\n').map_or("", |(_, r)| r);
    }
    text
}

/// Потолки поиска файлов проекта для дочернего `zam`: `target/` репозитория и
/// `CARGO_TARGET_TMPDIR` (каталог сборки может лежать вне `target/`).
pub fn ceilings() -> std::ffi::OsString {
    std::env::join_paths([
        repo_root().join("target"),
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
    ])
    .unwrap()
}

/// Каталог теста с маркером проекта уровнем выше (см. модуль); пересоздаётся.
pub fn sandbox(prefix: &str, name: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{prefix}-{name}"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(
        base.join(".git"),
        "gitdir: ./zam-test-no-repo
",
    )
    .unwrap();
    let d = base.join("w");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Корень репозитория ZeroAIMemory.
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Что тесты не должны оставлять в корне репозитория (инцидент полного прогона задачи 8).
pub const REPO_LITTER: [&str; 6] = [
    ".zeroaimemory",
    "CLAUDE.md",
    "AGENTS.md",
    ".mcp.json",
    ".codex",
    ".claude/settings.json",
];

/// Запрос, принятый заглушкой: метод, путь, тело (JSON или `Null`).
pub type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

/// Ответ заглушки на запрос `(метод, путь, номер запроса с этим путём с 0)`: статус, тело,
/// задержка.
pub type Reply =
    dyn Fn(&str, &str, usize) -> (u16, &'static str, std::time::Duration) + Send + Sync + 'static;

/// Заглушка HTTP в фоновом потоке: на любой запрос — `status` с телом `body` (JSON) после
/// задержки `delay` (запрос сначала читается целиком); принятые запросы — в [`Seen`].
pub fn stub(status: u16, body: &'static str, delay: std::time::Duration) -> (String, Seen) {
    stub_with(std::sync::Arc::new(move |_: &str, _: &str, _: usize| {
        (status, body, delay)
    }))
}

/// Заглушка с ответом по запросу ([`Reply`]): например, ошибка на второй пачке.
pub fn stub_with(reply: std::sync::Arc<Reply>) -> (String, Seen) {
    stub_body(std::sync::Arc::new(
        move |m: &str, p: &str, n: usize, _: &serde_json::Value| {
            let (status, body, delay) = reply(m, p, n);
            (status, body.to_string(), delay)
        },
    ))
}

/// Ответ заглушки по запросу и его телу ([`stub_body`]): статус, тело, задержка.
pub type BodyReply = dyn Fn(&str, &str, usize, &serde_json::Value) -> (u16, String, std::time::Duration)
    + Send
    + Sync
    + 'static;

/// Заглушка с ответом и по телу запроса ([`BodyReply`]): например, 400 старого сервера только
/// на `POST /sessions {holdout}`, а регистрация той же сессии — 201 (M6 §12).
pub fn stub_body(reply: std::sync::Arc<BodyReply>) -> (String, Seen) {
    stub_typed(reply, "application/json")
}

/// Заглушка, отвечающая Markdown (`text/markdown`, без заголовков сверх обычных) — как
/// `POST /search` с `format: "md"` сервера до 0.0.13-m6.6 (без `X-Zam-Omitted`).
pub fn stub_markdown(body: &'static str) -> (String, Seen) {
    stub_typed(
        std::sync::Arc::new(move |_: &str, _: &str, _: usize, _: &serde_json::Value| {
            (200, body.to_string(), std::time::Duration::ZERO)
        }),
        "text/markdown; charset=utf-8",
    )
}

/// [`stub_body`] с типом тела ответа `content_type`.
fn stub_typed(reply: std::sync::Arc<BodyReply>, content_type: &'static str) -> (String, Seen) {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen: Seen = Default::default();
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            let s3 = s2.clone();
            let reply = reply.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let mut parts = line.split_whitespace();
                let (m, p) = (
                    parts.next().unwrap_or("").to_string(),
                    parts.next().unwrap_or("").to_string(),
                );
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut b = vec![0u8; len];
                let _ = r.read_exact(&mut b);
                let v = serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null);
                let (status, body, delay) = {
                    let mut s = s3.lock().unwrap();
                    let n = s.iter().filter(|(_, q, _)| *q == p).count();
                    let out = reply(&m, &p, n, &v);
                    s.push((m.clone(), p.clone(), v));
                    out
                };
                std::thread::sleep(delay);
                let mut c = conn;
                let _ = write!(
                    c,
                    "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (url, seen)
}

/// Умолчания сервера тестов, собранного в процессе (`..common::server_defaults()`): без ночной
/// проверки (M7.3, решение 67 — как `zam-server` `common::cfg_in`): умолчание `check =
/// "nightly"` в 04:30 UTC запускало бы её в любом тестовом сервере в окне; без проверки выпусков
/// на GitHub (M8.9 §4) — сервер тестов в сеть не ходит.
pub fn server_defaults() -> zam_server::config::ServerConfig {
    let mut c = zam_server::config::ServerConfig::default();
    c.works.check = zam_server::config::CheckMode::Off;
    c.update.check = false;
    c
}

/// Предел загрузки `zam update` в этой сборке, байт — зеркало `zam-cli` `cmd::update::DOWNLOAD_MAX`
/// (бинарный крейт тестам не виден): 64 МиБ в выпуске, 256 МиБ с `debug_assertions` (решение
/// контроллера, ревью T6 M8.9; тесты и `zam` собираются одним профилем). Расхождение с настоящим
/// ловит `tests/update.rs` `update_keeps_old_on_bad_sum_or_version`: загрузка на 1 МиБ больше
/// зеркала и причина с его размером в МиБ.
pub const DOWNLOAD_MAX: u64 = if cfg!(debug_assertions) { 256 } else { 64 } * 1024 * 1024;

/// Раздаваемый тестами `zam update` файл (`bytes` — тестовый `zam`) не больше [`DOWNLOAD_MAX`]:
/// иначе тест упал бы на пределе загрузки, а не на проверяемом — ясным сообщением сразу.
pub fn assert_downloadable(bytes: &[u8]) {
    let n = bytes.len() as u64;
    assert!(
        n <= DOWNLOAD_MAX,
        "тестовый zam — {n} байт ({} МиБ), больше предела загрузки zam update {} МиБ этой сборки \
         (DOWNLOAD_MAX, crates/zam-cli/src/cmd/update/mod.rs, и зеркало в tests/common): zam \
         update откажет «файл zam на сервере больше …» — поднять предел отладочной сборки или \
         уменьшить бинарник",
        n >> 20,
        DOWNLOAD_MAX >> 20
    );
}

/// Бинарник `zam-server` из каталога сборки — рабочий процесс разбора документов (M5). Нет его —
/// `None` с `SKIP <test>` в stderr; в CI и с `ZAM_REQUIRE_ML` пропуск недопустим (как
/// `common::ml::have` у `zam-server`).
pub fn docs_worker(test: &str) -> Option<PathBuf> {
    let worker = assert_cmd::cargo::cargo_bin("zam-server");
    if worker.is_file() {
        return Some(worker);
    }
    assert!(
        std::env::var_os("ZAM_REQUIRE_ML").is_none() && std::env::var_os("CI").is_none(),
        "нет {}: соберите cargo build -p zam-server (или cargo test --workspace)",
        worker.display()
    );
    eprintln!("SKIP {test}: нет {}", worker.display());
    None
}

/// Сервер с разбором документов на 127.0.0.1:0 в фоновом потоке (данные — `data`, рабочий
/// процесс — `worker`); адрес и первый токен администратора.
pub fn docs_server(data: PathBuf, worker: PathBuf) -> (String, String) {
    use zam_server::build;
    use zam_server::config::ServerConfig;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut cfg = ServerConfig {
                data_dir: data,
                ..server_defaults()
            };
            cfg.docs.worker_program = Some(worker);
            let (app, _st, rep) = build(cfg, Some("pw".into())).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tx.send((url, rep.initial_token.unwrap())).unwrap();
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    rx.recv().unwrap()
}

/// Копия `cmd::hook::session_start::holdout_pick` (M6 §12; `zam` — только бинарник): сессия `id`
/// в контрольной группе A/B при доле `p`. Совпадение закреплено значениями `PINNED_HOLDOUT`
/// юнит-теста `holdout_pick_share_and_determinism` и тестом `hooks::holdout_pick_copy_pinned`.
pub fn holdout_pick(id: &str, p: f64) -> bool {
    if p <= 0.0 {
        return false;
    }
    let mut h = blake3::Hasher::new();
    h.update(b"zam-holdout-v1\0");
    h.update(id.as_bytes());
    let b = h.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&b.as_bytes()[..8]);
    (u64::from_le_bytes(first) as f64 / 18_446_744_073_709_551_616.0) < p
}

/// Первая сессия `<prefix>-<n>` в контрольной группе (`in_group`) или вне её при `p`.
pub fn holdout_session(prefix: &str, p: f64, in_group: bool) -> String {
    (0..10_000)
        .map(|i| format!("{prefix}-{i}"))
        .find(|s| holdout_pick(s, p) == in_group)
        .expect("сессия группы")
}

/// Времена одного вызова `zam hook …` ([`hook_timed`]).
///
/// - `outer` — процесс целиком глазами теста: запуск exe, работа хука, выход. Это то, что ждёт
///   агент; задержку, общую для любого вызова `zam hook`, видно только здесь.
/// - `inner` — время внутри процесса от его старта до конца вывода (от того же момента
///   отсчитывается бюджет хука, §10.3) — тестовый канал `ZAM_TEST_HOOK_TIMING`. Есть в отладочной
///   сборке и в сборке с фичей `test-hooks`; в release без фичи — `None`.
#[derive(Debug, Clone, Copy)]
pub struct HookTimes {
    pub outer: std::time::Duration,
    pub inner: Option<std::time::Duration>,
}

impl HookTimes {
    /// Время хука для сверки с бюджетом: внутри процесса, а где канала нет — процесс целиком (оно
    /// не меньше).
    pub fn hook(&self) -> std::time::Duration {
        self.inner.unwrap_or(self.outer)
    }

    /// Запуск и выход процесса (вне бюджета хука); без канала времени — `None`.
    pub fn launch(&self) -> Option<std::time::Duration> {
        self.inner.map(|i| self.outer.saturating_sub(i))
    }
}

/// Запуск готовой команды `zam hook <kind> …` с замером ([`HookTimes`]). Файл канала времени —
/// свой на вызов, в каталоге тестов сборки. В отладочной сборке канал обязан сработать (иначе
/// проверки времени молча вернулись бы к времени процесса целиком).
pub fn hook_timed(mut c: Command, kind: &str) -> (std::process::Output, HookTimes) {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hook-timing");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{}-{n}.txt", std::process::id()));
    let _ = std::fs::remove_file(&file);
    c.env("ZAM_TEST_HOOK_TIMING", &file);
    let t = std::time::Instant::now();
    let o = c.output().unwrap();
    let outer = t.elapsed();
    let inner = std::fs::read_to_string(&file)
        .ok()
        .and_then(|s| {
            let (k, us) = s.lines().last()?.split_once(' ')?;
            (k == kind).then(|| us.trim().parse().ok()).flatten()
        })
        .map(std::time::Duration::from_micros);
    let _ = std::fs::remove_file(&file);
    assert!(
        inner.is_some() || !cfg!(debug_assertions) || !o.status.success(),
        "хук {kind} не записал время в {}",
        file.display()
    );
    (o, HookTimes { outer, inner })
}

/// Сводка серии замеров для журнала: `n`, минимум, p50, p90, p95, максимум, мс.
pub fn stats(v: &[std::time::Duration]) -> String {
    if v.is_empty() {
        return "n=0".into();
    }
    let mut s = v.to_vec();
    s.sort();
    let q = |p: usize| s[(s.len() * p).div_ceil(100).max(1) - 1].as_secs_f64() * 1000.0;
    format!(
        "n={} min={:.1} p50={:.1} p90={:.1} p95={:.1} max={:.1}",
        s.len(),
        s[0].as_secs_f64() * 1000.0,
        q(50),
        q(90),
        q(95),
        s[s.len() - 1].as_secs_f64() * 1000.0
    )
}

/// Квантиль серии (ближайший ранг), `p` — проценты.
pub fn quantile(v: &[std::time::Duration], p: usize) -> std::time::Duration {
    let mut s = v.to_vec();
    s.sort();
    s[(s.len() * p).div_ceil(100).max(1) - 1]
}
