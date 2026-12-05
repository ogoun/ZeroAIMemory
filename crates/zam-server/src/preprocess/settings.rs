//! Настройки локального препроцессинга запроса пользователя `preprocess.*` (M8.4 §2, §11).
//!
//! Хранятся в `user_settings` (`system.db`) рядом с `works.*`; правит их `PATCH /auth/settings
//! {preprocess: {…}}` ([`crate::api::user_settings`]) — сессия пользователя или администратор, по
//! токену — 403. Значение, равное умолчанию, не хранится (строка удаляется):
//! - [`PRE_ENABLED`] — выключатель (`bool`, по умолчанию `false`);
//! - [`PRE_MODEL`] — своё подключение [`ModelConn`] (тот же тип и проверки, что `works.model`:
//!   запись личного Vault, закрепление адреса, политика `[works]`) или нет строки — подключение
//!   внутренних работ `works.model`;
//! - [`PRE_BUDGET_MS`] — срок препроцессинга, мс ([`BUDGET_MS_RANGE`], по умолчанию 30 000);
//! - [`PRE_MAX_STEPS`] — обращений к модели за запрос ([`MAX_STEPS_RANGE`], по умолчанию 1;
//!   действует не больше [`super::CALLS_MAX`] — один вердикт по выдержкам);
//! - [`PRE_OUT_TOKENS`] — предел справки, токенов выдачи ([`OUT_TOKENS_RANGE`], по умолчанию 1200);
//! - [`PRE_MIN_PROMPT_CHARS`] — короче скольких символов запрос не обрабатывается
//!   ([`MIN_PROMPT_CHARS_RANGE`], по умолчанию 24).
//!
//! Действует препроцессинг ([`effective`]) при включённой настройке, `[works] enabled`,
//! `model_access` не `off` и подключении (своём или `works.model`), адрес которого политика
//! сервера не запрещает; у подключения внутренних работ — и без паузы исполнителя (пауза своего
//! подключения не хранится — модуль [`super`]).

use serde_json::{Value, json};
use zam_core::Id;
use zam_store::{StoreError, SystemStore};

use crate::config::{ModelAccess, WorksSection};
use crate::works::egress;
use crate::works::settings::{ModelConn, UserWorks};

/// Выключатель препроцессинга.
pub const PRE_ENABLED: &str = "preprocess.enabled";
/// Своё подключение модели ([`ModelConn`]); нет строки — `works.model`.
pub const PRE_MODEL: &str = "preprocess.model";
/// Срок, мс.
pub const PRE_BUDGET_MS: &str = "preprocess.budget_ms";
/// Обращений к модели за запрос (действует не больше [`super::CALLS_MAX`]).
pub const PRE_MAX_STEPS: &str = "preprocess.max_steps";
/// Предел справки, токенов выдачи.
pub const PRE_OUT_TOKENS: &str = "preprocess.out_tokens";
/// Короче скольких символов запрос не обрабатывается.
pub const PRE_MIN_PROMPT_CHARS: &str = "preprocess.min_prompt_chars";
/// Префикс ключей.
pub const PRE_PREFIX: &str = "preprocess.";

/// Срок — от 30 с, по умолчанию 30 с **[решение владельца 2026-12-04]**: локальной модели нужен
/// запас на чтение входа при холодном кэше и занятой GPU; верх — 300 с (M8.9 T11: медленное
/// железо — не причина не дождаться ответа; хук запроса у агента ждёт 330 с —
/// `zam_core::agent_hooks::PROMPT_HOOK_TIMEOUT_S`, справку — срок + 1,5 с). Обращений по
/// умолчанию — 1 (вердикт по выдержкам) **[решение исполнителя M8.4]**.
pub const BUDGET_MS_DEFAULT: u64 = 30_000;
pub const BUDGET_MS_RANGE: std::ops::RangeInclusive<u64> = 30_000..=300_000;
pub const MAX_STEPS_DEFAULT: u64 = 1;
pub const MAX_STEPS_RANGE: std::ops::RangeInclusive<u64> = 1..=12;
pub const OUT_TOKENS_DEFAULT: u64 = 1200;
pub const OUT_TOKENS_RANGE: std::ops::RangeInclusive<u64> = 300..=4000;
pub const MIN_PROMPT_CHARS_DEFAULT: u64 = 24;
pub const MIN_PROMPT_CHARS_RANGE: std::ops::RangeInclusive<u64> = 0..=2000;

/// Числовые ключи: ключ, поле `PATCH`, диапазон, умолчание.
pub const NUMBERS: [(&str, &str, std::ops::RangeInclusive<u64>, u64); 4] = [
    (
        PRE_BUDGET_MS,
        "budget_ms",
        BUDGET_MS_RANGE,
        BUDGET_MS_DEFAULT,
    ),
    (
        PRE_MAX_STEPS,
        "max_steps",
        MAX_STEPS_RANGE,
        MAX_STEPS_DEFAULT,
    ),
    (
        PRE_OUT_TOKENS,
        "out_tokens",
        OUT_TOKENS_RANGE,
        OUT_TOKENS_DEFAULT,
    ),
    (
        PRE_MIN_PROMPT_CHARS,
        "min_prompt_chars",
        MIN_PROMPT_CHARS_RANGE,
        MIN_PROMPT_CHARS_DEFAULT,
    ),
];

/// Причина «выключено» действующего препроцессинга: настройка пользователя выключена.
pub const OFF_SETTING: &str = "off";

/// Чьё подключение действует.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnSource {
    /// Своё `preprocess.model`.
    Own,
    /// `works.model` внутренних работ.
    Works,
}

impl ConnSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnSource::Own => "own",
            ConnSource::Works => "works",
        }
    }
}

/// Настройки препроцессинга пользователя (нет строки — умолчание).
#[derive(Debug, Clone, PartialEq)]
pub struct UserPreprocess {
    pub enabled: bool,
    pub model: Option<ModelConn>,
    pub budget_ms: u64,
    pub max_steps: u64,
    pub out_tokens: u64,
    pub min_prompt_chars: u64,
}

impl Default for UserPreprocess {
    fn default() -> Self {
        UserPreprocess {
            enabled: false,
            model: None,
            budget_ms: BUDGET_MS_DEFAULT,
            max_steps: MAX_STEPS_DEFAULT,
            out_tokens: OUT_TOKENS_DEFAULT,
            min_prompt_chars: MIN_PROMPT_CHARS_DEFAULT,
        }
    }
}

/// Действующий препроцессинг: включён ли, причина «нет» и чьё подключение.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub on: bool,
    /// Причина `on = false`: [`OFF_SETTING`] или причины режима `model` внутренних работ
    /// (`disabled`, `model_access_off`, `no_model`, `blocked`, `paused`).
    pub reason: Option<&'static str>,
    pub source: Option<ConnSource>,
    pub conn: Option<ModelConn>,
}

impl UserPreprocess {
    /// Настройки из строк `user_settings` (ключи `preprocess.*`; прочие — мимо). Нечитаемое
    /// значение и число вне диапазона — как без строки.
    pub fn from_rows(rows: &[(String, Value)]) -> UserPreprocess {
        let mut u = UserPreprocess::default();
        for (k, v) in rows {
            u.set(k, v);
        }
        u
    }

    fn set(&mut self, key: &str, value: &Value) {
        match key {
            PRE_ENABLED => self.enabled = value.as_bool().unwrap_or(false),
            PRE_MODEL => self.model = serde_json::from_value(value.clone()).ok(),
            _ => {
                if let Some((_, _, range, default)) = NUMBERS.iter().find(|(k, ..)| *k == key) {
                    let n = value
                        .as_u64()
                        .filter(|n| range.contains(n))
                        .unwrap_or(*default);
                    match key {
                        PRE_BUDGET_MS => self.budget_ms = n,
                        PRE_MAX_STEPS => self.max_steps = n,
                        PRE_OUT_TOKENS => self.out_tokens = n,
                        _ => self.min_prompt_chars = n,
                    }
                }
            }
        }
    }

    /// Те же настройки с правками `edits` (`null` — снять).
    pub fn with_edits(&self, edits: &[(String, Value)]) -> UserPreprocess {
        let mut u = self.clone();
        for (k, v) in edits.iter().filter(|(k, _)| k.starts_with(PRE_PREFIX)) {
            u.set(k, v);
        }
        u
    }

    /// Действующее значение ключа (как в строке настройки; умолчание — значением, у `model` без
    /// своего подключения — `null`).
    pub fn value(&self, key: &str) -> Value {
        match key {
            PRE_ENABLED => json!(self.enabled),
            PRE_MODEL => self.model.as_ref().map_or(Value::Null, |m| json!(m)),
            PRE_BUDGET_MS => json!(self.budget_ms),
            PRE_MAX_STEPS => json!(self.max_steps),
            PRE_OUT_TOKENS => json!(self.out_tokens),
            PRE_MIN_PROMPT_CHARS => json!(self.min_prompt_chars),
            _ => Value::Null,
        }
    }

    /// Значение `v` ключа `key` равно умолчанию — строка не хранится.
    pub fn is_default(key: &str, v: &Value) -> bool {
        match key {
            PRE_ENABLED => v.as_bool() == Some(false),
            _ => NUMBERS
                .iter()
                .any(|(k, _, _, d)| *k == key && v.as_u64() == Some(*d)),
        }
    }

    /// Поле `preprocess` ответа настроек: значения, подключение для показа (как у `works.model`:
    /// хранимые поля и `host`, `external`, `blocked`) и действующий режим `effective {on,
    /// reason, conn}` (`conn` — `own | works | null`).
    pub fn to_json(&self, works: &UserWorks, s: &WorksSection) -> Value {
        let model = self.model.as_ref().map_or(Value::Null, |m| {
            let view = UserWorks {
                model: Some(m.clone()),
                ..UserWorks::default()
            };
            view.to_json(s)["model"].clone()
        });
        let e = effective(self, works, s);
        json!({
            "enabled": self.enabled,
            "model": model,
            "budget_ms": self.budget_ms,
            "max_steps": self.max_steps,
            "out_tokens": self.out_tokens,
            "min_prompt_chars": self.min_prompt_chars,
            "effective": {
                "on": e.on,
                "reason": e.reason,
                "conn": e.source.map(ConnSource::as_str),
            },
        })
    }
}

/// Запрещает ли политика сервера `s` закреплённый адрес подключения `m` (без DNS, как
/// [`UserWorks::model_blocked`]).
fn conn_blocked(m: &ModelConn, s: &WorksSection) -> bool {
    m.pinned.as_ref().is_some_and(|p| {
        let reach = egress::assumed_reach(&p.host, m.external);
        egress::check(reach, &p.scheme, egress::Policy::of(s)).is_err()
    })
}

/// Действующий препроцессинг (см. модуль): настройка → `[works] enabled` → `model_access` →
/// подключение (своё, иначе `works.model`) → запрет адреса политикой → пауза исполнителя (только
/// у `works.model`).
pub fn effective(u: &UserPreprocess, w: &UserWorks, s: &WorksSection) -> Effective {
    use crate::works::settings::{
        OFF_BLOCKED, OFF_DISABLED, OFF_MODEL_ACCESS, OFF_NO_MODEL, OFF_PAUSED,
    };
    let off = |reason| Effective {
        on: false,
        reason: Some(reason),
        source: None,
        conn: None,
    };
    if !u.enabled {
        return off(OFF_SETTING);
    }
    if !s.enabled {
        return off(OFF_DISABLED);
    }
    if s.model_access == ModelAccess::Off {
        return off(OFF_MODEL_ACCESS);
    }
    let (conn, source) = match (&u.model, &w.model) {
        (Some(m), _) => (m, ConnSource::Own),
        (None, Some(m)) => (m, ConnSource::Works),
        (None, None) => return off(OFF_NO_MODEL),
    };
    if conn_blocked(conn, s) {
        return off(OFF_BLOCKED);
    }
    if source == ConnSource::Works && w.pause.is_some() {
        return off(OFF_PAUSED);
    }
    Effective {
        on: true,
        reason: None,
        source: Some(source),
        conn: Some(conn.clone()),
    }
}

/// Настройки препроцессинга и исполнителя пользователя одним чтением `user_settings`.
pub async fn load(
    system: &SystemStore,
    user: Id,
) -> Result<(UserPreprocess, UserWorks), StoreError> {
    let rows = system.user_settings(user).await?;
    Ok((
        UserPreprocess::from_rows(&rows),
        UserWorks::from_rows(&rows),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::settings::{BaseUrl, MAX_TOKENS_DEFAULT, ModelAuth, Pause, TokenField};

    fn conn(host: &str) -> ModelConn {
        ModelConn {
            protocol: "openai".into(),
            vault: Id::new(),
            model: "qwen".into(),
            auth: ModelAuth::None,
            max_tokens: MAX_TOKENS_DEFAULT,
            token_field: TokenField::Auto,
            body_extra: serde_json::Map::new(),
            pinned: Some(BaseUrl {
                scheme: "http".into(),
                host: host.into(),
                port: 8080,
                path: "/v1".into(),
            }),
            external: Some(false),
        }
    }

    /// Строки → настройки: числа вне диапазона и мусор — умолчание; `value` — действующее
    /// значение; умолчание не хранится.
    #[test]
    fn rows_and_defaults() {
        let u = UserPreprocess::from_rows(&[
            (PRE_ENABLED.into(), json!(true)),
            (PRE_BUDGET_MS.into(), json!(45_000)),
            (PRE_MAX_STEPS.into(), json!(99)),
            (PRE_OUT_TOKENS.into(), json!("x")),
            (PRE_MIN_PROMPT_CHARS.into(), json!(0)),
            ("works.mode".into(), json!("model")),
        ]);
        assert!(u.enabled);
        assert_eq!(
            (u.budget_ms, u.max_steps, u.out_tokens, u.min_prompt_chars),
            (45_000, 1, 1200, 0)
        );
        assert_eq!(u.value(PRE_MODEL), Value::Null);
        assert!(UserPreprocess::is_default(PRE_MAX_STEPS, &json!(1)));
        assert!(UserPreprocess::is_default(PRE_ENABLED, &json!(false)));
        assert!(UserPreprocess::is_default(PRE_BUDGET_MS, &json!(30_000)));
        assert!(!UserPreprocess::is_default(PRE_BUDGET_MS, &json!(45_000)));
        let v = u.with_edits(&[(PRE_ENABLED.into(), Value::Null)]);
        assert!(!v.enabled);
    }

    /// Срок — от 30 с (решение владельца 2026-12-04), верх — 300 с (M8.9 T11): сохранённое раньше
    /// меньшее значение читается как без строки — 30 с; от 30 001 до 300 000 мс — как есть; без
    /// строки — 30 с.
    #[test]
    fn budget_from_30s() {
        let budget = |ms: u64| UserPreprocess::from_rows(&[(PRE_BUDGET_MS.into(), json!(ms))]);
        assert_eq!(UserPreprocess::default().budget_ms, 30_000);
        assert_eq!(budget(12_000).budget_ms, 30_000);
        assert_eq!(budget(29_999).budget_ms, 30_000);
        assert_eq!(budget(30_001).budget_ms, 30_001);
        assert_eq!(budget(120_000).budget_ms, 120_000);
        assert_eq!(budget(120_001).budget_ms, 120_001);
        assert_eq!(budget(300_000).budget_ms, 300_000);
        assert_eq!(budget(300_001).budget_ms, 30_000);
    }

    /// Действующий препроцессинг: настройка, `[works]`, подключение (своё раньше `works.model`),
    /// запрет адреса, пауза — только у `works.model`.
    #[test]
    fn effective_cases() {
        let s = WorksSection {
            allow_loopback: true,
            ..WorksSection::default()
        };
        let mut u = UserPreprocess::default();
        let mut w = UserWorks::default();
        assert_eq!(effective(&u, &w, &s).reason, Some(OFF_SETTING));
        u.enabled = true;
        assert_eq!(effective(&u, &w, &s).reason, Some("no_model"));
        w.model = Some(conn("192.168.1.5"));
        let e = effective(&u, &w, &s);
        assert!(e.on && e.source == Some(ConnSource::Works), "{e:?}");
        w.pause = Some(Pause {
            class: "auth".into(),
            since: zam_store::time::now(),
            from: None,
            to: None,
        });
        assert_eq!(effective(&u, &w, &s).reason, Some("paused"));
        u.model = Some(conn("192.168.1.6"));
        let e = effective(&u, &w, &s);
        assert!(e.on && e.source == Some(ConnSource::Own), "{e:?}");
        let lan_only = WorksSection {
            model_access: ModelAccess::Off,
            ..s.clone()
        };
        assert_eq!(
            effective(&u, &w, &lan_only).reason,
            Some("model_access_off")
        );
        let no_loop = WorksSection::default();
        u.model = Some(conn("127.0.0.1"));
        assert_eq!(effective(&u, &w, &no_loop).reason, Some("blocked"));
        let disabled = WorksSection {
            enabled: false,
            ..s
        };
        assert_eq!(effective(&u, &w, &disabled).reason, Some("disabled"));
    }
}
