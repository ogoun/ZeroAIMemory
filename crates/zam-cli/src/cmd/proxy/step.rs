//! Шаг сессии посредника (M9.1 §7.5, §8.1, §11): [`build_step`] собирает [`Step`] из сведений о
//! запросе, дельты истории и разбора ответа и ведёт [`SessionState`].
//!
//! - **Содержимое** (`prompt`, `calls`, `answer`) — только у запросов [`is_content`]: класс `main`
//!   или `subagent` и не запрос сжатия **[решение контроллера M9.1]** — у сжатия промпт агента, а
//!   не запрос пользователя. Остальным — метаданные и usage.
//! - `prompt` — последний [`Item::User`] новой части истории без блоков `<system-reminder>`.
//! - Вызов из ответа ([`TapResult::calls`]) ждёт результата в [`SessionState::pending`] (не больше
//!   [`PENDING_MAX`]); результат в следующем запросе с тем же id — полный [`Call`] в шаг этого
//!   запроса: начало и конец результата, полная длина, первые 16 hex-символов sha256. При сбросе
//!   истории результаты ищутся во всей истории запроса (дельта несёт все [`Item::ToolResult`])
//!   **[решение контроллера M9.1]**: id уникальны, сопоставленный вызов уходит из ожидающих.
//! - `answer` — текст ответа, только если в ответе нет вызовов: итог хода — реплика после
//!   последнего вызова, реплика перед вызовом — вводная (§7.5).
//! - **Маскировка и пределы** (§8.1, как снимок `hook::snapshot::mask_and_limit`): у каждого
//!   текста — окно на [`MASK_MARGIN`] больше предела, `zam_secrets::mask_text`, у аргументов
//!   команд оболочки ([`is_shell_tool`]) ещё `zam_secrets::mask_flags`; затем предел — по границе
//!   символа UTF-8 (`limits` ядра).
//! - **Команда оболочки** (§8.1; раунд исправлений 1) маскируется так, как её видит оболочка, а
//!   не как JSON аргументов: поле команды ([`COMMAND_FIELDS`]) — строка как есть, массив
//!   аргументов — через пробел (`["mysql","-pX"]` → `mysql -pX`: перед `-p` в JSON — кавычка, и
//!   правило флага его не видит); в аргументах шага команда остаётся строкой. Аргументы не JSON —
//!   границы элементов массива `","` заменяются пробелом.
//! - **Ход** ([`new_turn`]) **[решение контроллера M9.1]**: меняют только запросы главной ветки
//!   (нет `sub_id`) — при новом `turn_key` или признаке начала хода (Kimi Code — и с прежним
//!   ключом). Запрос без ключа хода ход не меняет **[решение исполнителя M9.1]**: иначе служебный
//!   запрос без ключа сбрасывал бы счётчик сжатий. Новый ход сбрасывает
//!   [`SessionState::compactions_in_turn`]; запрос сжатия (`info.compaction`) прибавляет единицу.
use serde_json::Value;
use sha2::{Digest, Sha256};
use zam_core::proxy::limits::{ANSWER_MAX, ARGS_MAX, PROMPT_MAX, RESULT_EDGE};
use zam_core::proxy::{Call, ProxyMode, RequestClass, Step};

use super::classify::ReqInfo;
use super::history::{Delta, Item, strip_reminders};
use super::state::{PendingCall, SessionState};
use super::tap::TapResult;
use crate::cmd::hook::Agent;
use crate::cmd::hook::snapshot::MASK_MARGIN;

/// Инструмент оболочки: его аргументы маскируются ещё и правилами флагов командной строки.
/// Имена — из общей таблицы снимка сессии `zam_core::snapshot::tools` (команда у какого-либо
/// агента: Claude Code — `Bash`, `PowerShell`; Codex — `shell`, `shell_command`, `exec_command`,
/// `local_shell_call`, `container.exec`; Kimi Code — `Bash`, `Shell`), а не своим списком: снимок
/// из шагов и маска посредника видят одни команды **[решение контроллера M9.1]**.
fn is_shell_tool(name: &str) -> bool {
    zam_core::snapshot::tools::is_command_tool(name)
}
/// Поля команды в аргументах инструментов оболочки: `command` (строка или массив аргументов;
/// у `local_shell_call` — поле `action`, оно и есть аргументы) и `cmd` (Codex `exec_command`).
pub const COMMAND_FIELDS: [&str; 2] = ["command", "cmd"];
/// Наибольшее число вызовов без результата в состоянии сессии; сверх — забываются старые
/// **[решение исполнителя M9.1]**: результат прерванного вызова не придёт никогда.
pub const PENDING_MAX: usize = 256;

/// Начало `s` не длиннее `max` байт по границе символа.
fn head(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

/// Конец `s` не длиннее `max` байт по границе символа.
fn tail(s: &str, max: usize) -> &str {
    &s[s.ceil_char_boundary(s.len().saturating_sub(max))..]
}

/// Начало текста `s` до `max` байт, замаскированное (модуль).
fn masked(s: &str, max: usize) -> String {
    head(&zam_secrets::mask_text(head(s, max + MASK_MARGIN)), max).to_string()
}

/// Команда, как её видит оболочка: строка — как есть, массив — аргументы через пробел.
fn command_line(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(
            a.iter()
                .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// Маска команды оболочки: секреты и флаги командной строки в окне предела.
fn mask_command(text: &str) -> String {
    zam_secrets::mask_flags(&zam_secrets::mask_text(head(text, ARGS_MAX + MASK_MARGIN)))
}

/// Аргументы вызова оболочки (JSON-объект) с полями команды ([`COMMAND_FIELDS`]) строкой,
/// уже замаскированной ([`mask_command`]); прочие строковые поля верхнего уровня — тоже под
/// [`mask_command`] (раунд исправлений 2: правила флагов — по разобранной строке, не по JSON).
/// Не JSON-объект — `None`.
fn shell_args(args: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(args).ok()?;
    let obj = v.as_object_mut()?;
    for (k, val) in obj.iter_mut() {
        let line = if COMMAND_FIELDS.contains(&k.as_str()) {
            command_line(val)
        } else {
            val.as_str().map(str::to_string)
        };
        if let Some(line) = line {
            *val = Value::String(mask_command(&line));
        }
    }
    Some(v.to_string())
}

/// Абсолютные пути файловых аргументов внутри корня решения становятся относительными до
/// маскировки. Чтение, команды, `workdir` и пути вне корня не переписываются.
pub fn normalized_args(agent: Agent, name: &str, args: &str, root: Option<&str>) -> String {
    use zam_core::snapshot::tools::{ToolKind, alt_path_key, tool_kind};

    let Some(root) = root else {
        return args.to_string();
    };
    let root = std::path::Path::new(root);
    match tool_kind(agent.name(), name) {
        ToolKind::File { path_key } => {
            let Ok(mut value) = serde_json::from_str::<Value>(args) else {
                return args.to_string();
            };
            if !value.is_object() {
                return args.to_string();
            }
            for key in std::iter::once(path_key).chain(alt_path_key(path_key)) {
                let Some(path) = value.get(key).and_then(Value::as_str) else {
                    continue;
                };
                if let Some(rel) = zam_core::toolpath::glob_path(path, root, root) {
                    value[key] = Value::String(rel);
                }
            }
            value.to_string()
        }
        ToolKind::Patch => zam_core::toolpath::normalize_patch_paths(args, root),
        ToolKind::Command | ToolKind::Other => args.to_string(),
    }
}

/// Аргументы вызова `name` до [`ARGS_MAX`] байт, замаскированные (модуль). У инструментов
/// оболочки ([`is_shell_tool`]) команда маскируется в виде для оболочки ([`shell_args`]), а JSON
/// целиком — только `mask_text`: правила флагов по JSON видят экранированную кавычку `\"` как
/// значение и ломали бы JSON (раунд исправлений 2). Не разобрались — текст, где границы
/// элементов массива JSON — пробелы, под [`mask_command`].
fn masked_args(name: &str, args: &str) -> String {
    if !is_shell_tool(name) {
        return masked(args, ARGS_MAX);
    }
    match shell_args(args) {
        Some(json) => masked(&json, ARGS_MAX),
        None => {
            let text = args.replace("\",\"", " ").replace("\", \"", " ");
            head(&mask_command(&text), ARGS_MAX).to_string()
        }
    }
}

/// Первые 16 hex-символов sha256 `b`.
fn sha16(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .take(8)
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Полный вызов: ожидавший вызов `p` и его результат `text` (модуль). Конец результата — байты
/// после начала, не больше [`RESULT_EDGE`]: начало и конец не перекрываются.
fn joined_call(p: PendingCall, text: &str, is_error: bool) -> Call {
    let len = text.len();
    let keep = len.saturating_sub(RESULT_EDGE).min(RESULT_EDGE);
    let result_tail = if keep == 0 {
        String::new()
    } else {
        tail(
            &zam_secrets::mask_text(tail(text, keep + MASK_MARGIN)),
            keep,
        )
        .to_string()
    };
    Call {
        name: p.name,
        args: p.args,
        result_head: masked(text, RESULT_EDGE),
        result_tail,
        result_len: len as u64,
        result_sha16: sha16(text.as_bytes()),
        is_error,
    }
}

/// Запрос несёт содержимое шага: класс `main` или `subagent` и не сжатие (модуль).
pub fn is_content(info: &ReqInfo) -> bool {
    matches!(info.class, RequestClass::Main | RequestClass::Subagent) && !info.compaction
}

/// Запрос `info` открывает новый ход сессии `st` (модуль).
pub fn new_turn(st: &SessionState, info: &ReqInfo) -> bool {
    info.sub_id.is_none()
        && (info.turn_start
            || info
                .turn_key
                .as_ref()
                .is_some_and(|k| st.turn_key.as_ref() != Some(k)))
}

/// Шаг запроса `info` с дельтой истории `d` и разбором ответа `tap`; состояние `st` — номер
/// шага, ход, счётчик сжатий, режим, вызовы без результата (модуль). Ветку истории (`d.next`)
/// сохраняет вызывающий. `mode` — действующий режим сессии ([`super::settings::mode_at_turn`]).
#[allow(clippy::too_many_arguments)]
pub fn build_step(
    info: &ReqInfo,
    d: &Delta,
    tap: &TapResult,
    st: &mut SessionState,
    mode: ProxyMode,
    started_at: &str,
    ms: u64,
    compaction_reserved: bool,
) -> Step {
    if new_turn(st, info) {
        if let Some(k) = &info.turn_key {
            st.turn_key = Some(k.clone());
        }
        st.compactions_in_turn = u32::from(compaction_reserved);
    }
    // Зарезервированный при подготовке запрос уже учтён; остальные учитываются здесь.
    if info.compaction && !compaction_reserved {
        st.compactions_in_turn = st.compactions_in_turn.saturating_add(1);
    }
    st.mode = mode;
    st.seq += 1;
    st.last_at = started_at.to_string();
    if info.sub_id.is_none() && (info.class == RequestClass::Main || info.compaction) {
        let usage = tap.usage;
        let computed = usage
            .input_fresh
            .saturating_add(usage.cache_write_5m)
            .saturating_add(usage.cache_write_1h);
        st.cached_input = info
            .model
            .as_ref()
            .filter(|_| {
                !info.compaction
                    && !d.reset
                    && !tap.partial
                    && (200..300).contains(&tap.status)
                    && usage.cache_read > computed
            })
            .map(|model| (model.clone(), std::time::Instant::now()));
    }
    let mut step = Step {
        seq: st.seq,
        step_id: None,
        agent: info.agent.name().to_string(),
        class: info.class.clone(),
        sub_id: info.sub_id.clone(),
        turn_key: info.turn_key.clone(),
        mode,
        model: info.model.clone(),
        started_at: started_at.to_string(),
        ms,
        status: tap.status,
        partial: tap.partial,
        prompt: None,
        calls: Vec::new(),
        answer: None,
        history_reset: false,
        usage: tap.usage,
        quota: tap.quota.clone(),
    };
    // [решение контроллера M9.1] содержимое — только у `main` и `subagent` и не у сжатия
    if !is_content(info) {
        return step;
    }
    step.history_reset = d.reset;
    step.prompt = d
        .new
        .iter()
        .rev()
        .find_map(|i| match i {
            Item::User(t) => Some(strip_reminders(t)).filter(|t| !t.is_empty()),
            _ => None,
        })
        .map(|t| masked(&t, PROMPT_MAX))
        .filter(|t| !t.is_empty());
    // [решение контроллера M9.1] при сбросе `d.new` несёт все результаты истории: результаты
    // ждущих вызовов не теряются, давние (их вызовов нет среди ждущих) пропускаются
    for item in &d.new {
        if let Item::ToolResult { id, text, is_error } = item
            && let Some(pos) = st.pending.iter().position(|p| &p.id == id)
        {
            let p = st.pending.remove(pos);
            step.calls.push(joined_call(p, text, *is_error));
        }
    }
    for c in &tap.calls {
        st.pending.retain(|p| p.id != c.id);
        st.pending.push(PendingCall {
            id: c.id.clone(),
            name: c.name.clone(),
            args: masked_args(&c.name, &c.args),
        });
    }
    let over = st.pending.len().saturating_sub(PENDING_MAX);
    st.pending.drain(..over);
    if tap.calls.is_empty() {
        step.answer = tap
            .text
            .as_deref()
            .map(|t| masked(t, ANSWER_MAX))
            .filter(|t| !t.is_empty());
    }
    step
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::proxy::tap::ToolCallOut;
    use zam_core::proxy::{Quota, Usage};

    /// Запрос агента `agent` класса `class` в ходу `turn`.
    fn info(agent: Agent, class: RequestClass, turn: &str) -> ReqInfo {
        ReqInfo {
            agent,
            session_id: Some("sess-fx-1".to_string()),
            turn_key: Some(turn.to_string()),
            turn_start: false,
            compaction: class == RequestClass::Compaction,
            class,
            sub_id: None,
            model: Some("model-x".to_string()),
            parent_session: None,
        }
    }

    /// Ответ с текстом `text`, вызовами `calls` и расходом.
    fn tap(text: Option<&str>, calls: Vec<ToolCallOut>) -> TapResult {
        TapResult {
            text: text.map(str::to_string),
            calls,
            usage: Usage {
                input_fresh: 10,
                output: 5,
                ..Usage::default()
            },
            quota: Quota::from([("x-codex-plan-type".to_string(), "plus".to_string())]),
            stop: None,
            partial: false,
            status: 200,
        }
    }

    /// Новое в истории — `items`.
    fn fresh(items: Vec<Item>) -> Delta {
        Delta {
            new: items,
            ..Delta::default()
        }
    }

    #[test]
    fn warm_prefix_tracks_only_recent_successful_main_reads() {
        let mut st = SessionState::default();
        let mut main = info(Agent::Codex, RequestClass::Main, "a");
        let mut response = tap(Some("ok"), vec![]);
        response.usage.cache_read = 100;
        let observe = |s: &mut SessionState, i: &ReqInfo, t: &TapResult, reset| {
            let d = Delta {
                reset,
                ..Default::default()
            };
            build_step(i, &d, t, s, ProxyMode::Memory, "t", 1, false);
        };
        observe(&mut st, &main, &response, false);
        assert!(st.warm_prefix(Some("model-x")));
        assert!(!st.warm_prefix(Some("model-y")));
        let restored: SessionState =
            serde_json::from_slice(&serde_json::to_vec(&st).unwrap()).unwrap();
        assert!(!restored.warm_prefix(Some("model-x")));
        observe(
            &mut st,
            &info(Agent::Codex, RequestClass::Subagent, "b"),
            &tap(None, vec![]),
            false,
        );
        assert!(st.warm_prefix(Some("model-x")));
        st.cached_input.as_mut().unwrap().1 -= std::time::Duration::from_secs(301);
        assert!(!st.warm_prefix(Some("model-x")));
        observe(&mut st, &main, &response, true);
        assert!(st.cached_input.is_none());
        response.usage.cache_write_5m = 90;
        observe(&mut st, &main, &response, false);
        assert!(st.cached_input.is_none());
        response.usage.cache_write_5m = 0;
        response.partial = true;
        observe(&mut st, &main, &response, false);
        assert!(st.cached_input.is_none());
        response.partial = false;
        main.compaction = true;
        observe(&mut st, &main, &response, false);
        assert!(st.cached_input.is_none());
    }

    /// §8.1: фиктивный ключ API (склейкой) в запросе и в ответе — их нет ни в `prompt`, ни в
    /// `answer`; блоки `<system-reminder>` из запроса убраны; пароль в флаге команды оболочки —
    /// замаскирован и в ожидающем вызове состояния.
    #[test]
    fn secret_masked_in_prompt() {
        let key = ["sk-", "ant-", "api03-", &"A".repeat(40)].concat();
        let pw = ["hunter", "2-prod-", "q7"].concat();
        let prompt =
            format!("<system-reminder>память</system-reminder>\nпроверь ключ {key} пожалуйста");
        let mut st = SessionState::default();
        let call = ToolCallOut {
            id: "toolu_fx_1".to_string(),
            name: "Bash".to_string(),
            args: format!(r#"{{"command":"mysql -p{pw} -e 'select 1'"}}"#),
        };
        let step = build_step(
            &info(Agent::Claude, RequestClass::Main, "t1"),
            &fresh(vec![Item::User(prompt)]),
            &tap(Some(&format!("ключ {key}")), vec![call]),
            &mut st,
            ProxyMode::Normal,
            "2026-12-07T10:00:00Z",
            12,
            false,
        );
        let p = step.prompt.expect("запрос");
        assert!(!p.contains(&key), "{p}");
        assert!(p.starts_with("проверь ключ"), "{p}");
        assert!(!p.contains("system-reminder"), "{p}");
        assert_eq!(step.answer, None, "в ответе есть вызов — итога нет");
        assert_eq!(st.pending.len(), 1);
        assert!(!st.pending[0].args.contains(&pw), "{}", st.pending[0].args);
        let mut st2 = SessionState::default();
        let step = build_step(
            &info(Agent::Claude, RequestClass::Main, "t1"),
            &fresh(vec![]),
            &tap(Some(&format!("ключ {key}")), vec![]),
            &mut st2,
            ProxyMode::Normal,
            "2026-12-07T10:00:00Z",
            12,
            false,
        );
        let a = step.answer.expect("итог");
        assert!(!a.contains(&key), "{a}");
    }

    /// §8.1 (раунд исправлений 1): пароль (склейкой) в команде оболочки замаскирован в любой
    /// форме — массив аргументов Codex `shell` (`"-pX"` за кавычкой JSON), `--password X` у
    /// `PowerShell` Claude Code, строка `shell_command` Codex, `cmd` у `exec_command`,
    /// `local_shell_call` (`bash -lc` массивом), аргументы не JSON (массив оборван); команда в
    /// аргументах шага — строкой, прочие поля на месте.
    #[test]
    fn shell_command_forms_masked() {
        use serde_json::json;
        let pw = ["hunter", "2-prod-", "q7"].concat();
        let cases = [
            (
                "shell",
                json!({"command": ["mysql", "-uroot", format!("-p{pw}"), "-e", "select 1"]})
                    .to_string(),
            ),
            (
                "PowerShell",
                json!({"command": format!("psql --password {pw} -h db"), "description": "база"})
                    .to_string(),
            ),
            (
                "shell_command",
                json!({"command": format!("mysql -u root -p{pw} app"), "workdir": "/srv"})
                    .to_string(),
            ),
            (
                "exec_command",
                json!({"cmd": format!("mysql -p{pw}")}).to_string(),
            ),
            (
                "local_shell_call",
                json!({"type": "exec", "command": ["bash", "-lc", format!("mysql -p{pw}")]})
                    .to_string(),
            ),
            ("shell", format!(r#"{{"command":["mysql","-p{pw}""#)),
        ];
        for (name, args) in &cases {
            let m = masked_args(name, args);
            assert!(!m.contains(&pw), "{name}: {m}");
            assert!(m.contains(zam_secrets::SECRET_MARK), "{name}: {m}");
        }
        let v: Value = serde_json::from_str(&masked_args("shell", &cases[0].1)).unwrap();
        let cmd = v["command"].as_str().expect("команда строкой");
        assert!(
            cmd.starts_with("mysql -uroot ") && cmd.ends_with(" -e select 1"),
            "{cmd}"
        );
        let v: Value = serde_json::from_str(&masked_args("PowerShell", &cases[1].1)).unwrap();
        assert_eq!(v["description"], "база");
        let v: Value = serde_json::from_str(&masked_args("shell_command", &cases[2].1)).unwrap();
        assert_eq!(v["workdir"], "/srv");
        // не оболочка — правила флагов не применяются, JSON как есть
        let other = json!({"query": "select 1"}).to_string();
        assert_eq!(masked_args("Read", &other), other);
    }

    /// §8.1, решение контроллера M9.1 (раунд исправлений 2): пароль (склейкой) в параметрах
    /// PowerShell Claude Code — `-Password X`, `-Token:X`, `-ApiKey 'X'`, `-AccessToken`,
    /// `-ClientSecret`, `ConvertTo-SecureString X -AsPlainText`, `-String X` — замаскирован в
    /// аргументах вызова; обычные параметры (`-Path`, `-Force`) и описание на месте.
    #[test]
    fn powershell_secret_params_masked() {
        use serde_json::json;
        let pw = ["Sx9", "kQ2", "vLm", "7Rt"].concat();
        for cmd in [
            format!("New-LocalUser -Name u -Password {pw} -Force"),
            format!("Connect-Api -token:{pw} -Path C:\\srv"),
            format!("Invoke-Api -ApiKey '{pw}' -Uri https://h"),
            format!("Connect-Graph -AccessToken {pw} -ClientSecret \"{pw}\""),
            format!("$s = ConvertTo-SecureString '{pw}' -AsPlainText -Force"),
            format!("ConvertTo-SecureString -String {pw} -AsPlainText -Force"),
        ] {
            let args = json!({"command": cmd, "description": "проверка"}).to_string();
            let m = masked_args("PowerShell", &args);
            assert!(!m.contains(&pw), "{m}");
            assert!(m.contains(zam_secrets::SECRET_MARK), "{m}");
            let v: Value = serde_json::from_str(&m).unwrap();
            assert_eq!(v["description"], "проверка");
        }
        let plain = json!({"command": "Get-ChildItem -Path C:\\srv -Force"}).to_string();
        let v: Value = serde_json::from_str(&masked_args("PowerShell", &plain)).unwrap();
        assert_eq!(v["command"], "Get-ChildItem -Path C:\\srv -Force");
    }

    /// Пути Kimi и Codex нормализуются от корня регистрации до маскировки; чтение, команда,
    /// `workdir` и выход за корень сохраняют исходные аргументы.
    #[test]
    fn tool_paths_relative_to_registration_root() {
        use serde_json::json;
        let (root, inside, outside) = if cfg!(windows) {
            (
                "C:\\proj",
                "C:\\proj\\src\\..\\README.md",
                "D:\\other\\a.rs",
            )
        } else {
            ("/proj", "/proj/src/../README.md", "/other/a.rs")
        };
        let args = json!({"path": inside, "workdir": inside}).to_string();
        let got = normalized_args(Agent::Kimi, "Write", &args, Some(root));
        let got: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(got["path"], "README.md");
        assert_eq!(got["workdir"], inside);
        let relative = json!({"path": "src/./main.rs"}).to_string();
        let got = normalized_args(Agent::Kimi, "Edit", &relative, Some(root));
        assert_eq!(
            serde_json::from_str::<Value>(&got).unwrap()["path"],
            "src/main.rs"
        );
        let escaping = json!({"path": "../outside.rs"}).to_string();
        assert_eq!(
            normalized_args(Agent::Kimi, "Write", &escaping, Some(root)),
            escaping
        );
        assert_eq!(
            normalized_args(Agent::Kimi, "Read", &args, Some(root)),
            args
        );
        let patch = format!(
            "*** Begin Patch\n*** Update File: {inside}\n*** Delete File: {outside}\n*** End Patch\n"
        );
        let got = normalized_args(Agent::Codex, "apply_patch", &patch, Some(root));
        assert!(got.contains("*** Update File: README.md\n"), "{got}");
        assert!(
            got.contains(&format!("*** Delete File: {outside}\n")),
            "{got}"
        );
    }

    /// [решение контроллера M9.1] (рецензия T13, M6): инструменты оболочки посредника — все
    /// команды таблицы снимка `zam_core::snapshot::tools` у каждого агента (и прежний список
    /// посредника целиком); правки и чтение — не оболочка.
    #[test]
    fn shell_tools_from_snapshot_table() {
        use zam_core::snapshot::tools::{Family, ToolKind, kind_in};
        let names = [
            "Bash",
            "PowerShell",
            "shell",
            "shell_command",
            "exec_command",
            "local_shell_call",
            "container.exec",
            "Shell",
            "Edit",
            "Write",
            "MultiEdit",
            "NotebookEdit",
            "apply_patch",
            "Read",
            "read_file",
        ];
        for f in Family::ALL {
            for n in names {
                if kind_in(f, n) == ToolKind::Command {
                    assert!(is_shell_tool(n), "{f:?}: {n}");
                }
            }
        }
        for n in &names[..8] {
            assert!(is_shell_tool(n), "{n}");
        }
        for n in &names[8..] {
            assert!(!is_shell_tool(n), "{n}");
        }
    }

    /// §8.1: запрос из 40 КиБ кириллицы — `prompt` не длиннее 32 КиБ и валидный UTF-8 (обрезка по
    /// границе символа); длинный результат вызова — начало и конец по 2 КиБ, полная длина, sha.
    #[test]
    fn limits_cut_on_char_boundary() {
        let text = "ж".repeat(20 * 1024 + 7);
        assert!(text.len() > 40 * 1024);
        let mut st = SessionState::default();
        let step = build_step(
            &info(Agent::Codex, RequestClass::Main, "t1"),
            &fresh(vec![Item::User(text.clone())]),
            &tap(None, vec![]),
            &mut st,
            ProxyMode::Normal,
            "2026-12-07T10:00:00Z",
            1,
            false,
        );
        let p = step.prompt.unwrap();
        assert!(
            p.len() <= PROMPT_MAX && p.len() > PROMPT_MAX - 4,
            "{}",
            p.len()
        );
        assert!(text.starts_with(&p));
        st.pending.push(PendingCall {
            id: "call_fx_1".to_string(),
            name: "shell".to_string(),
            args: "{}".to_string(),
        });
        let step = build_step(
            &info(Agent::Codex, RequestClass::Main, "t1"),
            &fresh(vec![Item::ToolResult {
                id: "call_fx_1".to_string(),
                text: text.clone(),
                is_error: false,
            }]),
            &tap(None, vec![]),
            &mut st,
            ProxyMode::Normal,
            "2026-12-07T10:00:01Z",
            1,
            false,
        );
        let c = &step.calls[0];
        assert!(c.result_head.len() <= RESULT_EDGE && text.starts_with(&c.result_head));
        assert!(c.result_tail.len() <= RESULT_EDGE && text.ends_with(&c.result_tail));
        assert!(c.result_tail.len() > RESULT_EDGE - 4);
        assert_eq!(c.result_len, text.len() as u64);
        assert_eq!(c.result_sha16.len(), 16);
        // короткий результат — целиком в начале, конца нет
        let short = joined_call(
            PendingCall {
                id: "call_fx_2".to_string(),
                name: "shell".to_string(),
                args: String::new(),
            },
            "ok",
            true,
        );
        assert_eq!(
            (short.result_head.as_str(), short.result_tail.as_str()),
            ("ok", "")
        );
        assert_eq!((short.result_len, short.is_error), (2, true));
    }

    /// §8.1: класс `auxiliary` — без `prompt`, `calls`, `answer` (и без ожидающих вызовов), но с
    /// usage, квотой, статусом и номером шага; дельту не читает.
    #[test]
    fn auxiliary_has_no_content() {
        let mut st = SessionState::default();
        st.pending.push(PendingCall {
            id: "call_fx_1".to_string(),
            name: "shell".to_string(),
            args: "{}".to_string(),
        });
        let call = ToolCallOut {
            id: "call_fx_2".to_string(),
            name: "shell".to_string(),
            args: "{}".to_string(),
        };
        let step = build_step(
            &info(Agent::Codex, RequestClass::Auxiliary, "t1"),
            &fresh(vec![
                Item::User("подсказка".to_string()),
                Item::ToolResult {
                    id: "call_fx_1".to_string(),
                    text: "ok".to_string(),
                    is_error: false,
                },
            ]),
            &tap(Some("текст"), vec![call]),
            &mut st,
            ProxyMode::Normal,
            "2026-12-07T10:00:00Z",
            3,
            false,
        );
        assert_eq!(step.prompt, None);
        assert!(step.calls.is_empty());
        assert_eq!(step.answer, None);
        assert!(!step.history_reset);
        assert_eq!(step.usage.input_fresh, 10);
        assert_eq!(step.usage.output, 5);
        assert_eq!(step.quota.len(), 1);
        assert_eq!((step.seq, step.status, step.ms), (1, 200, 3));
        assert_eq!(step.class, RequestClass::Auxiliary);
        assert_eq!(st.pending.len(), 1, "ожидающие вызовы не тронуты");
    }

    /// §11, решения контроллера M9.1: два запроса сжатия в одном ходу — 2 (и запрос `main` с
    /// признаком сжатия считается, а содержимого не несёт); новый `turn_key` — 0; запрос
    /// субагента с новым ключом ход не меняет; запрос без ключа — тоже; Kimi Code
    /// `turn_start` с прежним ключом — новый ход.
    #[test]
    fn compactions_counted_per_turn() {
        let mut st = SessionState::default();
        let step = |st: &mut SessionState, i: &ReqInfo| {
            build_step(
                i,
                &fresh(vec![Item::User("сожми".to_string())]),
                &tap(Some("сводка"), vec![]),
                st,
                ProxyMode::Normal,
                "2026-12-07T10:00:00Z",
                1,
                false,
            )
        };
        step(&mut st, &info(Agent::Claude, RequestClass::Main, "t1"));
        assert_eq!(st.turn_key.as_deref(), Some("t1"));
        step(
            &mut st,
            &info(Agent::Claude, RequestClass::Compaction, "t1"),
        );
        let mut flagged = info(Agent::Claude, RequestClass::Main, "t1");
        flagged.compaction = true;
        let s = step(&mut st, &flagged);
        assert_eq!(st.compactions_in_turn, 2);
        assert_eq!(
            (s.prompt, s.answer),
            (None, None),
            "сжатие — без содержимого"
        );
        let mut sub = info(Agent::Claude, RequestClass::Subagent, "t-sub");
        sub.sub_id = Some("agent-fx-1".to_string());
        step(&mut st, &sub);
        let mut no_key = info(Agent::Claude, RequestClass::Auxiliary, "x");
        no_key.turn_key = None;
        step(&mut st, &no_key);
        assert_eq!(
            st.compactions_in_turn, 2,
            "субагент и запрос без ключа ход не меняют"
        );
        assert_eq!(st.turn_key.as_deref(), Some("t1"));
        step(&mut st, &info(Agent::Claude, RequestClass::Main, "t2"));
        assert_eq!(st.compactions_in_turn, 0);
        assert_eq!(st.turn_key.as_deref(), Some("t2"));
        assert_eq!(st.seq, 6);
        // Kimi Code: начало хода с прежним `user_input_id`
        let mut st = SessionState::default();
        step(
            &mut st,
            &info(Agent::Kimi, RequestClass::Compaction, "in-1"),
        );
        assert_eq!(st.compactions_in_turn, 1);
        let mut start = info(Agent::Kimi, RequestClass::Main, "in-1");
        start.turn_start = true;
        step(&mut st, &start);
        assert_eq!(
            st.compactions_in_turn, 0,
            "turn_start с прежним ключом — новый ход"
        );
        let mut sub_start = info(Agent::Kimi, RequestClass::Compaction, "in-1");
        sub_start.sub_id = Some("subagent".to_string());
        step(&mut st, &sub_start);
        sub_start.class = RequestClass::Subagent;
        sub_start.compaction = false;
        sub_start.turn_start = true;
        step(&mut st, &sub_start);
        assert_eq!(
            st.compactions_in_turn, 1,
            "turn_start субагента ход не открывает"
        );
    }
}
