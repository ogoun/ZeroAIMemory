//! `zam init` (§14.1; задача 11 M4): подключение проекта к памяти.
//!
//! 1. Читает или создаёт `.zeroaimemory/solution.toml` (`--id`, `--name`; по умолчанию — новый
//!    GUID v7 и имя каталога) и регистрирует решение (`POST /solutions`).
//! 2. Берёт блок инструкции и фрагменты у `GET /agent-setup` и вставляет блок между маркерами
//!    в CLAUDE.md (`--agent claude|both`) и/или AGENTS.md (`codex|both`); текст вне блока
//!    сохраняется байт в байт.
//! 3. После подтверждения (или `--yes`) сливает хуки в `.claude/settings.json` /
//!    `.codex/hooks.json` (наши заменяются, чужие остаются) и сервер в `.mcp.json`
//!    (`--no-hooks`, `--no-mcp` — пропуск). Состав событий задаёт сервер (с блока v3, M4.5 §11:
//!    `PostToolUse` успеха и `SubagentStart`; M8.8 — `SubagentStop`); прежние обработчики `zam
//!    hook` заменяются. Сроки наших хуков — не ниже таблицы клиента `zam_core::agent_hooks` и
//!    прежнего срока того же хука в файле (пол M8.7, [`merge::floor_timeouts`],
//!    [`kimi::floor_timeouts`]): старый сервер не пишет агенту сроки, которых не дождутся хуки
//!    нового клиента.
//! 4. Пишет `.zeroaimemory/.gitignore` (`cache/`, `logs/`).
//!
//! Корень проекта — [`hook::project_root`]. Все файлы сначала разбираются и собираются в
//! памяти: битый JSON или блок без конца — ошибка (код 1) до записи чего-либо.
//!
//! **Токен** **[решение контроллера, задача 11 M4]**: в CLAUDE.md, AGENTS.md и `.mcp.json` не
//! пишется. Заданный флагом `--token` или найденный в прежнем блоке (v1 держал
//! `ZeroAIMemoryToken=`) того файла, где блок заменяется, токен сохраняется в
//! `~/.zeroaimemory/config.toml` (права 0600 на unix) ключом своего адреса
//! `[servers."<адрес>"]` (M7 §4.4) — там его находят `zam` и хуки ([`locate::resolve`]); токены
//! других адресов не трогаются. Другой токен этого адреса заменяет только `--token` (с
//! предупреждением), без него — предупреждение; после переноса из блока — совет сменить токен
//! (fix round 1, I-6).
//! MCP Claude Code (`.mcp.json`) — stdio-прокси `zam mcp` (M6 §7.1): токен, адрес и решение
//! — те же, что у `zam`; Codex — `[mcp_servers.zeroaimemory]` в `.codex/config.toml` проекта
//! ([`codex_mcp`], M8.10 §17.4; уже в `~/.codex/config.toml` — не пишется). Файлы проекта
//! пишутся атомарно, BOM и CRLF сохраняются. Повторный запуск идемпотентен.
//!
//! **Адрес сервера** (M6.6 §10.1, замечание обкатки 1) — [`UrlTo`]: `block` (по умолчанию) —
//! строкой `ZeroAIMemoryUrl=` в блоке; `home` и `local` — блок без этой строки (её вырезает
//! клиент, поэтому годится любой сервер), адрес — в `~/.zeroaimemory/config.toml` или в
//! `CLAUDE.local.md`, исключённом из git. Без `--url-to` режим берётся из прежнего блока. Код
//! адреса — в [`url`].
//!
//! **Подключение без следа в репозитории** (M7.6 §9.5):
//! - [`BlockTo`]: `agent` (по умолчанию) — блок в `CLAUDE.md`/`AGENTS.md`, как раньше; `local` —
//!   блок Claude Code в `CLAUDE.local.md` корня, `CLAUDE.md` не правится; файл вносится в
//!   `info/exclude` тем же путём, что у `--url-to local` (в индексе git — отказ, код 1). Адрес —
//!   строкой блока в том же файле; `--url-to home` его вырезает, прочие значения для этого файла
//!   ничего не меняют. Блок уже в `CLAUDE.md` — переносится (вырезается, остальной текст, BOM и
//!   CRLF сохраняются; «блок перенесён из CLAUDE.md — проверьте git diff»). `--agent codex|both`
//!   — код 1: Codex `CLAUDE.local.md` не читает. Без флага режим сохраняется: блок в
//!   `CLAUDE.local.md` и не в `CLAUDE.md` — `local`.
//! - `--exclude-local`: файлы подключения (созданные или изменённые этим запуском и уже
//!   существующие: `.mcp.json`, `.claude/settings.json`, `.zeroaimemory/` целиком,
//!   `CLAUDE.local.md`, `AGENTS.md`, хуки Codex), которые не отслеживаются git, — в
//!   `info/exclude` (вопрос или `--yes`); отслеживаемый и изменённый — предупреждение; с
//!   исключённым `.zeroaimemory/` — подсказка `zam init --id <guid>` для другого клона.
//!
//! **Kimi Code** (`--agent kimi`, M8): блок — в `AGENTS.md` (тот же, что у Codex); MCP — в
//! `.kimi-code/mcp.json` проекта (наш сервер `zeroaimemory` заменяется, чужие остаются; UTF-8 без
//! BOM); хуки — в пользовательский `<KIMI_CODE_HOME>/config.toml` ([`kimi`]: у Kimi хуки только
//! там, общие для всех проектов пользователя; копия прежнего файла — `config.toml.bak-zam`).
//!
//! **Порог сжатия** (`--compact auto|<токенов>`, M8.5 §3 п. 2, [`compact`]; без флага пороги не
//! трогаются): Claude Code — `autoCompactWindow` в `.claude/settings.json` (в том же слиянии, что
//! хуки), Codex — `model_auto_compact_token_limit`, `model_post_turn_compact_threshold_percent`
//! и `compact_prompt` в проектном `.codex/config.toml`, Kimi Code — `max_input_size` модели
//! `default_model` в пользовательском `config.toml`: он общий для всех проектов, поэтому —
//! отдельным вопросом (или `--yes`) и с копией `config.toml.bak-zam`; отказ — без записи порога.
//! Файлы проекта — как прочие файлы агента (подтверждение, атомарная запись, симлинки).
//!
//! **Встроенная память агентов** (M8.7 §7, [`memory`]; без `--keep-agent-memory`): после хуков —
//! перенос записей памяти агентов, используемых в проекте ([`super::agent_memory`]), затем
//! выключение её настройкой проекта (`.claude/settings.local.json`, `.codex/config.toml`,
//! `.qwen/settings.json`, `.gemini/settings.json`, `opencode.json`) — только у агентов, чей
//! перенос прошёл без ошибок, и под общим подтверждением файлов агента. Глобальные файлы
//! пользователя не меняются.
//!
//! **Посредник памяти** (M9.1 §4.2, [`OnOff`], [`ProxyInit`]): `--proxy on`, а без флага —
//! умолчание администратора `proxy.default_enabled` из ответа `GET /agent-setup` — после записи
//! файлов `zam proxy enable` (`super::proxy::agents::enable`) для подключаемых агентов,
//! установленных на машине (`--agent both` — Claude Code и Codex), под общим подтверждением
//! файлов агента (файлы настроек агента — в списке вопроса); `--proxy off` — не включать, уже
//! включённое не выключается (настройка агента общая для всех проектов). Строка итога
//! «Посредник памяти: включён | не включён (умолчание сервера) | уже включён». Сбой включения
//! с `--proxy on` — код 1 после итога, без флага — предупреждение **[решение исполнителя
//! M9.1]**; `agents.json` или `[proxy] port` не читаются — тоже сбой включения, а не «не
//! включён» (рецензия задачи 9, M7). После включения — автозапуск и надзиратель посредника, как
//! у `zam proxy enable` (`super::proxy::supervise::bring_up`, M9.1 §9, решение контроллера
//! M9.1). Сменились порт или ключ установки — включение
//! переписывает адреса всех включённых агентов (`agents::stale`, их файлы — в вопросе; M4); без
//! согласия на файлы — «уже включён (адреса посредника не обновлены — повторите с --yes)».
//! Агент подключения с прокси SOCKS или неразбираемым адресом прокси не включается (§4.3,
//! предупреждение `agents::enable`), остальные включаются; с `--proxy on` — код 1 после итога.
//! Включённый агент — в файле, записанном при включении (`agents::target_path`), и не «не
//! найден» при другом каталоге по окружению (рецензия задачи 9, раунд 2, B).
// порог сжатия контекста агента (`--compact`, M8.5 §3 п. 2)
pub mod compact;
// хуки Kimi Code — ещё и автоподъём их сроков хуком `session-start` (M8.9 T12, `hook::raise`)
pub(crate) mod kimi;
// слияние JSON/TOML и JSON с порядком ключей — ещё и выключение встроенной памяти агентов
// (M8.7 §7, [`super::agent_memory`]) и автоподъём сроков хуков (M8.9 T12, `hook::raise`)
pub(crate) mod merge;
// встроенная память агентов: перенос и выключение после хуков (M8.7 §7.2)
mod memory;
// MCP памяти Codex в `.codex/config.toml` проекта (M8.10 §17.4)
mod codex_mcp;
pub(crate) mod ojson;
mod url;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use url::LOCAL_MD;
pub use url::UrlTo;

use serde_json::Value;
use zam_core::agent_hooks::HookAgent;

use super::hook;
use super::{home_dir, missing_token, unbound_token_note, zam_env};
use crate::cli_help::russian;
use crate::client::{CliError, Client, read_json};
use crate::locate::{self, Flags, Source};
use crate::target::{self, Solution};
use ojson::J;

/// `--proxy on|off` (M9.1 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnOff {
    /// Направить агентов через посредник памяти
    On,
    /// Не включать (уже включённое не выключается)
    Off,
}

/// Куда записать блок инструкции Claude Code (M7.6 §9.5 п. 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum BlockTo {
    /// В CLAUDE.md (AGENTS.md — у Codex), как раньше
    Agent,
    /// В CLAUDE.local.md (исключается из git); CLAUDE.md не меняется — только Claude Code
    Local,
}

/// Для какого агента подключать.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum InitAgent {
    /// Claude Code: CLAUDE.md, `.claude/settings.json`
    Claude,
    /// Codex: AGENTS.md, `.codex/hooks.json`
    Codex,
    /// Claude Code и Codex
    Both,
    /// Kimi Code: AGENTS.md, `.kimi-code/mcp.json`, хуки — в `~/.kimi-code/config.toml`
    Kimi,
}

impl InitAgent {
    /// Подключается Claude Code.
    fn claude(self) -> bool {
        matches!(self, InitAgent::Claude | InitAgent::Both)
    }

    /// Подключается Codex.
    fn codex(self) -> bool {
        matches!(self, InitAgent::Codex | InitAgent::Both)
    }

    /// Подключается Kimi Code.
    fn kimi(self) -> bool {
        self == InitAgent::Kimi
    }

    /// Агент блока в AGENTS.md (для предупреждений): Codex или Kimi Code; только Claude — нет.
    fn agents_md(self) -> Option<&'static str> {
        match self {
            InitAgent::Claude => None,
            InitAgent::Codex | InitAgent::Both => Some("Codex"),
            InitAgent::Kimi => Some("Kimi Code"),
        }
    }

    /// Агенты посредника памяти (M9.1 §4.2): `both` — Claude Code и Codex.
    fn proxy_agents(self) -> Vec<hook::Agent> {
        match self {
            InitAgent::Claude => vec![hook::Agent::Claude],
            InitAgent::Codex => vec![hook::Agent::Codex],
            InitAgent::Both => vec![hook::Agent::Claude, hook::Agent::Codex],
            InitAgent::Kimi => vec![hook::Agent::Kimi],
        }
    }
}

/// Посредник памяти при подключении проекта (M9.1 §4.2): что включать и строка итога.
struct ProxyInit {
    /// `--proxy`.
    flag: Option<OnOff>,
    /// Включать: флаг или умолчание администратора.
    on: bool,
    /// Агенты подключения, установленные на машине и ещё не направленные через посредник.
    todo: Vec<hook::Agent>,
    /// Включённые агенты (любые, не только подключения), чьи адреса посредника — с прежним
    /// портом или ключом установки: включение их переписывает (`agents::stale`, рецензия задачи
    /// 9, M4).
    restale: Vec<hook::Agent>,
    /// Агенты подключения, которых на машине нет (`proxy::agents::installed`) и которые не
    /// включены.
    missing: Vec<hook::Agent>,
    /// `agents.json` (сбой чтения — пустой): файлы включённых агентов
    /// (`proxy::agents::target_path`).
    af: super::proxy::agents_file::AgentsFile,
    /// Все установленные агенты подключения уже направлены через посредник.
    already: bool,
    /// `agents.json`, `[proxy] port` или ключ установки не читаются (при включении): сбой
    /// включения, а не «не включён» (рецензия задачи 9, M7).
    broken: Option<CliError>,
}

impl ProxyInit {
    /// Состояние по `agents.json` и каталогам агентов под `home`; `default_on` —
    /// `proxy.default_enabled` сервера.
    fn new(home: &Path, agent: InitAgent, flag: Option<OnOff>, default_on: bool) -> ProxyInit {
        use super::proxy::{agents, agents_file, control, net, paths};
        let on = flag.map_or(default_on, |f| f == OnOff::On);
        let env = net::process_env();
        let p = paths::ProxyPaths::new(home);
        let read = agents_file::read_agents(&p).map_err(|e| CliError::config(e.to_string()));
        // включённый агент правится в записанном файле, даже если каталога по текущему
        // окружению нет (рецензия задачи 9, раунд 2, B)
        let on_now = |a: hook::Agent| {
            read.as_ref()
                .is_ok_and(|af| af.agents.get(a.name()).is_some_and(|e| e.enabled))
        };
        let (found, missing): (Vec<_>, Vec<_>) = agent
            .proxy_agents()
            .into_iter()
            .partition(|a| agents::installed(*a, home, &env) || on_now(*a));
        let state = read.and_then(|af| {
            if !on {
                return Ok((af, Vec::new()));
            }
            let port = crate::locate::home_proxy_port(home).map_err(CliError::config)?;
            let key = control::read_key(&p).map_err(|e| {
                CliError::config(format!("ключ посредника {}: {e}", p.key().display()))
            })?;
            let restale = agents::stale(&af, port, key.as_deref());
            Ok((af, restale))
        });
        let (af, restale, broken) = match state {
            Ok((af, restale)) => (af, restale, None),
            Err(e) => (agents_file::AgentsFile::default(), Vec::new(), Some(e)),
        };
        let todo: Vec<_> = found
            .iter()
            .copied()
            .filter(|a| !af.agents.get(a.name()).is_some_and(|e| e.enabled))
            .collect();
        ProxyInit {
            flag,
            on,
            already: broken.is_none() && !found.is_empty() && todo.is_empty(),
            todo,
            restale,
            missing,
            af,
            broken,
        }
    }

    /// Файлы настроек агентов, которые изменит включение (для вопроса).
    fn files(&self, home: &Path) -> Vec<PathBuf> {
        if !self.on || self.broken.is_some() {
            return Vec::new();
        }
        let env = super::proxy::net::process_env();
        let mut out: Vec<PathBuf> = Vec::new();
        for a in self.todo.iter().chain(&self.restale) {
            let f = super::proxy::agents::target_path(*a, &self.af, home, &env);
            if !out.contains(&f) {
                out.push(f);
            }
        }
        out
    }

    /// Включить (с согласием `agent_ok` на файлы агента): строки отчёта, состояние для строки
    /// итога и ошибка включения с `--proxy on` (без флага сбой — предупреждение).
    fn apply(&self, home: &Path, agent_ok: bool) -> (Vec<String>, &'static str, Option<CliError>) {
        use super::proxy::{agents, port_and_key};
        let copy = |en, ru| if russian() { ru } else { en };
        if !self.on {
            let why = match self.flag {
                _ if self.already => copy("already enabled", "уже включён"),
                Some(OnOff::Off) => copy("disabled", "не включён"),
                _ => copy(
                    "disabled (server default)",
                    "не включён (умолчание сервера)",
                ),
            };
            return (Vec::new(), why, None);
        }
        let fail = |mut lines: Vec<String>, e: CliError| {
            if self.flag == Some(OnOff::On) {
                return (lines, copy("disabled", "не включён"), Some(e));
            }
            lines.push(localized!(
                russian(),
                "{}memory proxy is off. {}",
                "{}посредник памяти не включён: {}",
                agents::WARN,
                e.msg
            ));
            (lines, copy("disabled", "не включён"), None)
        };
        if let Some(e) = &self.broken {
            return fail(Vec::new(), CliError::config(e.msg.clone()));
        }
        if self.already && self.restale.is_empty() {
            return (Vec::new(), copy("already enabled", "уже включён"), None);
        }
        let mut lines: Vec<String> = self
            .missing
            .iter()
            .map(|a| {
                localized!(
                    russian(),
                    "{} is unavailable on this machine. Proxy disabled.",
                    "{}: не найден на машине — не включён",
                    agents::title(*a)
                )
            })
            .collect();
        if self.todo.is_empty() && self.restale.is_empty() {
            return (lines, copy("disabled", "не включён"), None);
        }
        if !agent_ok {
            let why = if self.already {
                copy(
                    "already enabled (run again with --yes to update proxy addresses)",
                    "уже включён (адреса посредника не обновлены — повторите с --yes)",
                )
            } else {
                copy(
                    "disabled. Run again with --yes",
                    "не включён — повторите с --yes",
                )
            };
            return (lines, why, None);
        }
        match port_and_key(home)
            .and_then(|(port, key)| agents::enable(home, &self.todo, port, &key, false))
        {
            Ok(done) => {
                lines.extend(done.lines);
                // автозапуск и надзиратель — как у `zam proxy enable` (решение контроллера M9.1),
                // если есть включённые агенты
                let p = super::proxy::paths::ProxyPaths::new(home);
                if super::proxy::supervise::any_enabled(&p) {
                    lines.extend(super::proxy::supervise::bring_up(home));
                }
                // только переписаны адреса включённых (M4): агенты подключения — как были;
                // агент с прокси SOCKS не включён (§4.3)
                let state = if self.todo.iter().any(|a| !done.refused.contains(a)) {
                    copy("enabled", "включён")
                } else if self.already {
                    copy("already enabled", "уже включён")
                } else {
                    copy("disabled", "не включён")
                };
                // агент подключения не включён (прокси SOCKS): с `--proxy on` — код 1 после
                // итога, без флага — предупреждение уже в строках **[решение исполнителя M9.1]**
                let err = (!done.refused.is_empty() && self.flag == Some(OnOff::On))
                    .then(|| CliError::new(crate::client::EXIT_CONFIG, String::new()));
                (lines, state, err)
            }
            Err(e) => fail(lines, e),
        }
    }
}

pub struct Opts {
    pub name: Option<String>,
    pub id: Option<String>,
    pub url: Option<String>,
    pub token: Option<String>,
    pub agent: InitAgent,
    pub no_hooks: bool,
    pub no_mcp: bool,
    pub yes: bool,
    pub lang: String,
    /// `None` — режим прежнего блока ([`url::kept_url_to`]).
    pub url_to: Option<UrlTo>,
    /// `None` — режим прежнего подключения ([`kept_block_local`]).
    pub block_to: Option<BlockTo>,
    /// Файлы подключения, не отслеживаемые git, — в `info/exclude` (M7.6 §9.5 п. 2).
    pub exclude_local: bool,
    /// Порог сжатия контекста агента (M8.5 §3 п. 2, [`compact`]); `None` — не трогать.
    pub compact: Option<compact::Compact>,
    /// Не переносить и не выключать встроенную память агентов (M8.7 §7.2).
    pub keep_agent_memory: bool,
    /// Посредник памяти (M9.1 §4.2); `None` — умолчание администратора из `/agent-setup`.
    pub proxy: Option<OnOff>,
}

impl InitAgent {
    /// Имена адаптеров встроенной памяти подключаемых агентов (M8.7 §7.1: агент используется,
    /// если `zam init` его подключает).
    fn memory_ids(self) -> &'static [&'static str] {
        match self {
            InitAgent::Claude => &["claude"],
            InitAgent::Codex => &["codex"],
            InitAgent::Both => &["claude", "codex"],
            InitAgent::Kimi => &["kimi"],
        }
    }
}

/// Без `--block-to`: блок в `CLAUDE.local.md` и не в `CLAUDE.md` — режим `local` (M7.6 §9.5 п. 1).
fn kept_block_local(root: &Path, claude_md: Option<&str>) -> Result<bool, CliError> {
    let has = |t: Option<&str>| t.is_some_and(|t| merge::find_block(t).ok().flatten().is_some());
    Ok(!has(claude_md) && has(read_opt(&root.join(LOCAL_MD))?.as_deref()))
}

/// Текст `CLAUDE.local.md` с блоком (`--block-to local`): строки адреса вне блока уходят — адрес
/// теперь строкой блока (или в домашнем конфиге у `--url-to home`); прочий текст, BOM и CRLF
/// сохраняются.
fn local_block_text(old: Option<&str>, block: &str) -> Result<String, String> {
    let old = old.map(merge::without_url_lines);
    merge::upsert_block(old.as_deref(), block)
}

/// Перенос блока из `CLAUDE.md` (`--block-to local`): план правки файла без блока; в файле
/// ничего не осталось (только BOM и пробелы) — файл удаляется (символическая ссылка — нет).
fn moved_block_plan(path: PathBuf, old: &str) -> Result<Option<Planned>, CliError> {
    let Some(text) =
        merge::remove_block(old).map_err(|e| CliError::config(format!("CLAUDE.md: {e}")))?
    else {
        return Ok(None);
    };
    let link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
    let blank = text
        .strip_prefix(merge::BOM)
        .unwrap_or(&text)
        .trim()
        .is_empty();
    Ok(Some(Planned {
        path,
        remove: blank && !link,
        text: if blank && !link { String::new() } else { text },
        existed: true,
    }))
}

/// Файлы подключения для `--exclude-local` (M7.6 §9.5 п. 2): записываемые этим запуском (кроме
/// удаляемых) и уже существующие файлы подключения выбранного агента; всё в `.zeroaimemory/` —
/// одним каталогом; `skip` — путь, который исключается отдельно (`CLAUDE.local.md` у
/// `--block-to local` и `--url-to local`).
fn local_items(
    root: &Path,
    planned: &[&Planned],
    extra: &[&str],
    o: &Opts,
    skip: Option<&str>,
) -> Vec<url::LocalItem> {
    let norm = |r: String| {
        if r.starts_with(".zeroaimemory/") {
            ".zeroaimemory/".to_string()
        } else {
            r
        }
    };
    let mut items: Vec<url::LocalItem> = Vec::new();
    let mut push = |rel: String, changed: bool| {
        if skip == Some(rel.as_str()) {
            return;
        }
        match items.iter_mut().find(|i| i.rel == rel) {
            Some(i) => i.changed |= changed,
            None => items.push(url::LocalItem { rel, changed }),
        }
    };
    for p in planned.iter().filter(|p| !p.remove) {
        push(norm(rel(root, &p.path)), true);
    }
    // личные настройки, которые запишет выключение встроенной памяти (M8.7 §7.1)
    for e in extra {
        push(e.to_string(), true);
    }
    let (claude, codex, kimi) = (o.agent.claude(), o.agent.codex(), o.agent.kimi());
    let known = [
        (".zeroaimemory", true),
        (".mcp.json", claude && !o.no_mcp),
        (".claude/settings.json", claude && !o.no_hooks),
        (CLAUDE_LOCAL_SETTINGS, claude && !o.keep_agent_memory),
        (LOCAL_MD, claude),
        ("AGENTS.md", o.agent.agents_md().is_some()),
        (".codex/hooks.json", codex && !o.no_hooks),
        (
            ".codex/config.toml",
            codex && (!o.no_mcp || o.compact.is_some()),
        ),
        (KIMI_MCP, kimi && !o.no_mcp),
    ];
    for (f, want) in known {
        if want && std::fs::symlink_metadata(root.join(f)).is_ok() {
            let r = if f == ".zeroaimemory" {
                ".zeroaimemory/".to_string()
            } else {
                f.to_string()
            };
            push(r, false);
        }
    }
    items
}

/// Итог `--exclude-local`: внесённые файлы, предупреждения об отслеживаемых и не исключённых,
/// подсказка про GUID решения у исключённого `.zeroaimemory/`.
fn print_local_exclude(
    root: &Path,
    plan: &url::LocalExclude,
    ok: bool,
    failed: &[String],
    guid: &str,
) {
    let url::LocalExclude::Plan {
        path,
        add,
        done,
        tracked,
    } = plan
    else {
        match plan {
            url::LocalExclude::NotGit => out_line!(
                russian(),
                "No Git repository. No exclusions needed.",
                "не git — исключать нечего"
            ),
            _ => err_line!(
                russian(),
                "Warning: Git did not respond. Verify that Git ignores the connection files.",
                "предупреждение: git не ответил — проверьте, что файлы подключения исключены из git"
            ),
        }
        return;
    };
    let ex = rel(root, path);
    for t in tracked {
        err_line!(
            russian(),
            "Warning: Git tracks {t}. Edits will be included in the repository.",
            "предупреждение: {t} отслеживается git — правка попадёт в репозиторий"
        );
    }
    let added: Vec<&str> = add
        .iter()
        .map(|(r, _)| r.as_str())
        .filter(|r| ok && !failed.iter().any(|f| f == r))
        .collect();
    if !added.is_empty() {
        out_line!(
            russian(),
            "Added to {ex}: {}.",
            "Внесены в {ex}: {}.",
            added.join(", ")
        );
    }
    if !add.is_empty() && !ok {
        let all: Vec<&str> = add.iter().map(|(r, _)| r.as_str()).collect();
        err_line!(
            russian(),
            "Warning: connection files were not added to {ex}: {}. Retry with --yes.",
            "предупреждение: файлы подключения не внесены в {ex}: {} — повторите с --yes",
            all.join(", ")
        );
    }
    for f in failed {
        err_line!(
            russian(),
            "Warning: added {f} to {ex}, but Git still includes it. Check for a ! rule in .gitignore.",
            "предупреждение: строка {f} дописана в {ex}, но git его не исключает (правило «!» в \
             .gitignore?)"
        );
    }
    let dir = ".zeroaimemory/";
    if done.iter().any(|d| d == dir) || added.contains(&dir) {
        out_line!(
            russian(),
            "The repository does not include the solution GUID. In another clone run zam init --id {guid}",
            "GUID решения не в репозитории: в другом клоне — zam init --id {guid}"
        );
    }
}

/// Файл, который надо записать (или удалить).
struct Planned {
    path: PathBuf,
    text: String,
    /// Было ли содержимое до этого.
    existed: bool,
    /// Удалить файл (`CLAUDE.local.md`, где кроме строки адреса ничего не было).
    remove: bool,
}

impl Planned {
    fn new(path: PathBuf, old: Option<&str>, text: String) -> Option<Planned> {
        (old != Some(text.as_str())).then(|| Planned {
            path,
            text,
            existed: old.is_some(),
            remove: false,
        })
    }
}

/// Предел размера читаемых файлов проекта, байт.
const FILE_MAX: u64 = 4 * 1024 * 1024;

pub(crate) fn read_opt(path: &Path) -> Result<Option<String>, CliError> {
    match std::fs::metadata(path) {
        Ok(m) if !m.is_file() => Err(CliError::config(format!("{}: не файл", path.display()))),
        Ok(m) if m.len() > FILE_MAX => Err(CliError::config(format!(
            "{}: файл больше {FILE_MAX} байт",
            path.display()
        ))),
        Ok(_) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|e| CliError::config(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CliError::config(format!("{}: {e}", path.display()))),
    }
}

/// Путь относительно корня для вывода.
pub(crate) fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// Решение: из `solution.toml` корня или новое.
fn solution(root: &Path, o: &Opts) -> Result<(Solution, PathBuf, bool), CliError> {
    let id =
        o.id.as_deref()
            .map(|g| {
                let g = g.trim();
                if target::is_guid(g) {
                    Ok(g.to_ascii_lowercase())
                } else {
                    Err(CliError::input("--id: GUID решения (UUID с дефисами)"))
                }
            })
            .transpose()?;
    let name = o
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from);
    if let Some(n) = &name
        && (n.chars().count() > zam_core::SOLUTION_NAME_MAX_CHARS
            || n.chars().any(char::is_control))
    {
        return Err(CliError::input(format!(
            "--name: до {} символов, без управляющих",
            zam_core::SOLUTION_NAME_MAX_CHARS
        )));
    }
    let existing = [
        root.join(".zeroaimemory").join("solution.toml"),
        root.join("solution.toml"),
    ]
    .into_iter()
    .find(|p| p.is_file());
    if let Some(path) = existing {
        let s = target::load_solution(&path)?;
        if let Some(g) = &id
            && *g != s.id
        {
            return Err(CliError::config(format!(
                "{}: решение {} уже задано, а --id {g} — другое (удалите файл, чтобы сменить решение)",
                path.display(),
                s.id
            )));
        }
        if let Some(n) = &name
            && *n != s.name
        {
            err_line!(
                russian(),
                "Using the solution name from {} (“{}”). Use zam solution rename to change it.",
                "имя решения берётся из {} («{}»); переименование — zam solution rename",
                path.display(),
                s.name
            );
        }
        return Ok((s, path, false));
    }
    let dir_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or("Solution")
        .to_string();
    let s = Solution {
        id: id.unwrap_or_else(|| zam_core::SolutionGuid::new_v7().to_string()),
        name: name.unwrap_or(dir_name),
    };
    Ok((s, root.join(".zeroaimemory").join("solution.toml"), true))
}

/// `GET /agent-setup` для агента сервера (`claude` | `codex`).
fn agent_setup(c: &Client, agent: &str, s: &Solution, o: &Opts) -> Result<Value, CliError> {
    let flag = |b: bool| if b { "true" } else { "false" };
    let q = [
        ("agent", agent),
        ("solution", s.id.as_str()),
        ("name", s.name.as_str()),
        ("mcp", flag(!o.no_mcp)),
        ("hooks", flag(!o.no_hooks)),
        ("lang", o.lang.as_str()),
    ];
    read_json(
        c.get("/agent-setup", &q)
            .map_err(|e| e.context("GET /agent-setup"))?,
    )
}

/// Слияние JSON-файла настроек: битый JSON — ошибка без записи. BOM и CRLF файла
/// сохраняются (fix round 1, I-1).
fn merge_json(
    root: &Path,
    path: PathBuf,
    f: impl FnOnce(&mut J) -> Result<(), String>,
) -> Result<Option<Planned>, CliError> {
    merge_json_bom(root, path, true, f)
}

/// [`merge_json`]; `keep_bom = false` — BOM файла снимается (`.kimi-code/mcp.json`, M8: UTF-8 без
/// BOM — агенты на Windows бывают к нему нетерпимы).
fn merge_json_bom(
    root: &Path,
    path: PathBuf,
    keep_bom: bool,
    f: impl FnOnce(&mut J) -> Result<(), String>,
) -> Result<Option<Planned>, CliError> {
    let old = read_opt(&path)?;
    let text = merge::json_text(old.as_deref(), keep_bom, f).map_err(|e| match e {
        merge::MergeError::Parse(e) => CliError::config(format!(
            "{}: некорректный JSON ({e}) — исправьте файл, zam init его не перезаписывает",
            rel(root, &path)
        )),
        merge::MergeError::Apply(e) => CliError::config(format!("{}: {e}", rel(root, &path))),
    })?;
    Ok(Planned::new(path, old.as_deref(), text))
}

/// MCP Kimi Code в проекте (M8).
const KIMI_MCP: &str = ".kimi-code/mcp.json";
/// Личные настройки Claude Code в проекте: выключение встроенной памяти (M8.7 §7.1).
const CLAUDE_LOCAL_SETTINGS: &str = ".claude/settings.local.json";

/// Правка пользовательского `config.toml` Kimi Code (M8, [`kimi`]): путь, прежний текст, наши
/// записи хуков (`--no-hooks` — нет) и порог сжатия (M8.5, `--compact`; нет — не трогать) с
/// моделью `default_model`. Хуки и порог подтверждаются отдельно ([`KimiConfig::text`]).
struct KimiConfig {
    path: PathBuf,
    old: Option<String>,
    hooks: Option<Vec<kimi::Hook>>,
    compact: Option<u64>,
    alias: Option<String>,
}

impl KimiConfig {
    /// Новый текст файла: хуки — при `hooks`, порог — при `compact` (что не подтверждено — как
    /// было).
    fn text(&self, hooks: bool, compact: bool) -> Result<String, CliError> {
        let fail = |e: String| CliError::config(format!("{}: {e}", self.path.display()));
        let mut text = self.old.clone().unwrap_or_default();
        if let Some(h) = self.hooks.as_ref().filter(|_| hooks) {
            text = kimi::merge(self.old.as_deref(), h).map_err(fail)?;
        }
        if let Some(n) = self.compact.filter(|_| compact) {
            let base = (self.old.is_some() || !text.is_empty()).then_some(text.as_str());
            text = compact::kimi_merge(base, n).map_err(fail)?.0;
        }
        Ok(text)
    }

    /// Меняет ли файл подтверждённое.
    fn changes(&self, hooks: bool, compact: bool) -> bool {
        self.text(hooks, compact).is_ok_and(|t| {
            self.old.as_deref() != Some(t.as_str()) && !(self.old.is_none() && t.is_empty())
        })
    }

    fn existed(&self) -> bool {
        self.old.is_some()
    }
}

/// План пользовательского `config.toml` Kimi Code: фрагмент сервера `kimi_config` (хуки; `None`
/// — `--no-hooks`) и порог сжатия `compact` (M8.5) в корне данных Kimi ([`hook::kimi_home`]);
/// нечего менять — `None`. Битый файл, фрагмент или нет модели `default_model` — ошибка до любой
/// записи.
fn kimi_config_plan(
    home: &Path,
    setup: Option<&Value>,
    compact: Option<u64>,
) -> Result<Option<KimiConfig>, CliError> {
    if setup.is_none() && compact.is_none() {
        return Ok(None);
    }
    let path = hook::kimi_home(home).join("config.toml");
    let old = read_opt(&path)?;
    let hooks = match setup {
        Some(v) => {
            let frag = v["kimi_config"]
                .as_str()
                .ok_or_else(|| CliError::config("в ответе /agent-setup нет kimi_config"))?;
            let mut hooks = kimi::parse_fragment(frag).map_err(CliError::config)?;
            // сроки — не ниже таблицы клиента (M8.7: старый сервер)
            kimi::floor_timeouts(&mut hooks, old.as_deref());
            Some(hooks)
        }
        None => None,
    };
    let alias = match compact {
        Some(n) => Some(
            compact::kimi_merge(old.as_deref(), n)
                .map_err(|e| CliError::config(format!("{}: {e}", path.display())))?
                .1,
        ),
        None => None,
    };
    let cfg = KimiConfig {
        path,
        old,
        hooks,
        compact,
        alias,
    };
    // всё разбирается до записи: ошибка слияния — сейчас, а не после регистрации
    cfg.text(true, true)?;
    Ok(Some(cfg))
}

/// Метка временных файлов `zam init`: `.<имя>.zam-init.<pid>.<нс>.tmp`.
const TMP_MARK: &str = ".zam-init.";

/// Куда на самом деле пишется файл проекта `path` (fix round 4, F1, F3): путь разрешается
/// через ближайшего существующего предка (`canonicalize` — сам файл, если он есть; иначе его
/// каталог) и сверяется с каноническим корнем проекта. Симлинк (файл или каталог по пути)
/// с целью вне корня — отказ: в чужом репозитории `AGENTS.md → ~/.bashrc` иначе дописал бы
/// блок в `~/.bashrc`; `--yes` это не подтверждает. Висячий симлинк (`canonicalize` не
/// срабатывает) — тоже отказ, а не замена ссылки обычным файлом. Ссылки внутри проекта
/// (`AGENTS.md → CLAUDE.md`) пишут свою цель.
pub(crate) fn resolve_in_root(root: &Path, path: &Path) -> Result<PathBuf, CliError> {
    let name = rel(root, path);
    let croot = std::fs::canonicalize(root)
        .map_err(|e| CliError::config(format!("корень проекта {}: {e}", root.display())))?;
    let mut base = path;
    let target = loop {
        if std::fs::symlink_metadata(base).is_ok() {
            let rest = path.strip_prefix(base).unwrap_or(Path::new(""));
            match std::fs::canonicalize(base) {
                Ok(c) if rest.as_os_str().is_empty() => break c,
                Ok(c) => break c.join(rest),
                Err(e) => {
                    let link = std::fs::read_link(base)
                        .map(|t| format!(" → {}", t.display()))
                        .unwrap_or_default();
                    return Err(CliError::config(format!(
                        "{name}: висячая символическая ссылка {}{link} ({e}) — zam init её не \
                         заменяет; исправьте или удалите ссылку",
                        rel(root, base)
                    )));
                }
            }
        }
        match base.parent() {
            Some(p) if !p.as_os_str().is_empty() => base = p,
            _ => return Ok(path.to_path_buf()),
        }
    };
    if !target.starts_with(&croot) {
        return Err(CliError::config(format!(
            "{name}: символическая ссылка ведёт за пределы проекта ({}) — zam init пишет только \
             внутри корня проекта; замените ссылку обычным файлом или удалите её",
            target.display()
        )));
    }
    Ok(target)
}

/// Переход с `--url-to local` (`--url-to home|block`): строки адреса уходят из `CLAUDE.local.md`
/// (`path`, текст `old`). `Ok((план, удалён))`: свой текст остаётся, файл только со строкой
/// адреса удаляется; символическая ссылка не удаляется — в её цель внутри проекта пишется текст
/// без строк. `Err(причина)` — строку оставить с предупреждением, не роняя `zam init`: в блоке
/// нет строки адреса (`lost` — адрес потерялся бы) или ссылка ведёт за пределы проекта (ревью
/// задачи 10, круг 2, N1, N2). Висячая ссылка сюда не доходит: `read_opt` читает её как
/// отсутствующий файл, строки адреса в нём нет.
fn drop_local_url(
    root: &Path,
    path: PathBuf,
    old: &str,
    lost: bool,
) -> Result<(Planned, bool), String> {
    if lost {
        return Err(
            "в блоке нет строки ZeroAIMemoryUrl= (свой шаблон администратора) — без неё zam и \
             хуки потеряли бы адрес сервера"
                .into(),
        );
    }
    let link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
    if link {
        resolve_in_root(root, &path).map_err(|e| {
            format!(
                "{} — уберите строку сами: она важнее домашнего конфига и блока",
                e.msg
            )
        })?;
    }
    let (text, remove) = match merge::drop_url_lines(old) {
        Some(text) => (text, false),
        None if link => (merge::without_url_lines(old), false),
        None => (String::new(), true),
    };
    Ok((
        Planned {
            path,
            text,
            existed: true,
            remove,
        },
        remove,
    ))
}

/// Запись файла проекта (fix round 1, M-5; fix round 3, N-3): `target` — уже разрешённый
/// [`resolve_in_root`] путь, так что ссылка остаётся ссылкой; временный файл в каталоге цели —
/// только новый и с правами прежнего с самого создания (`zam_core::fsx::write_new_like`; M8.9,
/// волна правок стыков, W3), затем rename (`zam_core::fsx::rename_over`: файл «только для
/// чтения» заменяется и на Windows; 3 попытки через 50 мс: на Windows файл бывает занят
/// антивирусом или редактором); не удалось — запись поверх обычного файла или на пустое место.
/// Поверх ссылки (висячей, на каталог) и каталога — нет, ошибка замены: `std::fs::write` прошёл
/// бы по ссылке и создал файл в её цели (M8.10 проверка 3, G3). Ею же пишет журнал изменений
/// `zam changes flush --write` (M8.5).
pub(crate) fn write_project_file(target: &Path, bytes: &[u8]) -> Result<(), CliError> {
    let fail = |e: std::io::Error| CliError::config(format!("запись {}: {e}", target.display()));
    let dir = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(fail)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = dir.join(format!(
        ".{name}{TMP_MARK}{}.{nanos}.tmp",
        std::process::id()
    ));
    let meta = std::fs::metadata(target).ok().filter(|m| m.is_file());
    zam_core::fsx::write_new_like(&tmp, bytes, meta.as_ref()).map_err(fail)?;
    let mut last = std::io::Error::other("замена не выполнена");
    for attempt in 0..3 {
        match zam_core::fsx::rename_over(&tmp, target) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let _ = std::fs::remove_file(&tmp);
    write_fallback(target, bytes, last)
}

/// Запасная запись после неудачного rename: только поверх обычного файла или на пустое место.
fn write_fallback(target: &Path, bytes: &[u8], last: std::io::Error) -> Result<(), CliError> {
    let fail = |e: std::io::Error| CliError::config(format!("запись {}: {e}", target.display()));
    if std::fs::symlink_metadata(target).is_ok_and(|m| !m.file_type().is_file()) {
        return Err(fail(last));
    }
    std::fs::write(target, bytes).map_err(fail)
}

/// Убирает временные файлы прерванных запусков `zam init` (`.*.zam-init.*.tmp`) в каталоге
/// (fix round 3, N-4).
fn remove_stale_tmp(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name();
        let Some(n) = n.to_str() else { continue };
        if n.starts_with('.') && n.contains(TMP_MARK) && n.ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn ask(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(
        line.trim().to_lowercase().as_str(),
        "y" | "yes" | "д" | "да"
    )
}

pub fn run(o: Opts) -> Result<(), CliError> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let home = home_dir();
    let flags = Flags {
        url: o.url.clone(),
        token: o.token.clone(),
    };
    let r = locate::resolve(&flags, &zam_env(), &cwd, &home).map_err(CliError::config)?;
    let url = r.url.ok_or_else(|| {
        CliError::config(
            "не задан адрес сервера: zam init --url http://<сервер>:7700 --token <токен>",
        )
    })?;
    locate::check_url(&url.value).map_err(CliError::config)?;
    let elsewhere = r.other_server_keys;
    let token = r
        .token
        .ok_or_else(|| missing_token(&url.value, elsewhere))?;
    let root = hook::project_root(&cwd, &home);
    if root == home {
        return Err(CliError::config(
            "zam init запускается в каталоге проекта, а не в домашнем",
        ));
    }
    if o.block_to == Some(BlockTo::Local)
        && let Some(a) = o.agent.agents_md()
    {
        return Err(CliError::config(format!(
            "{a} не читает CLAUDE.local.md: блок для {a} — только в AGENTS.md"
        )));
    }
    let (sol, sol_path, sol_new) = solution(&root, &o)?;
    let client = Client::new(&url.value, &token.value, Some(sol.id.clone()));

    // режим блока (M7.6 §9.5 п. 1): флаг или прежнее подключение (блок в CLAUDE.local.md и не в
    // CLAUDE.md); у Codex блок — только в AGENTS.md
    let claude_md = root.join("CLAUDE.md");
    let claude_old = if o.agent.claude() {
        read_opt(&claude_md)?
    } else {
        None
    };
    let block_local = o.agent.claude()
        && match o.block_to {
            Some(b) => b == BlockTo::Local,
            None => kept_block_local(&root, claude_old.as_deref())?,
        };
    let claude_file = if block_local { LOCAL_MD } else { "CLAUDE.md" };

    // 1. фрагменты сервера (только чтение)
    let agents: Vec<(&str, &str)> = match o.agent {
        InitAgent::Claude => vec![("claude", claude_file)],
        InitAgent::Codex => vec![("codex", "AGENTS.md")],
        InitAgent::Both => vec![("claude", claude_file), ("codex", "AGENTS.md")],
        InitAgent::Kimi => vec![("kimi", "AGENTS.md")],
    };
    let mut setups = Vec::new();
    for (agent, file) in agents {
        setups.push((agent, file, agent_setup(&client, agent, &sol, &o)?));
    }

    // 2. план файлов: всё разбирается и проверяется до регистрации и первой записи (M-5)
    let mut plan: Vec<Planned> = Vec::new();
    if sol_new {
        plan.extend(Planned::new(
            sol_path.clone(),
            None,
            format!(
                "agent_solution_id = \"{}\"\nname = {}\n",
                sol.id,
                toml_str(&sol.name)
            ),
        ));
    }
    let gi = root.join(".zeroaimemory").join(".gitignore");
    let old = read_opt(&gi)?;
    plan.extend(Planned::new(
        gi,
        old.as_deref(),
        merge::gitignore(old.as_deref()),
    ));
    // временные файлы прерванных запусков (N-4); каталог-симлинк не обходится — он может
    // вести за пределы проекта (F1)
    remove_stale_tmp(&root);
    for d in [
        root.join(".zeroaimemory"),
        root.join(".claude"),
        root.join(".codex"),
        root.join(".kimi-code"),
    ] {
        if std::fs::symlink_metadata(&d).is_ok_and(|m| !m.file_type().is_symlink()) {
            remove_stale_tmp(&d);
        }
    }
    // режим адреса (M6.6 §10.1): флаг или прежний блок; адреса — клиента и подставленный
    // сервером в блок (`url` ответа /agent-setup, `server.public_url`)
    let olds = setups
        .iter()
        .map(|(_, file, _)| read_opt(&root.join(file)))
        .collect::<Result<Vec<_>, _>>()?;
    let urls = url::urls_of(&url.value, setups.iter().map(|(_, _, v)| v));
    // режим — по первому блоку: сначала файлы, которые коммитятся (AGENTS.md), затем переносимый
    // из CLAUDE.md блок, последним — блок в CLAUDE.local.md (строка адреса в нём есть всегда,
    // кроме --url-to home: по нему одному AGENTS.md получил бы адрес)
    let mut mode_olds: Vec<Option<String>> = setups
        .iter()
        .zip(&olds)
        .filter(|((_, file, _), _)| *file != LOCAL_MD)
        .map(|(_, old)| old.clone())
        .collect();
    if block_local {
        mode_olds.push(claude_old.clone());
        mode_olds.extend(
            setups
                .iter()
                .zip(&olds)
                .filter(|((_, file, _), _)| *file == LOCAL_MD)
                .map(|(_, old)| old.clone()),
        );
    }
    let url_to = match o.url_to {
        Some(m) => m,
        None => url::kept_url_to(&mode_olds, &urls, &root)?,
    };
    let mut ur = url::UrlReport::new(url_to, o.agent.agents_md());
    ur.block_local = block_local;
    // токен прежнего блока (v1) того файла, где блок заменяется (I-6); у `both` — из любого
    // из двух, разные — предупреждение, берётся из первого (N-6)
    let mut migrated: Option<(String, &str)> = None;
    let mut differs: Option<&str> = None;
    // `block`: у всех итоговых блоков есть строка адреса (её находит `zam`)
    let mut block_has_url = true;
    for ((_, file, v), old) in setups.iter().zip(&olds) {
        let block = v["block"]
            .as_str()
            .ok_or_else(|| CliError::config("в ответе /agent-setup нет block"))?;
        // блок в CLAUDE.local.md (`--block-to local`): адрес — строкой блока в том же
        // исключённом файле, кроме `--url-to home`
        let local_file = *file == LOCAL_MD;
        let block = match url_to {
            UrlTo::Block | UrlTo::Local if local_file => block.to_string(),
            UrlTo::Block => {
                block_has_url &= !merge::cut_url_lines(block).1.is_empty();
                block.to_string()
            }
            UrlTo::Home if local_file => url::block_without_url(file, block, &urls)?,
            UrlTo::Home | UrlTo::Local => {
                // своя строка адреса вне блока — текст пользователя: не вырезается, а
                // предупреждение (файл коммитится)
                if old.as_deref().and_then(locate::outside_url).is_some() {
                    ur.outside.push(file.to_string());
                }
                url::block_without_url(file, block, &urls)?
            }
        };
        if let Some(t) = old.as_deref().and_then(locate::block_token) {
            match &migrated {
                None => migrated = Some((t, *file)),
                Some((first, _)) if *first != t => differs = Some(*file),
                Some(_) => {}
            }
        }
        let text = if local_file {
            local_block_text(old.as_deref(), &block)
        } else {
            merge::upsert_block(old.as_deref(), &block)
        }
        .map_err(|e| CliError::config(format!("{file}: {e}")))?;
        plan.extend(Planned::new(root.join(file), old.as_deref(), text));
    }
    // перенос блока из CLAUDE.md (M7.6 §9.5 п. 1): токен прежнего блока v1 — как у заменяемого
    if block_local && let Some(old) = claude_old.as_deref() {
        if let Some(t) = locate::block_token(old) {
            match &migrated {
                None => migrated = Some((t, "CLAUDE.md")),
                Some((first, _)) if *first != t => differs = Some("CLAUDE.md"),
                Some(_) => {}
            }
        }
        if let Some(p) = moved_block_plan(claude_md.clone(), old)? {
            ur.moved = true;
            plan.push(p);
        }
    }
    // адрес вне блока: home — домашний конфиг (другой адрес там — отказ), local —
    // CLAUDE.local.md и его исключение из git; block — проверка, что файл не уйдёт в git
    let local_path = root.join(LOCAL_MD);
    // токен — в домашний конфиг ключом своего адреса `[servers."<адрес>"]` (не в файлы проекта,
    // M7 §4.4): `--token` заменяет другой токен этого адреса с предупреждением, перенесённый из
    // блока v1 — нет; токены других адресов не трогаются
    let forced = token.source == Source::Flag;
    let candidate = if forced {
        Some(token.value.clone())
    } else {
        migrated.as_ref().map(|(t, _)| t.clone())
    };
    // токен адреса после запуска: записываемый или найденный
    let addr_token = candidate.as_deref().unwrap_or(&token.value);
    let mut home_url = locate::HomeUrlPlan::Unchanged;
    match url_to {
        UrlTo::Block => {
            // CLAUDE.local.md с блоком исключается ниже — его не проверять
            ur.tracked = setups
                .iter()
                .filter(|(_, file, _)| {
                    *file != LOCAL_MD && url::git_ignored(&root, file) == Some(false)
                })
                .map(|(_, file, _)| file.to_string())
                .collect();
        }
        // ключ без адреса рядом с `url` стал бы ключом этого адреса: сверка с токеном, который
        // пишется или найден для адреса
        UrlTo::Home => home_url = url::plan_home(&home, &url.value, addr_token)?,
        // блок в CLAUDE.local.md уже несёт строку адреса
        UrlTo::Local if block_local => {}
        UrlTo::Local => {
            let old = read_opt(&local_path)?;
            let text = merge::set_url_line(old.as_deref(), &url.value);
            plan.extend(Planned::new(local_path.clone(), old.as_deref(), text));
            ur.exclude = url::plan_exclude(&root, false)?;
        }
    }
    // блок в CLAUDE.local.md — исключение тем же путём, что у `--url-to local` (M7.6 §9.5 п. 1)
    if block_local {
        ur.exclude = url::plan_exclude(&root, true)?;
    }
    // переход с local (`--url-to home|block`): строки адреса уходят из CLAUDE.local.md — она
    // важнее домашнего конфига и блока, а повтор без флага выбрал бы по ней local; у блока в
    // CLAUDE.local.md строки адреса вне блока уже убраны
    if !block_local
        && o.url_to.is_some_and(|m| m != UrlTo::Local)
        && let Some(old) = read_opt(&local_path)?
        && !merge::url_values(&old).is_empty()
    {
        let lost = url_to == UrlTo::Block && !block_has_url;
        match drop_local_url(&root, local_path, &old, lost) {
            Ok((p, removed)) => {
                plan.push(p);
                ur.local_dropped = Some(removed);
            }
            Err(why) => ur.local_kept = Some(why),
        }
    }
    let mut agent_plan: Vec<Planned> = Vec::new();
    // хуки Kimi Code — в пользовательский config.toml, не в файлы проекта (M8); порог сжатия
    // Kimi — туда же (M8.5)
    let mut kimi_cfg: Option<KimiConfig> = None;
    // MCP памяти Codex уже в `config.toml` уровня пользователя — в проект не пишется (M8.10 §17.4)
    let mut codex_mcp_user = false;
    // `.codex/config.toml` проекта не TOML (или `mcp_servers` не таблица) — MCP Codex пропущен с
    // предупреждением, остальное подключение идёт (правка рецензии T13а, Minor A4)
    let mut codex_mcp_skip: Option<String> = None;
    // порог сжатия (M8.5 §3 п. 2): без флага — не трогать
    let compact_tokens = o.compact.map(compact::Compact::tokens);
    let mut codex_prompt_custom = false;
    for (agent, _, v) in &setups {
        let frag = |key: &str| -> Result<Option<J>, CliError> {
            if o.no_hooks {
                return Ok(None);
            }
            let f = J::from(&v[key]);
            if f == J::Null {
                return Err(CliError::config(format!("в ответе /agent-setup нет {key}")));
            }
            Ok(Some(f))
        };
        match *agent {
            "claude" => {
                let hooks = frag("claude_settings")?;
                if hooks.is_none() && compact_tokens.is_none() {
                    continue;
                }
                let path = root.join(".claude").join("settings.json");
                agent_plan.extend(merge_json(&root, path, |j| {
                    if let Some(f) = &hooks {
                        let f = merge::floor_timeouts(f, j, HookAgent::Claude);
                        merge::merge_hooks(j, &f)?;
                    }
                    if let Some(n) = compact_tokens {
                        compact::set_claude(j, n)?;
                    }
                    Ok(())
                })?);
            }
            "kimi" => {
                let setup = (!o.no_hooks).then_some(v);
                kimi_cfg = kimi_config_plan(&home, setup, compact_tokens)?;
            }
            _ => {
                if let Some(f) = frag("codex_hooks")? {
                    let path = root.join(".codex").join("hooks.json");
                    agent_plan.extend(merge_json(&root, path, |j| {
                        let f = merge::floor_timeouts(&f, j, HookAgent::Codex);
                        merge::merge_hooks(j, &f)
                    })?);
                }
                // `.codex/config.toml` проекта — одна запись плана (M8.10 §17.4): порог сжатия
                // (`--compact`), затем MCP памяти по полученному тексту — две записи на один
                // файл затёрли бы друг друга
                codex_mcp_user =
                    !o.no_mcp && codex_mcp::in_user_config(&codex_mcp::codex_home(&home));
                let mcp = !o.no_mcp && !codex_mcp_user;
                if compact_tokens.is_some() || mcp {
                    let path = root.join(".codex").join("config.toml");
                    let old = read_opt(&path)?;
                    let err = |e: String| CliError::config(format!("{}: {e}", rel(&root, &path)));
                    let mut text = old.clone();
                    codex_prompt_custom = compact::codex_prompt_custom(text.as_deref());
                    if let Some(n) = compact_tokens {
                        let prompt = compact::codex_prompt(&o.lang);
                        text = Some(compact::codex_merge(text.as_deref(), n, prompt).map_err(err)?);
                    }
                    if mcp {
                        match codex_mcp::merge(text.as_deref()) {
                            Ok(Some(t)) => text = Some(t),
                            Ok(None) => {}
                            Err(e) => codex_mcp_skip = Some(format!("{}: {e}", rel(&root, &path))),
                        }
                    }
                    if let Some(t) = text {
                        agent_plan.extend(Planned::new(path, old.as_deref(), t));
                    }
                }
            }
        }
    }
    // `.mcp.json` читает Claude Code; Codex берёт MCP из своего config.toml (M-6); Kimi Code —
    // `.kimi-code/mcp.json` проекта (M8)
    let claude = o.agent.claude();
    let codex = o.agent.codex();
    if !o.no_mcp && claude {
        let frag = J::from(&setups[0].2["mcp_json"]);
        agent_plan.extend(merge_json(&root, root.join(".mcp.json"), |j| {
            merge::merge_mcp(j, &frag)
        })?);
    }
    if !o.no_mcp && o.agent.kimi() {
        let frag = J::from(&setups[0].2["kimi_mcp_json"]);
        if frag == J::Null {
            return Err(CliError::config("в ответе /agent-setup нет kimi_mcp_json"));
        }
        agent_plan.extend(merge_json_bom(&root, root.join(KIMI_MCP), false, |j| {
            merge::merge_mcp(j, &frag)
        })?);
    }
    // хуки Kimi — под общим подтверждением файлов агента, порог Kimi — своим (M8.5)
    let kimi_write = kimi_cfg.as_ref().filter(|k| k.changes(true, false));
    // встроенная память агентов (M8.7 §7): какие файлы проекта изменит выключение — под общим
    // подтверждением файлов агента; сами перенос и выключение — после записи хуков
    let memory = (!o.keep_agent_memory).then(|| memory::Plan::new(&root, &home, o.agent));
    let memory_files: Vec<&str> = memory.as_ref().map_or(Vec::new(), |m| m.files());
    // посредник памяти (M9.1 §4.2): флаг или умолчание администратора из `/agent-setup`
    let proxy_default = setups
        .iter()
        .any(|(_, _, v)| v["proxy"]["default_enabled"].as_bool() == Some(true));
    let proxy_init = ProxyInit::new(&home, o.agent, o.proxy, proxy_default);
    let proxy_files = proxy_init.files(&home);
    // файлы подключения в info/exclude (M7.6 §9.5 п. 2): только чтение git, до любой записи
    let local_ex = o.exclude_local.then(|| {
        let skip = (block_local || url_to == UrlTo::Local).then_some(LOCAL_MD);
        let planned: Vec<&Planned> = plan.iter().chain(agent_plan.iter()).collect();
        let personal = memory.as_ref().map_or(Vec::new(), |m| m.personal_files());
        url::plan_local_exclude(&root, &local_items(&root, &planned, &personal, &o, skip))
    });
    // `url` верхнего уровня (адрес для каталогов без своего): block — если его нет, home — этот,
    // local — не трогается
    let top = match url_to {
        UrlTo::Block => locate::TopUrl::IfAbsent,
        UrlTo::Home => locate::TopUrl::Set,
        UrlTo::Local => locate::TopUrl::Keep,
    };
    // block: проект и хуки берут адрес из строки `ZeroAIMemoryUrl=` блока (`server.public_url` или
    // `Host` запроса) и ищут токен по нему — он пишется и под адресами блока, отличными от
    // `--url`, где токена ещё нет (финальное ревью M7.1, I-3); другой токен под адресом блока не
    // заменяется и с `--token` — адрес назвал сервер (N-1), только предупреждение
    let aliases: Vec<String> = if url_to == UrlTo::Block {
        let key = locate::normalize_url(&url.value);
        let mut a: Vec<String> = urls
            .iter()
            .map(|u| locate::normalize_url(u))
            .filter(|u| *u != key)
            .collect();
        a.sort_unstable();
        a.dedup();
        a
    } else {
        Vec::new()
    };
    let alias_state = if aliases.is_empty() {
        locate::AliasTokens::default()
    } else {
        locate::alias_tokens(&home, &url.value, &aliases, addr_token).map_err(CliError::config)?
    };
    let home_plan = match &candidate {
        Some(t) => locate::plan_home_aliases(&home, &url.value, &aliases, t, forced, top)
            .map_err(CliError::config)?,
        // токен адреса из домашнего конфига: дописать его и под адресом блока (без `url`
        // верхнего уровня — его этот запуск не задавал); токен окружения и файла проекта в
        // домашний конфиг не переносится
        None if !aliases.is_empty()
            && matches!(token.source, Source::Home(_) | Source::HomeServer(..)) =>
        {
            locate::plan_home_aliases(
                &home,
                &url.value,
                &aliases,
                &token.value,
                false,
                locate::TopUrl::Keep,
            )
            .map_err(CliError::config)?
        }
        None => locate::HomePlan::Unchanged,
    };
    // ключ без адреса, который после запуска остаётся и не используется, — предупреждение и без
    // записи токена (M7 §4.4): у записи — из плана, иначе — из файла
    let unbound_left = match &home_plan {
        locate::HomePlan::Write { unbound_left, .. } => unbound_left.clone(),
        _ => locate::unused_unbound_token(&home, addr_token).map_err(CliError::config)?,
    };
    // одна запись домашнего конфига: план токена (у `--url-to home` — с адресом) или только адрес
    let home_write = match (&home_plan, &home_url) {
        (locate::HomePlan::Write { path, text, .. }, _)
        | (_, locate::HomeUrlPlan::Write { path, text }) => Some((path, text)),
        _ => None,
    };

    // куда пишется каждый файл: симлинк вне корня или висячий — отказ до любой записи и
    // регистрации, `--yes` его не снимает (fix round 4, F1, F3)
    let mut targets = std::collections::HashMap::new();
    for p in plan.iter().chain(agent_plan.iter()) {
        targets.insert(p.path.clone(), resolve_in_root(&root, &p.path)?);
    }

    // 3. регистрация решения — после проверки всех файлов
    let reg = client
        .post_json(
            "/solutions",
            &serde_json::json!({ "agent_solution_id": sol.id, "name": sol.name }),
        )
        .map_err(|e| e.context("регистрация решения"))?;
    let pending = reg.status().as_u16() == 202;

    // 4. подтверждение для файлов агента
    let agent_ok = (agent_plan.is_empty()
        && kimi_write.is_none()
        && memory_files.is_empty()
        && proxy_files.is_empty())
        || o.yes
        || {
            out_line!(
                russian(),
                "The following agent files will change. Existing hooks and servers will be kept.",
                "Будут изменены файлы агента (чужие хуки и серверы сохраняются):"
            );
            for p in &agent_plan {
                println!("  {}", rel(&root, &p.path));
            }
            if let Some(k) = kimi_write {
                out_line!(
                    russian(),
                    "  {} (Kimi Code hooks apply to all your projects)",
                    "  {} (хуки Kimi Code — общие для всех проектов пользователя)",
                    k.path.display()
                );
            }
            if let Some(m) = &memory {
                for l in m.ask_lines() {
                    println!("  {l}");
                }
            }
            for f in &proxy_files {
                out_line!(
                    russian(),
                    "  {} (sets the model API address to the zam memory proxy for all your projects)",
                    "  {} (адрес API модели — посредник памяти zam; файл общий для всех проектов \
                     пользователя)",
                    f.display()
                );
            }
            ask(if russian() {
                "Записать?"
            } else {
                "Save changes?"
            })
        };
    // порог сжатия Kimi Code (M8.5): пользовательский config.toml общий для всех проектов —
    // только с явным согласием (`--yes` или ответ на вопрос)
    let kimi_compact = kimi_cfg.as_ref().filter(|k| {
        k.compact.is_some() && k.text(agent_ok, true).ok() != k.text(agent_ok, false).ok()
    });
    let kimi_compact_ok = match kimi_compact {
        Some(k) => {
            o.yes
                || ask(&localized!(
                    russian(),
                    "Set the Kimi Code compression threshold {} = {} for model {} in {}? This file applies to all your projects. A backup will be saved as config.toml.bak-zam.",
                    "Порог сжатия Kimi Code — {} = {} у модели {} в {} (файл общий для всех \
                     проектов пользователя, копия — config.toml.bak-zam). Записать?",
                    compact::KIMI_KEY,
                    k.compact.unwrap_or_default(),
                    k.alias.as_deref().unwrap_or("?"),
                    k.path.display()
                ))
        }
        None => false,
    };
    // исключение CLAUDE.local.md из git — тоже с подтверждением (или `--yes`); уже дописанная
    // строка, которую перекрывает правило `!` (`Ineffective`), — без вопроса и записи, итог
    // предупредит; файл в индексе git сюда не доходит — `plan_exclude` отказывает раньше
    ur.exclude_ok = match &ur.exclude {
        url::Exclude::Add { path, .. } => {
            o.yes
                || ask(&localized!(
                    russian(),
                    "Add {LOCAL_MD} to {} so Git will ignore {}?",
                    "Внести {LOCAL_MD} в {} ({} не попадёт в git)?",
                    rel(&root, path),
                    if block_local {
                        "блок с адресом сервера"
                    } else {
                        "адрес сервера"
                    }
                ))
        }
        _ => false,
    };
    let local_ok = match &local_ex {
        Some(url::LocalExclude::Plan { path, add, .. }) if !add.is_empty() => {
            let list: Vec<&str> = add.iter().map(|(r, _)| r.as_str()).collect();
            o.yes
                || ask(&localized!(
                    russian(),
                    "Add connection files to {}: {}?",
                    "Внести файлы подключения в {}: {}?",
                    rel(&root, path),
                    list.join(", ")
                ))
        }
        _ => false,
    };

    // запись: исключение — раньше CLAUDE.local.md с адресом (обрыв между ними не оставит его
    // вне исключения), затем повторная проверка git; файлы подключения — следом, текст
    // info/exclude перечитывается
    ur.excluded = url::apply_exclude(&root, &ur.exclude, ur.exclude_ok)?;
    let not_excluded = match (&local_ex, local_ok) {
        (Some(plan), true) => url::apply_local_exclude(&root, plan)?,
        _ => Vec::new(),
    };
    let mut report = Vec::new();
    let skipped = !agent_ok;
    let all = plan
        .into_iter()
        .chain(agent_plan.into_iter().filter(|_| agent_ok));
    for p in all {
        let target = &targets[&p.path];
        let verb = if p.remove {
            // удаляется сам путь, а не разрешённая цель (у ссылки удаление не планируется)
            std::fs::remove_file(&p.path)
                .map_err(|e| CliError::config(format!("удаление {}: {e}", p.path.display())))?;
            "удалён  "
        } else {
            write_project_file(target, p.text.as_bytes())?;
            if p.existed {
                "обновлён"
            } else {
                "создан  "
            }
        };
        report.push(format!("{verb} {}", rel(&root, &p.path)));
    }
    if let Some((path, text)) = home_write {
        hook::cache::write_atomic(path, text.as_bytes())
            .map_err(|e| CliError::config(format!("{}: {e}", path.display())))?;
    }
    // хуки Kimi Code и порог сжатия: копия прежнего config.toml, затем запись (M8, M8.5)
    let mut kimi_written = false;
    if let Some(k) = kimi_cfg
        .as_ref()
        .filter(|k| k.changes(agent_ok, kimi_compact_ok))
    {
        let text = k.text(agent_ok, kimi_compact_ok)?;
        kimi::write(&k.path, &text)
            .map_err(|e| CliError::config(format!("запись {}: {e}", k.path.display())))?;
        kimi_written = true;
    }
    // встроенная память агентов (M8.7 §7.2): после хуков — перенос, затем выключение
    let memory_out = memory.map(|m| {
        let ctx = super::ctx_for(client, Some(sol.clone()), false);
        m.run(&ctx, &sol.id, agent_ok)
    });
    if let Some(m) = &memory_out {
        report.extend(m.files.iter().cloned());
    }
    // посредник памяти (M9.1 §4.2): после файлов проекта и хуков Kimi (их `config.toml` он правит
    // следом)
    let (proxy_lines, proxy_state, proxy_err) = proxy_init.apply(&home, agent_ok);

    // итог
    out_line!(
        russian(),
        "Solution: {} ({})",
        "Решение: {} ({})",
        sol.name,
        sol.id
    );
    if pending {
        out_line!(
            russian(),
            "Another user owns the solution. Your access request is awaiting their approval.",
            "Решение принадлежит другому пользователю: запрос доступа ждёт подтверждения владельца."
        );
    }
    if report.is_empty() {
        out_line!(
            russian(),
            "Project files are up to date.",
            "Файлы проекта актуальны."
        );
    }
    for l in &report {
        println!("  {l}");
    }
    if skipped {
        out_line!(
            russian(),
            "Skipped hooks and .mcp.json. Retry with --yes.",
            "Хуки и .mcp.json не записаны: повторите с --yes."
        );
    }
    if let Some(k) = kimi_cfg.as_ref().filter(|k| agent_ok && k.hooks.is_some()) {
        if k.changes(true, false) {
            out_line!(
                russian(),
                "Kimi hooks saved to {} for all your projects.",
                "Хуки Kimi записаны в {} — они общие для всех проектов пользователя.",
                k.path.display()
            );
        } else {
            out_line!(
                russian(),
                "Kimi hooks in {} are up to date.",
                "Хуки Kimi в {} актуальны.",
                k.path.display()
            );
        }
        out_line!(
            russian(),
            "Kimi hooks stay silent in projects without .zeroaimemory/ and solution.toml. Restart Kimi. Run kimi doctor to check settings.",
            "В проектах без памяти (нет .zeroaimemory/ и solution.toml) хуки Kimi молчат. \
             Перезапустите Kimi; проверка настроек — kimi doctor."
        );
    }
    // порог сжатия (M8.5 §3 п. 2)
    if let Some(n) = compact_tokens {
        print_compact(
            &o,
            n,
            agent_ok,
            &kimi_cfg,
            kimi_compact.is_some(),
            kimi_compact_ok,
            codex_prompt_custom,
        );
    }
    if let Some(k) = kimi_cfg.as_ref().filter(|k| kimi_written && k.existed()) {
        out_line!(
            russian(),
            "Backed up the previous file at {}.",
            "Копия прежнего файла — {}.",
            kimi::backup_path(&k.path).display()
        );
    }
    let key = locate::normalize_url(&url.value);
    // записанные ключи: адрес и адреса блока, где токена не было
    let keys = std::iter::once(&key)
        .chain(&alias_state.missing)
        .map(|k| format!("[servers.\"{k}\"]"))
        .collect::<Vec<_>>()
        .join(" и ");
    match &home_plan {
        locate::HomePlan::Write { replaced: true, .. } => err_line!(
            russian(),
            "Warning: replaced the token for {key} in ~/.zeroaimemory/config.toml with the one from --token",
            "предупреждение: в ~/.zeroaimemory/config.toml для {key} был другой токен — заменён на \
             заданный --token"
        ),
        locate::HomePlan::Write { .. } => {
            out_line!(
                russian(),
                "Saved the token to ~/.zeroaimemory/config.toml {keys} for zam and hooks.",
                "Токен сохранён в ~/.zeroaimemory/config.toml {keys} (его берут zam и хуки)."
            )
        }
        locate::HomePlan::Conflict(_) => err_line!(
            russian(),
            "Warning: kept a different token for {key} in ~/.zeroaimemory/config.toml. To replace it, run zam init --token <token>",
            "предупреждение: в ~/.zeroaimemory/config.toml для {key} другой токен — не заменён \
             (заменить: zam init --token <токен>)"
        ),
        locate::HomePlan::Unchanged => {}
    }
    // адрес блока с другим токеном не заменён и с --token (N-1)
    for a in &alias_state.other {
        err_line!(
            russian(),
            "Warning: kept the existing token for {a}. Projects pointing to this address will continue to use that token.",
            "предупреждение: под адресом {a} уже другой токен — не заменён; проект с блоком этого \
             адреса пойдёт с прежним токеном"
        );
    }
    if let Some(mask) = &unbound_left {
        err_line!(
            russian(),
            "Warning: {}",
            "предупреждение: {}",
            unbound_token_note(mask, None)
        );
    }
    if let (Some((_, first)), Some(other)) = (&migrated, differs) {
        err_line!(
            russian(),
            "Warning: the tokens in {first} and {other} differ. Migrated the token from {first}.",
            "предупреждение: в блоках {first} и {other} разные токены — перенесён токен из {first}"
        );
    }
    if let Some((_, file)) = &migrated {
        out_line!(
            russian(),
            "Removed the token from the old block in {file}. It was stored in a project file and may be in the repository. Issue a new token in the web UI and revoke the old one.",
            "Токен из прежнего блока {file} убран из файла. Он лежал в файле проекта (возможно, в \
             репозитории): выпустите новый токен в WebUI и отзовите старый."
        );
    }
    ur.print(&root);
    if let Some(plan) = &local_ex {
        print_local_exclude(&root, plan, local_ok, &not_excluded, &sol.id);
    }
    if !o.no_mcp && claude && agent_ok {
        // M6 §7.1: stdio `zam mcp` — адрес, токен, решение и машина те же, что у zam и хуков
        out_line!(
            russian(),
            "MCP (.mcp.json) uses the zam mcp stdio proxy with the same address, token and solution as zam and hooks. The session-start hook binds the agent session. Restart the agent.",
            "MCP (.mcp.json) — stdio-прокси zam mcp: адрес, токен и решение — как у zam и хуков; \
             сессию агента он берёт из привязки хука session-start. Перезапустите агента."
        );
    }
    if !o.no_mcp && o.agent.kimi() && agent_ok {
        out_line!(
            russian(),
            "Kimi Code MCP (.kimi-code/mcp.json) uses the zam mcp stdio proxy. Kimi loads project settings only after you trust the project. In a project you trust, start kimi there and select “Trust and continue” (or KIMI_CODE_TRUST_WORKSPACE=1). Otherwise memory is available only through hooks and zam.",
            "MCP Kimi Code (.kimi-code/mcp.json) — stdio-прокси zam mcp; Kimi берёт файл проекта \
             только после доверия проекту: запустите kimi в каталоге проекта и выберите «Trust \
             and continue» (или KIMI_CODE_TRUST_WORKSPACE=1). Без доверия MCP памяти нет — память \
             только через хуки и zam."
        );
    }
    // хуки и `zam mcp` агент запускает по имени `zam` (абсолютный путь в файлы проекта не
    // пишется: они бывают общими для машин) — без него в PATH ни то, ни другое не заработает
    let uses_zam = agent_ok && ((!o.no_mcp && (claude || codex || o.agent.kimi())) || !o.no_hooks);
    if uses_zam && !in_path(std::env::var_os("PATH").as_deref()) {
        err_line!(
            russian(),
            "Warning: zam is missing from PATH. The agent cannot run hooks or zam mcp. Add the zam directory to PATH and restart the agent.",
            "предупреждение: zam не найден в PATH — агент не запустит хуки и zam mcp. Добавьте \
             каталог zam в PATH и перезапустите агента."
        );
    }
    // MCP Codex (M8.10 §17.4): в `.codex/config.toml` проекта; уже в файле пользователя — не
    // пишется
    if !o.no_mcp && codex && codex_mcp_user {
        out_line!(
            russian(),
            "Codex MCP is already configured in ~/.codex/config.toml",
            "MCP Codex уже в ~/.codex/config.toml"
        );
    } else if let Some(why) = codex_mcp_skip.as_deref().filter(|_| !o.no_mcp && codex) {
        err_line!(
            russian(),
            "Warning: Codex MCP is disconnected. {why}. Fix the file and rerun zam init --agent codex",
            "предупреждение: MCP Codex не подключён — {why}; поправьте файл и повторите zam init \
             --agent codex"
        );
    } else if !o.no_mcp && codex && agent_ok {
        out_line!(
            russian(),
            "Codex MCP (.codex/config.toml) uses the zam mcp stdio proxy. Codex loads the project file only in trusted projects. Restart the agent.",
            "MCP Codex (.codex/config.toml) — stdio-прокси zam mcp; Codex читает файл проекта \
             только в доверенном проекте. Перезапустите агента."
        );
    }
    // доверие Codex к проекту (поправка 0.0.37-m9.1.1, Д3 живой проверки): без него проектный
    // `.codex/` не читается — ни хуков, ни MCP памяти
    if codex && agent_ok {
        let codex_dir = codex_mcp::codex_home(&home);
        match codex_mcp::trust(&codex_dir, &root) {
            codex_mcp::Trust::Trusted => {}
            codex_mcp::Trust::Untrusted => err_line!(
                russian(),
                "Warning: Codex marks this project as untrusted (trust_level = \"untrusted\" in {}). It will skip hooks and memory MCP in the project's .codex/ directory. If you trust this project, set the value to \"trusted\" and restart Codex.",
                "предупреждение: Codex: проект отмечен недоверенным (trust_level = \"untrusted\" \
                 в {}) — хуки и MCP памяти из .codex/ проекта Codex не загрузит. Смените на \
                 \"trusted\" и перезапустите Codex.",
                codex_dir.join("config.toml").display()
            ),
            codex_mcp::Trust::Unknown => err_line!(
                russian(),
                "Warning: Codex does not yet trust project {}. Hooks and memory MCP in .codex/ will be skipped. Using only zam commands costs more. If you trust the project, run codex there and confirm trust (or use codex exec --trust).",
                "предупреждение: Codex ещё не доверяет проекту {} — хуки и MCP памяти из .codex/ \
                 проекта он не загрузит, а память через одни команды zam дороже. Запустите codex \
                 в каталоге проекта и подтвердите доверие (или codex exec --trust).",
                root.display()
            ),
        }
    }
    // встроенная память агентов (M8.7 §7.2): перенос, выключение, советы
    if let Some(m) = &memory_out {
        if !m.lines.is_empty() {
            out_line!(
                russian(),
                "Built-in agent memory",
                "Встроенная память агентов:"
            );
            for l in &m.lines {
                println!("  {l}");
            }
        }
        for w in &m.warnings {
            err_line!(russian(), "Warning: {w}", "предупреждение: {w}");
        }
    }
    super::proxy::print_lines(&proxy_lines);
    out_line!(
        russian(),
        "Memory proxy: {proxy_state}",
        "Посредник памяти: {proxy_state}"
    );
    if let Some(e) = proxy_err {
        return Err(e);
    }
    Ok(())
}

/// Итог `--compact` (M8.5 §3 п. 2): что выставлено у каждого агента запуска и что — нет.
fn print_compact(
    o: &Opts,
    n: u64,
    agent_ok: bool,
    kimi_cfg: &Option<KimiConfig>,
    kimi_asked: bool,
    kimi_ok: bool,
    codex_prompt_custom: bool,
) {
    if o.agent.claude() {
        if agent_ok {
            out_line!(
                russian(),
                "Claude Code compression threshold: {} = {n} in .claude/settings.json.",
                "Порог сжатия Claude Code: {} = {n} в .claude/settings.json.",
                compact::CLAUDE_KEY
            );
        } else {
            out_line!(
                russian(),
                "Skipped the Claude Code compression threshold. Retry with --yes.",
                "Порог сжатия Claude Code не записан: повторите с --yes."
            );
        }
    }
    if o.agent.codex() {
        if agent_ok {
            out_line!(
                russian(),
                "Codex compression threshold: {} = {n}, {} = {} %, {} in .codex/config.toml (Codex loads it in trusted projects).",
                "Порог сжатия Codex: {} = {n}, {} = {} %, {} — в .codex/config.toml (Codex читает \
                 его в доверенном проекте).",
                compact::CODEX_LIMIT_KEY,
                compact::CODEX_PERCENT_KEY,
                compact::codex_percent(n),
                compact::CODEX_PROMPT_KEY
            );
            if codex_prompt_custom {
                out_line!(
                    russian(),
                    "Kept the custom compact_prompt. To use the zam prompt, remove this key and retry.",
                    "compact_prompt — свой текст, оставлен; чтобы поставить текст zam, удалите \
                     ключ и повторите"
                );
            }
        } else {
            out_line!(
                russian(),
                "Skipped the Codex compression threshold. Retry with --yes.",
                "Порог сжатия Codex не записан: повторите с --yes."
            );
        }
    }
    if let Some(k) = kimi_cfg.as_ref().filter(|k| k.compact.is_some()) {
        let alias = k.alias.as_deref().unwrap_or("?");
        match (kimi_asked, kimi_ok) {
            (false, _) => out_line!(
                russian(),
                "The Kimi Code compression threshold ({} = {n}, model {alias}) in {} is up to date.",
                "Порог сжатия Kimi Code ({} = {n}, модель {alias}) в {} актуален.",
                compact::KIMI_KEY,
                k.path.display()
            ),
            (true, true) => out_line!(
                russian(),
                "Kimi Code compression threshold: {} = {n} for model {alias} in {}. This applies to all your projects.",
                "Порог сжатия Kimi Code: {} = {n} у модели {alias} в {} — общий для всех \
                 проектов пользователя.",
                compact::KIMI_KEY,
                k.path.display()
            ),
            (true, false) => out_line!(
                russian(),
                "Skipped the Kimi Code compression threshold. Changing this shared file requires your consent. Retry with --yes.",
                "Порог сжатия Kimi Code не записан (нужно согласие: файл общий для всех проектов) \
                 — повторите с --yes."
            ),
        }
    }
}

/// Строка TOML в кавычках.
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Есть ли исполняемый `zam` в каталогах `path` (значение `PATH`); на Windows — `zam.exe`.
fn in_path(path: Option<&std::ffi::OsStr>) -> bool {
    let name = if cfg!(windows) { "zam.exe" } else { "zam" };
    path.is_some_and(|p| std::env::split_paths(p).any(|d| d.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use super::{in_path, write_fallback};
    use std::path::{Path, PathBuf};

    fn tmp(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-init")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn fallback_never_writes_through_file_link() {
        let root = tmp("fallback-link");
        let outside = root.join("outside.md");
        let link = root.join("inside.md");
        std::fs::write(&outside, "прежний").unwrap();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside, &link);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link);
        if let Err(e) = linked {
            eprintln!("ссылка не создана, проверка пропущена: {e}");
            return;
        }
        assert!(
            write_fallback(
                &link,
                "новый".as_bytes(),
                std::io::Error::other("rename failed"),
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "прежний");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn zam_in_path_lookup() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-init-path");
        let _ = std::fs::remove_dir_all(&d);
        let (with, without) = (d.join("with"), d.join("without"));
        std::fs::create_dir_all(&with).unwrap();
        std::fs::create_dir_all(&without).unwrap();
        let name = if cfg!(windows) { "zam.exe" } else { "zam" };
        std::fs::write(with.join(name), b"").unwrap();
        let joined = |dirs: &[&std::path::Path]| std::env::join_paths(dirs).unwrap();
        assert!(in_path(Some(&joined(&[&without, &with]))));
        assert!(!in_path(Some(&joined(&[&without]))));
        assert!(!in_path(None));
    }
}
