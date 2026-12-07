//! Настройки пользователя на сервере (§10.3 «Настройки», решение контроллера R5, задача 13 M4):
//! переключатели типов подсказок хуков `hooks.<тип>`, с M5.7 (§8) выключатель проактивности
//! идей `ideas.proactive`, с M6.5 (§7) режим идей `ideas.mode`, с M7.3 (§6.1 п. 2) настройки
//! исполнителя внутренних работ `works.*` ([`crate::works::settings`]), после аудита 0.0.21-m8 —
//! пороги Rules `rules.warn_count` и `rules.warn_tokens` (предупреждение `rules_heavy`; число
//! правил дайджеста — не меньше порога числа, [`UserFlags::rules_max`]), с M8.4 (§2, §11) —
//! локальный препроцессинг запроса `preprocess.*` ([`crate::preprocess::settings`]), с M8.10
//! (§17.6г) — подключения моделей и модель у каждой задачи `models` ([`crate::works::models`]).
//!
//! - Хранение — `system.db`, таблица `user_settings` (миграция 0007): настройка — часть учётной
//!   записи, как пароль и токены, а не память; читается без открытия базы пользователя
//!   **[решение исполнителя, задача 13 M4]**.
//! - Ключи — `hooks.session_start | hooks.prompt | hooks.pre_tool | hooks.post_tool |
//!   hooks.checkpoint` и с M4.5 (§9.6) `hooks.subagent_start | hooks.file_context |
//!   hooks.session_journal | hooks.recovery`, с M5.6 (§10) `hooks.code_map`, значение — `bool`;
//!   нет строки — `true` (новые ключи у старых пользователей включены); `ideas.proactive` —
//!   `bool`, нет строки — `true`, действует вместе с `[ideas] proactive` сервера;
//!   `ideas.mode` — строка `review | propose`, нет строки — `[ideas] default_mode` сервера;
//!   `rules.warn_count` — целое [`RULES_COUNT_RANGE`], нет строки — 10, `rules.warn_tokens` —
//!   целое [`RULES_TOKENS_RANGE`], нет строки — 1500 (значение умолчания не хранится).
//! - `GET/PATCH /auth/settings` — свои (сессия пользователя; администратор — своего
//!   пользователя); по токену — 403: агент свои подсказки не выключает.
//!   `GET/PATCH /admin/users/{id}/settings` — администратор, любой пользователь.
//! - `PATCH {hooks?: {<тип>: bool, …}, ideas?: {proactive?: bool, mode?: "review"|"propose"},
//!   rules?: {warn_count?: int, warn_tokens?: int} (не целое — 400, вне диапазона — 422),
//!   works?: {mode?, kinds?: {<вид>: режим | null}, limits?: {…} | null, check?: "on"|"off"}}`:
//!   неизвестный тип или поле, значение не того типа (в том числе `null` там, где снимать нечего)
//!   и пустая правка — 400; строка `ideas.mode` не из `review | propose` и строка режима или
//!   `works.check` не из своих значений — 422; `works.pause` — 400 (паузу пишет сервер);
//!   `works.model` — 400 «поле заменено на models» (M8.10 §17.6г); режим `model` без модели
//!   задачи вида или при `[works] model_access = "off"`, пределы выше потолков `[works]` — 422.
//!   Ответ — все настройки `{hooks: {…}, ideas: {proactive, mode}, works: {…}, preprocess: {…},
//!   models: {…}, warnings?}`. Аудит `user.settings.update {key, from, to}` на каждое изменение
//!   (у `models` — записи списка без `body_extra`). `PATCH`, сменивший действующий режим вида (в
//!   том числе правкой `models`), зовёт снятие его открытых работ
//!   ([`crate::works::queue::on_mode_change`]).
//! - `PATCH {models?: {add? | update? | remove?, for?}}` (M8.10 §17.6г п. 6): список подключений
//!   пользователя (до 8; запись — подключение, `id` выдаёт сервер, `name` 1–60 символов без
//!   управляющих, уникально без учёта регистра) и назначения задачам `for: {<задача>: id |
//!   "new" | null}` (`"new"` — подключение `add` этого же запроса). Одна операция над списком за
//!   запрос, не тот тип, пустой `models` или `for` — 400; неизвестная задача или `id`, имя, больше
//!   8 — 422.
//!   Подключение (M7.3 §6.2 пп. 1, 6; поле ошибок — `models.<id|new>.<поле>`): протокол не
//!   `openai | anthropic`, ключи сервера в `body_extra`, адрес записи Vault с `userinfo`, `?` или
//!   `#`, `http` вне LAN, петля и свои адреса сервера без `[works] allow_loopback`, вне LAN при
//!   `model_access = "lan"`, неизвестная запись Vault — 422; адрес закрепляется (`pinned`),
//!   изменённый адрес той же записи — 409 с подтверждением `confirm_url` (у подключения
//!   исполнителя — с паузой `vault_changed`), вне LAN — `warnings: ["models_external: <id>
//!   <хост>"]` и аудит `models.external {id, host}`. Сохранение подключения исполнителя (и без
//!   изменений) снимает его паузу (`model_id` паузы; паузы других подключений остаются).
//!   Удаление подключения снимает его назначения (п. 4); подключение паузы удалено или больше не
//!   назначено ни одному виду работ — его пауза снимается (`by: remove | reassign`), пауза без
//!   подключения — любой правкой `models` (`by: remove`). Правки списка — под замком
//!   пользователя `AppState::models_write` (правка другого пользователя его не ждёт, рецензия C
//!   Minor 4); перенос, не записанный при старте, — первой правкой настроек ([`models::ensure`]).
//!   Ответ — поле `models: {list, for, tasks}` ([`UserModels::to_json`]).
//! - `PATCH {preprocess?: {enabled?, budget_ms?, max_steps?, out_tokens?, min_prompt_chars?}}`
//!   (M8.4 §11): неизвестное поле и значение не того типа — 400, число вне диапазона — 422;
//!   `model` — 400 «поле заменено на models» (M8.10 §17.6г: подключение справки — модель задачи
//!   `preprocess`); `enabled: true` без модели задачи `preprocess` или при `[works] model_access
//!   = "off"` — 422. Значение, равное умолчанию, не хранится. Ответ — поле `preprocess`
//!   (значения, `effective {on, reason, conn}`; `conn` — id подключения задачи `preprocess`).
//! - Выбор, совпавший с действующим умолчанием, не сохраняется: такой пользователь пойдёт за
//!   новым `[ideas] default_mode`, если администратор его сменит (как `hooks` — за `true`).
//!   Переключение `ideas.mode` обратно на умолчание сервера удаляет сохранённую строку
//!   (финальное ревью M6.5, M3).
//! - Сервер отдаёт их в `/recall(session_start)` полем `hooks`; выключенный тип `/recall`
//!   (`session_start`, `prompt`, `post_tool`) отвечает пустым `text` и показ не учитывает (N4).
//! - Режим идей решения — режим **владельца базы** ([`ideas_mode`]): идеи общего решения лежат в
//!   его базе (M6.5 §7 «Общие решения»).
//! - Кэш процесса [`UserFlagsCache`] (`AppState::user_flags`, M6.6 §5.3): `/recall` (настройки
//!   пользователя запроса и режим идей владельца общего решения) и [`ideas_mode`] читают
//!   настройки через него ([`cached_user_flags`]), `GET`/`PATCH` настроек — из `system.db`.
//!   Точность без TTL: каждый принятый `PATCH` (свой и администратора, и без изменений) после
//!   записи увеличивает поколение и удаляет запись пользователя; значение, прочитанное, пока шла
//!   правка, в кэш не попадает.
//!   Кроме `PATCH`, `user_settings` в процессе пишет только сервер — паузы исполнителя
//!   `works.pause` ([`crate::works::settings::put_pause`], [`crate::works::settings::drop_pause`],
//!   тот же сброс кэша после записи);
//!   `zam-server restore` переписывает `system.db` только при остановленном сервере (лок каталога
//!   данных).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use zam_core::Id;
use zam_store::SystemStore;

use crate::app::AppState;
use crate::auth::{AdminOnly, Client, Principal};
use crate::config::{IdeasMode, ModelAccess, WorksMode, WorksSection};
use crate::error::ApiError;
use crate::works::model::CallClass;
use crate::works::models::{self, ModelTask, UserModel, UserModels};
use crate::works::settings::{
    self as works_settings, BaseUrl, Limits, MAX_TOKENS_RANGE, MODEL_NAME_MAX, ModelAuth,
    ModelConn, TokenField, UserWorks, WORKS_CHECK, WORKS_KIND_PREFIX, WORKS_LIMITS, WORKS_MODE,
    WORKS_MODEL,
};
use crate::works::{egress, pause};
use zam_store::works::WorkKind;

use super::index::{RULES_HEAVY_COUNT, RULES_HEAVY_L1_TOKENS};
use super::recall::{RULE_L1_TOKENS, RULES_MAX};
use super::{parse_body, parse_id};
use crate::preprocess::settings::{self as pre, UserPreprocess};

/// Типы подсказок хуков (порядок — порядок в ответе; M4.5 §9.6 добавил четыре после
/// `checkpoint`, M5.6 §10 — `code_map`: строка карты в дайджесте, раздел `### Код` пакета под
/// задачу и автосинхронизация карты из хуков).
pub const HOOK_KINDS: [&str; 10] = [
    "session_start",
    "prompt",
    "pre_tool",
    "post_tool",
    "checkpoint",
    "subagent_start",
    "file_context",
    "session_journal",
    "recovery",
    "code_map",
];

/// Префикс ключей переключателей в `user_settings`.
const HOOKS_PREFIX: &str = "hooks.";
/// Ключ выключателя проактивности идей (M5.7 §8).
pub const IDEAS_PROACTIVE: &str = "ideas.proactive";
/// Ключ режима идей (M6.5 §7): `review | propose`.
pub const IDEAS_MODE: &str = "ideas.mode";
/// Ключ порога числа правил Rules: больше — предупреждение `rules_heavy` (аудит 0.0.21-m8).
pub const RULES_WARN_COUNT: &str = "rules.warn_count";
/// Ключ порога суммы L1 правил Rules, токенов: больше — предупреждение `rules_heavy`.
pub const RULES_WARN_TOKENS: &str = "rules.warn_tokens";
/// Допустимый порог числа правил.
pub const RULES_COUNT_RANGE: std::ops::RangeInclusive<u64> = 1..=100;
/// Допустимый порог суммы L1 правил, токенов.
pub const RULES_TOKENS_RANGE: std::ops::RangeInclusive<u64> = 100..=50_000;

/// Переключатели типов подсказок пользователя (по умолчанию все включены).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookFlags([bool; HOOK_KINDS.len()]);

impl Default for HookFlags {
    fn default() -> Self {
        HookFlags([true; HOOK_KINDS.len()])
    }
}

impl HookFlags {
    /// Включён ли тип `kind` (один из [`HOOK_KINDS`]; неизвестный — включён).
    pub fn enabled(&self, kind: &str) -> bool {
        HOOK_KINDS
            .iter()
            .position(|k| *k == kind)
            .is_none_or(|i| self.0[i])
    }

    /// `{session_start: bool, …}`.
    pub fn to_json(self) -> Value {
        let mut m = Map::new();
        for (i, k) in HOOK_KINDS.iter().enumerate() {
            m.insert((*k).into(), Value::Bool(self.0[i]));
        }
        Value::Object(m)
    }
}

/// Действующие значения всех настроек пользователя (нет строки — `true`, у `ideas.mode` —
/// умолчание сервера).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFlags {
    /// Типы подсказок хуков `hooks.<тип>`.
    pub hooks: HookFlags,
    /// Проактивность идей `ideas.proactive` (действует вместе с `[ideas] proactive`).
    pub ideas_proactive: bool,
    /// Режим идей `ideas.mode` этого пользователя (нет строки — `[ideas] default_mode` сервера).
    /// Для идей чужой (общей) базы действует режим её владельца — [`ideas_mode`]`(st, owner)`.
    pub ideas_mode: IdeasMode,
    /// Порог числа правил Rules `rules.warn_count` (нет строки — [`RULES_HEAVY_COUNT`]).
    pub rules_warn_count: usize,
    /// Порог суммы L1 правил `rules.warn_tokens` (нет строки — [`RULES_HEAVY_L1_TOKENS`]).
    pub rules_warn_tokens: usize,
    /// Своё положение выключателя препроцессинга `preprocess.enabled` (M8.4; M8.10 §17.5: нет
    /// строки — `None`, «как на сервере»). Действующее — `unwrap_or(AppState::preprocess_default)`:
    /// `/recall` читает полные настройки ([`crate::preprocess::settings::load`]) только при `true`.
    /// В кэше — своё значение без умолчания сервера: правка умолчания действует сразу.
    pub preprocess: Option<bool>,
}

impl UserFlags {
    /// Настройки без строк `user_settings`: всё включено, режим идей — `default_mode` сервера,
    /// пороги Rules — умолчания M6 §8.
    pub fn defaults(default_mode: IdeasMode) -> UserFlags {
        UserFlags {
            hooks: HookFlags::default(),
            ideas_proactive: true,
            ideas_mode: default_mode,
            rules_warn_count: RULES_HEAVY_COUNT,
            rules_warn_tokens: RULES_HEAVY_L1_TOKENS,
            preprocess: None,
        }
    }

    /// Сколько правил дайджест и пакеты выдают агенту: [`RULES_MAX`], а если порог числа выше —
    /// порог (разрешённые пользователем правила не скрываются строкой «не показано»).
    pub fn rules_max(&self) -> usize {
        RULES_MAX.max(self.rules_warn_count)
    }

    /// Предел токенов раздела Rules дайджеста (аудит 2, B10): `RULES_MAX × RULE_L1_TOKENS`
    /// (4000 — прежний наибольший объём), а если порог токенов выше — порог. Порог числа
    /// правил сам по себе объём контекста агента не увеличивает.
    pub fn rules_tokens_max(&self) -> usize {
        (RULES_MAX * RULE_L1_TOKENS).max(self.rules_warn_tokens)
    }
}

/// Все настройки пользователя одним чтением `user_settings`; `default_mode` — `[ideas]
/// default_mode` сервера. Нечитаемое значение — как без строки.
pub async fn user_flags(
    sys: &SystemStore,
    user: Id,
    default_mode: IdeasMode,
) -> Result<UserFlags, zam_store::StoreError> {
    let mut f = UserFlags::defaults(default_mode);
    for (key, value) in sys.user_settings(user).await? {
        if key == IDEAS_MODE {
            if let Some(m) = value.as_str().and_then(IdeasMode::parse) {
                f.ideas_mode = m;
            }
            continue;
        }
        if key == RULES_WARN_COUNT || key == RULES_WARN_TOKENS {
            let (range, slot) = if key == RULES_WARN_COUNT {
                (RULES_COUNT_RANGE, &mut f.rules_warn_count)
            } else {
                (RULES_TOKENS_RANGE, &mut f.rules_warn_tokens)
            };
            if let Some(n) = value.as_u64().filter(|n| range.contains(n)) {
                *slot = n as usize;
            }
            continue;
        }
        let Some(b) = value.as_bool() else {
            continue;
        };
        if key == IDEAS_PROACTIVE {
            f.ideas_proactive = b;
        } else if key == pre::PRE_ENABLED {
            f.preprocess = Some(b);
        } else if let Some(i) = key
            .strip_prefix(HOOKS_PREFIX)
            .and_then(|kind| HOOK_KINDS.iter().position(|k| *k == kind))
        {
            f.hooks.0[i] = b;
        }
    }
    Ok(f)
}

/// Кэш настроек пользователей процесса (M6.6 §5.3, по образцу [`crate::glossary::GlossaryCache`]):
/// [`UserFlags`] по пользователю и счётчик поколения. Читатель запоминает поколение до чтения
/// `system.db` и кладёт значение в кэш, только если поколение не изменилось (`store`); каждый
/// `PATCH` настроек — [`Self::invalidate`] (после записи). Сверка поколения со вставкой и сдвиг
/// поколения с удалением записи идут под одним замком: устаревшее значение не переживёт правку.
/// Значения — с `[ideas] default_mode` сервера (неизменен до перезапуска). Записи не вытесняются:
/// пользователей единицы, удаления пользователей нет.
#[derive(Default)]
pub struct UserFlagsCache {
    map: Mutex<HashMap<Id, UserFlags>>,
    generation: AtomicU64,
    loads: AtomicUsize,
}

impl UserFlagsCache {
    /// Настройки `user`: из кэша или одним чтением [`user_flags`] (в кэш — если за чтение не было
    /// правки). `default_mode` — `[ideas] default_mode` сервера: его нет в ключе кэша, поэтому
    /// вход снаружи — только [`cached_user_flags`] (умолчание из конфигурации сервера; ревью
    /// задачи 4, M3).
    async fn get(
        &self,
        sys: &SystemStore,
        user: Id,
        default_mode: IdeasMode,
    ) -> Result<UserFlags, zam_store::StoreError> {
        self.load(user, user_flags(sys, user, default_mode)).await
    }

    /// Шаг [`Self::get`] с чтением `read` (тест порядка — ревью задачи 4, M4): из кэша или
    /// чтением, в кэш — если поколение за чтение не сменилось. Будущее `read` ленивое: чтение
    /// базы идёт только в `read.await`, после снимка поколения.
    async fn load(
        &self,
        user: Id,
        read: impl Future<Output = Result<UserFlags, zam_store::StoreError>>,
    ) -> Result<UserFlags, zam_store::StoreError> {
        if let Some(f) = self.cached(user) {
            return Ok(f);
        }
        // поколение — до чтения базы: правка, записанная за чтение, его сдвинет
        let generation = self.generation();
        let f = read.await?;
        self.loads.fetch_add(1, Ordering::Relaxed);
        self.store(user, f, generation);
        Ok(f)
    }

    /// `PATCH` настроек `user` (после записи, если она была): сдвиг поколения (идущие чтения своё
    /// значение не сохранят) и удаление его записи.
    pub fn invalidate(&self, user: Id) {
        let mut m = self.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        m.remove(&user);
    }

    /// Сколько раз настройки читались из `system.db` (проверка кэша в тестах).
    pub fn loads(&self) -> usize {
        self.loads.load(Ordering::Relaxed)
    }

    fn cached(&self, user: Id) -> Option<UserFlags> {
        self.lock().get(&user).copied()
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Значение, прочитанное с поколением `generation`, — в кэш, если поколение то же.
    fn store(&self, user: Id, flags: UserFlags, generation: u64) {
        let mut m = self.lock();
        if self.generation() == generation {
            m.insert(user, flags);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Id, UserFlags>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Настройки пользователя через кэш процесса ([`UserFlagsCache`], `st.user_flags`).
pub async fn cached_user_flags(
    st: &AppState,
    user: Id,
) -> Result<UserFlags, zam_store::StoreError> {
    st.user_flags
        .get(&st.system, user, st.cfg.ideas.default_mode)
        .await
}

/// Переключатели типов подсказок пользователя ([`user_flags`]).
pub async fn hook_flags(sys: &SystemStore, user: Id) -> Result<HookFlags, zam_store::StoreError> {
    Ok(user_flags(sys, user, IdeasMode::default()).await?.hooks)
}

/// Проактивность идей пользователя (`ideas.proactive`, [`user_flags`]).
pub async fn ideas_proactive(sys: &SystemStore, user: Id) -> Result<bool, ApiError> {
    Ok(user_flags(sys, user, IdeasMode::default())
        .await?
        .ideas_proactive)
}

/// Режим идей базы `owner` (M6.5 §7): настройка `ideas.mode` владельца базы или `[ideas]
/// default_mode` сервера. В общем решении действует режим владельца, а не участника: идеи лежат
/// в его базе. Читается через кэш процесса ([`cached_user_flags`], M6.6 §5.3).
pub async fn ideas_mode(st: &AppState, owner: Id) -> Result<IdeasMode, ApiError> {
    Ok(cached_user_flags(st, owner).await?.ideas_mode)
}

impl UserFlags {
    /// Действующее значение по ключу `user_settings` (JSON, как в строке настройки).
    fn value(&self, key: &str) -> Value {
        match key {
            IDEAS_PROACTIVE => Value::Bool(self.ideas_proactive),
            IDEAS_MODE => json!(self.ideas_mode.as_str()),
            RULES_WARN_COUNT => json!(self.rules_warn_count),
            RULES_WARN_TOKENS => json!(self.rules_warn_tokens),
            _ => Value::Bool(
                self.hooks
                    .enabled(key.strip_prefix(HOOKS_PREFIX).unwrap_or(key)),
            ),
        }
    }

    fn to_json(self) -> Value {
        json!({
            "hooks": self.hooks.to_json(),
            "ideas": {"proactive": self.ideas_proactive, "mode": self.ideas_mode.as_str()},
            "rules": {
                "warn_count": self.rules_warn_count,
                "warn_tokens": self.rules_warn_tokens,
                "deliver_max": self.rules_max(),
                "deliver_tokens": self.rules_tokens_max(),
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    hooks: Option<Map<String, Value>>,
    ideas: Option<Map<String, Value>>,
    rules: Option<Map<String, Value>>,
    works: Option<Map<String, Value>>,
    preprocess: Option<Map<String, Value>>,
    /// Подключения и назначения задачам (M8.10 §17.6г): разбор — [`parse_models`].
    models: Option<Value>,
}

/// Разобранное тело `PATCH`: правки ключей `user_settings` и правка списка подключений.
#[derive(Debug, Clone, PartialEq, Default)]
struct Patch {
    edits: Vec<(String, Value)>,
    models: Option<ModelsEdit>,
}

/// Правки из тела `PATCH`: `(ключ, значение)` и правка списка подключений `models` (подключение
/// из входа собирает [`apply_models`]).
fn parse_patch(body: &Bytes) -> Result<Patch, ApiError> {
    let req: SettingsPatch = parse_body(body)?;
    let hooks = req.hooks.unwrap_or_default();
    let ideas = req.ideas.unwrap_or_default();
    let works = req.works.unwrap_or_default();
    let rules = req.rules.unwrap_or_default();
    let preprocess = req.preprocess.unwrap_or_default();
    if hooks.is_empty()
        && ideas.is_empty()
        && works.is_empty()
        && rules.is_empty()
        && preprocess.is_empty()
        && req.models.is_none()
    {
        return Err(ApiError::BadRequest(format!(
            "нужно поле hooks: {{{}: bool}}, ideas: {{proactive: bool, mode: review|propose}}, \
             rules: {{warn_count, warn_tokens}}, works: {{mode, kinds, limits, check}}, \
             preprocess: {{enabled, budget_ms, max_steps, out_tokens, min_prompt_chars}} или \
             models: {{add | update | remove, for}}",
            HOOK_KINDS.join("|")
        )));
    }
    let models = req.models.map(parse_models).transpose()?;
    let mut out = Vec::with_capacity(hooks.len() + ideas.len() + works.len() + rules.len());
    parse_works(works, &mut out)?;
    parse_rules(rules, &mut out)?;
    parse_preprocess(preprocess, &mut out)?;
    for (k, v) in ideas {
        match k.as_str() {
            "proactive" => {
                // null — не «оставить как есть», а ошибка: значение задаётся явно
                let Value::Bool(b) = v else {
                    return Err(ApiError::BadRequest(
                        "ideas.proactive: true или false".into(),
                    ));
                };
                out.push((IDEAS_PROACTIVE.to_string(), Value::Bool(b)));
            }
            // не строка (в том числе null) — 400, как тип `proactive`; строка не из режимов — 422
            // (значение по смыслу, как у полей операций идей)
            "mode" => {
                let Value::String(s) = v else {
                    return Err(ApiError::BadRequest(
                        "ideas.mode: строка review или propose".into(),
                    ));
                };
                let Some(m) = IdeasMode::parse(s.trim()) else {
                    return Err(ApiError::Unprocessable(
                        "ideas.mode: review — агент сам разбирает новые идеи, propose — \
                         предлагает их человеку вопросом"
                            .into(),
                    ));
                };
                out.push((IDEAS_MODE.to_string(), json!(m.as_str())));
            }
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "ideas: неизвестное поле «{k}» — proactive или mode"
                )));
            }
        }
    }
    for (k, v) in hooks {
        if !HOOK_KINDS.contains(&k.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "hooks: неизвестный тип «{k}» — {}",
                HOOK_KINDS.join(" | ")
            )));
        }
        let Value::Bool(b) = v else {
            return Err(ApiError::BadRequest(format!("hooks.{k}: true или false")));
        };
        out.push((format!("{HOOKS_PREFIX}{k}"), Value::Bool(b)));
    }
    Ok(Patch {
        edits: out,
        models: models.filter(|m| *m != ModelsEdit::default()),
    })
}

/// Отказ прежнему полю подключения (M8.10 §17.6г п. 6): `works.model`, `preprocess.model` — 400.
fn replaced_by_models(field: &str) -> ApiError {
    ApiError::BadRequest(format!(
        "{field}: поле заменено на models — подключения и модель у каждой задачи (Локальные \
         модели): models: {{add, update, remove, for}}"
    ))
}

/// Операция над списком подключений `PATCH {models}` (M8.10 §17.6г п. 6) — одна за запрос.
#[derive(Debug, Clone, PartialEq)]
enum ModelsOp {
    /// `add: {name, protocol, vault, model, …}`.
    Add(Map<String, Value>),
    /// `update: {id, name?, …поля подключения?, confirm_url?}`: id строкой (проверка — по списку)
    /// и прочие поля.
    Update(String, Map<String, Value>),
    /// `remove: id`.
    Remove(String),
}

/// Назначение задаче `models.for.<задача>`: подключение по id (строкой; проверка — по списку после
/// операции), добавленное этим же запросом (`"new"`, **[решение исполнителя M8.10]**: id выдаёт
/// сервер — иначе добавление и назначение шли бы двумя запросами) или «не выбрана» (`null`).
#[derive(Debug, Clone, PartialEq)]
enum Assign {
    Id(String),
    New,
    Unset,
}

/// Правка списка подключений: операция и назначения задачам.
#[derive(Debug, Clone, PartialEq, Default)]
struct ModelsEdit {
    op: Option<ModelsOp>,
    assign: Vec<(ModelTask, Assign)>,
}

/// Значение «новое подключение» в `for` (то, что добавляет `add` этого запроса).
const NEW_REF: &str = "new";

/// Разбор `models` тела `PATCH` (§17.6г п. 6): не объект, пустой объект, неизвестное поле, больше
/// одной операции (`add`, `update`, `remove`), операция или `for` не того типа (в том числе
/// пустой `for`) — 400; неизвестная задача `for` — 422 (неизвестный `id` — 422 при применении,
/// [`apply_models`]).
fn parse_models(v: Value) -> Result<ModelsEdit, ApiError> {
    let Value::Object(m) = v else {
        return Err(ApiError::BadRequest(
            "models: объект {add?, update?, remove?, for?}".into(),
        ));
    };
    if m.is_empty() {
        return Err(ApiError::BadRequest(
            "models: пустой объект — нужна операция add, update, remove или назначения for".into(),
        ));
    }
    let ops = ["add", "update", "remove"]
        .iter()
        .filter(|k| m.contains_key(**k))
        .count();
    if ops > 1 {
        return Err(ApiError::BadRequest(
            "models: одна операция над списком за запрос — add, update или remove".into(),
        ));
    }
    let mut edit = ModelsEdit::default();
    for (k, v) in m {
        match k.as_str() {
            "add" => {
                let Value::Object(o) = v else {
                    return Err(ApiError::BadRequest(
                        "models.add: объект подключения {name, protocol, vault, model, …}".into(),
                    ));
                };
                edit.op = Some(ModelsOp::Add(o));
            }
            "update" => {
                let Value::Object(mut o) = v else {
                    return Err(ApiError::BadRequest(
                        "models.update: объект {id, name?, …поля подключения}".into(),
                    ));
                };
                let Some(Value::String(id)) = o.remove("id") else {
                    return Err(ApiError::BadRequest(
                        "models.update.id: id подключения строкой".into(),
                    ));
                };
                edit.op = Some(ModelsOp::Update(id, o));
            }
            "remove" => {
                let Value::String(id) = v else {
                    return Err(ApiError::BadRequest(
                        "models.remove: id подключения строкой".into(),
                    ));
                };
                edit.op = Some(ModelsOp::Remove(id));
            }
            "for" => {
                let Value::Object(f) = v else {
                    return Err(ApiError::BadRequest(
                        "models.for: объект {<задача>: id | \"new\" | null}".into(),
                    ));
                };
                if f.is_empty() {
                    return Err(ApiError::BadRequest(
                        "models.for: пустой объект — укажите задачу".into(),
                    ));
                }
                for (task, a) in f {
                    let Some(t) = ModelTask::parse(&task) else {
                        return Err(ApiError::Unprocessable(format!(
                            "models.for: неизвестная задача «{task}» — {}",
                            ModelTask::names()
                        )));
                    };
                    let a = match a {
                        Value::Null => Assign::Unset,
                        Value::String(s) if s == NEW_REF => Assign::New,
                        Value::String(s) => Assign::Id(s),
                        _ => {
                            return Err(ApiError::BadRequest(format!(
                                "models.for.{task}: id подключения, \"new\" или null"
                            )));
                        }
                    };
                    edit.assign.push((t, a));
                }
            }
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "models: неизвестное поле «{k}» — add, update, remove или for"
                )));
            }
        }
    }
    Ok(edit)
}

/// Подключение списка по id строкой (`field` — для текста ошибки); нет такого (и id не id) — 422.
fn find_model<'a>(
    models: &'a UserModels,
    raw: &str,
    field: &str,
) -> Result<&'a UserModel, ApiError> {
    raw.trim()
        .parse::<Id>()
        .ok()
        .and_then(|id| models.get(id))
        .ok_or_else(|| {
            ApiError::Unprocessable(format!("{field}: нет подключения «{raw}» в списке models"))
        })
}

/// Имя подключения из входа (§17.6г п. 1): строка, 1–[`models::NAME_MAX`] символов после обрезки
/// пробелов, без управляющих символов (перевод строки и прочие попали бы в журнал вызовов, аудит
/// и список выбора; раунд правок 1 T13г, Minor 2), уникальна у пользователя (кроме подключения
/// `except`); нет (`None`) — 422 у добавления. Не строка — 400, длина, управляющий символ и
/// повтор — 422.
fn model_name(
    v: Option<Value>,
    field: &str,
    models: &UserModels,
    except: Option<Id>,
) -> Result<String, ApiError> {
    let max = models::NAME_MAX;
    let name = match v {
        None => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => {
            return Err(ApiError::BadRequest(format!(
                "{field}.name: имя подключения строкой"
            )));
        }
    };
    let n = name.chars().count();
    if n == 0 || n > max {
        return Err(ApiError::Unprocessable(format!(
            "{field}.name: имя подключения, 1–{max} символов"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::Unprocessable(format!(
            "{field}.name: без управляющих символов (перевод строки, табуляция и прочие)"
        )));
    }
    if models.name_taken(&name, except) {
        return Err(ApiError::Unprocessable(format!(
            "{field}.name: подключение «{name}» уже есть — имя должно быть уникальным"
        )));
    }
    Ok(name)
}

/// Вход подключения из сохранённого `m` (правка `update` поверх: поля, которых нет во входе, —
/// прежние; запись Vault — `v:<id>`).
fn conn_input(m: &ModelConn) -> Map<String, Value> {
    let v = json!({
        "protocol": m.protocol,
        "vault": format!("v:{}", m.vault),
        "model": m.model,
        "auth": m.auth,
        "max_tokens": m.max_tokens,
        "token_field": m.token_field,
        "body_extra": m.body_extra,
    });
    match v {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

/// Итог правки списка: новый список, сохранённое подключение (`add` или `update` с полями
/// подключения: id и хост, если адрес вне LAN) и снимает ли правка паузу исполнителя — кто
/// (`works.model.pause_cleared {by}`: [`crate::works::pause::BY_SAVE`], `BY_REMOVE`,
/// `BY_REASSIGN`).
struct ModelsApplied {
    models: UserModels,
    saved: Option<(Id, Option<String>)>,
    /// Паузы, которые правка снимает, и причина (`by` аудита).
    clears: Vec<(works_settings::Pause, &'static str)>,
}

/// Правка списка подключений (§17.6г пп. 1, 4, 6) поверх текущего `works.models`: `add` — не
/// больше [`models::MODELS_MAX`], имя ([`model_name`]), подключение — те же проверки, что у
/// прежнего `works.model` ([`resolve_model`], поле ошибок `models.new.…`), id выдаёт сервер;
/// `update` — имя и (если есть) поля подключения поверх сохранённого (поле ошибок `models.<id>.…`,
/// изменённый адрес той же записи Vault — 409 с подтверждением `confirm_url`, у подключения
/// исполнителя — с паузой `vault_changed`, как у прежнего `works.model`); `remove` — с его
/// назначениями (п. 4); затем назначения `for` (`"new"` — подключение этого `add`). Неизвестный
/// `id` — 422. Ничего не пишет.
///
/// Пауза исполнителя (§6.2 п. 5) касается своего подключения ([`works_settings::Pause::owner`]:
/// `model_id`; прежняя — «Модель работ»). Её снимает сохранение этого подключения, если после
/// правки оно — подключение исполнителя (назначено видам работ; сохранение только справочного
/// паузу не снимает, как прежнее своё `preprocess.model` **[решение исполнителя M8.10]**), а
/// также правка, после которой её подключения нет в списке (`remove`) или оно не назначено ни
/// одному виду работ (`for`): иначе паузу нечем было бы снять (раунд правок 1 T13г, Critical 1).
async fn apply_models(
    st: &AppState,
    user: Id,
    works: &UserWorks,
    edit: ModelsEdit,
    who: (&str, &str),
) -> Result<ModelsApplied, ApiError> {
    let mut list = works.models.clone();
    let (mut added, mut saved) = (None, None);
    match edit.op {
        Some(ModelsOp::Add(mut input)) => {
            let field = "models.new";
            if list.list.len() >= models::MODELS_MAX {
                return Err(ApiError::Unprocessable(format!(
                    "{field}: не больше {} подключений — удалите ненужное",
                    models::MODELS_MAX
                )));
            }
            let name = model_name(input.remove("name"), field, &list, None)?;
            let slot = ConnSlot {
                field,
                current: None,
                pause: None,
                owner: None,
            };
            let (conn, ext) = resolve_model(st, user, Value::Object(input), slot, who).await?;
            let id = Id::new();
            list.list.push(UserModel { id, name, conn });
            added = Some(id);
            saved = Some((id, ext));
        }
        Some(ModelsOp::Update(raw, mut fields)) => {
            let old = find_model(&list, &raw, "models.update.id")?.clone();
            let field = format!("models.{}", old.id);
            let name = match fields.remove("name") {
                Some(v) => Some(model_name(Some(v), &field, &list, Some(old.id))?),
                None => None,
            };
            let conn = if fields.is_empty() {
                // только имя: подключение не проверяется и паузу не снимает
                None
            } else {
                let mut input = conn_input(&old.conn);
                input.extend(fields);
                let pause = works.own_pause(old.id);
                let slot = ConnSlot {
                    field: &field,
                    current: Some(&old.conn),
                    pause,
                    owner: list.executor(old.id).then_some(old.id),
                };
                Some(resolve_model(st, user, Value::Object(input), slot, who).await?)
            };
            if let Some(m) = list.list.iter_mut().find(|m| m.id == old.id) {
                if let Some(n) = name {
                    m.name = n;
                }
                if let Some((c, ext)) = conn {
                    m.conn = c;
                    saved = Some((old.id, ext));
                }
            }
        }
        Some(ModelsOp::Remove(raw)) => {
            let id = find_model(&list, &raw, "models.remove")?.id;
            list.remove(id);
        }
        None => {}
    }
    for (task, a) in edit.assign {
        let field = format!("models.for.{}", task.as_str());
        let id = match a {
            Assign::Unset => None,
            Assign::New => Some(added.ok_or_else(|| {
                ApiError::Unprocessable(format!(
                    "{field}: \"new\" — подключение, добавленное этим же запросом (models.add)"
                ))
            })?),
            Assign::Id(raw) => Some(find_model(&list, &raw, &field)?.id),
        };
        list.assign(task, id);
    }
    // подключение паузы — по списку до правки (прежняя пауза без `model_id` — «Модель работ»,
    // которую эта правка могла переименовать); паузы других подключений остаются
    let clears = works
        .pauses
        .iter()
        .filter_map(|p| {
            let by = match p.owner(&works.models) {
                Some(id) if list.get(id).is_none() => pause::BY_REMOVE,
                Some(id) if !list.executor(id) => pause::BY_REASSIGN,
                Some(id) if saved.as_ref().is_some_and(|(s, _)| *s == id) => pause::BY_SAVE,
                Some(_) => return None,
                // пауза ничьего подключения (прежняя, «Модели работ» нет)
                None => pause::BY_REMOVE,
            };
            Some((p.clone(), by))
        })
        .collect();
    Ok(ModelsApplied {
        models: list,
        saved,
        clears,
    })
}

/// Правки порогов Rules `rules.warn_count` и `rules.warn_tokens` — в `out` ключами
/// `user_settings`: неизвестное поле и не целое (в том числе `null`) — 400, вне диапазона — 422.
fn parse_rules(rules: Map<String, Value>, out: &mut Vec<(String, Value)>) -> Result<(), ApiError> {
    for (k, v) in rules {
        let (key, range, what) = match k.as_str() {
            "warn_count" => (RULES_WARN_COUNT, RULES_COUNT_RANGE, "правил"),
            "warn_tokens" => (RULES_WARN_TOKENS, RULES_TOKENS_RANGE, "токенов"),
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "rules: неизвестное поле «{k}» — warn_count или warn_tokens"
                )));
            }
        };
        let Some(n) = v.as_u64() else {
            return Err(ApiError::BadRequest(format!(
                "rules.{k}: целое число {what}"
            )));
        };
        if !range.contains(&n) {
            return Err(ApiError::Unprocessable(format!(
                "rules.{k}: от {} до {} {what}",
                range.start(),
                range.end()
            )));
        }
        out.push((key.to_string(), json!(n)));
    }
    Ok(())
}

/// Правки препроцессинга `preprocess.*` (M8.4 §11) — в `out` ключами `user_settings`:
/// неизвестное поле, `enabled` не `bool`, число не целое (в том числе `null`) — 400, число вне
/// диапазона — 422; `model` — 400 «поле заменено на models» (M8.10 §17.6г: подключение справки —
/// модель задачи `preprocess`).
fn parse_preprocess(
    pre_edits: Map<String, Value>,
    out: &mut Vec<(String, Value)>,
) -> Result<(), ApiError> {
    for (k, v) in pre_edits {
        match k.as_str() {
            // M8.10 §17.5: `null` — «как на сервере» (строка снимается)
            "enabled" => {
                if !matches!(v, Value::Bool(_) | Value::Null) {
                    return Err(ApiError::BadRequest(
                        "preprocess.enabled: true, false или null (как на сервере)".into(),
                    ));
                }
                out.push((pre::PRE_ENABLED.to_string(), v));
            }
            "model" => return Err(replaced_by_models(pre::PRE_MODEL)),
            _ => {
                let Some((key, field, range, _)) =
                    pre::NUMBERS.iter().find(|(_, f, ..)| *f == k.as_str())
                else {
                    return Err(ApiError::BadRequest(format!(
                        "preprocess: неизвестное поле «{k}» — enabled, budget_ms, max_steps, \
                         out_tokens или min_prompt_chars"
                    )));
                };
                let Some(n) = v.as_u64() else {
                    return Err(ApiError::BadRequest(format!(
                        "preprocess.{field}: целое число"
                    )));
                };
                if !range.contains(&n) {
                    return Err(ApiError::Unprocessable(format!(
                        "preprocess.{field}: от {} до {}",
                        range.start(),
                        range.end()
                    )));
                }
                out.push(((*key).to_string(), json!(n)));
            }
        }
    }
    Ok(())
}

/// Имена видов работ для текстов ошибок: `probes | rules`.
fn kind_names() -> String {
    WorkKind::ALL
        .iter()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Режим из значения поля `field`: не строка — 400, строка не из `off | agent | model` — 422.
fn parse_mode(field: &str, v: &Value) -> Result<WorksMode, ApiError> {
    let Value::String(s) = v else {
        return Err(ApiError::BadRequest(format!(
            "{field}: строка off, agent или model"
        )));
    };
    WorksMode::parse(s.trim()).ok_or_else(|| {
        ApiError::Unprocessable(format!(
            "{field}: off — работы нет, agent — работу делает агент в своей сессии, model — \
             модель задачи вида (models.for)"
        ))
    })
}

/// Правки `works` (M7.3 §6.1 п. 2) — в `out` ключами `user_settings`. `works.pause` — 400: паузу
/// пишет сервер; `works.model` — 400 «поле заменено на models» (M8.10 §17.6г).
fn parse_works(works: Map<String, Value>, out: &mut Vec<(String, Value)>) -> Result<(), ApiError> {
    for (k, v) in works {
        match k.as_str() {
            "mode" => {
                let m = parse_mode("works.mode", &v)?;
                out.push((WORKS_MODE.to_string(), json!(m.as_str())));
            }
            "kinds" => {
                let Value::Object(kinds) = v else {
                    return Err(ApiError::BadRequest(format!(
                        "works.kinds: объект {{<вид>: режим или null}}, вид — {}",
                        kind_names()
                    )));
                };
                if kinds.is_empty() {
                    return Err(ApiError::BadRequest(
                        "works.kinds: пустой объект — укажите вид".into(),
                    ));
                }
                for (name, mv) in kinds {
                    let Some(kind) = WorkKind::parse(&name) else {
                        return Err(ApiError::BadRequest(format!(
                            "works.kinds: неизвестный вид «{name}» — {}",
                            kind_names()
                        )));
                    };
                    let key = format!("{WORKS_KIND_PREFIX}{}", kind.as_str());
                    // null — снять переопределение вида: он снова идёт за общим режимом
                    let value = match mv {
                        Value::Null => Value::Null,
                        other => {
                            json!(parse_mode(&format!("works.kinds.{name}"), &other)?.as_str())
                        }
                    };
                    out.push((key, value));
                }
            }
            "model" => return Err(replaced_by_models(WORKS_MODEL)),
            "limits" => {
                let value = match v {
                    Value::Null => Value::Null,
                    other => {
                        let l: LimitsInput = serde_json::from_value(other).map_err(|e| {
                            ApiError::BadRequest(format!(
                                "works.limits: {{daily_tokens, monthly_tokens}} — целые ≥ 0 \
                                 или null: {e}"
                            ))
                        })?;
                        json!(Limits {
                            daily_tokens: l.daily_tokens,
                            monthly_tokens: l.monthly_tokens,
                        })
                    }
                };
                out.push((WORKS_LIMITS.to_string(), value));
            }
            "check" => {
                let Value::String(s) = v else {
                    return Err(ApiError::BadRequest(
                        "works.check: строка on или off".into(),
                    ));
                };
                let s = s.trim();
                if s != "on" && s != "off" {
                    return Err(ApiError::Unprocessable(
                        "works.check: on — ночная проверка базы идёт, off — только ручной прогон"
                            .into(),
                    ));
                }
                out.push((WORKS_CHECK.to_string(), json!(s)));
            }
            "pause" => {
                return Err(ApiError::BadRequest(
                    "works.pause пишет только сервер (пауза исполнителя): её снимает сохранение \
                     подключения (models) или успешная проверка подключения"
                        .into(),
                ));
            }
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "works: неизвестное поле «{k}» — mode, kinds, limits или check"
                )));
            }
        }
    }
    Ok(())
}

/// Вход `works.limits`: строгий (неизвестное поле — 400), хранимый [`Limits`] — нет.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsInput {
    daily_tokens: u64,
    monthly_tokens: u64,
}

/// Вход подключения (§6.2 п. 1; M8.10 — `models.add`, `models.update`, `POST /models/test
/// {conn}`): запись личного Vault — имя или `v:<id>`. Имя подключения `name` сюда не входит.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelInput {
    #[serde(default = "protocol_default")]
    protocol: String,
    vault: String,
    model: String,
    #[serde(default)]
    auth: ModelAuth,
    #[serde(default = "max_tokens_default")]
    max_tokens: u32,
    #[serde(default)]
    token_field: TokenField,
    #[serde(default)]
    body_extra: Option<Value>,
    /// Подтверждение изменённого адреса записи (§6.2 п. 1): адрес («стал»), который видел
    /// человек, — сверяется весь (схема, хост, порт, путь); не хранится.
    #[serde(default)]
    confirm_url: Option<String>,
}

fn protocol_default() -> String {
    "openai".into()
}

fn max_tokens_default() -> u32 {
    works_settings::MAX_TOKENS_DEFAULT
}

/// Подключение из входа: форма, протокол (`openai` или `anthropic`; у `anthropic` поле предела —
/// только `auto`, M7.6 §9.2 п. 1), пределы полей, `body_extra` без зарезервированных ключей
/// протокола, запись личного Vault пользователя `user` по имени или `v:<id>` (хранится id) и её
/// адрес (§6.2 пп. 1, 6): `data.url` (иначе `data.address`) без `userinfo`, `?` и `#`; `http` вне
/// LAN, петля и свои адреса сервера без `[works] allow_loopback`, вне LAN при `model_access =
/// "lan"`, имя без адресов — 422. Адрес закрепляется (`pinned`: схема, хост, порт, путь). Второе
/// — хост, если адрес вне LAN (предупреждение `models_external`). Поле ошибок — `slot.field`
/// (`models.new`, `models.<id>`).
///
/// **Подтверждение адреса** (§6.2 п. 1; ревью r1 задачи 2, Important 1): та же запись Vault, что
/// у сохранённого подключения `slot.current`, а её адрес не совпал с закреплённым (или исполнитель
/// на паузе `vault_changed` этого подключения), — закрепляется только при `confirm_url`, равном
/// текущему адресу записи («стал», который видел человек; вся нормализованная база). «Был → стал»
/// — полные адреса; устаревшее «стал» паузы обновляется. Нет подтверждения или оно устарело — 409
/// `{code: vault_changed, was, now}`, ничего не записано; у подключения исполнителя пауза
/// `vault_changed` ставится (если её не было) и остаётся, у прочих — без паузы.
async fn resolve_model(
    st: &AppState,
    user: Id,
    raw: Value,
    slot: ConnSlot<'_>,
    who: (&str, &str),
) -> Result<(ModelConn, Option<String>), ApiError> {
    let field = slot.field;
    let input: ModelInput =
        serde_json::from_value(raw).map_err(|e| ApiError::BadRequest(format!("{field}: {e}")))?;
    let proto = crate::works::model::check_protocol(input.protocol.trim())
        .map_err(|e| ApiError::Unprocessable(format!("{field}.protocol: {e}")))?;
    crate::works::model::check_token_field(proto, input.token_field)
        .map_err(|e| ApiError::Unprocessable(format!("{field}.token_field: {e}")))?;
    let model = input.model.trim().to_string();
    if model.is_empty() || model.chars().count() > MODEL_NAME_MAX {
        return Err(ApiError::Unprocessable(format!(
            "{field}.model: имя модели у поставщика, 1..={MODEL_NAME_MAX} символов"
        )));
    }
    if !MAX_TOKENS_RANGE.contains(&input.max_tokens) {
        return Err(ApiError::Unprocessable(format!(
            "{field}.max_tokens: от {} до {}",
            MAX_TOKENS_RANGE.start(),
            MAX_TOKENS_RANGE.end()
        )));
    }
    let body_extra = match input.body_extra {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => {
            return Err(ApiError::Unprocessable(format!(
                "{field}.body_extra: JSON-объект, сливается в тело запроса"
            )));
        }
    };
    // размер (до 4 КиБ) и ключи сервера протокола — одна проверка клиента модели
    proto
        .check_body_extra(&body_extra)
        .map_err(|e| ApiError::Unprocessable(format!("{field}.body_extra: {e}")))?;
    let wanted = input.vault.trim();
    let by_id = wanted.strip_prefix("v:").and_then(|s| s.parse::<Id>().ok());
    let db = st.users.get(user).await?;
    let items = zam_store::vault_list(&db, &zam_store::VaultScope::Knowledge, None).await?;
    let Some(item) = items
        .iter()
        .find(|m| by_id.map_or(m.title == wanted, |id| m.id == id))
    else {
        return Err(ApiError::Unprocessable(format!(
            "{field}.vault: в личном Vault нет записи «{wanted}» — имя записи или v:<id>"
        )));
    };
    let (base, external) = check_model_address(st, item, field).await?;
    confirm_address(
        st,
        user,
        slot,
        item.id,
        &base,
        input.confirm_url.as_deref(),
        who,
    )
    .await?;
    let conn = ModelConn {
        protocol: proto.as_str().to_string(),
        vault: item.id,
        model,
        auth: input.auth,
        max_tokens: input.max_tokens,
        token_field: input.token_field,
        body_extra,
        pinned: Some(base),
        // класс маршрута при закреплении — для показа без DNS (`external` записи списка)
        external: Some(external.is_some()),
    };
    Ok((conn, external))
}

/// Несохранённое подключение `POST /models/test {conn}` (M8.10 §17.6г п. 6): те же проверки
/// входа и адреса, что у `models.add` (поле ошибок — `models.new.…`), без подтверждения адреса,
/// паузы и записи; имя `name` входа не нужно и не проверяется. Не объект — 400.
pub(crate) async fn resolve_unsaved(
    st: &AppState,
    user: Id,
    raw: Value,
    who: (&str, &str),
) -> Result<ModelConn, ApiError> {
    let Value::Object(mut input) = raw else {
        return Err(ApiError::BadRequest(
            "conn: объект подключения {protocol, vault, model, …}".into(),
        ));
    };
    input.remove("name");
    let slot = ConnSlot {
        field: "models.new",
        current: None,
        pause: None,
        owner: None,
    };
    Ok(resolve_model(st, user, Value::Object(input), slot, who)
        .await?
        .0)
}

/// Сохраняемое подключение: поле для текстов ошибок, сохранённое подключение (у `update`; у
/// добавления — нет), пауза исполнителя этого подключения ([`works_settings::Pause::concerns`])
/// и чью паузу ставит неподтверждённый адрес (`owner` — id подключения исполнителя: пауза с его
/// `model_id`, как у прежнего `works.model`; `None` — паузы нет, как у прежнего своего
/// `preprocess.model`).
#[derive(Clone, Copy)]
struct ConnSlot<'a> {
    field: &'a str,
    current: Option<&'a ModelConn>,
    pause: Option<&'a works_settings::Pause>,
    owner: Option<Id>,
}

/// Подтверждение изменённого адреса (см. [`resolve_model`]): нужно, если сохраняется та же
/// запись Vault, что у подключения, а её адрес `base` не совпал с закреплённым или исполнитель
/// на паузе `vault_changed` этого подключения. Новая запись Vault — новое подключение:
/// подтверждение не нужно. Пауза `vault_changed` ставится только у подключения исполнителя
/// (`slot.owner`).
async fn confirm_address(
    st: &AppState,
    user: Id,
    slot: ConnSlot<'_>,
    vault: Id,
    base: &BaseUrl,
    confirm: Option<&str>,
    who: (&str, &str),
) -> Result<(), ApiError> {
    let Some(old) = slot.current.filter(|m| m.vault == vault) else {
        return Ok(());
    };
    let paused = slot
        .pause
        .filter(|p| p.class == CallClass::VaultChanged.as_str());
    if paused.is_none() && old.pinned.as_ref() == Some(base) {
        return Ok(());
    }
    // сверяется вся нормализованная база — схема, хост, порт, путь (ревью r2 Minor 4)
    if confirm
        .and_then(|u| egress::parse_base_url(u).ok())
        .is_some_and(|c| c == *base)
    {
        return Ok(());
    }
    let now = egress::address_label(base);
    let was = old
        .pinned
        .as_ref()
        .map_or_else(|| "не закреплён".to_string(), egress::address_label);
    // паузы не было или в ней устаревшее «стал» — пауза с актуальным (ревью r2 Minor 1)
    if let Some(owner) = slot.owner
        && paused.and_then(|p| p.to.as_deref()) != Some(now.as_str())
    {
        pause::set_paused(
            st,
            user,
            CallClass::VaultChanged,
            Some((was.clone(), now.clone())),
            Some(owner),
            who.0,
            Some(who.1),
        )
        .await;
    }
    let mut extra = Map::new();
    extra.insert("code".into(), json!("vault_changed"));
    extra.insert("was".into(), json!(was));
    extra.insert("now".into(), json!(now));
    Err(ApiError::Conflict {
        detail: format!(
            "адрес подключения изменён: был {was} → стал {now} — подтвердите: сохраните \
             подключение с confirm_url = \"{now}\""
        ),
        extra,
    })
}

/// Адрес записи Vault подключения (§6.2 пп. 1, 6): разбор и маршрут по политике `[works]` (при
/// `model_access = "off"` подключение хранится — адрес проверяется как при `any`). Итог — адрес
/// для закрепления и хост, если он вне LAN.
async fn check_model_address(
    st: &AppState,
    item: &zam_store::VaultMeta,
    field: &str,
) -> Result<(BaseUrl, Option<String>), ApiError> {
    let addr = egress::vault_address(&item.data).ok_or_else(|| {
        ApiError::Unprocessable(format!(
            "{field}.vault: у записи «{}» нет адреса — data.url (с /v1, как у поставщика) \
             или data.address",
            item.title
        ))
    })?;
    let base = egress::parse_base_url(addr)
        .map_err(|e| ApiError::Unprocessable(format!("{field}.vault: data.url записи — {e}")))?;
    let mut policy = egress::Policy::of(&st.works());
    if policy.access == ModelAccess::Off {
        policy.access = ModelAccess::Any;
    }
    let b = base.clone();
    let route = tokio::task::spawn_blocking(move || egress::route(&b, policy))
        .await
        .map_err(|e| ApiError::aborted("проверка адреса подключения", &e))?
        .map_err(|e| match e {
            egress::RouteError::Unresolved => ApiError::Unprocessable(format!(
                "{field}.vault: имя {} не разрешается — проверьте data.url записи",
                base.host
            )),
            egress::RouteError::Blocked(r) => {
                ApiError::Unprocessable(format!("{field}.vault: {}", r.message()))
            }
        })?;
    let external = route.external.then(|| egress::host_label(&base));
    Ok((base, external))
}

/// `works.limits` правки — не больше потолков сервера (`[works] max_daily_tokens`,
/// `max_monthly_tokens`): больше — 422 с потолком в `detail`.
fn check_limits(edits: &[(String, Value)], s: &WorksSection) -> Result<(), ApiError> {
    let Some(l) = edits
        .iter()
        .find(|(k, _)| k == WORKS_LIMITS)
        .and_then(|(_, v)| serde_json::from_value::<Limits>(v.clone()).ok())
    else {
        return Ok(());
    };
    if l.daily_tokens > s.max_daily_tokens {
        return Err(ApiError::Unprocessable(format!(
            "works.limits.daily_tokens: не больше потолка сервера {} ([works] max_daily_tokens)",
            s.max_daily_tokens
        )));
    }
    if l.monthly_tokens > s.max_monthly_tokens {
        return Err(ApiError::Unprocessable(format!(
            "works.limits.monthly_tokens: не больше потолка сервера {} ([works] \
             max_monthly_tokens)",
            s.max_monthly_tokens
        )));
    }
    Ok(())
}

/// Правка, выбирающая режим `model` (общий или вида), — только при `[works] model_access` не
/// `off` (§6.1 п. 2) и с моделью задачи каждого вида, который правка переводит в `model` (M8.10
/// §17.6г п. 3: вид из `works.kinds` с `model`; при общем `works.mode = model` — виды без своего
/// переопределения), после правки (`edits` — с ключом `models` этой же правки): иначе 422 с
/// задачами без модели.
fn check_model_mode(
    edits: &[(String, Value)],
    current: &UserWorks,
    s: &WorksSection,
) -> Result<(), ApiError> {
    let is_model = |v: &Value| v.as_str() == Some(WorksMode::Model.as_str());
    let general = edits.iter().any(|(k, v)| k == WORKS_MODE && is_model(v));
    let direct: Vec<WorkKind> = edits
        .iter()
        .filter(|(_, v)| is_model(v))
        .filter_map(|(k, _)| k.strip_prefix(WORKS_KIND_PREFIX).and_then(WorkKind::parse))
        .collect();
    if !general && direct.is_empty() {
        return Ok(());
    }
    if s.model_access == ModelAccess::Off {
        return Err(ApiError::Unprocessable(
            "works.mode: режим model выключен на сервере ([works] model_access = \"off\")".into(),
        ));
    }
    let after = current.with_edits(edits);
    let missing: Vec<&str> = WorkKind::ALL
        .iter()
        .filter(|k| direct.contains(k) || (general && !after.kinds.contains_key(k)))
        .filter(|k| after.model_for(**k).is_none())
        .map(|k| ModelTask::of_kind(*k).as_str())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(ApiError::Unprocessable(format!(
        "works.mode: режим model требует модели задачи — не выбрана у {}: назначьте подключение \
         в models.for (Локальные модели)",
        missing.join(", ")
    )))
}

/// Правка препроцессинга (M8.4 §11): после правки своё `preprocess.enabled = true` — нужны модель
/// задачи `preprocess` (M8.10 §17.6г п. 3; после правки — `edits` с ключом `models` этой же
/// правки) и `[works] model_access` не `off`, иначе 422. Проверяется только у `PATCH` с ключами
/// `preprocess.*`: правка `works.*` и `models` справку не блокирует (без модели она просто не
/// действует — `effective.reason`; удаление подключения — п. 4). «Как на сервере» (нет своей
/// строки) — не ошибка и при включённом умолчании сервера (M8.10 §17.5): иначе любая правка
/// порога у пользователя без модели давала бы 422.
fn check_preprocess(
    edits: &[(String, Value)],
    pre_cur: &UserPreprocess,
    works_cur: &UserWorks,
    s: &WorksSection,
) -> Result<(), ApiError> {
    if !edits.iter().any(|(k, _)| k.starts_with(pre::PRE_PREFIX)) {
        return Ok(());
    }
    let after = pre_cur.with_edits(edits);
    if after.enabled != Some(true) {
        return Ok(());
    }
    if s.model_access == ModelAccess::Off {
        return Err(ApiError::Unprocessable(
            "preprocess.enabled: обращения к модели выключены на сервере ([works] model_access = \
             \"off\")"
                .into(),
        ));
    }
    if works_cur
        .with_edits(edits)
        .models
        .for_task(ModelTask::Preprocess)
        .is_none()
    {
        return Err(ApiError::Unprocessable(
            "preprocess.enabled: нужна модель задачи «Справка к запросу агента» — назначьте \
             подключение в models.for.preprocess (Локальные модели)"
                .into(),
        ));
    }
    Ok(())
}

/// Значение для аудита: у `models` — записи списка без `body_extra` (§6.1 п. 2: там особенности
/// поставщика, им не место в журнале аудита).
fn audit_value(key: &str, v: Value) -> Value {
    if key == models::MODELS {
        return UserModels::audit_value(&v);
    }
    v
}

async fn settings_json(st: &AppState, user: Id) -> Result<Value, ApiError> {
    let mut v = user_flags(&st.system, user, st.cfg.ideas.default_mode)
        .await?
        .to_json();
    let (pre_u, works) = pre::load(&st.system, user).await?;
    let cfg = st.works();
    v["works"] = works.to_json(&cfg);
    v["preprocess"] = pre_u.to_json(&works, &cfg, st.preprocess_default());
    v["models"] = works.models.to_json(&works.pauses, &cfg);
    Ok(v)
}

/// Сохраняет правки и пишет аудит каждого изменения. Правка сравнивается с действующим
/// значением (нет строки — `true`, у `ideas.mode` и `works.mode` — умолчание сервера, у
/// `works.check` — `on`, у прочих `works.*` — `null`, у `models` — пустой список): совпало — ни
/// записи, ни аудита (fix round 1, I-2). `ideas.mode` и `works.mode`, равные умолчанию сервера, и
/// `works.check = on` удаляют строку настройки (аудит — как у правки); строка `models` не
/// удаляется никогда (и пустая — признак переноса, M8.10 §17.6г п. 5). Кэш —
/// [`UserFlagsCache::invalidate`] (M6.6 §5.3): после записи, а у правки без изменений — после
/// проверки пользователя. Правка, сменившая действующий режим вида работ (в том числе правка
/// `models`: удаление и переназначение подключения), — [`crate::works::queue::on_mode_change`]
/// со списком видов. Правка `models` идёт под замком пользователя `AppState::models_write`
/// (чтение, проверка подключения с DNS, запись; правки других пользователей его не ждут); у
/// пользователя без строки `models` (перенос при старте не записался) — сначала перенос
/// ([`models::ensure`]) под тем же замком.
async fn apply(
    st: &AppState,
    actor: &str,
    user: Id,
    ip: &str,
    body: &Bytes,
) -> Result<Json<Value>, ApiError> {
    let Patch { mut edits, models } = parse_patch(body)?;
    // правка списка подключений — чтение, проверка и запись под одним замком (M8.10 §17.6г)
    let user_lock = st.models_write.user(user);
    let mut lock = match &models {
        Some(_) => Some(user_lock.clone().lock_owned().await),
        None => None,
    };
    // перенос, который при старте не записался (§17.6г п. 5; раунд правок 1 T13г, Minor 4), —
    // до правки и под тем же замком: иначе правка записала бы строку `models` без прежних
    // подключений, и перенос больше не случился бы
    let migrated = st
        .system
        .user_settings(user)
        .await?
        .iter()
        .any(|(k, _)| k == models::MODELS);
    if !migrated {
        if lock.is_none() {
            lock = Some(user_lock.clone().lock_owned().await);
        }
        if let Some(u) = st.system.get_user(user).await?
            && models::ensure(&st.system, user, &u.name).await?
        {
            st.user_flags.invalidate(user);
        }
    }
    let _models_lock = lock;
    let current = user_flags(&st.system, user, st.cfg.ideas.default_mode).await?;
    let (pre_cur, works_cur) = pre::load(&st.system, user).await?;
    let works_cfg = &st.works();
    // сохранение подключения снимает паузу, которая его касается (§6.2 п. 5); вне LAN —
    // предупреждение
    let (mut saved, mut clears) = (None, Vec::new());
    if let Some(m) = models {
        let applied = apply_models(st, user, &works_cur, m, (actor, ip)).await?;
        saved = applied.saved;
        clears = applied.clears;
        edits.push((models::MODELS.to_string(), applied.models.to_value()));
    }
    check_limits(&edits, works_cfg)?;
    check_model_mode(&edits, &works_cur, works_cfg)?;
    check_preprocess(&edits, &pre_cur, &works_cur, works_cfg)?;
    let value_of = |key: &str| {
        if key.starts_with("works.") || key == models::MODELS {
            works_cur.value(key, works_cfg)
        } else if key.starts_with(pre::PRE_PREFIX) {
            pre_cur.value(key)
        } else {
            current.value(key)
        }
    };
    let edits: Vec<(String, Value)> = edits
        .into_iter()
        .filter(|(key, v)| *v != value_of(key))
        .collect();
    let works_touched = edits
        .iter()
        .any(|(k, _)| k.starts_with("works.") || k == models::MODELS);
    if !edits.is_empty() {
        // `ideas.mode` и `works.mode`, равные умолчанию сервера, и `works.check = on` не хранятся
        // (M6.5 §7, M7.3 §6.1 п. 2): правка на них снимает сохранённый выбор, и пользователь
        // снова идёт за умолчанием (финальное ревью M6.5, M3); аудит — с действующими
        // значениями, как у любой правки
        let ideas_default = json!(st.cfg.ideas.default_mode.as_str());
        let works_default = json!(works_cfg.default_mode.as_str());
        let stored: Vec<(String, Value)> = edits
            .iter()
            .map(|(k, v)| {
                let is_default = (k == IDEAS_MODE && *v == ideas_default)
                    || (k == WORKS_MODE && *v == works_default)
                    || (k == WORKS_CHECK && v.as_str() == Some("on"))
                    || (k == RULES_WARN_COUNT && *v == json!(RULES_HEAVY_COUNT))
                    || (k == RULES_WARN_TOKENS && *v == json!(RULES_HEAVY_L1_TOKENS))
                    || UserPreprocess::is_default(k, v);
                let v = if is_default { Value::Null } else { v.clone() };
                (k.clone(), v)
            })
            .collect();
        let changed = st.system.set_user_settings(user, stored).await;
        // и при ошибке: дошла ли правка до базы, неизвестно
        st.user_flags.invalidate(user);
        for (key, _) in changed? {
            let to = edits
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null);
            st.system
                .audit(
                    actor,
                    Some(user),
                    "user.settings.update",
                    Some(&user.to_string()),
                    Some(ip),
                    json!({
                        "key": key,
                        "from": audit_value(&key, value_of(&key)),
                        "to": audit_value(&key, to),
                    }),
                )
                .await?;
            // подключение вне LAN (§6.2 п. 6; M8.10 §17.6г п. 1 — с id): данные памяти уйдут за
            // пределы локальной сети
            if key == models::MODELS
                && let Some((id, Some(host))) = &saved
            {
                st.system
                    .audit(
                        actor,
                        Some(user),
                        "models.external",
                        Some(&user.to_string()),
                        Some(ip),
                        json!({"id": id, "host": host}),
                    )
                    .await?;
            }
        }
        // режим уже записан: сбой снятия работ — WARN, а не ошибка `PATCH` (повтор того же
        // `PATCH` — «без изменений» и снятия не позовёт); исполнитель всё равно сверяет
        // действующий режим вида перед захватом и перед каждым обращением к модели (задача 3)
        if works_touched && let Err(e) = notify_mode_change(st, user, &works_cur).await {
            tracing::warn!(
                user = %user,
                error = %e,
                "настройки works.*: снятие открытых работ при смене режима не удалось"
            );
        }
    } else {
        // пользователь должен существовать и при правке без изменений
        st.system.get_user(user).await?.ok_or(ApiError::NotFound)?;
        // кэш сбрасывает и `PATCH` без изменений (решение координатора, ревью задачи 4, M2):
        // правка настроек — и способ самолечения кэша
        st.user_flags.invalidate(user);
    }
    // и подключение без изменений: сохранение подключения исполнителя снимает паузу, которая его
    // касается (у `vault_changed` сюда доходит только подтверждённое `confirm_url`, §6.2 п. 1);
    // после снятия работ — пауза не режим вида
    for (p, by) in &clears {
        pause::clear_pause(st, user, p, by, actor, Some(ip)).await;
    }
    let mut out = settings_json(st, user).await?;
    if let Some((id, Some(host))) = &saved {
        out["warnings"] = json!([format!("models_external: {id} {host}")]);
    }
    Ok(Json(out))
}

/// После записи `works.*` и `models`: виды, у которых сменился действующий режим
/// ([`UserWorks::effective`] до правки и по записанному), — [`crate::works::queue::on_mode_change`]
/// (снятие их открытых работ, §6.1 п. 2; M8.10 §17.6г п. 4 — и при удалении подключения).
async fn notify_mode_change(st: &AppState, user: Id, before: &UserWorks) -> Result<(), ApiError> {
    let after = works_settings::load(&st.system, user).await?;
    let cfg = &st.works();
    let kinds: Vec<WorkKind> = before
        .effective(cfg)
        .into_iter()
        .zip(after.effective(cfg))
        .filter(|((_, was, _), (_, now, _))| was != now)
        .map(|((k, _, _), _)| k)
        .collect();
    if kinds.is_empty() {
        return Ok(());
    }
    let ctx = crate::works::NightCtx::new(st.clone());
    crate::works::queue::on_mode_change(&ctx, user, &kinds).await?;
    Ok(())
}

/// Пользователь, чьи настройки правит сессия WebUI: свой (у администратора — его
/// пользователь). Токен — 403.
fn own_user(st: &AppState, p: &Principal) -> Result<Id, ApiError> {
    match p {
        Principal::User { user_id, .. } => Ok(*user_id),
        Principal::Admin { .. } => Ok(st.admin_id),
        Principal::Token(_) => Err(ApiError::Forbidden),
    }
}

/// `GET /auth/settings` → `{hooks: {…}, ideas: {proactive, mode}, works: {…}}`.
pub async fn get_own(State(st): State<AppState>, p: Principal) -> Result<Json<Value>, ApiError> {
    let user = own_user(&st, &p)?;
    Ok(Json(settings_json(&st, user).await?))
}

/// `PATCH /auth/settings {hooks?: {<тип>: bool}, ideas?: {proactive?, mode?}, works?: {…}}` → все
/// настройки.
pub async fn patch_own(
    State(st): State<AppState>,
    client: Client,
    p: Principal,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let user = own_user(&st, &p)?;
    apply(&st, &p.actor(), user, &client.ip.to_string(), &body).await
}

async fn existing_user(st: &AppState, id: &str) -> Result<Id, ApiError> {
    let id = parse_id(id)?;
    st.system.get_user(id).await?.ok_or(ApiError::NotFound)?;
    Ok(id)
}

/// `GET /admin/users/{id}/settings` → `{hooks: {…}, ideas: {proactive, mode}, works: {…}}`.
pub async fn get_user(
    _: AdminOnly,
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let user = existing_user(&st, &id).await?;
    Ok(Json(settings_json(&st, user).await?))
}

/// `PATCH /admin/users/{id}/settings` — как `PATCH /auth/settings`, любой пользователь.
pub async fn patch_user(
    _: AdminOnly,
    State(st): State<AppState>,
    client: Client,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let user = existing_user(&st, &id).await?;
    apply(&st, "admin", user, &client.ip.to_string(), &body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_default_and_json() {
        let f = HookFlags::default();
        assert!(HOOK_KINDS.iter().all(|k| f.enabled(k)));
        assert_eq!(
            f.to_json(),
            json!({"session_start": true, "prompt": true, "pre_tool": true,
                   "post_tool": true, "checkpoint": true, "subagent_start": true,
                   "file_context": true, "session_journal": true, "recovery": true,
                   "code_map": true})
        );
    }

    #[test]
    fn patch_ideas_proactive() {
        let ok = parse_patch(&Bytes::from_static(
            br#"{"ideas":{"proactive":false},"hooks":{"prompt":true}}"#,
        ))
        .unwrap()
        .edits;
        assert_eq!(
            ok,
            vec![
                (IDEAS_PROACTIVE.to_string(), Value::Bool(false)),
                ("hooks.prompt".to_string(), Value::Bool(true)),
            ]
        );
    }

    #[test]
    fn patch_validation() {
        let ok = parse_patch(&Bytes::from_static(br#"{"hooks":{"prompt":false}}"#))
            .unwrap()
            .edits;
        assert_eq!(ok, vec![("hooks.prompt".to_string(), Value::Bool(false))]);
        let ok = parse_patch(&Bytes::from_static(br#"{"hooks":{"file_context":false}}"#))
            .unwrap()
            .edits;
        assert_eq!(
            ok,
            vec![("hooks.file_context".to_string(), Value::Bool(false))]
        );
        for bad in [
            r#"{}"#,
            r#"{"hooks":{}}"#,
            r#"{"hooks":{"stop":false}}"#,
            r#"{"hooks":{"prompt":"no"}}"#,
            r#"{"other":1}"#,
            r#"{"ideas":{}}"#,
            r#"{"ideas":{"proactive":1}}"#,
            r#"{"ideas":{"digest":false}}"#,
            r#"{"ideas":{"proactive":null}}"#,
        ] {
            assert!(parse_patch(&Bytes::from(bad.to_string())).is_err(), "{bad}");
        }
    }

    /// M6.5 §7: `ideas.mode` — строка `review | propose` (с пробелами по краям — та же); другая
    /// строка — 422, не строка (в том числе `null`) — 400, как тип `proactive`.
    #[test]
    fn patch_ideas_mode() {
        let mut ok = parse_patch(&Bytes::from_static(
            br#"{"ideas":{"proactive":true,"mode":" propose "}}"#,
        ))
        .unwrap()
        .edits;
        ok.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            ok,
            vec![
                (IDEAS_MODE.to_string(), json!("propose")),
                (IDEAS_PROACTIVE.to_string(), Value::Bool(true)),
            ]
        );
        for bad in [
            r#"{"ideas":{"mode":"auto"}}"#,
            r#"{"ideas":{"mode":"Review"}}"#,
            r#"{"ideas":{"mode":""}}"#,
        ] {
            let e = parse_patch(&Bytes::from(bad.to_string())).unwrap_err();
            assert!(matches!(e, ApiError::Unprocessable(_)), "{bad}: {e:?}");
        }
        for bad in [
            r#"{"ideas":{"mode":true}}"#,
            r#"{"ideas":{"mode":1}}"#,
            r#"{"ideas":{"mode":null}}"#,
            r#"{"ideas":{"mode":["review"]}}"#,
        ] {
            let e = parse_patch(&Bytes::from(bad.to_string())).unwrap_err();
            assert!(matches!(e, ApiError::BadRequest(_)), "{bad}: {e:?}");
        }
        let f = UserFlags::defaults(IdeasMode::Propose);
        assert_eq!(f.value(IDEAS_MODE), json!("propose"));
        assert_eq!(f.value(IDEAS_PROACTIVE), json!(true));
        assert_eq!(f.value("hooks.prompt"), json!(true));
        assert_eq!(
            f.to_json()["ideas"],
            json!({"proactive": true, "mode": "propose"})
        );
    }

    /// Правки `preprocess.*` из тела `PATCH`.
    fn pre_edits(body: &str) -> Vec<(String, Value)> {
        parse_patch(&Bytes::from(body.to_string())).unwrap().edits
    }

    fn conn() -> ModelConn {
        ModelConn {
            protocol: "openai".into(),
            vault: Id::new(),
            model: "qwen".into(),
            auth: ModelAuth::Key,
            max_tokens: works_settings::MAX_TOKENS_DEFAULT,
            token_field: TokenField::Auto,
            body_extra: Map::new(),
            pinned: None,
            external: None,
        }
    }

    /// M8.10 §17.6г п. 6: разбор `models` — операция и назначения (`"new"`, `null`); пустой или не
    /// объект, две операции, не тот тип, пустой `for` — 400; неизвестная задача — 422; прежние
    /// поля `works.model` и `preprocess.model` (и `null`) — 400 «поле заменено на models».
    #[test]
    fn patch_models_parse() {
        let p = parse_patch(&Bytes::from_static(
            br#"{"models":{"add":{"name":"A","vault":"lan","model":"q"},
                           "for":{"tidy":null,"explain":"new"}}}"#,
        ))
        .unwrap();
        assert!(p.edits.is_empty());
        let m = p.models.unwrap();
        let Some(ModelsOp::Add(o)) = &m.op else {
            panic!("{m:?}");
        };
        assert_eq!(o["name"], json!("A"));
        let mut assign = m.assign.clone();
        assign.sort_by_key(|(t, _)| t.as_str());
        assert_eq!(
            assign,
            vec![
                (ModelTask::Explain, Assign::New),
                (ModelTask::Tidy, Assign::Unset)
            ]
        );
        let p = parse_patch(&Bytes::from_static(
            br#"{"models":{"update":{"id":"x1","name":"B"}},"works":{"mode":"agent"}}"#,
        ))
        .unwrap();
        assert_eq!(p.edits, vec![(WORKS_MODE.to_string(), json!("agent"))]);
        let Some(ModelsOp::Update(id, rest)) = p.models.unwrap().op else {
            panic!("update");
        };
        assert_eq!((id.as_str(), rest.len()), ("x1", 1));
        let p = parse_patch(&Bytes::from_static(
            br#"{"models":{"remove":"x2","for":{"preprocess":"x3"}}}"#,
        ))
        .unwrap();
        assert_eq!(
            p.models,
            Some(ModelsEdit {
                op: Some(ModelsOp::Remove("x2".into())),
                assign: vec![(ModelTask::Preprocess, Assign::Id("x3".into()))],
            })
        );
        for bad in [
            r#"{"models":[]}"#,
            r#"{"models":{}}"#,
            r#"{"models":{"add":{},"remove":"x"}}"#,
            r#"{"models":{"add":"x"}}"#,
            r#"{"models":{"update":{"name":"a"}}}"#,
            r#"{"models":{"update":{"id":1}}}"#,
            r#"{"models":{"remove":1}}"#,
            r#"{"models":{"for":{}}}"#,
            r#"{"models":{"for":[]}}"#,
            r#"{"models":{"for":{"explain":1}}}"#,
            r#"{"models":{"list":[]}}"#,
        ] {
            let e = parse_patch(&Bytes::from(bad.to_string())).unwrap_err();
            assert!(matches!(e, ApiError::BadRequest(_)), "{bad}: {e:?}");
        }
        let e = parse_patch(&Bytes::from_static(
            br#"{"models":{"for":{"summary":null}}}"#,
        ))
        .unwrap_err();
        assert!(matches!(e, ApiError::Unprocessable(_)), "{e:?}");
        for bad in [
            r#"{"works":{"model":null}}"#,
            r#"{"works":{"model":{"vault":"lan","model":"q"}}}"#,
            r#"{"preprocess":{"model":null}}"#,
            r#"{"preprocess":{"model":{"vault":"lan","model":"q"}}}"#,
        ] {
            let e = parse_patch(&Bytes::from(bad.to_string())).unwrap_err();
            let ApiError::BadRequest(m) = &e else {
                panic!("{bad}: {e:?}");
            };
            assert!(m.contains("поле заменено на models"), "{bad}: {m}");
        }
    }

    /// M8.10 §17.6г п. 3: режим `model` — только у видов с моделью своей задачи (после правки,
    /// в том числе правки `models` этого же запроса); общий режим `model` проверяет виды без
    /// своего переопределения.
    #[test]
    fn model_mode_needs_task_model() {
        let s = WorksSection::default();
        let mut w = UserWorks {
            models: UserModels::all_tasks(conn()),
            ..UserWorks::default()
        };
        w.models.assign(ModelTask::Tidy, None);
        let kind = |k: &str, m: &str| (format!("{WORKS_KIND_PREFIX}{k}"), json!(m));
        assert!(check_model_mode(&[kind("probes", "model")], &w, &s).is_ok());
        let e = check_model_mode(&[kind("tidy", "model")], &w, &s).unwrap_err();
        let ApiError::Unprocessable(m) = &e else {
            panic!("{e:?}");
        };
        assert!(m.contains("tidy") && !m.contains("probes"), "{m}");
        let general = (WORKS_MODE.to_string(), json!("model"));
        assert!(check_model_mode(std::slice::from_ref(&general), &w, &s).is_err());
        // у `tidy` своё переопределение — общий `model` его не касается
        let mut own = w.clone();
        own.kinds.insert(WorkKind::Tidy, WorksMode::Agent);
        assert!(check_model_mode(std::slice::from_ref(&general), &own, &s).is_ok());
        // назначение этой же правкой
        let mut fixed = w.models.clone();
        fixed.assign(ModelTask::Tidy, Some(fixed.list[0].id));
        let edits = vec![
            kind("tidy", "model"),
            (models::MODELS.to_string(), fixed.to_value()),
        ];
        assert!(check_model_mode(&edits, &w, &s).is_ok());
    }

    /// M8.10 §17.5: `enabled: null` — «как на сервере»: правка `null`, своё положение снимается
    /// (строка удаляется — `set_user_settings` с `null`); не того типа — 400.
    #[test]
    fn patch_enabled_null_inherits() {
        let e = pre_edits(r#"{"preprocess":{"enabled":null}}"#);
        assert_eq!(e, vec![(pre::PRE_ENABLED.to_string(), Value::Null)]);
        let own = UserPreprocess {
            enabled: Some(false),
            ..UserPreprocess::default()
        };
        let after = own.with_edits(&e);
        assert_eq!(after.enabled, None);
        assert_eq!(after.value(pre::PRE_ENABLED), Value::Null);
        assert!(after.enabled_with(true) && !after.enabled_with(false));
        for bad in [
            r#"{"preprocess":{"enabled":1}}"#,
            r#"{"preprocess":{"enabled":"true"}}"#,
        ] {
            let e = parse_patch(&Bytes::from(bad.to_string())).unwrap_err();
            assert!(matches!(e, ApiError::BadRequest(_)), "{bad}: {e:?}");
        }
    }

    /// M8.10 §17.5: старый клиент шлёт `true | false` — это своё значение, и `false` хранится
    /// (не равно «умолчанию»), сильнее умолчания сервера.
    #[test]
    fn old_client_bool_stored_as_own() {
        for b in [true, false] {
            let e = pre_edits(&format!(r#"{{"preprocess":{{"enabled":{b}}}}}"#));
            assert_eq!(e, vec![(pre::PRE_ENABLED.to_string(), Value::Bool(b))]);
            assert!(!UserPreprocess::is_default(
                pre::PRE_ENABLED,
                &Value::Bool(b)
            ));
            let u = UserPreprocess::default().with_edits(&e);
            assert_eq!(u.enabled, Some(b));
            assert_eq!(u.enabled_with(!b), b);
        }
    }

    /// M8.10 §17.5: «как на сервере» без подключения модели — правка `preprocess.*` без 422 (и
    /// при включённом умолчании сервера); снятие своего «включена» — тоже.
    #[test]
    fn inherited_on_without_model_no_422() {
        let s = WorksSection::default();
        let w = UserWorks::default();
        let none = UserPreprocess::default();
        for body in [
            r#"{"preprocess":{"budget_ms":45000}}"#,
            r#"{"preprocess":{"enabled":null}}"#,
            r#"{"preprocess":{"enabled":false}}"#,
        ] {
            assert!(
                check_preprocess(&pre_edits(body), &none, &w, &s).is_ok(),
                "{body}"
            );
        }
        let own_on = UserPreprocess {
            enabled: Some(true),
            ..UserPreprocess::default()
        };
        assert!(
            check_preprocess(
                &pre_edits(r#"{"preprocess":{"enabled":null}}"#),
                &own_on,
                &w,
                &s
            )
            .is_ok()
        );
    }

    /// M8.10 §17.5: своё «включена» после правки без подключения — 422, как раньше; при `[works]
    /// model_access = off` — 422 и с подключением.
    #[test]
    fn own_true_without_model_422() {
        let s = WorksSection::default();
        let w = UserWorks::default();
        let none = UserPreprocess::default();
        let e = check_preprocess(
            &pre_edits(r#"{"preprocess":{"enabled":true}}"#),
            &none,
            &w,
            &s,
        )
        .unwrap_err();
        assert!(matches!(e, ApiError::Unprocessable(_)), "{e:?}");
        // своё «включена» уже стоит — правка порога тоже проверяется
        let own_on = UserPreprocess {
            enabled: Some(true),
            ..UserPreprocess::default()
        };
        let e = check_preprocess(
            &pre_edits(r#"{"preprocess":{"budget_ms":45000}}"#),
            &own_on,
            &w,
            &s,
        )
        .unwrap_err();
        assert!(matches!(e, ApiError::Unprocessable(_)), "{e:?}");
        let off = WorksSection {
            model_access: ModelAccess::Off,
            ..WorksSection::default()
        };
        let e = check_preprocess(
            &pre_edits(r#"{"preprocess":{"enabled":true}}"#),
            &none,
            &w,
            &off,
        )
        .unwrap_err();
        assert!(matches!(e, ApiError::Unprocessable(_)), "{e:?}");
        // M8.10 §17.6г п. 3: нужна модель задачи `preprocess` — у других задач не считается;
        // назначение этой же правкой — считается
        let mut works_only = UserWorks {
            models: UserModels::all_tasks(conn()),
            ..UserWorks::default()
        };
        works_only.models.assign(ModelTask::Preprocess, None);
        let on = pre_edits(r#"{"preprocess":{"enabled":true}}"#);
        assert!(check_preprocess(&on, &none, &works_only, &s).is_err());
        let mut fixed = works_only.models.clone();
        fixed.assign(ModelTask::Preprocess, Some(fixed.list[0].id));
        let mut with_models = on.clone();
        with_models.push((models::MODELS.to_string(), fixed.to_value()));
        assert!(check_preprocess(&with_models, &none, &works_only, &s).is_ok());
    }

    /// M8.10 §17.5: поле `preprocess` ответа настроек — `enabled` действующее, `enabled_source`
    /// (`own | server`), `server_default`, `effective` по действующему; кэш флагов — своё
    /// значение без умолчания сервера (`None` у пользователя без строки).
    #[test]
    fn get_reports_effective_and_source() {
        let s = WorksSection::default();
        let w = UserWorks::default();
        let none = UserPreprocess::default();
        let j = none.to_json(&w, &s, true);
        assert_eq!(j["enabled"], json!(true), "{j}");
        assert_eq!(j["enabled_source"], json!("server"), "{j}");
        assert_eq!(j["server_default"], json!(true), "{j}");
        assert_eq!(
            j["effective"],
            json!({"on": false, "reason": "no_model", "conn": null}),
            "{j}"
        );
        let j = none.to_json(&w, &s, false);
        assert_eq!(
            (
                &j["enabled"],
                &j["enabled_source"],
                &j["effective"]["reason"]
            ),
            (&json!(false), &json!("server"), &json!("off")),
            "{j}"
        );
        let own_off = UserPreprocess {
            enabled: Some(false),
            ..UserPreprocess::default()
        };
        let j = own_off.to_json(&w, &s, true);
        assert_eq!(
            (&j["enabled"], &j["enabled_source"], &j["server_default"]),
            (&json!(false), &json!("own"), &json!(true)),
            "{j}"
        );
        assert_eq!(UserFlags::defaults(IdeasMode::Review).preprocess, None);
    }

    /// M6.6 §5.3: значение, прочитанное до правки настроек (поколение сменилось за чтение), в кэш
    /// не попадает; прочитанное без правки — попадает; правка удаляет запись пользователя, записи
    /// других остаются.
    #[test]
    fn cache_generation_drops_stale_entry() {
        let c = UserFlagsCache::default();
        let (u, other) = (Id::new(), Id::new());
        let stale = UserFlags::defaults(IdeasMode::Review);
        let fresh = UserFlags::defaults(IdeasMode::Propose);
        // чтение началось, затем `PATCH` — устаревшее значение отбрасывается
        let g = c.generation();
        c.invalidate(u);
        c.store(u, stale, g);
        assert_eq!(c.cached(u), None);
        // чтение после правки — в кэше
        let g = c.generation();
        c.store(u, fresh, g);
        c.store(other, stale, g);
        assert_eq!(c.cached(u), Some(fresh));
        // правка `u` удаляет только его запись
        c.invalidate(u);
        assert_eq!(c.cached(u), None);
        assert_eq!(c.cached(other), Some(stale));
    }

    /// Ревью задачи 4, M4: `get` снимает поколение до чтения базы. Правка, записанная за чтение
    /// (`invalidate` внутри `read`), отбрасывает прочитанное — значение отдаётся, но в кэш не
    /// попадает; снимок после чтения сохранил бы устаревшее значение. Чтение без правки — в кэш,
    /// повтор — без чтения.
    #[tokio::test]
    async fn cache_get_snapshots_generation_before_read() {
        let c = UserFlagsCache::default();
        let u = Id::new();
        let stale = UserFlags::defaults(IdeasMode::Review);
        let fresh = UserFlags::defaults(IdeasMode::Propose);
        let got = c
            .load(u, async {
                c.invalidate(u);
                Ok(stale)
            })
            .await
            .unwrap();
        assert_eq!(got, stale);
        assert_eq!(c.cached(u), None, "прочитанное за правку — не в кэше");
        assert_eq!(c.loads(), 1);
        let got = c.load(u, async { Ok(fresh) }).await.unwrap();
        assert_eq!((got, c.cached(u)), (fresh, Some(fresh)));
        let got = c
            .load(u, async {
                panic!("повтор — из кэша, без чтения")
            })
            .await
            .unwrap();
        assert_eq!((got, c.loads()), (fresh, 2));
    }
}
