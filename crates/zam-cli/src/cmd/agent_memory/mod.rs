//! Встроенная память агентов кодирования (M8.7 §7, П8). Решение владельца (аксиома,
//! `q:01M8RMPP75EF1BPRD08MSCA8QJ` → А): в проекте, подключённом к ZeroAIMemory, встроенная память
//! агента выключается при `zam init`, а её накопленные записи переносятся в ZeroAIMemory с
//! проверкой дублей — для всех агентов, включая будущие.
//!
//! - [`Adapter`] — один на агента, по файлу модуля; [`ADAPTERS`] — реестр. Новый агент — файл и
//!   строка реестра. Методы (§7.1): `detect` — где лежит память агента для проекта, `read` — её
//!   записи для переноса, `disable` — какую настройку проекта записать (или совет человеку, или
//!   ничего), `status` — выключена ли.
//! - Пути и ключи — по исследованию `docs/research/2026-12-01-agent-builtin-memory.md` (таблица
//!   «Сводка», раздел «Решения для `zam init`»).
//! - Окружение адаптера — [`Env`]: корень проекта, домашний каталог и переменные
//!   ([`zam_core::AGENT_DIR_ENV_VARS`], [`zam_core::AGENT_MEMORY_ENV_VARS`]) внедряются один раз
//!   сверху; глубже окружение процесса не читается (тесты подставляют свой «дом»).
//! - Глобальные файлы пользователя не меняются никогда: где по проекту выключить нельзя — в
//!   выводе ключ, которым это делает человек.
//! - **Где действует адаптер** ([`survey`]): агент используется в проекте, если `zam init`
//!   подключает его (`connected`), в проекте есть его каталог или файл настроек
//!   ([`Adapter::markers`]) или у агента есть память этого проекта. Чужим агентам файлы не
//!   создаются.
//! - Перенос записей — [`import`] (`zam agent-memory import`, `zam init`), выключение и состояние
//!   — [`settings`], разбор frontmatter — [`frontmatter`], чтение файлов памяти — [`files`],
//!   команды `zam agent-memory import|status` и строка `zam status` — [`cli`].
mod antigravity;
mod claude;
pub mod cli;
mod codex;
mod copilot;
mod cursor;
mod files;
mod frontmatter;
mod gemini;
pub mod import;
mod kimi;
mod opencode;
mod qwen;
pub mod settings;

use std::path::{Path, PathBuf};

/// Реестр адаптеров: порядок — порядок вывода. Новый агент — модуль с [`Adapter`] и строка здесь.
pub static ADAPTERS: &[&dyn Adapter] = &[
    &claude::Claude,
    &codex::Codex,
    &kimi::Kimi,
    &qwen::Qwen,
    &gemini::Gemini,
    &opencode::OpenCode,
    &cursor::Cursor,
    &copilot::Copilot,
    &antigravity::Antigravity,
];

/// Адаптер по имени (`--agent`).
pub fn by_id(id: &str) -> Option<&'static dyn Adapter> {
    ADAPTERS.iter().copied().find(|a| a.id() == id)
}

/// Значения `--agent` команд `zam agent-memory` — имена адаптеров реестра.
pub fn agent_parser() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(ADAPTERS.iter().map(|a| a.id()))
}

/// Адаптер встроенной памяти агента (§7.1).
pub trait Adapter: Sync {
    /// Имя агента: значение `--agent`, тег перенесённых записей.
    fn id(&self) -> &'static str;
    /// Название агента в выводе.
    fn title(&self) -> &'static str;
    /// Каталоги и файлы настроек агента в корне проекта: есть один — агент используется.
    fn markers(&self) -> &'static [&'static str] {
        &[]
    }
    /// Где лежит память агента для проекта; памяти нет — `None`.
    fn detect(&self, env: &Env) -> Option<Store>;
    /// Записи памяти для переноса; файл не того формата — пропуск с причиной, не ошибка.
    fn read(&self, env: &Env, store: &Store) -> Read;
    /// Как выключить память по проекту.
    fn disable(&self, env: &Env) -> Disable;
    /// Выключена ли память в проекте.
    fn status(&self, env: &Env) -> State {
        settings::state(env, &self.disable(env))
    }
}

/// Окружение адаптеров: корень проекта, домашний каталог, переменные окружения.
#[derive(Debug, Clone)]
pub struct Env {
    pub root: PathBuf,
    pub home: PathBuf,
    vars: Vec<(String, String)>,
}

impl Env {
    pub fn new(root: PathBuf, home: PathBuf, vars: Vec<(String, String)>) -> Env {
        Env { root, home, vars }
    }

    /// Окружение процесса: читаются только переменные агентов
    /// ([`zam_core::AGENT_DIR_ENV_VARS`], [`zam_core::AGENT_MEMORY_ENV_VARS`]).
    pub fn from_process(root: PathBuf, home: PathBuf) -> Env {
        let vars = zam_core::AGENT_DIR_ENV_VARS
            .iter()
            .chain(&zam_core::AGENT_MEMORY_ENV_VARS)
            .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
            .collect();
        Env::new(root, home, vars)
    }

    /// Непустое значение переменной.
    pub fn var(&self, key: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    }

    /// Путь из переменной или настройки: `~` — домашний каталог, относительный — от корня
    /// проекта.
    pub fn expand(&self, raw: &str) -> PathBuf {
        let raw = raw.trim();
        if raw == "~" {
            return self.home.clone();
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return self.home.join(rest);
        }
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        }
    }

    /// Каталог из переменной `key` ([`Env::expand`]), иначе `default`.
    pub fn dir_var(&self, key: &str, default: impl FnOnce() -> PathBuf) -> PathBuf {
        self.var(key)
            .map(|v| self.expand(v))
            .unwrap_or_else(default)
    }

    /// Путь для вывода и строки «Источник»: внутри домашнего — с `~`, разделитель `/`.
    pub fn show(&self, p: &Path) -> String {
        match p.strip_prefix(&self.home) {
            Ok(rest) if !self.home.as_os_str().is_empty() => {
                format!("~/{}", rest.display()).replace('\\', "/")
            }
            _ => p.display().to_string().replace('\\', "/"),
        }
    }

    /// Каталоги, по которым агенты называют проект, — по убыванию «git-ности»: корень основного
    /// рабочего дерева (у `git worktree` — каталог над общим `.git`), корень git (ближайший вверх
    /// `.git`, в пределах потолков поиска `zam`) и корень проекта; без повторов. Агенты считают
    /// проект по-разному (Claude Code — по репозиторию, Qwen Code — по каталогу запуска), адаптер
    /// пробует их по очереди.
    pub fn project_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        if let Some(top) = crate::locate::ancestors(&self.root).find(|d| d.join(".git").exists()) {
            if let Some(main) = main_worktree(top) {
                out.push(main);
            }
            out.push(top.to_path_buf());
        }
        out.push(self.root.clone());
        let mut seen: Vec<Vec<String>> = Vec::new();
        out.retain(|p| {
            let k = crate::locate::path_key(p);
            let new = !seen.contains(&k);
            seen.push(k);
            new
        });
        out
    }

    /// `p` внутри корня проекта (или он сам); на Windows — без учёта регистра.
    pub fn inside(&self, p: &Path) -> bool {
        let (k, r) = (
            crate::locate::path_key(p),
            crate::locate::path_key(&self.root),
        );
        k.len() >= r.len() && k[..r.len()] == r[..]
    }
}

/// Корень основного рабочего дерева для `top`, где `.git` — файл `gitdir: <осн.>/.git/worktrees/<имя>`
/// (`git worktree`); иначе `None`.
fn main_worktree(top: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(top.join(".git")).ok()?;
    let dir = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))?;
    let dir = Path::new(dir.trim());
    let dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        top.join(dir)
    };
    let worktrees = dir.parent()?;
    let git = worktrees.parent()?;
    (worktrees.file_name()? == "worktrees" && git.file_name()? == ".git")
        .then(|| git.parent().map(Path::to_path_buf))
        .flatten()
}

/// Где лежит память агента для проекта.
#[derive(Debug, Clone)]
pub struct Store {
    /// Каталог памяти (для вывода).
    pub dir: PathBuf,
    /// Файлы памяти, найденные `detect`.
    pub files: Vec<PathBuf>,
}

/// Запись памяти агента для переноса.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Имя записи (frontmatter `name` или имя файла).
    pub name: String,
    pub description: Option<String>,
    /// Тип записи у агента (`user`, `feedback`, `project`, `reference`, …).
    pub kind: Option<String>,
    /// Тело записи без frontmatter.
    pub body: String,
    /// Файл записи.
    pub source: PathBuf,
    /// Исходный текст записи — его хэш ключует реестр переноса (у файла с одной записью — весь
    /// файл).
    pub raw: String,
}

/// Файл (или его часть), не ставший записью, и причина.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub source: PathBuf,
    pub reason: String,
}

/// Итог чтения памяти агента.
#[derive(Debug, Default)]
pub struct Read {
    pub items: Vec<Item>,
    pub skipped: Vec<Skipped>,
    /// Ошибки чтения (каталог или файл не читается): перенос не полон — выключать нельзя.
    pub errors: Vec<String>,
}

/// Формат файла настроек.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Toml,
}

/// Настройка проекта, выключающая память: ключи (путь по таблицам/объектам) со значением
/// `false` в файле `file` от корня проекта.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub file: &'static str,
    pub format: Format,
    pub keys: &'static [&'static [&'static str]],
    /// Личный файл (вне git) или общий для команды.
    pub personal: bool,
    /// Файлы настроек проекта ниже по приоритету, где те же ключи тоже действуют (только для
    /// состояния: выключено там — писать не нужно).
    pub also: &'static [&'static str],
    /// Примечание в выводе.
    pub note: Option<&'static str>,
}

impl Setting {
    /// Ключи для вывода: `a.b` (JSON) или `[a] b` (TOML).
    pub fn keys_text(&self) -> String {
        self.keys
            .iter()
            .map(|k| match (self.format, k.split_last()) {
                (Format::Toml, Some((last, parents))) if !parents.is_empty() => {
                    format!("[{}] {last} = false", parents.join("."))
                }
                _ => format!("{} = false", k.join(".")),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Как выключить память агента по проекту.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disable {
    /// Выключать нечего: памяти нет или она не подтверждена (заглушка) — причина.
    Nothing(&'static str),
    /// По проекту не выключается — совет человеку (ключ и место).
    Advice(&'static str),
    /// Настройка проекта.
    Set(Setting),
}

/// Состояние памяти агента в проекте.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Выключать нечего ([`Disable::Nothing`]).
    Absent(&'static str),
    /// Выключена настройкой проекта в файле (от корня).
    Off(Setting, String),
    /// Не выключена в проекте.
    On(Setting),
    /// По проекту не выключается — совет.
    Advice(&'static str),
    /// Файл настроек не разбирается (файл, причина).
    Broken(Setting, String),
}

/// Adapter hints are static. User content and the legacy JSON text never go through this map.
pub(crate) fn adapter_hint(ru: bool, value: &str) -> &str {
    if ru {
        return value;
    }
    match value {
        "встроенной памяти нет" => "no built-in memory",
        "встроенной памяти в IDE нет (Memories убраны в Cursor 2.1)" => {
            "no built-in memory in the IDE (Memories removed in Cursor 2.1)"
        }
        "Knowledge Items: ключ выключения и формат не подтверждены — не переносятся" => {
            "Knowledge Items are skipped because the format and the setting for disabling them are unverified"
        }
        "Codex читает проектный .codex/config.toml только в доверенном проекте" => {
            "Codex reads .codex/config.toml only in trusted projects"
        }
        "запись модели в приватный MEMORY.md (~/.gemini/tmp/<проект>/memory) ключом не выключается — повторите zam agent-memory import, чтобы перенести новое" => {
            "the model can still write private MEMORY.md files (~/.gemini/tmp/<project>/memory). Run zam agent-memory import again to import new entries"
        }
        "Copilot Memory хранится в облаке GitHub — выключите в Repository Settings → Copilot → Memory; Copilot CLI — \"memory\": false в ~/.copilot/settings.json или /memory off" => {
            "turn off cloud memory in GitHub Repository Settings → Copilot → Memory. For Copilot CLI set \"memory\" to false in ~/.copilot/settings.json or use /memory off"
        }
        _ => value,
    }
}

impl State {
    /// Строка состояния для `zam status` и `zam agent-memory status` (без названия агента).
    pub fn line(&self) -> String {
        self.status_line(true)
    }

    pub fn status_line(&self, ru: bool) -> String {
        let note = |s: &Setting| {
            s.note
                .map(|n| format!("; {}", adapter_hint(ru, n)))
                .unwrap_or_default()
        };
        match self {
            State::Absent(why) => adapter_hint(ru, why).to_owned(),
            State::Off(s, file) if !ru => format!("off ({file}){}", note(s)),
            State::On(s) if !ru => format!(
                "on. Disable via zam init or set {} in {}{}",
                s.keys_text(),
                s.file,
                note(s)
            ),
            State::Advice(a) if !ru => {
                format!("cannot be disabled per project. {}", adapter_hint(ru, a))
            }
            State::Broken(s, why) if !ru => format!(
                "{}: {why}. Set {} manually{}",
                s.file,
                s.keys_text(),
                note(s)
            ),
            State::Off(s, file) => format!("выключена ({file}){}", note(s)),
            State::On(s) => format!(
                "включена — выключить: zam init (или {} в {}){}",
                s.keys_text(),
                s.file,
                note(s)
            ),
            State::Advice(a) => format!("по проекту не выключается: {a}"),
            State::Broken(s, why) => {
                format!(
                    "{}: {why} — впишите сами {}{}",
                    s.file,
                    s.keys_text(),
                    note(s)
                )
            }
        }
    }

    /// Короткое имя для JSON: `absent | off | on | advice | broken`.
    pub fn code(&self) -> &'static str {
        match self {
            State::Absent(_) => "absent",
            State::Off(..) => "off",
            State::On(_) => "on",
            State::Advice(_) => "advice",
            State::Broken(..) => "broken",
        }
    }
}

/// Адаптер в проекте: найденная память и признак «агент используется».
pub struct Found {
    pub adapter: &'static dyn Adapter,
    pub store: Option<Store>,
    pub used: bool,
}

/// Адаптеры проекта (§7.1 «Где действует адаптер»): `only` — один по имени (`--agent`; он
/// считается используемым), иначе все из реестра; `connected` — агенты, которых подключает
/// `zam init`.
pub fn survey(env: &Env, connected: &[&str], only: Option<&str>) -> Vec<Found> {
    ADAPTERS
        .iter()
        .copied()
        .filter(|a| only.is_none_or(|o| o == a.id()))
        .map(|a| {
            let store = a.detect(env);
            let marked = a
                .markers()
                .iter()
                .any(|m| std::fs::symlink_metadata(env.root.join(m)).is_ok());
            let used = only.is_some() || connected.contains(&a.id()) || marked || store.is_some();
            Found {
                adapter: a,
                store,
                used,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каталог юнит-теста под `target/test-tmp` рабочей копии (настоящие домашние каталоги не
    /// трогаются); пересоздаётся.
    pub(crate) fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-agent-memory")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Окружение теста: проект `<d>/proj` (свой `.git`), дом `<d>/home`, переменные `vars`.
    pub(crate) fn env(d: &Path, vars: &[(&str, &str)]) -> Env {
        let root = d.join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(d.join("home")).unwrap();
        Env::new(
            root,
            d.join("home"),
            vars.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    /// Реестр: имена уникальны, значения `--agent` — из него; все агенты исследования на месте.
    #[test]
    fn registry_ids() {
        let ids: Vec<&str> = ADAPTERS.iter().map(|a| a.id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "{ids:?}");
        for id in [
            "claude",
            "codex",
            "kimi",
            "qwen",
            "gemini",
            "opencode",
            "cursor",
            "copilot",
            "antigravity",
        ] {
            assert!(by_id(id).is_some(), "{id}");
        }
        assert!(by_id("nope").is_none());
    }

    /// Заглушки (Kimi Code, Cursor, Antigravity) ничего не находят и ничего не выключают;
    /// Copilot — только совет.
    #[test]
    fn stubs_do_nothing() {
        let d = tmp("stubs");
        let e = env(&d, &[]);
        for id in ["kimi", "cursor", "antigravity"] {
            let a = by_id(id).unwrap();
            assert!(a.detect(&e).is_none(), "{id}");
            assert!(matches!(a.disable(&e), Disable::Nothing(_)), "{id}");
            assert!(matches!(a.status(&e), State::Absent(_)), "{id}");
        }
        let c = by_id("copilot").unwrap();
        assert!(c.detect(&e).is_none());
        match c.disable(&e) {
            Disable::Advice(a) => {
                assert!(a.contains("Repository Settings") && a.contains("\"memory\": false"))
            }
            other => panic!("{other:?}"),
        }
    }

    /// Каталоги проекта: основное дерево у `git worktree`, корень git, корень проекта.
    #[test]
    fn project_dirs_worktree() {
        let d = tmp("dirs");
        let main = d.join("main");
        std::fs::create_dir_all(main.join(".git/worktrees/wt")).unwrap();
        let wt = d.join("wt");
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", main.join(".git/worktrees/wt").display()),
        )
        .unwrap();
        let e = Env::new(wt.join("sub"), d.join("home"), Vec::new());
        assert_eq!(
            e.project_dirs(),
            vec![main.clone(), wt.clone(), wt.join("sub")]
        );
        let e = Env::new(main.clone(), d.join("home"), Vec::new());
        assert_eq!(e.project_dirs(), vec![main.clone()]);
        assert!(e.inside(&main.join("a/b")) && e.inside(&main) && !e.inside(&d.join("wt")));
    }

    /// Пути: `~`, относительный — от корня, вывод с `~` и `/`.
    #[test]
    fn env_paths() {
        let d = tmp("paths");
        let e = env(&d, &[("QWEN_HOME", "  ")]);
        assert_eq!(e.var("QWEN_HOME"), None);
        assert_eq!(e.expand("~/x"), e.home.join("x"));
        assert_eq!(e.expand("rel"), e.root.join("rel"));
        assert_eq!(e.show(&e.home.join("a").join("b.md")), "~/a/b.md");
    }

    /// «Где действует адаптер»: подключён, маркер в проекте или память проекта; иначе — нет.
    #[test]
    fn survey_used() {
        let d = tmp("survey");
        let e = env(&d, &[]);
        let used = |connected: &[&str]| -> Vec<&'static str> {
            survey(&e, connected, None)
                .into_iter()
                .filter(|f| f.used)
                .map(|f| f.adapter.id())
                .collect()
        };
        assert!(used(&[]).is_empty(), "{:?}", used(&[]));
        assert_eq!(used(&["claude"]), vec!["claude"]);
        std::fs::create_dir_all(e.root.join(".qwen")).unwrap();
        std::fs::write(e.root.join("opencode.json"), "{}").unwrap();
        assert_eq!(used(&["kimi"]), vec!["kimi", "qwen", "opencode"]);
        let only = survey(&e, &[], Some("gemini"));
        assert_eq!(only.len(), 1);
        assert!(only[0].used);
    }
}
