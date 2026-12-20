//! Вид `team`: полезные личные записи Knowledge становятся предложениями переноса в общую
//! память команды. Исполнитель даёт только довод; текст записи не переписывается и публикуется
//! лишь после подтверждения владельца и проверок переноса.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zam_core::{Id, TargetKind};
use zam_store::proposals::{self as pr, ProposalAuthor, ProposalStatus, ProposalType};
use zam_store::works::{self as store, ItemWrite, OwnerEntry, WorkItem};
use zam_store::{Db, Entry, EntryKind, EntryStatus, StoreError};

use super::kinds::{Author, Candidate, ItemCtx, Reject};
use super::night::NightCtx;
use super::package::{agent_text, check_mask_literal};
use crate::agent_setup::Lang;

const USEFUL_MIN: i64 = 2;
const OPENED_MIN: i64 = 3;
const REASON_MIN_CHARS: usize = 20;
const REASON_MAX_CHARS: usize = 2000;

pub const INSTRUCTION_RU: &str = "Оцени, полезна ли каждая личная запись другим участникам \
     команды. Не переносить проектные подробности, личное, секреты и сомнительные сведения. Для \
     переноса верни {n, share: {reason}}, где reason — конкретный довод от 20 до 2000 символов. \
     Не переписывай запись и не предлагай публикацию напрямую: решение примет владелец. Если \
     перенос не нужен, верни {n, skip: \"почему\"}.";
pub const INSTRUCTION_EN: &str = "Assess whether each personal record is useful to other team \
     members. Do not share project details, private information, secrets, or dubious claims. To \
     propose sharing, return {n, share: {reason}} with a specific reason of 20–2000 characters. \
     Do not rewrite the record or publish it directly: its owner will decide. Otherwise return \
     {n, skip: \"why\"}.";
pub const SCHEMA: &str = r#"{"items": [{"n": 1, "share": {"reason": "почему запись полезна команде"}}], "skip": "<причина>"?}"#;

pub fn instruction(lang: Lang) -> &'static str {
    match lang {
        Lang::Ru => INSTRUCTION_RU,
        Lang::En => INSTRUCTION_EN,
    }
}

fn private_tags(tags: &[String]) -> bool {
    tags.iter()
        .any(|t| t.eq_ignore_ascii_case("личное") || t.eq_ignore_ascii_case("private"))
}

pub(crate) fn private_entry(e: &Entry) -> bool {
    private_tags(&e.tags)
}

fn insight_kind(e: &Entry) -> &str {
    e.data.get("kind").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn eligible(e: &Entry) -> bool {
    if e.marked_untrusted() {
        return false;
    }
    let status = matches!(e.status, Some(EntryStatus::Active | EntryStatus::Revisit));
    match e.kind {
        EntryKind::Insight => {
            status && matches!(insight_kind(e), "gotcha" | "pattern" | "decision")
        }
        EntryKind::Term => status && e.status == Some(EntryStatus::Active),
        _ => false,
    }
}

pub(super) fn source_id(target: &str) -> Option<Id> {
    let (letter, id) = target.split_once(':')?;
    zam_store::is_entry_ref_letter(letter)
        .then(|| id.parse().ok())
        .flatten()
}

#[derive(Debug)]
struct CopyState {
    target_kind: String,
    target_id: Id,
    source_rev: i64,
    returned_at: Option<String>,
}

async fn copies(db: &Db, owner: Id, ids: &[Id]) -> Result<HashMap<Id, Vec<CopyState>>, StoreError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids = ids.to_vec();
    db.read(move |c| {
        let list = serde_json::to_string(&ids)
            .map_err(|e| StoreError::BadInput(format!("список источников: {e}")))?;
        let mut st = c.prepare_cached(
            "SELECT source_id, target_kind, target_id, source_rev, returned_at
             FROM team_sources
             WHERE source_owner = ?1 AND source_kind = 'entry'
               AND source_id IN (SELECT value FROM json_each(?2))
             ORDER BY published_at, target_id",
        )?;
        let rows = st.query_map(rusqlite::params![owner, list], |r| {
            Ok((
                r.get::<_, Id>(0)?,
                CopyState {
                    target_kind: r.get(1)?,
                    target_id: r.get(2)?,
                    source_rev: r.get(3)?,
                    returned_at: r.get(4)?,
                },
            ))
        })?;
        let mut out: HashMap<Id, Vec<CopyState>> = HashMap::new();
        for row in rows {
            let (source, copy) = row?;
            out.entry(source).or_default().push(copy);
        }
        Ok(out)
    })
    .await
}

async fn live_copies(
    team: &Db,
    copies: HashMap<Id, Vec<CopyState>>,
) -> Result<HashMap<Id, Vec<(CopyState, bool)>>, StoreError> {
    let ids: Vec<Id> = copies
        .values()
        .flatten()
        .filter(|c| c.target_kind == "entry")
        .map(|c| c.target_id)
        .collect();
    let entries = zam_store::live_entries_by_ids(team, &ids).await?;
    let mut out = HashMap::new();
    for (source, rows) in copies {
        let rows = rows
            .into_iter()
            .map(|c| {
                let live = c.returned_at.is_none()
                    && c.target_kind == "entry"
                    && entries.get(&c.target_id).is_some_and(|e| {
                        matches!(e.status, Some(EntryStatus::Active | EntryStatus::Revisit))
                    });
                (c, live)
            })
            .collect();
        out.insert(source, rows);
    }
    Ok(out)
}

async fn team_db(ctx: &NightCtx) -> Result<Option<(Id, Db)>, StoreError> {
    let Some(team) = ctx.st().system.team_user().await? else {
        return Ok(None);
    };
    let id = team.id;
    Ok(Some((id, ctx.st().users.get(id).await?)))
}

pub async fn collect(
    ctx: &NightCtx,
    user: Id,
    space: Id,
    limit: usize,
    exclude: &HashSet<(String, i64)>,
) -> Result<Vec<Candidate>, StoreError> {
    let db = ctx.st().users.get(user).await?;
    let open = pr::counts(&db).await?.team;
    let limit = limit.min(pr::PROPOSALS_OPEN_MAX.saturating_sub(open) as usize);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let rows =
        store::owner_entries(&db, user, space, &["insight", "term"], exclude, usize::MAX).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Id> = rows.iter().map(|e| e.id).collect();
    let full = zam_store::live_entries_by_ids(&db, &ids).await?;
    let usage = zam_store::usage_counts_many(&db, TargetKind::Entry, &ids).await?;
    let opened = zam_store::opened_counts_many(&db, TargetKind::Entry, &ids).await?;
    let mut picked: Vec<OwnerEntry> = rows
        .into_iter()
        .filter(|e| {
            full.get(&e.id).is_some_and(|x| {
                eligible(x)
                    && !private_entry(x)
                    && usage.get(&e.id).is_some_and(|u| {
                        u.useful >= USEFUL_MIN
                            || opened.get(&e.id).copied().unwrap_or(0) >= OPENED_MIN
                    })
            })
        })
        .collect();
    let picked_ids: Vec<Id> = picked.iter().map(|e| e.id).collect();
    let mut shared = match team_db(ctx).await? {
        Some((_, team)) => live_copies(&team, copies(&team, user, &picked_ids).await?).await?,
        None => HashMap::new(),
    };
    let keys: Vec<String> = picked
        .iter()
        .map(|e| pr::key_source_rev(ProposalType::Team, &e.target, e.rev))
        .collect();
    let seen = pr::existing_keys(&db, ProposalType::Team, &keys).await?;
    let mut out = Vec::new();
    for e in picked.drain(..) {
        if out.len() >= limit || ctx.stopping() {
            break;
        }
        if seen.contains(&pr::key_source_rev(ProposalType::Team, &e.target, e.rev)) {
            continue;
        }
        let mut supersedes = None;
        let mut already = false;
        for (copy, live) in shared.remove(&e.id).unwrap_or_default() {
            if !live {
                continue;
            }
            if copy.source_rev == e.rev {
                already = true;
                break;
            }
            if copy.source_rev < e.rev {
                supersedes = Some(copy.target_id);
            }
        }
        if already {
            continue;
        }
        let mut signals = vec![
            ("kind".into(), e.kind.clone()),
            (
                "useful".into(),
                usage.get(&e.id).map_or(0, |u| u.useful).to_string(),
            ),
            (
                "opened".into(),
                opened.get(&e.id).copied().unwrap_or(0).to_string(),
            ),
        ];
        if let Some(target) = supersedes {
            let reference = full.get(&e.id).map(|x| x.kind.ref_letter()).unwrap_or("i");
            signals.push(("supersedes".into(), format!("{reference}:{target}")));
        }
        out.push(Candidate {
            target: e.target,
            rev: e.rev,
            kind: e.kind,
            title: e.title,
            text: agent_text(&e.body),
            signals,
            refs: Vec::new(),
        });
    }
    Ok(out)
}

fn author_of(a: &Author) -> (ProposalAuthor, String, Option<String>) {
    match a {
        Author::Agent(s) => (ProposalAuthor::Agent, s.clone(), Some(s.clone())),
        Author::Model(_) => (ProposalAuthor::Model, a.label(), None),
    }
}

fn supersedes(item: &WorkItem) -> Option<String> {
    item.signals
        .iter()
        .find(|(name, _)| name == "supersedes")
        .map(|(_, value)| value.clone())
}

fn store_failed(e: StoreError) -> Reject {
    Reject::new(format!("не удалось проверить источник: {e}"))
}

pub async fn accept(
    ctx: &ItemCtx<'_>,
    n: usize,
    item: &Value,
    _prior: &[ItemWrite],
) -> Result<Vec<ItemWrite>, Reject> {
    let Some(it) = ctx.work.item(n) else {
        return Err(Reject::new("нет элемента с таким n в пакете"));
    };
    if let Some(t) = item.get("target").and_then(Value::as_str)
        && t != it.target
    {
        return Err(Reject::new(format!(
            "target {t} — не запись элемента {n} пакета"
        )));
    }
    let reason = item
        .get("share")
        .and_then(|v| v.get("reason"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !(REASON_MIN_CHARS..=REASON_MAX_CHARS).contains(&reason.chars().count()) {
        return Err(Reject::new(format!(
            "share.reason — от {REASON_MIN_CHARS} до {REASON_MAX_CHARS} символов"
        )));
    }
    check_mask_literal(reason)?;
    let id =
        source_id(&it.target).ok_or_else(|| Reject::new("target — не ссылка на запись журнала"))?;
    let source = zam_store::get_entry(ctx.db, id)
        .await
        .map_err(store_failed)?;
    if source.space_id != ctx.work.space_id
        || source.rev != it.rev
        || !eligible(&source)
        || private_entry(&source)
    {
        return Err(Reject::new(
            "источник изменился, стал личным или больше не допускает перенос",
        ));
    }
    let owners = store::owner_entries(
        ctx.db,
        ctx.user,
        ctx.work.space_id,
        &["insight", "term"],
        &HashSet::new(),
        usize::MAX,
    )
    .await
    .map_err(store_failed)?;
    if !owners.iter().any(|e| e.id == id && e.rev == it.rev) {
        return Err(Reject::new(
            "источник больше не принадлежит только владельцу",
        ));
    }
    let usage = zam_store::usage_counts_many(ctx.db, TargetKind::Entry, &[id])
        .await
        .map_err(store_failed)?;
    let opened = zam_store::opened_counts_many(ctx.db, TargetKind::Entry, &[id])
        .await
        .map_err(store_failed)?;
    if usage.get(&id).map_or(0, |u| u.useful) < USEFUL_MIN
        && opened.get(&id).copied().unwrap_or(0) < OPENED_MIN
    {
        return Err(Reject::new("источник больше не проходит порог пользы"));
    }
    let open = pr::counts(ctx.db).await.map_err(store_failed)?.team as usize;
    if open >= pr::PROPOSALS_OPEN_MAX as usize {
        return Err(Reject::new("достигнут предел открытых предложений команды"));
    }
    let key = pr::key_source_rev(ProposalType::Team, &it.target, it.rev);
    if !pr::existing_keys(ctx.db, ProposalType::Team, std::slice::from_ref(&key))
        .await
        .map_err(store_failed)?
        .is_empty()
    {
        return Err(Reject::new("предложение этой ревизии уже существует"));
    }
    let (author_kind, author, session) = author_of(ctx.author);
    Ok(vec![ItemWrite::Team {
        target: it.target.clone(),
        rev: it.rev,
        reason: reason.to_string(),
        author_kind,
        author,
        session,
        status: ProposalStatus::Proposed,
        supersedes: supersedes(it),
    }])
}

pub fn skip(ctx: &ItemCtx<'_>, item: &WorkItem, why: &str) -> Vec<ItemWrite> {
    let (author_kind, author, session) = author_of(ctx.author);
    vec![ItemWrite::Team {
        target: item.target.clone(),
        rev: item.rev,
        reason: why.to_string(),
        author_kind,
        author,
        session,
        status: ProposalStatus::Skipped,
        supersedes: supersedes(item),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_tags_are_case_insensitive() {
        assert!(private_tags(&["PRIVATE".into(), "Личное".into()]));
        assert!(!private_tags(&["общее".into()]));
    }

    #[test]
    fn reason_length_is_bounded() {
        assert!(!(REASON_MIN_CHARS..=REASON_MAX_CHARS).contains(&19));
        assert!((REASON_MIN_CHARS..=REASON_MAX_CHARS).contains(&20));
        assert!((REASON_MIN_CHARS..=REASON_MAX_CHARS).contains(&2000));
        assert!(!(REASON_MIN_CHARS..=REASON_MAX_CHARS).contains(&2001));
    }
}
