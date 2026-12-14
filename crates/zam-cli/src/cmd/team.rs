//! Общая память команды: состояние, предложение записи и список своих предложений.

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, read_json};

const FEATURE: &str = "team_memory";
const OLD_SERVER: &str = "сервер без общей памяти команды: обновите zam-server до 0.0.40 или новее";

fn old(ctx: &Ctx, e: CliError, statuses: &[u16]) -> CliError {
    old_server(ctx, e, statuses, FEATURE, OLD_SERVER)
}

pub fn status(ctx: &Ctx) -> Result<(), CliError> {
    let v = ctx
        .client
        .get("/team", &[])
        .and_then(read_json)
        .map_err(|e| old(ctx, e, &[404, 405]))?;
    if ctx.json {
        return emit_json(&v);
    }
    if v["enabled"] != true {
        return emit(
            "Общая память команды выключена; включает администратор в WebUI.\n".as_bytes(),
        );
    }
    let c = &v["counts"];
    let mut text = format!(
        "{} · роль {} · записей {}, терминов {}, заметок {}, файлов {}\n",
        v["name"].as_str().unwrap_or("Команда"),
        v["role"].as_str().unwrap_or("none"),
        c["entries"].as_u64().unwrap_or(0),
        c["terms"].as_u64().unwrap_or(0),
        c["notes"].as_u64().unwrap_or(0),
        c["files"].as_u64().unwrap_or(0),
    );
    if let Some(n) = c["reviews"].as_u64() {
        text.push_str(&format!("На рассмотрении: {n}\n"));
    }
    emit(text.as_bytes())
}

pub fn share_body(
    source: &str,
    reason: &str,
    contradicts: &[String],
    supersedes: Option<&str>,
) -> Value {
    let mut body = json!({
        "type": "team",
        "source": source,
        "reason": reason,
        "contradicts": contradicts,
    });
    if let Some(target) = supersedes {
        body["supersedes"] = json!(target);
    }
    body
}

fn propose(ctx: &Ctx, body: &Value) -> Result<Value, CliError> {
    ctx.client
        .post_json("/proposals", body)
        .and_then(read_json)
        .map_err(|e| old(ctx, e, &[400, 404, 405]))
}

pub fn share(
    ctx: &Ctx,
    source: &str,
    reason: &str,
    contradicts: &[String],
    supersedes: Option<&str>,
) -> Result<(), CliError> {
    let v = propose(ctx, &share_body(source, reason, contradicts, supersedes))?;
    if ctx.json {
        return emit_json(&v);
    }
    emit(
        format!(
            "{} — предложено команде; подтверждает владелец в WebUI «Предложения» → «Команде»\n",
            v["proposal"].as_str().unwrap_or("o:?")
        )
        .as_bytes(),
    )
}

pub fn share_created(
    ctx: &Ctx,
    entry: &Value,
    created: bool,
    reason: &str,
) -> Result<(), CliError> {
    let letter = match entry["kind"].as_str() {
        Some("term") => "t",
        _ => "i",
    };
    let source = format!("{letter}:{}", entry["id"].as_str().unwrap_or("?"));
    let proposal = propose(ctx, &share_body(&source, reason, &[], None))?;
    if ctx.json {
        return emit_json(&json!({"entry": entry, "created": created, "team": proposal}));
    }
    super::print_warnings(entry);
    emit(
        format!(
            "{}@{}\n{} — предложено команде; подтверждает владелец в WebUI\n",
            entry["id"].as_str().unwrap_or("?"),
            entry["rev"],
            proposal["proposal"].as_str().unwrap_or("o:?")
        )
        .as_bytes(),
    )
}

pub fn proposals(ctx: &Ctx, status: Option<&str>) -> Result<(), CliError> {
    let mut query = vec![("type", "team"), ("author", "me")];
    if let Some(status) = status {
        query.push(("status", status));
    }
    let v = ctx
        .client
        .get("/proposals", &query)
        .and_then(read_json)
        .map_err(|e| old(ctx, e, &[400, 404, 405]))?;
    if ctx.json {
        return emit_json(&v);
    }
    let mut text = String::new();
    for p in v["proposals"].as_array().into_iter().flatten() {
        let source = p["targets"][0]["target"].as_str().unwrap_or("?");
        text.push_str(&format!(
            "{} [{}] {} · {}\n",
            p["id"].as_str().unwrap_or("o:?"),
            p["status"].as_str().unwrap_or("?"),
            source,
            p["reason"].as_str().unwrap_or("")
        ));
    }
    if text.is_empty() {
        text.push_str("Предложений команде нет.\n");
    }
    emit(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_request_contains_team_links() {
        let contradicts = vec!["i:01J00000000000000000000000".to_string()];
        let v = share_body(
            "n:01J00000000000000000000001",
            "Знание полезно всей команде",
            &contradicts,
            Some("i:01J00000000000000000000002"),
        );
        assert_eq!(v["type"], "team");
        assert_eq!(v["contradicts"], json!(contradicts));
        assert_eq!(v["supersedes"], "i:01J00000000000000000000002");
    }
}
