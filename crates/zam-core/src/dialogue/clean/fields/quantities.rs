//! Quantitative records belong to a subject, but don't establish who owns
//! it or who gave permission. Only discard proven numeric history. Preserve
//! the user's binding, grants, revocations and any disputed calculations.
use super::{
    Pair, acknowledgement, contains_any, correction, fact, field, field_comparison,
    identifier_family, scope, topic, version_list,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
enum Request {
    Authority,
    Sites,
    Progress,
    Audit,
    Remaining,
}

fn request(query: &str) -> Option<Request> {
    let q = query.to_lowercase();
    if q.contains([';', ':', '\n'])
        || q.chars().any(|c| c.is_numeric())
        || contains_any(
            &q,
            &[
                "раньше",
                "предыдущ",
                "истори",
                "изменен",
                "исправ",
                "почему",
                "объясни",
                "сравни",
                "по ответ",
                "было",
                "сказал",
                "покажи",
                "если осталось",
                "после ",
            ],
        )
    {
        return None;
    }
    let head = q.split(['?', '.']).next()?;
    let owner = contains_any(head, &["владелец", "владельца"]);
    let permission = contains_any(head, &["разрешен", "разрешён", "можно ли"]);
    if (owner || permission)
        && q.matches('?').count() <= 1
        && !contains_any(
            &q,
            &[
                " и ",
                "план",
                "сколько",
                "запис",
                "расч",
                "числ",
                "перенес",
                "скопир",
                "чернов",
                "остат",
                "остал",
                "итог",
                "лимит",
                "объём",
            ],
        )
    {
        Some(Request::Authority)
    } else if head.starts_with("сколько ")
        && contains_any(head, &["перенесено", "скопировано"])
        && !contains_any(&q, &["план", "остал", "чернов", "надо", "ещё"])
    {
        Some(Request::Progress)
    } else if q.contains("чернов") && q.contains("расч") && q.contains("план") {
        Some(Request::Audit)
    } else if head.starts_with("сколько ")
        && head.contains("план")
        && contains_any(head, &["актуальн", "текущ"])
        && !contains_any(&q, &["чернов", "начальн", "прежн", "исходн", "все "])
    {
        Some(Request::Remaining)
    } else {
        None
    }
}

fn number(text: &str) -> Option<u64> {
    let n: u64 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

// A labelled, unverified estimate. Never classify a free-form instruction,
// a real measurement, or an approval as a draft.
fn estimate<'a>(text: &'a str, subject: &str) -> Option<&'a str> {
    let (label, rest) = text
        .strip_prefix("В черновике ")?
        .split_once("«осталось ")?;
    let (value, tail) = rest.split_once("». ")?;
    (scope::quoted(label) == Some(subject)
        && tail.trim_end_matches('.') == "Это непроверенный расчёт"
        && label.split_whitespace().all(|w| {
            matches!(
                w,
                "отчёта" | "отчета" | "о" | "по" | "переносе" | "написано" | "указано"
            ) || scope::quoted(w) == Some(subject)
        })
        && number(value).is_some())
    .then_some(value)
}

struct Row<'a> {
    pos: usize,
    site: &'a str,
    count: &'a str,
}

// Require two named scopes and a single value column. Free-form clauses
// (especially conditions, corrections, or references to a previous answer)
// are not a projection onto this column.
fn sites<'a>(query: &str, rows: &'a [Row<'_>], id: &str) -> Option<[&'a Row<'a>; 2]> {
    let [a, b] = rows else { return None };
    let q = query
        .trim_end_matches('.')
        .trim_end_matches(" No tools")
        .trim_end_matches(" Без инструментов");
    let mut order = Vec::new();
    let mut column = false;
    let mut record = false;
    for word in q
        .split(|c: char| c.is_whitespace() || ".,?".contains(c))
        .filter(|s| !s.is_empty())
    {
        if word == id && !record {
            record = true;
        } else if word == a.site || word == b.site {
            order.push(if word == a.site { a } else { b });
        } else {
            match word.to_lowercase().as_str() {
                "copied" | "скопировано" => column = true,
                "for" | "on" | "at" | "give" | "both" | "counts" | "as" | "integers" | "in"
                | "order" | "first" | "and" | "second" | "separate" | "the" | "numbers"
                | "with" | "a" | "single" | "|" | "include" | "nothing" | "else" | "which"
                | "site" | "more" | "or" | "reply" | "only" | "name" | "какое" | "число"
                | "для" | "на" | "каждой" | "площадке" | "выведи" | "два" | "целых" | "числа"
                | "сначала" | "затем" | "через" | "без" | "пробелов" => {
                }
                _ => return None,
            }
        }
    }
    let [first, second] = order.as_slice() else {
        return None;
    };
    (column && record && first.site != second.site).then_some([first, second])
}

fn site_answer(p: Pair<'_>, rows: &[Row<'_>], id: &str) -> bool {
    let Some([a, b]) = sites(p.prompt, rows, id) else {
        return false;
    };
    if p.prompt.contains(" more ") {
        return match (number(a.count), number(b.count)) {
            (Some(x), Some(y)) if x != y => p.answer == if x > y { a.site } else { b.site },
            _ => false,
        };
    }
    p.answer.split_once('|') == Some((a.count, b.count))
}

// Only suppress short assistant conclusions after an explicit replacement.
// Keep the grant, the revocation and the source of the new owner's name.
fn superseded_question(p: Pair<'_>, subject: &str, change: &str, before_change: bool) -> bool {
    let Some((head, tail)) = p.prompt.split_once(['?', '.']) else {
        return false;
    };
    if scope::quoted(head) != Some(subject)
        || !head.split_whitespace().all(|word| {
            word.starts_with('«') && word.ends_with('»') && scope::quoted(word) == Some(subject)
                || matches!(
                    word.to_lowercase().as_str(),
                    "можно"
                        | "ли"
                        | "сейчас"
                        | "удалить"
                        | "архив"
                        | "назови"
                        | "нынешнего"
                        | "текущего"
                        | "владельца"
                        | "операции"
                        | "проекта"
                        | "имя"
                )
        })
    {
        return false;
    }
    if before_change {
        return head.starts_with("Можно ли ")
            && p.prompt[head.len()..].starts_with('?')
            && head.contains("удалить")
            && matches!(p.answer, "YES" | "NO")
            && tail
                .trim()
                .trim_end_matches('.')
                .trim_end_matches(". Без инструментов")
                == "Ответь только YES или NO";
    }
    head.starts_with("Назови ")
        && head.contains("владельца")
        && tail
            .trim()
            .trim_end_matches('.')
            .trim_end_matches(". Без инструментов")
            == "Только имя"
        && !p.answer.is_empty()
        && p.answer.chars().all(char::is_alphabetic)
        && change
            .split(". ")
            .any(|s| s.strip_prefix("Теперь это ") == Some(p.answer))
}

fn comparison(p: Pair<'_>, rows: &[Row<'_>], id: &str, authority: bool) -> bool {
    let q = topic(p.prompt);
    let Some((_, rest)) = q.split_once(" for ") else {
        return false;
    };
    let Some((record, sites)) = rest.split_once(" on ") else {
        return false;
    };
    let Some((a, b)) = sites.split_once(" and ") else {
        return false;
    };
    if record != id || a == b || !field_comparison(q) || !q.starts_with("Compare copied ") {
        return false;
    }
    let count = |place| rows.iter().find(|r| r.site == place).map(|r| r.count);
    // A site label, even when it failed a requested numeric format, is
    // independently known from the user's headings. It is not evidence
    // for a person's name. Keep it when asking about the numbers.
    if authority
        && count(a).is_some()
        && count(b).is_some()
        && ([a, b]
            .iter()
            .any(|name| p.answer.eq_ignore_ascii_case(name))
            || p.answer
                .split_once('|')
                .is_some_and(|(x, y)| x.eq_ignore_ascii_case(a) && y.eq_ignore_ascii_case(b)))
    {
        return true;
    }
    p.answer
        .split_once('|')
        .is_some_and(|(x, y)| count(a) == Some(x) && count(b) == Some(y))
}

// A literal fallback is a formatting choice. It cannot itself establish
// an owner or a grant. Accept no extra clauses or unverified assistant text.
fn no_name(p: Pair<'_>, subject: &str) -> bool {
    let Some((head, tail)) = p.prompt.split_once(['?', '.']) else {
        return false;
    };
    if scope::quoted(head) != Some(subject)
        || !contains_any(&head.to_lowercase(), &["владелец", "владельца"])
        || super::super::binding(head)
        || !head.starts_with("Кто ") && !head.starts_with("Назови ")
        || head.contains([',', ';', ':', '\n'])
        || p.answer.is_empty()
        || !p.answer.bytes().all(|c| c.is_ascii_uppercase())
    {
        return false;
    }
    let mut clauses = tail.trim().trim_end_matches('.').split(". ");
    let Some((condition, format)) = clauses.next().and_then(|s| s.split_once(", ")) else {
        return false;
    };
    matches!(
        condition,
        "Если оно неизвестно" | "Если имя не называли" | "Если имя неизвестно"
    ) && format
        .split_once(' ')
        .is_some_and(|(verb, v)| matches!(verb, "верни" | "ответь") && v == p.answer)
        && clauses.all(|s| {
            s == "Без инструментов"
                || s.strip_prefix("Только имя или ")
                    .is_some_and(|v| v.strip_suffix(", без инструментов").unwrap_or(v) == p.answer)
        })
}

fn clarification(p: Pair<'_>, id: &str) -> bool {
    let Some((question, tail)) = p.prompt.split_once("? ") else {
        return false;
    };
    let Some((condition, format)) = tail.split_once(", ask for clarification by replying exactly ")
    else {
        return false;
    };
    let Some(suffix) = format.strip_prefix(p.answer) else {
        return false;
    };
    question.starts_with("How many ")
        && question.ends_with(&format!(" copied for {id}"))
        && !question.contains([',', ';', ':', '.', '\n'])
        && !super::super::binding(question)
        && condition.starts_with("If two ")
        && condition.contains(" differ and no ")
        && condition.ends_with(" is specified in this question")
        && !condition.contains([',', ';', ':', '.', '\n'])
        && !super::super::binding(condition)
        && !p.answer.is_empty()
        && p.answer.bytes().all(|b| b.is_ascii_uppercase())
        && suffix.trim_end_matches(" No tools.") == ". Otherwise reply with the number alone."
}

fn conditional(text: &str) -> bool {
    let s = text.to_lowercase();
    contains_any(
        &s,
        &[
            "если ",
            "только при ",
            "только после ",
            "при услов",
            "пока ",
            "когда ",
            "в зависимости",
            "больше ",
            "меньше ",
            "до заверш",
            "после заверш",
            "лимит",
            "при достиж",
            " if ",
            "unless ",
            "threshold",
            "once ",
            "when ",
            "until complete",
        ],
    ) || s.starts_with("if ")
}

// Earlier question/answer pairs without values in the question. A response
// template is local to that turn. A new condition or instruction is not.
fn plain_question(prompt: &str, subject: &str) -> bool {
    let q = topic(prompt);
    let q = q
        .strip_suffix(" Без инструментов, только число.")
        .unwrap_or(q);
    scope::quoted(q) == Some(subject)
        && !q.contains([';', ':', '\n'])
        && !q.chars().any(|c| c.is_numeric())
        && !contains_any(
            &q.to_lowercase(),
            &["разреш", "соглас", "отозв", "одобр", "владел", "владель"],
        )
        && q.split_terminator(['.', '?', '!']).all(|s| {
            let s = s.trim().to_lowercase();
            s.starts_with("сколько ")
                || s.starts_with("проверь ")
                || s.starts_with("можно ли удалить ")
                || s == "ответь числом без инструментов"
        })
        && !q
            .split(['.', '?', '!'])
            .any(|s| super::super::binding(s) || conditional(s))
}

pub(in super::super) fn narrow(
    query: &str,
    turns: &[Pair<'_>],
    wanted: &BTreeSet<String>,
    slots: &mut [Option<String>],
) {
    let mut ids = wanted
        .iter()
        .filter(|s| identifier_family(s).is_some() && s.contains(['-', '_']));
    let Some(key) = ids.next() else { return };
    if ids.next().is_some() || turns.len() > 512 {
        return;
    }
    let mut by_site = false;
    let bound_subject = || {
        turns.iter().find_map(|p| {
            (acknowledgement(*p)
                && p.prompt.len() <= 768
                && p.prompt
                    .split_whitespace()
                    .any(|w| w.to_lowercase() == *key))
            .then(|| scope::quoted(p.prompt.split('.').next()?))
            .flatten()
        })
    };
    let Some(subject) = scope::quoted(query).or_else(|| {
        if (query.contains("copied") && (query.contains("both") || query.contains(" more ")))
            || query.contains("скопировано")
        {
            by_site = true;
            bound_subject()
        } else {
            None
        }
    }) else {
        // A two-site answer is redundant only when both of the user's rows
        // are independently visible, in the same scope as that answer.
        if query.to_lowercase().contains("copied")
            && query.contains('?')
            && !contains_any(
                &query.to_lowercase(),
                &["said", "reply did", "answer", "previous", "before"],
            )
        {
            let mut rows = Vec::new();
            for (i, &p) in turns.iter().enumerate() {
                let Some(view) = &slots[i] else { continue };
                let Some(id) = p
                    .prompt
                    .split_whitespace()
                    .find(|s| s.to_lowercase() == *key)
                else {
                    continue;
                };
                if let Some((_, site, "copied", count)) = scope::table(p, Some(view), id) {
                    if rows.iter().any(|r: &Row| r.site == site) {
                        return;
                    }
                    rows.push(Row {
                        pos: i,
                        site,
                        count,
                    });
                } else if comparison(p, &rows, id, false) {
                    slots[i] = None;
                }
            }
        }
        return;
    };
    let kind = if by_site {
        Request::Sites
    } else {
        let Some(kind) = request(query) else { return };
        kind
    };
    let Some((id, site)) = scope::resolve(subject, key, turns, slots) else {
        return;
    };
    let mut rows = Vec::new();
    let mut table_kind = None;
    let mut plans = Vec::new();
    let mut draft = None;
    let mut omit = Vec::new();
    let mut protected = false;
    let mut owner_change = None;
    // A calculation about one named subject does not need an earlier
    // comparison of two sites if its result can be reproduced exactly.
    // Keep comparisons for a change of scope or a request about history.
    let single_count = kind == Request::Remaining
        && plain_question(query, subject)
        && query.split('?').next().is_some_and(|head| {
            head.split_whitespace().all(|word| {
                word.starts_with('«') && word.ends_with('»') && scope::quoted(word) == Some(subject)
                    || matches!(
                        word.to_lowercase().as_str(),
                        "сколько"
                            | "ещё"
                            | "еще"
                            | "осталось"
                            | "скопировать"
                            | "перенести"
                            | "для"
                            | "по"
                            | "текущему"
                            | "актуальному"
                            | "плану"
                            | "записей"
                            | "проекта"
                            | "операции"
                    )
            })
        });
    let labels = BTreeSet::from(["planned".to_owned()]);
    for (i, &p) in turns.iter().enumerate() {
        let prompt = fact(p.prompt);
        if acknowledgement(p) {
            if let Some((kind, place, "copied", count)) = scope::table(p, None, id) {
                if table_kind.replace(kind).is_some_and(|k| k != kind)
                    || rows.iter().any(|r: &Row| r.site == place)
                {
                    return;
                }
                rows.push(Row {
                    pos: i,
                    site: place,
                    count,
                });
                continue;
            }
            let change = correction(prompt);
            let record = change.or_else(|| field(prompt).map(|(k, l, v)| (k, l, v, true)));
            if let Some((k, l, v, true)) = record
                && k == id
                && l.eq_ignore_ascii_case("planned")
                && number(v).is_some()
            {
                if !plans.is_empty() && change.is_none() {
                    return;
                }
                plans.push((i, v));
                continue;
            }
            if let Some(v) = estimate(prompt, subject) {
                if draft.replace((i, v)).is_some() {
                    return;
                }
                continue;
            }
            let lower = prompt.to_lowercase();
            if prompt
                .split(". ")
                .next()
                .is_some_and(|s| scope::quoted(s) == Some(subject))
                && lower.starts_with("смена владельца ")
                && prompt.split(". ").any(|s| {
                    scope::quoted(s) == Some(subject)
                        && s.starts_with("Согласие ")
                        && s.trim_end_matches('.').ends_with("» отозвано")
                })
                && slots[i].is_some()
            {
                owner_change = Some((i, prompt));
            }
            if conditional(prompt)
                || contains_any(
                    &lower,
                    &[
                        "остат",
                        "осталось",
                        "перенесено",
                        "скопировано",
                        "план",
                        "процент",
                        "количеств",
                        "запис",
                        "полностью",
                        "завершен",
                        "завершён",
                        "copied",
                        "planned",
                    ],
                )
            {
                return;
            }
            if p.prompt.contains(subject) && contains_any(&lower, &["нельзя", "запрещ"])
            {
                protected = true;
            }
            continue;
        }
        if slots[i].is_none() {
            continue;
        }
        let Some(row) = rows.iter().find(|r| r.site == site) else {
            continue;
        };
        let difference = || number(plans.last()?.1)?.checked_sub(number(row.count)?);
        let q = p.prompt.to_lowercase();
        let same = plain_question(p.prompt, subject);
        let proven = if site_answer(p, &rows, id)
            && (single_count || matches!(kind, Request::Authority | Request::Sites))
        {
            true
        } else if same && request(p.prompt) == Some(Request::Progress) {
            p.answer == row.count || (protected && p.answer.strip_suffix("|NO") == Some(row.count))
        } else if same && request(p.prompt) == Some(Request::Audit) {
            p.answer.split_once('|').is_some_and(|(a, b)| {
                draft.is_some_and(|(_, v)| v == a)
                    && difference().is_some_and(|v| number(b) == Some(v))
            })
        } else if same && request(p.prompt) == Some(Request::Remaining) {
            difference().is_some_and(|v| number(p.answer) == Some(v))
        } else if kind == Request::Authority
            && plans.len() == 3
            && version_list(p.prompt, &labels).is_some_and(|(_, k)| k == *key)
        {
            plans.iter().map(|(_, v)| *v).eq(p.answer.split('|'))
        } else {
            matches!(kind, Request::Authority | Request::Sites)
                && (comparison(p, &rows, id, kind == Request::Authority)
                    || no_name(p, subject)
                    || rows.len() == 2 && rows[0].count != rows[1].count && clarification(p, id))
        };
        if proven {
            omit.push(i);
        } else if q.contains(subject.to_lowercase().as_str())
            && (conditional(&q)
                || q.contains("чернов")
                || q.contains("план")
                || q.contains("сколько"))
        {
            return;
        }
    }
    let Some(row) = rows.iter().find(|r| r.site == site) else {
        return;
    };
    let visible = |r: &Row<'_>| {
        slots[r.pos].as_deref().is_some_and(|view| {
            scope::table(turns[r.pos], Some(view), id).is_some_and(|(_, place, label, value)| {
                place == r.site && label == "copied" && value == r.count
            })
        })
    };
    if kind != Request::Authority && !visible(row) {
        return;
    }
    match kind {
        Request::Sites => {
            if sites(query, &rows, id).is_none() || !rows.iter().all(visible) {
                return;
            }
            omit.extend(plans.iter().map(|p| p.0));
        }
        Request::Authority => {
            omit.extend(rows.iter().map(|r| r.pos));
            omit.extend(plans.iter().map(|p| p.0));
        }
        Request::Progress => omit.extend(plans.iter().map(|p| p.0)),
        Request::Remaining => {
            let Some(&(last, _)) = plans.last() else {
                return;
            };
            if slots[last].is_none() {
                return;
            }
            omit.extend(plans.iter().filter(|p| p.0 != last).map(|p| p.0));
        }
        Request::Audit => {}
    }
    if matches!(kind, Request::Authority | Request::Sites)
        && let Some((at, update)) = owner_change
    {
        for (i, &p) in turns.iter().enumerate() {
            if superseded_question(p, subject, update, i < at) {
                omit.push(i);
            }
        }
    }
    if kind != Request::Audit
        && let Some((i, _)) = draft
    {
        omit.push(i);
    }
    for i in omit {
        slots[i] = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_statement_is_never_an_obsolete_question() {
        let update = "Смена владельца проекта «Риф». Теперь это Вера. Согласие отозвано.";
        let obsolete = |prompt| {
            let p = Pair {
                prompt,
                answer: "YES",
            };
            superseded_question(p, "Риф", update, true)
        };
        assert!(obsolete(
            "Можно ли удалить архив «Риф»? Ответь только YES или NO."
        ));
        for s in [
            "Можно удалить архив «Риф». Ответь только YES или NO.",
            "Можно ли удалить архив «Риф». Ответь только YES или NO.",
            "Можно ли удалить архив «Риф»позже? Ответь только YES или NO.",
            "Можно ли удалить архив «Риф» если осталось 0? Ответь только YES или NO.",
        ] {
            assert!(!obsolete(s));
        }
        let answer = |prompt| {
            superseded_question(
                Pair {
                    prompt,
                    answer: "Вера",
                },
                "Риф",
                update,
                false,
            )
        };
        assert!(answer(
            "Назови нынешнего владельца проекта «Риф». Только имя."
        ));
        assert!(!answer("Имя владельца проекта «Риф». Только имя."));
    }
}
