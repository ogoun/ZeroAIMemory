//! Дельта истории запроса агента (M9.1 §7.5): запрос несёт всю историю, а записать нужно только
//! новое.
//!
//! - [`history_items`] — элементы истории тела запроса и канонический JSON каждого:
//!   - Claude Code — `messages`: у пользователя текст блоков `text` — [`Item::User`], блоки
//!     `tool_result` — [`Item::ToolResult`] по `tool_use_id`;
//!   - Codex — `input`: `message` с `role: "user"`, `function_call_output` и
//!     `custom_tool_call_output` по `call_id`. Текст пользователя — без частей-вставок Codex
//!     целиком (`<environment_context>`, блок `AGENTS.md`, `<turn_aborted>`,
//!     `<subagent_notification>`, сводка сжатия и др.) **[решение контроллера M9.1]**; правило —
//!     самого Codex, единое со снимком сессии ([`user_text`]): упоминание метки внутри текста
//!     человека остаётся. Сообщение из одних вставок — [`Item::Other`];
//!   - Kimi Code — `messages`: `role: "user"`, `role: "tool"` по `tool_call_id`.
//! - **Директивы Claude Code** `{role: "system", content: []}` (смена уровня рассуждений,
//!   i:01M9864VFVEH9RXPN0S4RNSA3C, п. 5) — не элементы истории. Бриф пропускает хвостовые; здесь
//!   пропускаются все **[решение исполнителя M9.1]**: директива допустима в любом месте, и
//!   агент может убрать её из следующего запроса — тогда учтённая директива сдвинула бы префикс.
//! - Текст пользователя только из блоков `<system-reminder>…</system-reminder>` — вставка агента,
//!   а не запрос: [`Item::Other`] **[решение исполнителя M9.1]**. Так последнее [`Item::User`] —
//!   всегда запрос человека.
//! - **Канонический JSON** — ключи объектов по порядку, без `cache_control`
//!   **[решение исполнителя M9.1]**: Claude Code переносит метки кэша на последние сообщения в
//!   каждом запросе, и с ними префикс расходился бы на каждом шаге. Ключ со значением `null` —
//!   как отсутствующий (поправка 0.0.37-m9.1.1, i:01M9DAB8N1EZQTZ20RPKQ2PZGE): Codex после
//!   `codex exec resume` восстанавливает элемент `reasoning` из журнала с лишним
//!   `"content": null`, и без этого каждый ход давал ложный `reset`.
//! - [`delta`] — новое после сохранённого числа элементов ветки; префикс — первые 16 hex-символов
//!   blake3 канонических элементов (каждый — длина и байты). Префикс не совпал (сжатие клиентом,
//!   `/rewind`, `/resume` на другой машине, очистка старых результатов Claude Code) — `reset`,
//!   последнее [`Item::User`] и все [`Item::ToolResult`] истории **[решение контроллера M9.1]**:
//!   результаты вызовов текущего шага при сбросе не теряются, шаг сопоставляет их по id с
//!   ожидающими вызовами.
//! - [`branch_key`] — ветка сессии **[решение контроллера M9.1]**.
use serde_json::Value;

use crate::cmd::hook::Agent;
use crate::cmd::hook::snapshot::codex::user_text;

/// Ключ главной ветки сессии.
pub const MAIN_BRANCH: &str = "main";
/// Начало и конец вставки системного напоминания.
const REMINDER_OPEN: &str = "<system-reminder>";
const REMINDER_CLOSE: &str = "</system-reminder>";
/// Начало и конец вывода внешнего хука.
const HOOK_OPEN: &str = "<hook_result";
const HOOK_CLOSE: &str = "</hook_result>";

/// Элемент истории запроса.
#[derive(Clone, PartialEq, Eq)]
pub enum Item {
    /// Запрос пользователя — текст как пришёл (со вставками агента; у Codex — без вставок Codex).
    User(String),
    /// Результат вызова инструмента по id вызова.
    ToolResult {
        id: String,
        text: String,
        is_error: bool,
    },
    /// Реплика или вызов модели.
    Assistant,
    /// Прочее: системные и служебные сообщения, вставки агента, элементы сжатия.
    Other,
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Item::User(text) => f
                .debug_struct("User")
                .field("text_bytes", &text.len())
                .finish(),
            Item::ToolResult { id, text, is_error } => f
                .debug_struct("ToolResult")
                .field("id", id)
                .field("text_bytes", &text.len())
                .field("is_error", is_error)
                .finish(),
            Item::Assistant => f.write_str("Assistant"),
            Item::Other => f.write_str("Other"),
        }
    }
}

/// Сохранённое состояние ветки: число элементов истории и хеш их префикса.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BranchState {
    /// Элементов истории в последнем запросе ветки.
    pub count: usize,
    /// Первые 16 hex-символов blake3 канонических элементов (модуль).
    pub prefix: String,
}

/// Новое в истории запроса.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delta {
    /// Новые элементы; при `reset` — последнее [`Item::User`] и все [`Item::ToolResult`] истории
    /// по порядку.
    pub new: Vec<Item>,
    /// Префикс истории не совпал с сохранённым: клиент её переписал.
    pub reset: bool,
    /// Состояние ветки после запроса.
    pub next: BranchState,
}

/// Текст без блоков `<system-reminder>…</system-reminder>` и `<hook_result…>…</hook_result>` и
/// пробелов по краям. Открывающий тег без закрывающего остаётся как есть: это текст пользователя.
pub fn strip_reminders(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        let system = rest
            .find(REMINDER_OPEN)
            .map(|i| (i, i + REMINDER_OPEN.len(), REMINDER_CLOSE));
        let hook = rest
            .find(HOOK_OPEN)
            .and_then(|i| rest[i..].find('>').map(|end| (i, i + end + 1, HOOK_CLOSE)));
        let Some((start, content, close)) = [system, hook]
            .into_iter()
            .flatten()
            .min_by_key(|(start, _, _)| *start)
        else {
            break;
        };
        let Some(end) = rest[content..].find(close) else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[content + end + close.len()..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Значение `v` как JSON в `out`.
fn put_json<T: serde::Serialize + ?Sized>(v: &T, out: &mut Vec<u8>) {
    // запись в Vec не отказывает, а строки и числа сериализуются всегда
    let _ = serde_json::to_writer(&mut *out, v);
}

/// Канонический JSON `v` в `out` (модуль): ключи по порядку, без `cache_control` и без ключей
/// со значением `null`.
fn put_canon(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(&String, &Value)> = m
                .iter()
                .filter(|(k, v)| *k != "cache_control" && !v.is_null())
                .collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push(b'{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                put_json(k.as_str(), out);
                out.push(b':');
                put_canon(v, out);
            }
            out.push(b'}');
        }
        Value::Array(a) => put_seq(a.iter(), out),
        other => put_json(other, out),
    }
}

/// Канонический JSON массива из `items`.
fn put_seq<'a>(items: impl Iterator<Item = &'a Value>, out: &mut Vec<u8>) {
    out.push(b'[');
    for (i, v) in items.enumerate() {
        if i > 0 {
            out.push(b',');
        }
        put_canon(v, out);
    }
    out.push(b']');
}

/// Канонический JSON `v`.
fn canon(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    put_canon(v, &mut out);
    out
}

/// Текст содержимого: строка — как есть; массив частей — строки `text` частей через перевод
/// строки (картинки и прочие части без текста пропускаются).
fn parts_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Текст пользователя: запрос или, если в нём только вставки агента, — прочее (модуль).
fn user_or_other(text: String) -> Item {
    if strip_reminders(&text).is_empty() {
        Item::Other
    } else {
        Item::User(text)
    }
}

/// Сообщение пользователя Codex с содержимым `content` (строка — одна часть, массив — части с
/// `text`): части-вставки Codex сняты целиком ([`user_text`] снимка сессии); из одних вставок —
/// прочее **[решение контроллера M9.1]**.
fn codex_user(content: Option<&Value>) -> Item {
    let parts: Vec<&str> = match content {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    user_or_other(user_text(parts))
}

/// Строковое поле `key` элемента.
fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Элементы истории тела запроса `body` агента `agent` по порядку и канонический JSON каждого
/// (модуль). Нет истории или тело не той формы — пусто.
pub fn history_items(agent: Agent, body: &Value) -> Vec<(Item, Vec<u8>)> {
    match agent {
        Agent::Claude => claude_items(body.get("messages")),
        Agent::Codex => codex_items(body.get("input")),
        Agent::Kimi => kimi_items(body.get("messages")),
    }
}

/// Директива Claude Code `{role: "system", content: []}` (модуль).
fn is_directive(m: &Value) -> bool {
    m.get("role").and_then(Value::as_str) == Some("system")
        && match m.get("content") {
            None | Some(Value::Null) => true,
            Some(Value::Array(a)) => a.is_empty(),
            Some(_) => false,
        }
}

/// Claude Code (Anthropic Messages): сообщение пользователя с массивом блоков — элементы
/// `tool_result` по порядку, затем остальные блоки одним элементом (текст блоков `text`).
fn claude_items(messages: Option<&Value>) -> Vec<(Item, Vec<u8>)> {
    let mut items = Vec::new();
    for m in messages.and_then(Value::as_array).into_iter().flatten() {
        if is_directive(m) {
            continue;
        }
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        match (role, m.get("content")) {
            ("user", Some(Value::Array(blocks))) => {
                let mut rest = Vec::new();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let item = Item::ToolResult {
                            id: str_field(b, "tool_use_id"),
                            text: parts_text(b.get("content")),
                            is_error: b.get("is_error").and_then(Value::as_bool) == Some(true),
                        };
                        items.push((item, canon(b)));
                    } else {
                        rest.push(b);
                    }
                }
                if !rest.is_empty() {
                    let text = rest
                        .iter()
                        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                        .filter_map(|b| b.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let mut c = Vec::new();
                    put_seq(rest.into_iter(), &mut c);
                    items.push((user_or_other(text), c));
                }
            }
            ("user", Some(Value::String(s))) => items.push((user_or_other(s.clone()), canon(m))),
            ("assistant", _) => items.push((Item::Assistant, canon(m))),
            _ => items.push((Item::Other, canon(m))),
        }
    }
    items
}

/// Текст результата Codex: строка; массив частей — их `text`; объект — его `content`, иначе
/// канонический JSON.
fn codex_output(v: Option<&Value>) -> String {
    match v {
        Some(obj @ Value::Object(o)) => match o.get("content") {
            Some(c @ (Value::String(_) | Value::Array(_))) => parts_text(Some(c)),
            _ => String::from_utf8_lossy(&canon(obj)).into_owned(),
        },
        other => parts_text(other),
    }
}

/// Codex (OpenAI Responses): `input` — массив элементов или строка запроса.
fn codex_items(input: Option<&Value>) -> Vec<(Item, Vec<u8>)> {
    let arr = match input {
        Some(Value::String(s)) => {
            let v = Value::String(s.clone());
            return vec![(codex_user(Some(&v)), canon(&v))];
        }
        Some(Value::Array(a)) => a.as_slice(),
        _ => return Vec::new(),
    };
    arr.iter()
        .map(|it| {
            let kind = it.get("type").and_then(Value::as_str);
            let role = it.get("role").and_then(Value::as_str);
            let item = match (kind, role) {
                (Some("message") | None, Some("user")) => codex_user(it.get("content")),
                (Some("message") | None, Some("assistant")) => Item::Assistant,
                (Some("function_call_output" | "custom_tool_call_output"), _) => Item::ToolResult {
                    id: str_field(it, "call_id"),
                    text: codex_output(it.get("output")),
                    is_error: false,
                },
                (
                    Some("function_call" | "custom_tool_call" | "local_shell_call" | "reasoning"),
                    _,
                ) => Item::Assistant,
                _ => Item::Other,
            };
            (item, canon(it))
        })
        .collect()
}

/// Kimi Code (Chat Completions): `messages`.
fn kimi_items(messages: Option<&Value>) -> Vec<(Item, Vec<u8>)> {
    messages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            let item = match m.get("role").and_then(Value::as_str) {
                Some("user") => user_or_other(parts_text(m.get("content"))),
                Some("assistant") => Item::Assistant,
                Some("tool") => Item::ToolResult {
                    id: str_field(m, "tool_call_id"),
                    text: parts_text(m.get("content")),
                    is_error: false,
                },
                _ => Item::Other,
            };
            (item, canon(m))
        })
        .collect()
}

/// Первые 16 hex-символов хеша.
fn prefix_hex(h: &blake3::Hasher) -> String {
    h.finalize().to_hex()[..16].to_string()
}

/// Новое в истории `items` относительно сохранённого состояния ветки `prev` (модуль). Нет
/// состояния — новое всё; префикс совпал — элементы после `prev.count`; иначе `reset`, последнее
/// [`Item::User`] и все [`Item::ToolResult`] **[решение контроллера M9.1]**.
pub fn delta(prev: Option<&BranchState>, items: &[(Item, Vec<u8>)]) -> Delta {
    let mut h = blake3::Hasher::new();
    let mut at_prev = None;
    for (i, (_, c)) in items.iter().enumerate() {
        if prev.is_some_and(|p| p.count == i) {
            at_prev = Some(prefix_hex(&h));
        }
        h.update(&(c.len() as u64).to_le_bytes());
        h.update(c);
    }
    let prefix = prefix_hex(&h);
    if prev.is_some_and(|p| p.count == items.len()) {
        at_prev = Some(prefix.clone());
    }
    let next = BranchState {
        count: items.len(),
        prefix,
    };
    let tail = |from: usize| items[from..].iter().map(|(i, _)| i.clone()).collect();
    match prev {
        None => Delta {
            new: tail(0),
            reset: false,
            next,
        },
        Some(p) if at_prev.as_deref() == Some(p.prefix.as_str()) => Delta {
            new: tail(p.count),
            reset: false,
            next,
        },
        Some(_) => {
            let last_user = items.iter().rposition(|(i, _)| matches!(i, Item::User(_)));
            Delta {
                new: items
                    .iter()
                    .enumerate()
                    .filter(|(n, (i, _))| {
                        Some(*n) == last_user || matches!(i, Item::ToolResult { .. })
                    })
                    .map(|(_, (i, _))| i.clone())
                    .collect(),
                reset: true,
                next,
            }
        }
    }
}

/// Ключ ветки сессии **[решение контроллера M9.1]** (перенос из рецензии задачи 4):
/// - главная ветка (`sub_id` нет) — [`MAIN_BRANCH`];
/// - ветка субагента — `<sub_id>:<hex8>`, `hex8` — первые 8 hex-символов blake3 канонического
///   первого элемента истории: у Kimi Code `sub_id` — роль, а не id агента, и без добавки два
///   параллельных субагента слились бы в одну ветку со сбросом истории на каждом чередовании
///   (i:01M98S1Z6REG3B1Z7P7HMCDVC2). У Claude Code `sub_id` уникален; текущий Codex даёт его
///   `thread-id` в `sub_id`. Для старого Codex без `thread-id` хеш первого сообщения остаётся
///   запасным правилом и не различает две одинаковые задачи — такой протокол не даёт другого ключа.
///
/// Первый элемент — первый [`Item::User`] (задание субагента), без него — первый элемент
/// **[решение исполнителя M9.1]**: в Chat Completions первым идёт системное сообщение, общее у
/// субагентов одной роли.
pub fn branch_key(sub_id: Option<&str>, items: &[(Item, Vec<u8>)]) -> String {
    let Some(sub) = sub_id else {
        return MAIN_BRANCH.to_string();
    };
    let first = items
        .iter()
        .find(|(i, _)| matches!(i, Item::User(_)))
        .or(items.first())
        .map_or(&[][..], |(_, c)| c.as_slice());
    format!("{sub}:{}", &blake3::hash(first).to_hex()[..8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Тело Codex: запросы пользователя `texts` по порядку.
    fn codex_body(texts: &[&str]) -> Value {
        let input: Vec<Value> = texts
            .iter()
            .map(|t| {
                json!({"type": "message", "role": "user",
                       "content": [{"type": "input_text", "text": t}]})
            })
            .collect();
        json!({"model": "gpt-x", "input": input})
    }

    /// §7.5: 3 элемента, затем те же 3 и ещё 2 — новое — 2 последних, без сброса; состояние
    /// ветки — 5 элементов; повтор того же запроса — нового нет.
    #[test]
    fn delta_append() {
        let first = history_items(Agent::Codex, &codex_body(&["a", "b", "c"]));
        assert_eq!(first.len(), 3);
        let d1 = delta(None, &first);
        assert_eq!(d1.new.len(), 3);
        assert!(!d1.reset);
        assert_eq!(d1.next.count, 3);
        assert_eq!(d1.next.prefix.len(), 16);
        let second = history_items(Agent::Codex, &codex_body(&["a", "b", "c", "d", "e"]));
        let d2 = delta(Some(&d1.next), &second);
        assert!(!d2.reset);
        assert_eq!(
            d2.new,
            vec![Item::User("d".to_string()), Item::User("e".to_string())]
        );
        assert_eq!(d2.next.count, 5);
        let again = delta(Some(&d2.next), &second);
        assert!(again.new.is_empty() && !again.reset);
        assert_eq!(again.next, d2.next);
    }

    /// Д2 живой проверки 2026-12-09 (i:01M9DAB8N1EZQTZ20RPKQ2PZGE): после `codex exec resume`
    /// элемент `reasoning` приходит с лишним `"content": null` — та же каноническая форма, ход
    /// дописывается без `reset`. `null` внутри массива остаётся: он задаёт позицию.
    #[test]
    fn codex_resume_null_content_no_reset() {
        let reasoning = json!({"type": "reasoning", "id": "rs_fx_1", "summary": [],
                               "encrypted_content": "gAAAA-fx"});
        let mut first = codex_body(&["a"]);
        first["input"]
            .as_array_mut()
            .unwrap()
            .push(reasoning.clone());
        let st = delta(None, &history_items(Agent::Codex, &first)).next;
        let mut resumed = codex_body(&["a"]);
        let mut restored = reasoning;
        restored["content"] = Value::Null;
        resumed["input"].as_array_mut().unwrap().push(restored);
        resumed["input"].as_array_mut().unwrap().extend(
            codex_body(&["b"])["input"]
                .as_array()
                .unwrap()
                .iter()
                .cloned(),
        );
        let d = delta(Some(&st), &history_items(Agent::Codex, &resumed));
        assert!(!d.reset);
        assert_eq!(d.new, vec![Item::User("b".to_string())]);
        assert_eq!(canon(&json!({"a": null, "b": 1})), canon(&json!({"b": 1})));
        assert_ne!(canon(&json!([null, 1])), canon(&json!([1])));
    }

    /// §7.5: первый элемент изменён (сжатие клиентом, `/rewind`) — `reset`, новое — последний
    /// запрос пользователя и результаты вызовов (решение контроллера M9.1, раунд 1); история
    /// короче сохранённой — тоже `reset`.
    #[test]
    fn delta_reset_on_prefix_change() {
        let before = history_items(Agent::Codex, &codex_body(&["a", "b", "c"]));
        let st = delta(None, &before).next;
        let mut changed = codex_body(&["A", "b", "c"]);
        let extra = json!({"type": "function_call_output", "call_id": "call_fx_1",
                           "output": "ok"});
        changed["input"].as_array_mut().unwrap().push(extra);
        let after = history_items(Agent::Codex, &changed);
        let d = delta(Some(&st), &after);
        assert!(d.reset);
        assert_eq!(
            d.new,
            vec![
                Item::User("c".to_string()),
                Item::ToolResult {
                    id: "call_fx_1".to_string(),
                    text: "ok".to_string(),
                    is_error: false,
                },
            ]
        );
        assert_eq!(d.next.count, 4);
        let shorter = history_items(Agent::Codex, &codex_body(&["a", "b"]));
        let d = delta(Some(&st), &shorter);
        assert!(d.reset);
        assert_eq!(d.new, vec![Item::User("b".to_string())]);
    }

    /// §7.5, i:01M9864VFVEH9RXPN0S4RNSA3C п. 5: хвостовая директива `{role:"system",
    /// content:[]}` — не запрос и не элемент: последний [`Item::User`] — запрос человека, а
    /// следующий запрос без директивы (или с ней посреди истории) продолжает ветку без сброса.
    #[test]
    fn claude_trailing_system_skipped() {
        let body = json!({"messages": [
            {"role": "user", "content": "первый вопрос"},
            {"role": "assistant", "content": [{"type": "text", "text": "ответ"}]},
            {"role": "user", "content": [{"type": "text", "text": "второй вопрос"}]},
            {"role": "system", "content": [], "output_config": {"effort": "high"}}
        ]});
        let items = history_items(Agent::Claude, &body);
        assert_eq!(items.len(), 3, "директива — не элемент");
        assert_eq!(items[2].0, Item::User("второй вопрос".to_string()));
        let st = delta(None, &items).next;
        let mut next = body.clone();
        let msgs = next["messages"].as_array_mut().unwrap();
        msgs.push(json!({"role": "assistant", "content": [{"type": "text", "text": "ок"}]}));
        msgs.push(json!({"role": "user", "content": "третий вопрос"}));
        let d = delta(Some(&st), &history_items(Agent::Claude, &next));
        assert!(!d.reset);
        assert_eq!(d.new.last(), Some(&Item::User("третий вопрос".to_string())));
        let mut without = next.clone();
        without["messages"].as_array_mut().unwrap().remove(3);
        let d = delta(Some(&st), &history_items(Agent::Claude, &without));
        assert!(!d.reset, "директива убрана из истории — ветка та же");
    }

    /// Claude Code: `tool_result` — элемент по `tool_use_id` с текстом и признаком ошибки;
    /// текст только из `<system-reminder>` — прочее; метки `cache_control` не меняют префикс.
    #[test]
    fn claude_tool_results_and_cache_marks() {
        let body = json!({"messages": [
            {"role": "user", "content": [
                {"type": "text", "text": "<system-reminder>контекст</system-reminder>"},
                {"type": "text", "text": "сделай", "cache_control": {"type": "ephemeral"}}
            ]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_fx_1",
                                               "name": "Read", "input": {}}]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_fx_1", "is_error": true,
                 "content": [{"type": "text", "text": "нет файла"}]},
                {"type": "text", "text": "<system-reminder>todo</system-reminder>"}
            ]}
        ]});
        let items = history_items(Agent::Claude, &body);
        let kinds: Vec<&Item> = items.iter().map(|(i, _)| i).collect();
        assert_eq!(
            kinds,
            vec![
                &Item::User("<system-reminder>контекст</system-reminder>\nсделай".to_string()),
                &Item::Assistant,
                &Item::ToolResult {
                    id: "toolu_fx_1".to_string(),
                    text: "нет файла".to_string(),
                    is_error: true
                },
                &Item::Other,
            ]
        );
        let st = delta(None, &items).next;
        let mut moved = body.clone();
        moved["messages"][0]["content"][1]
            .as_object_mut()
            .unwrap()
            .remove("cache_control");
        moved["messages"][2]["content"][1]["cache_control"] = json!({"type": "ephemeral"});
        let d = delta(Some(&st), &history_items(Agent::Claude, &moved));
        assert!(!d.reset && d.new.is_empty());
    }

    /// Kimi Code: `role: "tool"` — результат по `tool_call_id`; системное сообщение — прочее.
    /// Ветка субагента — роль и хеш первого запроса пользователя: разные задания — разные ветки,
    /// одно задание — одна ветка на всю жизнь субагента; главная ветка — `main`.
    #[test]
    fn kimi_items_and_branch_key() {
        let body = |task: &str, more: bool| {
            let mut m = vec![
                json!({"role": "system", "content": "ты субагент"}),
                json!({"role": "user", "content": task}),
            ];
            if more {
                m.push(json!({"role": "assistant", "content": "",
                              "tool_calls": [{"id": "call_fx_9"}]}));
                m.push(json!({"role": "tool", "tool_call_id": "call_fx_9",
                              "content": [{"type": "text", "text": "готово"}]}));
            }
            json!({"messages": m})
        };
        let a1 = history_items(Agent::Kimi, &body("задание A", false));
        let a2 = history_items(Agent::Kimi, &body("задание A", true));
        let b1 = history_items(Agent::Kimi, &body("задание B", false));
        assert_eq!(a1[0].0, Item::Other);
        assert_eq!(
            a2[3].0,
            Item::ToolResult {
                id: "call_fx_9".to_string(),
                text: "готово".to_string(),
                is_error: false
            }
        );
        let ka = branch_key(Some("subagent"), &a1);
        assert!(
            ka.starts_with("subagent:") && ka.len() == "subagent:".len() + 8,
            "{ka}"
        );
        assert_eq!(ka, branch_key(Some("subagent"), &a2));
        assert_ne!(ka, branch_key(Some("subagent"), &b1));
        assert_eq!(branch_key(None, &a1), MAIN_BRANCH);
    }

    /// Решение контроллера M9.1 (раунд исправлений 2): вставка Codex — часть целиком, по правилу
    /// самого Codex. Текст человека, где метка вставки лишь упомянута (незакрытый `<skill>`,
    /// `<skill …>` с атрибутами, «# AGENTS.md instructions» и начало сводки сжатия посреди
    /// текста), — [`Item::User`] полностью; часть-вставка рядом снимается целиком, строка `input`
    /// — одна часть.
    #[test]
    fn codex_user_text_mentioning_tags_kept() {
        let kept = [
            "Вопрос про <skill>: как его закрыть?",
            "пример: <skill level=\"3\">Rust</skill> — что не так?",
            "Смотри раздел\n# AGENTS.md instructions for /srv\nв документации",
            "Начни так: Another language model started to solve this problem — фраза Codex",
        ];
        let body = codex_body(&kept);
        let items: Vec<Item> = history_items(Agent::Codex, &body)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        let want: Vec<Item> = kept.iter().map(|t| Item::User(t.to_string())).collect();
        assert_eq!(items, want);
        let env = "<environment_context>\n  <cwd>/srv</cwd>\n</environment_context>";
        let mixed = json!({"input": [{"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": env},
            {"type": "input_text", "text": kept[2]},
        ]}]});
        let (item, _) = history_items(Agent::Codex, &mixed).remove(0);
        assert_eq!(item, Item::User(kept[2].to_string()));
        let (item, _) = history_items(Agent::Codex, &json!({"input": kept[0]})).remove(0);
        assert_eq!(item, Item::User(kept[0].to_string()));
        let (item, _) = history_items(Agent::Codex, &json!({"input": env})).remove(0);
        assert_eq!(item, Item::Other);
    }

    /// Вставки: блоки напоминаний и вывода хуков убираются, незакрытый тег остаётся текстом.
    #[test]
    fn reminders_stripped() {
        let s = "<system-reminder>a</system-reminder>\n вопрос \n<system-reminder>b\n\
                 </system-reminder>";
        assert_eq!(strip_reminders(s), "вопрос");
        assert_eq!(
            strip_reminders("текст <system-reminder> без конца"),
            "текст <system-reminder> без конца"
        );
        assert_eq!(
            strip_reminders("<system-reminder>x</system-reminder>  "),
            ""
        );
        assert_eq!(
            strip_reminders(
                "запрос\n<hook_result hook_event=\"UserPromptSubmit\">секрет хука</hook_result>\nдальше"
            ),
            "запрос\n\nдальше"
        );
    }

    /// Отладочная печать истории не раскрывает запросы и результаты инструментов.
    #[test]
    fn debug_hides_history_text() {
        let delta = Delta {
            new: vec![
                Item::User("запрос-секрет".into()),
                Item::ToolResult {
                    id: "call-1".into(),
                    text: "результат-секрет".into(),
                    is_error: false,
                },
            ],
            ..Delta::default()
        };
        let text = format!("{delta:?}");
        assert!(!text.contains("запрос-секрет"), "{text}");
        assert!(!text.contains("результат-секрет"), "{text}");
        assert!(text.contains("text_bytes"), "{text}");
    }
}
