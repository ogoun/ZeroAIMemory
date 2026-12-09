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

/// Доверие Codex к проекту ([`trust`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Trusted,
    /// `trust_level = "untrusted"` — человек отказал явно.
    Untrusted,
    /// Записи нет: Codex не загрузит проектный `.codex/` (хуки и MCP), пока человек не подтвердит
    /// доверие.
    Unknown,
}

/// Ключ доверия Codex для пути `p` (`project_trust_key` Codex 0.174.0): канонический путь без
/// префикса `\\?\`, на Windows — в нижнем регистре.
fn trust_key(p: &Path) -> String {
    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = canon.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let s = s.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.to_string()
    }
}

/// Каталоги, по которым Codex ищет доверие проекта `root` (`project_trust_context` Codex
/// 0.174.0): корень проекта (ближайший каталог с `.git` вверх, нет — сам `root`) и корень
/// основного репозитория рабочей копии (`.git` — файл `gitdir: <репозиторий>/.git/worktrees/…`).
fn trust_roots(root: &Path) -> Vec<PathBuf> {
    let project = root
        .ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(root)
        .to_path_buf();
    let mut out = vec![project.clone()];
    let main = std::fs::read_to_string(project.join(".git"))
        .ok()
        .and_then(|t| {
            let raw = t.trim().strip_prefix("gitdir:")?.trim();
            // путь из файла репозитория: сетевой (UNC) не открывается — canonicalize ушёл бы на
            // SMB (i:01M96HNTPGE5SS2V3ED4NHGJBP)
            if raw.starts_with(r"\\") || raw.starts_with("//") {
                return None;
            }
            let dir = PathBuf::from(raw);
            // <репозиторий>/.git/worktrees/<имя> → <репозиторий>
            let git = dir.parent()?.parent()?;
            (git.file_name()? == ".git").then(|| git.parent().map(Path::to_path_buf))?
        });
    out.extend(main);
    out
}

/// Доверие Codex к проекту `root` по `[projects."<путь>"] trust_level` в `config.toml` каталога
/// `codex_home` (поправка 0.0.36.x, Д3 живой проверки 2026-12-09, i:01M9D982YMEZ79CHNKFH2BV8E2):
/// без доверия Codex не читает проектный `.codex/` — хуков и MCP памяти нет, и протокол памяти
/// через командную строку стоит около четверти сессии. Файла нет или он не TOML — `Unknown`.
pub fn trust(codex_home: &Path, root: &Path) -> Trust {
    let Ok(Some(text)) = super::read_opt(&codex_home.join("config.toml")) else {
        return Trust::Unknown;
    };
    let (_, body, _) = toml_split(&text);
    let Ok(doc) = body.parse::<DocumentMut>() else {
        return Trust::Unknown;
    };
    let Some(projects) = doc.get("projects").and_then(Item::as_table_like) else {
        return Trust::Unknown;
    };
    let levels: Vec<(String, String)> = projects
        .iter()
        .filter_map(|(k, v)| {
            let level = v.get("trust_level")?.as_str()?.to_string();
            Some((trust_key(Path::new(k)), level))
        })
        .collect();
    for dir in trust_roots(root) {
        let key = trust_key(&dir);
        match levels
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, l)| l.as_str())
        {
            Some("trusted") => return Trust::Trusted,
            Some("untrusted") => return Trust::Untrusted,
            _ => {}
        }
    }
    Trust::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[mcp_servers.zeroaimemory]\ncommand = \"zam\"\nargs = [\"mcp\"]\n";

    /// Д3 живой проверки: доверие — по корню git проекта (подкаталог доверенного репозитория —
    /// доверен), явный отказ и отсутствие записи различаются; путь записи — в любом регистре на
    /// Windows.
    #[test]
    fn codex_trust_by_git_root() {
        let base =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-codex-trust");
        let _ = std::fs::remove_dir_all(&base);
        let (home, repo, other) = (base.join("codex"), base.join("repo"), base.join("other"));
        for d in [
            &home,
            &repo.join(".git"),
            &repo.join("sub"),
            &other.join(".git"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        assert_eq!(trust(&home, &repo), Trust::Unknown, "нет config.toml");
        let key = |p: &Path| {
            let k = trust_key(p);
            if cfg!(windows) {
                k.to_ascii_uppercase()
            } else {
                k
            }
        };
        let cfg = format!(
            "model = \"x\"\n\n[projects.'{}']\ntrust_level = \"trusted\"\n\n\
             [projects.'{}']\ntrust_level = \"untrusted\"\n",
            key(&repo),
            key(&other)
        );
        std::fs::write(home.join("config.toml"), cfg).unwrap();
        assert_eq!(trust(&home, &repo), Trust::Trusted);
        assert_eq!(trust(&home, &repo.join("sub")), Trust::Trusted);
        assert_eq!(trust(&home, &other), Trust::Untrusted);
        assert_eq!(trust(&home, &base), Trust::Unknown);
        let _ = std::fs::remove_dir_all(&base);
    }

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
