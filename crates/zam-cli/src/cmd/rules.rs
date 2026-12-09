//! `zam rules` — кандидаты в Rules (M7.3 §6.7 п. 2): агент предлагает правило, человек решает
//! в WebUI «Предложения» (вкладка «Правила»).
//!
//! - `zam rules candidate <путь> --file F --reason R [--basis ID]… [--project]` — спонтанный
//!   кандидат `POST /proposals {type: "rule", path, content, reason, basis}`: путь —
//!   `rules:/<путь>` или путь заметки Rules, текст — из файла (до 200 токенов, без URL и блоков
//!   кода), довод — почему это правило для всех проектов (20–2000 символов). Тот же путь и текст —
//!   прежнее предложение.
//!   `--project` (M9.1, правила проекта §8.7) — правило одного проекта: тело ещё `scope: "project"`
//!   и `solution` (GUID пути `<GUID>:/rules/…`, иначе `solution.toml`), путь —
//!   `solution:/rules/<путь>`, `<GUID>:/rules/<путь>` или путь под `rules/`; сервер без признака
//!   `project_rules` — код 1 ([`PROJECT_OLD_SERVER`]).
//! - `zam rules candidates [--status S]` — свои кандидаты (`GET /proposals?author=me`), по
//!   умолчанию — все, кроме отказов исполнителя; адрес — по цели карточки (`scope`).
//!
//! Сервер без признака `proposals` в `GET /health` `features` — код 1 с подсказкой обновить
//! `zam-server` ([`OLD_SERVER`]).
use std::path::Path;

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, read_json};

/// Признак кандидатов в Rules в `GET /health` `features` (`docs/api-compat.md`).
const FEATURE: &str = "proposals";
/// Сообщение для сервера без кандидатов в Rules.
pub const OLD_SERVER: &str = "сервер не поддерживает кандидаты в Rules (/proposals): обновите \
     zam-server до 0.0.16-m7.3 или новее";

/// Признак правил проекта в `GET /health` `features` (M9.1).
const PROJECT_FEATURE: &str = "project_rules";
/// Сообщение для сервера без правил проекта (M9.1, правила проекта §8.7).
pub const PROJECT_OLD_SERVER: &str =
    "сервер не поддерживает правила проекта: обновите zam-server до 0.0.36-m9.1 или новее";

/// Ошибка запроса кандидатов: так отвечает старый сервер (404 — нет маршрута, 405 — нет метода).
fn old(ctx: &Ctx, e: CliError) -> CliError {
    old_server(ctx, e, &[404, 405], FEATURE, OLD_SERVER)
}

/// Путь правила кандидата (M9.1, правила проекта §8.7): без `--project` (`project = false`) —
/// `rules:/<путь>` или путь заметки Rules; с ним — `solution:/rules/<путь>`, `<GUID>:/rules/<путь>`
/// или путь под `rules/`. Путь правила (без `rules/`) и GUID префикса пути, если есть; иная форма
/// — ошибка ввода.
fn rule_path(raw: &str, project: bool) -> Result<(String, Option<String>), CliError> {
    use zam_core::space::{SpaceSel, project_rule_rel, split_space};
    // префикс пространства — по общему правилу CLI (`zam tree|read|write`)
    let (s, guid) = match (project, split_space(raw.trim())) {
        (false, (SpaceSel::Fixed("rules") | SpaceSel::Default, p)) => (p, None),
        (true, (SpaceSel::Default, p)) => (p, None),
        (true, (SpaceSel::Solution, p)) => (project_rule_rel(p).unwrap_or(""), None),
        (true, (SpaceSel::Guid(g), p)) => (project_rule_rel(p).unwrap_or(""), Some(g)),
        _ => ("", None),
    };
    if s.is_empty() || s.contains(":/") {
        return Err(CliError::input(if project {
            "путь правила проекта — solution:/rules/<путь>, <GUID>:/rules/<путь> или путь под rules/"
        } else {
            "путь кандидата — rules:/<путь> или путь заметки Rules; правило одного проекта — \
             --project и путь solution:/rules/<путь>"
        }));
    }
    Ok((s.to_string(), guid))
}

/// `zam rules candidate <путь> --file F --reason R [--basis ID]… [--project]`: с `--project` —
/// кандидат в правила проекта (`scope: "project"`, `solution` — GUID пути или `solution.toml`
/// **[решение исполнителя M9.1]**: явный GUID пути сильнее файла решения).
pub fn candidate(
    ctx: &Ctx,
    path: &str,
    file: &Path,
    reason: &str,
    basis: &[String],
    project: bool,
) -> Result<(), CliError> {
    let (path, path_guid) = rule_path(path, project)?;
    let own = ctx.solution.as_ref().map(|s| s.id.as_str());
    let solution = match (project, path_guid) {
        (false, _) => None,
        (true, Some(g)) => Some(g),
        (true, None) => Some(super::solution_guid(ctx, None)?),
    };
    let content = std::fs::read_to_string(file)
        .map_err(|e| CliError::input(format!("{}: {e}", file.display())))?;
    let mut body = json!({"type": "rule", "path": path, "content": content, "reason": reason});
    if !basis.is_empty() {
        body["basis"] = json!(basis);
    }
    if let Some(g) = &solution {
        body["scope"] = json!("project");
        body["solution"] = json!(g);
    }
    let v = ctx
        .client
        .post_json("/proposals", &body)
        .and_then(read_json)
        .map_err(|e| {
            // старый сервер не знает поля `scope` — ошибка разбора тела (400 или 422)
            let e = match solution {
                Some(_) => old_server(ctx, e, &[400, 422], PROJECT_FEATURE, PROJECT_OLD_SERVER),
                None => e,
            };
            old(ctx, e)
        })?;
    if ctx.json {
        return emit_json(&v);
    }
    let o = v["proposal"].as_str().unwrap_or("?");
    let line = if v["existing"] == true {
        format!(
            "{o} — уже есть ({}): тот же путь и текст\n",
            v["status"].as_str().unwrap_or("?")
        )
    } else if let Some(g) = &solution {
        format!(
            "{o} — кандидат в правила проекта {}: решает человек (WebUI «Предложения»)\n",
            project_address(&path, g, own)
        )
    } else {
        format!("{o} — кандидат в Rules rules:/{path}: решает человек (WebUI «Предложения»)\n")
    };
    emit(line.as_bytes())
}

/// Адрес правила проекта в строке успеха: решение цели `guid` — решение `solution.toml` (`own`) —
/// `solution:/rules/<путь>`, иное (GUID пути другого решения) — `<GUID>:/rules/<путь>`
/// **[решение контроллера M9.1]**.
fn project_address(path: &str, guid: &str, own: Option<&str>) -> String {
    if own.is_some_and(|o| o.eq_ignore_ascii_case(guid)) {
        format!("solution:/rules/{path}")
    } else {
        format!("{guid}:/rules/{path}")
    }
}

/// Адрес правила карточки по её цели (M9.1, правила проекта §8.7): `scope: "project"` с GUID —
/// `<GUID>:/rules/<путь>`, иначе (и у карточек прошлых версий) — `rules:/<путь>`.
fn address(p: &Value) -> String {
    let path = p["path"].as_str().unwrap_or("?");
    match (p["scope"].as_str(), p["solution"].as_str()) {
        (Some("project"), Some(g)) => format!("{g}:/rules/{path}"),
        _ => format!("rules:/{path}"),
    }
}

/// Строка кандидата: `o:<id> [статус] <адрес> · <первая строка текста> · <время UTC>` (адрес —
/// [`address`]).
fn line(p: &Value) -> String {
    let first = p["content"]
        .as_str()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let first: String = match first.char_indices().nth(80) {
        Some((i, _)) => format!("{}…", &first[..i]),
        None => first.to_string(),
    };
    format!(
        "{} [{}] {} · {first} · {}\n",
        p["id"].as_str().unwrap_or("?"),
        p["status"].as_str().unwrap_or("?"),
        address(p),
        p["created_at"]
            .as_str()
            .map(super::agent_time)
            .unwrap_or_default(),
    )
}

/// `zam rules candidates [--status S]`.
pub fn candidates(ctx: &Ctx, status: Option<&str>) -> Result<(), CliError> {
    let mut q = vec![("author", "me")];
    if let Some(s) = status {
        q.push(("status", s));
    }
    let v = ctx
        .client
        .get("/proposals", &q)
        .and_then(read_json)
        .map_err(|e| old(ctx, e))?;
    if ctx.json {
        return emit_json(&v);
    }
    let list = v["proposals"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return emit("кандидатов нет\n".as_bytes());
    }
    let out: String = list.iter().map(line).collect();
    emit(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e31";

    /// Путь (M9.1, правила проекта §8.7): без `--project` — `rules:/<путь>` и путь; с ним —
    /// `solution:/rules/<путь>`, `<GUID>:/rules/<путь>` (GUID — второе значение) и путь; чужое
    /// пространство, путь не под `rules/` и пусто — отказ.
    #[test]
    fn rule_path_cases() {
        let plain = |raw: &str| rule_path(raw, false);
        assert_eq!(plain("rules:/a/b").unwrap(), ("a/b".into(), None));
        assert_eq!(plain("a/b").unwrap(), ("a/b".into(), None));
        for bad in [
            "",
            "rules:",
            "knowledge:/a",
            "knowledge:a",
            "x:/y",
            "solution:/rules/a",
        ] {
            assert!(plain(bad).is_err(), "{bad}");
        }
        let by_guid = format!("{}:/rules/a/b", G.to_ascii_uppercase());
        let project = |raw: &str| rule_path(raw, true);
        assert_eq!(project("solution:/rules/a").unwrap(), ("a".into(), None));
        assert_eq!(project("a/b").unwrap(), ("a/b".into(), None));
        assert_eq!(
            project(&by_guid).unwrap(),
            ("a/b".into(), Some(G.to_string()))
        );
        for bad in [
            "",
            "rules:/a",
            "solution:/a",
            "solution:/rules",
            "solution:/Rules/a",
            "knowledge:/rules/a",
            "x:/y",
        ] {
            match project(bad) {
                Err(e) => assert!(e.to_string().contains("путь правила проекта"), "{bad}: {e}"),
                Ok(v) => panic!("{bad}: {v:?}"),
            }
        }
    }

    /// Раунд исправлений 1 задачи 18 M9.1, M4: строка успеха — `solution:/rules/…` только у
    /// решения `solution.toml`; GUID пути другого решения (или без `solution.toml`) — адрес
    /// `<GUID>:/rules/…`.
    #[test]
    fn project_address_by_own() {
        let other = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e99";
        assert_eq!(project_address("a/b", G, Some(G)), "solution:/rules/a/b");
        let upper = G.to_ascii_uppercase();
        assert_eq!(
            project_address("a/b", G, Some(&upper)),
            "solution:/rules/a/b"
        );
        assert_eq!(
            project_address("a/b", other, Some(G)),
            format!("{other}:/rules/a/b")
        );
        assert_eq!(project_address("a", G, None), format!("{G}:/rules/a"));
    }

    /// Адрес карточки — по цели: правило проекта — `<GUID>:/rules/<путь>`, прочее — `rules:/`.
    #[test]
    fn address_by_scope() {
        let all = json!({"path": "a", "scope": "all", "solution": null});
        let old = json!({"path": "a"});
        let project = json!({"path": "a/b", "scope": "project", "solution": G});
        assert_eq!(address(&all), "rules:/a");
        assert_eq!(address(&old), "rules:/a");
        assert_eq!(address(&project), format!("{G}:/rules/a/b"));
        assert!(line(&project).contains(&format!("{G}:/rules/a/b · ")));
    }

    /// Строка кандидата — ссылка, статус, путь, первая строка текста.
    #[test]
    fn line_cases() {
        let p = json!({"id": "o:1", "status": "proposed", "path": "a/b",
                       "content": "\n# Правило\nТекст", "created_at": "2026-11-24T10:00:00.000000Z"});
        let l = line(&p);
        assert!(
            l.starts_with("o:1 [proposed] rules:/a/b · # Правило · "),
            "{l}"
        );
    }
}
