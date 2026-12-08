//! Вывод хука (§10.3, контракт Claude Code и Codex): `{"hookSpecificOutput": {"hookEventName":
//! "<событие из stdin>", "additionalContext": "<текст>"}}`, у `checkpoint` на `Stop` —
//! `{"decision": "block", "reason": "<текст>"}`, или пусто. Имена полей у обоих агентов одни.
//!
//! Kimi Code (M8; код хуков 2.7.3): JSON в формате Claude он молча выбрасывает, а stdout не-JSON
//! целиком идёт в контекст — поэтому контекст — **простой текст** с переводом строки в конце;
//! блок `Stop` — `{"hookSpecificOutput": {"permissionDecision": "deny",
//! "permissionDecisionReason": "<текст>"}}` с кодом 0 (код 2 со stderr Kimi тоже понимает, но
//! хук всегда выходит с кодом 0, fail-open) **[решение исполнителя M8]**.
//!
//! M8.5 («Чистый контекст»): [`Output::Plain`] — простой текст в stdout (`PreCompact` Claude Code
//! берёт его как инструкцию сводки сжатия), [`Output::ContextNote`] — контекст и строка человеку
//! (`systemMessage` Claude Code; у Codex и Kimi — только контекст).
//!
//! M8.10 §4.3 (Kimi Code ≥ порога): [`Output::ToolResult`] — замена результата инструмента
//! `updatedToolOutput` (`PostToolUse`), [`Output::JsonContext`] — дайджест старта полем
//! `additionalContext` JSON.
//!
//! Предел текста: Claude Code — [`CLAUDE_MAX_CHARS`] символов (запас к 10 000); Codex —
//! около 2500 токенов (`additionalContextLimit`), поэтому [`CODEX_MAX_BYTES`] байт UTF-8: это
//! ≈ 1900 токенов при оценке 4 байта на токен и ≈ 2500 при 3 байтах (код, пути, кириллица)
//! **[решение исполнителя]**; Kimi Code — как у Codex ([`KIMI_MAX_BYTES`]: своего предела в
//! документации нет, решение координатора M8). Длиннее — обрезка по последней целой строке и
//! пометка.
//!
//! M8.10 §11, D50: действия «после вывода» ([`on_emitted`]) — то, что верно только когда вывод
//! хука дошёл до агента (отметка «итог обновления показан»): выполняются после успешной записи
//! stdout ([`emit_to`]) или записи в очередь Kimi Code ([`run_emitted`]); вывода нет или запись
//! не удалась — отбрасываются ([`drop_emitted`]).
use std::cell::RefCell;
use std::io::Write;

use serde_json::json;

use super::Agent;

/// Действие после вывода хука ([`on_emitted`]).
type Emitted = Box<dyn FnOnce()>;

thread_local! {
    /// Действия после вывода, ждущие записи вывода. Свои у потока **[решение исполнителя
    /// M8.10]**: вывод пишет поток хука, тот же, что строит его (`hook::run` → `handle`), а
    /// модульные тесты параллельных потоков не видят чужих действий.
    static EMITTED: RefCell<Vec<Emitted>> = const { RefCell::new(Vec::new()) };
}

/// Выполнить `f` после того, как вывод хука записан (stdout или очередь Kimi Code), — не раньше
/// (M8.10 §11, D50); вывод не записан — `f` не выполнится. Вызывать из потока хука.
pub fn on_emitted(f: impl FnOnce() + 'static) {
    EMITTED.with(|e| e.borrow_mut().push(Box::new(f)));
}

/// Вывод записан: выполнить действия [`on_emitted`] по порядку регистрации. Паника действия
/// перехватывается, как паника хука (`hook::run`): вывод уже записан, и код выхода хука должен
/// остаться 0 — иначе агент (Claude Code разбирает JSON только при коде 0) отбросил бы вывод;
/// следующие действия выполняются, текст паники — в `on_panic` (вызывающий пишет его в
/// `hooks.log`; правка рецензии T12, Minor 2).
pub fn run_emitted(mut on_panic: impl FnMut(&str)) {
    let fs = EMITTED.with(|e| std::mem::take(&mut *e.borrow_mut()));
    for f in fs {
        if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            on_panic(&panic_text(p.as_ref()));
        }
    }
}

/// Текст паники (`&str` или `String`; иное — пусто), до 200 символов.
pub fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// Действий [`on_emitted`] не ждёт ни одно: инвариант начала хука (`hook::run`, `debug_assert`):
/// действие, оставшееся от прошлого вывода того же потока, выполнилось бы после чужого вывода
/// (рецензия A, T12 Minor 3).
pub fn none_pending() -> bool {
    EMITTED.with(|e| e.borrow().is_empty())
}

/// Вывода нет или он не записан: действия [`on_emitted`] отбросить.
pub fn drop_emitted() {
    EMITTED.with(|e| e.borrow_mut().clear());
}

/// Записать вывод `text` в `w` (stdout хука) и сбросить буфер: удалось — действия после вывода
/// выполняются ([`run_emitted`]; паника действия — в `on_panic`), `true`; текст пуст или запись
/// не удалась — действия отбрасываются ([`drop_emitted`]), `false`.
pub fn emit_to(w: &mut impl Write, text: &str, on_panic: impl FnMut(&str)) -> bool {
    let written = !text.is_empty()
        && w.write_all(text.as_bytes())
            .and_then(|()| w.flush())
            .is_ok();
    if written {
        run_emitted(on_panic);
    } else {
        drop_emitted();
    }
    written
}

/// Предел текста для Claude Code, символов (§10.3).
pub const CLAUDE_MAX_CHARS: usize = 9000;
/// Предел текста для Codex, байт UTF-8 (см. модуль).
pub const CODEX_MAX_BYTES: usize = 7500;
/// Предел текста для Kimi Code, байт UTF-8 — как у Codex (см. модуль).
pub const KIMI_MAX_BYTES: usize = CODEX_MAX_BYTES;
/// Пометка обрезки.
const CUT_MARK: &str = "\n… (подсказки ZeroAIMemory обрезаны)";

/// Результат хука.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Empty,
    /// Контекст агенту: событие из stdin и текст.
    Context {
        event: String,
        text: String,
    },
    /// `Stop`: продолжить с инструкцией (один раз за сессию).
    Block {
        reason: String,
    },
    /// Контекст агенту и строка человеку (M8.5 §3 п. 4, подсказка о контексте): у Claude Code —
    /// `systemMessage` рядом с `additionalContext`, у прочих — как [`Output::Context`] (строка уже
    /// в `text`).
    ContextNote {
        event: String,
        text: String,
        note: String,
    },
    /// Простой текст в stdout (M8.5 §3 п. 3): `PreCompact` Claude Code берёт его как
    /// инструкцию для сводки сжатия (JSON там не читается).
    Plain {
        text: String,
    },
    /// Замена результата инструмента для модели (Kimi Code ≥ порога, `PostToolUse` успеха, M8.10
    /// §4.3): `{"hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput":
    /// "<text>"}}`; `text` — прежний вывод, пустая строка и подсказки, без обрезки (бюджет
    /// подсказок соблюдает вставка).
    ToolResult {
        text: String,
    },
    /// Контекст полем `additionalContext` JSON у любого агента (Kimi Code ≥ порога: дайджест
    /// `SessionStart`, M8.10 §4.3; у Kimi [`Output::Context`] — простой текст):
    /// `{"hookSpecificOutput": {"hookEventName": "<event>", "additionalContext": "<text>"}}`,
    /// предел агента.
    JsonContext {
        event: String,
        text: String,
    },
    /// Только строка человеку, без контекста модели (M9.1 §9.4: заметка об аварийном возврате
    /// посредника в контрольной группе, решение контроллера M9.1): у Claude Code —
    /// `{"systemMessage": "<note>"}`; у прочих агентов канала только для человека нет — пустой
    /// вывод.
    Note {
        note: String,
    },
}

impl Output {
    /// Контекст или тишина, если текст пуст.
    pub fn context(event: &str, text: &str) -> Output {
        if text.trim().is_empty() {
            return Output::Empty;
        }
        Output::Context {
            event: event.to_string(),
            text: text.trim_end().to_string(),
        }
    }

    /// Простой текст или тишина, если текст пуст.
    pub fn plain(text: &str) -> Output {
        if text.trim().is_empty() {
            return Output::Empty;
        }
        Output::Plain {
            text: text.trim_end().to_string(),
        }
    }

    /// Контекст `text` полем `additionalContext` ([`Output::JsonContext`]) или тишина, если текст
    /// пуст.
    pub fn json_context(event: &str, text: &str) -> Output {
        if text.trim().is_empty() {
            return Output::Empty;
        }
        Output::JsonContext {
            event: event.to_string(),
            text: text.trim_end().to_string(),
        }
    }

    /// Текст контекста (у [`Output::Context`] и [`Output::ContextNote`]).
    pub fn context_text(&self) -> Option<&str> {
        match self {
            Output::Context { text, .. } | Output::ContextNote { text, .. } => Some(text),
            _ => None,
        }
    }

    /// JSON для stdout (с переводом строки) или пустая строка; у Kimi Code контекст — простой
    /// текст (см. модуль).
    pub fn render(&self, agent: Agent) -> String {
        let v = match self {
            Output::Empty => return String::new(),
            Output::Note { note } if agent == Agent::Claude => json!({ "systemMessage": note }),
            Output::Note { .. } => return String::new(),
            Output::Plain { text } => {
                let mut s = limit(text, agent);
                s.push('\n');
                return s;
            }
            Output::ToolResult { text } => json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "updatedToolOutput": text,
                }
            }),
            Output::JsonContext { event, text } => json!({
                "hookSpecificOutput": {
                    "hookEventName": event,
                    "additionalContext": limit(text, agent),
                }
            }),
            Output::Context { text, .. } | Output::ContextNote { text, .. }
                if agent == Agent::Kimi =>
            {
                let mut s = limit(text, agent);
                s.push('\n');
                return s;
            }
            Output::ContextNote { event, text, note } if agent == Agent::Claude => json!({
                "systemMessage": note,
                "hookSpecificOutput": {
                    "hookEventName": event,
                    "additionalContext": limit(text, agent),
                }
            }),
            Output::ContextNote { event, text, .. } => json!({
                "hookSpecificOutput": {
                    "hookEventName": event,
                    "additionalContext": limit(text, agent),
                }
            }),
            Output::Block { reason } if agent == Agent::Kimi => json!({
                "hookSpecificOutput": {
                    "permissionDecision": "deny",
                    "permissionDecisionReason": limit(reason, agent),
                }
            }),
            Output::Context { event, text } => json!({
                "hookSpecificOutput": {
                    "hookEventName": event,
                    "additionalContext": limit(text, agent),
                }
            }),
            Output::Block { reason } => json!({
                "decision": "block",
                "reason": limit(reason, agent),
            }),
        };
        let mut s = v.to_string();
        s.push('\n');
        s
    }
}

/// Длина текста в единицах предела агента.
fn size(s: &str, agent: Agent) -> usize {
    match agent {
        Agent::Claude => s.chars().count(),
        Agent::Codex | Agent::Kimi => s.len(),
    }
}

/// Текст в пределе агента: целые строки и пометка обрезки.
pub fn limit(text: &str, agent: Agent) -> String {
    limit_to(text, max_of(agent), agent)
}

/// Предел текста агента в его единицах.
fn max_of(agent: Agent) -> usize {
    match agent {
        Agent::Claude => CLAUDE_MAX_CHARS,
        Agent::Codex => CODEX_MAX_BYTES,
        Agent::Kimi => KIMI_MAX_BYTES,
    }
}

/// Текст `head`, пустая строка и `tail` в общем пределе агента: обрезается `head` (целые строки
/// и пометка), `tail` остаётся целым (M4.5 §9.2: сводка журнала после текста сервера). Пустой
/// `head` — только `tail`, пустой `tail` — как [`limit`].
pub fn with_tail(head: &str, tail: &str, agent: Agent) -> String {
    with_tail_within(head, tail, max_of(agent), agent)
}

/// [`with_tail`] в пределе `max` единиц агента — меньше предела канала: остаток — строке, которую
/// хук поставит перед текстом позже (итог обновления `zam` у Codex и Kimi Code, M8.10 §17.3).
pub fn with_tail_within(head: &str, tail: &str, max: usize, agent: Agent) -> String {
    let (head, tail) = (head.trim_end(), tail.trim());
    if tail.is_empty() {
        return limit_to(head, max, agent);
    }
    if head.trim().is_empty() {
        return limit_to(tail, max, agent);
    }
    let room = max.saturating_sub(size(tail, agent) + 2);
    if room <= size(CUT_MARK, agent) {
        return limit_to(tail, max, agent);
    }
    format!("{}\n\n{tail}", limit_to(head, room, agent))
}

/// Поле `output_limit` тела `/recall` (ревью 8a M6, C1): предел канала агента в его единицах
/// (`chars` у Claude Code, `bytes` у Codex) за вычетом места под `tail` — сводку журнала,
/// которую хук допишет после текста сервера ([`with_tail`]). Укладывает сервер; обрезка клиента
/// остаётся страховкой ([`overflow`]).
pub fn output_limit(agent: Agent, tail: &str) -> serde_json::Value {
    output_limit_kept(agent, tail, 0)
}

/// [`output_limit`] с ещё `kept` единицами канала, оставленными другому тексту того же вывода
/// (Kimi Code, M8: дайджест старта приходит вместе с подсказками первого `prompt`,
/// [`super::deferred`]).
pub fn output_limit_kept(agent: Agent, tail: &str, kept: usize) -> serde_json::Value {
    let tail = tail.trim();
    let reserve = if tail.is_empty() {
        0
    } else {
        size(tail, agent) + 2
    };
    let unit = match agent {
        Agent::Claude => "chars",
        Agent::Codex | Agent::Kimi => "bytes",
    };
    let max = max_of(agent).saturating_sub(reserve + kept).max(1);
    json!({"unit": unit, "max": max})
}

/// Длина текста в единицах предела агента (символы у Claude Code, байты у Codex и Kimi).
pub fn size_in(text: &str, agent: Agent) -> usize {
    size(text, agent)
}

/// Предел канала агента в его единицах.
pub fn channel_max(agent: Agent) -> usize {
    max_of(agent)
}

/// Текст в `max` единиц агента: целые строки и пометка обрезки; места меньше пометки — пусто.
pub fn limit_within(text: &str, max: usize, agent: Agent) -> String {
    if size(text, agent) > max && max <= size(CUT_MARK, agent) {
        return String::new();
    }
    limit_to(text, max, agent)
}

/// Части вывода хука для строки [`overflow`] (M8.10 §17.3), в единицах агента: текст сервера,
/// свои строки клиента и сводка журнала после текста (с разделителями).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    pub server: usize,
    pub client: usize,
    pub tail: usize,
}

/// Сработает ли страховочная обрезка клиента на `text`: `Some(строка для hooks.log)` — текст
/// длиннее предела агента (сервер не уложил: старый сервер, сбой или строка клиента, место которой
/// не вычтено из предела) — с частями вывода: «вывод хука обрезан клиентом: N > M байт (сервер A,
/// строки клиента B, сводка C)».
pub fn overflow(text: &str, agent: Agent, parts: Parts) -> Option<String> {
    let (n, max) = (size(text.trim_end(), agent), max_of(agent));
    let unit = match agent {
        Agent::Claude => "символов",
        Agent::Codex | Agent::Kimi => "байт",
    };
    let Parts {
        server,
        client,
        tail,
    } = parts;
    (n > max).then(|| {
        format!(
            "вывод хука обрезан клиентом: {n} > {max} {unit} (сервер {server}, строки клиента \
             {client}, сводка {tail})"
        )
    })
}

/// Текст в `max` единиц агента: целые строки и пометка обрезки.
fn limit_to(text: &str, max: usize, agent: Agent) -> String {
    if size(text, agent) <= max {
        return text.to_string();
    }
    let room = max - size(CUT_MARK, agent);
    // префикс в `room` единиц по границе символа
    let mut end = 0;
    let mut used = 0;
    for (i, c) in text.char_indices() {
        let w = match agent {
            Agent::Claude => 1,
            Agent::Codex | Agent::Kimi => c.len_utf8(),
        };
        if used + w > room {
            break;
        }
        used += w;
        end = i + c.len_utf8();
    }
    let head = &text[..end];
    let head = head.rfind('\n').map_or(head, |n| &head[..n]);
    format!("{head}{CUT_MARK}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ревью 8a M6, C1: предел канала для `/recall` — единица агента, минус сводка и
    /// разделитель; страховочная обрезка видна заранее.
    #[test]
    fn output_limit_and_overflow() {
        assert_eq!(
            output_limit(Agent::Claude, ""),
            json!({"unit": "chars", "max": CLAUDE_MAX_CHARS})
        );
        assert_eq!(
            output_limit(Agent::Codex, "сводка"),
            json!({"unit": "bytes", "max": CODEX_MAX_BYTES - "сводка".len() - 2})
        );
        assert_eq!(
            output_limit(Agent::Claude, "сводка"),
            json!({"unit": "chars", "max": CLAUDE_MAX_CHARS - 6 - 2})
        );
        let fit = "я".repeat(CODEX_MAX_BYTES / 2);
        assert_eq!(overflow(&fit, Agent::Codex, Parts::default()), None);
        assert!(overflow(&format!("{fit}я"), Agent::Codex, Parts::default()).is_some());
        // текст в пределе — `render` его не режет
        let s = Output::context("SessionStart", &fit).render(Agent::Codex);
        assert!(!s.contains("обрезаны"), "{s}");
    }

    /// M8.10 §17.3: строка страховочной обрезки называет части вывода — сервер, строки клиента,
    /// сводку (у Claude Code — символы); текст в пределе — `None`.
    #[test]
    fn overflow_names_parts() {
        let parts = Parts {
            server: 7000,
            client: 600,
            tail: 105,
        };
        let text = "x".repeat(7705);
        assert_eq!(
            overflow(&text, Agent::Codex, parts).as_deref(),
            Some(
                "вывод хука обрезан клиентом: 7705 > 7500 байт (сервер 7000, строки клиента 600, \
                 сводка 105)"
            )
        );
        assert_eq!(overflow(&text, Agent::Claude, parts), None);
        let text = "я".repeat(CLAUDE_MAX_CHARS + 1);
        assert_eq!(
            overflow(&text, Agent::Claude, parts).as_deref(),
            Some(
                "вывод хука обрезан клиентом: 9001 > 9000 символов (сервер 7000, строки клиента \
                 600, сводка 105)"
            )
        );
        // хвост пробелов не считается
        assert_eq!(
            overflow(&format!("{}\n\n", "x".repeat(7500)), Agent::Codex, parts),
            None
        );
    }

    /// M8.10 §17.3: [`with_tail_within`] укладывает текст и сводку в заданный предел (меньше
    /// канала), сводка целая; [`with_tail`] — в пределе канала.
    #[test]
    fn with_tail_within_room() {
        let head = format!("{}\n{}", "a".repeat(60), "b".repeat(60));
        let t = with_tail_within(&head, "сводка", 100, Agent::Codex);
        assert!(t.len() <= 100, "{}", t.len());
        assert!(t.ends_with("\n\nсводка") && t.contains(CUT_MARK), "{t}");
        assert_eq!(with_tail_within("abc", "", 100, Agent::Codex), "abc");
        assert_eq!(
            with_tail(&head, "сводка", Agent::Codex),
            format!("{head}\n\nсводка")
        );
    }

    /// M8: Kimi Code — контекст простым текстом (не JSON: формат Claude Kimi выбрасывает), блок
    /// `Stop` — `permissionDecision: deny` с причиной; предел — байты, как у Codex.
    #[test]
    fn render_kimi_plain_text_and_deny() {
        let s = Output::context("UserPromptSubmit", "ZeroAIMemory: a\nb\n").render(Agent::Kimi);
        assert_eq!(s, "ZeroAIMemory: a\nb\n");
        assert!(serde_json::from_str::<serde_json::Value>(&s).is_err());
        let b = Output::Block { reason: "r".into() }.render(Agent::Kimi);
        let v: serde_json::Value = serde_json::from_str(&b).unwrap();
        assert_eq!(
            v,
            json!({"hookSpecificOutput": {"permissionDecision": "deny",
                                          "permissionDecisionReason": "r"}})
        );
        let long = "я".repeat(KIMI_MAX_BYTES);
        let s = Output::context("UserPromptSubmit", &long).render(Agent::Kimi);
        assert!(
            s.len() <= KIMI_MAX_BYTES + 1 && s.contains("обрезаны"),
            "{}",
            s.len()
        );
        assert_eq!(
            output_limit(Agent::Kimi, ""),
            json!({"unit": "bytes", "max": KIMI_MAX_BYTES})
        );
        assert_eq!(
            output_limit_kept(Agent::Kimi, "", 1500),
            json!({"unit": "bytes", "max": KIMI_MAX_BYTES - 1500})
        );
        assert_eq!(Output::Empty.render(Agent::Kimi), "");
        assert_eq!(limit_within("строка\nдлинная строка", 3, Agent::Kimi), "");
    }

    /// M8.5: инструкция сводки `PreCompact` — простой текст (не JSON); строка человеку — у Claude
    /// Code `systemMessage` рядом с контекстом, у Codex и Kimi — только контекст.
    #[test]
    fn render_plain_and_note() {
        let p = Output::plain("Сводка короткая.\n");
        assert_eq!(p.render(Agent::Claude), "Сводка короткая.\n");
        assert!(serde_json::from_str::<serde_json::Value>(&p.render(Agent::Claude)).is_err());
        assert_eq!(Output::plain("  "), Output::Empty);
        let n = Output::ContextNote {
            event: "UserPromptSubmit".into(),
            text: "подсказка\nZeroAIMemory: контекст".into(),
            note: "ZeroAIMemory: контекст".into(),
        };
        let v: serde_json::Value = serde_json::from_str(&n.render(Agent::Claude)).unwrap();
        assert_eq!(v["systemMessage"], "ZeroAIMemory: контекст");
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "подсказка\nZeroAIMemory: контекст"
        );
        let v: serde_json::Value = serde_json::from_str(&n.render(Agent::Codex)).unwrap();
        assert!(v.get("systemMessage").is_none(), "{v}");
        assert_eq!(n.render(Agent::Kimi), "подсказка\nZeroAIMemory: контекст\n");
        assert_eq!(n.context_text(), Some("подсказка\nZeroAIMemory: контекст"));
    }

    /// Решение контроллера M9.1 (заметка контрольной группе): у Claude Code — только
    /// `systemMessage`, без `hookSpecificOutput`; у Codex и Kimi Code — пустой вывод.
    #[test]
    fn render_note_only() {
        let out = Output::Note {
            note: "Посредник памяти не запустился".into(),
        };
        let s = out.render(Agent::Claude);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            v,
            json!({"systemMessage": "Посредник памяти не запустился"})
        );
        assert_eq!(out.render(Agent::Codex), "");
        assert_eq!(out.render(Agent::Kimi), "");
        assert_eq!(out.context_text(), None);
    }

    /// M8.10 §4.3: Kimi ≥ порога — замена результата инструмента `updatedToolOutput` (без
    /// обрезки) и дайджест полем `additionalContext` JSON (с пределом); вывод — одна строка JSON.
    #[test]
    fn render_kimi_inject_shapes() {
        // порядок ключей не важен (`preserve_order` serde_json — по графу сборки): сверка значения
        let one_line = |s: &str| -> serde_json::Value {
            assert!(s.ends_with('\n') && s.matches('\n').count() == 1, "{s:?}");
            serde_json::from_str(s).unwrap()
        };
        let text = "a.rs\n\"b\"\n\nZeroAIMemory: x i:01J";
        let t = Output::ToolResult { text: text.into() };
        assert_eq!(
            one_line(&t.render(Agent::Kimi)),
            json!({"hookSpecificOutput": {"hookEventName": "PostToolUse",
                                          "updatedToolOutput": text}})
        );
        let j = Output::json_context("SessionStart", "## Дайджест\nстрока\n");
        assert_eq!(
            one_line(&j.render(Agent::Kimi)),
            json!({"hookSpecificOutput": {"hookEventName": "SessionStart",
                                          "additionalContext": "## Дайджест\nстрока"}})
        );
        assert_eq!(j.context_text(), None);
        assert_eq!(Output::json_context("SessionStart", " \n"), Output::Empty);
        let long = "я".repeat(KIMI_MAX_BYTES);
        let v: serde_json::Value =
            serde_json::from_str(&Output::json_context("SessionStart", &long).render(Agent::Kimi))
                .unwrap();
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.len() <= KIMI_MAX_BYTES && ctx.contains("обрезаны"));
    }

    #[test]
    fn render_shapes() {
        assert_eq!(Output::context("X", "  \n").render(Agent::Claude), "");
        let s = Output::context("PreToolUse", "ZeroAIMemory: a").render(Agent::Codex);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "ZeroAIMemory: a"
        );
        let b = Output::Block { reason: "r".into() }.render(Agent::Claude);
        let v: serde_json::Value = serde_json::from_str(&b).unwrap();
        assert_eq!(
            (v["decision"].as_str(), v["reason"].as_str()),
            (Some("block"), Some("r"))
        );
    }

    #[test]
    fn limits_per_agent() {
        let line = "ZeroAIMemory: строка подсказки — i:01J\n";
        let long = line.repeat(1000);
        let c = limit(&long, Agent::Claude);
        assert!(c.chars().count() <= CLAUDE_MAX_CHARS);
        assert!(c.ends_with(CUT_MARK));
        assert!(c.trim_end_matches(CUT_MARK).ends_with("i:01J"));
        let x = limit(&long, Agent::Codex);
        assert!(x.len() <= CODEX_MAX_BYTES);
        assert!(x.len() > CODEX_MAX_BYTES - line.len() * 2);
        assert_eq!(limit("коротко", Agent::Codex), "коротко");
    }

    #[test]
    fn tail_survives_limit() {
        let line = "ZeroAIMemory: строка подсказки — i:01J\n";
        let long = line.repeat(1000);
        let tail = "ZeroAIMemory: До сжатия в этой сессии: записей в память: 1";
        for agent in [Agent::Claude, Agent::Codex] {
            let t = with_tail(&long, tail, agent);
            assert!(size(&t, agent) <= max_of(agent), "{agent:?}");
            assert!(t.ends_with(&format!("{CUT_MARK}\n\n{tail}")), "{agent:?}");
            assert_eq!(limit(&t, agent), t, "повторный предел ничего не режет");
        }
        assert_eq!(
            with_tail("сервер", tail, Agent::Claude),
            format!("сервер\n\n{tail}")
        );
        assert_eq!(with_tail("  ", tail, Agent::Claude), tail);
        assert_eq!(with_tail("сервер\n", "", Agent::Claude), "сервер");
    }

    /// Правка рецензии T12 (Minor 2): паника действия «после вывода» перехватывается — вывод
    /// записан (`true`), следующее действие выполнено, текст паники — в `on_panic`.
    #[test]
    fn emitted_panic_caught() {
        use std::cell::Cell;
        use std::rc::Rc;
        let ran = Rc::new(Cell::new(false));
        let r = ran.clone();
        on_emitted(|| panic!("сбой отметки"));
        on_emitted(move || r.set(true));
        let mut out = Vec::new();
        let mut msgs: Vec<String> = Vec::new();
        assert!(emit_to(&mut out, "вывод\n", |m| msgs.push(m.to_string())));
        assert_eq!(out, "вывод\n".as_bytes());
        assert_eq!(msgs, ["сбой отметки"]);
        assert!(ran.get());
    }
}
