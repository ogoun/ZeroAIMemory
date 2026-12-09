//! `zam hook post-tool` — два режима.
//!
//! **Ошибка** (бюджет — 10 000 мс, не больше срока хука у агента минус 1000 мс;
//! `timeout_ms` по остатку срока, §2.3): `PostToolUseFailure.error` (Claude Code) или у Codex
//! `PostToolUse` с кодом выхода ≠ 0 — `stderr` или хвост вывода (M8.10 §17.6в п. 1: у Codex 0.174
//! `tool_response` — только вывод, код — из журнала сессии; [`codex_error`]), без кода — непустой
//! `stderr`. Сначала локальный `error_regex` по кэшу
//! триггеров (первые [`ERROR_SCAN_MAX`] байт), затем `/recall(post_tool)`. Сервер сам
//! проверяет `error_regex`, поэтому при ответе сервера локальные подсказки добавляются только
//! для записей, которых нет в его `items`; сервер недоступен — остаются локальные. Повторы не
//! гасятся: подсказка об ошибке выдаётся при каждой ошибке (§10.3). Подсказки — по ключу
//! `post_tool`; в журнал сессии (ключ `session_journal`) — `Ev::Error` и, если известна
//! команда, `Ev::Cmd {ok: false, err_fp}`. Петля (§9.3, ключ `session_journal`, и при
//! выключенном `post_tool`): тот же `err_fp` в журнале [`LOOP_AT`]-й раз — строка «эта ошибка
//! повторяется N-й раз в сессии…», раз на отпечаток ([`repeat_hint`]). Ответ сервера с
//! `holdout: true` (контрольная группа A/B, M6 §12) — тишина: ни локальных `error_regex`, ни
//! строки петли, маркер сессии ставится ([`cache::note_holdout`]).
//!
//! M7.1 §4.6: ожидаемый ненулевой код ([`expected_exit`]: `grep`, `diff`, `test`… с кодом 1 без
//! stderr) — не ошибка, а успех команды (`Ev::Cmd {ok: true}`, без сети); сбой класса «не
//! повторяй» ([`dont_repeat_class`]: 401, 403, квота, диск, 429, 400/422) — к подсказкам сервера
//! (запрос `/recall(post_tool)` — как у любой ошибки) и `error_regex` добавляется строка класса,
//! построенная локально, раз за сессию на класс и отпечаток; сервер недоступен — строка всё
//! равно есть; в запрос `/recall(post_tool)` — имена каталогов из команды `path_words`
//! ([`zam_core::shell::path_words`]: первые 16 КиБ команды, после маскировки секретов): сервер
//! не считает их предметом ошибки.
//!
//! **Успех** (M4.5 §6.3, §9.1; `PostToolUse` без ошибки; без сети, бюджет 50 мс):
//! - `Read` — `Ev::Read` и знание о файле по `file-refs.json` ([`file_context`], ключ
//!   `file_context`): до 3 записей, раз за сессию на файл (`shown-<сессия>.json`, ключ
//!   `file:<путь>`), ссылка `stale` — «возможно устарело», ссылка на символ называет его
//!   ([`file_hint`], M5.6 §8);
//! - `Write|Edit|MultiEdit|NotebookEdit|apply_patch` — `Ev::Edit` по каждому пути и строка
//!   `{path, hash}` в очередь `changed-<сессия>.jsonl` (при решении; файл больше
//!   [`HASH_MAX`] не хэшируется — его поймает `zam refs check`, удалённый — хэш
//!   [`MISSING_HASH`]). M5.6 §8: у пути в `file-refs.json` есть ссылка на символ, файл кода не
//!   больше [`SYMBOLS_MAX_BYTES`] — он разбирается (`zam_code::symbol_hashes`, без запроса
//!   ссылок) и в строку идут хэши тел **всех** его символов (решение составителя плана 5: кэш
//!   ссылок может отставать); отсечка — [`SYMBOLS_PARSE_MS`] на все файлы хука; не успел,
//!   разбор неполный или файл больше — строка без `symbols` (сервер судит по хэшу файла);
//! - `Bash` — `Ev::Cmd {exe, ok: true}` (первое слово команды);
//! - MCP [`MCP_MEMORY_LOG`] — `Ev::MemoryWrite {kind}` из `tool_input.kind` (§9.3: запись
//!   insight через MCP гасит напоминание о паре «ошибка → исправление»); M8.7 §4.2:
//!   [`MCP_UPDATE_ENTRY`] — `Ev::MemoryWrite {kind: task}` при `action` `status` или `claim`
//!   (правка задачи гасит напоминание `Stop` о застое), иначе `{kind: update}`;
//!   [`MCP_MEMORY_WRITE`] — `{kind: note}` ([`mcp_write_kind`]).
//!
//! Путь — относительно корня проекта по правилам ссылок ([`crate::cmd::refs::ref_path`]);
//! файл вне корня в журнал и очередь не попадает.
//!
//! M8.8:
//! - **Хук внутри субагента** (во входе `agent_id`, Claude Code): события журнала, строка петли и
//!   показы (`shown-*`, учёт вывода) — в сессии субагента ([`super::journal_session`]); маркер
//!   правок и очередь изменённых файлов — у родителя (`session_id`).
//! - **Тривиальная ошибка** ([`trivial_error`]: чтение несуществующего файла, поиск без
//!   совпадений) — `Ev::Cmd {ok: false, trivial: true}` без `Ev::Error`: ни строки петли, ни пары
//!   «ошибка → исправление» с советом записать ловушку; подсказки памяти — как у любой ошибки.
//! - **Итог субагента родителю** — в режиме успеха строки невыданных итогов `subdone-*` и
//!   запасной путь после инструмента делегирования ([`super::subagent_stop::deliver`]).
//!
//! M8.10 §4.3 (Kimi Code ≥ порога, `Env::inject`): успех с коротким `tool_output` (меньше
//! [`KIMI_TOOL_OUTPUT_UTF16`] единиц UTF-16) — свой вывод и очередь сессии сразу в результат
//! инструмента ([`inject`], `updatedToolOutput`); длинный результат, ошибка — в очередь, как у
//! Kimi 2.8.1.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use regex::RegexBuilder;
use serde_json::{Value, json};

use super::cache::{self, PathRefs, Shown, Trigger};
use super::deferred::{self, Class, Tag};
use super::input::Input;
use super::journal::{self, Ev};
use super::output::Output;
use super::pre_tool::{is_edit_tool, patch_files};
use super::{Agent, Env, Flag, Kind, Settings, head_bytes, shown_title};
use crate::cmd::refs::{self, MISSING_HASH};

/// Предел файла, который `post-tool` хэширует в бюджете 50 мс, байт.
pub const HASH_MAX: u64 = 8 * 1024 * 1024;
/// Предел файла, который `post-tool` разбирает на символы (M5.6 §10), байт.
pub const SYMBOLS_MAX_BYTES: u64 = 512 * 1024;
/// Отсечка разбора символов правленых файлов — на все файлы одного хука, мс (M5.6 §10).
pub const SYMBOLS_PARSE_MS: u64 = 20;
/// Записей в строке знания о файле.
const FILE_ITEMS_MAX: usize = 3;
/// Предел заголовка записи в строке знания о файле, символов.
const TITLE_MAX: usize = 120;
/// Сканируемая и отправляемая часть ошибки, байт (как `ERROR_SCAN_MAX` сервера).
pub const ERROR_SCAN_MAX: usize = 64 * 1024;
/// Предел размера скомпилированного regex — как у сервера.
const REGEX_SIZE_LIMIT: usize = 1 << 20;
/// Начало строки подсказки об ошибке (как у сервера).
const LEAD: &str = "эта ошибка уже разбиралась: ";

/// Текст ошибки из stdin (fix round 1, I-1): у Claude Code и Kimi Code (M8: объект ошибки Kimi
/// разобран в строку `error.message`, [`super::input::kimi_normalize`]) — только
/// `PostToolUseFailure.error` (успешный Bash со stderr — успех: предупреждения компиляторов и
/// прогресс идут в stderr); у Codex — `PostToolUse` по коду выхода ([`codex_error`]; поиск кода в
/// журнале — с учётом промахов сессии, [`codex_exit_tracked`]).
pub fn error_text(env: &Env, inp: &Input) -> Option<String> {
    error_of(inp, env.agent, Some(env))
}

/// [`error_text`] без кэша проекта: код выхода Codex ищется полным поиском, промахи не
/// считаются (юнит-тесты).
#[cfg(test)]
pub fn error_text_of(inp: &Input, agent: Agent) -> Option<String> {
    error_of(inp, agent, None)
}

fn error_of(inp: &Input, agent: Agent, env: Option<&Env>) -> Option<String> {
    let s = if inp.event == "PostToolUseFailure" {
        inp.str("error").map(str::to_string)
    } else if agent == Agent::Codex {
        codex_error(inp, env)
    } else {
        None
    };
    s.filter(|e| !e.trim().is_empty())
}

/// Пути кода выхода в объекте `tool_response` Codex.
const EXIT_CODE_POINTERS: [&str; 3] = ["/exit_code", "/exitCode", "/metadata/exit_code"];
/// Хвост журнала Codex, где [`codex_exit_code`] ищет код выхода команды, байт: вывод команды
/// Codex собирает до 1 МиБ (`UNIFIED_EXEC_OUTPUT_MAX_BYTES`), с экранированием JSON строка
/// `item_completed` команды обычно целиком в окне.
pub const CODEX_TAIL: u64 = 4 * 1024 * 1024;
/// Первое, короткое окно [`codex_exit_code`], байт: строка команды — последняя или почти
/// последняя в журнале, большое окно читается, только если её здесь нет.
const CODEX_TAIL_FIRST: u64 = 256 * 1024;
/// Пауза перед единственным повтором поиска кода выхода в журнале Codex (M8.10 §17.6в п. 1,
/// раунд правок 1): писатель журнала мог не успеть сбросить строку команды к запуску хука.
/// Бюджет `post-tool` — 10 с, повтор с паузой в него укладывается.
const CODEX_RETRY: Duration = Duration::from_millis(100);
/// Промахов поиска кода выхода Codex подряд в сессии, после которых поиск короткий — только окно
/// [`CODEX_TAIL_FIRST`], без повтора и без окна [`CODEX_TAIL`] (M8.10, рецензия B Important 1):
/// раз строк команд в журнале нет (формат не тот — id вызова и записи `CommandExecution` разные),
/// каждая команда платила бы паузой [`CODEX_RETRY`] и чтением 4 МБ. Попадание возвращает полный
/// поиск.
pub const CODEX_MISSES_MAX: u32 = 3;
/// Префикс файла промахов поиска кода выхода Codex в кэше проекта: `codexexit-<сессия>.json`.
pub const CODEX_EXIT_PREFIX: &str = "codexexit-";

/// Поиск кода выхода Codex в сессии: файл `cache/codexexit-<сессия>.json` ([`codex_exit_tracked`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CodexExits {
    /// Промахов подряд (кода нет); попадание сбрасывает.
    pub misses: u32,
    /// Всех промахов сессии — доля команд без кода видна по файлу.
    #[serde(default)]
    pub missed: u64,
    /// Попаданий сессии.
    #[serde(default)]
    pub found: u64,
    /// Строка `hooks.log` о коротком поиске записана — одна за сессию.
    #[serde(default)]
    pub noted: bool,
}

impl CodexExits {
    /// Поиск короткий: [`CODEX_MISSES_MAX`] промахов подряд.
    pub fn short(self) -> bool {
        self.misses >= CODEX_MISSES_MAX
    }

    /// Счёт после поиска с итогом `code`; `true` — пора строка `hooks.log` о коротком поиске
    /// (промахов подряд стало [`CODEX_MISSES_MAX`], строки в сессии ещё не было).
    pub fn after(self, code: Option<i64>) -> (CodexExits, bool) {
        if code.is_some() {
            let next = CodexExits {
                misses: 0,
                found: self.found.saturating_add(1),
                ..self
            };
            return (next, false);
        }
        let mut next = CodexExits {
            misses: self.misses.saturating_add(1),
            missed: self.missed.saturating_add(1),
            ..self
        };
        let note = next.short() && !next.noted;
        next.noted |= note;
        (next, note)
    }
}

/// Файл промахов поиска кода выхода Codex сессии `session`.
pub fn codex_exits_path(env: &Env, session: &str) -> std::path::PathBuf {
    env.cache_dir().join(format!(
        "{CODEX_EXIT_PREFIX}{}.json",
        cache::session_file_part(session)
    ))
}

/// Ожидание замка файла промахов: дольше — запись без замка (счёт может потерять единицу).
const CODEX_EXITS_LOCK_WAIT: Duration = Duration::from_millis(20);

/// Ошибка команды Codex (`PostToolUse`; M8.10 §17.6в п. 1):
/// - `tool_response` — объект (или строка JSON с объектом): код выхода — `exit_code`, `exitCode`,
///   `metadata.exit_code`; вывод — `output` (stdout и stderr вместе), иначе `stdout`;
/// - `tool_response` — простая строка: у `Bash` Codex 0.174 это только вывод команды, stdout и
///   stderr вместе, без кода (`ExecCommandToolOutput::post_tool_use_response`,
///   `codex-rs/core/src/tools/context.rs`, тег `rust-v0.174.0`) — код берётся из журнала агента
///   ([`codex_exit_code`]) **[решение исполнителя M8.10]**: спецификация ждала код в
///   `tool_response`, исходники 0.174 его туда не кладут.
///
/// Код 0 — успех. Код ≠ 0 — непустой `stderr`, а без него — хвост вывода за строкой
/// `Exit code N` (вместе — до [`ERROR_SCAN_MAX`] байт): тот же вид, что у
/// `PostToolUseFailure.error` Claude Code, поэтому ожидаемый код ([`expected_exit`]: `grep`,
/// `diff`) и тривиальная ошибка ([`trivial_error`]) узнаются тем же правилом **[решение
/// исполнителя M8.10]**. Кода нет (не найден в журнале и после повтора — [`codex_exit_tracked`],
/// без `env` — [`codex_exit_code_retry`]; итог запомнен во входе `Input::codex_exit`; ответ без
/// кода) — ошибка только по непустому `stderr`, как прежде.
fn codex_error(inp: &Input, env: Option<&Env>) -> Option<String> {
    let tr = inp.v.get("tool_response")?;
    let parsed;
    let (obj, plain) = match tr {
        Value::String(t) => match serde_json::from_str::<Value>(t) {
            Ok(v) if v.is_object() => {
                parsed = v;
                (Some(&parsed), None)
            }
            _ => (None, Some(t.as_str())),
        },
        v if v.is_object() => (Some(v), None),
        _ => return None,
    };
    let field = |k: &str| {
        obj.and_then(|o| o.get(k))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    };
    let code = obj
        .and_then(|o| {
            EXIT_CODE_POINTERS
                .iter()
                .find_map(|p| o.pointer(p).and_then(Value::as_i64))
        })
        .or_else(|| {
            // простой вывод `Bash` (Codex 0.174) — код из журнала сессии
            let bash = plain.is_some() && inp.str("tool_name") == Some("Bash");
            let path = inp
                .str("transcript_path")
                .filter(|p| !p.is_empty() && bash)?;
            let id = inp.str("tool_use_id")?;
            let path = Path::new(path);
            *inp.codex_exit.get_or_init(|| match env {
                Some(env) => codex_exit_tracked(env, inp.session_id.as_deref(), path, id),
                None => codex_exit_code_retry(path, id, CODEX_RETRY),
            })
        });
    match code {
        Some(0) => None,
        Some(n) => Some(match field("stderr") {
            Some(e) => e.to_string(),
            None => {
                let head = format!("Exit code {n}\n");
                let out = plain
                    .or_else(|| field("output"))
                    .or_else(|| field("stdout"));
                let tail = tail_bytes(out.unwrap_or(""), ERROR_SCAN_MAX - head.len());
                format!("{head}{tail}")
            }
        }),
        None => field("stderr").map(str::to_string),
    }
}

/// Последние не больше `max` байт `s` на границе символа.
fn tail_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Код выхода команды Codex ≥ 0.174 по журналу сессии `transcript` (M8.10 §17.6в п. 1): последняя
/// строка `{"type": "event_msg", "payload": {"type": "item_completed", "item": {"type":
/// "CommandExecution", "id": <id>, "exit_code": N, …}}}` с `id` — `tool_use_id` входа хука
/// (`exec-<uuid>`). Codex пишет её до хука: `emit_exec_end_for_unified_exec` ждёт записи события,
/// затем ответ инструмента уходит хукам `PostToolUse` (`core/src/unified_exec/process_manager.rs`,
/// `tools/registry.rs`, `rust-v0.174.0`); писатель журнала сбрасывает файл на каждой пачке строк.
/// Читается хвост журнала: [`CODEX_TAIL_FIRST`] байт, нет строки — [`CODEX_TAIL`] (как оценка
/// контекста, [`super::context_hint::estimate`]). Нет журнала, строки или кода — `None`: ошибка
/// тогда — только по `stderr`, как до M8.10.
pub fn codex_exit_code(transcript: &Path, id: &str) -> Option<i64> {
    codex_exit_code_in(transcript, id, &[CODEX_TAIL_FIRST, CODEX_TAIL])
}

/// [`codex_exit_code`] по окнам хвоста `windows` (байт, по возрастанию): следующее читается,
/// только если в прежнем строки нет, а файл длиннее окна.
fn codex_exit_code_in(transcript: &Path, id: &str, windows: &[u64]) -> Option<i64> {
    let mut f = std::fs::File::open(transcript).ok()?;
    let len = f.metadata().ok()?.len();
    let needle = serde_json::to_string(id).ok()?;
    for &window in windows {
        let from = len.saturating_sub(window);
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut buf = Vec::with_capacity((len - from) as usize);
        (&mut f).take(window).read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let mut lines = text.split('\n');
        // первая строка окна обрезана, если окно — не весь файл
        if from > 0 {
            lines.next();
        }
        let code = lines.rev().filter(|l| l.contains(&needle)).find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            let (p, item) = (&v["payload"], &v["payload"]["item"]);
            let ours = v["type"] == "event_msg"
                && p["type"] == "item_completed"
                && item["type"] == "CommandExecution"
                && item["id"] == id;
            if ours {
                item["exit_code"].as_i64()
            } else {
                None
            }
        });
        if code.is_some() || from == 0 {
            return code;
        }
    }
    None
}

/// [`codex_exit_code`] с одним повтором после паузы `pause`, если журнал есть, а строки команды в
/// нём нет (M8.10 §17.6в п. 1, раунд правок 1: гонка с писателем журнала Codex).
pub fn codex_exit_code_retry(transcript: &Path, id: &str, pause: Duration) -> Option<i64> {
    let code = codex_exit_code(transcript, id);
    if code.is_some() || !transcript.is_file() {
        return code;
    }
    std::thread::sleep(pause);
    codex_exit_code(transcript, id)
}

/// Код выхода команды `id` по журналу `transcript` с учётом промахов сессии `session` (M8.10,
/// рецензия B Important 1; [`CodexExits`] в [`codex_exits_path`]): до [`CODEX_MISSES_MAX`]
/// промахов подряд — [`codex_exit_code_retry`], дальше — короткий поиск (окно
/// [`CODEX_TAIL_FIRST`], без паузы); попадание сбрасывает счёт подряд. На
/// [`CODEX_MISSES_MAX`]-м промахе подряд — одна строка `hooks.log` за сессию (с числом промахов и
/// попаданий). Без `session_id` — полный поиск и строка на каждый промах. Файл читается до поиска
/// без замка, итог пишется под замком поверх перечитанного.
pub fn codex_exit_tracked(
    env: &Env,
    session: Option<&str>,
    transcript: &Path,
    id: &str,
) -> Option<i64> {
    let Some(session) = session else {
        let code = codex_exit_code_retry(transcript, id, CODEX_RETRY);
        if code.is_none() {
            env.log(&format!(
                "код выхода Codex не найден в журнале (tool_use_id {id}, сессии нет) — команда \
                 считается успешной"
            ));
        }
        return code;
    };
    let path = codex_exits_path(env, session);
    let read = || match cache::read_json_file::<CodexExits>(&path) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            env.log(&format!(
                "счётчик промахов кода выхода Codex начат заново: {e}"
            ));
            CodexExits::default()
        }
    };
    let code = if read().short() {
        codex_exit_code_in(transcript, id, &[CODEX_TAIL_FIRST])
    } else {
        codex_exit_code_retry(transcript, id, CODEX_RETRY)
    };
    let _ = cache::create_cache_dir(&env.cache_dir());
    let lock = cache::file_lock(&path, CODEX_EXITS_LOCK_WAIT);
    let (next, note) = read().after(code);
    if let Err(e) = cache::write_json_file(&path, &next) {
        env.log(&format!("запись счётчика промахов кода выхода Codex: {e}"));
    }
    drop(lock);
    if note {
        env.log(&format!(
            "код выхода Codex не находится в журнале сессии (промахов подряд: {}, последний \
             tool_use_id {id}; всего промахов {}, найден {}) — дальше без повтора и без окна 4 МБ, \
             команды без кода считаются успешными; счёт — {}",
            next.misses,
            next.missed,
            next.found,
            path.display()
        ));
    }
    code
}

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    // код выхода Codex не нашёлся — команда считается успешной; промахи сессии считает
    // `codex_exit_tracked` (файл `codexexit-<сессия>.json`, одна строка `hooks.log` за сессию)
    let error = error_text(env, inp);
    match error {
        // ожидаемый ненулевой код (M7.1 §4.6 п. 1) — исход команды, а не сбой
        Some(error) if command_head(inp).is_some_and(|c| expected_exit(&c, &error)) => {
            success(env, inp, s)
        }
        Some(error) => failure(env, inp, s, &error),
        None if inp.event == "PostToolUse" => success(env, inp, s),
        None => Output::Empty,
    }
}

/// Программы, у которых код 1 — исход проверки, а не сбой (M7.1 §4.6 п. 1): «совпадений нет»,
/// «файлы различаются», «ложно». У `git` — только `git diff --quiet | --exit-code`.
pub const EXIT_1_PROGRAMS: [&str; 6] = ["grep", "rg", "diff", "cmp", "test", "["];
/// Начала строк-диагностик (stderr) в выводе, кроме имени самой программы: сообщения `git`
/// (`error:`, `fatal:`, `warning:`), справка `usage:` и оболочки.
const DIAG_WORDS: [&str; 9] = [
    "error", "fatal", "warning", "usage", "bash", "sh", "zsh", "dash", "ksh",
];

/// Ожидаемый ненулевой код (M7.1 §4.6 п. 1): простая команда `cmd`
/// ([`zam_core::shell::is_simple`]: без `|`, `;`, `&&`, `||`, фона, второй строки и без
/// подстановок `$(…)`, `` `…` ``, `<(…)`, `>(…)` — их сбой прячется в коде внешней программы) —
/// программа из [`EXIT_1_PROGRAMS`] или `git diff` с `--quiet`/`--exit-code` — завершилась кодом 1
/// и без stderr. Код — первая строка `error` `Exit code 1` (Claude Code; stdout и stderr идут за
/// ней одним текстом), поэтому stderr — строки-диагностики после неё ([`has_diagnostics`])
/// **[решение исполнителя, задача 8 M7.1]**; разница `diff`, счётчик `grep -c` и «a b differ»
/// `cmp` — stdout. У Codex со stderr `error` — сам stderr без строки кода: не ожидаемый; без
/// stderr — строка `Exit code N` и хвост вывода, как у Claude Code ([`codex_error`], M8.10).
pub fn expected_exit(cmd: &str, error: &str) -> bool {
    let (head, body) = error.split_once('\n').unwrap_or((error, ""));
    if !head.trim().eq_ignore_ascii_case("exit code 1") || !zam_core::shell::is_simple(cmd) {
        return false;
    }
    let Some(prog) = program_name(cmd) else {
        return false;
    };
    let words = zam_core::shell::words(cmd);
    let args = words
        .iter()
        .skip_while(|w| zam_core::shell::is_assignment(w))
        .skip(1)
        .map(String::as_str);
    let listed = match prog.as_str() {
        "git" => git_diff_exit_code(args),
        p => EXIT_1_PROGRAMS.contains(&p),
    };
    listed && !has_diagnostics(body, &prog)
}

/// Программы, которые только читают или проверяют файл (M8.8, [`trivial_error`]); `cd`, `echo`,
/// `pwd` — связки вокруг них.
const READ_ONLY_PROGRAMS: [&str; 22] = [
    "ls",
    "dir",
    "cat",
    "type",
    "stat",
    "test",
    "[",
    "head",
    "tail",
    "wc",
    "file",
    "less",
    "more",
    "get-item",
    "get-childitem",
    "get-content",
    "gc",
    "gci",
    "test-path",
    "cd",
    "echo",
    "pwd",
];
/// Признаки «файла нет» в тексте ошибки (POSIX, PowerShell, cmd; русская локаль Windows).
const MISSING_FILE_MARKS: [&str; 8] = [
    "no such file or directory",
    "cannot access",
    "cannot find path",
    "cannot find the path",
    "the system cannot find the file",
    "не удается найти",
    "не удаётся найти",
    "does not exist",
];
/// Программы поиска, у которых код 1 без вывода — «совпадений нет».
const SEARCH_PROGRAMS: [&str; 5] = ["grep", "rg", "findstr", "select-string", "sls"];

/// Тривиальная ошибка (M8.8): не повод записывать ловушку —
/// 1. все простые команды строки — чтение или проверка файла ([`READ_ONLY_PROGRAMS`]: `ls`,
///    `cat`, `stat`, `test`, `[ -f`, `head`, `Get-Content`, `Test-Path`…), а в ошибке —
///    признак «файла нет» ([`MISSING_FILE_MARKS`]);
/// 2. последняя простая команда — поиск ([`SEARCH_PROGRAMS`]: `grep`, `rg`, `findstr`,
///    `Select-String`), первая строка ошибки — `Exit code 1`, дальше пусто (совпадений нет; у
///    конвейера код — последней команды).
pub fn trivial_error(cmd: &str, error: &str) -> bool {
    let segs = zam_core::shell::segments(cmd);
    let progs: Vec<String> = segs.iter().filter_map(|c| program_name(c)).collect();
    if progs.is_empty() || progs.len() != segs.len() {
        return false;
    }
    let low = error.to_lowercase();
    if progs
        .iter()
        .all(|p| READ_ONLY_PROGRAMS.contains(&p.as_str()))
        && MISSING_FILE_MARKS.iter().any(|m| low.contains(m))
    {
        return true;
    }
    let (head, body) = error.split_once('\n').unwrap_or((error, ""));
    // служебная строка Claude Code о сброшенном каталоге — не вывод команды
    let output = body
        .lines()
        .any(|l| !l.trim().is_empty() && !l.starts_with("Shell cwd was reset"));
    progs
        .last()
        .is_some_and(|p| SEARCH_PROGRAMS.contains(&p.as_str()))
        && head.trim().eq_ignore_ascii_case("exit code 1")
        && !output
}

/// Программа команды или слова: [`journal::exe_of`] (настоящая программа строки — без `cd X &&`,
/// присваиваний, обёрток `env`/`timeout`/`time` и пути) без регистра и суффикса `.exe`.
fn program_name(cmd: &str) -> Option<String> {
    let exe = journal::exe_of(cmd)?.to_lowercase();
    Some(match exe.strip_suffix(".exe") {
        Some(b) => b.to_string(),
        None => exe,
    })
}

/// `git [-C <путь>] [-c <ключ=значение>] [--флаги] diff … --quiet | --exit-code`.
fn git_diff_exit_code<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    while let Some(a) = args.next() {
        match a {
            "-C" | "-c" => {
                args.next();
            }
            "diff" => return args.any(|a| a == "--quiet" || a == "--exit-code"),
            a if a.starts_with('-') => {}
            _ => return false,
        }
    }
    false
}

/// В выводе есть строка-диагностика ([`expected_exit`]). Диагностика начинается с первой
/// колонки (строки контекста `diff -u` с отступом — stdout) и это одно из:
/// - слово до `:` без пробелов — программа `prog`, оболочка (`bash:`, `/usr/bin/bash:`) или
///   слово из [`DIAG_WORDS`];
/// - `<имя>:<число>:` — сообщение скрипта или оболочки с номером строки, в том числе zsh
///   `(eval):1: no such file or directory: …` (у программ списка с кодом 1 такого stdout нет:
///   `grep -n` без совпадений ничего не печатает);
/// - Python: `Traceback (most recent call last):` и `<Имя>Error: …` (с модулем —
///   `requests.exceptions.ConnectionError: …`).
fn has_diagnostics(body: &str, prog: &str) -> bool {
    body.lines().any(|l| {
        if l == "Traceback (most recent call last):" {
            return true;
        }
        let Some((word, rest)) = l.split_once(':') else {
            return false;
        };
        if word.is_empty() || word.contains(char::is_whitespace) {
            return false;
        }
        let numbered = rest
            .split_once(':')
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let python_error = word.rsplit('.').next().is_some_and(|w| {
            w.len() > "Error".len()
                && w.ends_with("Error")
                && w.starts_with(|c: char| c.is_ascii_uppercase())
                && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        let named =
            program_name(word).is_some_and(|w| w == prog || DIAG_WORDS.contains(&w.as_str()));
        numbered || python_error || named
    })
}

/// Класс сбоя, который повтор той же команды не исправит (M7.1 §4.6 п. 2): строка «не
/// повторяй» ([`DontRepeat::line`]) строится локально, без сети, и добавляется к подсказкам
/// сервера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DontRepeat {
    /// 401, `invalid_grant` — учётные данные.
    Auth,
    /// 403, scope — права.
    Scope,
    /// Квота, кредиты.
    Quota,
    /// `ENOSPC`, «No space left on device» — диск.
    NoSpace,
    /// 429 — лимит запросов (`Retry-After`).
    RateLimit,
    /// 400, 422 — неверный запрос.
    BadRequest,
}

/// Код HTTP в тексте ошибки: `HTTP 401`, `HTTP/1.1 401`, `status: 401`, `status code 401`,
/// `returned error: 401`, `response code 401` — или `401 Unauthorized` (имена `names`).
fn http_status(code: &str, names: &str) -> String {
    format!(
        r"\b(?:HTTP(?:/\d(?:\.\d)?)?[ :]+|status(?:[ _]?code)?\s*[:=]?\s*|returned error:?\s*|response code:?\s*){code}\b|\b{code}\s+(?:{names}|client error)\b"
    )
}

impl DontRepeat {
    /// Порядок проверки: точные признаки раньше общих (`insufficient_quota` приходит с 429, «API
    /// rate limit exceeded» — с 403).
    pub const ALL: [DontRepeat; 6] = [
        DontRepeat::NoSpace,
        DontRepeat::Quota,
        DontRepeat::RateLimit,
        DontRepeat::Auth,
        DontRepeat::Scope,
        DontRepeat::BadRequest,
    ];

    /// Имя класса в ключе показа (`shown-<сессия>.json`).
    pub fn key(self) -> &'static str {
        match self {
            DontRepeat::Auth => "auth",
            DontRepeat::Scope => "scope",
            DontRepeat::Quota => "quota",
            DontRepeat::NoSpace => "no_space",
            DontRepeat::RateLimit => "rate_limit",
            DontRepeat::BadRequest => "bad_request",
        }
    }

    /// Шаблон класса (без учёта регистра).
    fn pattern(self) -> String {
        match self {
            DontRepeat::NoSpace => r"\bENOSPC\b|no space left on device|there is not enough space on the disk|недостаточно места на диске".into(),
            DontRepeat::Quota => r"\binsufficient_quota\b|\bquota\b[^\n]{0,40}\b(?:exceeded|exhausted)\b|\b(?:exceeded|exhausted)\b[^\n]{0,40}\bquota\b|\bcredit balance is too low\b".into(),
            DontRepeat::RateLimit => format!(
                r"{}|\btoo many requests\b|\brate[ _-]?limit(?:ed)?\b[^\n]{{0,30}}\b(?:exceeded|reached)\b",
                http_status("429", "too many requests")
            ),
            DontRepeat::Auth => format!(r"{}|\binvalid_grant\b", http_status("401", "unauthorized")),
            DontRepeat::Scope => format!(
                r"{}|\binsufficient[_ ]scopes?\b|\b(?:missing|required) scopes?\b",
                http_status("403", "forbidden")
            ),
            DontRepeat::BadRequest => format!(
                "{}|{}",
                http_status("400", "bad request"),
                http_status("422", r"unprocessable(?: entity| content)?")
            ),
        }
    }

    /// Строка класса, до 30 токенов: что проверить вместо повтора (без готового рецепта); у 429 —
    /// значение `Retry-After`, если оно есть в ошибке.
    pub fn line(self, error: &str) -> String {
        match self {
            DontRepeat::Auth => {
                "ZeroAIMemory: доступ отклонён (401/invalid_grant) — проверь ключ, не повторяй тот \
                 же запрос"
                    .into()
            }
            DontRepeat::Scope => {
                "ZeroAIMemory: нет прав (403/scope) — проверь права ключа, повтор не поможет".into()
            }
            DontRepeat::Quota => {
                "ZeroAIMemory: квота исчерпана — проверь лимит и баланс, повтор не поможет".into()
            }
            DontRepeat::NoSpace => {
                "ZeroAIMemory: нет места на диске — освободи место, повтор не поможет".into()
            }
            DontRepeat::RateLimit => {
                let wait = retry_after(error).map_or(String::new(), |s| format!(" ({s} с)"));
                format!(
                    "ZeroAIMemory: лимит запросов (429) — выжди Retry-After{wait}, не повторяй сразу"
                )
            }
            DontRepeat::BadRequest => {
                "ZeroAIMemory: запрос отклонён (400/422) — проверь запрос, а не повторяй".into()
            }
        }
    }
}

/// Тест-раннер среди простых команд `cmd` ([`zam_core::shell::segments`]; ревью задачи 8 M7.1,
/// M-4): в выводе тестов коды HTTP — чаще текст проверок (`400 Bad Request` в ожидании теста),
/// чем сбой самой команды, поэтому классы «не повторяй» к ним не применяются. Раннеры: `cargo
/// test | nextest`, `go test`, `npm | pnpm | yarn | bun test` (и `run test`), `pytest`, `jest`,
/// `vitest` (и через `npx`/`pnpx`/`bunx`, `python -m pytest`).
fn is_test_runner(cmd: &str) -> bool {
    zam_core::shell::segments(cmd).iter().any(|seg| {
        let words = zam_core::shell::words(seg);
        let mut w = words
            .iter()
            .skip_while(|w| zam_core::shell::is_assignment(w))
            .map(|w| program_name(w).unwrap_or_default());
        let Some(prog) = w.next() else {
            return false;
        };
        let rest: Vec<String> = w.collect();
        // первое слово-подкоманда: без флагов `-…` и `+toolchain`
        let sub = || {
            rest.iter()
                .find(|a| !a.starts_with(['-', '+']))
                .map(String::as_str)
        };
        match prog.as_str() {
            "pytest" | "jest" | "vitest" => true,
            "cargo" => matches!(sub(), Some("test" | "nextest")),
            "go" => sub() == Some("test"),
            "npm" | "pnpm" | "yarn" | "bun" => {
                let mut subs = rest.iter().filter(|a| !a.starts_with('-'));
                match subs.next().map(String::as_str) {
                    Some("test") => true,
                    Some("run") => subs.next().is_some_and(|s| s == "test"),
                    _ => false,
                }
            }
            "npx" | "pnpx" | "bunx" => matches!(sub(), Some("jest" | "vitest" | "pytest")),
            "python" | "python3" | "py" => {
                rest.windows(2).any(|p| p[0] == "-m" && p[1] == "pytest")
            }
            _ => false,
        }
    })
}

/// Скомпилированные шаблоны классов ([`DontRepeat::ALL`]) — один раз на процесс.
fn dont_repeat_regexes() -> &'static [(DontRepeat, regex::Regex)] {
    static RE: std::sync::OnceLock<Vec<(DontRepeat, regex::Regex)>> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        DontRepeat::ALL
            .iter()
            .filter_map(|&c| {
                RegexBuilder::new(&c.pattern())
                    .case_insensitive(true)
                    .build()
                    .ok()
                    .map(|r| (c, r))
            })
            .collect()
    })
}

/// Класс «не повторяй» ошибки (M7.1 §4.6 п. 2) — первый совпавший по порядку
/// [`DontRepeat::ALL`]; не совпал ни один — `None`.
pub fn dont_repeat_class(error: &str) -> Option<DontRepeat> {
    dont_repeat_regexes()
        .iter()
        .find(|(_, r)| r.is_match(error))
        .map(|(c, _)| *c)
}

/// Секунды `Retry-After: N` в тексте ошибки.
fn retry_after(error: &str) -> Option<u64> {
    static RE: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        RegexBuilder::new(r"\bretry-after\s*[:=]?\s*(\d{1,6})\b")
            .case_insensitive(true)
            .build()
            .ok()
    })
    .as_ref()?
    .captures(error)?
    .get(1)?
    .as_str()
    .parse()
    .ok()
}

/// Строка класса `class` ошибки с отпечатком `fp`: раз за сессию на класс и отпечаток (`shown`,
/// ключ `dont_repeat:<класс>:<отпечаток>`); без сессии — каждый раз.
fn dont_repeat_line(
    env: &Env,
    session: Option<&str>,
    class: DontRepeat,
    fp: &str,
    error: &str,
) -> Option<String> {
    if let Some(id) = session {
        let key = format!("dont_repeat:{}:{fp}", class.key());
        let mut sh = cache::read_shown(env, id);
        if sh.shown.contains(&key) {
            return None;
        }
        sh.shown.push(key);
        cache::write_shown(env, id, &sh);
    }
    Some(class.line(error))
}

/// Команда `tool_input.command` (строка или массив аргументов).
fn command_of(inp: &Input) -> Option<String> {
    let v = inp.v.get("tool_input")?.get("command")?;
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let parts: Vec<&str> = v.as_array()?.iter().filter_map(|x| x.as_str()).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Начало команды для разбора программы, подкоманд и сегментов (ожидаемый код выхода,
/// тривиальная ошибка, тест-раннер, исполняемый файл журнала): первые
/// [`zam_core::shell::PATH_WORDS_SCAN_MAX`] байт, как у `path_words` (0.0.37-m9.1.1): у команды
/// 400 КБ разбор всех её слов занимал больше бюджета хука (i:01M941RB12EZSR70YSW2M9B53N). Файлы
/// патча `apply_patch` берутся из всей команды ([`tool_files`]).
fn command_head(inp: &Input) -> Option<String> {
    command_of(inp).map(|c| head_bytes(&c, zam_core::shell::PATH_WORDS_SCAN_MAX).to_string())
}

/// Режим ошибки (M4) и события журнала.
fn failure(env: &Env, inp: &Input, s: &Settings, error: &str) -> Output {
    let error = head_bytes(error, ERROR_SCAN_MAX);
    let tool = inp.str("tool_name").filter(|t| !t.is_empty());
    let jsession = super::journal_session(inp);
    if let (Some(t), Some(id)) = (tool, inp.session_id.as_deref())
        && is_edit_tool(t)
    {
        record_edits(env, s, inp, t, id, jsession.as_deref(), false);
    }
    let norm = journal::mask_secrets(&journal::normalize_error(error));
    let fp = journal::err_fingerprint(&norm);
    // тривиальная ошибка (M8.8): не повод для ловушки — без `Ev::Error` и строки петли
    let trivial =
        tool != Some("apply_patch") && command_head(inp).is_some_and(|c| trivial_error(&c, error));
    let mut loop_line = None;
    if let Some(session) = jsession.as_deref()
        && s.flag_on(Flag::SessionJournal)
    {
        if !trivial {
            journal::note(
                env,
                session,
                &Ev::Error {
                    tool: tool.unwrap_or("").to_string(),
                    err_fp: fp.clone(),
                    text: journal::error_text(&norm),
                },
            );
            loop_line = repeat_hint(env, session, &fp);
        }
        if tool != Some("apply_patch")
            && let Some(exe) = command_head(inp).as_deref().and_then(journal::exe_of)
        {
            journal::note(
                env,
                session,
                &Ev::Cmd {
                    exe,
                    ok: false,
                    err_fp: Some(fp.clone()),
                    trivial,
                },
            );
        }
    }
    if !s.on(Kind::PostTool) {
        return Output::context(&inp.event, loop_line.as_deref().unwrap_or_default());
    }
    let server = env.server_url();
    let cached = cache::usable_triggers(env, server.as_deref());
    let local = cached
        .as_ref()
        .map(|c| local_matches(&c.triggers, tool, error, env))
        .unwrap_or_default();
    // имена каталогов из команды — не предмет ошибки (M7.1 §4.6 п. 3); значения секретов и флагов с
    // паролем не уходят (маскировка — как у команд снимка сессии); у длинной команды — только
    // начало и не больше `PATH_WORDS_STAT_MAX` stat (бюджет хука, финальное ревью M7.1, I-4)
    let path_words: Vec<String> = match (tool, command_of(inp)) {
        (Some("apply_patch"), _) | (_, None) => Vec::new(),
        (_, Some(c)) => {
            let head = head_bytes(&c, zam_core::shell::PATH_WORDS_SCAN_MAX);
            let masked = zam_secrets::mask_flags(&zam_secrets::mask_text(head));
            zam_core::shell::path_words(&masked, |a| env.cwd.join(a).is_dir())
        }
    };
    let remote = env.client().and_then(|client| {
        let body = json!({
            "event": "post_tool",
            "session_id": inp.session_id,
            "solution": env.solution.as_ref().map(|x| x.id.clone()),
            "error": error,
            "tool": tool,
            // предел канала агента (ревью 8a M6, C1)
            "output_limit": super::output::output_limit(env.agent, ""),
            "path_words": path_words,
        });
        // Kimi Code (M8.10 §4.2): показ — по факту доставки из очереди, токен — `defer_seen`
        let mut body = body;
        if env.defers(Kind::PostTool) {
            body["defer"] = json!(true);
        }
        let session = inp.session_id.as_deref();
        std::thread::scope(|sc| {
            // очередь учёта локального вывода — параллельно, в том же бюджете (M4.5 §9.5)
            let flush = session
                .filter(|_| cache::tokens_queued(env, session))
                .map(|id| sc.spawn(|| cache::flush_tokens(env, &client, id)));
            // `timeout_ms` по остатку срока хука (M8.7 §2.3)
            let r = match super::post_recall(env, &client, &body) {
                Ok(v) => Some(v),
                Err(e) => {
                    env.log(&format!("recall(post_tool): {e}"));
                    None
                }
            };
            if let Some(h) = flush
                && h.join().is_err()
            {
                env.log("sessions(tokens): паника");
            }
            r
        })
    });
    let mut lines: Vec<String> = Vec::new();
    let mut known: Vec<String> = Vec::new();
    if let Some(v) = &remote {
        // контрольная группа A/B (M6 §12): маркер — по ответу; в группе — ни локальных
        // совпадений, ни строки петли
        cache::note_holdout(env, inp.session_id.as_deref(), v);
        if v["holdout"].as_bool() == Some(true) {
            return Output::Empty;
        }
        for w in cache::strings(&v["warnings"]) {
            env.log(&format!("recall(post_tool): предупреждение сервера: {w}"));
        }
        if let Some(t) = v["text"].as_str().filter(|t| !t.trim().is_empty()) {
            lines.push(t.trim_end().to_string());
        }
        if let Some(items) = v["items"].as_array() {
            known.extend(
                items
                    .iter()
                    .filter_map(|i| i["id"].as_str())
                    .map(str::to_string),
            );
        }
    }
    for t in local {
        let r = format!("i:{}", t.entry_id);
        if !known.contains(&r) {
            known.push(r);
            lines.push(t.hint(LEAD));
        }
    }
    // сбой, который повтор не исправит (M7.1 §4.6 п. 2; решение координатора): строка класса
    // строится локально и идёт после подсказок сервера и `error_regex` (сервер недоступен — и
    // без них); сервер её не видел — она в очередь учёта (M4.5 §9.5)
    // у тест-раннера коды HTTP в выводе — текст проверок, не сбой команды (M-4 ревью)
    let runner = command_head(inp).is_some_and(|c| is_test_runner(&c));
    if !runner
        && let Some(class) = dont_repeat_class(error)
        && let Some(line) = dont_repeat_line(env, jsession.as_deref(), class, &fp, error)
    {
        if let Some(id) = jsession.as_deref() {
            cache::note_tokens(env, id, cache::TOKENS_POST_TOOL_LOCAL, &line);
        }
        lines.push(line);
    }
    lines.extend(loop_line);
    let text = lines.join("\n");
    // Kimi Code (M8.10 §4.1–4.2): подсказки к ошибке — запись `error` очереди с предметом
    // `<инструмент>:<сигнатура>` и токеном показа сервера
    if env.defers(env.kind) {
        deferred::hold_tag(Tag {
            class: Class::Error,
            subject: Some(format!("{}:{fp}", tool.unwrap_or_default())),
            text: text.clone(),
            ack: remote
                .as_ref()
                .and_then(|v| v["defer_seen"].as_str())
                .map(str::to_string),
        });
    }
    Output::context(&inp.event, &text)
}

/// Повтор ошибки, с которого `post-tool` советует остановиться (§9.3).
pub const LOOP_AT: usize = 3;

/// Петля (§9.3): ошибка с отпечатком `fp` в журнале сессии [`LOOP_AT`]-й раз и больше — строка
/// «эта ошибка повторяется N-й раз…», раз на отпечаток (`shown`, ключ `loop:<fp>`).
fn repeat_hint(env: &Env, session: &str, fp: &str) -> Option<String> {
    let n = journal::read(&env.root, session)
        .iter()
        .filter(|(_, e)| matches!(e, Ev::Error { err_fp, .. } if err_fp == fp))
        .count();
    if n < LOOP_AT {
        return None;
    }
    let key = format!("loop:{fp}");
    let mut sh = cache::read_shown(env, session);
    if sh.shown.contains(&key) {
        return None;
    }
    sh.shown.push(key);
    cache::write_shown(env, session, &sh);
    Some(format!(
        "ZeroAIMemory: эта ошибка повторяется {n}-й раз в сессии — проверь память \
         (memory_search) или запиши разбор"
    ))
}

/// Имя MCP-инструмента записи в журнал памяти (Claude Code и Kimi Code:
/// `mcp__<сервер>__<инструмент>`).
pub const MCP_MEMORY_LOG: &str = "mcp__zeroaimemory__memory_log";
/// MCP-инструмент правки записи (M8.7 §4.2): статус и шаг задачи, захват, правка записей.
pub const MCP_UPDATE_ENTRY: &str = "mcp__zeroaimemory__memory_update_entry";
/// MCP-инструмент записи заметки (M8.7 §4.2).
pub const MCP_MEMORY_WRITE: &str = "mcp__zeroaimemory__memory_write";

/// Вид записи в память для журнала сессии по MCP-инструменту `tool` (без учёта регистра ASCII)
/// и его входу: `memory_log` — `tool_input.kind` (до 32 символов; нет — `entry`);
/// `memory_update_entry` — `task` при `action` `status` или `claim` (M8.7 §4.2), иначе `update`;
/// `memory_write` — `note`. Другой инструмент — `None`.
pub fn mcp_write_kind(tool: &str, inp: &Input) -> Option<String> {
    let is = |name: &str| tool.eq_ignore_ascii_case(name);
    if is(MCP_MEMORY_LOG) {
        return Some(
            inp.tool_input("kind")
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .unwrap_or("entry")
                .chars()
                .take(32)
                .collect(),
        );
    }
    if is(MCP_UPDATE_ENTRY) {
        let action = inp.tool_input("action").map(str::trim).unwrap_or("");
        let task = matches!(action, "status" | "claim");
        return Some(if task { "task" } else { "update" }.to_string());
    }
    is(MCP_MEMORY_WRITE).then(|| "note".to_string())
}

/// Успешный ответ MCP-инструмента записи в память (§9.1; M8.7 §4.2): `Ev::MemoryWrite {kind}`
/// ([`mcp_write_kind`]). Ответ с `isError: true` — не запись.
fn mcp_memory_write(env: &Env, inp: &Input, session: &str, kind: String) {
    let failed = inp
        .v
        .get("tool_response")
        .and_then(|r| r.get("isError"))
        .and_then(Value::as_bool)
        == Some(true);
    if failed {
        return;
    }
    journal::note(env, session, &Ev::MemoryWrite { kind });
}

/// Пути файлов инструмента: `file_path`/`notebook_path`, у `apply_patch` — заголовки патча.
pub fn tool_files(inp: &Input, tool: &str) -> Vec<String> {
    if tool == "apply_patch" {
        return patch_files(&command_of(inp).unwrap_or_default());
    }
    inp.tool_input("file_path")
        .or_else(|| inp.tool_input("notebook_path"))
        .map(str::to_string)
        .into_iter()
        .collect()
}

/// Режим успеха: журнал, знание о файле, очередь изменённых (без сети).
fn success(env: &Env, inp: &Input, s: &Settings) -> Output {
    let tool = inp.str("tool_name").unwrap_or_default();
    // итог субагента родителю (M8.8) — к выводу любого режима успеха
    let handoff = super::subagent_stop::deliver(env, inp, s, tool);
    let out = success_own(env, inp, s, tool);
    let out = match handoff {
        None => out,
        Some(h) => {
            if let Some(id) = inp.session_id.as_deref() {
                cache::note_tokens(env, id, cache::TOKENS_POST_TOOL_LOCAL, &h);
            }
            match out {
                Output::Context { event, text } => Output::context(&event, &format!("{text}\n{h}")),
                _ => Output::context(&inp.event, &h),
            }
        }
    };
    // Kimi Code ≥ порога (M8.10 §4.3): подсказки — в короткий результат инструмента
    if env.inject {
        return inject(env, inp, out);
    }
    out
}

/// Предел `tool_output` во входе хука Kimi Code, единиц UTF-16 (Kimi 2.9.0 передаёт хуку первые
/// 2000, M8.10 §4.3): короче — результат целиком, ровно столько и больше — мог быть обрезан.
pub const KIMI_TOOL_OUTPUT_UTF16: usize = 2000;

/// Вставка подсказок в результат инструмента (Kimi Code ≥ порога, M8.10 §4.3): `tool_output` —
/// строка короче [`KIMI_TOOL_OUTPUT_UTF16`] единиц UTF-16 — свой вывод `out` и очередь сессии
/// ([`deferred::take_for_inject`], [`deferred::INJECT_MAX`] байт); есть что вставить —
/// [`Output::ToolResult`]: прежний результат, пустая строка, подсказки (пустой результат — только
/// подсказки **[решение исполнителя M8.10]**), нечего — тишина. Не `PostToolUse` (ожидаемый код
/// `PostToolUseFailure`: Kimi его не ждёт), результат не строка (картинки и прочее) или не короче
/// предела, нет сессии, контрольная группа — `out` как есть: он уйдёт в очередь до следующего
/// запроса.
fn inject(env: &Env, inp: &Input, out: Output) -> Output {
    if inp.event != "PostToolUse" {
        return out;
    }
    let Some(result) = inp.v.get("tool_output").and_then(Value::as_str) else {
        return out;
    };
    if result
        .encode_utf16()
        .nth(KIMI_TOOL_OUTPUT_UTF16 - 1)
        .is_some()
    {
        return out;
    }
    let Some(id) = inp
        .session_id
        .as_deref()
        .filter(|id| !cache::is_holdout(env, id))
    else {
        return out;
    };
    let hints = deferred::take_for_inject(env, Some(id), &out, deferred::INJECT_MAX);
    if hints.trim().is_empty() {
        return Output::Empty;
    }
    let text = if result.is_empty() {
        hints
    } else {
        format!("{result}\n\n{hints}")
    };
    Output::ToolResult { text }
}

/// Режим успеха без итогов субагентов.
fn success_own(env: &Env, inp: &Input, s: &Settings, tool: &str) -> Output {
    let parent = inp.session_id.as_deref();
    // хук внутри субагента (M8.8): журнал и показы — в его сессии
    let jsession = super::journal_session(inp);
    let session = jsession.as_deref();
    let journal_on = s.flag_on(Flag::SessionJournal);
    let rels = || -> Vec<String> {
        tool_files(inp, tool)
            .iter()
            .filter_map(|f| refs::ref_path(f, &env.cwd, &env.root).ok())
            .collect()
    };
    match tool {
        "Read" => {
            let rels = rels();
            if let (Some(id), true) = (session, journal_on) {
                for p in &rels {
                    journal::note(env, id, &Ev::Read { path: p.clone() });
                }
            }
            if !s.flag_on(Flag::FileContext) {
                return Output::Empty;
            }
            let mut shown = session.map(|id| cache::read_shown(env, id));
            let pairs = file_context(env, shown.as_mut(), &rels);
            if let (Some(id), Some(sh), false) = (session, shown.as_ref(), pairs.is_empty()) {
                cache::write_shown(env, id, sh);
            }
            // Kimi Code (M8.10 §4.1, Ruling F16): знание о файле — запись `file` очереди, предмет —
            // нормализованный путь
            let defer = env.defers(env.kind);
            let lines: Vec<String> = pairs
                .into_iter()
                .map(|(path, line)| {
                    if defer {
                        deferred::hold_tag(Tag {
                            class: Class::File,
                            subject: Some(path),
                            text: line.clone(),
                            ack: None,
                        });
                    }
                    line
                })
                .collect();
            let text = lines.join("\n");
            // вывод без сети — в очередь учёта (M4.5 §9.5)
            if let Some(id) = session {
                cache::note_tokens(env, id, cache::TOKENS_POST_TOOL_LOCAL, &text);
            }
            Output::context(&inp.event, &text)
        }
        t if is_edit_tool(t) => {
            if let Some(id) = parent {
                record_edits(env, s, inp, tool, id, session, journal_on);
            }
            Output::Empty
        }
        "Bash" => {
            if let (Some(id), true) = (session, journal_on)
                && let Some(exe) = command_head(inp).as_deref().and_then(journal::exe_of)
            {
                journal::note(
                    env,
                    id,
                    &Ev::Cmd {
                        exe,
                        ok: true,
                        err_fp: None,
                        trivial: false,
                    },
                );
            }
            Output::Empty
        }
        t => {
            if let (Some(id), true, Some(kind)) = (session, journal_on, mcp_write_kind(t, inp)) {
                // правка задачи субагентом — и в журнал родителя: задача у них общая, иначе
                // напоминание «задача устарела» у родителя её не увидит **[решение координатора
                // M8.8]**
                if let Some(p) = parent.filter(|p| kind == "task" && *p != id) {
                    mcp_memory_write(env, inp, p, kind.clone());
                }
                mcp_memory_write(env, inp, id, kind);
            }
            Output::Empty
        }
    }
}

/// Правка файлов инструментом `tool`: маркер правок и очередь `{path, hash, symbols?}` (при
/// решении) — сессии `id` (родителя), `Ev::Edit` по каждому пути (`journal_on`) — в журнал
/// `jsession` (M8.8: у хука внутри субагента — его сессия). Вызывается и на отказ правки (fix
/// round 1, M-8): патч мог примениться частично.
fn record_edits(
    env: &Env,
    s: &Settings,
    inp: &Input,
    tool: &str,
    id: &str,
    jsession: Option<&str>,
    journal_on: bool,
) {
    if s.on(Kind::Checkpoint) {
        cache::mark_edits(env, id);
    }
    let rels: Vec<String> = tool_files(inp, tool)
        .iter()
        .filter_map(|f| refs::ref_path(f, &env.cwd, &env.root).ok())
        .collect();
    // кэш ссылок читается, только если есть что ставить в очередь
    let refs_cache = if env.solution.is_some() && !rels.is_empty() {
        cache::usable_file_refs(env, env.server_url().as_deref())
    } else {
        None
    };
    let parse_until = Instant::now() + Duration::from_millis(SYMBOLS_PARSE_MS);
    let mut queue = Vec::new();
    for p in &rels {
        if journal_on {
            journal::note(env, jsession.unwrap_or(id), &Ev::Edit { path: p.clone() });
        }
        if env.solution.is_none() {
            continue;
        }
        let symbolic = refs_cache.as_ref().is_some_and(|c| c.has_symbol_refs(p));
        queue.extend(edited(env, p, symbolic.then_some(parse_until)));
    }
    cache::queue_changed(env, id, &queue);
}

/// Строка очереди правленого файла: нет файла — [`MISSING_HASH`] без символов, больше
/// [`HASH_MAX`] или не читается — `None` (строка в журнал хуков). `parse_until` задан (у пути
/// ссылки на символы), файл кода не больше [`SYMBOLS_MAX_BYTES`] — читается один раз: хэш и
/// хэши тел символов, если полный разбор успел до срока.
fn edited(env: &Env, rel: &str, parse_until: Option<Instant>) -> Option<cache::Changed> {
    let abs = env.root.join(rel);
    let line = |hash: String, symbols| cache::Changed {
        path: rel.to_string(),
        hash,
        symbols,
    };
    let meta = match std::fs::metadata(&abs) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Some(line(MISSING_HASH.to_string(), None));
        }
        Err(e) => {
            env.log(&format!("хэш правленого файла: {e}"));
            return None;
        }
        Ok(m) => m,
    };
    if meta.len() > HASH_MAX {
        env.log("правленый файл больше 8 МБ — не хэшируется (zam refs check)");
        return None;
    }
    let lang = parse_until.and_then(|_| zam_code::lang_of(rel));
    if let (Some(until), Some(lang), true) = (
        parse_until,
        lang,
        meta.is_file() && meta.len() <= SYMBOLS_MAX_BYTES,
    ) {
        let bytes = std::fs::read(&abs)
            .inspect_err(|e| env.log(&format!("хэш правленого файла: {e}")))
            .ok()?;
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let left = until.saturating_duration_since(Instant::now());
        let symbols = (!left.is_zero())
            .then(|| {
                let lim = zam_code::Limits {
                    max_file_bytes: SYMBOLS_MAX_BYTES,
                    parse_timeout: left,
                    ..zam_code::Limits::default()
                };
                zam_code::symbol_hashes(lang, &bytes, &lim)
            })
            .flatten();
        return Some(line(hash, symbols));
    }
    refs::hash_file(&abs)
        .inspect_err(|e| env.log(&format!("хэш правленого файла: {e}")))
        .ok()
        .map(|h| line(h, None))
}

/// Строки знания о файле (§6.3) по `file-refs.json` для путей `rels` (относительно корня):
/// `ZeroAIMemory: о файле <path> в памяти: <title> [<kind>] <ref>; …` (до 3 записей; вид v2, как у
/// подсказок сервера и `Trigger::hint`: теги через «·», ссылка без « — »; M6 §4.3, решение
/// координатора задачи 13a).
/// `shown` задан — каждый файл раз за сессию (ключ `file:<путь>` добавляется в `shown`).
/// Каждая строка — с путём из `rels` (нормализованный путь от корня, `refs::ref_path`): предмет
/// записи `file` очереди Kimi Code (M8.10 §4.1).
pub fn file_context(
    env: &Env,
    mut shown: Option<&mut Shown>,
    rels: &[String],
) -> Vec<(String, String)> {
    if rels.is_empty() {
        return Vec::new();
    }
    let server = env.server_url();
    let Some(c) = cache::usable_file_refs(env, server.as_deref()) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for rel in rels {
        let Some(pr) = c.find(rel).filter(|p| !p.items.is_empty()) else {
            continue;
        };
        let key = format!("file:{}", pr.path);
        if let Some(sh) = shown.as_deref_mut() {
            if sh.shown.contains(&key) {
                continue;
            }
            sh.shown.push(key);
        }
        lines.push((rel.clone(), file_hint(pr)));
    }
    lines
}

/// Строка знания о файле: до [`FILE_ITEMS_MAX`] записей, `stale` — тег «возможно устарело».
/// Ссылки на символ (M5.6 §8; решение составителя плана 13) — первыми; все записи о одном
/// символе — «`ZeroAIMemory: о Sym в <путь> в памяти: <title> [<kind>] <ref>; …`»; смесь
/// символьных и файловых (или разных символов) — «`ZeroAIMemory: о файле <путь> в памяти:
/// Sym: <title> [<kind>] <ref>; <title> [<kind>·возможно устарело] <ref>`».
pub fn file_hint(pr: &PathRefs) -> String {
    let mut items: Vec<&cache::RefItem> = pr.items.iter().collect();
    // устойчиво: символьные первыми, порядок сервера внутри групп
    items.sort_by_key(|i| i.symbol.is_none());
    items.truncate(FILE_ITEMS_MAX);
    let one = items
        .first()
        .and_then(|i| i.symbol.as_deref())
        .filter(|s| items.iter().all(|i| i.symbol.as_deref() == Some(*s)));
    let parts: Vec<String> = items
        .iter()
        .map(|i| {
            // заголовок — с маской секретов до обрезки ([`shown_title`]): сервер M7.1 маскирует
            // его для токена сам, старый — нет
            let one_line = i.title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = shown_title(&one_line, TITLE_MAX);
            // теги как у `hint_line`: пустые опускаются, без тегов — без скобок
            let stale = if i.state == "stale" {
                "возможно устарело"
            } else {
                ""
            };
            let tags: Vec<&str> = [i.kind.trim(), stale]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect();
            let tag = if tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", tags.join("·"))
            };
            match (&i.symbol, one) {
                (Some(sym), None) => format!("`{sym}`: {title}{tag} {}", i.id),
                _ => format!("{title}{tag} {}", i.id),
            }
        })
        .collect();
    match one {
        Some(sym) => format!(
            "ZeroAIMemory: о `{sym}` в {} в памяти: {}",
            pr.path,
            parts.join("; ")
        ),
        None => format!(
            "ZeroAIMemory: о файле {} в памяти: {}",
            pr.path,
            parts.join("; ")
        ),
    }
}

/// Совпадения `error_regex` кэша (триггер с `tools` — только для них).
fn local_matches<'a>(
    triggers: &'a [Trigger],
    tool: Option<&str>,
    error: &str,
    env: &Env,
) -> Vec<&'a Trigger> {
    let mut out: Vec<&Trigger> = Vec::new();
    for t in triggers
        .iter()
        .filter(|t| t.kind == "error_regex" && t.for_tool(tool))
    {
        if out.iter().any(|o| o.entry_id == t.entry_id) {
            continue;
        }
        match RegexBuilder::new(&t.pattern)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_SIZE_LIMIT)
            .build()
        {
            Ok(r) if r.is_match(error) => out.push(t),
            Ok(_) => {}
            Err(_) => env.log(&format!("триггер {}: неверный regex", t.id)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hook::input::{Input, from_bytes};

    fn inp(s: &str) -> Input {
        Input::parse(&from_bytes(s.as_bytes().to_vec())).unwrap()
    }

    /// M8.7 §4.2: вид записи в журнал по MCP-инструменту: `memory_update_entry` со статусом или
    /// захватом — `task`, прочее — `update`; `memory_write` — `note`; `memory_log` — свой `kind`.
    #[test]
    fn mcp_write_kinds() {
        let ev = |tool: &str, input: &str| {
            inp(&format!(
                r#"{{"hook_event_name": "PostToolUse", "tool_name": "{tool}", "tool_input": {input}}}"#
            ))
        };
        let kind = |tool: &str, input: &str| mcp_write_kind(tool, &ev(tool, input));
        assert_eq!(
            kind(
                MCP_UPDATE_ENTRY,
                r#"{"id": "k:1", "action": "status", "rev": 2}"#
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(
            kind(MCP_UPDATE_ENTRY, r#"{"id": "k:1", "action": "claim"}"#).as_deref(),
            Some("task")
        );
        assert_eq!(
            kind(MCP_UPDATE_ENTRY, r#"{"id": "i:1", "action": "supersede"}"#).as_deref(),
            Some("update")
        );
        assert_eq!(kind(MCP_UPDATE_ENTRY, "{}").as_deref(), Some("update"));
        assert_eq!(
            kind(MCP_MEMORY_WRITE, r#"{"path": "a/b"}"#).as_deref(),
            Some("note")
        );
        assert_eq!(
            kind(MCP_MEMORY_LOG, r#"{"kind": "insight"}"#).as_deref(),
            Some("insight")
        );
        assert_eq!(kind(MCP_MEMORY_LOG, "{}").as_deref(), Some("entry"));
        assert_eq!(
            kind(
                "MCP__ZEROAIMEMORY__MEMORY_UPDATE_ENTRY",
                r#"{"action": "status"}"#
            )
            .as_deref(),
            Some("task")
        );
        assert_eq!(kind("mcp__zeroaimemory__memory_search", "{}"), None);
        assert_eq!(kind("Read", "{}"), None);
    }

    #[test]
    fn file_hint_format() {
        let item = |id: &str, kind: &str, title: &str, state: &str| cache::RefItem {
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            state: state.into(),
            symbol: None,
        };
        let pr = PathRefs {
            path: "src/pool.rs".into(),
            hash: None,
            items: vec![
                item("i:01A", "gotcha", "Пул  соединений\nтечёт", "ok"),
                item("n:01B", "note", "Архитектура", "stale"),
                item("c:01C", "changelog", "Пул v2", "ok"),
                item("c:01D", "changelog", "лишняя", "ok"),
            ],
        };
        assert_eq!(
            file_hint(&pr),
            "ZeroAIMemory: о файле src/pool.rs в памяти: Пул соединений течёт [gotcha] i:01A; \
             Архитектура [note·возможно устарело] n:01B; Пул v2 [changelog] c:01C"
        );
        // пустой вид — без пустого тега, как у `hint_line` (ревью задачи 13a, M9)
        let pr = PathRefs {
            path: "a.rs".into(),
            hash: None,
            items: vec![
                item("i:01E", "", "Без вида", "ok"),
                item("i:01F", " ", "Без вида, устарело", "stale"),
            ],
        };
        assert_eq!(
            file_hint(&pr),
            "ZeroAIMemory: о файле a.rs в памяти: Без вида i:01E; \
             Без вида, устарело [возможно устарело] i:01F"
        );
    }

    /// Заголовок с секретом (старый сервер его не маскирует) — меткой `‹secret›` до обрезки:
    /// ключ на границе [`TITLE_MAX`] не выходит префиксом (круг правок 1 задачи 5 M7.1).
    #[test]
    fn file_hint_title_masked() {
        // ключ из частей: целиком его в исходнике нет (push protection)
        let key = format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5");
        let pad = "п".repeat(TITLE_MAX - 10);
        let item = |title: String| cache::RefItem {
            id: "i:01A".into(),
            kind: "gotcha".into(),
            title,
            state: "ok".into(),
            symbol: None,
        };
        let pr = PathRefs {
            path: "src/a.rs".into(),
            hash: None,
            items: vec![item(format!("ключ {key}")), item(format!("{pad} {key}"))],
        };
        let line = file_hint(&pr);
        assert!(!line.contains(&key) && !line.contains("ghp_aB3"), "{line}");
        assert!(line.contains("ключ ‹secret› [gotcha] i:01A"), "{line}");
    }

    #[test]
    fn error_from_failure_and_stderr() {
        let (cl, cx) = (Agent::Claude, Agent::Codex);
        let f = inp(r#"{"hook_event_name":"PostToolUseFailure","error":"Exit code 1\nbad"}"#);
        assert_eq!(error_text_of(&f, cl).as_deref(), Some("Exit code 1\nbad"));
        let c = inp(
            r#"{"hook_event_name":"PostToolUse","tool_response":{"stdout":"","stderr":"boom"}}"#,
        );
        assert_eq!(error_text_of(&c, cx).as_deref(), Some("boom"));
        // у Claude Code stderr успешной команды — не ошибка
        assert_eq!(error_text_of(&c, cl), None);
        let st = inp(r#"{"hook_event_name":"PostToolUse","tool_response":"{\"stderr\":\"x\"}"}"#);
        assert_eq!(error_text_of(&st, cx).as_deref(), Some("x"));
        let ok = inp(r#"{"hook_event_name":"PostToolUse","tool_response":{"stderr":"  "}}"#);
        assert_eq!(error_text_of(&ok, cx), None);
        // код выхода 0 — успех и со stderr, ненулевой — ошибка
        let z = inp(
            r#"{"hook_event_name":"PostToolUse","tool_response":{"stderr":"warn","exit_code":0}}"#,
        );
        assert_eq!(error_text_of(&z, cx), None);
        let n = inp(
            r#"{"hook_event_name":"PostToolUse","tool_response":{"stderr":"e","metadata":{"exit_code":2}}}"#,
        );
        assert_eq!(error_text_of(&n, cx).as_deref(), Some("e"));
        // код ≠ 0 без stderr — строка кода и вывод (`output`, иначе `stdout`)
        let o = inp(
            r#"{"hook_event_name":"PostToolUse","tool_response":{"output":"no match\n","exit_code":1}}"#,
        );
        assert_eq!(
            error_text_of(&o, cx).as_deref(),
            Some("Exit code 1\nno match\n")
        );
        let so =
            inp(r#"{"hook_event_name":"PostToolUse","tool_response":{"stdout":"x","exitCode":3}}"#);
        assert_eq!(error_text_of(&so, cx).as_deref(), Some("Exit code 3\nx"));
    }

    /// Журнал Codex 0.174 (`tests/fixtures/codex-0.174/transcript.jsonl`, форма строк сверена с
    /// тегом `rust-v0.174.0`): код выхода — из строки `item_completed` `CommandExecution` с
    /// `id` команды; строка `function_call` с тем же id — не она; чужой id, нет файла — `None`.
    #[test]
    fn codex_exit_code_from_transcript() {
        let t = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codex-0.174/transcript.jsonl"
        ));
        let fail = "exec-6f1c2a9e-3b7d-4c11-9e2a-5d8f0b4c7a31";
        assert_eq!(codex_exit_code(t, fail), Some(126));
        assert_eq!(
            codex_exit_code(t, "exec-0b8e4d27-91a3-4f6c-b5e2-7c1d9a3f6e04"),
            Some(0)
        );
        assert_eq!(
            codex_exit_code(t, "exec-00000000-0000-4000-8000-000000000000"),
            None
        );
        assert_eq!(codex_exit_code(&t.with_extension("missing"), fail), None);
    }

    /// M8.10 §17.6в п. 1, раунд правок 1: строки команды нет в журнале — один повтор после паузы
    /// (нет журнала — без паузы); итог запомнен во входе: бюджет хука и сам хук ищут один раз,
    /// `codex_exit == Some(None)` — признак строки в `hooks.log`.
    #[test]
    fn codex_exit_code_retry_once_and_memoized() {
        let t = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codex-0.174/transcript.jsonl"
        ));
        let pause = Duration::from_millis(300);
        let unknown = "exec-00000000-0000-4000-8000-000000000000";
        let s = Instant::now();
        assert_eq!(codex_exit_code_retry(t, unknown, pause), None);
        assert!(s.elapsed() >= pause, "{:?}", s.elapsed());
        // найденная строка и нет журнала — без паузы: пауза 2 с, оба поиска быстрее неё (рецензия
        // T13в N1: запас на планировщик — на порядки больше самих поисков)
        let long = Duration::from_secs(2);
        let s = Instant::now();
        let fail = "exec-6f1c2a9e-3b7d-4c11-9e2a-5d8f0b4c7a31";
        assert_eq!(codex_exit_code_retry(t, fail, long), Some(126));
        let missing = t.with_extension("missing");
        assert_eq!(codex_exit_code_retry(&missing, fail, long), None);
        assert!(s.elapsed() < long, "{:?}", s.elapsed());
        // вход с неизвестным id: ошибки нет, итог поиска «не найден» запомнен во входе (`OnceLock`
        // второй раз не ищет)
        let v = serde_json::json!({
            "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "transcript_path": t, "tool_use_id": unknown,
            "tool_input": {"command": "make"}, "tool_response": "error: x\n",
        });
        let i = inp(&v.to_string());
        assert_eq!(i.codex_exit.get(), None);
        assert_eq!(error_text_of(&i, Agent::Codex), None);
        assert_eq!(i.codex_exit.get(), Some(&None));
        assert_eq!(error_text_of(&i, Agent::Codex), None);
    }

    /// Рецензия B Important 1: промахи поиска кода выхода Codex считаются в
    /// `codexexit-<сессия>.json`; после [`CODEX_MISSES_MAX`] промахов подряд поиск короткий —
    /// строка дальше окна 256 КБ уже не находится (окна 4 МБ нет); на третьем промахе подряд —
    /// одна строка `hooks.log` за сессию, после попадания и новых промахов второй нет; попадание
    /// возвращает полный поиск. Без сессии — полный поиск и строка на каждый промах.
    #[test]
    fn codex_exit_tracked_short_after_misses() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp/zam-cli-codex-exits");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        let env = Env::new(
            Kind::PostTool,
            Agent::Codex,
            Instant::now(),
            root.clone(),
            root.join("home"),
        );
        let line = |id: &str, code: i64| {
            let item = json!({"type": "CommandExecution", "id": id, "exit_code": code});
            let v =
                json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}});
            format!("{v}\n")
        };
        let pad = format!(
            "{}\n",
            json!({"type": "response_item", "pad": "x".repeat(1000)})
        );
        let t = root.join("rollout.jsonl");
        std::fs::write(&t, line("exec-far", 2) + &pad.repeat(300)).unwrap();
        assert!(std::fs::metadata(&t).unwrap().len() > CODEX_TAIL_FIRST + 1000);
        let s = Some("s1");
        let state = || -> CodexExits {
            let f = std::fs::read_to_string(codex_exits_path(&env, "s1")).unwrap();
            serde_json::from_str(&f).unwrap()
        };
        let lines = |needle: &str| {
            let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
            log.lines().filter(|l| l.contains(needle)).count()
        };
        let notes = || lines("код выхода Codex не находится в журнале сессии");

        // полный поиск: строка дальше первого окна находится окном 4 МБ
        assert_eq!(codex_exit_tracked(&env, s, &t, "exec-far"), Some(2));
        assert_eq!(
            state(),
            CodexExits {
                misses: 0,
                missed: 0,
                found: 1,
                noted: false
            }
        );
        for i in 1..=CODEX_MISSES_MAX {
            let id = format!("exec-miss-{i}");
            assert_eq!(codex_exit_tracked(&env, s, &t, &id), None);
            assert_eq!(notes(), usize::from(i == CODEX_MISSES_MAX), "промах {i}");
        }
        // короткий поиск: та же строка уже не находится — промах, второй строки нет
        assert_eq!(codex_exit_tracked(&env, s, &t, "exec-far"), None);
        assert_eq!(
            state(),
            CodexExits {
                misses: CODEX_MISSES_MAX + 1,
                missed: u64::from(CODEX_MISSES_MAX + 1),
                found: 1,
                noted: true
            }
        );
        assert_eq!(notes(), 1);

        // попадание в первом окне сбрасывает счёт подряд — снова полный поиск
        let mut f = std::fs::OpenOptions::new().append(true).open(&t).unwrap();
        std::io::Write::write_all(&mut f, line("exec-near", 0).as_bytes()).unwrap();
        drop(f);
        assert_eq!(codex_exit_tracked(&env, s, &t, "exec-near"), Some(0));
        assert_eq!(codex_exit_tracked(&env, s, &t, "exec-far"), Some(2));
        let st = state();
        assert_eq!((st.misses, st.found, st.noted), (0, 3, true));
        // новые промахи подряд: строка за сессию уже была
        for i in 1..=CODEX_MISSES_MAX {
            let id = format!("exec-again-{i}");
            assert_eq!(codex_exit_tracked(&env, s, &t, &id), None);
        }
        assert_eq!(notes(), 1);
        assert_eq!(state().missed, u64::from(2 * CODEX_MISSES_MAX + 1));

        // без сессии: полный поиск, строка на каждый промах
        assert_eq!(codex_exit_tracked(&env, None, &t, "exec-far"), Some(2));
        assert_eq!(codex_exit_tracked(&env, None, &t, "exec-x"), None);
        assert_eq!(codex_exit_tracked(&env, None, &t, "exec-y"), None);
        assert_eq!(lines("сессии нет) — команда считается успешной"), 2);
        assert_eq!(notes(), 1);
    }

    /// M8.10 §17.6в п. 1: `tool_response` Bash Codex 0.174 — простая строка вывода; код ≠ 0 из
    /// журнала — ошибка `Exit code N` с хвостом вывода, код 0 — успех; без журнала, у другого
    /// инструмента и без `tool_use_id` — успех, как прежде.
    #[test]
    fn codex_plain_output_error_by_transcript() {
        let t = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codex-0.174/transcript.jsonl"
        );
        let ev = |tool: &str, id: Option<&str>, path: &str, out: &str| {
            let mut v = serde_json::json!({
                "hook_event_name": "PostToolUse", "tool_name": tool, "transcript_path": path,
                "tool_input": {"command": "./deploy.sh"}, "tool_response": out,
            });
            if let Some(id) = id {
                v["tool_use_id"] = serde_json::json!(id);
            }
            inp(&v.to_string())
        };
        let out = "./deploy.sh: line 1: /bin/bash^M: bad interpreter: No such file or directory\n";
        let fail = Some("exec-6f1c2a9e-3b7d-4c11-9e2a-5d8f0b4c7a31");
        assert_eq!(
            error_text_of(&ev("Bash", fail, t, out), Agent::Codex),
            Some(format!("Exit code 126\n{out}"))
        );
        let ok = Some("exec-0b8e4d27-91a3-4f6c-b5e2-7c1d9a3f6e04");
        assert_eq!(
            error_text_of(&ev("Bash", ok, t, "error: x\n"), Agent::Codex),
            None
        );
        assert_eq!(
            error_text_of(&ev("Bash", fail, "", out), Agent::Codex),
            None
        );
        assert_eq!(error_text_of(&ev("Bash", None, t, out), Agent::Codex), None);
        assert_eq!(
            error_text_of(&ev("apply_patch", fail, t, out), Agent::Codex),
            None
        );
        // у Claude Code `PostToolUse` — не ошибка и с журналом
        assert_eq!(
            error_text_of(&ev("Bash", fail, t, out), Agent::Claude),
            None
        );
        // длинный вывод — хвост, вместе со строкой кода не больше `ERROR_SCAN_MAX`
        let long = format!("{}{out}", "я".repeat(ERROR_SCAN_MAX));
        let e = error_text_of(&ev("Bash", fail, t, &long), Agent::Codex).unwrap();
        assert!(
            e.len() <= ERROR_SCAN_MAX && e.starts_with("Exit code 126\n"),
            "{}",
            e.len()
        );
        assert!(e.ends_with(out), "{e}");
    }

    /// M7.1 §4.6 п. 1: код 1 простой команды из списка без stderr — ожидаемый; иначе — ошибка.
    #[test]
    fn expected_exit_cases() {
        for (cmd, err) in [
            ("grep -c x f", "Exit code 1"),
            ("grep -c x a b", "Exit code 1\na:0\nb:0"),
            ("rg foo src", "exit code 1\n"),
            ("diff a b", "Exit code 1\n1c1\n< a\n---\n> b"),
            ("cmp a b", "Exit code 1\na b differ: byte 1, line 1"),
            ("test -f x", "Exit code 1"),
            ("[ -f x ]", "Exit code 1"),
            ("git diff --quiet", "Exit code 1"),
            (
                "git -C repo diff --exit-code -- a.rs",
                "Exit code 1\ndiff --git a/a.rs b/a.rs\n+error: x",
            ),
            ("grep 'a|b' f", "Exit code 1"),
            ("LC_ALL=C /usr/bin/grep x f", "Exit code 1"),
            (r"C:\Git\usr\bin\grep.exe x f", "Exit code 1"),
            ("grep x f", "Exit code 1\nShell cwd was reset to /w"),
            // перенаправления — не составная команда (M-2 ревью)
            ("grep x f 2>&1", "Exit code 1"),
            ("grep x f >out.txt 2>&1", "Exit code 1"),
            ("diff a b &>diff.txt", "Exit code 1"),
            ("diff a b &>>diff.txt", "Exit code 1"),
            // строка контекста `diff -u` с отступом — stdout (M-1 ревью)
            (
                "diff -u a.rs b.rs",
                "Exit code 1\n--- a.rs\n+++ b.rs\n@@ -1,3 +1,3 @@\n struct E {\n     error: String,\n-    code: u8,\n+    code: u16,",
            ),
            ("grep -q '$(x)' f", "Exit code 1"),
        ] {
            assert!(expected_exit(cmd, err), "{cmd} / {err:?}");
        }
        for (cmd, err) in [
            // составная команда
            ("grep x f | wc -l", "Exit code 1"),
            ("grep x f; echo", "Exit code 1"),
            ("grep x f && echo", "Exit code 1"),
            ("grep x f || exit 1", "Exit code 1"),
            ("cd a\ngrep x f", "Exit code 1"),
            // другой код и stderr
            (
                "grep x nofile",
                "Exit code 2\ngrep: nofile: No such file or directory",
            ),
            ("cmp a b", "Exit code 1\ncmp: EOF on a after byte 3, line 1"),
            (
                "git diff --exit-code",
                "Exit code 1\nwarning: in the working copy of 'a.sh', LF will be replaced by CRLF",
            ),
            (
                "test 1 -gt",
                "Exit code 1\nbash: test: 1: unary operator expected",
            ),
            (
                "[ a -gt 1 ]",
                "Exit code 1\n/usr/bin/bash: line 1: [: a: integer expression expected",
            ),
            // сбой вложенной программы прячется в коде внешней (I-1 ревью): подстановки
            (
                "diff <(sort a) <(sort b)",
                "Exit code 1\nsort: cannot read: a: No such file or directory\n0a1\n> x",
            ),
            (
                "diff <(jq . a.json) <(jq . b.json)",
                "Exit code 1\n1c1\n< 1\n---\n> 2",
            ),
            ("cmp <(xxd a) <(xxd b)", "Exit code 1\n- 1 differ: byte 3"),
            ("diff a >(tee log)", "Exit code 1"),
            ("grep -n foo $(find src -name '*.rs')", "Exit code 1"),
            ("grep -n foo `find src -name '*.rs'`", "Exit code 1"),
            (
                "test -n \"$(python find.py)\"",
                "Exit code 1\nTraceback (most recent call last):\n  File \"find.py\", line 3, in \
                 <module>\nFileNotFoundError: [Errno 2] No such file or directory: 'x'",
            ),
            ("test -n \"`cat x`\"", "Exit code 1"),
            // диагностики (I-1 ревью): zsh `(eval)`, `<имя>:<число>:`, Python
            (
                "grep x f",
                "Exit code 1\n(eval):1: no such file or directory: ./tools/x",
            ),
            (
                "test -f x",
                "Exit code 1\n./check.sh:3: test: too many arguments",
            ),
            ("cmp a b", "Exit code 1\nTraceback (most recent call last):"),
            ("diff a b", "Exit code 1\nValueError: bad input"),
            (
                "diff a b",
                "Exit code 1\nrequests.exceptions.ConnectionError: refused",
            ),
            // не из списка
            ("cargo test", "Exit code 1"),
            ("git diff", "Exit code 1"),
            ("git log --exit-code", "Exit code 1"),
            ("! grep x f", "Exit code 1"),
            ("", "Exit code 1"),
            // Codex: stderr без строки кода
            ("diff a b", "diff: b: No such file or directory"),
            ("grep x f", "Error: Exit code 1"),
        ] {
            assert!(!expected_exit(cmd, err), "{cmd} / {err:?}");
        }
    }

    /// M7.1 §4.6 п. 2: классы «не повторяй» — по точным признакам; строка — до 30 токенов.
    #[test]
    fn dont_repeat_classes_and_lines() {
        use DontRepeat::*;
        for (err, class) in [
            ("HTTP 401 invalid_grant", Auth),
            ("gh: HTTP/1.1 401 (https://api.github.com/user)", Auth),
            ("error: invalid_grant: token expired", Auth),
            ("npm ERR! 401 Unauthorized - GET https://registry/x", Auth),
            ("curl: (22) The requested URL returned error: 401", Auth),
            ("HTTPError: 403 Client Error: Forbidden for url", Scope),
            ("error: insufficient_scope: requires repo scope", Scope),
            ("HTTP 403: API rate limit exceeded for user", RateLimit),
            ("429 Too Many Requests; Retry-After: 30", RateLimit),
            ("error: insufficient_quota (HTTP 429)", Quota),
            ("Monthly quota exceeded for this key", Quota),
            ("No space left on device (os error 28)", NoSpace),
            ("ENOSPC: no space left, write", NoSpace),
            ("Недостаточно места на диске. (os error 112)", NoSpace),
            ("status: 422 Unprocessable Entity", BadRequest),
            ("HTTP 400 Bad Request: field `x`", BadRequest),
        ] {
            assert_eq!(dont_repeat_class(err), Some(class), "{err}");
        }
        for err in [
            "assertion failed: left: 401, right: 200",
            "error[E0401]: can't use generic parameters",
            "test result: FAILED. 401 passed; 3 failed",
            "permission denied",
            "error: could not find `Cargo.toml`",
            "HTTP 4010 weird",
        ] {
            assert_eq!(dont_repeat_class(err), None, "{err}");
        }
        assert_eq!(
            RateLimit.line("429 Too Many Requests\nRetry-After: 30"),
            "ZeroAIMemory: лимит запросов (429) — выжди Retry-After (30 с), не повторяй сразу"
        );
        for c in DontRepeat::ALL {
            let line = c.line("Retry-After: 120");
            assert!(line.starts_with("ZeroAIMemory: "), "{line}");
            assert!(cache::estimate_tokens(&line) <= 30, "{line}");
        }
    }

    /// M-4 ревью задачи 8: тест-раннеры — по программе любой простой команды строки.
    #[test]
    fn test_runners_by_program() {
        for cmd in [
            "cargo test -p zam-server --test recall",
            "cargo +nightly nextest run",
            "cd crates && cargo test",
            "RUST_LOG=debug cargo test",
            "pytest -x tests/",
            "python -m pytest -q",
            "npm test",
            "pnpm run test -- --watch=false",
            "npx jest src/a.test.ts",
            "npx vitest run",
            "vitest",
            "go test ./...",
            r"C:\Python312\python.exe -m pytest",
        ] {
            assert!(is_test_runner(cmd), "{cmd}");
        }
        for cmd in [
            "cargo build",
            "cargo run -- test",
            "gh api user",
            "curl https://x/test",
            "npm install",
            "go build ./...",
            "python test.py",
            "echo cargo test",
        ] {
            assert!(!is_test_runner(cmd), "{cmd}");
        }
    }

    /// M8.8: тривиальная ошибка — чтение или проверка несуществующего файла, поиск без совпадений
    /// (код 1 без вывода, и в составной команде); иное — обычная ошибка.
    #[test]
    fn trivial_errors() {
        let missing = "Exit code 2\nls: cannot access 'x.rs': No such file or directory";
        for (cmd, err) in [
            ("ls x.rs", missing),
            (
                "cat src/x.rs",
                "Exit code 1\ncat: src/x.rs: No such file or directory",
            ),
            ("cd crates && ls -la x", missing),
            (
                "stat a.toml",
                "Exit code 1\nstat: cannot stat 'a.toml': No such file or directory",
            ),
            (
                "head -n 5 a.md; tail a.md",
                "Exit code 1\nhead: cannot open 'a.md' for reading: No such file or directory",
            ),
            (
                "Get-Content .\\a.txt",
                "Get-Content : Cannot find path 'C:\\w\\a.txt' because it does not exist.",
            ),
            (
                "Test-Path x; gc x",
                "Cannot find path 'x' because it does not exist.",
            ),
            ("type a.txt", "The system cannot find the file specified."),
            ("cat a.txt | grep foo", "Exit code 1"),
            ("cd a && rg foo", "Exit code 1\nShell cwd was reset to /w"),
            ("findstr /s foo *.rs", "Exit code 1"),
            (
                "Get-ChildItem -Recurse | Select-String foo",
                "Exit code 1\n",
            ),
        ] {
            assert!(trivial_error(cmd, err), "{cmd} / {err:?}");
        }
        for (cmd, err) in [
            // сборка, тесты, запись — не чтение
            (
                "cargo build",
                "Exit code 101\nerror: No such file or directory",
            ),
            ("rm x.rs", missing),
            ("ls x && cargo test", missing),
            // чтение с другой ошибкой
            ("cat a.rs", "Exit code 1\ncat: a.rs: Permission denied"),
            // поиск с выводом или другим кодом
            (
                "grep -rn foo src | head",
                "Exit code 2\ngrep: src: No such directory",
            ),
            ("cat a | grep x", "Exit code 1\ngrep: invalid option"),
            ("grep x f | wc -l", "Exit code 1"),
            ("", "Exit code 1"),
        ] {
            assert!(!trivial_error(cmd, err), "{cmd} / {err:?}");
        }
    }
}
