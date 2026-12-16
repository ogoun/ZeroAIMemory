//! Narrow an identifier lookup only when we have positive evidence for
//! the requested field. Free prose, restrictions and multi-field values
//! are never shortened by this pass.
use super::{Pair, acknowledgement, contains_any, identifier_family, keys, topic};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

mod derived;
pub(super) mod quantities;
pub(super) mod scope;

// A history of three named versions is a single-column request only when
// all three labels agree and have one unambiguous source column.
fn version_list<'a>(question: &str, observed: &'a BTreeSet<String>) -> Option<(&'a str, String)> {
    let text = topic(question).trim_end_matches(['.', '?']).to_lowercase();
    let (id, rest) = text
        .strip_prefix("for ")?
        .split_once(", list the original ")?;
    let (field, rest) = rest.split_once(", the intermediate ")?;
    let (middle, last) = rest.split_once(" and the current ")?;
    if identifier_family(id).is_none()
        || field.is_empty()
        || !field.bytes().all(|c| c.is_ascii_alphabetic())
        || middle != field
        || last.strip_suffix(" in order").unwrap_or(last) != field
    {
        return None;
    }
    static EN: LazyLock<rust_stemmers::Stemmer> =
        LazyLock::new(|| rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English));
    let stem = EN.stem(field);
    let mut names = observed.iter().filter(|s| EN.stem(s) == stem);
    let name = names.next()?;
    names.next().is_none().then_some((name, id.to_owned()))
}

// Only an explicit comparison of one field for two IDs, or for one ID
// across two named scopes. In the latter case keep the row in every scope.
pub(super) fn field_comparison(question: &str) -> bool {
    let question = question.trim_end_matches(['?', '.']);
    let lower = question.to_lowercase();
    let Some((field, subjects)) = lower
        .strip_prefix("compare ")
        .and_then(|s| s.split_once(" for "))
    else {
        return false;
    };
    if field.is_empty()
        || !field.chars().all(char::is_alphabetic)
        || matches!(field, "all" | "everything" | "entire" | "sums" | "totals")
    {
        return false;
    }
    let id = |s: &str| s.contains(['-', '_']) && identifier_family(s).is_some();
    if let Some((record, scopes)) = subjects
        .split_once(" on ")
        .or_else(|| subjects.split_once(" at "))
    {
        return id(record)
            && scopes.split_once(" and ").is_some_and(|(a, b)| {
                [a, b].iter().all(|s| {
                    !s.is_empty()
                        && s.chars().all(char::is_alphabetic)
                        && !matches!(*s, "all" | "everything" | "entire")
                })
            });
    }
    subjects
        .split_once(" and ")
        .is_some_and(|(a, b)| id(a) && id(b))
}

#[derive(Default)]
pub(super) struct Fields {
    // A numeric assignment with an explicit receipt has one subject.
    // Matching the value alone must not pull in a different record.
    write: Option<(String, String)>,
    requested: BTreeSet<String>,
    observed: BTreeSet<String>,
    replacements: BTreeMap<(String, String), usize>,
    keep_history: bool,
    denial: Option<Denial>,
}

// Optional bilingual equivalents. A label in the source language can also
// be an arbitrary key: no dictionary entry is needed for an exact match.
fn aliases() -> &'static BTreeMap<String, &'static str> {
    static ALIASES: LazyLock<BTreeMap<String, &'static str>> = LazyLock::new(|| {
        let mut result = BTreeMap::new();
        for (en, ru) in [
            ("address", "адрес"),
            ("area", "площадь"),
            ("author", "автор"),
            ("carrier", "перевозчик"),
            ("color", "цвет"),
            ("date", "дата"),
            ("department", "отдел"),
            ("duration", "длительность"),
            ("email", "почта"),
            // Snowball keeps the final е only in the nominative.
            ("gallery", "галерея галереи"),
            ("height", "высота"),
            ("length", "длина"),
            ("owner", "владелец владельца"),
            ("platform", "платформа"),
            ("price", "цена"),
            ("quota", "квота"),
            ("region", "регион"),
            ("seal", "пломба"),
            ("shelf", "полка"),
            ("size", "размер"),
            ("status", "статус"),
            ("stock", "запас остаток"),
            ("temperature", "температура"),
            ("version", "версия"),
            ("weight", "вес"),
            ("width", "ширина"),
        ] {
            result.insert(en.to_owned(), en);
            for key in keys(ru) {
                result.insert(key, en);
            }
        }
        result
    });
    &ALIASES
}

fn canonical(key: &str) -> &str {
    aliases().get(key).copied().unwrap_or(key)
}

fn assignment(text: &str) -> Option<(&str, &str, &str)> {
    // Discover even a quoted or multi-word field by name. Its contents
    // still require the stricter check below before it may be omitted.
    let text = text.trim().trim_end_matches('.');
    let (head, rest) = text.split_once(char::is_whitespace)?;
    // A one-word heading is common in records exported from different
    // systems. No arbitrary prose, punctuation or multiple prefixes.
    let (id, rest) = if head.chars().next()?.is_uppercase()
        && head.chars().skip(1).all(char::is_lowercase)
        && !super::binding(head)
    {
        rest.split_once(char::is_whitespace)?
    } else {
        (head, rest)
    };
    parse(id, rest)
}

fn parse<'a>(id: &'a str, rest: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    if !id.bytes().any(|b| b.is_ascii_digit()) || identifier_family(id).is_none() {
        return None;
    }
    let rest = rest.trim();
    let (name, value) = if let Some(tail) = rest.strip_prefix("has ") {
        tail.split_once(char::is_whitespace)?
    } else {
        rest.split_once([':', '='])?
    };
    let value = value.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphabetic() || c == '_') || value.is_empty() {
        return None;
    }
    Some((id, name, value))
}

fn field(text: &str) -> Option<(&str, &str, &str)> {
    assignment(text).filter(|(_, _, value)| atomic_value(value))
}

fn atomic_value(value: &str) -> bool {
    let atomic = value
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        && identifier_family(value).is_none();
    let quantity = value.split_once(' ').is_some_and(|(number, unit)| {
        number.bytes().all(|b| b.is_ascii_digit())
            && matches!(
                unit,
                "ms" | "s"
                    | "min"
                    | "h"
                    | "mm"
                    | "cm"
                    | "m"
                    | "km"
                    | "g"
                    | "kg"
                    | "мс"
                    | "с"
                    | "мин"
                    | "ч"
                    | "мм"
                    | "см"
                    | "м"
                    | "км"
                    | "г"
                    | "кг"
            )
    });
    atomic || quantity
}

fn fact(prompt: &str) -> &str {
    let text = topic(prompt);
    let trimmed = text.trim_end_matches(['.', ' ']);
    match trimmed.rsplit_once('.') {
        Some((head, tail)) if matches!(tail.trim(), "No tools" | "Без инструментов") => {
            head
        }
        _ => text,
    }
}

// Only an explicit correction of one atomic field can replace a fact.
// The final flag permits omission of an earlier standalone correction.
fn correction(prompt: &str) -> Option<(&str, &str, &str, bool)> {
    let tail = prompt
        .strip_prefix("Correction for ")
        .or_else(|| prompt.strip_prefix("Поправка для "))?;
    let (id, rest) = tail.split_once(". ")?;
    let first = rest.split_once(". ").map_or(rest, |(first, _)| first);
    let (_, name, value) = parse(id, first.trim_end_matches('.'))?;
    atomic_value(value).then(|| (id, name, value, first == rest && !super::binding(first)))
}

// Restrict duplicate suppression to a simple numeric lookup. A question
// containing a second clause can carry instructions or extra evidence.
fn numeric_question(pair: Pair<'_>) -> Option<&str> {
    if pair.answer.is_empty() || !pair.answer.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    numeric_prompt(pair.prompt)
}

fn numeric_prompt(prompt: &str) -> Option<&str> {
    let (question, tail) = prompt.split_once('?')?;
    let tail = tail.trim().to_lowercase();
    let tail = tail.trim_end_matches('.');
    let format = tail.strip_suffix(". no tools").unwrap_or(tail);
    (!question.contains(['.', '!', ';', ':', '\n'])
        && (matches!(format, "" | "number alone" | "return only the number")
            || super::number_format(format)))
    .then_some(question)
}

// Only an unadorned answer to a single-field lookup can be an echo.
// In particular, keep calculations, multiple subjects and instructions.
fn lookup_question(pair: Pair<'_>) -> Option<(&str, &str)> {
    let question = numeric_question(pair).or_else(|| {
        let (question, tail) = pair.prompt.split_once('?')?;
        (pair.answer.chars().next()?.is_uppercase()
            && pair.answer.chars().all(char::is_alphabetic)
            && matches!(tail.trim(), "Name alone." | "Name alone. No tools."))
        .then_some(question)
    })?;
    let (name, subject) = question.split_once(" of ")?;
    let name = name.strip_prefix("Who is the ").unwrap_or(name);
    (name.chars().all(char::is_alphabetic)
        && !subject.is_empty()
        && subject
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        && !super::binding(question))
    .then_some((name, subject))
}

// A location in a heading can supply one operand even if the question
// explicitly names only the other. Use the label on homogeneous rows,
// never infer a quantity from an assistant's arithmetic.
fn heading_field<'a>(prompt: &'a str, direct: &BTreeSet<String>) -> Option<&'a str> {
    let mut lines = prompt.lines();
    let heading = lines.next()?;
    if heading.len() > 256 || prompt.len() < 1024 || keys(heading).is_disjoint(direct) {
        return None;
    }
    let (_, name, _) = field(lines.next()?)?;
    if keys(heading).is_disjoint(&keys(name)) {
        return None;
    }
    for _ in 1..8 {
        if field(lines.next()?)?.1 != name {
            return None;
        }
    }
    Some(name)
}

// Only narrow a standalone permission question with an explicit user
// prohibition for that subject and action. Never infer a grant. A numeric
// condition, ambiguous scope, cancellation or subsequent change disqualifies it.
struct Denial {
    subject: String,
    actions: BTreeSet<String>,
    at: usize,
}

impl Denial {
    fn find(query: &str, turns: &[Pair<'_>]) -> Option<Self> {
        let question = topic(query).trim_end_matches('?').to_lowercase();
        let (action, subject) = question.strip_prefix("is ")?.split_once(" allowed for ")?;
        Self::for_subject(action, subject, turns)
    }

    fn for_subject(action: &str, subject: &str, turns: &[Pair<'_>]) -> Option<Self> {
        let actions = match action {
            "dispatch" | "shipping" => keys("dispatch shipping отгрузка"),
            "publication" => keys("publication publish публикация"),
            "export" => keys("export экспорт"),
            _ => return None,
        };
        let terms = keys(subject);
        if terms.len() != 1 || subject.split_whitespace().count() != 1 {
            return None;
        }
        let subject = terms.into_iter().next()?;
        let mut source = None;
        for (i, pair) in turns.iter().enumerate() {
            let text = pair.prompt.to_lowercase();
            if contains_any(
                &text,
                &[
                    "if ",
                    "when ",
                    "unless ",
                    "если ",
                    "при ",
                    "пока ",
                    "threshold",
                    "limit ",
                    "лимит",
                    "cancel ",
                    "отмен",
                    "approved",
                    "одобрен",
                    "согласовано",
                    "requires ",
                    "required ",
                    "разрешено",
                    "granted",
                ],
            ) {
                return None;
            }
            for line in text.split(['.', '?', '!', '\n']) {
                let clause = line.trim();
                if !super::binding(clause)
                    || clause.starts_with("correction for ")
                    || clause.starts_with("поправка для ")
                {
                    continue;
                }
                if source.is_some()
                    || !acknowledgement(*pair)
                    || clause.chars().any(|c| c.is_numeric())
                    || !contains_any(clause, &["never ", "forbidden", "prohibited", "запрещ"])
                    || keys(clause).is_disjoint(&actions)
                    || !keys(pair.prompt).contains(&subject)
                    || keys(pair.prompt)
                        .iter()
                        .filter(|s| identifier_family(s).is_some())
                        .count()
                        > 1
                {
                    return None;
                }
                source = Some(i);
            }
        }
        Some(Self {
            subject,
            actions,
            at: source?,
        })
    }

    fn repeated_answer(&self, pair: Pair<'_>, index: usize) -> bool {
        let Some(number) = pair.answer.strip_suffix("|NO") else {
            return false;
        };
        let prompt = topic(pair.prompt);
        let terms = keys(prompt);
        index > self.at
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit())
            && prompt.len() < pair.prompt.len()
            && terms.contains(&self.subject)
            && !terms
                .iter()
                .any(|s| identifier_family(s).is_some() && s != &self.subject)
            && !terms.is_disjoint(&self.actions)
            && contains_any(&prompt.to_lowercase(), &["allowed", "permitted", "разреш"])
    }
}

impl Fields {
    pub(super) fn remove_denials(
        &self,
        query: &str,
        turns: &[Pair<'_>],
        revoked: &[Pair<'_>],
        slots: &mut [Option<String>],
    ) {
        // A bare repeated NO is neither the policy nor a grant. Only
        // suppress an exact echo of the same question. A quoted or invalid
        // cancellation has no effect. YES and conflicts remain visible.
        let matches = |p: &Pair<'_>| p.prompt.trim() == query.trim() && p.answer == "NO";
        if !turns.iter().any(matches)
            || turns
                .iter()
                .any(|p| p.prompt.trim() == query.trim() && p.answer != "NO")
        {
            return;
        }
        let active = self.denial.as_ref().map(|d| d.at);
        let cancelled =
            if active.is_none() && revoked.len() == 1 && Denial::find(query, revoked).is_some() {
                let mut commands = turns.iter().enumerate().filter(|(_, p)| {
                    p.prompt
                        .trim()
                        .strip_prefix("/zam cancel step:")
                        .is_some_and(|id| id.parse::<u64>().is_ok())
                });
                let first = commands.next().map(|(i, _)| i);
                first.filter(|_| commands.next().is_none())
            } else {
                None
            };
        for (i, p) in turns.iter().enumerate() {
            if matches(p)
                && (active.is_some_and(|at| i > at && slots[at].is_some())
                    || cancelled.is_some_and(|at| i < at))
            {
                slots[i] = None;
            }
        }
    }

    pub(super) fn lookup(query: &str, turns: &[Pair<'_>], direct: &BTreeSet<String>) -> Self {
        let statement = fact(query);
        if statement.len() < query.len()
            && !query.contains(['?', '\n', ';'])
            && let Some((id, _, amount, true)) = correction(statement).or_else(|| {
                field(statement)
                    .map(|(id, name, value)| (id, name, value, statement.starts_with(id)))
            })
            && amount.bytes().all(|b| b.is_ascii_digit())
            && ["Reply exactly ", "Reply with exactly ", "Ответь ровно "]
                .iter()
                .any(|prefix| {
                    query
                        .trim_end_matches(['.', ' '])
                        .rsplit_once(prefix)
                        .is_some_and(|(_, ack)| {
                            !ack.is_empty() && ack.chars().all(char::is_uppercase)
                        })
                })
        {
            return Self {
                write: Some((id.to_lowercase(), amount.to_owned())),
                ..Self::default()
            };
        }
        let lower = query.to_lowercase();
        if contains_any(
            &lower,
            &[
                "all ",
                "everything",
                "entire",
                "details",
                "every ",
                "все ",
                "всё ",
                "целиком",
            ],
        ) || !(query.contains('?')
            || field_comparison(topic(query))
            || lower.starts_with("for ") && lower.contains(", list the original ")
            || [
                "find ",
                "give ",
                "show ",
                "quote ",
                "назови ",
                "найди ",
                "скажи ",
            ]
            .iter()
            .any(|start| {
                lower.starts_with(start)
                    || lower.split_once(". ").is_some_and(|(topic, clause)| {
                        [
                            "back to ",
                            "return to ",
                            "вернёмся к ",
                            "вернемся к ",
                            "вернись к ",
                        ]
                        .iter()
                        .any(|prefix| topic.starts_with(prefix))
                            && clause.starts_with(start)
                    })
            }))
        {
            return Self::default();
        }
        let mut requested = BTreeSet::new();
        let mut observed = BTreeSet::new();
        for key in direct {
            if let Some(name) = aliases().get(key) {
                requested.insert((*name).to_owned());
            }
        }
        // Open vocabulary for directly named fields. Inspect at most the first
        // few lines of a table, never build a dictionary of all row values.
        for pair in turns {
            if let Some(name) = heading_field(pair.prompt, direct) {
                requested.extend(keys(name).iter().map(|k| canonical(k).to_owned()));
            }
            for line in pair.prompt.lines().take(4) {
                if let Some((_, name, _)) = assignment(fact(line)) {
                    for key in keys(name) {
                        observed.insert(canonical(&key).to_owned());
                        if direct.contains(&key) {
                            requested.insert(canonical(&key).to_owned());
                        }
                    }
                }
            }
        }
        let mut replacements = BTreeMap::new();
        if let Some((name, _)) = version_list(query, &observed) {
            requested.insert(name.to_owned());
        }
        let keep_history = contains_any(
            &lower,
            &[
                "before",
                "after",
                "old ",
                "histor",
                "original",
                "was ",
                "were ",
                "prior ",
                "previous",
                "initial",
                "you said",
                "you give",
                "you say",
                "answer did",
                "раньше",
                "было",
                "до ",
                "истори",
                "изначаль",
                "прежн",
                "прошл",
                "сказал",
                "ответил",
            ],
        );
        if contains_any(
            &lower,
            &["current ", "latest ", " now", "сейчас", "актуальн", "текущ"],
        ) && !keep_history
        {
            for (i, pair) in turns.iter().enumerate() {
                if let Some((id, label, _, _)) = correction(fact(pair.prompt)) {
                    replacements.insert((id.to_owned(), label.to_lowercase()), i);
                }
            }
        }
        Self {
            write: None,
            denial: if requested.is_empty() {
                Denial::find(query, turns)
            } else {
                None
            },
            requested,
            observed,
            replacements,
            keep_history,
        }
    }

    pub(super) fn excludes(&self, line: &str, direct: &BTreeSet<String>, index: usize) -> bool {
        if let Some((id, amount)) = &self.write {
            return field(line).is_some_and(|(key, _, value)| {
                let key = key.to_lowercase();
                value == amount && key != *id && identifier_family(&key) == identifier_family(id)
            });
        }
        if self.requested.is_empty() && self.denial.is_none() {
            return false;
        }
        let Some((id, name, value)) = field(fact(line)) else {
            return false;
        };
        let names = keys(name);
        if self.denial.is_some() {
            return value.bytes().all(|c| c.is_ascii_digit()) && keys(value).is_disjoint(direct);
        }
        names.len() == 1
            && (!names.iter().any(|n| self.requested.contains(canonical(n)))
                || self.replaced(id, name, index))
            && keys(value).is_disjoint(direct)
    }

    // A common field (e.g. timeout) can find a record but cannot identify
    // an object. If a distinct name links to a code in the same family,
    // prefer that link. Preserve reverse lookups by value and explicit IDs.
    pub(super) fn label_only(&self, terms: &BTreeSet<String>, direct: &BTreeSet<String>) -> bool {
        !self.requested.is_empty()
            && terms
                .intersection(direct)
                .all(|key| self.requested.contains(canonical(key)))
    }

    pub(super) fn unrelated_correction(&self, pair: Pair<'_>, direct: &BTreeSet<String>) -> bool {
        if (self.requested.is_empty() && self.denial.is_none()) || !acknowledgement(pair) {
            return false;
        }
        let Some((id, label, value, true)) = correction(fact(pair.prompt)) else {
            return false;
        };
        // Only a standalone value, when the user explicitly names another
        // object. A correction carrying a rule is always binding.
        let names = keys(label);
        let unrelated_number = value.bytes().all(|c| c.is_ascii_digit())
            && names.len() == 1
            && names.iter().all(|k| {
                self.observed.contains(canonical(k)) && !self.requested.contains(canonical(k))
            });
        ((!self.keep_history && super::other_identifier(&keys(id), direct)) || unrelated_number)
            && keys(value).is_disjoint(direct)
    }

    fn replaced(&self, id: &str, name: &str, index: usize) -> bool {
        !self.replacements.is_empty()
            && self
                .replacements
                .get(&(id.to_owned(), name.to_lowercase()))
                .is_some_and(|&i| i > index)
    }

    // Match only against preceding user records for one object. If a
    // selected excerpt lost a row, never assume that the model sees it.
    pub(super) fn remove_echoes(
        &self,
        turns: &[Pair<'_>],
        direct: &BTreeSet<String>,
        wanted: &BTreeSet<String>,
        slots: &mut [Option<String>],
    ) {
        if self.requested.is_empty()
            || self.keep_history
            || (self.replacements.is_empty()
                && !turns
                    .iter()
                    .zip(slots.iter())
                    .any(|(&pair, slot)| slot.is_some() && lookup_question(pair).is_some()))
        {
            return;
        }
        let mut ids = wanted.iter().filter(|s| identifier_family(s).is_some());
        let Some(id) = ids.next() else { return };
        if ids.next().is_some() {
            return;
        }
        let mut facts = BTreeMap::new();
        let mut aliases = BTreeSet::new();
        for (i, &pair) in turns.iter().enumerate() {
            if acknowledgement(pair) {
                if let Some((source, label, value, plain)) = correction(fact(pair.prompt))
                    && source.to_lowercase() == *id
                {
                    if plain && self.replaced(source, label, i) && keys(value).is_disjoint(direct) {
                        slots[i] = None;
                    }
                    facts.remove(&label.to_lowercase());
                    continue;
                }
                if pair.prompt.len() <= 768 && slots[i].is_some() {
                    for clause in pair.prompt.split(['.', '\n']) {
                        let lower = clause.trim().to_lowercase();
                        for link in [" maps to ", " is "] {
                            if let Some(head) = lower
                                .strip_suffix(id.as_str())
                                .and_then(|s| s.strip_suffix(link))
                                && let Some(alias) = head.split_whitespace().next_back()
                                && direct.contains(alias)
                            {
                                aliases.insert(alias.to_owned());
                            }
                        }
                    }
                }
                for line in pair.prompt.lines() {
                    if !line.to_lowercase().contains(id.as_str()) {
                        continue;
                    }
                    if let Some((source, label, value)) = assignment(fact(line))
                        && source.to_lowercase() == *id
                    {
                        let label = label.to_lowercase();
                        let until = self
                            .replacements
                            .get(&(source.to_owned(), label.clone()))
                            .copied()
                            .filter(|&at| at > i);
                        let visible = slots[i].as_deref().is_some_and(|s| s.contains(line));
                        let proof =
                            atomic_value(value) && (visible || self.excludes(line, direct, i));
                        // Multiple records of the same field can carry different scopes.
                        facts
                            .entry(label)
                            .and_modify(|f| *f = None)
                            .or_insert(proof.then_some((value, until)));
                    }
                }
                continue;
            }
            if slots[i].is_some()
                && let Some((name, subject)) = lookup_question(pair)
                && let subject = subject.to_lowercase()
                && (subject == *id || aliases.contains(&subject))
                && let Some(Some((value, until))) = facts.get(&name.to_lowercase())
                && *value == pair.answer
                && until.is_none_or(|at| at > i)
                && keys(pair.answer).is_disjoint(direct)
            {
                slots[i] = None;
            }
        }
    }

    pub(super) fn unrelated(
        &self,
        pair: Pair<'_>,
        direct: &BTreeSet<String>,
        index: usize,
    ) -> bool {
        if self.requested.is_empty() && self.denial.is_none() {
            return false;
        }
        if acknowledgement(pair) {
            return self.excludes(pair.prompt, direct, index);
        }
        if self
            .denial
            .as_ref()
            .is_some_and(|d| d.repeated_answer(pair, index))
        {
            return true;
        }
        // A prior single-number lookup can match the object's alias. Never
        // drop an answer that can itself be a link or is named in the query.
        let Some(question) = numeric_question(pair).or_else(|| {
            let (a, b) = pair.answer.split_once('|')?;
            if [a, b].iter().any(|s| {
                s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) || direct.contains(*s)
            }) {
                return None;
            }
            let question = topic(pair.prompt);
            (question.len() < pair.prompt.len()
                && !question.contains(['.', '!', ';', ':', '\n', '?']))
            .then_some(question)
        }) else {
            return false;
        };
        if direct.contains(pair.answer) {
            return false;
        }
        let names = keys(question);
        let mut found = false;
        for key in &names {
            let name = canonical(key);
            if aliases().contains_key(key) || self.observed.contains(name) {
                if self.requested.contains(name) {
                    return false;
                }
                found = true;
            }
        }
        found
    }

    // Drop an old three-number receipt on a different property only
    // after proving its values against prior source records in order.
    pub(super) fn remove_version_echoes(
        &self,
        turns: &[Pair<'_>],
        direct: &BTreeSet<String>,
        slots: &mut [Option<String>],
    ) {
        if self.requested.is_empty() || self.keep_history {
            return;
        }
        for (i, p) in turns.iter().enumerate() {
            if slots[i].is_none()
                || p.answer.matches('|').count() != 2
                || !keys(p.answer).is_disjoint(direct)
                || !p.prompt.starts_with("For ")
            {
                continue;
            }
            let Some((name, id)) = version_list(p.prompt, &self.observed) else {
                continue;
            };
            if self.requested.contains(name) || !direct.contains(&id) {
                continue;
            }
            let mut values = Vec::new();
            for prior in &turns[..i] {
                let source = fact(prior.prompt);
                let change = correction(source);
                let record = change.or_else(|| {
                    field(source).map(|(key, field, value)| (key, field, value, values.is_empty()))
                });
                if let Some((key, field, value, plain)) = record
                    && key.to_lowercase() == id
                    && field.eq_ignore_ascii_case(name)
                {
                    if !plain
                        || (values.is_empty() && change.is_some())
                        || values.len() == 3
                        || !acknowledgement(*prior)
                        || !value.bytes().all(|c| c.is_ascii_digit())
                    {
                        values.clear();
                        break;
                    }
                    values.push(value);
                }
            }
            if values.len() == 3 && values.into_iter().eq(p.answer.split('|')) {
                slots[i] = None;
            }
        }
    }
}
