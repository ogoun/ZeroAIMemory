//! Состояние сессии посредника на диске `~/.zeroaimemory/proxy/sessions/<hex16>.json`
//! (M9.1 §7.5, §10.3, §11): номер шага, ветки истории, вызовы без результата, ход, режим, счётчик
//! сжатий хода и место под эпоху этапа 2.
//!
//! - Формат — с полем `v` ([`STATE_V`]). Нет файла, он больше [`STATE_MAX`], не разбирается или
//!   другой версии — новое состояние: посредник работает дальше, сессия начинается заново.
//!   Незнакомые поля пропускаются, недостающие — по умолчанию.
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
    /// Действующий режим проекта.
    pub mode: ProxyMode,
    /// Запросы сжатия в текущем ходу — задел стража цикла этапа 2 (§11).
    pub compactions_in_turn: u32,
    /// Время начала последнего шага, RFC 3339 UTC.
    pub last_at: String,
    /// Эпоха этапа 2 (§11): якорь, голова, пакет; на этапе 1 — `None`.
    pub epoch: Option<Value>,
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
            compactions_in_turn: 0,
            last_at: String::new(),
            epoch: None,
        }
    }
}

/// Файл состояния сессии `hex16`.
fn state_path(p: &ProxyPaths, hex16: &str) -> PathBuf {
    p.sessions_dir().join(format!("{hex16}.json"))
}

impl SessionState {
    /// Состояние сессии `hex16`; нет или не годится (модуль) — новое.
    pub fn load(p: &ProxyPaths, hex16: &str) -> SessionState {
        let Some(text) = zam_core::fsx::read_small_text(&state_path(p, hex16), STATE_MAX) else {
            return SessionState::default();
        };
        let Ok(raw) = serde_json::from_str::<Value>(&text) else {
            return SessionState::default();
        };
        if raw.get("v").and_then(Value::as_u64) != Some(u64::from(STATE_V)) {
            return SessionState::default();
        }
        serde_json::from_value(raw).unwrap_or_default()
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
            .and_then(|mut f| f.write_all(&bytes));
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
            last_at: "2026-12-07T10:00:00Z".to_string(),
            epoch: Some(serde_json::json!({"anchor": 3})),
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
        // незнакомые поля пропускаются, недостающие — по умолчанию
        std::fs::write(&file, r#"{"v": 1, "seq": 4, "future": true}"#).unwrap();
        let st = SessionState::load(&p, hex);
        assert_eq!(st.seq, 4);
        assert_eq!(st.v, STATE_V);
        assert!(st.branches.is_empty());
    }
}
