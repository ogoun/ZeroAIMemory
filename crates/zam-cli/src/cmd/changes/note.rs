//! Напоминание о буфере изменений в дайджесте старта сессии (M8.5 §3 п. 6): у ключевой точки —
//! одна строка, в остальное время — тишина.
//!
//! **Правило** **[решение исполнителя M8.5]**: строка — только на старте новой сессии (`source`
//! `startup` | `clear` или его нет) проекта с решением, если в буфере (записи `changelog` с
//! последнего релиза решения, как у `zam changes flush` без `--since`) есть записи без метки в
//! `CHANGELOG.md` корня проекта, и сейчас ключевая точка ([`key_point`]):
//! - на `HEAD` стоит git-тег — выпуск;
//! - `HEAD` — коммит слияния (два родителя и больше) на основной ветке (`main`, `master`) —
//!   ветку только что слили;
//! - записей в буфере не меньше [`NOTE_MIN`] — буфер пора разобрать и без выпуска.
//!
//! Конец этапа (закрытая задача) клиент не отличает от любой другой закрытой задачи — признаком
//! не служит; выпуск после этапа всё равно ловит тег. Число документов к пересмотру в строке нет:
//! обход документов проекта не укладывается в бюджет хука (300 мс) — его даёт сама команда.
//!
//! **Стоимость**: свой поток параллельно запросам старта — два запроса ленты (последний релиз;
//! записи буфера — одна страница до 200, больше — «N+»), чтение меток `CHANGELOG.md` и, если в
//! буфере есть записи, `git log -1` (один процесс). Не успел к концу бюджета HTTP хука или сбой
//! — строки нет (в `hooks.log` — только ответ сервера с ошибкой). Хук `session_start` вызывает
//! [`spawn`] и [`with_note`] — отдельным разделом, чтобы правки дайджеста другими этапами не
//! пересекались.
use std::path::Path;
use std::sync::mpsc::Receiver;

use super::{CHANGELOG_FILE, Since, latest_release, live_after, read_changelog, render};
use crate::client::{CliError, Client, read_json};
use crate::cmd::code::scan;
use crate::cmd::hook::Env;

/// Записей в буфере, с которых строка появляется и без тега и слияния.
pub const NOTE_MIN: usize = 20;
/// Страница записей буфера в хуке.
const PAGE: &str = "200";
/// Основные ветки.
const MAIN_BRANCHES: [&str; 2] = ["main", "master"];

/// Состояние `HEAD`: число родителей, текущая ветка, теги на нём.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Head {
    pub parents: usize,
    pub branch: Option<String>,
    pub tags: Vec<String>,
}

/// Разбор `git log -1 --format=%P%x09%D`: `p1 p2<TAB>HEAD -> main, tag: v1, origin/main`.
pub fn parse_head(out: &str) -> Option<Head> {
    let line = out.lines().next()?;
    let (parents, refs) = line.split_once('\t').unwrap_or((line, ""));
    let mut h = Head {
        parents: parents.split_whitespace().count(),
        ..Head::default()
    };
    for r in refs.split(", ").map(str::trim).filter(|r| !r.is_empty()) {
        if let Some(b) = r.strip_prefix("HEAD -> ") {
            h.branch = Some(b.to_string());
        } else if let Some(t) = r.strip_prefix("tag: ") {
            h.tags.push(t.to_string());
        }
    }
    Some(h)
}

/// `HEAD` проекта `root`; не git, нет коммитов или нет git — `None`.
fn git_head(root: &Path) -> Option<Head> {
    let out = scan::git_run(
        root,
        &[
            "log",
            "-1",
            "--no-show-signature",
            "--decorate=short",
            "--format=%P%x09%D",
            "HEAD",
            "--",
        ],
    )
    .ok()?;
    parse_head(&String::from_utf8_lossy(&out))
}

/// Ключевая точка (см. модуль).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Point {
    Tag(String),
    Merge(String),
    Many,
}

/// Ключевая точка при `pending` записях буфера и состоянии `head`; записей нет — `None`.
pub fn key_point(head: Option<&Head>, pending: usize) -> Option<Point> {
    if pending == 0 {
        return None;
    }
    if let Some(h) = head {
        if let Some(t) = h.tags.first() {
            return Some(Point::Tag(t.clone()));
        }
        if let Some(b) = h.branch.as_deref().filter(|b| MAIN_BRANCHES.contains(b))
            && h.parents >= 2
        {
            return Some(Point::Merge(b.to_string()));
        }
    }
    (pending >= NOTE_MIN).then_some(Point::Many)
}

/// Строка дайджеста.
pub fn line(pending: usize, more: bool, since: &Since, point: &Point) -> String {
    let n = if more {
        format!("{pending}+")
    } else {
        pending.to_string()
    };
    let word = zam_core::text::plural_ru(pending as u64, "запись", "записи", "записей");
    let from = match since.by {
        "release" => format!(" с выпуска {}", since.label),
        _ => String::new(),
    };
    let why = match point {
        Point::Tag(t) => format!("на HEAD тег {t}"),
        Point::Merge(b) => format!("слияние в {b}"),
        Point::Many => format!("записей не меньше {NOTE_MIN}"),
    };
    format!(
        "ZeroAIMemory: в буфере изменений {n} {word} changelog{from}, ещё не в {CHANGELOG_FILE} \
         ({why}) — раздел журнала и документы к пересмотру: `zam changes flush` (внести — \
         `--write`)."
    )
}

/// Записи буфера без метки в `CHANGELOG.md` корня `root`: число, есть ли ещё за страницей (и все
/// на ней — без метки), точка отсчёта.
pub fn pending(client: &Client, guid: &str, root: &Path) -> Result<(usize, bool, Since), CliError> {
    let since = latest_release(client, guid)?.map_or_else(Since::all, |e| Since::of_release(&e));
    let mut q: Vec<(&str, &str)> = vec![("kind", "changelog"), ("limit", PAGE)];
    if let Some(at) = &since.at {
        q.push(("since", at));
    }
    let v = read_json(client.get(&format!("/spaces/{guid}/entries"), &q)?)?;
    let page = v["items"].as_array().map_or(&[][..], Vec::as_slice);
    let items = live_after(page, &since);
    let have = read_changelog(&root.join(CHANGELOG_FILE))
        .ok()
        .flatten()
        .map(|t| render::written_ids(&t))
        .unwrap_or_default();
    let n = items
        .iter()
        .filter(|e| !e["id"].as_str().is_some_and(|id| have.contains(id)))
        .count();
    let more = !v["next_cursor"].is_null() && n == items.len() && n > 0;
    Ok((n, more, since))
}

/// Строка для сессии (см. модуль) или `None`. Бюджет вышел, срок запроса, сеть — молча (это
/// же увидят запросы старта, а напоминание — не обязательное); ответ сервера с ошибкой — в
/// журнал. git — только при записях в буфере.
fn compute(env: &Env, guid: &str) -> Option<String> {
    env.http_left()?;
    let client = env.client()?;
    let (n, more, since) = match pending(&client, guid, &env.root) {
        Ok(x) => x,
        Err(e) => {
            if e.http_status().is_some() {
                env.log(&format!("буфер изменений: {e}"));
            }
            return None;
        }
    };
    if n == 0 {
        return None;
    }
    let point = key_point(git_head(&env.root).as_ref(), n)?;
    Some(line(n, more, &since, &point))
}

/// Запуск подсчёта в своём потоке (см. модуль): не старт новой сессии или нет решения — `None`.
pub fn spawn(env: &Env, source: Option<&str>) -> Option<Receiver<Option<String>>> {
    if !matches!(source, None | Some("startup" | "clear")) {
        return None;
    }
    let guid = env.solution.as_ref()?.id.clone();
    let env = env.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(compute(&env, &guid));
    });
    Some(rx)
}

/// Текст дайджеста `text` со строкой напоминания первой, если она готова к концу бюджета HTTP
/// хука.
pub fn with_note(rx: Option<Receiver<Option<String>>>, env: &Env, text: &str) -> String {
    let note = rx.and_then(|rx| {
        let wait = env.http_left().unwrap_or_default();
        rx.recv_timeout(wait).ok().flatten()
    });
    match note {
        Some(n) if text.trim().is_empty() => n,
        Some(n) => format!("{n}\n{text}"),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn head_parsed() {
        let h = parse_head("a b\tHEAD -> main, tag: v1.0, tag: v1, origin/main\n").unwrap();
        assert_eq!(h.parents, 2);
        assert_eq!(h.branch.as_deref(), Some("main"));
        assert_eq!(h.tags, ["v1.0", "v1"]);
        let d = parse_head("a\tHEAD\n").unwrap();
        assert_eq!(
            d,
            Head {
                parents: 1,
                branch: None,
                tags: vec![]
            }
        );
        let root = parse_head("\tHEAD -> master\n").unwrap();
        assert_eq!(root.parents, 0);
    }

    #[test]
    fn rule_silent_outside_key_points() {
        let head = |parents: usize, branch: &str, tags: &[&str]| Head {
            parents,
            branch: Some(branch.to_string()),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        };
        // нет записей — тишина в любой точке
        assert_eq!(key_point(Some(&head(2, "main", &["v1"])), 0), None);
        // обычный коммит ветки, мало записей — тишина
        assert_eq!(key_point(Some(&head(1, "m8.5", &[])), 3), None);
        // слияние не в основную ветку и обычный коммит основной — тишина
        assert_eq!(key_point(Some(&head(2, "feature", &[])), 3), None);
        assert_eq!(key_point(Some(&head(1, "main", &[])), 3), None);
        assert_eq!(key_point(None, NOTE_MIN - 1), None);
        // ключевые точки
        assert_eq!(
            key_point(Some(&head(1, "m8.5", &["v2"])), 1),
            Some(Point::Tag("v2".into()))
        );
        assert_eq!(
            key_point(Some(&head(2, "master", &[])), 1),
            Some(Point::Merge("master".into()))
        );
        assert_eq!(key_point(None, NOTE_MIN), Some(Point::Many));
    }

    #[test]
    fn line_text() {
        let rel = Since::of_release(&json!({"data": {"version": "0.0.24"}, "created_at": "x"}));
        assert_eq!(
            line(3, false, &rel, &Point::Merge("main".into())),
            "ZeroAIMemory: в буфере изменений 3 записи changelog с выпуска 0.0.24, ещё не в \
             CHANGELOG.md (слияние в main) — раздел журнала и документы к пересмотру: `zam \
             changes flush` (внести — `--write`)."
        );
        let l = line(200, true, &Since::all(), &Point::Many);
        assert!(l.contains("200+ записей changelog, ещё не в"), "{l}");
    }
}
