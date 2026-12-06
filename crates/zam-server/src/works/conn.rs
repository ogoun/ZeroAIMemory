//! Подключение к модели одного обращения и проверка подключения (M7.3, спецификация §6.2 пп. 1,
//! 6, 9).
//!
//! - [`prepare`] — перед каждым пакетом и проверкой: запись личного Vault подключения (удалена,
//!   перенесена, Vault заблокирован, нет значения, ключ не годится для заголовка — пауза
//!   `vault`), сверка её адреса с закреплённым (`pinned`; расхождение — пауза `vault_changed` и
//!   аудит `{from, to}`: токен, поправивший `data.url`, не уведёт пакеты и ключ), маршрут по
//!   политике `[works]` (запрет — пауза `blocked`; имя не разрешилось — `unavailable` без
//!   паузы), ключ.
//! - [`test_with`] — `POST /models/test` (M8.10 §17.6г): фиксированный запрос без данных памяти
//!   протоколом подключения (M7.6 §9.2 п. 5), строка журнала `kind = test`, размышления
//!   распознаются (подсказка — по протоколу); у подключения исполнителя успешная проверка снимает
//!   паузу (кроме `vault_changed`).
//! - Подключение не исполнителя (только справка, несохранённое; с M8.4 — прежнее своё
//!   `preprocess.model`): [`prepare_conn`] и [`test_with`] без паузы исполнителя — отказ до
//!   отправки (запись Vault, адрес изменён, запрет политикой) запрос не отправляет, но
//!   `works.pause` не ставит **[решение исполнителя M8.4]**.
//! - С M8.10 (§3.1) проверка берёт слот полосы своей задачи ([`Lane`]): у справки —
//!   интерактивной (проверяет путь справки), у видов работ — фоновой; сообщает ёмкость сервера
//!   модели `total_slots` ([`super::props::refresh`]) **[решение исполнителя M8.10]**.
//! - Аудит ключа `works.model.key_use` — с id подключения `model_id` (M8.10 §17.6г п. 1; у
//!   проверки несохранённого — `null`).

use std::time::Duration;

use serde_json::{Value, json};
use zam_core::Id;
use zam_store::work_calls;
use zeroize::Zeroizing;

use super::egress::{self, Policy, Route, RouteError};
use super::exec::{
    Meta, call, call_timeout, estimate, extract_json, fits_limits, journal, slot_in,
};
use super::model::{CallClass, CallError, ChatMessage, ModelConn, Protocol};
use super::night::NightCtx;
use super::pause;
use super::settings::{self, ModelAuth, UserWorks};
use super::slots::Lane;
use zam_store::works::WorkKind;

/// Срок проверки подключения — не дольше этого (и не дольше `call_timeout_s`): 10 мин — запас на
/// холодную загрузку весов локальной модели в GPU (M8.9 T11). Повтора по сроку у проверки нет.
pub const TEST_TIMEOUT_MAX: Duration = Duration::from_secs(600);

/// Отказ до отправки: класс и пояснение человеку (причина запрета, «был → стал», что с записью
/// Vault).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub error: CallError,
    pub detail: Option<String>,
    /// У `vault_changed` — хосты «был → стал» (в коробке: `Result<_, Refusal>` — без
    /// `clippy::result_large_err` после причин `bad_json` в `CallError`, M7.7).
    pub change: Option<Box<(String, String)>>,
}

impl Refusal {
    pub(crate) fn new(class: CallClass, detail: impl Into<String>) -> Refusal {
        Refusal {
            error: CallError::new(class),
            detail: Some(detail.into()),
            change: None,
        }
    }
}

/// Внутренний сбой (хранилище, задача): запрос не отправлен, класс для вызывающего — `aborted`,
/// подробности — в журнал сервера.
pub(crate) fn internal(what: &str, e: impl std::fmt::Display) -> Refusal {
    tracing::warn!(error = %e, "внутренние работы: {what}");
    Refusal {
        error: CallError::new(CallClass::Aborted),
        detail: None,
        change: None,
    }
}

/// Подключение, готовое к обращениям: настройки, проверенный маршрут, ключ (у `auth = "key"`).
pub struct Prepared {
    pub conn: ModelConn,
    /// Id подключения списка пользователя (M8.10 §17.6г; у несохранённого — `None`): аудит
    /// `works.model.key_use`.
    pub model_id: Option<Id>,
    pub route: Route,
    /// Хост для журнала и аудита (без пути).
    pub host: String,
    key: Option<Zeroizing<String>>,
}

impl Prepared {
    /// У обращения есть ключ (`auth = "key"`).
    pub(crate) fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// Копия ключа для потока вызова (стирается при уничтожении).
    pub(crate) fn key_clone(&self) -> Option<Zeroizing<String>> {
        self.key.clone()
    }

    /// То же подключение (маршрут, ключ) с другими полями вызова `conn` — препроцессинг (M8.4)
    /// добавляет в `body_extra` схему ответа и выключение размышлений.
    pub(crate) fn with_conn(&self, conn: ModelConn) -> Prepared {
        Prepared {
            conn,
            model_id: self.model_id,
            route: self.route.clone(),
            host: self.host.clone(),
            key: self.key.clone(),
        }
    }

    /// Подключение без ключа на готовом маршруте — для модульных тестов (M8.10 §3.1: ключ точки,
    /// ёмкость сервера модели).
    #[cfg(test)]
    pub(crate) fn for_test(protocol: &str, model: &str, route: Route) -> Prepared {
        Prepared {
            conn: ModelConn {
                protocol: protocol.into(),
                vault: Id::new(),
                model: model.into(),
                auth: ModelAuth::None,
                max_tokens: settings::MAX_TOKENS_DEFAULT,
                token_field: settings::TokenField::Auto,
                body_extra: serde_json::Map::new(),
                pinned: None,
                external: Some(route.external),
            },
            model_id: None,
            host: format!("{}:{}", route.base.host, route.base.port),
            route,
            key: None,
        }
    }
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prepared")
            .field("host", &self.host)
            .field("external", &self.route.external)
            .field("key", &self.key.as_ref().map(|_| "‹secret›"))
            .finish_non_exhaustive()
    }
}

/// Кто ставит паузу исполнителя при отказе: автор (аудит), адрес и подключение паузы
/// (`model_id`, M8.10 §17.6г).
type Pauser<'a> = (&'a str, Option<&'a str>, Option<Id>);

/// Отказ до отправки; `who` — кто действует (аудит паузы) и чьё подключение: есть — пауза
/// исполнителя ставится, `None` — подключение не исполнителя (только справка, несохранённое):
/// только отказ.
async fn refuse_paused(
    ctx: &NightCtx,
    user: Id,
    class: CallClass,
    detail: String,
    change: Option<(String, String)>,
    who: Option<Pauser<'_>>,
) -> Refusal {
    if let Some((actor, ip, model)) = who {
        pause::set_paused(ctx.st(), user, class, change.clone(), model, actor, ip).await;
    }
    Refusal {
        error: CallError::new(class),
        detail: Some(detail),
        change: change.map(Box::new),
    }
}

/// Ключ для заголовка `Authorization: Bearer <ключ>`: без пробелов по краям; перевод строки,
/// управляющий символ или не-ASCII внутри — `None` (ревью r1 Minor 1: ошибка видна до отправки,
/// а не в каждом вызове).
fn header_key(plain: &str) -> Option<String> {
    let k = plain.trim();
    let ok = !k.is_empty()
        && ureq::http::HeaderValue::from_str(&format!("Bearer {k}")).is_ok()
        && k.bytes().all(|b| b.is_ascii_graphic());
    ok.then(|| k.to_string())
}

/// Подключение задачи вида `kind` к обращению работы (§6.2 пп. 1, 6; M8.10 §17.6г — модель
/// задачи вида) — перед каждым пакетом (см. модуль). Пауза ставится здесь: запрос не
/// отправляется. `who` — кто действует (аудит паузы).
pub async fn prepare(
    ctx: &NightCtx,
    user: Id,
    works: &UserWorks,
    kind: WorkKind,
    actor: &str,
    ip: Option<&str>,
) -> Result<Prepared, Refusal> {
    let Some(m) = works.model_for(kind) else {
        return Err(Refusal::new(
            CallClass::Blocked,
            "модель задачи не выбрана (Локальные модели)",
        ));
    };
    prepare_conn(ctx, user, &m.conn, Some(m.id), Some((actor, ip))).await
}

/// [`prepare`] подключения `conn` (`model_id` — его id в списке пользователя): `who` есть —
/// отказ ставит паузу исполнителя (подключение исполнителя), `None` — подключение не исполнителя
/// (только справка, несохранённое): отказ без паузы.
pub async fn prepare_conn(
    ctx: &NightCtx,
    user: Id,
    conn: &ModelConn,
    model_id: Option<Id>,
    who: Option<(&str, Option<&str>)>,
) -> Result<Prepared, Refusal> {
    let st = ctx.st();
    let who = who.map(|(actor, ip)| (actor, ip, model_id));
    let conn = conn.clone();
    let db = st
        .users
        .get(user)
        .await
        .map_err(|e| internal("база пользователя", e))?;
    let (meta, blob) = match zam_store::vault_get(&db, conn.vault).await {
        Ok((m, b)) if m.scope == zam_store::VaultScope::Knowledge => (m, b),
        Ok(_) => {
            return Err(refuse_paused(
                ctx,
                user,
                CallClass::Vault,
                "запись Vault подключения перенесена из личного Vault".into(),
                None,
                who,
            )
            .await);
        }
        Err(zam_store::StoreError::NotFound) => {
            return Err(refuse_paused(
                ctx,
                user,
                CallClass::Vault,
                "записи Vault подключения нет (удалена)".into(),
                None,
                who,
            )
            .await);
        }
        Err(e) => return Err(internal("запись Vault", e)),
    };
    let current = egress::vault_address(&meta.data)
        .ok_or_else(|| "нет адреса".to_string())
        .and_then(egress::parse_base_url);
    let base = match (current, &conn.pinned) {
        (Ok(base), Some(pinned)) if base == *pinned => base,
        (current, pinned) => {
            let from = pinned
                .as_ref()
                .map_or_else(|| "не закреплён".to_string(), egress::address_label);
            let to = current
                .as_ref()
                .map_or_else(|_| "нет адреса".to_string(), egress::address_label);
            return Err(refuse_paused(
                ctx,
                user,
                CallClass::VaultChanged,
                format!(
                    "адрес подключения изменён: был {from} → стал {to} — подтвердите, сохранив \
                     подключение с confirm_url"
                ),
                Some((from, to)),
                who,
            )
            .await);
        }
    };
    let policy = Policy::of(&st.works());
    let b = base.clone();
    let route = tokio::task::spawn_blocking(move || egress::route(&b, policy))
        .await
        .map_err(|e| internal("разрешение имени", e))?;
    let route = match route {
        Ok(r) => r,
        Err(RouteError::Unresolved) => {
            return Err(Refusal::new(
                CallClass::Unavailable,
                format!("имя {} не разрешилось", base.host),
            ));
        }
        Err(RouteError::Blocked(reason)) => {
            return Err(
                refuse_paused(ctx, user, CallClass::Blocked, reason.message(), None, who).await,
            );
        }
    };
    let key = match conn.auth {
        ModelAuth::None => None,
        ModelAuth::Key if blob.is_empty() => {
            return Err(refuse_paused(
                ctx,
                user,
                CallClass::Vault,
                "у записи Vault подключения нет значения (ключа)".into(),
                None,
                who,
            )
            .await);
        }
        ModelAuth::Key => match st.vault.decrypt(user, meta.id, meta.rev, &blob).await {
            Ok(plain) => {
                let key = std::str::from_utf8(&plain).ok().and_then(header_key);
                match key {
                    Some(k) => Some(Zeroizing::new(k)),
                    None => {
                        return Err(refuse_paused(
                            ctx,
                            user,
                            CallClass::Vault,
                            "значение записи Vault не годится для заголовка ключа \
                             (Authorization или x-api-key): перевод строки, управляющий символ \
                             или не-ASCII"
                                .into(),
                            None,
                            who,
                        )
                        .await);
                    }
                }
            }
            Err(e) => {
                let detail = match e {
                    crate::error::ApiError::VaultLocked(_) => "Vault заблокирован",
                    _ => "значение записи Vault не расшифровалось",
                };
                return Err(
                    refuse_paused(ctx, user, CallClass::Vault, detail.into(), None, who).await,
                );
            }
        },
    };
    let host = egress::host_label(&route.base);
    Ok(Prepared {
        conn,
        model_id,
        route,
        host,
        key,
    })
}

/// «Был → стал» подключения сейчас (полные адреса, ревью r2 Minor 1, 4): закреплённый адрес и
/// текущий адрес записи Vault; запись не читается (удалена, сбой) — `None`.
pub(crate) async fn observed_change(
    st: &crate::app::AppState,
    user: Id,
    conn: &ModelConn,
) -> Option<(String, String)> {
    let db = st.users.get(user).await.ok()?;
    let (meta, _) = zam_store::vault_get(&db, conn.vault).await.ok()?;
    let now = egress::vault_address(&meta.data)
        .and_then(|a| egress::parse_base_url(a).ok())
        .map_or_else(|| "нет адреса".to_string(), |b| egress::address_label(&b));
    let was = conn
        .pinned
        .as_ref()
        .map_or_else(|| "не закреплён".to_string(), egress::address_label);
    Some((was, now))
}

/// Итог проверки подключения (§6.2 п. 9): `{ok, ms, class?, hint?, thinking?, url?, models?,
/// total_slots}`. С M7.6 (решение 169) неудача после отправки несёт `url` — полный адрес запроса,
/// а `not_found` — `models`, имена моделей сервера, если он их отдаёт (API по адресу есть, нет
/// модели). С M8.10 (§3.2) — `total_slots`: слотов у сервера модели (`/props`, и у неудачной
/// проверки, если запрос ушёл), `null` — неизвестно, не спрашивали (облако, не OpenAI) или запрос
/// не отправлен **[решение исполнителя M8.10]**.
#[derive(Debug, Clone, PartialEq)]
pub struct TestOutcome {
    pub ok: bool,
    pub ms: Option<u64>,
    pub class: Option<CallClass>,
    pub hint: Option<String>,
    /// В ответе было рассуждение или предел съели размышления.
    pub thinking: bool,
    /// Полный адрес запроса (только у неудачи после отправки).
    pub url: Option<String>,
    /// Имена моделей сервера (только у `not_found`, если список получен).
    pub models: Option<Vec<String>>,
    /// Слотов у сервера модели (M8.10 §3.2).
    pub total_slots: Option<u32>,
}

impl TestOutcome {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"ok": self.ok, "ms": self.ms, "total_slots": self.total_slots});
        if let Some(c) = self.class {
            v["class"] = json!(c.as_str());
        }
        if let Some(h) = &self.hint {
            v["hint"] = json!(h);
        }
        if self.thinking {
            v["thinking"] = json!(true);
        }
        if let Some(u) = &self.url {
            v["url"] = json!(u);
        }
        if let Some(m) = &self.models {
            v["models"] = json!(m);
        }
        v
    }

    fn refused(r: Refusal) -> TestOutcome {
        TestOutcome {
            ok: false,
            ms: None,
            class: Some(r.error.class),
            hint: r
                .detail
                .or_else(|| r.error.class.hint().map(str::to_string)),
            thinking: false,
            url: None,
            models: None,
            total_slots: None,
        }
    }
}

/// Почему проверка подключения не идёт (ответ не 200).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestRefusal {
    /// `[works] enabled = false` или `model_access = "off"` — 409.
    Disabled(&'static str),
    /// Пауза `vault_changed` (или адрес изменён сейчас) — 409 «был → стал».
    VaultChanged { was: String, now: String },
    /// У пользователя идёт обращение к модели — 409.
    Busy,
}

/// Срок запроса списка моделей проверки подключения.
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);

/// Имена моделей сервера подключения (см. [`super::model::list_models_blocking`]): тот же
/// маршрут и ключ, в блокирующем пуле; сбой — `None`.
async fn list_models(p: &Prepared) -> Option<Vec<String>> {
    let (conn, route, key) = (p.conn.clone(), p.route.clone(), p.key_clone());
    tokio::task::spawn_blocking(move || {
        super::model::list_models_blocking(
            &conn,
            &route,
            key.as_ref().map(|k| k.as_str()),
            MODELS_TIMEOUT,
        )
    })
    .await
    .ok()
    .flatten()
}

/// Совет проверки подключения, когда в ответе были размышления (§6.2 п. 9, §9.2 п. 3): у
/// OpenAI-совместимых — выключить их в `body_extra`, у Anthropic (у новых моделей их не
/// выключить) — снизить глубину.
fn thinking_on_hint(p: Protocol) -> &'static str {
    match p {
        Protocol::OpenAi => {
            "у модели включены размышления: для коротких работ выключите их в body_extra \
             (например, {\"chat_template_kwargs\": {\"enable_thinking\": false}}) — меньше \
             токенов и времени"
        }
        Protocol::Anthropic => {
            "у модели включены размышления: для коротких работ снизьте глубину в body_extra \
             ({\"output_config\": {\"effort\": \"low\"}}) — меньше токенов и времени"
        }
    }
}

/// Совет проверки подключения, когда ответ — не JSON.
fn bad_json_hint(p: Protocol) -> &'static str {
    match p {
        Protocol::OpenAi => {
            "модель ответила не JSON: для работ задайте в body_extra {\"response_format\": \
             {\"type\": \"json_object\"}}, если поставщик его понимает"
        }
        Protocol::Anthropic => {
            "модель ответила не JSON: работам нужен ответ одним JSON-объектом — проверьте имя \
             модели или повысьте глубину (output_config.effort)"
        }
    }
}

/// Системное и пользовательское сообщения проверки подключения: без данных памяти.
pub const TEST_SYSTEM: &str = "Ты — проверка подключения. Ответь одним JSON-объектом.";
pub const TEST_USER: &str = "ответь JSON {\"ok\": true}";

/// Что проверяется (M8.10 §17.6г, `POST /models/test`): подключение, его id в списке (у
/// несохранённого — `None`) и подключение ли исполнителя (назначено видам работ: пауза
/// читается, ставится и снимается).
#[derive(Debug, Clone)]
pub struct TestConn {
    pub conn: ModelConn,
    pub id: Option<Id>,
    pub executor: bool,
}

/// Проверка подключения (§6.2 п. 9): фиксированный запрос без данных памяти; строка журнала
/// `kind = test`; распознаёт размышления и советует `body_extra`. У подключения исполнителя
/// (`t.executor`) — на паузе `vault_changed` этого подключения (и при изменённом адресе) — без
/// обращения, 409 «был → стал»; сбой `auth`, `not_found` — пауза с `model_id` подключения;
/// успешная — снимает паузу этого подключения ([`settings::Pause::concerns`]; кроме
/// `vault_changed`). У прочих (только справка, несохранённое) — те же отказы, пределы, слот, аудит
/// `key_use` и строка журнала, но пауза исполнителя не читается и не трогается, изменённый адрес
/// — 409 «был → стал» без паузы. `lane`
/// — полоса слота (M8.10 §3.1): у справки — интерактивная, у видов работ — фоновая. Вместе с
/// запросом — `/props` сервера модели (после аудита `key_use`): `total_slots` ответа и кэш ёмкости
/// точки. `actor`, `ip` — кто проверяет (аудит).
pub async fn test_with(
    ctx: &NightCtx,
    user: Id,
    t: TestConn,
    lane: Lane,
    actor: &str,
    ip: Option<&str>,
) -> Result<TestOutcome, TestRefusal> {
    let st = ctx.st();
    let cfg = &st.works();
    let TestConn {
        conn,
        id: model_id,
        executor: paused_mode,
    } = t;
    if !cfg.enabled {
        return Err(TestRefusal::Disabled(
            "внутренние работы выключены ([works] enabled = false)",
        ));
    }
    if cfg.model_access == crate::config::ModelAccess::Off {
        return Err(TestRefusal::Disabled(
            "обращения к модели выключены ([works] model_access = \"off\")",
        ));
    }
    let lock = st.model_calls.user(user);
    let Ok(_guard) = lock.try_lock_owned() else {
        return Err(TestRefusal::Busy);
    };
    let works = match settings::load(&st.system, user).await {
        Ok(w) => w,
        Err(e) => return Ok(TestOutcome::refused(internal("настройки исполнителя", e))),
    };
    // пауза этого подключения (M8.10 §17.6г: `model_id` паузы); у прочих — не читается
    let own_pause = works
        .pause
        .as_ref()
        .filter(|p| paused_mode && model_id.is_some_and(|id| p.concerns(id, &works.models)));
    if let Some(p) = own_pause.filter(|p| p.class == CallClass::VaultChanged.as_str()) {
        // «стал» — актуальный: адрес сменили ещё раз — пауза обновляется (ревью r2 Minor 1)
        let observed = observed_change(st, user, &conn).await;
        let (was, now) = match observed {
            Some((was, now)) => {
                if p.to.as_deref() != Some(now.as_str()) {
                    pause::set_paused(
                        st,
                        user,
                        CallClass::VaultChanged,
                        Some((was.clone(), now.clone())),
                        model_id,
                        actor,
                        ip,
                    )
                    .await;
                }
                (was, now)
            }
            None => (
                p.from.clone().unwrap_or_default(),
                p.to.clone().unwrap_or_default(),
            ),
        };
        return Err(TestRefusal::VaultChanged { was, now });
    }
    let who = paused_mode.then_some((actor, ip));
    let p = match prepare_conn(ctx, user, &conn, model_id, who).await {
        Ok(p) => p,
        Err(Refusal {
            change: Some(c), ..
        }) => {
            let (was, now) = *c;
            return Err(TestRefusal::VaultChanged { was, now });
        }
        Err(r) => return Ok(TestOutcome::refused(r)),
    };
    let db = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => return Ok(TestOutcome::refused(internal("база пользователя", e))),
    };
    let convo = [
        ChatMessage::system(TEST_SYSTEM),
        ChatMessage::user(TEST_USER),
    ];
    let meta = Meta {
        kind: work_calls::KIND_TEST,
        work: None,
        items: None,
        run: None,
    };
    match fits_limits(
        &db,
        &works,
        cfg,
        zam_store::time::now(),
        estimate(&p.conn, &convo),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return Ok(TestOutcome::refused(Refusal::new(
                CallClass::Limit,
                "проверка не помещается в остаток токенов суток или месяца (works.limits, \
                 [works] max_daily_tokens, max_monthly_tokens)",
            )));
        }
        Err(e) => return Ok(TestOutcome::refused(internal("расход токенов", e))),
    }
    let Some(_permit) = slot_in(ctx, lane).await else {
        return Ok(TestOutcome::refused(Refusal::new(
            CallClass::Aborted,
            "сервер останавливается",
        )));
    };
    if p.has_key()
        && !pause::audit(
            st,
            actor,
            ip,
            user,
            "works.model.key_use",
            json!({"vault": format!("v:{}", p.conn.vault), "host": p.host, "test": true,
                   "model_id": p.model_id}),
        )
        .await
    {
        // ключ без следа в аудите наружу не уходит
        return Ok(TestOutcome::refused(Refusal::new(
            CallClass::Aborted,
            "аудит обращения не записался — проверка не отправлена",
        )));
    }
    let timeout = call_timeout(cfg).min(TEST_TIMEOUT_MAX);
    // незнакомый протокол вызов не отправит (`bad_request`); подсказки — как у OpenAI
    let proto = p.conn.proto().unwrap_or(Protocol::OpenAi);
    let url = super::model::request_url(proto, &p.route.base);
    // ёмкость сервера модели — вместе с запросом проверки (`/props` слота не занимает)
    let (called, total_slots) = tokio::join!(
        call(ctx, &p, &convo, timeout),
        super::props::refresh(st.model_calls.props(), &p)
    );
    journal(&db, called.row(&p, &meta)).await;
    let ms = called.ms;
    let out = match called.result {
        Ok(reply) => {
            let parsed = extract_json(&reply.text);
            match parsed {
                Ok(_) => {
                    // пауза другого подключения — не снимается (M8.10 §17.6г: `model_id` паузы)
                    if own_pause.is_some() {
                        pause::clear_pause(st, user, &works, pause::BY_TEST, actor, ip).await;
                    }
                    TestOutcome {
                        ok: true,
                        ms,
                        class: None,
                        hint: reply.reasoning.then(|| thinking_on_hint(proto).to_string()),
                        thinking: reply.reasoning,
                        url: None,
                        models: None,
                        total_slots,
                    }
                }
                Err(_) => TestOutcome {
                    ok: false,
                    ms,
                    class: Some(CallClass::BadJson),
                    hint: Some(bad_json_hint(proto).into()),
                    thinking: reply.reasoning,
                    url: Some(url),
                    models: None,
                    total_slots,
                },
            }
        }
        Err(e) => {
            if paused_mode && matches!(e.class, CallClass::Auth | CallClass::NotFound) {
                pause::set_paused(st, user, e.class, None, model_id, actor, ip).await;
            }
            // модель или адрес не найдены: список моделей сервера отличает «нет API по адресу» от
            // «нет такой модели» (решение 169)
            let models = if e.class == CallClass::NotFound {
                list_models(&p).await
            } else {
                None
            };
            let hint = match &models {
                Some(_) => Some(format!(
                    "по адресу отвечает API, но модели «{}» на нём нет — выберите имя из списка",
                    p.conn.model
                )),
                None => e.class.hint_for(proto).map(str::to_string),
            };
            TestOutcome {
                ok: false,
                ms,
                class: Some(e.class),
                hint,
                thinking: e.class == CallClass::Thinking,
                url: Some(url),
                models,
                total_slots,
            }
        }
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ключ для заголовка: края обрезаются, перевод строки и управляющие символы внутри — нет.
    #[test]
    fn header_key_cases() {
        let k = format!("{}{}", "sk-", "abc123");
        assert_eq!(header_key(&format!("  {k}\n")), Some(k.clone()));
        for bad in [
            format!("{}\n{}", "sk-a", "b"),
            format!("{}\t{}", "sk-a", "b"),
            format!("{}\u{7}", "sk-a"),
            "ключ".to_string(),
            "   ".to_string(),
            String::new(),
        ] {
            assert_eq!(header_key(&bad), None, "{bad:?}");
        }
    }
}
