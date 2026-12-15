//! Адаптация фикстур ТС-2 к формату журнала и учёту живости дерева сессий.
use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub(super) fn copy_new(bin: &Path, path: &Path) -> Result<()> {
    let mut source = std::fs::File::open(bin)?;
    let mut target = std::fs::File::create_new(path)?;
    std::io::copy(&mut source, &mut target)?;
    target.set_permissions(source.metadata()?.permissions())?;
    Ok(())
}

pub(super) struct KimiProbe(std::path::PathBuf);

impl KimiProbe {
    pub(super) fn binary(&self) -> std::path::PathBuf {
        self.0
            .join("bin")
            .join(format!("kimi{}", std::env::consts::EXE_SUFFIX))
    }
}

impl Drop for KimiProbe {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!(
                "Не удалось удалить каталог прогона Kimi {}: {e}",
                self.0.display()
            );
        }
    }
}

/// Прогреть новую копию до начала хронометража. Версию и канал доставки
/// определяет сам хук в профиле каждой сессии, его кэш не подменяем.
pub(super) fn warm_kimi(bin: &Path, work: &Path) -> Result<KimiProbe> {
    use std::time::{Duration, Instant};
    let home = work.join(format!("kimi-probe-{}", std::process::id()));
    std::fs::create_dir_all(work)?;
    std::fs::create_dir(&home)?;
    let probe = KimiProbe(home);
    std::fs::create_dir(probe.0.join("bin"))?;
    let path = probe.binary();
    copy_new(bin, &path)?;
    let version = zam_core::probe::version_until(
        &path,
        &[("KIMI_CODE_HOME", probe.0.as_os_str())],
        Instant::now() + Duration::from_secs(30),
        &|| false,
    )?;
    ensure!(!version.is_empty(), "пустая версия Kimi");
    println!("Kimi Code {version}, прогрев выполнен");
    Ok(probe)
}

/// Только для одноразовой базы стенда. Сервер берёт максимум last_seen_at по
/// дереву, включая уже завершённых потомков. Чужие ветки и старые даты не трогаем.
pub(super) fn abandon_tree(c: &Connection, sid: &str, at: &str) -> Result<bool> {
    let (has_sessions, has_parent): (bool, bool) = c.query_row(
        "SELECT count(*) > 0, count(*) FILTER (WHERE name = 'parent_id') > 0
         FROM pragma_table_info('sessions')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if !has_sessions {
        return Ok(false);
    }
    let sql = if has_parent {
        "WITH RECURSIVE tree(id) AS (
           SELECT id FROM sessions WHERE id = ?1 AND ended_at IS NULL
           UNION
           SELECT s.id FROM sessions s JOIN tree t ON s.parent_id = t.id
         )
         UPDATE sessions SET last_seen_at = min(last_seen_at, ?2)
         WHERE id IN (SELECT id FROM tree)"
    } else {
        "UPDATE sessions SET last_seen_at = min(last_seen_at, ?2) WHERE id = ?1 AND ended_at IS NULL"
    };
    Ok(c.execute(sql, params![sid, at])? > 0)
}

/// Исходные пять журналов записаны в формате Claude. Для Codex воспроизводим
/// те же наблюдения. Итог инструмента появляется только при получении результата.
pub(super) fn codex_transcript(text: &str, sid: &str, project: &Path) -> Result<String> {
    let mut output = String::new();
    let mut calls = BTreeMap::new();
    for line in text.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["isSidechain"] == true {
            continue;
        }
        let mut emit = |kind: &str, payload: Value| {
            let item = json!({"timestamp":row["timestamp"],"type":kind,"payload":payload});
            output.push_str(&item.to_string());
            output.push('\n');
        };
        if row["message"]["role"] == "user"
            && let Some(message) = row["message"]["content"].as_str()
        {
            if !calls.is_empty() {
                anyhow::bail!("незавершённый вызов перед новой репликой ТС-2");
            }
            emit(
                "event_msg",
                json!({"type":"user_message","message":message}),
            );
            continue;
        }
        for item in row["message"]["content"]
            .as_array()
            .context("формат журнала ТС-2")?
        {
            match item["type"].as_str() {
                Some("text") => emit(
                    "event_msg",
                    json!({"type":"agent_message","message":item["text"]}),
                ),
                Some("tool_use") => {
                    let id = item["id"].as_str().context("вызов без id")?;
                    ensure!(
                        calls.insert(id.to_owned(), item.clone()).is_none(),
                        "повтор вызова"
                    );
                }
                Some("tool_result") => {
                    let id = item["tool_use_id"].as_str().context("результат без id")?;
                    let call = calls.remove(id).context("результат без вызова")?;
                    let failed = item["is_error"] == true;
                    let data = match call["name"].as_str() {
                        Some("Bash") => json!({"type":"CommandExecution","id":id,
                            "command":call["input"]["command"],"aggregated_output":item["content"],
                            "status": if failed {"failed"} else {"completed"}}),
                        Some("Edit") if failed => continue,
                        Some("Edit") => {
                            let path = call["input"]["file_path"]
                                .as_str()
                                .context("Edit без пути")?;
                            json!({"type":"FileChange","id":id,"changes":{(path):{"type":"update"}}})
                        }
                        _ => anyhow::bail!("неизвестный инструмент ТС-2"),
                    };
                    emit("event_msg", json!({"type":"item_completed","item":data}));
                }
                _ => anyhow::bail!("неизвестное событие ТС-2"),
            }
        }
    }
    ensure!(calls.is_empty(), "нет результата вызова ТС-2");
    let meta = json!({"type":"session_meta","payload":{"id":sid,"cwd":project}});
    Ok(format!("{meta}\n{output}"))
}

/// Kimi получает массив частей, path, структурированную ошибку и строковый
/// результат. Исходный текст файла не входит в расход подсказок.
pub(super) fn kimi_input(input: &mut Value) {
    if let Some(text) = input["prompt"].as_str() {
        input["prompt"] = json!([{"type":"text","text":text}]);
    }
    if let Some(args) = input["tool_input"].as_object_mut()
        && let Some(path) = args.remove("file_path")
    {
        args.insert("path".into(), path);
    }
    if let Some(error) = input["error"].as_str() {
        input["error"] = json!({"message":error});
    }
    if input["hook_event_name"] == "PostToolUse" {
        input.as_object_mut().unwrap().remove("tool_response");
        input["tool_output"] = json!("fixture");
    }
}

pub(super) fn kimi_output(input: &Value, out: &str) -> (String, bool) {
    let event = input["hook_event_name"].as_str().unwrap_or_default();
    let text = out.trim_end();
    if text.is_empty() {
        return (String::new(), false);
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return if event == "UserPromptSubmit" {
            (text.to_owned(), false)
        } else {
            (String::new(), true)
        };
    };
    let hook = &value["hookSpecificOutput"];
    match event {
        "UserPromptSubmit" => value["message"].as_str(),
        "SessionStart" => hook["additionalContext"].as_str(),
        "PostToolUse" => hook["updatedToolOutput"].as_str().and_then(|result| {
            result
                .strip_prefix(input["tool_output"].as_str()?)
                .map(str::trim_start)
        }),
        "PreToolUse" if hook["permissionDecision"] == "deny" => {
            hook["permissionDecisionReason"].as_str()
        }
        "Stop" if value["decision"] == "block" => value["reason"].as_str(),
        _ => None,
    }
    .map_or_else(|| (String::new(), true), |s| (s.to_owned(), false))
}

/// Восстанавливаем wire только из наблюдений, доступных на момент завершения
/// вызова. В основном журнале Kimi снимок не использует ответы ассистента.
pub(super) fn kimi_transcript(text: &str) -> Result<String> {
    let mut wire = String::new();
    let mut emit = |mut item: Value| {
        item["agentId"] = json!("main");
        wire.push_str(&item.to_string());
        wire.push('\n');
    };
    for line in codex_transcript(text, "fixture", Path::new("."))?.lines() {
        let row: Value = serde_json::from_str(line)?;
        let p = &row["payload"];
        match p["type"].as_str() {
            Some("user_message") => emit(json!({"type":"turn.prompt","origin":{"kind":"user"},
                "input":[{"type":"text","text":p["message"]}]})),
            Some("item_completed") => {
                let i = &p["item"];
                let (name, args) = match i["type"].as_str() {
                    Some("CommandExecution") => ("Bash", json!({"command":i["command"]})),
                    Some("FileChange") => {
                        let path = i["changes"]
                            .as_object()
                            .and_then(|m| m.keys().next())
                            .context("Edit без файла")?;
                        ("Edit", json!({"path":path}))
                    }
                    _ => anyhow::bail!("неизвестное действие ТС-2"),
                };
                emit(json!({"type":"context.append_loop_event","event":{
                    "type":"tool.call","name":name,"toolCallId":i["id"],"args":args}}));
                emit(json!({"type":"context.append_loop_event","event":{
                    "type":"tool.result","toolCallId":i["id"],"result":{
                        "isError":i["status"]=="failed","output":i["aggregated_output"]}}}));
            }
            _ => {}
        }
    }
    Ok(wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kimi_counts_only_delivered_context() {
        let mut input = json!({"hook_event_name":"UserPromptSubmit","prompt":"вопрос"});
        kimi_input(&mut input);
        assert_eq!(input["prompt"][0]["text"], "вопрос");
        assert_eq!(kimi_output(&input, "факт\n"), ("факт".into(), false));
        let context = r#"{"hookSpecificOutput":{"additionalContext":"факт"}}"#;
        assert!(kimi_output(&input, context).1);
        input["hook_event_name"] = json!("SessionStart");
        assert_eq!(kimi_output(&input, context), ("факт".into(), false));
        input["hook_event_name"] = json!("PostToolUse");
        kimi_input(&mut input);
        let updated = r#"{"hookSpecificOutput":{"updatedToolOutput":"fixture\nфакт"}}"#;
        assert_eq!(kimi_output(&input, updated), ("факт".into(), false));
        assert!(kimi_output(&input, context).1);
        input["hook_event_name"] = json!("PostToolUseFailure");
        assert!(kimi_output(&input, updated).1);
        assert_eq!(kimi_output(&input, ""), (String::new(), false));
    }

    #[test]
    fn kimi_wire_pairs_calls_and_preserves_failure() {
        let input = r#"{"message":{"role":"user","content":"запрос"}}
{"message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"check"}}]}}
{"message":{"content":[{"type":"tool_result","tool_use_id":"t","is_error":true,"content":"failed"}]}}"#;
        let rows = kimi_transcript(input)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["input"][0]["text"], "запрос");
        assert_eq!(rows[1]["event"]["args"]["command"], "check");
        assert_eq!(
            rows[1]["event"]["toolCallId"],
            rows[2]["event"]["toolCallId"]
        );
        assert_eq!(rows[2]["event"]["result"]["isError"], true);
        assert!(kimi_transcript(input.lines().nth(1).unwrap()).is_err());
    }

    #[test]
    fn abandon_only_requested_branch() {
        let c = Connection::open_in_memory().unwrap();
        assert!(!abandon_tree(&c, "a", "1").unwrap());
        c.execute_batch(
            "CREATE TABLE sessions(id TEXT, parent_id TEXT, last_seen_at TEXT, ended_at TEXT);
            INSERT INTO sessions VALUES ('a',NULL,'3',NULL), ('b','a','3','3'), ('c','b','2',NULL),
            ('d',NULL,'3',NULL), ('e','a','0',NULL);",
        )
        .unwrap();
        assert!(!abandon_tree(&c, "b", "1").unwrap());
        assert!(abandon_tree(&c, "a", "1").unwrap());
        let value: String = c
            .query_row(
                "SELECT group_concat(last_seen_at,'') FROM (SELECT * FROM sessions ORDER BY id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(value, "11130");
    }

    #[test]
    fn codex_observes_fixture_prompts_and_results() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../eval/sessions-corpus/transcripts");
        for file in std::fs::read_dir(&path).unwrap() {
            let file = file.unwrap().path();
            if file.extension() != Some(std::ffi::OsStr::new("jsonl")) {
                continue;
            }
            let input = std::fs::read_to_string(file).unwrap();
            let text = codex_transcript(&input, "ts2", &path).unwrap();
            let events = text
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(events[0]["payload"]["id"], "ts2");
            assert!(
                events
                    .iter()
                    .any(|e| e["payload"]["type"] == "user_message")
            );
            assert!(
                events
                    .iter()
                    .any(|e| e["payload"]["type"] == "item_completed")
            );
        }
    }
}
