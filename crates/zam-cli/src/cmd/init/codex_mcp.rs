//! MCP памяти у Codex (`zam init --agent codex`, M8.10 §17.4): `[mcp_servers.zeroaimemory]` с
//! `command = "zam"`, `args = ["mcp"]` в `.codex/config.toml` проекта — stdio-прокси `zam mcp`
//! (адрес, токен и решение — как у `zam` и хуков). Codex читает файл проекта только в доверенном
//! проекте.
//!
//! - Правка `toml_edit` с сохранением чужого: BOM, CRLF, комментарии, прочие ключи и таблицы — как
//!   у порога сжатия ([`super::compact::codex_merge`]); `init` сливает оба в одну запись плана:
//!   сначала порог, затем MCP по полученному тексту.
//! - Таблица `mcp_servers.zeroaimemory` в файле проекта уже есть (любая) — файл не меняется
//!   ([`merge`] → `None`): настройку человека не трогаем.
//! - Файл не TOML или `mcp_servers` не таблица ([`merge`] → ошибка) — `init` пропускает MCP
//!   Codex с предупреждением, остальное подключение идёт (правка рецензии T13а, Minor A4).
//! - Она есть в `config.toml` уровня пользователя (`$CODEX_HOME`, иначе `~/.codex`,
//!   [`in_user_config`]) — в проект не пишется **[решение исполнителя M8.10]**: проектный слой
//!   перекрыл бы настройку пользователя.
use std::path::{Path, PathBuf};

use toml_edit::{Array, DocumentMut, Item, Table, Value, value};

use super::merge::{toml_join, toml_parse, toml_split};

/// Имя сервера MCP памяти в `mcp_servers` (как в `.mcp.json` Claude Code).
pub const SERVER: &str = "zeroaimemory";

/// Есть ли в документе таблица `mcp_servers.zeroaimemory` (обычная или встроенная).
fn has_server(doc: &DocumentMut) -> bool {
    doc.get("mcp_servers")
        .and_then(Item::as_table_like)
        .is_some_and(|t| t.contains_key(SERVER))
}

/// Таблица сервера: `command = "zam"`, `args = ["mcp"]`.
fn server_table() -> Table {
    let mut t = Table::new();
    t.insert("command", value("zam"));
    let mut args = Array::new();
    args.push("mcp");
    t.insert("args", value(args));
    t
}

/// `.codex/config.toml` проекта (текст `existing`, `None` — файла нет) с сервером MCP памяти:
/// `None` — таблица `mcp_servers.zeroaimemory` уже есть, файл не меняется; иначе новый текст
/// (BOM, CRLF и комментарии прежнего — на месте). `mcp_servers` не таблица — ошибка без записи.
pub fn merge(existing: Option<&str>) -> Result<Option<String>, String> {
    let old = existing.unwrap_or("");
    let (bom, body, crlf) = toml_split(old);
    let mut doc = toml_parse(body)?;
    if has_server(&doc) {
        return Ok(None);
    }
    match doc.get_mut("mcp_servers") {
        None => {
            // только заголовок `[mcp_servers.zeroaimemory]`, без пустого `[mcp_servers]`
            let mut servers = Table::new();
            servers.set_implicit(true);
            servers.insert(SERVER, Item::Table(server_table()));
            doc.insert("mcp_servers", Item::Table(servers));
        }
        Some(Item::Table(servers)) => {
            servers.insert(SERVER, Item::Table(server_table()));
        }
        Some(Item::Value(Value::InlineTable(servers))) => {
            servers.insert(
                SERVER,
                Value::InlineTable(server_table().into_inline_table()),
            );
        }
        Some(_) => return Err("mcp_servers — не таблица".into()),
    }
    Ok(Some(toml_join(bom, &doc, crlf)))
}

/// Каталог настроек Codex уровня пользователя: `$CODEX_HOME` (непустая), иначе `<home>/.codex`.
pub fn codex_home(home: &Path) -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
}

/// Есть ли сервер MCP памяти в `config.toml` каталога `codex_home` ([`codex_home`]); файла нет,
/// он не читается или не TOML — `false`.
pub fn in_user_config(codex_home: &Path) -> bool {
    let Ok(Some(text)) = super::read_opt(&codex_home.join("config.toml")) else {
        return false;
    };
    let (_, body, _) = toml_split(&text);
    body.parse::<DocumentMut>()
        .is_ok_and(|doc| has_server(&doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[mcp_servers.zeroaimemory]\ncommand = \"zam\"\nargs = [\"mcp\"]\n";

    /// Нет файла — только таблица сервера; уже есть (любая) — `None`.
    #[test]
    fn merge_new_and_existing() {
        assert_eq!(merge(None).unwrap().as_deref(), Some(ENTRY));
        assert_eq!(merge(Some("")).unwrap().as_deref(), Some(ENTRY));
        let own = "[mcp_servers.zeroaimemory]\ncommand = \"/opt/zam\"\nargs = [\"mcp\", \"-v\"]\n";
        assert_eq!(merge(Some(own)).unwrap(), None);
        let inline = "mcp_servers = { zeroaimemory = { command = \"zam\" } }\n";
        assert_eq!(merge(Some(inline)).unwrap(), None);
    }

    /// Чужие таблицы, комментарии, BOM и CRLF — на месте; таблица сервера — в конце.
    #[test]
    fn merge_keeps_foreign() {
        let old = "\u{feff}# мой конфиг\r\nmodel = \"gpt\"\r\n\r\n[mcp_servers.other]\r\n\
                   command = \"other\" # чужой\r\n";
        let text = merge(Some(old)).unwrap().unwrap();
        assert!(text.starts_with(old), "{text:?}");
        assert!(
            text.ends_with(
                "[mcp_servers.zeroaimemory]\r\ncommand = \"zam\"\r\nargs = [\"mcp\"]\r\n"
            ),
            "{text:?}"
        );
        assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
        // повтор — без изменений
        assert_eq!(merge(Some(&text)).unwrap(), None);
        // встроенная таблица серверов — сервер в ней же
        let text = merge(Some("mcp_servers = { other = { command = \"o\" } }\n"))
            .unwrap()
            .unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["mcp_servers"][SERVER]["command"].as_str(), Some("zam"));
        assert!(merge(Some("mcp_servers = 1\n")).is_err());
        assert!(merge(Some("[broken\n")).is_err());
    }
}
