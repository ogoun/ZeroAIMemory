//! Resolve collisions of the same row ID in different named tables.
//! A match requires the user's own explicit binding and both source rows.
use super::{Pair, acknowledgement, field, identifier_family, keys};
use std::collections::BTreeSet;

pub(super) fn quoted(s: &str) -> Option<&str> {
    let (left, rest) = s.split_once('«')?;
    let (name, right) = rest.split_once('»')?;
    (!left.contains('»')
        && !right.contains(['«', '»'])
        && !name.is_empty()
        && name.chars().all(char::is_alphanumeric))
    .then_some(name)
}

fn site(clause: &str) -> Option<&str> {
    [
        " в кластере ",
        " на площадке ",
        " в регионе ",
        " in cluster ",
        " at site ",
        " in region ",
    ]
    .into_iter()
    .find_map(|s| clause.split_once(s).map(|(_, tail)| tail.trim()))
    .filter(|s| !s.is_empty() && s.chars().all(char::is_alphabetic))
}

// Only an acknowledged, uniform, single-column table with a literal receipt.
// Preserve any prose, additional fact, duplicate key, rule or incomplete view.
pub(super) fn table<'a>(
    p: Pair<'a>,
    view: Option<&str>,
    id: &str,
) -> Option<(&'a str, &'a str, &'a str, &'a str)> {
    if !acknowledgement(p) || view.is_some_and(|text| !text.ends_with("\n[…]")) {
        return None;
    }
    let mut lines = p.prompt.lines();
    let heading = lines.next()?;
    let head = heading.trim_end_matches('.');
    let (kind, place) = head
        .split_once(" for ")
        .or_else(|| head.split_once(" at "))?;
    if ![kind, place]
        .iter()
        .all(|s| !s.is_empty() && s.chars().all(char::is_alphabetic))
        || super::super::binding(heading)
    {
        return None;
    }
    let footer = lines
        .next_back()?
        .trim_end_matches('.')
        .strip_suffix(p.answer.trim())?;
    if !matches!(
        footer,
        "No tools. Reply exactly " | "Reply exactly " | "No tools. Reply with exactly "
    ) {
        return None;
    }
    let mut label = None;
    let mut seen = None;
    let mut rows = 0;
    for line in lines {
        let (key, name, value) = field(line)?;
        if identifier_family(key) != identifier_family(id)
            || !value.bytes().all(|c| c.is_ascii_digit())
            || label.is_some_and(|earlier| earlier != name)
            || super::super::binding(line)
        {
            return None;
        }
        label = Some(name);
        rows += 1;
        if key == id {
            if seen.is_some() || view.is_some_and(|text| !text.lines().any(|s| s == line)) {
                return None;
            }
            seen = Some(value);
        }
    }
    (rows >= 8).then_some((kind, place, label?, seen?))
}

pub(in super::super) fn narrow(
    query: &str,
    turns: &[Pair<'_>],
    wanted: &BTreeSet<String>,
    slots: &mut [Option<String>],
) {
    let Some(subject) = quoted(query) else { return };
    let q = query.to_lowercase();
    if q.matches('?').count() != 1
        || !super::contains_any(&q, &["current ", "latest ", "актуальн", "текущ"])
        || super::contains_any(
            &q,
            &[
                "сравн",
                "всех",
                "обоих",
                "разн",
                "кажд",
                "друг",
                "раньше",
                "previous",
                "before",
                "other",
                "both",
                "each",
                "all ",
                "across",
                "истори",
                "прошл",
            ],
        )
        || query.contains([';', '\n'])
    {
        return;
    }
    let mut ids = wanted.iter().filter(|s| identifier_family(s).is_some());
    let Some(key) = ids.next() else { return };
    if ids.next().is_some() {
        return;
    }
    let Some((id, site)) = resolve(subject, key, turns, slots) else {
        return;
    };
    let tables: Vec<_> = turns
        .iter()
        .zip(slots.iter())
        .enumerate()
        .filter_map(|(i, (&p, s))| table(p, Some(s.as_deref()?), id).map(|t| (i, t)))
        .collect();
    let mut matched = tables.iter().filter(|(_, (_, place, _, _))| *place == site);
    let Some(&(_, (kind, _, label, _))) = matched.next() else {
        return;
    };
    if matched.next().is_some() {
        return;
    }
    for (i, (other, place, name, _)) in tables {
        if other == kind && name == label && place != site && !q.contains(&place.to_lowercase()) {
            slots[i] = None;
        }
    }
}

pub(super) fn resolve<'a>(
    subject: &str,
    key: &str,
    turns: &[Pair<'a>],
    slots: &[Option<String>],
) -> Option<(&'a str, &'a str)> {
    let mut binding = None;
    for (i, p) in turns.iter().enumerate() {
        if p.prompt.len() > 768 || !p.prompt.contains(subject) {
            continue;
        }
        for clause in p.prompt.split(['.', '?', '!', '\n']) {
            if !clause.contains(subject) {
                continue;
            }
            let Some(place) = site(clause) else {
                if keys(clause).contains(key) {
                    return None;
                }
                continue;
            };
            let mut candidates = clause
                .split_whitespace()
                .filter(|w| w.to_lowercase() == *key);
            let id = candidates.next()?;
            if binding.is_some()
                || candidates.next().is_some()
                || quoted(clause) != Some(subject)
                || !acknowledgement(*p)
                || slots[i].is_none()
                || clause.contains([',', ';', ':'])
                || super::contains_any(
                    &clause.to_lowercase(),
                    &[" не ", " not ", " if ", "если ", " or ", " или "],
                )
            {
                return None;
            }
            binding = Some((id, place));
        }
    }
    binding
}
