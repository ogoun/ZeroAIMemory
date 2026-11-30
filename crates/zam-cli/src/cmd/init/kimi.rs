//! Хуки Kimi Code в пользовательском `config.toml` (`zam init --agent kimi`, M8, решение
//! координатора 4).
//!
//! Kimi Code берёт хуки только из `<KIMI_CODE_HOME>/config.toml` (`[[hooks]]`; по умолчанию
//! `~/.kimi-code`), они общие для всех проектов пользователя. Схема записи у Kimi строгая
//! (`.strict()`): ровно `event`, `matcher?`, `command`, `timeout?` (1–600 с), лишнее поле ломает
//! загрузку всего файла — поэтому:
//! - фрагмент сервера (`kimi_config` ответа `GET /agent-setup`) проверяется до записи
//!   ([`parse_fragment`]): только четыре поля, свои команды `zam hook … --agent kimi`;
//! - правка — `toml_edit` с сохранением оформления ([`merge`]): наши записи (команда начинается с
//!   `zam hook ` и содержит `--agent kimi`, [`is_ours`]) заменяются, чужие записи и прочие
//!   настройки остаются на своих местах и байт в байт; наши записи уже совпадают с фрагментом —
//!   файл не меняется;
//! - запись — копия прежнего файла `config.toml.bak-zam` ([`BACKUP_SUFFIX`]), затем временный
//!   файл и rename ([`write`]); BOM и CRLF файла сохраняются.
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};

/// Поля записи `[[hooks]]`, которые Kimi Code принимает (схема `.strict()`).
pub const FIELDS: [&str; 4] = ["event", "matcher", "command", "timeout"];
/// Предел `timeout` записи, с (схема Kimi: целое 1–600).
pub const TIMEOUT_RANGE: std::ops::RangeInclusive<i64> = 1..=600;
/// Суффикс копии прежнего `config.toml`.
pub const BACKUP_SUFFIX: &str = ".bak-zam";
/// UTF-8 BOM.
const BOM: &str = "\u{feff}";

/// Наша запись: команда начинается с `zam hook ` и содержит `--agent kimi`.
pub fn is_ours(command: &str) -> bool {
    command.trim_start().starts_with("zam hook ") && command.contains("--agent kimi")
}

/// Запись `[[hooks]]` в сравнимом виде.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: Option<i64>,
}

impl Hook {
    /// Запись из таблицы TOML (обычной или встроенной): только известные поля нужных типов.
    fn of(get: impl Fn(&str) -> Option<Value>, keys: Vec<String>) -> Result<Hook, String> {
        if let Some(k) = keys.iter().find(|k| !FIELDS.contains(&k.as_str())) {
            return Err(format!("поле «{k}» Kimi Code не принимает"));
        }
        let s = |k: &str| get(k).and_then(|v| v.as_str().map(str::to_string));
        let event = s("event").filter(|e| !e.is_empty()).ok_or("нет event")?;
        let command = s("command")
            .filter(|c| !c.is_empty())
            .ok_or("нет command")?;
        if get("matcher").is_some_and(|v| !v.is_str()) {
            return Err("matcher — не строка".into());
        }
        let timeout = match get("timeout") {
            None => None,
            Some(v) => Some(
                v.as_integer()
                    .filter(|t| TIMEOUT_RANGE.contains(t))
                    .ok_or("timeout — целое 1–600")?,
            ),
        };
        Ok(Hook {
            event,
            matcher: s("matcher"),
            command,
            timeout,
        })
    }

    fn from_table(t: &Table) -> Result<Hook, String> {
        let keys = t.iter().map(|(k, _)| k.to_string()).collect();
        Hook::of(|k| t.get(k).and_then(Item::as_value).cloned(), keys)
    }

    fn from_inline(t: &InlineTable) -> Result<Hook, String> {
        let keys = t.iter().map(|(k, _)| k.to_string()).collect();
        Hook::of(|k| t.get(k).cloned(), keys)
    }

    /// Таблица `[[hooks]]` в порядке полей схемы.
    fn table(&self) -> Table {
        let mut t = Table::new();
        t.insert("event", toml_edit::value(self.event.as_str()));
        if let Some(m) = &self.matcher {
            t.insert("matcher", toml_edit::value(m.as_str()));
        }
        t.insert("command", toml_edit::value(self.command.as_str()));
        if let Some(s) = self.timeout {
            t.insert("timeout", toml_edit::value(s));
        }
        t
    }

    fn inline(&self) -> InlineTable {
        let mut t = InlineTable::new();
        t.insert("event", self.event.as_str().into());
        if let Some(m) = &self.matcher {
            t.insert("matcher", m.as_str().into());
        }
        t.insert("command", self.command.as_str().into());
        if let Some(s) = self.timeout {
            t.insert("timeout", s.into());
        }
        t
    }
}

/// Записи фрагмента сервера (`[[hooks]]`): каждая — только поля [`FIELDS`] и своя команда
/// ([`is_ours`]); иначе — ошибка без записи.
pub fn parse_fragment(text: &str) -> Result<Vec<Hook>, String> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("фрагмент хуков Kimi — не TOML: {e}"))?;
    let Some(hooks) = doc.get("hooks").and_then(Item::as_array_of_tables) else {
        return Err("во фрагменте хуков Kimi нет [[hooks]]".into());
    };
    let mut out = Vec::new();
    for t in hooks.iter() {
        let h = Hook::from_table(t).map_err(|e| format!("фрагмент хуков Kimi: {e}"))?;
        if !is_ours(&h.command) {
            return Err(format!(
                "фрагмент хуков Kimi: команда «{}» — не zam hook … --agent kimi",
                h.command
            ));
        }
        out.push(h);
    }
    if out.is_empty() {
        return Err("фрагмент хуков Kimi пуст".into());
    }
    Ok(out)
}

/// Текст `config.toml` с нашими записями `ours` (см. модуль); `existing` — прежний текст
/// (`None` — файла нет). Наши записи уже такие же — прежний текст без изменений. Ошибка —
/// некорректный TOML, `hooks` не массив таблиц или чужая запись, которую не разобрать.
pub fn merge(existing: Option<&str>, ours: &[Hook]) -> Result<String, String> {
    let old = existing.unwrap_or("");
    let (bom, body) = match old.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", old),
    };
    let crlf = body.contains("\r\n");
    let mut doc: DocumentMut = body.parse().map_err(|e| {
        format!("некорректный TOML ({e}) — исправьте файл, zam init его не перезаписывает")
    })?;
    let have: Vec<Hook> = match doc.get("hooks") {
        None => Vec::new(),
        Some(Item::ArrayOfTables(a)) => a
            .iter()
            .filter_map(|t| Hook::from_table(t).ok())
            .filter(|h| is_ours(&h.command))
            .collect(),
        Some(Item::Value(Value::Array(a))) => a
            .iter()
            .filter_map(|v| v.as_inline_table())
            .filter_map(|t| Hook::from_inline(t).ok())
            .filter(|h| is_ours(&h.command))
            .collect(),
        Some(_) => return Err("поле hooks — не массив таблиц".into()),
    };
    if have == ours {
        return Ok(old.to_string());
    }
    let command_of = |get: Option<&str>| get.is_some_and(is_ours);
    match doc.get_mut("hooks") {
        Some(Item::Value(Value::Array(a))) => {
            a.retain(|v| {
                !command_of(
                    v.as_inline_table()
                        .and_then(|t| t.get("command"))
                        .and_then(Value::as_str),
                )
            });
            for h in ours {
                a.push(h.inline());
            }
        }
        Some(Item::ArrayOfTables(a)) => {
            a.retain(|t| !command_of(t.get("command").and_then(Item::as_str)));
            for h in ours {
                a.push(spaced(h.table()));
            }
        }
        _ => {
            // пустой файл — первая таблица без пустой строки перед ней
            let empty = body.trim().is_empty();
            let mut a = ArrayOfTables::new();
            for (i, h) in ours.iter().enumerate() {
                a.push(if empty && i == 0 {
                    h.table()
                } else {
                    spaced(h.table())
                });
            }
            doc.insert("hooks", Item::ArrayOfTables(a));
        }
    }
    let mut text = doc.to_string();
    if crlf {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok(format!("{bom}{text}"))
}

/// Таблица с пустой строкой перед заголовком (как записи `[[hooks]]` в примерах Kimi).
fn spaced(mut t: Table) -> Table {
    t.decor_mut().set_prefix("\n");
    t
}

/// Путь копии прежнего файла: `<файл>.bak-zam`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(BACKUP_SUFFIX);
    PathBuf::from(s)
}

/// Запись `config.toml`: был файл — сначала его копия ([`backup_path`]); затем временный файл
/// рядом с правами прежнего и rename (3 попытки через 50 мс), не вышло — запись поверх. Каталог
/// создаётся.
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    if path.is_file() {
        std::fs::copy(path, backup_path(path))?;
    }
    let tmp = dir.join(format!(".config.toml.zam-init.{}.tmp", std::process::id()));
    std::fs::write(&tmp, text.as_bytes())?;
    if let Ok(m) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    for attempt in 0..3 {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAGMENT: &str = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"^(Bash|Write|Edit)$\"\ncommand = \"zam hook pre-tool --agent kimi\"\ntimeout = 1\n";

    #[test]
    fn ours_by_command() {
        assert!(is_ours("zam hook prompt --agent kimi"));
        assert!(is_ours("  zam hook checkpoint --agent kimi"));
        assert!(!is_ours("zam hook prompt --agent codex"));
        assert!(!is_ours("my-lint --agent kimi"));
        assert!(!is_ours("zam guide --agent kimi"));
    }

    #[test]
    fn fragment_is_validated() {
        let h = parse_fragment(FRAGMENT).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[1].matcher.as_deref(), Some("^(Bash|Write|Edit)$"));
        for bad in [
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ncwd = \"/x\"\n",
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"rm -rf ~\"\n",
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 0\n",
            "[[hooks]]\nevent = \"Stop\"\n",
            "hooks = 1\n",
            "x = [",
        ] {
            assert!(parse_fragment(bad).is_err(), "{bad}");
        }
    }

    /// M8.4 §3: хук запроса со сроком 130 с (в пределах схемы Kimi 1–600) заменяет прежнюю нашу
    /// запись со сроком 2 с; чужой хук того же события остаётся.
    #[test]
    fn prompt_hook_timeout_upgraded() {
        let ours = parse_fragment(
            "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
             timeout = 130\n",
        )
        .unwrap();
        assert_eq!(ours[0].timeout, Some(130));
        let old = "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"my-guard\"\ntimeout = 5\n\n\
                   [[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
                   timeout = 2\n";
        let new = merge(Some(old), &ours).unwrap();
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        let t: Vec<(&str, i64)> = hooks
            .iter()
            .map(|h| {
                (
                    h["command"].as_str().unwrap(),
                    h["timeout"].as_integer().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            t,
            [("my-guard", 5), ("zam hook prompt --agent kimi", 130)],
            "{new}"
        );
    }

    /// Чужие записи и настройки целы и на своих местах, наши — заменены; повтор — без изменений.
    #[test]
    fn merge_keeps_foreign_and_is_idempotent() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let old = "# мои настройки\ndefault_model = \"k3\"  # модель\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"Bash\"\ncommand = \"my-guard\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 9\n\n[ui]\ntheme = \"dark\"\n";
        let new = merge(Some(old), &ours).unwrap();
        assert!(
            new.starts_with("# мои настройки\ndefault_model = \"k3\"  # модель\n"),
            "{new}"
        );
        assert!(new.contains("command = \"my-guard\""), "{new}");
        assert!(new.contains("[ui]\ntheme = \"dark\"\n"), "{new}");
        assert!(
            !new.contains("timeout = 9"),
            "прежняя наша запись заменена: {new}"
        );
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 3, "{new}");
        assert_eq!(hooks[0]["command"].as_str(), Some("my-guard"));
        assert_eq!(
            hooks[1]["command"].as_str(),
            Some("zam hook session-start --agent kimi")
        );
        for h in hooks {
            for k in h.as_table().unwrap().keys() {
                assert!(FIELDS.contains(&k.as_str()), "{k}");
            }
        }
        assert_eq!(
            merge(Some(&new), &ours).unwrap(),
            new,
            "повтор ничего не меняет"
        );
        // нет файла — только наши записи
        let fresh = merge(None, &ours).unwrap();
        let doc: toml::Table = toml::from_str(&fresh).unwrap();
        assert_eq!(doc["hooks"].as_array().unwrap().len(), 2, "{fresh}");
        assert_eq!(merge(Some(&fresh), &ours).unwrap(), fresh);
    }

    /// Встроенный массив `hooks = [{…}]`, BOM и CRLF; битый TOML и `hooks` не массив — ошибка.
    #[test]
    fn merge_inline_bom_crlf_and_errors() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let old = "\u{feff}hooks = [{ event = \"Stop\", command = \"zam hook checkpoint --agent kimi\" }, { event = \"Stop\", command = \"notify\" }]\r\nx = 1\r\n";
        let new = merge(Some(old), &ours).unwrap();
        assert!(new.starts_with('\u{feff}'), "{new:?}");
        assert!(
            !new.replace("\r\n", "").contains('\n'),
            "CRLF файла: {new:?}"
        );
        let doc: toml::Table = toml::from_str(new.trim_start_matches('\u{feff}')).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 3, "{new}");
        assert_eq!(hooks[0]["command"].as_str(), Some("notify"));
        assert_eq!(doc["x"].as_integer(), Some(1));
        assert_eq!(merge(Some(&new), &ours).unwrap(), new);
        assert!(merge(Some("x = ["), &ours).is_err());
        assert!(merge(Some("hooks = 1\n"), &ours).is_err());
    }

    /// Оформление: записи `[[hooks]]` через пустую строку; новые — сразу после прежних записей
    /// `hooks`, раньше следующих таблиц файла.
    #[test]
    fn merge_layout() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let ours_text = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"^(Bash|Write|Edit)$\"\ncommand = \"zam hook pre-tool --agent kimi\"\ntimeout = 1\n";
        assert_eq!(merge(None, &ours).unwrap(), ours_text);
        let old = "x = 1\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"my\"\n\n[ui]\nt = 1\n";
        assert_eq!(
            merge(Some(old), &ours).unwrap(),
            format!(
                "x = 1\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"my\"\n\n{ours_text}\n[ui]\nt = 1\n"
            )
        );
    }

    #[test]
    fn backup_next_to_file() {
        assert_eq!(
            backup_path(Path::new("/h/.kimi-code/config.toml")),
            PathBuf::from("/h/.kimi-code/config.toml.bak-zam")
        );
    }
}
