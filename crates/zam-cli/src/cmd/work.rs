//! `zam work` — внутренние работы памяти (M7.3 §6.3 п. 8): состояние исполнителя, пакет работы,
//! итог и возврат в очередь.
//!
//! - `zam work status` — режимы видов, очередь, последняя ночь, расход токенов модели (`GET
//!   /works/usage`, `GET /works`); у работы — пространство по имени (решение, Knowledge, Rules),
//!   у законченной — итог строкой: счёт и причины отклонённых элементов, у `bad_json` — причины
//!   разбора ответа без его текста (M7.7, признак `works_result_reasons`; старый сервер полей не
//!   отдаёт — строка без них).
//! - `zam work next [--kind K] [--budget N]` — пакет `POST /recall {event: "work"}`: захват
//!   старейшей работы для сессии агента (`ZAM_SESSION` или сессия хуков); без сессии сервер
//!   отвечает 400 — итог принимает только захватившая сессия.
//! - `zam work put <файл.json> [--key K]` — итог `POST /works/{id}/result`: файл — `{work:
//!   "j:<id>", items: […], skip?}` (как `data` у `memory_log kind=work`).
//! - `zam work release j:<id>` — вернуть работу в очередь без итога.
//!
//! Сервер без признака `works` в `GET /health` `features` — код 1 с подсказкой обновить
//! `zam-server` ([`unsupported`]).
use std::path::Path;

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json, has_feature, old_server};
use crate::cli_help::russian;
use crate::client::{CliError, read_json};

/// Признак внутренних работ в `GET /health` `features` (`docs/api-compat.md`).
const FEATURE: &str = "works";
/// Сообщение для сервера без внутренних работ.
fn unsupported() -> &'static str {
    super::copy(
        "This server does not support background jobs. Update zam-server to 0.0.16-m7.3 or later.",
        "сервер не поддерживает внутренние работы: нужен zam-server 0.0.16-m7.3 или новее",
    )
}

/// Ошибка запроса возможности внутренних работ: так отвечает старый сервер (404 — нет маршрута,
/// 400 — неизвестное событие `work` у `/recall`, 405 — нет метода).
fn old(ctx: &Ctx, e: CliError) -> CliError {
    old_server(ctx, e, &[400, 404, 405], FEATURE, unsupported())
}

/// Голый id работы из `j:<id>` или id.
fn work_id(raw: &str) -> Result<String, CliError> {
    let s = raw.trim();
    let id = s.strip_prefix("j:").unwrap_or(s);
    if id.is_empty() || id.contains(['/', '?', '#', ' ']) {
        return Err(CliError::input(super::copy(
            "job: j:<id>",
            "работа: j:<id>",
        )));
    }
    Ok(id.to_string())
}

/// `zam work status`.
pub fn status(ctx: &Ctx) -> Result<(), CliError> {
    let health = read_json(ctx.client.get("/health", &[])?)?;
    if !has_feature(&health, FEATURE) {
        return Err(CliError::config(unsupported()));
    }
    let usage = ctx
        .client
        .get("/works/usage", &[])
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    let works = ctx
        .client
        .get("/works", &[("limit", "20")])
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    if ctx.json {
        return emit_json(&json!({"usage": usage, "works": works["works"]}));
    }
    let ru = russian();
    let mut out = String::new();
    let modes: Vec<String> = usage["modes"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| match v["reason"].as_str() {
                    Some(r) => format!("{k} {} ({r})", v["mode"].as_str().unwrap_or("?")),
                    None => format!("{k} {}", v["mode"].as_str().unwrap_or("?")),
                })
                .collect()
        })
        .unwrap_or_default();
    out.push_str(&localized!(
        ru,
        "modes: {}\n",
        "режимы: {}\n",
        modes.join(", ")
    ));
    let list = works["works"].as_array().cloned().unwrap_or_default();
    let open: Vec<String> = list
        .iter()
        .filter(|w| matches!(w["state"].as_str(), Some("queued" | "running")))
        .map(|w| {
            format!(
                "{} {} [{}] {}{}",
                w["id"].as_str().unwrap_or("?"),
                w["kind"].as_str().unwrap_or("?"),
                w["state"].as_str().unwrap_or("?"),
                w["mode"].as_str().unwrap_or("?"),
                place(w),
            )
        })
        .collect();
    if open.is_empty() {
        out.push_str(super::copy("queue: empty\n", "очередь: пусто\n"));
    } else {
        out.push_str(&localized!(ru, "queue: {}\n", "очередь: {}\n", open.len()));
        for l in &open {
            out.push_str(&format!("  {l}\n"));
        }
    }
    let night = &usage["night"];
    out.push_str(&localized!(
        ru,
        "last night: {} (window {} {}, {} min)\n",
        "последняя ночь: {} (окно {} {}, {} мин)\n",
        usage["last_night"].as_str().unwrap_or("—"),
        night["at"].as_str().unwrap_or("?"),
        night["tz"].as_str().unwrap_or("?"),
        night["window_min"],
    ));
    out.push_str(&localized!(
        ru,
        "model tokens: today {} of {}, this month {} of {}\n",
        "токены модели: сутки {} из {}, месяц {} из {}\n",
        usage["day"]["tokens"],
        usage["day"]["limit"],
        usage["month"]["tokens"],
        usage["month"]["limit"],
    ));
    for w in list
        .iter()
        .filter(|w| !matches!(w["state"].as_str(), Some("queued" | "running")))
        .take(5)
    {
        out.push_str(&format!(
            "  {} {} [{}] {}{}\n",
            w["id"].as_str().unwrap_or("?"),
            w["kind"].as_str().unwrap_or("?"),
            w["state"].as_str().unwrap_or("?"),
            w["finished_at"]
                .as_str()
                .map(super::agent_time)
                .unwrap_or_default(),
            place(w),
        ));
        if let Some(r) = outcome_line(w, ru) {
            out.push_str(&format!("    {r}\n"));
        }
    }
    emit(out.as_bytes())
}

/// Пространство работы по имени (` · Проект`, ` · Knowledge`); сервер старше M7.7 имени не
/// отдаёт — пусто.
fn place(w: &Value) -> String {
    w["space_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| format!(" · {s}"))
        .unwrap_or_default()
}

/// Причин отказа в строке итога — не больше (остальные — `--json`).
const REASONS_SHOWN: usize = 3;

/// Итог законченной работы строкой (M7.7): «принято 1, отклонено 2: <причина>; <причина>»; у
/// `bad_json` — «ответ не JSON: 1) синтаксис, строка 2, столбец 1 — лишняя запятая; 2) нет
/// JSON-объекта»; итога нет — `None`.
fn outcome_line(w: &Value, ru: bool) -> Option<String> {
    let r = &w["result"];
    if let Some(errs) = r["json_errors"].as_array().filter(|a| !a.is_empty()) {
        let parts: Vec<String> = errs
            .iter()
            .map(|f| format!("{}) {}", f["attempt"], json_fault_text(f, ru)))
            .collect();
        return Some(localized!(
            ru,
            "invalid JSON response: {}",
            "ответ не JSON: {}",
            parts.join("; ")
        ));
    }
    if let Some(e) = r["error"].as_str() {
        return Some(localized!(
            ru,
            "response does not match the result schema: {e}",
            "ответ не по схеме итога: {e}"
        ));
    }
    let n = |k: &str| r[k].as_array().map_or(0, Vec::len);
    if !r.is_object() {
        return None;
    }
    let mut s = localized!(ru, "accepted {}", "принято {}", n("accepted"));
    let rejected = r["rejected"].as_array().cloned().unwrap_or_default();
    if !rejected.is_empty() {
        let reasons: Vec<&str> = rejected
            .iter()
            .take(REASONS_SHOWN)
            .map(|x| x["reason"].as_str().unwrap_or("?"))
            .collect();
        let more = if rejected.len() > REASONS_SHOWN {
            "; …"
        } else {
            ""
        };
        s.push_str(&localized!(
            ru,
            ", rejected {}: {}{more}",
            ", отклонено {}: {}{more}",
            rejected.len(),
            reasons.join("; ")
        ));
    }
    if n("skip") > 0 {
        s.push_str(&localized!(ru, ", declined {}", ", отказ {}", n("skip")));
    }
    if n("skipped") > 0 {
        s.push_str(&localized!(
            ru,
            ", no result {}",
            ", без итога {}",
            n("skipped")
        ));
    }
    Some(s)
}

/// Причина неразобранного ответа (`result.json_errors[]`) без текста ответа.
fn json_fault_text(f: &Value, ru: bool) -> String {
    let what = match f["kind"].as_str() {
        Some("syntax") => {
            if ru {
                "синтаксис"
            } else {
                "syntax error"
            }
        }
        Some("eof") => {
            if ru {
                "JSON оборван"
            } else {
                "incomplete JSON"
            }
        }
        Some("data") => {
            if ru {
                "данные не той формы"
            } else {
                "unexpected data structure"
            }
        }
        Some("no_object") => {
            if ru {
                "нет JSON-объекта"
            } else {
                "missing JSON object"
            }
        }
        Some("unclosed") => {
            if ru {
                "объект не закрыт — ответ оборван"
            } else {
                "unclosed object in a truncated response"
            }
        }
        Some("not_object") => {
            if ru {
                "JSON — не объект"
            } else {
                "JSON value is not an object"
            }
        }
        _ => {
            if ru {
                "не разобран"
            } else {
                "could not parse"
            }
        }
    };
    let mut s = what.to_string();
    if let (Some(l), Some(c)) = (f["line"].as_u64(), f["column"].as_u64()) {
        s.push_str(&localized!(
            ru,
            ", line {l}, column {c}",
            ", строка {l}, столбец {c}"
        ));
    }
    if let Some(d) = f["detail"].as_str() {
        s.push_str(&format!(" — {d}"));
    }
    s
}

/// `zam work next [--kind K] [--budget N]`.
pub fn next(ctx: &Ctx, kind: Option<&str>, budget: Option<u32>) -> Result<(), CliError> {
    let mut body = json!({"event": "work"});
    if let Some(k) = kind {
        body["kind"] = json!(k);
    }
    if let Some(b) = budget {
        body["budget_tokens"] = json!(b);
    }
    let v = ctx
        .client
        .post_json("/recall", &body)
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    if ctx.json {
        return emit_json(&v);
    }
    let mut out = v["text"]
        .as_str()
        .unwrap_or_default()
        .trim_end()
        .to_string();
    out.push('\n');
    emit(out.as_bytes())
}

/// Строка итога: состояние, счёт и причины отказов.
fn result_text(v: &Value, ru: bool) -> String {
    let n = |k: &str| v[k].as_array().map_or(0, Vec::len);
    let mut s = localized!(
        ru,
        "{}: {} — accepted {}, rejected {}, declined {}, no result {}\n",
        "{}: {} — принято {}, отклонено {}, отказ {}, без итога {}\n",
        v["work"].as_str().unwrap_or("?"),
        v["state"].as_str().unwrap_or("?"),
        n("accepted"),
        n("rejected"),
        n("skip"),
        n("skipped"),
    );
    for r in v["rejected"].as_array().into_iter().flatten() {
        s.push_str(&format!(
            "  n {} {}: {}\n",
            r["n"],
            r["target"].as_str().unwrap_or(""),
            r["reason"].as_str().unwrap_or("")
        ));
    }
    // записи принятого, которые не сделаны при закрытии (кандидат в Rules: повтор, предел)
    for w in v["warnings"].as_array().into_iter().flatten() {
        s.push_str(&localized!(
            ru,
            "  warning: {}\n",
            "  предупреждение: {}\n",
            w.as_str().unwrap_or("")
        ));
    }
    s
}

/// `zam work put <файл.json> [--key K]`.
pub fn put(ctx: &Ctx, file: &Path, key: Option<&str>) -> Result<(), CliError> {
    let raw = std::fs::read_to_string(file)
        .map_err(|e| CliError::input(format!("{}: {e}", file.display())))?;
    let data: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::input(localized!(
            russian(),
            "{}: invalid JSON: {e}",
            "{}: не JSON: {e}",
            file.display()
        ))
    })?;
    let work = data["work"].as_str().ok_or_else(|| {
        CliError::input(super::copy(
            "the file must contain work: \"j:<id>\" from the job package",
            "в файле нет work: \"j:<id>\" (работа из пакета)",
        ))
    })?;
    let id = work_id(work)?;
    let mut body = json!({});
    for k in ["items", "skip"] {
        if let Some(v) = data.get(k).filter(|v| !v.is_null()) {
            body[k] = v.clone();
        }
    }
    let headers: Vec<(&str, &str)> = key.map(|k| ("Idempotency-Key", k)).into_iter().collect();
    let v = ctx
        .client
        .post_json_with(&format!("/works/{id}/result"), &body, &headers)
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    if ctx.json {
        return emit_json(&v);
    }
    emit(result_text(&v, russian()).as_bytes())
}

/// `zam work release j:<id>`.
pub fn release(ctx: &Ctx, raw: &str) -> Result<(), CliError> {
    let id = work_id(raw)?;
    let v = ctx
        .client
        .post_json(&format!("/works/{id}/release"), &json!({}))
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    if ctx.json {
        return emit_json(&v);
    }
    emit(
        format!(
            "{}: {}\n",
            v["work"].as_str().unwrap_or("?"),
            v["state"].as_str().unwrap_or("?")
        )
        .as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ссылка `j:` и голый id; пусто и пути — отказ.
    #[test]
    fn work_id_cases() {
        assert_eq!(work_id("j:abc").unwrap(), "abc");
        assert_eq!(work_id(" abc ").unwrap(), "abc");
        assert!(work_id("j:").is_err());
        assert!(work_id("a/b").is_err());
    }

    /// Строка итога — счёт и отказы.
    #[test]
    fn result_text_lists_rejects() {
        let v = json!({"work": "j:1", "state": "done", "accepted": [1], "skip": [],
                       "skipped": [3], "rejected": [{"n": 2, "target": "i:x", "reason": "нет"}],
                       "warnings": ["i:y: кандидат не записан"]});
        let en = result_text(&v, false);
        assert!(en.contains("warning: i:y: кандидат не записан"));
        assert!(en.starts_with("j:1: done — accepted 1, rejected 1, declined 0, no result 1"));
        let t = result_text(&v, true);
        assert!(
            t.contains("предупреждение: i:y: кандидат не записан"),
            "{t}"
        );
        assert!(
            t.starts_with("j:1: done — принято 1, отклонено 1, отказ 0, без итога 1"),
            "{t}"
        );
        assert!(t.contains("n 2 i:x: нет"), "{t}");
    }

    /// M7.7: строка итога законченной работы — счёт и причины отказов (не больше трёх), у
    /// `bad_json` — причины разбора; пространство — по имени.
    #[test]
    fn outcome_line_reasons_and_json_errors() {
        let w = json!({"space_name": "Проект Альфа", "result": {
            "accepted": [{"n": 1}], "skip": [], "skipped": [{"n": 6}],
            "rejected": [
                {"n": 2, "reason": "слов в вопросе 23 — нужно 4–20"},
                {"n": 3, "reason": "дата в вопросе: спроси без даты"},
                {"n": 4, "reason": "р3"}, {"n": 5, "reason": "р4"}]}});
        assert_eq!(place(&w), " · Проект Альфа");
        let t = outcome_line(&w, true).unwrap();
        assert!(
            t.starts_with("принято 1, отклонено 4: слов в вопросе 23 — нужно 4–20; дата"),
            "{t}"
        );
        assert!(t.contains("р3; …") && !t.contains("р4"), "{t}");
        assert!(t.ends_with(", без итога 1"), "{t}");
        let w = json!({"result": {"json_errors": [
            {"attempt": 1, "kind": "syntax", "line": 2, "column": 1,
             "detail": "лишняя запятая перед } или ]"},
            {"attempt": 2, "kind": "no_object", "line": null, "column": null, "detail": null}]}});
        assert_eq!(place(&w), "");
        assert!(
            outcome_line(&w, false)
                .unwrap()
                .starts_with("invalid JSON response: 1) syntax error, line 2, column 1")
        );
        assert_eq!(
            outcome_line(&w, true).unwrap(),
            "ответ не JSON: 1) синтаксис, строка 2, столбец 1 — лишняя запятая перед } или ]; \
             2) нет JSON-объекта"
        );
        assert_eq!(outcome_line(&json!({"result": null}), true), None);
    }
}
