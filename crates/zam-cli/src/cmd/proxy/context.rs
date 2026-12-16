//! Пересборка контекста и локальные ответы сжатия для режимов `memory` и `limit`.
//!
//! Эпоха хранит только неизменный пакет и описание головы. Исходная история в состояние не
//! копируется: текущий хвост каждый раз берётся из запроса агента. Локальные ответы имеют форму
//! потокового протокола соответствующего API и проходят обычный разбор шагов посредника.
use std::io::Write;
use std::path::PathBuf;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zam_core::proxy::RequestClass;

use super::classify::ReqInfo;
use super::paths::ProxyPaths;
use super::state::Epoch;
use crate::cmd::hook::Agent;
use crate::cmd::hook::cache::private_options;
use zam_core::dialogue::{self, Block, Kind};

pub(super) mod clean;

const PACK_OPEN: &str = "<session-memory version=\"1\">";
const PACK_CLOSE: &str = "</session-memory>";
const ZAM_PACK: &str = "zam-pack:";
const RESULT_EDGE: usize = 700;
const PACK_MAX: u64 = 1024 * 1024;
const PACKS_MAX: usize = 256;

/// Пакет памяти и последний включённый в него серверный шаг.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedPack {
    pub pack: String,
    pub through_seq: u64,
    pub preserve_prefix: bool,
}

/// Пересобранный запрос и эпоха, которую надо сохранить до ответа API.
#[derive(Debug, Clone)]
pub struct Rewrite {
    pub body: Value,
    pub epoch: Epoch,
}

/// Локальный потоковый ответ на запрос сжатия.
#[derive(Debug, Clone)]
pub struct LocalReply {
    pub sse: Vec<u8>,
    pub pack: String,
    /// Id для persistent-хранилища маркера compaction Codex.
    pub pack_id: Option<String>,
}

fn sha256(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

fn pack_id(pack: &str) -> String {
    format!("{:x}", Sha256::digest(pack.as_bytes()))[..16].to_string()
}

fn valid_pack_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Прочитать пакет локального сжатия Codex. Маркер задаёт только имя файла: содержимое должно
/// быть JSON-строкой с тем же детерминированным id.
pub fn load_pack(paths: &ProxyPaths, id: &str) -> Option<String> {
    if !valid_pack_id(id) {
        return None;
    }
    let text = zam_core::fsx::read_small_text(
        &paths.packs_dir().join(format!("{id}.json")),
        PACK_MAX + 4096,
    )?;
    let pack = serde_json::from_str::<String>(&text).ok()?;
    (pack.len() as u64 <= PACK_MAX && pack_id(&pack) == id).then_some(pack)
}

fn collect_packs(dir: &std::path::Path) -> Vec<(std::time::SystemTime, PathBuf)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json")?;
            if !valid_pack_id(id) {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    files.sort_by_key(|(modified, _)| *modified);
    files
}

/// Сохранить пакет атомарно и вернуть id для маркера Codex. Хранилище ограничено 256 пакетами;
/// при переполнении удаляются самые старые.
pub fn save_pack(paths: &ProxyPaths, pack: &str) -> std::io::Result<String> {
    if pack.len() as u64 > PACK_MAX {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "пакет памяти больше 1 МиБ",
        ));
    }
    let id = pack_id(pack);
    if load_pack(paths, &id).as_deref() == Some(pack) {
        return Ok(id);
    }
    let dir = paths.packs_dir();
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec(pack).map_err(std::io::Error::other)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".{id}.{}.{}.{nanos}.tmp",
        std::process::id(),
        pack.len()
    ));
    let written = private_options()
        .open(&tmp)
        .and_then(|mut file| file.write_all(&bytes));
    let result =
        written.and_then(|()| zam_core::fsx::rename_over(&tmp, &dir.join(format!("{id}.json"))));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result.map(|()| id);
    }
    let files = collect_packs(&dir);
    let remove = files.len().saturating_sub(PACKS_MAX);
    for (_, path) in files.into_iter().take(remove) {
        let _ = std::fs::remove_file(path);
    }
    Ok(id)
}

/// A v1 message stays opaque. No list markers or indentation are interpreted.
pub fn opaque(pack: &str) -> Option<Block> {
    let pack = pack.trim();
    let body = pack
        .strip_prefix(dialogue::OPEN)
        .or_else(|| pack.strip_prefix(PACK_OPEN))?
        .strip_suffix(PACK_CLOSE)?
        .trim();
    if body.is_empty() {
        return None;
    }
    Some(Block::new(
        format!("v1:{}", pack_id(pack)),
        Kind::Legacy,
        body.to_owned(),
    ))
}

/// Closed user/answer pairs are indivisible. A retained constraint can refer to
/// the answer below it, and an isolated answer can invert the user's request.
pub fn focused_local(blocks: Vec<Block>, query: &str) -> Vec<Block> {
    let mut pairs: Vec<Block> = Vec::new();
    for b in blocks {
        if b.kind == Kind::Answer
            && let Some(prev) = pairs.last_mut().filter(|p| p.kind == Kind::User)
        {
            prev.text.push('\n');
            prev.text.push_str(&b.text);
            prev.required |= b.required;
            prev.kind = Kind::Step;
        } else {
            pairs.push(b);
        }
    }
    let wanted = dialogue::terms(query);
    let route = dialogue::need(query, 1);
    // Keep chronological order even when the most useful fact is an earlier one.
    pairs.retain(|b| {
        b.required
            || (matches!(route, dialogue::Need::Hybrid | dialogue::Need::Exact)
                && !dialogue::terms(&b.text).is_disjoint(&wanted))
    });
    pairs
}

pub fn merge_packs(
    mut server: Vec<Block>,
    local: Vec<Block>,
    cap: usize,
) -> Option<(String, dialogue::Cost)> {
    server.extend(local);
    for b in &mut server {
        b.text = masked_pack(std::mem::take(&mut b.text));
    }
    let (selected, cost) = dialogue::select(server, cap);
    if cost.required_overflow || selected.is_empty() {
        return None;
    }
    let pack = masked_pack(dialogue::render(&selected));
    if pack.len() > cap || pack.len() != cost.total {
        return None;
    }
    Some((pack, cost))
}

fn masked_pack(text: String) -> String {
    zam_secrets::mask_flags(&zam_secrets::mask_text(&text))
}

fn clip(text: &str) -> String {
    dialogue::observation(text.trim(), RESULT_EDGE)
}

fn add(lines: &mut Vec<Block>, kind: Kind, line: String) {
    let mut b = Block::new(format!("local:{}", lines.len()), kind, line);
    b.required = kind == Kind::Observation || (kind == Kind::User && dialogue::constraint(&b.text));
    lines.push(b);
}

fn unpack_into(text: &str, lines: &mut Vec<Block>) -> bool {
    let Some(mut block) = opaque(text) else {
        return false;
    };
    // A previous summary can be the sole copy of a constraint after native compaction.
    block.required = true;
    lines.push(block);
    true
}

fn ordinary_user(text: &str) -> bool {
    !text.is_empty()
        && ![
            "<system-reminder>",
            "<hook_result>",
            "<environment_context>",
            "<turn_aborted>",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

fn text_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        Value::Object(_) => content
            .get("output")
            .or_else(|| content.get("text"))
            .map(text_content)
            .unwrap_or_else(|| content.to_string()),
        _ => String::new(),
    }
}

#[derive(Default)]
struct PackBuilder {
    lines: Vec<Block>,
    tools: Vec<String>,
    answer: String,
    results: Vec<(String, String)>,
}

impl PackBuilder {
    fn flush(&mut self, final_turn: bool) {
        if !self.answer.trim().is_empty() {
            add(
                &mut self.lines,
                Kind::Answer,
                format!(
                    "  вызовы: {}; итоговый ответ агента: {}",
                    if self.tools.is_empty() {
                        "нет".to_string()
                    } else {
                        self.tools.join(", ")
                    },
                    self.answer.trim()
                ),
            );
        } else if !self.tools.is_empty() {
            let tag = if final_turn {
                "итогового ответа нет"
            } else {
                "ход не завершён: эти вызовы уже выполнены, их результаты ниже (память сократила \
                 длинный вывод до начала и конца); не повторяй вызов, если этих данных достаточно \
                 для ответа"
            };
            add(
                &mut self.lines,
                Kind::Observation,
                format!(
                    "  вызовы: {}; {tag}; результаты вызовов:",
                    self.tools.join(", ")
                ),
            );
            for (name, result) in &self.results {
                add(
                    &mut self.lines,
                    Kind::Observation,
                    format!("    [{name}] {}", clip(result)),
                );
            }
        }
    }

    fn request(&mut self, text: &str) {
        self.flush(true);
        self.tools.clear();
        self.answer.clear();
        self.results.clear();
        add(
            &mut self.lines,
            Kind::User,
            format!("- Запрос пользователя: {text}"),
        );
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush(false);
        if let Some(b) = self.lines.iter_mut().rev().find(|b| b.kind == Kind::User) {
            b.required = true;
        }
        if let Some(b) = self.lines.last_mut() {
            b.required = true;
        }
        self.lines
    }
}

fn build_anthropic(items: &[Value]) -> Vec<Block> {
    let mut b = PackBuilder::default();
    let mut names = std::collections::HashMap::new();
    for message in items {
        let role = message.get("role").and_then(Value::as_str);
        let content = message.get("content").unwrap_or(&Value::Null);
        let owned;
        let blocks = match content {
            Value::String(s) => {
                owned = vec![json!({"type":"text","text":s})];
                &owned
            }
            Value::Array(a) => a,
            _ => continue,
        };
        match role {
            Some("user") => {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            let name = block
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .and_then(|id| names.get(id))
                                .cloned()
                                .unwrap_or_else(|| "tool".to_string());
                            b.results.push((
                                name,
                                text_content(block.get("content").unwrap_or(&Value::Null)),
                            ));
                        }
                        Some("text") => {
                            let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                            if unpack_into(text, &mut b.lines) {
                                continue;
                            }
                            let text = text.trim();
                            if ordinary_user(text)
                                && !text.starts_with("This session is being continued")
                            {
                                b.request(text);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("assistant") => {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_use") => {
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            if let Some(id) = block.get("id").and_then(Value::as_str) {
                                names.insert(id.to_string(), name.clone());
                            }
                            b.tools.push(name);
                            b.answer.clear();
                        }
                        Some("text") => {
                            let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                            if !text.trim().is_empty() {
                                b.answer = text.to_string();
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    b.finish()
}

fn output_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        Value::Object(_) => value
            .get("output")
            .or_else(|| value.get("text"))
            .map(output_text)
            .unwrap_or_else(|| value.to_string()),
        _ => String::new(),
    }
}

fn build_responses<F>(items: &[Value], mut resolve: F) -> Vec<Block>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut b = PackBuilder::default();
    let mut names = std::collections::HashMap::new();
    for item in items {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let role = item.get("role").and_then(Value::as_str);
        if kind == "compaction" {
            if let Some(id) = item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix(ZAM_PACK))
                && let Some(pack) = resolve(id)
            {
                unpack_into(&pack, &mut b.lines);
            }
        } else if kind == "message" && role == Some("user") {
            let text = text_content(item.get("content").unwrap_or(&Value::Null));
            let text = text.trim();
            if unpack_into(text, &mut b.lines) {
                continue;
            }
            if ordinary_user(text) {
                b.request(text);
            }
        } else if kind == "message" && role == Some("assistant") {
            b.answer = text_content(item.get("content").unwrap_or(&Value::Null));
        } else if matches!(
            kind,
            "function_call" | "custom_tool_call" | "local_shell_call"
        ) {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(kind)
                .to_string();
            if let Some(id) = item.get("call_id").and_then(Value::as_str) {
                names.insert(id.to_string(), name.clone());
            }
            b.tools.push(name);
            b.answer.clear();
        } else if matches!(
            kind,
            "function_call_output" | "custom_tool_call_output" | "local_shell_call_output"
        ) {
            let name = item
                .get("call_id")
                .and_then(Value::as_str)
                .and_then(|id| names.get(id))
                .cloned()
                .unwrap_or_else(|| "tool".to_string());
            b.results.push((
                name,
                output_text(item.get("output").unwrap_or(&Value::Null)),
            ));
        }
    }
    b.finish()
}

fn build_chat(items: &[Value]) -> Vec<Block> {
    let mut b = PackBuilder::default();
    let mut names = std::collections::HashMap::new();
    let mut previous_role = None;
    for message in items {
        let role = message.get("role").and_then(Value::as_str);
        match role {
            Some("user") => {
                if !matches!(previous_role, Some("user") | None) {
                    b.flush(true);
                    b.tools.clear();
                    b.answer.clear();
                    b.results.clear();
                }
                let content = message.get("content").unwrap_or(&Value::Null);
                let owned;
                let blocks = match content {
                    Value::String(text) => {
                        owned = vec![json!({"type":"text","text":text})];
                        &owned
                    }
                    Value::Array(blocks) => blocks,
                    _ => continue,
                };
                for block in blocks {
                    let text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if unpack_into(text, &mut b.lines) {
                        continue;
                    }
                    let text = text.trim();
                    if ordinary_user(text) {
                        add(
                            &mut b.lines,
                            Kind::User,
                            format!("- Запрос пользователя: {text}"),
                        );
                    }
                }
            }
            Some("assistant") => {
                let calls = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for call in &calls {
                    let name = call
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        names.insert(id.to_string(), name.clone());
                    }
                    b.tools.push(name);
                }
                let text = text_content(message.get("content").unwrap_or(&Value::Null));
                if !calls.is_empty() {
                    b.answer.clear();
                } else if !text.trim().is_empty() {
                    b.answer = text;
                }
            }
            Some("tool") => {
                let name = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .and_then(|id| names.get(id))
                    .cloned()
                    .unwrap_or_else(|| "tool".to_string());
                b.results.push((
                    name,
                    text_content(message.get("content").unwrap_or(&Value::Null)),
                ));
            }
            _ => {}
        }
        previous_role = role;
    }
    b.finish()
}

/// Детерминированная локальная выжимка элементов истории. Серверный пакет предпочтительнее: эта
/// выжимка дополняет его ещё не записанным последним ответом и служит запасным вариантом при сбое.
pub fn local_blocks<F>(agent: Agent, items: &[Value], resolve: F) -> Vec<Block>
where
    F: FnMut(&str) -> Option<String>,
{
    match agent {
        Agent::Claude => build_anthropic(items),
        Agent::Codex => build_responses(items, resolve),
        Agent::Kimi => build_chat(items),
    }
}

fn compact(blocks: Vec<Block>) -> Option<String> {
    merge_packs(Vec::new(), blocks, dialogue::MAX_INSERT).map(|p| p.0)
}

#[cfg(test)]
fn build_pack<F: FnMut(&str) -> Option<String>>(
    agent: Agent,
    items: &[Value],
    resolve: F,
) -> String {
    compact(local_blocks(agent, items, resolve)).unwrap()
}

fn as_array<'a>(body: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    body.get(key).and_then(Value::as_array)
}

pub fn query(body: &Value) -> String {
    let last = as_array(body, "input")
        .or_else(|| as_array(body, "messages"))
        .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"));
    let text = last
        .map(|m| text_content(&m["content"]))
        .unwrap_or_default();
    masked_pack(dialogue::search_text(&text, 512))
}

/// This policy is only a conservative transport bound. Provider usage remains authoritative.
pub fn within_window(body: &Value, window: Option<usize>) -> bool {
    window.is_none_or(|w| window_cost(body, w) <= w)
}

/// Cache reads are cheaper than recomputing a changing summary. Break a prefix
/// voluntarily only when a whole insertion budget can be retired and the new
/// representation costs at most half the old one. Use wire bytes, not a claim
/// about provider-specific billing. The final body is checked after escaping.
pub fn worth_replacing(dropped: &[Value], pack: &str, pressure: bool) -> bool {
    if !closed_text(dropped) {
        return false;
    }
    let Ok(before) = serde_json::to_vec(dropped) else {
        return false;
    };
    let Ok(after) = serde_json::to_vec(pack) else {
        return false;
    };
    let new = after.len().saturating_add(64);
    new < before.len()
        && (pressure || (before.len() >= dialogue::MAX_INSERT && new <= before.len() / 2))
}

fn closed_text(dropped: &[Value]) -> bool {
    // A summary cannot express a change of authority, native compaction,
    // multimodal input, or an unfinished batch of calls.
    let mut pending = std::collections::BTreeSet::new();
    for m in dropped {
        if matches!(m["role"].as_str(), Some("developer" | "system"))
            || m["type"] == "compaction"
            || m["content"]
                .as_array()
                .is_some_and(|a| a.iter().any(|b| b.get("text").is_none()))
        {
            return false;
        }
        if let Some(calls) = m["tool_calls"].as_array() {
            for call in calls {
                let Some(id) = call["id"].as_str() else {
                    return false;
                };
                if !pending.insert(id) {
                    return false;
                }
            }
        }
        if matches!(
            m["type"].as_str(),
            Some("function_call" | "custom_tool_call" | "local_shell_call")
        ) {
            let Some(id) = m["call_id"].as_str() else {
                return false;
            };
            if !pending.insert(id) {
                return false;
            }
        } else if m["role"] == "tool"
            || m["type"]
                .as_str()
                .is_some_and(|s| s.ends_with("_call_output"))
        {
            let Some(id) = m["tool_call_id"].as_str().or_else(|| m["call_id"].as_str()) else {
                return false;
            };
            if !pending.remove(id) {
                return false;
            }
        }
    }
    pending.is_empty()
}

/// Remove only exact visible pairs, once each, from the *insertion*. Recovered
/// history, tool results, cancelled constraints and external evidence have no
/// matching key. Do not treat text in a tool result as a user message.
pub fn delta_blocks(body: &Value, mut blocks: Vec<Block>) -> (Vec<Block>, usize) {
    let Some(items) = as_array(body, "input").or_else(|| as_array(body, "messages")) else {
        return (blocks, 0);
    };
    let mut visible = std::collections::BTreeMap::new();
    let mut question = None;
    for item in items {
        let is_message = item.get("type").is_none_or(|t| t == "message");
        if is_message && item["role"] == "user" {
            let text = super::history::strip_reminders(&text_content(&item["content"]));
            if !text.is_empty() {
                question = Some(text);
            }
        } else if is_message && item["role"] == "assistant" {
            if let Some(q) = question.take()
                && item
                    .get("tool_calls")
                    .is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty))
            {
                let answer = text_content(&item["content"]);
                if !answer.is_empty() {
                    *visible
                        .entry(dialogue::pair_sha256(&q, &answer))
                        .or_insert(0usize) += 1;
                }
            }
        } else if item["type"] != "reasoning" {
            question = None;
        }
    }
    let before = blocks.len();
    blocks.retain(|b| {
        if b.kind == Kind::Step
            && !b.stale
            && b.status.as_deref() == Some("answered")
            && let Some(n) = b.pair_sha256.as_ref().and_then(|k| visible.get_mut(k))
            && *n > 0
        {
            *n -= 1;
            return false;
        }
        true
    });
    let duplicates = before - blocks.len();
    (blocks, duplicates)
}

fn window_cost(body: &Value, window: usize) -> usize {
    let reserve = ["max_output_tokens", "max_completion_tokens", "max_tokens"]
        .iter()
        .filter_map(|k| body[*k].as_u64())
        .max()
        .unwrap_or(4096);
    let size = serde_json::to_vec(body).map_or(usize::MAX, |v| v.len());
    size.saturating_add(reserve as usize)
        .saturating_add(window / 20)
}

/// Keep fixed fields and the entire current turn in the estimate. The real
/// serialized body is checked once again after escaping the inserted text.
pub fn remaining(agent: Agent, body: &Value, info: &ReqInfo, window: usize) -> usize {
    let Some(base) = rewrite(agent, body, info, None, |_| {
        Some(FetchedPack {
            pack: String::new(),
            through_seq: 0,
            preserve_prefix: false,
        })
    }) else {
        return 0;
    };
    window.saturating_sub(window_cost(&base.body, window))
}

fn prompt_message(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
        && !text_content(message.get("content").unwrap_or(&Value::Null))
            .trim()
            .is_empty()
}

fn head_hash(items: &[Value], n: usize) -> String {
    sha256(&Value::Array(items[..n].to_vec()))
}

fn text_blocks(content: &Value, kind: &str) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({"type":kind,"text":s})],
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    }
}

fn cache_points(body: &Value, messages: &[Value]) -> usize {
    body.get("system")
        .into_iter()
        .chain(messages)
        .map(|v| match v {
            Value::Array(a) => a
                .iter()
                .filter(|b| b.get("cache_control").is_some())
                .count(),
            Value::Object(o) => o
                .get("content")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter(|b| b.get("cache_control").is_some())
                        .count()
                })
                .unwrap_or(0),
            _ => 0,
        })
        .sum()
}

fn rewrite_anthropic<F>(
    body: &Value,
    info: &ReqInfo,
    previous: Option<&Epoch>,
    fetch: F,
) -> Option<Rewrite>
where
    F: FnOnce(&[Value]) -> Option<FetchedPack>,
{
    if info.class != RequestClass::Main || info.sub_id.is_some() {
        return None;
    }
    let messages = as_array(body, "messages")?;
    if messages.is_empty() {
        return None;
    }
    let head_n = if messages
        .get(1)
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("system")
    {
        2
    } else {
        1
    };
    if messages.len() < head_n {
        return None;
    }
    let head_sha256 = head_hash(messages, 1);
    let mut end = messages.len();
    while end > 0
        && messages[end - 1].get("role").and_then(Value::as_str) == Some("system")
        && messages[end - 1]
            .get("content")
            .is_none_or(|c| c.as_array().is_some_and(Vec::is_empty))
    {
        end -= 1;
    }
    let turn_key = info.turn_key.clone()?;
    let prior = previous.filter(|e| {
        e.head_sha256 == head_sha256
            && e.turn_key == turn_key
            && e.anchor < end
            && e.head_n == head_n
            && prompt_message(&messages[e.anchor])
    });
    let fresh = prior.is_none() && end > head_n + 1 && prompt_message(&messages[end - 1]);
    let mut dropped = Vec::new();
    let mut epoch = match prior {
        Some(e) => e.clone(),
        None if fresh => {
            let anchor = end - 1;
            dropped = messages[head_n..anchor].to_vec();
            if head_n == 2 {
                dropped.insert(0, messages[0].clone());
            }
            Epoch {
                anchor,
                head_n,
                head_sha256,
                clean_spans: Vec::new(),
                clean_tail: 0,
                turn_key,
                pack: String::new(),
                through_seq: 0,
                preserve_prefix: false,
                disabled: false,
            }
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
        epoch.preserve_prefix = fetched.preserve_prefix;
    }
    let anchor = epoch.anchor;
    let mut user = messages[anchor].clone();
    let mut blocks = vec![json!({"type":"text","text":epoch.pack})];
    blocks.extend(text_blocks(
        user.get("content").unwrap_or(&Value::Null),
        "text",
    ));
    user["content"] = Value::Array(blocks);
    let mut out = body.clone();
    if head_n == 2 {
        let mut first = messages[0].clone();
        let original = text_blocks(first.get("content").unwrap_or(&Value::Null), "text");
        let mut first_blocks: Vec<Value> = original
            .into_iter()
            .filter(|b| {
                b.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.starts_with("<system-reminder>"))
            })
            .collect();
        first_blocks.extend(user["content"].as_array().cloned().unwrap_or_default());
        first["content"] = Value::Array(first_blocks);
        let mut system = messages[1].clone();
        let mut rewritten = vec![first, system.clone()];
        rewritten.extend_from_slice(&messages[anchor + 1..end]);
        if cache_points(body, &rewritten) < 4 {
            let mut blocks = text_blocks(system.get("content").unwrap_or(&Value::Null), "text");
            if let Some(last) = blocks.last_mut() {
                last["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
            }
            if !blocks.is_empty() {
                system["content"] = Value::Array(blocks);
                rewritten[1] = system;
            }
        }
        out["messages"] = Value::Array(rewritten);
    } else {
        let mut rewritten = messages[..head_n].to_vec();
        rewritten.push(user);
        rewritten.extend_from_slice(&messages[anchor + 1..end]);
        out["messages"] = Value::Array(rewritten);
    }
    Some(Rewrite { body: out, epoch })
}

fn rewrite_responses<F>(
    body: &Value,
    info: &ReqInfo,
    previous: Option<&Epoch>,
    fetch: F,
) -> Option<Rewrite>
where
    F: FnOnce(&[Value]) -> Option<FetchedPack>,
{
    if info.class != RequestClass::Main || info.sub_id.is_some() {
        return None;
    }
    let items = as_array(body, "input")?;
    let first_out = items.iter().position(|item| {
        matches!(
            item.get("type").and_then(Value::as_str),
            Some(
                "reasoning"
                    | "function_call"
                    | "custom_tool_call"
                    | "local_shell_call"
                    | "web_search_call"
            )
        ) || item.get("role").and_then(Value::as_str) == Some("assistant")
    })?;
    if items.len() <= first_out {
        return None;
    }
    let head_sha256 = head_hash(items, first_out);
    let turn_key = info.turn_key.clone()?;
    let prior = previous.filter(|e| {
        e.head_sha256 == head_sha256
            && e.turn_key == turn_key
            && e.head_n == first_out
            && e.anchor < items.len()
            && items[e.anchor].get("role").and_then(Value::as_str) == Some("user")
    });
    let last_user = items.last().is_some_and(|i| {
        i.get("type").and_then(Value::as_str) == Some("message")
            && i.get("role").and_then(Value::as_str) == Some("user")
    });
    let fresh = prior.is_none() && last_user && items.len() - 1 > first_out;
    let mut dropped = Vec::new();
    let mut epoch = match prior {
        Some(e) => e.clone(),
        None if fresh => {
            let anchor = items.len() - 1;
            dropped = items[first_out..anchor].to_vec();
            Epoch {
                anchor,
                head_n: first_out,
                clean_spans: Vec::new(),
                clean_tail: 0,
                head_sha256,
                turn_key,
                pack: String::new(),
                through_seq: 0,
                preserve_prefix: false,
                disabled: false,
            }
        }
        _ => return None,
    };
    let anchor = epoch.anchor;
    let mut user = items[anchor].clone();
    // Validate before fetching or committing an epoch. Unknown input shapes pass through.
    if user["type"] != "message" || clean::protected(&user, true) {
        return None;
    }
    let original = match &user["content"] {
        Value::String(_) => text_blocks(&user["content"], "input_text"),
        Value::Array(parts) if !parts.is_empty() && parts.iter().all(Value::is_object) => {
            parts.clone()
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
        epoch.preserve_prefix = fetched.preserve_prefix;
    }
    if !epoch.preserve_prefix
        && items
            .get(first_out..anchor)?
            .iter()
            .any(|m| clean::protected(m, true))
    {
        return None;
    }
    let mut content = vec![json!({"type":"input_text","text":epoch.pack})];
    content.extend(original);
    user["content"] = Value::Array(content);
    let mut rewritten = items[..if epoch.preserve_prefix {
        anchor
    } else {
        epoch.head_n
    }]
        .to_vec();
    rewritten.push(user);
    rewritten.extend_from_slice(&items[anchor + 1..]);
    let mut out = body.clone();
    out["input"] = Value::Array(rewritten);
    Some(Rewrite { body: out, epoch })
}

fn rewrite_chat<F>(
    body: &Value,
    info: &ReqInfo,
    previous: Option<&Epoch>,
    fetch: F,
) -> Option<Rewrite>
where
    F: FnOnce(&[Value]) -> Option<FetchedPack>,
{
    if info.class != RequestClass::Main || info.sub_id.is_some() {
        return None;
    }
    let messages = as_array(body, "messages")?;
    let first_assistant = messages
        .iter()
        .position(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))?;
    if messages.len() < first_assistant {
        return None;
    }
    let first_user = messages[..first_assistant]
        .iter()
        .position(|m| m.get("role").and_then(Value::as_str) == Some("user"))?;
    let head_sha256 = head_hash(messages, first_assistant);
    let turn_key = info.turn_key.clone()?;
    let prior = previous.filter(|e| {
        !info.turn_start
            && e.head_sha256 == head_sha256
            && e.turn_key == turn_key
            && e.head_n == first_assistant
            && e.anchor <= messages.len()
    });
    let mut anchor = messages.len();
    while anchor > 0 && messages[anchor - 1].get("role").and_then(Value::as_str) == Some("user") {
        anchor -= 1;
    }
    let fresh = prior.is_none() && info.turn_start && anchor > first_assistant;
    let user_anchor = anchor;
    let continuation = fresh
        && previous.is_some_and(|e| {
            e.head_sha256 == head_sha256 && e.turn_key == turn_key && e.head_n == first_assistant
        });
    let mut dropped = Vec::new();
    let mut epoch = match prior {
        Some(e) => e.clone(),
        None if fresh => {
            dropped = messages[first_assistant..anchor].to_vec();
            dropped.insert(0, messages[first_user].clone());
            if continuation
                && let Some(final_answer) = dropped.iter().rposition(|m| {
                    m.get("role").and_then(Value::as_str) == Some("assistant")
                        && m.get("content")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.trim().is_empty())
                        && match m.get("tool_calls") {
                            None => true,
                            Some(Value::Array(calls)) => calls.is_empty(),
                            _ => false,
                        }
                })
            {
                anchor = first_assistant + final_answer - 1;
            }
            Epoch {
                anchor,
                head_n: first_assistant,
                clean_spans: Vec::new(),
                clean_tail: 0,
                head_sha256,
                turn_key,
                pack: String::new(),
                through_seq: 0,
                preserve_prefix: false,
                disabled: false,
            }
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
        epoch.preserve_prefix = fetched.preserve_prefix;
    }
    if epoch.preserve_prefix && fresh {
        epoch.anchor = user_anchor;
    }
    let mut rewritten: Vec<Value> = messages[..if epoch.preserve_prefix {
        epoch.anchor
    } else {
        epoch.head_n
    }]
        .iter()
        .enumerate()
        .filter(|(index, _)| epoch.preserve_prefix || *index != first_user)
        .map(|(_, message)| message.clone())
        .collect();
    rewritten.push(json!({"role":"user","content":epoch.pack}));
    rewritten.extend_from_slice(&messages[epoch.anchor..]);
    if !epoch.preserve_prefix && !clean::preserved(messages, &rewritten, false) {
        return None;
    }
    let mut out = body.clone();
    out["messages"] = Value::Array(rewritten);
    Some(Rewrite { body: out, epoch })
}

/// Пересобрать основной запрос `memory`. `fetch` вызывается только при создании эпохи; ему
/// передаются отбрасываемые элементы для дополнения серверного пакета незавершённым ходом.
pub fn rewrite<F>(
    agent: Agent,
    body: &Value,
    info: &ReqInfo,
    previous: Option<&Epoch>,
    fetch: F,
) -> Option<Rewrite>
where
    F: FnOnce(&[Value]) -> Option<FetchedPack>,
{
    match agent {
        Agent::Claude => rewrite_anthropic(body, info, previous, fetch),
        Agent::Codex => rewrite_responses(body, info, previous, fetch),
        Agent::Kimi => rewrite_chat(body, info, previous, fetch),
    }
}

/// Заменить собственные маркеры compaction Codex текстом пакета. Чужие элементы не меняются.
pub fn restore_codex<F>(body: &Value, mut resolve: F) -> Option<Value>
where
    F: FnMut(&str) -> Option<String>,
{
    let items = as_array(body, "input")?;
    let mut out = body.clone();
    let mut changed = false;
    let mut restored = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .get("type")
            .and_then(Value::as_str)
            .filter(|kind| *kind == "compaction")
            .and_then(|_| item.get("encrypted_content"))
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix(ZAM_PACK));
        if let Some(pack) = id.and_then(&mut resolve) {
            restored.push(json!({"type":"message","role":"user","content":[
                {"type":"input_text","text":pack}
            ]}));
            changed = true;
        } else {
            restored.push(item.clone());
        }
    }
    if !changed {
        return None;
    }
    out["input"] = Value::Array(restored);
    Some(out)
}

fn sse_event(name: &str, value: &Value) -> Vec<u8> {
    format!("event: {name}\ndata: {value}\n\n").into_bytes()
}

fn output_tokens(text: &str) -> u64 {
    u64::try_from(text.len() / 4).unwrap_or(u64::MAX)
}

/// Локальный SSE на запрос сжатия. Вызов модели не выполняется.
pub fn local_compaction<F>(agent: Agent, body: &Value, resolve: F) -> Option<LocalReply>
where
    F: FnMut(&str) -> Option<String>,
{
    match agent {
        Agent::Claude => {
            let mut messages = as_array(body, "messages")?.clone();
            if let Some(last) = messages.last_mut()
                && last.get("role").and_then(Value::as_str) == Some("user")
            {
                if let Some(blocks) = last.get("content").and_then(Value::as_array) {
                    let kept: Vec<Value> = blocks
                        .iter()
                        .filter(|b| {
                            !b.get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|t| t.contains("<summary>"))
                        })
                        .cloned()
                        .collect();
                    last["content"] = Value::Array(kept);
                } else {
                    messages.pop();
                }
            }
            let pack = compact(build_anthropic(&messages))?;
            let text = format!(
                "<analysis>Сводка собрана памятью zam из записи сессии.</analysis>\n<summary>\n{pack}\n</summary>"
            );
            let id = format!("msg_zam_{}", pack_id(&pack));
            let model = body.get("model").cloned().unwrap_or(Value::Null);
            let events = [
                json!({"type":"message_start","message":{"id":id,"type":"message","role":"assistant","model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":output_tokens(&text)}}),
                json!({"type":"message_stop"}),
            ];
            let mut sse = Vec::new();
            for event in &events {
                let name = event["type"].as_str().unwrap_or("message");
                sse.extend_from_slice(&sse_event(name, event));
            }
            Some(LocalReply {
                sse,
                pack,
                pack_id: None,
            })
        }
        Agent::Codex => {
            let items = as_array(body, "input")?;
            if items.is_empty() {
                return None;
            }
            let pack = compact(build_responses(&items[..items.len() - 1], resolve))?;
            let id = pack_id(&pack);
            let response_id = format!("resp_zam_{id}");
            let marker = format!("{ZAM_PACK}{id}");
            let tokens = output_tokens(&pack);
            let events = [
                json!({"type":"response.created","response":{"id":response_id}}),
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","id":format!("cmp_zam_{id}"),"encrypted_content":marker}}),
                json!({"type":"response.completed","response":{"id":response_id,"usage":{"input_tokens":0,"input_tokens_details":{"cached_tokens":0},"output_tokens":tokens,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":tokens}}}),
            ];
            let mut sse = Vec::new();
            for event in &events {
                sse.extend_from_slice(&sse_event(event["type"].as_str().unwrap(), event));
            }
            Some(LocalReply {
                sse,
                pack,
                pack_id: Some(id),
            })
        }
        Agent::Kimi => {
            let messages = as_array(body, "messages")?;
            if messages.is_empty() {
                return None;
            }
            let first_assistant = messages
                .iter()
                .position(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                .unwrap_or(messages.len());
            let first_user = messages
                .iter()
                .position(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                .unwrap_or(first_assistant);
            let pack = compact(build_chat(&messages[first_user..messages.len() - 1]))?;
            let id = format!("zam-{}", pack_id(&pack));
            let created = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let model = body.get("model").cloned().unwrap_or(Value::Null);
            let tokens = output_tokens(&pack);
            let chunks = [
                json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":[{"index":0,"delta":{"role":"assistant","content":pack},"finish_reason":null}]}),
                json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":0,"completion_tokens":tokens,"total_tokens":tokens}}),
            ];
            let mut sse = Vec::new();
            for chunk in &chunks {
                sse.extend_from_slice(format!("data: {chunk}\n\n").as_bytes());
            }
            sse.extend_from_slice(b"data: [DONE]\n\n");
            Some(LocalReply {
                sse,
                pack,
                pack_id: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::proxy::classify::{classify_body, classify_headers};

    fn info(agent: Agent, headers: &[(&str, String)], body: &Value) -> ReqInfo {
        let headers: Vec<(String, Vec<u8>)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone().into_bytes()))
            .collect();
        let mut info = classify_headers(agent, &headers);
        classify_body(&mut info, &headers, body);
        info
    }

    fn kimi_body(second: bool) -> Value {
        let mut messages = vec![
            json!({"role":"system","content":"инструкции"}),
            json!({"role":"user","content":[
                {"type":"text","text":"<hook_result>память</hook_result>"},
                {"type":"text","text":"первый запрос"}
            ]}),
            json!({"role":"user","content":"<system-reminder>дата</system-reminder>"}),
            json!({"role":"user","content":"<system-reminder>разрешения</system-reminder>"}),
            json!({"role":"assistant","content":"смотрю","tool_calls":[{"id":"call1","function":{"name":"Read","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"call1","content":"старый результат"}),
            json!({"role":"assistant","content":"первый ответ"}),
            json!({"role":"user","content":"новый запрос"}),
        ];
        if second {
            messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"call2","function":{"name":"Bash","arguments":"{}"}}]}));
            messages
                .push(json!({"role":"tool","tool_call_id":"call2","content":"свежий результат"}));
        }
        json!({"model":"kimi","prompt_cache_key":"s1","messages":messages})
    }

    fn kimi_info(body: &Value, step: &str) -> ReqInfo {
        let meta = json!({"agent_role":"main","step_reason":step,"user_input_id":"u2"});
        info(
            Agent::Kimi,
            &[("x-msh-client-metadata", meta.to_string())],
            body,
        )
    }

    #[test]
    fn prefix_delta_only_consumes_complete_visible_pairs() {
        let body = json!({"messages":[
            {"role":"user","content":"read"},
            {"role":"tool","content":"ok"},
            {"role":"user","content":"only preview"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"next"}
        ]});
        let mut b = Block::new("step:1".into(), Kind::Step, "history".into());
        b.pair_sha256 = Some(dialogue::pair_sha256("only preview", "ok"));
        b.status = Some("answered".into());
        let mut tool = b.clone();
        tool.pair_sha256 = Some(dialogue::pair_sha256("read", "ok"));
        let mut warning = b.clone();
        warning.kind = Kind::Warning;
        let mut pending = b.clone();
        pending.status = Some("pending".into());
        let expected = vec![b.clone(), tool, warning, pending];
        let mut blocks = expected.clone();
        blocks.insert(0, b);
        assert_eq!(delta_blocks(&body, blocks), (expected, 1));
        assert_ne!(
            dialogue::pair_sha256("ab", "c"),
            dialogue::pair_sha256("a", "bc")
        );
    }

    #[test]
    fn appended_memory_keeps_prefix_and_continuation() {
        let fetch = || {
            Some(FetchedPack {
                pack: "delta".into(),
                through_seq: 2,
                preserve_prefix: true,
            })
        };
        let body = kimi_body(false);
        let first = rewrite(
            Agent::Kimi,
            &body,
            &kimi_info(&body, "turn_start"),
            None,
            |_| fetch(),
        )
        .unwrap();
        let more = kimi_body(true);
        let next = rewrite(
            Agent::Kimi,
            &more,
            &kimi_info(&more, "tool_results"),
            Some(&first.epoch),
            |_| panic!(),
        )
        .unwrap();
        let before = body["messages"].as_array().unwrap();
        let inserted = first.body["messages"].as_array().unwrap();
        assert_eq!(inserted[..7], before[..7]);
        assert_eq!(inserted[7]["content"], "delta");
        assert_eq!(inserted[8], before[7]);
        let requested = next.body["messages"].as_array().unwrap();
        assert_eq!(&requested[..inserted.len()], inserted);
        assert_eq!(requested[10], more["messages"][9]);
        let codex = json!({"input":[
            {"type":"message","role":"user","content":"first"},
            {"type":"message","role":"assistant","content":"ok"},
            {"type":"message","role":"user","content":"next"}
        ]});
        let headers = [(
            "x-codex-turn-metadata",
            json!({"session_id":"s","turn_id":"t","request_kind":"turn"}).to_string(),
        )];
        let result = rewrite(
            Agent::Codex,
            &codex,
            &info(Agent::Codex, &headers, &codex),
            None,
            |_| fetch(),
        )
        .unwrap();
        assert_eq!(result.body["input"][0], codex["input"][0]);
        assert_eq!(result.body["input"][1], codex["input"][1]);
        assert_eq!(result.body["input"][2]["content"][0]["text"], "delta");
        assert_eq!(result.body["input"][2]["content"][1]["text"], "next");
    }

    #[test]
    fn compression_requires_material_gain_or_window_pressure() {
        let small = [json!({"role":"assistant","content":"a".repeat(200)})];
        assert!(!worth_replacing(&small, "x", false));
        assert!(worth_replacing(&small, "x", true));
        assert!(!worth_replacing(&small, &"x".repeat(300), true));
        let large = json!({"role":"assistant","content":"z".repeat(20000)});
        assert!(worth_replacing(
            std::slice::from_ref(&large),
            "short",
            false
        ));
        assert!(!worth_replacing(
            std::slice::from_ref(&large),
            &"z".repeat(11000),
            false
        ));
        for unsafe_item in [
            json!({"role":"developer"}),
            json!({"type":"function_call","call_id":"c"}),
            json!({"role":"user","content":[{"type":"image"}]}),
        ] {
            assert!(!worth_replacing(
                &[large.clone(), unsafe_item],
                "short",
                true
            ));
        }
    }

    #[test]
    fn legacy_replacements_must_preserve_directives() {
        let body = json!({"input":[
            {"type":"message","role":"user","content":"first"},
            {"type":"message","role":"assistant","content":"ok"},
            {"type":"message","role":"user","content":"<environment_context>new</environment_context>"},
            {"type":"message","role":"user","content":"next"}
        ]});
        let meta = json!({"session_id":"s1","turn_id":"t2","request_kind":"turn"});
        let codex = info(
            Agent::Codex,
            &[("x-codex-turn-metadata", meta.to_string())],
            &body,
        );
        let mut kimi = kimi_body(false);
        let messages = kimi["messages"].as_array_mut().unwrap();
        messages
            .push(json!({"role":"user","content":"<system-reminder>read only</system-reminder>"}));
        messages.push(json!({"role":"assistant","content":"ok"}));
        messages.push(json!({"role":"user","content":"last"}));
        let chat = kimi_info(&kimi, "turn_start");
        for (request, info) in [(&body, codex), (&kimi, chat)] {
            let run = |preserve_prefix| {
                rewrite(info.agent, request, &info, None, |_| {
                    Some(FetchedPack {
                        pack: "summary".into(),
                        through_seq: 2,
                        preserve_prefix,
                    })
                })
            };
            assert!(run(true).is_some());
            assert!(run(false).is_none());
        }
    }

    #[test]
    fn kimi_epoch_stable_and_keeps_current_turn() {
        let body = kimi_body(false);
        let info = kimi_info(&body, "turn_start");
        let first = rewrite(Agent::Kimi, &body, &info, None, |dropped| {
            let local = compact(build_chat(dropped)).unwrap();
            assert!(local.contains("Запрос пользователя: первый запрос"));
            Some(FetchedPack {
                pack: local,
                through_seq: 7,
                preserve_prefix: false,
            })
        })
        .unwrap();
        let messages = first.body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 5, "{messages:#?}");
        assert!(
            messages[..3]
                .iter()
                .all(|m| !m.to_string().contains("первый запрос"))
        );
        assert_eq!(
            messages[1]["content"],
            "<system-reminder>дата</system-reminder>"
        );
        assert_eq!(
            messages[2]["content"],
            "<system-reminder>разрешения</system-reminder>"
        );
        assert_eq!(messages[3]["content"], first.epoch.pack);
        assert_eq!(messages[4]["content"], "новый запрос");

        let tool_body = kimi_body(true);
        let tool_info = kimi_info(&tool_body, "tool_results");
        let next = rewrite(
            Agent::Kimi,
            &tool_body,
            &tool_info,
            Some(&first.epoch),
            |_| panic!("пакет внутри эпохи не запрашивается"),
        )
        .unwrap();
        assert_eq!(next.epoch.pack, first.epoch.pack);
        assert_eq!(next.epoch.through_seq, 7);
        let text = next.body.to_string();
        assert!(text.contains("свежий результат"));
        assert!(!text.contains("старый результат"));
    }

    #[test]
    fn kimi_system_turn_starts_new_epoch() {
        let body = kimi_body(false);
        let info = kimi_info(&body, "turn_start");
        let first = rewrite(Agent::Kimi, &body, &info, None, |_| {
            Some(FetchedPack {
                pack: "<session-memory version=\"1\">\n- Прежняя работа\n</session-memory>".into(),
                through_seq: 3,
                preserve_prefix: false,
            })
        })
        .unwrap();

        let mut body = body;
        let messages = body["messages"].as_array_mut().unwrap();
        messages.push(json!({"role":"assistant","content":"задача выполнена"}));
        messages.push(json!({
            "role":"user",
            "content":crate::cmd::hook::checkpoint::REMINDER
        }));
        let info = kimi_info(&body, "turn_start");
        let next = rewrite(Agent::Kimi, &body, &info, Some(&first.epoch), |dropped| {
            assert!(dropped.iter().any(|m| m["content"] == "задача выполнена"));
            let local = compact(build_chat(dropped)).unwrap();
            assert!(local.contains("Запрос пользователя: первый запрос"));
            Some(FetchedPack {
                pack: local,
                through_seq: 6,
                preserve_prefix: false,
            })
        })
        .unwrap();

        let messages = next.body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 6, "{messages:#?}");
        assert_eq!(messages[0]["content"], "инструкции");
        assert_eq!(
            messages[1]["content"],
            "<system-reminder>дата</system-reminder>"
        );
        assert_eq!(
            messages[2]["content"],
            "<system-reminder>разрешения</system-reminder>"
        );
        assert_eq!(messages[3]["content"], next.epoch.pack);
        assert_eq!(messages[4]["content"], "задача выполнена");
        assert_eq!(
            messages[5]["content"],
            crate::cmd::hook::checkpoint::REMINDER
        );
        assert_eq!(next.epoch.through_seq, 6);

        let messages = body["messages"].as_array_mut().unwrap();
        messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"call3","function":{"name":"Read","arguments":"{}"}}]}));
        messages.push(json!({"role":"tool","tool_call_id":"call3","content":"не повторять"}));
        let info = kimi_info(&body, "tool_results");
        let after_tool = rewrite(Agent::Kimi, &body, &info, Some(&next.epoch), |_| {
            panic!("пакет внутри эпохи не запрашивается")
        })
        .unwrap();
        let messages = after_tool.body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 8, "{messages:#?}");
        assert_eq!(messages[4]["content"], "задача выполнена");
        assert_eq!(messages[6]["tool_calls"][0]["id"], "call3");
        assert_eq!(messages[7]["content"], "не повторять");
        assert_eq!(after_tool.epoch.anchor, next.epoch.anchor);
    }

    #[test]
    fn responses_preserves_current_content_and_tail() {
        let headers = [(
            "x-codex-turn-metadata",
            json!({"session_id":"s","turn_id":"t","request_kind":"turn"}).to_string(),
        )];
        for content in [
            json!("новый\r\n<>&🙂"),
            json!([{"type":"input_text","text":"новый"}]),
            json!([{"type":"input_text","text":"описание"},{"type":"input_image","image_url":"test"}]),
            json!(23),
            Value::Null,
            json!({}),
        ] {
            let mut body = json!({"metadata":{"key":"val"},"input":[
                {"type":"message","role":"user","content":"исходный"},
                {"type":"message","role":"assistant","content":"ответ"},
                {"type":"message","role":"user","content":content}]});
            let expected = text_blocks(&content, "input_text");
            let run = |body: &Value, epoch: Option<&Epoch>| {
                rewrite(
                    Agent::Codex,
                    body,
                    &info(Agent::Codex, &headers, body),
                    epoch,
                    |_| {
                        assert!(epoch.is_none() && !expected.is_empty());
                        Some(FetchedPack {
                            pack: "история".into(),
                            through_seq: 7,
                            preserve_prefix: false,
                        })
                    },
                )
            };
            let result = run(&body, None);
            if expected.is_empty() {
                assert!(result.is_none());
                continue;
            }
            let first = result.unwrap();
            let wire: Value =
                serde_json::from_slice(&serde_json::to_vec(&first.body).unwrap()).unwrap();
            assert_eq!(wire["metadata"], body["metadata"]);
            assert_eq!(wire["input"].as_array().unwrap().len(), 2);
            assert_eq!(
                &wire["input"][1]["content"].as_array().unwrap()[1..],
                expected
            );
            body["input"].as_array_mut().unwrap().extend([
                json!({"type":"function_call","call_id":"c"}),
                json!({"type":"function_call_output","call_id":"c","output":"ok"}),
            ]);
            let later = run(&body, Some(&first.epoch)).unwrap();
            assert_eq!(
                &later.body["input"].as_array().unwrap()[2..],
                &body["input"].as_array().unwrap()[3..]
            );
            assert_eq!(later.body["input"][1], wire["input"][1]);
            body["input"][2].as_object_mut().unwrap().remove("type");
            assert!(run(&body, Some(&first.epoch)).is_none());
        }
    }

    #[test]
    fn codex_epoch_and_marker_restore() {
        let body = json!({"model":"gpt","input":[
            {"type":"message","role":"user","content":[{"type":"input_text","text":"первый"}]},
            {"type":"function_call","call_id":"c1","name":"shell"},
            {"type":"function_call_output","call_id":"c1","output":"старый"},
            {"type":"message","role":"user","content":[{"type":"input_text","text":"новый"}]}
        ]});
        let meta = json!({"session_id":"s1","turn_id":"t2","request_kind":"turn"});
        let info = info(
            Agent::Codex,
            &[("x-codex-turn-metadata", meta.to_string())],
            &body,
        );
        let rewritten = rewrite(Agent::Codex, &body, &info, None, |_| {
            let items = body["input"].as_array().unwrap();
            Some(FetchedPack {
                pack: build_pack(Agent::Codex, &items[..items.len() - 1], |_| None),
                through_seq: 0,
                preserve_prefix: false,
            })
        })
        .unwrap();
        assert_eq!(rewritten.body["input"].as_array().unwrap().len(), 2);
        let pack = rewritten.epoch.pack;
        assert!(pack.contains("старый"));
        assert!(!pack.contains("новый"));
        let marked = json!({"input":[
            {"type":"compaction","encrypted_content":format!("zam-pack:{}",pack_id(&pack))},
            {"type":"message","role":"user","content":[{"type":"input_text","text":"следующий"}]}
        ]});
        let restored = restore_codex(&marked, |_| Some(pack.clone())).unwrap();
        assert!(restored.to_string().contains("Запрос пользователя: первый"));
        assert!(!restored.to_string().contains("zam-pack:"));
    }

    #[test]
    fn claude_merge_has_no_assistant_stub() {
        let body = json!({"model":"claude","system":"api","messages":[
            {"role":"user","content":[{"type":"text","text":"<system-reminder>правила</system-reminder>"},{"type":"text","text":"первый"}]},
            {"role":"system","content":[{"type":"text","text":"клиент"}]},
            {"role":"assistant","content":[{"type":"text","text":"ответ"}]},
            {"role":"user","content":[{"type":"text","text":"новый"}]},
            {"role":"system","content":[]}
        ]});
        let headers = vec![
            ("x-claude-code-session-id", "s1".into()),
            ("x-claude-code-prompt-id", "p2".into()),
            ("x-claude-code-request-class", "main".into()),
        ];
        let info = info(Agent::Claude, &headers, &body);
        let rewritten = rewrite(Agent::Claude, &body, &info, None, |dropped| {
            Some(FetchedPack {
                pack: build_pack(Agent::Claude, dropped, |_| None),
                through_seq: 0,
                preserve_prefix: false,
            })
        })
        .unwrap();
        let messages = rewritten.body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[1]["role"], "system");
        assert!(messages[0].to_string().contains("правила"));
        assert!(messages[0].to_string().contains("новый"));
        assert!(
            messages[0]
                .to_string()
                .contains("Запрос пользователя: первый")
        );
        assert!(!rewritten.body.to_string().contains("Принято"));
    }

    #[test]
    fn compaction_protocols_and_unfinished_calls() {
        let body = kimi_body(true);
        body["messages"].as_array().unwrap();
        let mut compact_body = body.clone();
        compact_body["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":"сожми"}));
        let reply = local_compaction(Agent::Kimi, &compact_body, |_| None).unwrap();
        let sse = String::from_utf8(reply.sse).unwrap();
        assert!(sse.contains("chat.completion.chunk"));
        assert!(sse.contains("свежий результат"));
        assert!(sse.ends_with("data: [DONE]\n\n"));

        let codex = json!({"input":[
            {"type":"message","role":"user","content":[{"type":"input_text","text":"запрос"}]},
            {"type":"function_call","call_id":"c1","name":"shell"},
            {"type":"function_call_output","call_id":"c1","output":"результат"},
            {"type":"compaction_trigger"}
        ]});
        let reply = local_compaction(Agent::Codex, &codex, |_| None).unwrap();
        let sse = String::from_utf8(reply.sse).unwrap();
        assert!(sse.contains("response.output_item.done"));
        assert!(sse.contains("zam-pack:"));
        assert!(reply.pack.contains("ход не завершён"));
        assert!(reply.pack.contains("результат"));
    }

    #[test]
    fn focus_retains_both_sides_of_an_earlier_match() {
        let messages = [
            json!({"role":"user","content":"storage migrations"}),
            json!({"role":"assistant","content":"v7"}),
            json!({"role":"user","content":"irrelevant"}),
            json!({"role":"assistant","content":"unrelated answer"}),
            json!({"role":"user","content":"не менять базу"}),
            json!({"role":"assistant","content":"ok"}),
        ];
        let b = focused_local(build_chat(&messages), "storage");
        let text = dialogue::render(&b);
        assert!(text.contains("v7") && text.contains("не менять базу"));
        assert!(!text.contains("unrelated"));
        let pack = opaque(&text).unwrap();
        assert_eq!(dialogue::render(&[pack]), text);
    }

    #[test]
    fn replay_sessions_corpus() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../eval/sessions-corpus/transcripts");
        let mut turns = 0;
        let mut before = 0;
        let mut after = 0;
        let mut fallbacks = 0;
        for name in [
            "export-stream",
            "flag-removal",
            "keyset-index",
            "keyset-outbox",
            "token-refresh",
        ] {
            let input = std::fs::read_to_string(dir.join(format!("shop-{name}.jsonl"))).unwrap();
            let mut prefix = Vec::new();
            for line in input.lines() {
                let item: Value = serde_json::from_str(line).unwrap();
                if item["isSidechain"] == true {
                    continue;
                }
                let msg = item["message"].clone();
                if !prefix.is_empty()
                    && msg["role"] == "user"
                    && let Some(prompt) = msg["content"].as_str()
                {
                    // The next message has not been appended. Never expose a subsequent result.
                    turns += 1;
                    let raw = local_blocks(Agent::Claude, &prefix, |_| None);
                    let focused = focused_local(raw.clone(), prompt);
                    for block in raw.iter().filter(|b| b.required) {
                        assert!(
                            focused
                                .iter()
                                .any(|b| b.required && b.text.contains(&block.text))
                        );
                    }
                    match (
                        merge_packs(vec![], raw, dialogue::MAX_INSERT),
                        merge_packs(vec![], focused, dialogue::MAX_INSERT),
                    ) {
                        (Some((a, _)), Some((b, _))) => {
                            before += a.len();
                            after += b.len();
                            assert!(b.len() <= dialogue::MAX_INSERT);
                        }
                        _ => fallbacks += 1,
                    }
                }
                prefix.push(msg);
            }
        }
        assert!(turns >= 10);
        println!(
            "DIALOGUE_CORPUS turns={turns} before={before} after={after} fallbacks={fallbacks}"
        );
    }

    #[test]
    fn adaptive_prefix_sweep() {
        for agent in [Agent::Codex, Agent::Kimi] {
            for n in [3, 10, 32, 100, 500] {
                let mut rows = Vec::new();
                for i in 0..n {
                    let request = match i {
                        1 => "Только просмотр, без публикации".to_string(),
                        2 => "Только новая метка OAK-82".to_string(),
                        _ => format!("review item {i}"),
                    };
                    for (role, content) in [
                        ("user", request),
                        ("assistant", format!("item {i} {}", "data ".repeat(100))),
                    ] {
                        let mut row = json!({"role":role, "content":content});
                        if agent == Agent::Codex {
                            row["type"] = json!("message");
                        }
                        rows.push(row);
                    }
                }
                let dropped = &rows[usize::from(agent == Agent::Codex)..];
                let local = focused_local(local_blocks(agent, dropped, |_| None), "Продолжай");
                let (pack, _) = merge_packs(Vec::new(), local, dialogue::MAX_INSERT).unwrap();
                let replace = worth_replacing(dropped, &pack, false);
                assert!(pack.contains("без публикации") && pack.contains("OAK-82"));
                assert_eq!(replace, n >= 32);
                println!(
                    "PREFIX_PROBE {}",
                    json!({
                        "agent": if agent == Agent::Codex { "codex" } else { "kimi-code" },
                        "pairs": n, "replace": replace, "before": serde_json::to_vec(dropped).unwrap().len(),
                        "replacement": serde_json::to_vec(&pack).unwrap().len() + 64
                    })
                );
            }
        }
    }

    #[test]
    fn audit_dialog_growth() {
        for n in [10, 100, 500] {
            let rows=(0..n).flat_map(|i|[
                json!({"type":"message","role":"user","content":format!("u{i}")}),
                json!({"type":"message","role":"assistant","content":format!("a{i} {}", "data ".repeat(100))})
            ]).collect::<Vec<_>>();
            let (pack, cost) = merge_packs(
                Vec::new(),
                local_blocks(Agent::Codex, &rows, |_| None),
                dialogue::MAX_INSERT,
            )
            .unwrap();
            assert!(pack.contains(&format!("u{}", n - 1)));
            assert_eq!(cost.total, pack.len());
            assert!(cost.total <= dialogue::MAX_INSERT);
            let focused = focused_local(local_blocks(Agent::Codex, &rows, |_| None), "новая тема");
            let (filtered, _) = merge_packs(Vec::new(), focused, dialogue::MAX_INSERT).unwrap();
            assert!(filtered.contains(&format!("u{}", n - 1)));
            println!(
                "DIALOGUE_PROBE {}",
                json!({"n":n,"cost":cost,"pack":pack,"filtered":filtered})
            );
        }
    }

    #[test]
    fn total_window_includes_schema_and_output() {
        let body = json!({"tools":["a".repeat(900)],"input":"now","max_output_tokens":400});
        assert!(!within_window(&body, Some(1300)));
        assert!(within_window(&body, Some(1600)));
        assert!(within_window(&body, None));
    }

    #[test]
    fn whole_records_survive_without_indentation_parsing() {
        let v1 = "<session-memory version=\"1\">\n## Решения\n- i:id заголовок\nтело\n| < | 🤞 |\n</session-memory>\nэкранировать\n</session-memory>";
        let b = opaque(v1).unwrap();
        let local = build_chat(&[
            json!({"role":"user","content":"<a> новое"}),
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":"<a> новое"}),
        ]);
        assert!(merge_packs(vec![b.clone()], local.clone(), 8).is_none());
        let (pack, cost) = merge_packs(vec![b.clone(), b], local, 2048).unwrap();
        assert_eq!(cost.duplicates, 1);
        assert!(pack.contains("заголовок\nтело\n| < | 🤞 |"));
        assert_eq!(pack.matches("</session-memory>").count(), 1);
        assert_eq!(pack.matches("<a> новое").count(), 2);
        assert!(!pack.contains("версия 3"));
        assert!(opaque("<session-memory version=\"3\">x</session-memory>").is_none());
    }

    #[test]
    fn previous_pack_is_unfolded_not_nested() {
        let old =
            "<session-memory version=\"1\">\n- Запрос пользователя: старый\n</session-memory>";
        let items = vec![
            json!({"role":"user","content":old}),
            json!({"role":"user","content":"новый"}),
            json!({"role":"assistant","content":"ответ"}),
        ];
        let pack = compact(build_chat(&items)).unwrap();
        assert_eq!(pack.matches("<session-memory").count(), 1);
        assert!(pack.contains("старый"));
        assert!(pack.contains("новый"));
    }

    #[test]
    fn subagent_and_auxiliary_are_not_rewritten() {
        let body = kimi_body(false);
        for role in ["subagent", "tower_worker"] {
            let meta = json!({"agent_role":role,"step_reason":"turn_start","user_input_id":"u2"});
            let info = info(
                Agent::Kimi,
                &[("x-msh-client-metadata", meta.to_string())],
                &body,
            );
            assert!(rewrite(Agent::Kimi, &body, &info, None, |_| None).is_none());
        }
        let meta = json!({"agent_role":"main"});
        let info = info(
            Agent::Kimi,
            &[("x-msh-client-metadata", meta.to_string())],
            &body,
        );
        assert!(rewrite(Agent::Kimi, &body, &info, None, |_| None).is_none());
    }
}
