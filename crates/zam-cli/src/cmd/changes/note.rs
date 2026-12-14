//! Напоминание о буфере изменений в дайджесте старта сессии (M8.5 §3 п. 6): у ключевой точки —
//! одна строка, в остальное время — тишина.
//!
//! **Правило** **[решение исполнителя M8.5]**: строка — только на старте новой сессии (`source`
//! `startup` | `clear` или его нет) проекта с решением и журналом изменений (запомненный
//! `--write <файл>` — `[changes] file` в `.zeroaimemory/config.toml`, иначе `CHANGELOG.md` корня;
//! нет ни того, ни другого — строки нет, M8.10 §17.6в п. 3), если в буфере (записи `changelog` с
//! последнего релиза решения, как у `zam changes flush` без `--since`) есть записи без метки в
//! этом журнале ([`unwritten`]), и сейчас ключевая точка ([`key_point`]):
//! - на `HEAD` стоит git-тег — выпуск;
//! - `HEAD` — коммит слияния (два родителя и больше) на основной ветке (`main`, `master`) —
//!   ветку только что слили;
//! - записей в буфере не меньше [`NOTE_MIN`] — буфер пора разобрать и без выпуска.
//!
//! Конец этапа (закрытая задача) клиент не отличает от любой другой закрытой задачи — признаком
//! не служит; выпуск после этапа всё равно ловит тег. Число документов к пересмотру в строке нет:
//! обход документов проекта слишком дорог для хука старта — его даёт сама команда.
//!
//! **Стоимость**: свой поток параллельно запросам старта — два запроса ленты (последний релиз;
//! записи буфера — одна страница до 200, больше — «N+»), чтение меток журнала изменений и, если в
//! буфере есть записи, `git log -1` (один процесс). Не успел к концу бюджета HTTP хука или сбой
//! — строки нет (в `hooks.log` — только ответ сервера с ошибкой). Хук `session_start` вызывает
//! [`spawn`] и [`with_note`] — отдельным разделом, чтобы правки дайджеста другими этапами не
//! пересекались.
//!
//! **Место в канале** (M8.10 §17.3): строку считает свой поток параллельно `/recall`, ждать её до
//! запроса нельзя — если она возможна ([`possible`]; то же условие запускает поток в [`spawn`]),
//! хук вычитает из предела канала место её наибольшей формы ([`reserve`]); строки не оказалось —
//! место пустует.
use std::path::Path;
use std::sync::mpsc::Receiver;

use serde_json::Value;

use super::{
    CHANGELOG_FILE, Since, changelog_path, latest_release, live_after, read_changelog, render,
};
use crate::client::{CliError, Client, read_json};
use crate::cmd::code::scan;
use crate::cmd::hook::output;
use crate::cmd::hook::{Agent, Env};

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

/// Записи буфера без метки в журнале изменений проекта `root` ([`changelog_path`]: запомненный
/// `[changes] file` или `CHANGELOG.md` корня, M8.10 §17.6в п. 3): число, есть ли ещё за
/// страницей (и все на ней — без метки), точка отсчёта.
pub fn pending(client: &Client, guid: &str, root: &Path) -> Result<(usize, bool, Since), CliError> {
    let since = latest_release(client, guid)?.map_or_else(Since::all, |e| Since::of_release(&e));
    let mut q: Vec<(&str, &str)> = vec![("kind", "changelog"), ("limit", PAGE)];
    if let Some(at) = &since.at {
        q.push(("since", at));
    }
    let v = read_json(client.get(&format!("/spaces/{guid}/entries"), &q)?)?;
    let page = v["items"].as_array().map_or(&[][..], Vec::as_slice);
    let items = live_after(page, &since);
    let n = unwritten(&items, root);
    let more = !v["next_cursor"].is_null() && n == items.len() && n > 0;
    Ok((n, more, since))
}

/// Записи `items` без метки `<!-- zam:c:<id> -->` в журнале изменений проекта `root`
/// ([`changelog_path`]); журнала нет или он не прочитан — все.
pub fn unwritten(items: &[Value], root: &Path) -> usize {
    let have = changelog_path(root)
        .and_then(|p| read_changelog(&p).ok().flatten())
        .map(|t| render::written_ids(&t))
        .unwrap_or_default();
    items
        .iter()
        .filter(|e| !e["id"].as_str().is_some_and(|id| have.contains(id)))
        .count()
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

/// Старт новой сессии: `source` — `startup` | `clear` или его нет.
fn new_session(source: Option<&str>) -> bool {
    matches!(source, None | Some("startup" | "clear"))
}

/// Возможна ли строка на этом старте (M8.10 §17.3): старт новой сессии, решение проекта есть и
/// есть журнал изменений ([`changelog_path`]: запомненный `[changes] file` или `CHANGELOG.md`
/// корня; M8.10 §17.6в п. 3 — без журнала строки нет). Одно условие и для места строки в канале
/// ([`reserve`] в `output_limit`), и для запуска её подсчёта ([`spawn`]): строка, место которой
/// не вычтено, не появляется (правка рецензии T13а, Important 1). Без сети и git — до `/recall`:
/// чтение `.zeroaimemory/config.toml` и `stat` журнала и ссылок на пути к нему только внутри
/// корня (сетевой путь и цель ссылки вне корня отвергаются по тексту — проверка 3, G1).
pub fn possible(env: &Env, source: Option<&str>) -> bool {
    new_session(source) && env.solution.is_some() && changelog_path(&env.root).is_some()
}

/// Метка выпуска наибольшей формы строки для [`reserve`]: до 64 символов (`data.version` записи
/// `release`).
const RESERVE_LABEL_CHARS: usize = 64;
/// Число записей наибольшей формы строки для [`reserve`] («9999+»).
const RESERVE_PENDING: usize = 9999;
/// Тег на `HEAD` наибольшей формы строки для [`reserve`], знаков (`v0.0.35-m8.10.10`).
const RESERVE_TAG_CHARS: usize = 16;

/// Место строки [`line()`] наибольшей формы в единицах канала `agent`, без разделителя (M8.10
/// §17.3): «9999+» записей, выпуск с меткой из 64 знаков ASCII, ключевая точка — «записей не
/// меньше …» или тег до 16 знаков (у Codex и Kimi — байты, наибольшая — первая, у Claude Code —
/// символы, тег). Тег длиннее даёт строку длиннее — её срежет страховка клиента.
pub fn reserve(agent: Agent) -> usize {
    let since = Since {
        by: "release",
        label: "9".repeat(RESERVE_LABEL_CHARS),
        at: None,
        strict: true,
    };
    [Point::Many, Point::Tag("v".repeat(RESERVE_TAG_CHARS))]
        .iter()
        .map(|p| output::size_in(&line(RESERVE_PENDING, true, &since, p), agent))
        .max()
        .unwrap_or_default()
}

/// Запуск подсчёта в своём потоке (см. модуль): строка невозможна ([`possible`]: не старт новой
/// сессии или нет решения) — `None`.
pub fn spawn(env: &Env, source: Option<&str>) -> Option<Receiver<Option<String>>> {
    if !possible(env, source) {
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
    use super::super::{remembered_file, with_remembered};
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-changes-note")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// M8.10 §17.6в п. 3: метки сверяются с журналом из `[changes] file` (запись пути —
    /// слиянием, чужие таблицы, комментарий и CRLF на месте), а не с `CHANGELOG.md` корня; без
    /// запомненного пути — корневой; нет ни того, ни другого — журнала нет (и строки нет).
    #[test]
    fn pending_uses_remembered_changelog_path() {
        let root = tmp("remembered");
        let items = [
            json!({"id": "01A"}),
            json!({"id": "01B"}),
            json!({"id": "01C"}),
        ];
        let m = render::marker;
        assert_eq!(changelog_path(&root), None);
        assert_eq!(unwritten(&items, &root), 3);
        std::fs::write(root.join("CHANGELOG.md"), format!("- a {}\n", m("01A"))).unwrap();
        assert_eq!(changelog_path(&root), Some(root.join("CHANGELOG.md")));
        assert_eq!(unwritten(&items, &root), 2);
        // запомненный путь сильнее корневого журнала
        let rel = "ZeroTranslator/docs/CHANGELOG.md";
        std::fs::create_dir_all(root.join("ZeroTranslator/docs")).unwrap();
        let text = format!("- a {}\n- b {}\n", m("01A"), m("01B"));
        std::fs::write(root.join(rel), text).unwrap();
        let old = "# свои настройки\r\n[hooks]\r\nsession_start = true\r\n";
        let cfg = with_remembered(Some(old), rel).unwrap().unwrap();
        assert!(
            cfg.starts_with(old) && cfg.contains(&format!("[changes]\r\nfile = \"{rel}\"\r\n")),
            "{cfg:?}"
        );
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::write(root.join(".zeroaimemory/config.toml"), &cfg).unwrap();
        assert_eq!(remembered_file(&root), Some(Ok(rel.to_string())));
        assert_eq!(changelog_path(&root), Some(root.join(rel)));
        assert_eq!(unwritten(&items, &root), 1);
        // тот же путь — файл не меняется; не таблица `changes` — ошибка, файл не трогается
        assert_eq!(with_remembered(Some(&cfg), rel), Ok(None));
        assert!(with_remembered(Some("changes = 1\n"), rel).is_err());
    }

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

    /// M8.10 §17.3: место строки покрывает её формы — наибольшее число, длинная метка выпуска,
    /// теги до 16 знаков, слияние; в единицах агента (байты у Codex и Kimi, символы у Claude).
    #[test]
    fn reserve_covers_longest_line() {
        let rel = |v: &str| Since::of_release(&json!({"data": {"version": v}, "created_at": "x"}));
        let long = rel(&"v".repeat(RESERVE_LABEL_CHARS));
        let tag = Point::Tag("v".repeat(RESERVE_TAG_CHARS));
        let forms = [
            line(RESERVE_PENDING, true, &long, &Point::Many),
            line(RESERVE_PENDING, true, &long, &tag),
            line(
                RESERVE_PENDING,
                true,
                &long,
                &Point::Tag("v0.0.35-m8.10".into()),
            ),
            line(RESERVE_PENDING, true, &long, &Point::Merge("master".into())),
            line(200, true, &Since::all(), &Point::Many),
            line(3, false, &rel("0.0.24"), &Point::Merge("main".into())),
        ];
        for agent in [Agent::Codex, Agent::Kimi, Agent::Claude] {
            let r = reserve(agent);
            for f in &forms {
                assert!(output::size_in(f, agent) <= r, "{agent:?}: {f}");
            }
            // наибольшая форма: у байтов — «записей не меньше …», у символов — тег
            let top = if agent == Agent::Claude { 1 } else { 0 };
            assert_eq!(r, output::size_in(&forms[top], agent), "{agent:?}");
        }
        // у Codex — около 350 байт: место строки не съедает канал
        let codex = reserve(Agent::Codex);
        assert!((300..=400).contains(&codex), "{codex}");
        assert!(reserve(Agent::Claude) < codex);
    }
}
