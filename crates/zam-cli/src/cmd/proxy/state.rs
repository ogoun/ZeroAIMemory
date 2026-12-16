//! Состояние сессии посредника на диске `~/.zeroaimemory/proxy/sessions/<hex16>.json`
//! (M9.1 §7.5, §10.3, §11): номер шага, ветки истории, вызовы без результата, ход, режим, счётчик
//! сжатий хода и эпоху сформированного контекста.
//!
//! - Формат — с полем `v` ([`STATE_V`]). Нет файла, он больше [`STATE_MAX`], не разбирается или
//!   другой версии — новое состояние: посредник работает дальше, сессия начинается заново.
//!   Сброс файла, который есть, — строка в журнал с `hex16` и причиной (решение контроллера
//!   M9.1). Незнакомые поля пропускаются, недостающие — по умолчанию.
//! - Запись — атомарно: временный файл рядом (права — только владелец) и
//!   [`zam_core::fsx::rename_over`].
//! - В файле нет текстов запросов: аргументы вызовов без результата ([`PendingCall`]) уже
//!   замаскированы и обрезаны ([`super::step`]).
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zam_core::proxy::ProxyMode;

use super::history::BranchState;
pub(super) mod evidence;
use super::log::log;
use super::paths::ProxyPaths;
use crate::cmd::hook::cache::private_options;

/// Версия формата состояния сессии.
pub const STATE_V: u32 = 1;
/// Предел читаемого файла состояния, байт **[решение исполнителя M9.1]**.
const STATE_MAX: u64 = 4 * 1024 * 1024;

/// Вызов инструмента из ответа модели, результата которого ещё не было.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCall {
    /// Id вызова (`tool_use_id`, `call_id`, `tool_call_id`).
    pub id: String,
    /// Имя инструмента.
    pub name: String,
    /// Аргументы — замаскированные и обрезанные.
    pub args: String,
}

/// A selected part of the original history after the first gap, [start, end).
/// Only indices are persisted. Table excerpts are rederived from the signed input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanSpan {
    pub start: usize,
    pub end: usize,
    /// Zero-based source lines. Empty retains the complete user message.
    pub lines: Vec<usize>,
    /// Keep a quoted prompt at its original position, without its reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quote: bool,
}

/// Неизменная голова и пакет памяти одного хода. Хвост текущего хода каждый раз берётся из запроса.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Epoch {
    /// Индекс элемента исходного массива истории, с которого начинается текущий запрос.
    pub anchor: usize,
    /// Число элементов неизменной головы запроса.
    pub head_n: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clean_spans: Vec<CleanSpan>,
    /// Number of original current-turn items before any tool continuation.
    pub clean_tail: usize,
    /// SHA-256 канонической формы головы: смена клиента начинает новую эпоху.
    pub head_sha256: String,
    /// Ключ хода, для которого собрана эпоха.
    pub turn_key: String,
    /// Сформированный и замаскированный пакет памяти.
    pub pack: String,
    /// Последний серверный шаг, включённый в пакет.
    pub through_seq: u64,
    /// Append the delta without replacing past messages.
    pub preserve_prefix: bool,
    /// Отказ API на переписанном запросе: до следующего хода отправлять оригинал.
    pub disabled: bool,
}

/// Состояние сессии (модуль).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    /// Версия формата — [`STATE_V`].
    pub v: u32,
    /// Номер последнего шага сессии.
    pub seq: u64,
    /// Ветки истории: `main` и субагенты ([`super::history::branch_key`]).
    pub branches: BTreeMap<String, BranchState>,
    /// Вызовы без результата по порядку ответа.
    pub pending: Vec<PendingCall>,
    /// Ключ текущего хода главной ветки.
    pub turn_key: Option<String>,
    /// Действующий режим проекта; меняется только на границе хода
    /// ([`super::settings::mode_at_turn`]).
    pub mode: ProxyMode,
    /// Режим проекта вне [`zam_core::proxy::AVAILABLE`], впервые встреченный в сессии: сессия
    /// работает как «Обычный», строка в журнал о нём уже есть (одна на сессию, M9.1 §6.1).
    pub mode_unsupported: Option<ProxyMode>,
    /// Локальные сжатия в текущем ходу; сверх трёх запрос передаётся API.
    pub compactions_in_turn: u32,
    /// У Codex есть локальные пакеты: в обычном режиме тело разбирается для восстановления маркеров.
    pub local_packs: bool,
    /// Время начала последнего шага, RFC 3339 UTC.
    pub last_at: String,
    /// Недавнее чтение большей части входа из кэша. Подсказка для оценки
    /// затрат, не подтверждение содержания или прав. Не переживает перезапуск.
    #[serde(skip)]
    pub cached_input: Option<(String, std::time::Instant)>,
    /// Optional benchmark hashes, never serialized or used for retrieval.
    #[serde(skip)]
    pub measured_prefix: Option<[MessagePrefix; 2]>,
    /// Эпоха сформированного контекста; в обычном режиме — `None`.
    pub epoch: Option<Epoch>,
}

impl Default for SessionState {
    fn default() -> SessionState {
        SessionState {
            v: STATE_V,
            seq: 0,
            branches: BTreeMap::new(),
            pending: Vec::new(),
            turn_key: None,
            mode: ProxyMode::Normal,
            mode_unsupported: None,
            compactions_in_turn: 0,
            local_packs: false,
            last_at: String::new(),
            cached_input: None,
            measured_prefix: None,
            epoch: None,
        }
    }
}

/// Lower bound in complete 128-byte chunks, capped at 512 KiB per array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagePrefix {
    chunks: Vec<blake3::Hash>,
    head: (usize, blake3::Hash),
    instructions: (usize, blake3::Hash),
    tools: (usize, blake3::Hash),
    tool_count: usize,
    parts: MessageBytes,
    budget: Option<RequestBudget>,
}

/// Disjoint bytes of the compact JSON *before* projection. No message,
/// field value or identifier leaves the request. This is not a tokenizer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestBudget {
    body: usize,
    head: usize,
    fixed: usize,
    history: usize,
    current: usize,
}

impl RequestBudget {
    fn measure(body: &Value, items: &[Value], first: usize, codex: bool) -> Option<Self> {
        let last = items.iter().rposition(|m| m["role"] == "assistant")?;
        if first > last
            || !items[last + 1..]
                .iter()
                .any(|m| !super::context::clean::human(m, codex).is_empty())
        {
            return None;
        }
        // Charge the brackets and the first comma-free item to the head,
        // or to the current tail when the prefix is empty. Dropping every
        // removable item would save exactly its length plus one comma.
        let mut b = Self {
            body: serde_json::to_vec(body).ok()?.len(),
            head: 2,
            fixed: 0,
            history: 0,
            current: 0,
        };
        let mut filter = (!codex)
            .then(|| super::context::clean::notice_filter(items, last + 1, items.len() - last - 1));
        for (i, m) in items.iter().enumerate() {
            let size = serde_json::to_vec(m).ok()?.len() + 1;
            let keep = i > last || filter.as_mut().is_none_or(|keep| keep(m));
            if i < first {
                b.head += size;
            } else if i > last {
                b.current += size;
            } else if keep && super::context::clean::protected(m, codex) {
                b.fixed += size;
            } else {
                b.history += size;
            }
        }
        if first == 0 {
            b.current -= 1;
        } else {
            b.head -= 1;
        }
        Some(b)
    }
}

/// Opt-in measurements of the serialized array. Count values, never retain
/// their contents. All field names, separators and unknown fields are framing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct MessageBytes {
    policy: usize,
    notice: usize,
    user: usize,
    answer: usize,
    auxiliary: usize,
    tool: usize,
}

impl MessageBytes {
    fn measure(items: &[Value], codex: bool) -> Self {
        let mut bytes = Self::default();
        let size = |v: &Value| {
            if v.is_null() {
                0
            } else {
                serde_json::to_vec(v).map_or(0, |s| s.len())
            }
        };
        for m in items {
            let content = size(&m["content"]);
            match m["role"].as_str() {
                Some("developer" | "system") => bytes.policy += content,
                Some("user") if super::context::clean::human(m, codex).is_empty() => {
                    bytes.notice += content;
                }
                Some("user") => bytes.user += content,
                Some("assistant") => {
                    bytes.answer += content;
                    bytes.auxiliary += size(&m["reasoning_content"]) + size(&m["thinking"]);
                    bytes.tool += size(&m["tool_calls"]);
                }
                Some("tool") => bytes.tool += content,
                _ if m["type"] == "reasoning" => bytes.auxiliary += size(m),
                _ if m["type"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("_call") || s.ends_with("_call_output")) =>
                {
                    bytes.tool += size(m);
                }
                _ => {}
            }
        }
        bytes
    }
}

impl MessagePrefix {
    const CHUNK: usize = 128;

    pub fn measure(body: &Value) -> Option<(Self, usize)> {
        let items = body
            .get("input")
            .or_else(|| body.get("messages"))?
            .as_array()?;
        let bytes = serde_json::to_vec(items).ok()?;
        let hashes = bytes
            .as_chunks::<{ Self::CHUNK }>()
            .0
            .iter()
            .take(4096)
            .map(|chunk| blake3::hash(chunk))
            .collect();
        // Compare instructions outside the message array separately from
        // messages preceding the first human turn. Only log lengths and
        // change flags, never the digests themselves.
        let codex = body.get("input").is_some();
        let first = items
            .iter()
            .position(|m| !super::context::clean::human(m, codex).is_empty())
            .unwrap_or(items.len());
        let head = serde_json::to_vec(&items[..first]).ok()?;
        let part = |name: &str| {
            let data = body
                .get(name)
                .and_then(|v| serde_json::to_vec(v).ok())
                .unwrap_or_default();
            (data.len(), blake3::hash(&data))
        };
        Some((
            Self {
                chunks: hashes,
                head: (head.len(), blake3::hash(&head)),
                instructions: part("instructions"),
                tools: part("tools"),
                tool_count: body["tools"].as_array().map_or(0, Vec::len),
                parts: MessageBytes::measure(items, codex),
                budget: RequestBudget::measure(body, items, first, codex),
            },
            bytes.len(),
        ))
    }

    pub fn common(&self, previous: &Self) -> usize {
        self.chunks
            .iter()
            .zip(&previous.chunks)
            .take_while(|(a, b)| a == b)
            .count()
            * Self::CHUNK
    }

    pub fn diagnostic(&self, previous: &Self) -> String {
        format!(
            "head={} instructions={} tools={} count={} head_changed={} instructions_changed={} tools_changed={}",
            self.head.0,
            self.instructions.0,
            self.tools.0,
            self.tool_count,
            u8::from(self.head != previous.head),
            u8::from(self.instructions != previous.instructions),
            u8::from(self.tools != previous.tools)
        )
    }

    pub fn composition(&self) -> String {
        let b = &self.parts;
        format!(
            "{},{},{},{},{},{}",
            b.policy, b.notice, b.user, b.answer, b.auxiliary, b.tool
        )
    }

    pub fn budget(&self) -> String {
        self.budget.as_ref().map_or_else(
            || "na".to_owned(),
            |b| {
                format!(
                    "{},{},{},{},{}",
                    b.body, b.head, b.fixed, b.history, b.current
                )
            },
        )
    }
}

#[test]
fn budget_only_discounts_foldable_interior_copies() {
    let notice =
        serde_json::json!({"role":"user","content":"<system-reminder>same</system-reminder>"});
    let mut body = serde_json::json!({"messages":[
        notice,
        {"role":"user","content":"first"},notice,{"role":"assistant","content":"ok"},
        {"role":"user","content":"next"},notice,{"role":"assistant","content":"ok"},
        {"role":"user","content":"last"},notice
    ]});
    let size = serde_json::to_vec(&notice).unwrap().len() + 1;
    let fixed = |v: &Value| MessagePrefix::measure(v).unwrap().0.budget.unwrap().fixed;
    assert_eq!(fixed(&body), size);
    body["messages"][8]["content"] = serde_json::json!("<system-reminder>new</system-reminder>");
    assert_eq!(fixed(&body), 2 * size);
}

#[test]
fn budget_counts_current_tail_and_protects_interleaved_authority() {
    for (key, role) in [("input", "developer"), ("messages", "user")] {
        let update = if key == "input" {
            "<environment_context>new</environment_context>"
        } else {
            "<system-reminder>new</system-reminder>"
        };
        let body = serde_json::json!({key:[
            {"role":"user","content":"first"},
            {"role":role,"content":"<system-reminder>fixed</system-reminder>"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"next"},
            {"role":"user","content":update},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"новый"}
        ],"tools":[{"name":"read"}]});
        let (p, size) = MessagePrefix::measure(&body).unwrap();
        let b = p.budget.unwrap();
        let fixed: usize = [1usize, 4]
            .into_iter()
            .map(|i| serde_json::to_vec(&body[key][i]).unwrap().len() + 1)
            .sum();
        assert_eq!(b.fixed, fixed);
        assert_eq!(b.head + b.fixed + b.history + b.current, size);
        let mut compact = body.clone();
        compact[key] = serde_json::json!([body[key][1], body[key][4], body[key][6]]);
        assert_eq!(
            b.body - b.history,
            serde_json::to_vec(&compact).unwrap().len()
        );
    }
}

/// Файл состояния сессии `hex16`.
fn state_path(p: &ProxyPaths, hex16: &str) -> PathBuf {
    p.sessions_dir().join(format!("{hex16}.json"))
}

impl SessionState {
    pub fn warm_prefix(&self, model: Option<&str>) -> bool {
        self.cached_input.as_ref().is_some_and(|(previous, at)| {
            model == Some(previous.as_str()) && at.elapsed() < std::time::Duration::from_secs(300)
        })
    }

    /// Состояние сессии `hex16`; нет файла — новое; не годится (модуль) — новое и строка в журнал
    /// с `hex16` и причиной (решение контроллера M9.1).
    pub fn load(p: &ProxyPaths, hex16: &str) -> SessionState {
        let path = state_path(p, hex16);
        if std::fs::metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return SessionState::default();
        }
        let reset = |why: &str| {
            log(
                p,
                &format!("состояние сессии {hex16} сброшено: {why}, сессия начата заново"),
            );
            SessionState::default()
        };
        let Some(text) = zam_core::fsx::read_small_text(&path, STATE_MAX) else {
            return reset("файл не читается, не UTF-8 или больше 4 МиБ");
        };
        let Ok(raw) = serde_json::from_str::<Value>(&text) else {
            return reset("файл не JSON");
        };
        match raw.get("v").and_then(Value::as_u64) {
            Some(v) if v == u64::from(STATE_V) => {}
            Some(v) => return reset(&format!("версия формата {v}, нужна {STATE_V}")),
            None => return reset("нет версии формата"),
        }
        serde_json::from_value(raw).unwrap_or_else(|_| reset("поля другой формы"))
    }

    /// Записать состояние сессии `hex16` атомарно (модуль; каталог создаётся).
    pub fn save(&self, p: &ProxyPaths, hex16: &str) -> std::io::Result<()> {
        let dir = p.sessions_dir();
        std::fs::create_dir_all(&dir)?;
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let tmp = dir.join(format!(".{hex16}.json.{}.{nanos}.tmp", std::process::id()));
        let written = private_options()
            .open(&tmp)
            .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()));
        let replaced =
            written.and_then(|()| zam_core::fsx::rename_over(&tmp, &state_path(p, hex16)));
        if replaced.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_counts_only_serialized_values_and_outputs_numbers() {
        let body = serde_json::json!({"messages":[
            {"role":"system","content":"rules"},
            {"role":"user","content":"<system-reminder>x</system-reminder>"},
            {"role":"user","content":"я"},
            {"role":"assistant","content":"OK","reasoning_content":"dummy","tool_calls":[]},
            {"role":"tool","content":"r"}
        ]});
        let measured = MessagePrefix::measure(&body).unwrap().0;
        assert_eq!(
            measured.composition(),
            format!(
                "7,{},4,4,7,5",
                body["messages"][1]["content"].to_string().len()
            )
        );
        let body = serde_json::json!({"input":[
            {"role":"developer","content":"rule"},
            {"type":"reasoning","summary":[]},{"type":"function_call_output","output":"r"}
        ]});
        let measured = MessagePrefix::measure(&body).unwrap().0;
        assert_eq!(
            measured.composition(),
            format!(
                "6,0,0,0,{},{}",
                body["input"][1].to_string().len(),
                body["input"][2].to_string().len()
            )
        );
    }

    #[test]
    fn service_changes_of_equal_length_are_visible_without_content() {
        let a = serde_json::json!({"input":[{"role":"developer","content":"alpha"},
            {"role":"user","content":"question"}],"instructions":"always","tools":[{"name":"read"}]});
        let mut b = a.clone();
        let measure = |v: &Value| MessagePrefix::measure(v).unwrap().0;
        let before = measure(&a);
        b["input"][1]["content"] = serde_json::json!("next");
        let no_change = measure(&b).diagnostic(&before);
        assert!(
            no_change.ends_with("count=1 head_changed=0 instructions_changed=0 tools_changed=0")
        );
        b["input"][0]["content"] = serde_json::json!("bravo");
        b["instructions"] = serde_json::json!("choose");
        b["tools"][0]["name"] = serde_json::json!("find");
        let changed = measure(&b).diagnostic(&before);
        assert!(changed.ends_with("count=1 head_changed=1 instructions_changed=1 tools_changed=1"));
        assert_eq!(
            changed.split("count").next(),
            no_change.split("count").next()
        );
        assert!(
            !changed.contains("bravo") && !changed.contains("choose") && !changed.contains("find")
        );
    }

    #[test]
    fn prefix_diagnostic_is_a_lower_bound_and_never_persisted() {
        let a = serde_json::json!({"input":["a".repeat(240), "x".repeat(100)]});
        let b = serde_json::json!({"messages":["a".repeat(240), "y".repeat(100)]});
        let (x, length) = MessagePrefix::measure(&a).unwrap();
        let (y, _) = MessagePrefix::measure(&b).unwrap();
        assert_eq!(x.common(&y), 128);
        assert_eq!(x.common(&x), length / 128 * 128);
        let mut session = SessionState::default();
        let before = serde_json::to_string(&session).unwrap();
        session.measured_prefix = Some([x, y]);
        assert_eq!(serde_json::to_string(&session).unwrap(), before);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// §10.3, §11: `save` и `load` дают равное состояние (ветки, вызовы, ход, счётчик, эпоха);
    /// временных файлов не остаётся. Файл другой версии (`v: 99`), битый или чужой формы — новое
    /// состояние без паники; нет файла — тоже.
    #[test]
    fn state_roundtrip() {
        let p = ProxyPaths::new(&tmp("proxy-state"));
        let hex = "0123456789abcdef";
        assert_eq!(SessionState::load(&p, hex), SessionState::default());
        assert!(
            !p.log().exists(),
            "нет файла — не сброс, без строки в журнал"
        );
        let st = SessionState {
            seq: 7,
            branches: BTreeMap::from([
                (
                    "main".to_string(),
                    BranchState {
                        count: 12,
                        prefix: "00112233aabbccdd".to_string(),
                    },
                ),
                (
                    "subagent:01234567".to_string(),
                    BranchState {
                        count: 3,
                        prefix: "ffeeddccbbaa9988".to_string(),
                    },
                ),
            ]),
            pending: vec![PendingCall {
                id: "call_fx_1".to_string(),
                name: "shell".to_string(),
                args: r#"{"command":["ls"]}"#.to_string(),
            }],
            turn_key: Some("turn-fx-1".to_string()),
            compactions_in_turn: 2,
            local_packs: true,
            last_at: "2026-12-07T10:00:00Z".to_string(),
            epoch: Some(Epoch {
                anchor: 3,
                head_n: 2,
                clean_spans: Vec::new(),
                clean_tail: 0,
                head_sha256: "abcd".to_string(),
                turn_key: "turn-fx-1".to_string(),
                pack: "<session-memory version=\"1\">память</session-memory>".to_string(),
                through_seq: 7,
                preserve_prefix: true,
                disabled: false,
            }),
            ..SessionState::default()
        };
        st.save(&p, hex).unwrap();
        assert_eq!(SessionState::load(&p, hex), st);
        st.save(&p, hex).unwrap();
        let names: Vec<String> = std::fs::read_dir(p.sessions_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![format!("{hex}.json")]);
        let file = p.sessions_dir().join(format!("{hex}.json"));
        for bad in [
            r#"{"v": 99, "seq": "не число", "branches": 5}"#,
            r#"{"v": 99, "seq": 3}"#,
            "{битый",
            r#"{"v": 1, "seq": "не число"}"#,
            "[]",
        ] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(
                SessionState::load(&p, hex),
                SessionState::default(),
                "{bad}"
            );
        }
        // решение контроллера M9.1: сброс — строка с `hex16` и причиной на каждый файл
        let log = std::fs::read_to_string(p.log()).unwrap();
        let resets: Vec<&str> = log
            .lines()
            .filter(|l| l.contains(&format!("состояние сессии {hex} сброшено")))
            .collect();
        assert_eq!(resets.len(), 5, "{log}");
        assert!(resets[0].contains("версия формата 99, нужна 1"), "{log}");
        assert!(resets[2].contains("не JSON"), "{log}");
        assert!(resets[3].contains("поля другой формы"), "{log}");
        assert!(resets[4].contains("нет версии формата"), "{log}");
        // незнакомые поля пропускаются, недостающие — по умолчанию
        std::fs::write(&file, r#"{"v": 1, "seq": 4, "future": true}"#).unwrap();
        let st = SessionState::load(&p, hex);
        assert_eq!(st.seq, 4);
        assert_eq!(st.v, STATE_V);
        assert!(st.branches.is_empty());
    }
}
