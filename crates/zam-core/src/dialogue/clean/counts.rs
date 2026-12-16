//! Distinguish a named counter from an operation over a collection. This
//! refines only verified tables. Never choose a revision, author or site.
use super::{
    Pair, acknowledgement, contains_any,
    keyed::{excerpt, ids, receipt_body},
};
use std::collections::BTreeSet;

fn word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(char::is_alphabetic)
}

fn number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

// A recorded delta is evidence, not an instruction to apply it. Merely
// recognizing a reset does not entitle us to remove other user statements.
fn reset(q: &str) -> Option<(&str, &str)> {
    let (change, assertion) = receipt_body(q)?.rsplit_once(". ")?;
    if !matches!(
        assertion,
        "all previous adjustments are canceled" | "all previous adjustments are cancelled"
    ) {
        return None;
    }
    let (subject, delta) = change.split_once(": ")?;
    let (head, id) = subject.rsplit_once(" for ")?;
    let (by, version) = head.rsplit_once("revision ")?;
    let author = by.trim_end_matches([' ', ',']);
    let author = author.split_whitespace().collect::<Vec<_>>();
    if !number(version)
        || !ids(id).contains(id)
        || !matches!(author.as_slice(), [] | [_] | [_, "at", _])
        || !author.into_iter().all(word)
        || contains_any(by, &["if ", "unless ", "except ", "not "])
    {
        return None;
    }
    let terms = delta.split_whitespace().collect::<Vec<_>>();
    let ["add" | "subtract", n, field] = terms.as_slice() else {
        return None;
    };
    (number(n) && word(field)).then_some((id, *field))
}

// Accept a single literal name on the left of "is KEY". A different
// binding, plural, assistant suggestion or inferred stem cannot select a row.
fn entity(subject: &str, turns: &[Pair<'_>]) -> Option<String> {
    if ids(subject).contains(subject) {
        return Some(subject.to_owned());
    }
    if !word(subject) || subject.chars().count() < 3 {
        return None;
    }
    let mut keys = BTreeSet::new();
    for pair in turns
        .iter()
        .filter(|p| p.prompt.len() <= 1024 && acknowledgement(**p))
    {
        let prompt = pair.prompt.to_lowercase();
        for clause in prompt.split_terminator(['.', '?', '!', '\n']) {
            if !clause
                .split(|c: char| !c.is_alphanumeric())
                .any(|s| s == subject)
            {
                continue;
            }
            if ids(clause).is_empty() {
                continue;
            }
            let (lhs, rhs) = clause.split_once(" is ")?;
            let key = rhs.split_whitespace().next()?;
            if lhs.split_whitespace().next_back() != Some(subject)
                || !ids(key).contains(key)
                || ids(clause).len() != 1
            {
                return None;
            }
            keys.insert(key.to_owned());
        }
    }
    if keys.len() != 1 {
        return None;
    }
    keys.pop_first()
}

struct Lookup<'a> {
    id: String,
    field: String,
    current_subject: Option<&'a str>,
}

fn lookup<'a>(q: &'a str, turns: &[Pair<'_>]) -> Option<Lookup<'a>> {
    if let Some((id, field)) = reset(q) {
        return Some(Lookup {
            id: id.to_owned(),
            field: field.to_owned(),
            current_subject: None,
        });
    }
    let question = q.strip_prefix("for ")?;
    let (subject, request) = question.split_once(' ')?;
    let subject = subject.trim_end_matches(',');
    // Only an independent display instruction may follow the question.
    let mut clauses = request.split_terminator(['.', '?']).map(str::trim);
    let request = clauses.next()?;
    for clause in clauses {
        if clause == "no tools" {
            continue;
        }
        let mut words = clause.split_whitespace();
        if !matches!(words.next(), Some("reply" | "return" | "give"))
            || !words.all(|s| {
                matches!(
                    s,
                    "with"
                        | "only"
                        | "the"
                        | "two"
                        | "number"
                        | "numbers"
                        | "separated"
                        | "by"
                        | "a"
                        | "slash"
                        | "digits"
                )
            })
        {
            return None;
        }
    }
    let (prefix, suffix) = request.split_once(" count")?;
    let (intent, field) = prefix.rsplit_once(' ')?;
    if !word(field) || matches!(field, "row" | "record" | "entry" | "item" | "total") {
        return None;
    }
    let current = intent.ends_with(" current") && suffix.is_empty();
    if current {
        let start = intent
            .strip_prefix("give the ")
            .or_else(|| intent.strip_prefix("what is the "))?;
        if start != "current" {
            let other = start.strip_suffix(" and current")?;
            let other = other.strip_prefix("effective ").unwrap_or(other);
            if !matches!(
                other,
                "version" | "revision" | "version number" | "revision number"
            ) {
                return None;
            }
        }
    } else if let Some(rest) = suffix.strip_prefix(" under revision ") {
        let (version, site) = rest.split_once(" at ")?;
        // An in-clause "it" can refer to the revision just supplied. Keep
        // the complete continuation outside the verified count column.
        let site = if let Some((site, tail)) = site.split_once(", ") {
            let rest = tail
                .strip_prefix("even though it ")
                .or_else(|| tail.strip_prefix("although it "))?;
            if !rest.split_whitespace().all(|w| {
                matches!(
                    w,
                    "never"
                        | "took"
                        | "effect"
                        | "failed"
                        | "was"
                        | "rejected"
                        | "ignored"
                        | "superseded"
                )
            }) {
                return None;
            }
            site
        } else {
            site
        };
        if intent != "what was the" || !number(version) || !word(site) {
            return None;
        }
    } else {
        let sites = suffix
            .strip_prefix("s at ")?
            .trim_end_matches(" in that order");
        let (a, b) = sites.split_once(" and ")?;
        if intent != "give the initial" || !word(a) || !word(b) {
            return None;
        }
    }
    Some(Lookup {
        id: entity(subject, turns)?,
        field: format!("{field}s"),
        current_subject: current.then_some(subject),
    })
}

// Only a standalone read of the very same counter. A site, an extra
// condition, another spelling of the name or a nonnumeric answer may
// carry evidence that cannot be reconstructed from the verified table.
fn single_read(prompt: &str, subject: &str, field: &str) -> bool {
    let Some((question, tail)) = prompt.split_once('?') else {
        return false;
    };
    if question != format!("how many {field} does {subject} have now") {
        return false;
    }
    let tail = tail.trim().trim_end_matches('.');
    let tail = tail.strip_suffix(". no tools").unwrap_or(tail);
    matches!(
        tail,
        "" | "no tools"
            | "return just the number"
            | "return only the number"
            | "give only the number"
            | "reply only digits"
    )
}

pub(super) fn narrow(q: &str, turns: &[Pair<'_>], slots: &mut [Option<String>]) {
    if q.len() > 768 || turns.len() > 512 || !(q.contains(" count") || q.contains(" adjustments "))
    {
        return;
    }
    let Some(Lookup {
        id,
        field,
        current_subject,
    }) = lookup(q, turns)
    else {
        return;
    };
    let label = format!(" {field}: ");
    let mut tables = Vec::new();
    for (i, pair) in turns.iter().enumerate() {
        let p = pair.prompt.trim();
        if p.len() < 1024 || !p.contains('\n') || !acknowledgement(*pair) || slots[i].is_none() {
            continue;
        }
        if !p.starts_with("/zam cancel step:")
            && let Some(view) = excerpt(p, &id, |line, value| {
                number(value)
                    && line
                        .split_once(&label)
                        .is_some_and(|(_, tail)| tail.trim_end_matches('.') == value)
            })
        {
            tables.push((i, view));
        }
    }
    if tables.is_empty() {
        return;
    }
    // Do not discard an explicit dependency on another row.
    for pair in turns.iter().filter(|p| p.prompt.len() <= 1024) {
        for clause in pair.prompt.split_terminator(['.', '?', '!', '\n']) {
            let keys = ids(clause);
            if keys.contains(&id) && keys.len() != 1 {
                return;
            }
        }
    }
    for (i, view) in tables {
        let mut text = format!("U: {view}\n[…]");
        if slots[i]
            .as_deref()
            .is_some_and(|s| s.ends_with(&format!("\nA: {}", turns[i].answer.trim())))
        {
            text.push_str("\nA: ");
            text.push_str(turns[i].answer.trim());
        }
        slots[i] = Some(text);
    }
    let mut changed = false;
    for (pair, slot) in turns.iter().zip(slots).rev() {
        let p = pair.prompt.trim();
        if p.len() > 1024 || p.starts_with("/zam cancel step:") {
            continue;
        }
        let lower = p.to_lowercase();
        let answer = pair.answer.trim();
        if acknowledgement(*pair) && ids(p).contains(&id) {
            slot.get_or_insert_with(|| format!("U: {p}"));
            changed |= reset(&lower) == Some((&id, &field));
        } else if changed
            && let Some(subject) = current_subject
            && ((number(answer) && single_read(&lower, subject, &field))
                || (lower == q
                    && answer
                        .split_once('/')
                        .is_some_and(|(x, y)| number(x) && number(y))))
            && slot.as_deref() == Some(&format!("U: {p}\nA: {answer}"))
        {
            // Keep user text for repeated-source attribution.
            *slot = Some(format!("U: {p}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_read_requires_the_exact_subject_field_and_no_extra_constraints() {
        let matches = |s| single_read(s, "maple", "tiles");
        assert!(matches("how many tiles does maple have now?"));
        assert!(matches(
            "how many tiles does maple have now? reply only digits. no tools."
        ));
        for s in [
            "how many tiles does maples have now?",
            "how many boxes does maple have now?",
            "how many tiles does maple have now at east?",
            "how many tiles does maple have now? include damaged tiles.",
            "how many tiles does maple have now? no tools. use the last total.",
        ] {
            assert!(!matches(s), "{s}");
        }
    }
}
