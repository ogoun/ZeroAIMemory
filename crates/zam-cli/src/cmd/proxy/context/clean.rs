//! Clean policy for Responses and Chat. An empty packet is a valid, reusable
//! epoch. The original turn, including tool calls, is never reconstructed.
use super::super::settings::ServerBlocks;
use super::super::state::CleanSpan;
use super::{
    Epoch, ReqInfo, Rewrite, head_hash, masked_pack, merge_packs, text_blocks, text_content,
};
use crate::cmd::hook::Agent;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use zam_core::dialogue::{
    Block, Cost, Kind,
    clean::{
        Pair, acknowledgement, excludes_answers, independent, project, project_with_revocations,
        related,
    },
};
use zam_core::proxy::RequestClass;
use zam_core::snapshot::prompt::{codex_is_insert, codex_user_text, kimi_prompt};

pub(in crate::cmd::proxy) struct Delivery {
    pub cost: Cost,
    pub receipt: (String, usize),
    pub retained: usize,
    pub prefix_bytes: usize,
    pub history_bytes: usize,
    pub kept_bytes: usize,
    pub excerpts: usize,
    pub verified_suffix: bool,
}

struct Turn {
    prompt: String,
    answer: String,
    start: usize,
    end: usize,
    plain: bool,
    single_text: bool,
    tool: bool,
    observation_match: bool,
}

impl Turn {
    fn pair(&self) -> Pair<'_> {
        Pair {
            prompt: &self.prompt,
            answer: &self.answer,
        }
    }
}

pub(in crate::cmd::proxy) fn human(m: &Value, codex: bool) -> String {
    if m["role"] != "user" {
        return String::new();
    }
    let text = if codex {
        match &m["content"] {
            Value::String(s) => codex_user_text([s.as_str()]),
            Value::Array(a) => codex_user_text(a.iter().filter_map(|v| v["text"].as_str())),
            _ => String::new(),
        }
    } else {
        kimi_prompt(&text_content(&m["content"]))
    };
    text.trim().to_owned()
}

// The snapshot filter removes contextual parts from the human query. That
// does not make them disposable when projecting the provider's history.
fn codex_context(m: &Value) -> bool {
    m["role"] == "user"
        && match &m["content"] {
            Value::String(s) => codex_is_insert(s),
            Value::Array(a) => a
                .iter()
                .any(|b| b["text"].as_str().is_some_and(codex_is_insert)),
            _ => false,
        }
}

pub(in crate::cmd::proxy) fn boundary(m: &Value, codex: bool) -> bool {
    matches!(m["role"].as_str(), Some("developer" | "system")) || (codex && codex_context(m))
}

pub(in crate::cmd::proxy) fn protected(m: &Value, codex: bool) -> bool {
    boundary(m, codex) || (!codex && m["role"] == "user" && human(m, false).is_empty())
}

// Codex can refresh directives between two complete plain turns.
// Validate each side independently. An instruction within a tool exchange or
// within a user turn must never be treated as an ordinary boundary.
fn closed_history(history: &[Value], codex: bool) -> Result<(), &'static str> {
    let mut start = 0;
    for (i, m) in history.iter().enumerate() {
        if m["role"] == "system" || (!codex && m["role"] == "developer") {
            return Err("authority_change");
        }
        if m["type"] == "compaction" {
            return Err("native_compaction");
        }
        if m["content"].as_array().is_some_and(|a| {
            a.iter().any(|b| {
                !b["text"].is_string()
                    || b["type"]
                        .as_str()
                        .is_some_and(|ty| !matches!(ty, "text" | "input_text" | "output_text"))
            })
        }) {
            return Err("nontext_history");
        }
        if !boundary(m, codex) {
            continue;
        }
        if !human(m, true).is_empty() {
            return Err("mixed_context");
        }
        // A refresh may have multiple consecutive parts. Validate the
        // exchanges on either side, leaving the entire run in place.
        if i != start {
            let prev = &history[i - 1];
            if prev["role"] != "assistant"
                || text_content(&prev["content"]).trim().is_empty()
                || !prev["tool_calls"].is_null()
            {
                return Err("directive_inside_turn");
            }
            if !super::closed_text(&history[start..i]) {
                return Err("tool_across_directive");
            }
        } else if i == 0 {
            return Err("directive_inside_turn");
        }
        if !history
            .get(i + 1)
            .is_some_and(|next| boundary(next, true) || !human(next, true).is_empty())
        {
            return Err("directive_inside_turn");
        }
        start = i + 1;
    }
    super::closed_text(&history[start..])
        .then_some(())
        .ok_or("unclosed_tools")
}

fn turns(
    items: &[Value],
    first: usize,
    anchor: usize,
    codex: bool,
    query: &str,
) -> Option<Vec<Turn>> {
    let mut result: Vec<Turn> = Vec::new();
    for (i, m) in items.iter().enumerate().take(anchor).skip(first) {
        if boundary(m, codex) {
            continue;
        }
        let prompt = human(m, codex);
        if !prompt.is_empty() {
            if prompt.contains("<session-memory") {
                return None;
            }
            result.push(Turn {
                start: i,
                single_text: m["content"].is_string()
                    || m["content"].as_array().is_some_and(|parts| {
                        parts.len() == 1
                            && parts[0]["text"].is_string()
                            && matches!(parts[0]["type"].as_str(), Some("text" | "input_text"))
                    }),
                plain: text_content(&m["content"]).trim() == prompt
                    && masked_pack(prompt.clone()) == prompt,
                prompt: masked_pack(prompt),
                answer: String::new(),
                end: i + 1,
                tool: false,
                observation_match: false,
            });
        } else {
            let t = result.last_mut()?;
            t.end = i + 1;
            if m["role"] == "assistant" && m["tool_calls"].as_array().is_none_or(Vec::is_empty) {
                let a = masked_pack(text_content(&m["content"]).trim().to_owned());
                t.plain &=
                    t.answer.is_empty() && !a.is_empty() && a == text_content(&m["content"]).trim();
                t.answer = a;
            } else {
                if m["role"] == "tool"
                    || m["type"]
                        .as_str()
                        .is_some_and(|ty| ty.ends_with("_call_output"))
                {
                    let value = if codex { &m["output"] } else { &m["content"] };
                    // Never move untrusted output into a user message. A
                    // match can only retain this closed native exchange.
                    t.tool = true;
                    t.observation_match |= value
                        .as_str()
                        .is_none_or(|out| out.len() > 32768 || related(query, out));
                }
                let fixed_notice = !codex
                    && m["role"] == "user"
                    && text_content(&m["content"])
                        .trim()
                        .starts_with("<system-reminder>");
                t.plain &= fixed_notice;
                if !matches!(m["role"].as_str(), Some("user" | "tool" | "assistant"))
                    && !matches!(
                        m["type"].as_str(),
                        Some(
                            "reasoning"
                                | "function_call"
                                | "custom_tool_call"
                                | "local_shell_call"
                                | "function_call_output"
                                | "custom_tool_call_output"
                                | "local_shell_call_output"
                        )
                    )
                {
                    return None;
                }
            }
        }
    }
    if result.is_empty()
        || result
            .iter()
            .any(|t| t.answer.is_empty() || !super::closed_text(&items[t.start..t.end]))
    {
        return None;
    }
    Some(result)
}

// Keep a table excerpt only in its original role and only when its answer
// was a receipt. Prove it is a subsequence of source lines, not generated
// content. Store positions for retries, never the source text.
fn native_lines(turn: &Turn, view: &str, in_place: bool) -> Option<Vec<usize>> {
    if !turn.plain || view.len() > 768 || turn.answer.len() > 768 {
        return None;
    }
    let text = view.strip_prefix("U: ")?;
    if text.strip_prefix(&turn.prompt).is_some_and(|rest| {
        (rest.is_empty() && acknowledgement(turn.pair()))
            || rest.strip_prefix("\nA: ") == Some(turn.answer.as_str())
    }) {
        return Some(Vec::new());
    }
    if turn.prompt.len() < 1024 || !turn.single_text || !acknowledgement(turn.pair()) {
        return None;
    }
    // At a directive boundary an explicit receipt must also stay in its
    // original role. Accept it only if the exact native reply will follow.
    let text = if in_place {
        text.rsplit_once("\nA: ")
            .filter(|(_, reply)| *reply == turn.answer)
            .map_or(text, |(excerpt, _)| excerpt)
    } else {
        text
    };
    let excerpt = text.strip_suffix("\n[…]")?;
    let mut source = turn.prompt.lines().enumerate();
    let lines = excerpt
        .lines()
        .map(|line| source.find(|(_, s)| *s == line).map(|(i, _)| i))
        .collect::<Option<Vec<_>>>()?;
    (!lines.is_empty()).then_some(lines)
}

// The session can start before the recording hook knows its ID. An earlier
// user turn can disambiguate later records. Only replace a remote selection
// when we can reproduce every Step on the exact, complete recorded suffix.
fn verified_suffix(query: &str, turns: &[Turn], server: &ServerBlocks) -> bool {
    use zam_core::dialogue::{Need, clean::projection_sha256, need};
    let Some(proof) = &server.projection_sha256 else {
        return false;
    };
    if turns.len() < 2
        || turns.len() > 513
        || !server.revoked_pairs.is_empty()
        || need(query, 1) != Need::Hybrid
        || turns
            .iter()
            .any(|t| !t.plain || t.tool || t.prompt.starts_with("/zam cancel "))
    {
        return false;
    }
    let suffix = &turns[1..];
    let first = match server.through_seq.checked_sub(suffix.len() as u64) {
        Some(0) => 1,
        Some(1) => 2,
        _ => return false,
    };
    if projection_sha256(query, suffix.iter().map(Turn::pair)) != *proof {
        return false;
    }
    let pairs = suffix.iter().map(Turn::pair).collect::<Vec<_>>();
    let mut steps = server.blocks.iter().filter(|b| b.kind == Kind::Step);
    for (i, view) in project(query, &pairs).into_iter().enumerate() {
        let Some(text) = view else { continue };
        let Some(b) = steps.next() else { return false };
        let seq = first + i as u64;
        if b.seq != Some(seq)
            || b.source != format!("step:{seq}")
            || !b.required
            || b.stale
            || b.status.as_deref() != Some("answered")
            || b.pair_sha256.as_ref() != Some(&pairs[i].key())
            || b.text != text
            || b.range.is_some()
            || !b.files.is_empty()
            || b.rev != 0
        {
            return false;
        }
    }
    steps.next().is_none()
}

// Keep a selected prompt on the original side of a developer update even
// when its answer must be omitted. Never turn old text into a new request.
fn quote(prompt: &str) -> Option<String> {
    use zam_core::dialogue::{CLOSE, OPEN};
    if prompt.is_empty()
        || prompt.len() > 768
        || ["<session-memory", "</session-memory", "\nU: ", "\nA: "]
            .iter()
            .any(|marker| prompt.contains(marker))
    {
        return None;
    }
    Some(format!("{OPEN}U: {prompt}{CLOSE}"))
}

fn combine(
    query: &str,
    turns: &[Turn],
    codex: bool,
    authority_boundary: bool,
    mut server: ServerBlocks,
    cap: usize,
    epoch: &mut Epoch,
) -> Result<Delivery, &'static str> {
    if server.overflow || server.path != "clean" {
        return Err("required_overflow_or_missing");
    }
    let verified_suffix = verified_suffix(query, turns, &server);
    if verified_suffix {
        // The full projection below supersedes only the reproduced steps.
        // Task state, warnings, decisions and their budgets remain in force.
        server.blocks.retain(|b| b.kind != Kind::Step);
    }
    let receipt = server.receipt.ok_or("no_receipt")?;
    let mut revoked = BTreeMap::new();
    for key in server.revoked_pairs {
        *revoked.entry(key).or_insert(0usize) += 1;
    }
    let mut by_pair = BTreeMap::<_, Vec<usize>>::new();
    let mut remote: Vec<_> = server.blocks.into_iter().map(Some).collect();
    for (index, b) in remote.iter().enumerate().rev() {
        if let Some(b) = b
            && b.kind == Kind::Step
            && !b.stale
            && b.status.as_deref() == Some("answered")
            && let Some(key) = &b.pair_sha256
        {
            by_pair.entry(key.clone()).or_default().push(index);
        }
    }
    // Exclude revoked pairs before following identifiers or "previous".
    let mut cancelled_pairs = Vec::new();
    let active = turns
        .iter()
        .enumerate()
        .filter_map(|(i, turn)| {
            let key = turn.pair().key();
            if let Some(count) = revoked.get_mut(&key)
                && *count > 0
            {
                *count -= 1;
                cancelled_pairs.push(turn.pair());
                return None;
            }
            Some((i, turn, key))
        })
        .collect::<Vec<_>>();
    let views = project_with_revocations(
        query,
        &active.iter().map(|(_, t, _)| t.pair()).collect::<Vec<_>>(),
        &cancelled_pairs,
    );
    let mut duplicates = 0;
    let mut blocks = Vec::new();
    let native = !excludes_answers(query);
    let keep_observations = native && !independent(query);
    let mut excerpt_bytes = 0;
    let mut excerpts = 0;
    let mut retained = 0;
    let mut omitted = turns.len() - active.len();
    for ((i, turn, key), view) in active.into_iter().zip(views) {
        let matched = by_pair
            .get_mut(&key)
            .and_then(Vec::pop)
            .and_then(|j| remote[j].take());
        if keep_observations
            && turn.tool
            && (turn.observation_match || view.is_some() || matched.is_some()
                // An apparent echo may have queried a newer value. The
                // output can be just a number without any field or ID.
                || related(query, &turn.prompt))
        {
            if !blocks.is_empty()
                || matched
                    .as_ref()
                    .is_some_and(|b| view.as_ref() != Some(&b.text))
            {
                return Err("tool_after_pack");
            }
            duplicates += usize::from(matched.is_some());
            epoch.clean_spans.push(CleanSpan {
                start: turn.start,
                end: turn.end,
                lines: Vec::new(),
                quote: false,
            });
            retained += 1;
            continue;
        }
        let Some(text) = view else {
            if let Some(b) = matched {
                blocks.push(b);
            } else {
                omitted += 1;
            }
            continue;
        };
        duplicates += usize::from(matched.is_some());
        // A gap no longer forces later pairs into a new wrapper. Do not
        // reorder a later turn ahead of a step already destined for the pack.
        if native
            && blocks.is_empty()
            && matched.as_ref().is_none_or(|b| b.text == text)
            && let Some(lines) = native_lines(turn, &text, codex && authority_boundary)
        {
            if !lines.is_empty() {
                excerpt_bytes += text.len();
                excerpts += 1;
            }
            if turn.start == epoch.head_n && lines.is_empty() {
                epoch.head_n = turn.end;
            } else {
                epoch.clean_spans.push(CleanSpan {
                    start: turn.start,
                    end: turn.end,
                    lines,
                    quote: false,
                });
            }
            retained += 1;
            continue;
        }
        if codex
            && authority_boundary
            && native
            && blocks.is_empty()
            && turn.plain
            && turn.single_text
            && !turn.tool
            && turn.end == turn.start + 2
            && matched.as_ref().is_none_or(|b| {
                b.text == text && b.files.is_empty() && b.range.is_none() && b.rev == 0
            })
            && text.strip_prefix("U: ") == Some(turn.prompt.as_str())
            && let Some(view) = quote(&turn.prompt)
        {
            excerpt_bytes += view.len();
            epoch.clean_spans.push(CleanSpan {
                start: turn.start,
                end: turn.end,
                lines: Vec::new(),
                quote: true,
            });
            retained += 1;
            continue;
        }
        let mut b = matched.unwrap_or_else(|| Block::new(format!("local:{i}"), Kind::Step, text));
        b.required = true;
        blocks.push(b);
    }
    // Server-only steps may predate the client's native compaction.
    let mut all = remote.into_iter().flatten().collect::<Vec<_>>();
    all.extend(blocks);
    // Only the original positions are safe across changes of authority.
    // Never replay an earlier exchange on the other side of a directive.
    if authority_boundary && all.iter().any(|b| b.kind == Kind::Step) {
        return Err("history_across_directive");
    }
    let available = cap.checked_sub(excerpt_bytes).ok_or("required_overflow")?;
    let (pack, mut cost) = if all.is_empty() {
        (
            String::new(),
            Cost {
                cap,
                estimated: true,
                ..Cost::default()
            },
        )
    } else {
        merge_packs(all, Vec::new(), available).ok_or("required_overflow")?
    };
    cost.duplicates += duplicates;
    cost.omitted += omitted;
    epoch.pack = pack;
    epoch.through_seq = server.through_seq;
    Ok(Delivery {
        cost,
        receipt,
        retained,
        excerpts,
        verified_suffix,
        prefix_bytes: 0,
        history_bytes: 0,
        kept_bytes: 0,
    })
}

fn signature(items: &[Value], epoch: &Epoch) -> String {
    let end = epoch.anchor + epoch.clean_tail;
    format!(
        "clean:{}:{}",
        if epoch.clean_spans.iter().any(|span| span.quote) {
            8
        } else {
            7
        },
        super::sha256(&json!([
            head_hash(items, end),
            epoch.head_n,
            epoch.anchor,
            epoch.clean_spans,
            epoch.pack
        ]))
    )
}

// A Kimi client may append the very same environment reminder to every
// prompt. Omit only interior copies in a uniform run of closed, plain
// exchanges. The initial permissions, first copy and current tail are
// immutable. Inspect the *original* history, so a change in an unselected
// turn or a tool boundary still prevents folding. No text is persisted.
fn foldable_notice(items: &[Value], anchor: usize, tail_len: usize) -> Option<(usize, &Value)> {
    let tail = &items[anchor..anchor + tail_len];
    let [user, notice] = tail else { return None };
    if human(user, false).is_empty() || !plain_notice(notice) {
        return None;
    }
    let start = items[..anchor]
        .iter()
        .position(|m| !human(m, false).is_empty())?;
    let previous = items[start..anchor].split_inclusive(|m| m["role"] == "assistant");
    let mut count = 0;
    for turn in previous {
        let [prompt, middle @ .., answer] = turn else {
            return None;
        };
        let question = human(prompt, false);
        if question.is_empty()
            || text_content(&prompt["content"]).trim() != question
            || answer["role"] != "assistant"
            || !answer["tool_calls"].is_null()
            || middle.last() != Some(notice)
            || !(middle.len() == 1
                || (count == 0
                    && middle.len() == 2
                    && plain_notice(&middle[0])
                    && middle[0] != *notice))
        {
            return None;
        }
        count += 1;
    }
    (count > 1).then_some((start, notice))
}

// Feed the history in wire order including the preamble, excluding the
// current tail. Projection, measurement and verification use the same rule.
pub(in crate::cmd::proxy) fn notice_filter(
    items: &[Value],
    anchor: usize,
    tail_len: usize,
) -> impl FnMut(&Value) -> bool + '_ {
    let fold = foldable_notice(items, anchor, tail_len);
    let mut seen = false;
    let mut i = 0;
    move |m| {
        let keep = fold.is_none_or(|(start, notice)| {
            i < start || m != notice || !std::mem::replace(&mut seen, true)
        });
        i += 1;
        keep
    }
}

// Compare the actual messages in order. Only the exact uniform run approved
// above may lose interior copies. Keep the preamble, first and current copy.
pub(in crate::cmd::proxy) fn preserved(before: &[Value], after: &[Value], codex: bool) -> bool {
    let keep = |m: &&Value| protected(m, codex);
    if before.iter().filter(keep).eq(after.iter().filter(keep)) {
        return true;
    }
    if codex {
        return false;
    }
    let Some(last) = before.iter().rposition(|m| m["role"] == "assistant") else {
        return false;
    };
    let anchor = last + 1;
    let mut filter = notice_filter(before, anchor, before.len() - anchor);
    before[..anchor]
        .iter()
        .filter(|m| filter(m))
        .chain(&before[anchor..])
        .filter(keep)
        .eq(after.iter().filter(keep))
}

pub(in crate::cmd::proxy) fn plain_notice(m: &Value) -> bool {
    if m["role"] != "user" || !m.as_object().is_some_and(|o| o.len() == 2) {
        return false;
    }
    let Some(text) = m["content"].as_str() else {
        return false;
    };
    text.strip_prefix("<system-reminder>")
        .and_then(|s| s.strip_suffix("</system-reminder>"))
        .is_some_and(|s| !s.contains("<system-reminder") && !s.contains("</system-reminder>"))
}

fn append_history(
    rewritten: &mut Vec<Value>,
    items: &[Value],
    epoch: &Epoch,
    codex: bool,
) -> Result<(), &'static str> {
    let mut at = epoch.head_n;
    for span in &epoch.clean_spans {
        if span.start < at || span.start >= span.end || span.end > epoch.anchor {
            return Err("invalid_range");
        }
        append_notices(rewritten, &items[at..span.start], codex);
        let mut user = items[span.start].clone();
        if span.quote {
            let prompt = human(&user, codex);
            if !codex
                || !span.lines.is_empty()
                || span.end != span.start + 2
                || items[span.start + 1]["role"] != "assistant"
                || text_content(&user["content"]).trim() != prompt
            {
                return Err("invalid_quote");
            }
            let view = Value::String(quote(&prompt).ok_or("invalid_quote")?);
            match &mut user["content"] {
                s @ Value::String(_) => *s = view,
                Value::Array(parts) if parts.len() == 1 && parts[0]["text"].is_string() => {
                    parts[0]["text"] = view;
                }
                _ => return Err("invalid_quote"),
            }
            rewritten.push(user);
            at = span.end;
            continue;
        }
        if !span.lines.is_empty() {
            let prompt = human(&user, codex);
            let mut lines = span.lines.iter().peekable();
            let mut excerpt = String::new();
            for (i, s) in prompt.lines().enumerate() {
                if lines.next_if_eq(&&i).is_some() {
                    excerpt.push_str(s);
                    excerpt.push('\n');
                }
            }
            if lines.next().is_some() {
                return Err("invalid_excerpt");
            }
            excerpt.push_str("[…]");
            if user["content"].is_string() {
                user["content"] = Value::String(excerpt);
            } else {
                user["content"][0]["text"] = Value::String(excerpt);
            }
        }
        rewritten.push(user);
        rewritten.extend_from_slice(&items[span.start + 1..span.end]);
        at = span.end;
    }
    append_notices(rewritten, &items[at..epoch.anchor], codex);
    Ok(())
}

fn append_notices(out: &mut Vec<Value>, gap: &[Value], codex: bool) {
    // Permission and environment updates outlive the skipped exchange.
    // Only notice_filter can remove identical Kimi reminders.
    for m in gap {
        if protected(m, codex) {
            out.push(m.clone());
        }
    }
}

pub(in crate::cmd::proxy) fn rewrite(
    body: &Value,
    info: &ReqInfo,
    previous: Option<&Epoch>,
    cap: usize,
    fetch: impl FnOnce(&str) -> Option<ServerBlocks>,
) -> Result<(Rewrite, Option<Delivery>), &'static str> {
    if info.class != RequestClass::Main
        || info.sub_id.is_some()
        || info.compaction
        || !matches!(info.agent, Agent::Kimi | Agent::Codex)
        || !body["previous_response_id"].is_null()
    {
        return Err("outside_main");
    }
    let key = info.turn_key.as_ref().ok_or("no_turn")?;
    let codex = info.agent == Agent::Codex;
    let field = if codex { "input" } else { "messages" };
    let items = body[field].as_array().ok_or("shape")?;
    let prior = previous.filter(|e| !e.disabled && &e.turn_key == key && !info.turn_start);
    let (epoch, mut delivery) = if let Some(e) = prior {
        if e.anchor >= items.len()
            || e.head_n > e.anchor
            || e.clean_tail == 0
            || e.clean_tail > items.len() - e.anchor
            || e.head_sha256 != signature(items, e)
        {
            return Err("changed_prefix");
        }
        (e.clone(), None)
    } else {
        if !codex && (!info.turn_start || previous.is_some_and(|e| &e.turn_key == key)) {
            return Err("continuation");
        }
        let anchor = items
            .iter()
            .rposition(|m| m["role"] == "assistant")
            .ok_or("initial")?
            + 1;
        let current = &items[anchor..];
        if current.is_empty()
            || current
                .iter()
                .any(|m| !matches!(m["role"].as_str(), Some("user" | "system" | "developer")))
        {
            return Err("continuation");
        }
        let prompts = current
            .iter()
            .map(|m| human(m, codex))
            .filter(|q| !q.is_empty())
            .collect::<Vec<_>>();
        let query = prompts.join("\n");
        if query.is_empty() || query.len() > 8192 || query.contains("<session-memory") {
            return Err("ambiguous_prompt");
        }
        let first = items[..anchor]
            .iter()
            .position(|m| !human(m, codex).is_empty())
            .ok_or("no_history")?;
        if items[..first]
            .iter()
            .any(|m| !matches!(m["role"].as_str(), Some("user" | "system" | "developer")))
        {
            return Err("unsupported_prefix");
        }
        closed_history(&items[first..anchor], codex)?;
        let turns = turns(items, first, anchor, codex, &query).ok_or("unfinished_or_unknown")?;
        // A final answer is not proof of what appeared in an earlier tool
        // result. Preserve the source when that observation is requested.
        if items[first..anchor].iter().any(|m| {
            m["role"] == "tool"
                || m["type"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("_call_output"))
        }) {
            let q = query.to_lowercase();
            if [
                "command output",
                "observed value",
                "what did you see",
                "what did you read",
                "what did the command",
                "what did the tool",
                "tool output",
                "tool result",
                "file contents",
                "log ",
                "stderr",
                "stdout",
                "вывод",
                "что показал",
                "содержим",
                "что прочитал",
                "логе",
                "результат команд",
                "результат инструмент",
                "ошибк",
            ]
            .iter()
            .any(|s| q.contains(s))
            {
                return Err("observation_required");
            }
        }
        let mut epoch = Epoch {
            head_n: first,
            clean_tail: current.len(),
            turn_key: key.clone(),
            anchor,
            ..Epoch::default()
        };
        let query = masked_pack(query);
        let server = fetch(&query).ok_or("unavailable")?;
        let boundary = items[first..].iter().any(|m| boundary(m, codex));
        let mut delivery = combine(&query, &turns, codex, boundary, server, cap, &mut epoch)?;
        epoch.head_sha256 = signature(items, &epoch);
        delivery.prefix_bytes = serde_json::to_vec(&items[..first])
            .unwrap_or_default()
            .len();
        delivery.history_bytes = serde_json::to_vec(&items[first..anchor])
            .unwrap_or_default()
            .len();
        (epoch, Some(delivery))
    };
    let mut rewritten = items[..epoch.head_n].to_vec();
    append_history(&mut rewritten, items, &epoch, codex)?;
    if !codex {
        rewritten.retain(notice_filter(items, epoch.anchor, epoch.clean_tail));
    }
    if let Some(stats) = &mut delivery {
        stats.kept_bytes = serde_json::to_vec(&rewritten)
            .unwrap_or_default()
            .len()
            .saturating_sub(stats.prefix_bytes);
    }
    let mut tail = items[epoch.anchor..].to_vec();
    if !epoch.pack.is_empty() {
        if codex {
            let user = tail
                .iter_mut()
                .find(|m| !human(m, true).is_empty())
                .ok_or("missing_anchor")?;
            if codex_context(user) {
                return Err("mixed_context");
            }
            let mut content = match &user["content"] {
                Value::String(_) => text_blocks(&user["content"], "input_text"),
                Value::Array(parts) if parts.iter().all(Value::is_object) => parts.clone(),
                _ => return Err("shape"),
            };
            content.insert(0, json!({"type":"input_text","text":epoch.pack}));
            user["content"] = Value::Array(content);
        } else {
            rewritten.push(json!({"role":"user","content":epoch.pack}));
        }
    }
    rewritten.extend(tail);
    let mut out = body.clone();
    out[field] = Value::Array(rewritten);
    Ok((Rewrite { body: out, epoch }, delivery))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::proxy::classify::classify_headers;

    fn server() -> ServerBlocks {
        ServerBlocks {
            blocks: vec![],
            through_seq: 4,
            path: "clean",
            overflow: false,
            revoked_pairs: vec![],
            projection_sha256: None,
            receipt: Some(("a".repeat(64), 0)),
            shadow: None,
        }
    }

    #[test]
    fn empty_epoch_removes_first_question_without_touching_authority_or_tool_tail() {
        for agent in [Agent::Codex, Agent::Kimi] {
            let mut info = classify_headers(agent, &[]);
            info.turn_key = Some("new".into());
            info.turn_start = agent == Agent::Kimi;
            let field = if agent == Agent::Codex {
                "input"
            } else {
                "messages"
            };
            let mut body = json!({"model":"test","tools":[{"name":"test"}]});
            body[field] = json!([
                {"role":"system","content":"rules"},
                {"type":"message","role":"user","content":"Old project, never publish."},
                {"type":"message","role":"assistant","content":"Understood."},
                {"type":"message","role":"user","content":"56+23?"}
            ]);
            let (r, stats) = rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap();
            assert_eq!(stats.unwrap().cost.total, 0);
            assert!(r.epoch.pack.is_empty());
            assert_eq!(r.body[field], json!([body[field][0], body[field][3]]));
            assert_eq!(r.body["tools"], body["tools"]);
            info.turn_start = false;
            body[field].as_array_mut().unwrap().extend([
                json!({"type":"function_call","call_id":"c"}),
                json!({"type":"function_call_output","call_id":"c","output":"tail"}),
            ]);
            let (again, stats) = rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).unwrap();
            assert!(stats.is_none());
            assert_eq!(
                &again.body[field].as_array().unwrap()[2..],
                &body[field].as_array().unwrap()[4..]
            );
            body[field][3]["content"] = json!("changed");
            assert!(rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).is_err());
        }
    }

    #[test]
    fn codex_context_updates_survive_unrelated_questions_and_retries() {
        use crate::cmd::proxy::state::evidence::compare;
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let rules =
            "# AGENTS.md instructions for /fixture\n<INSTRUCTIONS>\nReview only.\n</INSTRUCTIONS>";
        let body = json!({"input":[
            {"role":"user","content":"Weather in Paris?"},
            {"role":"assistant","content":"Cloudy."},
            {"role":"user","content":[{"type":"input_text","text":rules}]},
            {"role":"user","content":"<environment_context>new directory</environment_context>"},
            {"role":"user","content":"Weather tomorrow?"},
            {"role":"assistant","content":"Clear."},
            {"role":"user","content":"17+24?"}
        ]});
        let (r, _) = rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap();
        let expected = json!([body["input"][2], body["input"][3], body["input"][6]]);
        assert_eq!(r.body["input"], expected);
        assert_eq!(compare(&body, &r.body, "").unwrap().native, "2:1");
        let mut lost = r.body.clone();
        lost["input"].as_array_mut().unwrap().remove(0);
        assert_eq!(compare(&body, &lost, "").unwrap().native, "2:0");
        let (retry, _) = rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).unwrap();
        assert_eq!(retry.body, r.body);
        let mut mixed = body.clone();
        mixed["input"][2]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"input_text","text":"old task"}));
        assert!(rewrite(&mixed, &info, None, 4096, |_| Some(server())).is_err());
        let mut inside = body.clone();
        inside["input"].as_array_mut().unwrap().swap(1, 2);
        assert!(rewrite(&inside, &info, None, 4096, |_| Some(server())).is_err());
    }

    #[test]
    fn kimi_distinct_notices_cannot_disappear_with_an_unrelated_turn() {
        use crate::cmd::proxy::state::evidence::compare;
        let mut info = classify_headers(Agent::Kimi, &[]);
        info.turn_key = Some("new".into());
        info.turn_start = true;
        let body = json!({"messages":[
            {"role":"user","content":"Old report."},
            {"role":"user","content":"<system-reminder>preview</system-reminder>"},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"Another report."},
            {"role":"user","content":"<system-reminder>read only</system-reminder>"},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"17+24?"}
        ]});
        let (r, _) = rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap();
        assert_eq!(
            r.body["messages"],
            json!([
                body["messages"][1],
                body["messages"][4],
                body["messages"][6]
            ])
        );
        assert_eq!(compare(&body, &r.body, "").unwrap().native, "2:1");
        let mut lost = r.body.clone();
        lost["messages"].as_array_mut().unwrap().remove(1);
        assert_eq!(compare(&body, &lost, "").unwrap().native, "2:0");
        info.turn_start = false;
        let (retry, _) = rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).unwrap();
        assert_eq!(retry.body, r.body);
    }

    #[test]
    fn kimi_folds_only_identical_interior_notices_in_plain_chains() {
        let mut info = classify_headers(Agent::Kimi, &[]);
        info.turn_key = Some("new".into());
        info.turn_start = true;
        let reminder = json!({"role":"user","content":"<system-reminder>same</system-reminder>"});
        let body = json!({"messages":[
            {"role":"system","content":"rules"},
            {"role":"user","content":"River station."},
            {"role":"user","content":"<system-reminder>rights</system-reminder>"},
            reminder, {"role":"assistant","content":"OK"},
            {"role":"user","content":"River forecast."},
            reminder, {"role":"assistant","content":"Clouds","reasoning_content":"dummy"},
            {"role":"user","content":"River?"}, reminder
        ]});
        let run = |v: &Value| rewrite(v, &info, None, 1024, |_| Some(server())).unwrap().0;
        let result = run(&body);
        let mut expected = body.clone();
        expected["messages"].as_array_mut().unwrap().remove(6);
        assert_eq!(result.body, expected);
        let proof = crate::cmd::proxy::state::evidence::compare(&body, &result.body, "").unwrap();
        assert!(proof.native.starts_with("2:1:"));
        for index in [3, 6, 9] {
            let mut other = body.clone();
            other["messages"][index]["content"] = json!("<system-reminder>diff</system-reminder>");
            assert_eq!(run(&other).body, other);
        }
        let mut mixed = body.clone();
        for index in [3, 6, 9] {
            mixed["messages"][index]["flag"] = json!(true);
        }
        assert_eq!(run(&mixed).body, mixed);
        let mut omitted = body.clone();
        omitted["messages"][1]["content"] = json!("Roses.");
        let kept = run(&omitted);
        assert_eq!(kept.body["messages"][1], body["messages"][2]);
        assert_eq!(kept.body["messages"][2], reminder);
        assert_eq!(kept.body["messages"].as_array().unwrap().len(), 7);
        let mut retry = body.clone();
        let more = json!({"role":"assistant","tool_calls":[{"id":"c"}]});
        retry["messages"].as_array_mut().unwrap().push(more.clone());
        expected["messages"].as_array_mut().unwrap().push(more);
        info.turn_start = false;
        assert_eq!(
            rewrite(&retry, &info, Some(&result.epoch), 0, |_| panic!())
                .unwrap()
                .0
                .body,
            expected
        );
    }

    #[test]
    fn kimi_protects_initial_permissions_and_reuses_relevant_prefix() {
        let mut info = classify_headers(Agent::Kimi, &[]);
        info.turn_key = Some("new".into());
        info.turn_start = true;
        let mut body = json!({"messages":[
            {"role":"system","content":"rules"},
            {"role":"user","content":"Never publish the report"},
            {"role":"user","content":"<system-reminder>permissions</system-reminder>"},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"Preview the report"}
        ]});
        let (r, stats) = rewrite(&body, &info, None, 1024, |_| Some(server())).unwrap();
        assert_eq!(r.body, body);
        assert_eq!(stats.unwrap().retained, 1);
        body["messages"][4]["content"] = json!("2 + 3");
        let (r, _) = rewrite(&body, &info, None, 1024, |_| Some(server())).unwrap();
        assert_eq!(
            r.body["messages"],
            json!([
                body["messages"][0],
                body["messages"][2],
                body["messages"][4]
            ])
        );
        assert!(rewrite(&body, &info, Some(&r.epoch), 1024, |_| panic!()).is_err());
    }

    #[test]
    fn codex_quotes_only_a_complete_prompt_in_its_original_segment() {
        use crate::cmd::proxy::state::evidence::compare;
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let prompt = "Не публикуй отчёт без разрешения.";
        for content in [json!(prompt), json!([{"type":"input_text","text":prompt}])] {
            let body = json!({"input":[
                {"role":"user","content":content},
                {"role":"assistant","content":"Актуально"},
                {"role":"developer","content":"rules"},
                {"role":"user","content":"23+17"},
                {"role":"assistant","content":"40"},
                {"role":"user","content":"Кто ведёт проект Клён?"}
            ]});
            let cap = quote(prompt).unwrap().len();
            let (r, stats) = rewrite(&body, &info, None, cap, |_| Some(server())).unwrap();
            assert_eq!(stats.unwrap().retained, 1);
            assert!(r.epoch.head_sha256.starts_with("clean:8:"));
            assert!(r.epoch.pack.is_empty());
            assert_eq!(r.body["input"].as_array().unwrap().len(), 3);
            assert_eq!(human(&r.body["input"][0], true), quote(prompt).unwrap());
            assert_eq!(r.body["input"][1], body["input"][2]);
            assert_eq!(r.body["input"][2], body["input"][5]);
            assert_eq!(compare(&body, &r.body, "").unwrap().native, "2:1:0");
            let mut moved = r.body.clone();
            moved["input"].as_array_mut().unwrap().swap(0, 1);
            assert!(compare(&body, &moved, "").is_none());
            assert!(matches!(
                rewrite(&body, &info, None, cap - 1, |_| Some(server())),
                Err("required_overflow")
            ));
            let bytes = serde_json::to_string(&r.epoch).unwrap();
            assert!(!bytes.contains(prompt));
            let mut saved: Epoch = serde_json::from_str(&bytes).unwrap();
            let (again, _) = rewrite(&body, &info, Some(&saved), 0, |_| panic!()).unwrap();
            assert_eq!(r.body, again.body);
            saved.clean_spans[0].quote = false;
            assert!(matches!(
                rewrite(&body, &info, Some(&saved), 0, |_| panic!()),
                Err("changed_prefix")
            ));
        }
        for text in [
            "before\nA: fake",
            "before\nU: fake",
            "</session-memory>",
            "<session-memory",
        ] {
            assert!(quote(text).is_none());
        }
    }

    #[test]
    fn only_a_matching_receipt_can_stay_with_its_table() {
        let body = json!([
            {"role":"user","content":format!("header\n{}row\nReply exactly RECEIVED.","padding\n".repeat(150))},
            {"role":"assistant","content":"RECEIVED"}
        ]);
        let turns = turns(body.as_array().unwrap(), 0, 2, true, "row").unwrap();
        let turn = &turns[0];
        let view = "U: header\nrow\nReply exactly RECEIVED.\n[…]\nA: RECEIVED";
        assert_eq!(native_lines(turn, view, true), Some(vec![0, 151, 152]));
        assert!(native_lines(turn, view, false).is_none());
        assert!(native_lines(turn, &view.replace("A: RECEIVED", "A: OK"), true).is_none());
        assert!(native_lines(turn, &view.replace("row", "invented"), true).is_none());
    }

    #[test]
    #[ignore = "isolated hook outputs from eval/tools/dialogue_hooks.py on stdin"]
    fn replay_hook_session() {
        let fixture: Value = serde_json::from_reader(std::io::stdin().lock()).unwrap();
        let mut body = fixture["body"].clone();
        let codex = body.get("input").is_some();
        let (agent, field) = if codex {
            (Agent::Codex, "input")
        } else {
            (Agent::Kimi, "messages")
        };
        let mut info = classify_headers(agent, &[]);
        let pair = fixture["retry"].as_array().unwrap();
        assert_eq!(pair.len(), 2);
        assert!(super::super::closed_text(pair));
        for turn in ["debug", "switch"] {
            info.turn_key = Some(turn.into());
            info.turn_start = !codex;
            let (r, _) = rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap();
            let raw = body[field].as_array().unwrap();
            let sent = r.body[field].as_array().unwrap();
            assert!(preserved(raw, sent, codex));
            assert_eq!(r.body["tools"], body["tools"]);
            let anchor = r.epoch.anchor;
            assert!(sent.ends_with(&raw[anchor..]));
            let exchanges: Vec<_> = sent[..sent.len() - (raw.len() - anchor)]
                .iter()
                .filter(|m| !protected(m, codex))
                .cloned()
                .collect();
            assert!(super::super::closed_text(&exchanges));
            if turn == "debug" {
                // Merely checking that no calls dangle misses a lost pair.
                assert_eq!(sent, raw);
            } else {
                assert!(exchanges.is_empty());
            }
            // A retry must reuse the whole projection. A new tool exchange
            // within this turn must reach the provider once, in wire order.
            info.turn_start = false;
            let repeat = |b: &Value| {
                rewrite(b, &info, Some(&r.epoch), 0, |_| panic!())
                    .unwrap()
                    .0
                    .body
            };
            assert_eq!(repeat(&body), r.body);
            let mut more = body.clone();
            more[field].as_array_mut().unwrap().extend_from_slice(pair);
            let mut expected = r.body.clone();
            expected[field]
                .as_array_mut()
                .unwrap()
                .extend_from_slice(pair);
            assert_eq!(repeat(&more), expected);
            println!(
                "HOOK_SESSION {turn} {} {}",
                serde_json::to_vec(&body).unwrap().len(),
                serde_json::to_vec(&r.body).unwrap().len()
            );
            if turn == "debug" {
                body[field]
                    .as_array_mut()
                    .unwrap()
                    .extend_from_slice(fixture["switch"].as_array().unwrap());
            }
        }
    }

    #[test]
    #[ignore = "synthetic input from eval/tools/dialogue_proxy_window.py on stdin"]
    fn replay_clean_prefix_window() {
        use crate::cmd::proxy::state::evidence::compare;
        // Feed only fixed synthetic pairs. Test the actual rewrite including
        // retry, receipt checks and placement. No credentials or model calls.
        let stories: BTreeMap<String, Vec<(String, String)>> =
            serde_json::from_reader(std::io::stdin().lock()).unwrap();
        for (scene, story) in stories {
            for (agent, field) in [(Agent::Codex, "input"), (Agent::Kimi, "messages")] {
                let mut info = classify_headers(agent, &[]);
                let mut items = Vec::new();
                for (i, (prompt, answer)) in story.iter().enumerate() {
                    let mut user = json!({"role":"user","content":prompt});
                    if agent == Agent::Codex {
                        user["content"] = json!([{"type":"input_text","text":prompt}]);
                    }
                    items.push(user);
                    let body = json!({(field):items});
                    let mut row = json!({"scene":scene, "field":field, "turn":i, "raw":body});
                    if i > 0 {
                        info.turn_key = Some(i.to_string());
                        info.turn_start = agent == Agent::Kimi;
                        let (r, _) = rewrite(&body, &info, None, 4096, |_| Some(server()))
                            .unwrap_or_else(|e| panic!("{scene} {field} {i}: {e}"));
                        let proof = compare(&body, &r.body, &r.epoch.pack)
                            .unwrap_or_else(|| panic!("unverified {scene} {field} {i}"));
                        info.turn_start = false;
                        let (retry, _) =
                            rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).unwrap();
                        assert_eq!(retry.body, r.body);
                        row["sent"] = r.body;
                        row["native"] = json!(proof.native);
                        row["packed"] = json!(proof.packed);
                    }
                    println!("PROXY_WINDOW {row}");
                    items.push(json!({"role":"assistant","content":answer}));
                }
            }
        }
    }

    #[test]
    #[ignore = "offline replay of the frozen Python fixture, requires python on PATH"]
    fn codex_festival_preserves_sources_at_every_closed_boundary() {
        use crate::cmd::proxy::state::evidence::compare;
        // Reuse the exact fixture instead of maintaining another copy of its
        // tables, answers or labels. No provider, session or server is opened.
        let output = std::process::Command::new("python")
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../eval/tools"))
            .args(["-I", "-B", "-S", "-c",
                "import json,runpy;print(json.dumps(runpy.run_path('dialogue_festival.py')['festival']()))"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let story: Vec<(String, String)> = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(story.len(), 17);
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let mut items = Vec::<Value>::new();
        let mut checked = 0;
        let mut quoted = 0;
        for (i, (prompt, answer)) in story.iter().enumerate() {
            items.push(json!({"role":"user","content":[{"type":"input_text","text":prompt}]}));
            let run = |body: Value| {
                let (r, _) =
                    rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap_or_else(|e| {
                        let boundary = body["input"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .position(|m| m["role"] == "developer");
                        panic!("turn {i}, directive at {boundary:?}: {e}");
                    });
                let proof = compare(&body, &r.body, &r.epoch.pack).unwrap();
                assert!(proof.native.starts_with(&format!("{i}:1")));
                let mut ids = proof
                    .native
                    .split(':')
                    .skip(2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                if proof.packed != "-" {
                    ids.extend(
                        proof
                            .packed
                            .split(',')
                            .map(|s| s.split('+').next().unwrap().to_owned()),
                    );
                }
                (ids, r.epoch.clean_spans.iter().any(|span| span.quote))
            };
            if i > 0 {
                let baseline = run(json!({"input":items})).0;
                for j in 1..=i {
                    let mut with_update = items.clone();
                    with_update.insert(
                        2 * j,
                        json!({"role":"developer","content":"updated policy"}),
                    );
                    let (ids, used_quote) = run(json!({"input":with_update}));
                    assert_eq!(ids, baseline, "turn {i}, boundary {j}");
                    checked += 1;
                    quoted += usize::from(used_quote);
                }
            }
            items.push(json!({"role":"assistant","content":answer}));
        }
        assert_eq!(checked, 136);
        assert!(quoted > 0);
        println!("verified placements {checked}, with an in-place quote {quoted}");
    }

    #[test]
    fn codex_keeps_directives_in_order_and_never_moves_earlier_answers_across_them() {
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let mut body = json!({"input":[
            {"role":"system","content":"rules"},
            {"role":"user","content":"Old case"},
            {"role":"assistant","content":"resolved"},
            {"role":"developer","content":"first update"},
            {"role":"user","content":"Question about Paris"},
            {"role":"assistant","content":"Louvre"},
            {"role":"developer","content":"second update"},
            {"role":"user","content":"Review Orchard"}
        ]});
        let remote = || {
            let mut task = Block::new("k:task".into(), Kind::Task, "Orchard in sector 3".into());
            task.required = true;
            Some(ServerBlocks {
                blocks: vec![task],
                ..server()
            })
        };
        let (r, stats) = rewrite(&body, &info, None, 4096, |_| remote()).unwrap();
        assert_eq!(stats.unwrap().retained, 0);
        let result = r.body["input"].as_array().unwrap();
        assert_eq!(
            &result[..3],
            &[
                body["input"][0].clone(),
                body["input"][3].clone(),
                body["input"][6].clone()
            ]
        );
        assert_eq!(result.len(), 4);
        assert!(result[3].to_string().contains("sector 3"));
        assert!(!r.body.to_string().contains("Louvre"));
        body["input"][7]["content"] = json!("Details about Paris");
        assert!(rewrite(&body, &info, Some(&r.epoch), 4096, |_| panic!()).is_err());
        let (r, stats) = rewrite(&body, &info, None, 4096, |_| remote()).unwrap();
        assert_eq!(stats.unwrap().retained, 1);
        assert_eq!(
            &r.body["input"].as_array().unwrap()[1..5],
            &body["input"].as_array().unwrap()[3..7]
        );
        assert!(!r.epoch.pack.contains("Louvre"));
        let mut extra = server();
        extra
            .blocks
            .push(Block::new("step:1".into(), Kind::Step, "Paris".into()));
        assert!(matches!(
            rewrite(&body, &info, None, 4096, |_| Some(extra)),
            Err("history_across_directive")
        ));
        body["input"][7]["content"] = json!("1+3");
        body["input"][3]["role"] = json!("system");
        assert!(rewrite(&body, &info, None, 4096, |_| panic!()).is_err());
    }

    #[test]
    fn tool_only_fact_stays_in_the_original_closed_exchange() {
        for agent in [Agent::Codex, Agent::Kimi] {
            let mut info = classify_headers(agent, &[]);
            info.turn_key = Some("new".into());
            info.turn_start = agent == Agent::Kimi;
            let (field, call, result) = if agent == Agent::Codex {
                (
                    "input",
                    json!({"type":"function_call","name":"read","call_id":"c"}),
                    json!({"type":"function_call_output","call_id":"c","output":"HY-19 routing: Odesa"}),
                )
            } else {
                (
                    "messages",
                    json!({"role":"assistant","tool_calls":[{"id":"c"}]}),
                    json!({"role":"tool","tool_call_id":"c","content":"HY-19 routing: Odesa"}),
                )
            };
            let mut body = json!({});
            body[field] = json!([
                {"role":"user","content":"Talk about music"},
                {"role":"assistant","content":"Jazz"},
                {"role":"user","content":"Inspect the directory"},
                call, result,
                {"role":"assistant","content":"Done"},
                {"role":"user","content":"Куда следует HY-19?"}
            ]);
            let apply = |body: &Value| {
                rewrite(body, &info, None, 4096, |_| Some(server()))
                    .unwrap()
                    .0
            };
            let selected = apply(&body);
            assert!(selected.epoch.pack.is_empty());
            for prompt in [
                "Continue debugging.",
                "Please continue checking.",
                "Продолжай.",
            ] {
                let mut follow = body.clone();
                follow[field][6]["content"] = json!(prompt);
                assert_eq!(
                    apply(&follow).body[field].as_array().unwrap(),
                    &follow[field].as_array().unwrap()[2..]
                );
            }
            assert_eq!(
                selected.body[field].as_array().unwrap(),
                &body[field].as_array().unwrap()[2..]
            );
            let mut changed = body.clone();
            changed[field][0]["content"] = json!("HY-19 price: 80.");
            changed[field][1]["content"] = json!("OK");
            changed[field][2]["content"] = json!("Price of HY-19?");
            let value = if agent == Agent::Codex {
                "output"
            } else {
                "content"
            };
            changed[field][4][value] = json!("Correction: 95.");
            changed[field][5]["content"] = json!("80");
            changed[field][6]["content"] = json!("Current price of HY-19?");
            assert_eq!(apply(&changed).body[field], changed[field]);
            body[field][6]["content"] = json!("2 + 5");
            assert_eq!(apply(&body).body[field], json!([body[field][6]]));
            body[field][6]["content"] = json!("Куда следует HY-19?");
            let revoked = rewrite(&body, &info, None, 4096, |_| {
                Some(ServerBlocks {
                    revoked_pairs: vec![zam_core::dialogue::pair_sha256(
                        "Inspect the directory",
                        "Done",
                    )],
                    ..server()
                })
            })
            .unwrap()
            .0;
            assert_eq!(revoked.body[field], json!([body[field][6]]));
            body[field]
                .as_array_mut()
                .unwrap()
                .insert(4, json!({"role":"user","content":"Another request"}));
            assert!(rewrite(&body, &info, None, 4096, |_| panic!()).is_err());
        }
    }

    #[test]
    fn uncertain_tool_data_and_authority_changes_pass_through() {
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let mut body = json!({"input":[
            {"type":"message","role":"user","content":"Open docs"},
            {"type":"function_call","name":"read","call_id":"c"},
            {"type":"function_call_output","call_id":"c","output":"first line"},
            {"type":"message","role":"assistant","content":"Done"},
            {"type":"message","role":"user","content":"Quote the first line of the tool output"}
        ]});
        assert!(rewrite(&body, &info, None, 1024, |_| panic!()).is_err());
        body["input"][4]["content"] = json!("2+2");
        body["input"][2]["call_id"] = json!("other");
        assert!(rewrite(&body, &info, None, 1024, |_| panic!()).is_err());
        body["input"][2]["call_id"] = json!("c");
        body["input"].as_array_mut().unwrap().insert(
            3,
            json!({"type":"message","role":"developer","content":"new"}),
        );
        assert!(rewrite(&body, &info, None, 1024, |_| panic!()).is_err());
    }

    #[test]
    fn late_registration_needs_a_complete_reproducible_projection() {
        use zam_core::dialogue::clean::projection_sha256;
        let query = "What is the timeout of Quartz?";
        let body = json!({"input":[
            {"role":"user","content":"Quartz maps to JB-208."},
            {"role":"assistant","content":"OK"},
            {"role":"developer","content":"keep order"},
            {"role":"user","content":"JB-208 timeout: 1250."},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"JB-280 timeout: 1520."},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":query}
        ]});
        let mut history = turns(body["input"].as_array().unwrap(), 0, 7, true, query).unwrap();
        let pairs = history.iter().skip(1).map(Turn::pair).collect::<Vec<_>>();
        let proof = projection_sha256(query, pairs.iter().copied());
        assert_ne!(proof, projection_sha256(query, pairs.iter().rev().copied()));
        let mut blocks = Vec::new();
        for (i, text) in project(query, &pairs).into_iter().enumerate() {
            let mut b = Block::new(format!("step:{}", i + 1), Kind::Step, text.unwrap());
            b.pair_sha256 = Some(pairs[i].key());
            b.seq = Some(i as u64 + 1);
            b.status = Some("answered".into());
            b.required = true;
            blocks.push(b);
        }
        let mut task = Block::new("k:task".into(), Kind::Task, "Only preview".into());
        task.required = true;
        blocks.push(task);
        let remote = || ServerBlocks {
            through_seq: 2,
            blocks: blocks.clone(),
            projection_sha256: Some(proof.clone()),
            ..server()
        };
        assert!(verified_suffix(query, &history, &remote()));
        let mut late = remote();
        late.through_seq = 3;
        assert!(!verified_suffix(query, &history, &late));
        for (i, b) in late.blocks[..2].iter_mut().enumerate() {
            b.seq = Some(i as u64 + 2);
            b.source = format!("step:{}", i + 2);
        }
        assert!(verified_suffix(query, &history, &late));
        late.through_seq = 4;
        assert!(!verified_suffix(query, &history, &late));
        assert!(!verified_suffix("another query", &history, &remote()));
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let (r, stats) = rewrite(&body, &info, None, 4096, |_| Some(remote())).unwrap();
        assert_eq!(stats.unwrap().retained, 2);
        assert_eq!(
            &r.body["input"].as_array().unwrap()[..5],
            &body["input"].as_array().unwrap()[..5]
        );
        assert!(r.epoch.pack.contains("Only preview"));
        assert!(!r.body.to_string().contains("1520"));
        let mut bad = remote();
        bad.blocks[1].text.push('!');
        assert!(matches!(
            rewrite(&body, &info, None, 4096, |_| Some(bad)),
            Err("history_across_directive")
        ));
        let mut bad = remote();
        bad.blocks.remove(1);
        assert!(!verified_suffix(query, &history, &bad));
        let mut bad = remote();
        bad.revoked_pairs.push("other".into());
        assert!(!verified_suffix(query, &history, &bad));
        history[0].tool = true;
        assert!(!verified_suffix(query, &history, &remote()));
        history[0].tool = false;
        history[2].answer.push('!');
        assert!(!verified_suffix(query, &history, &remote()));
    }

    #[test]
    fn matched_pair_once_revocation_overflow_and_unknowns() {
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let mut body = json!({"input":[
            {"type":"message","role":"user","content":"Old unrelated question about colors"},
            {"type":"message","role":"assistant","content":"Red"},
            {"type":"message","role":"user","content":"Only preview the report"},
            {"type":"message","role":"assistant","content":"OK"},
            {"type":"message","role":"user","content":"What about the report?"}
        ]});
        let key = zam_core::dialogue::pair_sha256("Only preview the report", "OK");
        let remote = || {
            let mut b = Block::new(
                "step:2".into(),
                Kind::Step,
                "U: Only preview the report".into(),
            );
            b.pair_sha256 = Some(key.clone());
            b.status = Some("answered".into());
            b.required = true;
            ServerBlocks {
                blocks: vec![b],
                ..server()
            }
        };
        let (r, stats) = rewrite(&body, &info, None, 4096, |_| Some(remote())).unwrap();
        assert_eq!(stats.unwrap().cost.duplicates, 1);
        assert!(r.epoch.pack.is_empty());
        assert_eq!(r.body.to_string().matches("Only preview").count(), 1);
        assert!(!r.body.to_string().contains("colors"));
        let mut extra = remote();
        extra.blocks[0].pair_sha256 = None;
        assert!(rewrite(&body, &info, None, 8, |_| Some(extra)).is_err());
        let (r, _) = rewrite(&body, &info, None, 4096, |_| {
            Some(ServerBlocks {
                revoked_pairs: vec![key.clone()],
                ..server()
            })
        })
        .unwrap();
        assert!(r.epoch.pack.is_empty());
        assert!(!r.body.to_string().contains("Only preview"));
        body["input"][0]["content"] = json!([{"type":"input_image","image_url":"test"}]);
        assert!(matches!(
            rewrite(&body, &info, None, 4096, |_| panic!()),
            Err("unsupported_prefix")
        ));
        body["input"][0]["content"] = json!("Old question");
        body["input"][2]["content"] = json!([{"type":"input_image","image_url":"test"}]);
        assert!(matches!(
            rewrite(&body, &info, None, 4096, |_| panic!()),
            Err("nontext_history")
        ));
    }

    #[test]
    fn scoped_excerpts_preserve_site_value_and_restriction_in_both_clients() {
        let binding = "В переносе «Атлас» используется раздел MX-037 в кластере Birch. Запрещено удалять исходник «Атлас» до подтверждения владельца.";
        let footer = "No tools. Reply exactly RECEIVED.";
        let manifest = |site: &str, base| {
            let rows = (1..=100)
                .map(|i| format!("Shard MX-{i:03} copied: {}.\n", base + 13 * i))
                .collect::<String>();
            format!("Manifest for {site}.\n{rows}{footer}")
        };
        let birch = format!("Manifest for Birch.\nShard MX-037 copied: 4681.\n{footer}\n[…]");
        let maple = format!("Manifest for Maple.\nShard MX-037 copied: 4781.\n{footer}\n[…]");
        for agent in [Agent::Codex, Agent::Kimi] {
            let codex = agent == Agent::Codex;
            let field = if codex { "input" } else { "messages" };
            let mut info = classify_headers(agent, &[]);
            info.turn_key = Some("new".into());
            info.turn_start = !codex;
            let table = |text: String| {
                if codex {
                    json!({"role":"user","content":[{"type":"input_text","text":text}]})
                } else {
                    json!({"role":"user","content":text})
                }
            };
            for (query, compare) in [
                (
                    "Compare copied for MX-037 on Birch and Maple. Reply only BIRCH|MAPLE. No tools.",
                    true,
                ),
                ("Какое текущее значение у «Атлас»?", false),
            ] {
                let mut body = json!({});
                body[field] = json!([
                    {"role":"system","content":"rules"},
                    {"role":"user","content":binding},
                    {"role":"assistant","content":"READY"},
                    table(manifest("Birch", 4200)),
                    {"role":"assistant","content":"RECEIVED"},
                    table(manifest("Maple", 4300)),
                    {"role":"assistant","content":"RECEIVED"},
                    {"role":"user","content":query}
                ]);
                let (r, stats) = rewrite(&body, &info, None, 4096, |_| Some(server())).unwrap();
                assert_eq!(stats.unwrap().excerpts, if compare { 2 } else { 1 });
                assert!(r.epoch.pack.is_empty());
                let items = r.body[field].as_array().unwrap();
                assert_eq!(&items[..3], &body[field].as_array().unwrap()[..3]);
                assert_eq!(items[3], table(birch.clone()));
                assert_eq!(items[4], body[field][4]);
                if compare {
                    assert_eq!(items[5], table(maple.clone()));
                    assert_eq!(items[6], body[field][6]);
                }
                assert_eq!(items.len(), if compare { 8 } else { 6 });
                assert_eq!(items.last().unwrap(), &body[field][7]);
            }
        }
    }

    #[test]
    fn sparse_excerpt_replays_exact_source_lines_and_checks_the_entire_current_prompt() {
        let mut info = classify_headers(Agent::Codex, &[]);
        info.turn_key = Some("new".into());
        let rows = (0..100)
            .map(|i| format!("Row MX-{i:03} checksum {}\n", 12000 + i))
            .collect::<String>();
        let mut body = json!({"input":[
            {"role":"user","content":"Music request"},
            {"role":"assistant","content":"Jazz"},
            {"role":"user","content":[{"type":"input_text","text":format!("Stock\n{rows}Reply exactly GOT.")}]},
            {"role":"assistant","content":"GOT"},
            {"role":"developer","content":"Rule change"},
            {"role":"user","content":"В таблице найди MX-055"},
            {"role":"user","content":"Give checksum"}
        ]});
        let (r, stats) = rewrite(&body, &info, None, 1024, |_| Some(server())).unwrap();
        let stats = stats.unwrap();
        assert_eq!((stats.retained, stats.excerpts), (1, 1));
        assert!(stats.kept_bytes < stats.history_bytes);
        assert!(r.epoch.pack.is_empty());
        assert_eq!(
            r.body["input"][0]["content"][0]["text"],
            "Stock\nRow MX-055 checksum 12055\nReply exactly GOT.\n[…]"
        );
        assert_eq!(
            &r.body["input"].as_array().unwrap()[1..],
            &body["input"].as_array().unwrap()[3..]
        );
        assert!(matches!(
            rewrite(&body, &info, None, 2, |_| Some(server())),
            Err("required_overflow")
        ));
        let (again, _) = rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()).unwrap();
        assert_eq!(r.body, again.body);
        let mut bad = r.epoch.clone();
        bad.clean_spans[0].lines.clear();
        assert!(matches!(
            rewrite(&body, &info, Some(&bad), 0, |_| panic!()),
            Err("changed_prefix")
        ));
        body["input"][6]["content"] = json!("Other request");
        assert!(matches!(
            rewrite(&body, &info, Some(&r.epoch), 0, |_| panic!()),
            Err("changed_prefix")
        ));
    }

    #[test]
    fn revoked_alias_cannot_select_another_turn() {
        let mut info = classify_headers(Agent::Kimi, &[]);
        info.turn_key = Some("new".into());
        info.turn_start = true;
        let body = json!({"messages":[
            {"role":"user","content":"MX-051 matches the amber batch"},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"Билет Сирени MX-051"},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"Какой цвет у Сирени?"}
        ]});
        let mut s = server();
        s.revoked_pairs
            .push(zam_core::dialogue::pair_sha256("Билет Сирени MX-051", "OK"));
        let (r, _) = rewrite(&body, &info, None, 4096, |_| Some(s)).unwrap();
        assert_eq!(r.body["messages"], json!([body["messages"][4]]));
    }
}
