//! Срок хука у агента: действующий бюджет каждого хука (M8.7 §2.2) и ожидание справки
//! препроцессинга `prompt` (M8.4 §3).
//!
//! **Бюджет хука** ([`resolve`]) — меньшее из двух: бюджета из таблицы [`super::Kind::budget_ms`]
//! и срока этого хука в файле настроек агента минус [`AGENT_MARGIN_MS`] (запас на запуск
//! процесса и шаг таймера: агенты снимали хук на 1–20 с позже срока). Записи нет или файл не
//! читается — срок неизвестен, бюджет не больше [`UNKNOWN_CAP_MS`] (хуки со сроком 2 с в старых
//! шаблонах); запись без поля `timeout` — умолчание агента для события
//! (`zam_core::agent_hooks::HookAgent::default_timeout_ms`: Claude Code — 600 с, у
//! `UserPromptSubmit` 30 с, у `SessionEnd` 1,5 с; Codex — 600 с, у `SessionEnd` 1 с; Kimi Code —
//! 30 с), неизвестно — 30 с (`UNKNOWN_DEFAULT_TIMEOUT_MS`). У `SessionEnd` Codex срок не больше
//! его предела 3 с
//! (`zam_core::agent_hooks::HookAgent::max_timeout_s`). У `pre-tool` и `post-tool` успеха бюджет
//! свой (50 мс, без сети; у Codex `post-tool` без строки кода выхода в журнале — дольше,
//! `super::LOCAL_BUDGET_MS`), файлы агента они не читают. Хук никогда не ждёт дольше, чем ждёт
//! его агент.
//!
//! **Старые сроки** ([`stale_hooks`]): на `session-start` срок каждой нашей записи в файлах агента
//! сверяется с «полом» клиента — таблицей `zam_core::agent_hooks`, которой `zam init` поднимает
//! сроки (у `SessionEnd` Codex «пол» и предел — одно, 3 с: «старый» и срок больше, `zam init` его
//! опустит). Срок записи без `timeout` — умолчание агента (выше): Claude Code `PreToolUse` без
//! срока (600 с) не старый, `UserPromptSubmit` без срока (30 с) — старый. Правило «пол против срока
//! записи» одно для сверки, автоподъёма и `zam init` (`HookAgent::timeout_need`). Старые записи в
//! файлах, которые правит `zam init` (файлы хуков проекта и `config.toml` Kimi Code), хук
//! поднимает сам в том же проходе ([`locate_stale`] → [`super::raise`], M8.9 T12: только наши
//! записи, только вверх, копия прежнего текста) — строка дайджеста [`hooks_raised_line`] «подняты
//! … (прежние — <копия>) действуют со следующей сессии». Поднимает только после закрепления
//! сроков этой сессии ([`resolve`]; M8.9, волна правок стыков, M2). Что поднять не удалось (ошибка
//! записи, срок выше предела агента — `SessionEnd` Codex выше 3 с; Claude Code выше 60 с урезает
//! сам — не старая, доправка волны стыков, m7; сроки сессии не закреплены; причина — в журнал
//! хуков) или стоит в файле уровня пользователя либо в
//! файле проекта по ссылке за его пределы — строка [`hooks_stale_line`] со списком событий и
//! файлом каждой записи: человеку — `zam init` или правка вручную (такие файлы хук не правит, а
//! `zam init` правит только файлы внутри проекта). `config.toml` Kimi Code правит и `zam proxy
//! enable|disable` (M9.1 §4.1): подъём в нём — под `agents.lock` посредника с ожиданием до 100 мс,
//! замок занят — подъём на следующем старте (решение контроллера M9.1).
//!
//! **Инструкция сжатия Codex** ([`migrate_compact_prompt`]): на каждом `session-start`, независимо
//! от старых сроков и id сессии, ранее выпущенный zam текст `compact_prompt` обновляется на текущий
//! того же языка с копией прежнего файла. Текущий и пользовательский тексты не меняются.
//!
//! **Препроцессинг** (M8.4 §3): `zam init` пишет хуку `UserPromptSubmit` срок
//! `zam_core::agent_hooks::PROMPT_HOOK_TIMEOUT_S` (330 с с M8.9; 130 с — у установок M8.4–M8.9
//! T10), а хук с включённым препроцессингом ждёт ответ `budget_ms + 1500` мс ([`deep_wait_ms`],
//! `budget_ms` — до 300 с). Хук со старым сроком агент снимет раньше — не будет ни справки, ни
//! обычных подсказок, поэтому ожидание сверяется со сроком агента ([`fits`]): у срока 130 с
//! препроцессинг работает при `budget_ms` до 128 с, при большем — строка [`STALE_LINE`].
//!
//! Срок берётся из **файла настроек агента** — той записи, которую пишет `zam init`
//! **[решение исполнителя M8.4]**: версия набора хуков в проекте (маркер `zam init`) расходится
//! с настоящими файлами агента (хуки Kimi Code — общие для всех проектов пользователя,
//! `zam init --no-hooks` обновляет блок без хуков, файлы правят руками).
//!
//! - **Claude Code**: `.claude/settings.json` и `.claude/settings.local.json` проекта —
//!   `CLAUDE_PROJECT_DIR` (его ставит Claude Code хукам) и корень проекта хука, — и
//!   `settings.json` пользователя (`CLAUDE_CONFIG_DIR`, иначе `~/.claude`): в `hooks.<событие>`
//!   обработчик `zam` с `args` `["hook", "<команда>", …]` или строка `zam hook <команда> …`.
//! - **Codex**: `.codex/hooks.json` корня проекта и `hooks.json` в `CODEX_HOME` (иначе
//!   `~/.codex`) — строка `zam hook <команда> …`.
//! - **Kimi Code**: `[[hooks]]` в `config.toml` корня данных Kimi ([`super::kimi_home`]) —
//!   `event = "<событие>"`, команда `zam hook <команда> …`.
//!
//! Ключ срока — «событие:команда» ([`key`]): `post-tool` у Claude Code стоит на `PostToolUse`
//! (успех) и на `PostToolUseFailure` (ошибка), `checkpoint` — на четырёх событиях. Записей одного
//! ключа несколько — берётся меньший срок (агент снимает дубли одной команды, а чей срок
//! остаётся — не описано); запись без срока — умолчанием агента для события.
//!
//! **Закрепление на сессию.** Агент читает хуки при запуске сессии (Claude Code держит снимок
//! хуков с запуска; правка файла действует после проверки в `/hooks` или с новой сессией),
//! поэтому `session-start` закрепляет сроки **всех** хуков `zam` за сессией —
//! `cache/hookto-<сессия>.json` ([`pin_start`]), а прочие хуки берут свой срок оттуда
//! ([`for_hook`]): `zam init` посреди сессии не заставит хук ждать дольше, чем ждёт агент этой
//! сессии. Повторный
//! старт той же сессии в том же процессе агента (`compact`, `clear`) закрепление не меняет, новый
//! процесс (`startup`, `resume`) — читает файлы заново. Сроки старта читаются один раз, до
//! автоподъёма ([`start`], `Env::start_hooks`): закрепляются и сверяются сроки, с которыми агент
//! начал сессию, а не поднятые для следующей. Закрепления нет (сессия началась до
//! обновления `zam`, запись не удалась) — срок из файлов сейчас. Закрепление прежнего клиента
//! (M8.4: только срок хука запроса, поле `timeout_ms`) читается: хук запроса берёт его, прочие —
//! файлы сейчас; новое закрепление сохраняет `timeout_ms` для прежнего клиента.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zam_core::agent_hooks::{self, AgentHook, HookAgent, TimeoutNeed};

use super::cache::{read_json_file, session_file_part, write_json_file};
use super::input::Input;
use super::raise::Place;
use super::{Agent, Env, Kind};
use crate::cmd::init::merge::Raised;

/// Ожидание ответа сверх срока препроцессинга, мс (сборка справки, учёт показа и сеть; §3).
pub const DEEP_EXTRA_MS: u64 = 1500;
/// Запас до срока агента у ожидания справки препроцессинга, мс: запуск процесса, вывод и шаг
/// таймера ОС. Ожиданию `w` нужен срок агента не меньше `w + AGENT_RESERVE_MS`.
pub const AGENT_RESERVE_MS: u64 = 500;
/// Запас до срока агента в бюджете хука, мс: бюджет — не больше срока минус он. Покрывает запуск
/// процесса и шаг таймера (агенты снимали хук на 1–20 с позже срока, M8.9 T10).
pub const AGENT_MARGIN_MS: u64 = 1000;
/// Бюджет сетевого хука при неизвестном сроке агента (записи нет, файл не читается), мс: хуки со
/// сроком 2 с в старых шаблонах.
pub const UNKNOWN_CAP_MS: u64 = 1700;
/// Префикс файла закрепления сроков за сессией в кэше проекта.
pub const PIN_PREFIX: &str = "hookto-";
/// Предел файла настроек агента, байт.
const FILE_MAX: u64 = 1024 * 1024;
/// Событие хука запроса у всех трёх агентов.
pub const PROMPT_EVENT: &str = "UserPromptSubmit";

/// Строка дайджеста старта: препроцессинг включён, а срок хука запроса у агента его не вмещает
/// (старый или неизвестен).
pub const STALE_LINE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента \
                              старый — обновите хуки: `zam init` (с новой сессии агента); пока — \
                              обычные подсказки.";

/// Строка дайджеста старта: препроцессинг включён, срок хука запроса этой сессии его не вмещает,
/// а в файлах агента срок уже новый — поднят хуком на этом старте (M8.9 T12) или раньше в этом же
/// процессе агента: действует со следующей сессии, делать ничего не нужно.
pub const STALE_NEXT_LINE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у \
                                   агента старый в этой сессии — новый срок уже в файлах агента и \
                                   действует со следующей сессии; пока — обычные подсказки.";

/// Строка дайджеста старта: сроки хуков `zam` у агента ниже «пола» клиента ([`stale_hooks`]), и
/// хук их не поднял ([`locate_stale`]: ошибка записи, срок выше предела агента, сроки сессии не
/// закреплены, файл уровня пользователя, ссылка за пределы проекта) — подсказки могут не
/// доходить. Список — событие, срок у агента и нужный срок, с, и файл со старой записью (путь от
/// корня проекта, `~/…` — от домашнего каталога). Совет — по файлам: файлы проекта (и
/// `config.toml` Kimi Code) правит `zam init`, файлы уровня пользователя — только человек, файл
/// проекта по ссылке за его пределы — тоже человек (`zam init` на ней откажет, W7.7). Агенту —
/// сказать человеку, а не править файлы самому (правка файлов владельца без его просьбы запрещена
/// правилом, M8.7 §5.2). Пустой список — `None`.
pub fn hooks_stale_line(stale: &[StaleHook]) -> Option<String> {
    if stale.is_empty() {
        return None;
    }
    // подряд идущие записи одного файла — одной группой
    let mut groups: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    for h in stale {
        let item = format!("{} {} с (нужно {})", h.event, secs(h.ms), h.need_s);
        match groups.last_mut() {
            Some((f, items)) if *f == h.file.as_deref() => items.push(item),
            _ => groups.push((h.file.as_deref(), vec![item])),
        }
    }
    let list = groups
        .iter()
        .map(|(f, items)| match f {
            Some(f) => format!("{} в {f}", items.join(", ")),
            None => items.join(", "),
        })
        .collect::<Vec<_>>()
        .join("; ");
    // файлы записей по признаку — без повторов, в порядке списка
    let files_of = |pick: fn(&StaleHook) -> bool| {
        let mut out: Vec<&str> = Vec::new();
        for h in stale.iter().filter(|h| pick(h)) {
            if let Some(f) = h.file.as_deref()
                && !out.contains(&f)
            {
                out.push(f);
            }
        }
        out
    };
    let manual = files_of(|h| !h.by_init && !h.link);
    let links = files_of(|h| h.link);
    let mut parts: Vec<String> = Vec::new();
    match (stale.iter().any(|h| h.by_init), manual.is_empty()) {
        (true, true) => parts.push("нужен `zam init`".to_string()),
        (true, false) => parts.push(format!(
            "нужен `zam init`, а в {} срок поправить вручную — `zam init` правит только файлы \
             проекта",
            manual.join(", ")
        )),
        (false, false) => parts.push(format!(
            "срок в {} поправить вручную — `zam init` правит только файлы проекта",
            manual.join(", ")
        )),
        (false, true) => {}
    }
    // ссылка за пределы проекта (W7.7): `zam init` откажет на той же ссылке — только вручную
    match links.as_slice() {
        [] => {}
        [one] => parts.push(format!(
            "файл {one} — ссылка вне проекта; поправьте сроки вручную"
        )),
        many => parts.push(format!(
            "файлы {} — ссылки вне проекта; поправьте сроки вручную",
            many.join(", ")
        )),
    }
    let advice = parts.join("; ");
    Some(format!(
        "ZeroAIMemory: сроки хуков ZeroAIMemory у агента старые: {list} — дайджест и подсказки \
         могут не доходить; скажи пользователю: {advice} (действует с новой сессии агента)."
    ))
}

/// Файл агента, где `session-start` поднял сроки наших хуков ([`locate_stale`], M8.9 T12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaisedFile {
    /// Файл — как в [`hooks_stale_line`] (от корня проекта, `~/…`).
    pub file: String,
    /// Копия прежнего текста — фактический путь: в проекте — от корня
    /// (`.zeroaimemory/cache/backups/…`), у `config.toml` Kimi Code — полный.
    pub backup: String,
}

/// Строка дайджеста старта (M8.9 T12): хук поднял сроки наших хуков в файлах `files` агента
/// ([`locate_stale`]), прежний текст — в копии каждого; агент возьмёт их со следующей сессии (эта
/// держит сроки своего старта). Пусто — `None`.
pub fn hooks_raised_line(files: &[RaisedFile]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let list = |f: fn(&RaisedFile) -> &str| files.iter().map(f).collect::<Vec<_>>().join(", ");
    Some(format!(
        "ZeroAIMemory: сроки хуков ZeroAIMemory подняты в {} (прежние — {}); действуют со \
         следующей сессии агента.",
        list(|r| &r.file),
        list(|r| &r.backup)
    ))
}

/// Строка дайджеста об автоматически обновлённой выпущенной инструкции сжатия Codex.
pub fn compact_prompt_line(file: Option<&RaisedFile>) -> Option<String> {
    file.map(|f| {
        format!(
            "ZeroAIMemory: Инструкция сжатия Codex обновлена в {} (копия: {}); действует со \
             следующего сжатия.",
            f.file, f.backup
        )
    })
}

/// На каждом `session-start` Codex обновляет только ранее выпущенную zam инструкцию сжатия.
/// Пользовательский и текущий текст не трогаются; сроки хуков и id сессии на это не влияют.
fn migrate_compact_prompt(env: &Env) -> Option<RaisedFile> {
    if env.agent != Agent::Codex {
        return None;
    }
    let path = env.root.join(".codex").join("config.toml");
    let old = read_raw(&path)?;
    let new = match crate::cmd::init::compact::codex_prompt_migrate(&old) {
        Ok(Some(new)) => new,
        Ok(None) => return None,
        Err(e) => {
            env.log(&format!(
                "инструкция сжатия Codex в {} не обновлена: {e}",
                path.display()
            ));
            return None;
        }
    };
    match super::raise::write_checked(
        Agent::Codex,
        Place::Project {
            dir: &env.root,
            root: &env.root,
        },
        &path,
        &old,
        &new,
    ) {
        Ok(backup) => {
            env.log(&format!(
                "инструкция сжатия Codex обновлена в {}; прежний текст — {}",
                path.display(),
                backup.display()
            ));
            Some(RaisedFile {
                file: ".codex/config.toml".into(),
                backup: shown(env, &backup),
            })
        }
        Err(e) => {
            env.log(&format!(
                "инструкция сжатия Codex в {} не обновлена: {e}",
                path.display()
            ));
            None
        }
    }
}

/// Срок, мс → секунды для строки: целые — без дробной части, иначе одна цифра после запятой.
fn secs(ms: u64) -> String {
    if ms.is_multiple_of(1000) {
        (ms / 1000).to_string()
    } else {
        format!("{:.1}", ms as f64 / 1000.0).replace('.', ",")
    }
}

/// Наша запись хука у агента со старым сроком ([`stale_hooks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleHook {
    /// Событие агента (`PreToolUse`).
    pub event: String,
    /// Команда хука (`pre-tool`).
    pub kind: String,
    /// Срок записи у агента, мс.
    pub ms: u64,
    /// Нужный срок — «пол» клиента (у `SessionEnd` Codex выше предела — его предел), с.
    pub need_s: u32,
    /// Файл настроек агента со старой записью, как его показать человеку ([`locate_stale`]; не
    /// найден — запись из списка уходит); до поиска — `None`.
    pub file: Option<String>,
    /// Файл правит `zam init`: файлы хуков проекта, у Kimi Code — его `config.toml`; иначе
    /// (уровень пользователя, ссылка за пределы проекта) — только вручную. До поиска — `true`.
    pub by_init: bool,
    /// Файл хуков проекта — символическая ссылка за пределы проекта (M8.9, волна правок стыков,
    /// W7.7): хук его не правит, а `zam init` откажет на той же ссылке — совет «поправьте сроки
    /// вручную» ([`hooks_stale_line`]). До поиска — `false`.
    pub link: bool,
}

/// Нужный срок записи хука `h` агента `table` со сроком `ms`, с — правило «пол против срока
/// записи» (`HookAgent::timeout_need`, общее с автоподъёмом и `zam init`): ниже «пола» клиента —
/// «пол»; у `SessionEnd` Codex «пол» и предел — одно (3 с): и ниже, и выше — старый. Срок в
/// порядке — `None`.
fn need_of(table: HookAgent, h: &AgentHook, ms: u64) -> Option<u32> {
    table.timeout_need(h.event, h.kind, ms).map(|n| match n {
        TimeoutNeed::Raise(s) | TimeoutNeed::Lower(s) => s,
    })
}

/// Наши хуки агента `agent` со сроком ниже «пола» клиента (`zam_core::agent_hooks`; у
/// `SessionEnd` Codex — и выше его предела 3 с), в порядке таблицы агента. `hooks` — сроки по
/// файлам агента ([`scan`], [`start`]): ключ [`key`] → срок, мс (`None` — запись без срока:
/// умолчание агента для события, [`lookup`]); пары вне таблицы не сверяются. Файл записи —
/// [`locate_stale`].
pub fn stale_hooks(agent: Agent, hooks: &BTreeMap<String, Option<u64>>) -> Vec<StaleHook> {
    let table = agent.hook_agent();
    table
        .hooks()
        .iter()
        .filter_map(|h| {
            let ms = lookup(table, hooks, h.event, h.kind)?;
            Some(StaleHook {
                event: h.event.to_string(),
                kind: h.kind.to_string(),
                ms,
                need_s: need_of(table, h, ms)?,
                file: None,
                by_init: true,
                link: false,
            })
        })
        .collect()
}

/// Файлы старых записей `stale` (ревью T10, B-m11) и автоподъём их сроков (M8.9 T12) — одним
/// проходом по файлам агента ([`files`]); итог — файлы, где хук поднял сроки, с копиями
/// ([`RaisedFile`]).
///
/// - Файл записи — первый по порядку файл, где запись того же события и команды стоит со старым
///   сроком. Файлы хуков проекта (`.claude/settings.json` корня и `CLAUDE_PROJECT_DIR`,
///   `.codex/hooks.json` корня) и `config.toml` Kimi Code правит `zam init`, прочие
///   (`~/.claude/settings.json`, `CODEX_HOME`, `settings.local.json`) — нет
///   ([`StaleHook::by_init`]).
/// - Файл, который правит `zam init`, хук поднимает сам — текстом, уже прочитанным в этом проходе
///   ([`super::raise::raise_file`]: наши записи, только вверх до «пола» таблицы клиента; файл
///   проекта — только внутри его каталога, копия — в кэше проекта); итог и ошибка — строкой в
///   журнал хуков. Запись, у которой в поднятом файле старых больше нет, ищется в следующих
///   файлах (тот же ключ со старым сроком в `~/.claude/settings.json` — совет по нему) и из
///   `stale` уходит, если больше нигде не старая.
/// - Подъём не удался — старые записи файла сверяются по файлу сейчас (m4): его мог поднять старт
///   другой сессии того же проекта, и тогда совета нет.
/// - Файл хуков проекта — символическая ссылка за пределы проекта (M8.9, волна правок стыков,
///   W7.7): не поднимается, `zam init` на нём откажет — запись остаётся с отметкой
///   [`StaleHook::link`] (совет «поправьте сроки вручную»), причина — в журнал. Висячая ссылка
///   сюда не доходит: файл не читается, старых записей в нём нет.
/// - `raise` ложно (M8.9, волна правок стыков, M2: сроки сессии не закреплены — [`resolve`]) —
///   файлы только ищутся, ничего не пишется: записи остаются со своим файлом и советом.
/// - Не поднятая запись (ошибка, Codex `SessionEnd` выше 3 с, файл уровня пользователя, подъём
///   отложен) остаётся в `stale` со своим файлом — совет [`hooks_stale_line`]; причина — в журнал
///   хуков ([`left_reason`], m5).
/// - Запись, не найденная ни в одном файле (сроки закреплены на старте сессии, а файлы уже
///   исправлены — `zam init` или автоподъём на прошлом старте этого процесса агента), уходит:
///   делать нечего, новые сроки агент возьмёт со следующей сессии.
pub fn locate_stale(env: &Env, stale: &mut Vec<StaleHook>, raise: bool) -> Vec<RaisedFile> {
    let table = env.agent.hook_agent();
    // файлы хуков проекта, которые правит `zam init`, — с каталогом проекта каждого
    let managed: Vec<(PathBuf, PathBuf)> = match env.agent {
        Agent::Claude => project_dirs(env)
            .map(|d| (d.join(".claude").join("settings.json"), d))
            .collect(),
        Agent::Codex => vec![(env.root.join(".codex").join("hooks.json"), env.root.clone())],
        Agent::Kimi => Vec::new(),
    };
    let mut raised_files: Vec<RaisedFile> = Vec::new();
    // запись поднята в своём файле — ищется и в следующих
    let mut lifted = vec![false; stale.len()];
    for path in files(env) {
        if stale
            .iter()
            .zip(&lifted)
            .all(|(h, l)| h.file.is_some() && !l)
        {
            break;
        }
        let Some(raw) = read_raw(&path) else {
            continue;
        };
        let Ok(found) = timeouts_of(env.agent, strip_bom(&raw)) else {
            continue;
        };
        let here: Vec<usize> = (0..stale.len())
            .filter(|&i| (stale[i].file.is_none() || lifted[i]) && is_old(table, &found, &stale[i]))
            .collect();
        if here.is_empty() {
            continue;
        }
        let dir = managed
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, d)| d.as_path());
        // файл проекта — ссылка за пределы проекта (W7.7): `zam init` откажет на той же ссылке,
        // хук его не правит — совет «поправьте вручную»
        let link = match dir {
            Some(d) => match crate::cmd::init::resolve_in_root(d, &path) {
                Ok(_) => false,
                Err(e) => {
                    env.log(&format!(
                        "сроки хуков в {} не подняты: {}",
                        path.display(),
                        e.msg
                    ));
                    true
                }
            },
            None => false,
        };
        let by_init = !link && (env.agent == Agent::Kimi || dir.is_some());
        let shown = shown(env, &path);
        // старые записи файла после автоподъёма (не было — прежние)
        let mut left = found;
        let mut failed = false;
        if by_init && raise {
            let place = match dir {
                Some(dir) => Place::Project {
                    dir,
                    root: &env.root,
                },
                None => Place::User,
            };
            // [решение контроллера M9.1] `config.toml` Kimi Code правит и `zam proxy
            // enable|disable` — под тем же `agents.lock`; не взят за короткий срок — подъём
            // пропускается до следующего старта
            let held = match place {
                Place::User => kimi_lock(env),
                Place::Project { .. } => Ok(None),
            };
            let raised = match &held {
                Err(why) => {
                    env.log(&format!(
                        "сроки хуков в {} не подняты: {why}",
                        path.display()
                    ));
                    Ok(None)
                }
                Ok(_) => super::raise::raise_file(env.agent, place, &path, &raw),
            };
            drop(held);
            match raised {
                Ok(Some(done)) => {
                    let list: Vec<String> = done.raised.iter().map(raised_item).collect();
                    let backup = match place {
                        Place::Project { .. } => self::shown(env, &done.backup),
                        Place::User => done.backup.to_string_lossy().replace('\\', "/"),
                    };
                    env.log(&format!(
                        "сроки хуков подняты в {}: {}; прежний текст — {}",
                        path.display(),
                        list.join(", "),
                        done.backup.display()
                    ));
                    raised_files.push(RaisedFile {
                        file: shown.clone(),
                        backup,
                    });
                    left = timeouts_of(env.agent, strip_bom(&done.text)).unwrap_or_default();
                }
                Ok(None) => {}
                Err(e) => {
                    env.log(&format!("сроки хуков в {} не подняты: {e}", path.display()));
                    failed = true;
                    // файл мог поднять старт другой сессии (отказ «файл изменился») — старые
                    // записи по файлу сейчас
                    if let Some(now) =
                        read_raw(&path).and_then(|t| timeouts_of(env.agent, strip_bom(&t)).ok())
                    {
                        left = now;
                    }
                }
            }
            // что осталось старым без ошибки подъёма — причина каждой записи в журнал (m5)
            for &i in here.iter().filter(|_| !failed) {
                if let Some(why) = left_reason(table, &left, &stale[i]) {
                    env.log(&format!(
                        "срок хука {} {} в {} не поднят: {why}",
                        stale[i].event,
                        stale[i].kind,
                        path.display()
                    ));
                }
            }
        }
        for i in here {
            stale[i].file = Some(shown.clone());
            stale[i].by_init = by_init;
            stale[i].link = link;
            lifted[i] = !is_old(table, &left, &stale[i]);
        }
    }
    let keep: Vec<bool> = stale
        .iter()
        .zip(&lifted)
        .map(|(h, l)| h.file.is_some() && !l)
        .collect();
    let mut keep = keep.into_iter();
    stale.retain(|_| keep.next().unwrap_or(false));
    raised_files
}

/// Срок ожидания `agents.lock` перед подъёмом сроков в `config.toml` Kimi Code.
const KIMI_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// `agents.lock` посредника памяти на время правки `config.toml` Kimi Code (решение контроллера
/// M9.1): каталога посредника нет — замок не нужен (`Ok(None)`: `zam proxy enable` его ещё не
/// создавал); занят дольше [`KIMI_LOCK_WAIT`] или не открывается — причина для журнала.
fn kimi_lock(env: &Env) -> Result<Option<std::fs::File>, String> {
    let p = crate::cmd::proxy::paths::ProxyPaths::new(&env.home);
    let lock = p.agents_lock();
    if !lock.parent().is_some_and(Path::is_dir) {
        return Ok(None);
    }
    match crate::cmd::proxy::agents::files::lock_within(&p, KIMI_LOCK_WAIT) {
        Ok(Some(f)) => Ok(Some(f)),
        Ok(None) => Err(format!(
            "{} занят (zam proxy enable|disable) — подъём на следующем старте",
            lock.display()
        )),
        Err(e) => Err(format!("{}: {e}", lock.display())),
    }
}

/// Поднятый срок для журнала: «событие 15 → 60 с», без поля — «событие без срока (30) → 330 с».
fn raised_item(r: &Raised) -> String {
    let ms = |s: f64| (s * 1000.0).round() as u64;
    if r.had {
        format!("{} {} → {} с", r.event, secs(ms(r.from)), secs(ms(r.to)))
    } else {
        format!(
            "{} без срока ({}) → {} с",
            r.event,
            secs(ms(r.from)),
            secs(ms(r.to))
        )
    }
}

/// Почему запись `st` в сроках файла `found` после автоподъёма осталась старой (m5): срок выше
/// предела агента (Codex `SessionEnd` — опускает только `zam init`); срок не задан, а умолчание
/// агента для события клиенту не известно (защита для новых событий — у событий таблицы клиента
/// умолчания известны); запись не старая — `None`.
fn left_reason(
    table: HookAgent,
    found: &[(String, Option<u64>)],
    st: &StaleHook,
) -> Option<String> {
    let k = key(&st.event, &st.kind);
    found.iter().filter(|(fk, _)| *fk == k).find_map(|(_, t)| {
        let e = table.entry_timeout(&st.event, *t);
        Some(match table.timeout_need(&st.event, &st.kind, e.ms)? {
            TimeoutNeed::Lower(max) => format!(
                "срок {} с выше предела агента {max} с — опускает только `zam init`",
                secs(e.ms)
            ),
            // защита для события, которого нет в таблице умолчаний агента (сейчас недостижимо:
            // умолчания известны для всех событий таблицы клиента, M8.9, волна правок стыков,
            // W7.6) — подъём такую запись не трогает, `zam init` впишет явный срок
            TimeoutNeed::Raise(_) if !e.known => {
                "срок не задан, умолчание агента для этого события клиенту не известно — \
                 `zam init` впишет явный срок"
                    .to_string()
            }
            TimeoutNeed::Raise(f) => format!("срок {} с ниже «пола» {f} с", secs(e.ms)),
        })
    })
}

/// В сроках файла `found` запись `st` нашего хука стоит со старым сроком ([`need_of`]; запись без
/// срока — умолчание агента для события).
fn is_old(table: HookAgent, found: &[(String, Option<u64>)], st: &StaleHook) -> bool {
    let Some(h) = table
        .hooks()
        .iter()
        .find(|h| h.event == st.event && h.kind == st.kind)
    else {
        return false;
    };
    let k = key(h.event, h.kind);
    found
        .iter()
        .filter(|(fk, _)| *fk == k)
        .any(|(_, t)| need_of(table, h, table.entry_timeout(h.event, *t).ms).is_some())
}

/// Путь файла для человека: от корня проекта, `~/…` — от домашнего каталога (из двух — от
/// ближайшего), иначе полный.
fn shown(env: &Env, path: &Path) -> String {
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
    // ближайший из двух каталогов: проект обычно внутри домашнего, но бывает и наоборот
    let bases = [(&env.root, ""), (&env.home, "~/")];
    let near = bases
        .iter()
        .filter(|(b, _)| path.starts_with(b))
        .max_by_key(|(b, _)| b.components().count());
    match near {
        Some((b, pre)) => format!("{pre}{}", slash(path.strip_prefix(b).unwrap_or(path))),
        None => slash(path),
    }
}

/// Срок хука `kind` на событии `event` в сроках хуков `hooks` агента `table`, мс: записи нет —
/// `None`; запись без срока — умолчание агента для события (`HookAgent::entry_timeout`;
/// неизвестно — 30 с, `UNKNOWN_DEFAULT_TIMEOUT_MS`).
fn lookup(
    table: HookAgent,
    hooks: &BTreeMap<String, Option<u64>>,
    event: &str,
    kind: &str,
) -> Option<u64> {
    hooks
        .get(&key(event, kind))
        .map(|t| table.entry_timeout(event, *t).ms)
}

/// Событие ключа [`key`] «событие:команда».
fn event_of(k: &str) -> &str {
    k.split_once(':').map_or(k, |(e, _)| e)
}

/// Ожидание ответа `/recall` с препроцессингом, мс: срок препроцессинга пользователя
/// `budget_ms` и [`DEEP_EXTRA_MS`].
pub fn deep_wait_ms(budget_ms: u64) -> u64 {
    budget_ms.saturating_add(DEEP_EXTRA_MS)
}

/// Срок агента `agent_ms` вмещает ожидание `wait_ms` с запасом [`AGENT_RESERVE_MS`]; срок
/// неизвестен (`None`) — нет.
pub fn fits(agent_ms: Option<u64>, wait_ms: u64) -> bool {
    agent_ms.is_some_and(|t| t >= wait_ms.saturating_add(AGENT_RESERVE_MS))
}

/// Действующий бюджет хука, мс (M8.7 §2.2): бюджет таблицы `table`, ограниченный сроком агента
/// `agent_ms` минус [`AGENT_MARGIN_MS`]; срок неизвестен — не больше [`UNKNOWN_CAP_MS`].
pub fn effective(table: u64, agent_ms: Option<u64>) -> u64 {
    let cap = agent_ms.map_or(UNKNOWN_CAP_MS, |t| t.saturating_sub(AGENT_MARGIN_MS));
    table.min(cap)
}

/// Время хука: действующий бюджет, срок этого хука у агента и (у `session-start`) сроки старта,
/// наши хуки со старым сроком и файлы, где хук их поднял.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookTime {
    /// Действующий бюджет, мс ([`effective`]).
    pub budget_ms: u64,
    /// Срок этого хука у агента, мс; `None` — неизвестен (или не нужен: хук без сети).
    pub agent_ms: Option<u64>,
    /// Наши хуки со сроком ниже «пола» клиента, которые хук не поднял ([`stale_hooks`],
    /// [`locate_stale`]); считает только `session-start`.
    pub stale: Vec<StaleHook>,
    /// Файлы агента, где `session-start` поднял сроки наших хуков ([`locate_stale`], M8.9 T12).
    pub raised: Vec<RaisedFile>,
    /// Выпущенная zam инструкция сжатия Codex, обновлённая на этом старте.
    pub compact_prompt: Option<RaisedFile>,
    /// Сроки хуков `zam` на старте сессии ([`start`]), прочитанные до автоподъёма; только
    /// `session-start`.
    pub start: Option<BTreeMap<String, Option<u64>>>,
}

/// Хук ходит в сеть на этом входе: всё, кроме `pre-tool` и `post-tool` успеха (без сети, 50 мс;
/// у Codex `post-tool` без строки кода выхода в журнале — дольше, [`super::LOCAL_BUDGET_MS`]).
pub fn networked(env: &Env, inp: &Input) -> bool {
    match env.kind {
        Kind::PreTool => false,
        Kind::PostTool => super::post_tool::error_text(env, inp).is_some(),
        _ => true,
    }
}

/// Действующий бюджет хука `env.kind` на входе `inp` (см. модуль); у `session-start` — сроки
/// его старта ([`start`]; закрепляет их за сессией сам `session-start`, [`pin_start`]). Хук без
/// сети ([`networked`]) и `late` файлов агента не читают.
pub fn resolve(env: &Env, inp: &Input) -> HookTime {
    let case = env.kind.case_of(inp);
    let table = env.kind.budget_ms(case.as_deref());
    if env.kind == Kind::Late || !networked(env, inp) {
        return HookTime {
            budget_ms: table,
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            compact_prompt: None,
            start: None,
        };
    }
    let session = inp.session_id.as_deref();
    let (mut stale, mut raised, mut at_start) = (Vec::new(), Vec::new(), None);
    let mut compact_prompt = None;
    let agent_ms = match env.kind {
        Kind::SessionStart => {
            // сроки старта — до автоподъёма: с ними агент начал сессию
            let pinned = start(env, session, inp.str("source"));
            stale = stale_hooks(env.agent, &pinned);
            if !stale.is_empty() {
                // M8.9, волна правок стыков, M2: поднимать только после закрепления сроков этой
                // сессии — иначе хук, снятый агентом между подъёмом и закреплением в
                // `critical`, оставил бы сессию без закрепления, и её хуки взяли бы из файлов уже
                // поднятые сроки следующей сессии. Закрепление здесь синхронное (старые сроки —
                // редкость); `critical` закрепляет снова тем же — повтор безвреден.
                let held = session.is_some_and(|id| pin(env, id, &pinned));
                if !held {
                    env.log(
                        "сроки хуков не подняты: сроки сессии не закреплены (нет id сессии или \
                         сбой записи) — подъём на следующем старте",
                    );
                }
                raised = locate_stale(env, &mut stale, held);
            }
            compact_prompt = migrate_compact_prompt(env);
            let ms = lookup(
                env.agent.hook_agent(),
                &pinned,
                &inp.event,
                env.kind.as_str(),
            );
            at_start = Some(pinned);
            ms
        }
        _ => for_hook(env, session, &inp.event, env.kind),
    };
    // предел самого агента (`SessionEnd` Codex — 3 с): больший срок в файле он не выдержит
    let agent_ms = match env
        .agent
        .hook_agent()
        .max_timeout_s(&inp.event, env.kind.as_str())
    {
        Some(max) => agent_ms.map(|t| t.min(u64::from(max) * 1000)),
        None => agent_ms,
    };
    HookTime {
        budget_ms: effective(table, agent_ms),
        agent_ms,
        stale,
        raised,
        compact_prompt,
        start: at_start,
    }
}

/// Ключ срока: «событие:команда» (`SessionStart:session-start`).
pub fn key(event: &str, kind: &str) -> String {
    format!("{event}:{kind}")
}

/// Сроки хуков `zam` у агента сейчас — по его файлам настроек (см. модуль): ключ [`key`] → срок,
/// мс (записи без срока — умолчание агента для события, [`least`]).
pub fn scan(env: &Env) -> BTreeMap<String, Option<u64>> {
    let mut found: BTreeMap<String, Vec<Option<u64>>> = BTreeMap::new();
    for path in files(env) {
        let Some(text) = read_raw(&path) else {
            continue;
        };
        match timeouts_of(env.agent, strip_bom(&text)) {
            Ok(v) => {
                for (k, t) in v {
                    found.entry(k).or_default().push(t);
                }
            }
            Err(e) => env.log(&format!("срок хуков: {} пропущен ({e})", path.display())),
        }
    }
    let table = env.agent.hook_agent();
    found
        .into_iter()
        .map(|(k, v)| {
            let t = least(table, event_of(&k), &v);
            (k, t)
        })
        .collect()
}

/// Срок хука запроса у агента сейчас — по его файлам настроек, мс; неизвестен — `None`.
#[cfg(test)]
fn current(env: &Env) -> Option<u64> {
    lookup(
        env.agent.hook_agent(),
        &scan(env),
        PROMPT_EVENT,
        Kind::Prompt.as_str(),
    )
}

/// Срок хука `kind` на событии `event` у агента этой сессии: закреплённый на её старте
/// ([`start`]), иначе — по файлам сейчас; неизвестен — `None`.
pub fn for_hook(env: &Env, session: Option<&str>, event: &str, kind: Kind) -> Option<u64> {
    let table = env.agent.hook_agent();
    if let Some(p) = session.and_then(|id| pinned(env, id)) {
        match p.hooks {
            Some(m) => return lookup(table, &m, event, kind.as_str()),
            // закрепление прежнего клиента (M8.4) — только срок хука запроса
            None if kind == Kind::Prompt && event == PROMPT_EVENT => return p.timeout_ms,
            None => {}
        }
    }
    lookup(table, &scan(env), event, kind.as_str())
}

/// Срок хука запроса для сессии: закреплённый на её старте, иначе `current`.
pub fn for_session(env: &Env, session: Option<&str>) -> Option<u64> {
    for_hook(env, session, PROMPT_EVENT, Kind::Prompt)
}

/// Сроки хуков на старте сессии `session-start` (`source` из его входа), без записи: новый
/// процесс агента (`startup`, `resume`, иное) — сроки из файлов сейчас; `compact` и `clear` — тот
/// же процесс с прежним снимком хуков: закреплённые, если они есть. Уже прочитаны в этом процессе
/// ([`resolve`] → `Env::start_hooks`) — они: файлы после автоподъёма (M8.9 T12) несут сроки
/// следующей сессии, а закрепляются и сверяются сроки этой.
pub fn start(
    env: &Env,
    session: Option<&str>,
    source: Option<&str>,
) -> BTreeMap<String, Option<u64>> {
    if let Some(m) = &env.start_hooks {
        return m.clone();
    }
    let kept = session
        .filter(|_| matches!(source, Some("compact" | "clear")))
        .and_then(|id| pinned(env, id))
        .and_then(|p| p.hooks);
    kept.unwrap_or_else(|| scan(env))
}

/// Срок хука запроса на старте сессии ([`start`]): до закрепления — тот же, что закрепится.
pub fn start_prompt(env: &Env, session: Option<&str>, source: Option<&str>) -> Option<u64> {
    lookup(
        env.agent.hook_agent(),
        &start(env, session, source),
        PROMPT_EVENT,
        Kind::Prompt.as_str(),
    )
}

/// Закрепление сроков [`start`] за сессией (`hookto-<сессия>.json`). Пишет `session-start` в
/// своём потоке обязательной записи — параллельно запросам, а не на их пути **[решение
/// исполнителя M8.7]**: создание файла на занятом диске (антивирус, HDD) бывало дольше бюджета
/// до первого запроса; хук ждёт этот поток перед выходом, как привязку `zam mcp`.
pub fn pin_start(env: &Env, session: &str, source: Option<&str>) {
    let hooks = start(env, Some(session), source);
    let _ = pin(env, session, &hooks);
}

/// Закрепление сессии этого агента; нет — `None`.
fn pinned(env: &Env, session: &str) -> Option<Pin> {
    read_json_file::<Pin>(&pin_path(env, session))
        .ok()
        .flatten()
        .filter(|p| p.agent == env.agent.name())
}

/// Закрепляет сроки `hooks` за сессией `session` (см. модуль); сбой — строка в журнал и `false`.
fn pin(env: &Env, session: &str, hooks: &BTreeMap<String, Option<u64>>) -> bool {
    let p = Pin {
        agent: env.agent.name().to_string(),
        timeout_ms: lookup(
            env.agent.hook_agent(),
            hooks,
            PROMPT_EVENT,
            Kind::Prompt.as_str(),
        ),
        hooks: Some(hooks.clone()),
    };
    match write_json_file(&pin_path(env, session), &p) {
        Ok(()) => true,
        Err(e) => {
            env.log(&format!("закрепление сроков хуков: {e}"));
            false
        }
    }
}

/// `hookto-<сессия>.json`: агент, срок его хука запроса на старте сессии (`null` — неизвестен;
/// поле M8.4, его читает и прежний клиент) и сроки всех хуков `zam` (M8.7; `null` у ключа —
/// запись без срока в закреплении прежнего клиента: умолчание агента, [`lookup`]).
#[derive(Debug, Serialize, Deserialize)]
struct Pin {
    agent: String,
    timeout_ms: Option<u64>,
    /// Ключ [`key`] → срок, мс (`null` — запись без срока); нет поля — закрепление прежнего
    /// клиента (только `timeout_ms`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hooks: Option<BTreeMap<String, Option<u64>>>,
}

fn pin_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PIN_PREFIX}{}.json", session_file_part(session)))
}

/// Каталоги проекта Claude Code: `CLAUDE_PROJECT_DIR` (задан агентом) и корень проекта.
fn project_dirs(env: &Env) -> impl Iterator<Item = PathBuf> {
    std::env::var_os("CLAUDE_PROJECT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain([env.root.clone()])
}

/// Файлы настроек агента, где могут стоять хуки (см. модуль); без повторов.
fn files(env: &Env) -> Vec<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let mut out: Vec<PathBuf> = Vec::new();
    match env.agent {
        Agent::Claude => {
            for dir in project_dirs(env) {
                out.push(dir.join(".claude").join("settings.json"));
                out.push(dir.join(".claude").join("settings.local.json"));
            }
            let user = var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| env.home.join(".claude"));
            out.push(user.join("settings.json"));
        }
        Agent::Codex => {
            out.push(env.root.join(".codex").join("hooks.json"));
            let user = var("CODEX_HOME").unwrap_or_else(|| env.home.join(".codex"));
            out.push(user.join("hooks.json"));
        }
        Agent::Kimi => out.push(super::kimi_home(&env.home).join("config.toml")),
    }
    let mut uniq: Vec<PathBuf> = Vec::new();
    for p in out {
        if !uniq.contains(&p) {
            uniq.push(p);
        }
    }
    uniq
}

/// Текст файла не больше [`FILE_MAX`] как есть (с BOM — его сохранит автоподъём); нет файла или
/// не читается — `None`.
pub(super) fn read_raw(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > FILE_MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Текст без BOM.
pub(super) fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Сроки хуков `zam` в тексте файла агента `agent` (без BOM): `config.toml` Kimi Code или JSON
/// Claude Code и Codex.
fn timeouts_of(agent: Agent, text: &str) -> Result<Vec<(String, Option<u64>)>, String> {
    match agent {
        Agent::Kimi => kimi_timeouts(text),
        Agent::Claude | Agent::Codex => json_timeouts(text),
    }
}

/// Меньший из найденных сроков записей события `event` агента `table` (запись без срока —
/// умолчание агента для события, неизвестно — 30 с); ничего не найдено — `None`.
fn least(table: HookAgent, event: &str, found: &[Option<u64>]) -> Option<u64> {
    found
        .iter()
        .map(|t| table.entry_timeout(event, *t).ms)
        .min()
}

/// Срок записи, с → мс: положительное число; иначе `None`.
fn seconds_ms(v: Option<f64>) -> Option<u64> {
    v.filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s * 1000.0).round() as u64)
}

/// Команда хука обработчика JSON: exec form (`command: "zam"`, `args: ["hook", "<команда>",
/// …]`) или строка `zam hook <команда> …` (`zam_core::agent_hooks::handler_hook_kind`); чужой
/// обработчик — `None`.
fn handler_kind(h: &Value) -> Option<String> {
    let cmd = h["command"].as_str()?;
    let args: Vec<&str> = h["args"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    agent_hooks::handler_hook_kind(cmd, &args)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
}

/// Сроки хуков `zam` в `hooks` JSON настроек Claude Code или `hooks.json` Codex: пары (ключ
/// [`key`], срок; `None` — запись без срока); битый JSON — ошибка.
fn json_timeouts(text: &str) -> Result<Vec<(String, Option<u64>)>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let Some(events) = v["hooks"].as_object() else {
        return Ok(out);
    };
    for (event, groups) in events {
        let handlers = groups
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|g| g["hooks"].as_array())
            .flatten();
        for h in handlers {
            if let Some(kind) = handler_kind(h) {
                out.push((key(event, &kind), seconds_ms(h["timeout"].as_f64())));
            }
        }
    }
    Ok(out)
}

/// Сроки хуков `zam` в `[[hooks]]` `config.toml` Kimi Code; битый TOML — ошибка.
fn kimi_timeouts(text: &str) -> Result<Vec<(String, Option<u64>)>, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let hooks = doc
        .get("hooks")
        .and_then(toml::Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(hooks
        .iter()
        .filter_map(toml::Value::as_table)
        .filter_map(|t| {
            let event = t.get("event").and_then(toml::Value::as_str)?;
            // наша запись Kimi — с `--agent kimi`, как у `zam init` и автоподъёма (W7.8)
            let kind = agent_hooks::kimi_hook_kind(t.get("command").and_then(toml::Value::as_str)?)
                .filter(|k| !k.is_empty())?;
            let s = t
                .get("timeout")
                .and_then(|v| v.as_integer().map(|i| i as f64).or_else(|| v.as_float()));
            Some((key(event, kind), seconds_ms(s)))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(v: &[(String, Option<u64>)], k: &str) -> Vec<Option<u64>> {
        v.iter().filter(|(x, _)| x == k).map(|(_, t)| *t).collect()
    }

    /// Ожидание — срок и 1,5 с; срок агента вмещает его с запасом 0,5 с: новый срок 330 с — да
    /// и при пределе `budget_ms` 300 с (M8.9 T11); срок 130 с прежних установок — до 128 с
    /// включительно, дальше — строка «старый срок»; старый 2 с и неизвестный — нет.
    #[test]
    fn wait_and_fit() {
        assert_eq!(deep_wait_ms(30_000), 31_500);
        assert_eq!(
            u64::from(zam_core::agent_hooks::PROMPT_HOOK_TIMEOUT_S) * 1000,
            330_000
        );
        assert!(fits(Some(330_000), deep_wait_ms(300_000)));
        assert!(fits(Some(130_000), deep_wait_ms(120_000)));
        assert!(fits(Some(130_000), deep_wait_ms(128_000)));
        assert!(!fits(Some(130_000), deep_wait_ms(128_001)));
        assert!(fits(Some(32_000), deep_wait_ms(30_000)));
        assert!(!fits(Some(31_999), deep_wait_ms(30_000)));
        assert!(!fits(Some(2_000), deep_wait_ms(5_000)));
        assert!(!fits(None, deep_wait_ms(5_000)));
    }

    /// M8.9 T10: бюджет — меньшее из таблицы и срока агента минус 1000 мс; срок неизвестен —
    /// не больше 1700 мс; у `pre-tool` — свои 50 мс при любом сроке.
    #[test]
    fn effective_budget_from_table_and_agent() {
        assert_eq!(AGENT_MARGIN_MS, 1000);
        assert_eq!(UNKNOWN_CAP_MS, 1700);
        assert_eq!(zam_core::agent_hooks::UNKNOWN_DEFAULT_TIMEOUT_MS, 30_000);
        // новые шаблоны: таблица
        assert_eq!(effective(15_000, Some(60_000)), 15_000);
        assert_eq!(effective(30_000, Some(60_000)), 30_000);
        assert_eq!(effective(10_000, Some(130_000)), 10_000);
        assert_eq!(effective(10_000, Some(30_000)), 10_000);
        assert_eq!(effective(20_000, Some(60_000)), 20_000);
        // прежние шаблоны M8.7 (15 с у старта, 10 с у `checkpoint`, 5 с у ошибки `post-tool`):
        // срок минус 1000 мс
        assert_eq!(effective(30_000, Some(15_000)), 14_000);
        assert_eq!(effective(20_000, Some(10_000)), 9_000);
        assert_eq!(effective(10_000, Some(5_000)), 4_000);
        // `SessionEnd` Codex: предел агента 3 с
        assert_eq!(effective(20_000, Some(3_000)), 2_000);
        // старые шаблоны (2 с): 1000
        assert_eq!(effective(15_000, Some(2_000)), 1000);
        // срок неизвестен: 1700
        assert_eq!(effective(30_000, None), UNKNOWN_CAP_MS);
        assert_eq!(effective(10_000, None), 1700);
        // хуки без сети — свои 50 мс
        assert_eq!(effective(50, None), 50);
        assert_eq!(effective(50, Some(30_000)), 50);
        // срок агента меньше запаса — без сети
        assert_eq!(effective(10_000, Some(900)), 0);
    }

    /// Сроки по ключам [`key`] (мс), как их отдаёт [`scan`].
    fn map(pairs: &[(&str, Option<u64>)]) -> BTreeMap<String, Option<u64>> {
        pairs.iter().map(|(k, t)| (k.to_string(), *t)).collect()
    }

    /// M8.9 T10: строка старых сроков — по всем нашим записям против «пола» клиента, в порядке
    /// таблицы агента; запись без срока — умолчание агента (Claude Code `PreCompact` — 600 с, не
    /// старая); запись выше «пола» и пары вне таблицы — не старые; у `SessionEnd` Codex «старый» и
    /// срок больше 3 с, и меньше.
    #[test]
    fn stale_hooks_against_client_floor() {
        let old = map(&[
            ("SessionStart:session-start", Some(15_000)),
            ("UserPromptSubmit:prompt", Some(130_000)),
            ("PreToolUse:pre-tool", Some(1_000)),
            ("PostToolUse:post-tool", Some(1_000)),
            ("PostToolUseFailure:post-tool", Some(5_000)),
            ("Stop:checkpoint", Some(10_000)),
            ("PreCompact:checkpoint", None),
            // выше потолка `SessionEnd` Claude Code (60 с): Claude урезает его сам — не старая
            // (M8.9, доправка волны стыков, m7; в M5 была «старой»)
            ("SessionEnd:checkpoint", Some(90_000)),
            ("Notification:notify", Some(1_000)),
        ]);
        let s = stale_hooks(Agent::Claude, &old);
        let events: Vec<(&str, u64, u32)> = s
            .iter()
            .map(|h| (h.event.as_str(), h.ms, h.need_s))
            .collect();
        assert_eq!(
            events,
            [
                ("SessionStart", 15_000, 60),
                // M8.9 T11: 130 с прежних установок — ниже «пола» 330 с
                ("UserPromptSubmit", 130_000, 330),
                ("PreToolUse", 1_000, 30),
                ("PostToolUse", 1_000, 30),
                ("PostToolUseFailure", 5_000, 30),
                ("Stop", 10_000, 60),
            ]
        );
        let line = hooks_stale_line(&s).unwrap();
        assert!(
            line.starts_with(
                "ZeroAIMemory: сроки хуков ZeroAIMemory у агента старые: SessionStart 15 с \
                 (нужно 60), UserPromptSubmit 130 с (нужно 330), PreToolUse 1 с (нужно 30), \
                 PostToolUse 1 с (нужно 30), \
                 PostToolUseFailure 5 с (нужно 30), Stop 10 с (нужно 60) — "
            ),
            "{line}"
        );
        assert!(line.contains("`zam init`"), "{line}");
        // новые сроки — строки нет; дробный срок — с запятой
        let fresh: BTreeMap<String, Option<u64>> = Agent::Claude
            .hook_agent()
            .hooks()
            .iter()
            .map(|h| (key(h.event, h.kind), Some(u64::from(h.timeout_s) * 1000)))
            .collect();
        assert!(stale_hooks(Agent::Claude, &fresh).is_empty());
        assert_eq!(hooks_stale_line(&[]), None);
        let half = stale_hooks(
            Agent::Kimi,
            &map(&[("SubagentStop:subagent-stop", Some(2_500))]),
        );
        assert!(
            hooks_stale_line(&half)
                .unwrap()
                .contains("SubagentStop 2,5 с (нужно 30)")
        );
        // Codex: `SessionEnd` — «пол» и предел 3 с: 10 с и 2 с — «старые» (нужно 3), 3 с — нет
        // (ревью T10, B-m2)
        let codex = |t: u64| stale_hooks(Agent::Codex, &map(&[("SessionEnd:checkpoint", Some(t))]));
        let end = |ms: u64| StaleHook {
            event: "SessionEnd".into(),
            kind: "checkpoint".into(),
            ms,
            need_s: 3,
            file: None,
            by_init: true,
            link: false,
        };
        assert_eq!(codex(10_000), [end(10_000)]);
        assert!(codex(3_000).is_empty());
        assert_eq!(codex(2_000), [end(2_000)]);
        // нет записей — нечего сверять
        assert!(stale_hooks(Agent::Codex, &BTreeMap::new()).is_empty());
        // M8.9 T12, раунд правок 1, I3: запись без срока — умолчание агента для события: у Claude
        // Code `UserPromptSubmit` 30 с (старая, нужно 330), `SessionEnd` 1,5 с (нужно 60),
        // `PreToolUse` 600 с — не старая; у Codex `SessionEnd` 1 с (нужно 3); у Kimi — 30 с
        let none = |a: Agent, k: &str| {
            stale_hooks(a, &map(&[(k, None)]))
                .iter()
                .map(|h| (h.ms, h.need_s))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            none(Agent::Claude, "UserPromptSubmit:prompt"),
            [(30_000, 330)]
        );
        assert_eq!(none(Agent::Claude, "SessionEnd:checkpoint"), [(1_500, 60)]);
        assert!(none(Agent::Claude, "PreToolUse:pre-tool").is_empty());
        assert!(none(Agent::Claude, "Stop:checkpoint").is_empty());
        assert_eq!(none(Agent::Codex, "SessionEnd:checkpoint"), [(1_000, 3)]);
        assert!(none(Agent::Codex, "Stop:checkpoint").is_empty());
        assert_eq!(none(Agent::Kimi, "Stop:checkpoint"), [(30_000, 60)]);
        assert!(none(Agent::Kimi, "PreToolUse:pre-tool").is_empty());
    }

    /// Claude Code: exec form и строка, чужие обработчики — мимо; ключ — «событие:команда»; срок
    /// — с → мс.
    #[test]
    fn claude_settings_timeouts() {
        let text = r#"{"hooks": {
            "SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 15}]}],
            "UserPromptSubmit": [
                {"hooks": [{"type": "command", "command": "my-lint", "timeout": 1}]},
                {"hooks": [{"type": "command", "command": "zam", "args": ["hook", "prompt"], "timeout": 130}]},
                {"hooks": [{"type": "command", "command": "C:\\bin\\zam.exe hook prompt", "timeout": 2.5}]}
            ],
            "PostToolUse": [{"matcher": "Read", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 1}]}],
            "PostToolUseFailure": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "zam", "args": ["hook", "post-tool"], "timeout": 5}]}],
            "Stop": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "checkpoint"]}]}]
        }}"#;
        let v = json_timeouts(text).unwrap();
        assert_eq!(
            of(&v, "UserPromptSubmit:prompt"),
            [Some(130_000), Some(2_500)]
        );
        let c = HookAgent::Claude;
        assert_eq!(
            least(c, "UserPromptSubmit", &of(&v, "UserPromptSubmit:prompt")),
            Some(2_500)
        );
        assert_eq!(of(&v, "SessionStart:session-start"), [Some(15_000)]);
        assert_eq!(of(&v, "PostToolUse:post-tool"), [Some(1_000)]);
        assert_eq!(of(&v, "PostToolUseFailure:post-tool"), [Some(5_000)]);
        // без `timeout` — запись без срока: умолчание агента для события (M8.9 T12, раунд правок
        // 1, I3) — у Claude Code `UserPromptSubmit` 30 с, прочие 600 с; неизвестно — 30 с
        assert_eq!(of(&v, "Stop:checkpoint"), [None]);
        assert_eq!(
            least(c, "UserPromptSubmit", &[Some(130_000), None]),
            Some(30_000)
        );
        assert_eq!(least(c, "Stop", &[None]), Some(600_000));
        assert_eq!(least(c, "Stop", &[Some(10_000), None]), Some(10_000));
        assert_eq!(
            least(c, "Notification", &[None]),
            Some(zam_core::agent_hooks::UNKNOWN_DEFAULT_TIMEOUT_MS)
        );
        assert_eq!(
            least(c, "Stop", &[Some(130_000), Some(60_000)]),
            Some(60_000)
        );
        assert_eq!(event_of("Stop:checkpoint"), "Stop");
        // нет хуков — пусто; не JSON — ошибка
        assert!(json_timeouts(r#"{"model": "opus"}"#).unwrap().is_empty());
        assert!(json_timeouts("{").is_err());
        assert_eq!(least(c, "Stop", &[]), None);
    }

    /// Codex: строка команды с `--agent codex`; `pre-tool` и `prompt` — разные ключи.
    #[test]
    fn codex_hooks_timeouts() {
        let text = r#"{"hooks": {"UserPromptSubmit": [{"hooks": [
            {"type": "command", "command": "zam hook prompt --agent codex", "timeout": 130},
            {"type": "command", "command": "zam hook pre-tool --agent codex", "timeout": 1}
        ]}], "PostToolUse": [{"matcher": "Bash", "hooks": [
            {"type": "command", "command": "zam hook post-tool --agent codex", "timeout": 5}]}]}}"#;
        let v = json_timeouts(text).unwrap();
        assert_eq!(of(&v, "UserPromptSubmit:prompt"), [Some(130_000)]);
        assert_eq!(of(&v, "UserPromptSubmit:pre-tool"), [Some(1_000)]);
        assert_eq!(of(&v, "PostToolUse:post-tool"), [Some(5_000)]);
    }

    /// Kimi Code: `[[hooks]]` с `event` и командой `zam hook <команда>`.
    #[test]
    fn kimi_config_timeouts() {
        let text = "default_model = \"k3\"\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"my-guard\"\ntimeout = 5\n\n[[hooks]]\nevent = \"UserPromptSubmit\"\n\
                    command = \"zam hook prompt --agent kimi\"\ntimeout = 2\n\n[[hooks]]\n\
                    event = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 10\n";
        let v = kimi_timeouts(text).unwrap();
        assert_eq!(of(&v, "UserPromptSubmit:prompt"), [Some(2_000)]);
        assert_eq!(of(&v, "Stop:checkpoint"), [Some(10_000)]);
        assert_eq!(v.len(), 2);
        assert!(
            kimi_timeouts("[ui]\ntheme = \"dark\"\n")
                .unwrap()
                .is_empty()
        );
        assert!(kimi_timeouts("[[hooks]\n").is_err());
    }

    /// Команда хука в строке `zam hook <команда> …` (`zam_core::agent_hooks::zam_hook_kind` —
    /// одно распознавание со сверкой Kimi, автоподъёмом и `zam init`, W7.8); без команды или
    /// чужая строка — `None`.
    fn command_kind(cmd: &str) -> Option<&str> {
        agent_hooks::zam_hook_kind(cmd).filter(|k| !k.is_empty())
    }

    #[test]
    fn zam_command_forms() {
        assert_eq!(command_kind("zam hook prompt"), Some("prompt"));
        assert_eq!(
            command_kind("\"/usr/local/bin/zam\" hook prompt --agent codex"),
            Some("prompt")
        );
        assert_eq!(command_kind("zam hook prompt-x"), Some("prompt-x"));
        assert_eq!(command_kind("zamx hook prompt"), None);
        assert_eq!(command_kind("zam hook"), None);
        assert_eq!(
            command_kind(r#""C:\Program Files\zam\zam.exe" hook stop"#),
            Some("stop")
        );
        assert_eq!(
            handler_kind(&serde_json::json!({"command": "zam", "args": ["hook", "checkpoint"]})),
            Some("checkpoint".to_string())
        );
        assert_eq!(
            handler_kind(&serde_json::json!({"command": "zam", "args": ["status"]})),
            None
        );
        // W7.8: запись Kimi без `--agent kimi` — не наша и для сверки (как у `zam init`)
        let v = kimi_timeouts(
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint\"\ntimeout = 1\n\n\
             [[hooks]]\nevent = \"Stop\"\ncommand = \"zam.exe hook checkpoint --agent kimi\"\n",
        )
        .unwrap();
        assert_eq!(of(&v, "Stop:checkpoint"), [None]);
    }

    /// Каталоги настроек агента из окружения (тест запущен из сессии агента): поиск добавил бы
    /// чужие файлы, а автоподъём — правил бы их. Заданы — тест пропускается.
    fn agent_dirs_set(test: &str) -> bool {
        let set = zam_core::AGENT_DIR_ENV_VARS
            .iter()
            .chain([&zam_core::KIMI_HOME_ENV])
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
        if set {
            eprintln!("SKIP {test}: заданы каталоги настроек агента");
        }
        set
    }

    /// Проект теста `name` под `target/test-tmp` и его «домашний» каталог (пересоздаются).
    fn proj(name: &str) -> (PathBuf, PathBuf) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        (root, home)
    }

    fn env_of(agent: Agent, root: &Path, home: &Path) -> Env {
        Env::new(
            Kind::SessionStart,
            agent,
            std::time::Instant::now(),
            root.to_path_buf(),
            home.to_path_buf(),
        )
    }

    /// Хуки Claude Code `{событие: [{hooks: [zam hook <вид>, срок]}]}`.
    fn claude_hooks(items: &[(&str, &str, u32)]) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        for (event, kind, t) in items {
            m.insert(
                event.to_string(),
                serde_json::json!([{"hooks": [{"type": "command", "command": "zam", "args": ["hook", kind], "timeout": t}]}]),
            );
        }
        serde_json::json!({ "hooks": m })
    }

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// Файлы, где хук поднял сроки, — как в строке дайджеста.
    fn files_of(r: &[RaisedFile]) -> Vec<&str> {
        r.iter().map(|f| f.file.as_str()).collect()
    }

    fn mtime(p: &Path) -> std::time::SystemTime {
        std::fs::metadata(p).unwrap().modified().unwrap()
    }

    /// Ревью T10, B-m11 и M8.9 T12: файл проекта (его правит `zam init`) хук поднимает сам —
    /// строка «подняты … со следующей сессии», копия — в `.zeroaimemory/cache/backups/` (путь от
    /// корня); запись того же ключа в файле уровня пользователя хук не правит — строка со старым
    /// сроком называет этот файл и советует поправить вручную. Повтор: файл проекта не пишется,
    /// остаётся только совет по файлу пользователя.
    #[test]
    fn stale_line_names_files() {
        if agent_dirs_set("stale_line_names_files") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-files");
        let project = root.join(".claude/settings.json");
        let user = home.join(".claude/settings.json");
        let old = claude_hooks(&[
            ("SessionStart", "session-start", 2),
            ("Stop", "checkpoint", 60),
        ])
        .to_string();
        write(&project, &old);
        write(
            &user,
            &claude_hooks(&[
                ("Stop", "checkpoint", 10),
                ("SessionStart", "session-start", 90),
            ])
            .to_string(),
        );
        let env = env_of(Agent::Claude, &root, &home);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        assert_eq!(stale.len(), 2, "{stale:?}");
        let raised = locate_stale(&env, &mut stale, true);
        assert_eq!(files_of(&raised), [".claude/settings.json"]);
        let files: Vec<(&str, Option<&str>, bool)> = stale
            .iter()
            .map(|h| (h.event.as_str(), h.file.as_deref(), h.by_init))
            .collect();
        assert_eq!(files, [("Stop", Some("~/.claude/settings.json"), false)]);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(v["hooks"]["SessionStart"][0]["hooks"][0]["timeout"], 60);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["timeout"], 60);
        // копия — в кэше проекта (путь от корня), рядом с файлом — ничего
        let backup = &raised[0].backup;
        assert!(
            backup.starts_with(".zeroaimemory/cache/backups/claude-settings.json.2"),
            "{backup}"
        );
        assert_eq!(std::fs::read_to_string(root.join(backup)).unwrap(), old);
        assert!(!crate::cmd::init::kimi::backup_path(&project).exists());
        let u: Value = serde_json::from_str(&std::fs::read_to_string(&user).unwrap()).unwrap();
        assert_eq!(
            u["hooks"]["Stop"][0]["hooks"][0]["timeout"], 10,
            "пользователь"
        );
        assert_eq!(
            hooks_raised_line(&raised).unwrap(),
            format!(
                "ZeroAIMemory: сроки хуков ZeroAIMemory подняты в .claude/settings.json (прежние — \
                 {backup}); действуют со следующей сессии агента."
            )
        );
        let line = hooks_stale_line(&stale).unwrap();
        assert!(
            line.contains("старые: Stop 10 с (нужно 60) в ~/.claude/settings.json — "),
            "{line}"
        );
        assert!(!line.contains("нужен `zam init`"), "{line}");
        assert!(
            line.contains(
                "скажи пользователю: срок в ~/.claude/settings.json поправить вручную — `zam \
                 init` правит только файлы проекта (действует с новой сессии агента)."
            ),
            "{line}"
        );
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(
            log.contains("сроки хуков подняты в ") && log.contains("SessionStart 2 → 60 с"),
            "{log}"
        );
        // повтор: файл проекта не пишется, совет по файлу пользователя — прежний
        let before = mtime(&project);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut again = stale_hooks(env.agent, &scan(&env));
        assert!(locate_stale(&env, &mut again, true).is_empty());
        assert_eq!(mtime(&project), before);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].file.as_deref(), Some("~/.claude/settings.json"));
        // строки нет — список пуст
        assert_eq!(hooks_raised_line(&[]), None);
    }

    /// M8.9, волна правок стыков, W7.7: `.claude` проекта — ссылка на каталог вне проекта. Хук
    /// файл не правит (и `zam init` откажет на той же ссылке): запись остаётся с отметкой «ссылка
    /// вне проекта», совет — «поправьте сроки вручную», а не «нужен `zam init`»; причина — в
    /// журнал; файл вне проекта не тронут.
    #[test]
    fn link_outside_project_advises_manual_fix() {
        if agent_dirs_set("link_outside_project_advises_manual_fix") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-link");
        let outside = root.join("outside");
        let old = claude_hooks(&[("SessionStart", "session-start", 2)]).to_string();
        write(&outside.join("settings.json"), &old);
        let proj_dir = root.join("proj");
        std::fs::create_dir_all(proj_dir.join(".zeroaimemory")).unwrap();
        assert!(
            crate::cmd::code::scan::tests::dir_link(&outside, &proj_dir.join(".claude")),
            "ссылка на каталог"
        );
        let env = env_of(Agent::Claude, &proj_dir, &home);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        assert_eq!(stale.len(), 1, "{stale:?}");
        assert!(locate_stale(&env, &mut stale, true).is_empty());
        assert_eq!(
            std::fs::read_to_string(outside.join("settings.json")).unwrap(),
            old
        );
        assert!(!proj_dir.join(".zeroaimemory/cache/backups").exists());
        let got: Vec<(Option<&str>, bool, bool)> = stale
            .iter()
            .map(|h| (h.file.as_deref(), h.by_init, h.link))
            .collect();
        assert_eq!(got, [(Some(".claude/settings.json"), false, true)]);
        let line = hooks_stale_line(&stale).unwrap();
        assert!(
            line.contains(
                "скажи пользователю: файл .claude/settings.json — ссылка вне проекта; поправьте \
                 сроки вручную (действует с новой сессии агента)."
            ),
            "{line}"
        );
        assert!(!line.contains("нужен `zam init`"), "{line}");
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(
            log.contains("не подняты: ") && log.contains("за пределы проекта"),
            "{log}"
        );
        // ссылка вместе с файлом уровня пользователя — оба совета через «;»
        let mut both = stale.clone();
        both.push(StaleHook {
            file: Some("~/.claude/settings.json".into()),
            by_init: false,
            link: false,
            ..stale[0].clone()
        });
        let line = hooks_stale_line(&both).unwrap();
        assert!(
            line.contains(
                "срок в ~/.claude/settings.json поправить вручную — `zam init` правит только \
                 файлы проекта; файл .claude/settings.json — ссылка вне проекта; поправьте сроки \
                 вручную"
            ),
            "{line}"
        );
    }

    /// M8.9, волна правок стыков, M2: подъём — только после закрепления сроков сессии. С id
    /// сессии `resolve` закрепляет сроки старта (прежние) и поднимает файл; без id — закреплять
    /// нечего: файл не тронут, запись остаётся с советом, причина — в журнал.
    #[test]
    fn raise_only_after_pin() {
        if agent_dirs_set("raise_only_after_pin") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-pin-first");
        let project = root.join(".claude/settings.json");
        let old = claude_hooks(&[("SessionStart", "session-start", 15)]).to_string();
        write(&project, &old);
        let env = env_of(Agent::Claude, &root, &home);
        let inp = |s: &str| {
            Input::parse(&super::super::input::from_bytes(s.as_bytes().to_vec()))
                .unwrap()
                .for_agent(Agent::Claude)
        };
        // без id сессии — не поднято
        let t = resolve(
            &env,
            &inp(r#"{"hook_event_name": "SessionStart", "source": "startup"}"#),
        );
        assert!(t.raised.is_empty());
        assert_eq!(t.stale.len(), 1);
        assert!(t.stale[0].by_init);
        assert_eq!(std::fs::read_to_string(&project).unwrap(), old);
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(log.contains("сроки сессии не закреплены"), "{log}");
        // с id — закреплены прежние сроки, файл поднят
        let t = resolve(
            &env,
            &inp(
                r#"{"hook_event_name": "SessionStart", "session_id": "s-pin", "source": "startup"}"#,
            ),
        );
        assert_eq!(files_of(&t.raised), [".claude/settings.json"]);
        assert!(pin_path(&env, "s-pin").exists(), "закреплено до подъёма");
        assert_eq!(
            for_hook(&env, Some("s-pin"), "SessionStart", Kind::SessionStart),
            Some(15_000),
            "сессия держит сроки своего старта"
        );
        assert_eq!(
            scan(&env).get("SessionStart:session-start"),
            Some(&Some(60_000))
        );
    }

    /// M8.9 T12: файл проекта только для чтения — не тронут, совет `zam init` (и `systemMessage`
    /// человеку — `hooks_old`), причина — в журнал хуков.
    #[test]
    fn readonly_project_file_keeps_init_advice() {
        if agent_dirs_set("readonly_project_file_keeps_init_advice") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-readonly");
        let project = root.join(".claude/settings.json");
        let old = claude_hooks(&[("PreToolUse", "pre-tool", 1)]).to_string();
        write(&project, &old);
        let mut perm = std::fs::metadata(&project).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&project, perm.clone()).unwrap();
        let env = env_of(Agent::Claude, &root, &home);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        let raised = locate_stale(&env, &mut stale, true);
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&project, perm).unwrap();
        assert!(raised.is_empty());
        assert_eq!(std::fs::read_to_string(&project).unwrap(), old);
        assert!(!root.join(".zeroaimemory/cache/backups").exists());
        assert_eq!(stale.len(), 1);
        assert!(stale[0].by_init);
        let line = hooks_stale_line(&stale).unwrap();
        assert!(
            line.contains("PreToolUse 1 с (нужно 30) в .claude/settings.json")
                && line.contains("скажи пользователю: нужен `zam init` (действует"),
            "{line}"
        );
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(log.contains("не подняты: файл только для чтения"), "{log}");
    }

    /// M8.9 T12, Codex: `.codex/hooks.json` проекта поднят (запрос 130 → 330); `SessionEnd` 10 с
    /// (выше предела агента 3 с) не опущен — остаётся совет `zam init`; файл `CODEX_HOME` не
    /// правится.
    #[test]
    fn codex_session_end_keeps_advice() {
        if agent_dirs_set("codex_session_end_keeps_advice") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-codex");
        let project = root.join(".codex/hooks.json");
        let h = |kind: &str, t: u32| serde_json::json!([{"hooks": [{"type": "command", "command": format!("zam hook {kind} --agent codex"), "timeout": t}]}]);
        write(
            &project,
            &serde_json::json!({"hooks": {
                "UserPromptSubmit": h("prompt", 130),
                "SessionEnd": h("checkpoint", 10),
            }})
            .to_string(),
        );
        let env = env_of(Agent::Codex, &root, &home);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        let raised = locate_stale(&env, &mut stale, true);
        assert_eq!(files_of(&raised), [".codex/hooks.json"]);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        assert_eq!(
            v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["timeout"],
            330
        );
        assert_eq!(v["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 10);
        let ev: Vec<(&str, bool)> = stale
            .iter()
            .map(|h| (h.event.as_str(), h.by_init))
            .collect();
        assert_eq!(ev, [("SessionEnd", true)]);
        let line = hooks_stale_line(&stale).unwrap();
        assert!(
            line.contains("SessionEnd 10 с (нужно 3) в .codex/hooks.json")
                && line.contains("нужен `zam init`"),
            "{line}"
        );
        // m5: причина — в журнал хуков
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(
            log.contains("срок хука SessionEnd checkpoint в ")
                && log.contains(
                    "hooks.json не поднят: срок 10 с выше предела агента 3 с — опускает только \
                     `zam init`"
                ),
            "{log}"
        );
    }

    /// M8.9 T12, раунд правок 1, m4: две сессии стартуют сразу — файл поднят другим стартом между
    /// чтением и записью: отказ «файл изменился», старые записи сверяются по файлу сейчас — их нет,
    /// совета `zam init` нет; поднятых этим стартом файлов нет. Файл изменил человек (срок всё ещё
    /// старый) — запись остаётся с советом.
    #[test]
    fn raced_raise_rechecks_file() {
        if agent_dirs_set("raced_raise_rechecks_file") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-race");
        let project = root.join(".claude/settings.json");
        let old = claude_hooks(&[("SessionStart", "session-start", 2)]).to_string();
        write(&project, &old);
        let env = env_of(Agent::Claude, &root, &home);
        let raced = |t: u32| {
            let text = claude_hooks(&[("SessionStart", "session-start", t)]).to_string();
            super::super::raise::BEFORE_CHECK.with(|f| {
                *f.borrow_mut() = Some(Box::new(move |p: &Path| std::fs::write(p, &text).unwrap()));
            });
        };
        raced(60);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        let raised = locate_stale(&env, &mut stale, true);
        assert!(raised.is_empty());
        assert!(stale.is_empty(), "{stale:?}");
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        assert!(
            log.contains("не подняты: файл изменился после чтения"),
            "{log}"
        );
        // правка человека со старым сроком — совет остаётся
        write(&project, &old);
        raced(5);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        assert!(locate_stale(&env, &mut stale, true).is_empty());
        super::super::raise::BEFORE_CHECK.with(|f| *f.borrow_mut() = None);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].file.as_deref(), Some(".claude/settings.json"));
    }

    /// Выпущенные RU/EN инструкции Codex обновляются на текущие того же языка с сохранением BOM,
    /// CRLF, комментариев и прочих ключей; копия содержит прежний файл. Текущая, пользовательская
    /// и отсутствующая инструкции не дают ни записи, ни копии.
    #[test]
    fn compact_prompt_migrates_only_released_text() {
        use crate::cmd::init::compact::{self, CODEX_PROMPTS_PREV};

        for (lang, old_prompt, new_prompt) in [
            ("ru", CODEX_PROMPTS_PREV[0].0, CODEX_PROMPTS_PREV[1].0),
            ("en", CODEX_PROMPTS_PREV[0].1, CODEX_PROMPTS_PREV[1].1),
        ] {
            let (root, home) = proj(&format!("zam-cli-compact-migrate-{lang}"));
            let path = root.join(".codex/config.toml");
            let old = compact::codex_merge(
                Some("\u{feff}# мой конфиг\r\nmodel = \"gpt-6.2-sol\"\r\n"),
                120_000,
                old_prompt,
            )
            .unwrap();
            write(&path, &old);
            let env = env_of(Agent::Codex, &root, &home);
            let raised = migrate_compact_prompt(&env).unwrap();
            assert_eq!(raised.file, ".codex/config.toml");
            let new = std::fs::read_to_string(&path).unwrap();
            assert!(new.starts_with("\u{feff}# мой конфиг\r\n"), "{new:?}");
            assert!(!new.replace("\r\n", "").contains('\n'), "{new:?}");
            assert!(new.contains("model = \"gpt-6.2-sol\"\r\n"), "{new}");
            assert!(
                new.contains("model_auto_compact_token_limit = 120000"),
                "{new}"
            );
            let doc: toml::Table = toml::from_str(strip_bom(&new)).unwrap();
            assert_eq!(doc["compact_prompt"].as_str(), Some(new_prompt));
            assert_eq!(
                std::fs::read_to_string(root.join(&raised.backup)).unwrap(),
                old
            );
            assert_eq!(
                compact_prompt_line(Some(&raised)).unwrap(),
                format!(
                    "ZeroAIMemory: Инструкция сжатия Codex обновлена в .codex/config.toml \
                     (копия: {}); действует со следующего сжатия.",
                    raised.backup
                )
            );
            let before = mtime(&path);
            assert!(migrate_compact_prompt(&env).is_none());
            assert_eq!(mtime(&path), before);

            for (name, text) in [
                ("custom", old.replace(old_prompt, &format!("{old_prompt}!"))),
                ("current", old.replace(old_prompt, new_prompt)),
                ("absent", "model = \"gpt-6.2-sol\"\n".into()),
            ] {
                write(&path, &text);
                assert!(migrate_compact_prompt(&env).is_none(), "{lang} {name}");
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    text,
                    "{lang} {name}"
                );
            }
        }
    }

    /// `resolve` обновляет инструкцию Codex без id сессии и без старых сроков хуков; ошибка TOML
    /// не мешает старту и попадает только в журнал.
    #[test]
    fn compact_prompt_resolve_needs_no_session_or_stale_hooks() {
        if agent_dirs_set("compact_prompt_resolve_needs_no_session_or_stale_hooks") {
            return;
        }
        use crate::cmd::init::compact::{self, CODEX_PROMPTS_PREV};

        let (root, home) = proj("zam-cli-compact-resolve");
        let path = root.join(".codex/config.toml");
        write(
            &path,
            &compact::codex_merge(None, 150_000, CODEX_PROMPTS_PREV[0].0).unwrap(),
        );
        let env = env_of(Agent::Codex, &root, &home);
        let inp = Input::parse(&super::super::input::from_bytes(
            br#"{"hook_event_name":"SessionStart","source":"startup"}"#.to_vec(),
        ))
        .unwrap()
        .for_agent(Agent::Codex);
        let t = resolve(&env, &inp);
        assert!(t.stale.is_empty() && t.raised.is_empty());
        assert_eq!(t.compact_prompt.unwrap().file, ".codex/config.toml");
        let doc: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc["compact_prompt"].as_str(),
            Some(CODEX_PROMPTS_PREV[1].0)
        );

        write(&path, "compact_prompt = [\n");
        let t = resolve(&env, &inp);
        assert!(t.compact_prompt.is_none());
        let log = std::fs::read_to_string(env.log_path()).unwrap();
        assert!(
            log.contains("инструкция сжатия Codex") && log.contains("не обновлена"),
            "{log}"
        );
    }

    /// Ссылка `.codex` за пределы проекта, read-only и гонка — отказ без правки файла; причина в
    /// журнале. Сбой rename убирает новую копию и временный файл.
    #[test]
    fn compact_prompt_write_refusals_leave_file() {
        use crate::cmd::init::compact::{self, CODEX_PROMPTS_PREV};

        let (base, home) = proj("zam-cli-compact-refusals");
        let root = base.join("project");
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        let outside = base.join("outside");
        let old = compact::codex_merge(None, 150_000, CODEX_PROMPTS_PREV[0].0).unwrap();
        write(&outside.join("config.toml"), &old);
        assert!(crate::cmd::code::scan::tests::dir_link(
            &outside,
            &root.join(".codex")
        ));
        let env = env_of(Agent::Codex, &root, &home);
        assert!(migrate_compact_prompt(&env).is_none());
        assert_eq!(
            std::fs::read_to_string(outside.join("config.toml")).unwrap(),
            old
        );
        assert!(!root.join(".zeroaimemory/cache/backups").exists());
        let log = std::fs::read_to_string(env.log_path()).unwrap();
        assert!(
            log.contains("не обновлена") && log.contains("за пределы проекта"),
            "{log}"
        );

        let (root, home) = proj("zam-cli-compact-readonly");
        let path = root.join(".codex/config.toml");
        write(&path, &old);
        let mut perm = std::fs::metadata(&path).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&path, perm.clone()).unwrap();
        let env = env_of(Agent::Codex, &root, &home);
        assert!(migrate_compact_prompt(&env).is_none());
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&path, perm).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        let log = std::fs::read_to_string(env.log_path()).unwrap();
        assert!(log.contains("файл только для чтения"), "{log}");

        super::super::raise::BEFORE_CHECK.with(|f| {
            *f.borrow_mut() = Some(Box::new(|p: &Path| std::fs::write(p, "x = 1\n").unwrap()));
        });
        assert!(migrate_compact_prompt(&env).is_none());
        super::super::raise::BEFORE_CHECK.with(|f| *f.borrow_mut() = None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 1\n");
        let log = std::fs::read_to_string(env.log_path()).unwrap();
        assert!(log.contains("файл изменился после чтения"), "{log}");

        write(&path, &old);
        let aside = root.join("config.toml.aside");
        let target = aside.clone();
        super::super::raise::BEFORE_RENAME.with(|f| {
            *f.borrow_mut() = Some(Box::new(move |p: &Path| {
                std::fs::rename(p, &target).unwrap();
                std::fs::create_dir(p).unwrap();
                std::fs::write(p.join("keep"), "x").unwrap();
            }));
        });
        assert!(migrate_compact_prompt(&env).is_none());
        super::super::raise::BEFORE_RENAME.with(|f| *f.borrow_mut() = None);
        assert!(
            !root.join(".zeroaimemory/cache/backups").exists()
                || std::fs::read_dir(root.join(".zeroaimemory/cache/backups"))
                    .unwrap()
                    .next()
                    .is_none()
        );
        std::fs::remove_dir_all(&path).unwrap();
        std::fs::rename(&aside, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        let log = std::fs::read_to_string(env.log_path()).unwrap();
        assert!(log.contains("не обновлена: замена:"), "{log}");
    }

    /// M8.9, волна правок стыков, M6: срок хука запроса у агента (330 с) вмещает ожидание справки
    /// препроцессинга при наибольшем сроке препроцессинга сервера (300 с) — с [`DEEP_EXTRA_MS`] и
    /// запасом [`AGENT_RESERVE_MS`]: иначе верх диапазона настройки давал бы вечную строку
    /// [`STALE_LINE`] у свежего `zam init`.
    #[test]
    fn prompt_hook_timeout_fits_max_preprocess_budget() {
        let max_budget = *zam_server::preprocess::settings::BUDGET_MS_RANGE.end();
        let need = max_budget + DEEP_EXTRA_MS + AGENT_RESERVE_MS;
        let agent_ms = u64::from(agent_hooks::PROMPT_HOOK_TIMEOUT_S) * 1000;
        assert!(need <= agent_ms, "нужно {need} мс, у агента {agent_ms} мс");
        assert!(fits(Some(agent_ms), deep_wait_ms(max_budget)));
    }

    /// m5: причина, по которой запись осталась старой: выше предела агента; ниже «пола»; не старая
    /// — `None`.
    #[test]
    fn left_reason_texts() {
        let st = |event: &str, kind: &str| StaleHook {
            event: event.into(),
            kind: kind.into(),
            ms: 0,
            need_s: 0,
            file: None,
            by_init: true,
            link: false,
        };
        let found = |k: &str, t: Option<u64>| vec![(k.to_string(), t)];
        let x = HookAgent::Codex;
        assert_eq!(
            left_reason(
                x,
                &found("SessionEnd:checkpoint", Some(10_000)),
                &st("SessionEnd", "checkpoint")
            )
            .unwrap(),
            "срок 10 с выше предела агента 3 с — опускает только `zam init`"
        );
        assert_eq!(
            left_reason(
                x,
                &found("Stop:checkpoint", Some(1_000)),
                &st("Stop", "checkpoint")
            )
            .unwrap(),
            "срок 1 с ниже «пола» 60 с"
        );
        assert_eq!(
            left_reason(
                x,
                &found("Stop:checkpoint", None),
                &st("Stop", "checkpoint")
            ),
            None
        );
    }

    /// M8.9 T12, Kimi Code: `config.toml` (общий, правит `zam init`) поднят; повтор не пишет.
    #[test]
    fn kimi_config_raised() {
        if agent_dirs_set("kimi_config_raised") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-kimi");
        let cfg = crate::cmd::hook::kimi_home(&home).join("config.toml");
        let old = "# мои\n[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 15\n";
        write(&cfg, old);
        let env = env_of(Agent::Kimi, &root, &home);
        let mut stale = stale_hooks(env.agent, &scan(&env));
        let raised = locate_stale(&env, &mut stale, true);
        assert_eq!(files_of(&raised), ["~/.kimi-code/config.toml"]);
        assert_eq!(
            raised[0].backup,
            crate::cmd::init::kimi::backup_path(&cfg)
                .to_string_lossy()
                .replace('\\', "/"),
            "копия Kimi — полный путь"
        );
        assert!(stale.is_empty(), "{stale:?}");
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            old.replace("timeout = 15", "timeout = 60")
        );
        assert_eq!(
            std::fs::read_to_string(crate::cmd::init::kimi::backup_path(&cfg)).unwrap(),
            old
        );
        let before = mtime(&cfg);
        let mut again = stale_hooks(env.agent, &scan(&env));
        assert!(again.is_empty());
        assert!(locate_stale(&env, &mut again, true).is_empty());
        assert_eq!(mtime(&cfg), before);
    }

    /// M8.9 T12: сроки старта читаются один раз — до автоподъёма: `start` и закрепление берут
    /// их, а не поднятые в файлах; закреплённое на старте сессии, а файлы уже исправлены
    /// (повторный старт `compact` того же процесса агента) — записи из списка уходят, строки нет.
    #[test]
    fn start_hooks_read_once_before_raise() {
        if agent_dirs_set("start_hooks_read_once_before_raise") {
            return;
        }
        let (root, home) = proj("zam-cli-stale-start");
        write(
            &root.join(".claude/settings.json"),
            &claude_hooks(&[("SessionStart", "session-start", 15)]).to_string(),
        );
        let mut env = env_of(Agent::Claude, &root, &home);
        let at_start = start(&env, Some("s1"), Some("startup"));
        let mut stale = stale_hooks(env.agent, &at_start);
        assert_eq!(
            files_of(&locate_stale(&env, &mut stale, true)),
            [".claude/settings.json"]
        );
        env.start_hooks = Some(at_start);
        assert_eq!(
            start(&env, Some("s1"), Some("startup")).get("SessionStart:session-start"),
            Some(&Some(15_000)),
            "сроки этой сессии — прежние"
        );
        pin_start(&env, "s1", Some("startup"));
        assert_eq!(
            for_hook(&env, Some("s1"), "SessionStart", Kind::SessionStart),
            Some(15_000)
        );
        assert_eq!(
            scan(&env).get("SessionStart:session-start"),
            Some(&Some(60_000))
        );
        // `compact` того же процесса: закреплено 15 с, файл уже 60 — делать нечего
        let env = env_of(Agent::Claude, &root, &home);
        let kept = start(&env, Some("s1"), Some("compact"));
        let mut stale = stale_hooks(env.agent, &kept);
        assert_eq!(stale.len(), 1);
        assert!(locate_stale(&env, &mut stale, true).is_empty());
        assert!(stale.is_empty(), "{stale:?}");
    }

    /// Закрепление: новый формат — сроки всех хуков и `timeout_ms` для прежнего клиента;
    /// закрепление прежнего клиента (только `timeout_ms`) — хук запроса берёт его, прочие —
    /// файлы сейчас; `compact`/`clear` — закреплённое, `startup` — файлы заново.
    #[test]
    fn pin_all_hooks_and_old_pin() {
        // каталоги настроек агента из окружения (тест запущен из сессии агента) добавили бы
        // чужие файлы к поиску
        if zam_core::AGENT_DIR_ENV_VARS
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
        {
            eprintln!("SKIP pin_all_hooks_and_old_pin: заданы каталоги настроек агента");
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-pin");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        let env = Env::new(
            Kind::SessionStart,
            Agent::Claude,
            std::time::Instant::now(),
            root.clone(),
            root.join("home"),
        );
        let settings = |start: u32, prompt: u32| {
            let s = serde_json::json!({"hooks": {
                "SessionStart": [{"hooks": [{"command": "zam", "args": ["hook", "session-start"], "timeout": start}]}],
                "UserPromptSubmit": [{"hooks": [{"command": "zam", "args": ["hook", "prompt"], "timeout": prompt}]}],
            }});
            std::fs::write(root.join(".claude/settings.json"), s.to_string()).unwrap();
        };
        settings(2, 2);
        let m = start(&env, Some("s1"), Some("startup"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(2_000)));
        assert!(!pin_path(&env, "s1").exists(), "start — без записи");
        pin_start(&env, "s1", Some("startup"));
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(pin_path(&env, "s1")).unwrap()).unwrap();
        assert_eq!(raw["timeout_ms"], 2000);
        assert_eq!(raw["agent"], "claude-code");
        // `zam init` посреди сессии: закреплённое
        settings(15, 130);
        assert_eq!(
            for_hook(&env, Some("s1"), "SessionStart", Kind::SessionStart),
            Some(2_000)
        );
        assert_eq!(for_session(&env, Some("s1")), Some(2_000));
        let m = start(&env, Some("s1"), Some("compact"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(2_000)));
        // ключа нет в закреплении — неизвестен
        assert_eq!(for_hook(&env, Some("s1"), "Stop", Kind::Checkpoint), None);
        // новый процесс агента — заново
        let m = start(&env, Some("s1"), Some("resume"));
        assert_eq!(m.get("SessionStart:session-start"), Some(&Some(15_000)));
        pin_start(&env, "s1", Some("resume"));
        assert_eq!(
            for_hook(&env, Some("s1"), "SessionStart", Kind::SessionStart),
            Some(15_000)
        );
        // закрепление прежнего клиента: хук запроса — его срок, прочие — файлы сейчас
        std::fs::write(
            pin_path(&env, "s2"),
            r#"{"agent": "claude-code", "timeout_ms": 2000}"#,
        )
        .unwrap();
        assert_eq!(for_session(&env, Some("s2")), Some(2_000));
        assert_eq!(
            for_hook(&env, Some("s2"), "SessionStart", Kind::SessionStart),
            Some(15_000)
        );
        // без сессии — файлы сейчас
        assert_eq!(current(&env), Some(130_000));
    }
}
