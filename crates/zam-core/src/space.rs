//! Префикс пространства в адресе `[<пространство>:]<путь>` — общее правило CLI (`zam tree
//! rules:`, `zam write knowledge:a/b`, `zam read`) и MCP (`memory_tree`, `memory_write`; M6.6 §8,
//! замечание 26).
//!
//! - Префикс распознаётся, только если часть до первого `:` — ровно `rules`, `knowledge`,
//!   `human`, `team`, `solution` или GUID решения (UUID с дефисами, любой регистр); иначе вся строка —
//!   путь (`a:b`, `Knowledge:x` остаются путями).
//! - Косая после двоеточия необязательна: `rules:`, `rules:/` — корень Rules, `rules:a/b` и
//!   `rules:/a/b` — путь `a/b`. Ведущие и замыкающие `/` пути отбрасываются.
//! - Что значат `solution` и отсутствие префикса, решает потребитель: CLI — решение из
//!   `solution.toml`, MCP — из заголовка `X-Zam-Solution`.
//! - Исключение MCP **[решение координатора, задача 7]**: форму `<слово>:/…`, слово которой
//!   правило не знает ([`SpaceSel::Default`]), MCP не считает путём — 26-символьный id
//!   пространства ([`crate::Id`]) адресует это пространство (так `memory_write` принимал его и
//!   раньше), прочее слово — ошибка аргумента. Форма `слово:x` без косой и в MCP — путь, как в CLI.
//!
//! **Каталог правил проекта** (M9.1, правила проекта §4.1): корневая папка ровно
//! [`PROJECT_RULES_DIR`] пространства решения; правила проекта — живые заметки под ней.
//! Признак пути — одна функция [`is_project_rules_path`]: её зовут и чтение (дайджест, статус,
//! подсказки), и проверка записи агента — инвариант безопасности (§14).

/// Корневая папка правил проекта в пространстве решения (M9.1, правила проекта §4.1).
pub const PROJECT_RULES_DIR: &str = "rules";

/// Путь узла — каталог правил проекта или узел под ним: ровно `rules` или `rules/…` (§4.1).
/// Сравнение побайтное, как у путей узлов: `Rules/`, `правила/`, `rules-old/`, `rules /` и
/// `a/rules/…` — обычные папки. Вид пространства (решение) проверяет вызывающий.
pub fn is_project_rules_path(path: &str) -> bool {
    path == PROJECT_RULES_DIR
        || path
            .strip_prefix(PROJECT_RULES_DIR)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Путь правила внутри каталога правил проекта: `"rules/a/b"` → `Some("a/b")`; `"rules"` и пути
/// вне каталога — `None` (§4.1).
pub fn project_rule_rel(path: &str) -> Option<&str> {
    path.strip_prefix(PROJECT_RULES_DIR)?
        .strip_prefix('/')
        .filter(|rest| !rest.is_empty())
}

/// Пространство адреса до разрешения решения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceSel {
    /// Без префикса: пространство по умолчанию потребителя.
    Default,
    /// `rules`, `knowledge`, `human` или `team`.
    Fixed(&'static str),
    /// `solution:` — решение потребителя (`solution.toml`, `X-Zam-Solution`).
    Solution,
    /// GUID решения (нижний регистр).
    Guid(String),
}

/// UUID строго в форме с дефисами (8-4-4-4-12), любой регистр.
pub fn is_guid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// `[<пространство>:]<путь>` → пространство и путь без `/` по краям (правило — в описании
/// модуля).
pub fn split_space(raw: &str) -> (SpaceSel, &str) {
    let (space, rest) = match raw.split_once(':') {
        Some((p, rest)) => match p {
            "rules" => (SpaceSel::Fixed("rules"), rest),
            "knowledge" => (SpaceSel::Fixed("knowledge"), rest),
            "human" => (SpaceSel::Fixed("human"), rest),
            "team" => (SpaceSel::Fixed("team"), rest),
            "solution" => (SpaceSel::Solution, rest),
            g if is_guid(g) => (SpaceSel::Guid(g.to_ascii_lowercase()), rest),
            _ => (SpaceSel::Default, raw),
        },
        None => (SpaceSel::Default, raw),
    };
    (space, rest.trim_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e11";

    /// Таблица правила (CLI `zam tree|read|write`, MCP `memory_tree|memory_write`): вход →
    /// пространство и путь.
    #[test]
    fn prefix_table() {
        let upper = format!("{}:/a/b", G.to_uppercase());
        let cases: Vec<(&str, SpaceSel, &str)> = vec![
            ("rules:", SpaceSel::Fixed("rules"), ""),
            ("rules:/", SpaceSel::Fixed("rules"), ""),
            ("rules:/a/b", SpaceSel::Fixed("rules"), "a/b"),
            ("rules:a/b", SpaceSel::Fixed("rules"), "a/b"),
            ("rules:x", SpaceSel::Fixed("rules"), "x"),
            ("knowledge:/a/", SpaceSel::Fixed("knowledge"), "a"),
            (
                "knowledge:Инструменты/Bash скрипты",
                SpaceSel::Fixed("knowledge"),
                "Инструменты/Bash скрипты",
            ),
            ("human:", SpaceSel::Fixed("human"), ""),
            ("team:/общее", SpaceSel::Fixed("team"), "общее"),
            ("solution:x", SpaceSel::Solution, "x"),
            ("solution:", SpaceSel::Solution, ""),
            (&upper, SpaceSel::Guid(G.into()), "a/b"),
            // неизвестный префикс и иной регистр — часть пути
            ("a:b", SpaceSel::Default, "a:b"),
            ("Knowledge:x", SpaceSel::Default, "Knowledge:x"),
            ("foo:/x", SpaceSel::Default, "foo:/x"),
            ("a/b", SpaceSel::Default, "a/b"),
            ("/a/b/", SpaceSel::Default, "a/b"),
            ("", SpaceSel::Default, ""),
        ];
        for (raw, space, path) in cases {
            assert_eq!(split_space(raw), (space, path), "{raw}");
        }
    }

    /// Таблица §17.1 (M9.1, правила проекта): `rules` и `rules/…` — каталог правил проекта;
    /// похожие имена, другой регистр и вложенная `rules` — нет; путь правила — без `rules/`.
    #[test]
    fn project_rules_path_predicate() {
        for yes in ["rules", "rules/a", "rules/a/b", "rules/архитектура/слои"] {
            assert!(is_project_rules_path(yes), "{yes}");
        }
        for no in [
            "Rules/a",
            "RULES",
            "rules-old/a",
            "rulesx",
            "a/rules/b",
            "a/rules",
            "правила/a",
            "rules /a",
            " rules/a",
            "",
        ] {
            assert!(!is_project_rules_path(no), "{no}");
        }
        assert_eq!(project_rule_rel("rules/a/b"), Some("a/b"));
        assert_eq!(project_rule_rel("rules/a"), Some("a"));
        for none in ["rules", "rules/", "Rules/a", "rules-old/a", "a/rules/b", ""] {
            assert_eq!(project_rule_rel(none), None, "{none}");
        }
        assert_eq!(PROJECT_RULES_DIR, "rules");
    }

    #[test]
    fn guid_form() {
        assert!(is_guid(G));
        assert!(is_guid(&G.to_uppercase()));
        assert!(!is_guid("0192f1c47a1e7c3b9a552b1f6f0d9e11"));
        assert!(!is_guid("0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e1z"));
        assert!(!is_guid(""));
    }
}
