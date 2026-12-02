//! Цель команды: `[space:]path` или id узла; файл решения `solution.toml` (§11.1).
//!
//! - Префикс `space:` распознаётся, только если часть до первого `:` — ровно
//!   `rules`, `knowledge`, `human`, `solution` или GUID (UUID с дефисами); иначе
//!   вся строка — путь (`a:b` остаётся путём). Правило общее с MCP (`memory_tree`,
//!   `memory_write`) — [`zam_core::space::split_space`] (M6.6 §8).
//! - Без префикса — решение из ближайшего `solution.toml`, иначе `knowledge`.
//! - `solution:` без `solution.toml` — ошибка конфигурации.
//! - 26 символов в канонической форме [`zam_core::Id`] — id узла; так же `n:<id>` — ссылка
//!   узла, как её печатают `zam search` и `/read` (стенд Debian 13, B2);
//! - `i:|c:|e:|r:|t:|k:|q:|p:<id>` — ссылка записи журнала ([`entry_ref`]); её читает `zam read`,
//!   прочие команды цели-узла такую строку считают путём, как раньше.
//! - Ведущие и замыкающие `/` пути отбрасываются.
use std::path::Path;

use crate::client::CliError;

/// Решение из `solution.toml`: ключ `agent_solution_id` (§11.1), прежний `id` читается.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Solution {
    /// `agent_solution_id` (GUID решения).
    #[serde(rename = "agent_solution_id", alias = "id")]
    pub id: String,
    pub name: String,
}

/// Предел размера `solution.toml`, байт.
const SOLUTION_MAX: u64 = 64 * 1024;

/// Читает `solution.toml`: поля `agent_solution_id` (GUID; прежнее имя — `id`) и `name`.
pub fn load_solution(path: &Path) -> Result<Solution, CliError> {
    let fail = |m: String| CliError::config(format!("{}: {m}", path.display()));
    let meta = std::fs::metadata(path).map_err(|e| fail(e.to_string()))?;
    if meta.len() > SOLUTION_MAX {
        return Err(fail(format!("файл больше {SOLUTION_MAX} байт")));
    }
    let text = std::fs::read_to_string(path).map_err(|e| fail(e.to_string()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let s: Solution = toml::from_str(text).map_err(|e| fail(e.message().to_string()))?;
    if !is_guid(s.id.trim()) {
        return Err(fail("agent_solution_id — UUID с дефисами".into()));
    }
    if s.name.trim().is_empty() {
        return Err(fail("name не задан".into()));
    }
    Ok(Solution {
        id: s.id.trim().to_ascii_lowercase(),
        name: s.name.trim().to_string(),
    })
}

/// Префикс пространства и GUID — общее правило CLI и MCP ([`zam_core::space`]).
pub use zam_core::space::{SpaceSel, is_guid};

/// Канонический id узла или записи (26 символов Crockford, как печатает сервер).
pub fn is_node_id(s: &str) -> bool {
    s.len() == 26
        && s.parse::<zam_core::Id>()
            .is_ok_and(|id| id.to_string() == s)
}

/// Буквы ссылок записи журнала — как `zam_store::ENTRY_REF_LETTERS` (клиент без SQLite не
/// зависит от `zam-store`; совпадение проверяет тест `entry_ref_letters_match_store`).
pub const ENTRY_REF_LETTERS: [&str; 9] = ["i", "c", "r", "t", "k", "q", "p", "w", "e"];

/// Буква `p` — буква ссылки записи журнала ([`ENTRY_REF_LETTERS`]).
pub fn is_entry_ref_letter(p: &str) -> bool {
    ENTRY_REF_LETTERS.contains(&p)
}

/// Голый id записи из `<буква>:<id>` с буквой записи журнала или из голого id (команды
/// `zam task`, `zam question`); прочие префиксы не снимаются. В отличие от [`entry_ref`]
/// канонический вид id не проверяется: его проверит сервер.
pub fn bare_entry_id(raw: &str) -> &str {
    let t = raw.trim();
    match t.split_once(':') {
        Some((p, id)) if is_entry_ref_letter(p) => id,
        _ => t,
    }
}

/// Ссылка записи журнала `i:|c:|e:|r:|t:|k:|q:|p:|w:<id>` (как в выдаче `zam search` и `/read`): id
/// записи. Префикс без канонического id — не ссылка (`i:заметка` остаётся путём).
pub fn entry_ref(raw: &str) -> Option<&str> {
    let (p, id) = raw.split_once(':')?;
    (is_entry_ref_letter(p) && is_node_id(id)).then_some(id)
}

/// Ссылка на вложение (M5): `a:<chunk_id>` (32 hex, фрагмент из выдачи `zam search`),
/// `b:<sha256>` (64 hex, блоб) или `d:<id>` (документ, `attachment_id` карточки). Префикс без
/// такого значения — не ссылка (остаётся путём).
pub fn doc_ref(raw: &str) -> bool {
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    match raw.split_once(':') {
        Some(("a", v)) => hex(v, 32),
        Some(("b", v)) => hex(v, 64),
        Some(("d", v)) => is_node_id(v),
        _ => false,
    }
}

/// Ссылка на снимок сессии (M8.8): `s:<сессия>` — id сессии агента или его субагента
/// (`<сессия>:<agent_id>`, `sub-<hex>`): 1–200 символов `[A-Za-z0-9_.:-]`. Иное (`s:/путь`,
/// `s:заметка`) — не ссылка (остаётся путём).
pub fn session_ref(raw: &str) -> Option<&str> {
    let id = raw.strip_prefix("s:")?;
    let ok = (1..=200).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    ok.then_some(id)
}

/// Разобранная цель.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Node(String),
    Path { space: SpaceSel, path: String },
}

/// Чистый разбор строки цели (без файловой системы).
pub fn parse(raw: &str) -> Target {
    if is_node_id(raw) {
        return Target::Node(raw.to_string());
    }
    if let Some(id) = raw.strip_prefix("n:").filter(|id| is_node_id(id)) {
        return Target::Node(id.to_string());
    }
    // без префикса — решение, если есть `solution.toml`, иначе knowledge ([`Target::resolve`])
    let (space, path) = zam_core::space::split_space(raw);
    Target::Path {
        space,
        path: path.to_string(),
    }
}

/// Цель для запросов API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loc {
    Node(String),
    Path {
        /// Ссылка на пространство для API: имя или GUID.
        space: String,
        path: String,
        /// Пространство — решение из `solution.toml` (его надо регистрировать перед записью).
        own_solution: bool,
    },
}

impl Target {
    pub fn resolve(self, sol: Option<&Solution>) -> Result<Loc, CliError> {
        let (space, path) = match self {
            Target::Node(id) => return Ok(Loc::Node(id)),
            Target::Path { space, path } => (space, path),
        };
        let (space, own_solution) = match (space, sol) {
            (SpaceSel::Fixed(n), _) => (n.to_string(), false),
            (SpaceSel::Guid(g), s) => {
                let own = s.is_some_and(|s| s.id == g);
                (g, own)
            }
            (SpaceSel::Solution | SpaceSel::Default, Some(s)) => (s.id.clone(), true),
            (SpaceSel::Default, None) => ("knowledge".to_string(), false),
            (SpaceSel::Solution, None) => {
                return Err(CliError::config(
                    "префикс solution: требует .zeroaimemory/solution.toml в текущем каталоге или выше",
                ));
            }
        };
        Ok(Loc::Path {
            space,
            path,
            own_solution,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11";

    fn p(space: SpaceSel, path: &str) -> Target {
        Target::Path {
            space,
            path: path.into(),
        }
    }

    #[test]
    fn parse_forms() {
        assert_eq!(
            parse("knowledge:a/b"),
            p(SpaceSel::Fixed("knowledge"), "a/b")
        );
        assert_eq!(parse("rules:x"), p(SpaceSel::Fixed("rules"), "x"));
        assert_eq!(parse("human:"), p(SpaceSel::Fixed("human"), ""));
        assert_eq!(parse("solution:x"), p(SpaceSel::Solution, "x"));
        assert_eq!(
            parse(&format!("{}:x", G.to_uppercase())),
            p(SpaceSel::Guid(G.into()), "x")
        );
        assert_eq!(parse("a/b"), p(SpaceSel::Default, "a/b"));
        // неизвестный префикс — часть пути
        assert_eq!(parse("a:b"), p(SpaceSel::Default, "a:b"));
        assert_eq!(parse("Knowledge:x"), p(SpaceSel::Default, "Knowledge:x"));
        assert_eq!(
            parse("knowledge:Инструменты/Bash скрипты"),
            p(SpaceSel::Fixed("knowledge"), "Инструменты/Bash скрипты")
        );
        assert_eq!(parse("knowledge:/a/"), p(SpaceSel::Fixed("knowledge"), "a"));
        assert_eq!(parse(""), p(SpaceSel::Default, ""));
        let id = zam_core::Id::new().to_string();
        assert_eq!(parse(&id), Target::Node(id.clone()));
        // некононическая форма id — путь
        assert_eq!(
            parse(&id.to_lowercase()),
            p(SpaceSel::Default, &id.to_lowercase())
        );
        assert_eq!(
            parse("abcdefghijklmnopqrstuvwxyz"),
            p(SpaceSel::Default, "abcdefghijklmnopqrstuvwxyz")
        );
        // ссылка узла из выдачи поиска
        assert_eq!(parse(&format!("n:{id}")), Target::Node(id.clone()));
        assert_eq!(parse("n:Сборка"), p(SpaceSel::Default, "n:Сборка"));
        assert_eq!(parse("Сборка"), p(SpaceSel::Default, "Сборка"));
    }

    #[test]
    fn entry_ref_letters_match_store() {
        assert_eq!(ENTRY_REF_LETTERS, zam_store::ENTRY_REF_LETTERS);
    }

    /// M8.8: `s:<сессия>` — снимок сессии; путь с `/` или не-ASCII — не ссылка.
    #[test]
    fn session_refs() {
        let u = "0b6c5f1e-2a3b-4c5d-8e9f-0a1b2c3d4e5f";
        assert_eq!(session_ref(&format!("s:{u}")), Some(u));
        let child = format!("{u}:a7f3");
        assert_eq!(session_ref(&format!("s:{child}")), Some(child.as_str()));
        for bad in ["s:", "s:/a/b", "s:заметка", "s:a b", "x:abc", "abc"] {
            assert_eq!(session_ref(bad), None, "{bad}");
        }
        assert_eq!(session_ref(&format!("s:{}", "a".repeat(201))), None);
    }

    #[test]
    fn entry_refs() {
        let id = zam_core::Id::new().to_string();
        for pfx in ["i", "c", "e", "r", "t", "k", "q", "p", "w"] {
            assert_eq!(entry_ref(&format!("{pfx}:{id}")), Some(id.as_str()));
        }
        assert_eq!(entry_ref(&format!("n:{id}")), None);
        assert_eq!(entry_ref(&id), None);
        assert_eq!(entry_ref("i:заметка"), None);
        assert_eq!(entry_ref(&format!("i:{}", id.to_lowercase())), None);
    }

    #[test]
    fn resolve_spaces() {
        let sol = Solution {
            id: G.into(),
            name: "S".into(),
        };
        let loc = |t: Target, s: Option<&Solution>| t.resolve(s).unwrap();
        assert_eq!(
            loc(parse("x"), Some(&sol)),
            Loc::Path {
                space: G.into(),
                path: "x".into(),
                own_solution: true
            }
        );
        assert_eq!(
            loc(parse("x"), None),
            Loc::Path {
                space: "knowledge".into(),
                path: "x".into(),
                own_solution: false
            }
        );
        assert_eq!(
            loc(parse(&format!("{G}:x")), Some(&sol)),
            Loc::Path {
                space: G.into(),
                path: "x".into(),
                own_solution: true
            }
        );
        let e = parse("solution:x").resolve(None).unwrap_err();
        assert_eq!(e.code, crate::client::EXIT_CONFIG);
    }

    #[test]
    fn guid_check() {
        assert!(is_guid(G));
        assert!(is_guid(&G.to_uppercase()));
        assert!(!is_guid("0192f1c47a1e7c3b9a552b1f6f0d9e11"));
        assert!(!is_guid("0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e1z"));
    }

    #[test]
    fn solution_file() {
        let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli/solution-file");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("solution.toml");
        std::fs::write(
            &f,
            format!("id = \"{}\"\nname = \" T \"\n", G.to_uppercase()),
        )
        .unwrap();
        assert_eq!(
            load_solution(&f).unwrap(),
            Solution {
                id: G.into(),
                name: "T".into()
            }
        );
        // новый ключ
        std::fs::write(&f, format!("agent_solution_id = \"{G}\"\nname = \"T\"\n")).unwrap();
        assert_eq!(load_solution(&f).unwrap().id, G);
        for bad in [
            "id = [",
            "name = \"x\"",
            "id = \"nope\"\nname = \"x\"",
            "agent_solution_id = \"nope\"\nname = \"x\"",
        ] {
            std::fs::write(&f, bad).unwrap();
            let e = load_solution(&f).unwrap_err();
            assert_eq!(e.code, crate::client::EXIT_CONFIG, "{bad}");
            assert!(e.msg.contains("solution.toml"), "{}", e.msg);
        }
    }
}
