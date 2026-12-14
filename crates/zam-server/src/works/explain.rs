//! Вид внутренней работы `explain` — кнопка «Объяснить» в карточках «Предложений» (M7.7 §13.4,
//! решение координатора 187): понятное человеку объяснение предложения уборки или кандидата в
//! Rules — «как координатор объясняет владельцу».
//!
//! - **Постановка** — только человеком, по кнопке (`POST /proposals/{id}/explain`): одна работа на
//!   предложение (`zam_store::works::enqueue` — по ссылке `o:<id>` первого элемента), ни ночи, ни
//!   ручного запуска вида; не больше `[works] explain_daily` работ на пользователя в сутки UTC.
//!   Исполнитель — действующий режим вида `explain` ([`super::settings::effective_mode`]): модель —
//!   сразу, учтённым запуском раннера, человек ждёт ответа у кнопки ([`run_model`], «Отмена» —
//!   [`runs::cancel`]); агент — работа в очередь, объяснение появится, когда агент возьмёт её
//!   (`memory_recall event=work`); `off` — кнопка неактивна.
//! - **Пакет** ([`item`]) — один элемент `o:<id>`: предложение (тип, операция и довод исполнителя,
//!   сигналы, кнопки карточки с последствиями) и его записи — L1, проект, вид, надёжность, время
//!   записи и правки, показы, ссылки на файлы с состоянием и временем изменения, связанные записи;
//!   у кандидата в Rules — текст правила, токены в сессии, пересечения с Rules и источник. Только
//!   действующие записи решений и Knowledge владельца без правок участников
//!   (`zam_store::tidy::records`), без Human и Vault; текст — вид агента (маска `‹secret›` на весь
//!   текст, затем обрезка до [`TEXT_MAX_CHARS`]), у модели — ещё второй скан тела. `refs` элемента
//!   уборки — записи предложения с ревизиями: изменилась запись — элемент снимается (`stale`); у
//!   кандидата в Rules сверки нет (объясняется текст правила).
//! - **Ответ** ([`check`]) — `{n, about, why, actions: [{button, effect}], advice, confidence,
//!   check}`: все поля, `confidence` — «высокая | средняя | низкая», всего не больше
//!   [`WORDS_MAX`] слов; не по схеме — отказ с причиной. У модели неразобранный JSON — `bad_json` с
//!   причинами обеих попыток (задача 2), ответ не по схеме — `bad_json` с причиной отказа.
//! - **Хранение** — `payload.explanation` предложения ([`zam_store::works::ItemWrite::Explain`],
//!   та же транзакция, что закрытие работы): поля ответа, автор (`model:<имя>` или сессия
//!   агента), модель, время и работа; повторный показ — без обращения.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zam_core::{Id, TargetKind};
use zam_store::proposals::{Proposal, ProposalType};
use zam_store::works::{self as store, ItemWrite, Origin, WorkItem, WorkKind, WorkState};
use zam_store::{Db, SpaceKind, StoreError};

use super::exec::{self, RunKey};
use super::kinds::{Author, ItemCtx, Reject};
use super::model::CallClass;
use super::night::NightCtx;
use super::{package, queue, settings};
use crate::agent_setup::Lang;
use crate::api::agent_view;
use crate::app::AppState;
use crate::config::WorksMode;

/// Слов в объяснении — не больше (решение 187).
pub const WORDS_MAX: usize = 250;
/// Текст элемента пакета объяснения, символов — не больше (обрезка — с «…»).
pub const TEXT_MAX_CHARS: usize = 6000;
/// Кнопок карточки в запросе — не больше.
pub const BUTTONS_MAX: usize = 6;
/// Подпись кнопки, символов — не больше.
pub const LABEL_MAX_CHARS: usize = 120;
/// Последствие кнопки, символов — не больше.
pub const CONSEQUENCE_MAX_CHARS: usize = 400;
/// Поле ответа, символов — не больше.
const FIELD_MAX_CHARS: usize = 2000;
/// Пунктов «что проверить» — не больше.
const CHECK_MAX: usize = 5;
/// Уверенность совета.
pub const CONFIDENCE: [&str; 3] = ["высокая", "средняя", "низкая"];
/// Связанных записей на запись в пакете — не больше.
const RELATED_MAX: usize = 3;
/// L1 связанной записи в пакете, символов — не больше.
const RELATED_L1_CHARS: usize = 300;

/// Инструкция вида (ru), ≤ 300 токенов.
pub const INSTRUCTION_RU: &str = "Объясни человеку предложение памяти из пакета (одна запись \
     n=1): как опытный коллега — просто, по-русски, без жаргона и внутренних имён (не stale, \
     revisit, L1, op, а «возможно устарело», «на пересмотр»). Опирайся только на факты пакета: \
     файлы и когда они изменились, когда запись сделана и правлена, показы, довод исполнителя; \
     не выдумывай. about — о чём запись, 2–3 предложения; why — почему её отобрали, фактами; \
     actions — по каждой кнопке из «Кнопки карточки»: button — подпись как есть, effect — что \
     произойдёт; advice — что советуешь нажать и почему; confidence — высокая, средняя или \
     низкая; check — что человеку проверить самому (1–3 пункта). Всего не больше 250 слов.";
/// Инструкция вида (en), ≤ 300 токенов.
pub const INSTRUCTION_EN: &str = "Explain the memory proposal in the package (one record n=1) to \
     a person: like an experienced colleague — plainly, in Russian, without jargon or internal \
     names (not stale, revisit, L1, op). Rely only on package facts: files and when they changed, \
     when the record was written and edited, impressions, the executor's reason; do not invent. \
     about — what the record is about, 2–3 sentences; why — why it was picked, with facts; \
     actions — for each button of «Кнопки карточки»: button — the label as is, effect — what \
     happens; advice — what you recommend and why; confidence — высокая, средняя or низкая; \
     check — what the person should check (1–3 points). At most 250 words in total.";
/// Схема итога вида.
pub const SCHEMA: &str = r#"{"items": [{"n": 1, "about": "…", "why": "…", "actions": [{"button": "…", "effect": "…"}], "advice": "…", "confidence": "высокая|средняя|низкая", "check": ["…"]}], "skip": "<причина>"?}"#;

/// Инструкция вида на языке `lang`.
pub fn instruction(lang: Lang) -> &'static str {
    match lang {
        Lang::Ru => INSTRUCTION_RU,
        Lang::En => INSTRUCTION_EN,
    }
}

/// Кнопка карточки (подпись и последствие — как их показывает WebUI, решение 185): что
/// объяснение должно разобрать.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Button {
    pub label: String,
    #[serde(default)]
    pub consequence: String,
}

/// Кнопки запроса: не больше [`BUTTONS_MAX`], подпись — непустая, до [`LABEL_MAX_CHARS`],
/// последствие — до [`CONSEQUENCE_MAX_CHARS`]; ошибка — причина для 400.
pub fn check_buttons(buttons: Vec<Button>) -> Result<Vec<Button>, String> {
    if buttons.len() > BUTTONS_MAX {
        return Err(format!("buttons: не больше {BUTTONS_MAX}"));
    }
    let mut out = Vec::with_capacity(buttons.len());
    for b in buttons {
        let label = b.label.trim().to_string();
        let consequence = b.consequence.trim().to_string();
        if label.is_empty() || label.chars().count() > LABEL_MAX_CHARS {
            return Err(format!(
                "buttons: подпись кнопки — непустая строка до {LABEL_MAX_CHARS} символов"
            ));
        }
        if consequence.chars().count() > CONSEQUENCE_MAX_CHARS {
            return Err(format!(
                "buttons: последствие кнопки — до {CONSEQUENCE_MAX_CHARS} символов"
            ));
        }
        out.push(Button { label, consequence });
    }
    Ok(out)
}

/// Кнопки по умолчанию (клиент их не прислал): подписи решения 185 без вида записи; у кандидата
/// в правила проекта `project` (имя решения цели) — свои (M9.1, правила проекта §8.9).
fn default_buttons(x: &Proposal, project: Option<&str>) -> Vec<Button> {
    let b = |label: &str, consequence: &str| Button {
        label: label.into(),
        consequence: consequence.into(),
    };
    match (x.ptype, project) {
        (ProposalType::Rule, Some(name)) => vec![
            b(
                "Добавить в правила проекта",
                &format!("правило будет в каждой сессии проекта «{name}»"),
            ),
            b(
                "Не добавлять",
                "правила проекта не меняются; источник больше не предлагается",
            ),
        ],
        (ProposalType::Rule, None) => vec![
            b(
                "Добавить в Rules",
                "правило будет в каждой сессии всех ваших проектов",
            ),
            b(
                "Не добавлять",
                "Rules не меняются; источник больше не предлагается",
            ),
        ],
        (ProposalType::Tidy, _) => vec![
            b(
                "Применить",
                "операция выполнится от вашего имени на текущей ревизии записи",
            ),
            b("Отклонить", "записи не меняются"),
        ],
        (ProposalType::Team, _) => vec![
            b(
                "Перенести в общее",
                "запись будет скопирована в память команды",
            ),
            b("Не переносить", "общая память команды не изменится"),
        ],
        (ProposalType::TeamReview, _) => vec![
            b(
                "Решить рассмотрение",
                "решение принимает модератор в памяти команды",
            ),
            b("Отклонить", "общая память команды не изменится"),
        ],
    }
}

/// Проверенный ответ ([`check`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    pub about: String,
    pub why: String,
    /// `(подпись кнопки, что произойдёт)`.
    pub actions: Vec<(String, String)>,
    pub advice: String,
    pub confidence: String,
    pub check: Vec<String>,
}

impl Explanation {
    /// Слов в объяснении (подписи кнопок — копия карточки, не считаются).
    pub fn words(&self) -> usize {
        let mut texts: Vec<&str> = vec![&self.about, &self.why, &self.advice];
        texts.extend(self.actions.iter().map(|(_, e)| e.as_str()));
        texts.extend(self.check.iter().map(String::as_str));
        texts.iter().map(|t| count_words(t)).sum()
    }

    /// `payload.explanation`: поля ответа, автор, модель, время, работа.
    pub fn to_json(&self, author: &Author, work: Id) -> Value {
        json!({
            "about": self.about,
            "why": self.why,
            "actions": self.actions.iter()
                .map(|(b, e)| json!({"button": b, "effect": e}))
                .collect::<Vec<_>>(),
            "advice": self.advice,
            "confidence": self.confidence,
            "check": self.check,
            "words": self.words(),
            "author_kind": author.kind(),
            "author": author.label(),
            "model": match author {
                Author::Model(m) => Some(m.as_str()),
                Author::Agent(_) => None,
            },
            "at": zam_store::time::fmt_ts(zam_store::time::now()),
            "work": format!("j:{work}"),
        })
    }
}

/// Слова текста: куски между пробелами, где есть буква или цифра.
pub fn count_words(t: &str) -> usize {
    t.split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count()
}

/// Непустая строка поля `field` до [`FIELD_MAX_CHARS`].
fn text_field(item: &Value, field: &str) -> Result<String, Reject> {
    let s = item
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if s.is_empty() {
        return Err(Reject::new(format!("нет {field}: непустая строка")));
    }
    if s.chars().count() > FIELD_MAX_CHARS {
        return Err(Reject::new(format!(
            "{field} длиннее {FIELD_MAX_CHARS} символов"
        )));
    }
    Ok(s.to_string())
}

/// Уверенность: значение из [`CONFIDENCE`] без учёта регистра; `high | medium | low` — те же.
fn confidence_of(item: &Value) -> Result<String, Reject> {
    let raw = item
        .get("confidence")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let v = match raw.as_str() {
        "high" => "высокая",
        "medium" => "средняя",
        "low" => "низкая",
        s => s,
    };
    CONFIDENCE
        .iter()
        .find(|c| **c == v)
        .map(|c| (*c).to_string())
        .ok_or_else(|| Reject::new("confidence: высокая, средняя или низкая"))
}

/// Проверка ответа `{about, why, actions, advice, confidence, check}` (у агента и модели одна):
/// поля — по [`SCHEMA`], `check` — строка или список до `CHECK_MAX` строк, всего — не больше
/// [`WORDS_MAX`] слов ([`Explanation::words`]). Лишние поля отбрасываются.
pub fn check(item: &Value) -> Result<Explanation, Reject> {
    let about = text_field(item, "about")?;
    let why = text_field(item, "why")?;
    let advice = text_field(item, "advice")?;
    let confidence = confidence_of(item)?;
    let actions = match item.get("actions") {
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= BUTTONS_MAX => a
            .iter()
            .map(|x| Ok((text_field(x, "button")?, text_field(x, "effect")?)))
            .collect::<Result<Vec<_>, Reject>>()?,
        _ => {
            return Err(Reject::new(format!(
                "actions — список из 1–{BUTTONS_MAX} элементов {{button, effect}}"
            )));
        }
    };
    let check = match item.get("check") {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= CHECK_MAX => a
            .iter()
            .map(|x| match x.as_str().map(str::trim) {
                Some(s) if !s.is_empty() && s.chars().count() <= FIELD_MAX_CHARS => {
                    Ok(s.to_string())
                }
                _ => Err(Reject::new("check — непустые строки")),
            })
            .collect::<Result<Vec<_>, Reject>>()?,
        _ => {
            return Err(Reject::new(format!(
                "check — строка или список из 1–{CHECK_MAX} строк: что проверить самому"
            )));
        }
    };
    let e = Explanation {
        about,
        why,
        actions,
        advice,
        confidence,
        check,
    };
    let n = e.words();
    if n > WORDS_MAX {
        return Err(Reject::new(format!(
            "объяснение длиннее {WORDS_MAX} слов ({n}) — сократите"
        )));
    }
    Ok(e)
}

/// Предложение элемента: ссылка `o:<id>`.
pub fn proposal_of(target: &str) -> Option<Id> {
    target.strip_prefix("o:")?.parse().ok()
}

/// Проверка элемента итога `{n, about, …}` номер `n` (общие проверки — номер, цель, маска, явный
/// `skip` — уже прошли): принятый — объяснение предложения ([`ItemWrite::Explain`]).
pub fn accept(ctx: &ItemCtx<'_>, n: usize, item: &Value) -> Result<Vec<ItemWrite>, Reject> {
    let Some(it) = ctx.work.item(n) else {
        return Err(Reject::new("нет элемента с таким n в пакете"));
    };
    let Some(proposal) = proposal_of(&it.target) else {
        return Err(Reject::new("элемент — не предложение o:<id>"));
    };
    let e = check(item)?;
    Ok(vec![ItemWrite::Explain {
        proposal,
        explanation: e.to_json(ctx.author, ctx.work.id),
    }])
}

// ---------- пакет ----------

/// Текст не длиннее `max` символов (обрезка — с «…»).
fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Время для человека и модели: `2026-11-16 07:35 UTC`.
fn when(t: jiff::Timestamp) -> String {
    t.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

/// Время строки `fmt_ts` для человека; нечитаемая — как есть.
fn when_s(s: &str) -> String {
    zam_store::time::parse_ts(s).map_or_else(|_| s.to_string(), when)
}

/// Сколько прошло от `from` до `to`: «40 мин», «3 ч», «5 сут».
fn after(from: jiff::Timestamp, to: jiff::Timestamp) -> String {
    let min = to.duration_since(from).as_mins().max(0);
    if min < 60 {
        format!("{min} мин")
    } else if min < 48 * 60 {
        format!("{} ч", min / 60)
    } else {
        format!("{} сут", min / (24 * 60))
    }
}

/// Пространство по-человечески: «проект «ZeroAgent»», «Knowledge», «Rules».
fn place(s: &zam_store::Space) -> String {
    match s.kind {
        SpaceKind::Solution => format!("проект «{}»", s.name),
        SpaceKind::Knowledge => "Knowledge (общее для всех проектов)".into(),
        SpaceKind::Rules => "Rules".into(),
        _ => s.name.clone(),
    }
}

/// Записи владельца `ids` для пакета: действующие, без правок участников, только в решениях и
/// Knowledge (не Human); по порядку `ids`.
async fn owner_records(
    db: &Db,
    user: Id,
    ids: &[Id],
    spaces: &HashMap<Id, zam_store::Space>,
) -> Result<Vec<zam_store::tidy::TidyRecord>, StoreError> {
    let mut rs = zam_store::tidy::records(db, user, ids).await?;
    rs.retain(|r| {
        spaces
            .get(&r.space)
            .is_some_and(|s| matches!(s.kind, SpaceKind::Solution | SpaceKind::Knowledge))
    });
    rs.sort_by_key(|r| ids.iter().position(|i| *i == r.id));
    Ok(rs)
}

/// Блок записи пакета: ссылка, вид, проект, надёжность, ревизия; заголовок и L1; время записи и
/// правки, показы; файлы с состоянием и временем изменения; связанные записи.
async fn record_block(
    db: &Db,
    user: Id,
    r: &zam_store::tidy::TidyRecord,
    spaces: &HashMap<Id, zam_store::Space>,
    role: &str,
) -> Result<String, StoreError> {
    let mut head = vec![format!("{role} {}", r.target), r.kind.as_str().to_string()];
    if let Some(k) = &r.insight_kind {
        head.push(k.clone());
    }
    if let Some(s) = spaces.get(&r.space) {
        head.push(place(s));
    }
    head.push(format!(
        "надёжность {}",
        r.certainty
            .map_or("не указана", zam_store::Certainty::as_str)
    ));
    if let Some(s) = r.status.filter(|s| *s != zam_store::EntryStatus::Active) {
        head.push(format!("статус {}", s.as_str()));
    }
    head.push(format!("ревизия {}", r.rev));
    let mut out = vec![
        head.join(" · "),
        format!("Заголовок: {}", r.title.trim()),
        format!("Текст: {}", r.l1.trim()),
    ];
    let usage = zam_store::usage_counts_many(db, TargetKind::Entry, &[r.id]).await?;
    let u = usage.get(&r.id).cloned().unwrap_or_default();
    let mut facts = format!("Записано {}", when(r.created_at));
    if r.updated_at != r.created_at {
        facts.push_str(&format!("; изменено {}", when(r.updated_at)));
    }
    facts.push_str(&format!(
        "; показано подсказкой {}, открыто агентом {}",
        u.shown, u.opened
    ));
    out.push(facts);
    let files = zam_store::entry_file_refs(db, &[r.id]).await?;
    let lines: Vec<String> = files
        .get(&r.id)
        .into_iter()
        .flatten()
        .map(|f| {
            let mut s = f.display();
            if f.state == zam_store::RefState::Stale {
                s.push_str(" — изменился");
                if let Some(t) = &f.stale_at {
                    s.push_str(&format!(" {}", when_s(t)));
                    if let Ok(t) = zam_store::time::parse_ts(t) {
                        s.push_str(&format!(" (через {} после записи)", after(r.created_at, t)));
                    }
                }
                if let Some(why) = &f.stale_reason {
                    s.push_str(&format!(", причина {why}"));
                }
            } else {
                s.push_str(" — без изменений");
            }
            s
        })
        .collect();
    if !lines.is_empty() {
        out.push(format!("Файлы: {}", lines.join("; ")));
    }
    let related = zam_store::tidy::related(db, user, &[r.id], RELATED_MAX).await?;
    let rel: Vec<String> = related
        .get(&r.id)
        .into_iter()
        .flatten()
        .map(|x| {
            let y = &x.record;
            format!(
                "{} «{}» ({}, {}, {}): {}",
                y.target,
                y.title.trim(),
                y.certainty
                    .map_or("надёжность не указана", zam_store::Certainty::as_str),
                when(y.created_at),
                x.why.join(", "),
                cut(
                    &y.l1.split_whitespace().collect::<Vec<_>>().join(" "),
                    RELATED_L1_CHARS
                )
            )
        })
        .collect();
    if !rel.is_empty() {
        out.push(format!("Связанные записи: {}", rel.join("; ")));
    }
    Ok(out.join("\n"))
}

/// Операция исполнителя уборки строкой: `revisit · цель i:…`.
fn op_line(op: &Value) -> String {
    let name = op["op"].as_str().unwrap_or("?");
    let mut parts = vec![name.to_string()];
    for k in ["target", "keep", "drop", "evidence"] {
        if let Some(v) = op[k].as_str() {
            parts.push(format!("{k} {v}"));
        }
    }
    let mut s = parts.join(" · ");
    if let Some(t) = op["text"].as_str().filter(|t| !t.trim().is_empty()) {
        s.push_str(&format!("\nПредложенный текст: {}", t.trim()));
    }
    s
}

/// Элемент работы объяснения предложения `x` пользователя `user` (см. модуль): текст — вид агента,
/// `refs` — записи предложения с ревизиями.
pub async fn item(
    st: &AppState,
    db: &Db,
    user: Id,
    x: &Proposal,
    buttons: &[Button],
) -> Result<WorkItem, StoreError> {
    let spaces: HashMap<Id, zam_store::Space> = zam_store::list_spaces(db)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    // цель кандидата в Rules (M9.1, правила проекта §8.9): пространство предложения; нет его —
    // Rules, как у прошлых версий
    let target = match x.ptype {
        ProposalType::Rule => Some(
            match spaces
                .get(&x.space_id)
                .and_then(super::rules::RuleTarget::of)
            {
                Some(t) => t,
                None => super::rules::RuleTarget::all(db).await?,
            },
        ),
        ProposalType::Tidy | ProposalType::Team | ProposalType::TeamReview => None,
    };
    let project: Option<String> = target
        .as_ref()
        .and_then(super::rules::RuleTarget::project_name)
        .map(str::to_string);
    let buttons = if buttons.is_empty() {
        default_buttons(x, project.as_deref())
    } else {
        buttons.to_vec()
    };
    let mut parts: Vec<String> = Vec::new();
    let title;
    match x.ptype {
        ProposalType::Tidy => {
            let ctype = x.payload["candidate"].as_str().unwrap_or("");
            let t: &str = match zam_store::tidy::CandidateType::parse(ctype) {
                Some(c) => super::tidy::type_title(c),
                None => ctype,
            };
            title = format!("Объяснение предложения уборки: {t}");
            parts.push(format!("Предложение o:{} — уборка памяти: {t}", x.id));
            parts.push(format!(
                "Операция исполнителя: {}",
                op_line(&x.payload["op"])
            ));
        }
        ProposalType::Rule => {
            let target = match target {
                Some(t) => t,
                None => super::rules::RuleTarget::all(db).await?,
            };
            let address = target.address(x.path());
            match project.as_deref() {
                Some(name) => {
                    title = format!("Объяснение кандидата в правила проекта «{name}»: {address}");
                    parts.push(format!(
                        "Предложение o:{} — кандидат в правила проекта «{name}» {address} \
                         (правило только этого проекта)",
                        x.id
                    ));
                }
                None => {
                    title = format!("Объяснение кандидата в Rules: {address}");
                    parts.push(format!(
                        "Предложение o:{} — кандидат в Rules {address} (правило для всех \
                         проектов агента)",
                        x.id
                    ));
                }
            }
            parts.push(format!("Текст правила: {}", x.content().trim()));
            let (now, after) = super::rules::rules_tokens(
                db,
                &target,
                (x.status == zam_store::proposals::ProposalStatus::Proposed)
                    .then_some((x.path(), x.content())),
            )
            .await?;
            parts.push(match project.as_deref() {
                Some(_) => format!(
                    "Правила проекта в каждой сессии проекта: сейчас ~{now} токенов, с правилом \
                     ~{after}"
                ),
                None => {
                    format!("Rules в каждой сессии: сейчас ~{now} токенов, с правилом ~{after}")
                }
            });
            let overlap =
                super::rules::overlapping_rules(st, db, user, &target, x.path(), x.content())
                    .await?;
            if !overlap.is_empty() {
                let o: Vec<String> = overlap
                    .iter()
                    .map(|o| format!("{} ({}): {}", target.address(&o.path), o.reason, o.head))
                    .collect();
                parts.push(format!("Пересекается с правилами: {}", o.join("; ")));
            }
        }
        ProposalType::Team => {
            title = format!("Объяснение переноса в общую память команды: o:{}", x.id);
            parts.push(format!(
                "Предложение o:{} — скопировать личную запись в общую память команды после \
                 подтверждения владельца",
                x.id
            ));
            for source in &x.targets {
                parts.push(format!(
                    "Источник: {} · ревизия {}",
                    source.target, source.rev
                ));
            }
            if let Some(old) = x.payload["supersedes"].as_str() {
                parts.push(format!("Обновляет ранее перенесённую копию: {old}"));
            }
        }
        ProposalType::TeamReview => {
            title = format!("Объяснение рассмотрения в памяти команды: o:{}", x.id);
            parts.push(format!(
                "Предложение o:{} — рассмотрение похожих или противоречащих записей команды; \
                 решение принимает модератор",
                x.id
            ));
            if !x.payload.is_null() {
                parts.push(format!("Снимок рассмотрения: {}", x.payload));
            }
            for target in &x.targets {
                parts.push(format!(
                    "Запись команды: {} · ревизия {}",
                    target.target, target.rev
                ));
            }
        }
    }
    if let Some(r) = x.reason.as_deref().filter(|r| !r.trim().is_empty()) {
        parts.push(format!("Довод исполнителя: {}", r.trim()));
    }
    let signals: Vec<String> = x.payload["signals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some(format!("{}: {}", s["name"].as_str()?, s["value"].as_str()?)))
        .collect();
    if !signals.is_empty() {
        parts.push(format!("Сигналы сборщика: {}", signals.join("; ")));
    }
    parts.push(format!(
        "Кнопки карточки:\n{}",
        buttons
            .iter()
            .map(|b| if b.consequence.is_empty() {
                format!("- «{}»", b.label)
            } else {
                format!("- «{}» — {}", b.label, b.consequence)
            })
            .collect::<Vec<_>>()
            .join("\n")
    ));
    // записи: у уборки — записи кандидата, у кандидата в Rules — источник (цели и основание).
    // Сверка перед выдачей (`refs`) — только у уборки: её операция — о ревизиях записей; у
    // кандидата в Rules объясняется текст правила, правка источника объяснение не снимает
    let refs: Vec<(String, i64)> = match x.ptype {
        ProposalType::Tidy => x
            .targets
            .iter()
            .map(|t| (t.target.clone(), t.rev))
            .collect(),
        ProposalType::Rule | ProposalType::TeamReview => Vec::new(),
        ProposalType::Team => x
            .targets
            .iter()
            .map(|t| (t.target.clone(), t.rev))
            .collect(),
    };
    let mut ids: Vec<Id> = Vec::new();
    for r in x.targets.iter().map(|t| t.target.as_str()).chain(
        x.basis
            .iter()
            .map(String::as_str)
            .filter(|_| matches!(x.ptype, ProposalType::Rule | ProposalType::Team)),
    ) {
        if let Some((l, raw)) = r.split_once(':')
            && zam_store::is_entry_ref_letter(l)
            && let Ok(id) = raw.parse::<Id>()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    let role = match x.ptype {
        ProposalType::Tidy => "Запись",
        ProposalType::Rule | ProposalType::Team => "Источник",
        ProposalType::TeamReview => "Запись команды",
    };
    for r in owner_records(db, user, &ids, &spaces).await? {
        parts.push(record_block(db, user, &r, &spaces, role).await?);
    }
    let text = cut(&agent_view::mask(&parts.join("\n\n")), TEXT_MAX_CHARS);
    Ok(WorkItem {
        n: 1,
        target: format!("o:{}", x.id),
        rev: 0,
        kind: x.ptype.as_str().to_string(),
        title,
        text,
        signals: Vec::new(),
        refs,
    })
}

// ---------- исполнение моделью ----------

/// Объяснения модели, идущие сейчас: работа → токен отмены и «отменил человек» (кнопка «Отмена»,
/// M7.7 §13.4). Запись живёт, пока идёт учтённый запуск; отмена до запуска — пометкой: запуск
/// возьмёт её при старте.
pub mod runs {
    use super::*;

    #[derive(Default)]
    struct Run {
        token: Option<CancellationToken>,
        cancelled: bool,
    }

    /// Запусков — не больше (снятые и законченные уходят сами; предел — от утечки при гонке).
    const MAX: usize = 1024;

    static RUNS: LazyLock<Mutex<HashMap<Id, Run>>> = LazyLock::new(Default::default);

    fn runs() -> std::sync::MutexGuard<'static, HashMap<Id, Run>> {
        RUNS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Запуск работы `work` начат с токеном отмены `token`; отменённый раньше — отменяется сразу.
    pub(super) fn attach(work: Id, token: CancellationToken) {
        let mut m = runs();
        let r = m.entry(work).or_default();
        if r.cancelled {
            token.cancel();
        }
        r.token = Some(token);
    }

    /// Запуск закончен; `true` — его отменил человек.
    pub(super) fn detach(work: Id) -> bool {
        runs().remove(&work).is_some_and(|r| r.cancelled)
    }

    /// Отменил ли человек запуск `work`.
    pub(super) fn cancelled(work: Id) -> bool {
        runs().get(&work).is_some_and(|r| r.cancelled)
    }

    /// «Отмена» объяснения `work`: идущее обращение бросается (`aborted` в журнале отправок),
    /// работа — `cancelled` (`user_cancel`).
    pub fn cancel(work: Id) {
        let mut m = runs();
        if m.len() >= MAX && !m.contains_key(&work) {
            m.retain(|_, r| r.token.is_some());
        }
        let r = m.entry(work).or_default();
        r.cancelled = true;
        if let Some(t) = &r.token {
            t.cancel();
        }
    }
}

/// Ответ модели без обёртки `items` (`{about, …}` вместо `{items: [{n: 1, …}]}`) — как элемент 1.
fn wrap_bare(v: Value) -> Value {
    match v {
        Value::Object(o) if !o.contains_key("items") && o.contains_key("about") => {
            let mut item = o;
            item.entry("n").or_insert(json!(1));
            json!({"items": [Value::Object(item)]})
        }
        v => v,
    }
}

/// Причины неразобранного ответа (`result.json_errors`), как у работ (задача 2 M7.7).
fn json_errors(e: &super::model::CallError) -> Value {
    if e.json.is_empty() {
        return Value::Null;
    }
    json!({"json_errors": e.json
        .iter()
        .enumerate()
        .map(|(i, f)| f.to_json(i + 1))
        .collect::<Vec<_>>()})
}

/// Объяснение подключённой моделью — тело учтённого запуска раннера (`spawn_tracked`): токен
/// отмены — свой у запуска ([`NightCtx::child`]); итог — в работе (`done` с объяснением в
/// предложении, `failed` с классом, `cancelled` — отмена человеком или остановка сервера). `done`
/// — сигнал ждущему ответа обработчику (закрыт и при панике запуска).
pub async fn run_model(ctx: NightCtx, user: Id, work: Id, done: tokio::sync::oneshot::Sender<()>) {
    let (cctx, token) = ctx.child();
    runs::attach(work, token);
    let out = execute(&ctx, &cctx, user, work).await;
    if let Err(e) = &out {
        tracing::warn!(%work, error = %e, "объяснение: запуск модели не завершился");
        if let Ok(db) = ctx.st().users.get(user).await {
            let _ = store::finish(
                &db,
                work,
                WorkState::Failed,
                Value::Null,
                Some(zam_store::work_calls::OUTCOME_INTERNAL),
            )
            .await;
        }
    }
    runs::detach(work);
    let _ = done.send(());
}

/// Одна работа объяснения моделью (см. [`run_model`]).
async fn execute(parent: &NightCtx, ctx: &NightCtx, user: Id, id: Id) -> Result<(), StoreError> {
    let st = ctx.st();
    let db = st.users.get(user).await?;
    let Some(w) = store::get(&db, id).await? else {
        return Ok(());
    };
    // снята раньше («Отмена» до запуска) — ничего
    if runs::cancelled(id) || !store::start_model(&db, id).await? {
        store::finish(
            &db,
            id,
            WorkState::Cancelled,
            Value::Null,
            Some(store::USER_CANCEL),
        )
        .await?;
        return Ok(());
    }
    let Some(queue::Prepared {
        work: w, payload, ..
    }) = queue::prepare(&db, w, package::PACKAGE_BUDGET).await?
    else {
        store::finish(
            &db,
            id,
            WorkState::Cancelled,
            Value::Null,
            Some(store::STALE),
        )
        .await?;
        return Ok(());
    };
    let works = settings::load(&st.system, user).await?;
    // автор объяснения — модель задачи `explain` (M8.10 §17.6г)
    let model = works
        .model_for(WorkKind::Explain)
        .map(|m| m.conn.model.clone())
        .unwrap_or_default();
    let fail = |class: &str, result: Value| {
        let class = class.to_string();
        let db = db.clone();
        async move {
            store::finish(&db, id, WorkState::Failed, result, Some(&class)).await?;
            Ok::<(), StoreError>(())
        }
    };
    match exec::run_payload(
        ctx,
        user,
        RunKey::Manual(id),
        payload,
        WorkKind::Explain,
        Some(id),
    )
    .await
    {
        Ok(out) if out.json.is_null() => {
            // второй скан выбросил элемент — отправлять было нечего
            fail(CallClass::SecretInPayload.as_str(), Value::Null).await
        }
        Ok(out) => {
            let author = Author::Model(model);
            let ictx = ItemCtx {
                st,
                user,
                db: &db,
                work: &w,
                author: &author,
            };
            let data = wrap_bare(out.json);
            let a = match queue::accept(&ictx, &data, &out.dropped).await {
                Ok(a) => a,
                Err(e) => {
                    return fail(CallClass::BadJson.as_str(), json!({"error": e})).await;
                }
            };
            if a.writes.is_empty() {
                let r = &a.result;
                let why = r["skip"][0]["why"]
                    .as_str()
                    .or_else(|| r["skip_reason"].as_str());
                if let Some(why) = why {
                    // модель отказалась объяснять
                    store::finish(
                        &db,
                        id,
                        WorkState::Cancelled,
                        json!({"skip_reason": why}),
                        Some(store::SKIPPED),
                    )
                    .await?;
                    return Ok(());
                }
                let reason = r["rejected"][0]["reason"]
                    .as_str()
                    .unwrap_or("ответ без объяснения")
                    .to_string();
                return fail(
                    CallClass::BadJson.as_str(),
                    json!({"error": reason, "rejected": r["rejected"]}),
                )
                .await;
            }
            match store::finish_claimed(&db, id, None, a.state, a.result, None, a.writes).await? {
                store::Closed::Closed { .. } => {}
                store::Closed::Replay(_) | store::Closed::NotClaimed(_) => {
                    tracing::warn!(work = %id, "объяснение: итог модели не принят — работа уже не выполняется");
                }
            }
            Ok(())
        }
        Err(e) if e.class == CallClass::Aborted && !parent.stopping() && runs::cancelled(id) => {
            store::finish(
                &db,
                id,
                WorkState::Cancelled,
                Value::Null,
                Some(store::USER_CANCEL),
            )
            .await?;
            Ok(())
        }
        Err(e) if e.class == CallClass::Aborted => {
            store::finish(
                &db,
                id,
                WorkState::Cancelled,
                Value::Null,
                Some(store::ABORTED),
            )
            .await?;
            Ok(())
        }
        Err(e) => fail(e.class.as_str(), json_errors(&e)).await,
    }
}

// ---------- состояние для карточки ----------

/// Режим объяснений пользователя: действующий режим вида `explain` и причина `off`
/// (`explain_daily = 0` — `explain_off`).
pub fn mode(
    works: &settings::UserWorks,
    s: &crate::config::WorksSection,
) -> (WorksMode, Option<&'static str>) {
    let (m, why) = settings::effective_mode(WorkKind::Explain, works, s);
    if m != WorksMode::Off && s.explain_daily == 0 {
        return (WorksMode::Off, Some(EXPLAIN_OFF));
    }
    (m, why)
}

/// Причина `off` объяснений: администратор поставил `[works] explain_daily = 0`.
pub const EXPLAIN_OFF: &str = "explain_off";

/// Объяснений пользователя (поставленных работ `explain`) с начала суток UTC.
pub async fn used_today(db: &Db) -> Result<u32, StoreError> {
    let day = zam_store::time::day_start_utc(zam_store::time::now());
    store::count_packages(db, WorkKind::Explain, Origin::Manual, day).await
}

/// Работа объяснения для карточки: `{id, state, mode, error_class, error?, json_errors?,
/// skip_reason?, created_at, finished_at}`.
fn work_json(w: &store::Work) -> Value {
    let r = w.result.clone().unwrap_or(Value::Null);
    let ts = |t: Option<jiff::Timestamp>| t.map(zam_store::time::fmt_ts);
    json!({
        "id": format!("j:{}", w.id),
        "state": w.state.as_str(),
        "mode": w.mode.as_str(),
        "error_class": w.error_class,
        "error": r.get("error").cloned().unwrap_or(Value::Null),
        "json_errors": r.get("json_errors").cloned().unwrap_or(Value::Null),
        "skip_reason": r.get("skip_reason").cloned().unwrap_or(Value::Null),
        "created_at": zam_store::time::fmt_ts(w.created_at),
        "finished_at": ts(w.finished_at),
    })
}

/// Поле `explain` карточки предложения `x` (M7.7 §13.4): режим и причина `off`, модель и срок
/// обращения, расход объяснений за сутки, сохранённое объяснение и последняя работа объяснения.
pub async fn state(st: &AppState, user: Id, db: &Db, x: &Proposal) -> Result<Value, StoreError> {
    let works = settings::load(&st.system, user).await?;
    let cfg = st.works();
    let (m, why) = mode(&works, &cfg);
    let used = used_today(db).await?;
    let w = store::explain_of(db, &format!("o:{}", x.id)).await?;
    let model = (m == WorksMode::Model)
        .then(|| {
            works
                .model_for(WorkKind::Explain)
                .map(|c| c.conn.model.clone())
        })
        .flatten();
    Ok(json!({
        "mode": m.as_str(),
        "reason": why,
        "model": model,
        "timeout_s": cfg.call_timeout_s,
        "daily": {"used": used, "limit": cfg.explain_daily},
        "explanation": x.payload.get("explanation").cloned().unwrap_or(Value::Null),
        "work": w.as_ref().map_or(Value::Null, work_json),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Value {
        json!({"n": 1, "about": "Запись о том, как кэш правил ускоряет разбор robots.txt.",
               "why": "Файл gateway.rs изменился через 34 минуты после записи.",
               "actions": [{"button": "Отправить открытие на пересмотр", "effect": "агент увидит пометку"},
                           {"button": "Запись верна", "effect": "пометка снимется"}],
               "advice": "Нажмите «Запись верна»: изменение — то самое исправление.",
               "confidence": "Высокая", "check": "Что в gateway.rs есть кэш разобранных правил."})
    }

    /// Ответ по схеме принят, лишние поля отброшены, уверенность — словом; без поля, не той
    /// формы и длиннее 250 слов — отказ с причиной.
    #[test]
    fn check_cases() {
        let e = check(&good()).unwrap();
        assert_eq!(e.confidence, "высокая");
        assert_eq!(e.check.len(), 1);
        assert_eq!(e.actions.len(), 2);
        assert!(e.words() < 60, "{}", e.words());
        let mut v = good();
        v["confidence"] = json!("low");
        assert_eq!(check(&v).unwrap().confidence, "низкая");
        for (field, bad, needle) in [
            ("about", json!(""), "нет about"),
            ("why", json!(null), "нет why"),
            ("actions", json!([]), "actions"),
            ("actions", json!([{"button": "x"}]), "нет effect"),
            ("confidence", json!("точно"), "confidence"),
            ("check", json!([]), "check"),
        ] {
            let mut v = good();
            v[field] = bad;
            let r = check(&v).unwrap_err().reason;
            assert!(r.contains(needle), "{field}: {r}");
        }
        let mut v = good();
        v["about"] = json!("слово ".repeat(251));
        let r = check(&v).unwrap_err().reason;
        assert!(r.contains("длиннее 250 слов"), "{r}");
    }

    /// Слова — куски с буквой или цифрой; тире и знаки не слова.
    #[test]
    fn words_count() {
        assert_eq!(count_words("Файл — изменился, 2 раза."), 4);
        assert_eq!(count_words("  "), 0);
    }

    /// Инструкции — в пределе 300 токенов; в них — все поля схемы и предел слов.
    #[test]
    fn instruction_within_budget() {
        for t in [INSTRUCTION_RU, INSTRUCTION_EN] {
            assert!(
                zam_store::count_tokens(t) <= 300,
                "{}",
                zam_store::count_tokens(t)
            );
            for f in [
                "about",
                "why",
                "actions",
                "advice",
                "confidence",
                "check",
                "250",
            ] {
                assert!(t.contains(f), "{f}");
            }
        }
        for f in ["about", "why", "actions", "advice", "confidence", "check"] {
            assert!(SCHEMA.contains(f), "{f}");
        }
    }

    /// Ответ без обёртки `items` — элемент 1; с обёрткой — как есть.
    #[test]
    fn bare_reply_wrapped() {
        let v = wrap_bare(json!({"about": "x"}));
        assert_eq!(v["items"][0]["n"], 1);
        let v = wrap_bare(json!({"items": []}));
        assert_eq!(v, json!({"items": []}));
    }

    /// Кнопки запроса: подпись непустая и в пределе, кнопок — не больше шести.
    #[test]
    fn buttons_checked() {
        let b = |l: &str| Button {
            label: l.into(),
            consequence: String::new(),
        };
        assert!(check_buttons(vec![b(" Запись верна ")]).unwrap()[0].label == "Запись верна");
        assert!(check_buttons(vec![b("")]).is_err());
        assert!(check_buttons(vec![b("x"); 7]).is_err());
        assert!(check_buttons(vec![b(&"я".repeat(121))]).is_err());
    }
}
