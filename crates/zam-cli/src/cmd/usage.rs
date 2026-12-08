//! `zam usage [--agent A] [--days N] [--by day|model|solution|session]` — расход моделей агентов
//! через посредник памяти (M9.1 §8.3, задача 11): таблица по `GET /api/v1/usage/models` сервера
//! текущего проекта (обычный клиент [`super::connect`]; решение контроллера M9.1).
//!
//! - Окно — `N` дней по сегодня (UTC) включительно: `from` = сегодня − (N − 1), `to` = сегодня
//!   ([`window`]); по умолчанию [`DAYS_DEFAULT`]. Агент — полные имена и короткие `claude`, `kimi`
//!   (как у `zam proxy mode`).
//! - Таблица — как у прочих табличных команд (`zam sessions tokens`): поля через табуляцию,
//!   строка заголовка, строка «итого» ([`table`]); под ней — окно. Ключ группы «решение» без GUID
//!   — «вне проекта». `--json` — ответ сервера как есть.
//! - Сервер без маршрута (404) и без признака `memory_proxy` — «сервер не поддерживает расход
//!   моделей (нужна версия с memory_proxy)», код 2 (решение контроллера M9.1).
use serde_json::Value;

use super::{Ctx, emit, emit_json, has_feature};
use crate::client::{CliError, EXIT_UNREACHABLE, read_json};
use crate::cmd::proxy::settings::agent_arg;

/// Окно по умолчанию, дней (как у сервера).
pub const DAYS_DEFAULT: u32 = 7;
/// Наибольшее окно, дней (десять лет) **[решение исполнителя M9.1]**: защита от переполнения дат.
pub const DAYS_MAX: i64 = 3660;
/// Признак сервера.
const FEATURE: &str = zam_core::proxy::FEATURE;
/// Старый сервер (решение контроллера M9.1).
pub const OLD_SERVER: &str = "сервер не поддерживает расход моделей (нужна версия с memory_proxy)";

/// Группировка `--by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum UsageBy {
    /// По дням (UTC)
    Day,
    /// По моделям
    Model,
    /// По решениям («вне проекта» — сессии без решения)
    Solution,
    /// По сессиям агентов
    Session,
}

impl UsageBy {
    /// Значение `group` запроса.
    fn as_str(self) -> &'static str {
        match self {
            UsageBy::Day => "day",
            UsageBy::Model => "model",
            UsageBy::Solution => "solution",
            UsageBy::Session => "session",
        }
    }

    /// Заголовок столбца ключа.
    fn title(self) -> &'static str {
        match self {
            UsageBy::Day => "день",
            UsageBy::Model => "модель",
            UsageBy::Solution => "решение",
            UsageBy::Session => "сессия",
        }
    }
}

/// День `yyyy-MM-dd` по числу дней от 1970-01-01.
fn civil(days: i64) -> String {
    let (y, m, d) = zam_core::time::civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Окно `(from, to)` на `days` дней по день `today` (дней от 1970-01-01) включительно.
fn window(today: i64, days: u32) -> (String, String) {
    let back = i64::from(days.max(1)) - 1;
    (civil(today - back), civil(today))
}

/// Сегодня (UTC), дней от 1970-01-01.
fn today() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    i64::try_from(secs / 86_400).unwrap_or(0)
}

/// Поля расхода в порядке столбцов.
const USAGE_FIELDS: [&str; 6] = [
    "input_fresh",
    "cache_read",
    "cache_write_5m",
    "cache_write_1h",
    "output",
    "reasoning",
];

/// Таблица ответа `v` (модуль): заголовок, строки `items`, «итого»; под ней — окно.
fn table(v: &Value, by: UsageBy) -> String {
    let mut s = format!(
        "{}\tагент\tзапросов\tошибок\tвход\tиз кэша\tв кэш 5 мин\tв кэш 1 ч\tвыход\tрассуждения\n",
        by.title()
    );
    let mut sum = [0u64; 8];
    for it in v["items"].as_array().into_iter().flatten() {
        let key = match it["key"].as_str().unwrap_or("") {
            "" if by == UsageBy::Solution => "вне проекта",
            k => k,
        };
        let mut row = vec![
            it["requests"].as_u64().unwrap_or(0),
            it["errors"].as_u64().unwrap_or(0),
        ];
        row.extend(
            USAGE_FIELDS
                .iter()
                .map(|f| it["usage"][*f].as_u64().unwrap_or(0)),
        );
        for (acc, n) in sum.iter_mut().zip(&row) {
            *acc = acc.saturating_add(*n);
        }
        let cells: Vec<String> = row.iter().map(u64::to_string).collect();
        s.push_str(&format!(
            "{key}\t{}\t{}\n",
            it["agent"].as_str().unwrap_or("?"),
            cells.join("\t")
        ));
    }
    let cells: Vec<String> = sum.iter().map(u64::to_string).collect();
    s.push_str(&format!("итого\t\t{}\n", cells.join("\t")));
    s.push_str(&format!(
        "окно: {} — {} (UTC)\n",
        v["from"].as_str().unwrap_or("?"),
        v["to"].as_str().unwrap_or("?")
    ));
    s
}

/// `zam usage` (модуль).
pub fn run(ctx: &Ctx, agent: Option<&str>, days: u32, by: UsageBy) -> Result<(), CliError> {
    let agent = agent.map(agent_arg).transpose()?;
    let (from, to) = window(today(), days);
    let mut q = vec![
        ("from", from.as_str()),
        ("to", to.as_str()),
        ("group", by.as_str()),
    ];
    if let Some(a) = agent {
        q.push(("agent", a));
    }
    let v = ctx
        .client
        .get("/usage/models", &q)
        .and_then(read_json)
        .map_err(|e| old_server(ctx, e))?;
    if ctx.json {
        return emit_json(&v);
    }
    emit(table(&v, by).as_bytes())
}

/// Ошибка `e` запроса расхода: 404, а в `GET /health` нет признака `memory_proxy` (или он не
/// ответил) — [`OLD_SERVER`], код 2; иначе — `e`.
fn old_server(ctx: &Ctx, e: CliError) -> CliError {
    if e.http_status() != Some(404) {
        return e;
    }
    match ctx.client.get("/health", &[]).and_then(read_json) {
        Ok(h) if has_feature(&h, FEATURE) => e,
        _ => CliError::new(EXIT_UNREACHABLE, OLD_SERVER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Окно: N дней по сегодня включительно; один день — `from` = `to`.
    #[test]
    fn window_days() {
        let today = zam_core::time::days_from_civil(2026, 12, 8);
        assert_eq!(
            window(today, 7),
            ("2026-12-02".to_string(), "2026-12-08".to_string())
        );
        assert_eq!(
            window(today, 1),
            ("2026-12-08".to_string(), "2026-12-08".to_string())
        );
        let jan = zam_core::time::days_from_civil(2027, 1, 3);
        assert_eq!(window(jan, 7).0, "2026-12-28");
    }

    /// Таблица: заголовок, строки, «итого» по всем столбцам, окно; пустой ключ решения — «вне
    /// проекта»; поля расхода, которых нет, — 0.
    #[test]
    fn table_rows_and_total() {
        let v = json!({
            "from": "2026-12-02", "to": "2026-12-08", "group": "solution",
            "items": [
                {"key": "", "agent": "codex", "requests": 2, "errors": 1,
                 "usage": {"input_fresh": 10, "output": 5}},
                {"key": "01a1e091-140f-71b5-8d16-adde35981f25", "agent": "claude-code",
                 "requests": 3, "errors": 0,
                 "usage": {"input_fresh": 1, "cache_read": 100, "cache_write_5m": 7,
                           "cache_write_1h": 8, "output": 9, "reasoning": 4}},
            ],
        });
        assert_eq!(
            table(&v, UsageBy::Solution),
            "решение\tагент\tзапросов\tошибок\tвход\tиз кэша\tв кэш 5 мин\tв кэш 1 ч\tвыход\t\
             рассуждения\n\
             вне проекта\tcodex\t2\t1\t10\t0\t0\t0\t5\t0\n\
             01a1e091-140f-71b5-8d16-adde35981f25\tclaude-code\t3\t0\t1\t100\t7\t8\t9\t4\n\
             итого\t\t5\t1\t11\t100\t7\t8\t14\t4\n\
             окно: 2026-12-02 — 2026-12-08 (UTC)\n"
        );
        let empty = json!({"from": "2026-12-08", "to": "2026-12-08", "items": []});
        let t = table(&empty, UsageBy::Day);
        assert!(t.starts_with("день\tагент\t"), "{t}");
        assert!(t.contains("итого\t\t0\t0\t0\t0\t0\t0\t0\t0\n"), "{t}");
    }

    /// Группа запроса и заголовок столбца.
    #[test]
    fn by_names() {
        for (b, g, t) in [
            (UsageBy::Day, "day", "день"),
            (UsageBy::Model, "model", "модель"),
            (UsageBy::Solution, "solution", "решение"),
            (UsageBy::Session, "session", "сессия"),
        ] {
            assert_eq!((b.as_str(), b.title()), (g, t));
        }
    }
}
