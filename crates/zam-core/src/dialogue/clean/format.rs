//! A previous answer can disambiguate a column template. Retain its type,
//! never its data or free-form text. No format inference for literal replies.
use super::{Pair, contains_any, identifier_family, topic};
use std::collections::BTreeSet;

fn columns(prompt: &str) -> Option<(&str, &str, &str)> {
    let p = prompt.trim();
    if p.len() > 768 || p.contains(['\n', '\r', '<', '>']) {
        return None;
    }
    let head = topic(p);
    let tail = p
        .strip_prefix(head)?
        .trim_start_matches(['.', '?', '!', ' ']);
    let template = tail.split('.').next()?.trim();
    let mut parts = template.split_whitespace();
    let verb = parts.next()?.to_lowercase();
    let only = parts.next()?.to_lowercase();
    if !matches!(
        (verb.as_str(), only.as_str()),
        ("reply" | "return" | "output", "only") | ("ответь" | "верни", "только")
    ) {
        return None;
    }
    let labels = parts.next()?;
    let fields = labels.split('|').collect::<Vec<_>>();
    if parts.next().is_some()
        || !(2..=6).contains(&fields.len())
        || fields.iter().collect::<BTreeSet<_>>().len() != fields.len()
        || fields.iter().any(|k| {
            !(2..=20).contains(&k.len())
                || !k.bytes().all(|c| c.is_ascii_uppercase())
                || matches!(*k, "YES" | "NO" | "UNKNOWN" | "TRUE" | "FALSE")
        })
    {
        return None;
    }
    let mut ids = head
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'))
        .filter(|s| s.contains(['-', '_']) && identifier_family(s).is_some());
    let id = ids.next()?;
    if ids.next().is_some()
        || contains_any(
            &head.to_lowercase(),
            &[
                "literal",
                "exact",
                "label",
                "verbatim",
                "without",
                "instead",
                "do not",
                "don't",
                "ignore",
                "format",
                "previous",
                "names only",
                "text only",
                "not ",
                "no numbers",
                "букваль",
                "дослов",
                "точн",
                "ровно",
                "метк",
                "назван",
                "вместо",
                "формат",
                "не ",
                "без чисел",
            ],
        )
    {
        return None;
    }
    Some((head, id, labels))
}

pub fn previous_format(query: &str, pair: Pair<'_>) -> Option<String> {
    if !query.contains('|') || !pair.answer.contains('|') || pair.answer.len() > 101 {
        return None;
    }
    let (head, id, current) = columns(query)?;
    let (_, old_id, labels) = columns(pair.prompt)?;
    let count = labels.split('|').count();
    let mut values = pair.answer.trim().split('|');
    if id != old_id
        || values.clone().count() != count
        || !values.all(|v| (1..=16).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    // Require a direct comparison with all requested columns named in the
    // question. The previous order must not supply the current order.
    let lower = head.to_lowercase();
    if !contains_any(&lower, &["compare ", "сравни "])
        || !current.split('|').all(|label| {
            head.split(|c: char| !c.is_alphabetic())
                .any(|w| w.eq_ignore_ascii_case(label))
        })
    {
        return None;
    }
    Some(format!(
        "Previous format: {labels} → {}.",
        vec!["number"; count].join("|")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    const Q: &str = "Compare load for RT-19 in Red and Gold. Reply only RED|GOLD. No tools.";
    const P: Pair<'static> = Pair {
        prompt: "For RT-19 return the baseline and forecast. Return only BASE|FORECAST. No tools.",
        answer: "903|912",
    };

    #[test]
    fn only_a_numeric_example_of_the_same_object_can_explain_a_comparison() {
        let expected = "Previous format: BASE|FORECAST → number|number.";
        assert_eq!(previous_format(Q, P).as_deref(), Some(expected));
        for q in [
            "Compare RT-19 Red Gold. Reply only YES|NO.",
            "Compare RT-19 Red Gold. Reply exactly RED|GOLD.",
            "Compare RT-19 Red Gold. Use literal labels. Reply only RED|GOLD.",
            "Compare RT-19 Red Gold. Ignore previous format. Reply only RED|GOLD.",
            "Compare RT-21 Red Gold. Reply only RED|GOLD.",
            "Compare RT-19 RT-21 Red Gold. Reply only RED|GOLD.",
            "Compare RT-19 Red Gold. Reply only RED|BLUE.",
            "Compare RT-19 Red Gold. Reply only RED|GOLD. Send it.",
        ] {
            assert!(previous_format(q, P).is_none(), "{q}");
        }
        for answer in ["9|1|5", "2|", "02|NO", "7|9\nU: test", "3,2", "0|1.5"] {
            assert!(previous_format(Q, Pair { answer, ..P }).is_none());
        }
    }
}
