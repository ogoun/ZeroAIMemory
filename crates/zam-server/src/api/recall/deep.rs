//! `POST /recall {event: "prompt", deep: true}` — справка локального препроцессинга (M8.4 §3,
//! §6, §11; признак `preprocess`): связка `/recall` с модулем [`crate::preprocess`].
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
//!   первый — среди них) модель не снимает — они первыми по счёту, добавленные моделью — за ними;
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
use crate::preprocess::brief::{self, Excerpt};
use crate::preprocess::client::{self, JournalRow, RunSummary, WorksModel};
use crate::preprocess::engine::{self, Verdict};
use crate::preprocess::rank::{self, Ranked};
use crate::preprocess::settings as pre;
use crate::preprocess::tools::{ApiTools, Seed, SessionLite, TargetLite};
use crate::preprocess::{Evidence, Outcome, idents, prompt_head};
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
    /// Затравка и отбор без модели, мс.
    pub seed_ms: u64,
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
    t.join("·")
}

/// Заголовок выдержки: у записи — «заголовок», у заметки — путь › секция.
fn head(e: &Evidence) -> String {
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
    shown: usize,
    out: &engine::Output,
    chosen: &[usize],
) -> Value {
    let n = |c: usize| c + 1;
    json!({
        "keys": seed.keys.iter().map(|k| json!({
            "text": k.text, "kind": format!("{:?}", k.kind).to_lowercase(),
            "weight": (k.weight * 1000.0).round() / 1000.0, "must": k.must,
        })).collect::<Vec<_>>(),
        "candidates": seed.cands.iter().enumerate().map(|(i, e)| json!({
            "n": n(i), "id": e.id, "title": e.title, "seen": e.seen,
            "text": e.text.as_deref().unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "lists": seed.lists.iter().map(|(name, w, l)| json!({
            "name": name, "weight": w, "ranks": l.iter().map(|c| n(*c)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "rrf": rrf.iter().map(|(c, _)| n(*c)).collect::<Vec<_>>(),
        "ranked": ranked.iter().map(|r| json!({
            "n": n(r.cand), "score": (r.score * 1000.0).round() / 1000.0,
            "coverage": (r.coverage * 1000.0).round() / 1000.0, "must": !r.musts.is_empty(),
            "excerpt": r.text(seed.cands[r.cand].text.as_deref().unwrap_or_default()),
        })).collect::<Vec<_>>(),
        "gate": gate,
        "confident": protected,
        "shown": ranked.iter().take(shown).map(|r| n(r.cand)).collect::<Vec<_>>(),
        "verdict": verdict_reason(out.verdict).unwrap_or_else(|| "selected".into()),
        "model_chosen": out.chosen,
        "chosen": chosen.iter().map(|c| n(*c)).collect::<Vec<_>>(),
    })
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
    let prompt = prompt_head(req.prompt.as_deref().unwrap_or_default());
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
    let (opened, mut seed) = tokio::join!(
        WorksModel::open(
            &ctx,
            user,
            &model_conn,
            eff.executor,
            w.clone(),
            db.clone(),
            Duration::from_millis(limit)
        ),
        tools.seed(prompt, &found, seed_until, rerank_until)
    );
    // выданное сессии — у агента уже есть: в отбор не идёт
    tools.mark_seen(&mut seed.cands).await;
    let lists: Vec<(f64, Vec<usize>)> = seed
        .lists
        .iter()
        .map(|(_, w, l)| {
            let l = l.iter().copied().filter(|c| !seed.cands[*c].seen).collect();
            (*w, l)
        })
        .collect();
    let rrf = rank::weighted_rrf(&lists);
    let ranked = rank::rank(&seed.cands, &rrf, &seed.keys);
    let gate = rank::passes(&ranked);
    let protected = gate && rank::confident(&ranked, &seed.keys);
    let shown: Vec<(String, String)> = ranked
        .iter()
        .take(engine::SHOWN_MAX)
        .map(|r| {
            let e = &seed.cands[r.cand];
            let text = r.text(e.text.as_deref().unwrap_or_default());
            (head(e), rank::highlight(&seed.keys, &text))
        })
        .collect();
    let seed_ms = started.elapsed().as_millis() as u64;
    let (model, open_error) = match opened {
        Ok(m) => (Some(m), None),
        Err(r) => (None, Some(r.error.class)),
    };
    // вердикт — только если порог пройден: иначе обычные подсказки без обращения к модели
    let out = match (&model, gate) {
        (_, false) => engine::Output {
            verdict: Verdict::NotAsked,
            chosen: Vec::new(),
            calls: 0,
        },
        (Some(m), true) => engine::verdict(m, prompt, &shown, deadline).await,
        (None, true) => engine::Output {
            verdict: Verdict::Failed(open_error.unwrap_or(CallClass::Aborted)),
            chosen: Vec::new(),
            calls: 0,
        },
    };
    let stats = model.as_ref().map(WorksModel::stats).unwrap_or_default();
    let (order, fallback) = if gate {
        engine::merge(&out, shown.len(), protected, &rank::strong(&ranked))
    } else {
        (Vec::new(), false)
    };
    let source_line = if fallback {
        brief::Source::Fallback {
            why: fallback_why(out.verdict),
        }
    } else {
        brief::Source::Model { calls: out.calls }
    };
    let built = build(
        &seed,
        &ranked,
        &rrf,
        &order,
        source_line,
        u.out_tokens as usize,
        req.output_limit.map(room),
    );
    let chosen: Vec<usize> = order
        .iter()
        .filter_map(|i| ranked.get(*i).map(|r| r.cand))
        .collect();
    let trace_v = (req.trace == Some(true)).then(|| {
        trace(
            &seed,
            &rrf,
            &ranked,
            gate,
            protected,
            shown.len(),
            &out,
            &chosen,
        )
    });
    let (mut text, mut cands, mut seen, mut selected) = (None, Vec::new(), Vec::new(), 0);
    let outcome = if built.brief.text.is_empty() {
        match out.verdict {
            Verdict::Failed(_) => Outcome::ModelError,
            Verdict::TimedOut => Outcome::Timeout,
            _ => Outcome::Empty,
        }
    } else {
        selected = built.included.len();
        for c in &built.included {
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
        text = Some(built.brief.text);
        if fallback {
            Outcome::Fallback
        } else {
            Outcome::Ok
        }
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
