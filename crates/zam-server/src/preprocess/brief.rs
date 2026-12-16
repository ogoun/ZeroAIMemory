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

/// Выдержка справки v2 с данными для строки «Внимание» и меток источника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Excerpt {
    pub id: String,
    pub head: String,
    pub tags: String,
    pub text: String,
    pub answer: Option<String>,
    pub updated_at: Option<String>,
    pub full_tokens: usize,
}

/// Строка «Внимание»: индекс исходной выдержки и дословный текст.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Attention {
    pub excerpt: usize,
    pub text: String,
}

/// Строка «Ещё есть».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2More {
    pub id: String,
    pub head: String,
    pub tags: String,
    pub updated_at: Option<String>,
    pub full_tokens: usize,
}

/// Вход сборки справки v2.
#[derive(Debug, Clone, Default)]
pub struct V2Input {
    pub source: Source,
    pub sources: usize,
    pub excerpts: Vec<V2Excerpt>,
    pub attention: Vec<V2Attention>,
    pub more: Vec<V2More>,
    pub code: Vec<String>,
    /// Текст после «Поиск: »; присутствует только при итоге `weak`.
    pub search_hint: Option<String>,
}

/// Собранная справка v2: исходные индексы показанных выдержек и строк «Внимания», id из «Ещё
/// есть».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefV2 {
    /// Text after all cuts, grouped by source. Never persisted in the run journal.
    pub visible: Vec<(String, String, &'static str)>,
    pub text: String,
    pub included: Vec<usize>,
    pub attention: Vec<usize>,
    pub more: Vec<String>,
}

#[derive(Debug, Clone)]
struct V2Group {
    indices: Vec<usize>,
    excerpt: V2Excerpt,
}

fn date(updated_at: Option<&str>) -> Option<&str> {
    updated_at
        .and_then(|s| s.split(['T', ' ']).next())
        .filter(|s| !s.is_empty())
}

fn source_meta(tags: &str, updated_at: Option<&str>, full_tokens: usize) -> String {
    let mut parts = Vec::new();
    if !tags.is_empty() {
        parts.push(tags.to_string());
    }
    if let Some(d) = date(updated_at) {
        parts.push(d.to_string());
    }
    if full_tokens > 0 {
        parts.push(format!("~{full_tokens} ток"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(" · "))
    }
}

fn clip_word(text: &str, max: usize) -> String {
    let one = text.trim();
    if one.chars().count() <= max {
        return one.to_string();
    }
    let cut: String = one.chars().take(max.saturating_sub(2)).collect();
    let end = cut.rfind(char::is_whitespace).unwrap_or(cut.len());
    format!("{} …", cut[..end].trim_end())
}

fn clip_head(head: &str) -> String {
    if head.chars().count() <= 80 {
        return head.to_string();
    }
    if let Some(inner) = head.strip_prefix('«').and_then(|s| s.strip_suffix('»')) {
        format!("«{}»", clip_word(inner, 78))
    } else {
        clip_word(head, 80)
    }
}

fn without_attention(text: &str, attention: &str) -> String {
    let attention = attention.trim();
    if attention.is_empty() {
        return text.trim().to_string();
    }
    let mut out = text.to_string();
    if let Some(i) = out.find(attention) {
        out.replace_range(i..i + attention.len(), "");
    }
    out.trim_matches(|c: char| c.is_whitespace() || c == '…')
        .trim()
        .to_string()
}

fn render_v2(
    input: &V2Input,
    excerpts: &[V2Group],
    attention: &[V2Attention],
    more: &[V2More],
) -> String {
    let n = input.sources as u64;
    let k = excerpts.len() as u64;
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
    if !attention.is_empty() {
        out.push_str("Внимание:\n");
        for a in attention {
            let Some(e) = input.excerpts.get(a.excerpt) else {
                continue;
            };
            out.push_str(&format!(
                "- {} — {}{}\n",
                clip_word(&a.text, 240),
                e.id,
                source_meta(&e.tags, None, 0)
            ));
        }
        if !excerpts.is_empty() {
            out.push_str("Найдено:\n");
        }
    }
    for group in excerpts {
        let e = &group.excerpt;
        out.push_str(&format!(
            "- {} {}{}:\n  {}\n",
            e.id,
            e.head,
            source_meta(&e.tags, e.updated_at.as_deref(), e.full_tokens),
            e.text.trim()
        ));
    }
    if !more.is_empty() {
        out.push_str("Ещё есть (memory_read по id):\n");
        for m in more {
            out.push_str(&format!(
                "- {}{} {}\n",
                m.id,
                source_meta(&m.tags, m.updated_at.as_deref(), m.full_tokens),
                clip_head(&m.head)
            ));
        }
    }
    if let Some(hint) = input
        .search_hint
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        out.push_str(&format!("Поиск: {}\n", clip_word(hint, 300)));
    }
    if !input.code.is_empty() {
        out.push_str(&format!("Код: {} (карта кода).\n", input.code.join(", ")));
    }
    out
}

/// Справка v2 в пределах бюджета и места канала. Листы одной записи образуют один блок; при
/// нехватке места снимаются «Ещё есть» с конца, затем выдержки с конца, затем «Внимание» со
/// второй строки.
pub fn assemble_v2(input: &V2Input, budget: usize, room: Option<Room>) -> BriefV2 {
    let mut groups: Vec<V2Group> = Vec::new();
    for (i, e) in input.excerpts.iter().enumerate() {
        if let Some(group) = groups.iter_mut().find(|g| g.excerpt.id == e.id) {
            group.indices.push(i);
            if !e.text.trim().is_empty() {
                if !group.excerpt.text.trim().is_empty() {
                    group.excerpt.text.push_str("\n …\n");
                }
                group.excerpt.text.push_str(e.text.trim());
            }
            if group.excerpt.answer.is_none() {
                group.excerpt.answer = e.answer.clone();
            }
            if group.excerpt.updated_at.is_none() {
                group.excerpt.updated_at = e.updated_at.clone();
            }
            group.excerpt.full_tokens = group.excerpt.full_tokens.max(e.full_tokens);
        } else {
            groups.push(V2Group {
                indices: vec![i],
                excerpt: e.clone(),
            });
        }
    }
    for group in &mut groups {
        for a in input.attention.iter().filter(|a| {
            input
                .excerpts
                .get(a.excerpt)
                .is_some_and(|e| e.id == group.excerpt.id)
        }) {
            group.excerpt.text = without_attention(&group.excerpt.text, &a.text);
        }
        let (capped, cut) = capped(
            &Excerpt {
                id: group.excerpt.id.clone(),
                head: group.excerpt.head.clone(),
                tags: group.excerpt.tags.clone(),
                text: group.excerpt.text.clone(),
            },
            FRAGMENT_TOKENS_MAX,
        );
        group.excerpt.text = capped.text;
        if cut {
            group.excerpt.text.push_str(CUT_MARK);
        }
    }
    groups.retain(|g| !g.excerpt.text.trim().is_empty());
    let mut attention: Vec<V2Attention> = input
        .attention
        .iter()
        .filter(|a| {
            input
                .excerpts
                .get(a.excerpt)
                .is_some_and(|e| !e.id.is_empty())
        })
        .cloned()
        .collect();
    let mut more = input.more.clone();
    let fits = |groups: &[V2Group], attention: &[V2Attention], more: &[V2More]| {
        let text = render_v2(input, groups, attention, more);
        !text.trim().is_empty()
            && room.is_none_or(|r| r.fits(&text))
            && count_tokens(&text) <= budget
    };
    while !more.is_empty() && !fits(&groups, &attention, &more) {
        more.pop();
    }
    while groups.len() > 1 && !fits(&groups, &attention, &more) {
        groups.pop();
    }
    while attention.len() > 1 && !fits(&groups, &attention, &more) {
        attention.pop();
    }
    if !groups.is_empty() && !fits(&groups, &attention, &more) {
        let full = groups[0].excerpt.text.clone();
        if let Some(end) = cut_points(&full).into_iter().find(|end| {
            groups[0].excerpt.text = full[..*end].trim_end().to_string() + CUT_MARK;
            fits(&groups, &attention, &more)
        }) {
            groups[0].excerpt.text = full[..end].trim_end().to_string() + CUT_MARK;
        }
    }
    if (groups.is_empty() && attention.is_empty()) || !fits(&groups, &attention, &more) {
        return BriefV2 {
            visible: Vec::new(),
            text: String::new(),
            included: Vec::new(),
            attention: Vec::new(),
            more: Vec::new(),
        };
    }
    BriefV2 {
        visible: attention
            .iter()
            .filter_map(|a| {
                Some((
                    input.excerpts.get(a.excerpt)?.id.clone(),
                    clip_word(&a.text, 240),
                    "attention",
                ))
            })
            .chain(groups.iter().map(|g| {
                (
                    g.excerpt.id.clone(),
                    g.excerpt.text.trim().to_owned(),
                    "excerpt",
                )
            }))
            .collect(),
        text: render_v2(input, &groups, &attention, &more),
        included: groups
            .iter()
            .flat_map(|g| g.indices.iter().copied())
            .collect(),
        attention: attention.iter().map(|a| a.excerpt).collect(),
        more: more.iter().map(|m| m.id.clone()).collect(),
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

    fn v2_ex(id: &str, text: &str, answer: Option<&str>) -> V2Excerpt {
        V2Excerpt {
            id: id.into(),
            head: format!("«Заголовок {id}»"),
            tags: "gotcha·th".into(),
            text: text.into(),
            answer: answer.map(str::to_string),
            updated_at: Some("2026-12-03T12:30:00Z".into()),
            full_tokens: 420,
        }
    }

    fn v2_input() -> V2Input {
        V2Input {
            source: Source::Model { calls: 1 },
            sources: 40,
            excerpts: vec![
                v2_ex("i:A", "Симптом: не тот порт. Решение: использовать 7700.", Some("Решение: использовать 7700.")),
                v2_ex("i:A", "Второй лист той же записи.", None),
                v2_ex("i:B", "Другая найденная выдержка.", None),
            ],
            attention: vec![
                V2Attention {
                    excerpt: 0,
                    text: "Решение: использовать 7700.".into(),
                },
                V2Attention {
                    excerpt: 2,
                    text: "Заголовок i:B".into(),
                },
            ],
            more: vec![
                V2More {
                    id: "i:C".into(),
                    head: format!("«{}»", "длинный заголовок ".repeat(8)),
                    tags: "failure".into(),
                    updated_at: Some("2026-11-20T01:00:00Z".into()),
                    full_tokens: 600,
                },
                V2More {
                    id: "n:D".into(),
                    head: "разработка/выпуск › Шаги".into(),
                    tags: String::new(),
                    updated_at: None,
                    full_tokens: 0,
                },
            ],
            code: vec!["crates/a/src/b.rs#Foo::bar".into()],
            search_hint: Some("найдено слабо — «id:X» в памяти не встречается; искать самому: memory_search «порт сервер».".into()),
        }
    }

    #[test]
    fn assemble_v2_sections_and_merged_record() {
        let b = assemble_v2(&v2_input(), 4000, None);
        assert_eq!(b.included, vec![0, 1, 2]);
        assert_eq!(b.attention, vec![0, 2]);
        assert_eq!(b.more, vec!["i:C", "n:D"]);
        let t = &b.text;
        assert!(
            t.contains("(1 вызов модели, 40 фрагментов, выбрано 2).\nВнимание:\n"),
            "{t}"
        );
        assert!(
            t.contains("- Решение: использовать 7700. — i:A [gotcha·th]\n")
                && t.contains("- Заголовок i:B — i:B [gotcha·th]\nНайдено:\n"),
            "{t}"
        );
        assert!(t.contains("- i:A «Заголовок i:A» [gotcha·th · 2026-12-03 · ~420 ток]:\n  Симптом: не тот порт. \n …\nВторой лист той же записи.\n"), "{t}");
        assert_eq!(t.matches("Решение: использовать 7700.").count(), 1, "{t}");
        assert!(
            t.contains("Ещё есть (memory_read по id):\n- i:C [failure · 2026-11-20 · ~600 ток] «"),
            "{t}"
        );
        assert!(t.contains("Поиск: найдено слабо"), "{t}");
        assert!(
            t.ends_with("Код: crates/a/src/b.rs#Foo::bar (карта кода).\n"),
            "{t}"
        );
        assert!(t.find("Поиск:").unwrap() < t.find("Код:").unwrap());
    }

    #[test]
    fn assemble_v2_eviction_order() {
        let input = v2_input();
        let full = assemble_v2(&input, 100_000, None);
        let one_more = assemble_v2(
            &input,
            100_000,
            Some(Room::Chars(full.text.chars().count() - 1)),
        );
        assert_eq!(one_more.more, vec!["i:C"], "{}", one_more.text);
        assert_eq!(one_more.included, full.included);

        let mut expected = input.clone();
        expected.excerpts.truncate(2);
        expected.more.clear();
        let target = assemble_v2(&expected, 100_000, None);
        let one_excerpt = assemble_v2(
            &input,
            100_000,
            Some(Room::Chars(target.text.chars().count())),
        );
        assert_eq!(one_excerpt.included, vec![0, 1], "{}", one_excerpt.text);
        assert_eq!(one_excerpt.attention, vec![0]);
        assert!(one_excerpt.more.is_empty());
        assert!(one_excerpt.text.contains("Поиск:"));

        expected.attention.truncate(1);
        let target = assemble_v2(&expected, 100_000, None);
        let one_attention = assemble_v2(
            &input,
            100_000,
            Some(Room::Chars(target.text.chars().count())),
        );
        assert_eq!(one_attention.attention, vec![0], "{}", one_attention.text);
        assert_eq!(one_attention.included, vec![0, 1]);
        assert!(one_attention.text.contains("Поиск:"));
        assert_eq!(assemble_v2(&input, 1, None).text, "");
    }
}
