//! Запрос человека в снимке сессии (M9.1 §8.4): вставки клиента и хуков в тексте запроса — не
//! слова человека. Один фильтр у адаптеров журналов (`zam-cli`, `cmd/hook/snapshot/claude.rs`,
//! `kimi.rs`) и у снимка из шагов посредника ([`super::steps`]) **[решение контроллера M9.1]**:
//! посредник снимает из запроса только `<system-reminder>`, и без общего фильтра запрос хука и
//! тот же запрос из шагов при слиянии расходились бы.
//!
//! - [`strip_tags`] — вырезает вставки `<тег>…</тег>` (и `<тег атрибуты…>…</тег>`) за один
//!   проход по тексту;
//! - [`claude_prompt`] — запрос Claude Code: вставки [`CLAUDE_INSERT_TAGS`] и строки
//!   «[Request interrupted by user…]» прочь, пробелы по краям сняты;
//! - [`kimi_prompt`] — запрос Kimi Code: вставки [`KIMI_INSERT_TAGS`] прочь, пробелы по краям
//!   сняты (рецензия T13, раунд 2).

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

/// Служебные вставки Kimi Code в тексте запроса — не слова человека (`hook_result` — вывод хука
/// `UserPromptSubmit`, Kimi 2.8: первой частью `turn.prompt`, с атрибутом `hook_event`).
pub const KIMI_INSERT_TAGS: [&str; 3] = ["system-reminder", "system", "hook_result"];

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

/// Запрос человека из текста сообщения Kimi Code (см. модуль); пустой — вставки без слов.
pub fn kimi_prompt(text: &str) -> String {
    strip_tags(text, &KIMI_INSERT_TAGS)
}

/// Текст без вставок `<тег>…</тег>` и `<тег атрибуты…>…</тег>` (Kimi Code 2.8:
/// `<hook_result hook_event="…">`); пробелы по краям сняты. Незакрытая вставка (`<тег>` без
/// `</тег>`) вырезается до конца текста: это вывод, обрезанный клиентом или самим журналом, и
/// слова человека после него не идут (лучше потерять хвост запроса, чем взять вывод команды).
///
/// Открытие вставки — `<тег`, за которым `>` или пробельный символ (`<тег-другой>` — не она);
/// имена тегов — без `<`, `>` и пробелов. Вырезается самое раннее открытие — до закрывающего
/// тега после открывающего, — затем самое раннее в том, что осталось, в том числе открытие,
/// сложившееся на стыке выреза.
///
/// Один проход **[решение контроллера M9.1]** (рецензия T13, раунд 2: поиск с начала после
/// каждого выреза квадратичен на запросе из многих вставок). Символы переносятся в результат по
/// одному; открытие узнаётся по его последнему символу (`>` или пробел после имени тега): тогда
/// результат кончается на `<тег`. Внутри открытия нет `<`, поэтому открытия не перекрываются, и
/// раньше узнаётся то, что раньше начинается; в перенесённой части полного открытия нет. Порядок
/// вырезов — тот же, что у поиска с начала. Всё, что просмотрено поиском `>` и закрывающего
/// тега, вырезается, а на пробел и `>` приходится по сравнению окончания с каждым тегом, —
/// время линейно по длине текста.
pub fn strip_tags(text: &str, tags: &[&str]) -> String {
    let opens: Vec<String> = tags.iter().map(|t| format!("<{t}")).collect();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let found = if c == '>' || c.is_whitespace() {
            opens.iter().position(|o| out.ends_with(o.as_str()))
        } else {
            None
        };
        let Some(k) = found else {
            out.push(c);
            continue;
        };
        // открытие `<тег` + `c`: вырезается от `<` (уже в результате) до закрывающего тега
        out.truncate(out.len() - opens[k].len());
        if c != '>' {
            // атрибуты — до первого `>`; нет его — открытие до конца текста
            rest = rest.find('>').map_or("", |g| &rest[g + 1..]);
        }
        let close = format!("</{}>", tags[k]);
        rest = rest.find(&close).map_or("", |g| &rest[g + close.len()..]);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::limits::PROMPT_MAX;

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

    /// Рецензия T13, раунд 2: худший ввод прежнего поиска с начала — запрос предельной длины шага
    /// посредника из одних вставок подряд — разбирается верно (время не мерится); вставка,
    /// сложившаяся на стыке выреза, тоже вырезается.
    #[test]
    fn strip_tags_many_inserts() {
        let unit = "<bash-input></bash-input>";
        let text = unit.repeat(PROMPT_MAX / unit.len());
        assert!(text.len() <= PROMPT_MAX && text.len() + unit.len() > PROMPT_MAX);
        assert_eq!(claude_prompt(&text), "");
        assert_eq!(
            claude_prompt(&format!("{text}почини{text} тесты{text}")),
            "почини тесты"
        );
        // незакрытые подряд: первая — до конца текста
        let open = "<bash-input>".repeat(PROMPT_MAX / "<bash-input>".len());
        assert_eq!(claude_prompt(&format!("слова {open}")), "слова");
        // `<тег` без `>` и пробела после имени — не вставка
        let half = "<bash-input".repeat(PROMPT_MAX / "<bash-input".len());
        assert_eq!(claude_prompt(&half), half);
        // открытие на стыке: `<bash-` + вырезанная вставка + `input>`
        assert_eq!(
            claude_prompt("<bash-<bash-input></bash-input>input>x</bash-input>слова"),
            "слова"
        );
    }

    /// Рецензия T13, раунд 2: запрос Kimi Code — без `<system-reminder>`, `<system>` и вывода
    /// хука `<hook_result hook_event="…">` (фильтр адаптера журнала Kimi, перенесён в ядро).
    #[test]
    fn kimi_prompt_noise() {
        let t = "<hook_result hook_event=\"UserPromptSubmit\">память</hook_result>\n\
                 <system-reminder>r</system-reminder>почини <system>s</system>тесты";
        assert_eq!(kimi_prompt(t), "почини тесты");
        assert_eq!(kimi_prompt("<system>только вставка</system>"), "");
        // вставки Claude Code у Kimi — не вставки
        assert_eq!(
            kimi_prompt("<bash-input>ls</bash-input>"),
            "<bash-input>ls</bash-input>"
        );
        assert_eq!(kimi_prompt("<systems>x</systems>"), "<systems>x</systems>");
    }

    /// Прежний фильтр (до раунда 2) — поиск самого раннего открытия с начала после каждого выреза
    /// (квадратичный): эталон для [`strip_tags_matches_rescan`].
    fn strip_tags_rescan(text: &str, tags: &[&str]) -> String {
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

    /// Первое открытие `<tag>` или `<tag атрибуты…>` в `s` прежнего фильтра: начало и конец
    /// открывающего тега; открытие без `>` — до конца текста.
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

    /// Однопроходный [`strip_tags`] вырезает то же, что прежний поиск с начала: тексты из обрывков
    /// тегов обоих наборов (открытия на стыке вырезов, незакрытые, с атрибутами, похожие имена).
    #[test]
    fn strip_tags_matches_rescan() {
        const PARTS: [&str; 24] = [
            "<",
            ">",
            " ",
            "\n",
            "\u{3000}",
            "a",
            "я",
            "-x",
            "bash-",
            "input",
            "<bash-",
            "<bash-input>",
            "</bash-input>",
            "</bash-",
            "<system",
            "system>",
            "<system>",
            "</system>",
            "<system-reminder>",
            "</system-reminder>",
            "<hook_result",
            " hook_event=\"x\">",
            "</hook_result>",
            "<command-name>",
        ];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..20_000 {
            let n = next() % 14;
            let s: String = (0..n)
                .map(|_| PARTS[(next() % PARTS.len() as u64) as usize])
                .collect();
            for tags in [&CLAUDE_INSERT_TAGS[..], &KIMI_INSERT_TAGS[..]] {
                assert_eq!(strip_tags(&s, tags), strip_tags_rescan(&s, tags), "{s:?}");
            }
        }
    }
}
