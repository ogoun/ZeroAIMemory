//! Детерминированный отбор фрагментов без модели (M8.4; приёмы карты поискового движка владельца —
//! задание координатора 2026-11-30): взвешенный RRF подзапросов, квота листов на заметку,
//! экстрактивные выдержки по образцу сниппетов веб-поиска (`relev_sents`), счёт фрагмента, дедуп,
//! порог выдачи и «уверенный первый».
//!
//! - **RRF** ([`weighted_rrf`]): `Σ w_список / (k + ранг)`, `k = `[`RRF_K`].
//! - **Кандидаты выдержек** ([`rank`]): первые [`EXTRACT_TOP`] фрагментов RRF, не больше
//!   [`PER_NOTE`] листов одной заметки или записи.
//! - **Предложения** ([`spans`]): единицы текста ([`super::units`]: предложение, пункт списка,
//!   строка таблицы); блок кода — построчно.
//! - **Счёт предложения** ([`sentence_score`]): сумма весов **уникальных** ключей (повтор того же
//!   ключа не добавляет), бонус MUST (вес ключа ещё раз), бонус близости — пары совпавших
//!   ключей ближе окна `|q| + 4` слов (`|q|` — совпавших ключей), вклад
//!   `PROX × min(w₁, w₂) / d²`. Совпадение слова — по основе ключа (слово текста начинается с
//!   неё), пары — подряд, идентификатора и пути — подстрокой без регистра.
//! - **Выдержка** — до [`SENTENCES`] лучших предложений (при равенстве — более раннее) в порядке
//!   текста, дословно; короткое (меньше [`SHORT_WORDS`] слов) — с соседней следующей единицей.
//!   Ни одно предложение не совпало (фрагмент нашёл вектор) — первые единицы.
//! - **Счёт фрагмента** — `0,4 · RRF/RRF₁ + 0,4 · лучшее/лучшее₁ + 0,2 · покрытие`; покрытие —
//!   доля веса всех ключей запроса, совпавших где-либо во фрагменте.
//! - **Дедуп** — выдержки с Jaccard 3-шинглов слов больше [`JACCARD_MAX`] — остаётся лучшая.
//! - **Порог** ([`passes`]): справка — если покрытие первого не меньше [`TAU`]; иначе обычные
//!   подсказки. **Уверенный первый** ([`confident`]): покрыты все MUST запроса (если они есть) и
//!   счёт первого больше второго в [`MARGIN`] раз — модель его не снимает. **Сильные**
//!   ([`strong`]): счёт не меньше [`STRONG_SHARE`] счёта первого (до [`STRONG_MAX`]) — их модель
//!   тоже не снимает: это и детерминированный выбор без модели.
//!
//! **[решение исполнителя M8.4]** Числа счёта — простые (веса — поровну поиску и лучшему
//! предложению, покрытие — уточнение; отрыв 1,3 — заметный перевес). Порог — по офлайн-проверке
//! 2026-11-30 (8 задач стенда — положительные, 16 задач чужих проектов на тех же снимках —
//! отрицательные): покрытие **всех** ключей первым фрагментом, τ = 0,16 выбран leave-one-out
//! (точность 21 из 24, пороги разбиений 0,15–0,16; по всем данным — один ложный пропуск, одна
//! ложная справка); покрытие первых 16 ключей у длинного промпта занижено редкими словами,
//! совпадение по MUST как обход порога давало 7 ложных справок из 16 (имена инструментов и пути
//! есть и в чужих проектах) — поэтому порог без обхода MUST. Сильные не снимаются моделью: по
//! трассам той же проверки модель убирала выдержку с фактом в 5 из 16 прогонов, а пропуск урока
//! дороже лишней выдержки («сначала полнота, потом точность»).

use std::collections::HashSet;
use std::ops::Range;

use zam_search::recall::norm_word;

use super::keys::{Key, KeyKind};
use super::units::{UnitKind, UnitRole, split};
use super::{Evidence, Profile, ProfileParams};

/// Постоянная RRF.
pub const RRF_K: f64 = 10.0;
/// Фрагментов RRF, из которых режутся выдержки.
pub const EXTRACT_TOP: usize = 10;
/// Листов одной заметки или записи — не больше.
pub const PER_NOTE: usize = 2;
/// Лучших предложений выдержки.
pub const SENTENCES: usize = 3;
/// Предложение короче (слов) — с соседней единицей.
pub const SHORT_WORDS: usize = 8;
/// Бонус близости.
pub const PROX: f64 = 0.5;
/// Порог покрытия первого фрагмента (leave-one-out, см. модуль).
pub const TAU: f64 = 0.16;
/// Доля счёта первого, с которой выдержка — сильная.
pub const STRONG_SHARE: f64 = 0.5;
/// Сильных выдержек профиля M8.4 — не больше; у v2 предел в `ProfileParams`.
pub const STRONG_MAX: usize = 4;
/// Отрыв уверенного первого от второго.
pub const MARGIN: f64 = 1.3;
/// Порог почти одинаковых выдержек (Jaccard 3-шинглов слов).
pub const JACCARD_MAX: f64 = 0.8;
/// Порог почти одинаковых полных текстов разных записей.
pub const RECORD_JACCARD_MAX: f64 = 0.7;

/// Взвешенный RRF: `lists` — `(вес, номера кандидатов по рангу)`; итог — `(номер, балл)` по
/// убыванию (при равенстве — меньший номер).
pub fn weighted_rrf(lists: &[(f64, Vec<usize>)]) -> Vec<(usize, f64)> {
    let mut score: Vec<(usize, f64)> = Vec::new();
    for (w, list) in lists {
        for (rank, c) in list.iter().enumerate() {
            let add = w / (RRF_K + rank as f64 + 1.0);
            match score.iter_mut().find(|(x, _)| x == c) {
                Some((_, s)) => *s += add,
                None => score.push((*c, add)),
            }
        }
    }
    score.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    score
}

#[derive(Debug, Clone)]
struct Span {
    range: Range<usize>,
    role: UnitRole,
    label: String,
}

fn text_spans(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    for u in split(text) {
        if u.kind != UnitKind::Code {
            out.push(Span {
                range: u.range,
                role: u.role,
                label: u.label,
            });
            continue;
        }
        let mut start = u.range.start;
        for line in text[u.range.clone()].split_inclusive('\n') {
            let end = start + line.len();
            let t = line.trim();
            if !t.is_empty() && !t.starts_with("```") && !t.starts_with("~~~") {
                let lead = line.len() - line.trim_start().len();
                out.push(Span {
                    range: start + lead..start + lead + t.len(),
                    role: u.role,
                    label: u.label.clone(),
                });
            }
            start = end;
        }
    }
    out
}

/// Предложения текста: единицы ([`split`]), блок кода — построчно (непустые строки).
pub fn spans(text: &str) -> Vec<Range<usize>> {
    text_spans(text).into_iter().map(|s| s.range).collect()
}

/// Слова текста с байтовыми диапазонами (нижний регистр, `ё` → `е`).
fn words(text: &str) -> Vec<(String, Range<usize>)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        let w = c.is_alphanumeric() || c == '_';
        match (start, w) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                out.push((norm_word(&text[s..i]), s..i));
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Совпадения ключей в тексте: `(номер ключа, позиции слов)`.
fn matches(keys: &[Key], text: &str) -> Vec<(usize, Vec<usize>)> {
    let ws = words(text);
    let low = norm_word(text);
    let mut out = Vec::new();
    for (ki, k) in keys.iter().enumerate() {
        let pos: Vec<usize> = if k.is_literal() {
            let needle = norm_word(&k.text);
            // позиция — слово, в котором начинается совпадение (нижний регистр той же длины —
            // у кириллицы и латиницы; иначе — первое слово)
            low.match_indices(&needle)
                .map(|(at, _)| ws.iter().position(|(_, r)| r.end > at).unwrap_or(0))
                .collect()
        } else if k.kind == KeyKind::Pair {
            ws.windows(2)
                .enumerate()
                .filter(|(_, p)| p[0].0.starts_with(&k.stems[0]) && p[1].0.starts_with(&k.stems[1]))
                .map(|(i, _)| i)
                .collect()
        } else {
            ws.iter()
                .enumerate()
                .filter(|(_, (w, _))| w.starts_with(&k.stems[0]))
                .map(|(i, _)| i)
                .collect()
        };
        if !pos.is_empty() {
            out.push((ki, pos));
        }
    }
    out
}

/// Счёт предложения по совпадениям `m` (см. модуль).
pub fn sentence_score(keys: &[Key], m: &[(usize, Vec<usize>)]) -> f64 {
    let mut s: f64 = m.iter().map(|(k, _)| keys[*k].weight).sum();
    s += m
        .iter()
        .filter(|(k, _)| keys[*k].must)
        .map(|(k, _)| keys[*k].weight)
        .sum::<f64>();
    let window = m.len() + 4;
    for (i, (ka, pa)) in m.iter().enumerate() {
        for (kb, pb) in &m[i + 1..] {
            let d = pa
                .iter()
                .flat_map(|a| pb.iter().map(move |b| a.abs_diff(*b)))
                .min()
                .unwrap_or(usize::MAX)
                .max(1);
            if d <= window {
                s += PROX * keys[*ka].weight.min(keys[*kb].weight) / (d * d) as f64;
            }
        }
    }
    s
}

/// Отобранный фрагмент: номер кандидата, балл RRF, выдержка (дословные диапазоны текста по
/// порядку), лучшее предложение, покрытие, совпадение по MUST и счёт.
#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    pub cand: usize,
    pub rrf: f64,
    pub excerpt: Vec<Range<usize>>,
    pub best: f64,
    pub coverage: f64,
    /// Ключи MUST, совпавшие во фрагменте.
    pub musts: Vec<usize>,
    pub score: f64,
    /// Первая единица-ответ исходного текста — источник дословной строки «Внимание».
    pub answer: Option<Range<usize>>,
}

impl Ranked {
    /// Текст выдержки: дословные куски через « … ».
    pub fn text(&self, src: &str) -> String {
        self.excerpt
            .iter()
            .map(|r| src[r.clone()].trim())
            .collect::<Vec<_>>()
            .join(" … ")
    }
}

struct Extracted {
    ranges: Vec<Range<usize>>,
    best: f64,
    hit: HashSet<usize>,
    answer: Option<Range<usize>>,
}

/// Выдержка фрагмента `text`: наследование метки, множитель и отдельный слот ответа.
fn extract_units(
    keys: &[Key],
    text: &str,
    structural: bool,
    answer_slot: bool,
    fallback_label: &str,
) -> Extracted {
    let mut ss = text_spans(text);
    for span in &mut ss {
        if span.label.is_empty() {
            span.label = fallback_label.to_string();
        }
    }
    let mut scored: Vec<(usize, f64)> = Vec::new();
    let mut hit: HashSet<usize> = HashSet::new();
    for (i, span) in ss.iter().enumerate() {
        let m = matches(keys, &text[span.range.clone()]);
        hit.extend(m.iter().map(|(k, _)| *k));
        let inherited = if structural {
            matches(keys, &span.label)
        } else {
            Default::default()
        };
        hit.extend(inherited.iter().map(|(k, _)| *k));
        let inherited_weight: f64 = inherited.iter().map(|(k, _)| keys[*k].weight).sum();
        let mut s = sentence_score(keys, &m) + 0.5 * inherited_weight;
        if answer_slot && span.role == UnitRole::Answer {
            s *= 1.3;
        }
        if s > 0.0 {
            scored.push((i, s));
        }
    }
    let best = scored.iter().map(|(_, s)| *s).fold(0.0, f64::max);
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut pick: Vec<usize> = scored.iter().take(SENTENCES).map(|(i, _)| *i).collect();
    let first_answer = if answer_slot {
        match ss.iter().position(|s| s.role == UnitRole::Answer) {
            Some(i) if super::units::label_only(&text[ss[i].range.clone()], &ss[i].label) => ss
                .iter()
                .enumerate()
                .skip(i + 1)
                .find(|(_, s)| !super::units::label_only(&text[s.range.clone()], &s.label))
                .map(|(j, _)| j)
                .or(Some(i)),
            other => other,
        }
    } else {
        None
    };
    if let Some(answer) = first_answer
        && !pick.contains(&answer)
    {
        if pick.len() >= SENTENCES {
            pick[SENTENCES - 1] = answer;
        } else {
            pick.push(answer);
        }
    }
    if pick.is_empty() {
        pick = (0..ss.len().min(2)).collect();
    }
    let short: Vec<usize> = pick
        .iter()
        .copied()
        .filter(|i| words(&text[ss[*i].range.clone()]).len() < SHORT_WORDS && i + 1 < ss.len())
        .map(|i| i + 1)
        .collect();
    pick.extend(short);
    pick.sort_unstable();
    pick.dedup();
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut prev: Option<usize> = None;
    for i in pick {
        let r = ss[i].range.clone();
        match out.last_mut() {
            Some(last) if prev == Some(i.wrapping_sub(1)) => last.end = r.end,
            _ => out.push(r),
        }
        prev = Some(i);
    }
    Extracted {
        ranges: out,
        best,
        hit,
        answer: first_answer.map(|i| ss[i].range.clone()),
    }
}

#[cfg(test)]
fn extract(keys: &[Key], text: &str) -> (Vec<Range<usize>>, f64, HashSet<usize>) {
    let extracted = extract_units(keys, text, false, false, "");
    (extracted.ranges, extracted.best, extracted.hit)
}

/// 3-шинглы слов текста.
fn shingles(text: &str) -> HashSet<String> {
    let ws: Vec<String> = words(text).into_iter().map(|(w, _)| w).collect();
    if ws.len() < 3 {
        return ws.into_iter().collect();
    }
    ws.windows(3).map(|w| w.join(" ")).collect()
}

/// Jaccard множеств шинглов.
pub fn jaccard(a: &str, b: &str) -> f64 {
    let (x, y) = (shingles(a), shingles(b));
    if x.is_empty() && y.is_empty() {
        return 1.0;
    }
    let inter = x.intersection(&y).count() as f64;
    inter / ((x.len() + y.len()) as f64 - inter)
}

/// Прежний профиль M8.4 — отдельная обёртка для старых вызовов и контрольных замеров.
pub fn rank(cands: &[Evidence], rrf: &[(usize, f64)], keys: &[Key]) -> Vec<Ranked> {
    rank_with_profile(cands, rrf, keys, Profile::M84.params(), &[])
}

/// Отбор профиля: `hybrid` — номера кандидатов списка «промпт» по рангу.
pub fn rank_with_profile(
    cands: &[Evidence],
    rrf: &[(usize, f64)],
    keys: &[Key],
    profile: ProfileParams,
    hybrid: &[usize],
) -> Vec<Ranked> {
    let cover_total: f64 = keys.iter().map(|k| k.weight).sum();
    let mut per_note: Vec<(String, usize)> = Vec::new();
    let mut out: Vec<Ranked> = Vec::new();
    for (c, score) in rrf {
        if out.len() >= profile.extract_top {
            break;
        }
        let e = &cands[*c];
        let Some(text) = e.text.as_deref() else {
            continue;
        };
        if e.is_memory() {
            match per_note.iter_mut().find(|(id, _)| *id == e.id) {
                Some((_, n)) if *n >= PER_NOTE => continue,
                Some((_, n)) => *n += 1,
                None => per_note.push((e.id.clone(), 1)),
            }
        }
        let answer_slot = e.kind.starts_with("insight/")
            && ["gotcha", "failure", "decision"]
                .iter()
                .any(|kind| e.kind.ends_with(kind));
        let fallback_label = if profile.structural && e.kind == "note" {
            e.title.rsplit(" › ").next().unwrap_or_default()
        } else {
            ""
        };
        let extracted = extract_units(
            keys,
            text,
            profile.structural,
            profile.structural && answer_slot,
            fallback_label,
        );
        let covered: f64 = extracted.hit.iter().map(|k| keys[*k].weight).sum();
        let musts: Vec<usize> = extracted
            .hit
            .iter()
            .copied()
            .filter(|k| keys[*k].must)
            .collect();
        out.push(Ranked {
            cand: *c,
            rrf: *score,
            excerpt: extracted.ranges,
            best: extracted.best,
            coverage: if cover_total > 0.0 {
                covered / cover_total
            } else {
                0.0
            },
            musts,
            score: 0.0,
            answer: extracted.answer,
        });
    }
    let rrf1 = out.iter().map(|r| r.rrf).fold(0.0, f64::max);
    let best1 = out.iter().map(|r| r.best).fold(0.0, f64::max);
    let (a, b, c, d) = profile.score_weights;
    for r in &mut out {
        let rrf_part = if rrf1 > 0.0 { r.rrf / rrf1 } else { 0.0 };
        let best_part = if best1 > 0.0 { r.best / best1 } else { 0.0 };
        let hybrid_part = hybrid
            .iter()
            .position(|candidate| *candidate == r.cand)
            .map_or(0.0, |place| {
                1.0 - place as f64 / profile.seed_top_k.max(1) as f64
            });
        r.score = a * rrf_part + b * best_part + c * r.coverage + d * hybrid_part;
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.cand.cmp(&b.cand)));
    if profile.whole_max > 0
        && let Some(first) = out.first_mut()
    {
        let evidence = &cands[first.cand];
        if evidence.tokens <= profile.whole_max
            && let Some(text) = evidence.text.as_deref()
        {
            first.excerpt.clear();
            first.excerpt.push(0..text.len());
        }
    }
    let mut kept: Vec<Ranked> = Vec::new();
    for r in out {
        let evidence = &cands[r.cand];
        let full = evidence.text.as_deref().unwrap_or_default();
        let record_dup = profile.structural
            && kept.iter().any(|k| {
                let other = &cands[k.cand];
                evidence.id != other.id
                    && jaccard(full, other.text.as_deref().unwrap_or_default()) > RECORD_JACCARD_MAX
            });
        if record_dup {
            continue;
        }
        let excerpt = r.text(full);
        let excerpt_dup = kept.iter().any(|k| {
            let other = &cands[k.cand];
            if profile.structural && evidence.id == other.id {
                false
            } else {
                jaccard(&excerpt, &k.text(other.text.as_deref().unwrap_or_default())) > JACCARD_MAX
            }
        });
        if !excerpt_dup {
            kept.push(r);
        }
    }
    kept
}

/// Сумма весов уникальных ключей, найденных в тексте (для выбора весомых фраз круга).
pub fn text_weight(keys: &[Key], text: &str) -> f64 {
    matches(keys, text)
        .iter()
        .map(|(k, _)| keys[*k].weight)
        .sum()
}

/// Покрытие ключей `keys` текстом `text`: доля их веса, совпавшая где-либо в тексте (как
/// покрытие фрагмента в [`rank`]; нет ключей — `0`), число совпавших ключей и номера совпавших
/// ключей MUST.
pub fn coverage(keys: &[Key], text: &str) -> (f64, usize, Vec<usize>) {
    let total: f64 = keys.iter().map(|k| k.weight).sum();
    let m = matches(keys, text);
    let covered: f64 = m.iter().map(|(k, _)| keys[*k].weight).sum();
    let musts = m
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| keys[*k].must)
        .collect();
    let share = if total > 0.0 { covered / total } else { 0.0 };
    (share, m.len(), musts)
}

/// Порог выдачи (см. модуль): покрытие первого не меньше [`TAU`].
pub fn passes(ranked: &[Ranked]) -> bool {
    ranked.first().is_some_and(|r| r.coverage >= TAU)
}

/// Сильные выдержки (номера, с 0): первая и те, чей счёт не меньше [`STRONG_SHARE`] счёта
/// первой, — до [`STRONG_MAX`] (см. модуль).
pub fn strong(ranked: &[Ranked]) -> Vec<usize> {
    strong_with_max(ranked, STRONG_MAX)
}

pub fn strong_with_max(ranked: &[Ranked], max: usize) -> Vec<usize> {
    let Some(top) = ranked.first().map(|r| r.score) else {
        return Vec::new();
    };
    ranked
        .iter()
        .enumerate()
        .filter(|(i, r)| *i == 0 || r.score >= STRONG_SHARE * top)
        .map(|(i, _)| i)
        .take(max)
        .collect()
}

/// Уверенный первый (см. модуль): покрыты все MUST запроса и отрыв от второго.
pub fn confident(ranked: &[Ranked], keys: &[Key]) -> bool {
    let Some(first) = ranked.first() else {
        return false;
    };
    let must_all = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| k.must)
        .all(|(i, _)| first.musts.contains(&i));
    let ahead = ranked
        .get(1)
        .is_none_or(|second| first.score >= MARGIN * second.score);
    must_all && ahead && first.best > 0.0
}

/// Превью выдержки для модели: совпавшие ключи — «**слово**».
pub fn highlight(keys: &[Key], text: &str) -> String {
    let hit: HashSet<usize> = matches(keys, text)
        .into_iter()
        .flat_map(|(_, p)| p)
        .collect();
    let ws = words(text);
    let mut out = String::with_capacity(text.len() + 16);
    let mut at = 0;
    for (i, (_, r)) in ws.iter().enumerate() {
        if hit.contains(&i) {
            out.push_str(&text[at..r.start]);
            out.push_str("**");
            out.push_str(&text[r.clone()]);
            out.push_str("**");
            at = r.end;
        }
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preprocess::keys::KeyKind;

    fn key(text: &str, kind: KeyKind, weight: f64, must: bool) -> Key {
        let stems = match kind {
            KeyKind::Pair => text.split(' ').map(str::to_string).collect(),
            _ => vec![norm_word(text)],
        };
        Key {
            text: text.into(),
            stems,
            kind,
            weight,
            must,
        }
    }

    fn cand(id: &str, text: &str) -> Evidence {
        let mut e = Evidence::new(id, "note", id);
        e.text = Some(text.into());
        e
    }

    #[test]
    fn rrf_weights() {
        let r = weighted_rrf(&[(1.0, vec![0, 1, 2]), (1.5, vec![2])]);
        assert_eq!(r[0].0, 2, "{r:?}");
        assert_eq!(r.len(), 3);
    }

    /// Повтор ключа не добавляет; MUST — вдвое; близкие ключи — бонус.
    #[test]
    fn sentence_scores() {
        let keys = vec![
            key("сбор", KeyKind::Word, 1.0, false),
            key("кэш", KeyKind::Word, 1.0, false),
            key("Foo::bar", KeyKind::Ident, 2.0, true),
        ];
        let s = |t: &str| sentence_score(&keys, &matches(&keys, t));
        assert!((s("сборка сборка сборка") - 1.0).abs() < 1e-9);
        assert!(s("сборка и кэш") > s("сборка раз два три четыре пять шесть семь восемь кэш"));
        assert!((s("вызов foo::bar здесь") - 4.0).abs() < 1e-9);
        assert_eq!(s("ничего"), 0.0);
    }

    /// Выдержка: лучшие предложения дословно; короткое — с соседним; код — построчно.
    #[test]
    fn extract_verbatim() {
        let keys = vec![
            key("порт", KeyKind::Word, 2.0, false),
            key("сервер", KeyKind::Word, 1.0, false),
        ];
        let text = "Вводная часть без ключей и довольно длинная. Порт сервера — 7700. Дальше идёт \
                    продолжение мысли о настройке. Прочее не по теме совсем здесь.\n\n```sh\n\
                    zam serve --port 7700\n```";
        let (ex, best, hit) = extract(&keys, text);
        assert!(best > 0.0 && hit.len() == 2);
        let pieces: Vec<&str> = ex.iter().map(|r| &text[r.clone()]).collect();
        assert!(pieces.iter().all(|p| text.contains(p)));
        assert!(pieces[0].starts_with("Порт сервера — 7700."), "{pieces:?}");
        // короткое предложение — с соседним следующим
        assert!(pieces[0].contains("Дальше идёт"), "{pieces:?}");
        let sp: Vec<&str> = spans(text).iter().map(|r| &text[r.clone()]).collect();
        assert!(sp.contains(&"zam serve --port 7700"), "{sp:?}");
    }

    /// Квота листов на заметку, счёт, порог, уверенный первый, дедуп.
    #[test]
    fn rank_rules() {
        let keys = vec![
            key("порт", KeyKind::Word, 2.0, false),
            key("сервер", KeyKind::Word, 1.0, false),
        ];
        let cands = vec![
            cand("n:A", "Порт сервера — 7700, его не менять без перезапуска."),
            cand("n:A", "Порт сервера в другом листе, тоже про порт сервера."),
            cand("n:A", "Третий лист той же заметки про порт."),
            cand("n:B", "Порт сервера — 7700, его не менять без перезапуска."),
            cand("n:C", "Совсем другое."),
        ];
        let rrf = weighted_rrf(&[(1.0, vec![0, 1, 2, 3, 4])]);
        let r = rank(&cands, &rrf, &keys);
        let ids: Vec<usize> = r.iter().map(|x| x.cand).collect();
        assert!(!ids.contains(&2), "квота: {ids:?}");
        assert!(!ids.contains(&3), "дубль выдержки: {ids:?}");
        assert_eq!(ids[0], 0, "{r:#?}");
        assert!(passes(&r));
        assert!(!confident(&r, &keys) || r.len() == 1 || r[0].score >= MARGIN * r[1].score);
        assert_eq!(strong(&r)[0], 0);
        assert_eq!(
            strong_with_max(&r, 2),
            strong(&r).into_iter().take(2).collect::<Vec<_>>()
        );
        let none = vec![cand("n:C", "Совсем другое.")];
        let r = rank(&none, &weighted_rrf(&[(1.0, vec![0])]), &keys);
        assert!(!passes(&r));
        assert!(jaccard("а б в г д", "а б в г д") > 0.99);
        assert!(jaccard("а б в г д", "е ж з и к") < 0.01);
    }

    #[test]
    fn v2_roles_hybrid_and_forty_candidates() {
        let keys = vec![key("заголовок", KeyKind::Word, 2.0, false)];
        let answer = "Симптом\n\nСовсем посторонние слова без совпадений.\n\n**Решение.** Выполни короткую команду.";
        let mut evidence = cand("i:A", answer);
        evidence.kind = "insight/gotcha".into();
        let ranked = rank_with_profile(&[evidence], &[(0, 1.0)], &keys, Profile::V2.params(), &[0]);
        assert!(ranked[0].text(answer).contains("Выполни короткую команду"));
        assert!(ranked[0].answer.is_some());
        let standalone_text = "**Что делать:**\n\n- откат — `git checkout -- <файл>`;";
        let mut standalone = cand("i:B", standalone_text);
        standalone.kind = "insight/gotcha".into();
        let ranked = rank_with_profile(
            &[standalone],
            &[(0, 1.0)],
            &keys,
            Profile::V2.params(),
            &[0],
        );
        let answer_range = ranked[0].answer.clone().unwrap();
        assert!(standalone_text[answer_range].contains("git checkout"));

        let mut inherited = cand("n:A", "Строка без общих слов.");
        inherited.title = "a.md › Заголовок".into();
        let ranked =
            rank_with_profile(&[inherited], &[(0, 1.0)], &keys, Profile::V2.params(), &[0]);
        assert!(ranked[0].best >= 1.0, "{ranked:#?}");

        let cands: Vec<Evidence> = (0..45)
            .map(|i| {
                let unique = char::from_u32(0x400 + i).unwrap();
                cand(
                    &format!("n:{i}"),
                    &format!("{unique}token {unique}marker {unique}payload {unique}value"),
                )
            })
            .collect();
        let rrf = weighted_rrf(&[(1.0, (0..45).collect())]);
        let ranked = rank_with_profile(&cands, &rrf, &keys, Profile::V2.params(), &[]);
        assert!(ranked.len() >= 39, "{}", ranked.len());
        assert!(ranked.iter().any(|r| r.cand == 34));

        // Последний из 40 допущенных к выдержкам: вклад гибридного места не обрезается.
        let last = ranked.last().unwrap().cand;
        let hybrid = rank_with_profile(&cands, &rrf, &keys, Profile::V2.params(), &[last]);
        assert!(hybrid.iter().find(|r| r.cand == last).unwrap().score > 0.14);
    }

    #[test]
    fn v2_deduplicates_records_not_two_leaves() {
        let keys = vec![key("порт", KeyKind::Word, 1.0, false)];
        let text = "Порт сервера — 7700. Его не менять без перезапуска.";
        let cands = vec![cand("n:A", text), cand("n:A", text), cand("n:B", text)];
        let rrf = weighted_rrf(&[(1.0, vec![0, 1, 2])]);
        let ranked = rank_with_profile(&cands, &rrf, &keys, Profile::V2.params(), &[0, 1, 2]);
        assert_eq!(ranked.len(), 2, "{ranked:#?}");
        assert!(ranked.iter().all(|r| cands[r.cand].id == "n:A"));
    }

    #[test]
    fn highlight_keys() {
        let keys = vec![key("порт", KeyKind::Word, 1.0, false)];
        assert_eq!(
            highlight(&keys, "Порт сервера, порты."),
            "**Порт** сервера, **порты**."
        );
    }
}
