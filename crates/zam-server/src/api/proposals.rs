//! Предложения человеку — кандидаты в Rules (M7.3 §6.7 пп. 2, 4, 5; признак `proposals`).
//!
//! - `POST /proposals {type: "rule", path, content, reason, basis?, session_id?}` — спонтанный
//!   кандидат агента (MCP `memory_write … candidate`, `zam rules candidate`): только токен `rw`
//!   (токен `ro` — 403; человек пишет заметку Rules сам — 403); проверка — общая с элементом
//!   работы вида `rules` ([`crate::works::rules::check_candidate`]): путь Rules — 400, текст или
//!   довод — 422, путь занят — 409 `code: path_taken` с советом другого пути, почти-дубль заметки
//!   Rules — 409 `code: rule_duplicate` с `similar`; тот же путь и текст — прежнее предложение
//!   (200 `existing: true`, статус — каким он стал); открытых кандидатов
//!   [`zam_store::proposals::PROPOSALS_OPEN_MAX`] — 409 `/problems/proposals-full`. Ответ 201
//!   `{proposal: "o:<id>", status: "proposed", existing: false}`. Автор — сессия запроса
//!   (`X-Zam-Session`, `session_id`), если есть. **Цель** (M9.1, правила проекта §8.2):
//!   `scope: "all"` (по умолчанию, Rules) | `"project"` — каталог `rules/` своего решения
//!   (`solution` или `X-Zam-Solution`; нет обоих — 400, нет решения — 404, чужое — 422, вне
//!   области токена — 403); путь, дубли и пересечения — в пределах цели; `dedup_key` у
//!   `project` — с адресом `<GUID>:/rules/<путь>`. Карточка — `scope`, `solution` по пространству
//!   предложения; `accept {scope?, solution?}` — принятие в другую цель (`space_id` предложения
//!   меняется на пространство цели).
//! - `GET /proposals?type=&status=&author=&limit=` → `{proposals: […]}`: `type` — `rule` (по
//!   умолчанию; иное — 400), `status` — один из статусов (без него — все, кроме `skipped`: отказ
//!   исполнителя человеку не показывается), `author` — `me` (агенты пользователя запроса, то же,
//!   что `agent`) | `agent` | `model`; новые первыми, `limit` 1..=200 (50).
//! - `GET /proposals/counts` → `{rules, tidy, team, review}` — открытые кандидаты по видам.
//! - `GET /proposals/{id}` (`o:<id>` или id) → карточка и `rules_tokens {now, after}` (оценка
//!   Rules в дайджесте сейчас и с кандидатом, §6.7 п. 4), `sources` (ссылки основания с
//!   заголовками; токену заметки Human и отчёты — как несуществующие).
//! - `POST /proposals/{id}/accept {path?, content?}` — **только сессия WebUI** (токену — 403):
//!   путь и текст можно поправить (человек вправе дописать адрес или пример — решение 58; маска
//!   секрета — 422); заметка Rules создаётся **тем же кодом, что заметка WebUI**
//!   (`nodes::write::create_note_in`), автор — человек, сообщение ревизии — «из предложения
//!   o:`<id>` (model:<имя> | сессия `<id>`)» (решение 60); путь занят — 409 `code: path_taken`;
//!   предложение `accepted` с `result_ref: n:<id>`; не `proposed` — 409 `code: not_open`.
//!   Ответ `{proposal, note}`. Аудит `proposal.accept {id, type, result}` — без текста.
//! - `POST /proposals/{id}/decline {note?}` — только сессия WebUI: `declined` (источник работы
//!   больше не предлагается ни в какой ревизии — решение 64); аудит `proposal.decline {id,
//!   type}`.
//! - `POST /proposals/{id}/withdraw` — автор отзывает своё: токен `rw` пользователя, предложение
//!   агента (`author_kind = agent`); человеку — 403 (он отклоняет), предложению модели — 403.
//!
//!
//! **Уборка** (M7.5 §8.7, тип `tidy`, признак `tidy`): предложения создаёт только внутренняя
//! работа вида `tidy` (`POST /proposals` с `type: tidy` — 400). Карточка — ещё `candidate`,
//! `signals`, `records` (ссылка, ревизия, L1, `human_decision` у `axiom`), `ops`, `op` и `stale`
//! (запись изменилась после предложения: «Применить» — 409). «Применить» — `POST
//! /proposals/{id}/accept {text?}` (только сессия WebUI; `text` — правка человеком текста `merge`
//! или `append`): ревизии всех записей сверяются до первой операции — не та — предложение
//! `stale`, 409 `code: stale`; операция — **тем же кодом, что у человека в WebUI** (замещение,
//! отзыв, `PATCH` записи, создание термина), от имени человека, сообщение ревизии «из
//! предложения o:`<id>` (model:<имя> | сессия `<id>`)» (`accept_tidy`). Удаления нет. «Отклонить» —
//! `declined`: тот же кандидат по ссылкам больше не предлагается ни в какой ревизии.
//!
//! **Рабочее место разбора** (M7.7 §13.3, признак `proposals_workbench`): карточка `GET
//! /proposals/{id}` уборки — ещё `related` (связанные записи, которые видел исполнитель) и
//! `record_facts` (живое состояние каждой записи: пространство по имени, вид, надёжность,
//! ревизия, время записи и правки, первые строки, показы, ссылки на файлы с состоянием и
//! связанные записи — готовые подсказки связей, `record_facts`); кандидата в Rules — `overlap`
//! (правила Rules, с которыми он пересекается: заголовок, векторы или слова) и у источников —
//! пространство, вид, надёжность и время записи. «Применить» уборки — ещё операция `confirm`
//! (гипотеза → `theorem` с доказательством-ссылкой) и `verify_refs: true` у `append` и `confirm`
//! устаревшей записи (ссылки на файлы этой записи подтверждаются); «Отклонить» —
//! `{note?, verify_refs?}`: «Запись верна» — отказ с подтверждением ссылок записи
//! ([`zam_store::entry_refs_verified`]); ответ — `verified: N`. «Принять» кандидата в Rules —
//! ещё `{append_to: "n:<id>", content?}`: текст дописывается к заметке Rules тем же кодом, что
//! правка заметки в WebUI (`PUT /nodes/{id}`), от имени человека с сообщением ревизии «из
//! предложения o:``<id>`` (…)»; предложение `accepted`, `result_ref` — эта заметка.
//!
//! **«Объяснить»** (M7.7 §13.4, признак `proposals_explain`): `POST /proposals/{id}/explain
//! {buttons?, again?}` — понятное человеку объяснение предложения ([`explain_post`]; вид работы
//! `explain`, [`crate::works::explain`]): у модели — сразу, сервер ждёт её ответа; у агента —
//! работа в очередь; `POST /proposals/{id}/explain/cancel` — «Отмена» ([`explain_cancel`]).
//! Только человек за себя (объяснение тратит его токены). Карточка `GET /proposals/{id}` — поле
//! `explain`: режим и причина `off`, модель, срок обращения, расход за сутки, сохранённое
//! объяснение (`payload.explanation`) и последняя работа объяснения. «Запись верна»
//! (`decline {verify_refs}`) помечает отказ `payload.verified_refs`: новое изменение файла записи
//! после решения снова делает её кандидатом (`zam_store::proposals::reopen_verified_tidy`).
//!
//! Ответы токену — с маской `‹secret›` (вид агента); человеку — исходник. Предложения —
//! служебные данные (ссылка `o:`): `memory_read` их не читает, в экспорт и архив пространства не
//! входят; маршруты — вне `memory_routes` (предложение само ничего не меняет в памяти).

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::Extension;
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{Id, SolutionGuid};
use zam_store::proposals::{
    self as pr, Decided, Decision, DecisionKind, InsertOutcome, ListFilter, NewProposal, Proposal,
    ProposalAuthor, ProposalStatus, ProposalType,
};

use super::agent_view;
use super::nodes::write::{NoteReq, create_note_in};
use super::scope::{Mode, require_rw, space_scope};
use super::sessions::{McpOrigin, request_session};
use super::{json_body, query};
use crate::app::AppState;
use crate::auth::{Client, Principal};
use crate::config::WorksMode;
use crate::error::ApiError;
use crate::works::explain;
use crate::works::package::{MASK_LITERAL_REASON, check_mask_literal};
use crate::works::rules::{self, RuleError, RuleScope, RuleTarget};

/// Предложений в ответе `GET /proposals` по умолчанию.
pub const LIST_LIMIT_DEFAULT: usize = 50;
/// `detail` ответа 403 токену `ro` (§6.7 п. 2).
pub const RW_REQUIRED_DETAIL: &str = "кандидат в Rules требует токен rw";
/// `detail` ответа 403 токену на «Принять» и «Отклонить» (§6.7 п. 4).
pub const HUMAN_ONLY_DETAIL: &str = "предложение (кандидата в Rules, уборку) принимает и отклоняет \
     только человек (WebUI «Предложения»); своё агент отзывает — POST /proposals/{id}/withdraw";

/// Решения по предложениям — по одному: у принятия создание заметки и решение — два шага, и
/// отклонение или отзыв между ними оставили бы заметку при ответе 409 (ревью r1, Minor 1); второе
/// решение того же кандидата ждёт первое и видит его итог.
pub(crate) static DECIDING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Предложение по ссылке `o:<id>` или id.
fn proposal_id(raw: &str) -> Result<Id, ApiError> {
    let s = raw.trim();
    s.strip_prefix("o:")
        .unwrap_or(s)
        .parse()
        .map_err(|_| ApiError::BadRequest("предложение: o:<id>".into()))
}

/// Тип по строке запроса: `rule` (по умолчанию) | `tidy`; иное — 400.
fn parse_type(raw: Option<&str>) -> Result<ProposalType, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(ProposalType::Rule),
        Some(s) => ProposalType::parse(s)
            .ok_or_else(|| ApiError::BadRequest("type: rule | tidy | team".into())),
    }
}

/// Справочник пространств базы для карточек (id → пространство): цель кандидата в Rules
/// (M9.1, правила проекта §8.4) — один раз на ответ.
pub type Spaces = HashMap<Id, zam_store::Space>;

/// [`Spaces`] базы `db`.
pub async fn spaces_of(db: &zam_store::Db) -> Result<Spaces, ApiError> {
    Ok(zam_store::list_spaces(db)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect())
}

/// Цель кандидата в Rules `x` по его пространству (справочник `spaces`): Rules — `all`, решение —
/// `project`; пространства нет — `None` (карточка — `scope: "all"`, как у прошлых версий).
fn target_of(spaces: &Spaces, x: &Proposal) -> Option<RuleTarget> {
    spaces.get(&x.space_id).and_then(RuleTarget::of)
}

/// Предложение как JSON (карточка списка); токену — с маской. У `rule` — цель `scope` (`all` |
/// `project`) и `solution` (GUID решения цели или `null`) по справочнику пространств `spaces`
/// (M9.1, правила проекта §8.4). У `tidy` — ещё поля кандидата уборки из `payload`
/// (`candidate`, `signals`, `records`, `ops`, `op`); `stale` ставит вызывающий (`mark_live`).
pub fn proposal_json(p: &Principal, x: &Proposal, spaces: &Spaces) -> Value {
    let ts = |t: Option<jiff::Timestamp>| t.map(zam_store::time::fmt_ts);
    let mut v = json!({
        "id": format!("o:{}", x.id),
        "type": x.ptype.as_str(),
        "status": x.status.as_str(),
        "space": x.space_id,
        "path": x.path(),
        "content": x.content(),
        "reason": x.reason,
        "basis": x.basis,
        "targets": x.targets,
        "author_kind": x.author_kind.as_str(),
        "author": x.author,
        "work": x.work_id.map(|w| format!("j:{w}")),
        "session": x.session_id,
        "shell": rules::has_shell(x.content()),
        "created_at": zam_store::time::fmt_ts(x.created_at),
        "decided_at": ts(x.decided_at),
        "decided_by": x.decided_by,
        "decision_note": x.decision_note,
        "result_ref": x.result_ref,
    });
    if x.ptype == ProposalType::Rule {
        let target = target_of(spaces, x);
        v["scope"] = json!(target.as_ref().map_or(RuleScope::All, |t| t.scope).as_str());
        v["solution"] = json!(
            target
                .as_ref()
                .and_then(RuleTarget::guid)
                .map(SolutionGuid::as_str)
        );
    }
    if x.ptype == ProposalType::TeamReview {
        v["payload"] = x.payload.clone();
    }
    if x.ptype == ProposalType::Tidy {
        for k in ["candidate", "signals", "records", "related", "ops", "op"] {
            v[k] = x.payload.get(k).cloned().unwrap_or(Value::Null);
        }
        v["stale"] = json!(x.status == ProposalStatus::Stale);
    }
    if agent_view::masks(p) {
        agent_view::mask_value(&mut v);
    }
    v
}

/// Карточка [`proposal_json`] одного предложения `x` базы `db` (справочник пространств — здесь).
async fn card(p: &Principal, db: &zam_store::Db, x: &Proposal) -> Result<Value, ApiError> {
    Ok(proposal_json(p, x, &spaces_of(db).await?))
}

/// Пометка `stale` карточек уборки `cards` (по порядку `items`): предложение `stale` или
/// открытое, чья запись удалена или сменила ревизию (одно чтение на выборку).
async fn mark_live(
    db: &zam_store::Db,
    items: &[Proposal],
    cards: &mut [Value],
) -> Result<(), ApiError> {
    let refs: Vec<(String, i64)> = items
        .iter()
        .filter(|x| x.ptype == ProposalType::Tidy && x.status == ProposalStatus::Proposed)
        .flat_map(|x| x.targets.iter().map(|t| (t.target.clone(), t.rev)))
        .collect();
    if refs.is_empty() {
        return Ok(());
    }
    let live = zam_store::works::live_refs(db, &refs).await?;
    for (x, v) in items.iter().zip(cards.iter_mut()) {
        if x.ptype == ProposalType::Tidy && x.status == ProposalStatus::Proposed {
            let ok = x
                .targets
                .iter()
                .all(|t| live.contains(&(t.target.clone(), t.rev)));
            v["stale"] = json!(!ok);
        }
    }
    Ok(())
}

/// Пространство источника кандидата в Rules (M7.7, решение 184: проект рядом с записью в списке и
/// карточке): первая ссылка `targets`, иначе первая ссылка основания на запись журнала или заметку —
/// `source_space` (id; имя по реестру пространств — у клиента), не найдено — `null`. Одно чтение
/// на выборку.
async fn mark_sources(
    db: &zam_store::Db,
    items: &[Proposal],
    cards: &mut [Value],
) -> Result<(), ApiError> {
    let first = |x: &Proposal| -> Option<String> {
        x.targets.first().map(|t| t.target.clone()).or_else(|| {
            x.basis
                .iter()
                .find(|b| {
                    b.split_once(':')
                        .is_some_and(|(l, _)| l.len() == 1 && l != "o")
                })
                .cloned()
        })
    };
    let refs: Vec<String> = items
        .iter()
        .filter(|x| x.ptype == ProposalType::Rule)
        .filter_map(first)
        .collect();
    if refs.is_empty() {
        return Ok(());
    }
    let spaces = zam_store::works::ref_spaces(db, &refs).await?;
    for (x, v) in items.iter().zip(cards.iter_mut()) {
        if x.ptype == ProposalType::Rule {
            v["source_space"] = json!(first(x).and_then(|r| spaces.get(&r).copied()));
        }
    }
    Ok(())
}

/// База пользователя запроса.
async fn user_db(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<(Id, zam_store::Db), ApiError> {
    let user = crate::auth::target_user(st, p, headers).await?.id;
    Ok((user, st.users.get(user).await?))
}

/// Предложение `x` в области ограниченного токена (M8.2 §1.2): пространство вне области — 403
/// `/problems/token-scope` (кандидаты в Rules — в Rules, они видны любому токену).
async fn in_token_scope(p: &Principal, db: &zam_store::Db, x: &Proposal) -> Result<(), ApiError> {
    if super::scope::token_scope(p).is_none() {
        return Ok(());
    }
    match zam_store::get_space(db, x.space_id).await? {
        Some(space) => super::scope::check_access(p, &space, Mode::Read, false),
        None => Ok(()),
    }
}

/// Предложение `raw` базы `db`; нет или неизвестного типа — 404.
async fn load(db: &zam_store::Db, raw: &str) -> Result<Proposal, ApiError> {
    pr::get(db, proposal_id(raw)?)
        .await?
        .ok_or(ApiError::NotFound)
}

fn not_open(x: &Proposal) -> ApiError {
    let mut extra = serde_json::Map::new();
    extra.insert("code".into(), json!("not_open"));
    extra.insert("status".into(), json!(x.status.as_str()));
    ApiError::Conflict {
        detail: format!(
            "предложение o:{} — {}: решение принимается только по открытому (proposed)",
            x.id,
            x.status.as_str()
        ),
        extra,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBody {
    #[serde(rename = "type")]
    pub(crate) ptype: String,
    pub(crate) path: Option<String>,
    pub(crate) content: Option<String>,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) basis: Vec<String>,
    pub(crate) session_id: Option<String>,
    /// Цель (M9.1, правила проекта §8.2): `all` (по умолчанию) | `project`.
    #[serde(default)]
    pub(crate) scope: Option<RuleScope>,
    /// Решение цели `project` (GUID); нет — `X-Zam-Solution`.
    #[serde(default)]
    pub(crate) solution: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) rev: Option<i64>,
    #[serde(default)]
    pub(crate) contradicts: Vec<String>,
    pub(crate) supersedes: Option<String>,
    #[serde(default)]
    pub(crate) confirm: bool,
    #[serde(default)]
    pub(crate) ack_unverified: Vec<String>,
}

/// GUID решения цели `project` запроса: поле `solution` (не GUID — 400) или заголовок
/// `X-Zam-Solution` (не GUID — как нет); обоих нет — [`RuleError::SolutionRequired`] (400).
fn project_guid(solution: Option<&str>, headers: &HeaderMap) -> Result<SolutionGuid, ApiError> {
    match solution.map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => g
            .parse()
            .map_err(|_| ApiError::BadRequest("solution: GUID решения".into())),
        None => headers
            .get(super::search::SOLUTION_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| RuleError::SolutionRequired.into()),
    }
}

/// Цель кандидата запроса (M9.1, правила проекта §8.2): `all` — Rules; `project` — решение
/// ([`project_guid`]) в области токена (иначе 403 `/problems/token-scope`) и в личной базе
/// (чужое — 422, нет — 404); GUID префикса пути `<GUID>:/rules/…` — тот же, что у цели (иначе
/// 400).
async fn request_target(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    db: &zam_store::Db,
    scope: RuleScope,
    solution: Option<&str>,
    path: &str,
) -> Result<RuleTarget, ApiError> {
    if scope == RuleScope::All {
        return Ok(RuleTarget::all(db).await?);
    }
    let guid = project_guid(solution, headers)?;
    // область ограниченного токена — раньше базы: ответ называет, какой токен нужен
    super::scope::require_solution_in_scope(st, p, guid.as_str()).await?;
    if let Some(g) = rules::path_guid(path)
        && g != guid.as_str()
    {
        return Err(ApiError::BadRequest(format!(
            "path: решение пути {g} — не решение цели {guid}: правило проекта — \
             solution:/rules/<путь> или путь под rules/"
        )));
    }
    Ok(RuleTarget::project(st, db, &guid).await?)
}

/// Ключ отсева повторов спонтанного кандидата (M9.1, правила проекта §8.2): у `all` — прежний
/// `key_text(rule, путь, текст)`, у `project` — с адресом `<GUID>:/rules/<путь>` (тот же текст в
/// разных целях — разные предложения).
fn dedup_key(target: &RuleTarget, path: &str, content: &str) -> String {
    match target.guid() {
        Some(g) => pr::key_text(
            ProposalType::Rule,
            &format!("{g}:/{}/{path}", zam_core::space::PROJECT_RULES_DIR),
            content,
        ),
        None => pr::key_text(ProposalType::Rule, path, content),
    }
}

/// Ссылки основания: до [`rules::BASIS_MAX`], каждая — `<буква>:<id>` (или `file:`/`commit:`),
/// без повторов.
pub(crate) fn check_basis(basis: Vec<String>) -> Result<Vec<String>, ApiError> {
    if basis.len() > rules::BASIS_MAX {
        return Err(ApiError::BadRequest(format!(
            "basis: не больше {} ссылок",
            rules::BASIS_MAX
        )));
    }
    let mut out: Vec<String> = Vec::new();
    for b in basis {
        let b = b.trim().to_string();
        let ok = match b.split_once(':') {
            Some(("file" | "commit", rest)) => !rest.is_empty() && rest.len() <= 512,
            Some((letter, id)) => {
                letter.len() == 1
                    && letter.chars().all(|c| c.is_ascii_lowercase())
                    && id.parse::<Id>().is_ok()
            }
            None => false,
        };
        if !ok {
            return Err(ApiError::BadRequest(format!(
                "basis: «{b}» — ссылка вида i:<id>, n:<id>, file:<путь> или commit:<sha>"
            )));
        }
        if !out.contains(&b) {
            out.push(b);
        }
    }
    Ok(out)
}

/// `POST /proposals` → 201 (новое) | 200 (прежнее).
pub async fn create(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    origin: Option<Extension<McpOrigin>>,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if p.is_human() {
        let b: CreateBody = json_body(body)?;
        if parse_type(Some(&b.ptype))? == ProposalType::Team {
            return super::team::create_proposal(st, p, headers, origin, b).await;
        }
        return Err(ApiError::Denied(
            "кандидата предлагает агент; человек пишет правило сам".into(),
        ));
    }
    let b: CreateBody = json_body(body)?;
    match parse_type(Some(&b.ptype))? {
        ProposalType::Team => return super::team::create_proposal(st, p, headers, origin, b).await,
        ProposalType::Rule => {
            require_rw(&p).map_err(|_| ApiError::Denied(RW_REQUIRED_DETAIL.into()))?;
        }
        _ => {
            return Err(ApiError::BadRequest(
                "type: rule | team (кандидатов уборки предлагает внутренняя работа tidy)".into(),
            ));
        }
    }
    let path = b
        .path
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest("path: обязательно у type=rule".into()))?;
    let content = b
        .content
        .as_deref()
        .ok_or_else(|| ApiError::BadRequest("content: обязательно у type=rule".into()))?;
    let basis = check_basis(b.basis.clone())?;
    let session = request_session(
        &st,
        &p,
        &headers,
        origin.as_deref(),
        b.session_id.as_deref(),
    )
    .await?
    .map(|s| s.touch.id);
    let (user, db) = user_db(&st, &p, &headers).await?;
    let target = request_target(
        &st,
        &p,
        &headers,
        &db,
        b.scope.unwrap_or_default(),
        b.solution.as_deref(),
        path,
    )
    .await?;
    let c = rules::check_candidate(&st, &db, user, &target, path, content, &b.reason).await?;
    let new = NewProposal {
        space: target.space,
        ptype: ProposalType::Rule,
        status: ProposalStatus::Proposed,
        targets: Vec::new(),
        payload: json!({"path": c.path.as_str(), "content": c.content}),
        reason: Some(c.reason),
        basis,
        dedup_key: Some(dedup_key(&target, c.path.as_str(), &c.content)),
        author_kind: ProposalAuthor::Agent,
        author: session.clone(),
        work_id: None,
        session_id: session,
    };
    match pr::insert(&db, new).await? {
        InsertOutcome::Inserted(id) => Ok((
            StatusCode::CREATED,
            Json(json!({"proposal": format!("o:{id}"), "status": "proposed", "existing": false})),
        )),
        InsertOutcome::Existing(id) => {
            let status = pr::get(&db, id)
                .await?
                .map_or("proposed", |x| x.status.as_str());
            Ok((
                StatusCode::OK,
                Json(json!({"proposal": format!("o:{id}"), "status": status, "existing": true})),
            ))
        }
        InsertOutcome::Full => Err(ApiError::ProposalsFull(format!(
            "открытых кандидатов в Rules — {}: дождитесь решения человека (WebUI «Кандидаты в \
             Rules») или отзовите своё (POST /proposals/{{id}}/withdraw)",
            pr::PROPOSALS_OPEN_MAX
        ))),
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(rename = "type")]
    ptype: Option<String>,
    status: Option<String>,
    author: Option<String>,
    limit: Option<usize>,
}

/// `GET /proposals?type=&status=&author=&limit=` → `{proposals}`.
pub async fn list(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    q: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let q = query(q)?;
    let ptype = parse_type(q.ptype.as_deref())?;
    let status = match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(s) => Some(ProposalStatus::parse(s).ok_or_else(|| {
            ApiError::BadRequest(
                "status: proposed | accepted | declined | withdrawn | stale | skipped".into(),
            )
        })?),
    };
    let author_kind = match q.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some("me" | "agent") => Some(ProposalAuthor::Agent),
        Some("model") => Some(ProposalAuthor::Model),
        Some(_) => return Err(ApiError::BadRequest("author: me | agent | model".into())),
    };
    let limit = q.limit.unwrap_or(LIST_LIMIT_DEFAULT);
    if !(1..=pr::LIST_MAX).contains(&limit) {
        return Err(ApiError::BadRequest(format!(
            "limit: от 1 до {}",
            pr::LIST_MAX
        )));
    }
    let (_, db) = user_db(&st, &p, &headers).await?;
    // ограниченный токен (M8.2 §1.2) — предложения пространств его области
    let spaces = super::scope::ScopeFilter::of(&p, &db).await?.ids();
    let items = pr::list_in(
        &db,
        ListFilter {
            ptype,
            status,
            author_kind,
            limit,
        },
        spaces,
    )
    .await?;
    let spaces = spaces_of(&db).await?;
    let mut cards: Vec<Value> = items
        .iter()
        .map(|x| proposal_json(&p, x, &spaces))
        .collect();
    mark_live(&db, &items, &mut cards).await?;
    mark_sources(&db, &items, &mut cards).await?;
    Ok(Json(json!({ "proposals": cards })))
}

/// `GET /proposals/counts` → `{rules, tidy, team, review}`.
pub async fn counts(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_, db) = user_db(&st, &p, &headers).await?;
    let spaces = super::scope::ScopeFilter::of(&p, &db).await?.ids();
    let c = pr::counts_in(&db, spaces).await?;
    Ok(Json(
        json!({"rules": c.rules, "tidy": c.tidy, "team": c.team, "review": c.review}),
    ))
}

/// Ссылки основания и источников с заголовками (записи журнала и заметки базы). Ссылки `basis`
/// задаёт агент, поэтому доступ — по принципалу (ревью r1, Important 2): токену заметки и записи
/// пространств, которых он не читает (Human), и скрытые записи (`hidden_entry`: отчёт) — как
/// несуществующие, `{ref, rev, live: false}` без пути, вида и заголовка.
async fn sources(p: &Principal, db: &zam_store::Db, x: &Proposal) -> Result<Vec<Value>, ApiError> {
    let spaces: std::collections::HashMap<Id, zam_store::Space> = zam_store::list_spaces(db)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let readable = |space: Id| {
        spaces
            .get(&space)
            .is_some_and(|s| super::scope::token_can_read(p, s))
    };
    let mut refs: Vec<(String, Option<i64>)> = x
        .targets
        .iter()
        .map(|t| (t.target.clone(), Some(t.rev)))
        .collect();
    for b in &x.basis {
        if !refs.iter().any(|(r, _)| r == b) {
            refs.push((b.clone(), None));
        }
    }
    let mut out = Vec::new();
    for (r, rev) in refs {
        let (letter, raw) = r.split_once(':').unwrap_or(("", ""));
        let id = raw.parse::<Id>().ok();
        let found = match (letter, id) {
            ("n", Some(id)) => match zam_store::get_node(db, id).await {
                Ok(n) if n.deleted_at.is_none() && readable(n.space_id) => {
                    Some((n.path, n.current_rev, "note".into(), n.space_id, json!({})))
                }
                Ok(_) | Err(zam_store::StoreError::NotFound) => None,
                Err(e) => return Err(e.into()),
            },
            (l, Some(id)) if zam_store::is_entry_ref_letter(l) => {
                match zam_store::get_entry(db, id).await {
                    Ok(e)
                        if e.deleted_at.is_none()
                            && readable(e.space_id)
                            && !super::scope::hidden_entry(p, &e) =>
                    {
                        let extra = json!({"insight_kind": e.data["kind"].as_str(),
                            "certainty": e.certainty.map(zam_store::Certainty::as_str),
                            "created_at": zam_store::time::fmt_ts(e.created_at)});
                        Some((
                            e.title,
                            e.rev,
                            e.kind.as_str().to_string(),
                            e.space_id,
                            extra,
                        ))
                    }
                    Ok(_) | Err(zam_store::StoreError::NotFound) => None,
                    Err(e) => return Err(e.into()),
                }
            }
            _ => None,
        };
        out.push(match found {
            Some((title, cur, kind, space, extra)) => {
                // пространство по-человечески (M7.7, решение 184): имя решения, Knowledge, Rules
                let (name, skind) = spaces.get(&space).map_or((Value::Null, Value::Null), |s| {
                    (json!(s.name), json!(s.kind.as_str()))
                });
                let mut v = json!({"ref": r, "rev": rev, "current_rev": cur, "kind": kind,
                       "title": title, "live": true, "space": space, "space_name": name,
                       "space_kind": skind});
                for (k, x) in extra.as_object().into_iter().flatten() {
                    v[k] = x.clone();
                }
                v
            }
            None => json!({"ref": r, "rev": rev, "live": false}),
        });
    }
    Ok(out)
}

/// Связанных записей у каждой записи карточки уборки — не больше.
const CARD_RELATED_MAX: usize = 5;
/// Первые строки текста записи в карточке уборки — не длиннее, символов.
const CARD_HEAD_CHARS: usize = 400;

/// Первые непустые строки текста (до [`CARD_HEAD_CHARS`] символов, обрезка — с «…»).
fn head_of(body: &str) -> String {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(4)
        .collect();
    let text = lines.join("\n");
    match text.char_indices().nth(CARD_HEAD_CHARS) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text,
    }
}

/// Факты записей карточки уборки (M7.7 §13.3, доработки владельца 1, 2, 8, 16): по ссылкам
/// предложения — живое состояние записи (пространство по имени и виду, вид, надёжность, статус,
/// ревизия, время записи и правки, первые строки, показы), ссылки на файлы с состоянием, временем
/// и причиной устарелости, связанные записи (явные связи и более поздние записи с теми же
/// файлами, до [`CARD_RELATED_MAX`]) — подсказки «Связать с…». Удалённая запись — `{ref, live:
/// false}`.
async fn record_facts(db: &zam_store::Db, user: Id, x: &Proposal) -> Result<Vec<Value>, ApiError> {
    use zam_core::TargetKind;
    let spaces: std::collections::HashMap<Id, zam_store::Space> = zam_store::list_spaces(db)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let place = |id: Id| {
        spaces.get(&id).map_or((Value::Null, Value::Null), |s| {
            (json!(s.name), json!(s.kind.as_str()))
        })
    };
    let ids: Vec<(String, Id)> = x
        .targets
        .iter()
        .filter_map(|t| {
            let id = t.target.split_once(':')?.1.parse().ok()?;
            Some((t.target.clone(), id))
        })
        .collect();
    let plain: Vec<Id> = ids.iter().map(|(_, id)| *id).collect();
    let usage = zam_store::usage_counts_many(db, TargetKind::Entry, &plain).await?;
    let files = zam_store::entry_file_refs(db, &plain).await?;
    let related = zam_store::tidy::related(db, user, &plain, CARD_RELATED_MAX).await?;
    let ts = zam_store::time::fmt_ts;
    let mut out = Vec::with_capacity(ids.len());
    for (r, id) in ids {
        let e = match zam_store::get_entry(db, id).await {
            Ok(e) if e.deleted_at.is_none() => e,
            Ok(_) | Err(zam_store::StoreError::NotFound) => {
                out.push(json!({"ref": r, "live": false}));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let (name, kind) = place(e.space_id);
        let u = usage.get(&id).cloned().unwrap_or_default();
        let rel: Vec<Value> = related
            .get(&id)
            .into_iter()
            .flatten()
            .map(|y| {
                let (n, k) = place(y.record.space);
                json!({"ref": y.record.target, "rev": y.record.rev, "title": y.record.title,
                       "kind": y.record.kind.as_str(), "insight_kind": y.record.insight_kind,
                       "certainty": y.record.certainty.map(zam_store::Certainty::as_str),
                       "status": y.record.status.map(zam_store::EntryStatus::as_str),
                       "space": y.record.space, "space_name": n, "space_kind": k,
                       "created_at": ts(y.record.created_at), "why": y.why})
            })
            .collect();
        out.push(json!({
            "ref": r, "live": true, "rev": e.rev, "space": e.space_id, "space_name": name,
            "space_kind": kind, "kind": e.kind.as_str(), "insight_kind": e.data["kind"].as_str(),
            "status": e.status.map(zam_store::EntryStatus::as_str),
            "certainty": e.certainty.map(zam_store::Certainty::as_str), "title": e.title,
            "head": head_of(&e.body), "created_at": ts(e.created_at),
            "updated_at": ts(e.updated_at),
            "usage": {"shown": u.shown, "opened": u.opened, "useful": u.useful,
                      "useless": u.useless},
            "files": files.get(&id).cloned().unwrap_or_default(),
            "related": rel,
        }));
    }
    Ok(out)
}

/// `GET /proposals/{id}` → карточка, `rules_tokens {now, after}`, `sources`.
pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (user, db) = user_db(&st, &p, &headers).await?;
    let x = load(&db, &raw).await?;
    in_token_scope(&p, &db, &x).await?;
    let spaces = spaces_of(&db).await?;
    let mut v = proposal_json(&p, &x, &spaces);
    if x.ptype == ProposalType::Team {
        v = super::team::proposal_card(&st, &x, v).await?;
    }
    if x.ptype == ProposalType::Rule {
        // оценка и пересечения — в цели предложения (M9.1, правила проекта §8.4); пространства
        // цели нет (решение удалено) — Rules, как у прошлых версий
        let target = match target_of(&spaces, &x) {
            Some(t) => t,
            None => RuleTarget::all(&db).await?,
        };
        // прирост — только у открытого: принятый уже в сумме своей заметкой
        let add = (x.status == ProposalStatus::Proposed).then(|| (x.path(), x.content()));
        let (now, after) = rules::rules_tokens(&db, &target, add).await?;
        v["rules_tokens"] = json!({"now": now, "after": after});
        mark_sources(&db, std::slice::from_ref(&x), std::slice::from_mut(&mut v)).await?;
        // правила, с которыми кандидат пересекается (M7.7 §13.3), — у открытого
        let overlap = if x.status == ProposalStatus::Proposed {
            rules::overlapping_rules(&st, &db, user, &target, x.path(), x.content()).await?
        } else {
            Vec::new()
        };
        let mut o = Value::from(
            overlap
                .iter()
                .map(|o| {
                    json!({"node": format!("n:{}", o.node), "path": o.path, "rev": o.rev,
                           "head": o.head, "reason": o.reason, "score": o.score})
                })
                .collect::<Vec<_>>(),
        );
        if agent_view::masks(&p) {
            agent_view::mask_value(&mut o);
        }
        v["overlap"] = o;
    } else {
        mark_live(&db, std::slice::from_ref(&x), std::slice::from_mut(&mut v)).await?;
        let mut f = Value::from(record_facts(&db, user, &x).await?);
        if agent_view::masks(&p) {
            agent_view::mask_value(&mut f);
        }
        v["record_facts"] = f;
    }
    let mut src = Value::from(sources(&p, &db, &x).await?);
    if agent_view::masks(&p) {
        agent_view::mask_value(&mut src);
    }
    v["sources"] = src;
    // «Объяснить» (M7.7 §13.4): режим, расход за сутки, сохранённое объяснение, последняя работа
    let mut ex = explain::state(&st, user, &db, &x).await?;
    if agent_view::masks(&p) {
        agent_view::mask_value(&mut ex);
    }
    v["explain"] = ex;
    Ok(Json(v))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AcceptBody {
    /// Кандидат в Rules: путь заметки.
    path: Option<String>,
    /// Кандидат в Rules: текст правила.
    content: Option<String>,
    /// Кандидат уборки: текст `merge` или `append`, поправленный человеком.
    text: Option<String>,
    /// Кандидат уборки «возможно устарело» с `append` или `confirm`: после операции ссылки на
    /// файлы записи подтверждаются (M7.7 §13.3).
    verify_refs: Option<bool>,
    /// Кандидат в Rules: дописать текст к заметке Rules `n:<id>`, а не создавать новую.
    append_to: Option<String>,
    /// Кандидат в Rules: цель принятия (M9.1, правила проекта §8.5) — `all` | `project`; нет —
    /// цель предложения.
    scope: Option<RuleScope>,
    /// Кандидат в Rules: решение цели `project` (GUID своего решения); нет — решение предложения.
    solution: Option<String>,
    /// Team: файлы без проверяемого текста, которые владелец подтвердил явно.
    #[serde(default)]
    ack_unverified: Vec<String>,
}

/// Цель принятия кандидата `x` (M9.1, правила проекта §8.5): полей нет — цель предложения;
/// `scope: all` — Rules; `scope: project` (или одно `solution`) — решение `solution` (своё; чужое —
/// 422, нет — 404) или, без него, решение предложения (у предложения `all` — 400).
async fn accept_target(
    st: &AppState,
    db: &zam_store::Db,
    x: &Proposal,
    scope: Option<RuleScope>,
    solution: Option<&str>,
) -> Result<RuleTarget, ApiError> {
    let own = match RuleTarget::of_space(db, x.space_id).await {
        Ok(t) => Some(t),
        Err(zam_store::StoreError::NotFound) => None,
        Err(e) => return Err(e.into()),
    };
    let need_guid = || ApiError::BadRequest("solution: укажите GUID своего решения".into());
    match (scope, solution.map(str::trim).filter(|s| !s.is_empty())) {
        (None, None) => match own {
            Some(t) => Ok(t),
            None => Ok(RuleTarget::all(db).await?),
        },
        (Some(RuleScope::All), None) => Ok(RuleTarget::all(db).await?),
        (Some(RuleScope::All), Some(_)) => Err(ApiError::BadRequest(
            "solution — только у scope: project".into(),
        )),
        (Some(RuleScope::Project) | None, Some(g)) => {
            let guid: SolutionGuid = g.parse().map_err(|_| need_guid())?;
            Ok(RuleTarget::project(st, db, &guid).await?)
        }
        (Some(RuleScope::Project), None) => match own {
            Some(t) if t.scope == RuleScope::Project => Ok(t),
            _ => Err(need_guid()),
        },
    }
}

/// Тело или пусто (`{}` по умолчанию).
fn body_or_default<T: Default + serde::de::DeserializeOwned>(
    body: Result<Bytes, BytesRejection>,
) -> Result<T, ApiError> {
    match &body {
        Ok(b) if b.iter().all(u8::is_ascii_whitespace) => Ok(T::default()),
        _ => json_body(body),
    }
}

/// Путь занят к моменту принятия — 409 с подсказкой передать другой `path` (адрес — цели).
fn path_taken(e: RuleError) -> ApiError {
    match e {
        RuleError::PathTaken {
            path,
            address,
            node,
        } => {
            let mut extra = serde_json::Map::new();
            extra.insert("code".into(), json!("path_taken"));
            extra.insert("path".into(), json!(path));
            extra.insert("node".into(), json!(format!("n:{node}")));
            ApiError::Conflict {
                detail: format!(
                    "путь {address} уже занят заметкой n:{node} — передайте другой path \
                     (POST /proposals/{{id}}/accept {{path, content}}) или дополните ту заметку"
                ),
                extra,
            }
        }
        e => e.into(),
    }
}

/// `POST /proposals/{id}/accept {path?, content?}` → `{proposal, note}`.
pub async fn accept(
    State(st): State<AppState>,
    client: Client,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    if !p.is_human() {
        return Err(ApiError::Denied(HUMAN_ONLY_DETAIL.into()));
    }
    let b: AcceptBody = body_or_default(body)?;
    let (user, db) = user_db(&st, &p, &headers).await?;
    let _one = DECIDING.lock().await;
    let x = load(&db, &raw).await?;
    if x.status != ProposalStatus::Proposed {
        return Err(not_open(&x));
    }
    if x.ptype == ProposalType::Team {
        if b.content.is_some()
            || b.text.is_some()
            || b.verify_refs.is_some()
            || b.append_to.is_some()
            || b.scope.is_some()
            || b.solution.is_some()
        {
            return Err(ApiError::BadRequest(
                "у предложения team — только path и ack_unverified".into(),
            ));
        }
        return super::team::accept_loaded(&st, &p, &headers, &db, x, b.path, b.ack_unverified)
            .await;
    }
    if x.ptype == ProposalType::Tidy {
        if b.path.is_some()
            || b.content.is_some()
            || b.append_to.is_some()
            || b.scope.is_some()
            || b.solution.is_some()
            || !b.ack_unverified.is_empty()
        {
            return Err(ApiError::BadRequest(
                "path, content, append_to, scope и solution — у кандидата в Rules; у уборки — \
                 text (merge, append) и verify_refs"
                    .into(),
            ));
        }
        let verify = b.verify_refs == Some(true);
        return accept_tidy(&st, client, &p, &headers, user, &db, x, b.text, verify).await;
    }
    if b.text.is_some() || b.verify_refs.is_some() || !b.ack_unverified.is_empty() {
        return Err(ApiError::BadRequest(
            "text и verify_refs — у кандидата уборки; у кандидата в Rules — path, content и \
             append_to"
                .into(),
        ));
    }
    // цель принятия (M9.1, правила проекта §8.5): по умолчанию — цель предложения
    let target = accept_target(&st, &db, &x, b.scope, b.solution.as_deref()).await?;
    if let Some(to) = b.append_to.as_deref() {
        if b.path.is_some() {
            return Err(ApiError::BadRequest(
                "append_to — дописать к заметке Rules: path не нужен".into(),
            ));
        }
        return accept_rule_append(
            &st, client, &p, &headers, user, &db, x, &target, to, b.content,
        )
        .await;
    }
    let raw = b.path.as_deref().unwrap_or(x.path());
    let path = rules::rule_path(raw, target.scope)?;
    if let (Some(g), Some(want)) = (rules::path_guid(raw), target.guid())
        && g != want.as_str()
    {
        return Err(ApiError::BadRequest(format!(
            "path: решение пути {g} — не решение цели {want}"
        )));
    }
    let content = b
        .content
        .unwrap_or_else(|| x.content().to_string())
        .trim()
        .to_string();
    if content.is_empty() {
        return Err(ApiError::Unprocessable(
            "content: пустой текст правила".into(),
        ));
    }
    // текст с маской секрета принять нельзя (решение 59): заглушка заменила бы значение
    if check_mask_literal(&content).is_err() {
        return Err(ApiError::Unprocessable(MASK_LITERAL_REASON.into()));
    }
    rules::check_free(&db, &target, &path)
        .await
        .map_err(path_taken)?;
    // заметка — тем же кодом, что заметка WebUI, в пространстве цели: Rules или своё решение
    let space_raw = match target.guid() {
        Some(g) => g.to_string(),
        None => "rules".to_string(),
    };
    let sc = space_scope(&st, &p, &headers, &space_raw, Mode::Write).await?;
    let note = NoteReq {
        path: target.node_path(&path),
        content,
        l0: None,
        message: Some(rules::origin_message(&x)),
        key: None,
    };
    let (node, _, note_json) = match create_note_in(&st, &p, &headers, &sc, note).await {
        Ok(r) => r,
        // путь заняли между проверкой и записью
        Err(e @ ApiError::Conflict { .. }) => {
            return Err(match rules::check_free(&db, &target, &path).await {
                Err(taken @ RuleError::PathTaken { .. }) => path_taken(taken),
                _ => e,
            });
        }
        Err(e) => return Err(e),
    };
    let result = format!("n:{}", node.id);
    let d = Decision {
        to: DecisionKind::Accepted,
        by: p.actor(),
        note: None,
        result_ref: Some(result.clone()),
        verified: false,
        // смена цели при принятии — пространство предложения становится пространством цели
        space: (target.space != x.space_id).then_some(target.space),
    };
    let x = match pr::decide(&db, x.id, d).await? {
        Decided::Done(x) => x,
        Decided::NotOpen(x) => return Err(not_open(&x)),
    };
    st.system
        .audit(
            &p.actor(),
            Some(user),
            "proposal.accept",
            Some(&format!("o:{}", x.id)),
            Some(&client.ip.to_string()),
            json!({"id": format!("o:{}", x.id), "type": x.ptype.as_str(), "result": result}),
        )
        .await?;
    Ok(Json(
        json!({"proposal": card(&p, &db, &x).await?, "note": note_json}),
    ))
}

/// «Дописать в «<правило>»» кандидата в Rules `x` (M7.7 §13.3, доработка 14): текст кандидата
/// (или поправленный `content`) дописывается к действующему правилу `to` (`n:<id>`) цели
/// `target` (Rules или `rules/` своего решения, M9.1 §8.5) тем же кодом, что правка заметки в
/// WebUI (`PUT /nodes/{id}` с текущей ревизией), от имени человека с сообщением ревизии «из
/// предложения o:<id> (…)»; предложение `accepted` (в пространстве цели), `result_ref` —
/// заметка, заметка решения — «дописано в <адрес>». Не правило цели — 422; маска секрета — 422.
#[allow(clippy::too_many_arguments)]
async fn accept_rule_append(
    st: &AppState,
    client: Client,
    p: &Principal,
    headers: &HeaderMap,
    user: Id,
    db: &zam_store::Db,
    x: Proposal,
    target: &RuleTarget,
    to: &str,
    content: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let raw = to.trim();
    let id: Id = raw
        .strip_prefix("n:")
        .unwrap_or(raw)
        .parse()
        .map_err(|_| ApiError::BadRequest("append_to: n:<id> заметки Rules".into()))?;
    // правило цели: живая заметка её пространства, у правил проекта — под `rules/`
    let in_target = |n: &zam_store::Node| {
        n.deleted_at.is_none()
            && n.space_id == target.space
            && n.kind == zam_store::NodeKind::Note
            && (target.scope == RuleScope::All
                || zam_core::space::project_rule_rel(&n.path).is_some())
    };
    let node = match zam_store::get_node(db, id).await {
        Ok(n) if in_target(&n) => n,
        Ok(_) | Err(zam_store::StoreError::NotFound) => {
            return Err(ApiError::Unprocessable(
                "append_to: такого правила нет в выбранной цели — выберите действующее правило"
                    .into(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let add = content
        .unwrap_or_else(|| x.content().to_string())
        .trim()
        .to_string();
    if add.is_empty() {
        return Err(ApiError::Unprocessable(
            "content: пустой текст правила".into(),
        ));
    }
    if check_mask_literal(&add).is_err() {
        return Err(ApiError::Unprocessable(MASK_LITERAL_REASON.into()));
    }
    let (_, text) = zam_store::node_content(db, node.id, Some(node.current_rev)).await?;
    let body = json!({
        "content": format!("{}\n\n{add}\n", text.trim_end()),
        "message": rules::origin_message(&x),
    });
    let Json(note_json) = super::nodes::write::replace(
        State(st.clone()),
        p.clone(),
        op_headers(headers, node.current_rev),
        Path(node.id.to_string()),
        op_body(body),
    )
    .await?;
    let result = format!("n:{}", node.id);
    let d = Decision {
        to: DecisionKind::Accepted,
        by: p.actor(),
        note: Some(format!(
            "дописано в {}",
            target.address(target.rule_rel(&node.path))
        )),
        result_ref: Some(result.clone()),
        verified: false,
        space: (target.space != x.space_id).then_some(target.space),
    };
    let x = match pr::decide(db, x.id, d).await? {
        Decided::Done(x) => x,
        Decided::NotOpen(x) => return Err(not_open(&x)),
    };
    st.system
        .audit(
            &p.actor(),
            Some(user),
            "proposal.accept",
            Some(&format!("o:{}", x.id)),
            Some(&client.ip.to_string()),
            json!({"id": format!("o:{}", x.id), "type": x.ptype.as_str(), "result": result,
                   "append": true}),
        )
        .await?;
    Ok(Json(
        json!({"proposal": card(p, db, &x).await?, "note": note_json}),
    ))
}

/// Ссылки на файлы записей предложения `x` — «запись верна» (M7.7 §13.3): ссылки `stale` каждой
/// записи кандидата снова `ok` ([`zam_store::entry_refs_verified`]); сколько подтверждено.
async fn verify_refs_of(db: &zam_store::Db, x: &Proposal) -> Result<u32, ApiError> {
    let now = zam_store::time::now();
    let mut n = 0;
    for t in &x.targets {
        if let Some(id) = t.target.split_once(':').and_then(|(_, id)| id.parse().ok()) {
            n += zam_store::entry_refs_verified(db, id, now).await?;
        }
    }
    Ok(n)
}

/// Кандидат уборки «возможно устарело» (подтверждение ссылок — только у него).
fn is_stale_candidate(x: &Proposal) -> bool {
    x.ptype == ProposalType::Tidy
        && x.payload["candidate"].as_str() == Some(zam_store::tidy::CandidateType::Stale.as_str())
}

/// 409 «цель изменилась после предложения» (`code: stale`; кандидат вернётся следующей ночью).
fn stale_conflict(x: &Proposal) -> ApiError {
    let mut extra = serde_json::Map::new();
    extra.insert("code".into(), json!("stale"));
    extra.insert("status".into(), json!(x.status.as_str()));
    ApiError::Conflict {
        detail: format!(
            "предложение o:{}: запись изменилась после предложения (ревизия не та) — оно \
             устарело, кандидат вернётся следующей ночью с новыми ревизиями",
            x.id
        ),
        extra,
    }
}

/// Устаревшая ревизия записи у операции (409 хранилища с `rev`).
fn is_stale_rev(e: &ApiError) -> bool {
    matches!(e, ApiError::Conflict { extra, .. } if extra.contains_key("rev"))
}

/// Заголовки вызова операции от имени человека: заголовки запроса «Применить» (пользователь
/// запроса), `If-Match` — ревизия записи из предложения, без `Idempotency-Key`.
fn op_headers(headers: &HeaderMap, rev: i64) -> HeaderMap {
    let mut h = headers.clone();
    h.remove("idempotency-key");
    if let Ok(v) = axum::http::HeaderValue::from_str(&rev.to_string()) {
        h.insert(axum::http::header::IF_MATCH, v);
    }
    h
}

/// Тело JSON вызова операции.
fn op_body(v: Value) -> Result<Bytes, BytesRejection> {
    Ok(Bytes::from(v.to_string()))
}

/// Id записи по ссылке `i:<id>` / `t:<id>`.
fn ref_id(r: &str) -> Result<String, ApiError> {
    r.split_once(':')
        .map(|(_, id)| id.to_string())
        .ok_or_else(|| ApiError::Internal(format!("предложение уборки: ссылка «{r}»")))
}

/// Ранг достоверности для «меньшей из двух»: `hypothesis` < `theorem` < `axiom`.
fn certainty_rank(c: zam_store::Certainty) -> u8 {
    match c {
        zam_store::Certainty::Hypothesis => 0,
        zam_store::Certainty::Theorem => 1,
        zam_store::Certainty::Axiom => 2,
    }
}

/// Достоверность замещающей записи `merge` (§8.7 п. 3): меньшая из `keep` и `drop` (запись без
/// статуса в минимуме не участвует; обе без статуса — без статуса), но не выше `theorem`, если
/// человек не правил текст.
pub fn merged_certainty(
    keep: Option<zam_store::Certainty>,
    drop: Option<zam_store::Certainty>,
    edited: bool,
) -> Option<zam_store::Certainty> {
    let min = [keep, drop]
        .into_iter()
        .flatten()
        .min_by_key(|c| certainty_rank(*c))?;
    if !edited && min == zam_store::Certainty::Axiom {
        return Some(zam_store::Certainty::Theorem);
    }
    Some(min)
}

/// Контекст операции уборки от имени человека.
struct OpCtx<'a> {
    st: &'a AppState,
    client: Client,
    p: &'a Principal,
    headers: &'a HeaderMap,
    /// «из предложения o:<id> (model:<имя> | сессия <id>)».
    message: String,
}

impl OpCtx<'_> {
    /// Причина ревизии записи: `reason` и происхождение (у записей журнала сообщение ревизии —
    /// её причина), не длиннее `REASON_MAX_CHARS` (обрезается `reason`).
    fn reason(&self, reason: &str) -> String {
        let tail = format!(" — {}", self.message);
        let room = zam_store::REASON_MAX_CHARS.saturating_sub(tail.chars().count());
        let head: String = reason.trim().chars().take(room).collect();
        if head.is_empty() {
            self.message.clone()
        } else {
            format!("{head}{tail}")
        }
    }

    /// Отзыв записи `target` ревизии `rev` с причиной `reason` и происхождением (как `POST
    /// /entries/{id}/retract`).
    async fn retract(&self, target: &str, rev: i64, reason: &str) -> Result<(), ApiError> {
        super::insights::retract(
            State(self.st.clone()),
            self.p.clone(),
            op_headers(self.headers, rev),
            self.client,
            Path(ref_id(target)?),
            op_body(json!({"reason": self.reason(reason), "message": self.message})),
        )
        .await
        .map(|_| ())
    }

    /// Правка записи `target` ревизии `rev` (как `PATCH /entries/{id}`): поля `fields`, причина
    /// ревизии `reason` с происхождением.
    async fn patch(
        &self,
        target: &str,
        rev: i64,
        reason: &str,
        mut fields: Value,
    ) -> Result<(), ApiError> {
        fields["message"] = json!(self.message);
        fields["reason"] = json!(self.reason(reason));
        super::entries::patch(
            State(self.st.clone()),
            self.p.clone(),
            op_headers(self.headers, rev),
            self.client,
            None,
            Path(ref_id(target)?),
            op_body(fields),
        )
        .await
        .map(|_| ())
    }
}

/// «Применить» кандидата уборки `x` (§8.7 п. 3; только сессия WebUI — проверено вызывающим):
/// сверка ревизий **всех** записей до первой операции (не та — `stale`, 409), операция тем же
/// кодом, что у человека в WebUI, от его имени с сообщением ревизии «из предложения o:<id> (…)»;
/// предложение `accepted` с `result_ref`, аудит `proposal.accept`. `text` — правка человеком
/// текста `merge` или `append`; `verify` — у `append` и `confirm` устаревшей записи после
/// операции ссылки на файлы записи подтверждаются (M7.7 §13.3). Удаления нет.
#[allow(clippy::too_many_arguments)]
async fn accept_tidy(
    st: &AppState,
    client: Client,
    p: &Principal,
    headers: &HeaderMap,
    user: Id,
    db: &zam_store::Db,
    x: Proposal,
    text: Option<String>,
    verify: bool,
) -> Result<Json<Value>, ApiError> {
    use zam_store::tidy::Op;
    let refs: Vec<(String, i64)> = x
        .targets
        .iter()
        .map(|t| (t.target.clone(), t.rev))
        .collect();
    let live = zam_store::works::live_refs(db, &refs).await?;
    let mark_stale = async |x: &Proposal| -> Result<ApiError, ApiError> {
        let d = Decision {
            to: DecisionKind::Stale,
            by: p.actor(),
            note: Some("цель изменилась после предложения".into()),
            result_ref: None,
            verified: false,
            space: None,
        };
        Ok(match pr::decide(db, x.id, d).await? {
            Decided::Done(x) | Decided::NotOpen(x) => stale_conflict(&x),
        })
    };
    if refs.is_empty() || refs.iter().any(|r| !live.contains(r)) {
        return Err(mark_stale(&x).await?);
    }
    let op = &x.payload["op"];
    let rev_of = |r: &str| refs.iter().find(|(t, _)| t == r).map(|(_, rev)| *rev);
    let field = |k: &str| op[k].as_str().unwrap_or("").to_string();
    let kind = Op::parse(op["op"].as_str().unwrap_or(""))
        .ok_or_else(|| ApiError::Internal(format!("предложение o:{}: операции нет", x.id)))?;
    if verify && !(is_stale_candidate(&x) && matches!(kind, Op::Append | Op::Confirm)) {
        return Err(ApiError::BadRequest(
            "verify_refs — у предложения «возможно устарело» с append или confirm (ссылки на \
             файлы подтверждаются вместе с операцией); «Запись верна» без операции — POST \
             /proposals/{id}/decline {verify_refs: true}"
                .into(),
        ));
    }
    let text = text.map(|t| t.trim().to_string());
    if text.is_some() && !matches!(kind, Op::Merge | Op::Append | Op::Compact) {
        return Err(ApiError::BadRequest(
            "text — правка текста у merge, append или compact".into(),
        ));
    }
    if let Some(t) = &text {
        if t.is_empty() {
            return Err(ApiError::Unprocessable("text: пустой текст".into()));
        }
        if check_mask_literal(t).is_err() {
            return Err(ApiError::Unprocessable(MASK_LITERAL_REASON.into()));
        }
    }
    crate::works::tidy::check_retention(db, op, text.as_deref())
        .await
        .map_err(|e| ApiError::Unprocessable(e.reason))?;
    // довод исполнителя — причина отзыва, пересмотра и правки (с происхождением)
    let reason = x.reason.clone().unwrap_or_default();
    let o = OpCtx {
        st,
        client,
        p,
        headers,
        message: rules::origin_message(&x),
    };
    let target = field("target");
    let mut warnings: Vec<String> = Vec::new();
    let done: Result<String, ApiError> = async {
        let rev = |r: &str| {
            rev_of(r).ok_or_else(|| {
                ApiError::Internal(format!("предложение o:{}: {r} — не запись кандидата", x.id))
            })
        };
        Ok(match kind {
            Op::Merge => {
                let (keep, drop) = (field("keep"), field("drop"));
                let proposed = op["text"].as_str().map(str::to_string);
                let edited = text
                    .as_deref()
                    .is_some_and(|t| proposed.as_deref().map(str::trim) != Some(t));
                match text.clone().or(proposed) {
                    None => {
                        o.retract(&drop, rev(&drop)?, &format!("дубль {keep}")).await?;
                        drop
                    }
                    Some(body) => {
                        let k = zam_store::get_entry(db, ref_id(&keep)?.parse().map_err(|_| {
                            ApiError::Internal(format!("предложение o:{}: {keep}", x.id))
                        })?)
                        .await?;
                        let d = zam_store::get_entry(db, ref_id(&drop)?.parse().map_err(|_| {
                            ApiError::Internal(format!("предложение o:{}: {drop}", x.id))
                        })?)
                        .await?;
                        // Validate the union as a whole via supersede. Exceeding the
                        // limit must leave both originals active, never truncate it.
                        let mut triggers = Vec::new();
                        for id in [k.id, d.id] {
                            for t in zam_store::entry_triggers(db, id).await? {
                                let value = json!({"type": t.kind, "pattern": t.pattern, "tools": t.tools});
                                if !triggers.contains(&value) {
                                    triggers.push(value);
                                }
                            }
                        }
                        let mut req = json!({
                            "title": k.title, "body": body, "data": k.data, "tags": k.tags,
                            "area": k.area, "triggers": triggers, "message": o.message,
                        });
                        if let Some(c) = merged_certainty(k.certainty, d.certainty, edited) {
                            req["certainty"] = json!(c.as_str());
                        }
                        let (_, Json(resp)) = super::insights::supersede(
                            State(st.clone()),
                            p.clone(),
                            op_headers(headers, rev(&keep)?),
                            client,
                            Path(ref_id(&keep)?),
                            op_body(req),
                        )
                        .await?;
                        let new = format!("i:{}", resp["entry"]["id"].as_str().unwrap_or(""));
                        // замещение прошло: отказ отзыва `drop` — предупреждение, а не откат
                        if let Err(e) = o.retract(&drop, rev(&drop)?, &format!("дубль {new}")).await
                        {
                            tracing::warn!(proposal = %x.id, error = %e, "уборка: drop не отозван после замещения keep");
                            warnings.push(format!("{drop} не отозван: {e}"));
                        }
                        new
                    }
                }
            }
            Op::Retract => {
                o.retract(&target, rev(&target)?, &reason).await?;
                target
            }
            Op::Revisit => {
                o.patch(&target, rev(&target)?, &reason, json!({"status": "revisit"}))
                    .await?;
                target
            }
            Op::Triggers => {
                let fields = json!({"triggers": op["triggers"]});
                o.patch(&target, rev(&target)?, &reason, fields).await?;
                target
            }
            Op::Compact => {
                let body = text.clone().unwrap_or_else(|| field("text"));
                o.patch(&target, rev(&target)?, &reason, json!({"body": body})).await?;
                target
            }
            Op::Append => {
                let body = text.clone().unwrap_or_else(|| field("text"));
                let fields = json!({"append_body": body});
                o.patch(&target, rev(&target)?, &reason, fields).await?;
                target
            }
            Op::Confirm => {
                let ev = field("evidence");
                let id_of = |r: &str| -> Result<Id, ApiError> {
                    ref_id(r)?.parse().map_err(|_| {
                        ApiError::Internal(format!("предложение o:{}: ссылка {r}", x.id))
                    })
                };
                let t = zam_store::get_entry(db, id_of(&target)?).await?;
                let gone = || {
                    ApiError::Unprocessable(format!(
                        "доказательство {ev} больше не действует или не theorem/axiom — \
                         гипотезу им не подтвердить; отклоните предложение"
                    ))
                };
                let e = match zam_store::get_entry(db, id_of(&ev)?).await {
                    Ok(e) => e,
                    Err(zam_store::StoreError::NotFound) => return Err(gone()),
                    Err(e) => return Err(e.into()),
                };
                let live = e.deleted_at.is_none()
                    && matches!(
                        e.status,
                        Some(zam_store::EntryStatus::Active | zam_store::EntryStatus::Revisit)
                    );
                let strong = matches!(
                    e.certainty,
                    Some(zam_store::Certainty::Theorem | zam_store::Certainty::Axiom)
                );
                if !live || !strong {
                    return Err(gone());
                }
                let mut data = t.data.clone();
                data["evidence"] = json!({
                    "checked": format!("гипотеза «{}» против более поздней записи {ev} «{}»",
                                       t.title, e.title),
                    "method": format!("сверка с записью {ev} ({}; {})",
                                      e.certainty.map_or("", zam_store::Certainty::as_str),
                                      o.message),
                    "result": reason.trim(),
                });
                o.patch(
                    &target,
                    rev(&target)?,
                    &reason,
                    json!({"certainty": "theorem", "data": data}),
                )
                .await?;
                target
            }
            Op::Term if !target.is_empty() => {
                let t = zam_store::get_entry(db, ref_id(&target)?.parse().map_err(|_| {
                    ApiError::Internal(format!("предложение o:{}: {target}", x.id))
                })?)
                .await?;
                let mut data = t.data.clone();
                let mut aliases: Vec<Value> = data["aliases"].as_array().cloned().unwrap_or_default();
                for a in op["aliases"].as_array().into_iter().flatten() {
                    if !aliases.contains(a) {
                        aliases.push(a.clone());
                    }
                }
                data["aliases"] = Value::from(aliases);
                o.patch(&target, rev(&target)?, &reason, json!({"data": data}))
                    .await?;
                target
            }
            Op::Term => {
                let body = json!({
                    "kind": "term", "title": op["title"],
                    "data": {"definition": op["definition"], "aliases": op["aliases"]},
                    "message": o.message,
                });
                let mut h = headers.clone();
                h.remove("idempotency-key");
                let (_, Json(resp)) = super::insights::create(
                    st,
                    p,
                    &h,
                    &client,
                    &x.space_id.to_string(),
                    body,
                )
                .await?;
                format!("t:{}", resp["id"].as_str().unwrap_or(""))
            }
            Op::Keep => return Err(not_open(&x)),
        })
    }
    .await;
    let result = match done {
        Ok(r) => r,
        // запись изменили между сверкой и операцией
        Err(e) if is_stale_rev(&e) => return Err(mark_stale(&x).await?),
        Err(e) => return Err(e),
    };
    let d = Decision {
        to: DecisionKind::Accepted,
        by: p.actor(),
        note: None,
        result_ref: Some(result.clone()),
        verified: false,
        space: None,
    };
    let x = match pr::decide(db, x.id, d).await? {
        Decided::Done(x) => x,
        Decided::NotOpen(x) => return Err(not_open(&x)),
    };
    let verified = if verify {
        Some(verify_refs_of(db, &x).await?)
    } else {
        None
    };
    let mut audit =
        json!({"id": format!("o:{}", x.id), "type": x.ptype.as_str(), "result": result});
    if let Some(n) = verified {
        audit["verified"] = json!(n);
    }
    st.system
        .audit(
            &p.actor(),
            Some(user),
            "proposal.accept",
            Some(&format!("o:{}", x.id)),
            Some(&client.ip.to_string()),
            audit,
        )
        .await?;
    let mut out = json!({"proposal": card(p, db, &x).await?, "result": result});
    if !warnings.is_empty() {
        out["warnings"] = json!(warnings);
    }
    if let Some(n) = verified {
        out["verified"] = json!(n);
    }
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DeclineBody {
    note: Option<String>,
    /// «Запись верна» (уборка «возможно устарело»): ссылки на файлы записей кандидата
    /// подтверждаются (M7.7 §13.3).
    verify_refs: Option<bool>,
}

/// Заметка решения — не длиннее.
const NOTE_MAX_CHARS: usize = 2000;

/// Заметка решения «Запись верна» (M7.7 §13.3): отказ с подтверждением ссылок на файлы.
pub const VERIFIED_NOTE: &str = "запись верна — ссылки на файлы подтверждены";

/// `POST /proposals/{id}/decline {note?, verify_refs?}` → карточка (с `verify_refs` — ещё
/// `verified: N`).
pub async fn decline(
    State(st): State<AppState>,
    client: Client,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    if !p.is_human() {
        return Err(ApiError::Denied(HUMAN_ONLY_DETAIL.into()));
    }
    let b: DeclineBody = body_or_default(body)?;
    let verify = b.verify_refs == Some(true);
    let note = b
        .note
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    if note
        .as_ref()
        .is_some_and(|n| n.chars().count() > NOTE_MAX_CHARS)
    {
        return Err(ApiError::BadRequest(format!(
            "note: не длиннее {NOTE_MAX_CHARS} символов"
        )));
    }
    let (user, db) = user_db(&st, &p, &headers).await?;
    let _one = DECIDING.lock().await;
    let x = load(&db, &raw).await?;
    if verify && !is_stale_candidate(&x) {
        return Err(ApiError::BadRequest(
            "verify_refs — «Запись верна» у предложения уборки «возможно устарело»".into(),
        ));
    }
    // «Запись верна»: в заметке решения — что ссылки подтверждены
    let note = match (verify, note) {
        (true, Some(n)) => Some(format!("{n} ({VERIFIED_NOTE})")),
        (true, None) => Some(VERIFIED_NOTE.to_string()),
        (false, n) => n,
    };
    let d = Decision {
        to: DecisionKind::Declined,
        by: p.actor(),
        note,
        result_ref: None,
        verified: verify,
        space: None,
    };
    let x = match pr::decide(&db, x.id, d).await? {
        Decided::Done(x) => x,
        Decided::NotOpen(x) => return Err(not_open(&x)),
    };
    let verified = if verify {
        Some(verify_refs_of(&db, &x).await?)
    } else {
        None
    };
    let mut audit = json!({"id": format!("o:{}", x.id), "type": x.ptype.as_str()});
    if let Some(n) = verified {
        audit["verified"] = json!(n);
    }
    st.system
        .audit(
            &p.actor(),
            Some(user),
            "proposal.decline",
            Some(&format!("o:{}", x.id)),
            Some(&client.ip.to_string()),
            audit,
        )
        .await?;
    let mut v = card(&p, &db, &x).await?;
    if let Some(n) = verified {
        v["verified"] = json!(n);
    }
    Ok(Json(v))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ExplainBody {
    /// Кнопки карточки (подписи и последствия WebUI, решение 185): их и разбирает объяснение.
    #[serde(default)]
    buttons: Vec<explain::Button>,
    /// «Объяснить заново»: новое обращение и при сохранённом объяснении.
    #[serde(default)]
    again: bool,
}

/// `detail` ответа 403 на «Объяснить» токену и администратору от имени другого пользователя.
pub const EXPLAIN_OWN_DETAIL: &str = "«Объяснить» — только человек в своей сессии WebUI: \
     объяснение тратит токены модели или агента пользователя";

/// Сколько «Отмена» ждёт, пока запуск модели закроет работу объяснения.
const EXPLAIN_CANCEL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Постановки объяснений — по одной: предел суток и «одна работа на предложение» сверяются и
/// ставятся без гонки двух нажатий.
static EXPLAINING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// База пользователя «Объяснить»: только человек и только за себя — у администратора свой
/// пользователь, `X-Zam-User` другого — 403 (объяснение тратит токены пользователя, M7.7 §13.4).
async fn own_db(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<(Id, zam_store::Db), ApiError> {
    if !p.is_human() {
        return Err(ApiError::Denied(EXPLAIN_OWN_DETAIL.into()));
    }
    let (user, db) = user_db(st, p, headers).await?;
    if user != p.bound_user().unwrap_or(st.admin_id) {
        return Err(ApiError::Denied(EXPLAIN_OWN_DETAIL.into()));
    }
    Ok((user, db))
}

/// Ответ «Объяснить»: `{explain, cached}`.
async fn explained(
    st: &AppState,
    user: Id,
    db: &zam_store::Db,
    raw: &str,
    cached: bool,
) -> Result<Value, ApiError> {
    let x = load(db, raw).await?;
    Ok(json!({"explain": explain::state(st, user, db, &x).await?, "cached": cached}))
}

/// `POST /proposals/{id}/explain {buttons?, again?}` (M7.7 §13.4) → `{explain, cached}`: 200 —
/// сохранённое объяснение без обращения (`cached: true`) или итог модели (сервер ждёт её ответа:
/// срок обращения и «Отмена» — [`explain_cancel`]); 202 — работа агенту в очередь. Отказы: токену
/// и администратору от имени другого — 403; предложение решено — 409 `not_open`, запись изменилась
/// — 409 `stale`; режим вида `explain` — `off` — 409 `explain_off` с `reason`; объяснение уже
/// готовится — 409 `explain_running`; предел `[works] explain_daily` за сутки UTC — 409
/// `explain_limit`; сервер останавливается — 503.
pub async fn explain_post(
    State(st): State<AppState>,
    client: Client,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    use zam_store::works::{self as wstore, NewWork, Origin, WorkKind, WorkMode};
    let b: ExplainBody = body_or_default(body)?;
    let buttons = explain::check_buttons(b.buttons).map_err(ApiError::BadRequest)?;
    let (user, db) = own_db(&st, &p, &headers).await?;
    let x = load(&db, &raw).await?;
    if !b.again && !x.payload["explanation"].is_null() {
        return Ok((
            StatusCode::OK,
            Json(explained(&st, user, &db, &raw, true).await?),
        ));
    }
    if x.status != ProposalStatus::Proposed {
        return Err(not_open(&x));
    }
    if x.ptype == ProposalType::Tidy {
        let refs: Vec<(String, i64)> = x
            .targets
            .iter()
            .map(|t| (t.target.clone(), t.rev))
            .collect();
        let live = zam_store::works::live_refs(&db, &refs).await?;
        if refs.iter().any(|r| !live.contains(r)) {
            return Err(stale_conflict(&x));
        }
    }
    let works = crate::works::settings::load(&st.system, user).await?;
    let cfg = st.works();
    let (mode, why) = explain::mode(&works, &cfg);
    if mode == WorksMode::Off {
        return Err(ApiError::conflict_code(
            "explain_off",
            format!(
                "«Объяснить» выключено ({}): во «Внутренних работах» выберите исполнителя — \
                 модель или агента (модель задачи — на вкладке «Локальные модели»)",
                why.unwrap_or("режим off")
            ),
            &[("reason", json!(why))],
        ));
    }
    let target = format!("o:{}", x.id);
    let running = || {
        ApiError::conflict_code(
            "explain_running",
            format!("объяснение предложения {target} уже готовится — дождитесь его"),
            &[],
        )
    };
    let w = {
        let _one = EXPLAINING.lock().await;
        if wstore::explain_of(&db, &target)
            .await?
            .is_some_and(|w| w.state.is_open())
        {
            return Err(running());
        }
        let used = explain::used_today(&db).await?;
        if used >= cfg.explain_daily {
            return Err(ApiError::conflict_code(
                "explain_limit",
                format!(
                    "объяснений за сутки (UTC) — не больше {}: предел администратора",
                    cfg.explain_daily
                ),
                &[("limit", json!(cfg.explain_daily))],
            ));
        }
        let item = explain::item(&st, &db, user, &x, &buttons).await?;
        wstore::enqueue(
            &db,
            NewWork {
                kind: WorkKind::Explain,
                space: x.space_id,
                mode: if mode == WorksMode::Model {
                    WorkMode::Model
                } else {
                    WorkMode::Agent
                },
                origin: Origin::Manual,
                night: None,
                items: vec![item],
            },
        )
        .await?
        .ok_or_else(running)?
    };
    st.system
        .audit(
            &p.actor(),
            Some(user),
            "proposal.explain",
            Some(&target),
            Some(&client.ip.to_string()),
            json!({"id": target, "type": x.ptype.as_str(), "mode": mode.as_str(),
                   "work": format!("j:{}", w.id), "again": b.again}),
        )
        .await?;
    if mode == WorksMode::Agent {
        return Ok((
            StatusCode::ACCEPTED,
            Json(explained(&st, user, &db, &raw, false).await?),
        ));
    }
    // модель — учтённым запуском раннера: человек ждёт ответа здесь; ушёл — запуск доработает и
    // запишет объяснение (повторный показ — без обращения)
    let (tx, rx) = tokio::sync::oneshot::channel();
    let wid = w.id;
    if st
        .night
        .spawn_tracked(move |ctx| explain::run_model(ctx, user, wid, tx))
        .is_err()
    {
        wstore::finish(
            &db,
            wid,
            zam_store::works::WorkState::Cancelled,
            Value::Null,
            Some(wstore::ABORTED),
        )
        .await?;
        return Err(ApiError::ShuttingDown { retry_after_s: 5 });
    }
    let _ = rx.await;
    Ok((
        StatusCode::OK,
        Json(explained(&st, user, &db, &raw, false).await?),
    ))
}

/// `POST /proposals/{id}/explain/cancel` (M7.7 §13.4) → `{explain, cached: false}`: «Отмена»
/// незакрытого объяснения — у модели обращение бросается (`aborted` в журнале отправок), работа
/// — `cancelled` (`user_cancel`), сервер ждёт закрытия не дольше 5 с; у агента работа снимается
/// из очереди (итог агента после этого не принимается). Нечего отменять — состояние как есть.
pub async fn explain_cancel(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    use zam_store::works::{self as wstore, WorkMode, WorkState};
    let (user, db) = own_db(&st, &p, &headers).await?;
    let x = load(&db, &raw).await?;
    let target = format!("o:{}", x.id);
    if let Some(w) = wstore::explain_of(&db, &target).await?
        && w.state.is_open()
    {
        match w.mode {
            WorkMode::Model => {
                explain::runs::cancel(w.id);
                let until = std::time::Instant::now() + EXPLAIN_CANCEL_WAIT;
                while std::time::Instant::now() < until
                    && wstore::get(&db, w.id)
                        .await?
                        .is_some_and(|w| w.state.is_open())
                {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
            WorkMode::Agent => {
                wstore::finish(
                    &db,
                    w.id,
                    WorkState::Cancelled,
                    Value::Null,
                    Some(wstore::USER_CANCEL),
                )
                .await?;
            }
        }
    }
    Ok(Json(explained(&st, user, &db, &raw, false).await?))
}

/// `POST /proposals/{id}/withdraw` → карточка.
pub async fn withdraw(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if p.is_human() {
        return Err(ApiError::Denied(
            "человек не отзывает, а отклоняет кандидата: POST /proposals/{id}/decline".into(),
        ));
    }
    require_rw(&p).map_err(|_| ApiError::Denied(RW_REQUIRED_DETAIL.into()))?;
    let (_, db) = user_db(&st, &p, &headers).await?;
    let _one = DECIDING.lock().await;
    let x = load(&db, &raw).await?;
    in_token_scope(&p, &db, &x).await?;
    if x.author_kind != ProposalAuthor::Agent {
        return Err(ApiError::Denied(
            "отозвать можно только своё предложение: автор этого — подключённая модель".into(),
        ));
    }
    let d = Decision {
        to: DecisionKind::Withdrawn,
        by: p.actor(),
        note: None,
        result_ref: None,
        verified: false,
        space: None,
    };
    match pr::decide(&db, x.id, d).await? {
        Decided::Done(x) => Ok(Json(card(&p, &db, &x).await?)),
        Decided::NotOpen(x) => Err(not_open(&x)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zam_store::Certainty::{Axiom, Hypothesis, Theorem};

    /// Достоверность замещающей записи `merge` (§8.7 п. 3): меньшая из двух, без правки
    /// человеком — не выше `theorem`; запись без статуса в минимуме не участвует.
    #[test]
    fn merged_certainty_cases() {
        assert_eq!(
            merged_certainty(Some(Axiom), Some(Axiom), false),
            Some(Theorem)
        );
        assert_eq!(
            merged_certainty(Some(Axiom), Some(Axiom), true),
            Some(Axiom)
        );
        assert_eq!(
            merged_certainty(Some(Axiom), Some(Hypothesis), true),
            Some(Hypothesis)
        );
        assert_eq!(merged_certainty(Some(Theorem), None, false), Some(Theorem));
        assert_eq!(merged_certainty(None, None, false), None);
        assert_eq!(merged_certainty(None, Some(Axiom), false), Some(Theorem));
    }
}
