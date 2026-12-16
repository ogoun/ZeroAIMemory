//! Verify a derived number against the user records *as of that turn*.
//! Only simple nonnegative integer differences on one record are supported.
//! The proof never creates text or transfers authority to an assistant reply.
use super::{
    Denial, Fields, Pair, acknowledgement, assignment, canonical, correction, fact,
    identifier_family, keys, numeric_prompt, numeric_question, topic,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq)]
enum Request<'a> {
    Difference(&'a str, &'a str),
    Shortage(&'a str, &'a str),
    History(&'a str),
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphabetic() || c == '_')
}

// Recognize the complete question. Extra conditions, references, units,
// a second subject or instructions make the result ineligible.
fn request<'a>(question: &'a str, id: &str) -> Option<Request<'a>> {
    let (subject, body) = question
        .strip_prefix("for ")
        .or_else(|| question.strip_prefix("для "))?
        .split_once(", ")?;
    if subject != id {
        return None;
    }
    if let Some(name) = body
        .strip_prefix("what was the original ")
        .and_then(|s| s.strip_suffix(" and what is it now"))
    {
        let name = name.strip_suffix(" amount").unwrap_or(name);
        return label(name).then_some(Request::History(name));
    }
    if let Some(rest) = body.strip_prefix("how many units short is ") {
        let (site, field) = rest.split_once(" of the ")?;
        let name = field
            .strip_prefix("current ")
            .unwrap_or(field)
            .strip_suffix(" amount")?;
        return (label(site) && label(name)).then_some(Request::Shortage(name, site));
    }
    let rest = body
        .strip_prefix("what is ")
        .or_else(|| body.strip_prefix("сколько будет "))?;
    let rest = rest.strip_prefix("current ").unwrap_or(rest);
    let (a, b) = rest
        .split_once(" minus ")
        .or_else(|| rest.split_once(" минус "))?;
    (label(a) && label(b) && a != b).then_some(Request::Difference(a, b))
}

#[derive(Clone, Copy)]
struct Source<'a> {
    index: usize,
    line: &'a str,
    number: u64,
}

impl Source<'_> {
    fn visible(&self, slots: &[Option<String>]) -> bool {
        slots[self.index]
            .as_deref()
            .and_then(|s| s.strip_prefix("U: "))
            .is_some_and(|s| s.lines().any(|line| line == self.line))
    }
}

fn integer(s: &str) -> Option<u64> {
    let number = s.parse::<u64>().ok()?;
    (number.to_string() == s).then_some(number)
}

#[derive(Default)]
struct Record<'a> {
    values: BTreeMap<String, Option<Source<'a>>>,
    sites: BTreeMap<String, Option<String>>,
}

impl<'a> Record<'a> {
    fn observe(&mut self, p: Pair<'a>, id: &str, index: usize) {
        let heading = p
            .prompt
            .lines()
            .next()
            .unwrap_or("")
            .trim_end_matches('.')
            .to_lowercase();
        let update = correction(fact(p.prompt));
        for line in p.prompt.lines() {
            if !line.to_lowercase().contains(id) {
                continue;
            }
            let (subject, field, value, replace) = if let Some(change) = update {
                change
            } else if let Some((subject, field, value)) = assignment(fact(line)) {
                (subject, field, value, false)
            } else {
                continue;
            };
            if subject.to_lowercase() != id {
                continue;
            }
            let field = field.to_lowercase();
            let source = integer(value)
                .filter(|_| acknowledgement(p) && (update.is_none() || replace))
                .map(|number| Source {
                    index,
                    line,
                    number,
                });
            if replace {
                self.values.insert(field, source);
            } else {
                if let Some((name, site)) = heading.split_once(" at ")
                    && name == field
                    && label(site)
                {
                    self.sites
                        .entry(site.to_owned())
                        .and_modify(|f| *f = None)
                        .or_insert(Some(field.clone()));
                }
                // A second record is not an implicit correction.
                self.values
                    .entry(field)
                    .and_modify(|f| *f = None)
                    .or_insert(source);
            }
        }
    }

    fn get(&self, field: &str) -> Option<Source<'a>> {
        self.values.get(field).copied().flatten()
    }

    fn site_field(&self, site: &str) -> Option<&str> {
        self.sites.get(site)?.as_deref()
    }

    fn operands(&self, req: &Request<'_>) -> Option<(&str, Source<'a>, Source<'a>)> {
        let (left, right) = match req {
            Request::Difference(a, b) => (*a, *b),
            Request::Shortage(a, site) => (*a, self.site_field(site)?),
            Request::History(_) => return None,
        };
        let (name, value) = self.values.get_key_value(left)?;
        (left != right).then_some((name, (*value)?, self.get(right)?))
    }
}

impl Fields {
    pub(in super::super) fn remove_derived(
        &self,
        query: &str,
        turns: &[Pair<'_>],
        wanted: &BTreeSet<String>,
        slots: &mut [Option<String>],
    ) {
        if self.requested.is_empty() {
            return;
        }
        let mut ids = wanted.iter().filter(|s| identifier_family(s).is_some());
        let Some(id) = ids.next() else { return };
        if ids.next().is_some() {
            return;
        }
        let query = numeric_prompt(query)
            .unwrap_or_else(|| topic(query))
            .to_lowercase();
        let Some(current) = request(&query, id) else {
            return;
        };
        let mut record = Record::default();
        let mut proven = Vec::new();
        for (i, &p) in turns.iter().enumerate() {
            if slots[i].is_some()
                && let Some(previous) = numeric_question(p)
            {
                let question = previous.to_lowercase();
                if let Some(req) = request(&question, id)
                    && let Some((field, a, b)) = record.operands(&req)
                    && (current == req || current == Request::History(field))
                {
                    if a.number
                        .checked_sub(b.number)
                        .is_some_and(|v| Some(v) == integer(p.answer))
                    {
                        proven.push((i, field.to_owned(), a, b));
                    } else {
                        // Do not hide the source of a discrepancy behind a newer
                        // correction. Recover only the actual supporting lines.
                        for src in [a, b] {
                            if !src.visible(slots) && turns[src.index].prompt == src.line {
                                slots[src.index] = Some(format!("U: {}", src.line));
                            }
                        }
                    }
                }
            }
            record.observe(p, id, i);
        }
        // The current operands must still be visible. A superseded operand
        // may be absent only with an explicit replacement in this view.
        for (i, field, a, b) in proven {
            let replaced = |source: Source<'_>, name: &str| {
                self.replacements.iter().any(|((subject, key), &at)| {
                    subject.to_lowercase() == *id
                        && key == name
                        && at > source.index
                        && slots[at].is_some()
                })
            };
            let complete = match current {
                Request::History(_) => {
                    a.visible(slots) && record.get(&field).is_some_and(|src| src.visible(slots))
                }
                _ => record.operands(&current).is_some_and(|(_, left, right)| {
                    let right_field = match current {
                        Request::Difference(_, name) => name,
                        Request::Shortage(_, site) => record.site_field(site).unwrap_or(""),
                        _ => return false,
                    };
                    left.visible(slots)
                        && right.visible(slots)
                        && (a.visible(slots) || replaced(a, &field))
                        && (b.visible(slots) || replaced(b, right_field))
                }),
            };
            if complete {
                slots[i] = None;
            }
        }
        if let Request::Shortage(_, site) = current
            && let Some(field) = record.site_field(site)
            && let Some(source) = record.get(field)
            && source.visible(slots)
        {
            remove_joint_lookup(turns, slots, id, site, field, source);
        }
    }
}

// A lookup of a quantity AND a prohibition can be redundant only when
// both parts and the named link can independently be traced to user data.
fn remove_joint_lookup(
    turns: &[Pair<'_>],
    slots: &mut [Option<String>],
    id: &str,
    site: &str,
    field: &str,
    source: Source<'_>,
) {
    for (i, p) in turns.iter().enumerate() {
        if i <= source.index || slots[i].is_none() || !p.answer.ends_with("|NO") {
            continue;
        }
        let Some((_, tail)) = p.prompt.split_once('«') else {
            continue;
        };
        let Some((subject, _)) = tail.split_once('»') else {
            continue;
        };
        if !label(subject)
            || !p.prompt.to_lowercase().contains(&format!(" на {site} "))
            || !keys(topic(p.prompt)).iter().any(|k| canonical(k) == field)
            || p.answer.strip_suffix("|NO").and_then(integer) != Some(source.number)
        {
            continue;
        }
        if let Some(denial) = Denial::for_subject("dispatch", subject, turns)
            && denial.repeated_answer(*p, i)
            && slots[denial.at].is_some()
            && keys(turns[denial.at].prompt).contains(id)
        {
            slots[i] = None;
        }
    }
}
