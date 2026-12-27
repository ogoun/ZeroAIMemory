//! Insights (§7.5, §10.3, §12): создание с дедупликацией, замещение, отзыв, пересмотр,
//! триггеры. С M4.5 тем же путём идут термины словаря (`kind: "term"`, §2): `data` по
//! правилам [`zam_store::TermData`], без дедупликации и триггеров, статус только `active`,
//! конфликт имени или псевдонима — 409 `/problems/term-conflict`; замещение и отзыв — те же
//! операции ([`supersede`], [`retract`]). Правила `certainty` ([`crate::certainty`]) проверяет
//! хранилище в транзакции каждой операции: без `certainty` insight агента — `hypothesis`, человека
//! — без статуса; `axiom` ставит любой автор (агент — по прямому указанию пользователя, §14.2),
//! `theorem` агента — только с `data.evidence {checked, method, result}` (422).
//!
//! **Создание** — `POST /spaces/{space}/entries` с `kind: "insight"` ([`create`]):
//! - поля §7.5: `title`, `body`, `data {kind, experiment?, evidence?, …}` (`data.kind` — один
//!   из [`INSIGHT_KINDS`]), `scope: solution|global`, `status: active|revisit`, `certainty`,
//!   `triggers`, `tags`, `area`, `message`, `links: [{type, target}]` (явные связи графа,
//!   §8.5: `target` — `node:<id>` | `entry:<id>` | `[[Имя]]`, в той же транзакции;
//!   [`super::graph::insight_links`]); плюс `force` и `supersedes_id`;
//! - `scope: global` — запись в Knowledge пользователя запроса (пространство пути проверяется
//!   только на чтение: отзыв доступа к решению — 403 и здесь); без `scope` — по пространству
//!   пути: решение — `solution`, Knowledge — `global`; Rules и Human — 422, если запись туда
//!   разрешена правами (администратор, `rules.agent_write`), иначе раньше — 403/404 доступа;
//! - дедупликация (без `force` и `supersedes_id`, [`dedup`]): тот же нормализованный
//!   заголовок у `active`/`revisit` той же области и — при доступном векторном канале —
//!   dense-косинус `embed_query(title + "\n" + body)` с insight той же области не ниже
//!   `insights.dedup_threshold` (`nearest_dense` по области базы владельца и пространству
//!   записи, без `superseded`/`retracted`; кандидаты перепроверяются по SQLite). Кандидаты
//!   есть → 409 `/problems/possible-duplicate` с `candidates` (до 5) и `dedup: "full" |
//!   "degraded"`; без модели — только заголовок и `dedup: "degraded"` и в успешном ответе;
//! - повтор с тем же `Idempotency-Key` дедупликацию не проходит (иначе запись нашла бы
//!   саму себя) — хранилище вернёт ту же запись (200) или 422 при другом содержимом;
//! - `supersedes_id` — замещение этой записи ([`zam_store::supersede_entry`]).
//!
//! - решение `decision` (M4.5, §5.1): `data.decision` (ADR-поля, [`DecisionData`]) проверяется,
//!   неизвестный ключ — 422; запись агента (токен: создание, замещение) сверяется с действующими
//!   аксиомами-решениями той же области (пространство записи и Knowledge) —
//!   `warnings: ["decision_near_axiom: i:<id> «…»"]` (`decision_warnings`), без отказа записи;
//! - `command_regex`, совпадающий с любой командой частой программы (`python`, `git`, …), —
//!   `warnings: ["trigger_too_broad: <шаблон> — …"]` ([`trigger_warnings`], M8.10 §17.6в п. 4),
//!   без отказа записи; так же при замещении и `PATCH` триггеров;
//!
//! Ответ — запись, её `triggers` и `dedup` (`full` | `degraded` | `skipped` при `force`,
//! `supersedes_id` и повторе по ключу) **[решение исполнителя]**; при замещении — ещё
//! `superseded` (старая запись).
//!
//! Замещение агентом (`supersedes_id`, [`supersede`]) пишется по виду старой записи с метками:
//! значения под `‹secret-T-N›` возвращаются по маскам её ревизии с этой T (задача 6 M7.1, M7
//! §4.3.2, [`super::secret_restore`]), прочая метка — как есть с `secret_mark_kept`. Доступ к
//! старой записи (пространство, вид, не отчёт) проверяется раньше восстановления и раньше 428/409
//! (финальное ревью M7.1, I-1): чужая запись — 404, как у чтения.
//!
//! **Операции:** `POST /entries/{id}/supersede {новая запись}` → 201 `{entry, superseded}`;
//! `POST /entries/{id}/retract {reason}` (у обеих `If-Match: <rev>` необязателен, при наличии
//! проверяется — 409 с `rev` текущей, §11.3; пустая причина → 422; отзыв `superseded` разрешён:
//! замещённый вывод тоже может оказаться ошибочным, а отзыв ничего не удаляет); правка
//! статуса (`active ↔ revisit`) и триггеров — `PATCH /entries/{id}` ([`super::entries`]).
use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use zam_core::{Id, TargetKind, TargetRef};
use zam_index::{VectorFilter, VectorScope};
use zam_store::{
    AnswerBy, Certainty, DEDUP_CANDIDATES_MAX, Db, DedupCandidate, EdgeType, Entry, EntryKind,
    EntryStatus, NewEntry, NewTrigger, REASON_MAX_CHARS, SpaceKind, TRIGGERS_MAX, TriggerKind,
    check_term, create_entry, entry_by_idempotency_key, entry_triggers, get_entry, normalize_area,
    retract_entry, supersede_entry, title_duplicates, validate_trigger,
};

use super::agent_view;
use super::entries::{
    audit_details, check_size, check_title, empty_object, idempotency_key, optional_if_match,
    unprocessable,
};
use super::glossary::{alias_warnings, attach_warnings, broad_alias_warnings};
use super::graph::insight_links;
use super::json_body;
use super::nodes::audit_node;
use super::scope::{
    EntryScope, MemScope, Mode, Role, deny_report_mutation, entry_scope, hidden_entry, live_entry,
    space_scope,
};
use super::secret_restore;
use crate::app::AppState;
use crate::attrib::attribution;
use crate::auth::{Client, Principal};
use crate::error::ApiError;

/// Виды инсайтов (`data.kind`, §7.5).
pub const INSIGHT_KINDS: [&str; 6] = [
    "gotcha",
    "failure",
    "discovery",
    "decision",
    "experiment",
    "pattern",
];
/// Итоги эксперимента (`data.experiment.result`).
pub(crate) const EXPERIMENT_RESULTS: [&str; 3] = ["confirmed", "refuted", "inconclusive"];
/// Ближайших точек на запрос дедупликации: у записи несколько чанков, часть кандидатов
/// отсеивается проверкой по SQLite. [решение исполнителя]
const DEDUP_NEAREST: usize = 20;

/// Тело создания или замещения insight (поля §7.5).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsightReq {
    /// В `POST /spaces/{space}/entries` — `insight` или `term`; в `/supersede` необязателен.
    #[serde(default)]
    kind: Option<EntryKind>,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default = "empty_object")]
    data: Value,
    #[serde(default)]
    tags: Vec<String>,
    area: Option<String>,
    message: Option<String>,
    /// `solution` | `global`.
    scope: Option<String>,
    status: Option<EntryStatus>,
    certainty: Option<Certainty>,
    /// Сырые триггеры: разбираются по одному, чтобы 422 называл индекс.
    triggers: Option<Vec<Value>>,
    #[serde(default)]
    force: bool,
    supersedes_id: Option<String>,
    /// Ревизия замещаемой записи (`supersedes_id`), с которой агент читал её вид: метки
    /// `‹secret-T-N›` нового текста — по её маскам; без неё такие метки — 428 (M7 §4.3.2 п. 3).
    supersedes_rev: Option<i64>,
    /// Явные связи графа `[{type, target}]`.
    links: Option<Vec<Value>>,
    /// Ссылки на файлы `{files: [{path, hash?, commit?}]}` (M4.5 §6.1, [`super::files`]).
    refs: Option<Value>,
}

/// `data` insight: `kind` из [`INSIGHT_KINDS`]; `experiment` и `evidence`, если заданы, —
/// объекты; `experiment.result` — `confirmed | refuted | inconclusive`; у `decision` —
/// `decision` по правилам [`DecisionData`].
///
/// Поля ADR на верхнем уровне `data` решения (`DECISION_TOP_LEVEL`) сервер не читает —
/// 422, даже если `data.decision` есть (создание и `supersede`; ревью задачи 13a M6, I1, m2).
/// Правку `PATCH` проверяет [`check_insight_data_patch`].
pub fn check_insight_data(data: &Value) -> Result<(), ApiError> {
    check_insight_data_with(data, |_| false)
}

/// `data` insight в `PATCH /entries/{id}`: как [`check_insight_data`], но ADR-ключи верхнего
/// уровня, которые уже лежат в сохранённой записи (`stored`, записи до M6), правке не мешают —
/// 422 только за новые (ревью задачи 13a M6, m1).
pub fn check_insight_data_patch(data: &Value, stored: &Value) -> Result<(), ApiError> {
    check_insight_data_with(data, |k| stored.get(k).is_some())
}

fn check_insight_data_with(data: &Value, kept: impl Fn(&str) -> bool) -> Result<(), ApiError> {
    let o = data
        .as_object()
        .ok_or_else(|| unprocessable("data должно быть JSON-объектом"))?;
    let kind = o.get("kind").and_then(Value::as_str);
    if !kind.is_some_and(|k| INSIGHT_KINDS.contains(&k)) {
        return Err(unprocessable(format!(
            "data.kind: одно из {}",
            INSIGHT_KINDS.join(", ")
        )));
    }
    for k in ["experiment", "evidence"] {
        if o.get(k).is_some_and(|v| !v.is_null() && !v.is_object()) {
            return Err(unprocessable(format!("data.{k}: ожидается объект")));
        }
    }
    if let Some(r) = o
        .get("experiment")
        .and_then(|e| e.get("result"))
        .filter(|r| !r.is_null())
        && !r.as_str().is_some_and(|r| EXPERIMENT_RESULTS.contains(&r))
    {
        return Err(unprocessable(format!(
            "data.experiment.result: одно из {}",
            EXPERIMENT_RESULTS.join(", ")
        )));
    }
    // ADR-поля — только у решений
    if kind == Some("decision") {
        // поля ADR на верхнем уровне `data` сервер не читает — запись вышла бы без решения или
        // с его частью (ревью задачи 13a M6, I1, m2); старые ключи записи — не помеха правке
        if let Some(k) = DECISION_TOP_LEVEL
            .iter()
            .find(|k| o.contains_key(**k) && !kept(k))
        {
            return Err(unprocessable(format!(
                "data.{k}: поля решения — в data.decision \
                 ({{kind: \"decision\", decision: {{options, chosen, rationale, …}}}})"
            )));
        }
        if let Some(d) = o.get("decision").filter(|d| !d.is_null()) {
            DecisionData::parse(d)?;
        }
    }
    Ok(())
}

/// Ключи ADR, которые по ошибке кладут на верхний уровень `data` решения вместо
/// `data.decision` ([`check_insight_data`] — 422).
const DECISION_TOP_LEVEL: [&str; 5] = [
    "options",
    "chosen",
    "rationale",
    "consequences",
    "revisit_if",
];

/// Предел длины строк `data.decision` (символов).
const DECISION_TEXT_MAX: usize = 2000;
/// Вариантов в `data.decision.options`.
pub(crate) const DECISION_OPTIONS_MAX: usize = 8;
/// Ключи `data.decision` (ADR, спецификация M4.5 §5.1).
const DECISION_KEYS: [&str; 7] = [
    "context",
    "options",
    "chosen",
    "rationale",
    "consequences",
    "decided_by",
    "revisit_if",
];
/// Близких аксиом в `warnings` (спецификация M4.5 §5.1).
const NEAR_AXIOMS_MAX: usize = 3;

/// ADR-поля решения (`data.decision` у insight `decision`, спецификация M4.5 §5.1); все
/// необязательны, строки — до `DECISION_TEXT_MAX` символов, вариантов — до 8.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecisionData {
    pub context: Option<String>,
    pub options: Vec<String>,
    pub chosen: Option<String>,
    pub rationale: Option<String>,
    pub consequences: Option<String>,
    pub decided_by: Option<AnswerBy>,
    pub revisit_if: Option<String>,
}

impl DecisionData {
    /// Разбор и проверка `data.decision`; ошибка — 422 `data.decision.<ключ>: …`.
    pub fn parse(v: &Value) -> Result<DecisionData, ApiError> {
        let o = v
            .as_object()
            .ok_or_else(|| unprocessable("data.decision: ожидается объект"))?;
        if let Some(k) = o.keys().find(|k| !DECISION_KEYS.contains(&k.as_str())) {
            return Err(unprocessable(format!(
                "data.decision.{k}: неизвестное поле"
            )));
        }
        let text = |k: &str, v: &Value| -> Result<String, ApiError> {
            let s = v
                .as_str()
                .ok_or_else(|| unprocessable(format!("data.decision.{k}: ожидается строка")))?;
            if s.chars().count() > DECISION_TEXT_MAX {
                return Err(unprocessable(format!(
                    "data.decision.{k}: не длиннее {DECISION_TEXT_MAX} символов"
                )));
            }
            Ok(s.to_string())
        };
        let opt = |k: &str| -> Result<Option<String>, ApiError> {
            o.get(k)
                .filter(|v| !v.is_null())
                .map(|v| text(k, v))
                .transpose()
        };
        let options = match o.get("options").filter(|v| !v.is_null()) {
            None => Vec::new(),
            Some(Value::Array(a)) => {
                if a.len() > DECISION_OPTIONS_MAX {
                    return Err(unprocessable(format!(
                        "data.decision.options: не больше {DECISION_OPTIONS_MAX} вариантов"
                    )));
                }
                a.iter()
                    .map(|v| text("options", v))
                    .collect::<Result<_, _>>()?
            }
            Some(_) => {
                return Err(unprocessable(
                    "data.decision.options: ожидается массив строк",
                ));
            }
        };
        let decided_by = match o.get("decided_by").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => Some(
                serde_json::from_value::<AnswerBy>(v.clone())
                    .map_err(|_| unprocessable("data.decision.decided_by: human или agent"))?,
            ),
        };
        Ok(DecisionData {
            context: opt("context")?,
            options,
            chosen: opt("chosen")?,
            rationale: opt("rationale")?,
            consequences: opt("consequences")?,
            decided_by,
            revisit_if: opt("revisit_if")?,
        })
    }
}

/// Предупреждение о `command_regex`, который ловит любую команду частой программы (M8.10 §17.6в
/// п. 4).
pub const TRIGGER_TOO_BROAD: &str = "trigger_too_broad";

/// Предупреждения [`TRIGGER_TOO_BROAD`] к триггерам `ts` записи (M8.10 §17.6в п. 4): шаблон
/// `command_regex` совпадает с любой командой программы из [`zam_store::BROAD_PROGRAMS`]
/// ([`zam_store::broad_command_program`]) — запись проходит, агенту — совет сузить шаблон: такая
/// ловушка всплывает перед каждой командой программы и учит её не читать. Создание, замещение и
/// `PATCH` триггеров.
pub fn trigger_warnings(ts: &[NewTrigger]) -> Vec<String> {
    ts.iter()
        .filter(|t| t.kind == TriggerKind::CommandRegex)
        .filter_map(|t| {
            zam_store::broad_command_program(&t.pattern).map(|prog| {
                format!(
                    "{TRIGGER_TOO_BROAD}: {} — совпадает с любой командой {prog}; добавьте \
                     подкоманду или скрипт",
                    t.pattern
                )
            })
        })
        .collect()
}

/// Сырые триггеры → проверенные: не больше [`TRIGGERS_MAX`]; ошибка — 422 `triggers[i]: …`.
pub fn parse_triggers(raw: Vec<Value>) -> Result<Vec<NewTrigger>, ApiError> {
    if raw.len() > TRIGGERS_MAX {
        return Err(unprocessable(format!(
            "triggers: не больше {TRIGGERS_MAX} на запись"
        )));
    }
    raw.into_iter()
        .enumerate()
        .map(|(i, v)| {
            let t: NewTrigger = serde_json::from_value(v).map_err(|e| {
                unprocessable(format!(
                    "triggers[{i}]: {e} (ожидается {{type: file_glob|command_regex|error_regex|keyword, pattern, tools?}})"
                ))
            })?;
            validate_trigger(&t).map_err(|e| unprocessable(format!("triggers[{i}]: {e}")))?;
            Ok(t)
        })
        .collect()
}

/// Статус новой записи: insight — `active` или `revisit`, term — только `active`.
fn check_new_status(kind: EntryKind, s: Option<EntryStatus>) -> Result<(), ApiError> {
    match (kind, s) {
        (_, None) | (_, Some(EntryStatus::Active)) => Ok(()),
        (EntryKind::Insight, Some(EntryStatus::Revisit)) => Ok(()),
        (_, Some(s)) => Err(unprocessable(format!(
            "status: новая запись — {}, не {} (замещение и отзыв — отдельные операции)",
            if kind == EntryKind::Term {
                "active"
            } else {
                "active или revisit"
            },
            s.as_str()
        ))),
    }
}

/// Режим дедупликации в ответе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupMode {
    /// Заголовок и векторный канал.
    Full,
    /// Только заголовок: векторный канал недоступен или не удался.
    Degraded,
    /// Не выполнялась: `force`, `supersedes_id`, повтор по ключу.
    Skipped,
}

impl DedupMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DedupMode::Full => "full",
            DedupMode::Degraded => "degraded",
            DedupMode::Skipped => "skipped",
        }
    }
}

/// Кандидаты в дубли нового insight в пространстве `space` базы `db` (владелец `owner`)
/// области `area` и режим проверки (см. модуль). Сбой эмбеддинга или индекса — WARN
/// (без текста записи) и `Degraded`, а не ошибка. Третье значение — dense-вектор запроса
/// (при `Full`), его повторно использует проверка близких аксиом.
pub async fn dedup(
    st: &AppState,
    db: &Db,
    owner: Id,
    space: Id,
    title: &str,
    body: &str,
    area: Option<&str>,
) -> Result<(Vec<DedupCandidate>, DedupMode, Option<Vec<f32>>), ApiError> {
    let area = normalize_area(area);
    let mut out = title_duplicates(db, space, title, area.as_deref()).await?;
    let Some(dense) = dedup_dense(st, title, body).await else {
        return Ok((out, DedupMode::Degraded, None));
    };
    let near = InsightNear {
        db,
        owner,
        space,
        area: &area,
    };
    let threshold = st.cfg.insights.dedup_threshold;
    if !near
        .candidates(st, &dense, threshold, DEDUP_CANDIDATES_MAX, &mut out)
        .await?
    {
        return Ok((out, DedupMode::Degraded, None));
    }
    out.truncate(DEDUP_CANDIDATES_MAX);
    Ok((out, DedupMode::Full, Some(dense)))
}

/// Dense-вектор текста проверки дублей — `title + "\n" + body`, как у записи insight
/// ([`dedup`]; проверка похожих [`super::similar`], почти-дубли Rules). `None` — векторного
/// канала нет или эмбеддинг не удался (WARN без текста записи): проверка — только по заголовку.
pub(crate) async fn dedup_dense(st: &AppState, title: &str, body: &str) -> Option<Vec<f32>> {
    dense_of(st, format!("{}\n{body}", title.trim())).await
}

/// Dense-вектор запроса `text` для проверки дублей; `None` — как у [`dedup_dense`].
pub(crate) async fn dense_of(st: &AppState, text: String) -> Option<Vec<f32>> {
    st.index.vector_available().ok()?;
    st.index.vector.as_ref()?;
    let emb = st.index.embedder.clone()?;
    match tokio::task::spawn_blocking(move || emb.embed_query(&text)).await {
        Ok(Ok(e)) => Some(e.dense),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "эмбеддинг для проверки дублей не удался: только заголовок");
            None
        }
        Err(j) => {
            tracing::error!(
                panic = j.is_panic(),
                "эмбеддинг для проверки дублей аварийно завершился"
            );
            None
        }
    }
}

/// Лучший dense-косинус каждой цели вида `kind` среди [`DEDUP_NEAREST`] ближайших к `dense`
/// точек фильтра `filter` (у записи и заметки несколько чанков); точки чужих баз (не из
/// `filter.scopes`) не берутся. `None` — векторного канала нет или поиск не удался (WARN).
pub(crate) async fn best_dense(
    st: &AppState,
    dense: &[f32],
    filter: &VectorFilter,
    kind: TargetKind,
) -> Option<HashMap<Id, f32>> {
    let vector = st.index.vector.clone()?;
    let hits = match vector.nearest_dense(dense, filter, DEDUP_NEAREST).await {
        Ok(h) => h,
        Err(err) => {
            tracing::warn!(error = %err, "векторный поиск дублей не удался: только заголовок");
            return None;
        }
    };
    let mut best: HashMap<Id, f32> = HashMap::new();
    for h in hits
        .iter()
        .filter(|h| h.target.kind == kind && filter.scopes.iter().any(|s| s.user_id == h.user_id))
    {
        let s = best.entry(h.target.id).or_insert(h.score);
        *s = s.max(h.score);
    }
    Some(best)
}

/// Где искать похожие insight: пространство `space` базы `db` владельца `owner`, область `area`
/// (нормализованная; `None` — записи без области).
pub(crate) struct InsightNear<'a> {
    pub db: &'a Db,
    pub owner: Id,
    pub space: Id,
    pub area: &'a Option<String>,
}

impl InsightNear<'_> {
    /// Дописывает к `out` действующие (`active`, `revisit`) insight области с dense-косинусом к
    /// `dense` не ниже `threshold`, сильнейшие первыми, пока в `out` меньше `max`; уже найденные
    /// по заголовку получают оценку. Источник истины — SQLite: точка могла пережить правку или
    /// удаление. `false` — векторный поиск не удался (`out` не тронут).
    pub async fn candidates(
        &self,
        st: &AppState,
        dense: &[f32],
        threshold: f32,
        max: usize,
        out: &mut Vec<DedupCandidate>,
    ) -> Result<bool, ApiError> {
        let filter = VectorFilter {
            scopes: vec![VectorScope {
                user_id: self.owner,
                space_ids: vec![self.space],
            }],
            kinds: vec!["insight".into()],
            exclude_statuses: vec!["superseded".into(), "retracted".into()],
            area: self.area.clone(),
            ..VectorFilter::default()
        };
        let Some(best) = best_dense(st, dense, &filter, TargetKind::Entry).await else {
            return Ok(false);
        };
        let mut ranked: Vec<(Id, f32)> = best.into_iter().filter(|h| h.1 >= threshold).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for (id, score) in ranked {
            if let Some(c) = out.iter_mut().find(|c| c.id == id) {
                c.score = Some(score);
                continue;
            }
            if out.len() >= max {
                break;
            }
            let e = match get_entry(self.db, id).await {
                Ok(e) => e,
                Err(zam_store::StoreError::NotFound) => continue,
                Err(e) => return Err(e.into()),
            };
            let live = e.deleted_at.is_none()
                && e.kind == EntryKind::Insight
                && e.space_id == self.space
                && &e.area == self.area;
            let status = match e.status {
                Some(s @ (EntryStatus::Active | EntryStatus::Revisit)) if live => s,
                _ => continue,
            };
            out.push(DedupCandidate {
                id: e.id,
                title: e.title,
                status,
                certainty: e.certainty,
                reason: "vector",
                score: Some(score),
            });
        }
        Ok(true)
    }
}

/// База, пространство и владелец, где ищутся близкие аксиомы.
struct AxiomScope<'a> {
    db: &'a Db,
    owner: Id,
    space: Id,
}

/// Запись — действующая аксиома-решение области `area` (не `skip`)?
fn is_live_axiom_decision(e: &Entry, area: &Option<String>, skip: Id) -> bool {
    e.id != skip
        && e.deleted_at.is_none()
        && e.kind == EntryKind::Insight
        && e.certainty == Some(Certainty::Axiom)
        && matches!(e.status, Some(EntryStatus::Active | EntryStatus::Revisit))
        && e.data.get("kind").and_then(Value::as_str) == Some("decision")
        && &e.area == area
}

/// Близкие аксиомы нового решения агента (спецификация M4.5 §5.1): действующие `decision` с
/// `certainty: axiom` той же области в пространстве записи и в Knowledge, до
/// [`NEAR_AXIOMS_MAX`]: dense-косинус не ниже `insights.decision_conflict_threshold` или тот же
/// нормализованный заголовок. Ответ — `warnings`; без модели или при сбое векторного канала —
/// только заголовок и `decision_check: degraded`. Запись не отклоняется и сбоем проверки не
/// падает (WARN без текста). Не агент (человек в WebUI) проверки не проходит. `new_id` —
/// только что записанное решение, самого себя оно не находит.
#[allow(clippy::too_many_arguments)]
async fn decision_warnings(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    base: (&Db, Id, Id),
    new_id: Id,
    title: &str,
    body: &str,
    area: Option<&str>,
    dense: Option<Vec<f32>>,
) -> Vec<String> {
    if p.is_human() {
        return Vec::new();
    }
    let knowledge = space_scope(st, p, headers, "knowledge", Mode::Read)
        .await
        .ok();
    let mut scopes = vec![AxiomScope {
        db: base.0,
        owner: base.1,
        space: base.2,
    }];
    if let Some(k) = &knowledge
        && k.space.id != base.2
    {
        scopes.push(AxiomScope {
            db: &k.db,
            owner: k.owner,
            space: k.space.id,
        });
    }
    let area = normalize_area(area);
    // кандидаты: id → (заголовок, оценка); совпадение заголовка — оценка 1
    let mut found: HashMap<Id, (String, f32)> = HashMap::new();
    let mut degraded = false;
    for s in &scopes {
        match title_duplicates(s.db, s.space, title, area.as_deref()).await {
            Ok(c) => {
                for c in c
                    .into_iter()
                    .filter(|c| c.certainty == Some(Certainty::Axiom))
                {
                    if let Ok(e) = get_entry(s.db, c.id).await
                        && is_live_axiom_decision(&e, &area, new_id)
                    {
                        found.insert(e.id, (e.title, 1.0));
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "проверка близких аксиом: заголовки не прочитаны");
                degraded = true;
            }
        }
    }
    match decision_vector(st, &scopes, title, body, area.as_deref(), dense).await {
        Some(hits) => {
            let threshold = st.cfg.insights.decision_conflict_threshold;
            // лучшая оценка на запись (у записи несколько чанков)
            let mut best: HashMap<Id, f32> = HashMap::new();
            for (id, score) in hits.into_iter().filter(|h| h.1 >= threshold) {
                let s = best.entry(id).or_insert(score);
                *s = s.max(score);
            }
            for (id, score) in best {
                if found.contains_key(&id) {
                    continue;
                }
                // источник истины — SQLite: точка могла пережить правку или удаление
                for s in &scopes {
                    if let Ok(e) = get_entry(s.db, id).await
                        && e.space_id == s.space
                        && is_live_axiom_decision(&e, &area, new_id)
                    {
                        found.insert(e.id, (e.title, score));
                        break;
                    }
                }
            }
        }
        None => degraded = true,
    }
    let mut ranked: Vec<(Id, String, f32)> =
        found.into_iter().map(|(id, (t, s))| (id, t, s)).collect();
    ranked.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut out: Vec<String> = ranked
        .into_iter()
        .take(NEAR_AXIOMS_MAX)
        .map(|(id, t, _)| format!("decision_near_axiom: i:{id} «{t}»"))
        .collect();
    if degraded {
        out.push("decision_check: degraded".into());
    }
    out
}

/// Дописывает в `warnings` ответа `v` близкие аксиомы, если `e` — решение (`data.kind`).
async fn attach_decision_warnings(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    base: (&Db, Id, Id),
    e: &Entry,
    dense: Option<Vec<f32>>,
    v: &mut Value,
) {
    if e.data.get("kind").and_then(Value::as_str) != Some("decision") {
        return;
    }
    let w = decision_warnings(
        st,
        p,
        headers,
        base,
        e.id,
        &e.title,
        &e.body,
        e.area.as_deref(),
        dense,
    )
    .await;
    attach_warnings(v, w);
}

/// Ближайшие аксиомы-решения по dense-косинусу: `(id записи, оценка)`; `None` — векторный канал
/// недоступен или не удался (WARN без текста записи).
async fn decision_vector(
    st: &AppState,
    scopes: &[AxiomScope<'_>],
    title: &str,
    body: &str,
    area: Option<&str>,
    dense: Option<Vec<f32>>,
) -> Option<Vec<(Id, f32)>> {
    st.index.vector_available().ok()?;
    // вектор дедупликации (тот же текст) берётся повторно: один `embed_query` на запись
    let dense = match dense {
        Some(d) => d,
        None => dedup_dense(st, title, body).await?,
    };
    let filter = VectorFilter {
        scopes: scopes
            .iter()
            .map(|s| VectorScope {
                user_id: s.owner,
                space_ids: vec![s.space],
            })
            .collect(),
        kinds: vec!["insight".into()],
        exclude_statuses: vec!["superseded".into(), "retracted".into()],
        insight_kinds: vec!["decision".into()],
        certainty: vec!["axiom".into()],
        area: area.map(str::to_string),
        ..VectorFilter::default()
    };
    best_dense(st, &dense, &filter, TargetKind::Entry)
        .await
        .map(|b| b.into_iter().collect())
}

/// Запись как JSON: у insight — её триггеры (`triggers` — массив, у не-insight — нет поля), у
/// задачи — поля [`super::tasks::attach_task`] (длительность, идеи плана — видимые с ролью `role`,
/// [`super::tasks::idea_spaces`]). Агенту `p` по токену — с маской секретов
/// ([`agent_view::view_entry_json_owned`]: редактируемые поля — `‹secret-T-N›`, задача 5 и круги
/// правок 3–5 задачи 6 M7.1; длинное тело — в пуле блокирующих задач); сессии WebUI — исходник.
/// У задачи — и подзадачи `part_of` (`parent`, `subtasks`, `last_activity_at`, `stale`; M7 §5.4)
/// по дереву пространства — один запрос [`zam_store::task_tree`]; строк подзадач в эхо правки и
/// захвата нет — они у карточки [`entry_card_json`].
pub async fn entry_json(p: &Principal, db: &Db, e: &Entry, role: Role) -> Result<Value, ApiError> {
    let v = entry_json_raw(db, e, role, false).await?;
    agent_view::view_entry_json_owned(p, v).await
}

/// [`entry_json`] карточки `GET /entries/{id}`: у общей задачи — ещё строки подзадач
/// `subtasks.items` и `subtasks.truncated` ([`super::tasks::attach_subtask_items`], M7 §5.4 п. 2).
pub async fn entry_card_json(
    p: &Principal,
    db: &Db,
    e: &Entry,
    role: Role,
) -> Result<Value, ApiError> {
    let v = entry_json_raw(db, e, role, true).await?;
    agent_view::view_entry_json_owned(p, v).await
}

/// [`entry_json`] без маски (исходник для любого зрителя); `items` — со строками подзадач.
async fn entry_json_raw(db: &Db, e: &Entry, role: Role, items: bool) -> Result<Value, ApiError> {
    let mut v = serde_json::to_value(e).map_err(|e| ApiError::Internal(e.to_string()))?;
    if e.kind == EntryKind::Insight
        && let Value::Object(o) = &mut v
    {
        o.insert("triggers".into(), json!(entry_triggers(db, e.id).await?));
    }
    if e.kind == EntryKind::Task {
        let ideas =
            zam_store::ideas_of_tasks(db, &[e.id], &super::tasks::idea_spaces(role, e.space_id))
                .await?
                .remove(&e.id)
                .unwrap_or_default();
        let tree = zam_store::task_tree_for(db, e.space_id, &[e.id]).await?;
        let now = zam_store::time::now();
        super::tasks::attach_task(&mut v, e, &ideas, &tree, now);
        if items {
            super::tasks::attach_subtask_items(&mut v, e.id, &tree, now);
        }
    }
    Ok(v)
}

/// Область записи: `global` — Knowledge пользователя запроса (пространство пути проверено
/// на чтение), иначе пространство пути (решение или Knowledge).
pub(crate) async fn target_scope(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    space: &str,
    scope: Option<&str>,
) -> Result<MemScope, ApiError> {
    match scope {
        Some("global") => {
            space_scope(st, p, headers, space, Mode::Read).await?;
            space_scope(st, p, headers, "knowledge", Mode::Write).await
        }
        None | Some("solution") => {
            let sc = space_scope(st, p, headers, space, Mode::Write).await?;
            match (sc.space.kind, scope) {
                (SpaceKind::Solution, _) | (SpaceKind::Knowledge, None) => Ok(sc),
                (SpaceKind::Knowledge, Some(_)) => Err(unprocessable(
                    "scope: solution — запись в пространстве решения; для Knowledge — scope: global",
                )),
                _ => Err(unprocessable(
                    "insight ведётся в пространстве решения или в Knowledge (scope: global)",
                )),
            }
        }
        Some(other) => Err(unprocessable(format!(
            "scope: solution или global, не «{other}»"
        ))),
    }
}

/// Новая запись insight из тела запроса (проверенного [`check_request`]); `refs` — 422.
fn new_entry(
    kind: EntryKind,
    req: InsightReq,
    space: Id,
    key: Option<String>,
    triggers: Vec<NewTrigger>,
    links: Vec<(EdgeType, TargetRef)>,
) -> Result<NewEntry, ApiError> {
    let refs = super::files::refs_field(req.refs.as_ref())?;
    Ok(NewEntry {
        refs,
        space_id: space,
        kind,
        title: req.title,
        body: req.body,
        data: req.data,
        area: req.area,
        tags: req.tags,
        status: req.status,
        certainty: req.certainty,
        idempotency_key: key,
        triggers,
        links,
    })
}

/// Проверка полей insight или term (общая для создания и замещения): заголовок, `data`,
/// размер тела, статус, триггеры. У term `data` и заголовок нормализуются
/// ([`zam_store::check_term`]), триггеров нет.
fn check_request(
    st: &AppState,
    req: &mut InsightReq,
    kind: EntryKind,
) -> Result<Vec<NewTrigger>, ApiError> {
    if req.kind.is_some_and(|k| k != kind) {
        return Err(unprocessable(format!("kind: {}", kind.as_str())));
    }
    if kind == EntryKind::Term {
        let (title, td) = check_term(&req.title, &req.data).map_err(unprocessable)?;
        req.title = title;
        req.data = td.to_value();
        if req.triggers.as_ref().is_some_and(|t| !t.is_empty()) {
            return Err(unprocessable("triggers есть только у insight"));
        }
    } else {
        check_title(&req.title)?;
        check_insight_data(&req.data)?;
    }
    check_size(st, &req.body)?;
    check_new_status(kind, req.status)?;
    parse_triggers(req.triggers.take().unwrap_or_default())
}

/// 409 `/problems/possible-duplicate` с кандидатами и режимом проверки.
fn duplicate(candidates: Vec<DedupCandidate>, mode: DedupMode) -> ApiError {
    let mut extra = Map::new();
    extra.insert("candidates".into(), json!(candidates));
    extra.insert("dedup".into(), json!(mode.as_str()));
    ApiError::PossibleDuplicate {
        detail: format!(
            "похоже на уже записанный insight ({} шт.): допишите к нему (PATCH append_body), \
             замените его (supersedes_id) или запишите всё равно (force: true)",
            candidates.len()
        ),
        extra,
    }
}

/// Текстовые поля новой записи `req`, которые агент строит по виду замещаемой.
fn req_texts(req: &mut InsightReq) -> secret_restore::EntryTexts<'_> {
    secret_restore::EntryTexts {
        title: Some(&mut req.title),
        body: Some(&mut req.body),
        data: Some(&mut req.data),
        tags: Some(&mut req.tags),
        area: req.area.as_mut(),
        ..secret_restore::EntryTexts::default()
    }
}

/// Новая запись `req` агента по виду замещаемой `old` (M7 §4.3.2, задача 6 M7.1): поля
/// [`secret_restore::EntryTexts`] — значения масок старой записи по меткам `‹secret-T-N›` с T этой
/// записи и любой её ревизии из `revs` (финальное ревью M7.1, I-2; повтор по ключу после замещения
/// — ревизия вида уже прежняя). Прочие метки — литералы; правка, выводящая секрет из-под маски, —
/// 422.
fn restore_req(
    old: &Entry,
    revs: &secret_restore::EntryRevs,
    base_rev: i64,
    req: &mut InsightReq,
) -> Result<(usize, Vec<i64>), ApiError> {
    req_texts(req).restore(old.into(), &revs.bases(old), base_rev)
}

/// В тексте новой записи есть метка объекта `‹secret-T-N›` или с номером `‹secret-N›` (метки — по
/// виду замещаемой записи).
fn numbered_marks(req: &InsightReq) -> bool {
    let has = |s: &str| zam_secrets::marks(s).any(|(_, k)| k != zam_secrets::Mark::Plain);
    has(&req.title)
        || has(&req.body)
        || req.tags.iter().any(|t| has(t))
        || req.area.as_deref().is_some_and(has)
        || has(&req.data.to_string())
}

/// 428: замещение с метками `‹secret-…›` без ревизии замещаемой записи (M7 §4.3.2 п. 3).
fn revision_required() -> ApiError {
    ApiError::PreconditionRequired(
        "метки ‹secret-…› нового текста — по виду замещаемой записи: передайте её ревизию \
         (If-Match у /supersede, в CLI — zam insight supersede --rev; в MCP — rev у \
         memory_update_entry supersede; supersedes_rev у supersedes_id, в CLI — zam log insight \
         --supersedes-rev)"
            .into(),
    )
}

/// Итог восстановления замещения: `secret_mark_kept` и ревизии `secret_mark_from_rev`.
type Notes = (usize, Vec<i64>);

/// [`restore_req`] для принципала `p` (старая запись `old` в базе `st`/`db`, доступ к ней уже
/// проверен; база — ревизия `rev` вида, без неё — текущая): человеку — как есть; длинные тела с
/// метками — в пуле блокирующих задач.
async fn restore_for(
    st: &AppState,
    db: &Db,
    p: &Principal,
    old: &Entry,
    rev: Option<i64>,
    req: InsightReq,
) -> Result<(InsightReq, Notes), ApiError> {
    if !agent_view::masks(p) {
        return Ok((req, (0, Vec::new())));
    }
    let base_rev = rev.unwrap_or(old.rev);
    let mut req = req;
    let tags = req_texts(&mut req).tags();
    let max_bytes = super::nodes::write::restore_bytes(st);
    let revs = secret_restore::EntryRevs::load(db, old, &tags, max_bytes).await?;
    if !secret_restore::has_mark(&req.body)
        || req.body.len() + old.body.len() <= agent_view::BLOCKING_FROM
    {
        let notes = restore_req(old, &revs, base_rev, &mut req)?;
        return Ok((req, notes));
    }
    let old = old.clone();
    let (req, notes) = agent_view::blocking(move || {
        let notes = restore_req(&old, &revs, base_rev, &mut req);
        (req, notes)
    })
    .await?;
    Ok((req, notes?))
}

/// Замещаемая запись `old` (id из `supersedes_id`) новой записью вида `kind` в области `sc` —
/// с проверками доступа и вида раньше восстановления меток и раньше 428/409 (финальное ревью
/// M7.1, I-1): нет, удалена или скрыта (отчёт токену) — 404; в базе владельца чужого решения
/// участнику не существует ничего вне пространства решения (Knowledge владельца и т. п.) — 404,
/// как у чтения; отчёт человеку — 409; другое пространство или вид — 422.
async fn supersede_target(
    p: &Principal,
    sc: &MemScope,
    old: Id,
    kind: EntryKind,
) -> Result<Entry, ApiError> {
    let o = match get_entry(&sc.db, old).await {
        Ok(o) if o.deleted_at.is_none() && !hidden_entry(p, &o) => o,
        Ok(_) | Err(zam_store::StoreError::NotFound) => return Err(ApiError::NotFound),
        Err(e) => return Err(e.into()),
    };
    if o.space_id != sc.space.id && sc.owner != sc.user.id {
        return Err(ApiError::NotFound);
    }
    // замещение отчёта — его изменение: человеку 409 (токену отчёт не существует — выше)
    if o.kind == EntryKind::Report {
        return Err(ApiError::ReportImmutable);
    }
    if o.space_id != sc.space.id || o.kind != kind {
        return Err(unprocessable(format!(
            "supersedes_id: {} того же пространства, что и новая запись",
            kind.as_str()
        )));
    }
    Ok(o)
}

/// `POST /spaces/{space}/entries` с `kind: insight` или `term` (тело уже прочитано как
/// JSON): 201 / 200 (повтор по ключу) / 409 possible-duplicate или term-conflict / 422.
pub async fn create(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    client: &Client,
    space: &str,
    body: Value,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: InsightReq = serde_json::from_value(body)
        .map_err(|e| ApiError::BadRequest(format!("некорректное тело: {e}")))?;
    let kind = req.kind.unwrap_or(EntryKind::Insight);
    let sc = target_scope(st, p, headers, space, req.scope.as_deref()).await?;
    // замещаемая запись — с проверками доступа и вида раньше всего прочего (финальное ревью
    // M7.1, I-1): о записи вне доступа агент получает тот же 404, что у чтения, а не 428/409/422
    let target = match req.supersedes_id.as_deref() {
        Some(raw) => Some(supersede_target(p, &sc, super::parse_id(raw)?, kind).await?),
        None => None,
    };
    // замещение агентом по маскированному виду старой записи — значения обратно до проверок
    // текста (M7 §4.3.2)
    let (mut req, (kept, from)) = match &target {
        Some(o) if agent_view::masks(p) => {
            // метки — по ревизиям, с которых агент читал (M7 §4.3.2 п. 3); повтор по ключу
            // ревизию не сверяет (как `/supersede`): её сверит хранилище, кроме повтора
            if req.supersedes_rev.is_none() && numbered_marks(&req) {
                return Err(revision_required());
            }
            if !headers.contains_key("idempotency-key") {
                super::entries::stale_entry(o, req.supersedes_rev)?;
            }
            let rev = req.supersedes_rev;
            restore_for(st, &sc.db, p, o, rev, req).await?
        }
        _ => (req, (0, Vec::new())),
    };
    let triggers = check_request(st, &mut req, kind)?;
    let broad = trigger_warnings(&triggers);
    let raw_links = req.links.take().unwrap_or_default();
    let links = insight_links(
        st, p, headers, &sc.db, sc.owner, &sc.space, sc.role, raw_links,
    )
    .await?;
    let attrib = attribution(p, headers, req.message.take())?;
    let key = idempotency_key(headers)?;
    let repeat = match &key {
        Some(k) => entry_by_idempotency_key(&sc.db, &attrib, k)
            .await?
            .is_some(),
        None => false,
    };
    if let Some(o) = target {
        req.supersedes_id = None;
        let old = o.id;
        let sup_rev = req.supersedes_rev;
        let new = new_entry(kind, req, sc.space.id, key, triggers, links)?;
        // замещение через supersedes_id: ревизия старой — `supersedes_rev`, если задана (If-Match у
        // POST коллекции относился бы к новой записи) [решение исполнителя]
        let (n, o) = supersede_entry(&sc.db, old, sup_rev, new, &attrib)
            .await
            .map_err(|e| agent_view::view_error(p, e.into()))?;
        st.index.notify();
        // аудит — как у POST /entries/{id}/supersede (повтор по ключу — без новой строки)
        if !repeat {
            audit_node(
                st,
                p,
                client,
                sc.user.id,
                sc.owner,
                "entry.supersede",
                old,
                audit_details(sc.space.id, kind),
            )
            .await?;
        }
        let mut v = entry_json(p, &sc.db, &n, sc.role).await?;
        attach_secrets(p, &mut v, &n, &o);
        let old_v = serde_json::to_value(&o).map_err(|e| ApiError::Internal(e.to_string()))?;
        v["superseded"] = agent_view::view_entry_json_owned(p, old_v).await?;
        if kind == EntryKind::Insight {
            v["dedup"] = json!(DedupMode::Skipped.as_str());
            let w = alias_warnings(st, &sc.db, sc.space.id, &n.title, &n.body).await?;
            attach_warnings(&mut v, w);
            attach_decision_warnings(
                st,
                p,
                headers,
                (&sc.db, sc.owner, sc.space.id),
                &n,
                None,
                &mut v,
            )
            .await;
        } else if kind == EntryKind::Term {
            attach_warnings(&mut v, broad_alias_warnings(&n.data));
        }
        attach_warnings(&mut v, broad);
        agent_view::view_json(p, &mut v, &["warnings"]);
        // повтор по ключу — без предупреждения (круг правок 1, M9)
        if !repeat {
            secret_restore::attach_kept(&mut v, kept);
            secret_restore::attach_from_rev(&mut v, &from);
        }
        let status = if repeat {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        };
        return Ok((status, Json(v)));
    }
    // термины — без дедупликации: уникальность имён проверяет хранилище в транзакции записи
    let mut dense: Option<Vec<f32>> = None;
    let mode = if req.force || repeat || kind == EntryKind::Term {
        DedupMode::Skipped
    } else {
        let area = req.area.clone().or_else(|| attrib.area.clone());
        let (mut cands, mode, vec) = dedup(
            st,
            &sc.db,
            sc.owner,
            sc.space.id,
            &req.title,
            &req.body,
            area.as_deref(),
        )
        .await?;
        if !cands.is_empty() {
            // заголовки похожих записей в 409 — агенту с маской
            for c in &mut cands {
                agent_view::view_in_place(p, &mut c.title);
            }
            return Err(duplicate(cands, mode));
        }
        dense = vec;
        mode
    };
    let new = new_entry(kind, req, sc.space.id, key, triggers, links)?;
    // 409 term-conflict — заголовки занятых терминов агенту с маской
    let (mut e, created) = create_entry(&sc.db, new, &attrib)
        .await
        .map_err(|e| agent_view::view_error(p, e.into()))?;
    if created {
        st.index.notify();
    }
    // создание по токену: базы нет — метка `‹secret›` значения не хранит (решение
    // координатора по задаче 6 M7.1); повтор по ключу — без предупреждения
    let kept = if created && agent_view::masks(p) {
        secret_restore::EntryTexts::of(&mut e).marks()
    } else {
        0
    };
    let mut v = entry_json(p, &sc.db, &e, sc.role).await?;
    super::secrets::attach_entry(&mut v, &e);
    if kind == EntryKind::Insight {
        v["dedup"] = json!(mode.as_str());
        let w = alias_warnings(st, &sc.db, sc.space.id, &e.title, &e.body).await?;
        attach_warnings(&mut v, w);
        if created {
            attach_decision_warnings(
                st,
                p,
                headers,
                (&sc.db, sc.owner, sc.space.id),
                &e,
                dense,
                &mut v,
            )
            .await;
        }
    } else if kind == EntryKind::Term {
        attach_warnings(&mut v, broad_alias_warnings(&e.data));
    }
    attach_warnings(&mut v, broad);
    agent_view::view_json(p, &mut v, &["warnings"]);
    secret_restore::attach_kept(&mut v, kept);
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(v)))
}

/// Запись по id — живой insight или term (иначе 404 / 422; отчёт — 409, токену 404:
/// [`deny_report_mutation`]).
fn live_insight(p: &Principal, sc: &EntryScope) -> Result<(), ApiError> {
    live_entry(sc)?;
    deny_report_mutation(p, sc)?;
    if !matches!(sc.entry.kind, EntryKind::Insight | EntryKind::Term) {
        return Err(unprocessable("операция только для insight и term"));
    }
    Ok(())
}

/// Предупреждение замещения insight, взявшего вид прежней записи (M8.10 §17.6): поля её `data`,
/// кроме `kind`, которых нет в теле, не перенесены — `data_not_carried: decision, experiment`.
pub const DATA_NOT_CARRIED: &str = "data_not_carried";

/// Вид замещающего insight (M8.10 §17.6): тело без `data` (или `data: null`) или без `data.kind`
/// берёт `kind` замещаемой записи `old` — как CLI `zam insight supersede` без `--kind` и как
/// `changelog` без вида (M8.3): лишний ход агента на 422 дороже. Остальное `data` прежней
/// ревизии не переносится (`decided_by: human` перешёл бы к записи агента, `evidence`
/// подтверждала бы чужой текст; уверенность не наследуется — `theorem` без `data.evidence` —
/// 422, как раньше) **[решение исполнителя M8.10]**: возвращаются имена таких полей, которых нет
/// в теле. Ключи ADR верхнего уровня записи до M6 ([`DECISION_TOP_LEVEL`]) называются `decision`:
/// в новой записи их место — `data.decision`, на верхнем уровне они дали бы 422 (правка рецензии
/// T13а, Minor B4). Вид в теле есть или у прежней записи его нет — `data` без изменений, пусто.
fn inherit_kind(data: &mut Value, old: &Value) -> Vec<String> {
    if data.is_null() {
        *data = empty_object();
    }
    let (Some(o), Some(kind)) = (
        data.as_object_mut(),
        old.get("kind").filter(|k| k.is_string()),
    ) else {
        return Vec::new();
    };
    if o.get("kind").is_some_and(|k| !k.is_null()) {
        return Vec::new();
    }
    o.insert("kind".into(), kind.clone());
    let mut left: Vec<String> = Vec::new();
    for (k, v) in old.as_object().into_iter().flat_map(|m| m.iter()) {
        let k = if DECISION_TOP_LEVEL.contains(&k.as_str()) {
            "decision"
        } else {
            k.as_str()
        };
        if k != "kind" && !v.is_null() && !o.contains_key(k) && !left.iter().any(|x| x == k) {
            left.push(k.to_string());
        }
    }
    left
}

/// `POST /entries/{id}/supersede {новая запись}` → 201 `{entry, superseded}` (повтор по
/// `Idempotency-Key` — 200); старая — `superseded`, новая — со ссылкой на неё; ничего не
/// удаляется. Уже `superseded`/`retracted` → 409. Аудит `entry.supersede`. Insight без `data.kind`
/// — вид прежней записи (`inherit_kind`, M8.10 §17.6).
pub async fn supersede(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    client: Client,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let sc = entry_scope(&st, &p, &headers, &id, Mode::Write).await?;
    live_insight(&p, &sc)?;
    let rev = optional_if_match(&headers)?;
    let req: InsightReq = json_body(body)?;
    if req.scope.is_some() || req.supersedes_id.is_some() {
        return Err(unprocessable(
            "scope и supersedes_id задаются замещаемой записью, а не телом",
        ));
    }
    // агент писал новую запись по маскированному виду старой — значения обратно (M7 §4.3.2);
    // вид устаревшей ревизии `If-Match` без ключа повтора — 409 раньше восстановления (круг
    // правок 2 задачи 6, B4: как правка записи; повтор по ключу ревизию не сверяет); метки с
    // номером без ревизии — 428: номера — по виду ревизии, с которой агент читал (§4.3.2 п. 3)
    if agent_view::masks(&p) {
        if rev.is_none() && numbered_marks(&req) {
            return Err(revision_required());
        }
        if !headers.contains_key("idempotency-key") {
            super::entries::stale_entry(&sc.entry, rev)?;
        }
    }
    let (mut req, (kept, from)) = restore_for(&st, &sc.db, &p, &sc.entry, rev, req).await?;
    let kind = sc.entry.kind;
    // insight без `data` или без `data.kind` — вид замещаемой записи (M8.10 §17.6); прочее её
    // `data` не переносится — предупреждением
    let not_carried = if kind == EntryKind::Insight {
        inherit_kind(&mut req.data, &sc.entry.data)
    } else {
        Vec::new()
    };
    let triggers = check_request(&st, &mut req, kind)?;
    let broad = trigger_warnings(&triggers);
    let raw_links = req.links.take().unwrap_or_default();
    let links = insight_links(
        &st, &p, &headers, &sc.db, sc.owner, &sc.space, sc.role, raw_links,
    )
    .await?;
    let attrib = attribution(&p, &headers, req.message.take())?;
    let key = idempotency_key(&headers)?;
    let repeat = match &key {
        Some(k) => entry_by_idempotency_key(&sc.db, &attrib, k)
            .await?
            .is_some(),
        None => false,
    };
    let new = new_entry(kind, req, sc.space.id, key, triggers, links)?;
    let (n, o) = supersede_entry(&sc.db, sc.entry.id, rev, new, &attrib)
        .await
        .map_err(|e| agent_view::view_error(&p, e.into()))?;
    st.index.notify();
    if !repeat {
        audit_node(
            &st,
            &p,
            &client,
            sc.user.id,
            sc.owner,
            "entry.supersede",
            sc.entry.id,
            audit_details(sc.space.id, sc.entry.kind),
        )
        .await?;
    }
    let status = if repeat {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    let mut entry = entry_json(&p, &sc.db, &n, sc.role).await?;
    attach_secrets(&p, &mut entry, &n, &sc.entry);
    if kind == EntryKind::Insight {
        let w = alias_warnings(&st, &sc.db, sc.space.id, &n.title, &n.body).await?;
        attach_warnings(&mut entry, w);
        if !not_carried.is_empty() {
            attach_warnings(
                &mut entry,
                vec![format!("{DATA_NOT_CARRIED}: {}", not_carried.join(", "))],
            );
        }
        if !repeat {
            attach_decision_warnings(
                &st,
                &p,
                &headers,
                (&sc.db, sc.owner, sc.space.id),
                &n,
                None,
                &mut entry,
            )
            .await;
        }
    } else if kind == EntryKind::Term {
        attach_warnings(&mut entry, broad_alias_warnings(&n.data));
    }
    attach_warnings(&mut entry, broad);
    agent_view::view_json(&p, &mut entry, &["warnings"]);
    // повтор по ключу — без предупреждения (круг правок 1, M9)
    if !repeat {
        secret_restore::attach_kept(&mut entry, kept);
        secret_restore::attach_from_rev(&mut entry, &from);
    }
    Ok((
        status,
        Json(json!({
            "entry": entry,
            "superseded": entry_json(&p, &sc.db, &o, sc.role).await?,
        })),
    ))
}

/// `secrets_detected` замещающей записи `n`: агенту — только находки, которых нет в замещённой
/// `old` (круг правок 1 задачи 6, M4), человеку — все.
fn attach_secrets(p: &Principal, v: &mut Value, n: &Entry, old: &Entry) {
    if agent_view::masks(p) {
        super::secrets::attach_entry_new(v, n, old);
    } else {
        super::secrets::attach_entry(v, n);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetractReq {
    #[serde(default)]
    reason: Option<String>,
    message: Option<String>,
}

/// `POST /entries/{id}/retract {reason}` → 200 запись `retracted` с `retract_reason`;
/// пустая или длинная причина → 422; уже отозвана → 409. Отзыв `superseded` разрешён.
/// Аудит `entry.retract` (без причины: это текст записи).
pub async fn retract(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    client: Client,
    Path(id): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let sc = entry_scope(&st, &p, &headers, &id, Mode::Write).await?;
    live_insight(&p, &sc)?;
    let rev = optional_if_match(&headers)?;
    let req: RetractReq = json_body(body)?;
    let reason = req.reason.unwrap_or_default();
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(unprocessable("reason: причина отзыва обязательна"));
    }
    if reason.chars().count() > REASON_MAX_CHARS {
        return Err(unprocessable(format!(
            "reason: не длиннее {REASON_MAX_CHARS} символов"
        )));
    }
    let attrib = attribution(&p, &headers, req.message)?;
    let e = retract_entry(&sc.db, sc.entry.id, rev, reason, &attrib).await?;
    st.index.notify();
    audit_node(
        &st,
        &p,
        &client,
        sc.user.id,
        sc.owner,
        "entry.retract",
        sc.entry.id,
        audit_details(sc.space.id, sc.entry.kind),
    )
    .await?;
    Ok(Json(entry_json(&p, &sc.db, &e, sc.role).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §17.6: вид — из прежней записи, если в теле его нет; поля прежней, не переданные
    /// телом, — в списке «не перенесено»; вид в теле — `data` без изменений.
    #[test]
    fn inherit_kind_cases() {
        let old = json!({"kind": "decision", "decision": {"chosen": "a"}, "evidence": null});
        let mut d = Value::Null;
        assert_eq!(inherit_kind(&mut d, &old), ["decision"]);
        assert_eq!(d, json!({"kind": "decision"}));
        let mut d = json!({"decision": {"chosen": "b"}});
        assert!(inherit_kind(&mut d, &old).is_empty());
        assert_eq!(d["kind"], "decision");
        let mut d = json!({"kind": "gotcha"});
        assert!(inherit_kind(&mut d, &old).is_empty());
        assert_eq!(d, json!({"kind": "gotcha"}));
        let mut d = json!({"kind": null});
        assert_eq!(inherit_kind(&mut d, &old), ["decision"]);
        assert_eq!(d["kind"], "decision");
        // ADR-ключи верхнего уровня записи до M6 — одним `decision`
        let legacy = json!({"kind": "decision", "options": ["a"], "chosen": "a", "rationale": "r"});
        let mut d = Value::Null;
        assert_eq!(inherit_kind(&mut d, &legacy), ["decision"]);
        let mut d = json!({"decision": {"chosen": "a"}});
        assert!(inherit_kind(&mut d, &legacy).is_empty());
        // у прежней вида нет — тело как есть (422 «data.kind» — у check_insight_data)
        let mut d = json!({});
        assert!(inherit_kind(&mut d, &json!({})).is_empty());
        assert_eq!(d, json!({}));
    }

    #[test]
    fn insight_data_rules() {
        assert!(check_insight_data(&json!({"kind": "gotcha"})).is_ok());
        assert!(
            check_insight_data(&json!({"kind": "experiment",
                "experiment": {"hypothesis": "h", "result": "refuted"},
                "evidence": {"checked": "c", "method": "m", "result": "r"}}))
            .is_ok()
        );
        for bad in [
            json!({}),
            json!({"kind": "fix"}),
            json!({"kind": "gotcha", "experiment": "x"}),
            json!({"kind": "gotcha", "evidence": []}),
            json!({"kind": "experiment", "experiment": {"result": "maybe"}}),
            json!([]),
        ] {
            assert!(check_insight_data(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn triggers_parsed_with_index() {
        let ok = parse_triggers(vec![
            json!({"type": "file_glob", "pattern": "**/*.sh", "tools": ["Write"]}),
            json!({"type": "keyword", "pattern": "crlf"}),
        ])
        .unwrap();
        assert_eq!(ok.len(), 2);
        for (raw, idx) in [
            (
                vec![
                    json!({"type": "file_glob", "pattern": "*.sh"}),
                    json!({"type": "glob", "pattern": "x"}),
                ],
                "triggers[1]",
            ),
            (
                vec![json!({"type": "command_regex", "pattern": "(a)\\1"})],
                "triggers[0]",
            ),
            (
                vec![json!({"type": "keyword", "pattern": "x", "extra": 1})],
                "triggers[0]",
            ),
        ] {
            match parse_triggers(raw) {
                Err(ApiError::Unprocessable(m)) => assert!(m.starts_with(idx), "{m}"),
                other => panic!("{:?}", other.map(|v| v.len())),
            }
        }
        assert!(parse_triggers(vec![json!({"type": "keyword", "pattern": "x"}); 33]).is_err());
    }

    /// M8.10 §17.6в п. 4: `command_regex` на любую команду частой программы — предупреждение с
    /// именем программы (из нескольких — названная в шаблоне: `py`, а не `python`); с
    /// подкомандой, скриптом или ключом, `^python$` и триггеры других видов — без него.
    #[test]
    fn trigger_warnings_name_program() {
        let t = |kind, p: &str| NewTrigger {
            kind,
            pattern: p.into(),
            tools: None,
        };
        let w = trigger_warnings(&[
            t(TriggerKind::CommandRegex, "python"),
            t(TriggerKind::CommandRegex, r"^git\b"),
            t(TriggerKind::CommandRegex, "py"),
            t(TriggerKind::CommandRegex, "(?i)PowerShell"),
            t(TriggerKind::CommandRegex, r"python\s+build_docx\.py"),
            t(TriggerKind::CommandRegex, r"^git\s+push\b"),
            t(TriggerKind::CommandRegex, r"cargo\s+(test|nextest)"),
            t(TriggerKind::CommandRegex, "^python$"),
            t(TriggerKind::Keyword, "python"),
            t(TriggerKind::ErrorRegex, "python"),
            t(TriggerKind::FileGlob, "**/*.py"),
        ]);
        let msg = |pat: &str, prog: &str| {
            format!(
                "trigger_too_broad: {pat} — совпадает с любой командой {prog}; добавьте \
                 подкоманду или скрипт"
            )
        };
        assert_eq!(
            w,
            [
                msg("python", "python"),
                msg(r"^git\b", "git"),
                msg("py", "py"),
                msg("(?i)PowerShell", "powershell"),
            ]
        );
    }
}
