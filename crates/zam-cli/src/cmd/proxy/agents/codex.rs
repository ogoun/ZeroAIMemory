//! Codex (M9.1 §4.1): `openai_base_url` в `<CODEX_HOME | ~/.codex>/config.toml` (`toml_edit`:
//! оформление, BOM и CRLF файла сохраняются).
//!
//! - Адрес: `http://127.0.0.1:<порт>/k/<ключ>/codex/backend-api/codex` при входе ChatGPT (штатные
//!   маршруты подписки Codex включает только с таким окончанием), иначе `…/codex/v1`. Свой
//!   `openai_base_url` пользователя — вышестоящий `upstream`, окончание — по нему; без него вид
//!   входа — по выводу `codex login status` ([`chatgpt_login`]) **[решение исполнителя M9.1]**.
//! - `codex` — из `ZAM_CODEX_BIN` (тесты и нестандартная установка), иначе из `PATH` (на Windows
//!   с `PATHEXT`: `codex.cmd` npm). Вывод (stdout и stderr, срок 10 с) не печатается и не
//!   пишется: при входе по ключу там часть ключа; ищется только строка «Logged in using ChatGPT».
//!   `auth.json` не читается.
//! - Прокси Codex ([`check_proxy`]): `CODEX_HOME/.env` перекрывает окружение. Прокси из `.env`,
//!   чей `NO_PROXY` не пропускает `127.0.0.1` мимо прокси, — ошибка с подсказкой строки для
//!   `.env` (файл с секретами zam не правит); такой прокси только из окружения — предупреждение.
//!   Значения прокси не выводятся и не пишутся.
//! - Свой `model_provider` (не `openai`) — предупреждение: `openai_base_url` на него не действует.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::super::agents_file::AgentEntry;
use super::super::net;
use super::{Change, Ctx, WARN, clean_url, prior, set_str, toml_doc};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::init::merge::{toml_join, toml_split};

/// Ключ адреса API модели.
const KEY: &str = "openai_base_url";
/// Переменная пути к исполняемому `codex`.
pub const CODEX_BIN_ENV: &str = "ZAM_CODEX_BIN";
/// Строка вывода `codex login status` при входе ChatGPT (`cli/src/login.rs`).
const CHATGPT_LINE: &str = "Logged in using ChatGPT";
/// Срок `codex login status`.
const STATUS_WAIT: Duration = Duration::from_secs(10);
/// Сколько вывода `codex login status` держать для поиска строки, байт.
const OUT_MAX: usize = 64 * 1024;
/// Ключи прокси в `.env`.
const PROXY_KEYS: [&str; 3] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"];

/// План включения Codex (см. модуль): файл `path` с текстом `old` (`None` — нет файла), запись
/// агента `prev`.
pub fn plan(
    ctx: &Ctx,
    prev: Option<&AgentEntry>,
    path: &Path,
    old: Option<&str>,
) -> Result<Change, CliError> {
    let mut notes = Vec::new();
    check_proxy(ctx, &mut notes)?;
    let (bom, body, crlf) = toml_split(old.unwrap_or(""));
    let mut doc = toml_doc(path, body)?;
    let cur = doc.get(KEY).and_then(|i| i.as_str()).map(str::to_string);
    let was = prior(prev, KEY, cur.as_deref(), clean_url);
    let upstream = was
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string);
    let backend = match &upstream {
        Some(u) => u.trim_end_matches('/').ends_with("/backend-api/codex"),
        None => chatgpt_login()?,
    };
    let url = format!(
        "{}/codex/{}",
        ctx.base(),
        if backend { "backend-api/codex" } else { "v1" }
    );
    if let Some(p) = doc
        .get("model_provider")
        .and_then(|i| i.as_str())
        .filter(|p| *p != "openai")
    {
        notes.push(format!(
            "{WARN}Codex: выбран свой model_provider ({p}) — openai_base_url на него не действует, \
             его запросы пойдут мимо посредника"
        ));
    }
    match doc.get_mut(KEY) {
        Some(item) => set_str(item, &url),
        None => {
            doc.insert(KEY, toml_edit::value(url.as_str()));
        }
    }
    Ok(Change {
        text: toml_join(bom, &doc, crlf),
        saved: BTreeMap::from([(KEY.to_string(), was)]),
        before: BTreeMap::from([(KEY.to_string(), cur)]),
        ours: BTreeMap::from([(KEY.to_string(), url)]),
        upstream,
        kimi_hosts: BTreeMap::new(),
        notes,
    })
}

/// Прокси Codex на пути к посреднику (см. модуль): прокси из `.env` без петли в `NO_PROXY` —
/// ошибка; из окружения — предупреждение в `notes`. Ни значений, ни содержимого файла в тексте.
fn check_proxy(ctx: &Ctx, notes: &mut Vec<String>) -> Result<(), CliError> {
    let dotenv = net::agent_dir(Agent::Codex, ctx.home, &ctx.env).join(".env");
    let file = match net::read_source(Agent::Codex, &dotenv) {
        Ok(pairs) => pairs.unwrap_or_default(),
        Err(why) => {
            notes.push(format!(
                "{WARN}Codex: {} не читается ({why}) — прокси Codex не проверен",
                dotenv.display()
            ));
            Vec::new()
        }
    };
    if !net::loopback_via_proxy(&net::agent_net(Agent::Codex, ctx.home, &ctx.env), ctx.port) {
        return Ok(());
    }
    let in_file = file
        .iter()
        .any(|(k, v)| !v.trim().is_empty() && PROXY_KEYS.iter().any(|n| k.eq_ignore_ascii_case(n)));
    if in_file {
        return Err(CliError::config(format!(
            "Codex: прокси из {p} не пропустит запросы к посреднику на 127.0.0.1 — добавьте в {p} \
             строку NO_PROXY=127.0.0.1,localhost (zam этот файл не правит: в нём секреты)",
            p = dotenv.display()
        )));
    }
    notes.push(format!(
        "{WARN}Codex: в окружении задан прокси, а NO_PROXY не пропускает 127.0.0.1 — Codex, \
         запущенный из этого окружения, пойдёт к посреднику через прокси; добавьте \
         127.0.0.1,localhost в NO_PROXY"
    ));
    Ok(())
}

/// Исполняемый `codex`: `ZAM_CODEX_BIN` (непустая), иначе первый в `PATH` (на Windows — с
/// расширениями `PATHEXT`, на Unix — исполняемый файл).
fn codex_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(CODEX_BIN_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).find_map(|dir| {
        exts.iter()
            .map(|ext| dir.join(format!("codex{ext}")))
            .find(|p| runnable(p))
    })
}

/// Файл `p` можно запустить: обычный файл (на Unix — с битом исполнения).
fn runnable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// Вход Codex по подписке ChatGPT: в выводе `codex login status` есть строка
/// «Logged in using ChatGPT» (иначе — вход по ключу API или его нет: окончание `/v1`). `codex`
/// не найден, не запускается или не ответил за 10 с — ошибка.
pub fn chatgpt_login() -> Result<bool, CliError> {
    let bin = codex_bin().ok_or_else(|| {
        CliError::config(format!(
            "Codex: команда codex не найдена в PATH — вид входа (ChatGPT или ключ API) не \
             определить; путь к ней — переменная {CODEX_BIN_ENV}"
        ))
    })?;
    let out = status_output(&bin)?;
    Ok(out.lines().any(|l| l.contains(CHATGPT_LINE)))
}

/// Вывод `<bin> login status` (stdout и stderr одним каналом, первые [`OUT_MAX`] байт) без окна
/// консоли и ввода; срок [`STATUS_WAIT`] — процесс убивается, ошибка. Вывод никуда не уходит.
fn status_output(bin: &Path) -> Result<String, CliError> {
    let spawn_err = |e: std::io::Error| {
        CliError::config(format!(
            "Codex: не запускается {} ({:?}) — вид входа не определить",
            bin.display(),
            e.kind()
        ))
    };
    let (mut reader, writer) = std::io::pipe().map_err(spawn_err)?;
    let child = {
        let mut cmd = Command::new(bin);
        cmd.args(["login", "status"])
            .stdin(Stdio::null())
            .stdout(writer.try_clone().map_err(spawn_err)?)
            .stderr(writer);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn()
        // `cmd` с концами канала для записи закрывается здесь: иначе чтение не дождётся конца
    };
    let mut child = child.map_err(spawn_err)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = OUT_MAX.saturating_sub(buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..room]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(buf);
    });
    let until = Instant::now() + STATUS_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CliError::config(format!(
                    "Codex: {} login status не ответил за {} с — вид входа не определить",
                    bin.display(),
                    STATUS_WAIT.as_secs()
                )));
            }
        }
    }
    // внук, унаследовавший канал, держал бы его открытым: ждём не дольше остатка срока
    let left = until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(500));
    let buf = rx.recv_timeout(left).unwrap_or_default();
    Ok(String::from_utf8_lossy(&buf).into_owned())
}
