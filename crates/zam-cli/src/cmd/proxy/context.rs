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

pub fn merge_packs(server: Option<&str>, local: &str) -> String {
    let mut lines = Vec::new();
    if let Some(server) = server {
        unpack_into(server, &mut lines);
    }
    unpack_into(local, &mut lines);
    pack_wrap(lines)
}

fn masked_pack(text: String) -> String {
    zam_secrets::mask_flags(&zam_secrets::mask_text(&text))
}

fn pack_wrap(lines: Vec<String>) -> String {
    masked_pack(format!("{PACK_OPEN}\n{}\n{PACK_CLOSE}", lines.join("\n")))
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.len() <= RESULT_EDGE * 2 {
        return text.to_string();
    }
    let head = &text[..text.floor_char_boundary(RESULT_EDGE)];
    let tail = &text[text.ceil_char_boundary(text.len() - RESULT_EDGE)..];
    let omitted = text.len() - head.len() - tail.len();
    format!("{head} […пропущено {omitted} байт…] {tail}")
}

fn add(lines: &mut Vec<String>, line: String) {
    if !lines.contains(&line) {
        lines.push(line);
    }
}

fn unpack_into(text: &str, lines: &mut Vec<String>) -> bool {
    let Some(start) = text.find("<session-memory") else {
        return false;
    };
    let Some(open_end) = text[start..].find('>').map(|n| start + n + 1) else {
        return false;
    };
    let Some(end) = text[open_end..].find(PACK_CLOSE).map(|n| open_end + n) else {
        return false;
    };
    for line in text[open_end..end].lines() {
        if line.starts_with("- ") || line.starts_with("  ") {
            add(lines, line.to_string());
        }
    }
    true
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
    lines: Vec<String>,
    tools: Vec<String>,
    answer: String,
    results: Vec<(String, String)>,
}

impl PackBuilder {
    fn flush(&mut self, final_turn: bool) {
        if !self.answer.trim().is_empty() {
            add(
                &mut self.lines,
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
                format!(
                    "  вызовы: {}; {tag}; результаты вызовов:",
                    self.tools.join(", ")
                ),
            );
            for (name, result) in &self.results {
                add(&mut self.lines, format!("    [{name}] {}", clip(result)));
            }
        }
    }

    fn request(&mut self, text: &str) {
        self.flush(true);
        self.tools.clear();
        self.answer.clear();
        self.results.clear();
        add(&mut self.lines, format!("- Запрос пользователя: {text}"));
    }

    fn finish(mut self) -> String {
        self.flush(false);
        pack_wrap(self.lines)
    }
}

fn build_anthropic(items: &[Value]) -> String {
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
                            if !text.is_empty()
                                && !text.starts_with('<')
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

fn build_responses<F>(items: &[Value], mut resolve: F) -> String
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
            if !text.is_empty() && !text.starts_with('<') {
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

fn build_chat(items: &[Value]) -> String {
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
                    if !text.is_empty() && !text.starts_with('<') {
                        add(&mut b.lines, format!("- Запрос пользователя: {text}"));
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
pub fn build_pack<F>(agent: Agent, items: &[Value], resolve: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    match agent {
        Agent::Claude => build_anthropic(items),
        Agent::Codex => build_responses(items, resolve),
        Agent::Kimi => build_chat(items),
    }
}

fn as_array<'a>(body: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    body.get(key).and_then(Value::as_array)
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
                turn_key,
                pack: String::new(),
                through_seq: 0,
                disabled: false,
            }
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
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
                head_sha256,
                turn_key,
                pack: String::new(),
                through_seq: 0,
                disabled: false,
            }
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
    }
    let anchor = epoch.anchor;
    let mut user = items[anchor].clone();
    let mut content = vec![json!({"type":"input_text","text":epoch.pack})];
    content.extend(
        user.get("content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );
    user["content"] = Value::Array(content);
    let mut rewritten = items[..epoch.head_n].to_vec();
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
                head_sha256,
                turn_key,
                pack: String::new(),
                through_seq: 0,
                disabled: false,
            }
        }
        _ => return None,
    };
    if epoch.pack.is_empty() {
        let fetched = fetch(&dropped)?;
        epoch.pack = fetched.pack;
        epoch.through_seq = fetched.through_seq;
    }
    let mut rewritten: Vec<Value> = messages[..epoch.head_n]
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != first_user)
        .map(|(_, message)| message.clone())
        .collect();
    rewritten.push(json!({"role":"user","content":epoch.pack}));
    rewritten.extend_from_slice(&messages[epoch.anchor..]);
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
            let pack = build_anthropic(&messages);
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
            let pack = build_responses(&items[..items.len() - 1], resolve);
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
            let pack = build_chat(&messages[first_user..messages.len() - 1]);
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
    fn kimi_epoch_stable_and_keeps_current_turn() {
        let body = kimi_body(false);
        let info = kimi_info(&body, "turn_start");
        let first = rewrite(Agent::Kimi, &body, &info, None, |dropped| {
            let local = build_chat(dropped);
            assert!(local.contains("Запрос пользователя: первый запрос"));
            Some(FetchedPack {
                pack: local,
                through_seq: 7,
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
            let local = build_chat(dropped);
            assert!(local.contains("Запрос пользователя: первый запрос"));
            Some(FetchedPack {
                pack: local,
                through_seq: 6,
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
    fn previous_pack_is_unfolded_not_nested() {
        let old =
            "<session-memory version=\"1\">\n- Запрос пользователя: старый\n</session-memory>";
        let items = vec![
            json!({"role":"user","content":old}),
            json!({"role":"user","content":"новый"}),
            json!({"role":"assistant","content":"ответ"}),
        ];
        let pack = build_chat(&items);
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
