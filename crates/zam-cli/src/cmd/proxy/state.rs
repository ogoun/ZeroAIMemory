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

/// Неизменная голова и пакет памяти одного хода. Хвост текущего хода каждый раз берётся из запроса.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Epoch {
    /// Индекс элемента исходного массива истории, с которого начинается текущий запрос.
    pub anchor: usize,
    /// Число элементов неизменной головы запроса.
    pub head_n: usize,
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
            epoch: None,
        }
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
