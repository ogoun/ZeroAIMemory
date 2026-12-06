//! Настройки локального препроцессинга запроса пользователя `preprocess.*` (M8.4 §2, §11).
//!
//! Хранятся в `user_settings` (`system.db`) рядом с `works.*`; правит их `PATCH /auth/settings
//! {preprocess: {…}}` ([`crate::api::user_settings`]) — сессия пользователя или администратор, по
//! токену — 403. Значение, равное умолчанию, не хранится (строка удаляется):
//! - [`PRE_ENABLED`] — выключатель, три положения (M8.10 §17.5): строка `true` — «включена»,
//!   `false` — «выключена», нет строки — «как на сервере» (умолчание сервера
//!   [`PRE_DEFAULT_KEY`] в `settings`, нет строки — `true`; держит его `AppState`). Хранятся обе
//!   логические величины, строку снимает только `null`;
//! - подключение — с M8.10 (§17.6г) модель задачи `preprocess` списка подключений пользователя
//!   ([`crate::works::models`]); прежний ключ [`PRE_MODEL`] не читается (только перенос при
//!   старте) и не удаляется;
//! - [`PRE_BUDGET_MS`] — срок препроцессинга, мс ([`BUDGET_MS_RANGE`], по умолчанию 30 000);
//! - [`PRE_MAX_STEPS`] — обращений к модели за запрос ([`MAX_STEPS_RANGE`], по умолчанию 1;
//!   действует не больше [`super::CALLS_MAX`] — один вердикт по выдержкам);
//! - [`PRE_OUT_TOKENS`] — предел справки, токенов выдачи ([`OUT_TOKENS_RANGE`], по умолчанию 1200);
//! - [`PRE_MIN_PROMPT_CHARS`] — короче скольких символов запрос не обрабатывается
//!   ([`MIN_PROMPT_CHARS_RANGE`], по умолчанию 24).
//!
//! Действует препроцессинг ([`effective`]) при включённой настройке, `[works] enabled`,
//! `model_access` не `off` и модели задачи `preprocess`, адрес которой политика сервера не
//! запрещает; у подключения исполнителя (назначено и видам работ,
//! [`crate::works::models::UserModels::executor`]) — и без паузы исполнителя **этого**
//! подключения (M8.10 §17.6г п. 3, [`UserWorks::pause_for_preprocess`]: пауза другого
//! подключения справку не останавливает): только справочное подключение паузу не ставит и своей
//! не останавливается, как прежнее своё `preprocess.model`. Пауза без подключения
//! ([`crate::works::settings::Pause::owner`] — `None`) останавливает справку любого подключения:
//! она касается всех задач.

use serde_json::{Value, json};
use zam_core::Id;
use zam_store::{StoreError, SystemStore};

use crate::config::{ModelAccess, WorksSection};
use crate::works::models::{ModelTask, UserModel};
use crate::works::settings::{UserWorks, conn_blocked};

/// Выключатель препроцессинга (нет строки — умолчание сервера [`PRE_DEFAULT_KEY`]).
pub const PRE_ENABLED: &str = "preprocess.enabled";
/// Умолчание выключателя у пользователей без своей строки — строка `settings` `system.db`
/// (M8.10 §17.5; нет строки — [`PRE_DEFAULT`]); правит администратор (`PATCH /admin/settings
/// {preprocess: {default_enabled}}`).
pub const PRE_DEFAULT_KEY: &str = "preprocess.default_enabled";
/// Умолчание сервера без строки [`PRE_DEFAULT_KEY`] — справка включена (решение владельца
/// i:01M93SQERWEW6BN8R1VHKQ8DPR: «изначально включена»).
pub const PRE_DEFAULT: bool = true;
/// Отметка одноразового шага перехода (M8.10 §17.5): строки `preprocess.enabled = false`,
/// записанные до трёх положений (тогда «выключено» было умолчанием), сняты — «как на сервере».
pub const PRE_INHERIT_MARK: &str = "preprocess.inherit_v1";
/// Прежнее своё подключение справки (до M8.10, `ModelConn`): читает только перенос в список
/// подключений ([`crate::works::models::migrate`]); `PATCH` — 400 «поле заменено на models».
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

/// Настройки препроцессинга пользователя (нет строки — умолчание).
#[derive(Debug, Clone, PartialEq)]
pub struct UserPreprocess {
    /// Своё положение выключателя; `None` — «как на сервере» ([`Self::enabled_with`]).
    pub enabled: Option<bool>,
    pub budget_ms: u64,
    pub max_steps: u64,
    pub out_tokens: u64,
    pub min_prompt_chars: u64,
}

impl Default for UserPreprocess {
    fn default() -> Self {
        UserPreprocess {
            enabled: None,
            budget_ms: BUDGET_MS_DEFAULT,
            max_steps: MAX_STEPS_DEFAULT,
            out_tokens: OUT_TOKENS_DEFAULT,
            min_prompt_chars: MIN_PROMPT_CHARS_DEFAULT,
        }
    }
}

/// Действующий препроцессинг: включён ли, причина «нет» и подключение задачи `preprocess`.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub on: bool,
    /// Причина `on = false`: [`OFF_SETTING`] или причины режима `model` внутренних работ
    /// (`disabled`, `model_access_off`, `no_model` — модель задачи не выбрана, `blocked`,
    /// `paused`).
    pub reason: Option<&'static str>,
    /// Подключение задачи `preprocess` (только у `on`).
    pub model: Option<UserModel>,
    /// Подключение исполнителя (назначено и видам работ): отказ ставит паузу исполнителя.
    pub executor: bool,
}

impl UserPreprocess {
    /// Действующее положение выключателя: своё, иначе умолчание сервера `server_default`.
    pub fn enabled_with(&self, server_default: bool) -> bool {
        self.enabled.unwrap_or(server_default)
    }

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
            // `null` (снять) и нечитаемое — «как на сервере»
            PRE_ENABLED => self.enabled = value.as_bool(),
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

    /// Действующее значение ключа (как в строке настройки; умолчание — значением, у `enabled`
    /// «как на сервере» — `null`).
    pub fn value(&self, key: &str) -> Value {
        match key {
            PRE_ENABLED => self.enabled.map_or(Value::Null, Value::Bool),
            PRE_BUDGET_MS => json!(self.budget_ms),
            PRE_MAX_STEPS => json!(self.max_steps),
            PRE_OUT_TOKENS => json!(self.out_tokens),
            PRE_MIN_PROMPT_CHARS => json!(self.min_prompt_chars),
            _ => Value::Null,
        }
    }

    /// Значение `v` ключа `key` равно умолчанию — строка не хранится. У [`PRE_ENABLED`] — никогда
    /// (M8.10 §17.5): `true` и `false` — свой выбор, строку снимает только `null`.
    pub fn is_default(key: &str, v: &Value) -> bool {
        match key {
            PRE_ENABLED => false,
            _ => NUMBERS
                .iter()
                .any(|(k, _, _, d)| *k == key && v.as_u64() == Some(*d)),
        }
    }

    /// Поле `preprocess` ответа настроек: значения и действующий режим `effective {on, reason,
    /// conn}` (`conn` — id подключения задачи `preprocess` или `null`; M8.10 §17.6г: подключения
    /// — поле `models` ответа, поля `model` здесь нет). `enabled` — действующее положение (`bool`,
    /// как до M8.10: старый WebUI видит верное состояние), `enabled_source` — `own | server`,
    /// `server_default` — умолчание сервера `server_default` (M8.10 §17.5).
    pub fn to_json(&self, works: &UserWorks, s: &WorksSection, server_default: bool) -> Value {
        let e = effective(self, works, s, server_default);
        json!({
            "enabled": self.enabled_with(server_default),
            "enabled_source": if self.enabled.is_some() { "own" } else { "server" },
            "server_default": server_default,
            "budget_ms": self.budget_ms,
            "max_steps": self.max_steps,
            "out_tokens": self.out_tokens,
            "min_prompt_chars": self.min_prompt_chars,
            "effective": {
                "on": e.on,
                "reason": e.reason,
                "conn": e.model.as_ref().map(|m| m.id),
            },
        })
    }
}

/// Действующий препроцессинг (см. модуль): настройка (своя, иначе умолчание сервера
/// `server_default`) → `[works] enabled` → `model_access` → модель задачи `preprocess` (M8.10
/// §17.6г) → запрет адреса политикой ([`conn_blocked`], без DNS) → пауза
/// ([`UserWorks::pause_for_preprocess`]): своя — только у подключения исполнителя, ничья — у
/// любого; пауза другого подключения справку не останавливает.
pub fn effective(
    u: &UserPreprocess,
    w: &UserWorks,
    s: &WorksSection,
    server_default: bool,
) -> Effective {
    use crate::works::settings::{
        OFF_BLOCKED, OFF_DISABLED, OFF_MODEL_ACCESS, OFF_NO_MODEL, OFF_PAUSED,
    };
    let off = |reason| Effective {
        on: false,
        reason: Some(reason),
        model: None,
        executor: false,
    };
    if !u.enabled_with(server_default) {
        return off(OFF_SETTING);
    }
    if !s.enabled {
        return off(OFF_DISABLED);
    }
    if s.model_access == ModelAccess::Off {
        return off(OFF_MODEL_ACCESS);
    }
    let Some(m) = w.models.for_task(ModelTask::Preprocess) else {
        return off(OFF_NO_MODEL);
    };
    if conn_blocked(&m.conn, s).is_some() {
        return off(OFF_BLOCKED);
    }
    let executor = w.models.executor(m.id);
    if w.pause_for_preprocess(m.id, executor).is_some() {
        return off(OFF_PAUSED);
    }
    Effective {
        on: true,
        reason: None,
        model: Some(m.clone()),
        executor,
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
    use crate::works::models::UserModels;
    use crate::works::settings::{
        BaseUrl, MAX_TOKENS_DEFAULT, ModelAuth, ModelConn, Pause, TokenField,
    };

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
        assert_eq!(u.enabled, Some(true));
        assert_eq!(
            (u.budget_ms, u.max_steps, u.out_tokens, u.min_prompt_chars),
            (45_000, 1, 1200, 0)
        );
        assert_eq!(u.value(PRE_MODEL), Value::Null);
        assert!(UserPreprocess::is_default(PRE_MAX_STEPS, &json!(1)));
        assert!(!UserPreprocess::is_default(PRE_ENABLED, &json!(false)));
        assert!(!UserPreprocess::is_default(PRE_ENABLED, &json!(true)));
        assert!(UserPreprocess::is_default(PRE_BUDGET_MS, &json!(30_000)));
        assert!(!UserPreprocess::is_default(PRE_BUDGET_MS, &json!(45_000)));
        let v = u.with_edits(&[(PRE_ENABLED.into(), Value::Null)]);
        assert_eq!(v.enabled, None);
        assert_eq!(v.value(PRE_ENABLED), Value::Null);
    }

    /// M8.10 §17.5: нет строки — умолчание сервера; строки `true` и `false` сильнее его; мусор —
    /// как без строки; `to_json` — действующее `enabled`, источник и умолчание сервера.
    #[test]
    fn inherit_server_default() {
        let s = WorksSection::default();
        let w = UserWorks::default();
        let none = UserPreprocess::default();
        assert!(none.enabled_with(true) && !none.enabled_with(false));
        let row = |v: Value| UserPreprocess::from_rows(&[(PRE_ENABLED.into(), v)]);
        for server in [true, false] {
            assert!(row(json!(true)).enabled_with(server));
            assert!(!row(json!(false)).enabled_with(server));
            assert_eq!(row(json!("x")).enabled_with(server), server);
        }
        let j = none.to_json(&w, &s, true);
        assert_eq!(
            (&j["enabled"], &j["enabled_source"], &j["server_default"]),
            (&json!(true), &json!("server"), &json!(true))
        );
        let j = none.to_json(&w, &s, false);
        assert_eq!(
            (&j["enabled"], &j["effective"]["reason"]),
            (&json!(false), &json!("off"))
        );
        let j = row(json!(false)).to_json(&w, &s, true);
        assert_eq!(
            (&j["enabled"], &j["enabled_source"], &j["server_default"]),
            (&json!(false), &json!("own"), &json!(true))
        );
    }

    /// M8.10 §17.5: «как на сервере» при включённом умолчании и без подключения модели — прежняя
    /// причина `no_model`; при выключенном умолчании — `off`.
    #[test]
    fn effective_inherited_no_model_reason() {
        let s = WorksSection::default();
        let w = UserWorks::default();
        let u = UserPreprocess::default();
        let e = effective(&u, &w, &s, true);
        assert!(!e.on);
        assert_eq!(e.reason, Some("no_model"));
        assert_eq!(effective(&u, &w, &s, false).reason, Some(OFF_SETTING));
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

    /// Действующий препроцессинг: настройка, `[works]`, модель задачи `preprocess` (M8.10 §17.6г),
    /// запрет адреса, пауза — своя только у подключения исполнителя (назначено и видам работ),
    /// ничья — у любого.
    #[test]
    fn effective_cases() {
        let s = WorksSection {
            allow_loopback: true,
            ..WorksSection::default()
        };
        let mut u = UserPreprocess {
            enabled: Some(false),
            ..UserPreprocess::default()
        };
        let mut w = UserWorks::default();
        let effective =
            |u: &UserPreprocess, w: &UserWorks, s: &WorksSection| effective(u, w, s, true);
        assert_eq!(effective(&u, &w, &s).reason, Some(OFF_SETTING));
        u.enabled = Some(true);
        assert_eq!(effective(&u, &w, &s).reason, Some("no_model"));
        // одно подключение у всех задач — подключение исполнителя
        w.models = UserModels::all_tasks(conn("192.168.1.5"));
        let works_id = w.models.list[0].id;
        let e = effective(&u, &w, &s);
        assert!(e.on && e.executor, "{e:?}");
        assert_eq!(e.model.as_ref().map(|m| m.id), Some(works_id));
        // модель назначена другим задачам, а не справке — «нет подключения»
        let mut other = w.clone();
        other.models.assign(ModelTask::Preprocess, None);
        assert_eq!(effective(&u, &other, &s).reason, Some("no_model"));
        let paused = |id| Pause {
            class: "auth".into(),
            since: zam_store::time::now(),
            from: None,
            to: None,
            model_id: Some(id),
        };
        // пауза другого подключения исполнителя справку на этом не останавливает (§17.6г п. 3)
        w.pauses = vec![paused(zam_core::Id::new())];
        assert!(effective(&u, &w, &s).on);
        w.pauses = vec![paused(works_id)];
        assert_eq!(effective(&u, &w, &s).reason, Some("paused"));
        // своё подключение справки (только задача `preprocess`) — пауза исполнителя не мешает
        let own = UserModel {
            id: zam_core::Id::new(),
            name: "Справка".into(),
            conn: conn("192.168.1.6"),
        };
        w.models.list.push(own.clone());
        w.models.assign(ModelTask::Preprocess, Some(own.id));
        let e = effective(&u, &w, &s);
        assert!(e.on && !e.executor, "{e:?}");
        assert_eq!(e.model.as_ref().map(|m| m.id), Some(own.id));
        assert_eq!(
            u.to_json(&w, &s, true)["effective"]["conn"],
            json!(own.id),
            "conn — id подключения задачи"
        );
        assert!(u.to_json(&w, &s, true).get("model").is_none());
        // своя пауза справочного подключения его не останавливает
        w.pauses = vec![paused(own.id)];
        assert!(effective(&u, &w, &s).on);
        // пауза без `model_id` при «Модели работ» — её: справочное подключение идёт
        let stray = Pause {
            model_id: None,
            ..paused(works_id)
        };
        w.pauses = vec![stray];
        assert!(effective(&u, &w, &s).on);
        // ничья пауза (и «Модели работ» нет) касается всех задач — справки тоже («Проверка» 1)
        let mut nameless = w.clone();
        nameless.models.list[0].name = "Другое".into();
        let e = effective(&u, &nameless, &s);
        assert_eq!((e.on, e.reason), (false, Some("paused")));
        let lan_only = WorksSection {
            model_access: ModelAccess::Off,
            ..s.clone()
        };
        assert_eq!(
            effective(&u, &w, &lan_only).reason,
            Some("model_access_off")
        );
        let no_loop = WorksSection::default();
        w.models.list.last_mut().unwrap().conn = conn("127.0.0.1");
        assert_eq!(effective(&u, &w, &no_loop).reason, Some("blocked"));
        let disabled = WorksSection {
            enabled: false,
            ..s
        };
        assert_eq!(effective(&u, &w, &disabled).reason, Some("disabled"));
    }
}
