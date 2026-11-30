//! Справка препроцессинга агенту (M8.4 §4 пп. 4–6): сервер собирает её из **дословного** текста
//! выбранных моделью единиц; связка `note` модели проверяется ([`check_note`]); размер — не
//! больше бюджета счётчиком токенов выдачи и места в канале агента ([`Room`], [`assemble`]).
//!
//! ```text
//! ZeroAIMemory: к запросу — локальный препроцессинг (2 шага, 9 источников, выбрано 3).
//! <note>
//! - i:01M8… «Заголовок» [gotcha·th]: <дословные единицы>
//! - n:01M7… docs/x.md › Раздел: <дословные единицы>
//! Код: crates/a/src/b.rs#Тип::метод (карта кода).
//! Подробнее — memory_read по id; ещё не читано: n:…, i:….
//! ```
//!
//! Единицы одной выдержки — через пробел, если все однострочные и короткие, иначе каждая с новой
//! строки (отступ — перед единицей, внутри неё ничего не меняется). Не влезает в бюджет или в
//! место канала агента (`output_limit` запроса хука: канал минус отложенный вывод — справку
//! не обрезает клиент посреди выдержки) —
//! снимаются единицы с конца приоритета модели (у каждой выдержки остаётся первая), затем
//! выдержки целиком с конца — их ссылки уходят в строку «ещё не читано»: у каждой выдержки
//! остаётся ссылка на источник.

use zam_core::text::plural_ru;
use zam_store::count_tokens;

/// Первая строка справки.
pub const HEAD: &str = "ZeroAIMemory: к запросу — локальный препроцессинг";
/// Связка: предложений — не больше.
pub const NOTE_SENTENCES_MAX: usize = 3;
/// Связка: символов — не больше.
pub const NOTE_CHARS_MAX: usize = 400;
/// Ссылок в строке «ещё не читано» — не больше.
pub const UNREAD_MAX: usize = 5;
/// Единицы выдержки в одну строку — если все однострочные и вместе не длиннее, символов.
const INLINE_MAX_CHARS: usize = 300;

/// Выбранная выдержка: ссылка, заголовок для строки, метки (`gotcha·th`) и дословные единицы
/// по приоритету модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    pub id: String,
    pub head: String,
    pub tags: String,
    pub units: Vec<String>,
}

/// Вход сборки справки.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub steps: usize,
    pub sources: usize,
    pub excerpts: Vec<Excerpt>,
    /// Проверенная связка (или `None`).
    pub note: Option<String>,
    /// Символы карты кода: `путь#qual`.
    pub code: Vec<String>,
    /// Найденное, но не выбранное и ещё не выданное сессии: ссылки.
    pub unread: Vec<String>,
}

/// Место справки в канале агента (M8.4: поле `output_limit` запроса хука — канал агента минус
/// отложенный вывод того же ответа): символы (Claude Code) или байты UTF-8 (Codex, Kimi Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Chars(usize),
    Bytes(usize),
}

impl Room {
    /// Текст помещается (перевод строки в конце справки — тоже в счёт).
    pub fn fits(self, text: &str) -> bool {
        match self {
            Room::Chars(n) => text.chars().count() <= n,
            Room::Bytes(n) => text.len() <= n,
        }
    }
}

/// Собранная справка: текст и индексы выдержек, вошедших в неё (по порядку входа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub text: String,
    pub included: Vec<usize>,
}

fn excerpt_block(e: &Excerpt) -> String {
    let tags = if e.tags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", e.tags)
    };
    let mut s = format!("- {} {}{tags}:", e.id, e.head);
    let inline = e.units.iter().all(|u| !u.contains('\n'))
        && e.units.iter().map(|u| u.chars().count() + 1).sum::<usize>() <= INLINE_MAX_CHARS;
    for u in &e.units {
        s.push_str(if inline { " " } else { "\n  " });
        s.push_str(u);
    }
    s
}

fn render(input: &Input, excerpts: &[(usize, Excerpt)], unread: &[String]) -> String {
    let n = excerpts.len() as u64;
    let steps = input.steps as u64;
    let sources = input.sources as u64;
    let mut out = format!(
        "{HEAD} ({steps} {}, {sources} {}, выбрано {n}).\n",
        plural_ru(steps, "шаг", "шага", "шагов"),
        plural_ru(sources, "источник", "источника", "источников"),
    );
    if let Some(note) = input.note.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(note);
        out.push('\n');
    }
    for (_, e) in excerpts {
        out.push_str(&excerpt_block(e));
        out.push('\n');
    }
    if !input.code.is_empty() {
        out.push_str(&format!("Код: {} (карта кода).\n", input.code.join(", ")));
    }
    let unread: Vec<&str> = unread.iter().take(UNREAD_MAX).map(String::as_str).collect();
    if unread.is_empty() {
        out.push_str("Подробнее — memory_read по id.\n");
    } else {
        out.push_str(&format!(
            "Подробнее — memory_read по id; ещё не читано: {}.\n",
            unread.join(", ")
        ));
    }
    out
}

/// Справка в пределах `budget` токенов и места `room` канала агента (нет — без предела места;
/// см. модуль). Выдержек нет (или ни одна не влезла) — пустой текст: тишина, как у обычного
/// `prompt`.
pub fn assemble(input: &Input, budget: usize, room: Option<Room>) -> Brief {
    let mut ex: Vec<(usize, Excerpt)> = input
        .excerpts
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, e)| !e.units.is_empty())
        .collect();
    let mut unread = input.unread.clone();
    let fits = |ex: &[(usize, Excerpt)], unread: &[String]| {
        let text = render(input, ex, unread);
        room.is_none_or(|r| r.fits(&text)) && count_tokens(&text) <= budget
    };
    // 1) единицы с конца приоритета: последняя выдержка, у которой их больше одной
    while !ex.is_empty() && !fits(&ex, &unread) {
        let Some(last) = ex.iter_mut().rev().find(|(_, e)| e.units.len() > 1) else {
            break;
        };
        last.1.units.pop();
    }
    // 2) выдержки целиком с конца — ссылка остаётся в «ещё не читано»
    while !ex.is_empty() && !fits(&ex, &unread) {
        if let Some((_, e)) = ex.pop() {
            unread.retain(|u| *u != e.id);
            unread.insert(0, e.id);
        }
    }
    if ex.is_empty() {
        return Brief {
            text: String::new(),
            included: Vec::new(),
        };
    }
    Brief {
        text: render(input, &ex, &unread),
        included: ex.iter().map(|(i, _)| *i).collect(),
    }
}

/// Слова связки, которые должны встречаться в источниках или запросе (§4 п. 5): числа, пути,
/// идентификаторы (`::`, `_`, точка или дефис между латиницей/цифрами, заглавная внутри слова,
/// буквы с цифрами), флаги (`-x`, `--long`), ссылки и слова в кавычках «…», "…", `…`.
pub fn risky_tokens(note: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        let s = s.trim();
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    };
    // кавычки
    for (open, close) in [('«', '»'), ('"', '"'), ('`', '`'), ('“', '”')] {
        let mut rest = note;
        while let Some(a) = rest.find(open) {
            let after = &rest[a + open.len_utf8()..];
            let Some(b) = after.find(close) else {
                break;
            };
            add(&after[..b]);
            rest = &after[b + close.len_utf8()..];
        }
    }
    const EXEMPT: [&str; 4] = ["e.g", "i.e", "etc", "vs"];
    for raw in note.split(|c: char| c.is_whitespace()) {
        let w = raw.trim_matches(|c: char| {
            matches!(
                c,
                '.' | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '"'
                    | '\''
                    | '«'
                    | '»'
                    | '`'
                    | '“'
                    | '”'
                    | '…'
            )
        });
        if w.is_empty() || EXEMPT.contains(&w.to_lowercase().as_str()) {
            continue;
        }
        let latin_or_digit = w.chars().any(|c| c.is_ascii_alphanumeric());
        let has_digit = w.chars().any(|c| c.is_ascii_digit());
        let inner_upper =
            w.chars().skip(1).any(char::is_uppercase) && w.chars().any(char::is_lowercase);
        let risky = has_digit
            || w.starts_with('-')
            || w.contains("::")
            || w.contains('/')
            || w.contains('\\')
            || w.contains('_')
            || w.contains('#')
            || w.contains('@')
            || (latin_or_digit && (w.contains('.') || w.contains('-') || w.contains(':')))
            || inner_upper;
        if risky {
            add(w);
        }
    }
    out
}

/// Первые [`NOTE_SENTENCES_MAX`] предложений, не длиннее [`NOTE_CHARS_MAX`] символов, в одну
/// строку.
fn note_head(note: &str) -> String {
    let one: String = note.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut count = 0;
    for (i, c) in one.char_indices() {
        out.push(c);
        if matches!(c, '.' | '!' | '?') && one[i + c.len_utf8()..].starts_with(' ') {
            count += 1;
            if count >= NOTE_SENTENCES_MAX {
                break;
            }
        }
    }
    if out.chars().count() > NOTE_CHARS_MAX {
        let cut: String = out.chars().take(NOTE_CHARS_MAX).collect();
        // по границе предложения, иначе по слову
        let end = cut
            .rfind(['.', '!', '?'])
            .map(|i| i + 1)
            .or_else(|| cut.rfind(' '))
            .unwrap_or(cut.len());
        out = cut[..end].trim_end().to_string();
    }
    out.trim().to_string()
}

/// Проверка связки (§4 п. 5): каждое [рискованное слово](risky_tokens) встречается (без учёта
/// регистра) в выбранных единицах или запросе (`allowed`) — `Ok(связка)` (первые предложения,
/// маска секретов); иначе `Err(слова, которых нет)` — связка отбрасывается.
pub fn check_note(note: &str, allowed: &[&str]) -> Result<String, Vec<String>> {
    let head = note_head(note);
    if head.is_empty() {
        return Err(Vec::new());
    }
    let hay: String = allowed.join("\n").to_lowercase();
    let missing: Vec<String> = risky_tokens(&head)
        .into_iter()
        .filter(|t| !hay.contains(&t.to_lowercase()))
        .collect();
    if missing.is_empty() {
        Ok(crate::api::agent_view::mask(&head).into_owned())
    } else {
        Err(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(id: &str, units: &[&str]) -> Excerpt {
        Excerpt {
            id: id.into(),
            head: format!("«{id}»"),
            tags: "gotcha·th".into(),
            units: units.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Справка — дословные единицы, ссылки, «ещё не читано»; многострочная единица — с новой
    /// строки без правок внутри.
    #[test]
    fn assemble_verbatim() {
        let code = "```sh\ncargo build --locked\n```";
        let input = Input {
            steps: 2,
            sources: 9,
            excerpts: vec![
                ex(
                    "i:A",
                    &["Сборка идёт в target/m84.", "Кэш растёт до 100 ГБ."],
                ),
                ex("n:B", &[code]),
            ],
            note: Some("Ловушка сборки и команда.".into()),
            code: vec!["crates/a/src/b.rs#Foo::bar".into()],
            unread: vec!["i:C".into()],
        };
        let b = assemble(&input, 4000, None);
        assert_eq!(b.included, vec![0, 1]);
        let t = &b.text;
        assert!(
            t.starts_with(
                "ZeroAIMemory: к запросу — локальный препроцессинг (2 шага, 9 источников, \
                 выбрано 2).\nЛовушка сборки и команда.\n"
            ),
            "{t}"
        );
        assert!(
            t.contains(
                "- i:A «i:A» [gotcha·th]: Сборка идёт в target/m84. Кэш растёт до 100 ГБ.\n"
            ),
            "{t}"
        );
        assert!(t.contains(code), "{t}");
        assert!(t.contains("Код: crates/a/src/b.rs#Foo::bar (карта кода).\n"));
        assert!(t.ends_with("Подробнее — memory_read по id; ещё не читано: i:C.\n"));
        assert_eq!(assemble(&Input::default(), 4000, None).text, "");
    }

    /// Бюджет: сначала единицы с конца приоритета (первая у выдержки остаётся), затем выдержки
    /// целиком с конца — их ссылки в «ещё не читано».
    #[test]
    fn assemble_budget() {
        let long = |w: &str| format!("{} конец.", w.repeat(60));
        let input = Input {
            steps: 1,
            sources: 3,
            excerpts: vec![
                ex("i:A", &[&long("альфа "), &long("бета ")]),
                ex("i:B", &[&long("гамма "), &long("дельта ")]),
            ],
            ..Input::default()
        };
        let full = count_tokens(&assemble(&input, 100_000, None).text);
        let b = assemble(&input, full - 10, None);
        assert_eq!(b.included, vec![0, 1]);
        assert!(
            !b.text.contains("дельта") && b.text.contains("бета"),
            "{}",
            b.text
        );
        let only_a = Input {
            excerpts: vec![ex("i:A", &[&long("альфа ")])],
            unread: vec!["i:B".into()],
            ..input.clone()
        };
        let need = count_tokens(&assemble(&only_a, 100_000, None).text);
        let b = assemble(&input, need, None);
        assert_eq!(b.included, vec![0], "{}", b.text);
        assert!(b.text.contains("ещё не читано: i:B"), "{}", b.text);
        assert!(count_tokens(&b.text) <= need);
        assert_eq!(assemble(&input, 10, None).text, "");
    }

    /// Место канала агента (M8.4, `output_limit`): справка укладывается в него тем же порядком,
    /// что в бюджет токенов, — единицы с конца приоритета, затем выдержки целиком; байты
    /// (Codex, Kimi) у кириллицы строже символов (Claude Code); бюджет токенов действует и с
    /// местом; не влезает ничего — пусто.
    #[test]
    fn assemble_room() {
        let long = |w: &str| format!("{} конец.", w.repeat(60));
        let input = Input {
            steps: 1,
            sources: 3,
            excerpts: vec![
                ex("i:A", &[&long("альфа "), &long("бета ")]),
                ex("i:B", &[&long("гамма "), &long("дельта ")]),
            ],
            ..Input::default()
        };
        let full = assemble(&input, 100_000, None).text;
        assert_eq!(
            assemble(&input, 100_000, Some(Room::Bytes(full.len()))).text,
            full
        );
        let n = full.chars().count();
        assert_eq!(assemble(&input, 100_000, Some(Room::Chars(n))).text, full);
        // байтов меньше — без последней единицы, обе выдержки на месте
        let b = assemble(&input, 100_000, Some(Room::Bytes(full.len() - 1)));
        assert_eq!(b.included, vec![0, 1]);
        assert!(
            b.text.len() < full.len() && !b.text.contains("дельта"),
            "{}",
            b.text
        );
        // символов столько же, сколько байтов, — у кириллицы вдвое свободнее: всё влезает
        let b = assemble(&input, 100_000, Some(Room::Chars(full.len() - 1)));
        assert_eq!(b.text, full);
        // места на одну выдержку — вторая уходит в «ещё не читано»
        let only_a = Input {
            excerpts: vec![ex("i:A", &[&long("альфа ")])],
            unread: vec!["i:B".into()],
            ..input.clone()
        };
        let need = assemble(&only_a, 100_000, None).text.len();
        let b = assemble(&input, 100_000, Some(Room::Bytes(need)));
        assert_eq!(b.included, vec![0], "{}", b.text);
        assert!(b.text.len() <= need && b.text.contains("ещё не читано: i:B"));
        // бюджет токенов строже места — действует он
        let tokens = count_tokens(&assemble(&only_a, 100_000, None).text);
        let b = assemble(&input, tokens, Some(Room::Bytes(full.len())));
        assert_eq!(b.included, vec![0], "{}", b.text);
        assert_eq!(assemble(&input, 100_000, Some(Room::Bytes(40))).text, "");
    }

    /// Связка: числа, пути, идентификаторы и слова в кавычках — только из источников или
    /// запроса (без учёта регистра); иначе отбрасывается со списком слов.
    #[test]
    fn note_check() {
        let units = [
            "Сборка идёт в target/m84 за 40 минут.",
            "Флаг --locked обязателен.",
        ];
        let ok = check_note(
            "Ловушка в TARGET/m84: сборка 40 минут, нужен флаг --locked. Смотри правило.",
            &[units[0], units[1], "вопрос"],
        );
        assert!(ok.is_ok(), "{ok:?}");
        let bad = check_note("Сборка займёт 45 минут в target/m85.", &units).unwrap_err();
        assert_eq!(bad, vec!["45".to_string(), "target/m85".to_string()]);
        let bad = check_note("Используй `cargo xtask` и «ZamServer».", &units).unwrap_err();
        assert!(bad.contains(&"cargo xtask".to_string()), "{bad:?}");
        // слово только из запроса — можно
        assert!(check_note("Ответ про E0502.", &["ошибка E0502"]).is_ok());
        // предложений — не больше трёх
        let n = check_note("Раз. Два. Три. Четыре.", &[]).unwrap();
        assert_eq!(n, "Раз. Два. Три.");
        assert!(check_note("   ", &[]).is_err());
    }

    #[test]
    fn risky_words() {
        let r = risky_tokens("Use UserWorks and snake_case, not e.g. plain words; v2 -x ok.");
        assert_eq!(r, vec!["UserWorks", "snake_case", "v2", "-x"]);
    }
}
