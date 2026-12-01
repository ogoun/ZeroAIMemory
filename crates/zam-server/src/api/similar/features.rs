//! Признаки пары «запись — кандидат» и вердикт проверки похожих (M8.7, задача 6; каскад по
//! вопросу владельца: не только dense-косинус энкодера). Чистые функции: числа приходят от
//! обработчика ([`super`]), правило вердикта — здесь, с порогами калибровки.
//!
//! - **Единицы** ([`units`]): заголовок кандидата и единицы текста препроцессинга M8.4
//!   ([`crate::preprocess::rank::spans`]: предложение, пункт списка, строка таблицы, строка кода) —
//!   от [`UNIT_MIN_WORDS`] слов, не больше [`UNITS_MAX`], каждая до [`UNIT_MAX_CHARS`] символов.
//!   Сходство записи с многопунктовым правилом — лучшее по его пунктам: пересказ одного пункта
//!   целиком с правилом совпадает слабо.
//! - **Вердикт** ([`verdict`]): «дубль» — почти дословно (Jaccard 3-шинглов от [`JACCARD_DUP`],
//!   dense целиком от порога отказа записи) или тот же заголовок у insight пространства записи
//!   (запись не пошла бы: 409); «возможный дубль» — тот же заголовок, dense целиком от порога
//!   просмотра, лучшая единица правила или заметки от порога единиц, слова — покрытие ключей
//!   записи кандидатом от [`COVER_MIN`] (не меньше [`WORDS_MIN_KEYS`] ключей) и ключей кандидата
//!   записью от [`COVER_BACK_MIN`]; иначе — нет. Кросс-энкодер в вердикт не входит: на калибровке (bge-reranker-v2-m3) несвязанные пары
//!   получали до 0,98, а пересказы — от 0,13, его балл — только признак для человека.
//!
//! **Калибровка** (задача 6 M8.7, bge-m3-int8; 47 записей авто-памяти Claude Code против корпуса
//! A — 16 правил Rules и 5 insight — и B — копии рабочей памяти: 16 правил, 189 insight, 9
//! заметок): только dense ≥ 0,70 — дубли 6/7 (A) и 36/37 (B), ложных 0 из 37 и 7; с единицами
//! правил и заметок от 0,68 и словами 0,30/0,40 — 7/7 и 37/37, ложных 0, пары-дубли A 10/12.
//! Несвязанное: dense ≤ 0,672, единица заметки ≤ 0,657, слова ≤ 0,39/0,35. Цифры и разбор —
//! комментарий к `[insights] similar_threshold` в `deploy/config.example.toml`.

use crate::preprocess::rank::spans;

/// Единица короче (слов) — не единица сравнения.
pub const UNIT_MIN_WORDS: usize = 3;
/// Единиц кандидата — не больше (первые по тексту).
pub const UNITS_MAX: usize = 40;
/// Единица длиннее — обрезается (символов).
pub const UNIT_MAX_CHARS: usize = 600;
/// Почти дословно: Jaccard 3-шинглов слов не ниже (порог дедупа выдержек M8.4 —
/// [`crate::preprocess::rank::JACCARD_MAX`]).
pub const JACCARD_DUP: f64 = crate::preprocess::rank::JACCARD_MAX;
/// Слова: доля веса ключей записи, найденная в кандидате, — не ниже (калибровка).
pub const COVER_MIN: f64 = 0.30;
/// Слова: доля веса ключей кандидата, найденная в записи, — не ниже (калибровка).
pub const COVER_BACK_MIN: f64 = 0.40;
/// Слова: ключей записи в кандидате — не меньше (в малой памяти вес несут немногие слова, и одно
/// общее слово давало бы покрытие 100 %).
pub const WORDS_MIN_KEYS: usize = 3;
/// Порог единиц ниже порога dense целиком на столько (калибровка: 0,68 при 0,70; `min_score`
/// запроса двигает оба).
pub const UNIT_OFFSET: f32 = -0.02;

/// Признаки пары (числа — для человека и калибровки).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Features {
    /// Тот же нормализованный заголовок.
    pub title: bool,
    /// Dense-косинус записи и кандидата целиком (лучший по его точкам индекса); `None` — нет
    /// среди ближайших или нет модели.
    pub dense: Option<f32>,
    /// Лучший dense-косинус записи и единицы кандидата (у правил и заметок).
    pub unit: Option<f32>,
    /// Эта единица (для показа).
    pub unit_text: Option<String>,
    /// Доля веса (IDF) ключей записи, найденная в кандидате.
    pub cover: f64,
    /// Сколько ключей записи нашлось в кандидате.
    pub cover_keys: usize,
    /// Доля веса ключей кандидата, найденная в записи.
    pub cover_back: f64,
    /// Ключи MUST записи (идентификаторы, пути, коды): найдено в кандидате, всего.
    pub must: (usize, usize),
    /// Jaccard 3-шинглов слов.
    pub jaccard: f64,
    /// Балл кросс-энкодера (0..1); `None` — не считался. В вердикт не входит.
    pub rerank: Option<f32>,
}

/// Пороги вердикта (калибровка — в модуле).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Порог отказа записи (`insights.dedup_threshold`): dense целиком не ниже — дубль.
    pub dedup: f32,
    /// Порог просмотра (`insights.similar_threshold` или `min_score` запроса): dense целиком.
    pub dense: f32,
    /// Лучшая единица ([`UNIT_OFFSET`] к порогу просмотра).
    pub unit: f32,
}

impl Thresholds {
    /// Пороги для порога отказа `dedup` и порога просмотра `dense`.
    pub fn new(dedup: f32, dense: f32) -> Thresholds {
        Thresholds {
            dedup,
            dense,
            unit: (dense + UNIT_OFFSET).clamp(0.0, 1.0),
        }
    }
}

/// Вердикт пары.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Duplicate,
    Possible,
    None,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Duplicate => "duplicate",
            Verdict::Possible => "possible",
            Verdict::None => "none",
        }
    }
}

/// Вердикт, признак-причина (`title` | `jaccard` | `vector` | `unit` | `words`) и его число (у
/// `title` — `None`, у `words` — покрытие ключей записи). `blocks` — insight пространства записи:
/// его тот же заголовок — 409 при записи, то есть дубль.
pub fn verdict(f: &Features, t: &Thresholds, blocks: bool) -> (Verdict, &'static str, Option<f64>) {
    let dense = f.dense.unwrap_or(0.0);
    let unit = f.unit.unwrap_or(0.0);
    if f.title && blocks {
        return (Verdict::Duplicate, "title", None);
    }
    if f.jaccard >= JACCARD_DUP {
        return (Verdict::Duplicate, "jaccard", Some(f.jaccard));
    }
    if dense >= t.dedup {
        return (Verdict::Duplicate, "vector", Some(f64::from(dense)));
    }
    if f.title {
        return (Verdict::Possible, "title", None);
    }
    if dense >= t.dense {
        return (Verdict::Possible, "vector", Some(f64::from(dense)));
    }
    if unit >= t.unit {
        return (Verdict::Possible, "unit", Some(f64::from(unit)));
    }
    if f.cover >= COVER_MIN && f.cover_back >= COVER_BACK_MIN && f.cover_keys >= WORDS_MIN_KEYS {
        return (Verdict::Possible, "words", Some(f.cover));
    }
    (Verdict::None, "none", None)
}

/// Единицы сравнения кандидата (см. модуль): заголовок `title` и единицы `text`.
pub fn units(title: &str, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s
            .trim()
            .trim_start_matches(['-', '*', '+', '#', '>', ' '])
            .trim();
        let words = s.split_whitespace().count();
        if words < UNIT_MIN_WORDS || out.len() >= UNITS_MAX {
            return;
        }
        let s: String = s.chars().take(UNIT_MAX_CHARS).collect();
        if !out.contains(&s) {
            out.push(s);
        }
    };
    push(title);
    for r in spans(text) {
        push(&text[r]);
    }
    out
}

/// Текст заметки для сравнения: без блока frontmatter (`---` … `---`), его L0 `l0` — первой
/// строкой.
pub fn note_text(raw: &str, l0: Option<&str>) -> String {
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let body = match body
        .strip_prefix("---\n")
        .or_else(|| body.strip_prefix("---\r\n"))
    {
        Some(rest) => match rest.find("\n---") {
            Some(end) => {
                let after = &rest[end + 4..];
                after.trim_start_matches(['\r', '\n'])
            }
            None => body,
        },
        None => body,
    };
    match l0.map(str::trim).filter(|l| !l.is_empty()) {
        Some(l) if !body.contains(l) => format!("{l}\n\n{body}"),
        _ => body.to_string(),
    }
}

/// Косинус нормированных векторов (скалярное произведение).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn th() -> Thresholds {
        Thresholds::new(0.90, 0.70)
    }

    /// Единицы: заголовок и пункты, короткие и повторы — нет, маркеры списка сняты.
    #[test]
    fn units_of_rule() {
        let t = "- Работай без остановок: вопросы — списком в конце.\n- Да.\n\
                 - Вопрос владельцу — по одному, простыми словами.\n";
        let u = units("Общение с владельцем", t);
        assert_eq!(
            u,
            vec![
                "Общение с владельцем".to_string(),
                "Работай без остановок: вопросы — списком в конце.".into(),
                "Вопрос владельцу — по одному, простыми словами.".into(),
            ]
        );
        assert!(units("а б", "").is_empty());
    }

    /// Frontmatter снимается, L0 — первой строкой (если его нет в тексте).
    #[test]
    fn note_text_strips_frontmatter() {
        let raw = "---\nl0: \"Git: явные пути\"\n---\n- Коммить только явные пути.\n";
        assert_eq!(
            note_text(raw, Some("Git: явные пути")),
            "Git: явные пути\n\n- Коммить только явные пути.\n"
        );
        assert_eq!(
            note_text("# Заголовок\n\nТекст", None),
            "# Заголовок\n\nТекст"
        );
    }

    /// Вердикт: порядок причин и пороги.
    #[test]
    fn verdict_rules() {
        let f = |dense: f32, unit: f32| Features {
            dense: Some(dense),
            unit: Some(unit),
            ..Features::default()
        };
        assert_eq!(verdict(&f(0.95, 0.0), &th(), false).0, Verdict::Duplicate);
        assert_eq!(verdict(&f(0.72, 0.0), &th(), false).1, "vector");
        assert_eq!(verdict(&f(0.60, 0.74), &th(), false).1, "unit");
        assert_eq!(verdict(&f(0.60, 0.60), &th(), false).0, Verdict::None);
        let title = Features {
            title: true,
            ..Features::default()
        };
        assert_eq!(verdict(&title, &th(), true).0, Verdict::Duplicate);
        assert_eq!(verdict(&title, &th(), false).0, Verdict::Possible);
        let j = Features {
            jaccard: 0.85,
            ..Features::default()
        };
        assert_eq!(
            verdict(&j, &th(), false),
            (Verdict::Duplicate, "jaccard", Some(0.85))
        );
        // кросс-энкодер в вердикт не входит; слова — покрытие в обе стороны
        let r = Features {
            rerank: Some(0.99),
            ..Features::default()
        };
        assert_eq!(verdict(&r, &th(), false).0, Verdict::None);
        let w = |cover: f64, cover_back: f64| Features {
            cover,
            cover_back,
            cover_keys: WORDS_MIN_KEYS,
            ..Features::default()
        };
        assert_eq!(
            verdict(&w(0.35, 0.45), &th(), false),
            (Verdict::Possible, "words", Some(0.35))
        );
        assert_eq!(verdict(&w(0.35, 0.35), &th(), false).0, Verdict::None);
        assert_eq!(verdict(&w(0.25, 0.80), &th(), false).0, Verdict::None);
        // одно-два общих слова — не повод, даже при покрытии 100 %
        let few = Features {
            cover_keys: WORDS_MIN_KEYS - 1,
            ..w(1.0, 1.0)
        };
        assert_eq!(verdict(&few, &th(), false).0, Verdict::None);
        // порог единиц — на UNIT_OFFSET ниже порога просмотра
        assert_eq!(verdict(&f(0.60, 0.69), &th(), false).1, "unit");
        assert!((Thresholds::new(0.9, 0.6).unit - 0.58).abs() < 1e-6);
    }
}
