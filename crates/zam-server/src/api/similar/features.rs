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
//!   dense целиком от порога отказа записи, кросс-энкодер от [`RERANK_DUP`]) или тот же заголовок
//!   у insight пространства записи (запись не пошла бы: 409); «возможный дубль» — по правилу
//!   калибровки (см. [`Thresholds`]); иначе — нет.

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
/// Кросс-энкодер «очень высоко» — дубль.
pub const RERANK_DUP: f32 = 0.97;

/// Признаки пары (числа — для человека и калибровки).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Features {
    /// Тот же нормализованный заголовок.
    pub title: bool,
    /// Dense-косинус записи и кандидата целиком (лучший по его точкам индекса); `None` — нет
    /// среди ближайших или нет модели.
    pub dense: Option<f32>,
    /// Лучший dense-косинус записи и единицы кандидата.
    pub unit: Option<f32>,
    /// Эта единица (для показа).
    pub unit_text: Option<String>,
    /// Доля веса (IDF) ключей записи, найденная в кандидате.
    pub cover: f64,
    /// Доля веса ключей кандидата, найденная в записи.
    pub cover_back: f64,
    /// Ключи MUST записи (идентификаторы, пути, коды): найдено в кандидате, всего.
    pub must: (usize, usize),
    /// Jaccard 3-шинглов слов.
    pub jaccard: f64,
    /// Балл кросс-энкодера (0..1); `None` — не считался.
    pub rerank: Option<f32>,
}

/// Пороги вердикта (калибровка — в комментарии к `[insights] similar_threshold`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Порог отказа записи (`insights.dedup_threshold`): dense целиком не ниже — дубль.
    pub dedup: f32,
    /// Порог просмотра (`insights.similar_threshold` или `min_score` запроса): dense целиком.
    pub dense: f32,
    /// Лучшая единица.
    pub unit: f32,
    /// Кросс-энкодер.
    pub rerank: f32,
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

/// Вердикт, признак-причина (`title` | `jaccard` | `vector` | `unit` | `rerank`) и его число
/// (у `title` — `None`). `blocks` — insight пространства записи: его тот же заголовок — 409
/// при записи, то есть дубль.
pub fn verdict(f: &Features, t: &Thresholds, blocks: bool) -> (Verdict, &'static str, Option<f64>) {
    let dense = f.dense.unwrap_or(0.0);
    let unit = f.unit.unwrap_or(0.0);
    let rerank = f.rerank.unwrap_or(0.0);
    if f.title && blocks {
        return (Verdict::Duplicate, "title", None);
    }
    if f.jaccard >= JACCARD_DUP {
        return (Verdict::Duplicate, "jaccard", Some(f.jaccard));
    }
    if dense >= t.dedup {
        return (Verdict::Duplicate, "vector", Some(f64::from(dense)));
    }
    if rerank >= RERANK_DUP {
        return (Verdict::Duplicate, "rerank", Some(f64::from(rerank)));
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
    if f.rerank.is_some() && rerank >= t.rerank {
        return (Verdict::Possible, "rerank", Some(f64::from(rerank)));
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
    let body = match body.strip_prefix("---\n").or_else(|| body.strip_prefix("---\r\n")) {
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
        Thresholds {
            dedup: 0.90,
            dense: 0.70,
            unit: 0.70,
            rerank: 0.5,
        }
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
        assert_eq!(note_text("# Заголовок\n\nТекст", None), "# Заголовок\n\nТекст");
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
        assert_eq!(verdict(&j, &th(), false), (Verdict::Duplicate, "jaccard", Some(0.85)));
        let r = Features {
            rerank: Some(0.6),
            ..Features::default()
        };
        assert_eq!(verdict(&r, &th(), false).1, "rerank");
    }
}
