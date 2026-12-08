//! Запрос человека в снимке сессии (M9.1 §8.4): вставки клиента и хуков в тексте запроса — не
//! слова человека. Один фильтр у адаптера журнала Claude Code (`zam-cli`,
//! `cmd/hook/snapshot/claude.rs`) и у снимка из шагов посредника ([`super::steps`])
//! **[решение контроллера M9.1]**: посредник снимает из запроса только `<system-reminder>`, и без
//! общего фильтра запрос хука и тот же запрос из шагов при слиянии расходились бы.
//!
//! - [`strip_tags`] — вырезает вставки `<тег>…</тег>` (и `<тег атрибуты…>…</тег>`); общий и для
//!   адаптера Kimi Code (свой набор тегов);
//! - [`claude_prompt`] — запрос Claude Code: вставки [`CLAUDE_INSERT_TAGS`] и строки
//!   «[Request interrupted by user…]» прочь, пробелы по краям сняты.

/// Вставки клиента Claude Code и хуков в тексте запроса — не слова человека.
pub const CLAUDE_INSERT_TAGS: [&str; 13] = [
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "command-name",
    "command-message",
    "command-args",
    "system-reminder",
    "user-prompt-submit-hook",
    "task-notification",
    "user_instructions",
];

/// Начало строки-пометки Claude Code о прерванном ходе.
const INTERRUPTED: &str = "[Request interrupted by user";

/// Запрос человека из текста сообщения Claude Code (см. модуль); пустой — вставки без слов.
pub fn claude_prompt(text: &str) -> String {
    strip_tags(text, &CLAUDE_INSERT_TAGS)
        .lines()
        .filter(|l| !l.trim_start().starts_with(INTERRUPTED))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Текст без вставок `<тег>…</тег>` и `<тег атрибуты…>…</тег>` (Kimi Code 2.8:
/// `<hook_result hook_event="…">`); пробелы по краям сняты. Незакрытая вставка (`<тег>` без
/// `</тег>`) вырезается до конца текста: это вывод, обрезанный клиентом или самим журналом, и
/// слова человека после него не идут (лучше потерять хвост запроса, чем взять вывод команды).
/// Каждый проход вырезает непустой отрезок — цикл конечен.
pub fn strip_tags(text: &str, tags: &[&str]) -> String {
    let mut s = text.to_string();
    loop {
        let found = tags
            .iter()
            .filter_map(|t| open_tag(&s, t).map(|(i, j)| (i, j, *t)))
            .min();
        let Some((i, j, t)) = found else { break };
        let close = format!("</{t}>");
        let end = s[j..].find(&close).map_or(s.len(), |k| j + k + close.len());
        s.replace_range(i..end, "");
    }
    s.trim().to_string()
}

/// Первое открытие вставки `<tag>` или `<tag атрибуты…>` в `s`: начало и конец открывающего тега
/// (`<tag-другой>` — не она). Открытие без `>` — до конца текста.
fn open_tag(s: &str, tag: &str) -> Option<(usize, usize)> {
    let pat = format!("<{tag}");
    let mut from = 0;
    while let Some(k) = s[from..].find(&pat) {
        let i = from + k;
        let after = i + pat.len();
        match s[after..].chars().next() {
            Some('>') => return Some((i, after + 1)),
            Some(c) if c.is_whitespace() => {
                return Some((i, s[after..].find('>').map_or(s.len(), |g| after + g + 1)));
            }
            _ => from = after,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Вставки и пометка о прерывании прочь; `<tag-другой>` — не вставка; незакрытая — до конца.
    #[test]
    fn claude_prompt_noise() {
        let t = "<command-name>/clear</command-name>\n<command-message>clear</command-message>\n\
                 почини тесты\n[Request interrupted by user for tool use]\n\
                 <system-reminder>напоминание</system-reminder>";
        assert_eq!(claude_prompt(t), "почини тесты");
        assert_eq!(
            claude_prompt("<bash-input>ls</bash-input><bash-stdout>a</bash-stdout>"),
            ""
        );
        assert_eq!(
            claude_prompt("<task-notification>\n<task-id>1</task-id>\n</task-notification>"),
            ""
        );
        assert_eq!(
            claude_prompt("<bash-inputs>x</bash-inputs>"),
            "<bash-inputs>x</bash-inputs>"
        );
        assert_eq!(claude_prompt("слова <bash-stdout>вывод без конца"), "слова");
        assert_eq!(
            strip_tags(
                "a <hook_result hook_event=\"x\">r</hook_result> b",
                &["hook_result"]
            ),
            "a  b"
        );
    }
}
