//! Codex (M9.1 §4.1): `openai_base_url` в `<CODEX_HOME | ~/.codex>/config.toml` (`toml_edit`:
//! оформление, BOM и CRLF файла сохраняются).
//!
//! - Адрес: `http://127.0.0.1:<порт>/k/<ключ>/codex/backend-api/codex` при входе ChatGPT (штатные
//!   маршруты подписки Codex включает только с таким окончанием), иначе `…/codex/v1`. Свой
//!   `openai_base_url` пользователя — вышестоящий `upstream`, окончание — по нему; без него вид
//!   входа — по выводу `codex login status` ([`login`], [`Login`]) **[решение исполнителя M9.1]**.
//! - Вид входа определяется до блокировки `agents.lock` ([`login_for`]): `codex` отвечает до 10 с
//!   (рецензия задачи 9, M2). Повтор включения другого агента (смена порта или ключа) берёт вид
//!   входа из прежнего адреса посредника, `codex` не запускает **[решение исполнителя M9.1]**.
//! - Вход не найден («Not logged in» и прочий вывод без «Logged in») — окончание `/v1` и
//!   предупреждение: войти в Codex и повторить `zam proxy enable codex` (рецензия задачи 9, M5).
//! - `codex` — из `ZAM_CODEX_BIN` (тесты и нестандартная установка), иначе из `PATH` (на Windows
//!   с `PATHEXT`: `codex.cmd` npm). Вывод (stdout и stderr, срок 10 с) не печатается и не
//!   пишется: при входе по ключу там часть ключа; ищутся только строки «Logged in using ChatGPT»
//!   и «Logged in». Вывод не дочитан в срок, канал чтения закрыт или чтение прервано сбоем
//!   посреди вывода — ошибка без вывода `codex` (рецензия задачи 9, I3; раунд 2 — **[решение
//!   контроллера M9.1]**). `auth.json` не читается.
//! - Прокси Codex ([`check_proxy`]): `.env` каталога правимого `config.toml` (у включённого —
//!   записанного в `agents.json`, а не по текущему `CODEX_HOME`) перекрывает окружение. Прокси из
//!   `.env`, чей `NO_PROXY` не пропускает `127.0.0.1` мимо прокси, — ошибка с подсказкой строки
//!   для `.env` (файл с секретами zam не правит); такой прокси только из окружения —
//!   предупреждение. Значения прокси не выводятся и не пишутся.
//! - Свой `model_provider` (не `openai`) — предупреждение: `openai_base_url` на него не действует.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zam_core::CODEX_BIN_ENV;

use super::super::agents_file::AgentEntry;
use super::super::net;
use super::super::route::UpstreamKind;
use super::keys::{set_str, toml_doc};
use super::{Change, Ctx, WARN, clean_url, prior};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::init::merge::{toml_join, toml_split};

/// Ключ адреса API модели.
const KEY: &str = "openai_base_url";
/// Строка вывода `codex login status` при входе ChatGPT (`cli/src/login.rs`).
const CHATGPT_LINE: &str = "Logged in using ChatGPT";
/// Начало строки вывода `codex login status` при любом входе.
const LOGGED_IN: &str = "Logged in";
/// Окончание адреса посредника при входе ChatGPT.
const BACKEND_TAIL: &str = "/codex/backend-api/codex";
/// Окончание адреса посредника при входе по ключу API.
const V1_TAIL: &str = "/codex/v1";
/// Срок `codex login status`.
const STATUS_WAIT: Duration = Duration::from_secs(10);
/// Сколько вывода `codex login status` держать для поиска строки, байт.
const OUT_MAX: usize = 64 * 1024;
/// Ключи прокси в `.env`.
const PROXY_KEYS: [&str; 3] = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"];

/// Вид входа Codex (`codex login status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    /// Подписка ChatGPT: окончание `/backend-api/codex`.
    ChatGpt,
    /// Ключ API (и прочие виды входа): окончание `/v1`.
    ApiKey,
    /// Входа нет: окончание `/v1` и предупреждение.
    NotLoggedIn,
}

/// Вышестоящий адрес пользователя из прежнего значения `was` (пустое — как нет).
fn upstream_of(was: Option<&str>) -> Option<String> {
    was.map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string)
}

/// Прежнее значение `openai_base_url` файла с текстом `old` при записи агента `prev`; TOML не
/// разбирается — `Err` (ошибку покажет план).
fn was_of(prev: Option<&AgentEntry>, old: Option<&str>) -> Result<Option<String>, ()> {
    let doc: toml_edit::DocumentMut = toml_split(old.unwrap_or("")).1.parse().map_err(|_| ())?;
    let cur = doc.get(KEY).and_then(|i| i.as_str());
    Ok(prior(prev, KEY, cur, clean_url))
}

/// Вид входа для включения Codex до блокировки `agents.lock` (см. модуль; `prev` и `old` —
/// прочитаны без блокировки): нужен, только если у пользователя нет своего `openai_base_url`;
/// TOML не разбирается — `None` (ошибку покажет план).
pub fn login_for(prev: Option<&AgentEntry>, old: Option<&str>) -> Result<Option<Login>, CliError> {
    match was_of(prev, old) {
        Ok(was) if upstream_of(was.as_deref()).is_none() => login().map(Some),
        _ => Ok(None),
    }
}

/// Маршрут посредника по плану включения `ch`: адрес с окончанием `/codex/backend-api/codex` —
/// вход ChatGPT, иначе `/codex/v1` (проверка прокси Codex при включении, §4.3).
pub(super) fn route_kind(ch: &Change) -> UpstreamKind {
    if ch.ours.get(KEY).is_some_and(|u| u.ends_with(BACKEND_TAIL)) {
        UpstreamKind::CodexBackend
    } else {
        UpstreamKind::CodexV1
    }
}

/// Вид входа по прежнему адресу посредника включённого агента `prev` (повтор включения при смене
/// порта или ключа: `codex` не запускается).
fn login_of(prev: Option<&AgentEntry>) -> Option<Login> {
    let url = prev.filter(|e| e.enabled)?.ours.get(KEY)?;
    if url.ends_with(BACKEND_TAIL) {
        Some(Login::ChatGpt)
    } else if url.ends_with(V1_TAIL) {
        Some(Login::ApiKey)
    } else {
        None
    }
}

/// План включения Codex (см. модуль): файл `path` с текстом `old` (`None` — нет файла), запись
/// агента `prev`, вид входа `login` (определён до блокировки; `None` — по прежнему адресу
/// посредника, а нет его — `codex login status` сейчас).
pub fn plan(
    ctx: &Ctx,
    prev: Option<&AgentEntry>,
    path: &Path,
    old: Option<&str>,
    login: Option<Login>,
) -> Result<Change, CliError> {
    let mut notes = Vec::new();
    check_proxy(ctx, path.parent().unwrap_or(Path::new(".")), &mut notes)?;
    let (bom, body, crlf) = toml_split(old.unwrap_or(""));
    let mut doc = toml_doc(path, body)?;
    let cur = doc.get(KEY).and_then(|i| i.as_str()).map(str::to_string);
    let was = prior(prev, KEY, cur.as_deref(), clean_url);
    let upstream = upstream_of(was.as_deref());
    let backend = match &upstream {
        Some(u) => u.trim_end_matches('/').ends_with("/backend-api/codex"),
        None => {
            // вид входа до блокировки; повтор при смене порта или ключа — по прежнему адресу;
            // нет обоих (файл изменился между проверкой до блокировки и планом — редкий случай)
            // — `codex` под блокировкой
            let login = match login.or_else(|| login_of(prev)) {
                Some(l) => l,
                None => self::login()?,
            };
            if login == Login::NotLoggedIn {
                notes.push(format!(
                    "{WARN}Codex: вход не найден (codex login status) — адрес посредника с \
                     окончанием /v1; войдите в Codex и повторите zam proxy enable codex"
                ));
            }
            login == Login::ChatGpt
        }
    };
    let url = format!(
        "{}{}",
        ctx.base(),
        if backend { BACKEND_TAIL } else { V1_TAIL }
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

/// Прокси Codex на пути к посреднику (см. модуль): `.env` каталога настроек `dir` (того, где
/// правится `config.toml`), прокси из него без петли в `NO_PROXY` — ошибка; из окружения —
/// предупреждение в `notes`. Ни значений, ни содержимого файла в тексте.
fn check_proxy(ctx: &Ctx, dir: &Path, notes: &mut Vec<String>) -> Result<(), CliError> {
    let dotenv = dir.join(".env");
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
    if !net::loopback_via_proxy(&net::agent_net_in(Agent::Codex, dir, &ctx.env), ctx.port) {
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

/// Вид входа по выводу `codex login status` `out` (см. модуль).
fn login_kind(out: &str) -> Login {
    if out.lines().any(|l| l.contains(CHATGPT_LINE)) {
        Login::ChatGpt
    } else if out.lines().any(|l| l.trim_start().starts_with(LOGGED_IN)) {
        Login::ApiKey
    } else {
        Login::NotLoggedIn
    }
}

/// Вид входа Codex по выводу `codex login status` (см. модуль). `codex` не найден, не
/// запускается, не ответил за 10 с или вывод не дочитан — ошибка.
pub fn login() -> Result<Login, CliError> {
    let bin = codex_bin().ok_or_else(|| {
        CliError::config(format!(
            "Codex: команда codex не найдена в PATH — вид входа (ChatGPT или ключ API) не \
             определить; путь к ней — переменная {CODEX_BIN_ENV}"
        ))
    })?;
    Ok(login_kind(&status_output(&bin)?))
}

/// Вывод `<bin> login status` (stdout и stderr одним каналом, первые [`OUT_MAX`] байт) без окна
/// консоли и ввода; срок [`STATUS_WAIT`] — всё дерево процесса убивается (Windows — job object,
/// Unix — отдельная группа процессов), ошибка. Вывод никуда не уходит.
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
        let mut wrapped = process_wrap::std::CommandWrap::from(cmd);
        #[cfg(windows)]
        {
            use process_wrap::std::{CreationFlags, JobObject};
            use windows::Win32::System::Threading::PROCESS_CREATION_FLAGS;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            wrapped.wrap(CreationFlags(PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW)));
            wrapped.wrap(JobObject);
        }
        #[cfg(unix)]
        wrapped.wrap(process_wrap::std::ProcessGroup::leader());
        wrapped.spawn()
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
                // сбой посреди вывода — не «входа нет», а вид входа не определить
                Err(e) => {
                    let _ = tx.send(Err(e.kind()));
                    return;
                }
            }
        }
        let _ = tx.send(Ok(buf));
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
    let why = match rx.recv_timeout(left) {
        Ok(Ok(buf)) => return Ok(String::from_utf8_lossy(&buf).into_owned()),
        Ok(Err(kind)) => format!(
            "чтение вывода {} login status прервано ({kind:?})",
            bin.display()
        ),
        Err(mpsc::RecvTimeoutError::Timeout) => format!(
            "вывод {} login status не дочитан за {} с (канал держит дочерний процесс)",
            bin.display(),
            STATUS_WAIT.as_secs()
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            format!("чтение вывода {} login status прервано", bin.display())
        }
    };
    Err(CliError::config(format!(
        "Codex: вид входа Codex не определить: {why} — проверьте codex login status и повторите; \
         путь к codex — переменная {CODEX_BIN_ENV}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Вид входа: строка ChatGPT, иной вход («Logged in using an API key»), нет входа.
    #[test]
    fn login_kind_lines() {
        assert_eq!(login_kind("Logged in using ChatGPT\n"), Login::ChatGpt);
        assert_eq!(
            login_kind("Logged in using an API key - sk-***\n"),
            Login::ApiKey
        );
        assert_eq!(login_kind("Not logged in\n"), Login::NotLoggedIn);
        assert_eq!(login_kind(""), Login::NotLoggedIn);
    }

    /// Вид входа по прежнему адресу посредника: только у включённого агента.
    #[test]
    fn login_from_previous_url() {
        let k = "0123456789abcdef0123456789abcdef";
        let mut e = AgentEntry {
            enabled: true,
            ..Default::default()
        };
        e.ours.insert(
            KEY.into(),
            format!("http://127.0.0.1:7811/k/{k}{BACKEND_TAIL}"),
        );
        assert_eq!(login_of(Some(&e)), Some(Login::ChatGpt));
        e.ours
            .insert(KEY.into(), format!("http://127.0.0.1:7811/k/{k}{V1_TAIL}"));
        assert_eq!(login_of(Some(&e)), Some(Login::ApiKey));
        e.enabled = false;
        assert_eq!(login_of(Some(&e)), None);
        assert_eq!(login_of(None), None);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn status_timeout_kills_process_tree() {
        let base =
            std::env::temp_dir().join(format!("zam-codex-status-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let pid_file = base.join("child.pid");
        #[cfg(windows)]
        let script = {
            let path = base.join("status.cmd");
            let text = format!(
                "@echo off\r\npowershell -NoProfile -Command \"$p = Start-Process -FilePath \
                 'powershell.exe' -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 60' \
                 -PassThru; [IO.File]::WriteAllText('{}', [string]$p.Id); Start-Sleep -Seconds \
                 60\"\r\n",
                pid_file.display()
            );
            std::fs::write(&path, text).unwrap();
            path
        };
        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let path = base.join("status.sh");
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
                    pid_file.display()
                ),
            )
            .unwrap();
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&path, permissions).unwrap();
            path
        };
        let error = status_output(&script).unwrap_err();
        assert!(error.msg.contains("не ответил"), "{}", error.msg);
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(
                Instant::now() < deadline,
                "pid дочернего процесса не записан"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        for _ in 0..100 {
            if crate::cmd::hook::procs::probe(pid).is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("дочерний процесс {pid} пережил тайм-аут status_output");
    }
}
