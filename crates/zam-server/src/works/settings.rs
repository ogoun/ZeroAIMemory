//! Настройки исполнителя внутренних работ пользователя `works.*` (M7.3 §6.1 п. 2, §6.2 пп. 1, 5).
//!
//! Хранятся в `user_settings` (`system.db`) рядом с `hooks.*` и `ideas.*`; правит их
//! `PATCH /auth/settings {works: {…}}` ([`crate::api::user_settings`]) — сессия пользователя или
//! администратор, по токену — 403:
//! - [`WORKS_MODE`] — `off | agent | model`; нет строки — `[works] default_mode` (выбор, равный
//!   умолчанию сервера, не хранится);
//! - [`WORKS_KIND_PREFIX`]`<вид>` — переопределение режима вида, `null` — снять;
//! - с M8.10 (§17.6г) подключения — список [`super::models`] (ключ `models`, модель у каждой
//!   задачи); прежний ключ [`WORKS_MODEL`] не читается (только перенос при старте,
//!   [`super::models::boot`]) и не удаляется — откат на 0.0.34 находит подключение прежним;
//! - [`WORKS_LIMITS`] — `{daily_tokens, monthly_tokens}`, не больше потолков `[works]`;
//! - [`WORKS_CHECK`] — `on | off` (нет строки — `on`): ночная проверка базы пользователя;
//! - [`WORKS_PAUSE`] — паузы исполнителя ([`Pause`], своя у каждого подключения — волна
//!   исправлений M8.10): пишет **только сервер** ([`put_pause`], [`drop_pause`]), `PATCH` — 400.
//!   Хранимый вид — одна пауза объектом (как до волны: сервер 0.0.34 после отката её читает),
//!   две и больше — массивом ([`pauses_from`], [`pauses_value`]).
//!
//! Действующий режим вида — чистая функция [`effective_mode`]: режим `model` — у вида, задаче
//! которого назначена модель ([`UserWorks::model_for`]).

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zam_core::Id;
use zam_store::works::WorkKind;
use zam_store::{StoreError, SystemStore};

use super::models::{ModelTask, UserModel, UserModels};
use crate::app::AppState;
use crate::config::{ModelAccess, WorksMode, WorksSection};

/// Общий режим исполнителя пользователя: `off | agent | model`.
pub const WORKS_MODE: &str = "works.mode";
/// Префикс переопределения режима вида: `works.kind.probes`, `works.kind.rules`.
pub const WORKS_KIND_PREFIX: &str = "works.kind.";
/// Прежнее подключение работ ([`ModelConn`], до M8.10): читает только перенос в список
/// подключений ([`super::models::migrate`]); `PATCH` — 400 «поле заменено на models».
pub const WORKS_MODEL: &str = "works.model";
/// Пределы токенов пользователя ([`Limits`]).
pub const WORKS_LIMITS: &str = "works.limits";
/// Ночная проверка базы пользователя: `on | off`.
pub const WORKS_CHECK: &str = "works.check";
/// Паузы исполнителя ([`Pause`]); пишет только сервер.
pub const WORKS_PAUSE: &str = "works.pause";

/// Причина `off` действующего режима: `[works] enabled = false`.
pub const OFF_DISABLED: &str = "disabled";
/// Причина `off` режима `model`: `[works] model_access = "off"`.
pub const OFF_MODEL_ACCESS: &str = "model_access_off";
/// Причина `off` режима `model`: задаче вида не назначена модель (M8.10 §17.6г; до него — нет
/// подключения `works.model`).
pub const OFF_NO_MODEL: &str = "no_model";
/// Причина `off` режима `model`: подключение задачи вида на паузе исполнителя (§6.2 п. 5; M8.10
/// §17.6г п. 3 — пауза своего подключения или пауза без подключения).
pub const OFF_PAUSED: &str = "paused";
/// Причина `off` режима `model`: администратор запретил адрес сохранённого подключения
/// (`model_access`, `allow_loopback` изменены после сохранения; M7.6 §9.9, решение 173) —
/// подключение не удаляется, обращений нет, разрешит снова — пойдут.
pub const OFF_BLOCKED: &str = "blocked";

/// Предел ответа модели по умолчанию и диапазон (§6.2 п. 1).
pub const MAX_TOKENS_DEFAULT: u32 = 4000;
pub const MAX_TOKENS_RANGE: std::ops::RangeInclusive<u32> = 256..=32_000;
/// Имя модели у поставщика — символов.
pub const MODEL_NAME_MAX: usize = 200;
/// `body_extra` — JSON-объект не больше стольких байт.
pub const BODY_EXTRA_MAX_BYTES: usize = 4096;

/// Заголовок авторизации запроса к модели.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelAuth {
    /// `Authorization: Bearer <значение записи Vault>` (у `anthropic` — `x-api-key: <значение>`).
    #[default]
    Key,
    /// Без заголовка (локальный сервер без ключа).
    None,
}

/// Поле предела ответа в теле запроса (§6.2 п. 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenField {
    /// `max_completion_tokens` для `api.openai.com`, иначе `max_tokens`.
    #[default]
    Auto,
    MaxTokens,
    MaxCompletionTokens,
}

/// Базовый адрес модели без `userinfo`, `?…` и `#…`: схема, хост, порт, путь. Хранит настройка
/// (закрепление адреса записи Vault, §6.2 п. 1), разбирает клиент модели (задача 2 плана).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Закреплённый при сохранении подключения адрес записи Vault (§6.2 п. 1).
pub type PinnedAddr = BaseUrl;

/// Подключение к модели (§6.2 п. 1; с M8.10 — запись списка подключений пользователя
/// [`super::models::UserModel`]). `vault` — id записи личного Vault (в JSON — `v:<id>`): адрес —
/// её `data.url` (иначе `data.address`), ключ — её значение.
///
/// Хранимый формат (строка `user_settings`) читается **без** `deny_unknown_fields`, как и
/// [`BaseUrl`] и [`Limits`]: строку, которую записала более новая версия с лишним полем, сервер
/// после отката читает, а не теряет подключение. Строгость — на входе `PATCH`
/// (`api::user_settings`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelConn {
    /// Протокол: `openai` (OpenAI-совместимый Chat Completions) или с M7.6 `anthropic` (родной
    /// Anthropic Messages, §9.2) — [`super::model::Protocol`]. Строкой: незнакомое значение
    /// (записала более новая версия) читается, а вызов не отправляется.
    pub protocol: String,
    #[serde(with = "vault_ref")]
    pub vault: Id,
    /// Имя модели у поставщика (1..=200 символов).
    pub model: String,
    #[serde(default)]
    pub auth: ModelAuth,
    /// Предел ответа (256..=32000).
    #[serde(default = "max_tokens_default")]
    pub max_tokens: u32,
    /// Поле предела; у `anthropic` — только `auto` (предел — всегда `max_tokens`; проверка —
    /// на входе `PATCH`).
    #[serde(default)]
    pub token_field: TokenField,
    /// Слияние в тело запроса верхним уровнем (до 4 КиБ); зарезервированные ключи — по
    /// протоколу ([`super::model::Protocol::reserved_body_keys`]).
    #[serde(default)]
    pub body_extra: Map<String, Value>,
    /// Закреплённый адрес записи Vault (заполняет клиент модели, задача 2 плана).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<PinnedAddr>,
    /// Закреплённый адрес — вне LAN: класс маршрута при закреплении (`PATCH`, §6.2 п. 6; у имени —
    /// по его адресам на момент сохранения). `None` — подключение сохранено до поля: класс — по
    /// хосту без DNS ([`super::egress::assumed_external`]). Для WebUI — поле `external` ответа
    /// настроек ([`conn_view`]); при чтении настроек DNS не спрашивается (задача 8, ревью r1,
    /// решение координатора).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
}

fn max_tokens_default() -> u32 {
    MAX_TOKENS_DEFAULT
}

/// `vault` подключения в JSON — `v:<id>` (как ссылка на запись Vault в выдаче агенту); при
/// чтении принимается и id без буквы.
mod vault_ref {
    use serde::{Deserialize, Deserializer, Serializer};
    use zam_core::Id;

    pub fn serialize<S: Serializer>(id: &Id, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&format_args!("v:{id}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Id, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.strip_prefix("v:")
            .unwrap_or(&s)
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Пределы токенов модели пользователя на сутки и месяц UTC (вход + выход).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub daily_tokens: u64,
    pub monthly_tokens: u64,
}

/// Пауза исполнителя (§6.2 п. 5): класс ошибки и с какого момента; у `vault_changed` — хосты
/// «был → стал» (подтверждает только человек). С M8.10 (§17.6г, раунд правок 1 T13г) —
/// `model_id`: подключение списка `models`, отказ которого поставил паузу ([`Pause::owner`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub class: String,
    #[serde(serialize_with = "zam_store::time::ser_ts", deserialize_with = "de_ts")]
    pub since: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Подключение паузы (M8.10 §17.6г); нет — пауза записана до M8.10 (0.0.34, в том числе
    /// после отката) и не исправлена переносом ([`super::models::fix_pause`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<Id>,
}

impl Pause {
    /// Подключение, которого касается пауза: `model_id`; у паузы без него — подключение
    /// [`super::models::WORKS_MODEL_NAME`] списка `models` (прежний `works.model` после переноса),
    /// нет такого — `None` (пауза ничьего подключения: её снимает первая правка `models` и
    /// следующий старт сервера).
    pub fn owner(&self, models: &UserModels) -> Option<Id> {
        self.model_id.or_else(|| {
            models
                .list
                .iter()
                .find(|m| m.name == super::models::WORKS_MODEL_NAME)
                .map(|m| m.id)
        })
    }

    /// Своя ли это пауза подключения `id` списка `models` ([`Pause::owner`]): снимают её
    /// сохранение и успешная проверка только этого подключения, «был → стал» в ответе
    /// настроек — только у него.
    pub fn concerns(&self, id: Id, models: &UserModels) -> bool {
        self.owner(models) == Some(id)
    }

    /// Останавливает ли пауза задачи подключения `id` (M8.10 §17.6г п. 3): своя пауза
    /// подключения и пауза ничьего подключения (`owner` — `None`: прежняя без «Модели работ»;
    /// её снимает первая правка `models`).
    pub fn stops(&self, id: Id, models: &UserModels) -> bool {
        self.owner(models).is_none_or(|o| o == id)
    }

    /// Вид паузы в ответах (`works.pause`, `works.pauses`, `paused` у `GET /works`): хранимые поля
    /// и `model_id` её подключения ([`Pause::owner`]; `null` — подключения нет).
    pub fn view(&self, models: &UserModels) -> Value {
        let mut v = json!(self);
        v["model_id"] = json!(self.owner(models));
        v
    }
}

/// Паузы из хранимого значения [`WORKS_PAUSE`]: объект — одна (так пишут сервер до волны
/// исправлений M8.10 и одна пауза сейчас), массив — несколько; нечитаемая пауза пропускается.
pub fn pauses_from(value: &Value) -> Vec<Pause> {
    match value {
        Value::Array(a) => a
            .iter()
            .filter_map(|p| serde_json::from_value(p.clone()).ok())
            .collect(),
        Value::Object(_) => serde_json::from_value(value.clone())
            .ok()
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// Хранимое значение [`WORKS_PAUSE`]: нет пауз — `null` (строка удаляется), одна — объектом
/// (сервер 0.0.34 после отката её читает и останавливает работы, как раньше), несколько —
/// массивом (0.0.34 его не читает — паузы нет, следующий отказ ставит её снова) **[решение
/// исполнителя волны M8.10]**.
pub fn pauses_value(pauses: &[Pause]) -> Value {
    match pauses {
        [] => Value::Null,
        [p] => json!(p),
        _ => json!(pauses),
    }
}

fn de_ts<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
    let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
    zam_store::time::parse_ts(&s).map_err(serde::de::Error::custom)
}

/// Настройки исполнителя пользователя (нет строки — умолчание).
#[derive(Debug, Clone, PartialEq)]
pub struct UserWorks {
    /// Общий режим `works.mode`; `None` — `[works] default_mode`.
    pub mode: Option<WorksMode>,
    /// Переопределения режима по видам `works.kind.<вид>`.
    pub kinds: BTreeMap<WorkKind, WorksMode>,
    /// Подключения пользователя и модель у каждой задачи (M8.10 §17.6г, ключ `models`).
    pub models: UserModels,
    pub limits: Option<Limits>,
    /// Ночная проверка базы пользователя (`works.check`; нет строки — `true`).
    pub check: bool,
    /// Паузы исполнителя: не больше одной на подключение (`model_id`), старые первыми.
    pub pauses: Vec<Pause>,
}

impl Default for UserWorks {
    fn default() -> Self {
        UserWorks {
            mode: None,
            kinds: BTreeMap::new(),
            models: UserModels::default(),
            limits: None,
            check: true,
            pauses: Vec::new(),
        }
    }
}

impl UserWorks {
    /// Настройки из строк `user_settings` (ключи `works.*` и `models`; прочие — мимо, прежний
    /// `works.model` — тоже). Нечитаемое значение и неизвестный вид — как без строки.
    pub fn from_rows(rows: &[(String, Value)]) -> UserWorks {
        let mut u = UserWorks::default();
        for (key, value) in rows {
            u.set(key, value);
        }
        u
    }

    /// Значение `value` ключа `key` (как в строке `user_settings`); `null` — снять. Ключ не
    /// `works.*` или нечитаемое значение — без изменений.
    fn set(&mut self, key: &str, value: &Value) {
        let mode = || value.as_str().and_then(WorksMode::parse);
        match key {
            WORKS_MODE => self.mode = mode(),
            super::models::MODELS => self.models = UserModels::from_value(value),
            WORKS_LIMITS => self.limits = serde_json::from_value(value.clone()).ok(),
            WORKS_PAUSE => self.pauses = pauses_from(value),
            WORKS_CHECK => self.check = value.as_str() != Some("off"),
            _ => {
                let Some(kind) = key
                    .strip_prefix(WORKS_KIND_PREFIX)
                    .and_then(WorkKind::parse)
                else {
                    return;
                };
                match mode() {
                    Some(m) => {
                        self.kinds.insert(kind, m);
                    }
                    None => {
                        self.kinds.remove(&kind);
                    }
                }
            }
        }
    }

    /// Те же настройки с правками `edits` (`(ключ, значение)`; `null` — снять).
    pub fn with_edits(&self, edits: &[(String, Value)]) -> UserWorks {
        let mut u = self.clone();
        for (k, v) in edits {
            u.set(k, v);
        }
        u
    }

    /// Действующее значение ключа `works.*` и `models` (JSON, как в строке настройки; нет —
    /// `null`, у `models` — пустой список): у `works.mode` — с умолчанием сервера, у `works.check`
    /// — `on`/`off`.
    pub fn value(&self, key: &str, s: &WorksSection) -> Value {
        match key {
            WORKS_MODE => json!(self.mode.unwrap_or(s.default_mode).as_str()),
            super::models::MODELS => self.models.to_value(),
            WORKS_LIMITS => self.limits.map_or(Value::Null, |l| json!(l)),
            WORKS_PAUSE => pauses_value(&self.pauses),
            WORKS_CHECK => json!(if self.check { "on" } else { "off" }),
            _ => key
                .strip_prefix(WORKS_KIND_PREFIX)
                .and_then(WorkKind::parse)
                .and_then(|k| self.kinds.get(&k))
                .map_or(Value::Null, |m| json!(m.as_str())),
        }
    }

    /// Действующие режимы всех видов ([`WorkKind::ALL`]).
    pub fn effective(&self, s: &WorksSection) -> Vec<(WorkKind, WorksMode, Option<&'static str>)> {
        WorkKind::ALL
            .iter()
            .map(|k| {
                let (m, why) = effective_mode(*k, self, s);
                (*k, m, why)
            })
            .collect()
    }

    /// Подключение, назначенное задаче вида `kind` (M8.10 §17.6г); не назначено — `None`.
    pub fn model_for(&self, kind: WorkKind) -> Option<&UserModel> {
        self.models.for_task(ModelTask::of_kind(kind))
    }

    /// Своя пауза подключения `id` ([`Pause::concerns`]): её снимают сохранение и проверка
    /// подключения, «был → стал» — у него.
    pub fn own_pause(&self, id: Id) -> Option<&Pause> {
        self.pauses.iter().find(|p| p.concerns(id, &self.models))
    }

    /// Пауза, которая останавливает задачи подключения `id` ([`Pause::stops`]): своя или
    /// ничья; нет — `None`.
    pub fn pause_for(&self, id: Id) -> Option<&Pause> {
        self.pauses.iter().find(|p| p.stops(id, &self.models))
    }

    /// Пауза, которая останавливает справку подключения `id` (`executor` — оно назначено и видам
    /// работ): своя — только у исполнителя (справочное подключение паузу не ставит), ничья
    /// ([`Pause::owner`] — `None`) — у любого: она касается всех задач (решение контроллера,
    /// «Проверка» M8.10 цикл 1).
    pub fn pause_for_preprocess(&self, id: Id, executor: bool) -> Option<&Pause> {
        self.pauses
            .iter()
            .find(|p| p.owner(&self.models).is_none_or(|o| executor && o == id))
    }

    /// Запрещает ли политика сервера `s` закреплённый адрес подключения задачи вида `kind` — без
    /// DNS ([`conn_blocked`]). Подключения или закреплённого адреса нет — `None`.
    pub fn model_blocked(
        &self,
        kind: WorkKind,
        s: &WorksSection,
    ) -> Option<super::egress::BlockReason> {
        conn_blocked(&self.model_for(kind)?.conn, s)
    }

    /// Поле `works` ответа настроек: общий режим (с умолчанием сервера), переопределения видов,
    /// пределы, проверка, паузы `pauses` (каждая с `model_id` своего подключения —
    /// [`Pause::view`]: у прежней паузы без него — «Модель работ»; `null` — подключения нет),
    /// `pause` — первая из них (`null` — пауз нет; клиенты до волны исправлений M8.10) и
    /// действующий режим каждого вида с причиной `off`. Подключений здесь нет (M8.10 §17.6г: поле
    /// `models` ответа, [`UserModels::to_json`]).
    pub fn to_json(&self, s: &WorksSection) -> Value {
        let kinds: Map<String, Value> = self
            .kinds
            .iter()
            .map(|(k, m)| (k.as_str().to_string(), json!(m.as_str())))
            .collect();
        let effective: Map<String, Value> = self
            .effective(s)
            .into_iter()
            .map(|(k, m, why)| {
                (
                    k.as_str().to_string(),
                    json!({"mode": m.as_str(), "reason": why}),
                )
            })
            .collect();
        json!({
            "mode": self.value(WORKS_MODE, s),
            "kinds": kinds,
            "limits": self.value(WORKS_LIMITS, s),
            "check": self.value(WORKS_CHECK, s),
            "pause": self.pauses.first().map_or(Value::Null, |p| p.view(&self.models)),
            "pauses": self.pauses.iter().map(|p| p.view(&self.models)).collect::<Vec<_>>(),
            "effective": effective,
        })
    }
}

/// Запрещает ли политика сервера `s` закреплённый адрес сохранённого подключения `m` — без DNS
/// (M7.6 §9.9, решение 173: администратор сузил `model_access` или снял `allow_loopback` после
/// сохранения): класс — [`super::egress::assumed_reach`], проверка — та же
/// [`super::egress::check`], что перед обращением. Имя, которое теперь разрешается в запрещённый
/// адрес, ловит проверка маршрута обращения (пауза `blocked`). Закреплённого адреса нет — `None`.
pub fn conn_blocked(m: &ModelConn, s: &WorksSection) -> Option<super::egress::BlockReason> {
    let p = m.pinned.as_ref()?;
    let reach = super::egress::assumed_reach(&p.host, m.external);
    super::egress::check(reach, &p.scheme, super::egress::Policy::of(s)).err()
}

/// Хост и «вне LAN» подключения `m` без DNS (WebUI: постоянная плашка «данные уходят за пределы
/// локальной сети», §6.9 п. 1): `pause` — пауза **этого** подключения ([`Pause::concerns`],
/// отбирает вызывающий); на паузе `vault_changed` — по «стал» (`pause.to`: после подтверждения
/// данные уйдут туда; имя — считается внешним, адреса не проверены), иначе — по закреплённому
/// адресу и классу, сохранённому при закреплении (`external`; нет — по хосту: литерал — по
/// диапазонам, `localhost` — нет, имя — да). Адреса нет — `(None, false)`.
pub fn conn_reach(m: &ModelConn, pause: Option<&Pause>) -> (Option<String>, bool) {
    let changed = pause
        .filter(|p| p.class == super::model::CallClass::VaultChanged.as_str())
        .and_then(|p| p.to.as_deref())
        .and_then(|to| super::egress::parse_base_url(to).ok());
    if let Some(b) = changed {
        return (
            Some(super::egress::host_label(&b)),
            super::egress::assumed_external(&b.host),
        );
    }
    match &m.pinned {
        Some(p) => (
            Some(super::egress::host_label(p)),
            m.external
                .unwrap_or_else(|| super::egress::assumed_external(&p.host)),
        ),
        None => (None, false),
    }
}

/// Подключение для ответа настроек: хранимые поля и для показа (не хранятся, в `PATCH` не
/// принимаются) — `host` (хост адреса, как в предупреждении `models_external`), `external` (вне
/// LAN, [`conn_reach`]; `pause` — пауза этого подключения) и с M7.6 `blocked` — причина запрета
/// адреса политикой сервера ([`conn_blocked`]: `model_access_off`, `model_access_lan`,
/// `loopback_requires_admin`, `http_external`) или `null`. Ключ записи Vault наружу не уходит —
/// только ссылка `v:<id>`.
pub fn conn_view(m: &ModelConn, pause: Option<&Pause>, s: &WorksSection) -> Value {
    let mut v = json!(m);
    let (host, external) = conn_reach(m, pause);
    v["host"] = json!(host);
    v["external"] = json!(external);
    v["blocked"] = json!(conn_blocked(m, s).map(super::egress::BlockReason::as_str));
    v
}

/// Действующий режим вида `kind` (§6.1 п. 2): вид пользователя → общий режим пользователя →
/// `[works] default_mode`; `enabled = false` — `off` у всех; `model` при `model_access = "off"`,
/// без модели задачи вида (M8.10 §17.6г, [`UserWorks::model_for`]), при адресе её подключения,
/// запрещённом политикой сервера (M7.6, решение 173: [`UserWorks::model_blocked`], причина
/// [`OFF_BLOCKED`]), или на паузе её подключения (M8.10 §17.6г п. 3, [`UserWorks::pause_for`]:
/// пауза другого подключения вид не останавливает) — `off`. Второе — причина `off` (`None` —
/// режим выбран или `off` выбран явно).
pub fn effective_mode(
    kind: WorkKind,
    u: &UserWorks,
    s: &WorksSection,
) -> (WorksMode, Option<&'static str>) {
    if !s.enabled {
        return (WorksMode::Off, Some(OFF_DISABLED));
    }
    let m = u
        .kinds
        .get(&kind)
        .copied()
        .or(u.mode)
        .unwrap_or(s.default_mode);
    if m != WorksMode::Model {
        return (m, None);
    }
    if s.model_access == ModelAccess::Off {
        return (WorksMode::Off, Some(OFF_MODEL_ACCESS));
    }
    let Some(m) = u.model_for(kind) else {
        return (WorksMode::Off, Some(OFF_NO_MODEL));
    };
    if conn_blocked(&m.conn, s).is_some() {
        return (WorksMode::Off, Some(OFF_BLOCKED));
    }
    if u.pause_for(m.id).is_some() {
        return (WorksMode::Off, Some(OFF_PAUSED));
    }
    (WorksMode::Model, None)
}

/// Настройки исполнителя пользователя одним чтением `user_settings`.
pub async fn load(system: &SystemStore, user: Id) -> Result<UserWorks, StoreError> {
    Ok(UserWorks::from_rows(&system.user_settings(user).await?))
}

/// Заменяет все паузы исполнителя пользователя одной (`Some`) или снимает все (`None`) — сброс и
/// подготовка тестов; сервер ставит и снимает паузы по одной ([`put_pause`], [`drop_pause`]).
/// После записи — сброс кэша настроек процесса (`AppState::user_flags`), как у `PATCH`.
pub async fn set_pause(st: &AppState, user: Id, pause: Option<Pause>) -> Result<(), StoreError> {
    let pauses: Vec<Pause> = pause.into_iter().collect();
    let written = st
        .system
        .set_user_settings(user, vec![(WORKS_PAUSE.to_string(), pauses_value(&pauses))])
        .await;
    // и при ошибке: дошла ли запись до базы, неизвестно
    st.user_flags.invalidate(user);
    written.map(|_| ())
}

/// Ставит паузу `pause` (M8.10 §17.6г п. 3–4; волна исправлений — паузы по подключениям):
/// заменяет паузу того же `model_id`, паузы других подключений остаются. Решение — по строкам
/// настроек в транзакции записи (T13г N1): подключение `model_id` уже не исполнитель (удалено
/// или снято со всех видов работ, пока шло обращение) — паузы нет, итог `false`. После записи —
/// сброс кэша настроек процесса.
pub async fn put_pause(st: &AppState, user: Id, pause: Pause) -> Result<bool, StoreError> {
    let written = st
        .system
        .update_user_setting(user, WORKS_PAUSE, move |rows| {
            let u = UserWorks::from_rows(rows);
            if pause.model_id.is_some_and(|id| !u.models.executor(id)) {
                return (None, false);
            }
            let mut pauses = u.pauses;
            pauses.retain(|p| p.model_id != pause.model_id);
            pauses.push(pause);
            (Some(pauses_value(&pauses)), true)
        })
        .await;
    st.user_flags.invalidate(user);
    written
}

/// Снимает паузу, равную `expect` (снимок, по которому решили её снять), — по текущей строке
/// в транзакции записи (рецензия C Minor 5): паузу, которую исполнитель поставил заново после
/// снимка, не стирает. Итог — снята ли. После записи — сброс кэша настроек процесса.
pub async fn drop_pause(st: &AppState, user: Id, expect: &Pause) -> Result<bool, StoreError> {
    let expect = expect.clone();
    let written = st
        .system
        .update_user_setting(user, WORKS_PAUSE, move |rows| {
            let mut pauses = UserWorks::from_rows(rows).pauses;
            let Some(i) = pauses.iter().position(|p| *p == expect) else {
                return (None, false);
            };
            pauses.remove(i);
            (Some(pauses_value(&pauses)), true)
        })
        .await;
    st.user_flags.invalidate(user);
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> ModelConn {
        ModelConn {
            protocol: "openai".into(),
            vault: Id::new(),
            model: "qwen".into(),
            auth: ModelAuth::Key,
            max_tokens: MAX_TOKENS_DEFAULT,
            token_field: TokenField::Auto,
            body_extra: Map::new(),
            pinned: None,
            external: None,
        }
    }

    fn pause() -> Pause {
        Pause {
            class: "auth".into(),
            since: "2026-11-23T01:00:00Z".parse().unwrap(),
            from: None,
            to: None,
            model_id: None,
        }
    }

    /// §6.1 п. 2: вид пользователя → общий режим пользователя → `default_mode`; `enabled =
    /// false` — `off` у всех с причиной; `model` при `model_access = "off"`, без подключения и
    /// на паузе — `off` с причиной; `agent` пауза не трогает.
    #[test]
    fn works_mode_resolution_cases() {
        use WorksMode::{Agent, Model, Off};
        let s = WorksSection::default();
        let mut u = UserWorks::default();
        // нет строк — умолчание сервера
        assert_eq!(effective_mode(WorkKind::Probes, &u, &s), (Off, None));
        let agent_default = WorksSection {
            default_mode: Agent,
            ..s.clone()
        };
        assert_eq!(
            effective_mode(WorkKind::Rules, &u, &agent_default),
            (Agent, None)
        );
        // общий режим пользователя — поверх умолчания
        u.mode = Some(Off);
        assert_eq!(
            effective_mode(WorkKind::Rules, &u, &agent_default),
            (Off, None)
        );
        u.mode = Some(Agent);
        assert_eq!(effective_mode(WorkKind::Rules, &u, &s), (Agent, None));
        // вид пользователя — поверх общего
        u.kinds.insert(WorkKind::Probes, Off);
        assert_eq!(effective_mode(WorkKind::Probes, &u, &s), (Off, None));
        assert_eq!(effective_mode(WorkKind::Rules, &u, &s), (Agent, None));
        // общий выключатель
        let disabled = WorksSection {
            enabled: false,
            ..s.clone()
        };
        for k in WorkKind::ALL {
            assert_eq!(effective_mode(*k, &u, &disabled), (Off, Some(OFF_DISABLED)));
        }
        // `model`: без модели задачи вида, при `model_access = off`, на паузе
        u.kinds.insert(WorkKind::Probes, Model);
        assert_eq!(
            effective_mode(WorkKind::Probes, &u, &s),
            (Off, Some(OFF_NO_MODEL))
        );
        u.models = UserModels::all_tasks(conn());
        assert_eq!(effective_mode(WorkKind::Probes, &u, &s), (Model, None));
        // M8.10 §17.6г: модель назначена другой задаче — у этого вида `no_model`
        let mut only_tidy = u.clone();
        only_tidy.models.assign(ModelTask::Probes, None);
        assert_eq!(
            effective_mode(WorkKind::Probes, &only_tidy, &s),
            (Off, Some(OFF_NO_MODEL))
        );
        only_tidy.kinds.insert(WorkKind::Tidy, Model);
        assert_eq!(
            effective_mode(WorkKind::Tidy, &only_tidy, &s),
            (Model, None)
        );
        let no_model = WorksSection {
            model_access: ModelAccess::Off,
            ..s.clone()
        };
        assert_eq!(
            effective_mode(WorkKind::Probes, &u, &no_model),
            (Off, Some(OFF_MODEL_ACCESS))
        );
        let lan = WorksSection {
            model_access: ModelAccess::Lan,
            ..s.clone()
        };
        assert_eq!(effective_mode(WorkKind::Probes, &u, &lan), (Model, None));
        u.pauses = vec![pause()];
        assert_eq!(
            effective_mode(WorkKind::Probes, &u, &s),
            (Off, Some(OFF_PAUSED))
        );
        // пауза — только у модели: агентский вид идёт
        assert_eq!(effective_mode(WorkKind::Rules, &u, &s), (Agent, None));
        // `default_mode = model` без подключения — тоже `off` с причиной
        let v = UserWorks::default();
        let model_default = WorksSection {
            default_mode: Model,
            ..s
        };
        assert_eq!(
            effective_mode(WorkKind::Rules, &v, &model_default),
            (Off, Some(OFF_NO_MODEL))
        );
    }

    /// Строки `user_settings` → [`UserWorks`] и обратно ([`UserWorks::value`]): `vault` — `v:<id>`;
    /// нечитаемые значения и неизвестный вид — как без строки; `works.check` — `on`, пока нет
    /// `off`. M8.10 §17.6г: подключения — строка `models`, прежний `works.model` не читается.
    #[test]
    fn rows_roundtrip_and_garbage() {
        let s = WorksSection::default();
        let c = conn();
        let models = UserModels::all_tasks(c.clone());
        let rows = vec![
            (super::super::models::MODELS.to_string(), models.to_value()),
            (WORKS_MODE.to_string(), json!("agent")),
            ("works.kind.probes".to_string(), json!("model")),
            ("works.kind.future".to_string(), json!("agent")),
            ("works.kind.rules".to_string(), json!("bogus")),
            (WORKS_MODEL.to_string(), json!(c)),
            (
                WORKS_LIMITS.to_string(),
                json!({"daily_tokens": 1, "monthly_tokens": 2}),
            ),
            (WORKS_CHECK.to_string(), json!("off")),
            (WORKS_PAUSE.to_string(), json!(pause())),
            ("hooks.prompt".to_string(), json!(false)),
        ];
        let u = UserWorks::from_rows(&rows);
        assert_eq!(u.mode, Some(WorksMode::Agent));
        assert_eq!(
            u.kinds,
            BTreeMap::from([(WorkKind::Probes, WorksMode::Model)])
        );
        assert_eq!(u.model_for(WorkKind::Rules).map(|m| &m.conn), Some(&c));
        assert_eq!(u.models, models);
        assert_eq!(
            u.limits,
            Some(Limits {
                daily_tokens: 1,
                monthly_tokens: 2
            })
        );
        assert!(!u.check);
        assert_eq!(u.pauses, vec![pause()]);
        assert_eq!(
            u.value(super::super::models::MODELS, &s)["list"][0]["vault"],
            json!(format!("v:{}", c.vault))
        );
        // прежний ключ подключения не читается (только перенос при старте)
        let old = UserWorks::from_rows(&[(WORKS_MODEL.to_string(), json!(c))]);
        assert!(old.models.list.is_empty() && old.model_for(WorkKind::Rules).is_none());
        assert_eq!(u.value("works.kind.probes", &s), json!("model"));
        assert_eq!(u.value("works.kind.rules", &s), Value::Null);
        assert_eq!(
            u.value(WORKS_PAUSE, &s)["since"],
            "2026-11-23T01:00:00.000000Z"
        );
        let garbage = UserWorks::from_rows(&[
            (WORKS_MODE.to_string(), json!(1)),
            (WORKS_MODEL.to_string(), json!({"model": "x"})),
            (WORKS_CHECK.to_string(), json!("on")),
        ]);
        assert_eq!(garbage, UserWorks::default());
        // id записи Vault без буквы читается так же
        let mut raw = json!(c);
        raw["vault"] = json!(c.vault.to_string());
        assert_eq!(serde_json::from_value::<ModelConn>(raw).unwrap(), c);
        // правки поверх: `null` снимает
        let v = u.with_edits(&[
            ("works.kind.probes".to_string(), Value::Null),
            (WORKS_MODE.to_string(), Value::Null),
        ]);
        assert!(v.kinds.is_empty() && v.mode.is_none());
        assert_eq!(v.value(WORKS_MODE, &s), json!("off"));
    }

    /// Ревью r1, Minor 3: хранимые строки, записанные более новой версией с лишними полями
    /// (подключение, закреплённый адрес, пределы, пауза), читаются — подключение не пропадает
    /// после отката; строгость — только у входа `PATCH`.
    #[test]
    fn stored_rows_tolerate_unknown_fields() {
        let mut c = conn();
        c.pinned = Some(BaseUrl {
            scheme: "http".into(),
            host: "192.0.2.10".into(),
            port: 8080,
            path: "/v1".into(),
        });
        let mut raw = json!(c);
        raw["future_field"] = json!({"x": 1});
        raw["pinned"]["ip"] = json!("192.0.2.10");
        let mut models = UserModels::all_tasks(c.clone()).to_value();
        let id = models["list"][0]["id"].clone();
        raw["id"] = id;
        raw["name"] = json!("Модель работ");
        models["list"][0] = raw;
        let rows = vec![
            (super::super::models::MODELS.to_string(), models),
            (
                WORKS_LIMITS.to_string(),
                json!({"daily_tokens": 1, "monthly_tokens": 2, "weekly_tokens": 3}),
            ),
            (
                WORKS_PAUSE.to_string(),
                json!({"class": "auth", "since": "2026-11-23T01:00:00.000000Z", "note": "x"}),
            ),
        ];
        let u = UserWorks::from_rows(&rows);
        assert_eq!(u.model_for(WorkKind::Probes).map(|m| &m.conn), Some(&c));
        assert_eq!(
            u.limits,
            Some(Limits {
                daily_tokens: 1,
                monthly_tokens: 2
            })
        );
        assert_eq!(u.pauses, vec![pause()]);
    }

    fn pinned(scheme: &str, host: &str, port: u16) -> PinnedAddr {
        BaseUrl {
            scheme: scheme.into(),
            host: host.into(),
            port,
            path: "/v1".into(),
        }
    }

    /// Задача 8, ревью r1 (I1): «вне LAN» подключения в ответе настроек — без DNS: литерал LAN и
    /// внешний — по диапазонам, имя — по классу, сохранённому при закреплении (нет поля — имя
    /// считается внешним), на паузе `vault_changed` — по «стал»; поле и хост — только в ответе.
    /// M7.6 (решение 173): запрет адреса сохранённого подключения политикой сервера — без DNS:
    /// литерал — по диапазонам, `localhost` — петля, имя — по классу закрепления (нет — внешнее);
    /// действующий режим `model` — `off` с причиной `blocked`, у `model_access = "off"` — своя.
    #[test]
    fn model_blocked_by_policy_without_dns() {
        use crate::config::ModelAccess::{Lan, Off};
        let u = |host: &str, scheme: &str, external: Option<bool>| UserWorks {
            mode: Some(WorksMode::Model),
            models: UserModels::all_tasks(ModelConn {
                pinned: Some(pinned(scheme, host, 8080)),
                external,
                ..conn()
            }),
            ..UserWorks::default()
        };
        let s = |access, allow_loopback| WorksSection {
            model_access: access,
            allow_loopback,
            ..WorksSection::default()
        };
        let reason = |u: &UserWorks, s: &WorksSection| {
            u.model_blocked(WorkKind::Probes, s).map(|r| r.as_str())
        };
        let any = WorksSection::default();
        // петля: литерал и `localhost` — только с `allow_loopback`
        for host in ["127.0.0.1", "localhost"] {
            let w = u(host, "http", None);
            assert_eq!(reason(&w, &any), Some("loopback_requires_admin"), "{host}");
            assert_eq!(reason(&w, &s(ModelAccess::Any, true)), None, "{host}");
        }
        // вне LAN: литерал и имя с классом закрепления «вне LAN» или без него — не при `lan`
        for w in [
            u("203.0.113.10", "https", Some(true)),
            u("api.example.com", "https", Some(true)),
            u("api.example.com", "https", None),
        ] {
            assert_eq!(reason(&w, &any), None);
            assert_eq!(reason(&w, &s(Lan, false)), Some("model_access_lan"));
        }
        // имя, закреплённое в LAN, и литерал LAN — можно при `lan`
        assert_eq!(
            reason(&u("llm.example.com", "http", Some(false)), &s(Lan, false)),
            None
        );
        assert_eq!(
            reason(&u("10.203.113.7", "http", None), &s(Lan, false)),
            None
        );
        // `off` — у любого адреса; действующий режим — своя причина раньше запрета адреса
        let w = u("10.203.113.7", "http", None);
        assert_eq!(reason(&w, &s(Off, false)), Some("model_access_off"));
        assert_eq!(
            effective_mode(WorkKind::Probes, &w, &s(Off, false)),
            (WorksMode::Off, Some(OFF_MODEL_ACCESS))
        );
        let ext = u("203.0.113.10", "https", Some(true));
        assert_eq!(
            effective_mode(WorkKind::Probes, &ext, &s(Lan, false)),
            (WorksMode::Off, Some(OFF_BLOCKED))
        );
        assert_eq!(
            effective_mode(WorkKind::Probes, &ext, &any),
            (WorksMode::Model, None)
        );
        let view = |w: &UserWorks, s: &WorksSection| w.models.to_json(&w.pauses, s);
        assert_eq!(
            view(&ext, &s(Lan, false))["list"][0]["blocked"],
            json!("model_access_lan")
        );
        assert_eq!(view(&ext, &any)["list"][0]["blocked"], Value::Null);
    }

    #[test]
    fn model_external_view_without_dns() {
        let s = WorksSection::default();
        let view = |c: ModelConn, pause: Option<Pause>| {
            let v = conn_view(&c, pause.as_ref(), &s);
            (v["host"].clone(), v["external"].clone())
        };
        let with = |p: PinnedAddr, external: Option<bool>| ModelConn {
            pinned: Some(p),
            external,
            ..conn()
        };
        // литерал LAN и внешний — по диапазонам (и без сохранённого класса)
        assert_eq!(
            view(with(pinned("http", "192.168.1.20", 8080), None), None),
            (json!("192.168.1.20:8080"), json!(false))
        );
        assert_eq!(
            view(with(pinned("https", "203.0.113.10", 443), Some(true)), None),
            (json!("203.0.113.10"), json!(true))
        );
        // имя — по классу закрепления; без него — внешнее (адреса не проверены)
        let name = pinned("https", "api.example.com", 443);
        assert_eq!(
            view(with(name.clone(), Some(true)), None),
            (json!("api.example.com"), json!(true))
        );
        assert_eq!(view(with(name.clone(), Some(false)), None).1, json!(false));
        assert_eq!(view(with(name, None), None).1, json!(true));
        assert_eq!(
            view(with(pinned("http", "localhost", 8080), None), None).1,
            json!(false)
        );
        // пауза `vault_changed` этого подключения — по «стал» (чья пауза — отбирает вызывающий,
        // [`pause_owner_and_view`])
        let changed = Pause {
            class: "vault_changed".into(),
            from: Some("http://192.168.1.20:8080/v1".into()),
            to: Some("https://203.0.113.10/v1".into()),
            ..pause()
        };
        assert_eq!(
            view(
                with(pinned("http", "192.168.1.20", 8080), Some(false)),
                Some(changed)
            ),
            (json!("203.0.113.10"), json!(true))
        );
        // пауза другого класса — по закреплённому
        assert_eq!(
            view(
                with(pinned("http", "192.168.1.20", 8080), Some(false)),
                Some(pause())
            )
            .1,
            json!(false)
        );
        // поля показа не хранятся: значение настройки (сравнение правки, аудит) — без них
        let u = UserWorks {
            models: UserModels::all_tasks(with(pinned("http", "192.168.1.20", 8080), Some(false))),
            ..UserWorks::default()
        };
        let stored = &u.value(super::super::models::MODELS, &s)["list"][0];
        assert!(
            stored.get("host").is_none() && stored["external"] == json!(false),
            "{stored}"
        );
        assert_eq!(
            u.models.to_json(&[], &s)["list"][0]["host"],
            json!("192.168.1.20:8080")
        );
        // M8.10 §17.6г: подключений в поле `works` ответа нет
        assert!(u.to_json(&s).get("model").is_none());
    }

    /// M8.10 §17.6г (раунд правок 1 T13г, Critical 1): пауза касается подключения своего
    /// `model_id`; без него (записана до M8.10) — подключения «Модель работ», нет такого — ничьего.
    /// В ответе настроек «стал» паузы `vault_changed` — только у её подключения.
    #[test]
    fn pause_owner_and_view() {
        let c = |host: &str| ModelConn {
            pinned: Some(pinned("http", host, 8080)),
            external: Some(false),
            ..conn()
        };
        let mut models = UserModels::all_tasks(c("192.168.1.20"));
        let a = models.list[0].id;
        let b = Id::new();
        models.list.push(UserModel {
            id: b,
            name: "Вторая".into(),
            conn: c("192.168.1.21"),
        });
        let own = Pause {
            model_id: Some(b),
            ..pause()
        };
        assert_eq!(own.owner(&models), Some(b));
        assert!(own.concerns(b, &models) && !own.concerns(a, &models));
        // прежняя пауза — подключение «Модель работ» (`all_tasks` даёт это имя)
        assert_eq!(pause().owner(&models), Some(a));
        let mut renamed = models.clone();
        renamed.list[0].name = "Своя".into();
        assert_eq!(pause().owner(&renamed), None);
        // «стал» — только у подключения паузы
        let changed = Pause {
            class: "vault_changed".into(),
            from: Some("http://192.168.1.21:8080/v1".into()),
            to: Some("https://203.0.113.10/v1".into()),
            model_id: Some(b),
            ..pause()
        };
        let j = models.to_json(std::slice::from_ref(&changed), &WorksSection::default());
        assert_eq!(j["list"][0]["host"], json!("192.168.1.20:8080"), "{j}");
        assert_eq!(
            (&j["list"][1]["host"], &j["list"][1]["external"]),
            (&json!("203.0.113.10"), &json!(true)),
            "{j}"
        );
        // хранимый вид: `model_id` есть — пишется, нет — поля нет (откат читает паузу)
        assert_eq!(json!(changed)["model_id"], json!(b));
        assert!(json!(pause()).get("model_id").is_none());
    }

    /// Волна исправлений M8.10 (§17.6г п. 3): пауза своя у подключения — останавливает только
    /// виды, чья задача назначена её подключению; паузы двух подключений живут вместе; пауза без
    /// подключения останавливает все виды в режиме `model`. Хранимый вид: одна — объектом (как до
    /// волны), две — массивом; оба читаются.
    #[test]
    fn pauses_per_connection() {
        use WorksMode::{Model, Off};
        let s = WorksSection::default();
        let mut u = UserWorks {
            mode: Some(Model),
            models: UserModels::all_tasks(conn()),
            ..UserWorks::default()
        };
        u.models.list[0].name = "A".into();
        let a = u.models.list[0].id;
        let b = Id::new();
        u.models.list.push(UserModel {
            id: b,
            name: "B".into(),
            conn: conn(),
        });
        u.models.assign(ModelTask::Tidy, Some(b));
        let of = |id: Id, class: &str| Pause {
            class: class.into(),
            model_id: Some(id),
            ..pause()
        };
        // пауза A: стоят виды A, уборка (B) идёт
        u.pauses = vec![of(a, "auth")];
        assert_eq!(
            effective_mode(WorkKind::Probes, &u, &s),
            (Off, Some(OFF_PAUSED))
        );
        assert_eq!(effective_mode(WorkKind::Tidy, &u, &s), (Model, None));
        assert_eq!(u.pause_for(b), None);
        assert_eq!(u.own_pause(a), Some(&of(a, "auth")));
        // паузы обоих: стоят все; своя у каждого
        u.pauses.push(of(b, "not_found"));
        assert_eq!(
            effective_mode(WorkKind::Tidy, &u, &s),
            (Off, Some(OFF_PAUSED))
        );
        assert_eq!(u.own_pause(b).map(|p| p.class.as_str()), Some("not_found"));
        // хранимый вид: две — массивом, одна — объектом, нет — `null`; оба читаются
        let two = pauses_value(&u.pauses);
        assert!(two.is_array(), "{two}");
        assert_eq!(pauses_from(&two), u.pauses);
        let one = pauses_value(&u.pauses[..1]);
        assert_eq!(one, json!(of(a, "auth")));
        assert_eq!(pauses_from(&one), vec![of(a, "auth")]);
        assert_eq!(pauses_value(&[]), Value::Null);
        assert!(pauses_from(&Value::Null).is_empty());
        // нечитаемая пауза массива пропускается
        assert_eq!(
            pauses_from(&json!([json!(of(b, "auth")), {"class": 1}])),
            vec![of(b, "auth")]
        );
        // ответ: `pauses` — все с `model_id`, `pause` — первая
        let j = u.to_json(&s);
        assert_eq!(j["pauses"].as_array().map(Vec::len), Some(2), "{j}");
        assert_eq!(j["pauses"][1]["model_id"], json!(b), "{j}");
        assert_eq!(j["pause"]["model_id"], json!(a), "{j}");
        // пауза без подключения («Модели работ» нет — ничья) останавливает все виды `model`
        u.pauses = vec![pause()];
        assert_eq!(pause().owner(&u.models), None);
        for k in [WorkKind::Probes, WorkKind::Tidy] {
            assert_eq!(effective_mode(k, &u, &s), (Off, Some(OFF_PAUSED)), "{k:?}");
        }
        assert_eq!(u.to_json(&s)["pause"]["model_id"], Value::Null);
    }
}
