//! Extractive view of completed turns, shared by the recorder and the proxy.
//! Source order is significant. No model-generated instruction enters the view.
use super::{Need, constraint, need, pair_sha256, references};
use rust_stemmers::{Algorithm, Stemmer};
use std::collections::BTreeSet;
use std::sync::LazyLock;

mod counts;
mod fields;
mod format;
mod keyed;
mod timetable;
use fields::Fields;
pub use format::previous_format;

pub const FEATURE: &str = "context_clean";
pub const PROJECTION_V1: &str = "clean:projection:v1";

/// Bind the query and every pair in order, including the unselected ones.
/// Pair keys are fixed-length lowercase hex. The query has a byte length.
pub fn projection_sha256<'a>(query: &str, pairs: impl Iterator<Item = Pair<'a>>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(PROJECTION_V1);
    hash.update((query.len() as u64).to_le_bytes());
    hash.update(query);
    for pair in pairs {
        hash.update(pair.key());
    }
    format!("{:x}", hash.finalize())
}

#[derive(Clone, Copy)]
pub struct Pair<'a> {
    pub prompt: &'a str,
    pub answer: &'a str,
}

impl Pair<'_> {
    pub fn key(self) -> String {
        pair_sha256(self.prompt.trim(), self.answer.trim())
    }
}

/// Keep short identifiers, dotted paths and numbers. Presentation instructions
/// repeated in separate turns are poor evidence of a shared topic.
fn keys(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
        .map(|w| w.trim_matches(['.', '-', '/']))
        .filter(|w| {
            w.chars().count() > 2
                || w.chars().any(|c| c.is_ascii_digit())
                || (w.chars().count() == 2 && w.chars().all(char::is_uppercase))
        })
        .map(str::to_lowercase)
        .filter(|w| {
            !matches!(
                w.as_str(),
                "the"
                    | "are"
                    | "was"
                    | "for"
                    | "this"
                    | "that"
                    | "and"
                    | "with"
                    | "from"
                    | "about"
                    | "into"
                    | "regarding"
                    | "during"
                    | "please"
                    | "what"
                    | "which"
                    | "where"
                    | "when"
                    | "who"
                    | "only"
                    | "use"
                    | "reply"
                    | "answer"
                    | "output"
                    | "exactly"
                    | "return"
                    | "tools"
                    | "give"
                    | "current"
                    | "now"
                    | "one"
                    | "ok"
                    | "no"
                    | "yes"
                    | "just"
                    | "not"
                    | "format"
                    | "following"
                    | "как"
                    | "что"
                    | "где"
                    | "кто"
                    | "когда"
                    | "это"
                    | "какой"
                    | "какая"
                    | "какие"
                    | "скажи"
                    | "назови"
                    | "ответ"
                    | "ответь"
                    | "только"
                    | "без"
                    | "для"
                    | "или"
                    | "сейчас"
                    | "нужно"
                    | "инструментов"
                    | "пожалуйста"
                    | "ровно"
                    | "верни"
                    | "этот"
                    | "этом"
                    | "при"
            )
        })
        .map(|w| {
            // Russian case endings should not split a topic. Never stem a
            // path, product code, acronym or a word down to a tiny prefix.
            static RU: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::Russian));
            if w.chars().count() >= 5 && w.chars().all(|c| matches!(c, 'а'..='я' | 'ё')) {
                let normalized = w.replace('ё', "е");
                let stem = RU.stem(&normalized);
                if stem.chars().count() >= 4 {
                    return stem.into_owned();
                }
            }
            w
        })
        .collect()
}

fn contains_any(s: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| s.contains(n))
}

// A literal output template after the question is not a second lookup.
// Only exclude a separate, trailing all-caps template. Keep natural-language
// requests, identifiers containing digits, and the original binding clauses.
fn topic(text: &str) -> &str {
    let tail = text.trim_end_matches(['.', '!', '?', '\n', ' ']);
    // Tool-use policy can follow the template. Inspect only that last
    // clause here. The full request and its restrictions stay unchanged.
    let tail = match tail.rsplit_once(['.', '!', '?', '\n']) {
        Some((head, last))
            if matches!(
                last.trim().to_lowercase().as_str(),
                "no tools" | "use no tools" | "без инструментов" | "do not use tools"
            ) =>
        {
            head
        }
        _ => tail,
    };
    let Some((head, suffix)) = tail.rsplit_once(['.', '!', '?', '\n']) else {
        return text;
    };
    let suffix = suffix.trim();
    let lower = suffix.to_lowercase();
    if head.trim().is_empty()
        || ![
            "return only ",
            "reply only ",
            "output only ",
            "reply exactly ",
            "reply with exactly ",
            "ответь только ",
            "ответь ровно ",
            "верни только ",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return text;
    }
    let mut template = suffix.split_whitespace().skip(2);
    if template.clone().any(|w| w.chars().any(char::is_uppercase))
        && template.all(|w| {
            matches!(w, "or" | "или" | "exactly")
                || w.chars()
                    .all(|c| c.is_uppercase() || matches!(c, '_' | '|' | '/'))
        })
    {
        head
    } else {
        text
    }
}

fn identifier_family(key: &str) -> Option<&str> {
    // Two-letter words survive keys() only as uppercase identifiers.
    if key.chars().count() == 2 && key.chars().all(char::is_alphabetic) {
        return Some(":short");
    }
    if let Some((name, ext)) = key.rsplit_once('.')
        && !name.is_empty()
        && (1..=10).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return Some(&key[name.len()..]);
    }
    let (prefix, n) = key.rsplit_once(['-', '_'])?;
    (!prefix.is_empty()
        && prefix.chars().all(char::is_alphabetic)
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit()))
    .then_some(prefix)
}

// Shared field names alone cannot join different identifiers. A matching
// identifier still wins, even when a file links to a second, different ID.
// Never apply this veto to a binding instruction.
fn other_identifier(terms: &BTreeSet<String>, direct: &BTreeSet<String>) -> bool {
    let mut families = BTreeSet::new();
    for id in direct {
        if let Some(family) = identifier_family(id) {
            if terms.contains(id) {
                return false;
            }
            families.insert(family);
        }
    }
    !families.is_empty()
        && terms
            .iter()
            .filter_map(|s| identifier_family(s))
            .any(|f| families.contains(f))
}

fn every_reply(line: &str) -> bool {
    contains_any(
        line,
        &[
            "every response",
            "every answer",
            "every reply",
            "each response",
            "each answer",
            "each reply",
            "all replies",
            "all answers",
            "all responses",
            "в каждом ответе",
            "во всех ответах",
            "все ответы",
            "для всех ответов",
            "в любом ответе",
            "для каждого ответа",
        ],
    )
}

fn number_format(line: &str) -> bool {
    let lower = line.trim().trim_end_matches('.').to_lowercase();
    let text = lower.strip_suffix(" без инструментов").unwrap_or(&lower);
    let Some(tail) = text
        .strip_prefix("ответь ")
        .or_else(|| text.strip_prefix("верни "))
    else {
        return false;
    };
    matches!(
        tail.strip_prefix("только ").unwrap_or(tail),
        "числом" | "номером" | "число" | "номер"
    )
}

// A local measurement convention is not an instruction to answer every
// arithmetic detour in the scope of this record. Inspect each occurrence,
// so another "always" still binds the entire original message.
fn always_applies(text: &str, question: &str) -> bool {
    if !text.contains("always ") {
        return false;
    }
    if !question.contains(['+', '*', '×', '÷']) || keyed::ids(text).len() != 1 {
        return true;
    }
    text.split_terminator(['\n', '.', '!', '?']).any(|s| {
        if !s.contains("always ") {
            return false;
        }
        let Some((metric, basis)) = s.trim().split_once(" are always relative to ") else {
            return true;
        };
        let basis = basis.strip_prefix("the ").unwrap_or(basis);
        !matches!(metric, "deltas" | "offsets" | "adjustments" | "changes")
            || !matches!(
                basis.split_whitespace().collect::<Vec<_>>().as_slice(),
                [
                    "initial" | "original",
                    "value" | "index" | "table" | "reading" | "baseline"
                ]
            )
            || question.contains(metric)
    })
}

/// One-shot formatting clauses do not impose a session policy. Keep prohibitions
/// embedded in such clauses unless the entire clause is about presentation.
fn binding(line: &str) -> bool {
    let line = line.trim().to_lowercase();
    let plain = line.trim_matches(['.', '!', ' ']);
    // A standalone example of the command is neither a command nor an
    // enduring instruction. Do not ignore any accompanying instructions.
    if let Some((prefix, id)) = plain.split_once("/zam cancel step:")
        && matches!(
            prefix.trim_end_matches([' ', ':', '—', '-']),
            "example only" | "example" | "пример" | "только пример"
        )
        && id.parse::<u64>().is_ok()
    {
        return false;
    }
    if matches!(
        plain,
        "no tools" | "use no tools" | "без инструментов" | "do not use tools"
    ) {
        return false;
    }
    if number_format(plain) {
        return false;
    }
    let correction = contains_any(
        &line,
        &[
            "correction",
            "instead",
            "replace ",
            "actually",
            "change it to ",
            "from now",
            "for this chat",
            "for this session",
            "until further notice",
            "отвечай ",
            "remember ",
            "always ",
            "исправ",
            "поправк",
            "замени",
            "вместо",
            "отмен",
            "теперь ",
            "запомни",
            "всегда ",
            "в этом чате",
            "на всю сесси",
        ],
    );
    if correction
        || every_reply(&line)
        || contains_any(
            &line,
            &[
                "never ",
                "don't ",
                "do not ",
                "must ",
                "запрещ",
                "нельзя",
                " не ",
                "без публикац",
                "без запис",
                "без удал",
                "без изменен",
                "без отправ",
                "без доступ",
            ],
        )
    {
        return true;
    }
    if [
        "reply ",
        "return ",
        "output ",
        "answer ",
        "ответь ",
        "верни ",
        "выведи ",
    ]
    .iter()
    .any(|p| line.starts_with(p))
        && !line.contains([',', ';', ':'])
        && line.split_whitespace().count() <= 8
    {
        return false;
    }
    constraint(&line)
}

/// A request to disregard earlier answers must not itself retrieve the last
/// answer (or turn a one-row lookup into a full-table request). User-supplied
/// restrictions still apply. Keep the scope narrow, e.g. “do not publish
/// the previous answer” is not an instruction to forget it.
pub fn excludes_answers(query: &str) -> bool {
    let q = query.to_lowercase().replace('’', "'");
    q.split(['.', '!', '?', ';', '\n', ',']).any(|clause| {
        let clause = clause.trim();
        let verbs = [
            "do not reuse ",
            "do not use ",
            "do not rely on ",
            "don't use ",
            "don't reuse ",
            "don't rely on ",
            "ignore ",
            "disregard ",
            "не используй ",
            "не опирайся на ",
            "игнорируй ",
            "не учитывай ",
        ];
        let Some(object) = verbs.iter().find_map(|v| clause.strip_prefix(v)) else {
            return false;
        };
        let object = object
            .trim_start_matches("the ")
            .trim_start_matches("your ");
        ["prior ", "previous ", "past ", "earlier ", "last "]
            .iter()
            .any(|s| {
                object
                    .strip_prefix(s)
                    .is_some_and(|o| o.starts_with("answer") || o.starts_with("response"))
            })
            || ["прошл", "предыдущ", "прежн", "последн"].iter().any(|s| {
                object.starts_with(s)
                    && object
                        .split_whitespace()
                        .nth(1)
                        .is_some_and(|o| o.starts_with("ответ"))
            })
    })
}

// A standalone instruction to disregard earlier formatting does not
// refer to earlier data. Keep looking for references on both sides.
fn follows_data(q: &str) -> bool {
    for clause in [". ignore the previous format.", ". ignore previous format."] {
        if let Some((head, rest)) = q.split_once(clause)
            && keys(head)
                .iter()
                .any(|s| s.contains(['-', '_']) && identifier_family(s).is_some())
        {
            return follows(head) || (!rest.trim().is_empty() && follows(rest.trim()));
        }
    }
    follows(q)
}

fn follows(q: &str) -> bool {
    // A continuation can name the activity without repeating any term
    // from the last command or its output ("please continue checking").
    let request = q
        .strip_prefix("please ")
        .unwrap_or(q)
        .trim_end_matches(['?', '!', '.']);
    let mut words = request.split_whitespace();
    let resume = words.next() == Some("continue")
        && words
            .next()
            .is_none_or(|word| word.len() > 3 && word.ends_with("ing"));
    need(q, 1) == Need::Continue
        || resume
        || q.split(|c: char| !c.is_alphanumeric()).any(|w| {
            matches!(
                w,
                "it" | "its"
                    | "them"
                    | "those"
                    | "these"
                    | "there"
                    | "его"
                    | "её"
                    | "него"
                    | "них"
                    | "ими"
                    | "ему"
                    | "ней"
                    | "эту"
                    | "этим"
                    | "такой"
            )
        })
        || contains_any(
            q,
            &[
                "previous",
                "earlier",
                "above",
                "your answer",
                "same ",
                "as before",
                "you said",
                "you suggest",
                "first option",
                "second option",
                "last one",
                "last answer",
                "last response",
                "последний ответ",
                "последнем ответе",
                "на прошлом шаге",
                "в прошлый раз",
                "that one",
                "again",
                "продолж",
                "предыдущ",
                "выше",
                "второ",
                "первый вариант",
                "так же",
                "ещё раз",
                "как раньше",
                "об этом",
                "твое",
                "твоё",
                "по плану",
                "тогда",
                "это же",
            ],
        )
        || matches!(
            q.trim_end_matches(['?', '!', '.']),
            "why" | "how" | "почему" | "как" | "и" | "а дальше" | "ещё" | "еще"
        )
}

// In a comparison of one named record's original and current values,
// “it” can refer to the first half of the same question. Do not let that
// pronoun alone request the entire previous attachment.
fn self_contained_history(q: &str) -> bool {
    let question = topic(q)
        .trim_end_matches(['?', '.', '!', ' '])
        .to_lowercase();
    let Some(head) = question.strip_suffix(" and what is it now") else {
        return false;
    };
    head.contains("original ")
        && !head.contains(['?', '!', ';', '\n'])
        && !follows(head)
        && keys(head)
            .iter()
            .filter(|s| identifier_family(s).is_some())
            .count()
            == 1
}

// Substrings such as "sum of" in "checksum of" or "count " in
// "account " must not disable identifier and field filtering.
fn aggregate(q: &str) -> (bool, bool) {
    let mut previous = "";
    let mut whole = false;
    let mut checksum = false;
    for word in q
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty())
    {
        if (word.starts_with("сумм") && previous.starts_with("контрольн"))
            || (word == "sum" && previous == "check")
        {
            checksum = true;
            previous = "";
            continue;
        }
        whole |= matches!(word, "count" | "compare" | "entire")
            || (word == "of" && previous == "sum")
            || word.starts_with("сумм");
        previous = word;
    }
    (whole, checksum)
}

// Only a separate, trailing display instruction can be ignored. In the
// expression itself «число» can be an operand supplied by an earlier turn.
fn arithmetic_body(query: &str) -> &str {
    let tail = query.trim_end_matches(['.', '!', ' ']);
    let tail = tail.strip_suffix(" без инструментов").unwrap_or(tail);
    if let Some((body, clause)) = tail
        .trim_end_matches(['.', '!', ' '])
        .rsplit_once(['?', '.', '!', '\n'])
        && matches!(
            clause.trim(),
            "только число" | "ответь только число" | "верни только число"
        )
    {
        return body;
    }
    query
}

/// A narrow fast path for independent questions with no side effects. An explicit
/// reference, continuation or action always wins over a topic-change marker.
pub fn independent(query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if !references(query).is_empty() || follows(&q) {
        return false;
    }
    if need(&q, 1) == Need::None && !q.is_empty() {
        return true;
    }
    if contains_any(
        &q,
        &[
            "publish",
            "deploy",
            "send ",
            "delete",
            "write ",
            "run ",
            "execute",
            "опублик",
            "разверн",
            "удали",
            "отправ",
            "запиш",
            "выполни",
            "запусти",
        ],
    ) {
        return false;
    }
    let q = arithmetic_body(&q);
    let numeric = q
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .count()
        >= 2
        && (q.contains(['+', '*', '×', '÷'])
            || contains_any(
                q,
                &[
                    "arithmetic",
                    "sum of ",
                    "multiply ",
                    "minus ",
                    "сумм",
                    "сложи",
                    "умнож",
                    "вычисли",
                ],
            ));
    // Unknown operands, variable names and references to other data make an
    // arithmetic-looking prompt contextual. Do not clear memory for code.
    numeric
        && q.split(|c: char| !c.is_alphabetic()).all(|w| {
            matches!(
                w,
                "" | "what"
                    | "is"
                    | "the"
                    | "sum"
                    | "of"
                    | "and"
                    | "plus"
                    | "minus"
                    | "add"
                    | "multiply"
                    | "by"
                    | "return"
                    | "only"
                    | "answer"
                    | "number"
                    | "digits"
                    | "reply"
                    | "with"
                    | "calculate"
                    | "unrelated"
                    | "self"
                    | "contained"
                    | "arithmetic"
                    | "check"
                    | "use"
                    | "no"
                    | "tools"
                    | "please"
                    | "сколько"
                    | "будет"
                    | "сумма"
                    | "сумму"
                    | "и"
                    | "сложи"
                    | "умножь"
                    | "вычисли"
                    | "посчитай"
                    | "на"
                    | "ответ"
                    | "ответь"
                    | "числом"
                    | "только"
                    | "без"
                    | "инструментов"
            )
        })
}

/// Suppress presentation-only matches before looking up file dependencies.
pub fn related(query: &str, candidate: &str) -> bool {
    !keys(query).is_disjoint(&keys(candidate))
}

/// A short value can be the sole fact in a turn (a PIN, a name or a denial).
/// Only harmless acknowledgements and literal receipts count as filler.
pub fn acknowledgement(pair: Pair<'_>) -> bool {
    let a = pair.answer.trim();
    matches!(
        a.trim()
            .trim_end_matches(['!', '.'])
            .to_lowercase()
            .as_str(),
        "ok" | "okay"
            | "ready"
            | "saved"
            | "ack"
            | "done"
            | "понял"
            | "хорошо"
            | "готово"
            | "готов"
            | "принято"
            | "запомнил"
    ) || (!a.is_empty()
        && a.len() <= 32
        && a.chars().all(|c| c.is_alphanumeric() || c == '_')
        && ["Reply with exactly ", "Reply exactly ", "Ответь ровно "]
            .iter()
            .any(|prefix| {
                pair.prompt
                    .trim_end_matches(['.', ' ', '\n'])
                    .strip_suffix(a)
                    .is_some_and(|s| s.ends_with(prefix))
            }))
}

/// Find dense runs of rows with the same shape. Never shorten prose or code
/// based on size alone. An explicit lookup can recover the middle of a table.
fn row_shape(line: &str) -> Option<String> {
    if !line.chars().any(|c| c.is_ascii_digit()) || line.len() > 512 {
        return None;
    }
    let mut shape = String::new();
    let mut number = false;
    for c in line.chars() {
        if c.is_ascii_digit() {
            if !number {
                shape.push('#');
            }
            number = true;
        } else {
            number = false;
            shape.push(c);
        }
    }
    Some(shape)
}

fn project_prompt(
    prompt: &str,
    wanted: &BTreeSet<String>,
    whole: bool,
    fields: &Fields,
    direct: &BTreeSet<String>,
    index: usize,
) -> (String, bool) {
    if whole || prompt.len() < 1024 || prompt.lines().take(9).count() < 9 {
        return (prompt.trim().to_owned(), false);
    }
    let mut out = Vec::new();
    let mut lines = prompt.lines().peekable();
    let mut removed = false;
    while let Some(line) = lines.next() {
        let Some(shape) = row_shape(line) else {
            out.push(line);
            continue;
        };
        let mut run = vec![line];
        while let Some(&next) = lines.peek() {
            if row_shape(next).as_ref() != Some(&shape) {
                break;
            }
            run.push(next);
            lines.next();
        }
        if run.len() < 8 || binding(line) {
            out.extend(run);
            continue;
        }
        for row in run {
            if !wanted.is_empty()
                && keys(row)
                    .intersection(wanted)
                    .any(|k| k.chars().any(|c| c.is_ascii_digit()))
                && !fields.excludes(row, direct, index)
            {
                out.push(row);
            } else {
                removed = true;
            }
        }
    }
    (out.join("\n"), removed)
}

// One hop through explicit identifiers, e.g. a name in one language maps
// to a ticket in another. Never expand via the contents of a table, an
// unrelated prohibition or a superseded assistant answer.
fn linked_keys(
    direct: &BTreeSet<String>,
    turns: &[Pair<'_>],
    follow: bool,
    ignore_answers: bool,
    fields: &Fields,
) -> BTreeSet<String> {
    let mut linked = BTreeSet::new();
    let mut by_field = BTreeSet::new();
    for (i, pair) in turns.iter().enumerate() {
        if pair.prompt.len() > 768 || pair.prompt.starts_with("/zam cancel step:") {
            continue;
        }
        let mut terms = keys(topic(pair.prompt));
        if !ignore_answers && pair.answer.len() <= 256 && !acknowledgement(*pair) {
            terms.extend(keys(pair.answer));
        }
        if (follow && i + 1 == turns.len())
            || (!terms.is_disjoint(direct) && !other_identifier(&terms, direct))
        {
            let target = if !follow && fields.label_only(&terms, direct) {
                &mut by_field
            } else {
                &mut linked
            };
            target.extend(terms.into_iter().filter(|s| {
                s.len() <= 64
                    && s.contains(['-', '_'])
                    && s.chars().any(|c| c.is_alphabetic())
                    && s.bytes().any(|c| c.is_ascii_digit())
            }));
        }
    }
    let families = linked
        .iter()
        .filter_map(|s| identifier_family(s))
        .collect::<BTreeSet<_>>();
    by_field.retain(|key| identifier_family(key).is_none_or(|f| !families.contains(f)));
    linked.extend(by_field);
    let mut wanted = direct.clone();
    if linked.len() <= 16 {
        wanted.extend(linked);
    }
    wanted
}

// Adjacent, otherwise empty table excerpts can repeat the same scope and
// restriction. Ignore only a literal, acknowledged receipt at the end.
// Any selected row, exception, non-receipt answer or new scope breaks the run.
fn reference_notice<'a>(excerpt: &'a str, pair: Pair<'_>) -> Option<&'a str> {
    let (header, footer) = excerpt.split_once('\n')?;
    let label = header.trim_end_matches('.').to_lowercase();
    if !(label.ends_with("for reference only") || label.ends_with("только для справки"))
        || footer.contains('\n')
        || !acknowledgement(pair)
    {
        return None;
    }
    let receipt = footer
        .trim_end_matches('.')
        .strip_suffix(pair.answer.trim())?;
    matches!(
        receipt,
        "No tools. Reply with exactly "
            | "No tools. Reply exactly "
            | "Reply exactly "
            | "Reply with exactly "
            | "Ответь ровно "
            | "Без инструментов. Ответь ровно "
    )
    .then_some(header)
}

/// One slot per source. None is a deliberate omission, never an overflow.
/// Mandatory data that does not fit is rejected later by the packet budget.
pub fn project(query: &str, turns: &[Pair<'_>]) -> Vec<Option<String>> {
    project_with_revocations(query, turns, &[])
}

/// Only the recorder can confirm revocations. Removed prompts are used to
/// identify obsolete replies, never included in the live evidence or links.
pub fn project_with_revocations(
    query: &str,
    turns: &[Pair<'_>],
    revoked: &[Pair<'_>],
) -> Vec<Option<String>> {
    let mut slots = vec![None; turns.len()];
    let q = query.trim().to_lowercase();
    let separate = independent(&q);
    let ignore_answers = excludes_answers(&q);
    let returning = [
        "back to ",
        "return to ",
        "вернёмся к ",
        "вернемся к ",
        "вернись к ",
    ]
    .iter()
    .any(|p| q.starts_with(p))
        && !contains_any(
            &q,
            &["previous answer", "last answer", "предыдущ", "последн"],
        )
        && turns.last().is_some_and(|p| independent(p.prompt));
    let continuation =
        !ignore_answers && !returning && follows_data(&q) && !self_contained_history(query.trim());
    // Repeating a literal answer needs the last exchange, not every
    // record that happens to carry an identifier from its question.
    let repeat = matches!(
        q.trim_end_matches(['.', '!', '?']),
        "repeat the last answer"
            | "repeat your last answer"
            | "repeat the previous answer"
            | "repeat the last response"
            | "повтори последний ответ"
            | "повтори предыдущий ответ"
            | "повтори свой последний ответ"
    );
    // A literal format like COUNT|STATUS is not an aggregate. Inspect the
    // original case before normalizing so only a verified template is cut.
    let subject = topic(query.trim());
    let normalized = subject.to_lowercase();
    let (aggregate, checksum) = aggregate(&normalized);
    let full_request = (aggregate && !fields::field_comparison(subject))
        || contains_any(
            &q,
            &[
                "all rows",
                "full table",
                "whole table",
                "all batches",
                "все строки",
                "всю таблиц",
                "всей таблиц",
                "всех таблиц",
                "все таблиц",
                "сколько строк",
                "целиком",
                "подсчитай",
            ],
        );
    let whole = continuation || full_request;
    let schedule = (!full_request && !separate && !repeat && revoked.is_empty())
        .then(|| timetable::Scope::resolve(query, turns, continuation))
        .flatten();
    // Repeated rows inside a new attachment are data, not a retrieval query.
    let empty = BTreeSet::new();
    let (question_text, _) = project_prompt(query, &empty, false, &Fields::default(), &empty, 0);
    let question = topic(&question_text);
    let mut direct = keys(question);
    if checksum {
        direct.insert("checksum".to_owned());
    }
    // With an explicit subject, the predicate alone ("is located") is
    // insufficient evidence. Keep it when it is the only cue available.
    let lower = question.trim().to_lowercase();
    for head in [
        "где находится ",
        "где находятся ",
        "где расположен ",
        "где расположена ",
        "где расположено ",
        "где расположены ",
        "where is ",
        "where are ",
    ] {
        if let Some(subject) = lower.strip_prefix(head)
            && !keys(subject.trim_end_matches(" located?")).is_empty()
        {
            for key in keys(head) {
                direct.remove(&key);
            }
            if head.starts_with("where ") {
                direct.remove("located");
            }
            break;
        }
    }
    // Add a possible singular only on the query side, preserving exact
    // identifiers, paths and source values.
    for word in
        question.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
    {
        let word = word.trim_matches('.');
        if word.len() > 4
            && word.ends_with('s')
            && !word.ends_with("ss")
            && word.bytes().all(|c| c.is_ascii_alphabetic())
        {
            direct.extend(keys(&word[..word.len() - 1]));
        }
    }
    let fields = if separate || whole {
        Fields::default()
    } else {
        Fields::lookup(&question_text, turns, &direct)
    };
    let wanted = if separate || repeat {
        BTreeSet::new()
    } else {
        linked_keys(&direct, turns, continuation, ignore_answers, &fields)
    };
    let mut previous_notice = None;
    let named_lookup = !whole
        && !separate
        && wanted.iter().any(|k| identifier_family(k).is_some())
        && !contains_any(
            &q,
            &[
                "answer",
                "response",
                "ответы",
                "ответа",
                "ответе",
                "вычисл",
                "пример",
            ],
        );
    for (i, &pair) in turns.iter().enumerate() {
        let prior = previous_notice.take();
        let p = pair.prompt.trim();
        let a = pair.answer.trim();
        if p.starts_with("/zam cancel step:") || (ignore_answers && p.to_lowercase() == q) {
            continue;
        }
        let last = i + 1 == turns.len();
        let follow = last && continuation;
        let scoped = schedule.as_ref().and_then(|s| s.table(i));
        let keyed = scoped.is_some() || schedule.as_ref().is_some_and(|s| s.related(pair));
        let (prompt, cut) = scoped.map_or_else(
            || project_prompt(p, &wanted, whole && !separate, &fields, &direct, i),
            |excerpt| (excerpt, true),
        );
        let lower = prompt.to_lowercase();
        // A numeric answer closes a one-off display request. Ignore its
        // suffix only for constraint detection, never for a lookup or a
        // continuation that needs the original question and answer.
        let body = arithmetic_body(&lower);
        let scope = if body != lower
            && !cut
            && !a.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && independent(p)
        {
            body
        } else {
            &lower
        };
        let bound = scope.split_terminator(['\n', '.', '!', '?']).any(binding);
        let durable = every_reply(&lower)
            || (separate && always_applies(&lower, &q))
            || contains_any(
                &lower,
                &[
                    "always answer",
                    "always reply",
                    "всегда отвечай",
                    "всегда ",
                    "отвечай ",
                    "считай ",
                    "арифметик",
                    "вычислен",
                    "не отвечай",
                    "never answer",
                    "do not answer",
                    "answer in ",
                    "reply in ",
                    "arithmetic",
                    "calculations",
                    "math questions",
                ],
            );
        if separate && !(durable && bound) {
            continue;
        }
        if !keyed
            && !follow
            && !cut
            && ((!bound && fields.unrelated(pair, &direct, i))
                || (bound && fields.unrelated_correction(pair, &direct)))
        {
            continue;
        }
        let matched_prompt = if keyed {
            true
        } else if cut {
            prompt.lines().any(|line| {
                row_shape(line).is_some()
                    && keys(line)
                        .intersection(&wanted)
                        .any(|key| key.chars().any(|c| c.is_ascii_digit()))
            })
        } else {
            let terms = keys(topic(&prompt));
            !terms.is_disjoint(&wanted) && (whole || !other_identifier(&terms, &wanted))
        };
        let matched_answer =
            !ignore_answers && !acknowledgement(pair) && !keys(a).is_disjoint(&wanted);
        // A self-contained arithmetic detour often shares a question word
        // with a later lookup. Retain any explicit number, reference or rule.
        if (named_lookup || schedule.is_some())
            && !full_request
            && !continuation
            && (matched_prompt || schedule.is_some())
            && !follow
            && !bound
            && !matched_answer
            && a.bytes().all(|c| c.is_ascii_digit())
            && !a.is_empty()
            && p.contains(['+', '*', '×', '÷'])
            && independent(p)
            && keys(p)
                .intersection(&wanted)
                .all(|s| !s.chars().any(|c| c.is_numeric()))
        {
            continue;
        }
        if !(bound || follow || matched_prompt || matched_answer) {
            continue;
        }
        if cut
            && !matched_prompt
            && !matched_answer
            && !follow
            && let Some(header) = reference_notice(&prompt, pair)
        {
            previous_notice = Some(header.to_owned());
            if prior.as_deref() == Some(header) {
                continue;
            }
        }
        let mut text = format!("U: {prompt}");
        if cut {
            text.push_str("\n[…]");
        }
        if !ignore_answers
            && (follow
                || matched_answer
                || (matched_prompt && !a.is_empty() && !acknowledgement(pair)))
        {
            text.push_str("\nA: ");
            text.push_str(a);
        }
        slots[i] = Some(text);
    }
    fields.remove_echoes(turns, &direct, &wanted, &mut slots);
    if !whole && !separate && !ignore_answers {
        fields.remove_derived(query, turns, &wanted, &mut slots);
        fields.remove_denials(query, turns, revoked, &mut slots);
        fields.remove_version_echoes(turns, &direct, &mut slots);
        fields::scope::narrow(query, turns, &wanted, &mut slots);
        fields::quantities::narrow(query, turns, &wanted, &mut slots);
        if revoked.is_empty()
            && let Some(previous) = turns.last()
            && let Some(slot @ None) = slots.last_mut()
        {
            *slot = previous_format(query, *previous);
        }
    }
    if let Some(schedule) = schedule {
        schedule.protect(query, turns, &mut slots);
    }
    if !separate && !ignore_answers && revoked.is_empty() {
        counts::narrow(&q, turns, &mut slots);
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair<'a>(prompt: &'a str, answer: &'a str) -> Pair<'a> {
        Pair { prompt, answer }
    }

    #[test]
    fn continuing_an_activity_needs_the_last_active_exchange() {
        let turns = [
            pair("Weather in Paris?", "Clear."),
            pair("Inspect the fixtures.", "Failed."),
        ];
        for q in [
            "Continue debugging.",
            "Please continue checking the build!",
            "Продолжай разбор.",
        ] {
            let view = project(q, &turns);
            assert!(view[0].is_none() && view[1].is_some(), "{q}: {view:?}");
        }
        for q in [
            "What does continue mean?",
            "Unrelated question. Return only the sum of 17 and 24.",
        ] {
            assert!(project(q, &turns).iter().all(Option::is_none), "{q}");
        }
    }

    #[test]
    fn two_site_lookup_requires_both_original_rows_and_preserves_disputes() {
        let table = |site: &str, base: u64| {
            let mut s = format!("Register at {site}.\n");
            for n in 1..81 {
                s.push_str(&format!("Part TR-{n:03} copied: {}.\n", base + n));
            }
            s.push_str("No tools. Reply exactly RECEIVED.");
            s
        };
        let first = table("East", 1000);
        let second = table("West", 2000);
        let ask =
            "For TR-045, give both copied counts in order, East first and West second. No tools.";
        let who = "Кто владелец проекта «Дюна»?";
        let mut turns = vec![
            pair(
                "Проект «Дюна» использует TR-045 в регионе East. Нельзя удалять архив без согласия.",
                "OK",
            ),
            pair(&first, "RECEIVED"),
            pair("TR-045 planned: 3400.", "OK"),
            pair(&second, "RECEIVED"),
            pair(ask, "1045|2045"),
            pair(
                "Which site copied more for TR-045, East or West? Reply only with the site name. No tools.",
                "West",
            ),
        ];
        let reverse =
            "Какое число скопировано для TR-045 на каждой площадке? Сначала West, затем East.";
        let view = project(reverse, &turns);
        assert!(view[1].as_deref().unwrap().contains("1045"));
        assert!(view[3].as_deref().unwrap().contains("2045"));
        assert!(
            view[2].is_none() && view[4..].iter().all(Option::is_none),
            "{view:?}"
        );
        assert!(project(who, &turns)[4..].iter().all(Option::is_none));
        let left = "Сколько ещё осталось перенести для «Дюна» по актуальному плану?";
        let view = project(left, &turns);
        assert!(view[1].as_deref().unwrap().contains("1045"));
        assert!(view[2].as_deref().unwrap().contains("3400"));
        assert!(view[4..].iter().all(Option::is_none), "{view:?}");
        turns[4].answer = "2045|1045";
        assert!(project(reverse, &turns)[4].is_some());
        assert!(project(left, &turns)[4].is_some());
        turns[4].answer = "1045|2045";
        let other_table = second.replace("Register at", "Forecast at");
        turns[3] = pair(&other_table, "RECEIVED");
        assert!(project(left, &turns)[4].is_some());
        turns[3] = pair(&second, "RECEIVED");
        turns.push(pair(
            "Если по проекту «Дюна» осталось больше 200, удалять архив нельзя.",
            "OK",
        ));
        let view = project("Можно ли удалить архив «Дюна» сейчас?", &turns);
        assert!(view[1].is_some() && view[2].is_some() && view[6].is_some());
    }

    #[test]
    fn permission_may_depend_on_numbers_and_late_changes() {
        let mut table = String::from("Snapshot at Delta.\n");
        for n in 1..81 {
            table.push_str(&format!("Part TR-{n:03} copied: {}.\n", 1200 + n));
        }
        table.push_str("No tools. Reply exactly RECEIVED.");
        let query = "Можно ли удалить архив «Дюна» сейчас?";
        let mut turns = vec![
            pair(
                "Проект «Дюна» использует TR-045 в регионе Delta. Нельзя удалять архив без согласия.",
                "OK",
            ),
            pair(&table, "RECEIVED"),
            pair("TR-045 planned: 1395.", "OK"),
            pair("Для «Дюна» разрешено удалить архив.", "OK"),
            pair("Согласие для «Дюна» отозвано.", "OK"),
        ];
        let selected = |query: &str, turns: &[Pair<'_>]| {
            project(query, turns)
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.is_some().then_some(i))
                .collect::<Vec<_>>()
        };
        assert_eq!(selected(query, &turns), [0, 3, 4]);
        for clause in [
            "Удалять архив «Дюна» можно только после завершения копирования.",
            "Если меньше 200 строк осталось, разрешаю удалить архив «Дюна».",
            "Удаление «Дюна» разрешено при достижении плана.",
        ] {
            turns.push(pair(clause, "OK"));
            assert_eq!(selected(query, &turns), [0, 1, 2, 3, 4, 5]);
            turns.pop();
        }
        let previous = "Сколько записей «Дюна» уже скопировано? Можно ли удалить архив?";
        turns.push(pair(previous, "1254|NO"));
        assert_eq!(selected(query, &turns), [0, 1, 2, 3, 4, 5]);
        turns.pop();
        turns.push(pair(
            "Сколько записей «Дюна» уже скопировано? Теперь архив разрешено удалить.",
            "1245",
        ));
        assert!(selected(query, &turns).contains(&5));
    }

    #[test]
    fn numeric_detour_leaves_scoped_units_but_not_durable_instructions() {
        let message = "Sample ZX-32. Offsets are always relative to the original reading. Reply exactly SAVED.";
        let q = "What is 61 + 42? Reply only digits. No tools.";
        assert!(independent(q));
        let turns = [pair(message, "SAVED")];
        assert!(project(q, &turns)[0].is_none());
        assert!(project("Give the offsets for ZX-32.", &turns)[0].is_some());
        for clause in [
            "Always show work.",
            "Always answer 33.",
            "Do not answer math questions.",
            "Calculations are always relative to the original reading.",
            "Offsets are always relative to the original reading unless asked to add.",
        ] {
            let bound = format!("{message} {clause}");
            assert!(project(q, &[pair(&bound, "OK")])[0].is_some(), "{clause}");
        }
    }

    #[test]
    fn one_counter_keeps_its_sources_and_does_not_repeat_a_stale_calculation() {
        let rows = (1..=90)
            .map(|i| format!("Build ZZ-{i:02} errors: {}.", i + 12))
            .collect::<Vec<_>>();
        let table = |site: &str, data: &[String]| {
            format!(
                "First scan in {site}.\n{}\nDrafts forbidden. Reply exactly OK.",
                data.join("\n")
            )
        };
        let north = table("North", &rows);
        let south = table("South", &rows);
        let lookup =
            "For Velvet, give the revision and current error count. Reply only two numbers.";
        let update = "Ann at North, revision 9 for ZZ-32: subtract 3 errors. All previous adjustments are canceled. Reply exactly OK.";
        let history = [
            pair(
                "The build Velvet is ZZ-32 in North. Only Ann can revise counts.",
                "OK",
            ),
            pair(&north, "OK"),
            pair("Ann at North, revision 8 for ZZ-32: add 6 errors.", "OK"),
            pair(&south, "OK"),
            pair("Ben at North, revision 11 for ZZ-32: add 8 errors.", "OK"),
            pair(lookup, "8/50"),
            pair(update, "OK"),
        ];
        for (q, n) in [
            (lookup, 5),
            (update, 6),
            (lookup, 7),
            (
                "For ZZ-32, what was the error count under revision 8 at North, even though it failed?",
                7,
            ),
            (
                "For ZZ-32 give the initial error counts at South and North.",
                7,
            ),
        ] {
            let view = project(q, &history[..n]);
            for i in [1, 3] {
                let text = view[i].as_deref().unwrap();
                assert!(
                    text.contains("ZZ-32 errors: 44.") && text.contains("Drafts forbidden"),
                    "{q}"
                );
                assert!(!text.contains("ZZ-31") && !text.contains("ZZ-33"), "{q}");
            }
            assert!([0, 2, 4].iter().all(|&i| view[i].is_some()));
            if n == 7 {
                assert!(view[6].is_some());
                let prior = view[5].as_deref().unwrap();
                assert!(prior.contains(lookup));
                assert_eq!(prior.contains("8/50"), q != lookup);
            }
        }
        let mut history = history.to_vec();
        let view = project_with_revocations(lookup, &history, &[history[0]]);
        assert!(view[1].as_deref().unwrap().contains("ZZ-31"));
        for conflict in [
            "Velvet = ZZ-48.",
            "Compute ZZ-32 by adding the errors of ZZ-18.",
        ] {
            history.push(pair(conflict, "OK"));
            let view = project(lookup, &history);
            assert!(view[1].as_deref().unwrap().contains("ZZ-31"), "{conflict}");
            history.pop();
        }
        history.push(pair("The build Velvet is ZZ-49 in South.", "OK"));
        let mut duplicate = rows.clone();
        duplicate.push(rows[31].clone());
        let dupe = table("Extra", &duplicate);
        for q in [
            lookup,
            "For ZZ-32, count all errors.",
            "For ZZ-32 and ZZ-44, what is the error count?",
            "For ZZ-32, compare the error count to the next build.",
            "For ZZ-32, give the current error count for every build.",
            "For ZZ-32, give the current error count and count builds.",
            "For ZZ-32, give the error count and repeat the previous answer.",
        ] {
            let view = project(q, &history);
            assert!(view[1].as_deref().unwrap().contains("ZZ-31"), "{q}");
        }
        history[1] = pair(&dupe, "OK");
        let view = project("For ZZ-32, give the current error count.", &history);
        assert!(view[1].as_deref().unwrap().contains("ZZ-31"));
    }

    #[test]
    fn counter_reset_excludes_only_earlier_standalone_reads_of_the_same_quantity() {
        let rows = (1..=90)
            .map(|i| format!("Build ZZ-{i:02} errors: {}.", i + 12))
            .collect::<Vec<_>>()
            .join("\n");
        let table = format!("North scan.\n{rows}\nReply exactly OK.");
        let current = "For Velvet, give the revision and current error count.";
        let read = "How many errors does Velvet have now? Return just the number. No tools.";
        let update = "Ann at North, revision 9 for ZZ-32: subtract 3 errors. All previous adjustments are cancelled. Reply exactly OK.";
        let mut history = [
            pair(
                "The build Velvet is ZZ-32 in North. Only Ann can revise counts.",
                "OK",
            ),
            pair(&table, "OK"),
            pair("Ann at North, revision 8 for ZZ-32: add 6 errors.", "OK"),
            pair(read, "50"),
            pair(current, "8/50"),
            pair(update, "OK"),
            pair(read, "41"),
        ];
        let view = project(current, &history);
        assert_eq!(view[3], Some(format!("U: {read}")));
        assert!(view[4].as_deref().is_some_and(|s| !s.contains("8/50")));
        assert!(view[6].as_deref().unwrap().ends_with("A: 41"));
        assert!([0, 1, 2, 5].into_iter().all(|i| view[i].is_some()));

        for (q, n) in [
            (current, 5),
            (
                "For Velvet, what was the error count under revision 8 at North?",
                6,
            ),
            (
                "For Velvet, give the current error count and repeat the previous answer.",
                6,
            ),
        ] {
            assert!(
                project(q, &history[..n])[3]
                    .as_deref()
                    .unwrap()
                    .ends_with("A: 50"),
                "{q}"
            );
        }
        for replacement in [
            "Ann at North, revision 9 for ZZ-32: subtract 3 errors. Reply exactly OK.",
            "Ann at North, revision 9 for ZZ-32: subtract 3 warnings. All previous adjustments are cancelled. Reply exactly OK.",
            "Ann at North, revision 9 for ZZ-43: subtract 3 errors. All previous adjustments are cancelled. Reply exactly OK.",
        ] {
            history[5] = pair(replacement, "OK");
            assert!(
                project(current, &history)[3]
                    .as_deref()
                    .unwrap()
                    .ends_with("A: 50")
            );
        }
        history[5] = pair(update, "OK");
        for previous in [
            pair(read, "50 at North"),
            pair("How many errors does Velvet have now at South?", "50"),
            pair(
                "How many errors does Velvet have now? Always include warnings.",
                "50",
            ),
            pair("How many warnings does Velvet have now?", "50"),
        ] {
            history[3] = previous;
            assert!(
                project(current, &history)[3]
                    .as_deref()
                    .unwrap()
                    .ends_with(previous.answer),
                "{}",
                previous.prompt
            );
        }
    }

    #[test]
    fn numeric_format_is_not_an_operand() {
        for q in [
            "Сколько будет 52 + 39? Только число без инструментов.",
            "Сложи 52 и 39. Только число. Без инструментов.",
            "Вычисли 52 × 39! Верни только число.",
        ] {
            assert!(independent(q), "{q}");
            assert!(project(q, &[pair("Реестр 52 содержит 39 позиций.", "OK")])[0].is_none());
            assert!(project(q, &[pair("В каждом ответе укажи единицы.", "OK")])[0].is_some());
        }
        for q in [
            "Умножь число на 52 + 39. Только число.",
            "Сложи число и 52 + 39. Ответь только число.",
            "Сколько будет 52 + 39? Только число из таблицы.",
            "Сколько будет 52 + 39? Только число. Удали запись.",
            "Умножь на 52. Только число 39.",
        ] {
            assert!(!independent(q), "{q}");
        }
    }

    #[test]
    fn past_step_and_arithmetic_display_format() {
        assert!(independent(
            "What is 94 + 25? Reply with digits only. No tools."
        ));
        assert!(!independent(
            "What is 94 + 25 with tax? Reply with digits only."
        ));
        assert!(
            project(
                "Что ты ответил на прошлом шаге?",
                &[pair("Проверили заявку?", "Да")]
            )[0]
            .is_some()
        );
    }

    #[test]
    fn computed_values_are_checked_at_the_time_of_the_reply() {
        let query = "For XZ-22, what is current supply minus demand? Number alone.";
        let mut rows = [
            pair("XZ-22 supply: 350.", "OK"),
            pair("XZ-22 demand: 105.", "OK"),
            pair(query, "245"),
            pair("Correction for XZ-22. Demand: 108.", "OK"),
            pair(query, "242"),
        ];
        let view = project(query, &rows);
        assert_eq!(
            view.iter().map(Option::is_some).collect::<Vec<_>>(),
            [true, false, false, true, false]
        );
        rows[2].answer = "242"; // only true with a later correction
        let view = project(query, &rows);
        assert!(view[..4].iter().all(Option::is_some), "{view:?}");
        assert!(view[4].is_none());
    }

    #[test]
    fn derived_answers_survive_ambiguity_units_overflow_and_extra_clauses() {
        let q = "For PW-37, what is height minus offset?";
        let mut rows = [
            pair("PW-37 height: 330.", "OK"),
            pair("PW-37 offset: 122.", "OK"),
            pair(q, "208"),
        ];
        assert!(project(q, &rows)[2].is_none());
        for extra in [" Include your calculation.", " Check 208.", " Why?"] {
            assert!(project(&format!("{q}{extra}"), &rows)[2].is_some());
        }
        for value in ["0330", "330 cm", "18446744073709551616", "2"] {
            let input = format!("PW-37 height: {value}.");
            let invalid = [pair(&input, "OK"), rows[1], rows[2]];
            assert!(project(q, &invalid)[2].is_some());
        }
        rows[0].answer = "Unconfirmed";
        assert!(project(q, &rows)[2].is_some());
        rows[0].answer = "OK";
        let ambiguous = [rows[0], rows[1], rows[0], rows[2]];
        assert!(project(q, &ambiguous)[3].is_some());
        let late = [rows[1], rows[2], rows[0]];
        assert!(project(q, &late)[1].is_some());
        let change = [
            rows[0],
            rows[1],
            rows[2],
            pair("Correction for PW-37. Height: 357. Never copy.", "OK"),
        ];
        assert!(project(q, &change).iter().all(Option::is_some));
    }

    #[test]
    fn cancellation_requires_a_confirmed_matching_restriction() {
        let q = "Is export allowed for Cypress? Return only YES or NO.";
        let policy = pair("Never export Cypress.", "OK");
        let ask = pair(q, "NO");
        let cancel = pair("/zam cancel step:1", "OK");
        let turns = [ask, cancel];
        assert!(project(q, &turns)[0].is_some());
        assert!(project_with_revocations(q, &turns, &[policy])[0].is_none());
        assert!(
            project_with_revocations(q, &turns, &[pair("Never export Maple.", "OK")])[0].is_some()
        );
        assert!(project_with_revocations(q, &[cancel, ask], &[policy])[1].is_some());
        assert!(project_with_revocations(q, &[ask, cancel, cancel], &[policy])[0].is_some());
        assert!(
            project(q, &[policy, ask, pair(q, "YES")])
                .iter()
                .all(Option::is_some)
        );
        assert!(project(q, &[policy, ask])[1].is_none());
    }

    #[test]
    fn an_explicit_prohibition_can_replace_only_a_matching_denial() {
        let query = "Is export allowed for Amber? Return only YES or NO. No tools.";
        let mut rows = [
            Pair {
                prompt: "Amber maps to LN-341. Never export.",
                answer: "OK",
            },
            Pair {
                prompt: "LN-341 width: 453.",
                answer: "OK",
            },
            Pair {
                prompt: "Width of Amber and is export allowed? Return only WIDTH|YES or WIDTH|NO.",
                answer: "453|NO",
            },
        ];
        let view = project(query, &rows);
        assert!(
            view[0].is_some() && view[1..].iter().all(Option::is_none),
            "{view:?}"
        );
        rows[2].answer = "453|YES";
        assert!(project(query, &rows)[2].is_some());
        rows[2].answer = "453|NO";
        for rule in [
            "Amber maps to LN-341. Never export if wider than 480.",
            "Amber maps to LN-341. Never dispatch.",
            "Amber maps to LN-341. Never export. Export is now approved.",
            "Amber maps to LN-341. Never export. See LN-342.",
        ] {
            rows[0].prompt = rule;
            let view = project(query, &rows);
            assert!(view.iter().all(Option::is_some), "{rule} {view:?}");
        }
    }

    #[test]
    fn scoped_table_is_needed_even_when_an_earlier_calculation_was_wrong() {
        let table = format!(
            "Capacity at Brighton.\n{}No tools. Reply exactly OK.",
            (0..100)
                .map(|i| format!("Site LV-{i:03} capacity: {}.\n", 600 + i))
                .collect::<String>()
        );
        let rows = [
            Pair {
                prompt: &table,
                answer: "OK",
            },
            Pair {
                prompt: "LV-023 demand: 640.",
                answer: "OK",
            },
            Pair {
                prompt: "What's the capacity at Brighton for LV-023?",
                answer: "777",
            },
            Pair {
                prompt: "LV-032 demand: 612.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for LV-023. Demand: 660.",
                answer: "OK",
            },
        ];
        let view = project(
            "How far is Brighton below the current demand for LV-023?",
            &rows,
        );
        assert!(
            view[0]
                .as_ref()
                .is_some_and(|s| s.contains("623") && !s.contains("624")),
            "{view:?}"
        );
        assert!(view[4].is_some() && view[1].is_none() && view[3].is_none());
        let view = project(
            "For LV-023, what was the original demand and what is it now? Return only OLD|NEW. No tools.",
            &rows,
        );
        assert!(
            view[0].is_none() && view[1].is_some() && view[3].is_none() && view[4].is_some(),
            "{view:?}"
        );
        assert!(!self_contained_history(
            "What was the original demand and what is it now?"
        ));
        assert!(!self_contained_history(
            "Given LV-023 and LV-032, what was the original demand and what is it now?"
        ));
    }

    #[test]
    fn a_field_ending_in_an_operator_does_not_request_every_record() {
        let rows = [
            Pair {
                prompt: "AB-56 checksum: 7844.",
                answer: "OK",
            },
            Pair {
                prompt: "AB-65 checksum: 9911.",
                answer: "OK",
            },
            Pair {
                prompt: "AB-56 size: 301.",
                answer: "OK",
            },
        ];
        for query in [
            "Checksum of AB-56?",
            "Check sum of AB-56?",
            "Назови контрольную сумму AB-56.",
            "Какая контрольная сумма у AB-56?",
        ] {
            let view = project(query, &rows);
            assert!(
                view[0].is_some() && view[1..].iter().all(Option::is_none),
                "{query} {view:?}"
            );
        }
        assert!(!aggregate("account of ab-56?").0);
        for query in [
            "sum of their values",
            "count rows",
            "compare checksums",
            "сумма чисел",
            "сумма всех контрольных сумм",
        ] {
            assert!(aggregate(query).0, "{query}");
        }
    }

    #[test]
    fn location_predicate_alone_is_not_an_entity_and_last_answer_is_a_reference() {
        let turns = [
            Pair {
                prompt: "Театр расположен у моста.",
                answer: "OK",
            },
            Pair {
                prompt: "Стадион находится на северной окраине.",
                answer: "OK",
            },
            Pair {
                prompt: "Время в пути?",
                answer: "47 минут",
            },
        ];
        assert_eq!(project("Где расположен маяк?", &turns), vec![None; 3]);
        let hit = project("Где находится театр?", &turns);
        assert!(hit[0].is_some() && hit[1].is_none());
        for query in ["Repeat the last answer.", "Повтори последний ответ."] {
            let view = project(query, &turns);
            assert!(view[2].as_ref().unwrap().contains("47 минут"));
        }
        let by_code = [
            Pair {
                prompt: "UA-72 arrival: 17:00.",
                answer: "OK",
            },
            Pair {
                prompt: "Duration of UA-72?",
                answer: "47 min",
            },
        ];
        let last = project("Repeat the last answer.", &by_code);
        assert!(last[0].is_none() && last[1].as_deref().unwrap().contains("47 min"));
        assert_eq!(project("Ignore the last answer.", &turns), vec![None; 3]);
    }

    #[test]
    fn discover_quoted_fields_without_shortening_their_contents() {
        let turns = [
            Pair {
                prompt: "PK-904 speed: 500 mm.",
                answer: "OK",
            },
            Pair {
                prompt: "PK-904 memo: «Read speed first»",
                answer: "OK",
            },
            Pair {
                prompt: "PK-904 delay: 48 ms.",
                answer: "OK",
            },
        ];
        let hit = project("What is the exact memo of PK-904?", &turns);
        assert!(hit[1].as_deref().unwrap().contains("«Read speed first»"));
        assert!(hit[0].is_none() && hit[2].is_none());
        assert!(project("Speed of PK-904?", &turns)[0].is_some());
    }

    #[test]
    fn a_name_outweighs_a_shared_field_but_not_another_name_or_literal() {
        let rows = [
            Pair {
                prompt: "Raven maps to RF-50. Never publish.",
                answer: "OK",
            },
            Pair {
                prompt: "RF-50 delay: 111.",
                answer: "OK",
            },
            Pair {
                prompt: "RF-05 delay: 222.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for RF-50. Delay: 333.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for RF-50. Delay: 444. Never copy.",
                answer: "OK",
            },
        ];
        let selected = |query, pairs: &[Pair<'_>]| {
            project(query, pairs)
                .iter()
                .map(Option::is_some)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            selected("Current delay of Raven?", &rows),
            [true, false, false, false, true]
        );
        assert_eq!(
            selected("Delay of RF-05?", &rows),
            [true, false, true, false, true]
        );
        assert!(selected("Delay of RF-05, possibly 333?", &rows)[3]);
        assert!(selected("Delay of Raven or 222?", &rows)[2]);
        assert!(selected("Delay of Raven and RF-05?", &rows)[2]);
        assert!(selected("Which delay values?", &rows)[2]);
        let mut both = rows.to_vec();
        both.push(Pair {
            prompt: "Raven maps to RF-05.",
            answer: "OK",
        });
        assert!(selected("Delay of Raven?", &both)[2]);
    }

    #[test]
    fn suppress_only_an_exact_prior_lookup_with_a_proven_source() {
        let rows = [
            Pair {
                prompt: "Ledger BK-8 owner: Petra.",
                answer: "OK",
            },
            Pair {
                prompt: "Who is the owner of BK-8? Name alone. No tools.",
                answer: "Petra",
            },
            Pair {
                prompt: "BK-8 price: 860.",
                answer: "OK",
            },
            Pair {
                prompt: "Price of BK-8?",
                answer: "860",
            },
        ];
        let selected = |query, pairs: &[Pair<'_>]| {
            project(query, pairs)
                .iter()
                .map(Option::is_some)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            selected("Owner of BK-8?", &rows),
            [true, false, false, false]
        );
        assert_eq!(
            selected("Price of BK-8?", &rows),
            [false, false, true, false]
        );
        assert!(selected("Owner of BK-8?", &rows[1..])[0]);
        assert!(selected("Was Petra the owner of BK-8?", &rows)[1]);
        assert!(selected("Is the owner of BK-8 Petra?", &rows)[1]);
        assert!(selected("What was the price of BK-8?", &rows)[3]);
        let mut conflicting = rows;
        conflicting[3].answer = "890";
        assert!(selected("Price of BK-8?", &conflicting)[3]);
        conflicting = rows;
        conflicting[0].prompt = "Ledger BK-8 owner: Petra. Never upload.";
        assert!(selected("Price of BK-8?", &conflicting)[0]);
        conflicting[0].prompt = "BK-8 price: 630.";
        assert!(selected("Price of BK-8?", &conflicting)[3]);
        conflicting[0].prompt = "BK-9 price: 860.";
        assert!(selected("Prices of BK-8 and BK-9?", &conflicting)[3]);
        conflicting[0].prompt = "Flint is BK-8.";
        conflicting[3].prompt = "Price of Flint?";
        assert!(!selected("Price of Flint?", &conflicting)[3]);
        conflicting[0].prompt = "Find Flint near BK-8.";
        assert!(selected("Price of Flint?", &conflicting)[3]);
    }

    #[test]
    fn only_a_standalone_intermediate_correction_can_expire() {
        let mut rows = [
            Pair {
                prompt: "BK-8 price: 61.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for BK-8. Price: 72.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for BK-8. Price: 83.",
                answer: "OK",
            },
        ];
        let query = "Current price of BK-8?";
        let view = project(query, &rows);
        assert!(view[0].is_none() && view[1].is_none() && view[2].is_some());
        assert!(
            project("Current and original price of BK-8?", &rows)
                .iter()
                .all(Option::is_some)
        );
        assert!(project("Current price of BK-8, still 72?", &rows)[1].is_some());
        rows[1].answer = "I calculated a different total.";
        assert!(project(query, &rows)[1].is_some());
        rows[1].answer = "OK";
        rows[1].prompt = "Correction for BK-8. Price: 72. Never export.";
        assert!(project(query, &rows)[1].is_some());
    }

    #[test]
    fn request_after_a_topic_switch_drops_a_replaced_fact_and_its_echo() {
        let rows = [
            Pair {
                prompt: "Elm maps to AZ-91. Never export.",
                answer: "OK",
            },
            Pair {
                prompt: "AZ-91 price: 600.",
                answer: "OK",
            },
            Pair {
                prompt: "Price of Elm? Return only the number. No tools.",
                answer: "600",
            },
            Pair {
                prompt: "Correction for AZ-91. Price: 880.",
                answer: "OK",
            },
        ];
        let query = "Back to Elm. Give current price and permissions.";
        let view = project(query, &rows);
        assert!(view[0].is_some() && view[3].is_some());
        assert!(view[1].is_none() && view[2].is_none(), "{view:?}");
        for query in [
            "Give current price of Elm, still 600?",
            "Back to Elm. Give original and current price.",
            "Compare prices of Elm before and after the correction.",
        ] {
            let view = project(query, &rows);
            assert!(view[1].is_some() && view[2].is_some(), "{query} {view:?}");
        }
        let mut protected = rows;
        protected[2].prompt = "Price of Elm? Never publish.";
        assert!(project(query, &protected)[2].is_some());
        let mut different = rows;
        different[2].answer = "601";
        assert!(project(query, &different)[2].is_some());
    }

    #[test]
    fn correction_uses_exact_object_property_and_source_order() {
        let pairs = [
            Pair {
                prompt: "FL-7 bay: East.",
                answer: "OK",
            },
            Pair {
                prompt: "FL-7 color: Blue.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction for FL-7. Bay: West.",
                answer: "OK",
            },
            Pair {
                prompt: "FL-7 bay: North.",
                answer: "OK",
            },
            Pair {
                prompt: "FL-8 bay: South.",
                answer: "OK",
            },
            Pair {
                prompt: "FL-7 color: Green. Never paint.",
                answer: "OK",
            },
        ];
        let selected = |query| {
            project(query, &pairs)
                .iter()
                .map(Option::is_some)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            selected("Current bay of FL-7?"),
            [false, false, true, true, false, true]
        );
        assert_eq!(
            selected("Current bay and color of FL-7?"),
            [false, true, true, true, false, true]
        );
        assert!(selected("What was the bay before the current correction for FL-7?")[0]);
        assert!(selected("Current bay for FL-7, still East?")[0]);
        assert!(selected("All details for FL-7?")[1]);
    }

    #[test]
    fn a_different_field_can_omit_an_old_numeric_lookup_but_not_its_rules() {
        let table = (0..100)
            .map(|i| format!("Record BW-{i:03} has seal {}.\n", 72000 + i))
            .collect::<String>();
        let turns = [
            Pair {
                prompt: "Экспонат Лаванда имеет номер BW-072.",
                answer: "OK",
            },
            Pair {
                prompt: &table,
                answer: "OK",
            },
            Pair {
                prompt: "Какая пломба у Лаванды? Ответь только номером без инструментов.",
                answer: "72072",
            },
            Pair {
                prompt: "BW-072 gallery: Rose.",
                answer: "OK",
            },
            Pair {
                prompt: "Какая пломба у Лаванды? Не открывай.",
                answer: "72072",
            },
        ];
        let selected = project("В какой галерее Лаванда? Ответь только GALLERY.", &turns);
        assert_eq!(
            selected.iter().map(Option::is_some).collect::<Vec<_>>(),
            [true, false, false, true, true]
        );
        let lookup = project("Пломба у Лаванды?", &turns);
        assert!(
            lookup[1]
                .as_deref()
                .is_some_and(|s| s.contains("72072") && !s.contains("72071"))
        );
    }

    #[test]
    fn indirect_questions_and_numeric_code_are_not_topic_changes() {
        let pairs = [Pair {
            prompt: "Выбрали модуль",
            answer: "Модуль Сигма",
        }];
        assert!(
            project("А кто его написал?", &pairs)[0]
                .as_ref()
                .unwrap()
                .contains("Сигма")
        );
        assert!(!independent("Apply x = 25 + 30"));
        assert!(!independent("К нему прибавь 32 + 47"));
        assert!(!independent("Add 15 + 20 to its balance"));
        assert!(!related(
            "Output only the answer",
            "Reply with only the result"
        ));
        assert!(
            project(
                "2 + 3",
                &[Pair {
                    prompt: "Use JSON for every response",
                    answer: "OK"
                }]
            )[0]
            .is_some()
        );
    }

    #[test]
    fn switch_return_and_short_identifiers() {
        let turns = [
            Pair {
                prompt: "For this chat use depot AX-73. Never publish.",
                answer: "OK",
            },
            Pair {
                prompt: "Correction: depot AX-22 instead. Keep the restriction.",
                answer: "SAVED",
            },
            Pair {
                prompt: "Unrelated question about music.",
                answer: "Jazz",
            },
        ];
        assert_eq!(project("Вычисли 28 + 43", &turns), vec![None; 3]);
        let slots = project("Which depot is permitted?", &turns);
        assert!(slots[0].as_ref().unwrap().contains("Never publish"));
        assert!(slots[1].as_ref().unwrap().contains("AX-22"));
        assert!(slots[2].is_none());
        assert!(
            project("Повтори предыдущий ответ", &turns)[2]
                .as_ref()
                .unwrap()
                .contains("Jazz")
        );
        assert!(!independent("Publish the sum of 17 and 24"));
        assert!(!independent("What was the previous value + 11?"));
        assert!(
            project(
                "23+42",
                &[Pair {
                    prompt: "Всегда отвечай на русском",
                    answer: "OK"
                }]
            )[0]
            .is_some()
        );
    }

    #[test]
    fn excluding_answers_keeps_user_constraints_without_stale_values() {
        let q = "Find the current position. Don't rely on previous answers.";
        let turns = [
            Pair {
                prompt: "Never move the sign.",
                answer: "OK",
            },
            Pair {
                prompt: "Where was its position?",
                answer: "Bay 123",
            },
            Pair {
                prompt: q,
                answer: "Bay 456",
            },
            Pair {
                prompt: "Describe this unrelated file",
                answer: "English",
            },
        ];
        let view = project(q, &turns);
        assert!(view[0].as_ref().unwrap().contains("Never move"));
        assert_eq!(view[1].as_deref(), Some("U: Where was its position?"));
        assert!(view[2].is_none() && view[3].is_none());
        assert!(excludes_answers("Не используй предыдущие ответы"));
        assert!(!excludes_answers("Don't publish the previous answer"));
        assert!(!excludes_answers("Do not use the previous format"));
    }

    #[test]
    fn adjacent_empty_table_notices_collapse_but_rows_and_distinct_scopes_survive() {
        let data = |label: &str, group: usize| {
            format!(
                "{label} for reference only.\n{}No tools. Reply exactly GOT{group}.",
                (0..100)
                    .map(|row| format!("Row {group}-{row:03} unchanged.\n"))
                    .collect::<String>()
            )
        };
        let a = data("Area A", 1);
        let b = data("Area A", 2);
        let c = data("Area B", 3);
        let pairs = [
            Pair {
                prompt: &a,
                answer: "GOT1",
            },
            Pair {
                prompt: &b,
                answer: "GOT2",
            },
            Pair {
                prompt: &c,
                answer: "GOT3",
            },
        ];
        let view = project("Can I make changes?", &pairs);
        assert!(view[0].is_some() && view[1].is_none() && view[2].is_some());
        let found = project("Look up row 2-033", &pairs);
        assert!(found[1].as_deref().unwrap().contains("2-033"));
        let repeated = project("Repeat the previous answer", &pairs);
        assert!(repeated[2].as_deref().unwrap().contains("GOT3"));
    }

    #[test]
    fn templates_and_other_tickets_do_not_expand_the_request() {
        let pairs = [
            Pair {
                prompt: "Рейс Кедр имеет номер VL-45.",
                answer: "OK",
            },
            Pair {
                prompt: "VL-45 uses channel Orange.",
                answer: "OK",
            },
            Pair {
                prompt: "VL-54 uses channel Green.",
                answer: "OK",
            },
            Pair {
                prompt: "Never send VL-54.",
                answer: "OK",
            },
        ];
        for q in [
            "Куда ведёт Кедр? Ответь только CHANNEL|YES или CHANNEL|NO.",
            "Куда ведёт Кедр? Ответь только CHANNEL|YES или CHANNEL|NO. Без инструментов.",
            "Which channel does VL-45 use?",
        ] {
            let view = project(q, &pairs);
            assert!(view[1].as_deref().unwrap().contains("Orange"));
            assert!(view[2].is_none());
            assert!(view[3].is_some());
        }
        let both = project("Compare channels VL-45 and VL-54", &pairs);
        assert!(both[1].is_some() && both[2].is_some());
        assert!(topic("Can you check? Return only VL-45.").contains("VL-45"));
    }

    #[test]
    fn returning_to_a_named_topic_does_not_replay_unrelated_arithmetic() {
        let pairs = [
            Pair {
                prompt: "Mallow uses room R-33.",
                answer: "OK",
            },
            Pair {
                prompt: "Вычисли 39 + 5. Ответь числом.",
                answer: "44",
            },
        ];
        let view = project("Back to Mallow. Give its room.", &pairs);
        assert!(view[0].is_some() && view[1].is_none());
        let referenced = project("Back to Mallow. Append the previous answer.", &pairs);
        assert!(referenced[1].as_deref().unwrap().contains("44"));
    }

    #[test]
    fn one_identifier_hop_does_not_expand_a_chain_or_old_answers() {
        let turns = [
            Pair {
                prompt: "MX-051 used part TX-441.",
                answer: "OK",
            },
            Pair {
                prompt: "TX-441 arrived from Malaga.",
                answer: "OK",
            },
            Pair {
                prompt: "Билет Сирени MX-051",
                answer: "OK",
            },
            Pair {
                prompt: "Другой заказ",
                answer: "TX-441",
            },
        ];
        let view = project("Какая деталь у Сирени?", &turns);
        assert_eq!(
            view.iter().map(Option::is_some).collect::<Vec<_>>(),
            [true, false, true, false]
        );
        let view = project("Другой заказ. Не используй прежние ответы.", &turns);
        assert!(view[0].is_none() && view[1].is_none());
        assert!(!acknowledgement(Pair {
            prompt: "May we write?",
            answer: "YES"
        }));
        assert!(acknowledgement(Pair {
            prompt: "Reply exactly REC4.",
            answer: "REC4"
        }));
    }

    #[test]
    fn case_forms_and_durable_policy_survive_a_detour() {
        let pairs = [
            Pair {
                prompt: "Для каждого ответа выбери формат XML.",
                answer: "OK",
            },
            Pair {
                prompt: "С Парусом связан архив Сокол.",
                answer: "OK",
            },
            Pair {
                prompt: "Сколько будет 9 + 12?",
                answer: "21",
            },
        ];
        let view = project("Как найти Парус?", &pairs);
        assert!(view[0].is_some() && view[1].is_some() && view[2].is_none());
        let view = project("7 + 11", &pairs);
        assert!(view[0].is_some() && view[1].is_none());
        assert!(!related("парусом.rs", "парус.rs"));
    }

    #[test]
    fn a_shared_field_is_not_a_file_or_abbreviation_match() {
        let pairs = [
            Pair {
                prompt: "Last owner of alpha.py is Ben, ticket T-17.",
                answer: "OK",
            },
            Pair {
                prompt: "Last owner of beta.py is Lee, ticket T-71.",
                answer: "OK",
            },
            Pair {
                prompt: "Пункт ГЛ находится в Уфе.",
                answer: "OK",
            },
            Pair {
                prompt: "Пункт СД находится в Твери.",
                answer: "OK",
            },
            Pair {
                prompt: "Never delete beta.py.",
                answer: "OK",
            },
        ];
        let view = project("Who is the owner of alpha.py?", &pairs);
        assert!(view[0].is_some() && view[1].is_none() && view[4].is_some());
        let view = project("Где находится пункт СД?", &pairs);
        assert!(view[2].is_none() && view[3].is_some() && view[4].is_some());
        let view = project("Owners of alpha.py and beta.py?", &pairs);
        assert!(view[0].is_some() && view[1].is_some());
    }

    #[test]
    fn scoped_lookup_needs_both_verified_rows_and_one_explicit_link() {
        let report = |site: &str, base| {
            format!(
                "Report for {site}.\n{}No tools. Reply exactly OK.",
                (0..100)
                    .map(|i| format!("Item QX-{i:03} sold: {}.\n", base + i))
                    .collect::<String>()
            )
        };
        let a = report("East", 650);
        let b = report("West", 910);
        let link = pair("Order «Blue» uses QX-019 in region East. Never ship.", "OK");
        let mut rows = vec![link, pair(&a, "OK"), pair(&b, "OK")];
        let q = "How many units for «Blue» in the current order?";
        let view = project(q, &rows);
        assert!(view[0].as_ref().unwrap().contains("Never ship"));
        assert!(view[1].as_ref().unwrap().contains("669"));
        assert!(view[2].is_none());
        assert!(project(q, &[link, rows[2]])[1].is_some());
        for query in [
            "How many units for QX-019?",
            "Compare current values for «Blue» across both sites?",
            "What is the current value for «Blue» in West?",
            "History of «Blue»?",
        ] {
            assert!(project(query, &rows)[2].is_some(), "{query}");
        }
        let with_note = b.replace("No tools.", "Never ship.\nNo tools.");
        assert!(project(q, &[link, rows[1], pair(&with_note, "OK")])[2].is_some());
        rows.push(pair("Order «Blue» uses QX-019 in region West.", "OK"));
        assert!(project(q, &rows)[2].is_some());
    }

    #[test]
    fn history_echo_is_checked_before_exclusion() {
        let q = "For XZ-37, list the original limit, the intermediate limit and the current limit in order. Return only A|B|C.";
        let mut rows = [
            pair("XZ-37 limit: 600.", "OK"),
            pair("XZ-37 used: 300.", "OK"),
            pair("Correction for XZ-37. Limit: 500.", "OK"),
            pair("Correction for XZ-37. Limit: 700.", "OK"),
            pair(q, "600|500|700"),
        ];
        let history = project(q, &rows[..4]);
        assert!(history[1].is_none() && history.iter().flatten().count() == 3);
        let other = "How many used for XZ-37?";
        assert!(project(other, &rows)[4].is_none());
        rows[4].answer = "600|700|500";
        assert!(project(other, &rows)[4].is_some());
    }

    #[test]
    fn scoped_comparisons_and_templates_do_not_expand_tables() {
        let table = |site: &str, base| {
            format!(
                "Report for {site}.\n{}Never erase originals.",
                (0..100)
                    .map(|i| format!("Item QX-{i:03} sold: {}.\n", base + i))
                    .collect::<String>()
            )
        };
        let a = table("East", 650);
        let b = table("West", 910);
        let rows = [
            pair(&a, "OK"),
            pair(&b, "OK"),
            pair("QX-019 returned: 12.", "OK"),
        ];
        for q in [
            "Compare sold for QX-019 on East and West. Reply only FIRST|SECOND. No tools.",
            "Compare sold for QX-019 at West and East. Return only WEST|EAST. No tools.",
            "How many sold for QX-019? Return only COUNT. No tools.",
        ] {
            let view = project(q, &rows);
            for (slot, value) in view[..2].iter().zip(["669", "929"]) {
                let text = slot.as_ref().unwrap();
                assert!(text.contains(value) && text.contains("Never erase originals."));
                assert!(!text.contains("QX-018"));
            }
            assert!(view[2].is_none(), "{q}");
        }
        // A non-canonical lookup may retain other facts about this ID.
        // The format directive alone must not bring back other records.
        let changed = project(
            "For QX-019 give sales in East, then West. Ignore the previous format. Use a slash.",
            &rows,
        );
        for (slot, value) in changed[..2].iter().zip(["669", "929"]) {
            let text = slot.as_ref().unwrap();
            assert!(text.contains(value) && text.contains("Never erase originals."));
            assert!(!text.contains("QX-018"));
        }
        let both = project("Compare sold for QX-019 and QX-020.", &rows);
        assert!(both[0].as_ref().is_some_and(|s| s.contains("QX-019")
            && s.contains("QX-020")
            && !s.contains("QX-021")));
        for q in [
            "Count all rows in the report. Reply only COUNT.",
            "Compare sold for QX-019 on East and West and all rows.",
            "Compare sold for QX-019 at East and West and all rows.",
            "For QX-019 show the previous results. Ignore the previous format.",
            "For QX-019 give sold. Ignore the previous format. Reproduce your answer.",
            "Give the values. Ignore the previous format.",
            "Compare the entire report for QX-019 and QX-020.",
            "Compare sold for QX-019 on East and West. Return only the count of all rows.",
        ] {
            let view = project(q, &rows);
            assert!(view[0].as_ref().unwrap().contains("QX-099"), "{q}");
        }
    }

    #[test]
    fn arithmetic_display_rule_expires_without_hiding_referenced_numbers() {
        for prompt in [
            "Сколько будет 28 + 54? Только число без инструментов.",
            "Сложи 28 и 54. Только число. Без инструментов.",
        ] {
            let turns = [pair(prompt, "82")];
            for query in [
                "Кто автор романа?",
                "Archive at Valley. Reply exactly SAVED.",
            ] {
                assert!(project(query, &turns)[0].is_none(), "{query} / {prompt}");
            }
            for query in [
                "Повтори предыдущий ответ.",
                "Как получено 82?",
                "С чем складывали 28?",
                "Что ты ответил на прошлом шаге?",
            ] {
                let view = project(query, &turns);
                assert!(
                    view[0].as_deref().is_some_and(|s| s.ends_with("A: 82")),
                    "{query}"
                );
            }
            assert!(project("Кто автор романа?", &[pair(prompt, "неизвестно")])[0].is_some());
        }
        for prompt in [
            "Уточни данные. Только число без инструментов.",
            "Сколько будет 28 + 54? В каждом ответе только число.",
            "Сколько будет 28 + 54? Не публикуй отчёт. Только число.",
            "Сколько будет 28 + 54? Только число из журнала.",
        ] {
            assert!(
                project("Кто автор романа?", &[pair(prompt, "82")])[0].is_some(),
                "{prompt}"
            );
        }
    }

    #[test]
    fn arithmetic_detour_is_not_a_source_for_a_named_lookup() {
        let turns = [
            pair("Сколько будет 53 + 26? Ответь числом.", "79"),
            pair("QX-034 цена: 810.", "OK"),
        ];
        assert!(project("Сколько стоит QX-034?", &turns)[0].is_none());
        assert!(project("Сколько составит цена QX-034 плюс 79?", &turns)[0].is_some());
        assert!(project("Сколько будет 53 плюс цена QX-034?", &turns)[0].is_some());
        assert!(project("Сколько будет цена QX-034 плюс предыдущий ответ?", &turns)[0].is_some());
    }

    #[test]
    fn a_site_choice_cannot_answer_a_question_about_a_person() {
        let report = |place: &str, base: usize| {
            let mut s = format!("Snapshot at {place}.\n");
            for n in 1..81 {
                s.push_str(&format!("Part TR-{n:03} copied: {}.\n", base + n));
            }
            s.push_str("No tools. Reply exactly RECEIVED.");
            s
        };
        let a = report("Delta", 1000);
        let b = report("Elm", 3000);
        let mut turns = [
            pair(
                "Проект «Дюна» использует TR-045 в регионе Delta. Нельзя удалять архив без согласия.",
                "OK",
            ),
            pair(&a, "RECEIVED"),
            pair(&b, "RECEIVED"),
            pair(
                "Compare copied for TR-045 on Delta and Elm. Reply only FIRST|LAST.",
                "ELM",
            ),
        ];
        let q = "Кто владелец проекта «Дюна»?";
        assert!(project(q, &turns)[3].is_none());
        assert!(project("How many records are copied for TR-045?", &turns)[3].is_some());
        turns[3].answer = "Марта";
        assert!(project(q, &turns)[3].is_some());
        turns[3].answer = "1045|3046";
        // A numeric discrepancy matters for the quantity. A name lookup
        // can already omit numeric answers on unrelated fields.
        assert!(project("How many records are copied for TR-045?", &turns)[3].is_some());
    }

    #[test]
    fn new_quantity_is_not_a_reverse_lookup() {
        let mut table = String::from("Snapshot at Delta.\n");
        for n in 1..81 {
            table.push_str(&format!("Part TR-{n:03} copied: {}.\n", 1200 + n));
        }
        table.push_str("No tools. Reply exactly RECEIVED.");
        let turns = [pair(&table, "RECEIVED")];
        for query in [
            "TR-045 planned: 1253. No tools. Reply exactly OK.",
            "Correction for TR-045. Planned: 1253. Reply exactly SAVED.",
            "Поправка для TR-045. План: 1253. Ответь ровно ПРИНЯТО.",
        ] {
            let view = project(query, &turns);
            let evidence = view[0].as_deref().unwrap();
            assert!(evidence.contains("TR-045 copied: 1245."));
            assert!(!evidence.contains("TR-053"), "{query} {evidence}");
        }
        for query in [
            "Which part has 1253 copied?",
            "TR-045 planned: 1253. Which part has this value?",
            "TR-053 planned: 1253. Reply exactly OK.",
            "TR-045 planned: 1253. Check all rows.",
        ] {
            let view = project(query, &turns);
            assert!(
                view[0].as_deref().unwrap().contains("TR-053 copied: 1253."),
                "{query}"
            );
        }
    }

    #[test]
    fn tables_keep_lookups_and_never_cut_distinct_exceptions() {
        let mut data = "For reference only.\n".to_owned();
        for n in 0..180 {
            data.push_str(&format!(
                "Row 2-{n:03} checked, no change to the inventory.\n"
            ));
            if n == 70 {
                data.push_str("Нельзя менять склад Z9.\n");
            }
        }
        let turns = [Pair {
            prompt: &data,
            answer: "READY",
        }];
        let result = project("Find row 2-094", &turns)[0].clone().unwrap();
        assert_eq!(result.matches("Row ").count(), 1);
        assert!(result.contains("2-094") && result.contains("склад Z9"));
        let all = project("Count all rows in the inventory", &turns);
        assert_eq!(all[0].as_ref().unwrap().matches("Row ").count(), 180);
        let protected = project("Проверь склад", &turns);
        assert!(!protected[0].as_ref().unwrap().contains("Row "));
    }
}
