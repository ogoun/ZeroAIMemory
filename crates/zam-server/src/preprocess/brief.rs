//! Справка препроцессинга агенту (M8.4 §4 пп. 4–6): сервер собирает её из **дословного** текста
//! фрагментов — выбранных моделью или, если модель не выбрала, первых фрагментов поиска
//! (страховка полноты, модуль [`super`]); связка `note` модели проверяется ([`check_note`]);
//! размер — не больше бюджета счётчиком токенов выдачи и места в канале агента ([`Room`],
//! [`assemble`]).
//!
//! ```text
//! ZeroAIMemory: к запросу — локальный препроцессинг (1 вызов модели, 20 фрагментов, выбрано 2).
//! <note>
//! - n:01M7… docs/x.md › Раздел [th]:
//!   <дословный текст фрагмента>
//! - i:01M8… «Заголовок» [gotcha·hyp]: <короткий фрагмент в строку>
//! Код: crates/a/src/b.rs#Тип::метод (карта кода).
//! Подробнее — memory_read по id; ещё найдено: n:…, i:….
//! ```
//!
//! Страховка — та же форма с первой строкой «лучшие совпадения поиска (<почему>; N фрагментов,
//! показано K)» и без связки. Фрагмент длиннее [`FRAGMENT_TOKENS_MAX`] — его дословное начало по
//! границе единиц ([`super::units`]) и « …». Фрагменты идут по приоритету (выбор модели или
//! порядок поиска); не влезающий в бюджет или в место канала агента (`output_limit` запроса
//! хука: канал минус отложенный вывод) пропускается — следующие ещё пробуются, ссылка
//! пропущенного уходит в «ещё найдено»; первый, не влезающий целиком, — его начало по границе
//! единиц. Ни один не влез — пустая справка.

use zam_core::text::plural_ru;
use zam_store::count_tokens;

use super::units::split;

/// Первая строка справки из выбора модели.
pub const HEAD: &str = "ZeroAIMemory: к запросу — локальный препроцессинг";
/// Первая строка справки-страховки.
pub const HEAD_FALLBACK: &str = "ZeroAIMemory: к запросу — лучшие совпадения поиска";
/// Связка: предложений — не больше.
pub const NOTE_SENTENCES_MAX: usize = 3;
/// Связка: символов — не больше.
pub const NOTE_CHARS_MAX: usize = 400;
/// Ссылок в строке «ещё найдено» — не больше.
pub const UNREAD_MAX: usize = 5;
/// Фрагмент в справке — не длиннее, токенов (длиннее — дословное начало).
pub const FRAGMENT_TOKENS_MAX: usize = 700;
/// Фрагмент в строку после заголовка — если однострочный и не длиннее, символов.
const INLINE_MAX_CHARS: usize = 200;
/// Пометка обрезанного фрагмента (после дословного начала).
const CUT_MARK: &str = " …";

/// Фрагмент справки: ссылка, заголовок для строки, метки (`gotcha·th`) и дословный текст.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    pub id: String,
    pub head: String,
    pub tags: String,
    pub text: String,
}

/// Откуда справка: выбор модели (обращений) или страховка (почему).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Model { calls: usize },
    Fallback { why: &'static str },
}

impl Default for Source {
    fn default() -> Self {
        Source::Model { calls: 1 }
    }
}

/// Вход сборки справки.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub source: Source,
    /// Найдено фрагментов.
    pub sources: usize,
    /// Фрагменты по приоритету.
    pub excerpts: Vec<Excerpt>,
    /// Проверенная связка (или `None`).
    pub note: Option<String>,
    /// Символы карты кода: `путь#qual`.
    pub code: Vec<String>,
    /// Найденное, но не вошедшее и ещё не выданное сессии: ссылки.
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

/// Собранная справка: текст и индексы фрагментов, вошедших в неё (по порядку входа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    pub text: String,
    pub included: Vec<usize>,
}

/// Фрагмент в справке: текст (возможно, дословное начало) и обрезан ли он.
#[derive(Debug, Clone)]
struct Shown {
    i: usize,
    e: Excerpt,
    cut: bool,
}

fn excerpt_block(s: &Shown) -> String {
    let e = &s.e;
    let tags = if e.tags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", e.tags)
    };
    let mark = if s.cut { CUT_MARK } else { "" };
    let text = e.text.trim();
    if !text.contains('\n') && text.chars().count() <= INLINE_MAX_CHARS {
        format!("- {} {}{tags}: {text}{mark}", e.id, e.head)
    } else {
        format!("- {} {}{tags}:\n  {text}{mark}", e.id, e.head)
    }
}

fn render(input: &Input, shown: &[Shown], unread: &[String]) -> String {
    let k = shown.len() as u64;
    let n = input.sources as u64;
    let frags = plural_ru(n, "фрагмент", "фрагмента", "фрагментов");
    let mut out = match &input.source {
        Source::Model { calls } => {
            let c = *calls as u64;
            format!(
                "{HEAD} ({c} {} модели, {n} {frags}, выбрано {k}).\n",
                plural_ru(c, "вызов", "вызова", "вызовов")
            )
        }
        Source::Fallback { why } => {
            format!("{HEAD_FALLBACK} ({why}; {n} {frags}, показано {k}).\n")
        }
    };
    if let Some(note) = input.note.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(note);
        out.push('\n');
    }
    for s in shown {
        out.push_str(&excerpt_block(s));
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
            "Подробнее — memory_read по id; ещё найдено: {}.\n",
            unread.join(", ")
        ));
    }
    out
}

/// Дословные начала текста по границам единиц, от длинного к короткому (концы в байтах).
fn cut_points(text: &str) -> Vec<usize> {
    let mut ends: Vec<usize> = split(text).iter().map(|u| u.range.end).collect();
    ends.retain(|e| *e < text.len());
    ends.reverse();
    ends
}

/// Фрагмент не длиннее `max` токенов: целиком или дословное начало по границе единиц (нет
/// подходящей — начало по символам).
fn capped(e: &Excerpt, max: usize) -> (Excerpt, bool) {
    if count_tokens(&e.text) <= max {
        return (e.clone(), false);
    }
    let end = cut_points(&e.text)
        .into_iter()
        .find(|end| count_tokens(&e.text[..*end]) <= max)
        .unwrap_or_else(|| {
            zam_search::truncate_to_tokens(&e.text, max, &count_tokens)
                .trim_end()
                .len()
        });
    let mut c = e.clone();
    c.text = e.text[..end].trim_end().to_string();
    (c, true)
}

/// Ссылки «ещё найдено»: пропущенные бюджетом, затем найденные — без вошедших и повторов.
fn unread_of(skipped: &[String], input: &Input, shown: &[Shown]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in skipped.iter().chain(&input.unread) {
        if !shown.iter().any(|s| s.e.id == *id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// Справка в пределах `budget` токенов и места `room` канала агента (нет — без предела места;
/// см. модуль). Фрагментов нет (или ни один не влез) — пустой текст.
pub fn assemble(input: &Input, budget: usize, room: Option<Room>) -> Brief {
    let fits = |shown: &[Shown], unread: &[String]| {
        let text = render(input, shown, unread);
        room.is_none_or(|r| r.fits(&text)) && count_tokens(&text) <= budget
    };
    let mut shown: Vec<Shown> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (i, e) in input.excerpts.iter().enumerate() {
        if e.text.trim().is_empty() {
            continue;
        }
        let (c, cut) = capped(e, FRAGMENT_TOKENS_MAX);
        let mut next = shown.clone();
        next.push(Shown {
            i,
            e: c.clone(),
            cut,
        });
        if fits(&next, &unread_of(&skipped, input, &next)) {
            shown = next;
            continue;
        }
        // первый не влезает — его дословное начало по границе единиц
        if shown.is_empty() {
            let fitted = cut_points(&c.text).into_iter().find_map(|end| {
                let mut p = c.clone();
                p.text = c.text[..end].trim_end().to_string();
                let try_ = vec![Shown { i, e: p, cut: true }];
                fits(&try_, &unread_of(&skipped, input, &try_)).then_some(try_)
            });
            if let Some(f) = fitted {
                shown = f;
                continue;
            }
        }
        skipped.push(e.id.clone());
    }
    // «ещё найдено» выросло — снять с конца, пока не влезет
    let mut unread = unread_of(&skipped, input, &shown);
    while !shown.is_empty() && !fits(&shown, &unread) {
        if let Some(s) = shown.pop() {
            skipped.insert(0, s.e.id);
        }
        unread = unread_of(&skipped, input, &shown);
    }
    if shown.is_empty() {
        return Brief {
            text: String::new(),
            included: Vec::new(),
        };
    }
    Brief {
        text: render(input, &shown, &unread),
        included: shown.iter().map(|s| s.i).collect(),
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

    fn ex(id: &str, text: &str) -> Excerpt {
        Excerpt {
            id: id.into(),
            head: format!("«{id}»"),
            tags: "gotcha·th".into(),
            text: text.into(),
        }
    }

    fn long(w: &str) -> String {
        format!("{} конец. Ещё {w} тут.", w.repeat(60))
    }

    /// Справка — дословные фрагменты: короткий — в строку, многострочный — с новой строки без
    /// правок внутри; первая строка — по источнику; «ещё найдено», «Код».
    #[test]
    fn assemble_verbatim() {
        let code = "## Сборка\n\n```sh\ncargo build --locked\n```";
        let input = Input {
            source: Source::Model { calls: 2 },
            sources: 9,
            excerpts: vec![
                ex("i:A", "Сборка идёт в target/m84. Кэш растёт до 100 ГБ."),
                ex("n:B", code),
            ],
            note: Some("Ловушка сборки и команда.".into()),
            code: vec!["crates/a/src/b.rs#Foo::bar".into()],
            unread: vec!["i:C".into(), "i:A".into()],
        };
        let b = assemble(&input, 4000, None);
        assert_eq!(b.included, vec![0, 1]);
        let t = &b.text;
        assert!(
            t.starts_with(
                "ZeroAIMemory: к запросу — локальный препроцессинг (2 вызова модели, 9 \
                 фрагментов, выбрано 2).\nЛовушка сборки и команда.\n"
            ),
            "{t}"
        );
        assert!(
            t.contains(
                "- i:A «i:A» [gotcha·th]: Сборка идёт в target/m84. Кэш растёт до 100 ГБ.\n"
            ),
            "{t}"
        );
        assert!(
            t.contains(&format!("- n:B «n:B» [gotcha·th]:\n  {code}\n")),
            "{t}"
        );
        assert!(t.contains("Код: crates/a/src/b.rs#Foo::bar (карта кода).\n"));
        assert!(
            t.ends_with("Подробнее — memory_read по id; ещё найдено: i:C.\n"),
            "{t}"
        );
        let fb = Input {
            source: Source::Fallback {
                why: "локальная модель не ответила",
            },
            note: None,
            ..input
        };
        assert!(assemble(&fb, 4000, None).text.starts_with(
            "ZeroAIMemory: к запросу — лучшие совпадения поиска (локальная модель не \
                 ответила; 9 фрагментов, показано 2).\n- i:A"
        ));
        assert_eq!(assemble(&Input::default(), 4000, None).text, "");
    }

    /// Бюджет: не влезающий фрагмент пропускается, следующие пробуются; пропущенный — в «ещё
    /// найдено»; первый не влезающий — дословное начало по границе единиц.
    #[test]
    fn assemble_budget_greedy() {
        let big = format!(
            "{} конец. {}",
            "альфа ".repeat(60),
            "Ещё одно длинное предложение хвоста тут. ".repeat(5)
        );
        let input = Input {
            sources: 3,
            excerpts: vec![
                ex("i:A", "Коротко о главном."),
                ex("i:B", &big),
                ex("i:C", "Ещё коротко."),
            ],
            ..Input::default()
        };
        // приоритет: длинный второй входит, третий — нет
        let full = count_tokens(&assemble(&input, 100_000, None).text);
        let b = assemble(&input, full - 5, None);
        assert_eq!(b.included, vec![0, 1], "{}", b.text);
        assert!(b.text.contains("ещё найдено: i:C"), "{}", b.text);
        // места на первый и третий — второй пропущен, третий пробуется
        let a_c = Input {
            excerpts: vec![ex("i:A", "Коротко о главном."), ex("i:C", "Ещё коротко.")],
            unread: vec!["i:B".into()],
            ..input.clone()
        };
        let need = count_tokens(&assemble(&a_c, 100_000, None).text);
        let b = assemble(&input, need, None);
        assert_eq!(b.included, vec![0, 2], "{}", b.text);
        assert!(b.text.contains("ещё найдено: i:B"), "{}", b.text);
        // первый длинный не влезает — его начало
        let only = Input {
            excerpts: vec![ex("i:B", &big)],
            ..input.clone()
        };
        let whole = count_tokens(&assemble(&only, 100_000, None).text);
        let b = assemble(&only, whole - 3, None);
        assert_eq!(b.included, vec![0]);
        assert!(b.text.contains(" …\n"), "{}", b.text);
        let head = b
            .text
            .split(":\n  ")
            .nth(1)
            .unwrap()
            .split(" …")
            .next()
            .unwrap();
        assert!(big.starts_with(head), "дословное начало");
        assert_eq!(assemble(&input, 10, None).text, "");
    }

    /// Предел фрагмента — дословное начало по границе единиц.
    #[test]
    fn fragment_cap() {
        let text = "Первое предложение. ".repeat(200);
        let (c, cut) = capped(&ex("n:A", &text), 50);
        assert!(cut && text.starts_with(&c.text) && c.text.ends_with('.'));
        assert!(count_tokens(&c.text) <= 50);
        let (c, cut) = capped(&ex("n:A", "Коротко."), 50);
        assert!(!cut && c.text == "Коротко.");
    }

    /// Место канала агента (`output_limit`): байты у кириллицы строже символов; бюджет токенов
    /// действует и с местом; не влезает ничего — пусто.
    #[test]
    fn assemble_room() {
        let input = Input {
            sources: 2,
            excerpts: vec![ex("i:A", &long("альфа ")), ex("i:B", &long("гамма "))],
            ..Input::default()
        };
        let full = assemble(&input, 100_000, None).text;
        assert_eq!(
            assemble(&input, 100_000, Some(Room::Bytes(full.len()))).text,
            full
        );
        let n = full.chars().count();
        assert_eq!(assemble(&input, 100_000, Some(Room::Chars(n))).text, full);
        // места на один фрагмент — второй уходит в «ещё найдено»
        let b = assemble(&input, 100_000, Some(Room::Bytes(full.len() - 1)));
        assert_eq!(b.included, vec![0], "{}", b.text);
        assert!(b.text.contains("ещё найдено: i:B"));
        // символов столько же, сколько байтов, — у кириллицы вдвое свободнее: всё влезает
        let b = assemble(&input, 100_000, Some(Room::Chars(full.len() - 1)));
        assert_eq!(b.text, full);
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
