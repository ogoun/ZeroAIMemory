//! Хуки агента `zam hook …` (§10.3; задача 10 M4) и локальный кэш триггеров.
//!
//! - **Вход** — JSON на stdin ([`input`], не больше 1 МБ); флаг `--agent claude|codex|kimi`
//!   задаёт разбор входа, формат вывода и предел текста ([`output`]).
//! - **Kimi Code** (M8, [`Agent::Kimi`]): хуки у Kimi только пользовательские (общие для всех
//!   проектов), поэтому в проекте без памяти ([`has_memory`]) хук молчит без сети и без файлов;
//!   текст хука Kimi доводит до модели только на `UserPromptSubmit` — вывод `session-start`,
//!   `pre-tool` и `post-tool` уходит в очередь сессии и приходит со следующим `prompt`
//!   ([`deferred`]); `subagent-start` у Kimi — только журнал сессии. Kimi ≥ порога
//!   ([`kimi_version`], M8.10 §4.3; до живой проверки порога нет): дайджест старта — сразу полем
//!   `additionalContext`, подсказки — в короткий результат инструмента (`updatedToolOutput`).
//! - **Fail-open:** любая ошибка, паника, тайм-аут, выключенный сервер, пустой или битый
//!   stdin, чужое событие — пустой вывод и код 0. Ошибки — строкой в
//!   `.zeroaimemory/logs/hooks.log` ([`log_line`]) без текста промптов, команд и содержимого
//!   файлов.
//! - **Корень** — [`project_root`]: каталог с `.zeroaimemory/` вверх от `cwd` из stdin, иначе
//!   корень git, иначе `cwd`; там `.zeroaimemory/cache/` ([`cache`]) и `.zeroaimemory/logs/`.
//!   Решение — ближайший `solution.toml` вверх от `cwd`.
//! - **Бюджеты** (§10.3; M8.7 §2.1–§2.2): бюджет — по таблице [`Kind::budget_ms`] (у
//!   `session-start` — по `source`, у `checkpoint` — по событию), ограниченный сроком хука в файле
//!   настроек агента ([`agent_timeout::resolve`]: срок минус 1000 мс, неизвестен — 1700 мс);
//!   считается один раз на входе ([`Env::budget`]). Срок HTTP — абсолютный момент
//!   [`Env::http_deadline`]: старт процесса + бюджет − [`HTTP_RESERVE_MS`]. Он один на все запросы
//!   хука: срок каждого запроса — остаток до этого момента при отправке, последовательные запросы
//!   и параллельные потоки его делят; без остатка запрос не начинается (одна строка `… бюджет
//!   исчерпан до запроса к серверу`). `POST /recall` несёт `timeout_ms` по остатку срока
//!   ([`post_recall`], M8.7 §2.3). Сбой сети запрос повторяет в этом же сроке, хост, молчащий
//!   при соединении, ставит метку недоступности ([`reach`], M8.9 T10; правило —
//!   [`crate::client::transient`]).
//! - **Доставка с опозданием** (M8.7 §2.4, [`late`]): дайджест старта и пакет восстановления, не
//!   успевшие к сроку, повторяет отсоединённый процесс `zam hook late`; ближайший хук сессии
//!   (`pre-tool`, `post-tool`, `prompt`, `Stop`) выводит их один раз перед своим текстом.
//! - **Счётчик срывов** (M8.7 §2.6, [`stat`]): сетевые вызовы хуков и срывы по сроку за сутки —
//!   `cache/hookstat-<YYYYMMDD>.jsonl` (строка на вызов), строка в `zam status`.
//! - **Переключатели** (решение контроллера R5, [`Settings`]): `[hooks]` в
//!   `~/.zeroaimemory/config.toml` и `<корень>/.zeroaimemory/config.toml` (проект сильнее
//!   домашнего), затем настройка сервера из ответа `/recall(session_start)` (кэш
//!   `cache/hooks.json`): тип выключен, если выключен в клиенте или на сервере. С M4.5 (§9.6)
//!   ключей девять ([`Flag`]): к типам команд добавлены `subagent_start`, `file_context`
//!   (знание о файле), `session_journal` (журнал сессии [`journal`]) и `recovery`; с M5.6 —
//!   десятый `code_map` (автосинхронизация карты кода, [`crate::cmd::code::auto`]), с M8.8 —
//!   `subagent_handoff` (итог субагента родителю); нет ключа — `true` (старый `hooks.json` и
//!   старый сервер новое не выключают).
//! - **`post-tool`** — два режима: ошибка (как M4: `/recall(post_tool)`, бюджет 10 000 мс) и
//!   успех (M4.5: журнал, знание о файле, очередь изменённых — без сети, 50 мс; у Codex без
//!   строки кода выхода в журнале — дольше, [`LOCAL_BUDGET_MS`]).
//! - **`subagent-start`** (M4.5 §9.4, событие `SubagentStart` Claude и Codex, 15 000 мс) —
//!   сессия субагента и пакет под задачу ([`subagent_start`]).
//! - **`subagent-stop`** (M8.8, событие `SubagentStop` Claude, Codex и Kimi, 15 000 мс) — итог
//!   субагента: снимок его сессии `<родитель>:<agent_id>` из журнала субагента, строки итога
//!   родителю (`post-tool` инструмента делегирования, у Kimi — со следующим запросом), у Claude —
//!   один возврат к записи находок ([`subagent_stop`]). События хуков с `agent_id` (хуки
//!   инструментов внутри субагента Claude) пишутся в журнал сессии субагента
//!   ([`journal_session`]).
//! - **Контрольная группа A/B** (M6 §12, `hooks.holdout`): у сессии с маркером
//!   `cache/holdout-<сессия>` ([`cache::mark_holdout`]; ставят `session-start` и ответы сервера с
//!   `holdout: true`) вывод любого хука — пустой, включая локальный (знание о файле, триггеры,
//!   напоминание, петля, сводка журнала), и учёта локального вывода нет; журнал, очереди,
//!   привязка MCP и отправка учёта — как обычно. Субагенты Claude Code и Codex шлют события
//!   хуков с id родителя — маркер покрывает и их.
//! - **Учёт выданного** (M4.5 §9.5): непустой вывод без сети (`pre-tool`, успешный
//!   `post-tool`) — строка в очереди `cache/tokens-<сессия>.jsonl` (оценка токенов
//!   [`cache::estimate_tokens`]); сетевые хуки (`session-start`, `prompt`, `post-tool` ошибки,
//!   `checkpoint`, `subagent-start` — для сессии родителя) отправляют её параллельно со своим
//!   запросом ([`cache::flush_tokens`]). Вывод сетевых хуков сервер считает сам (`/recall`).
//! - **Снимок сессии** (M6 §8а, [`snapshot_queue`]): `checkpoint` (`Stop`, `PreCompact`,
//!   `PostCompact`, `SessionEnd`) и `session-start` (`compact`, догоняющий на `startup`) читают
//!   хвост журнала агента ([`snapshot`]) в отдельном потоке со сроком `hooks.snapshot_ms`, кладут
//!   снимок в очередь `cache/snapq-<сессия>.json` и отправляют `PUT /sessions/{id}/snapshot`.
//!   Ключи клиента — `hooks.session_snapshot`, `snapshot_tail_kb`, `snapshot_ms` ([`ClientKeys`]).
//! - **Локальный препроцессинг запроса** (M8.4 §3): `hooks.preprocess {on, budget_ms}` ответа
//!   `session-start` (кэш `hooks.json`, [`Settings::preprocess`]) — `prompt` шлёт `deep: true` и
//!   ждёт справку `budget_ms + 1500` мс своим сроком ([`Env::client_until`]), если срок хука
//!   запроса у агента это вмещает ([`agent_timeout`]); иначе — прежний бюджет и строка дайджеста.
//! - **Чистый контекст** (M8.5): передачу дел — раздел «Прошлая работа» — строит сервер в ответе
//!   `session-start` (`startup`, `clear`, `compact`; у Kimi Code — с первым `prompt` через
//!   [`deferred`]); `checkpoint` на `PreCompact` Claude Code — инструкция сводки
//!   ([`checkpoint::compact_instruction`]); `prompt` — строка о большом контексте сессии
//!   ([`context_hint`], ключи клиента `hooks.context_hint_tokens`, `context_hint_every`).
// срок хука запроса у агента (M8.4 §3)
pub mod agent_timeout;
pub mod binding;
pub mod cache;
pub mod checkpoint;
// подсказка о большом контексте сессии (M8.5 §3 п. 4)
pub mod context_hint;
// отложенный вывод Kimi Code: очередь сессии до следующего `prompt` (M8)
pub mod deferred;
pub mod input;
pub mod journal;
// версия Kimi Code и доставка подсказок с результатом инструмента (M8.10 §4.3)
pub mod kimi_version;
// доставка с опозданием: `zam hook late` и вывод следующим хуком (M8.7 §2.4)
pub mod late;
pub mod output;
pub mod post_tool;
pub mod pre_tool;
pub mod procs;
pub mod prompt;
// регистрация сессии у посредника памяти: `reg/<hex16>.json` (M9.1 §5.1)
pub mod proxy;
// автоподъём сроков своих хуков в файлах агента на `session-start` (M8.9 T12)
pub mod raise;
// метка недоступности сервера: одна попытка, пока хост молчит (M8.9 T10)
pub mod reach;
pub mod session_start;
// снимок сессии §8а: адаптеры журналов и `take` (задача 17a)
pub mod snapshot;
// снимок в хуках: состояние `snapst-*`, очередь `snapq-*`, `PUT /sessions/{id}/snapshot` (17b)
pub mod snapshot_queue;
// суточный счётчик сетевых вызовов хуков и срывов по сроку (M8.7 §2.6)
pub mod stat;
pub mod subagent_start;
// итог субагента родителю: `subagent-stop`, очередь `subdone-*`, строки итога (M8.8)
pub mod subagent_stop;
// задачи сессии из `GET /sessions/{id}` и их кэш `sessinfo-*` (M8.7 §4)
pub mod tasks;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use crate::client::{CliError, Client, Timeouts, read_json};
use crate::locate::{self, Flags};
use crate::target::{self, Solution};
use input::Input;
use output::Output;

/// Резерв бюджета хука на запуск процесса и вывод: тайм-аут HTTP — бюджет минус он (§10.3).
pub const HTTP_RESERVE_MS: u64 = 30;
/// Бюджет хуков без сети — `pre-tool` и `post-tool` успеха, мс (M4.5 §9.1; M8.7 §2.1). У Codex
/// 0.174 `post-tool` Bash сначала ищет код выхода в журнале сессии: строки нет — повтор через
/// 100 мс, хук дольше бюджета (до [`post_tool::CODEX_MISSES_MAX`] промахов подряд в сессии,
/// дальше — без повтора; рецензия T13в N5).
pub const LOCAL_BUDGET_MS: u64 = 50;
/// Запас `timeout_ms` тела `POST /recall` до срока клиента, мс (M8.7 §2.3): сервер отдаёт
/// собранное раньше, чем хук перестанет ждать ответ.
pub const RECALL_SLACK_MS: u64 = 100;
/// Резерв сервера на сборку справки препроцессинга и учёт показа, мс — копия
/// `zam_server::api::recall::DEEP_RESERVE_MS` (клиент от сервера не зависит; равенство — тест
/// `deep_reserve_matches_server`). `timeout_ms` тела deep `/recall` — остаток срока клиента минус
/// он и [`RECALL_SLACK_MS`]: сервер ведёт препроцессинг до `timeout_ms`, а ответ собирает в
/// резерв — до срока хука (M8.9, волна правок стыков, W1).
pub const DEEP_RESERVE_MS: u64 = 1000;
/// Предел журнала хуков: больше — переименование в `hooks.log.1` (§10.3).
pub const LOG_MAX: u64 = 1024 * 1024;
/// Предел файла настроек `config.toml`, байт (как у поиска настроек подключения).
const CONFIG_MAX: u64 = 1024 * 1024;

/// Агент: разбор входа, формат вывода и предел текста.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
    /// Kimi Code (M8; разведка установленного 2.7.3): вход — диалект Claude с полями Kimi
    /// ([`input::Input::for_agent`]), вывод — простой текст ([`output`]).
    Kimi,
}

impl Agent {
    /// Имя агента для `POST /sessions`.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude-code",
            Agent::Codex => "codex",
            Agent::Kimi => "kimi-code",
        }
    }

    /// Агент таблицы сроков хуков (`zam_core::agent_hooks`).
    pub fn hook_agent(self) -> zam_core::agent_hooks::HookAgent {
        use zam_core::agent_hooks::HookAgent;
        match self {
            Agent::Claude => HookAgent::Claude,
            Agent::Codex => HookAgent::Codex,
            Agent::Kimi => HookAgent::Kimi,
        }
    }

    /// Значение флага `--agent` команды `zam hook` (процесс `late`, M8.7 §2.4).
    pub fn arg(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Kimi => "kimi",
        }
    }

    /// Хуки агента общие для всех проектов пользователя (Kimi Code: `[[hooks]]` только в
    /// `~/.kimi-code/config.toml`): в проекте без памяти хук молчит ([`has_memory`]).
    pub fn global_hooks(self) -> bool {
        self == Agent::Kimi
    }

    /// Вывод команды `kind` агент до модели не доводит, и он уходит в очередь сессии до
    /// следующего `prompt` ([`deferred`]): у Kimi Code 2.7.3 текст хука берёт только
    /// `UserPromptSubmit` (ответ `SessionStart` не читается, `PreToolUse` — только блок,
    /// `PostToolUse*` запускаются без ожидания ответа). Это поведение агента без учёта версии;
    /// решение хука с учётом доставки Kimi ≥ порога (M8.10 §4.3) — [`Env::defers`].
    pub fn defers(self, kind: Kind) -> bool {
        self == Agent::Kimi && matches!(kind, Kind::SessionStart | Kind::PreTool | Kind::PostTool)
    }
}

/// Корень данных Kimi Code: `KIMI_CODE_HOME` (непустая), иначе `<home>/.kimi-code`. Там
/// пользовательский `config.toml` с хуками, журналы сессий (`sessions/`) и, у установки
/// Kimi Code в каталог пользователя, бинарник `bin/kimi[.exe]` — запасной путь версии Kimi, когда
/// предка `kimi` у хука нет ([`kimi_version::locate`], M8.10 §4.3).
pub fn kimi_home(home: &Path) -> PathBuf {
    std::env::var_os(zam_core::KIMI_HOME_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".kimi-code"))
}

/// Команда хука.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Kind {
    SessionStart,
    Prompt,
    PreTool,
    PostTool,
    Checkpoint,
    SubagentStart,
    /// Итог субагента (M8.8, [`subagent_stop`]): снимок дочерней сессии и строки родителю.
    SubagentStop,
    /// Доставка с опозданием (M8.7 §2.4, [`late`]): служебная команда — отсоединённый процесс,
    /// который запускает сам хук; агент её не вызывает.
    Late,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::SessionStart => "session-start",
            Kind::Prompt => "prompt",
            Kind::PreTool => "pre-tool",
            Kind::PostTool => "post-tool",
            Kind::Checkpoint => "checkpoint",
            Kind::SubagentStart => "subagent-start",
            Kind::SubagentStop => "subagent-stop",
            Kind::Late => "late",
        }
    }

    /// Бюджет команды, мс (до ограничения сроком агента, [`agent_timeout::effective`]); `case` —
    /// `source` у `session-start` и событие у `checkpoint` ([`Kind::case_of`]). У `post-tool` —
    /// режима ошибки (успех — без сети, [`LOCAL_BUDGET_MS`] на весь процесс, M4.5 §9.1). Бюджет —
    /// щедрый верхний предел (M8.9 T10): хук выходит, как только готов, а повторы при сбое сети
    /// ([`crate::client`]) идут в его пределах.
    ///
    /// | Хук / случай | мс |
    /// |---|---|
    /// | `session-start`: `startup`, `clear` (и прочие) | 15 000 |
    /// | `session-start`: `compact`, `resume` | 30 000 |
    /// | `subagent-start`, `subagent-stop` (M8.8) | 15 000 |
    /// | `prompt` без препроцессинга | [`zam_core::agent_hooks::PROMPT_HOOK_BUDGET_MS`] (10 000) |
    /// | `post-tool`, ошибка | 10 000 |
    /// | `checkpoint`: `Stop` | 10 000 |
    /// | `checkpoint`: `PreCompact`, `PostCompact`, `SessionEnd` | 20 000 |
    /// | `pre-tool` и `post-tool` успеха ([`LOCAL_BUDGET_MS`]) | 50 |
    /// | `late` (процесс доставки с опозданием) | 300 000 |
    pub fn budget_ms(self, case: Option<&str>) -> u64 {
        match self {
            Kind::SessionStart => match case {
                Some("compact" | "resume") => 30_000,
                _ => 15_000,
            },
            Kind::SubagentStart | Kind::SubagentStop => 15_000,
            Kind::Prompt => zam_core::agent_hooks::PROMPT_HOOK_BUDGET_MS,
            Kind::PostTool => 10_000,
            Kind::Checkpoint => match case {
                Some("PreCompact" | "PostCompact" | "SessionEnd") => 20_000,
                _ => 10_000,
            },
            Kind::PreTool => LOCAL_BUDGET_MS,
            Kind::Late => late::LATE_MS,
        }
    }

    /// Случай таблицы бюджетов на входе `inp`: `source` у `session-start`, событие у
    /// `checkpoint`; у прочих — нет.
    pub fn case_of(self, inp: &Input) -> Option<String> {
        match self {
            Kind::SessionStart => inp.str("source").map(str::to_string),
            Kind::Checkpoint => Some(inp.event.clone()),
            _ => None,
        }
    }

    /// Бюджет до разбора входа (без случая и срока агента): таблица, не больше
    /// [`agent_timeout::UNKNOWN_CAP_MS`]; у `late` — свои 300 с.
    pub fn default_budget_ms(self) -> u64 {
        match self {
            Kind::Late => self.budget_ms(None),
            _ => agent_timeout::effective(self.budget_ms(None), None),
        }
    }

    /// События stdin, на которые команда отвечает; остальные — тишина.
    fn accepts(self, event: &str) -> bool {
        match self {
            Kind::SessionStart => event == "SessionStart",
            Kind::Prompt => event == "UserPromptSubmit",
            Kind::PreTool => event == "PreToolUse",
            Kind::PostTool => matches!(event, "PostToolUseFailure" | "PostToolUse"),
            Kind::Checkpoint => {
                matches!(event, "Stop" | "PreCompact" | "PostCompact" | "SessionEnd")
            }
            Kind::SubagentStart => event == "SubagentStart",
            Kind::SubagentStop => event == "SubagentStop",
            Kind::Late => event == late::EVENT,
        }
    }
}

impl Kind {
    /// Ключ настройки типа подсказок команды (`late` доставляет дайджест старта).
    pub fn flag(self) -> Flag {
        match self {
            Kind::SessionStart | Kind::Late => Flag::SessionStart,
            Kind::Prompt => Flag::Prompt,
            Kind::PreTool => Flag::PreTool,
            Kind::PostTool => Flag::PostTool,
            Kind::Checkpoint => Flag::Checkpoint,
            Kind::SubagentStart => Flag::SubagentStart,
            Kind::SubagentStop => Flag::SubagentHandoff,
        }
    }
}

/// Ключ настройки подсказок `hooks.<ключ>` (R5; M4.5 §9.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    SessionStart,
    Prompt,
    PreTool,
    PostTool,
    Checkpoint,
    SubagentStart,
    /// Знание о файле при чтении и правке (§6.3).
    FileContext,
    /// Журнал событий сессии (§9.1) и подсказки по нему (§9.3).
    SessionJournal,
    /// Пакет восстановления после сжатия и `resume` (§9.2).
    Recovery,
    /// Карта кода (M5.6 §10): строка дайджеста, раздел `### Код` пакета под задачу и
    /// автосинхронизация из `session-start`/`checkpoint`.
    CodeMap,
    /// Итог субагента родителю (M8.8): хук `subagent-stop`, строки итога у `post-tool` родителя
    /// и запасной путь после инструмента делегирования.
    SubagentHandoff,
}

/// Включённость типов подсказок (R5): именованные ключи, нет ключа — `None` (включён).
/// Неизвестные ключи (клиент старше сервера) пропускаются.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
pub struct HookFlags {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_tool: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tool: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_context: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_journal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_map: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_handoff: Option<bool>,
}

impl HookFlags {
    pub fn get(&self, f: Flag) -> Option<bool> {
        match f {
            Flag::SessionStart => self.session_start,
            Flag::Prompt => self.prompt,
            Flag::PreTool => self.pre_tool,
            Flag::PostTool => self.post_tool,
            Flag::Checkpoint => self.checkpoint,
            Flag::SubagentStart => self.subagent_start,
            Flag::FileContext => self.file_context,
            Flag::SessionJournal => self.session_journal,
            Flag::Recovery => self.recovery,
            Flag::CodeMap => self.code_map,
            Flag::SubagentHandoff => self.subagent_handoff,
        }
    }

    /// Слой поверх `base`: заданные здесь значения сильнее.
    fn over(self, base: HookFlags) -> HookFlags {
        HookFlags {
            session_start: self.session_start.or(base.session_start),
            prompt: self.prompt.or(base.prompt),
            pre_tool: self.pre_tool.or(base.pre_tool),
            post_tool: self.post_tool.or(base.post_tool),
            checkpoint: self.checkpoint.or(base.checkpoint),
            subagent_start: self.subagent_start.or(base.subagent_start),
            file_context: self.file_context.or(base.file_context),
            session_journal: self.session_journal.or(base.session_journal),
            recovery: self.recovery.or(base.recovery),
            code_map: self.code_map.or(base.code_map),
            subagent_handoff: self.subagent_handoff.or(base.subagent_handoff),
        }
    }
}

/// Ключи `[hooks]` только клиента (M6 §12; сервер их не знает и не присылает): нет ключа —
/// `None` (умолчание).
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
pub struct ClientKeys {
    /// Влияние диффа в напоминании `checkpoint` (`POST /code/impact`), по умолчанию `false`.
    #[serde(default)]
    pub checkpoint_impact: Option<bool>,
    /// Доля сессий контрольной группы агентного A/B, 0..=[`HOLDOUT_MAX`], по умолчанию 0.
    #[serde(default)]
    pub holdout: Option<f64>,
    /// Снимок сессии из журнала агента (M6 §8а), по умолчанию `true`; `false` — журнал агента
    /// не открывается вовсе.
    #[serde(default)]
    pub session_snapshot: Option<bool>,
    /// Хвост журнала агента для снимка, КиБ, [`SNAPSHOT_TAIL_KB`] (диапазон 64..=16384).
    #[serde(default)]
    pub snapshot_tail_kb: Option<u32>,
    /// Жёсткий срок снимка (весь ввод-вывод), мс, [`SNAPSHOT_MS`] (диапазон 5..=5000).
    #[serde(default)]
    pub snapshot_ms: Option<u64>,
    /// Порог подсказки о большом контексте сессии, токенов (M8.5 §3 п. 4,
    /// [`context_hint::HINT_TOKENS`]; 0 — выключено).
    #[serde(default)]
    pub context_hint_tokens: Option<u64>,
    /// Запросов между подсказками о контексте ([`context_hint::HINT_EVERY`], 1..=1000).
    #[serde(default)]
    pub context_hint_every: Option<u32>,
    /// Доставка с опозданием (M8.7 §2.4, [`late`]), по умолчанию `true`; `false` — дайджест, не
    /// успевший к сроку хука, не повторяется.
    #[serde(default)]
    pub late_delivery: Option<bool>,
    /// Охлаждение повторяемого напоминания `Stop` одного вида, мин (M8.7 §4.2,
    /// [`checkpoint::REMIND_COOLDOWN_MIN`], 1..=1440).
    #[serde(default)]
    pub remind_cooldown_min: Option<u64>,
    /// Действий субагента, начиная с которых он без записей в память не отпускается
    /// (`SubagentStop` Claude Code — `decision: block` один раз) и родитель получает строку «не
    /// записал находки» (M8.8 §3, §5; [`SUBAGENT_MIN_ACTIONS`], 1..=10000).
    #[serde(default)]
    pub subagent_min_actions: Option<u32>,
}

/// Предел `hooks.holdout`: контрольная группа — не больше половины сессий (M6 §12).
pub const HOLDOUT_MAX: f64 = 0.5;
/// Умолчание и диапазон `hooks.snapshot_tail_kb` (M6 §8а, §14).
pub const SNAPSHOT_TAIL_KB: u32 = 2048;
pub const SNAPSHOT_TAIL_KB_RANGE: std::ops::RangeInclusive<u32> = 64..=16384;
/// Умолчание и диапазон `hooks.snapshot_ms` (M6 §8а, §14): сборка снимка из хвоста журнала
/// агента. У `PreCompact`, `PostCompact` и `SessionEnd` срок не меньше [`SNAPSHOT_END_MS`].
pub const SNAPSHOT_MS: u64 = 250;
pub const SNAPSHOT_MS_RANGE: std::ops::RangeInclusive<u64> = 5..=5000;
/// Наименьший срок сборки снимка на `PreCompact`, `PostCompact` и `SessionEnd`, мс: снимок этих
/// событий — последний перед сжатием или концом сессии, бюджет хука там 20 с.
pub const SNAPSHOT_END_MS: u64 = 1000;
/// Диапазон `hooks.remind_cooldown_min` (M8.7 §4.2).
pub const REMIND_COOLDOWN_RANGE: std::ops::RangeInclusive<u64> = 1..=1440;
/// Умолчание и диапазон `hooks.subagent_min_actions` (M8.8 §3).
pub const SUBAGENT_MIN_ACTIONS: u32 = 20;
pub const SUBAGENT_MIN_ACTIONS_RANGE: std::ops::RangeInclusive<u32> = 1..=10_000;

impl ClientKeys {
    fn over(self, base: ClientKeys) -> ClientKeys {
        ClientKeys {
            checkpoint_impact: self.checkpoint_impact.or(base.checkpoint_impact),
            holdout: self.holdout.or(base.holdout),
            session_snapshot: self.session_snapshot.or(base.session_snapshot),
            snapshot_tail_kb: self.snapshot_tail_kb.or(base.snapshot_tail_kb),
            snapshot_ms: self.snapshot_ms.or(base.snapshot_ms),
            context_hint_tokens: self.context_hint_tokens.or(base.context_hint_tokens),
            context_hint_every: self.context_hint_every.or(base.context_hint_every),
            late_delivery: self.late_delivery.or(base.late_delivery),
            remind_cooldown_min: self.remind_cooldown_min.or(base.remind_cooldown_min),
            subagent_min_actions: self.subagent_min_actions.or(base.subagent_min_actions),
        }
    }
}

/// `[hooks]` файла настроек: включённость типов подсказок и ключи клиента.
#[derive(Deserialize, Default)]
struct HooksSection {
    #[serde(flatten)]
    flags: HookFlags,
    #[serde(flatten)]
    keys: ClientKeys,
}

#[derive(Deserialize, Default)]
struct ConfigFile {
    #[serde(default)]
    hooks: HooksSection,
}

/// Настройки типов подсказок: клиент (проект сильнее домашнего) и кэш сервера; ключи клиента;
/// препроцессинг запроса из кэша сервера (M8.4 §3).
#[derive(Debug, Clone, Copy, Default)]
pub struct Settings {
    pub client: HookFlags,
    pub server: HookFlags,
    pub keys: ClientKeys,
    /// `hooks.preprocess` ответа `session-start` (кэш `hooks.json`); нет — препроцессинга нет.
    pub preprocess: Option<cache::PreprocessHook>,
}

impl Settings {
    /// Тип включён в клиенте (без учёта сервера).
    pub fn client_on(&self, k: Kind) -> bool {
        self.client.get(k.flag()).unwrap_or(true)
    }

    /// Тип включён: не выключен ни в клиенте, ни на сервере.
    pub fn on(&self, k: Kind) -> bool {
        self.flag_on(k.flag())
    }

    /// Ключ включён: не выключен ни в клиенте, ни на сервере (нет ключа — включён).
    pub fn flag_on(&self, f: Flag) -> bool {
        self.client.get(f).unwrap_or(true) && self.server.get(f).unwrap_or(true)
    }

    /// `hooks.checkpoint_impact` клиента (по умолчанию выключен).
    pub fn checkpoint_impact(&self) -> bool {
        self.keys.checkpoint_impact == Some(true)
    }

    /// `hooks.holdout` клиента в 0..=[`HOLDOUT_MAX`]; нет ключа или вне диапазона — 0 (вне
    /// диапазона пишет в журнал [`Env::settings`]).
    pub fn holdout(&self) -> f64 {
        self.keys
            .holdout
            .filter(|p| (0.0..=HOLDOUT_MAX).contains(p))
            .unwrap_or(0.0)
    }

    /// `hooks.session_snapshot` клиента (по умолчанию включён, M6 §8а).
    pub fn session_snapshot(&self) -> bool {
        self.keys.session_snapshot != Some(false)
    }

    /// `hooks.snapshot_tail_kb` в [`SNAPSHOT_TAIL_KB_RANGE`]; вне диапазона — умолчание (пишет
    /// в журнал [`Env::settings`]).
    pub fn snapshot_tail_kb(&self) -> u32 {
        self.keys
            .snapshot_tail_kb
            .filter(|v| SNAPSHOT_TAIL_KB_RANGE.contains(v))
            .unwrap_or(SNAPSHOT_TAIL_KB)
    }

    /// `hooks.snapshot_ms` в [`SNAPSHOT_MS_RANGE`], вне диапазона — умолчание.
    pub fn snapshot_ms(&self) -> u64 {
        self.keys
            .snapshot_ms
            .filter(|v| SNAPSHOT_MS_RANGE.contains(v))
            .unwrap_or(SNAPSHOT_MS)
    }

    /// `hooks.context_hint_tokens` (M8.5 §3 п. 4): порог подсказки о контексте, не больше
    /// [`context_hint::HINT_TOKENS_MAX`]; нет ключа или вне предела —
    /// [`context_hint::HINT_TOKENS`]; 0 — подсказки нет.
    pub fn context_hint_tokens(&self) -> u64 {
        self.keys
            .context_hint_tokens
            .filter(|v| *v <= context_hint::HINT_TOKENS_MAX)
            .unwrap_or(context_hint::HINT_TOKENS)
    }

    /// `hooks.context_hint_every` в [`context_hint::HINT_EVERY_RANGE`], вне диапазона —
    /// [`context_hint::HINT_EVERY`].
    pub fn context_hint_every(&self) -> u32 {
        self.keys
            .context_hint_every
            .filter(|v| context_hint::HINT_EVERY_RANGE.contains(v))
            .unwrap_or(context_hint::HINT_EVERY)
    }

    /// `hooks.late_delivery` клиента (M8.7 §2.4; по умолчанию включена). Отладочная сборка или
    /// фича `test-hooks`: `ZAM_TEST_LATE=0` — выключена (тесты `zam-cli` ставят её по умолчанию:
    /// отсоединённый процесс иначе держал бы exe и слал лишние запросы заглушкам).
    pub fn late_delivery(&self) -> bool {
        #[cfg(any(feature = "test-hooks", debug_assertions))]
        if std::env::var("ZAM_TEST_LATE").is_ok_and(|v| v.trim() == "0") {
            return false;
        }
        self.keys.late_delivery != Some(false)
    }

    /// `hooks.remind_cooldown_min` в [`REMIND_COOLDOWN_RANGE`], вне диапазона —
    /// [`checkpoint::REMIND_COOLDOWN_MIN`] (60).
    pub fn remind_cooldown_min(&self) -> u64 {
        self.keys
            .remind_cooldown_min
            .filter(|v| REMIND_COOLDOWN_RANGE.contains(v))
            .unwrap_or(checkpoint::REMIND_COOLDOWN_MIN)
    }

    /// `hooks.subagent_min_actions` в [`SUBAGENT_MIN_ACTIONS_RANGE`], вне диапазона —
    /// [`SUBAGENT_MIN_ACTIONS`] (M8.8 §3).
    pub fn subagent_min_actions(&self) -> u32 {
        self.keys
            .subagent_min_actions
            .filter(|v| SUBAGENT_MIN_ACTIONS_RANGE.contains(v))
            .unwrap_or(SUBAGENT_MIN_ACTIONS)
    }

    /// Жёсткий срок снимка по поводу `trigger` в хуке — [`Settings::snapshot_ms`], у
    /// `PreCompact`, `PostCompact` и `SessionEnd` — не меньше [`SNAPSHOT_END_MS`]; отладочная
    /// сборка или фича `test-hooks` — `ZAM_TEST_SNAPSHOT_MS` (тесты содержимого под нагрузкой, как
    /// `ZAM_TEST_HOOK_BUDGET_MS`).
    pub fn snapshot_deadline(&self, trigger: zam_core::snapshot::SnapTrigger) -> Duration {
        #[cfg(any(feature = "test-hooks", debug_assertions))]
        if let Some(ms) = std::env::var("ZAM_TEST_SNAPSHOT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            return Duration::from_millis(ms);
        }
        Duration::from_millis(snapshot_ms_for(self.snapshot_ms(), trigger))
    }
}

/// Срок сборки снимка по поводу `trigger` при настройке `snapshot_ms`, мс: у `PreCompact`,
/// `PostCompact` и `SessionEnd` — не меньше [`SNAPSHOT_END_MS`] (последний снимок перед сжатием
/// или концом сессии), у прочих — настройка.
pub fn snapshot_ms_for(snapshot_ms: u64, trigger: zam_core::snapshot::SnapTrigger) -> u64 {
    use zam_core::snapshot::SnapTrigger as T;
    match trigger {
        T::PreCompact | T::PostCompact | T::SessionEnd => snapshot_ms.max(SNAPSHOT_END_MS),
        _ => snapshot_ms,
    }
}

/// `[hooks]` из `config.toml`; нет файла — пусто, битый — пусто и строка в журнал.
fn read_flags(path: &Path, env: &Env) -> HooksSection {
    let Ok(meta) = std::fs::metadata(path) else {
        return HooksSection::default();
    };
    if !meta.is_file() || meta.len() > CONFIG_MAX {
        return HooksSection::default();
    }
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            // BOM в начале файла (fix round 3)
            toml::from_str::<ConfigFile>(t.strip_prefix('\u{feff}').unwrap_or(&t))
                .map_err(|e| e.message().to_string())
        });
    match parsed {
        Ok(c) => c.hooks,
        Err(e) => {
            env.log(&format!("{} пропущен: {e}", path.display()));
            HooksSection::default()
        }
    }
}

/// Окружение запуска хука: команда, агент, корень, решение, начало отсчёта бюджета.
#[derive(Clone)]
pub struct Env {
    pub kind: Kind,
    pub agent: Agent,
    pub started: Instant,
    pub cwd: PathBuf,
    pub root: PathBuf,
    pub solution: Option<Solution>,
    pub home: PathBuf,
    /// Действующий бюджет хука, мс (M8.7 §2.2): до разбора входа —
    /// [`Kind::default_budget_ms`], после — [`agent_timeout::resolve`] (таблица и срок агента).
    pub budget: u64,
    /// Срок этого хука у агента, мс (M8.7 §2.2); неизвестен или не нужен (хук без сети) —
    /// `None`.
    pub agent_ms: Option<u64>,
    /// Наши хуки у агента со сроком ниже «пола» клиента, которые `session-start` не поднял
    /// ([`agent_timeout::stale_hooks`], [`agent_timeout::locate_stale`]).
    pub stale: Vec<agent_timeout::StaleHook>,
    /// Файлы агента, где `session-start` поднял сроки наших хуков (M8.9 T12, [`raise`]).
    pub raised: Vec<agent_timeout::RaisedFile>,
    /// Выпущенная zam инструкция сжатия Codex, обновлённая на этом старте.
    pub compact_prompt: Option<agent_timeout::RaisedFile>,
    /// Сроки хуков `zam` у агента на старте сессии, прочитанные до автоподъёма
    /// ([`agent_timeout::start`]): их закрепляет и сверяет `session-start`; `None` — не читались.
    pub start_hooks: Option<std::collections::BTreeMap<String, Option<u64>>>,
    /// Kimi Code ≥ порога доставки (M8.10 §4.3, [`kimi_version::decide`]): `post-tool` успеха
    /// вставляет подсказки в результат инструмента, дайджест старта — полем `additionalContext`
    /// сразу; у прочих агентов и хуков, до решения — `false`.
    pub inject: bool,
    /// Заметка человеку после аварийного возврата посредника памяти (M9.1 §9.4,
    /// [`proxy::ensure`]): её добавляют `session-start` и `prompt`, в контрольной группе — только
    /// каналом человека ([`Output::Note`], решение контроллера M9.1); у прочих хуков — `None`.
    pub proxy_note: Option<String>,
}

impl Env {
    pub fn new(kind: Kind, agent: Agent, started: Instant, cwd: PathBuf, home: PathBuf) -> Env {
        let root = project_root(&cwd, &home);
        let sol_file = locate::find_solution(&cwd);
        let mut env = Env {
            kind,
            agent,
            started,
            cwd,
            root,
            solution: None,
            home,
            budget: kind.default_budget_ms(),
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            compact_prompt: None,
            start_hooks: None,
            inject: false,
            proxy_note: None,
        };
        if let Some(p) = sol_file {
            match target::load_solution(&p) {
                Ok(s) => env.solution = Some(s),
                Err(e) => env.log(&format!("solution.toml пропущен: {e}")),
            }
        }
        env
    }

    /// Вывод команды `kind` уходит в очередь сессии до следующего `prompt` ([`Agent::defers`]) с
    /// учётом доставки Kimi ≥ порога (M8.10 §4.3, [`Env::inject`]): дайджест старта тогда идёт
    /// сразу полем `additionalContext`; `pre-tool` и `post-tool` — по-прежнему в очередь (вставку
    /// в короткий результат инструмента `post-tool` делает сам, [`output::Output::ToolResult`]).
    pub fn defers(&self, kind: Kind) -> bool {
        self.agent.defers(kind) && !(self.inject && kind == Kind::SessionStart)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(".zeroaimemory").join("cache")
    }

    pub fn log_path(&self) -> PathBuf {
        self.root
            .join(".zeroaimemory")
            .join("logs")
            .join("hooks.log")
    }

    /// Настройки типов подсказок (R5).
    pub fn settings(&self) -> Settings {
        let home = read_flags(&self.home.join(".zeroaimemory").join("config.toml"), self);
        let project = read_flags(&self.root.join(".zeroaimemory").join("config.toml"), self);
        let keys = project.keys.over(home.keys);
        if let Some(p) = keys.holdout
            && !(0.0..=HOLDOUT_MAX).contains(&p)
        {
            self.log(&format!(
                "hooks.holdout = {p} вне 0..={HOLDOUT_MAX}: контрольной группы нет"
            ));
        }
        if let Some(v) = keys.snapshot_tail_kb
            && !SNAPSHOT_TAIL_KB_RANGE.contains(&v)
        {
            self.log(&format!(
                "hooks.snapshot_tail_kb = {v} вне 64..=16384: {SNAPSHOT_TAIL_KB}"
            ));
        }
        if let Some(v) = keys.snapshot_ms
            && !SNAPSHOT_MS_RANGE.contains(&v)
        {
            self.log(&format!(
                "hooks.snapshot_ms = {v} вне 5..=5000: {SNAPSHOT_MS}"
            ));
        }
        if let Some(v) = keys.subagent_min_actions
            && !SUBAGENT_MIN_ACTIONS_RANGE.contains(&v)
        {
            self.log(&format!(
                "hooks.subagent_min_actions = {v} вне 1..=10000: {SUBAGENT_MIN_ACTIONS}"
            ));
        }
        let (server, preprocess) = cache::read_server_hooks(self).unwrap_or_default();
        Settings {
            client: project.flags.over(home.flags),
            server,
            keys,
            preprocess,
        }
    }

    /// Бюджет хука, мс ([`Env::budget`]: таблица M8.7 §2.1 и срок агента §2.2); отладочная сборка
    /// или фича `test-hooks` — `ZAM_TEST_HOOK_BUDGET_MS` (сильнее и срока агента).
    pub fn budget_ms(&self) -> u64 {
        #[allow(unused_mut)]
        let mut budget = self.budget;
        // щедрый бюджет для тестов содержимого (отладочная сборка под нагрузкой; повторное
        // ревью 8a M6, п. 3) — отладочная сборка или фича `test-hooks`
        #[cfg(any(feature = "test-hooks", debug_assertions))]
        if let Some(ms) = std::env::var("ZAM_TEST_HOOK_BUDGET_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            budget = ms;
        }
        budget
    }

    /// Остаток всего бюджета хука от старта процесса (без резерва HTTP).
    pub fn budget_left(&self) -> Duration {
        Duration::from_millis(self.budget_ms()).saturating_sub(self.started.elapsed())
    }

    /// Абсолютный срок HTTP хука: старт процесса + бюджет − [`HTTP_RESERVE_MS`]. К этому моменту
    /// кончаются все запросы хука, когда бы они ни начались.
    pub fn http_deadline(&self) -> Instant {
        self.started + Duration::from_millis(self.budget_ms().saturating_sub(HTTP_RESERVE_MS))
    }

    /// Остаток бюджета на HTTP — до [`Env::http_deadline`]; вышел — `None`.
    pub fn http_left(&self) -> Option<Duration> {
        self.http_deadline()
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }

    /// Строка агенту, когда у хука нет токена для найденного адреса (M7 §4.4; финальное ревью
    /// M7.1, M-4): адрес-псевдоним после обновления (IP в блоке, имя хоста в домашнем `url`)
    /// молча лишал дайджеста и подсказок — причина была только в `hooks.log`. Прочие причины
    /// отказа клиента — только в журнале; токены других адресов не печатаются.
    pub fn missing_token_note(&self) -> Option<String> {
        let r =
            locate::resolve(&Flags::default(), &super::zam_env(), &self.cwd, &self.home).ok()?;
        let url = r.url?;
        if r.token.is_some() {
            return None;
        }
        Some(format!(
            "ZeroAIMemory: {}",
            super::missing_token(&url.value, r.other_server_keys).msg
        ))
    }

    /// Клиент API со сроком [`Env::http_deadline`] на все его запросы (клиент можно
    /// переиспользовать и делить между потоками: второго срока не будет); нет адреса, токена или
    /// времени — `None` (причина — в журнал).
    pub fn client(&self) -> Option<Client> {
        self.client_within(Duration::MAX)
    }

    /// [`Env::client`] со своим сроком внутри бюджета хука: все запросы клиента кончаются не
    /// позже чем через `cap` от его создания и не позже [`Env::http_deadline`] (`POST
    /// /code/impact` у `checkpoint`, метка контрольной группы, `PUT` снимка).
    pub fn client_within(&self, cap: Duration) -> Option<Client> {
        self.client_at(|| {
            self.http_left()?;
            let hook = self.http_deadline();
            Some(
                Instant::now()
                    .checked_add(cap)
                    .map_or(hook, |own| own.min(hook)),
            )
        })
    }

    /// Клиент API с абсолютным сроком `at` **вне** бюджета хука (M8.4 §3: справку
    /// препроцессинга `prompt` ждёт `budget_ms + 1500` мс — дольше своего бюджета; очереди и
    /// сверка кэша того же вызова идут клиентом [`Env::client`] в прежнем бюджете). Срок уже
    /// вышел, нет адреса или токена — `None` (причина — в журнал).
    pub fn client_until(&self, at: Instant) -> Option<Client> {
        self.client_at(|| at.checked_duration_since(Instant::now()).map(|_| at))
    }

    /// Клиент API со сроком `at()` (вычисляется после поиска настроек подключения: срок
    /// отсчитывается от создания клиента); `None` из `at` — срок вышел (строка
    /// [`zam_core::HOOK_BUDGET_SPENT`] в журнал).
    fn client_at(&self, at: impl FnOnce() -> Option<Instant>) -> Option<Client> {
        let r = match locate::resolve(&Flags::default(), &super::zam_env(), &self.cwd, &self.home) {
            Ok(r) => r,
            Err(e) => {
                self.log(&format!("настройки подключения: {e}"));
                return None;
            }
        };
        let Some(url) = r.url else {
            self.log("не заданы адрес сервера или токен");
            return None;
        };
        // токена этого адреса нет — подсказка `zam init` (M7 §4.4)
        let Some(token) = r.token else {
            self.log(&super::missing_token(&url.value, r.other_server_keys).msg);
            return None;
        };
        if let Err(e) = locate::check_url(&url.value) {
            self.log(&e);
            return None;
        }
        let Some(at) = at() else {
            // сколько прошло от старта процесса — для разбора промаха (журнал задачи 5 M6)
            self.log(&format!(
                "{} (прошло {} мс)",
                zam_core::HOOK_BUDGET_SPENT,
                self.started.elapsed().as_millis()
            ));
            return None;
        };
        let mut c = Client::with_timeouts(
            &url.value,
            &token.value,
            self.solution.as_ref().map(|s| s.id.clone()),
            Timeouts::Deadline(at),
        );
        // повторы при сбое сети и метка недоступности (M8.9 T10); выключены тестовой
        // `ZAM_TEST_NET_RETRY=0` — и метка тоже
        if !crate::client::test_retry_off() {
            c.set_reach(Some(reach::HookReach::shared(self, &url.value)));
        }
        Some(c)
    }

    /// Адрес сервера без сети (для сверки кэша): `None` — не задан.
    pub fn server_url(&self) -> Option<String> {
        locate::resolve(&Flags::default(), &super::zam_env(), &self.cwd, &self.home)
            .ok()
            .and_then(|r| r.url)
            .map(|u| u.value)
    }

    /// Строка в `hooks.log` (ротация по [`LOG_MAX`]); сбой журнала молча игнорируется.
    /// Текст промптов, команд и содержимого файлов сюда не передаётся.
    pub fn log(&self, msg: &str) {
        log_line(&self.log_path(), self.kind.as_str(), msg);
    }
}

/// Строка `<время> <источник> <текст>` в журнал хуков `path` (ротация по [`LOG_MAX`]); сбой
/// журнала молча игнорируется. Пишут хуки ([`Env::log`]), фоновая `zam code sync` и фоновый
/// `zam update` (замок занят дольше срока, M8.10 §11, D60).
pub fn log_line(path: &Path, source: &str, msg: &str) {
    let _ = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() >= LOG_MAX) {
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let line = format!(
            "{} {source} {}\n",
            cache::now_rfc3339(),
            msg.replace(['\r', '\n'], " ")
        );
        f.write_all(line.as_bytes())
    })();
}

/// Корень проекта (fix round 1, m-6; fix round 2): ближайший вверх от `cwd` каталог с
/// `.zeroaimemory/` (кроме домашнего — там `~/.zeroaimemory/config.toml` пользователя) или с
/// `solution.toml` (как [`locate::find_solution`], решение в подкаталоге монорепо), иначе корень
/// git (каталог с `.git` — каталогом или файлом у worktree), иначе сам `cwd`.
pub fn project_root(cwd: &Path, home: &Path) -> PathBuf {
    let git = || crate::locate::ancestors(cwd).find(|d| d.join(".git").exists());
    marked_root(cwd, home)
        .or_else(git)
        .unwrap_or(cwd)
        .to_path_buf()
}

/// Ближайший вверх от `cwd` каталог с `.zeroaimemory/` (кроме домашнего) или `solution.toml`.
fn marked_root<'a>(cwd: &'a Path, home: &Path) -> Option<&'a Path> {
    crate::locate::ancestors(cwd).find(|d| {
        (*d != home && d.join(".zeroaimemory").is_dir()) || d.join("solution.toml").is_file()
    })
}

/// Проект подключён к памяти (M8): вверх от `cwd` есть `.zeroaimemory/` (не домашний — там
/// настройки пользователя) или `solution.toml`. Хуки, общие для всех проектов пользователя
/// ([`Agent::global_hooks`], Kimi Code), в проекте без памяти молчат: без сети, без кэша и
/// журнала (иначе каждый проект пользователя получил бы `.zeroaimemory/` и сессию на сервере).
pub fn has_memory(cwd: &Path, home: &Path) -> bool {
    marked_root(cwd, home).is_some()
}

/// Сессия журнала событий и показов хука инструмента (M8.8): вход с `agent_id` — хук внутри
/// субагента (Claude Code передаёт `agent_id` хукам инструментов субагента) — сессия субагента
/// `<session_id>:<agent_id>` ([`subagent_start::subagent_session_id`]); иначе — `session_id`.
/// Маркер правок, очередь изменённых файлов и очередь запусков субагентов остаются у родителя.
pub fn journal_session(inp: &Input) -> Option<String> {
    let parent = inp.session_id.as_deref()?;
    let agent: String = inp
        .str("agent_id")
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    Some(if agent.is_empty() {
        parent.to_string()
    } else {
        subagent_start::subagent_session_id(parent, &agent)
    })
}

/// Запуск хука: всегда код 0 (fail-open); паника перехватывается и пишется в журнал.
pub fn run(kind: Kind, agent: Agent, started: Instant) -> u8 {
    // сообщение паники не должно уходить агенту в stderr
    std::panic::set_hook(Box::new(|_| {}));
    // действия «после вывода» — в потоке хука (`thread_local`): к началу хука их нет
    debug_assert!(
        output::none_pending(),
        "действия после вывода остались от прошлого хука"
    );
    let raw = input::read_stdin();
    let res = std::panic::catch_unwind(|| handle(kind, agent, started, &raw));
    let (out, env) = match res {
        Ok(o) => o,
        Err(p) => {
            let cwd = std::env::current_dir().unwrap_or_default();
            Env::new(kind, agent, started, cwd, super::home_dir())
                .log(&format!("паника: {}", output::panic_text(p.as_ref())));
            (Output::Empty, None)
        }
    };
    #[cfg(debug_assertions)]
    test_panic_after_emit();
    // действия «после вывода» (M8.10 §11, D50: отметка «итог обновления показан») — только
    // после успешной записи stdout; вывода нет (тишина, очередь Kimi — там свои) — отбрасываются.
    // Паника действия — строка в журнал, код выхода остаётся 0 (вывод уже у агента)
    let text = out.render(agent);
    output::emit_to(&mut std::io::stdout().lock(), &text, |msg| {
        let log = |e: &Env| e.log(&format!("паника после вывода: {msg}"));
        match &env {
            Some(e) => log(e),
            None => log(&Env::new(
                kind,
                agent,
                started,
                std::env::current_dir().unwrap_or_default(),
                super::home_dir(),
            )),
        }
    });
    // счётчик сетевых вызовов и срывов (M8.7 §2.6) — после вывода: агенту ответ не задерживает;
    // паника записи — строка в журнал, код выхода остаётся 0 (вывод уже у агента; правка
    // рецензии T13а, Minor A9 — как у действий «после вывода»)
    if let Some(env) = env.filter(|e| e.kind != Kind::Late) {
        let deadlines = crate::client::take_deadline_log();
        let rec = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            stat::record(&env, &deadlines)
        }));
        if let Err(p) = rec {
            env.log(&format!(
                "паника после вывода: счётчик хуков: {}",
                output::panic_text(p.as_ref())
            ));
        }
    }
    test_timing(kind, started);
    0
}

/// `POST /recall` хука (M8.7 §2.3): в теле — `timeout_ms`, остаток срока клиента минус
/// [`RECALL_SLACK_MS`] (сервер ограничивает его своим `recall.max_timeout_ms`): ответ не будет
/// частичным только из-за серверного срока `recall.timeout_ms` (2000 мс, у прежних серверов —
/// 200 мс). Остаток — перед каждой попыткой: повтор после сбоя сети шлёт меньший `timeout_ms`, чем
/// первая попытка (M8.9, волна правок стыков, W1; повтор с окном меньше `SILENT_MIN` не
/// начинается, `client::retry`). Клиент без срока — тело как есть. Сервер старше M8.7 с пределом
/// поля меньше остатка отвечает 400 про `timeout_ms` — повтор без поля (сервер соберёт в свой
/// срок, как раньше) и строка в журнал.
pub fn post_recall(env: &Env, client: &Client, body: &Value) -> Result<Value, CliError> {
    post_recall_with(env, client, body, RECALL_SLACK_MS)
}

/// Подтверждения показа Kimi Code (M8.10 §4.2) уже несёт запрос `/recall` этого процесса: у
/// `prompt` пакет восстановления и подсказки запроса идут параллельно — подтверждения уходят
/// одним запросом (после сжатия — пакетом восстановления, [`post_recall_with`]).
static ACKS_SENDING: AtomicBool = AtomicBool::new(false);

/// [`post_recall`] с запасом `slack_ms` между `timeout_ms` и сроком клиента: справке
/// препроцессинга — [`DEEP_RESERVE_MS`] + [`RECALL_SLACK_MS`] (сервер собирает справку до
/// `timeout_ms`, а затем ещё собирает ответ).
///
/// Kimi Code (M8.10 §4.2): подтверждения показа сессии тела (`session_id`,
/// [`deferred::acks`]) — полем `ack`; ответ 2xx снимает отправленные ([`deferred::clear_acks`]),
/// сбой оставляет их следующему запросу. Хук сбоя не ждёт и не падает: подсказки — как без
/// подтверждений. Сессия сжата и пакет восстановления не выдан ([`deferred::compacted`]) — их
/// несёт только `event: recovery` (сервер пишет их в эпоху до сжатия), а параллельный
/// `/recall(prompt)` и прочие запросы — нет: подсказки, потерянные вместе с контекстом, не
/// считаются показанными в новом (review T8 N1). Метка снимается после ответа пакету
/// восстановления, когда отправленное уже снято.
pub fn post_recall_with(
    env: &Env,
    client: &Client,
    body: &Value,
    slack_ms: u64,
) -> Result<Value, CliError> {
    let session = body["session_id"].as_str().filter(|id| {
        env.agent == Agent::Kimi
            && (body["event"] == "recovery" || !deferred::compacted(env, Some(id)))
    });
    let sent = match session {
        Some(id) if !ACKS_SENDING.swap(true, Ordering::SeqCst) => {
            let a = deferred::acks(env, id);
            if a.is_empty() {
                ACKS_SENDING.store(false, Ordering::SeqCst);
            }
            a
        }
        _ => Vec::new(),
    };
    if sent.is_empty() {
        return post_recall_raw(env, client, body, slack_ms);
    }
    let mut with_ack = body.clone();
    with_ack["ack"] = serde_json::json!(sent);
    let r = post_recall_raw(env, client, &with_ack, slack_ms);
    if let (Ok(_), Some(id)) = (&r, session) {
        deferred::clear_acks(env, id, &sent);
    }
    ACKS_SENDING.store(false, Ordering::SeqCst);
    r
}

/// [`post_recall_with`] без подтверждений показа.
fn post_recall_raw(
    env: &Env,
    client: &Client,
    body: &Value,
    slack_ms: u64,
) -> Result<Value, CliError> {
    if client.deadline_left().is_none() {
        return client.post_json("/recall", body).and_then(read_json);
    }
    let timed = || {
        let left = client.deadline_left().unwrap_or_default().as_millis() as u64;
        let mut b = body.clone();
        b["timeout_ms"] = serde_json::json!(left.saturating_sub(slack_ms).max(left / 2).max(1));
        b
    };
    match client.post_json_each("/recall", timed).and_then(read_json) {
        Err(e)
            if e.http_status() == Some(400)
                && e.problem
                    .as_ref()
                    .and_then(|p| p["detail"].as_str())
                    .is_some_and(|d| d.contains("timeout_ms")) =>
        {
            env.log("recall: сервер не принял timeout_ms — повтор без поля");
            client.post_json("/recall", body).and_then(read_json)
        }
        r => r,
    }
}

/// Тестовый канал времени (только отладочная сборка и фича `test-hooks`, как
/// `ZAM_TEST_HOOK_BUDGET_MS`): `ZAM_TEST_HOOK_TIMING` — файл, в который хук после вывода дописывает
/// строку `<команда> <микросекунды от старта процесса>`. Тесты времени сверяют с бюджетом хука
/// это время — внутри процесса, от того же `started`, что и бюджет, — а не время запуска и выхода
/// отладочного exe.
fn test_timing(kind: Kind, started: Instant) {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(path) = std::env::var_os("ZAM_TEST_HOOK_TIMING") {
        let line = format!("{} {}\n", kind.as_str(), started.elapsed().as_micros());
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| f.write_all(line.as_bytes()));
    }
    #[cfg(not(any(feature = "test-hooks", debug_assertions)))]
    let _ = (kind, started);
}

/// Тестовая подмена (только отладочная сборка — бинарник интеграционных тестов):
/// `ZAM_TEST_PANIC_AFTER_EMIT` — действие «после вывода», которое паникует, и следующее за ним,
/// которое дописывает строку `после паники` в `hooks.log` (правка рецензии T12, Minor 2: паника
/// действия не меняет код выхода, остальные действия выполняются).
#[cfg(debug_assertions)]
fn test_panic_after_emit() {
    if std::env::var_os("ZAM_TEST_PANIC_AFTER_EMIT").is_none() {
        return;
    }
    output::on_emitted(|| panic!("проверка: паника после вывода"));
    let cwd = std::env::current_dir().unwrap_or_default();
    let env = Env::new(
        Kind::Prompt,
        Agent::Claude,
        Instant::now(),
        cwd,
        super::home_dir(),
    );
    output::on_emitted(move || env.log("после паники"));
}

/// Хук агента `agent` запущен не агентом, а моделью командой оболочки (0.0.37-m9.1.1): у Codex
/// — есть непустая [`zam_core::CODEX_TOOL_CALL_ENV`] (её Codex ставит командам модели, хукам —
/// нет: их окружение — снимок сессии без неё, `shell_snapshot.rs`). У прочих агентов признака
/// нет — `false`.
fn model_command(agent: Agent) -> bool {
    agent == Agent::Codex
        && std::env::var_os(zam_core::CODEX_TOOL_CALL_ENV).is_some_and(|v| !v.is_empty())
}

/// Хук целиком: вывод и окружение (для счётчика вызовов после вывода; входа нет — `None`).
fn handle(kind: Kind, agent: Agent, started: Instant, raw: &input::Raw) -> (Output, Option<Env>) {
    if model_command(agent) {
        // Д3 живой проверки 2026-12-09 (i:01M9D982YMEZ79CHNKFH2BV8E2): агент без хуков сам звал
        // `zam hook session-start` с выдуманным id — на сервере плодились сессии. Хук не работает,
        // а модели — подсказка (stderr команды она видит)
        eprintln!(
            "zam hook запускает сам агент как хук, а не модель командой: вызов пропущен. Память — \
             через MCP memory_* или команды zam (zam recall session_start, zam search)."
        );
        return (Output::Empty, None);
    }
    let Some(inp) = Input::parse(raw).map(|i| i.for_agent(agent)) else {
        return (Output::Empty, None);
    };
    if !kind.accepts(&inp.event) {
        return (Output::Empty, None);
    }
    let cwd = inp
        .cwd
        .clone()
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let home = super::home_dir();
    // хуки, общие для всех проектов пользователя (Kimi Code): проект без памяти — тишина без
    // сети, кэша и журнала (M8)
    let outside = agent.global_hooks() && !has_memory(&cwd, &home);
    // посредник памяти (M9.1 §9.3, §9.4): проверка надзирателя и аварийный возврат — у
    // `session-start` и `prompt`, до работы хука, без сети; и вне проектов памяти — посредник
    // общий для всех проектов (решение контроллера M9.1). Вне проектов вывод `session-start` Kimi
    // не доходит (очереди сессии нет) — заметку покажет следующий хук
    // сессия Codex или Kimi Code уже в контрольной группе (маркер есть): канал у них один —
    // контекст модели, заметка до человека не дойдёт — её не брать, а не брать и снимать отметку
    // (решение контроллера M9.1, рецензия задачи 10)
    let proxy_hook = matches!(kind, Kind::SessionStart | Kind::Prompt);
    let quiet = proxy_hook
        && !outside
        && agent != Agent::Claude
        && inp.session_id.as_deref().is_some_and(|id| {
            let cache = project_root(&cwd, &home)
                .join(".zeroaimemory")
                .join("cache");
            cache::holdout_in(&cache, id).is_file()
        });
    let can_note = !(outside && kind == Kind::SessionStart) && !quiet;
    let proxy_note = if proxy_hook {
        proxy::ensure(&home, can_note, inp.session_id.as_deref())
    } else {
        None
    };
    if outside {
        let out = match &proxy_note {
            Some(note) if can_note => {
                proxy::with_note(agent, &inp.event, Output::Empty, &note.text)
            }
            _ => Output::Empty,
        };
        return (out, None);
    }
    let mut env = Env::new(kind, agent, started, cwd, home);
    // заметку этот хук отметил показанной — до человека она дойдёт, только если сессия не в
    // контрольной группе Codex и Kimi Code; её узнаём после работы хука (маркер ставит и сам
    // `session-start`)
    let note_marked = proxy_note.as_ref().is_some_and(|n| n.marked);
    match proxy_note {
        // заведомо контрольная группа: заметка — только в журнал хуков, отложенной она остаётся
        Some(n) if quiet => env.log(&format!(
            "посредник памяти: заметка не показана (контрольная группа): {}",
            n.text
        )),
        n => env.proxy_note = n.map(|n| n.text),
    }
    // действующий бюджет (M8.7 §2.2): таблица и срок хука у агента; `session-start` закрепляет
    // сроки за сессией
    let t = agent_timeout::resolve(&env, &inp);
    env.budget = t.budget_ms;
    env.agent_ms = t.agent_ms;
    env.stale = t.stale;
    env.raised = t.raised;
    env.compact_prompt = t.compact_prompt;
    env.start_hooks = t.start;
    // Kimi Code ≥ порога (M8.10 §4.3): `session-start` сверяет версию Kimi (проба — только при
    // смене бинарника), `post-tool` читает кэш версии
    env.inject = kimi_version::decide(&env, inp.session_id.as_deref());
    let settings = env.settings();
    let out = match kind {
        Kind::SessionStart => session_start::run(&env, &inp, &settings),
        Kind::Prompt => prompt::run(&env, &inp, &settings),
        Kind::PreTool => pre_tool::run(&env, &inp, &settings),
        Kind::PostTool => post_tool::run(&env, &inp, &settings),
        Kind::Checkpoint => checkpoint::run(&env, &inp, &settings),
        Kind::SubagentStart => subagent_start::run(&env, &inp, &settings),
        Kind::SubagentStop => subagent_stop::run(&env, &inp, &settings),
        Kind::Late => late::run(&env, &inp),
    };
    // доставка с опозданием (M8.7 §2.4): `pre-tool`, `post-tool` и `Stop` — перед своим текстом
    // (`prompt` берёт её сам: её место вычитается из канала ответа сервера)
    let out = late::merge(&env, &inp, out);
    // контрольная группа A/B (M6 §12): сессия с маркером — тишина у всех хуков (служебная
    // работа выше уже сделана)
    if inp
        .session_id
        .as_deref()
        .is_some_and(|id| cache::is_holdout(&env, id))
    {
        // заметка об аварийном возврате посредника — и здесь, но только каналом человека: у
        // Claude Code — `systemMessage` без контекста; у Codex и Kimi канал один (контекст модели)
        // — только журнал (решение контроллера M9.1)
        let out = match &env.proxy_note {
            Some(note) if agent == Agent::Claude => Output::Note { note: note.clone() },
            // Codex и Kimi: заметка — только в журнал, отметка «показана» снимается: её покажет
            // команда человека в терминале (решение контроллера M9.1)
            Some(_) if note_marked => {
                proxy::unnote(&env.home);
                Output::Empty
            }
            _ => Output::Empty,
        };
        return (out, Some(env));
    }
    // Kimi Code: вывод, который агент не берёт, — в очередь сессии до следующего `prompt` (M8);
    // вставка в результат инструмента (M8.10 §4.3) уже выдана — её агент берёт. Блокировку
    // `PreToolUse` откладывать нельзя: Kimi принимает её немедленным JSON-ответом.
    if env.defers(kind) && !matches!(out, Output::ToolResult { .. } | Output::Block { .. }) {
        // действия «после вывода» (D50) — после записи в очередь: её выдаст следующий `prompt`
        if deferred::push(&env, inp.session_id.as_deref(), &out) {
            output::run_emitted(|msg| env.log(&format!("паника после вывода: {msg}")));
        } else {
            output::drop_emitted();
        }
        return (Output::Empty, Some(env));
    }
    (out, Some(env))
}

/// Переменная, по которой видно, что `zam` запустил Codex (не настройка пользователя вроде
/// `CODEX_HOME` или `CODEX_API_KEY`): переменные Codex из [`zam_core::AGENT_ENV_VARS`] — один
/// список с тестами и smoke (финальное ревью M4, M-7). ⚠️ документацией Codex не подтверждены,
/// взяты из его исходников (песочница команд) — проверить на машине владельца.
fn codex_runtime_var(name: &str) -> bool {
    name.starts_with("CODEX_") && zam_core::AGENT_ENV_VARS.contains(&name)
}

/// Команду запустил агент (fix round 1, I-1): `CLAUDECODE=1` (Claude Code ставит её в
/// подпроцессах инструментов Bash/PowerShell и хуков — документировано), переменные Codex
/// ([`codex_runtime_var`]), id сессии Kimi Code в окружении его `Bash`
/// ([`zam_core::KIMI_SESSION_ENV`], M8.3) или явный `ZAM_AGENT=1`.
pub fn launched_by_agent(get: &impl Fn(&str) -> Option<String>, names: &[String]) -> bool {
    let one = |k: &str| get(k).is_some_and(|v| v.trim() == "1");
    one("CLAUDECODE")
        || one(zam_core::AGENT_FLAG_ENV)
        || names.iter().any(|n| codex_runtime_var(n))
        || session_var(get(zam_core::KIMI_SESSION_ENV)).is_some()
}

/// Id сессии из переменной: непустой, до 128 печатных символов.
pub(crate) fn session_var(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control))
}

/// Сессия для `X-Zam-Session` команд `zam` (см. `cmd::connect`): `ZAM_SESSION` (`-` — без
/// сессии), иначе при запуске агентом — `KIMI_CODE_SESSION_ID` (M8.3: id сессии самого агента
/// Kimi Code, точнее общего для агентов проекта `session.json`; без неё запись `zam log` из
/// `Bash` Kimi шла без сессии, `memory_writes` сессии хуков не рос и `checkpoint` напоминал
/// зря), `CODEX_SESSION_ID` (поправка 0.0.37-m9.1.1: id корневой сессии Codex — тот же, что у его
/// хуков; без доверия проекту хуков нет, и сессию команды знают только по нему), затем `current` (свежий `session.json` сессии хуков, ≤ 12 ч) и запасной
/// `CLAUDE_CODE_SESSION_ID` (⚠️ переменная из журнала изменений Claude Code 2.1.132, в
/// справочнике не описана; fix round 2); человек — без сессии.
pub fn agent_session_from(
    get: impl Fn(&str) -> Option<String>,
    names: &[String],
    current: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if let Some(v) = get(zam_core::SESSION_ENV) {
        if v.trim() == "-" {
            return None;
        }
        if let Some(s) = session_var(Some(v)) {
            return Some(s);
        }
    }
    if !launched_by_agent(&get, names) {
        return None;
    }
    session_var(get(zam_core::KIMI_SESSION_ENV))
        .or_else(|| session_var(get(zam_core::CODEX_SESSION_ENV)))
        .or_else(current)
        .or_else(|| session_var(get("CLAUDE_CODE_SESSION_ID")))
}

/// Процентное кодирование сегмента пути URL (id сессии в `/sessions/{id}`).
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Первые `max` байт строки по границе символа.
pub fn head_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Заголовок записи в строке хука агенту: маска секретов `zam-secrets` **до** обрезки (иначе
/// разрезанный границей ключ маска не узнала бы) и не длиннее `max` символов (задача 5 M7.1;
/// сервер M7.1 уже маскирует заголовки для токена — здесь ещё и для старого сервера).
pub fn shown_title(title: &str, max: usize) -> String {
    zam_secrets::mask_text(title).chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.9, волна правок стыков, W1: запас `timeout_ms` справки препроцессинга покрывает резерв
    /// сервера на сборку ответа — копия клиента равна константе сервера.
    #[test]
    fn deep_reserve_matches_server() {
        assert_eq!(DEEP_RESERVE_MS, zam_server::api::recall::DEEP_RESERVE_MS);
    }

    #[test]
    fn flags_layering_project_over_home() {
        let home = HookFlags {
            prompt: Some(false),
            pre_tool: Some(false),
            ..HookFlags::default()
        };
        let project = HookFlags {
            prompt: Some(true),
            ..HookFlags::default()
        };
        let s = Settings {
            client: project.over(home),
            server: HookFlags {
                checkpoint: Some(false),
                ..HookFlags::default()
            },
            keys: ClientKeys::default(),
            preprocess: None,
        };
        assert!(s.on(Kind::Prompt));
        assert!(!s.on(Kind::PreTool));
        assert!(!s.on(Kind::Checkpoint));
        assert!(s.client_on(Kind::Checkpoint));
        assert!(s.on(Kind::SessionStart));
    }

    /// `[hooks]` с ключами клиента (M6 §12): типы подсказок и ключи — из одной таблицы, проект
    /// сильнее домашнего; `holdout` вне 0..=0,5 — 0.
    #[test]
    fn client_keys_parsed_and_layered() {
        let parse = |t: &str| toml::from_str::<ConfigFile>(t).unwrap().hooks;
        let home = parse("[hooks]\nprompt = false\ncheckpoint_impact = true\nholdout = 0.2\n");
        let project = parse("[hooks]\nholdout = 0.5\n");
        let s = Settings {
            client: project.flags.over(home.flags),
            server: HookFlags::default(),
            keys: project.keys.over(home.keys),
            preprocess: None,
        };
        assert!(!s.on(Kind::Prompt));
        assert!(s.checkpoint_impact());
        assert_eq!(s.holdout(), 0.5);
        let bad = Settings {
            keys: parse("[hooks]\nholdout = 0.9\n").keys,
            ..Settings::default()
        };
        assert_eq!(bad.holdout(), 0.0);
        assert!(!Settings::default().checkpoint_impact());
        assert_eq!(Settings::default().holdout(), 0.0);
        // неизвестный ключ (конфигурация новее клиента) — пропускается
        assert_eq!(parse("[hooks]\nfuture = 1\n").keys, ClientKeys::default());
        // снимок сессии (M6 §8а): умолчания, слой проекта, вне диапазона — умолчание
        let d = Settings::default();
        assert!(d.session_snapshot());
        assert_eq!((d.snapshot_tail_kb(), d.snapshot_ms()), (2048, 250));
        let home = parse("[hooks]\nsession_snapshot = false\nsnapshot_tail_kb = 64\n");
        let project = parse("[hooks]\nsnapshot_ms = 50\n");
        let s = Settings {
            keys: project.keys.over(home.keys),
            ..Settings::default()
        };
        assert!(!s.session_snapshot());
        // сохранённые 5–50 мс остаются в силе (M8.9 T10)
        assert_eq!((s.snapshot_tail_kb(), s.snapshot_ms()), (64, 50));
        let top = Settings {
            keys: parse("[hooks]\nsnapshot_ms = 5000\n").keys,
            ..Settings::default()
        };
        assert_eq!(top.snapshot_ms(), 5000);
        let bad = Settings {
            keys: parse("[hooks]\nsnapshot_tail_kb = 1\nsnapshot_ms = 5001\n").keys,
            ..Settings::default()
        };
        assert_eq!((bad.snapshot_tail_kb(), bad.snapshot_ms()), (2048, 250));
        // у снимка перед сжатием и концом сессии — не меньше 1000 мс
        use zam_core::snapshot::SnapTrigger as T;
        for t in [T::PreCompact, T::PostCompact, T::SessionEnd] {
            assert_eq!(snapshot_ms_for(50, t), 1000, "{t:?}");
            assert_eq!(snapshot_ms_for(250, t), 1000, "{t:?}");
            assert_eq!(snapshot_ms_for(3000, t), 3000, "{t:?}");
        }
        for t in [T::Stop, T::SessionStartCompact, T::CatchUp] {
            assert_eq!(snapshot_ms_for(50, t), 50, "{t:?}");
            assert_eq!(snapshot_ms_for(250, t), 250, "{t:?}");
        }
        // M8.7: доставка с опозданием и охлаждение напоминания `Stop`
        let d = Settings::default();
        assert_eq!(d.remind_cooldown_min(), 60);
        let k = Settings {
            keys: parse("[hooks]\nlate_delivery = false\nremind_cooldown_min = 15\n").keys,
            ..Settings::default()
        };
        assert!(!k.late_delivery());
        assert_eq!(k.remind_cooldown_min(), 15);
        let bad = Settings {
            keys: parse("[hooks]\nremind_cooldown_min = 0\n").keys,
            ..Settings::default()
        };
        assert_eq!(bad.remind_cooldown_min(), 60);
    }

    #[test]
    fn segment_encoding_and_head() {
        assert_eq!(encode_segment("a-b_c.1"), "a-b_c.1");
        assert_eq!(encode_segment("a/b c"), "a%2Fb%20c");
        assert_eq!(head_bytes("абв", 3), "а");
        assert_eq!(head_bytes("abc", 10), "abc");
    }

    #[test]
    fn project_root_prefers_zeroaimemory_then_git() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-root");
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let repo = home.join("repo");
        let sub = repo.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        // домашний .zeroaimemory — не корень, ближе — git (файл .git у worktree); случай «нет
        // ничего — cwd» здесь не проверить: каталог тестов лежит внутри git самого проекта
        std::fs::write(repo.join(".git"), "gitdir: x").unwrap();
        assert_eq!(project_root(&sub, &home), repo);
        std::fs::create_dir_all(repo.join("a/.zeroaimemory")).unwrap();
        assert_eq!(project_root(&sub, &home), repo.join("a"));
        // решение M0 (`solution.toml` без `.zeroaimemory/`) в подкаталоге монорепо
        std::fs::write(sub.join("solution.toml"), "").unwrap();
        let deep = sub.join("c");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(project_root(&deep, &home), sub);
    }

    #[test]
    fn agent_session_rules() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let names =
            |pairs: &[(&str, &str)]| pairs.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>();
        let cur = || Some("hook-s".to_string());
        // человек: без сессии, даже если файл есть
        let p: &[(&str, &str)] = &[("CODEX_HOME", "/x")];
        assert_eq!(
            agent_session_from(env(&[("CODEX_HOME", "/x")]), &names(p), cur),
            None
        );
        // Claude Code
        let p: &[(&str, &str)] = &[("CLAUDECODE", "1")];
        assert_eq!(
            agent_session_from(env(&[("CLAUDECODE", "1")]), &names(p), cur).as_deref(),
            Some("hook-s")
        );
        let p: &[(&str, &str)] = &[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", "cc")];
        // session.json сильнее CLAUDE_CODE_SESSION_ID, без файла — запасной вариант
        assert_eq!(
            agent_session_from(
                env(&[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", "cc")]),
                &names(p),
                cur
            )
            .as_deref(),
            Some("hook-s")
        );
        assert_eq!(
            agent_session_from(
                env(&[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", "cc")]),
                &names(p),
                || None
            )
            .as_deref(),
            Some("cc")
        );
        // Codex и ZAM_AGENT
        let p: &[(&str, &str)] = &[("CODEX_SANDBOX", "seatbelt")];
        assert_eq!(
            agent_session_from(env(&[("CODEX_SANDBOX", "seatbelt")]), &names(p), cur).as_deref(),
            Some("hook-s")
        );
        let p: &[(&str, &str)] = &[("ZAM_AGENT", "1")];
        assert_eq!(
            agent_session_from(env(&[("ZAM_AGENT", "1")]), &names(p), cur).as_deref(),
            Some("hook-s")
        );
        // M8.3: Kimi Code — признак и сессия из `KIMI_CODE_SESSION_ID` окружения его `Bash`;
        // свой id агента сильнее общего `session.json`, пустой — не признак
        let kimi: &[(&str, &str)] = &[("KIMI_CODE_SESSION_ID", "session_k1")];
        assert!(launched_by_agent(&env(kimi), &names(kimi)));
        assert_eq!(
            agent_session_from(env(kimi), &names(kimi), cur).as_deref(),
            Some("session_k1")
        );
        assert_eq!(
            agent_session_from(env(kimi), &names(kimi), || None).as_deref(),
            Some("session_k1")
        );
        let blank: &[(&str, &str)] = &[("KIMI_CODE_SESSION_ID", " ")];
        assert!(!launched_by_agent(&env(blank), &names(blank)));
        assert_eq!(agent_session_from(env(blank), &names(blank), cur), None);
        // рабочая область Kimi без id сессии — не признак
        let ws: &[(&str, &str)] = &[("KIMI_CODE_WORKSPACE_ID", "wd_x")];
        assert_eq!(agent_session_from(env(ws), &names(ws), cur), None);
        // поправка 0.0.37-m9.1.1: команда модели Codex — сессия корня `CODEX_SESSION_ID` раньше
        // `session.json` хуков
        let cx: &[(&str, &str)] = &[
            ("CODEX_THREAD_ID", "019e-th"),
            ("CODEX_SESSION_ID", "019e-root"),
            ("CODEX_TOOL_CALL_ID", "call_1"),
        ];
        assert!(launched_by_agent(&env(cx), &names(cx)));
        assert_eq!(
            agent_session_from(env(cx), &names(cx), cur).as_deref(),
            Some("019e-root")
        );
        // явный ZAM_SESSION сильнее и у Kimi
        let p: &[(&str, &str)] = &[("KIMI_CODE_SESSION_ID", "session_k1"), ("ZAM_SESSION", "z")];
        assert_eq!(
            agent_session_from(env(p), &names(p), cur).as_deref(),
            Some("z")
        );
        // явный ZAM_SESSION сильнее; «-» — без сессии
        let p: &[(&str, &str)] = &[("ZAM_SESSION", "mine")];
        assert_eq!(
            agent_session_from(env(&[("ZAM_SESSION", "mine")]), &names(p), cur).as_deref(),
            Some("mine")
        );
        let p: &[(&str, &str)] = &[("CLAUDECODE", "1"), ("ZAM_SESSION", "-")];
        assert_eq!(
            agent_session_from(
                env(&[("CLAUDECODE", "1"), ("ZAM_SESSION", "-")]),
                &names(p),
                cur
            ),
            None
        );
    }

    /// M8: Kimi Code — имя сессии, общие хуки, отложенный вывод `session-start`, `pre-tool` и
    /// `post-tool` (не `prompt` и не `checkpoint`); у Claude и Codex — ничего из этого.
    #[test]
    fn kimi_agent_traits() {
        assert_eq!(Agent::Kimi.name(), "kimi-code");
        assert!(Agent::Kimi.global_hooks());
        assert!(!Agent::Claude.global_hooks() && !Agent::Codex.global_hooks());
        for k in [Kind::SessionStart, Kind::PreTool, Kind::PostTool] {
            assert!(Agent::Kimi.defers(k), "{k:?}");
            assert!(!Agent::Claude.defers(k) && !Agent::Codex.defers(k), "{k:?}");
        }
        for k in [Kind::Prompt, Kind::Checkpoint, Kind::SubagentStart] {
            assert!(!Agent::Kimi.defers(k), "{k:?}");
        }
    }

    /// M8.10 §4.3: Kimi ≥ порога (`inject`) — дайджест старта не в очередь, `pre-tool` и
    /// `post-tool` — по-прежнему; без `inject` — как [`Agent::defers`].
    #[test]
    fn env_defers_with_inject() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-defers");
        std::fs::create_dir_all(d.join(".zeroaimemory")).unwrap();
        for kind in [
            Kind::SessionStart,
            Kind::PreTool,
            Kind::PostTool,
            Kind::Prompt,
        ] {
            let mut e = Env::new(kind, Agent::Kimi, Instant::now(), d.clone(), d.join("home"));
            assert!(!e.inject);
            assert_eq!(e.defers(kind), Agent::Kimi.defers(kind), "{kind:?}");
            e.inject = true;
            let want = matches!(kind, Kind::PreTool | Kind::PostTool);
            assert_eq!(e.defers(kind), want, "{kind:?}");
            let c = Env {
                agent: Agent::Claude,
                ..e
            };
            assert!(!c.defers(kind), "{kind:?}");
        }
    }

    /// M8: проект с памятью — `.zeroaimemory/` (не домашний) или `solution.toml` вверх от `cwd`.
    #[test]
    fn has_memory_markers() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-mem");
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let repo = home.join("repo");
        let sub = repo.join("a");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(repo.join(".git"), "gitdir: x").unwrap();
        assert!(
            !has_memory(&sub, &home),
            "домашний .zeroaimemory и git — не память"
        );
        std::fs::write(sub.join("solution.toml"), "").unwrap();
        assert!(has_memory(&sub, &home));
        std::fs::remove_file(sub.join("solution.toml")).unwrap();
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        assert!(has_memory(&sub, &home));
    }

    /// M8.8: хук внутри субагента (`agent_id` во входе) пишет журнал и показы в сессию
    /// субагента; без `agent_id` (или пустой) — в свою; без `session_id` — `None`.
    #[test]
    fn journal_session_by_agent_id() {
        let parse = |extra: &str| {
            let s = format!(r#"{{"hook_event_name":"PostToolUse"{extra}}}"#);
            Input::parse(&input::from_bytes(s.into_bytes())).unwrap()
        };
        assert_eq!(
            journal_session(&parse(r#","session_id":"p1","agent_id":"a7""#)).as_deref(),
            Some("p1:a7")
        );
        assert_eq!(
            journal_session(&parse(r#","session_id":"p1","agent_id":"  ""#)).as_deref(),
            Some("p1")
        );
        assert_eq!(
            journal_session(&parse(r#","session_id":"p1""#)).as_deref(),
            Some("p1")
        );
        assert_eq!(journal_session(&parse(r#","agent_id":"a7""#)), None);
    }

    #[test]
    fn events_per_command() {
        assert!(Kind::PostTool.accepts("PostToolUseFailure"));
        assert!(Kind::PostTool.accepts("PostToolUse"));
        assert!(!Kind::PreTool.accepts("PostToolUse"));
        assert!(Kind::Checkpoint.accepts("PreCompact"));
        // снимок сессии (M6 §8а): новые события `checkpoint`, без вывода
        assert!(Kind::Checkpoint.accepts("PostCompact"));
        assert!(Kind::Checkpoint.accepts("SessionEnd"));
        assert!(!Kind::Checkpoint.accepts("SubagentStop"));
        assert!(Kind::SubagentStart.accepts("SubagentStart"));
        assert!(!Kind::SubagentStart.accepts("SubagentStop"));
        // итог субагента (M8.8)
        assert!(Kind::SubagentStop.accepts("SubagentStop"));
        assert!(!Kind::SubagentStop.accepts("Stop"));
        // служебная команда доставки с опозданием (M8.7 §2.4) — только своё событие
        assert!(Kind::Late.accepts(late::EVENT));
        assert!(!Kind::Late.accepts("SessionStart"));
    }

    /// M8.9 T10: таблица бюджетов — `session-start` по `source`, `checkpoint` по событию; до
    /// разбора входа — не больше 1700 мс (срок агента неизвестен), у хуков без сети — 50 мс.
    #[test]
    fn budget_table_t10() {
        let s = Kind::SessionStart;
        assert_eq!(s.budget_ms(Some("startup")), 15_000);
        assert_eq!(s.budget_ms(Some("clear")), 15_000);
        assert_eq!(s.budget_ms(Some("compact")), 30_000);
        assert_eq!(s.budget_ms(Some("resume")), 30_000);
        assert_eq!(s.budget_ms(None), 15_000);
        assert_eq!(Kind::SubagentStart.budget_ms(None), 15_000);
        assert_eq!(Kind::SubagentStop.budget_ms(None), 15_000);
        assert_eq!(Kind::Prompt.budget_ms(None), 10_000);
        assert_eq!(
            Kind::Prompt.budget_ms(None),
            zam_core::agent_hooks::PROMPT_HOOK_BUDGET_MS
        );
        assert_eq!(Kind::PostTool.budget_ms(None), 10_000);
        assert_eq!(Kind::Checkpoint.budget_ms(Some("Stop")), 10_000);
        for e in ["PreCompact", "PostCompact", "SessionEnd"] {
            assert_eq!(Kind::Checkpoint.budget_ms(Some(e)), 20_000, "{e}");
        }
        assert_eq!(Kind::PreTool.budget_ms(None), LOCAL_BUDGET_MS);
        assert_eq!(LOCAL_BUDGET_MS, 50);
        assert_eq!(Kind::Late.budget_ms(None), 300_000);
        assert_eq!(Kind::SessionStart.default_budget_ms(), 1700);
        assert_eq!(Kind::PreTool.default_budget_ms(), 50);
        assert_eq!(Kind::Late.default_budget_ms(), 300_000);
    }
}
