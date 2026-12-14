//! Ключи запроса без модели (M8.4, «длинный промпт → 1–3 факта дословно»; приёмы карты
//! поискового движка владельца, задание координатора 2026-11-30): промпт раскладывается на
//! униграммы и биграммы, вес ключа — IDF по словарю FTS5 памяти пользователя
//! (`zam_store::search::term_doc_freq`) с коэффициентами вида.
//!
//! - **Кандидаты** ([`candidates`]): слова от 3 символов без служебных и слов-реплик — основы
//!   ([`zam_search::recall::stem`]); пары соседних таких слов; идентификаторы ([`super::idents`]:
//!   `Тип::метод`, пути, коды ошибок, слова в кавычках) и слова-идентификаторы (CamelCase,
//!   snake_case, `-флаг`) — целиком.
//! - **Вес** ([`weigh`]): `idf = ln(1 + (N − df + ½) / (df + ½))`; слово, которого нет в индексе
//!   (`df = 0`), и частое (`df / N > `[`FREQUENT_SHARE`] при `N ≥ `[`FREQUENT_MIN_DOCS`]) —
//!   0. Коэффициенты: идентификатор и путь
//!   — [`K_IDENT`], слово в кавычках — [`K_QUOTED`], термин словаря или символ карты кода —
//!   [`K_TERM`], пара — [`K_PAIR`].
//! - **MUST** — идентификаторы, пути, коды ошибок, которые реально есть в индексе (`df > 0`).
//!
//! Числа — простые и обоснованные, не подобранные под задачи проверки **[решение исполнителя
//! M8.4]**: доля 0,3 — слово в трети листов памяти ничего не различает; ×2 идентификатору —
//! точное имя различает сильнее слова прозы; ×1,5 — выделенное человеком или названное в словаре.

use zam_search::recall::{norm_word, stem};
use zam_store::search::DfTerm;

use super::idents::Idents;

/// Доля листов, начиная с которой слово — частое (вес 0).
pub const FREQUENT_SHARE: f64 = 0.3;
/// Листов меньше — частоту не учитывать: в малой памяти доля ничего не различает (слово в одном
/// из трёх листов — уже треть).
pub const FREQUENT_MIN_DOCS: u64 = 20;
/// Коэффициент идентификатора и пути.
pub const K_IDENT: f64 = 2.0;
/// Коэффициент слова в кавычках или обратных кавычках.
pub const K_QUOTED: f64 = 1.5;
/// Коэффициент термина словаря или символа карты кода.
pub const K_TERM: f64 = 1.5;
/// Коэффициент пары слов (её IDF и так выше слов по отдельности).
pub const K_PAIR: f64 = 1.0;
/// Слов промпта в разборе — не больше (длинный промпт — начало).
pub const WORDS_MAX: usize = 400;
/// Ключей-кандидатов — не больше.
pub const CANDIDATES_MAX: usize = 64;
/// Ключей в подзапросе «top-8 ключей».
pub const TOP_KEYS: usize = 8;
/// Слов короче — не ключ.
const MIN_CHARS: usize = 3;

/// Вид ключа.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// Слово прозы (основа).
    Word,
    /// Пара соседних слов (основы).
    Pair,
    /// Идентификатор: `Тип::метод`, CamelCase, snake_case, `-флаг`, код ошибки.
    Ident,
    /// Путь или имя файла с расширением.
    Path,
    /// Слово в кавычках или обратных кавычках.
    Quoted,
}

/// Ключ запроса: как написан, основы для сравнения со словами текста (1–2) или нижний регистр
/// идентификатора, вид, вес и MUST.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub text: String,
    pub stems: Vec<String>,
    pub kind: KeyKind,
    pub weight: f64,
    pub must: bool,
}

impl Key {
    fn new(text: &str, stems: Vec<String>, kind: KeyKind) -> Key {
        Key {
            text: text.to_string(),
            stems,
            kind,
            weight: 0.0,
            must: false,
        }
    }

    /// Ключ-идентификатор сравнивается подстрокой текста (без регистра), а не основами слов.
    pub fn is_literal(&self) -> bool {
        matches!(self.kind, KeyKind::Ident | KeyKind::Path | KeyKind::Quoted)
    }

    /// Термин счёта документов для IDF.
    pub fn df_term(&self) -> DfTerm {
        match self.kind {
            KeyKind::Word => DfTerm::Prefix(self.stems[0].clone()),
            KeyKind::Pair => DfTerm::Pair(self.stems[0].clone(), self.stems[1].clone()),
            _ => DfTerm::Phrase(
                self.text
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(norm_word)
                    .collect(),
            ),
        }
    }
}

/// Слово-идентификатор: CamelCase (заглавная внутри при строчных), snake_case, `-флаг`.
pub fn ident_like(w: &str) -> bool {
    let inner_upper =
        w.chars().skip(1).any(char::is_uppercase) && w.chars().any(char::is_lowercase);
    (w.contains('_') && w.chars().any(char::is_alphabetic))
        || (w.starts_with('-') && w.chars().filter(|c| c.is_alphanumeric()).count() >= 2)
        || (inner_upper && w.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// Слова прозы промпта по порядку: `(как написано, нижний регистр)`.
fn prose_words(prompt: &str) -> Vec<(String, String)> {
    prompt
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .take(WORDS_MAX)
        .map(|w| (w.to_string(), norm_word(w)))
        .collect()
}

/// Слово прозы — кандидат в ключ: от 3 символов, не служебное, не реплика, не одни цифры.
fn content_word(w: &str) -> bool {
    w.chars().count() >= MIN_CHARS
        && !zam_core::text::is_stop_word(w)
        && !zam_search::recall::PROMPT_REPLY_WORDS.contains(&w)
        && w.chars().any(char::is_alphabetic)
}

/// Ключи-кандидаты промпта без весов (см. модуль): сначала идентификаторы, затем слова и пары,
/// без повторов, не больше [`CANDIDATES_MAX`].
pub fn candidates(prompt: &str, idents: &Idents) -> Vec<Key> {
    let mut out: Vec<Key> = Vec::new();
    let push = |k: Key, out: &mut Vec<Key>| {
        if out.len() < CANDIDATES_MAX
            && !out.iter().any(|x| {
                x.kind == k.kind && x.stems == k.stems && x.text.eq_ignore_ascii_case(&k.text)
            })
        {
            out.push(k);
        }
    };
    let lit = |s: &str, kind| Key::new(s, vec![norm_word(s)], kind);
    for q in &idents.quals {
        push(lit(q, KeyKind::Ident), &mut out);
    }
    for p in &idents.paths {
        push(lit(p, KeyKind::Path), &mut out);
    }
    for c in &idents.codes {
        push(lit(c, KeyKind::Ident), &mut out);
    }
    for q in &idents.quoted {
        let kind = if ident_like(q) {
            KeyKind::Ident
        } else {
            KeyKind::Quoted
        };
        push(lit(q, kind), &mut out);
    }
    let words = prose_words(prompt);
    for (raw, _) in &words {
        if ident_like(raw) {
            push(lit(raw, KeyKind::Ident), &mut out);
        }
    }
    let content: Vec<Option<String>> = words
        .iter()
        .map(|(raw, low)| (content_word(low) && !ident_like(raw)).then(|| stem(low)))
        .collect();
    for s in content.iter().flatten() {
        push(Key::new(s, vec![s.clone()], KeyKind::Word), &mut out);
    }
    for w in content.windows(2) {
        if let [Some(a), Some(b)] = w
            && a != b
        {
            push(
                Key::new(
                    &format!("{a} {b}"),
                    vec![a.clone(), b.clone()],
                    KeyKind::Pair,
                ),
                &mut out,
            );
        }
    }
    out
}

const QUERY_SYNONYMS: &[&[&str]] = &[&["испо", "подм", "мутац"], &["верн", "откат"]];

/// Небольшой общий словарь v2 для описания правок кода; расширяются только группы, уже
/// представленные в запросе. Веса и дальнейший отбор остаются обычными, по IDF синонима.
pub fn expand_synonyms(mut keys: Vec<Key>) -> Vec<Key> {
    for group in QUERY_SYNONYMS {
        if !keys
            .iter()
            .any(|k| k.kind == KeyKind::Word && group.contains(&k.stems[0].as_str()))
        {
            continue;
        }
        for synonym in *group {
            if keys.len() < CANDIDATES_MAX
                && !keys
                    .iter()
                    .any(|k| k.kind == KeyKind::Word && k.stems[0] == *synonym)
            {
                keys.push(Key::new(synonym, vec![(*synonym).into()], KeyKind::Word));
            }
        }
    }
    keys
}

/// IDF по числу листов `n` и числу листов с термином `df`.
pub fn idf(n: u64, df: u64) -> f64 {
    let (n, df) = (n as f64, df as f64);
    (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
}

/// Веса ключей (см. модуль): `df` — по ключу (тот же порядок), `n` — листов в индексе;
/// `boosted(key)` — термин словаря или символ карты кода. Ключи с весом 0 отбрасываются,
/// остальные — по убыванию веса.
pub fn weigh(mut keys: Vec<Key>, n: u64, df: &[u64], boosted: impl Fn(&Key) -> bool) -> Vec<Key> {
    for (k, d) in keys.iter_mut().zip(df) {
        let frequent = n >= FREQUENT_MIN_DOCS && (*d as f64) / (n as f64) > FREQUENT_SHARE;
        if *d == 0 || n == 0 || frequent {
            k.weight = 0.0;
            continue;
        }
        let mut w = idf(n, *d);
        w *= match k.kind {
            KeyKind::Ident | KeyKind::Path => K_IDENT,
            KeyKind::Quoted => K_QUOTED,
            KeyKind::Pair => K_PAIR,
            KeyKind::Word => 1.0,
        };
        if boosted(k) {
            w *= K_TERM;
        }
        k.weight = w;
        k.must = matches!(k.kind, KeyKind::Ident | KeyKind::Path);
    }
    keys.retain(|k| k.weight > 0.0);
    keys.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    keys
}

/// Текст подзапроса «top-8 ключей»: слова и идентификаторы как в запросе, пары — словами.
pub fn top_query(keys: &[Key]) -> String {
    let mut words: Vec<String> = Vec::new();
    for k in keys.iter().take(TOP_KEYS) {
        let w = match k.kind {
            KeyKind::Pair => k.stems.join(" "),
            _ => k.text.clone(),
        };
        if !words.contains(&w) {
            words.push(w);
        }
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кандидаты: идентификаторы целиком, слова — основами без служебных, пары соседних.
    #[test]
    fn candidates_kinds() {
        let p = "Почему `UserWorks::to_json` падает при сборке crates/a/src/b.rs с флагом \
                 `--locked` и ошибкой E0502 в snake_case_name";
        let x = candidates(p, &super::super::idents::extract(p));
        let has = |kind: KeyKind, text: &str| x.iter().any(|k| k.kind == kind && k.text == text);
        assert!(has(KeyKind::Ident, "UserWorks::to_json"), "{x:#?}");
        assert!(has(KeyKind::Path, "crates/a/src/b.rs"), "{x:#?}");
        assert!(has(KeyKind::Ident, "E0502"), "{x:#?}");
        assert!(has(KeyKind::Ident, "--locked"), "{x:#?}");
        assert!(has(KeyKind::Ident, "snake_case_name"), "{x:#?}");
        assert!(
            x.iter()
                .any(|k| k.kind == KeyKind::Word && k.text == stem("падает"))
        );
        assert!(!x.iter().any(|k| k.kind == KeyKind::Word && k.text == "при"));
        assert!(x.iter().any(|k| k.kind == KeyKind::Pair), "{x:#?}");
    }

    #[test]
    fn synonyms_expand_only_present_group() {
        let p = "Испорти функцию, затем верни прежний текст";
        let x = expand_synonyms(candidates(p, &super::super::idents::extract(p)));
        assert!(x.iter().any(|k| k.text == "мутац"), "{x:#?}");
        assert!(x.iter().any(|k| k.text == "откат"), "{x:#?}");
        let other = expand_synonyms(candidates(
            "Настрой порт сервера",
            &super::super::idents::extract("Настрой порт сервера"),
        ));
        assert!(!other.iter().any(|k| k.text == "мутац"));
    }

    /// Веса: нет в индексе и частое — 0 (отброшены); идентификатор ×2 и MUST; редкое тяжелее.
    #[test]
    fn weights() {
        let keys = vec![
            Key::new("abc", vec!["abc".into()], KeyKind::Word),
            Key::new("редк", vec!["редк".into()], KeyKind::Word),
            Key::new("част", vec!["част".into()], KeyKind::Word),
            Key::new("Foo::bar", vec!["foo::bar".into()], KeyKind::Ident),
            Key::new("нет", vec!["нет".into()], KeyKind::Word),
        ];
        let w = weigh(keys, 100, &[10, 2, 50, 10, 0], |k| k.text == "abc");
        let names: Vec<&str> = w.iter().map(|k| k.text.as_str()).collect();
        assert_eq!(names, vec!["Foo::bar", "редк", "abc"], "{w:#?}");
        assert!(w[0].must && !w[1].must && !w[2].must);
        assert!((w[0].weight - 2.0 * idf(100, 10)).abs() < 1e-9);
        assert!((w[1].weight - idf(100, 2)).abs() < 1e-9);
        assert!((w[2].weight - 1.5 * idf(100, 10)).abs() < 1e-9);
        // малая память: частота ничего не значит — слово в половине листов остаётся
        let small = weigh(
            vec![Key::new("част", vec!["част".into()], KeyKind::Word)],
            4,
            &[2],
            |_| false,
        );
        assert_eq!(small.len(), 1);
        assert!(idf(100, 2) > idf(100, 10));
        assert_eq!(top_query(&w), "Foo::bar редк abc");
    }

    #[test]
    fn ident_words() {
        for w in ["UserWorks", "snake_case", "--locked", "-x1"] {
            assert!(ident_like(w), "{w}");
        }
        for w in ["Слово", "слово", "-", "ABC"] {
            assert!(!ident_like(w), "{w}");
        }
    }
}
