//! `POST /recall {event: "prompt", deep: true}` — справка локального препроцессинга (M8.4 §3,
//! §6, §11; признак `preprocess`): связка `/recall` с модулем [`crate::preprocess`].
//!
//! - Препроцессинг не действует (настройка выключена, нет подключения, `[works]` выключены, адрес
//!   запрещён, исполнитель на паузе у подключения внутренних работ) — обычный `prompt`,
//!   `preprocess.outcome = off` и `warnings: ["preprocess off: <причина>"]`.
//! - Короткий запрос (короче `preprocess.min_prompt_chars` символов), пересланное сообщение
//!   ([`zam_core::text::is_relayed_message`]) или выключенный тип подсказок `prompt` — без цикла:
//!   `outcome = skipped`, обычные подсказки.
//! - Цикл: срок — `preprocess.budget_ms` от начала запроса минус резерв на сборку и учёт
//!   ([`RESERVE_MS`]); затравка — не дольше [`SEED_MS`]; справка — в `text` вместо обычных
//!   подсказок, выданные выдержки — `items` с `reason: preprocess` и отметки показа
//!   (`session_seen`, `usage`), как у подсказок. Размер справки — не больше `preprocess.out_tokens`
//!   и места канала агента `output_limit` запроса хука ([`room`]): не влезает — единицы с конца
//!   приоритета, затем выдержки целиком ([`brief::assemble`]); ничего не влезло — `empty`.
//! - Модель не ответила, срок, отказ подключения — обычные подсказки и раз за сессию строка
//!   [`DOWN_LINE`] (`session_seen`, часть [`DOWN_PART`]); строка журнала работ — всегда, когда
//!   цикл начинался.
//! - Контрольная группа A/B: цикл идёт (сбор сравним), выдача — пустая (общее правило `/recall`).

use std::time::Duration;

use axum::http::HeaderMap;
use serde_json::{Value, json};
use tokio::time::Instant;
use zam_core::{Id, TargetKind, TargetRef};
use zam_store::{SeenItem, SeenKey, SeenTarget, SpaceKind};

use super::{Cand, LimitUnit, OutputLimit, RecallReq};
use crate::api::search::targets::SearchTarget;
use crate::api::sessions::RequestSession;
use crate::api::user_settings::UserFlags;
use crate::app::AppState;
use crate::auth::Principal;
use crate::preprocess::brief::{self, Excerpt};
use crate::preprocess::client::{self, JournalRow, RunSummary, Stats, WorksModel};
use crate::preprocess::engine::{self, Output};
use crate::preprocess::settings as pre;
use crate::preprocess::tools::{ApiTools, SessionLite, TargetLite};
use crate::preprocess::units::split;
use crate::preprocess::{CONTEXT_TOKENS, Evidence, Outcome, idents, prompt_head};
use crate::works::model::CallClass;

/// Резерв срока на сборку справки и учёт показа, мс (не больше 1/10 срока).
pub const RESERVE_MS: u64 = 1000;
/// Затравка без модели — не дольше, мс (и не дольше 1/5 срока).
pub const SEED_MS: u64 = 2000;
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
    /// Справка (`ok`).
    pub text: Option<String>,
    /// Выданные выдержки — учёт показа.
    pub cands: Vec<Cand>,
    pub warning: Option<String>,
    /// Причина строки «недоступен» (`model_error`, `timeout`).
    pub down: Option<&'static str>,
    /// Срок препроцессинга, мс (у `off`/`skipped` — `None`: срок запроса прежний).
    pub budget_ms: Option<u64>,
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
            text: None,
            cands: Vec::new(),
            warning,
            down: None,
            budget_ms: None,
        }
    }

    /// Поле `preprocess` ответа.
    pub fn to_json(&self) -> Value {
        json!({
            "outcome": self.outcome.as_str(),
            "steps": self.steps,
            "sources": self.sources,
            "selected": self.selected,
            "model_ms": self.model_ms,
            "model_tokens": self.model_tokens,
        })
    }
}

/// Причина строки «недоступен» агенту по классу ошибки.
fn down_reason(outcome: Outcome, class: Option<CallClass>) -> &'static str {
    if outcome == Outcome::Timeout {
        return "не уложился в срок";
    }
    match class {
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
/// пользователя и его срок.
pub(super) async fn hooks_json(st: &AppState, user: Id, flags: &UserFlags) -> Value {
    if !flags.preprocess {
        return json!({"on": false, "budget_ms": pre::BUDGET_MS_DEFAULT});
    }
    match pre::load(&st.system, user).await {
        Ok((u, w)) => {
            let on = pre::effective(&u, &w, &st.works()).on;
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

/// Справка и выданные улики из итога цикла (§4 пп. 4–6): выдержки — дословные единицы выбора,
/// символы карты — строкой «Код», «ещё не читано» — найденное, не выбранное, не отброшенное и не
/// выданное сессии. Второе — индексы улик вошедших выдержек, третье — связка отброшена.
fn build(
    out: &Output,
    prompt: &str,
    budget: usize,
    room: Option<brief::Room>,
) -> (brief::Brief, Vec<usize>, bool) {
    let mut excerpts: Vec<Excerpt> = Vec::new();
    let mut sources: Vec<usize> = Vec::new();
    let mut code: Vec<String> = Vec::new();
    let mut allowed: Vec<String> = vec![prompt.to_string()];
    for f in &out.facts {
        let Some(i) = out.evidence.iter().position(|e| e.label == f.src) else {
            continue;
        };
        let e = &out.evidence[i];
        if e.is_code() {
            if !code.contains(&e.id) {
                code.push(e.id.clone());
            }
            continue;
        }
        let Some(text) = e.text.as_deref() else {
            continue;
        };
        let units = split(text);
        let picked: Vec<String> = f
            .units
            .iter()
            .filter_map(|n| units.get(n - 1))
            .map(|u| u.text(text).to_string())
            .collect();
        if picked.is_empty() {
            continue;
        }
        allowed.extend(picked.iter().cloned());
        excerpts.push(Excerpt {
            id: e.id.clone(),
            head: head(e),
            tags: tags(e),
            units: picked,
        });
        sources.push(i);
    }
    // оставленные символы карты — строкой «Код» и без выбора единиц
    for l in &out.keep {
        if let Some(e) = out.evidence.iter().find(|e| e.label == *l)
            && e.is_code()
            && !out.drop.contains(l)
            && !code.contains(&e.id)
        {
            code.push(e.id.clone());
        }
    }
    let chosen: Vec<&str> = excerpts.iter().map(|x| x.id.as_str()).collect();
    let mut unread: Vec<String> = Vec::new();
    let order = out
        .keep
        .iter()
        .filter_map(|l| out.evidence.iter().find(|e| e.label == *l))
        .chain(out.evidence.iter());
    for e in order {
        if e.is_memory()
            && !e.seen
            && !out.drop.contains(&e.label)
            && !chosen.contains(&e.id.as_str())
            && !unread.contains(&e.id)
        {
            unread.push(e.id.clone());
        }
    }
    let allowed_refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let (note, note_dropped) = match out.note.as_deref() {
        Some(n) if !n.trim().is_empty() => match brief::check_note(n, &allowed_refs) {
            Ok(n) => (Some(n), false),
            Err(missing) => {
                tracing::debug!(count = missing.len(), "препроцессинг: связка отброшена");
                (None, true)
            }
        },
        _ => (None, false),
    };
    let input = brief::Input {
        steps: out.calls,
        sources: out.evidence.len(),
        excerpts,
        note,
        code,
        unread,
    };
    let b = brief::assemble(&input, budget, room);
    let included = b.included.iter().map(|i| sources[*i]).collect();
    (b, included, note_dropped)
}

/// Препроцессинг запроса `req` (см. модуль). `t0` — начало запроса `/recall`; `prompt_on` —
/// тип подсказок `prompt` пользователя включён.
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
) -> Deep {
    if !flags.preprocess {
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
    let eff = pre::effective(&u, &w, &cfg);
    let (Some(conn), Some(source)) = (eff.conn.clone(), eff.source) else {
        let why = eff.reason.unwrap_or(pre::OFF_SETTING);
        return Deep::quiet(Outcome::Off, Some(format!("{WARN_OFF}: {why}")));
    };
    let prompt = prompt_head(req.prompt.as_deref().unwrap_or_default());
    let short = (prompt.trim().chars().count() as u64) < u.min_prompt_chars;
    if !prompt_on || short || prompt.trim().is_empty() || zam_core::text::is_relayed_message(prompt)
    {
        return Deep::quiet(Outcome::Skipped, None);
    }
    let budget = Duration::from_millis(u.budget_ms);
    let reserve = Duration::from_millis(RESERVE_MS.min(u.budget_ms / 10));
    let deadline = t0 + budget - reserve;
    let started = Instant::now();
    let mut summary = RunSummary {
        prompt: RunSummary::prompt_head(prompt),
        conn: source.as_str().to_string(),
        ..RunSummary::default()
    };
    let db = match st.users.get(user).await {
        Ok(db) => db,
        Err(e) => {
            tracing::warn!(error = %e, "recall: база пользователя препроцессинга недоступна");
            return Deep::quiet(Outcome::Off, Some(format!("{WARN_OFF}: storage")));
        }
    };
    let ctx = crate::works::NightCtx::new(st.clone());
    let model = match WorksModel::open(&ctx, user, &conn, source, w.clone(), db.clone()).await {
        Ok(m) => m,
        Err(r) => {
            // отказ до отправки: запроса к модели нет, строка журнала — с причиной
            let class = r.error.class;
            summary.reason = Some(class.as_str().to_string());
            summary.total_ms = started.elapsed().as_millis() as u64;
            let host = conn
                .pinned
                .as_ref()
                .map(crate::works::egress::host_label)
                .unwrap_or_default();
            let external = conn
                .pinned
                .as_ref()
                .is_none_or(|b| crate::works::egress::assumed_external(&b.host));
            client::journal(
                &db,
                JournalRow {
                    host,
                    model: conn.model.clone(),
                    external,
                    stats: &Stats::default(),
                    outcome: Outcome::ModelError,
                    summary: &summary,
                },
            )
            .await;
            let mut d = Deep::quiet(Outcome::ModelError, None);
            d.down = Some(down_reason(Outcome::ModelError, Some(class)));
            d.budget_ms = Some(u.budget_ms);
            return d;
        }
    };
    let mut h = headers.clone();
    h.remove(crate::attrib::SESSION_HEADER);
    let solution_space = targets.iter().enumerate().find_map(|(i, t)| {
        t.spaces
            .iter()
            .find(|s| s.kind == SpaceKind::Solution)
            .map(|s| (i, s.id))
    });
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
        solution_space,
        session: session.map(|s| SessionLite {
            db: s.db.clone(),
            id: s.touch.id.clone(),
            epoch: s.touch.epoch,
        }),
    };
    let seed_until =
        (Instant::now() + Duration::from_millis(SEED_MS.min(u.budget_ms / 5))).min(deadline);
    let found = idents::extract(prompt);
    let (seed, roots) = tokio::join!(
        tools.seed(prompt, &found, seed_until),
        tools.roots(seed_until)
    );
    let out = engine::run(
        &model,
        &tools,
        engine::Input {
            task: prompt.to_string(),
            seed,
            roots,
            max_calls: usize::try_from(u.max_steps).unwrap_or(1),
            deadline,
            context: CONTEXT_TOKENS,
        },
    )
    .await;
    let stats = model.stats();
    let mut outcome = out.outcome;
    let (mut text, mut cands, mut selected) = (None, Vec::new(), 0);
    let mut note_dropped = false;
    if outcome == Outcome::Ok {
        // место канала агента — `output_limit` запроса хука (канал минус отложенный вывод)
        let (b, included, dropped) = build(
            &out,
            prompt,
            u.out_tokens as usize,
            req.output_limit.map(room),
        );
        note_dropped = dropped;
        if b.text.is_empty() {
            outcome = Outcome::Empty;
        } else {
            selected = b.included.len();
            for i in included {
                let e = &out.evidence[i];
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
            }
            text = Some(b.text);
        }
    }
    summary.steps = out.calls;
    summary.sources = out.evidence.len();
    summary.selected = selected;
    summary.reason = out.error.map(|c| c.as_str().to_string());
    summary.note_dropped = note_dropped;
    summary.total_ms = started.elapsed().as_millis() as u64;
    client::journal(
        &db,
        JournalRow {
            host: model.host().to_string(),
            model: model.model().to_string(),
            external: model.external(),
            stats: &stats,
            outcome,
            summary: &summary,
        },
    )
    .await;
    let down = matches!(outcome, Outcome::ModelError | Outcome::Timeout)
        .then(|| down_reason(outcome, out.error));
    Deep {
        outcome,
        steps: out.calls,
        sources: out.evidence.len(),
        selected,
        model_ms: stats.ms,
        model_tokens: stats.tokens(),
        text,
        cands,
        warning: None,
        down,
        budget_ms: Some(u.budget_ms),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::preprocess::plan::Fact;

    fn ev(label: usize, id: &str, text: Option<&str>) -> Evidence {
        let mut e = Evidence::new(id, "insight/gotcha", format!("Улика {label}"));
        e.label = label;
        e.cert = Some("th".into());
        e.text = text.map(str::to_string);
        e
    }

    /// Справка дословна: каждая выдержка — подстрока источника и справки; символ карты — в
    /// строке «Код»; связка с чужим числом отброшена; «ещё не читано» — без выбранных, отброшенных
    /// и выданных.
    #[test]
    fn build_verbatim() {
        let src = "Сборка идёт в target/m84. Кэш растёт до 100 ГБ. Чистить раз в сутки.";
        let mut seen = ev(4, "i:SEEN", None);
        seen.seen = true;
        let mut code = Evidence::new("crates/a.rs#Foo::bar", "code", "crates/a.rs:3 Foo::bar");
        code.label = 5;
        code.text = Some("crates/a.rs:3 fn bar()".into());
        let out = Output {
            outcome: Outcome::Ok,
            error: None,
            calls: 2,
            evidence: vec![
                ev(1, "i:ONE", Some(src)),
                ev(2, "i:TWO", None),
                ev(3, "i:DROP", None),
                seen,
                code,
            ],
            facts: vec![
                Fact {
                    src: 1,
                    units: vec![3, 1],
                },
                Fact {
                    src: 5,
                    units: vec![1],
                },
            ],
            note: Some("Сборка займёт 45 минут.".into()),
            keep: vec![1, 2],
            drop: [3].into_iter().collect::<HashSet<usize>>(),
        };
        let (b, included, dropped) = build(&out, "как собрать", 4000, None);
        assert!(dropped);
        assert_eq!(included, vec![0]);
        for u in ["Чистить раз в сутки.", "Сборка идёт в target/m84."] {
            assert!(src.contains(u) && b.text.contains(u), "{}", b.text);
        }
        assert!(
            b.text
                .contains("- i:ONE «Улика 1» [gotcha·th]: Чистить раз в сутки. Сборка идёт"),
            "{}",
            b.text
        );
        assert!(!b.text.contains("45"), "{}", b.text);
        assert!(
            b.text.contains("Код: crates/a.rs#Foo::bar (карта кода)."),
            "{}",
            b.text
        );
        assert!(b.text.contains("ещё не читано: i:TWO."), "{}", b.text);
        assert!(
            b.text
                .starts_with("ZeroAIMemory: к запросу — локальный препроцессинг (2 шага")
        );
    }

    #[test]
    fn down_reasons() {
        assert_eq!(down_reason(Outcome::Timeout, None), "не уложился в срок");
        assert_eq!(
            down_reason(Outcome::ModelError, Some(CallClass::Unavailable)),
            "модель не отвечает"
        );
        assert_eq!(
            DOWN_LINE.replace("{}", "x"),
            "ZeroAIMemory: препроцессинг недоступен (x) — обычные подсказки"
        );
        assert_eq!(cand_kind("insight/gotcha"), "insight");
        assert_eq!(cand_kind("note"), "note");
    }
}
