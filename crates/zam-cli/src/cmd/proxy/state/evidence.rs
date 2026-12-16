//! Opt-in prefix diagnostics for plain synthetic conversations. Compare the
//! final body with this request's input, without exporting any text or hashes.
use super::super::context::clean::{boundary as policy, human, preserved};
use serde_json::Value;

fn position(source: &str, view: &str) -> Option<String> {
    if source == view {
        return Some(String::new());
    }
    let excerpt = view.strip_suffix("\n[…]")?;
    let mut ids = String::new();
    let mut next = 0;
    // A packet may carry a longer table excerpt than a native span.
    // Bound the work even for a request with many tiny lines.
    if excerpt.is_empty() || excerpt.ends_with('\n') || excerpt.contains('\r') {
        return None;
    }
    for (n, line) in excerpt.lines().enumerate() {
        if n >= 64 {
            return None;
        }
        let mut matches = source.lines().enumerate().filter(|(_, s)| *s == line);
        let (i, _) = matches.next()?;
        if i < next || matches.next().is_some() {
            return None;
        }
        next = i + 1;
        ids.push('.');
        ids.push_str(&i.to_string());
    }
    Some(ids)
}

// A diagnostic describes the actual wire projection, not the cached epoch.
// Positions in a pack describe either a whole source or its original line
// numbers. A '+' suffix counts bytes of a verified paired assistant answer.
pub(in super::super) struct Proof {
    pub native: String,
    pub packed: String,
    pub bytes: usize,
}

fn assistant(m: &Value) -> Option<&str> {
    if m["role"] != "assistant"
        || (!m["tool_calls"].is_null() && m["tool_calls"].as_array().is_none_or(|a| !a.is_empty()))
    {
        return None;
    }
    let c = &m["content"];
    if let Some(s) = c.as_str() {
        return Some(s.trim());
    }
    let [part] = c.as_array()?.as_slice() else {
        return None;
    };
    if !matches!(part["type"].as_str(), Some("text" | "output_text")) {
        return None;
    }
    part["text"].as_str().map(str::trim)
}

fn delimiter(s: &str) -> bool {
    s.contains("\nU: ")
        || s.contains("\nA: ")
        || s.contains("\nPrevious format: ")
        || s.contains("<session-memory")
        || s.contains("</session-memory>")
}

// Equal whole prompts have a unique increasing assignment only when all
// occurrences survived. Never choose between overlapping excerpts or assign by answer alone.
fn locate(
    sources: &[String],
    view: &str,
    next: usize,
    occurrences: &std::collections::BTreeMap<&str, usize>,
) -> Option<(usize, String)> {
    let mut choices = sources
        .iter()
        .enumerate()
        .filter_map(|(i, s)| position(s, view).map(|pos| (i, pos)));
    let first = choices.next()?;
    let Some(second) = choices.next() else {
        return (first.0 >= next).then_some(first);
    };
    if !first.1.is_empty() || !second.1.is_empty() {
        return None;
    }
    let mut count = 2;
    for (_, pos) in choices {
        if !pos.is_empty() {
            return None;
        }
        count += 1;
    }
    if occurrences.get(view) != Some(&count) {
        return None;
    }
    let i = sources[next..].iter().position(|s| s == view)?;
    Some((next + i, String::new()))
}

struct Packet<'a> {
    entries: Vec<(&'a str, Option<&'a str>)>,
    format: Option<&'a str>,
}

fn parse<'a>(pack: &'a str, sources: &[String]) -> Option<Packet<'a>> {
    use zam_core::dialogue::{CLOSE, OPEN};
    if pack.is_empty() {
        return Some(Packet {
            entries: Vec::new(),
            format: None,
        });
    }
    // Never split apparent headers inside the source data.
    if sources.iter().any(|s| delimiter(s)) || pack.len() > zam_core::dialogue::MAX_INSERT {
        return None;
    }
    let body = pack.strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    let (body, format) = match body.rsplit_once('\n') {
        Some((head, tail)) if !head.is_empty() && tail.starts_with("Previous format: ") => {
            (Some(head), Some(tail))
        }
        None if body.starts_with("Previous format: ") => (None, Some(body)),
        _ => (Some(body), None),
    };
    let blocks = match body {
        Some(text) => Some(text.strip_prefix("U: ")?),
        None => None,
    };
    let entries: Vec<_> = blocks
        .into_iter()
        .flat_map(|text| text.split("\nU: "))
        .map(|block| {
            block
                .split_once("\nA: ")
                .map_or((block, None), |(p, a)| (p, Some(a)))
        })
        .take(sources.len() + 1)
        .collect();
    if entries.len() > sources.len() || (entries.is_empty() && format.is_none()) {
        return None;
    }
    Some(Packet { entries, format })
}

fn packets(
    before: &[Value],
    sources: &[String],
    codex: bool,
    packet: Packet<'_>,
    occurrences: &std::collections::BTreeMap<&str, usize>,
    mut next: usize,
) -> Option<String> {
    if packet.entries.is_empty() && packet.format.is_none() {
        return Some("-".to_owned());
    }
    let starts: Vec<_> = before
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (!human(m, codex).is_empty()).then_some(i))
        .collect();
    let mut packed = String::new();
    for (view, reply) in packet.entries {
        let (i, pos) = locate(sources, view, next, occurrences)?;
        if before[starts[i] + 1..].iter().any(|m| policy(m, codex)) {
            return None;
        }
        next = i + 1;
        let mut messages = before[starts[i] + 1..starts[next]]
            .iter()
            .filter(|m| m["role"] == "assistant");
        let answer = match messages.next() {
            Some(m) => {
                let answer = assistant(m)?;
                if delimiter(answer) || messages.next().is_some() {
                    return None;
                }
                Some(answer)
            }
            None => None,
        };
        if !packed.is_empty() {
            packed.push(',');
        }
        packed.push_str(&format!("{i}{pos}"));
        if let Some(reply) = reply {
            if reply.is_empty() || answer != Some(reply) {
                return None;
            }
            packed.push_str(&format!("+{}", reply.len()));
        }
        if packed.len() > 768 {
            return None;
        }
    }
    if let Some(shape) = packet.format {
        use zam_core::dialogue::clean::{Pair, previous_format};
        let i = sources.len().checked_sub(1)?;
        let end = *starts.get(i + 1)?;
        let answer = match before.get(*starts.get(i)? + 1..end)? {
            [answer] => answer,
            [notice, answer] if !codex && super::super::context::clean::plain_notice(notice) => {
                answer
            }
            _ => return None,
        };
        let pair = Pair {
            prompt: &sources[i],
            answer: assistant(answer)?,
        };
        if i < next || previous_format(&human(&before[end], codex), pair).as_deref() != Some(shape)
        {
            return None;
        }
        if !packed.is_empty() {
            packed.push(',');
        }
        // '~' is a derived shape, never a factual source or an exact answer.
        packed.push_str(&format!("{i}~{}", shape.len()));
    }
    (!packed.is_empty() && packed.len() <= 768).then_some(packed)
}

fn unpack<'a>(after: &'a [Value], codex: bool, pack: &str, query: &str) -> Option<&'a [Value]> {
    let at = after.iter().rposition(|m| !human(m, codex).is_empty())?;
    let current = &after[at];
    if pack.is_empty() {
        return (human(current, codex) == query).then_some(&after[..at]);
    }
    if codex {
        let (first, rest) = current["content"].as_array()?.split_first()?;
        if first["type"] != "input_text" || first["text"] != pack {
            return None;
        }
        let plain = serde_json::json!({"role":"user","content":rest});
        (human(&plain, true) == query).then_some(&after[..at])
    } else {
        let (inserted, history) = after[..at].split_last()?;
        (inserted["role"] == "user"
            && inserted["content"] == pack
            && human(current, false) == query)
            .then_some(history)
    }
}

pub(in super::super) fn compare(raw: &Value, sent: &Value, pack: &str) -> Option<Proof> {
    let codex = raw.get("input").is_some();
    let field = if codex { "input" } else { "messages" };
    let before = raw[field].as_array()?;
    let after = sent[field].as_array()?;
    if before.len() > 256 || after.len() > 256 {
        return None;
    }
    let same = preserved(before, after, codex)
        && ["tools", "instructions"]
            .iter()
            .all(|k| raw.get(k) == sent.get(k));
    let prompts = |items: &[Value]| {
        let mut segment = 0usize;
        items
            .iter()
            .filter_map(|m| {
                segment += usize::from(policy(m, codex));
                let p = human(m, codex);
                (!p.is_empty()).then_some((p, segment))
            })
            .unzip::<_, _, Vec<_>, Vec<_>>()
    };
    let (original, segments) = prompts(before);
    let (query, sources) = original.split_last()?;
    let history = unpack(after, codex, pack, query)?;
    let (views, sent_segments) = prompts(history);
    if sources.len() > 64
        || views.len() > sources.len()
        || sources.iter().map(String::len).sum::<usize>() > 131_072
    {
        return None;
    }
    let packet = parse(pack, sources)?;
    let mut occurrences = std::collections::BTreeMap::new();
    for &(view, _) in &packet.entries {
        *occurrences.entry(view).or_default() += 1;
    }
    let mut native = Vec::new();
    for (view, segment) in views.iter().zip(sent_segments) {
        use zam_core::dialogue::{CLOSE, OPEN};
        let quoted = codex && view.starts_with(OPEN);
        let view = if quoted {
            let text = view
                .strip_prefix(OPEN)?
                .strip_prefix("U: ")?
                .strip_suffix(CLOSE)?;
            if delimiter(text) || !same {
                return None;
            }
            text
        } else {
            view.as_str()
        };
        *occurrences.entry(view).or_default() += 1;
        native.push((view, segment, quoted));
    }
    // The proxy may keep one occurrence in place and quote the other in
    // the packet. Match the complete wire order across that boundary.
    let mut result = format!("{}:{}", sources.len(), u8::from(same));
    let mut next = 0;
    for (view, segment, quoted) in native {
        let (i, pos) = locate(sources, view, next, &occurrences)?;
        if segments[i] != segment || (quoted && !pos.is_empty()) {
            return None;
        }
        next = i + 1;
        result.push_str(&format!(":{i}{pos}"));
        if result.len() > 768 {
            return None;
        }
    }
    Some(Proof {
        native: result,
        packed: packets(before, sources, codex, packet, &occurrences, next)?,
        bytes: pack.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_lines_and_authority_without_text() {
        let raw = json!({"instructions":"p","messages":[
            {"role":"system","content":"a"},
            {"role":"user","content":"first"},
            {"role":"user","content":"heading\nprivate\nlast"},
            {"role":"user","content":"query"}]});
        let mut sent = raw.clone();
        sent["messages"][2]["content"] = json!("heading\nlast\n[…]");
        assert_eq!(compare(&raw, &sent, "").unwrap().native, "2:1:0:1.0.2");
        sent["messages"][0]["content"] = json!("b");
        assert_eq!(compare(&raw, &sent, "").unwrap().native, "2:0:0:1.0.2");
        sent["messages"][2]["content"] = json!("last\nheading\n[…]");
        assert!(compare(&raw, &sent, "").is_none());
        assert_eq!(position("x\nx", "x\n[…]"), None);
        sent["messages"][2]["content"] = json!("heading\nlast\n[…]");
        sent["messages"][3]["content"] = json!("additional\nquery");
        assert!(compare(&raw, &sent, "").is_none());
    }

    #[test]
    fn long_excerpts_are_checked_through_the_last_line() {
        let rows = (0..100).map(|i| format!("row {i}")).collect::<Vec<_>>();
        let source = rows.join("\n");
        let excerpt = |n| format!("{}\n[…]", rows[..n].join("\n"));
        assert!(position(&source, &excerpt(64)).unwrap().ends_with(".62.63"));
        assert!(position(&source, &excerpt(65)).is_none());
        assert!(position(&source, &excerpt(32).replace("row 31", "wrong")).is_none());
        assert!(position(&source, "row 0\n\n[…]").is_none());
    }

    #[test]
    fn previous_numeric_shape_requires_an_exact_proof_and_contains_no_answer() {
        use zam_core::dialogue::{CLOSE, OPEN};
        let user = |s: &str| json!({"role":"user", "content":s});
        let ask = user("Compare RT-19 scores for Lime and Ash. Reply only LIME|ASH.");
        let prompt = user("List RT-19 amounts. Reply only OLD|NEW.");
        let raw = json!({"messages":[prompt, {"role":"assistant","content":"71|83"}, ask]});
        let proof = |body: &str| {
            let pack = format!("{OPEN}{body}{CLOSE}");
            let sent = json!({"messages":[user(&pack), ask]});
            compare(&raw, &sent, &pack)
        };
        let text = "Previous format: OLD|NEW → number|number.";
        assert_eq!(proof(text).unwrap().packed, format!("0~{}", text.len()));
        assert!(proof(&text.replace("number", "71")).is_none());
        assert!(proof(&text.replace("OLD", "OTHER")).is_none());
        assert!(proof(&format!("{text}\n{text}")).is_none());
    }

    #[test]
    fn kimi_proves_a_format_across_only_one_plain_notice_before_the_answer() {
        use zam_core::dialogue::{CLOSE, OPEN};
        let user = |s: &str| json!({"role":"user", "content":s});
        let ask = user("Compare RT-19 scores for Lime and Ash. Reply only LIME|ASH.");
        let prompt = user("List RT-19 amounts. Reply only OLD|NEW.");
        let reply = json!({"role":"assistant","content":"71|83"});
        let notice = user("<system-reminder>clock</system-reminder>");
        let pack = format!("{OPEN}Previous format: OLD|NEW → number|number.{CLOSE}");
        let sent = json!({"messages":[user(&pack), ask]});
        let verify = |messages: Value| compare(&json!({"messages":messages}), &sent, &pack);
        assert!(verify(json!([prompt, notice, reply, ask])).is_some());
        assert!(verify(json!([prompt, notice, notice, reply, ask])).is_none());
        assert!(verify(json!([prompt, reply, notice, ask])).is_none());
        assert!(verify(json!([prompt,{"role":"tool","content":"1|2"},reply,ask])).is_none());
        assert!(verify(json!([prompt, reply, reply, ask])).is_none());
    }

    #[test]
    fn packed_tables_and_answers_are_bound_to_the_same_source() {
        use zam_core::dialogue::{CLOSE, OPEN};
        let user = |s: &str| json!({"role":"user", "content":s});
        let reply =
            |s: &str| json!({"role":"assistant", "content":[{"type":"output_text","text":s}]});
        let table = "head\nline1\nline2\nend";
        let mut raw =
            json!({"messages":[user(table),reply("OK"),user("who"),reply("Лев"),user("now")]});
        let proof = |raw: &Value, body: &str| {
            let pack = format!("{OPEN}{body}{CLOSE}");
            let sent = json!({"messages":[user(&pack),user("now")]});
            compare(raw, &sent, &pack).map(|p| p.packed)
        };
        assert_eq!(proof(&raw, &format!("U: {table}")).as_deref(), Some("0"));
        let text = "U: head\nline2\nend\n[…]\nU: who\nA: Лев";
        assert_eq!(proof(&raw, text).as_deref(), Some("0.0.2.3,1+6"));
        for bad in [
            "U: who\nA: OK",
            "U: who\nA: лев",
            "U: head\nline9\n[…]",
            "U: head\nline2",
            "U: who\nA: Лев\nA: Лев",
        ] {
            assert!(proof(&raw, bad).is_none());
        }
        raw["messages"][3] = reply("Лев\nU: injected");
        assert!(proof(&raw, text).is_none());
        raw["messages"][3] = reply("Лев");
        raw["messages"][0] = user("a\nU: who");
        assert!(proof(&raw, "U: a\nU: who").is_none());
    }

    #[test]
    fn repeated_prompts_require_every_occurrence_in_order() {
        use zam_core::dialogue::{CLOSE, OPEN};
        let user = |s: &str| json!({"role":"user","content":s});
        let reply = |s: &str| json!({"role":"assistant","content":s});
        let raw = json!({"messages":[user("price"),reply("32"),user("increase"),reply("OK"),
            user("price"),reply("39"),user("why")]});
        assert_eq!(compare(&raw, &raw, "").unwrap().native, "3:1:0:1:2");
        let prove = |body: &str| {
            let pack = format!("{OPEN}{body}{CLOSE}");
            let sent = json!({"messages":[user(&pack),user("why")]});
            compare(&raw, &sent, &pack).map(|p| p.packed)
        };
        assert_eq!(
            prove("U: price\nA: 32\nU: price\nA: 39").as_deref(),
            Some("0+2,2+2")
        );
        for invalid in [
            "U: price",
            "U: price\nU: price\nU: price",
            "U: price\nA: 39\nU: price\nA: 32",
            "U: increase\nU: price\nU: price",
            "U: price\n[…]\nU: price\n[…]",
        ] {
            assert!(prove(invalid).is_none());
        }
        let sent = json!({"messages":[user("price"),user("why")]});
        assert!(compare(&raw, &sent, "").is_none());
        let packed = format!("{OPEN}U: price\nA: 39{CLOSE}");
        let sent = json!({"messages":[user("price"),user("increase"),user(&packed),user("why")]});
        let result = compare(&raw, &sent, &packed).unwrap();
        assert_eq!(
            (result.native.as_str(), result.packed.as_str()),
            ("3:1:0:1", "2+2")
        );
        let bad = packed.replace("39", "32");
        let sent = json!({"messages":[user("price"),user("increase"),user(&bad),user("why")]});
        assert!(compare(&raw, &sent, &bad).is_none());
        let policy = json!({"role":"developer","content":"new"});
        let original =
            json!({"messages":[user("price"),user("price"),reply("39"),policy,user("why")]});
        let moved = json!({"messages":[user("price"),policy,user(&packed),user("why")]});
        assert!(compare(&original, &moved, &packed).is_none());
        let raw = json!({"input":[user("price"),policy,user("price"),user("why")]});
        let moved = json!({"input":[policy,user("price"),user("price"),user("why")]});
        assert!(compare(&raw, &moved, "").is_none());
        let raw = json!({"messages":[user("price\nA"),user("price\nB"),user("why")]});
        let excerpt = user("price\n[…]");
        let sent = json!({"messages":[excerpt,excerpt,user("why")]});
        assert!(compare(&raw, &sent, "").is_none());
    }

    #[test]
    fn packed_user_sources_are_proven_only_in_the_final_body() {
        use zam_core::dialogue::{CLOSE, OPEN};
        let user = |s: &str| json!({"role":"user", "content":s});
        let raw = json!({"messages":[user("a"), user("b"), user("c"), user("now")]});
        let pack = format!("{OPEN}U: b\nU: c{CLOSE}");
        let sent = json!({"messages":[user("a"), user(&pack), user("now")]});
        let proof = compare(&raw, &sent, &pack).unwrap();
        assert_eq!(
            (proof.native.as_str(), proof.packed.as_str(), proof.bytes),
            ("3:1:0", "1,2", pack.len())
        );
        for invalid in ["U: c\nU: b", "U: a", "U: c\nU: c", "U: d", "U: b\nA: c"] {
            let altered = format!("{OPEN}{invalid}{CLOSE}");
            let body = json!({"messages":[user("a"),user(&altered),user("now")]});
            assert!(compare(&raw, &body, &altered).is_none());
            assert!(compare(&raw, &sent, &altered).is_none());
        }
        let raw = json!({"input":raw["messages"]});
        let mut sent = json!({"input":[user("a"),{"role":"user", "content":[
            {"type":"input_text","text":pack},{"type":"input_text","text":"now"}]}]});
        assert_eq!(compare(&raw, &sent, &pack).unwrap().packed, "1,2");
        sent["input"][1]["content"][1]["text"] = json!("then");
        assert!(compare(&raw, &sent, &pack).is_none());
    }
}
