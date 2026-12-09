//! Claude Code (M9.1 §4.1): ключи `env` в `<CLAUDE_CONFIG_DIR | ~/.claude>/settings.json`.
//! Правка — деревом JSON с порядком ключей файла (`init::merge::json_text`: отступ, BOM и CRLF
//! файла сохраняются).
//!
//! - `ANTHROPIC_BASE_URL` = `http://127.0.0.1:<порт>/k/<ключ>/claude`. Свой адрес пользователя
//!   — вышестоящий `upstream` посредника: из `env` настроек, а если там ключа нет — из окружения
//!   `enable` (`env` настроек теперь перекрывает окружение; предупреждение без значения)
//!   **[решение исполнителя M9.1]**.
//! - `CLAUDE_CODE_GATEWAY_HINT_HEADERS` = `"1"`.
//! - **`NO_PROXY` [решение контроллера M9.1]**: добавка `127.0.0.1,localhost` попадает в ключ,
//!   который Claude Code читает на деле: `no_proxy` раньше `NO_PROXY`, `env` настроек перекрывает
//!   окружение, а на Linux `no_proxy` оболочки затенил бы один наш `NO_PROXY`. Поэтому пишутся
//!   оба ключа:
//!   - `no_proxy` = добавка к `prior(no_proxy)`, а если его нет — к `prior(NO_PROXY)`;
//!   - `NO_PROXY` = добавка к `prior(NO_PROXY)`, а если его нет — к `prior(no_proxy)`;
//!   - `prior(K)` — значение `env[K]` настроек до включения (имя — как у `std::env::var`: на
//!     Windows без учёта регистра; ключ есть, пусть пустой, — окружение не смотрится), иначе
//!     окружение процесса `enable`; пустое — как нет;
//!   - добавка — недостающие `127.0.0.1` и `localhost` в конце списка.
//!
//!   Так каждый читатель (Claude Code, undici и curl — сначала строчный ключ, Go — сначала
//!   заглавный) видит свой прежний список и петлю: исключения пользователя не теряются ни из
//!   настроек, ни из окружения. Окружение берётся на момент `enable` (смена в оболочке — повтор
//!   `zam proxy enable claude`). В `saved` — значения ключей файла до включения (`None` — ключа не
//!   было), в `ours` — записанные; посредник берёт `NO_PROXY` Claude Code без добавки
//!   (`net::ClaudeUndo`).
use std::collections::BTreeMap;
use std::path::Path;

use super::super::agents_file::AgentEntry;
use super::super::net::env_var;
use super::keys::{Keys, revert_keys};
use super::{Change, Ctx, WARN, clean_url, is_loop_url, prior};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::init::merge::{MergeError, json_text};
use crate::cmd::init::ojson::J;

/// Адрес API модели.
pub const BASE_URL: &str = "ANTHROPIC_BASE_URL";
/// Заголовки-подсказки шлюза.
const HINT: &str = "CLAUDE_CODE_GATEWAY_HINT_HEADERS";
/// Ключи исключений прокси (порядок записи новых).
const NO_PROXY_KEYS: [&str; 2] = ["no_proxy", "NO_PROXY"];

/// Ключ `saved`/`ours` переменной `name` объекта `env`.
fn env_key(name: &str) -> String {
    format!("env.{name}")
}

/// Адрес `v` ведёт на посредник по записи Claude Code `e` в `agents.json`: это наш
/// `ANTHROPIC_BASE_URL` (`ours`), а без него — любой адрес посредника ([`is_loop_url`]). Написание
/// не в счёт ([`url_form`]): схема и хост — без учёта регистра, `localhost` — то же, что
/// `127.0.0.1`, порт по умолчанию, пробелы по краям и `/` в конце (хук `session-start`: свой адрес
/// проекта, M9.1 §4.1; решение контроллера M9.1 i:01M9BM7MK4EZHS44K8J039758T).
pub fn leads_here(e: &AgentEntry, v: &str) -> bool {
    let form = |s: &str| url_form(s).unwrap_or_else(|| s.trim().trim_end_matches('/').to_string());
    match e.ours.get(&env_key(BASE_URL)) {
        Some(ours) => form(v) == form(ours),
        None => is_loop_url(&form(v)),
    }
}

/// Адрес `v` одним написанием `схема://хост:порт/путь`: схема и хост — строчными, `localhost` —
/// `127.0.0.1`, порт — явный (у `http` по умолчанию 80, у `https` — 443), путь — как есть, без
/// `/` в конце, запрос — как есть. Не разбирается как абсолютный адрес — `None`.
fn url_form(v: &str) -> Option<String> {
    let uri = v.trim().parse::<ureq::http::Uri>().ok()?;
    let scheme = uri.scheme_str()?.to_ascii_lowercase();
    let mut host = uri.host()?.to_ascii_lowercase();
    if host == "localhost" {
        host = "127.0.0.1".to_string();
    }
    let port = uri.port_u16().or(match scheme.as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    })?;
    let path = uri.path_and_query().map_or("", |p| p.as_str());
    Some(format!(
        "{scheme}://{host}:{port}{}",
        path.trim_end_matches('/')
    ))
}

/// Строковое значение `name` объекта `env` (не строка — как нет).
fn str_of(env: &J, name: &str) -> Option<String> {
    env.get(name).and_then(J::as_str).map(str::to_string)
}

/// Список `NO_PROXY` `list` с недостающими `127.0.0.1` и `localhost` в конце.
pub fn with_loopback(list: Option<&str>) -> String {
    let list = list.unwrap_or("").trim().trim_end_matches(',');
    let has = |h: &str| list.split(',').any(|e| e.trim().eq_ignore_ascii_case(h));
    let mut out = list.to_string();
    for h in ["127.0.0.1", "localhost"] {
        if !has(h) {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(h);
        }
    }
    out
}

/// Ошибка правки `settings.json` `path`.
fn why(path: &Path, e: MergeError) -> CliError {
    CliError::config(match e {
        MergeError::Parse(m) => format!(
            "{}: некорректный JSON ({m}) — исправьте файл, zam его не перезаписывает",
            path.display()
        ),
        MergeError::Apply(m) => format!("{}: {m}", path.display()),
    })
}

/// План включения Claude Code (см. модуль): файл `path` с текстом `old` (`None` — нет файла),
/// запись агента `prev`.
pub fn plan(
    ctx: &Ctx,
    prev: Option<&AgentEntry>,
    path: &Path,
    old: Option<&str>,
) -> Result<Change, CliError> {
    let ours_url = format!("{}/claude", ctx.base());
    let env_url = std::env::var(BASE_URL).ok();
    let mut out = None;
    let text = json_text(old, true, |root| {
        out = Some(edit(root, ctx, prev, &ours_url, env_url.as_deref())?);
        Ok(())
    })
    .map_err(|e| why(path, e))?;
    let mut c = out.ok_or_else(|| why(path, MergeError::Apply("нет правки".into())))?;
    c.text = text;
    Ok(c)
}

/// Правка дерева настроек `root` (см. модуль); `env_url` — `ANTHROPIC_BASE_URL` окружения.
fn edit(
    root: &mut J,
    ctx: &Ctx,
    prev: Option<&AgentEntry>,
    ours_url: &str,
    env_url: Option<&str>,
) -> Result<Change, String> {
    if !matches!(root, J::Obj(_)) {
        return Err("верхний уровень — не объект JSON".into());
    }
    if root.get("env").is_some_and(|e| !matches!(e, J::Obj(_))) {
        return Err("env — не объект JSON".into());
    }
    let env = root.entry_obj("env").ok_or("env — не объект JSON")?;
    let names = [BASE_URL, HINT, NO_PROXY_KEYS[0], NO_PROXY_KEYS[1]];
    let mut saved = BTreeMap::new();
    let mut before_keys = BTreeMap::new();
    for name in names {
        let k = env_key(name);
        let cur = str_of(env, name);
        let was = if name == BASE_URL {
            prior(prev, &k, cur.as_deref(), clean_url)
        } else {
            prior(prev, &k, cur.as_deref(), |v| Some(v.to_string()))
        };
        saved.insert(k.clone(), was);
        before_keys.insert(k, cur);
    }
    // `env` настроек до включения: наши ключи — с прежними значениями (не было — нет)
    let before: Vec<(String, String)> = match &*env {
        J::Obj(p) => p
            .iter()
            .filter_map(|(k, v)| {
                let v = v.as_str()?;
                if names.contains(&k.as_str()) {
                    let was = saved.get(&env_key(k)).cloned().flatten()?;
                    Some((k.clone(), was))
                } else {
                    Some((k.clone(), v.to_string()))
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let prior_list = |name: &str| {
        env_var(&before, name)
            .or_else(|| env_var(&ctx.env, name))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let lower = prior_list(NO_PROXY_KEYS[0]);
    let upper = prior_list(NO_PROXY_KEYS[1]);
    let lower_new = with_loopback(lower.as_deref().or(upper.as_deref()));
    let upper_new = with_loopback(upper.as_deref().or(lower.as_deref()));
    let mut notes = Vec::new();
    let upstream = match saved.get(&env_key(BASE_URL)).cloned().flatten() {
        Some(u) => Some(u.trim().to_string()).filter(|u| !u.is_empty()),
        None => env_url
            .map(str::trim)
            .filter(|u| !u.is_empty() && !is_loop_url(u))
            .map(|u| {
                notes.push(format!(
                    "{WARN}Claude Code: {BASE_URL} из окружения — теперь вышестоящий адрес \
                     посредника; после его смены повторите zam proxy enable claude"
                ));
                u.to_string()
            }),
    };
    let mut ours = BTreeMap::new();
    for (name, v) in [
        (BASE_URL, ours_url.to_string()),
        (HINT, "1".to_string()),
        (NO_PROXY_KEYS[0], lower_new),
        (NO_PROXY_KEYS[1], upper_new),
    ] {
        env.set(name, J::Str(v.clone()));
        ours.insert(env_key(name), v);
    }
    Ok(Change {
        text: String::new(),
        saved,
        before: before_keys,
        ours,
        upstream,
        kimi_hosts: BTreeMap::new(),
        notes,
    })
}

/// Ключи `env` дерева настроек (`env.<имя>`).
struct JsonKeys<'a>(&'a mut J);

impl Keys for JsonKeys<'_> {
    fn get(&self, key: &str) -> Option<String> {
        let name = key.strip_prefix("env.")?;
        str_of(self.0.get("env")?, name)
    }

    fn restore(&mut self, key: &str, saved: Option<&str>) -> bool {
        let Some(name) = key.strip_prefix("env.") else {
            return false;
        };
        let Some(env) = self.0.get_mut("env").filter(|e| matches!(e, J::Obj(_))) else {
            return false;
        };
        match saved {
            Some(v) => env.set(name, J::Str(v.to_string())),
            None => {
                if let J::Obj(p) = env {
                    p.retain(|(k, _)| k != name);
                }
            }
        }
        true
    }
}

/// Возврат ключей `ours` текста `settings.json` `text` по ключам (`zam proxy disable`, файл
/// изменён после включения): новый текст или `None` — ничего не возвращено; строки — в `notes`.
pub fn revert(
    text: &str,
    ours: &BTreeMap<String, String>,
    saved: &BTreeMap<String, Option<String>>,
    notes: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let mut changed = false;
    let new = json_text(Some(text), true, |root| {
        changed = revert_keys(Agent::Claude, &mut JsonKeys(root), ours, saved, notes);
        Ok(())
    })
    .map_err(|e| match e {
        MergeError::Parse(m) => format!("некорректный JSON ({m})"),
        MergeError::Apply(m) => m,
    })?;
    Ok(changed.then_some(new))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Решение контроллера M9.1 i:01M9BM7MK4EZHS44K8J039758T: адрес посредника в другом написании
    /// (регистр схемы и хоста, `localhost`, `/` в конце, пробелы) — наш; другой порт, путь или
    /// ключ — нет. Без `ours` — любой адрес посредника в любом написании.
    #[test]
    fn leads_here_ignores_spelling() {
        let key = "5a".repeat(16);
        let ours = format!("http://127.0.0.1:7811/k/{key}/claude");
        let mut e = AgentEntry::default();
        e.ours.insert(env_key(BASE_URL), ours.clone());
        for v in [
            ours.clone(),
            format!("{ours}/"),
            format!("  {ours} "),
            format!("http://localhost:7811/k/{key}/claude"),
            format!("HTTP://LocalHost:7811/k/{key}/claude/"),
            format!("HTTP://127.0.0.1:7811/k/{key}/claude"),
            format!("http://LOCALHOST:7811/k/{key}/claude//"),
        ] {
            assert!(leads_here(&e, &v), "{v}");
        }
        for v in [
            format!("http://127.0.0.1:7812/k/{key}/claude"),
            format!("http://127.0.0.1:7811/k/{}/claude", "6b".repeat(16)),
            format!("http://127.0.0.1:7811/k/{key}/codex"),
            format!("https://127.0.0.1:7811/k/{key}/claude"),
            "https://gw.example.test".to_string(),
            String::new(),
        ] {
            assert!(!leads_here(&e, &v), "{v}");
        }
        let bare = AgentEntry::default();
        assert!(leads_here(
            &bare,
            &format!("http://LOCALHOST:7811/k/{key}/claude/")
        ));
        assert!(!leads_here(&bare, "https://gw.example.test"));
    }

    /// Добавка петли: недостающие `127.0.0.1` и `localhost` в конце, своё оформление списка и
    /// регистр — как были.
    #[test]
    fn loopback_added_once() {
        assert_eq!(with_loopback(None), "127.0.0.1,localhost");
        assert_eq!(with_loopback(Some("")), "127.0.0.1,localhost");
        assert_eq!(
            with_loopback(Some("corp.test, .x")),
            "corp.test, .x,127.0.0.1,localhost"
        );
        assert_eq!(with_loopback(Some("LocalHost,")), "LocalHost,127.0.0.1");
        assert_eq!(
            with_loopback(Some("127.0.0.1,localhost")),
            "127.0.0.1,localhost"
        );
    }

    /// Решение контроллера M9.1: исключения пользователя не теряются — `NO_PROXY` из настроек и
    /// `no_proxy` из окружения `enable` попадают каждый в свой ключ, недостающий берёт второй;
    /// прежние значения файла — в `saved`.
    #[test]
    fn no_proxy_both_keys_keep_user_lists() {
        let ctx = Ctx {
            home: Path::new("h"),
            env: vec![("no_proxy".into(), "shell.test".into())],
            port: 7811,
            key: "0123456789abcdef0123456789abcdef",
        };
        let path = Path::new("settings.json");
        let old = "{\n  \"env\": {\n    \"NO_PROXY\": \"corp.test\"\n  }\n}\n";
        let c = plan(&ctx, None, path, Some(old)).unwrap();
        let j = J::parse(&c.text).unwrap();
        let env = j.get("env").unwrap();
        let get = |k: &str| env.get(k).and_then(J::as_str).unwrap().to_string();
        if cfg!(windows) {
            // одно имя без учёта регистра: значение настроек сильнее окружения
            assert_eq!(get("no_proxy"), "corp.test,127.0.0.1,localhost");
        } else {
            assert_eq!(get("no_proxy"), "shell.test,127.0.0.1,localhost");
        }
        assert_eq!(get("NO_PROXY"), "corp.test,127.0.0.1,localhost");
        assert_eq!(c.saved["env.NO_PROXY"].as_deref(), Some("corp.test"));
        assert_eq!(c.saved["env.no_proxy"], None);
        assert_eq!(c.ours["env.NO_PROXY"], "corp.test,127.0.0.1,localhost");
        // повтор поверх своего результата — тот же текст
        let mut prev = AgentEntry {
            enabled: true,
            ..Default::default()
        };
        prev.saved = c.saved.clone();
        prev.ours = c.ours.clone();
        let again = plan(&ctx, Some(&prev), path, Some(&c.text)).unwrap();
        assert_eq!(again.text, c.text);
        assert_eq!(again.saved, c.saved);
    }
}
