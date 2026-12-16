//! Strict, single-key tables. Every other line, including exceptions, stays verbatim.
use super::{binding, identifier_family, keys, row_shape};
use std::collections::BTreeSet;

pub(super) fn ids(s: &str) -> BTreeSet<String> {
    keys(s)
        .into_iter()
        .filter(|s| s.contains(['-', '_']) && identifier_family(s).is_some() && !s.contains('.'))
        .collect()
}

pub(super) fn receipt_body(lower: &str) -> Option<&str> {
    if lower.contains(['?', '\n', '"', '\'', '`']) {
        return None;
    }
    let (body, receipt) = lower.trim_end_matches('.').rsplit_once('.')?;
    let receipt = receipt.trim().trim_end_matches(", без инструментов");
    let token = receipt
        .strip_prefix("ответь ровно ")
        .or_else(|| receipt.strip_prefix("reply exactly "))?;
    if !matches!(
        token,
        "ok" | "saved" | "received" | "ack" | "принято" | "готово"
    ) {
        return None;
    }
    let body = body
        .trim_end_matches(" no tools")
        .trim_end_matches(" без инструментов");
    Some(body.trim_end_matches('.'))
}

// One unique explicit key and one validated measurement per row.
pub(super) fn excerpt(
    prompt: &str,
    id: &str,
    valid: impl Fn(&str, &str) -> bool,
) -> Option<String> {
    let mut lines = prompt.lines();
    let header = lines.next()?;
    let first = lines.clone().next()?;
    let shape = row_shape(first)?;
    if binding(first) || header.trim().is_empty() || row_shape(header).as_ref() == Some(&shape) {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut matched = None;
    let mut footer = Vec::new();
    for line in lines {
        if row_shape(line).as_ref() != Some(&shape) {
            footer.push(line);
            continue;
        }
        if !footer.is_empty() || binding(line) {
            return None;
        }
        let mut words = line
            .split_whitespace()
            .map(|w| w.trim_matches(['.', ',', ';']))
            .filter(|w| w.bytes().any(|b| b.is_ascii_digit()));
        let key = words.next()?.to_lowercase();
        if identifier_family(&key)? != identifier_family(id)?
            || !valid(line, words.next()?)
            || words.next().is_some()
        {
            return None;
        }
        if key == id {
            matched = Some(line);
        }
        if !seen.insert(key) {
            return None;
        }
    }
    if seen.len() < 8 {
        return None;
    }
    let mut out = vec![header, matched?];
    out.extend(footer);
    Some(out.join("\n"))
}
