//! Перенос записей встроенной памяти агентов в ZeroAIMemory (M8.7 §7.2): `zam agent-memory
//! import [--agent <a>] [--dry-run]` и шаг `zam init`. Файлы агента не удаляются и не меняются.
//!
//! - **Сопоставление типов** ([`target`]): `feedback`, `project` → insight `data.kind =
//!   decision`; `reference` и неизвестный (или нет типа) → `discovery`; всё — в решение проекта,
//!   кроме `user` → `discovery` в Knowledge (`scope: global`). `certainty` не ставится.
//! - **Поля** ([`request`]): `title` — `description` записи, иначе `name` (одной строкой, до
//!   [`TITLE_MAX`] символов); `body` — тело записи и строка `Источник: встроенная память <агент>,
//!   <файл>` (путь в домашнем каталоге — с `~`); `tags` — `agent-memory`, имя агента, тип записи.
//! - **Дубли в два слоя**: локальный реестр [`REGISTRY`] (хэш BLAKE3 исходного текста записи — у
//!   файла с одной записью это весь файл — → id записи; повтор не пишет) и 409
//!   `/problems/possible-duplicate` сервера (без `force`) — дубль со ссылкой на кандидата, хэш
//!   тоже вносится в реестр. Запрос несёт `Idempotency-Key` от его содержимого: обрыв между
//!   записью и реестром — повтор вернёт ту же запись (200), она считается дублем.
//! - **Ошибки** записи (сеть, 403, 413, 422 …) — в итог с причиной; реестр сохраняется с тем, что
//!   записано. Запись — тем же клиентским путём, что `zam log insight` ([`insight::post`]).
//! - `--dry-run` — без записи на сервер и в реестр: что было бы перенесено, дубли по реестру.
use std::path::Path;

use serde_json::{Value, json};

use super::super::Ctx;
use super::super::init::{read_opt, write_project_file};
use super::super::insight;
use super::{Env, Found, Item, Skipped};
use crate::client::CliError;

/// Реестр переноса от корня проекта.
pub const REGISTRY: &str = ".zeroaimemory/agent-memory.json";
/// Версия формата реестра.
const REGISTRY_VERSION: u64 = 1;
/// Предел заголовка записи, символов (у сервера — 500).
pub const TITLE_MAX: usize = 200;
/// Тег перенесённых записей.
pub const TAG: &str = "agent-memory";

/// Куда переносится запись: вид insight и Knowledge ли.
pub fn target(kind: Option<&str>) -> (&'static str, bool) {
    match kind.map(str::to_ascii_lowercase).as_deref() {
        Some("feedback" | "project") => ("decision", false),
        Some("user") => ("discovery", true),
        _ => ("discovery", false),
    }
}

/// Хэш исходного текста записи — ключ реестра.
pub fn hash(raw: &str) -> String {
    blake3::hash(raw.as_bytes()).to_hex().to_string()
}

/// Заголовок записи: описание или имя одной строкой, до [`TITLE_MAX`] символов.
fn title(i: &Item) -> String {
    let t = i
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or(i.name.trim());
    let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = if one.is_empty() { i.name.clone() } else { one };
    super::files::cut(&one, TITLE_MAX)
}

/// Тег типа записи (как у агента, нижний регистр; управляющие символы — нет).
fn kind_tag(k: &str) -> Option<String> {
    let k = k.trim().to_ascii_lowercase();
    (!k.is_empty() && k.chars().count() <= 64 && !k.chars().any(char::is_control)).then_some(k)
}

/// Тело запроса записи insight для `i` агента `agent` (`title` — название агента в строке
/// «Источник») и признак Knowledge.
pub fn request(env: &Env, agent: (&str, &str), i: &Item) -> (Value, bool) {
    let (kind, global) = target(i.kind.as_deref());
    let src = format!(
        "Источник: встроенная память {}, {}",
        agent.1,
        env.show(&i.source)
    );
    let text = if i.body.trim().is_empty() {
        i.description.clone().unwrap_or_default()
    } else {
        i.body.trim().to_string()
    };
    let body = if text.is_empty() {
        src
    } else {
        format!("{text}\n\n{src}")
    };
    let mut tags = vec![TAG.to_string(), agent.0.to_string()];
    tags.extend(i.kind.as_deref().and_then(kind_tag));
    let mut v = json!({
        "kind": "insight",
        "title": title(i),
        "body": body,
        "data": { "kind": kind },
        "tags": tags,
        "triggers": [],
    });
    if global {
        v["scope"] = json!("global");
    }
    (v, global)
}

/// Реестр переноса: хэш → запись.
#[derive(Debug, Default)]
pub struct Registry {
    entries: serde_json::Map<String, Value>,
    changed: bool,
}

impl Registry {
    /// Чтение `<корень>/.zeroaimemory/agent-memory.json`; нет — пустой; не разбирается — ошибка
    /// (перезаписать — потерять отметки о перенесённом).
    pub fn load(root: &Path) -> Result<Registry, String> {
        let path = root.join(REGISTRY);
        let Some(text) = read_opt(&path).map_err(|e| e.msg)? else {
            return Ok(Registry::default());
        };
        let v: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
            .map_err(|e| {
                format!("{REGISTRY}: не разбирается ({e}) — исправьте или удалите файл")
            })?;
        let entries = match v.get("entries") {
            Some(Value::Object(m)) => m.clone(),
            None => serde_json::Map::new(),
            Some(_) => return Err(format!("{REGISTRY}: entries — не объект")),
        };
        Ok(Registry {
            entries,
            changed: false,
        })
    }

    /// Id записи, в которую уже перенесён текст с хэшем `h`.
    pub fn get(&self, h: &str) -> Option<&str> {
        self.entries.get(h)?["id"].as_str()
    }

    fn put(&mut self, h: String, id: &str, agent: &str, source: &str) {
        self.entries
            .insert(h, json!({ "id": id, "agent": agent, "source": source }));
        self.changed = true;
    }

    /// Запись реестра, если он изменился.
    pub fn save(&self, root: &Path) -> Result<(), String> {
        if !self.changed {
            return Ok(());
        }
        let v = json!({ "version": REGISTRY_VERSION, "entries": self.entries });
        let mut text = serde_json::to_string_pretty(&v).unwrap_or_default();
        text.push('\n');
        write_project_file(&root.join(REGISTRY), text.as_bytes()).map_err(|e| e.msg)
    }
}

/// Где найден дубль.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DupBy {
    /// Локальный реестр.
    Registry,
    /// 409 сервера (или повтор по `Idempotency-Key`).
    Server,
}

/// Запись итога: заголовок, файл (для вывода), id в ZeroAIMemory.
#[derive(Debug, Clone)]
pub struct Done {
    pub title: String,
    pub source: String,
    pub id: String,
    pub global: bool,
}

/// Итог переноса памяти одного агента.
#[derive(Debug, Clone)]
pub struct AgentResult {
    pub id: &'static str,
    pub title: &'static str,
    /// Каталог памяти (для вывода).
    pub dir: String,
    pub moved: Vec<Done>,
    pub dups: Vec<(Done, DupBy)>,
    /// Ошибки: файл (или `-`), причина и код выхода `zam` (как у `zam log insight`).
    pub errors: Vec<(String, String, u8)>,
    pub skipped: Vec<(String, String)>,
    /// `--dry-run`: что было бы перенесено (заголовок, файл, вид, Knowledge ли).
    pub planned: Vec<(String, String, &'static str, bool)>,
}

/// Причина ошибки записи для итога: статус HTTP и текст.
fn reason(e: &CliError) -> String {
    let msg = e.msg.lines().next().unwrap_or("").trim();
    match e.http_status() {
        Some(s) => format!("HTTP {s}: {msg}"),
        None => msg.to_string(),
    }
}

/// Перенос памяти найденных агентов (`found` с памятью). `ctx` и `guid` (решение проекта) — для
/// записи; при `dry_run` сервер не спрашивается. Реестр не читается — ошибка до любой записи.
pub fn run(
    env: &Env,
    found: &[Found],
    ctx: &Ctx,
    guid: &str,
    dry_run: bool,
) -> Result<Vec<AgentResult>, String> {
    let mut reg = Registry::load(&env.root)?;
    let mut out = Vec::new();
    for f in found {
        let Some(store) = &f.store else { continue };
        let a = f.adapter;
        let read = a.read(env, store);
        let mut r = AgentResult {
            id: a.id(),
            title: a.title(),
            dir: env.show(&store.dir),
            moved: Vec::new(),
            dups: Vec::new(),
            errors: read
                .errors
                .iter()
                .map(|e| ("-".into(), e.clone(), crate::client::EXIT_CONFIG))
                .collect(),
            skipped: read
                .skipped
                .iter()
                .map(|Skipped { source, reason }| (env.show(source), reason.clone()))
                .collect(),
            planned: Vec::new(),
        };
        for item in &read.items {
            let h = hash(&item.raw);
            let (req, global) = request(env, (a.id(), a.title()), item);
            let done = |id: &str| Done {
                title: req["title"].as_str().unwrap_or("").to_string(),
                source: env.show(&item.source),
                id: id.to_string(),
                global,
            };
            if let Some(id) = reg.get(&h) {
                r.dups.push((done(id), DupBy::Registry));
                continue;
            }
            if dry_run {
                r.planned.push((
                    done("").title,
                    env.show(&item.source),
                    target(item.kind.as_deref()).0,
                    global,
                ));
                continue;
            }
            let space = if global { "knowledge" } else { guid };
            let key = format!("agent-memory-{}", &hash(&req.to_string())[..32]);
            match insight::post(ctx, space, &req, &[("Idempotency-Key", key.as_str())]) {
                Ok((e, created)) => {
                    let id = e["id"].as_str().unwrap_or("?").to_string();
                    reg.put(h, &id, a.id(), &env.show(&item.source));
                    if created {
                        r.moved.push(done(&id));
                    } else {
                        r.dups.push((done(&id), DupBy::Server));
                    }
                }
                Err(e) => match insight::duplicate_of(&e) {
                    Some(id) => {
                        reg.put(h, &id, a.id(), &env.show(&item.source));
                        r.dups.push((done(&id), DupBy::Server));
                    }
                    None => r.errors.push((env.show(&item.source), reason(&e), e.code)),
                },
            }
        }
        out.push(r);
    }
    if !dry_run {
        reg.save(&env.root)?;
    }
    Ok(out)
}

/// Ссылка на запись в выводе: `i:<id>`.
fn link(id: &str) -> String {
    format!("i:{id}")
}

/// Итог переноса одного агента (строки для stdout); `dry_run` — план.
pub fn lines(r: &AgentResult, dry_run: bool) -> Vec<String> {
    let mut out = Vec::new();
    if dry_run {
        out.push(format!(
            "Встроенная память {} ({}): будет перенесено {}, дублей {}, пропущено {}, ошибок {}.",
            r.title,
            r.dir,
            r.planned.len(),
            r.dups.len(),
            r.skipped.len(),
            r.errors.len()
        ));
        for (t, src, kind, global) in &r.planned {
            let place = if *global {
                "Knowledge"
            } else {
                "решение"
            };
            out.push(format!("  + «{t}» → insight {kind}, {place} ← {src}"));
        }
    } else {
        out.push(format!(
            "Встроенная память {} ({}): перенесено {}, дублей {}, ошибок {}{}.",
            r.title,
            r.dir,
            r.moved.len(),
            r.dups.len(),
            r.errors.len(),
            if r.skipped.is_empty() {
                String::new()
            } else {
                format!(", пропущено {}", r.skipped.len())
            }
        ));
        for d in &r.moved {
            let place = if d.global { ", Knowledge" } else { "" };
            out.push(format!(
                "  перенесено: {} «{}»{place} ← {}",
                link(&d.id),
                d.title,
                d.source
            ));
        }
    }
    for (d, by) in &r.dups {
        let by = match by {
            DupBy::Registry => "уже перенесено",
            DupBy::Server => "похожая запись уже есть",
        };
        out.push(format!(
            "  дубль: «{}» ← {} — {by}: {}",
            d.title,
            d.source,
            link(&d.id)
        ));
    }
    for (src, why) in &r.skipped {
        out.push(format!("  пропущено: {src} — {why}"));
    }
    for (src, why, _) in &r.errors {
        out.push(format!("  ошибка: {src} — {why}"));
    }
    out
}

/// Итог в JSON (`--json`).
pub fn json_of(r: &AgentResult) -> Value {
    let done =
        |d: &Done| json!({"id": d.id, "title": d.title, "source": d.source, "global": d.global});
    json!({
        "agent": r.id,
        "dir": r.dir,
        "moved": r.moved.iter().map(done).collect::<Vec<_>>(),
        "duplicates": r.dups.iter().map(|(d, by)| {
            let mut v = done(d);
            v["by"] = json!(match by { DupBy::Registry => "registry", DupBy::Server => "server" });
            v
        }).collect::<Vec<_>>(),
        "errors": r.errors.iter().map(|(s, w, _)| json!({"source": s, "reason": w})).collect::<Vec<_>>(),
        "skipped": r.skipped.iter().map(|(s, w)| json!({"source": s, "reason": w})).collect::<Vec<_>>(),
        "planned": r.planned.iter().map(|(t, s, k, g)| json!({"title": t, "source": s, "kind": k, "global": g})).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::tests::{env, tmp};
    use super::*;

    fn item(kind: Option<&str>, desc: Option<&str>, body: &str) -> Item {
        Item {
            name: "имя_записи".into(),
            description: desc.map(str::to_string),
            kind: kind.map(str::to_string),
            body: body.into(),
            source: PathBuf::from("x.md"),
            raw: body.into(),
        }
    }

    /// Сопоставление типов §7.2.
    #[test]
    fn type_mapping() {
        assert_eq!(target(Some("feedback")), ("decision", false));
        assert_eq!(target(Some("Project")), ("decision", false));
        assert_eq!(target(Some("reference")), ("discovery", false));
        assert_eq!(target(Some("user")), ("discovery", true));
        assert_eq!(target(Some("whatever")), ("discovery", false));
        assert_eq!(target(None), ("discovery", false));
    }

    /// Поля записи: заголовок — описание или имя, тело со строкой «Источник», теги, Knowledge у
    /// `user`, без `certainty`.
    #[test]
    fn request_fields() {
        let d = tmp("import-request");
        let e = env(&d, &[]);
        let mut i = item(Some("user"), Some("  Роль\n пользователя "), "текст");
        i.source = e.home.join(".claude/projects/p/memory/user_role.md");
        let (v, global) = request(&e, ("claude", "Claude Code"), &i);
        assert!(global);
        assert_eq!(v["scope"], "global");
        assert_eq!(v["title"], "Роль пользователя");
        assert_eq!(
            v["body"],
            "текст\n\nИсточник: встроенная память Claude Code, ~/.claude/projects/p/memory/user_role.md"
        );
        assert_eq!(v["tags"], json!(["agent-memory", "claude", "user"]));
        assert_eq!(v["data"], json!({"kind": "discovery"}));
        assert!(v.get("certainty").is_none());
        let (v, global) = request(&e, ("qwen", "Qwen Code"), &item(None, None, ""));
        assert!(!global && v.get("scope").is_none());
        assert_eq!(v["title"], "имя_записи");
        assert_eq!(v["tags"], json!(["agent-memory", "qwen"]));
        let long = "д".repeat(TITLE_MAX + 10);
        let (v, _) = request(&e, ("a", "A"), &item(Some("feedback"), Some(&long), "b"));
        assert_eq!(v["title"].as_str().unwrap().chars().count(), TITLE_MAX);
        assert_eq!(v["data"]["kind"], "decision");
    }

    /// Реестр: нет файла — пустой, сохранение и чтение, битый — ошибка без перезаписи.
    #[test]
    fn registry_roundtrip() {
        let d = tmp("import-registry");
        let root = d.join("p");
        std::fs::create_dir_all(&root).unwrap();
        let mut r = Registry::load(&root).unwrap();
        assert!(r.get("h").is_none());
        r.save(&root).unwrap();
        assert!(!root.join(REGISTRY).exists());
        r.put("h".into(), "01X", "claude", "~/a.md");
        r.save(&root).unwrap();
        let r2 = Registry::load(&root).unwrap();
        assert_eq!(r2.get("h"), Some("01X"));
        let text = std::fs::read_to_string(root.join(REGISTRY)).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");
        std::fs::write(root.join(REGISTRY), "{битый").unwrap();
        assert!(
            Registry::load(&root)
                .unwrap_err()
                .contains("не разбирается")
        );
    }
}
