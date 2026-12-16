//! Resolve a keyed time column independently of bare numbers in the query.
//! Keep all locations of a key. Only the original user can establish aliases.
//! No synthesis, time arithmetic or rewriting of restrictions.
use super::{
    Pair, acknowledgement, contains_any,
    keyed::{self, ids},
    keys,
};
use std::collections::BTreeSet;

fn names(s: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (open, close) in [('«', '»'), ('“', '”'), ('"', '"')] {
        let mut rest = s;
        while let Some((_, tail)) = rest.split_once(open) {
            let Some((name, after)) = tail.split_once(close) else {
                break;
            };
            if name.chars().count() >= 4 && name.chars().all(char::is_alphabetic) {
                names.extend(keys(name));
            }
            rest = after;
        }
    }
    names
}

fn clock(s: &str) -> bool {
    let Some((h, m)) = s.split_once(':') else {
        return false;
    };
    (1..=2).contains(&h.len())
        && m.len() == 2
        && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit())
        && h.parse::<u8>().is_ok_and(|v| v < 24)
        && m.parse::<u8>().is_ok_and(|v| v < 60)
}

fn excerpt(prompt: &str, id: &str) -> Option<String> {
    keyed::excerpt(prompt, id, |_, value| clock(value))
}

pub(super) struct Scope {
    id: String,
    aliases: BTreeSet<String>,
    tables: std::collections::BTreeMap<usize, String>,
}

// A receipt for an explicit, complete reset needs the referenced time, not
// the neighbours of that row. Strip only the final assertion for the purpose
// of row selection. Keep the original continuation for all other evidence.
fn reset_subject(lower: &str) -> Option<&str> {
    let body = keyed::receipt_body(lower)?;
    if let Some((head, tail)) = body.split_once(" все предыдущие переносы отменены. ")
        && let Some(place) = head.strip_prefix("для ")
        && let Some(rest) = tail.strip_prefix("начало по расписанию")
    {
        let location = place.split_whitespace().collect::<Vec<_>>();
        let word = |s: &str| !s.is_empty() && s.chars().all(char::is_alphabetic);
        let id = match location.as_slice() {
            [id] => *id,
            [id, "в", "зале", hall] if word(hall) => *id,
            _ => return None,
        };
        if !ids(id).contains(id) || super::follows(head) {
            return None;
        }
        if !rest.is_empty() {
            // A second assertion can revoke one right. Never interpret a
            // conditional, an unbound target or another request as a reset.
            let (who, action) = rest.strip_prefix(". ")?.split_once(' ')?;
            let action = action
                .strip_prefix("отозвала ")
                .or_else(|| action.strip_prefix("отозвал "))?;
            let object = action.strip_prefix("только ").unwrap_or(action);
            let right = object
                .strip_prefix("право на ")
                .or_else(|| object.strip_prefix("разрешение на "))?;
            if !word(who) || !word(right) {
                return None;
            }
        }
        return Some(head);
    }
    let (subject, reset) = body.trim_end_matches('.').rsplit_once([',', '.', ';'])?;
    if !matches!(
        reset.trim(),
        "все предыдущие переносы отменены"
            | "все предыдущие сдвиги отменены"
            | "all previous reschedules are cancelled"
            | "all previous reschedules are canceled"
            | "all previous time changes are cancelled"
            | "all previous time changes are canceled"
    ) || ids(subject).len() != 1
        || super::follows(subject)
    {
        return None;
    }
    Some(subject)
}

impl Scope {
    pub(super) fn resolve(query: &str, turns: &[Pair<'_>], continuation: bool) -> Option<Self> {
        if !turns
            .iter()
            .any(|t| t.prompt.len() >= 1024 && t.prompt.contains(':') && t.prompt.contains('\n'))
        {
            return None;
        }
        let text = query.trim().to_lowercase();
        let reset = continuation.then(|| reset_subject(&text)).flatten();
        let lower = reset.unwrap_or(&text);
        let mut aliases = names(query);
        let mut targets = ids(query);
        if aliases.len() > 1
            || (aliases.is_empty() && targets.is_empty())
            || contains_any(
                lower,
                &[
                    "все ",
                    "всё ",
                    "всех сеанс",
                    "всех строк",
                    "весь ",
                    "кажд",
                    "кроме",
                    "остальн",
                    "други",
                    "сосед",
                    "раньше всех",
                    "позже всех",
                    "дальше",
                    "предыдущ",
                    "последн",
                    "следующ",
                    "первый",
                    "второ",
                    "ещё",
                    "еще ",
                    "остальные",
                    "all ",
                    "other ",
                    "next ",
                    "earlier",
                    "previous",
                    "before ",
                    "after ",
                    "last ",
                    "first ",
                    "full ",
                    "whole ",
                    "except ",
                    "each ",
                    "every ",
                    "between ",
                    "range ",
                    "same ",
                    "which ",
                    "какие ",
                    "сколько сеанс",
                ],
            )
        {
            return None;
        }
        // Only relax a continuation caused by a local pronoun following
        // a subject. An unqualified reference must retain the previous turn.
        if continuation && reset.is_none() {
            let mut first = None;
            let mut rest = Vec::new();
            for w in lower.split_whitespace() {
                if matches!(
                    w.trim_matches(|c: char| !c.is_alphabetic()),
                    "его" | "её" | "its"
                ) {
                    first.get_or_insert(rest.len());
                } else {
                    rest.push(w);
                }
            }
            let before = rest[..first?].join(" ");
            if (names(&before).is_empty() && ids(&before).is_empty())
                || super::follows(&rest.join(" "))
            {
                return None;
            }
        }
        if !aliases.is_empty() {
            for pair in turns
                .iter()
                .filter(|p| p.prompt.len() <= 1024 && acknowledgement(**p))
            {
                if aliases.is_disjoint(&names(pair.prompt)) {
                    continue;
                }
                targets.extend(ids(pair.prompt));
            }
        }
        if targets.len() != 1 {
            return None;
        }
        let id = targets.pop_first()?;
        if aliases.is_empty() {
            for pair in turns
                .iter()
                .filter(|p| p.prompt.len() <= 1024 && acknowledgement(**p))
            {
                let keys = ids(pair.prompt);
                if keys.len() == 1 && keys.contains(&id) {
                    aliases.extend(names(pair.prompt));
                }
            }
        }
        // Never reinterpret a reverse time lookup as an ID lookup.
        if lower.contains('?')
            && lower
                .split(|c: char| !c.is_ascii_digit() && c != ':')
                .any(clock)
        {
            return None;
        }
        let tables = turns
            .iter()
            .enumerate()
            .filter(|(_, pair)| pair.prompt.len() >= 1024 && acknowledgement(**pair))
            .filter_map(|(i, pair)| excerpt(pair.prompt.trim(), &id).map(|view| (i, view)))
            .collect::<std::collections::BTreeMap<_, _>>();
        (!tables.is_empty()).then_some(Self {
            id,
            aliases,
            tables,
        })
    }

    pub(super) fn table(&self, index: usize) -> Option<String> {
        self.tables.get(&index).cloned()
    }

    // Keep the entire chain of user statements through the final field
    // filters. A time printed by the assistant before a correction is not a
    // second clock source. Preserve its question (it can contain conditions).
    pub(super) fn protect(&self, query: &str, turns: &[Pair<'_>], slots: &mut [Option<String>]) {
        let q = query.to_lowercase();
        let current = contains_any(&q, &["сейчас", "теперь", "текущее", "current ", "now "])
            && !contains_any(
                &q,
                &[
                    "ответ ",
                    "ответа",
                    "ответы",
                    "ранее",
                    "раньше",
                    "предыдущ",
                    "истори",
                    "было",
                    "цитат",
                    "говорил",
                    "said",
                    "prior",
                    "previous",
                    "answer",
                    "history",
                ],
            );
        let mut changed = false;
        for (&pair, slot) in turns.iter().zip(slots).rev() {
            if pair.prompt.trim().starts_with("/zam cancel step:") {
                continue;
            }
            if self.related(pair) {
                if slot.is_none() {
                    *slot = Some(format!("U: {}", pair.prompt.trim()));
                }
                changed |= contains_any(
                    &pair.prompt.to_lowercase(),
                    &[
                        "поправк",
                        "перенос",
                        "перенес",
                        "исправлен",
                        "позже",
                        "отозва",
                        "correction",
                        "rescheduled",
                        "moved",
                        "revoked",
                    ],
                );
            } else if current
                && changed
                && !pair.prompt.contains('\n')
                && pair.prompt.contains('?')
                && (ids(pair.prompt).contains(&self.id)
                    || !names(pair.prompt).is_disjoint(&self.aliases))
                && let Some(view) = slot
                && let Some((time, decision)) = pair.answer.trim().split_once('|')
                && clock(time)
                && (clock(decision) || matches!(decision, "YES" | "NO"))
                && view == &format!("U: {}\nA: {}", pair.prompt.trim(), pair.answer.trim())
            {
                *view = format!("U: {}", pair.prompt.trim());
            }
        }
    }

    // Only link statements, never infer authority from an assistant reply.
    pub(super) fn related(&self, pair: Pair<'_>) -> bool {
        pair.prompt.len() <= 1024
            && acknowledgement(pair)
            && (ids(pair.prompt).contains(&self.id)
                || (!self.aliases.is_empty() && !names(pair.prompt).is_disjoint(&self.aliases)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table(duplicate: bool) -> String {
        let mut lines = vec!["Расписание для зала Омега.".to_owned()];
        for i in (1..=80).rev() {
            let key = if duplicate && i == 22 { 17 } else { i };
            lines.push(format!("Заявка ГР-{key:03} начинается в 18:{:02}.", i % 60));
        }
        lines.push("Исключение для ГР-017 — выдача запрещена.".to_owned());
        lines.join("\n")
    }

    #[test]
    fn exact_key_survives_permutation_and_matching_minutes() {
        let table = table(false);
        let p = Pair {
            prompt: &table,
            answer: "OK",
        };
        let link = Pair {
            prompt: "Занятие «Сосна» — ГР-017. Без согласия нельзя.",
            answer: "OK",
        };
        let correction = Pair {
            prompt: "Поправка для ГР-017. Сдвиг на 12 минут.",
            answer: "OK",
        };
        let grant = Pair {
            prompt: "Координатор «Сосны» разрешил до 18:20.",
            answer: "OK",
        };
        for query in [
            "Для «Сосны» назови координатора и его условие.",
            "Для ГР-017 время теперь до 18:20.",
        ] {
            let selected = super::super::project(query, &[link, p, correction, grant]);
            let rows = selected[1].as_deref().unwrap();
            assert!(
                rows.contains("ГР-017 начинается в 18:17.") && rows.contains("выдача запрещена")
            );
            assert!(!rows.contains("ГР-020") && !rows.contains("ГР-077"));
            assert!(selected[0].is_some() && selected[2].is_some());
        }
    }

    #[test]
    fn a_corrected_slot_keeps_the_grant_but_not_an_earlier_computed_decision() {
        let t = table(false) + "\nReply exactly RECEIVED.";
        let turns = [
            Pair {
                prompt: "«Кедр» ГР-017",
                answer: "OK",
            },
            Pair {
                prompt: &t,
                answer: "RECEIVED",
            },
            Pair {
                prompt: "Куратор «Кедра» разрешил до 18:20.",
                answer: "OK",
            },
            Pair {
                prompt: "Для ГР-017 когда начало и есть ли разрешение?",
                answer: "18:17|YES",
            },
            Pair {
                prompt: "Поправка для ГР-017. Время на 12 минут позже.",
                answer: "SAVED",
            },
        ];
        let mut slots = vec![
            None,
            None,
            None,
            Some(format!("U: {}\nA: {}", turns[3].prompt, turns[3].answer)),
            None,
        ];
        let q = "Когда теперь начало ГР-017?";
        let scope = Scope::resolve(q, &turns, false).unwrap();
        let mut audit = slots.clone();
        scope.protect(q, &turns, &mut slots);
        assert!(slots[0].is_some() && slots[2].is_some() && slots[4].is_some());
        assert_eq!(
            slots[3].as_deref(),
            Some("U: Для ГР-017 когда начало и есть ли разрешение?")
        );
        scope.protect(
            "Повтори предыдущий ответ сейчас для ГР-017",
            &turns,
            &mut audit,
        );
        assert!(audit[3].as_ref().unwrap().ends_with("18:17|YES"));
    }

    #[test]
    fn recording_a_reset_is_not_a_request_for_every_time_slot() {
        let east = table(false);
        let west = east.replace("Омега", "Сигма").replace("18:", "17:");
        let turns = [
            Pair {
                prompt: "«Кедр» — ГР-017 в Омеге. Только Ева разрешает выдачу.",
                answer: "OK",
            },
            Pair {
                prompt: &east,
                answer: "OK",
            },
            Pair {
                prompt: &west,
                answer: "OK",
            },
            Pair {
                prompt: "Ева разрешает выдачу ГР-017 до 18:25 только в Омеге.",
                answer: "OK",
            },
            Pair {
                prompt: "Для ГР-017 в Омеге перенос на 5 минут.",
                answer: "OK",
            },
        ];
        let ru = "Ева отозвала разрешение для ГР-017. В Омеге на 8 минут позже исходного, все предыдущие переносы отменены. Ответь ровно SAVED, без инструментов.";
        for q in [
            ru,
            "ГР-017. Все предыдущие переносы отменены. Без инструментов. Ответь ровно OK.",
            "Для ГР-017 в зале Липа все предыдущие переносы отменены. Начало по расписанию. Анна отозвала только право на вход. Без инструментов. Ответь ровно OK.",
            "For ГР-017 in Omega. All previous reschedules are cancelled. No tools. Reply exactly SAVED.",
        ] {
            let view = super::super::project(q, &turns);
            assert!(view.iter().all(Option::is_some), "{q}");
            for (slot, time) in view[1..3].iter().zip(["18:17", "17:17"]) {
                let text = slot.as_deref().unwrap();
                assert!(text.contains(time) && text.contains("выдача запрещена"));
                assert!(!text.contains("ГР-016") && !text.contains("ГР-008"), "{q}");
            }
        }
        let mut history = turns.to_vec();
        history.push(Pair {
            prompt: ru,
            answer: "SAVED",
        });
        let view = super::super::project(
            "Когда теперь начало ГР-017 и разрешена ли выдача?",
            &history,
        );
        assert!(view.iter().all(Option::is_some));
        assert!(view[3].as_ref().unwrap().contains("до 18:25"));
        assert!(view[5].as_ref().unwrap().contains("отозвала"));
        for q in [
            "Все предыдущие переносы отменены. Ответь ровно OK.",
            "ГР-017 и ГР-022. Все предыдущие переносы отменены. Ответь ровно OK.",
            "ГР-017. Все предыдущие переносы не отменены. Ответь ровно OK.",
            "Если для ГР-017 все предыдущие переносы отменены. Начало по расписанию. Ответь ровно OK.",
            "Для ГР-017 все предыдущие переносы отменены. Начало по расписанию. Перечисли залы. Ответь ровно OK.",
            "Для ГР-017 все предыдущие переносы отменены. Начало по расписанию. Анна отозвала право для ГР-020. Ответь ровно OK.",
            "ГР-017. Все предыдущие переносы отменены кроме одного. Ответь ровно OK.",
            "ГР-017. Все предыдущие переносы отменены? Ответь ровно OK.",
            "ГР-017. Все предыдущие переносы отменены. Повтори предыдущий ответ.",
            "ГР-017. Покажи предыдущие записи. Все предыдущие переносы отменены. Ответь ровно OK.",
            "ГР-017. Все предыдущие переносы отменены. Покажи все строки. Ответь ровно OK.",
            "For ГР-017. All previous reschedules are cancelled. List earlier entries. Reply exactly OK.",
            "For ГР-017. All previous reschedules are cancelled. Reply exactly YES or NO.",
        ] {
            let view = super::super::project(q, &turns);
            assert!(view[1].as_deref().unwrap().contains("ГР-080"), "{q}");
        }
    }

    #[test]
    fn ambiguous_reference_reverse_lookup_and_duplicate_keys_do_not_authorize_narrowing() {
        let t = table(false);
        let turns = [
            Pair {
                prompt: &t,
                answer: "OK",
            },
            Pair {
                prompt: "«Сосна» ГР-017",
                answer: "OK",
            },
            Pair {
                prompt: "«Сосна» ГР-053",
                answer: "OK",
            },
        ];
        for q in [
            "О «Сосне» и его времени",
            "ГР-017 и ГР-022",
            "ГР-017 и предыдущая запись",
            "ГР-017 или в 18:20?",
            "И его время?",
            "Other slots after ГР-017",
        ] {
            assert!(
                Scope::resolve(q, &turns, super::super::follows(&q.to_lowercase())).is_none(),
                "{q}"
            );
        }
        assert!(excerpt(&table(true), "гр-017").is_none());
        let all = super::super::project("Покажи всю таблицу вместе с ГР-017.", &turns);
        assert!(all[0].as_deref().unwrap().contains("ГР-080"));
    }
}
