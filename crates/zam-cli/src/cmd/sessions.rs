//! Сессии агентов и выданное им (M6 §8, ТЗ §10.8):
//!
//! - `zam sessions tokens [<id> | --last N] [--by-holdout]` — таблица «событие · вызовов ·
//!   токенов · уже выдавалось» (`session_tokens` сервера: события `/recall` — `session_start`,
//!   `recovery`, резерв Rules этих событий `rules`, резерв правил проекта `project_rules`,
//!   `prompt`, `post_tool`, `brief`; хуки с локальным выводом — `pre_tool`, `post_tool_local`,
//!   `subagent_local`; `search` и `read` — REST и CLI с сессией; `mcp` — инструменты MCP;
//!   `mcp_read` — из них чтения `/read`, токенов 0) и строка доли «уже выдавалось»: у `read` —
//!   вызовов `/read` с пометкой из вызовов `/read`, у MCP — чтений MCP с пометкой из чтений MCP
//!   (`mcp_read`). `<id>` — одна сессия; `--last N` — сумма по N последним (свежие первыми,
//!   1..=500); без обоих — сессия агента (`ZAM_SESSION`, сессия хуков проекта), иначе последняя.
//!   `--by-holdout` — суммы отдельно по контрольной группе A/B (`holdout`, M6 §12) и остальным.
//!   `--subagents` (M7 §5.8 п. 2) — к сессии прибавляются её субагенты (`GET /sessions?parent=`,
//!   строка «с субагентами: N»). Под таблицей группы — «открыто подсказок: N/M (p %)» (M7.5 §8.8
//!   п. 2: `hints_opened` и `hints_shown` сессий группы; подсказок не было — строки нет; сервер
//!   без признака `sessions_opened` — «—», [`opened_line`]). Время — UTC `yyyy-MM-dd HH:mm:ss`
//!   ([`agent_time`]); `--json` — сессии с `tokens` и суммы (у группы — `hints {shown, opened}` или
//!   `null`). Последняя строка текста — «без сессии за 30 сут.: …», если была выдача без сессии
//!   ([`unattributed_line`]);
//! - `zam sessions tokens --unattributed [--days N]` (M7 §5.8 п. 2) — выдача без сессии (MCP по
//!   HTTP без привязки к сессии агента, `GET /sessions/unattributed`): «сутки · событие ·
//!   вызовов · токенов» и итог; `--json` — строки сервера и сумма.
use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::hook::encode_segment;
use super::{Ctx, agent_time, emit, emit_json, old_server};
use crate::client::{CliError, read_json};

/// Окно выдачи без сессии по умолчанию (`--days`) и окно строки «без сессии» в выводе сессий,
/// суток.
pub const UNATTRIBUTED_DAYS: u32 = 30;
/// Предел субагентов сессии в `--subagents` (предел `GET /sessions`).
const SUBAGENTS_MAX: usize = 500;

/// Порядок строк таблицы: события сервера, затем хуков с локальным выводом; прочие — по имени.
/// `project_rules` — резерв правил проекта дайджеста и восстановления, сразу за резервом Rules
/// (M9.1, правила проекта §6.4).
const ORDER: [&str; 14] = [
    "session_start",
    "rules",
    "project_rules",
    "recovery",
    "prompt",
    "post_tool",
    "brief",
    "pre_tool",
    "post_tool_local",
    "subagent_local",
    "search",
    "read",
    "mcp",
    "mcp_read",
];

/// Выбор сессий `zam sessions tokens`.
pub enum Pick<'a> {
    /// Одна сессия по id.
    Id(&'a str),
    /// N последних.
    Last(u32),
    /// Сессия агента, иначе последняя.
    Current,
}

/// Сумма по событию.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
struct Stat {
    calls: u64,
    tokens: u64,
    reread: u64,
}

/// Суммы `tokens` сессий по событию.
fn sum<'a>(sessions: impl IntoIterator<Item = &'a Value>) -> BTreeMap<String, Stat> {
    let mut out: BTreeMap<String, Stat> = BTreeMap::new();
    for s in sessions {
        let Some(t) = s["tokens"].as_object() else {
            continue;
        };
        for (event, v) in t {
            let e = out.entry(event.clone()).or_default();
            e.calls += v["calls"].as_u64().unwrap_or(0);
            e.tokens += v["tokens"].as_u64().unwrap_or(0);
            e.reread += v["reread_calls"].as_u64().unwrap_or(0);
        }
    }
    out
}

/// Ранг события в таблице.
fn rank(event: &str) -> usize {
    ORDER
        .iter()
        .position(|e| *e == event)
        .unwrap_or(ORDER.len())
}

/// Доля «уже выдавалось» события: `N из M (P %)`.
fn share(s: &Stat) -> String {
    let pct = if s.calls == 0 {
        0
    } else {
        ((s.reread as f64 / s.calls as f64) * 100.0).round() as u64
    };
    format!("{} из {} ({pct} %)", s.reread, s.calls)
}

/// Таблица «событие · вызовов · токенов · уже выдавалось» с итогом и строкой доли повторов.
fn table(stats: &BTreeMap<String, Stat>) -> String {
    let mut rows: Vec<(&String, &Stat)> = stats.iter().collect();
    rows.sort_by(|a, b| rank(a.0).cmp(&rank(b.0)).then_with(|| a.0.cmp(b.0)));
    let mut s = String::from("событие\tвызовов\tтокенов\tуже выдавалось\n");
    for (event, st) in &rows {
        let reread = if st.reread > 0 {
            st.reread.to_string()
        } else {
            String::new()
        };
        s.push_str(&format!("{event}\t{}\t{}\t{reread}\n", st.calls, st.tokens));
    }
    let tokens: u64 = rows.iter().map(|(_, st)| st.tokens).sum();
    s.push_str(&format!("итого\t\t{tokens}\t\n"));
    let mut shares = Vec::new();
    // у MCP — из них чтения (`mcp_read`): доля к чтениям MCP, а не ко всем вызовам MCP
    for (event, title) in [("read", "read"), ("mcp_read", "чтения MCP")] {
        if let Some(st) = stats.get(event).filter(|st| st.calls > 0) {
            shares.push(format!("{title} {}", share(st)));
        }
    }
    if !shares.is_empty() {
        s.push_str(&format!("уже выдавалось: {}\n", shares.join("; ")));
    }
    s
}

/// Подсказки сессий (M7.5 §8.8 п. 2): `(открыто, показано)` — суммы `hints_opened` и
/// `hints_shown`; `None` — у сессии полей нет (сервер без признака `sessions_opened`, 0.0.17 и
/// раньше): доля неизвестна, а не «0».
fn hints<'a>(sessions: impl IntoIterator<Item = &'a Value>) -> Option<(u64, u64)> {
    let mut sum = (0, 0);
    for s in sessions {
        sum.0 += s["hints_opened"].as_u64()?;
        sum.1 += s["hints_shown"].as_u64()?;
    }
    Some(sum)
}

/// Строка «открыто подсказок: N/M (p %)» (M7.5 §8.8 п. 2): сервер без признака — «—»; подсказок
/// не показывали — строки нет (как у доли «уже выдавалось» без вызовов).
fn opened_line(h: Option<(u64, u64)>) -> String {
    match h {
        None => "открыто подсказок: —\n".to_string(),
        Some((_, 0)) => String::new(),
        Some((opened, shown)) => {
            let pct = ((opened as f64 / shown as f64) * 100.0).round() as u64;
            format!("открыто подсказок: {opened}/{shown} ({pct} %)\n")
        }
    }
}

/// Без событий дольше — сессия «завершена без сигнала конца», часов (k:01M8J3BKWNEAVT1HK1QW4MFY12):
/// закрытие окна агента крестиком `SessionEnd` не шлёт — процесс убит, отметки конца нет. То же
/// число — `SILENT_END_HOURS` WebUI (`web/src/lib/sessionTree.ts`).
pub const SILENT_END_HOURS: i64 = 24;

/// Конец сессии: `завершена` (есть `ended_at`), `завершена без сигнала конца` (нет событий
/// дольше [`SILENT_END_HOURS`] к моменту `now`, секунды Unix) или пусто — вычисляется, не пишется.
fn end_mark(s: &Value, now: i64) -> &'static str {
    if s["ended_at"].as_str().is_some_and(|t| !t.is_empty()) {
        return " · завершена";
    }
    match s["last_seen_at"]
        .as_str()
        .and_then(zam_core::time::unix_secs)
    {
        Some(t) if now - t > SILENT_END_HOURS * 3600 => {
            " · завершена без сигнала конца (окно закрыто без /exit)"
        }
        _ => "",
    }
}

/// Строка сессии: id, агент, начало и последнее обращение (UTC), эпоха, признак `holdout`,
/// конец ([`end_mark`]).
fn session_line(s: &Value) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    session_line_at(s, now)
}

fn session_line_at(s: &Value, now: i64) -> String {
    let mut line = format!(
        "сессия {} · {} · начало {} · последнее {}",
        s["id"].as_str().unwrap_or("?"),
        s["agent"].as_str().unwrap_or("агент неизвестен"),
        agent_time(s["started_at"].as_str().unwrap_or("?")),
        agent_time(s["last_seen_at"].as_str().unwrap_or("?")),
    );
    // эпоха `session_seen` (M6 §7.2): «уже выдавалось» считается в её пределах
    if let Some(e) = s["seen_epoch"].as_u64() {
        line.push_str(&format!(" · эпоха {e}"));
    }
    if s["holdout"].as_bool() == Some(true) {
        line.push_str(" · holdout");
    }
    line.push_str(end_mark(s, now));
    line.push('\n');
    line
}

/// Сессии выбора `pick` (с `tokens`).
fn fetch(ctx: &Ctx, pick: &Pick) -> Result<Vec<Value>, CliError> {
    let one = |id: &str| -> Result<Vec<Value>, CliError> {
        let v = read_json(
            ctx.client
                .get(&format!("/sessions/{}", encode_segment(id)), &[])?,
        )?;
        Ok(vec![v])
    };
    let last = |n: u32| -> Result<Vec<Value>, CliError> {
        let limit = n.to_string();
        let v = read_json(ctx.client.get(
            "/sessions",
            &[("limit", limit.as_str()), ("tokens", "true")],
        )?)?;
        let items = v["items"].as_array().cloned().unwrap_or_default();
        // сервер до M6 (задача 8b) `tokens=true` не знает и отдаёт сессии без учёта: «итого 0»
        // было бы неправдой
        if items.iter().any(|s| s.get("tokens").is_none()) {
            return Err(CliError::config(
                "сервер не поддерживает учёт по сессиям (GET /sessions?tokens=true): обновите zam-server",
            ));
        }
        Ok(items)
    };
    match pick {
        Pick::Id(id) => one(id),
        Pick::Last(n) => last(*n),
        Pick::Current => match ctx.session.as_deref() {
            Some(id) => one(id),
            None => last(1),
        },
    }
}

/// Сессии субагентов сессии `id` и их субагентов с `tokens` (`GET /sessions?parent=`, M7 §5.8
/// п. 1). Сервер без параметра отвечает 400 (`ListQuery` разбирается строго) — код 1 с подсказкой
/// обновить сервер. Сама сессия (самоссылка `parent_id = id`) и повторы id не прибавляются; список
/// в пределе сервера (500) — предупреждение в stderr: сумма может быть неполной.
fn fetch_subagents(ctx: &Ctx, id: &str) -> Result<Vec<Value>, CliError> {
    let limit = SUBAGENTS_MAX.to_string();
    let v = ctx
        .client
        .get(
            "/sessions",
            &[("parent", id), ("tokens", "true"), ("limit", limit.as_str())],
        )
        .and_then(read_json)
        .map_err(|e| {
            old_server(
                ctx,
                e,
                &[400],
                "sessions_parent",
                "сервер не поддерживает субагентов сессии (GET /sessions?parent=): обновите zam-server",
            )
        })?;
    let items = v["items"].as_array().cloned().unwrap_or_default();
    if items.len() >= SUBAGENTS_MAX {
        eprintln!(
            "внимание: у сессии {id} субагентов не меньше {SUBAGENTS_MAX} (предел GET /sessions) — \
             сумма с субагентами может быть неполной"
        );
    }
    Ok(own_subagents(id, items))
}

/// Субагенты сессии `id` без неё самой и без повторов id (первая строка из повторов).
fn own_subagents(id: &str, items: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|s| {
            let sid = s["id"].as_str().unwrap_or_default();
            sid != id && seen.insert(sid.to_string())
        })
        .collect()
}

/// Строки выдачи без сессии за `days` суток (`GET /sessions/unattributed?days=N`, M6 §7.1).
fn fetch_unattributed(ctx: &Ctx, days: u32) -> Result<Vec<Value>, CliError> {
    let days = days.to_string();
    let v = read_json(
        ctx.client
            .get("/sessions/unattributed", &[("days", days.as_str())])?,
    )?;
    Ok(v["items"].as_array().cloned().unwrap_or_default())
}

/// Сумма вызовов и токенов строк выдачи без сессии.
fn unattributed_total(rows: &[Value]) -> (u64, u64) {
    rows.iter().fold((0, 0), |(c, t), r| {
        (
            c + r["calls"].as_u64().unwrap_or(0),
            t + r["tokens"].as_u64().unwrap_or(0),
        )
    })
}

/// Строка «без сессии за 30 сут.: вызовов C, токенов T — zam sessions tokens --unattributed»
/// под выводом сессий (M7 §5.8 п. 2), если T > 0. Ошибка запроса (сервер до M6 отвечает 404:
/// маршрута нет) строку просто убирает — основной вывод уже получен.
fn unattributed_line(ctx: &Ctx) -> Option<String> {
    let rows = fetch_unattributed(ctx, UNATTRIBUTED_DAYS).ok()?;
    let (calls, tokens) = unattributed_total(&rows);
    (tokens > 0).then(|| {
        format!(
            "без сессии за {UNATTRIBUTED_DAYS} сут.: вызовов {calls}, токенов {tokens} — \
             zam sessions tokens --unattributed\n"
        )
    })
}

/// `zam sessions tokens --unattributed [--days N]`: выдача без сессии по суткам UTC и событиям
/// (свежие первыми, как у сервера) и итог.
pub fn unattributed(ctx: &Ctx, days: u32) -> Result<(), CliError> {
    let rows = fetch_unattributed(ctx, days).map_err(|e| {
        old_server(
            ctx,
            e,
            &[404],
            "unattributed",
            "сервер не поддерживает учёт выдачи без сессии (GET /sessions/unattributed): обновите zam-server",
        )
    })?;
    let (calls, tokens) = unattributed_total(&rows);
    if ctx.json {
        return emit_json(&json!({
            "days": days,
            "items": rows,
            "total": {"calls": calls, "tokens": tokens},
        }));
    }
    if rows.is_empty() {
        return emit(format!("выдачи без сессии за {days} сут. нет\n").as_bytes());
    }
    let mut s = format!(
        "выдано без сессии за {days} сут. (MCP по HTTP без привязки к сессии агента; сутки UTC)\n\
         сутки\tсобытие\tвызовов\tтокенов\n"
    );
    for r in &rows {
        s.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            r["day"].as_str().unwrap_or("?"),
            r["event"].as_str().unwrap_or("?"),
            r["calls"].as_u64().unwrap_or(0),
            r["tokens"].as_u64().unwrap_or(0),
        ));
    }
    s.push_str(&format!("итого\t\t{calls}\t{tokens}\n"));
    emit(s.as_bytes())
}

/// `zam sessions tokens`; `subagents` — к единственной выбранной сессии прибавляются её субагенты.
pub fn tokens(ctx: &Ctx, pick: &Pick, by_holdout: bool, subagents: bool) -> Result<(), CliError> {
    let items = fetch(ctx, pick)?;
    let subs = match (subagents, items.as_slice()) {
        (true, [one]) => fetch_subagents(ctx, one["id"].as_str().unwrap_or_default())?,
        _ => Vec::new(),
    };
    let all: Vec<&Value> = items.iter().chain(&subs).collect();
    let groups: Vec<(&str, Vec<&Value>)> = if by_holdout {
        let (hold, main): (Vec<&Value>, Vec<&Value>) = all
            .iter()
            .copied()
            .partition(|s| s["holdout"].as_bool() == Some(true));
        vec![("main", main), ("holdout", hold)]
    } else {
        vec![("all", all.clone())]
    };
    if ctx.json {
        let g: serde_json::Map<String, Value> = groups
            .iter()
            .map(|(name, list)| {
                let t: serde_json::Map<String, Value> = sum(list.iter().copied())
                    .into_iter()
                    .map(|(e, s)| {
                        (
                            e,
                            json!({"calls": s.calls, "tokens": s.tokens, "reread_calls": s.reread}),
                        )
                    })
                    .collect();
                let h = hints(list.iter().copied())
                    .map(|(opened, shown)| json!({"shown": shown, "opened": opened}));
                (
                    name.to_string(),
                    json!({"sessions": list.len(), "tokens": t, "hints": h}),
                )
            })
            .collect();
        let mut out = json!({ "items": all, "groups": g });
        if subagents {
            out["subagents"] = json!(subs.len());
        }
        return emit_json(&out);
    }
    let mut out = String::new();
    if items.is_empty() {
        out.push_str("сессий нет\n");
    } else if items.len() == 1 {
        out.push_str(&session_line(&items[0]));
    } else {
        // свежие первыми: последняя — первая в списке
        out.push_str(&format!(
            "сессий: {} · с {} по {}\n",
            items.len(),
            agent_time(items[items.len() - 1]["started_at"].as_str().unwrap_or("?")),
            agent_time(items[0]["last_seen_at"].as_str().unwrap_or("?")),
        ));
    }
    if subagents && !items.is_empty() {
        out.push_str(&format!("с субагентами: {}\n", subs.len()));
    }
    let shown = if items.is_empty() { &[][..] } else { &groups };
    for (name, list) in shown {
        if by_holdout {
            let title = if *name == "holdout" {
                "контрольная группа (holdout)"
            } else {
                "основная группа"
            };
            out.push_str(&format!("\n{title}: сессий {}\n", list.len()));
        }
        if list.is_empty() {
            continue;
        }
        out.push_str(&table(&sum(list.iter().copied())));
        // доля открытых подсказок группы (M7.5 §8.8 п. 2): таблица — по событиям, доля — по сессиям
        out.push_str(&opened_line(hints(list.iter().copied())));
    }
    // выдача без сессии не входит ни в одну сессию — напоминание под выводом (M7 §5.8 п. 2)
    if let Some(line) = unattributed_line(ctx) {
        out.push_str(&line);
    }
    emit(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_orders_events_and_shares() {
        let s = json!({"tokens": {
            "read": {"calls": 4, "tokens": 400, "reread_calls": 1},
            "session_start": {"calls": 1, "tokens": 900},
            "rules": {"calls": 1, "tokens": 300},
            "custom": {"calls": 2, "tokens": 5},
            "mcp": {"calls": 5, "tokens": 120},
            "mcp_read": {"calls": 3, "tokens": 0, "reread_calls": 2},
        }});
        let t = table(&sum([&s]));
        assert_eq!(
            t,
            "событие\tвызовов\tтокенов\tуже выдавалось\n\
             session_start\t1\t900\t\n\
             rules\t1\t300\t\n\
             read\t4\t400\t1\n\
             mcp\t5\t120\t\n\
             mcp_read\t3\t0\t2\n\
             custom\t2\t5\t\n\
             итого\t\t1725\t\n\
             уже выдавалось: read 1 из 4 (25 %); чтения MCP 2 из 3 (67 %)\n"
        );
    }

    /// Конец сессии вычисляется (k:01M8J3BKWNEAVT1HK1QW4MFY12): `ended_at` — «завершена»; без
    /// него и без событий дольше 24 ч — «без сигнала конца»; свежая — без пометки.
    #[test]
    fn session_line_end_marks() {
        let now = zam_core::time::unix_secs("2026-12-03T12:00:00Z").unwrap();
        let s = |last: &str, ended: Option<&str>| {
            json!({"id": "s1", "agent": "claude-code", "started_at": "2026-12-01T10:00:00.000000Z",
                   "last_seen_at": last, "ended_at": ended})
        };
        let ended = session_line_at(
            &s("2026-12-01T11:00:00Z", Some("2026-12-01T11:00:00Z")),
            now,
        );
        assert!(ended.ends_with(" · завершена\n"), "{ended}");
        let silent = session_line_at(&s("2026-12-02T11:59:59.5Z", None), now);
        assert!(
            silent.ends_with(" · завершена без сигнала конца (окно закрыто без /exit)\n"),
            "{silent}"
        );
        for fresh in ["2026-12-02T12:00:00Z", "2026-12-03T11:00:00Z", "?"] {
            let l = session_line_at(&s(fresh, None), now);
            assert!(!l.contains("заверш"), "{fresh}: {l}");
        }
    }

    /// Самоссылка и повтор id не прибавляются (ревью задачи 9 M7.2, Minor 2).
    #[test]
    fn own_subagents_skip_self_and_repeats() {
        let got = own_subagents(
            "s",
            vec![
                json!({"id": "s", "parent_id": "s"}),
                json!({"id": "s:a1", "parent_id": "s"}),
                json!({"id": "s:a1:c1", "parent_id": "s:a1"}),
                json!({"id": "s:a1", "parent_id": "s"}),
            ],
        );
        let ids: Vec<&str> = got.iter().filter_map(|s| s["id"].as_str()).collect();
        assert_eq!(ids, ["s:a1", "s:a1:c1"]);
    }

    /// M7.5 §8.8 п. 2: доля открытых по сессиям группы; сессия без полей (сервер 0.0.17) — «—».
    #[test]
    fn opened_line_cases() {
        let a = json!({"hints_shown": 4, "hints_opened": 1});
        let b = json!({"hints_shown": 2, "hints_opened": 1});
        let old = json!({"tokens": {}});
        assert_eq!(hints([&a, &b]), Some((2, 6)));
        assert_eq!(
            opened_line(hints([&a, &b])),
            "открыто подсказок: 2/6 (33 %)\n"
        );
        assert_eq!(hints([&a, &old]), None);
        assert_eq!(opened_line(None), "открыто подсказок: —\n");
        assert_eq!(opened_line(Some((0, 0))), "");
    }

    /// M9.1, правила проекта §6.4: событие `project_rules` — в порядке таблицы сразу за `rules`.
    #[test]
    fn order_has_project_rules_after_rules() {
        let pos = |e: &str| ORDER.iter().position(|x| *x == e);
        let rules = pos("rules").expect("rules в ORDER");
        assert_eq!(pos("project_rules"), Some(rules + 1));
        let s = json!({"tokens": {
            "project_rules": {"calls": 1, "tokens": 120},
            "session_start": {"calls": 1, "tokens": 900},
            "rules": {"calls": 1, "tokens": 300},
        }});
        let t = table(&sum([&s]));
        let events: Vec<&str> = t
            .lines()
            .skip(1)
            .filter_map(|l| l.split('\t').next())
            .take(3)
            .collect();
        assert_eq!(events, ["session_start", "rules", "project_rules"]);
    }

    #[test]
    fn sum_adds_sessions() {
        let a = json!({"tokens": {"read": {"calls": 1, "tokens": 10, "reread_calls": 1}}});
        let b = json!({"tokens": {"read": {"calls": 2, "tokens": 5}}});
        let m = sum([&a, &b]);
        assert_eq!(
            m["read"],
            Stat {
                calls: 3,
                tokens: 15,
                reread: 1
            }
        );
    }
}
