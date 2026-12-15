//! `POST /recall {event: "prompt", deep: true}` — справка локального препроцессинга (M8.4 §3,
//! §6, §11; признаки `preprocess`, `preprocess_v2`): связка `/recall` с [`crate::preprocess`].
//! Профиль V2 действует по умолчанию; `variant: "m8.4"` с `trace: true` сохраняет прежний отбор
//! для сравнения. V2 добавляет роли выдержек, разделы «Внимание»/«Ещё есть»/«Поиск», оценку
//! достаточности и один уточняющий круг, не меняя срок и формат текста для старых клиентов.
//!
//! - Препроцессинг не действует (настройка выключена, нет подключения, `[works]` выключены, адрес
//!   запрещён, исполнитель на паузе у подключения внутренних работ) — обычный `prompt`,
//!   `preprocess.outcome = off` и `warnings: ["preprocess off: <причина>"]`.
//! - Короткий запрос (короче `preprocess.min_prompt_chars` символов), пересланное сообщение
//!   ([`zam_core::text::is_relayed_message`]) или выключенный тип подсказок `prompt` — без цикла:
//!   `outcome = skipped`, обычные подсказки.
//! - Срок — `preprocess.budget_ms` от начала запроса минус резерв на сборку и учёт
//!   ([`RESERVE_MS`]), а с полем `timeout_ms` тела — не дольше него (M8.9, волна правок стыков,
//!   W1: хук шлёт остаток своего ожидания минус этот резерв, и повтор после сбоя сети не
//!   переждёт хук); затравка — не дольше [`SEED_MS`] (поиск с реранком — не дольше
//!   [`RERANK_MS`]), подключение к модели готовится одновременно с ней.
//! - Отбор (модуль [`crate::preprocess`]): ключи и подзапросы затравки, выданное сессии — мимо,
//!   взвешенный RRF, выдержки и счёт ([`rank`]); порог не пройден — обычные подсказки без
//!   обращения к модели (`empty`); иначе вердикт модели по первым [`engine::SHOWN_MAX`]
//!   выдержкам и слияние ([`engine::merge`]): сильные выдержки ([`rank::strong`], уверенный
//!   первый — среди них) модель не снимает, в v2 добавляются не больше двух выбранных моделью
//!   выдержек; первая новая запись из выбора модели идёт первой, «Внимание» добавляется отдельно;
//!   модель ничего не выбрала, не ответила или не уложилась — сильные выдержки,
//!   справка-страховка `fallback` (причина — в её первой строке и в журнале работ). С M8.10
//!   (§3.1) слот модели — интерактивная полоса с ожиданием не дольше
//!   [`crate::preprocess::client::grace`] от срока `limit` этого запроса; не дождались — причина
//!   `busy` («модель занята другой работой»), запроса к модели нет.
//! - Справка — в `text` вместо обычных подсказок, выданные фрагменты — `items` с `reason:
//!   preprocess` и отметки показа (`session_seen`: подсказка и листы фрагмента, `usage`). Размер
//!   — не больше `preprocess.out_tokens` и места канала агента `output_limit` запроса хука
//!   ([`room`], [`brief::assemble`]); ничего не влезло — `empty`. Справки нет, модель не
//!   ответила — обычные подсказки и раз за сессию строка [`DOWN_LINE`] (`session_seen`, часть
//!   [`DOWN_PART`]). Строка журнала работ — всегда, когда препроцессинг начинался.
//! - `trace: true` — поле `preprocess.trace` ([`trace`]): ключи, кандидаты с текстом, списки
//!   подзапросов, RRF, выдержки, порог, показанное модели, вердикт и выбор — для офлайн-проверки
//!   потерь по стадиям (тексты — те же, что этот токен получает поиском) **[решение исполнителя
//!   M8.4]**.
//! - Контрольная группа A/B: цикл идёт (сбор сравним), выдача — пустая (общее правило `/recall`).

use std::time::Duration;

use axum::http::HeaderMap;
use serde_json::{Value, json};
use tokio::time::Instant;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{SeenItem, SeenKey, SeenTarget};

use super::{Cand, LimitUnit, OutputLimit, RecallReq};
use crate::api::search::targets::SearchTarget;
use crate::api::sessions::RequestSession;
use crate::api::user_settings::UserFlags;
use crate::app::AppState;
use crate::auth::Principal;
use crate::preprocess::brief::{self, Excerpt, V2Attention, V2Excerpt, V2Input, V2More};
use crate::preprocess::client::{
    self, BriefSummary, JournalRow, ModelSummary, RunSummary, WorksModel,
};
use crate::preprocess::engine::{self, Verdict};
use crate::preprocess::rank::{self, Ranked};
use crate::preprocess::settings as pre;
use crate::preprocess::tools::{ApiTools, Seed, SessionLite, TargetLite};
use crate::preprocess::{
    Evidence, Origin, Outcome, Profile, ProfileParams, idents, prompt_head, prompts,
};
use crate::works::model::CallClass;

/// Резерв срока на сборку справки и учёт показа, мс (не больше 1/10 срока).
pub const RESERVE_MS: u64 = 1000;
/// Затравка без модели — не дольше, мс (и не дольше 1/3 срока; M8.9 T11: 3000 → 15 000 —
/// медленный поиск на занятой машине не урезает затравку).
pub const SEED_MS: u64 = 15_000;
/// Поиск затравки с реранком — не дольше, мс (и не дольше 1/5 срока): реранкер на CPU — 1,5–10 с
/// на 20 фрагментов по замеру стенда; не успел — порядок без него **[решение исполнителя M8.4]**;
/// M8.9 T11: 1500 → 10 000 — реранк на CPU успевает.
pub const RERANK_MS: u64 = 10_000;
/// Символов карты кода в строке «Код» — не больше.
pub const CODE_MAX: usize = 3;
/// `reason` выдержки справки в `items`.
pub const REASON_PREPROCESS: &str = "preprocess";
/// Строка «препроцессинг недоступен» (раз за сессию); `{}` — причина.
pub const DOWN_LINE: &str = "ZeroAIMemory: препроцессинг недоступен ({}) — обычные подсказки";
/// Часть отметки `session_seen` строки [`DOWN_LINE`] (цель — пользователь запроса).
pub const DOWN_PART: &str = "preprocess_down";
/// Предупреждение: `deep` без действующего препроцессинга; за ним — причина.
pub const WARN_OFF: &str = "preprocess off";

/// Итог препроцессинга запроса.
pub(super) struct Deep {
    pub outcome: Outcome,
    pub steps: usize,
    pub sources: usize,
    pub selected: usize,
    pub model_ms: u64,
    pub model_tokens: u64,
    /// Затравка, отбор и круг без модели, мс.
    pub seed_ms: u64,
    /// Достаточность после круга: `good | weak | miss | none`.
    pub label: &'static str,
    /// Фактически выполнен круг дополнительного поиска.
    pub round: usize,
    pub attention: usize,
    pub more: usize,
    /// Справка (`ok`, `fallback`).
    pub text: Option<String>,
    /// Выданные фрагменты — учёт показа.
    pub cands: Vec<Cand>,
    /// Листы выданных фрагментов — отметки `session_seen` (`part = chunk_id`).
    pub seen: Vec<SeenItem>,
    pub warning: Option<String>,
    /// Причина строки «недоступен» (`model_error`, `timeout`).
    pub down: Option<&'static str>,
    /// Фактический срок препроцессинга от начала запроса, мс: `budget_ms`, урезанный полем
    /// `timeout_ms` (с резервом на сборку, `span` в [`run`]) — до него продлевается срок учёта
    /// показа (M8.9, доправка волны стыков, m3: не дольше, чем клиент ждёт ответ); у
    /// `off`/`skipped` — `None` (срок запроса прежний).
    pub budget_ms: Option<u64>,
    /// Трасса отбора (`trace: true`).
    pub trace: Option<Value>,
}

impl Deep {
    fn quiet(outcome: Outcome, warning: Option<String>) -> Deep {
        Deep {
            outcome,
            steps: 0,
            sources: 0,
            selected: 0,
            model_ms: 0,
            model_tokens: 0,
            seed_ms: 0,
            label: "none",
            round: 0,
            attention: 0,
            more: 0,
            text: None,
            cands: Vec::new(),
            seen: Vec::new(),
            warning,
            down: None,
            budget_ms: None,
            trace: None,
        }
    }

    /// Поле `preprocess` ответа.
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "outcome": self.outcome.as_str(),
            "steps": self.steps,
            "sources": self.sources,
            "selected": self.selected,
            "model_ms": self.model_ms,
            "model_tokens": self.model_tokens,
            "seed_ms": self.seed_ms,
            "label": self.label,
            "round": self.round,
            "attention": self.attention,
            "more": self.more,
        });
        if let Some(t) = &self.trace {
            v["trace"] = t.clone();
        }
        v
    }
}

/// Причина строки «недоступен» агенту по классу ошибки.
fn down_reason(outcome: Outcome, class: Option<CallClass>) -> &'static str {
    if outcome == Outcome::Timeout || class == Some(CallClass::Timeout) {
        return "не уложился в срок";
    }
    match class {
        // M8.10 §3.1: слота не дождались — запроса не было
        Some(CallClass::Busy) => "модель занята другой работой",
        Some(CallClass::Unavailable | CallClass::Aborted) => "модель не отвечает",
        Some(CallClass::Auth) => "ключ не принят",
        Some(CallClass::NotFound) => "модель не найдена",
        Some(CallClass::BadJson | CallClass::BadResponse) => "ответ модели не по схеме",
        Some(CallClass::Limit | CallClass::Quota | CallClass::Rate) => "предел токенов",
        Some(CallClass::Vault | CallClass::VaultChanged | CallClass::Blocked) => {
            "подключение требует внимания"
        }
        Some(CallClass::Thinking | CallClass::MaxTokens) => "ответ обрезан",
        _ => "ошибка модели",
    }
}

/// Место справки в канале агента из `output_limit` запроса хука (M8.4): весь `text` ответа —
/// в его пределе, как у обычных подсказок; справка заменяет их целиком **[решение исполнителя
/// M8.4]**: поле уже несёт канал агента минус отложенный вывод (Kimi Code) и разделитель —
/// отдельное поле места дублировало бы его.
fn room(l: OutputLimit) -> brief::Room {
    match l.unit {
        LimitUnit::Chars => brief::Room::Chars(l.max),
        LimitUnit::Bytes => brief::Room::Bytes(l.max),
    }
}

/// `hooks.preprocess` ответа `session_start` (§3): `{on, budget_ms}` — действует ли препроцессинг
/// пользователя и его срок. Нет своей строки выключателя — умолчание сервера (M8.10 §17.5).
pub(super) async fn hooks_json(st: &AppState, user: Id, flags: &UserFlags) -> Value {
    let server_default = st.preprocess_default();
    if !flags.preprocess.unwrap_or(server_default) {
        return json!({"on": false, "budget_ms": pre::BUDGET_MS_DEFAULT});
    }
    match pre::load(&st.system, user).await {
        Ok((u, w)) => {
            let on = pre::effective(&u, &w, &st.works(), server_default).on;
            json!({"on": on, "budget_ms": u.budget_ms})
        }
        Err(e) => {
            tracing::warn!(error = %e, "recall: настройки препроцессинга не прочитаны");
            json!({"on": false, "budget_ms": pre::BUDGET_MS_DEFAULT})
        }
    }
}

/// Строка «недоступен» — если её ещё не было в этой сессии (без сессии — всегда).
pub(super) async fn down_line(s: Option<&RequestSession>, user: Id, d: &Deep) -> Option<String> {
    let reason = d.down?;
    if let Some(s) = s {
        let key = down_key(user);
        match zam_store::seen_revs_any_epoch(&s.db, &s.touch.id, std::slice::from_ref(&key)).await {
            Ok(m) if m.contains_key(&key) => return None,
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "recall: показ строки препроцессинга не прочитан"),
        }
    }
    Some(DOWN_LINE.replace("{}", reason))
}

fn down_key(user: Id) -> SeenKey {
    SeenKey {
        owner_id: user,
        target: SeenTarget::Ref(TargetRef {
            kind: TargetKind::Entry,
            id: user,
        }),
        part: DOWN_PART.to_string(),
    }
}

/// Отметка показа строки «недоступен».
pub(super) fn down_seen(user: Id) -> SeenItem {
    SeenItem {
        key: down_key(user),
        rev: 1,
    }
}

/// Вид подсказки `items` по виду улики.
fn cand_kind(kind: &str) -> &'static str {
    match kind.split('/').next().unwrap_or_default() {
        "insight" => "insight",
        "changelog" => "changelog",
        "release" => "release",
        "term" => "term",
        "task" => "task",
        "question" => "question",
        "idea" => "idea",
        _ => "note",
    }
}

/// Метки выдержки: вид insight и достоверность (`gotcha·th`).
fn tags(e: &Evidence) -> String {
    let mut t: Vec<&str> = Vec::new();
    if let Some(k) = e.kind.split_once('/').map(|(_, k)| k) {
        t.push(k);
    }
    if let Some(c) = e.cert.as_deref() {
        t.push(c);
    }
    if !e.stale_refs.is_empty() {
        t.push("файлы изменились, перепроверить");
    }
    if matches!(
        e.status.as_deref(),
        Some("revisit" | "superseded" | "retracted")
    ) {
        t.push("требует пересмотра");
    }
    t.join("·")
}

/// Заголовок выдержки: у записи — «заголовок», у заметки — путь › секция.
fn head(e: &Evidence) -> String {
    if !e.stale_refs.is_empty() {
        return format!("[устаревшие ссылки] {}", e.title);
    }
    if e.id.starts_with("n:") {
        e.title.clone()
    } else {
        format!("«{}»", e.title)
    }
}

/// Почему справка — страховка (первая строка справки): по итогу вердикта.
fn fallback_why(v: Verdict) -> &'static str {
    match v {
        Verdict::NoneSelected | Verdict::Selected => "модель не выбрала выдержки",
        Verdict::TimedOut => "модель не уложилась в срок",
        Verdict::NotAsked => "без модели",
        Verdict::Failed(c) => down_reason(Outcome::ModelError, Some(c)),
    }
}

/// Итог вердикта строкой (журнал работ, трасса): `none_selected`, `timeout`, класс ошибки.
fn verdict_reason(v: Verdict) -> Option<String> {
    match v {
        Verdict::Selected => None,
        Verdict::NoneSelected => Some("none_selected".into()),
        Verdict::TimedOut => Some("timeout".into()),
        Verdict::NotAsked => Some("not_asked".into()),
        Verdict::Failed(c) => Some(c.as_str().to_string()),
    }
}

/// Класс ошибки вердикта.
fn verdict_class(v: Verdict) -> Option<CallClass> {
    match v {
        Verdict::Failed(c) => Some(c),
        _ => None,
    }
}

/// Собранная справка: текст, номера вошедших кандидатов.
struct Built {
    brief: brief::Brief,
    included: Vec<usize>,
}

/// Справка (см. модуль [`crate::preprocess`]): выдержки отобранных `order` (номера в `ranked`)
/// дословно, символы карты — строкой «Код», «ещё найдено» — прочие отобранные и кандидаты по
/// порядку RRF.
#[allow(clippy::too_many_arguments)]
fn build(
    seed: &Seed,
    ranked: &[Ranked],
    rrf: &[(usize, f64)],
    order: &[usize],
    source: brief::Source,
    budget: usize,
    room: Option<brief::Room>,
) -> Built {
    let mut excerpts: Vec<Excerpt> = Vec::new();
    let mut sources: Vec<usize> = Vec::new();
    for &i in order {
        let Some(r) = ranked.get(i) else {
            continue;
        };
        let e = &seed.cands[r.cand];
        let Some(text) = e.text.as_deref() else {
            continue;
        };
        excerpts.push(Excerpt {
            id: e.id.clone(),
            head: head(e),
            tags: tags(e),
            text: r.text(text),
        });
        sources.push(r.cand);
    }
    let chosen: Vec<&str> = excerpts.iter().map(|x| x.id.as_str()).collect();
    let mut unread: Vec<String> = Vec::new();
    let rest = ranked
        .iter()
        .map(|r| r.cand)
        .chain(rrf.iter().map(|(c, _)| *c));
    for c in rest {
        let e = &seed.cands[c];
        if e.is_memory() && !chosen.contains(&e.id.as_str()) && !unread.contains(&e.id) {
            unread.push(e.id.clone());
        }
    }
    let code: Vec<String> = if excerpts.is_empty() {
        Vec::new()
    } else {
        seed.code
            .iter()
            .take(CODE_MAX)
            .map(|e| e.id.clone())
            .collect()
    };
    let input = brief::Input {
        source,
        sources: seed.cands.len(),
        excerpts,
        note: None,
        code,
        unread,
    };
    let b = brief::assemble(&input, budget, room);
    let included = b.included.iter().map(|i| sources[*i]).collect();
    Built { brief: b, included }
}

struct BuiltV2 {
    brief: brief::BriefV2,
    included: Vec<usize>,
    attention: Vec<usize>,
    more: Vec<usize>,
    attention_trace: Vec<Value>,
    more_trace: Vec<Value>,
}

struct Assembled {
    visible: Option<Vec<(String, String, &'static str)>>,
    text: String,
    included: Vec<usize>,
    attention: Vec<usize>,
    more: Vec<usize>,
    search_hint: bool,
    attention_trace: Vec<Value>,
    more_trace: Vec<Value>,
}

fn shown_limit(has_rerank: bool, params: ProfileParams) -> usize {
    if params.structural && !has_rerank {
        params.shown_no_rerank_max
    } else {
        params.shown_max
    }
}

fn strong_limit(verdict: &Verdict, params: ProfileParams) -> usize {
    if params.structural && matches!(verdict, Verdict::Failed(_) | Verdict::TimedOut) {
        params.strong_max + 1
    } else {
        params.strong_max
    }
}

fn attention_source(e: &Evidence) -> bool {
    e.is_rules || matches!(e.kind.as_str(), "insight/gotcha" | "insight/failure")
}

fn filter_weak_model_choices(out: &mut engine::Output, ranked: &[Ranked]) {
    if out.verdict != Verdict::Selected {
        return;
    }
    let Some(first) = ranked.first() else {
        return;
    };
    let floor = 0.25 * first.score;
    out.chosen
        .retain(|n| ranked.get(n - 1).is_some_and(|r| r.score >= floor));
}

fn promote_model_addition(seed: &Seed, ranked: &[Ranked], order: &mut Vec<usize>) {
    let Some(first) = order.first().and_then(|row| ranked.get(*row)) else {
        return;
    };
    let first_id = &seed.cands[first.cand].id;
    let Some(position) = order.iter().position(|row| {
        ranked
            .get(*row)
            .is_some_and(|ranked| seed.cands[ranked.cand].id != *first_id)
    }) else {
        return;
    };
    let row = order.remove(position);
    order.insert(0, row);
}

fn semantic_candidate(seed: &Seed, usable: &dyn Fn(usize) -> bool) -> Option<usize> {
    for name in ["rerank", "prompt"] {
        let found = seed
            .lists
            .iter()
            .find(|(n, _, _)| *n == name)
            .and_then(|(_, _, list)| {
                list.iter()
                    .take(5)
                    .copied()
                    .find(|c| attention_source(&seed.cands[*c]) && usable(*c))
            });
        if found.is_some() {
            return found;
        }
    }
    None
}

fn attention_text(e: &Evidence, r: &Ranked) -> Option<String> {
    let text = e.text.as_deref()?;
    if e.is_rules {
        return crate::preprocess::units::split(text)
            .first()
            .map(|u| text[u.range.clone()].trim().to_string())
            .filter(|s| !s.is_empty());
    }
    r.answer
        .as_ref()
        .and_then(|range| text.get(range.clone()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| (!e.title.trim().is_empty()).then(|| e.title.clone()))
}

fn search_hint(
    seed: &Seed,
    excerpts: &[V2Excerpt],
    included: &[usize],
    enough: Sufficiency,
) -> Option<String> {
    if enough != Sufficiency::Weak {
        return None;
    }
    let missing: Vec<&str> = seed
        .keys
        .iter()
        .filter(|key| key.must)
        .filter(|key| {
            !seed.cands.iter().any(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|text| text.to_lowercase().contains(&key.text.to_lowercase()))
            })
        })
        .map(|key| key.text.as_str())
        .collect();
    let covered = |key: &crate::preprocess::keys::Key| {
        included.iter().any(|i| {
            excerpts
                .get(*i)
                .is_some_and(|e| rank::text_weight(std::slice::from_ref(key), &e.text) > 0.0)
        })
    };
    let mut keys: Vec<&str> = seed
        .keys
        .iter()
        .filter(|key| !covered(key))
        .take(4)
        .map(|key| key.text.as_str())
        .collect();
    if keys.is_empty() {
        keys = seed
            .keys
            .iter()
            .take(4)
            .map(|key| key.text.as_str())
            .collect();
    }
    let mut hint = "найдено слабо".to_string();
    if !missing.is_empty() {
        hint.push_str(&format!(
            " — {} в памяти не встречается",
            missing
                .iter()
                .map(|key| format!("«{key}»"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !keys.is_empty() {
        hint.push_str(&format!(
            "; искать самому: memory_search «{}».",
            keys.join(" ")
        ));
    }
    Some(hint)
}

/// Справка v2: строки «Внимание» и «Ещё есть» без повторов в текущей эпохе, полные размеры
/// источников и поисковая подсказка только при слабом итоге после круга.
struct V2Build {
    source: brief::Source,
    budget: usize,
    room: Option<brief::Room>,
    params: ProfileParams,
}

async fn build_v2(
    tools: &ApiTools,
    seed: &mut Seed,
    ranked: &[Ranked],
    rrf: &[(usize, f64)],
    order: &[usize],
    enough: Sufficiency,
    build: V2Build,
) -> BuiltV2 {
    let V2Build {
        source,
        budget,
        room,
        params,
    } = build;
    if enough == Sufficiency::Miss {
        return BuiltV2 {
            brief: brief::BriefV2 {
                visible: Vec::new(),
                text: String::new(),
                included: Vec::new(),
                attention: Vec::new(),
                more: Vec::new(),
            },
            included: Vec::new(),
            attention: Vec::new(),
            more: Vec::new(),
            attention_trace: Vec::new(),
            more_trace: Vec::new(),
        };
    }
    tools.fill_full_tokens(&mut seed.cands).await;
    let attention_candidates: Vec<usize> = ranked.iter().map(|r| r.cand).collect();
    let unseen_attention = tools
        .unseen_part(&seed.cands, &attention_candidates, "attention")
        .await;
    let semantic = semantic_candidate(seed, &|c| unseen_attention.contains(&c))
        .and_then(|cand| ranked.iter().position(|r| r.cand == cand));
    let first_score = ranked.first().map_or(0.0, |r| r.score);
    let mut attention_ranked = Vec::new();
    let mut attention_ids = Vec::new();
    if let Some(i) = semantic {
        attention_ranked.push(i);
        attention_ids.push(seed.cands[ranked[i].cand].id.clone());
    }
    for (i, r) in ranked.iter().enumerate() {
        let e = &seed.cands[r.cand];
        if attention_ranked.len() >= params.attn_max {
            break;
        }
        if attention_source(e)
            && unseen_attention.contains(&r.cand)
            && r.score >= 0.4 * first_score
            && !attention_ids.contains(&e.id)
        {
            attention_ranked.push(i);
            attention_ids.push(e.id.clone());
        }
    }

    let mut rows = order.to_vec();
    for i in &attention_ranked {
        let id = &seed.cands[ranked[*i].cand].id;
        if !rows
            .iter()
            .filter_map(|row| ranked.get(*row))
            .any(|r| seed.cands[r.cand].id == *id)
        {
            rows.push(*i);
        }
    }
    let mut excerpts = Vec::new();
    let mut sources = Vec::new();
    for row in rows {
        let Some(r) = ranked.get(row) else {
            continue;
        };
        let e = &seed.cands[r.cand];
        let Some(text) = e.text.as_deref() else {
            continue;
        };
        excerpts.push(V2Excerpt {
            id: e.id.clone(),
            head: head(e),
            tags: tags(e),
            text: r.text(text),
            answer: r
                .answer
                .as_ref()
                .and_then(|range| text.get(range.clone()))
                .map(str::to_string),
            updated_at: e.updated_at.clone(),
            full_tokens: e.full_tokens,
        });
        sources.push(r.cand);
    }
    let mut attention = Vec::new();
    for row in attention_ranked {
        let r = &ranked[row];
        let e = &seed.cands[r.cand];
        let Some(excerpt) = excerpts.iter().position(|x| x.id == e.id) else {
            continue;
        };
        let Some(text) = attention_text(e, r) else {
            continue;
        };
        attention.push(V2Attention { excerpt, text });
    }

    let all: Vec<usize> = (0..seed.cands.len()).collect();
    let unseen_more = tools.unseen_part(&seed.cands, &all, "more").await;
    let mut more = Vec::new();
    let mut more_sources = Vec::new();
    for c in ranked
        .iter()
        .map(|r| r.cand)
        .chain(rrf.iter().map(|(c, _)| *c))
    {
        let e = &seed.cands[c];
        if more.len() >= params.more_max {
            break;
        }
        if e.is_memory()
            && unseen_more.contains(&c)
            && !excerpts.iter().any(|x| x.id == e.id)
            && !attention_ids.contains(&e.id)
            && !more.iter().any(|m: &V2More| m.id == e.id)
        {
            more.push(V2More {
                id: e.id.clone(),
                head: head(e),
                tags: tags(e),
                updated_at: e.updated_at.clone(),
                full_tokens: e.full_tokens,
            });
            more_sources.push(c);
        }
    }
    let code = if excerpts.is_empty() {
        Vec::new()
    } else {
        seed.code
            .iter()
            .take(CODE_MAX)
            .map(|e| e.id.clone())
            .collect()
    };
    let mut input = V2Input {
        source,
        sources: seed.cands.len(),
        search_hint: search_hint(seed, &excerpts, &[], enough),
        excerpts,
        attention,
        more,
        code,
    };
    let mut b = brief::assemble_v2(&input, budget, room);
    let included_of = |b: &brief::BriefV2| {
        b.included
            .iter()
            .filter_map(|i| sources.get(*i).copied())
            .fold(Vec::new(), |mut out, c| {
                if !out.contains(&c) {
                    out.push(c);
                }
                out
            })
    };
    let hint = search_hint(seed, &input.excerpts, &b.included, enough);
    if hint != input.search_hint {
        input.search_hint = hint;
        b = brief::assemble_v2(&input, budget, room);
    }
    let included = included_of(&b);
    let attention: Vec<usize> = b
        .attention
        .iter()
        .filter_map(|i| sources.get(*i).copied())
        .collect();
    let more: Vec<usize> = b
        .more
        .iter()
        .filter_map(|id| {
            input
                .more
                .iter()
                .position(|m| m.id == *id)
                .and_then(|i| more_sources.get(i).copied())
        })
        .collect();
    let attention_trace = b
        .attention
        .iter()
        .filter_map(|i| {
            let excerpt = input.excerpts.get(*i)?;
            let attention = input.attention.iter().find(|a| a.excerpt == *i)?;
            Some(json!({"id": excerpt.id, "text": attention.text}))
        })
        .collect();
    let more_trace = b
        .more
        .iter()
        .filter_map(|id| {
            input.more.iter().find(|m| m.id == *id).map(|m| {
                json!({
                    "id": m.id,
                    "head": m.head,
                    "tags": m.tags,
                    "updated_at": m.updated_at,
                    "full_tokens": m.full_tokens,
                })
            })
        })
        .collect();
    BuiltV2 {
        brief: b,
        included,
        attention,
        more,
        attention_trace,
        more_trace,
    }
}

/// Трасса отбора (поле `preprocess.trace` при `trace: true`, офлайн-проверка потерь по стадиям):
/// ключи, кандидаты с текстом, списки подзапросов, RRF, отобранные с выдержками, порог,
/// показанное модели, вердикт и выбор — номера кандидатов с 1.
#[allow(clippy::too_many_arguments)]
fn trace(
    seed: &Seed,
    rrf: &[(usize, f64)],
    ranked: &[Ranked],
    gate: bool,
    protected: bool,
    shown: &[(String, String)],
    limits: (usize, usize),
    fallback: bool,
    order: &[usize],
    out: &engine::Output,
    chosen: &[usize],
    http_status: Option<u16>,
    summary: &RunSummary,
    assembled: &Assembled,
) -> Value {
    let n = |c: usize| c + 1;
    json!({
        "metrics_version":2,
        "fallback":fallback,
        "ordered": order.iter().filter_map(|i|ranked.get(*i)).map(|r|n(r.cand)).collect::<Vec<_>>(),
        "previews": shown.iter().zip(ranked).enumerate().filter(|_|out.calls>0).map(|(i,((_,s),r))|json!({
            "n":n(r.cand),"text":prompts::preview(s,i,limits.0,limits.1)
        })).collect::<Vec<_>>(),
        "visible":assembled.visible.as_ref().map(|v|v.iter().map(|(id,text,part)|json!({"id":id,"text":text,"part":part})).collect::<Vec<_>>()),
        "keys": seed.keys.iter().map(|k| json!({
            "text": k.text, "kind": format!("{:?}", k.kind).to_lowercase(),
            "weight": (k.weight * 1000.0).round() / 1000.0, "must": k.must,
        })).collect::<Vec<_>>(),
        "candidates": seed.cands.iter().enumerate().map(|(i, e)| json!({
            "n": n(i), "id": e.id, "title": e.title, "seen": e.seen,
            "sources": e.sources, "updated_at": e.updated_at,
            "rev":e.loc.map(|l|l.rev), "chunks":e.chunk_ids,"stale_refs":e.stale_refs,"status":e.status,
            "text": e.text.as_deref().unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "lists": seed.lists.iter().map(|(name, w, l)| json!({
            "name": name, "weight": w, "ranks": l.iter().map(|c| n(*c)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "rrf": rrf.iter().map(|(c, _)| n(*c)).collect::<Vec<_>>(),
        "ranked": ranked.iter().map(|r| {
            let excerpt = r.text(seed.cands[r.cand].text.as_deref().unwrap_or_default());
            let roles = crate::preprocess::units::split(&excerpt).iter()
                .map(|u| format!("{:?}", u.role).to_lowercase()).collect::<Vec<_>>();
            json!({
                "n": n(r.cand), "score": (r.score * 1000.0).round() / 1000.0,
                "coverage": (r.coverage * 1000.0).round() / 1000.0, "must": !r.musts.is_empty(),
                "excerpt": excerpt, "roles": roles, "ranges":r.excerpt,
            })
        }).collect::<Vec<_>>(),
        "gate": gate,
        "confident": protected,
        "shown": ranked.iter().take(shown.len()).map(|r| n(r.cand)).collect::<Vec<_>>(),
        "verdict": verdict_reason(out.verdict).unwrap_or_else(|| "selected".into()),
        "http_status": http_status,
        "model_chosen": out.chosen,
        "chosen": chosen.iter().map(|c| n(*c)).collect::<Vec<_>>(),
        "variant": summary.variant,
        "stages": summary.stages,
        "rerank": summary.rerank,
        "label": summary.label,
        "label_round": summary.label_round,
        "features": summary.features,
        "round": summary.round,
        "round_lists": seed.lists.iter().filter(|(name, _, _)| name.starts_with("round_"))
            .map(|(name, _, _)| *name).collect::<Vec<_>>(),
        "model": summary.model,
        "brief": summary.brief,
        "attention": assembled.attention_trace,
        "more": assembled.more_trace,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sufficiency {
    Good,
    Weak,
    Miss,
}

impl Sufficiency {
    fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Weak => "weak",
            Self::Miss => "miss",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
struct Features {
    cov1: f64,
    gap: f64,
    conc: f64,
    agree: usize,
    must_found: usize,
    must_total: usize,
    channels: Vec<String>,
}

struct Selection {
    rrf: Vec<(usize, f64)>,
    ranked: Vec<Ranked>,
    features: Features,
    enough: Sufficiency,
    protected: bool,
}

fn select(seed: &Seed, profile: ProfileParams, dialogue_retrieval: bool) -> Selection {
    let lists: Vec<(f64, Vec<usize>)> = seed
        .lists
        .iter()
        .map(|(_, w, l)| {
            let l = l.iter().copied().filter(|c| !seed.cands[*c].seen).collect();
            (*w, l)
        })
        .collect();
    let rrf = rank::weighted_rrf(&lists);
    let hybrid: Vec<usize> = seed
        .lists
        .iter()
        .find(|(name, _, _)| *name == "prompt")
        .map(|(_, _, l)| {
            l.iter()
                .copied()
                .filter(|c| !seed.cands[*c].seen)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let ranked = rank::rank_with_profile(&seed.cands, &rrf, &seed.keys, profile, &hybrid);
    let protected = rank::passes(&ranked) && rank::confident(&ranked, &seed.keys);
    let cov1 = ranked.first().map_or(0.0, |r| r.coverage);
    let gap = match (ranked.first(), ranked.get(1)) {
        (Some(first), Some(second)) if second.score > 0.0 => first.score / second.score,
        (Some(first), None) if first.score > 0.0 => rank::MARGIN,
        _ => 0.0,
    };
    let ten: f64 = rrf.iter().take(10).map(|(_, score)| score).sum();
    let three: f64 = rrf.iter().take(3).map(|(_, score)| score).sum();
    let conc = if ten > 0.0 { three / ten } else { 0.0 };
    let (agree, channels) = ranked.first().map_or((0, Vec::new()), |first| {
        let agree = if dialogue_retrieval {
            seed.lists
                .iter()
                .zip(&lists)
                .filter(|(_, (_, list))| list.iter().take(5).any(|c| *c == first.cand))
                .map(|((name, _, _), _)| match *name {
                    "rerank" | "prompt" => "prompt",
                    "must" | "keys" | "round_must" | "round_keys" => "keys",
                    other => other,
                })
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        } else {
            lists
                .iter()
                .filter(|(_, list)| list.iter().take(5).any(|c| *c == first.cand))
                .count()
        };
        (agree, seed.cands[first.cand].sources.clone())
    });
    let must: Vec<usize> = seed
        .keys
        .iter()
        .enumerate()
        .filter(|(_, key)| key.must)
        .map(|(i, _)| i)
        .collect();
    let must_found = must
        .iter()
        .filter(|i| {
            seed.cands.iter().any(|e| {
                e.text.as_deref().is_some_and(|text| {
                    rank::text_weight(std::slice::from_ref(&seed.keys[**i]), text) > 0.0
                })
            })
        })
        .count();
    let features = Features {
        cov1,
        gap,
        conc,
        agree,
        must_found,
        must_total: must.len(),
        channels,
    };
    let enough = if cov1 < rank::TAU {
        Sufficiency::Miss
    } else if protected || (agree >= 2 && must_found == must.len()) {
        Sufficiency::Good
    } else {
        Sufficiency::Weak
    };
    Selection {
        rrf,
        ranked,
        features,
        enough,
        protected,
    }
}

fn correction_until(
    params: ProfileParams,
    enough: Sufficiency,
    now: Instant,
    deadline: Instant,
) -> Option<Instant> {
    (params.correction_round
        && enough != Sufficiency::Good
        && now + Duration::from_secs(12) <= deadline)
        .then(|| (now + Duration::from_secs(5)).min(deadline))
}

#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
struct CorrectionSummary {
    ran: bool,
    lists: usize,
    added: usize,
}

impl ApiTools {
    async fn correction_round(
        &self,
        seed: &mut Seed,
        prompt: &str,
        until: Instant,
    ) -> CorrectionSummary {
        let before = seed.cands.len();
        let queries = if !self.st.cfg.recall.dialogue_retrieval {
            let mut queries: Vec<(&'static str, f64, String, usize)> = seed
                .keys
                .iter()
                .filter(|key| key.must)
                .skip(3)
                .take(3)
                .map(|key| ("round_must", 1.5, key.text.clone(), 6))
                .collect();
            let words = seed.keys[seed.keys.len().min(8)..seed.keys.len().min(16)]
                .iter()
                .map(|key| key.text.clone())
                .collect::<Vec<_>>()
                .join(" ");
            if !words.trim().is_empty() {
                queries.push(("round_keys", 0.7, words, 20));
            }
            let spans = rank::spans(prompt);
            if spans.len() >= 3 {
                let mut phrases: Vec<(usize, f64, String)> = spans
                    .into_iter()
                    .enumerate()
                    .map(|(i, range)| {
                        let text = prompt[range].trim().to_string();
                        (i, rank::text_weight(&seed.keys, &text), text)
                    })
                    .filter(|(_, _, text)| !text.is_empty())
                    .collect();
                phrases.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                queries.extend(
                    phrases
                        .into_iter()
                        .take(3)
                        .map(|(_, _, text)| ("round_prompt", 0.7, text, 10)),
                );
            }

            queries
        } else {
            // One independent follow-up, restricted to a missing requirement.
            let missing = seed.keys.iter().find(|k| {
                k.must
                    && !seed.cands.iter().any(|e| {
                        e.stale_refs.is_empty()
                            && e.text.as_deref().is_some_and(|text| {
                                rank::text_weight(std::slice::from_ref(*k), text) > 0.0
                            })
                    })
            });
            let query = if let Some(key) = missing {
                ("round_must", 1.5, key.text.clone(), 6)
            } else {
                let Some(span) = rank::spans(prompt).into_iter().rev().find(|r| {
                    !prompt[r.clone()].trim().is_empty()
                        && prompt[r.clone()].trim() != prompt.trim()
                }) else {
                    return CorrectionSummary::default();
                };
                (
                    "round_prompt",
                    0.7,
                    zam_core::dialogue::search_text(
                        prompt[span].trim(),
                        zam_store::search::QUERY_MAX_CHARS,
                    ),
                    10,
                )
            };
            vec![query]
        };
        let searches = queries.iter().map(|(_, _, query, top_k)| {
            self.search_chunks_budget(
                query,
                false,
                *top_k,
                Origin::Search,
                until,
                Profile::V2.params().search_budget,
            )
        });
        let results = futures_util::future::join_all(searches).await;
        let mut lists = 0;
        for ((name, weight, _, _), (evs, _)) in queries.into_iter().zip(results) {
            let old = seed.lists.len();
            seed.add_list(name, weight, evs);
            lists += usize::from(seed.lists.len() > old);
        }
        CorrectionSummary {
            ran: true,
            lists,
            added: seed.cands.len() - before,
        }
    }
}

/// Срок препроцессинга от приёма запроса, мс (W1): `budget_ms` минус резерв на сборку и учёт
/// ([`RESERVE_MS`], не больше 1/10 срока), а с полем `timeout_ms` — не больше него.
pub(super) fn limit_ms(budget_ms: u64, timeout_ms: Option<u64>) -> u64 {
    let own = budget_ms - RESERVE_MS.min(budget_ms / 10);
    timeout_ms.map_or(own, |t| own.min(t))
}

/// Препроцессинг запроса `req` (см. модуль). `t0` — начало запроса `/recall`; `prompt_on` —
/// тип подсказок `prompt` пользователя включён; `timeout_ms` — поле тела как есть (до урезания
/// пределом `recall.max_timeout_ms`): срок — меньший из `budget_ms − резерв` и него ([`limit_ms`]).
#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    req: &RecallReq,
    session: Option<&RequestSession>,
    targets: &[SearchTarget],
    code: Option<(zam_store::Db, String)>,
    user: Id,
    flags: &UserFlags,
    prompt_on: bool,
    t0: Instant,
    timeout_ms: Option<u64>,
) -> Deep {
    let profile = req
        .variant
        .as_deref()
        .and_then(Profile::parse)
        .unwrap_or_default();
    let params = profile.params();
    let server_default = st.preprocess_default();
    if !flags.preprocess.unwrap_or(server_default) {
        return Deep::quiet(
            Outcome::Off,
            Some(format!("{WARN_OFF}: {}", pre::OFF_SETTING)),
        );
    }
    let (u, w) = match pre::load(&st.system, user).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(error = %e, "recall: настройки препроцессинга не прочитаны");
            return Deep::quiet(Outcome::Off, Some(format!("{WARN_OFF}: settings")));
        }
    };
    let cfg = st.works();
    let eff = pre::effective(&u, &w, &cfg, server_default);
    // M8.10 §17.6г: подключение задачи `preprocess` — в момент вызова
    let Some(model_conn) = eff.model.clone() else {
        let why = eff.reason.unwrap_or(pre::OFF_SETTING);
        return Deep::quiet(Outcome::Off, Some(format!("{WARN_OFF}: {why}")));
    };
    let raw = req.prompt.as_deref().unwrap_or_default();
    let bounded;
    let prompt = if params.structural && raw.len() > crate::preprocess::PROMPT_MAX_BYTES {
        let half = crate::preprocess::PROMPT_MAX_BYTES / 2;
        bounded = format!(
            "{} {}",
            &raw[..raw.floor_char_boundary(half - 1)],
            &raw[raw.ceil_char_boundary(raw.len() - half)..]
        );
        bounded.as_str()
    } else {
        prompt_head(raw)
    };
    let dialogue_retrieval = st.cfg.recall.dialogue_retrieval;
    if dialogue_retrieval
        && params.structural
        && zam_core::dialogue::need(prompt, 0) == zam_core::dialogue::Need::None
    {
        return Deep::quiet(Outcome::Skipped, None);
    }
    let short = (prompt.trim().chars().count() as u64) < u.min_prompt_chars;
    if !prompt_on || short || prompt.trim().is_empty() || zam_core::text::is_relayed_message(prompt)
    {
        return Deep::quiet(Outcome::Skipped, None);
    }
    let limit = limit_ms(u.budget_ms, timeout_ms);
    let deadline = t0 + Duration::from_millis(limit);
    // доли затравки и реранка — от срока, который у запроса есть на деле: у повтора хука после
    // сбоя сети он короче `budget_ms` (W1), и модели остаётся та же доля
    let span = u.budget_ms.min(limit + RESERVE_MS.min(u.budget_ms / 10));
    let started = Instant::now();
    let mut summary = RunSummary {
        prompt: RunSummary::prompt_head(prompt),
        conn: model_conn.id.to_string(),
        ..RunSummary::default()
    };
    let db = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => {
            tracing::warn!(error = %e, "recall: база пользователя препроцессинга недоступна");
            return Deep::quiet(Outcome::Off, Some(format!("{WARN_OFF}: storage")));
        }
    };
    let mut h = headers.clone();
    h.remove(crate::attrib::SESSION_HEADER);
    let tools = ApiTools {
        st: st.clone(),
        p: p.clone(),
        headers: h,
        solution: req.solution.clone(),
        targets: targets
            .iter()
            .map(|t| TargetLite {
                owner: t.owner,
                db: t.db.clone(),
                spaces: t.space_ids(),
            })
            .collect(),
        code,
        session: session.map(|s| SessionLite {
            db: s.db.clone(),
            id: s.touch.id.clone(),
            epoch: s.touch.epoch,
        }),
    };
    let ctx = crate::works::NightCtx::new(st.clone());
    // подключение к модели готовится вместе с затравкой
    let now = Instant::now();
    let seed_until = (now + Duration::from_millis(SEED_MS.min(span / 3))).min(deadline);
    let rerank_until = (now + Duration::from_millis(RERANK_MS.min(span / 5))).min(seed_until);
    let found = idents::extract(prompt);
    let (opened, (mut seed, seed_stage_ms)) = tokio::join!(
        WorksModel::open(
            &ctx,
            user,
            &model_conn,
            eff.executor,
            w.clone(),
            db.clone(),
            Duration::from_millis(limit)
        ),
        async {
            let started = Instant::now();
            let mut seed = tools
                .seed_with_profile(prompt, &found, seed_until, rerank_until, params)
                .await;
            // выданное сессии — у агента уже есть: в отбор не идёт
            tools.mark_seen(&mut seed.cands).await;
            (seed, started.elapsed().as_millis() as u64)
        }
    );
    let rank_started = Instant::now();
    let mut selection = select(&seed, params, dialogue_retrieval);
    let mut rank_ms = rank_started.elapsed().as_millis() as u64;
    let label = selection.enough;
    let round_started = Instant::now();
    let round =
        if let Some(until) = correction_until(params, selection.enough, Instant::now(), deadline) {
            let round = tools.correction_round(&mut seed, prompt, until).await;
            let rank_started = Instant::now();
            selection = select(&seed, params, dialogue_retrieval);
            rank_ms += rank_started.elapsed().as_millis() as u64;
            round
        } else {
            CorrectionSummary::default()
        };
    let round_ms = round_started.elapsed().as_millis() as u64;
    let seed_ms = seed_stage_ms + rank_ms + round_ms;
    let Selection {
        rrf,
        ranked,
        features,
        enough,
        protected,
        ..
    } = selection;
    let gate = enough != Sufficiency::Miss;
    let has_rerank = seed.lists.iter().any(|(name, _, _)| *name == "rerank");
    let shown: Vec<(String, String)> = ranked
        .iter()
        .take(shown_limit(has_rerank, params))
        .map(|r| {
            let e = &seed.cands[r.cand];
            let text = r.text(e.text.as_deref().unwrap_or_default());
            (head(e), rank::highlight(&seed.keys, &text))
        })
        .collect();
    let (model, open_error) = match opened {
        Ok(m) => (Some(m), None),
        Err(r) => (None, Some(r.error.class)),
    };
    // вердикт — только если порог пройден: иначе обычные подсказки без обращения к модели
    let model_started = Instant::now();
    let (first_four_tokens, other_tokens) = if params.structural {
        if has_rerank { (160, 160) } else { (120, 50) }
    } else {
        (prompts::PREVIEW_TOKENS, prompts::PREVIEW_TOKENS)
    };
    let out = match (&model, gate) {
        (_, false) => engine::Output {
            verdict: Verdict::NotAsked,
            chosen: Vec::new(),
            calls: 0,
            retried: false,
        },
        (Some(m), true) => {
            engine::verdict_with_limits(
                m,
                prompt,
                &shown,
                deadline,
                first_four_tokens,
                other_tokens,
            )
            .await
        }
        (None, true) => engine::Output {
            verdict: Verdict::Failed(open_error.unwrap_or(CallClass::Aborted)),
            chosen: Vec::new(),
            calls: 0,
            retried: false,
        },
    };
    let model_stage_ms = model_started.elapsed().as_millis() as u64;
    let stats = model.as_ref().map(WorksModel::stats).unwrap_or_default();
    let (mut order, fallback) = if gate {
        let strong = rank::strong_with_max(&ranked, strong_limit(&out.verdict, params));
        if params.structural {
            let mut supported = out.clone();
            filter_weak_model_choices(&mut supported, &ranked);
            engine::merge_v2(&supported, shown.len(), protected, &strong)
        } else {
            engine::merge(&out, shown.len(), protected, &strong)
        }
    } else {
        (Vec::new(), false)
    };
    if params.structural && out.verdict == Verdict::Selected {
        promote_model_addition(&seed, &ranked, &mut order);
    }
    let source_line = if fallback {
        brief::Source::Fallback {
            why: fallback_why(out.verdict),
        }
    } else {
        brief::Source::Model { calls: out.calls }
    };
    let build_started = Instant::now();
    let mut assembled = match profile {
        Profile::M84 => {
            let built = build(
                &seed,
                &ranked,
                &rrf,
                &order,
                source_line,
                u.out_tokens as usize,
                req.output_limit.map(room),
            );
            Assembled {
                visible: None,
                text: built.brief.text,
                included: built.included,
                attention: Vec::new(),
                more: Vec::new(),
                search_hint: false,
                attention_trace: Vec::new(),
                more_trace: Vec::new(),
            }
        }
        Profile::V2 => {
            let built = build_v2(
                &tools,
                &mut seed,
                &ranked,
                &rrf,
                &order,
                enough,
                V2Build {
                    source: source_line,
                    budget: u.out_tokens as usize,
                    room: req.output_limit.map(room),
                    params,
                },
            )
            .await;
            Assembled {
                visible: Some(built.brief.visible),
                search_hint: built.brief.text.contains("\nПоиск: "),
                text: built.brief.text,
                included: built.included,
                attention: built.attention,
                more: built.more,
                attention_trace: built.attention_trace,
                more_trace: built.more_trace,
            }
        }
    };
    let chosen = assembled.included.clone();
    let brief_tokens = zam_store::count_tokens(&assembled.text);
    let (mut text, mut cands, mut seen, mut selected) = (None, Vec::new(), Vec::new(), 0);
    let outcome = if assembled.text.is_empty() {
        match out.verdict {
            Verdict::Failed(_) => Outcome::ModelError,
            Verdict::TimedOut => Outcome::Timeout,
            _ => Outcome::Empty,
        }
    } else {
        selected = assembled.included.len();
        for c in &assembled.included {
            let e = &seed.cands[*c];
            let Some(loc) = e.loc else {
                continue;
            };
            cands.push(Cand {
                target: loc.target,
                tref: loc.tref,
                rev: loc.rev,
                reference: e.id.clone(),
                kind: cand_kind(&e.kind),
                title: e.title.clone(),
                certainty: e.cert.clone(),
                reason: REASON_PREPROCESS,
                block: String::new(),
                age_days: None,
            });
            // листы фрагмента — выданы сессии (как у поиска `mode=chunks`)
            let owner = tools.targets[loc.target].owner;
            for ch in &e.chunk_ids {
                seen.push(SeenItem {
                    key: SeenKey {
                        owner_id: owner,
                        target: SeenTarget::Ref(loc.tref),
                        part: ch.clone(),
                    },
                    rev: loc.rev,
                });
            }
        }
        seen.extend(tools.part_seen(&seed.cands, &assembled.attention, "attention"));
        seen.extend(tools.part_seen(&seed.cands, &assembled.more, "more"));
        text = Some(std::mem::take(&mut assembled.text));
        if fallback {
            Outcome::Fallback
        } else {
            Outcome::Ok
        }
    };
    let build_ms = build_started.elapsed().as_millis() as u64;
    let ids = |candidates: &[usize]| {
        candidates
            .iter()
            .map(|c| seed.cands[*c].id.clone())
            .collect::<Vec<_>>()
    };
    summary.variant = profile.as_str().to_string();
    summary.stages.keys_ms = seed.keys_ms;
    summary.stages.seed_ms = seed_stage_ms;
    summary.stages.rerank_ms = seed.rerank_ms;
    summary.stages.round_ms = if round.ran { round_ms } else { 0 };
    summary.stages.rank_ms = rank_ms;
    summary.stages.model_ms = model_stage_ms;
    summary.stages.build_ms = build_ms;
    summary.rerank = seed.rerank.as_str().to_string();
    summary.label = label.as_str().to_string();
    summary.label_round = enough.as_str().to_string();
    summary.features = serde_json::to_value(&features).unwrap_or_default();
    summary.round = client::RoundSummary {
        ran: round.ran,
        lists: round.lists,
        added: round.added,
    };
    summary.model = ModelSummary {
        shown: shown.len(),
        chosen: chosen.len(),
        retried: out.retried,
    };
    summary.brief = BriefSummary {
        attention: ids(&assembled.attention),
        excerpts: selected,
        more: ids(&assembled.more),
        search_hint: assembled.search_hint,
        tokens: brief_tokens,
    };
    summary.steps = out.calls;
    summary.sources = seed.cands.len();
    summary.selected = selected;
    summary.reason = if gate {
        verdict_reason(out.verdict)
    } else {
        Some("below_threshold".into())
    };
    summary.total_ms = started.elapsed().as_millis() as u64;
    let trace_v = (req.trace == Some(true)).then(|| {
        trace(
            &seed,
            &rrf,
            &ranked,
            gate,
            protected,
            &shown,
            (first_four_tokens, other_tokens),
            fallback,
            &order,
            &out,
            &chosen,
            stats.http_status,
            &summary,
            &assembled,
        )
    });
    let conn = &model_conn.conn;
    let (host, model_name, external) = match &model {
        Some(m) => (m.host().to_string(), m.model().to_string(), m.external()),
        None => (
            conn.pinned
                .as_ref()
                .map(crate::works::egress::host_label)
                .unwrap_or_default(),
            conn.model.clone(),
            conn.pinned
                .as_ref()
                .is_none_or(|b| crate::works::egress::assumed_external(&b.host)),
        ),
    };
    client::journal(
        &db,
        JournalRow {
            host,
            model: model_name,
            external,
            stats: &stats,
            outcome,
            summary: &summary,
        },
    )
    .await;
    // строка «недоступен» — только когда справки нет, а модель не ответила
    let down = matches!(outcome, Outcome::ModelError | Outcome::Timeout)
        .then(|| down_reason(outcome, verdict_class(out.verdict)));
    Deep {
        outcome,
        steps: out.calls,
        sources: seed.cands.len(),
        selected,
        model_ms: stats.ms,
        model_tokens: stats.tokens(),
        seed_ms,
        label: enough.as_str(),
        round: usize::from(round.ran),
        attention: assembled.attention.len(),
        more: assembled.more.len(),
        text,
        cands,
        seen,
        warning: None,
        down,
        budget_ms: Some(span),
        trace: trace_v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preprocess::keys::{Key, KeyKind};

    fn ev(id: &str, text: &str) -> Evidence {
        let mut e = Evidence::new(id, "insight/gotcha", format!("Фрагмент {id}"));
        e.cert = Some("th".into());
        e.text = Some(text.to_string());
        e
    }

    fn seed() -> Seed {
        let mut s = Seed {
            keys: vec![Key {
                text: "порт".into(),
                stems: vec!["порт".into()],
                kind: KeyKind::Word,
                weight: 2.0,
                must: false,
            }],
            ..Seed::default()
        };
        s.add_list(
            "prompt",
            1.0,
            vec![
                ev(
                    "i:ONE",
                    "Порт сервера 7700. Прочее предложение без ключа тут.",
                ),
                ev("i:TWO", "Другой порт — 8080, только для тестов."),
                ev("n:THREE", "Совсем другое."),
            ],
        );
        s
    }

    /// M8.9, волна правок стыков, W1: срок — `budget_ms` минус резерв (1 с, не больше 1/10), с
    /// полем `timeout_ms` — меньший из двух.
    #[test]
    fn limit_by_budget_and_field() {
        assert_eq!(limit_ms(30_000, None), 29_000);
        assert_eq!(limit_ms(300_000, None), 299_000);
        assert_eq!(limit_ms(5_000, None), 4_500);
        assert_eq!(limit_ms(30_000, Some(30_400)), 29_000);
        assert_eq!(limit_ms(30_000, Some(12_000)), 12_000);
        assert_eq!(limit_ms(30_000, Some(1)), 1);
    }

    #[test]
    fn v2_model_choices_need_deterministic_support() {
        let seed = seed();
        let rrf = rank::weighted_rrf(&[(1.0, vec![0, 1, 2])]);
        let mut ranked = rank::rank(&seed.cands, &rrf, &seed.keys);
        for (ranked, score) in ranked.iter_mut().zip([1.0, 0.3, 0.2]) {
            ranked.score = score;
        }
        let mut out = engine::Output {
            verdict: Verdict::Selected,
            chosen: vec![1, 2, 3],
            calls: 1,
            retried: false,
        };
        filter_weak_model_choices(&mut out, &ranked);
        assert_eq!(out.chosen, vec![1, 2]);

        out.chosen = vec![1, 2, 3];
        out.verdict = Verdict::TimedOut;
        filter_weak_model_choices(&mut out, &ranked);
        assert_eq!(out.chosen, vec![1, 2, 3]);
    }

    #[test]
    fn v2_promotes_first_distinct_model_addition() {
        let mut seed = seed();
        seed.cands[1].id = seed.cands[0].id.clone();
        let rrf = rank::weighted_rrf(&[(1.0, vec![0, 1, 2])]);
        let ranked = rank::rank(&seed.cands, &rrf, &seed.keys);
        let first = ranked.iter().position(|r| r.cand == 0).unwrap();
        let same_record = ranked.iter().position(|r| r.cand == 1).unwrap();
        let addition = ranked.iter().position(|r| r.cand == 2).unwrap();

        let mut selected = vec![first, same_record, addition];
        promote_model_addition(&seed, &ranked, &mut selected);
        assert_eq!(selected, vec![addition, first, same_record]);

        let mut one_record = vec![first, same_record];
        promote_model_addition(&seed, &ranked, &mut one_record);
        assert_eq!(one_record, vec![first, same_record]);
    }

    #[test]
    fn v2_shown_limit_depends_on_rerank() {
        let v2 = Profile::V2.params();
        assert_eq!(shown_limit(true, v2), 4);
        assert_eq!(shown_limit(false, v2), 18);
        let m84 = Profile::M84.params();
        assert_eq!(shown_limit(true, m84), 5);
        assert_eq!(shown_limit(false, m84), 5);
        assert_eq!(v2.strong_max, 1);
        assert_eq!(v2.more_max, 2);
        assert_eq!(strong_limit(&Verdict::Selected, v2), 1);
        assert_eq!(strong_limit(&Verdict::NoneSelected, v2), 1);
        assert_eq!(strong_limit(&Verdict::TimedOut, v2), 2);
        assert_eq!(
            strong_limit(&Verdict::Failed(CallClass::Unavailable), v2),
            2
        );
        assert_eq!(
            strong_limit(&Verdict::Failed(CallClass::Unavailable), m84),
            rank::STRONG_MAX
        );
        assert_eq!(m84.strong_max, rank::STRONG_MAX);
    }

    /// Справка — выдержки отобранных дословно в порядке выбора; «ещё найдено» — прочие.
    #[test]
    fn build_order_verbatim() {
        let s = seed();
        let rrf = rank::weighted_rrf(&[(1.0, vec![0, 1, 2])]);
        let ranked = rank::rank(&s.cands, &rrf, &s.keys);
        let b = build(
            &s,
            &ranked,
            &rrf,
            &[1, 0],
            brief::Source::Model { calls: 1 },
            4000,
            None,
        );
        let t = &b.brief.text;
        assert!(t.starts_with("ZeroAIMemory: к запросу — локальный препроцессинг (1 вызов модели"));
        assert!(
            t.find("Другой порт").unwrap() < t.find("Порт сервера 7700.").unwrap(),
            "{t}"
        );
        assert!(t.contains("ещё найдено: n:THREE."), "{t}");
        assert_eq!(b.included.len(), 2);
        assert!(rank::passes(&ranked));
        assert_eq!(rank::strong(&ranked)[0], 0);
    }

    #[test]
    fn correlated_lists_cast_one_vote_in_dialogue_mode() {
        let mut s = seed();
        s.lists.clear();
        s.add_list("prompt", 1.0, s.cands.clone());
        s.add_list("rerank", 1.0, s.cands.clone());
        assert_eq!(select(&s, Profile::V2.params(), false).features.agree, 2);
        assert_eq!(select(&s, Profile::V2.params(), true).features.agree, 1);
        s.add_list("keys", 1.0, s.cands.clone());
        assert_eq!(select(&s, Profile::V2.params(), true).features.agree, 2);
    }

    #[test]
    fn selection_labels_sufficiency() {
        let mut s = seed();
        s.add_list("keys", 1.0, s.cands.clone());
        let good = select(&s, Profile::V2.params(), false);
        assert_eq!(good.enough, Sufficiency::Good);
        assert_eq!(good.features.cov1, 1.0);
        assert_eq!(good.features.must_total, 0);

        let mut weak_seed = seed();
        weak_seed.keys.push(Key {
            text: "кэш".into(),
            stems: vec!["кэш".into()],
            kind: KeyKind::Word,
            weight: 2.0,
            must: false,
        });
        let weak = select(&weak_seed, Profile::V2.params(), false);
        assert_eq!(weak.enough, Sufficiency::Weak);
        assert_eq!(weak.features.cov1, 0.5);
        assert!(!weak.protected);

        let mut miss_seed = seed();
        miss_seed.keys[0].text = "отсутствующий".into();
        miss_seed.keys[0].stems = vec!["отсутствующ".into()];
        let miss = select(&miss_seed, Profile::V2.params(), false);
        assert_eq!(miss.enough, Sufficiency::Miss);
        assert_eq!(miss.features.cov1, 0.0);
    }

    #[test]
    fn correction_round_deadline_and_profile() {
        let now = Instant::now();
        let v2 = Profile::V2.params();
        let deadline = now + Duration::from_secs(30);
        assert_eq!(
            correction_until(v2, Sufficiency::Weak, now, deadline),
            Some(now + Duration::from_secs(5))
        );
        assert_eq!(
            correction_until(v2, Sufficiency::Miss, now, now + Duration::from_secs(13)),
            Some(now + Duration::from_secs(5))
        );
        for left in [0, 11] {
            assert_eq!(
                correction_until(v2, Sufficiency::Weak, now, now + Duration::from_secs(left)),
                None
            );
        }
        assert_eq!(correction_until(v2, Sufficiency::Good, now, deadline), None);
        assert_eq!(
            correction_until(Profile::M84.params(), Sufficiency::Weak, now, deadline),
            None
        );
    }

    #[test]
    fn reasons() {
        assert_eq!(down_reason(Outcome::Timeout, None), "не уложился в срок");
        assert_eq!(
            down_reason(Outcome::ModelError, Some(CallClass::Unavailable)),
            "модель не отвечает"
        );
        assert_eq!(
            fallback_why(Verdict::TimedOut),
            "модель не уложилась в срок"
        );
        assert_eq!(
            fallback_why(Verdict::Failed(CallClass::Unavailable)),
            "модель не отвечает"
        );
        // M8.9 T11: срок ответа модели — «не уложился в срок», а не «не отвечает»
        assert_eq!(
            down_reason(Outcome::ModelError, Some(CallClass::Timeout)),
            "не уложился в срок"
        );
        assert_eq!(cand_kind("insight/gotcha"), "insight");
        assert_eq!(
            verdict_reason(Verdict::NoneSelected).as_deref(),
            Some("none_selected")
        );
        // M8.10 §3.1: слота не дождались — первая строка страховки и причина журнала
        assert_eq!(
            fallback_why(Verdict::Failed(CallClass::Busy)),
            "модель занята другой работой"
        );
        assert_eq!(
            verdict_reason(Verdict::Failed(CallClass::Busy)).as_deref(),
            Some("busy")
        );
    }
}

#[cfg(test)]
mod replay;
