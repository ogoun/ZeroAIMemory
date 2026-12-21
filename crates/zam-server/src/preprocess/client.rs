//! Обращения к модели препроцессинга (M8.4 §5) клиентом внутренних работ и строка журнала работ.
//!
//! - **Подключение** — модель задачи `preprocess` (M8.10 §17.6г),
//!   [`crate::works::conn::prepare_conn`]: запись личного Vault, закреплённый адрес, маршрут по
//!   политике `[works]`, ключ. У подключения исполнителя (назначено и видам работ) отказ ставит
//!   паузу исполнителя (как у работ), у только справочного — нет (модуль [`super::settings`]).
//! - **Поля вызова** ([`call_conn`]): у OpenAI-совместимого — `response_format: json_schema`
//!   ([`super::plan::response_format`]; llama.cpp `llama-server`, LM Studio, Ollama, vLLM) и у
//!   адреса в LAN или на петле — `chat_template_kwargs: {"enable_thinking": false}` (размышления
//!   не нужны и удваивают время; облачные OpenAI-совместимые API незнакомое поле могут отвергнуть
//!   — им его не шлём) **[решение исполнителя M8.4, по данным координатора 2026-11-30]**; свои
//!   ключи пользователя в `body_extra` важнее. Anthropic — JSON в тексте ответа (инструкция
//!   системного сообщения, первый объект текста) **[решение исполнителя M8.4]**: принудительный
//!   инструмент потребовал бы разбора блоков `tool_use` в общем клиенте.
//! - **Каждый вызов** ([`WorksModel`]): пределы `works.limits` (оценка вызова плюс уже
//!   израсходованное этим запуском — строка журнала пишется в конце), слот (M8.10 §3.1, ниже),
//!   аудит `works.model.key_use {vault, host, preprocess, model_id}` раз на запуск, вызов в
//!   отвязанном потоке
//!   (`crate::works::exec::call_in`) со сроком — остаток до срока запуска, но не дольше `[works]
//!   call_timeout_s`. Замок пользователя исполнителя не берётся: запрос агента не ждёт ночной
//!   пакет **[решение исполнителя M8.4]**. `auth` и `not_found` у подключения исполнителя —
//!   пауза исполнителя, как у работ.
//! - **Слот** (M8.10 §3.1): ожидание — не дольше [`grace`] (2 с, но не больше 1/10 срока запроса
//!   `/recall`). Сначала разрешение интерактивной полосы (`[works] preprocess_parallel`, ночные и
//!   ручные работы его не занимают) — одно на запуск: повтор разбора JSON идёт в нём же и не ждёт
//!   его заново (до конца запуска или до `busy`); затем, если ёмкость сервера модели известна
//!   ([`crate::works::props`]) и идущих обращений к точке не меньше неё, — ожидание места на
//!   точке. Не дождались — класс `busy`: запроса нет, токены не тратятся, `key_use` не пишется,
//!   справка — страховка (`outcome` прежний: `fallback` или `model_error`, причина `busy` — в
//!   журнале). Повтор разбора JSON не дождался места на точке — итог `bad_json`: модель
//!   ответила, но не по схеме ([`super::engine`]). Ёмкость неизвестна — запрос уходит сразу
//!   (бэкенд ставит его рядом с фоновым). Устаревшая запись ёмкости обновляется в фоне после
//!   аудита `key_use` запуска.
//! - **Журнал работ** ([`journal`]) — одна строка `work_calls` на запуск: `kind = preprocess`,
//!   токены всех вызовов (расход — в пределах `works.limits`), `ms` — время модели, `outcome` —
//!   итог `ok | fallback | timeout | model_error | empty`, `items` — выдано фрагментов, `run` —
//!   `preprocess:` и JSON сводки [`RunSummary`] (без текста памяти: запрос — первые 80 символов с
//!   маской секретов). Миграций нет (§8): столбец `run` у строк `preprocess` несёт сводку,
//!   `GET /works/calls` отдаёт её полем `preprocess` **[решение исполнителя M8.4]**.

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::Instant;
use zam_core::Id;
use zam_store::work_calls::CallRow;

use super::engine::{Asked, Model};
use super::{JOURNAL_KIND, JOURNAL_PROMPT_CHARS, JOURNAL_RUN_PREFIX, Outcome};
use crate::works::conn::{self, Prepared, Refusal};
use crate::works::exec;
use crate::works::model::{CallClass, CallError, ChatMessage, ModelConn, Protocol};
use crate::works::models::UserModel;
use crate::works::night::NightCtx;
use crate::works::pause;
use crate::works::props;
use crate::works::settings::UserWorks;
use crate::works::slots::{ModelSlot, PointKey};

/// Поля вызова препроцессинга поверх подключения (см. модуль).
pub fn call_conn(conn: &ModelConn, external: bool) -> ModelConn {
    let mut c = conn.clone();
    if c.proto() == Some(Protocol::OpenAi) {
        c.body_extra
            .entry("response_format")
            .or_insert_with(super::plan::response_format);
        if !external {
            c.body_extra
                .entry("chat_template_kwargs")
                .or_insert_with(|| json!({"enable_thinking": false}));
        }
    }
    c
}

/// Предел ожидания слота препроцессинга (M8.10 §3.1).
pub const GRACE_MAX: Duration = Duration::from_secs(2);

/// Ожидание слота препроцессинга при сроке запроса `limit` (M8.10 §3.1 п. 1): `min(2 с,
/// limit / 10)`. При `budget_ms` ≥ 30 с — всегда 2 с; меньше — только у повтора хука с
/// укороченным сроком.
pub fn grace(limit: Duration) -> Duration {
    GRACE_MAX.min(limit / 10)
}

/// Расход и исход вызовов одного запуска.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    /// Время модели, мс (сумма вызовов с ответом).
    pub ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated: bool,
    /// Хотя бы один запрос ушёл.
    pub sent: bool,
    pub key_used: bool,
    /// Код HTTP и класс последней ошибки.
    pub http_status: Option<u16>,
    pub last_error: Option<CallClass>,
}

impl Stats {
    pub fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Модель препроцессинга поверх клиента внутренних работ (см. модуль).
pub struct WorksModel<'a> {
    ctx: &'a NightCtx,
    user: Id,
    p: Prepared,
    db: zam_store::Db,
    works: UserWorks,
    /// Подключение исполнителя (назначено и видам работ): `auth`, `not_found` — пауза.
    executor: bool,
    stats: Mutex<Stats>,
    /// Ожидание слота ([`grace`]).
    grace: Duration,
    /// Разрешение интерактивной полосы — на весь запуск (взято первым обращением): повтор разбора
    /// JSON его заново не ждёт и `busy` после настоящего обращения не получает.
    lane: Mutex<Option<ModelSlot>>,
}

impl<'a> WorksModel<'a> {
    /// Подключение `model` пользователя `user` (`executor` — подключение исполнителя: отказ
    /// ставит паузу исполнителя). Отказ до отправки — `Err` (запроса нет). `limit` — срок этого
    /// запроса `/recall` (ожидание слота — [`grace`]).
    pub async fn open(
        ctx: &'a NightCtx,
        user: Id,
        model: &UserModel,
        executor: bool,
        works: UserWorks,
        db: zam_store::Db,
        limit: Duration,
    ) -> Result<WorksModel<'a>, Refusal> {
        let who = executor.then_some((pause::SYSTEM, None));
        let p = conn::prepare_conn(ctx, user, &model.conn, Some(model.id), who).await?;
        let call = call_conn(&p.conn, p.route.external);
        Ok(WorksModel {
            ctx,
            user,
            p: p.with_conn(call),
            db,
            works,
            executor,
            stats: Mutex::new(Stats::default()),
            grace: grace(limit),
            lane: Mutex::new(None),
        })
    }

    pub fn stats(&self) -> Stats {
        self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn host(&self) -> &str {
        &self.p.host
    }

    pub fn model(&self) -> &str {
        &self.p.conn.model
    }

    pub fn external(&self) -> bool {
        self.p.route.external
    }

    /// Interactive memory search returns Markdown instead of the planner's JSON.
    pub(crate) fn for_dialog(mut self) -> Self {
        self.p.conn.body_extra.remove("response_format");
        self.p.conn.max_tokens = self.p.conn.max_tokens.min(1600);
        self
    }

    fn update(&self, f: impl FnOnce(&mut Stats)) {
        f(&mut self.stats.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn fail(&self, class: CallClass, started: Instant) -> Asked {
        self.update(|s| s.last_error = Some(class));
        Asked {
            reply: Err(CallError::new(class)),
            ms: started.elapsed().as_millis() as u64,
        }
    }
}

impl Model for WorksModel<'_> {
    async fn ask(&self, convo: Vec<ChatMessage>, until: Instant) -> Asked {
        let started = Instant::now();
        if self.ctx.stopping() {
            return self.fail(CallClass::Aborted, started);
        }
        let st = self.ctx.st();
        let cfg = st.works();
        // пределы: оценка вызова и уже израсходованное запуском (строка журнала — в конце)
        let need = exec::estimate(&self.p.conn, &convo).saturating_add(self.stats().tokens());
        let now = zam_store::time::now();
        match exec::fits_limits(&self.db, &self.works, &cfg, now, need).await {
            Ok(true) => {}
            Ok(false) => return self.fail(CallClass::Limit, started),
            Err(e) => {
                tracing::warn!(error = %e, "препроцессинг: расход токенов не прочитан");
                return self.fail(CallClass::Aborted, started);
            }
        }
        // M8.10 §3.1 пп. 1–3: интерактивное разрешение и место на точке — не дольше `grace`;
        // разрешение держится до конца запуска (повтор разбора JSON идёт в нём же)
        let wait_until = (started + self.grace).min(until);
        let calls = &st.model_calls;
        if self
            .lane
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            let wait = wait_until.saturating_duration_since(Instant::now());
            let Some(slot) = calls.interactive_within(wait).await else {
                return self.fail(CallClass::Busy, started);
            };
            *self.lane.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot);
        }
        let cap = props::capacity(st, &self.p);
        let point = match (PointKey::of(&self.p), cap.slots) {
            (Some(k), Some(n)) => match calls.enter_within(&k, n, wait_until).await {
                Some(g) => Some(g),
                None => {
                    // справка кончается без модели — разрешение полосы свободно сразу
                    drop(self.lane.lock().unwrap_or_else(|e| e.into_inner()).take());
                    return self.fail(CallClass::Busy, started);
                }
            },
            (Some(k), None) => Some(calls.enter(&k)),
            (None, _) => None,
        };
        if self.p.has_key() && !self.stats().key_used {
            let logged = pause::audit(
                st,
                pause::SYSTEM,
                None,
                self.user,
                "works.model.key_use",
                json!({"vault": format!("v:{}", self.p.conn.vault), "host": self.p.host,
                       "preprocess": true, "model_id": self.p.model_id}),
            )
            .await;
            // ключ без следа в аудите наружу не уходит
            if !logged {
                return self.fail(CallClass::Aborted, started);
            }
            self.update(|s| s.key_used = true);
        }
        // ёмкость устарела — обновление в фоне, после аудита ключа этого запуска
        if cap.stale {
            props::refresh_later(calls.props(), &self.p);
        }
        let left = until.saturating_duration_since(Instant::now());
        let timeout = left.min(exec::call_timeout(&cfg));
        if timeout < Duration::from_millis(50) {
            return self.fail(CallClass::Unavailable, started);
        }
        // поток вызова доживёт до своего срока сам; ответ после срока запуска не ждём
        let called = tokio::time::timeout_at(
            until + Duration::from_millis(50),
            exec::call_in(self.ctx, &self.p, &convo, timeout, point),
        )
        .await;
        let called = match called {
            Ok(c) => c,
            Err(_) => {
                self.update(|s| s.sent = true);
                return self.fail(CallClass::Unavailable, started);
            }
        };
        let ms = called.ms.unwrap_or(0);
        match called.result {
            Ok(reply) => {
                let u = reply.usage();
                self.update(|s| {
                    s.sent = true;
                    s.ms += ms;
                    s.input_tokens += u.input_tokens;
                    s.output_tokens += u.output_tokens;
                    s.estimated |= u.estimated;
                });
                Asked {
                    reply: Ok(reply.text),
                    ms,
                }
            }
            Err(e) => {
                self.update(|s| {
                    s.sent |= called.ms.is_some();
                    s.ms += ms;
                    if let Some(u) = e.usage {
                        s.input_tokens += u.input_tokens;
                        s.output_tokens += u.output_tokens;
                        s.estimated |= u.estimated;
                    }
                    s.http_status = e.http_status.or(s.http_status);
                    s.last_error = Some(e.class);
                });
                if self.executor && matches!(e.class, CallClass::Auth | CallClass::NotFound) {
                    pause::set_paused(
                        st,
                        self.user,
                        e.class,
                        None,
                        self.p.model_id,
                        pause::SYSTEM,
                        None,
                    )
                    .await;
                }
                Asked {
                    reply: Err(e),
                    ms: ms.max(started.elapsed().as_millis() as u64),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageSummary {
    pub keys_ms: u64,
    pub seed_ms: u64,
    pub rerank_ms: u64,
    pub round_ms: u64,
    pub rank_ms: u64,
    pub model_ms: u64,
    pub build_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundSummary {
    pub ran: bool,
    pub lists: usize,
    pub added: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSummary {
    pub shown: usize,
    pub chosen: usize,
    pub retried: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSummary {
    pub attention: Vec<String>,
    pub excerpts: usize,
    pub more: Vec<String>,
    pub search_hint: bool,
    pub tokens: usize,
}

/// Сводка запуска в журнале работ (столбец `run` после [`JOURNAL_RUN_PREFIX`]; в `GET
/// /works/calls` — поле `preprocess`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Первые 80 символов запроса (маска секретов).
    pub prompt: String,
    /// Обращений к модели.
    pub steps: usize,
    /// Найдено улик.
    pub sources: usize,
    /// Выдано выдержек.
    pub selected: usize,
    /// Класс ошибки модели или отказа (`model_error`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Связка `note` отброшена проверкой (§4 п. 5).
    #[serde(default)]
    pub note_dropped: bool,
    /// Время запуска целиком, мс.
    pub total_ms: u64,
    /// Id подключения задачи `preprocess` (M8.10 §17.6г; до него — `own | works`).
    pub conn: String,
    #[serde(default)]
    pub variant: String,
    #[serde(default)]
    pub stages: StageSummary,
    #[serde(default)]
    pub rerank: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub label_round: String,
    #[serde(default)]
    pub features: serde_json::Value,
    #[serde(default)]
    pub round: RoundSummary,
    #[serde(default)]
    pub model: ModelSummary,
    #[serde(default)]
    pub brief: BriefSummary,
}

impl RunSummary {
    /// Начало запроса для журнала: первые [`JOURNAL_PROMPT_CHARS`] символов в одну строку, с
    /// маской секретов.
    pub fn prompt_head(prompt: &str) -> String {
        let one: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let head: String = one.chars().take(JOURNAL_PROMPT_CHARS).collect();
        crate::api::agent_view::mask(&head).into_owned()
    }

    /// Значение столбца `run`.
    pub fn run(&self) -> String {
        format!(
            "{JOURNAL_RUN_PREFIX}{}",
            serde_json::to_string(self).unwrap_or_default()
        )
    }

    /// Сводка из столбца `run` строки `preprocess` (иначе `None`).
    pub fn parse(run: &str) -> Option<RunSummary> {
        serde_json::from_str(run.strip_prefix(JOURNAL_RUN_PREFIX)?).ok()
    }
}

/// Строка журнала работ запуска: `host`, `model`, `external` — подключения (у отказа до
/// подготовки — по закреплённому адресу).
pub struct JournalRow<'a> {
    pub host: String,
    pub model: String,
    pub external: bool,
    pub stats: &'a Stats,
    pub outcome: Outcome,
    pub summary: &'a RunSummary,
}

/// Пишет строку журнала работ (см. модуль); сбой — WARN.
pub async fn journal(db: &zam_store::Db, r: JournalRow<'_>) {
    let row = CallRow {
        ts: zam_store::time::now(),
        work_id: None,
        kind: JOURNAL_KIND.to_string(),
        host: r.host,
        model: r.model,
        input_tokens: r.stats.input_tokens,
        output_tokens: r.stats.output_tokens,
        estimated: r.stats.estimated,
        ms: r.stats.sent.then_some(r.stats.ms),
        outcome: r.outcome.as_str().to_string(),
        http_status: r.stats.http_status,
        external: r.external,
        items: u32::try_from(r.summary.selected).ok(),
        run: Some(r.summary.run()),
    };
    if let Err(e) = zam_store::work_calls::record_call(db, &row).await {
        tracing::warn!(error = %e, "препроцессинг: строка журнала работ не записана");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::settings::{MAX_TOKENS_DEFAULT, ModelAuth, TokenField};

    fn conn(protocol: &str) -> ModelConn {
        ModelConn {
            protocol: protocol.into(),
            vault: Id::new(),
            model: "m".into(),
            auth: ModelAuth::None,
            max_tokens: MAX_TOKENS_DEFAULT,
            token_field: TokenField::Auto,
            body_extra: serde_json::Map::new(),
            pinned: None,
            external: None,
        }
    }

    /// Схема ответа и выключение размышлений — у OpenAI-совместимого в LAN; вне LAN — без
    /// `chat_template_kwargs`; свои ключи пользователя важнее; у Anthropic — без полей.
    #[test]
    fn call_conn_fields() {
        let c = call_conn(&conn("openai"), false);
        assert_eq!(c.body_extra["response_format"]["type"], "json_schema");
        assert_eq!(
            c.body_extra["chat_template_kwargs"],
            json!({"enable_thinking": false})
        );
        let c = call_conn(&conn("openai"), true);
        assert!(c.body_extra.get("chat_template_kwargs").is_none());
        let mut own = conn("openai");
        own.body_extra
            .insert("response_format".into(), json!({"type": "json_object"}));
        let c = call_conn(&own, false);
        assert_eq!(
            c.body_extra["response_format"],
            json!({"type": "json_object"})
        );
        assert!(call_conn(&conn("anthropic"), false).body_extra.is_empty());
    }

    #[test]
    fn summary_roundtrip() {
        let s = RunSummary {
            prompt: RunSummary::prompt_head(&"слово ".repeat(40)),
            steps: 2,
            sources: 9,
            selected: 3,
            reason: None,
            note_dropped: true,
            total_ms: 1234,
            conn: "own".into(),
            variant: "v2".into(),
            stages: StageSummary {
                keys_ms: 1,
                seed_ms: 2,
                rerank_ms: 3,
                round_ms: 4,
                rank_ms: 5,
                model_ms: 6,
                build_ms: 7,
            },
            rerank: "ok".into(),
            label: "weak".into(),
            label_round: "good".into(),
            features: json!({"cov1": 0.5, "must_found": 1}),
            round: RoundSummary {
                ran: true,
                lists: 2,
                added: 3,
            },
            model: ModelSummary {
                shown: 8,
                chosen: 3,
                retried: true,
            },
            brief: BriefSummary {
                attention: vec!["i:A".into()],
                excerpts: 3,
                more: vec!["n:B".into()],
                search_hint: false,
                tokens: 700,
            },
        };
        assert_eq!(s.prompt.chars().count(), JOURNAL_PROMPT_CHARS);
        let run = s.run();
        assert!(run.starts_with("preprocess:{"));
        assert_eq!(RunSummary::parse(&run), Some(s));
        assert_eq!(RunSummary::parse("night:2026-11-30"), None);
    }

    #[test]
    fn summary_reads_m84_journal() {
        let old = r#"preprocess:{"prompt":"запрос","steps":1,"sources":4,"selected":2,"note_dropped":false,"total_ms":20,"conn":"own"}"#;
        let parsed = RunSummary::parse(old).expect("старая строка журнала");
        assert_eq!(parsed.prompt, "запрос");
        assert_eq!(parsed.selected, 2);
        assert_eq!(parsed.variant, "");
        assert_eq!(parsed.stages, StageSummary::default());
        assert_eq!(parsed.features, serde_json::Value::Null);
    }
}
