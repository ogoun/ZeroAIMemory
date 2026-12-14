//! Общая память команды: предложения, подтверждение владельца и копии в `@team`.

use std::collections::HashMap;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use zam_core::Id;
use zam_store::proposals::{
    self as pr, Decided, Decision, DecisionKind, InsertOutcome, NewProposal, Proposal,
    ProposalAuthor, ProposalStatus, ProposalType, SourceRef,
};
use zam_store::{
    AttachmentDoc, Attribution, AuthorKind, BlobStore, Certainty, Db, DocIntake, EdgeType,
    EntryKind, EntryPatch, EntryStatus, ExtractState, GraphStore, NewEdge, NewEntry, NewNote,
    NewTrigger, Node, NodeKind, NodePath, Space, StoreError, TeamRole, TeamSettings, create_entry,
    create_note, node_content,
};

use super::proposals::CreateBody;
use super::scope::{
    Mode, Role, entry_scope, node_scope, require_rw, scope_allows_team, space_scope,
};
use super::sessions::{McpOrigin, request_session};
use crate::app::AppState;
use crate::auth::{AdminOnly, Principal};
use crate::error::ApiError;

struct Source {
    db: Db,
    owner: Id,
    space: Space,
    kind: &'static str,
    id: Id,
    rev: i64,
    target: String,
    title: String,
    text: String,
    entry: Option<Value>,
    node: Option<Value>,
    triggers: Vec<NewTrigger>,
}

fn unprocessable(code: &str, detail: impl Into<String>) -> ApiError {
    let mut extra = serde_json::Map::new();
    extra.insert("code".into(), json!(code));
    ApiError::Conflict {
        detail: detail.into(),
        extra,
    }
}

fn already_shared(reference: String) -> ApiError {
    let mut extra = serde_json::Map::new();
    extra.insert("code".into(), json!("already_shared"));
    extra.insert("ref".into(), json!(reference));
    ApiError::Conflict {
        detail: "действующая копия этого содержимого уже есть в памяти команды".into(),
        extra,
    }
}

fn invalid(code: &str, detail: impl Into<String>) -> ApiError {
    let mut extra = serde_json::Map::new();
    extra.insert("code".into(), json!(code));
    ApiError::UnprocessableWith {
        detail: detail.into(),
        extra,
    }
}

async fn settings(st: &AppState) -> Result<TeamSettings, ApiError> {
    Ok(st
        .system
        .get_setting::<TeamSettings>("team")
        .await?
        .unwrap_or_default())
}

pub(crate) const SERVER_SETTING_KEY: &str = "team.server";
const SHARE_MAX_BYTES: &str = "share_max_bytes";
const SHARE_MAX_BYTES_LIMIT: u64 = 68_719_476_736;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ServerStored {
    #[serde(default)]
    rev: u64,
    #[serde(default)]
    values: Map<String, Value>,
}

impl ServerStored {
    fn from_row(row: Option<&Value>) -> Self {
        row.and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    fn share_max_bytes(&self, file: u64) -> u64 {
        match self.values.get(SHARE_MAX_BYTES).and_then(Value::as_u64) {
            Some(value) if value <= SHARE_MAX_BYTES_LIMIT => value,
            Some(_) => {
                tracing::warn!(
                    "team.server.share_max_bytes вне диапазона: действует файл конфигурации"
                );
                file
            }
            None => file,
        }
    }
}

pub(crate) async fn server_json(st: &AppState) -> Result<Value, ApiError> {
    let row = st.system.get_setting::<Value>(SERVER_SETTING_KEY).await?;
    let stored = ServerStored::from_row(row.as_ref());
    let file = st.cfg.team.share_max_bytes;
    let value = stored.share_max_bytes(file);
    Ok(json!({
        "rev": stored.rev,
        "fields": {
            SHARE_MAX_BYTES: {
                "value": value,
                "file": file,
                "source": if stored.values.contains_key(SHARE_MAX_BYTES) { "webui" } else { "config" },
                "applies": "next_call",
                "min": 0,
                "max": SHARE_MAX_BYTES_LIMIT,
            }
        }
    }))
}

async fn share_max_bytes(st: &AppState) -> Result<u64, ApiError> {
    let row = st.system.get_setting::<Value>(SERVER_SETTING_KEY).await?;
    Ok(ServerStored::from_row(row.as_ref()).share_max_bytes(st.cfg.team.share_max_bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerPatch {
    rev: u64,
    values: Map<String, Value>,
}

pub(crate) async fn patch_server(
    st: &AppState,
    client_ip: &str,
    req: ServerPatch,
) -> Result<Value, ApiError> {
    if req.values.is_empty() {
        return Err(ApiError::BadRequest(
            "team.values: нужен share_max_bytes".into(),
        ));
    }
    if let Some(key) = req
        .values
        .keys()
        .find(|key| key.as_str() != SHARE_MAX_BYTES)
    {
        return Err(ApiError::BadRequest(format!(
            "team.{key}: неизвестный ключ — share_max_bytes"
        )));
    }
    let row = st.system.get_setting::<Value>(SERVER_SETTING_KEY).await?;
    let current = ServerStored::from_row(row.as_ref());
    if req.rev != current.rev {
        return Err(ApiError::conflict_code(
            "settings_changed",
            format!(
                "настройки команды уже изменены (правка {}): перечитайте значения",
                current.rev
            ),
            &[("rev", json!(current.rev))],
        ));
    }
    let file = st.cfg.team.share_max_bytes;
    let before = current.share_max_bytes(file);
    let mut next = current.clone();
    match &req.values[SHARE_MAX_BYTES] {
        Value::Null => {
            next.values.remove(SHARE_MAX_BYTES);
        }
        Value::Number(number) => {
            let Some(value) = number.as_u64() else {
                return Err(ApiError::BadRequest(
                    "team.share_max_bytes: целое от 0 до 68719476736".into(),
                ));
            };
            if value > SHARE_MAX_BYTES_LIMIT {
                return Err(ApiError::BadRequest(
                    "team.share_max_bytes: целое от 0 до 68719476736".into(),
                ));
            }
            next.values.insert(SHARE_MAX_BYTES.into(), json!(value));
        }
        _ => {
            return Err(ApiError::BadRequest(
                "team.share_max_bytes: целое от 0 до 68719476736 или null".into(),
            ));
        }
    }
    if next.values == current.values {
        return server_json(st).await;
    }
    next.rev = current.rev.saturating_add(1);
    let after = next.share_max_bytes(file);
    let source = if next.values.contains_key(SHARE_MAX_BYTES) {
        "webui"
    } else {
        "config"
    };
    let value = serde_json::to_value(&next)
        .map_err(|e| ApiError::Internal(format!("настройки команды: {e}")))?;
    if !st
        .system
        .swap_setting(SERVER_SETTING_KEY, row, Some(value))
        .await?
    {
        let now = st.system.get_setting::<Value>(SERVER_SETTING_KEY).await?;
        let rev = ServerStored::from_row(now.as_ref()).rev;
        return Err(ApiError::conflict_code(
            "settings_changed",
            format!("настройки команды уже изменены (правка {rev}): перечитайте значения"),
            &[("rev", json!(rev))],
        ));
    }
    st.system
        .audit(
            "admin",
            None,
            "settings.update",
            Some(SERVER_SETTING_KEY),
            Some(client_ip),
            json!({"key": "team.share_max_bytes", "from": before, "to": after, "source": source}),
        )
        .await?;
    server_json(st).await
}

pub(crate) async fn proposal_card(
    st: &AppState,
    proposal: &Proposal,
    mut card: Value,
) -> Result<Value, ApiError> {
    let limit = share_max_bytes(st).await?;
    let source_owner = proposal.payload["source_owner"]
        .as_str()
        .and_then(|v| v.parse::<Id>().ok());
    let confirm_by = match source_owner {
        Some(owner) => json!({
            "user": owner,
            "name": st.system.get_user(owner).await?.map(|u| u.name),
        }),
        None => Value::Null,
    };
    let mut team_state = match proposal.status {
        ProposalStatus::Proposed => "proposed",
        ProposalStatus::Declined => "declined",
        ProposalStatus::Accepted
            if proposal
                .result_ref
                .as_deref()
                .is_some_and(|r| r.starts_with("o:")) =>
        {
            "review"
        }
        ProposalStatus::Accepted => "published",
        _ => proposal.status.as_str(),
    };
    if team_state == "published"
        && let Some(reference) = proposal.result_ref.as_deref()
        && let Some((letter, raw)) = reference.split_once(':')
        && let Ok(id) = raw.parse::<Id>()
    {
        let kind = if letter == "n" { "node" } else { "entry" };
        let (_, team, _) = team_db(st).await?;
        let returned = team
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT returned_at IS NOT NULL FROM team_sources
                 WHERE target_kind = ?1 AND target_id = ?2",
                    rusqlite::params![kind, id],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?)
            })
            .await?
            .unwrap_or(false);
        if returned {
            team_state = "returned";
        }
    }
    let members = st
        .system
        .team_members(settings(st).await?.default_role)
        .await?;
    let readers = members.iter().filter(|m| m.role.can_read()).count();
    let mut files = proposal.payload["files"].clone();
    if let Some(owner) = source_owner
        && proposal
            .targets
            .first()
            .is_some_and(|t| t.target.starts_with("n:"))
        && let Ok(db) = st.users.get(owner).await
    {
        for file in files.as_array_mut().into_iter().flatten() {
            if file["check"] == "pending" {
                continue;
            }
            let verified = match file["sha256"].as_str() {
                Some(sha) => zam_store::extract_cached(&db, sha)
                    .await?
                    .is_some_and(|extract| !extract.ocr_needed && extract.scan_pages.is_empty()),
                None => false,
            };
            file["check"] = json!(if verified { "ok" } else { "unverified" });
        }
    }
    card["audience"] = json!({
        "now": "владелец источника и участники его проекта",
        "after": format!("вся команда: {readers}"),
        "widens": true,
    });
    card["checks"] = json!({"private": true, "secrets": true});
    card["confirm_by"] = confirm_by;
    card["share_max_bytes"] = json!(limit);
    card["team_state"] = json!(team_state);
    for key in [
        "files",
        "files_bytes",
        "contradicts",
        "supersedes",
        "ack_unverified",
    ] {
        card[key] = if key == "files" {
            files.clone()
        } else {
            proposal.payload.get(key).cloned().unwrap_or_else(|| {
                if key == "files" || key == "contradicts" || key == "ack_unverified" {
                    json!([])
                } else {
                    Value::Null
                }
            })
        };
    }
    card["similar"] = proposal
        .payload
        .get("similar")
        .cloned()
        .unwrap_or_else(|| json!([]));
    Ok(card)
}

async fn role(st: &AppState, p: &Principal, user: Id) -> Result<TeamRole, ApiError> {
    if p.is_admin() {
        return Ok(TeamRole::Moderate);
    }
    let default = settings(st).await?.default_role;
    Ok(st.system.team_role(user, default).await?)
}

fn require_propose(role: TeamRole) -> Result<(), ApiError> {
    if role.can_propose() {
        Ok(())
    } else {
        Err(ApiError::TeamRole(role.as_str()))
    }
}

fn reject_mask(text: &str) -> Result<(), ApiError> {
    if crate::works::package::check_mask_literal(text).is_err() {
        Err(ApiError::Unprocessable(
            crate::works::package::MASK_LITERAL_REASON.into(),
        ))
    } else {
        Ok(())
    }
}

fn private_node(node: &Node) -> bool {
    let fm = node.frontmatter.as_ref();
    fm.is_some_and(|v| v["private"].as_bool() == Some(true))
        || fm.and_then(|v| v["tags"].as_array()).is_some_and(|tags| {
            tags.iter().filter_map(Value::as_str).any(|tag| {
                tag.eq_ignore_ascii_case("private") || tag.eq_ignore_ascii_case("личное")
            })
        })
}

fn check_source_space(space: &Space) -> Result<(), ApiError> {
    match space.kind {
        zam_store::SpaceKind::Rules => {
            Err(invalid("rules", "личные правила в общее не переносятся"))
        }
        zam_store::SpaceKind::Human => Err(invalid("kind", "пространство Human не переносится")),
        _ => Ok(()),
    }
}

async fn resolve_source(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    raw: &str,
) -> Result<Source, ApiError> {
    let (letter, raw_id) = raw
        .trim()
        .split_once(':')
        .ok_or_else(|| ApiError::BadRequest("source: i:<id>, t:<id> или n:<id>".into()))?;
    match letter {
        "n" => {
            let sc = node_scope(st, p, headers, raw_id, Mode::Read).await?;
            if matches!(sc.role, Role::Team(_)) {
                return Err(invalid(
                    "already_team",
                    "запись уже находится в памяти команды",
                ));
            }
            check_source_space(&sc.space)?;
            if sc.node.kind != NodeKind::Note || sc.node.deleted_at.is_some() {
                return Err(invalid("inactive", "переносить можно только живую заметку"));
            }
            if private_node(&sc.node) {
                return Err(ApiError::TeamPrivate);
            }
            let (rev, text) = node_content(&sc.db, sc.node.id, None).await?;
            super::secrets::reject(&text, None)?;
            reject_mask(&text)?;
            Ok(Source {
                db: sc.db,
                owner: sc.owner,
                space: sc.space,
                kind: "node",
                id: sc.node.id,
                rev,
                target: format!("n:{}", sc.node.id),
                title: sc.node.name.clone(),
                text,
                entry: None,
                node: Some(json!(sc.node)),
                triggers: Vec::new(),
            })
        }
        _ if zam_store::is_entry_ref_letter(letter) => {
            let sc = entry_scope(st, p, headers, raw_id, Mode::Read).await?;
            if matches!(sc.role, Role::Team(_)) {
                return Err(invalid(
                    "already_team",
                    "запись уже находится в памяти команды",
                ));
            }
            check_source_space(&sc.space)?;
            let active = matches!(
                sc.entry.status,
                Some(EntryStatus::Active | EntryStatus::Revisit)
            );
            let shareable = match sc.entry.kind {
                EntryKind::Insight => active,
                EntryKind::Term => sc.entry.status == Some(EntryStatus::Active),
                _ => false,
            };
            if !shareable {
                return Err(invalid(
                    "kind",
                    "переносятся действующие insight всех видов и term",
                ));
            }
            if crate::works::team::private_entry(&sc.entry) {
                return Err(ApiError::TeamPrivate);
            }
            super::secrets::reject(&super::secrets::entry_text(&sc.entry), None)?;
            reject_mask(&super::secrets::entry_text(&sc.entry))?;
            super::secrets::reject(&sc.entry.data.to_string(), None)?;
            super::secrets::reject(&sc.entry.tags.join("\n"), None)?;
            let triggers = zam_store::entry_triggers(&sc.db, sc.entry.id)
                .await?
                .into_iter()
                .map(|t| NewTrigger {
                    kind: t.kind,
                    pattern: t.pattern,
                    tools: t.tools,
                })
                .collect::<Vec<_>>();
            for trigger in &triggers {
                super::secrets::reject(&trigger.pattern, None)?;
            }
            let target = format!("{}:{}", sc.entry.kind.ref_letter(), sc.entry.id);
            Ok(Source {
                db: sc.db,
                owner: sc.owner,
                space: sc.space,
                kind: "entry",
                id: sc.entry.id,
                rev: sc.entry.rev,
                target,
                title: sc.entry.title.clone(),
                text: sc.entry.body.clone(),
                entry: Some(json!(sc.entry)),
                node: None,
                triggers,
            })
        }
        _ => Err(ApiError::BadRequest(
            "source: i:<id>, t:<id> или n:<id>".into(),
        )),
    }
}

fn confirm_owner(source: &Source) -> Id {
    source.owner
}

fn require_owner(p: &Principal, source: &Source) -> Result<(), ApiError> {
    let allowed = match p {
        Principal::Admin { .. } => true,
        Principal::User { user_id, .. } => *user_id == confirm_owner(source),
        Principal::Token(_) => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(ApiError::Denied(
            "перенос подтверждает владелец источника или администратор в WebUI".into(),
        ))
    }
}

async fn team_db(st: &AppState) -> Result<(Id, Db, Space), ApiError> {
    let team = match st.system.team_user().await? {
        Some(team) => team,
        None => st.system.ensure_team().await?,
    };
    let db = st.users.get(team.id).await?;
    let space = zam_store::space_of_kind(&db, zam_store::SpaceKind::Knowledge).await?;
    Ok((team.id, db, space))
}

fn published_hash(source: &Source) -> String {
    if source.node.is_some() {
        content_hash(&publication_note_text(&source.text))
    } else {
        content_hash(&source.text)
    }
}

pub async fn source_origins(
    team: &Db,
    targets: Vec<(String, Id)>,
) -> Result<HashMap<(String, Id), (Id, String, Id)>, ApiError> {
    if targets.is_empty() {
        return Ok(HashMap::new());
    }
    team.read(move |c| {
        let targets = serde_json::to_string(&targets)
            .map_err(|e| StoreError::BadInput(format!("цели источников команды: {e}")))?;
        let mut st = c.prepare_cached(
            "WITH input(kind, id) AS (
                 SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]')
                 FROM json_each(?1)
             )
             SELECT t.target_kind, t.target_id, t.source_owner, t.source_kind, t.source_id
             FROM team_sources t JOIN input ON input.kind = t.target_kind AND input.id = t.target_id
             WHERE t.returned_at IS NULL",
        )?;
        let rows = st.query_map([targets], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Id>(1)?,
                r.get::<_, Id>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Id>(4)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (target_kind, target_id, owner, source_kind, source_id) = row?;
            out.insert((target_kind, target_id), (owner, source_kind, source_id));
        }
        Ok(out)
    })
    .await
    .map_err(Into::into)
}

async fn find_shared(team: &Db, source: &Source) -> Result<Option<(String, Id)>, ApiError> {
    let rows = {
        let owner = source.owner;
        let id = source.id;
        let kind = source.kind.to_string();
        let rev = source.rev;
        team.read(move |c| {
            let mut st = c.prepare_cached(
                "SELECT target_kind, target_id, content_hash FROM team_sources
                     WHERE source_owner = ?1 AND source_kind = ?2 AND source_id = ?3
                       AND source_rev = ?4 AND returned_at IS NULL",
            )?;
            let rows = st.query_map(rusqlite::params![owner, kind, id, rev], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Id>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?
    };
    for (kind, id, hash) in rows {
        if hash != published_hash(source) {
            continue;
        }
        let live = if kind == "node" {
            zam_store::get_node(team, id)
                .await
                .is_ok_and(|n| n.deleted_at.is_none())
        } else {
            zam_store::get_entry(team, id).await.is_ok_and(|e| {
                e.deleted_at.is_none()
                    && matches!(e.status, Some(EntryStatus::Active | EntryStatus::Revisit))
            })
        };
        if live {
            return Ok(Some((kind, id)));
        }
    }
    Ok(None)
}

async fn check_team_ref(db: &Db, raw: &str) -> Result<String, ApiError> {
    let (letter, id) = raw
        .trim()
        .split_once(':')
        .ok_or_else(|| ApiError::BadRequest("ссылка команды: <буква>:<id>".into()))?;
    let id: Id = id
        .parse()
        .map_err(|_| ApiError::BadRequest("ссылка команды: неверный id".into()))?;
    let found = if letter == "n" {
        zam_store::get_node(db, id).await.is_ok()
    } else if zam_store::is_entry_ref_letter(letter) {
        zam_store::get_entry(db, id).await.is_ok()
    } else {
        false
    };
    if found {
        Ok(format!("{letter}:{id}"))
    } else {
        Err(ApiError::BadRequest(format!(
            "{raw}: цель не найдена в памяти команды"
        )))
    }
}

fn files_fingerprint(files: &[AttachmentDoc]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut pairs: Vec<String> = files
        .iter()
        .map(|f| format!("{}:{}", f.blob_sha256, f.filename))
        .collect();
    pairs.sort();
    Some(content_hash(&pairs.join("\n")))
}

fn files_json(files: &[AttachmentDoc]) -> Value {
    json!(
        files
            .iter()
            .map(|f| json!({
                "sha256": f.blob_sha256, "name": f.filename, "mime": f.mime, "size": f.size,
                "check": if f.extract_state == ExtractState::Pending { "pending" } else { "ok" }
            }))
            .collect::<Vec<_>>()
    )
}

async fn check_attachments(
    st: &AppState,
    source: &Source,
    ack_unverified: &[String],
    require_ack: bool,
) -> Result<Vec<AttachmentDoc>, ApiError> {
    if source.node.is_none() {
        return Ok(Vec::new());
    }
    let files = zam_store::list_attachments(&source.db, source.id).await?;
    let bytes = files
        .iter()
        .try_fold(0u64, |sum, f| sum.checked_add(f.size));
    let limit = share_max_bytes(st).await?;
    let bytes = bytes.ok_or(ApiError::TeamShareTooLarge { limit })?;
    if bytes > limit {
        return Err(ApiError::TeamShareTooLarge { limit });
    }
    let store = BlobStore::new(&st.data_dir.blobs_dir(), source.owner);
    for file in &files {
        if file.extract_state == ExtractState::Pending {
            return Err(unprocessable(
                "attachments_pending",
                format!(
                    "файл {} ещё разбирается — повторите после завершения",
                    file.filename
                ),
            ));
        }
        let path = store.path_of(&file.blob_sha256);
        let actual = std::fs::metadata(&path).ok().map(|m| m.len());
        if actual.is_none() {
            return Err(unprocessable(
                "attachment_missing",
                format!("файл {} отсутствует в хранилище", file.filename),
            ));
        }
        if actual != Some(file.size) {
            return Err(unprocessable(
                "attachment_changed",
                format!("размер файла {} изменился", file.filename),
            ));
        }
        let extracted = zam_store::extract_cached(&source.db, &file.blob_sha256).await?;
        let verified = if let Some(extracted) = extracted {
            let text = extracted
                .units
                .iter()
                .map(|u| u.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            super::secrets::reject(&text, None)?;
            !extracted.ocr_needed && extracted.scan_pages.is_empty()
        } else {
            false
        };
        if require_ack && !verified && !ack_unverified.contains(&file.blob_sha256) {
            return Err(invalid(
                "unverified_ack",
                format!(
                    "файл {} без полной проверки текста: владелец должен явно подтвердить sha256 {}",
                    file.filename, file.blob_sha256
                ),
            ));
        }
    }
    Ok(files)
}

pub(crate) async fn create_proposal(
    st: AppState,
    p: Principal,
    headers: HeaderMap,
    origin: Option<Extension<McpOrigin>>,
    b: CreateBody,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if !p.is_human() {
        require_rw(&p)
            .map_err(|_| ApiError::Denied("предложение команде требует токен rw".into()))?;
    }
    if !scope_allows_team(&p) {
        space_scope(&st, &p, &headers, "team", Mode::Read).await?;
    }
    if !settings(&st).await?.enabled {
        return Err(ApiError::TeamDisabled);
    }
    let user = crate::auth::target_user(&st, &p, &headers).await?;
    require_propose(role(&st, &p, user.id).await?)?;
    let source = resolve_source(&st, &p, &headers, b.source.as_deref().unwrap_or("")).await?;
    if b.rev.is_some_and(|rev| rev != source.rev) {
        return Err(unprocessable(
            "stale",
            "источник изменился: обновите rev и предложение",
        ));
    }
    let reason = b.reason.trim();
    if !(20..=2000).contains(&reason.chars().count()) {
        return Err(ApiError::Unprocessable(
            "reason: от 20 до 2000 символов".into(),
        ));
    }
    if crate::works::package::check_mask_literal(reason).is_err() {
        return Err(ApiError::Unprocessable(
            crate::works::package::MASK_LITERAL_REASON.into(),
        ));
    }
    let basis = super::proposals::check_basis(b.basis.clone())?;
    let (_, team, _) = team_db(&st).await?;
    if let Some((kind, id)) = find_shared(&team, &source).await? {
        let letter = if kind == "node" { "n" } else { "i" };
        return Err(already_shared(format!("{letter}:{id}")));
    }
    let mut contradicts = Vec::new();
    for target in &b.contradicts {
        let target = check_team_ref(&team, target).await?;
        if !contradicts.contains(&target) {
            contradicts.push(target);
        }
    }
    let supersedes = match b.supersedes.as_deref() {
        Some(target) => Some(check_team_ref(&team, target).await?),
        None => None,
    };
    if (!b.ack_unverified.is_empty() || b.confirm) && !p.is_human() {
        return Err(ApiError::Denied(
            "confirm и ack_unverified — только в сессии WebUI владельца источника".into(),
        ));
    }
    if b.confirm || !b.ack_unverified.is_empty() {
        require_owner(&p, &source)?;
    }
    let files = check_attachments(&st, &source, &b.ack_unverified, false).await?;
    let files_hash = files_fingerprint(&files);
    let files_bytes = files.iter().map(|f| f.size).sum::<u64>();
    let files_payload = files_json(&files);
    let session = request_session(
        &st,
        &p,
        &headers,
        origin.as_deref(),
        b.session_id.as_deref(),
    )
    .await?
    .map(|s| s.touch.id);
    let (author_kind, author, session_id) = if p.is_human() {
        (ProposalAuthor::Human, Some(user.id.to_string()), None)
    } else {
        (ProposalAuthor::Agent, session.clone(), session)
    };
    let new = NewProposal {
        space: source.space.id,
        ptype: ProposalType::Team,
        status: ProposalStatus::Proposed,
        targets: vec![SourceRef {
            target: source.target.clone(),
            rev: source.rev,
        }],
        payload: json!({
            "source": source.target,
            "source_kind": source.kind,
            "source_owner": source.owner,
            "proposer": user.id,
            "path": b.path,
            "contradicts": contradicts,
            "supersedes": supersedes,
            "ack_unverified": b.ack_unverified,
            "files": files_payload,
            "files_hash": files_hash,
            "files_bytes": files_bytes,
        }),
        reason: Some(reason.to_string()),
        basis,
        dedup_key: Some(pr::key_source_rev(
            ProposalType::Team,
            &source.target,
            source.rev,
        )),
        author_kind,
        author,
        work_id: None,
        session_id,
    };
    let owner = st.system.get_user(confirm_owner(&source)).await?;
    let confirm_by = json!({"user": confirm_owner(&source), "name": owner.map(|u| u.name)});
    match pr::insert(&source.db, new).await? {
        InsertOutcome::Inserted(id) => {
            if b.confirm {
                let _one = super::proposals::DECIDING.lock().await;
                let proposal = pr::get(&source.db, id).await?.ok_or(ApiError::NotFound)?;
                return accept_loaded(&st, &p, &headers, &source.db, proposal, None, Vec::new())
                    .await
                    .map(|v| (StatusCode::CREATED, v));
            }
            Ok((
                StatusCode::CREATED,
                Json(json!({"proposal": format!("o:{id}"), "status": "proposed",
                    "existing": false, "confirm_by": confirm_by})),
            ))
        }
        InsertOutcome::Existing(id) => {
            let status = pr::get(&source.db, id)
                .await?
                .map_or("proposed", |x| x.status.as_str());
            Ok((
                StatusCode::OK,
                Json(json!({"proposal": format!("o:{id}"), "status": status,
                    "existing": true, "confirm_by": confirm_by})),
            ))
        }
        InsertOutcome::Full => Err(ApiError::ProposalsFull(format!(
            "открытых предложений команде — {}: дождитесь решения владельца",
            pr::PROPOSALS_OPEN_MAX
        ))),
    }
}

fn review_requested(st_settings: &TeamSettings, proposal: &Proposal) -> bool {
    st_settings.review_all
        || proposal.payload["contradicts"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        || proposal.payload["supersedes"].is_string()
}

async fn team_matches(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    team: &Db,
    team_space: Id,
    source: &Source,
) -> Result<(Vec<SourceRef>, Value), ApiError> {
    let mut similar =
        super::similar::for_team(st, p, headers, source.title.clone(), source.text.clone()).await?;
    if source.entry.as_ref().and_then(|e| e["kind"].as_str()) == Some("term")
        && let Some(term) = zam_store::find_term(
            &zam_store::active_terms(team, &[team_space]).await?,
            &source.title,
        )
    {
        similar["candidates"]
            .as_array_mut()
            .expect("каскад похожих возвращает список")
            .push(json!({
                "id": term.id, "ref": format!("i:{}", term.id), "rev": term.rev,
                "kind": "term", "space": "team", "title": term.title,
                "verdict": "duplicate", "reason": "title", "score": 1.0,
            }));
    }
    let candidates = similar["candidates"].clone();
    let mut targets = Vec::new();
    for candidate in candidates.as_array().into_iter().flatten() {
        let Some(reference) = candidate["ref"].as_str() else {
            continue;
        };
        let reference = check_team_ref(team, reference).await?;
        let (kind, id) = review_target(&reference)?;
        let rev = if let Some(rev) = candidate["rev"].as_i64() {
            rev
        } else if kind == "entry" {
            zam_store::get_entry(team, id).await?.rev
        } else {
            zam_store::get_node(team, id).await?.current_rev
        };
        targets.push(SourceRef {
            target: reference,
            rev,
        });
    }
    Ok((targets, similar))
}

fn content_hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn publication_note_text(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return text.to_string();
    }
    let mut out = vec!["---"];
    let mut skip = false;
    let mut ended = false;
    for line in lines {
        if !ended && line == "---" {
            out.push(line);
            ended = true;
            continue;
        }
        if ended {
            out.push(line);
            continue;
        }
        let top = line.chars().next().is_some_and(|c| !c.is_whitespace());
        if top {
            let key = line.split(':').next().unwrap_or("").trim();
            skip = matches!(key, "private" | "refs");
            if key == "certainty" && line.split(':').nth(1).is_some_and(|v| v.trim() == "axiom") {
                out.push("certainty: theorem");
                continue;
            }
        }
        if !skip {
            out.push(line);
        }
    }
    let mut result = out.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    result
}

fn copy_attribution(p: &Principal, proposal: &Proposal) -> Attribution {
    let proposer = proposal.payload["proposer"]
        .as_str()
        .and_then(|v| v.parse::<Id>().ok());
    let mut a = Attribution::new(AuthorKind::System);
    a.user_id = proposer;
    a.message = Some(format!(
        "из o:{}: {} rev {}; подтвердил {}",
        proposal.id,
        proposal.targets[0].target,
        proposal.targets[0].rev,
        p.actor()
    ));
    a
}

async fn insert_source(
    team: &Db,
    source: &Source,
    proposal: &Proposal,
    target_kind: &str,
    target_id: Id,
    confirmed_by: &str,
    files: (Option<String>, u64),
) -> Result<(), ApiError> {
    let (files_hash, files_bytes) = files;
    let target_kind = target_kind.to_string();
    let source_kind = source.kind.to_string();
    let proposal_id = format!("o:{}", proposal.id);
    let proposer = proposal.payload["proposer"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let confirmed_by = confirmed_by.to_string();
    let hash = published_hash(source);
    let source_owner = source.owner;
    let source_space = source.space.id;
    let source_id = source.id;
    let source_rev = source.rev;
    let files_bytes = i64::try_from(files_bytes).unwrap_or(i64::MAX);
    team.write(move |tx| {
        tx.execute(
            "INSERT INTO team_sources (target_kind, target_id, source_owner, source_space,
                source_kind, source_id, source_rev, content_hash, files_hash, files_bytes,
                proposal, proposer, confirmed_by, published_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                target_kind,
                target_id,
                source_owner,
                source_space,
                source_kind,
                source_id,
                source_rev,
                hash,
                files_hash,
                files_bytes,
                proposal_id,
                proposer,
                confirmed_by,
                zam_store::time::fmt_ts(zam_store::time::now()),
            ],
        )?;
        Ok(())
    })
    .await?;
    Ok(())
}

async fn copy_attachments(
    st: &AppState,
    source: &Source,
    team_owner: Id,
    team: &Db,
    target: Id,
    files: &[AttachmentDoc],
) -> Result<(), ApiError> {
    if files.is_empty() {
        return Ok(());
    }
    let source_store = BlobStore::new(&st.data_dir.blobs_dir(), source.owner);
    let target_store = BlobStore::new(&st.data_dir.blobs_dir(), team_owner);
    let _source_share = source_store.share().await;
    let _target_share = target_store.share().await;
    for file in files {
        let copied = target_store
            .copy_from(&source_store, &file.blob_sha256, file.size)
            .await;
        let (sha, size) = match copied {
            Ok(v) => v,
            Err(StoreError::BadInput(reason)) if reason == "attachment changed" => {
                return Err(unprocessable(
                    "attachment_changed",
                    format!("содержимое файла {} изменилось", file.filename),
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let kind = super::blobs::sniff_blob(
            target_store.path_of(&sha),
            file.filename.clone(),
            st.cfg.docs.limits(),
        )
        .await;
        let intake = DocIntake::classify(kind, size, st.cfg.docs.limits().max_bytes);
        zam_store::attach(
            team,
            target,
            &sha,
            size,
            &file.filename,
            file.mime.as_deref().unwrap_or("application/octet-stream"),
            intake,
            AuthorKind::Human,
        )
        .await?;
        zam_store::copy_extract(&source.db, team, &sha).await?;
    }
    Ok(())
}

async fn copy_review_files(
    st: &AppState,
    source: &Source,
    team_owner: Id,
    team: &Db,
    review_id: Id,
    files: &[AttachmentDoc],
) -> Result<(), ApiError> {
    if files.is_empty() {
        return Ok(());
    }
    let source_store = BlobStore::new(&st.data_dir.blobs_dir(), source.owner);
    let target_store = BlobStore::new(&st.data_dir.blobs_dir(), team_owner);
    let _source_share = source_store.share().await;
    let _target_share = target_store.share().await;
    for file in files {
        let (sha, size) = target_store
            .copy_from(&source_store, &file.blob_sha256, file.size)
            .await
            .map_err(|e| match e {
                StoreError::BadInput(reason) if reason == "attachment changed" => unprocessable(
                    "attachment_changed",
                    format!("содержимое файла {} изменилось", file.filename),
                ),
                other => other.into(),
            })?;
        let name = file.filename.clone();
        let mime = file
            .mime
            .clone()
            .unwrap_or_else(|| "application/octet-stream".into());
        let proposal = format!("o:{review_id}");
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        team.write(move |tx| {
            let now = zam_store::time::fmt_ts(zam_store::time::now());
            tx.execute(
                "INSERT INTO blobs (sha256, size, mime, refcount, created_at)
                 VALUES (?1, ?2, ?3, 0, ?4) ON CONFLICT (sha256) DO NOTHING",
                rusqlite::params![sha, size, mime, now],
            )?;
            let added = tx.execute(
                "INSERT INTO team_review_files (proposal, blob_sha256, filename, mime, size, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (proposal, blob_sha256, filename) DO NOTHING",
                rusqlite::params![proposal, sha, name, mime, size, now],
            )?;
            if added == 1 {
                tx.execute(
                    "UPDATE blobs SET refcount = refcount + 1 WHERE sha256 = ?1",
                    [&sha],
                )?;
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

struct Published {
    result: String,
    kind: &'static str,
    id: Id,
}

#[allow(clippy::too_many_arguments)]
async fn publish_copy(
    st: &AppState,
    p: &Principal,
    team_owner: Id,
    team: &Db,
    team_space: &Space,
    source: &Source,
    proposal: &Proposal,
    path: Option<&str>,
    files: &[AttachmentDoc],
    files_hash: Option<String>,
    files_bytes: u64,
    copy_files: bool,
    replace: Option<Id>,
) -> Result<Published, ApiError> {
    let existing = find_shared(team, source).await?;
    let recovered = existing.is_some();
    let attribution = copy_attribution(p, proposal);
    let published = if let Some((kind, id)) = existing {
        let result = if kind == "node" {
            format!("n:{id}")
        } else {
            let copy = zam_store::get_entry(team, id).await?;
            format!("{}:{}", copy.kind.ref_letter(), copy.id)
        };
        Published {
            result,
            kind: if kind == "node" { "node" } else { "entry" },
            id,
        }
    } else if let Some(entry) = &source.entry {
        let mut data = entry["data"].clone();
        if let Some(object) = data.as_object_mut() {
            object.remove("refs");
        }
        let certainty = match entry["certainty"].as_str().and_then(Certainty::parse) {
            Some(Certainty::Axiom) => Some(Certainty::Theorem),
            other => other,
        };
        let kind = entry["kind"]
            .as_str()
            .and_then(EntryKind::parse)
            .ok_or_else(|| ApiError::Internal("снимок Team: неизвестный вид записи".into()))?;
        let status = entry["status"]
            .as_str()
            .and_then(EntryStatus::parse)
            .or(Some(EntryStatus::Active));
        let new = NewEntry {
            space_id: team_space.id,
            kind,
            title: entry["title"].as_str().unwrap_or_default().to_string(),
            body: entry["body"].as_str().unwrap_or_default().to_string(),
            data,
            area: None,
            tags: serde_json::from_value(entry["tags"].clone()).unwrap_or_default(),
            status,
            certainty,
            idempotency_key: None,
            triggers: source.triggers.clone(),
            links: Vec::new(),
            refs: Some(Vec::new()),
        };
        let copy = if let Some(old) = replace {
            zam_store::supersede_entry(team, old, None, new, &attribution)
                .await?
                .1
        } else {
            create_entry(team, new, &attribution).await?.0
        };
        Published {
            result: format!("{}:{}", copy.kind.ref_letter(), copy.id),
            kind: "entry",
            id: copy.id,
        }
    } else {
        let node = source.node.as_ref().ok_or(ApiError::NotFound)?;
        let raw_path = path
            .or_else(|| proposal.payload["path"].as_str())
            .or_else(|| node["path"].as_str())
            .ok_or_else(|| ApiError::Internal("снимок Team: нет пути заметки".into()))?;
        let copy = create_note(
            team,
            NewNote {
                space_id: team_space.id,
                path: NodePath::parse(raw_path)?,
                content: publication_note_text(&source.text),
                l0: node["l0"].as_str().map(str::to_string),
                attrib: attribution,
            },
        )
        .await?;
        Published {
            result: format!("n:{}", copy.id),
            kind: "node",
            id: copy.id,
        }
    };
    if copy_files && published.kind == "node" {
        copy_attachments(st, source, team_owner, team, published.id, files).await?;
    }
    if !recovered {
        insert_source(
            team,
            source,
            proposal,
            published.kind,
            published.id,
            &p.actor(),
            (files_hash, files_bytes),
        )
        .await?;
    }
    Ok(published)
}

fn review_source(team: Db, review: &Proposal) -> Result<Source, ApiError> {
    let target = review
        .targets
        .first()
        .ok_or_else(|| ApiError::Internal("рассмотрение Team без источника".into()))?;
    let id = target
        .target
        .split_once(':')
        .and_then(|(_, id)| id.parse::<Id>().ok())
        .ok_or_else(|| ApiError::Internal("рассмотрение Team: неверный источник".into()))?;
    let kind = review.payload["source_kind"]
        .as_str()
        .ok_or_else(|| ApiError::Internal("рассмотрение Team без source_kind".into()))?;
    let snapshot = &review.payload["snapshot"];
    Ok(Source {
        db: team,
        owner: review.payload["source_owner"]
            .as_str()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| ApiError::Internal("рассмотрение Team без владельца".into()))?,
        space: Space {
            id: review.payload["source_space"]
                .as_str()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| ApiError::Internal("рассмотрение Team без пространства".into()))?,
            kind: zam_store::SpaceKind::Knowledge,
            solution_guid: None,
            name: String::new(),
        },
        kind: if kind == "node" { "node" } else { "entry" },
        id,
        rev: target.rev,
        target: target.target.clone(),
        title: snapshot["title"].as_str().unwrap_or_default().to_string(),
        text: snapshot["text"].as_str().unwrap_or_default().to_string(),
        entry: (kind == "entry").then(|| snapshot["entry"].clone()),
        node: (kind == "node").then(|| snapshot["node"].clone()),
        triggers: serde_json::from_value(snapshot["triggers"].clone()).unwrap_or_default(),
    })
}

pub(crate) async fn accept_loaded(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    source_db: &Db,
    proposal: Proposal,
    path: Option<String>,
    ack_unverified: Vec<String>,
) -> Result<Json<Value>, ApiError> {
    let source = resolve_source(st, p, headers, &proposal.targets[0].target).await?;
    require_owner(p, &source)?;
    if source.rev != proposal.targets[0].rev {
        return Err(unprocessable(
            "stale",
            "источник изменился после предложения",
        ));
    }
    let mut acknowledged = proposal.payload["ack_unverified"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect::<Vec<_>>();
    acknowledged.extend(ack_unverified);
    acknowledged.sort();
    acknowledged.dedup();
    let files = check_attachments(st, &source, &acknowledged, true).await?;
    let files_hash = files_fingerprint(&files);
    if proposal.payload["files_hash"].as_str() != files_hash.as_deref() {
        return Err(unprocessable(
            "attachment_changed",
            "набор вложений изменился после предложения",
        ));
    }
    let files_bytes = files.iter().map(|f| f.size).sum::<u64>();
    let st_settings = settings(st).await?;
    if !st_settings.enabled {
        return Err(ApiError::TeamDisabled);
    }
    let proposer = proposal.payload["proposer"]
        .as_str()
        .and_then(|v| v.parse::<Id>().ok())
        .unwrap_or(source.owner);
    let proposer_role = st
        .system
        .team_role(proposer, st_settings.default_role)
        .await?;
    let confirmer = match p {
        Principal::User { user_id, .. } => *user_id,
        Principal::Admin { .. } => source.owner,
        Principal::Token(_) => return Err(ApiError::TeamWrite),
    };
    let confirmer_role = role(st, p, confirmer).await?;
    if !proposer_role.can_propose() && !confirmer_role.can_propose() {
        return Err(ApiError::TeamRole(confirmer_role.as_str()));
    }
    let (team_owner, team, team_space) = team_db(st).await?;
    let (similar_targets, similar) =
        team_matches(st, p, headers, &team, team_space.id, &source).await?;
    if review_requested(&st_settings, &proposal) || !similar_targets.is_empty() {
        let targets = if similar_targets.is_empty() {
            proposal.targets.clone()
        } else {
            similar_targets
        };
        let review = NewProposal {
            space: team_space.id,
            ptype: ProposalType::TeamReview,
            status: ProposalStatus::Proposed,
            targets,
            payload: json!({
                "proposal": format!("o:{}", proposal.id),
                "proposer": proposal.payload["proposer"],
                "confirmed_by": confirmer,
                "source_owner": source.owner,
                "source_space": source.space.id,
                "source_kind": source.kind,
                "snapshot": {
                    "title": source.title, "text": source.text,
                    "entry": source.entry, "node": source.node, "triggers": source.triggers,
                },
                "path": path.or_else(|| proposal.payload["path"].as_str().map(str::to_string)),
                "contradicts": proposal.payload["contradicts"],
                "supersedes": proposal.payload["supersedes"],
                "ack_unverified": acknowledged,
                "files": files_json(&files),
                "files_hash": files_hash,
                "files_bytes": files_bytes,
                "similar": similar["candidates"],
                "dedup": similar["dedup"],
            }),
            reason: proposal.reason.clone(),
            basis: proposal.basis.clone(),
            dedup_key: Some(pr::key_source_rev(
                ProposalType::TeamReview,
                &source.target,
                source.rev,
            )),
            author_kind: ProposalAuthor::Human,
            author: Some(confirmer.to_string()),
            work_id: None,
            session_id: None,
        };
        let review_id = match pr::insert(&team, review).await? {
            InsertOutcome::Inserted(id) | InsertOutcome::Existing(id) => id,
            InsertOutcome::Full => return Err(ApiError::TeamReviewsFull),
        };
        copy_review_files(st, &source, team_owner, &team, review_id, &files).await?;
        let result = format!("o:{review_id}");
        let decided = pr::decide(
            source_db,
            proposal.id,
            Decision {
                to: DecisionKind::Accepted,
                by: p.actor(),
                note: None,
                result_ref: Some(result.clone()),
                verified: false,
                space: None,
            },
        )
        .await?;
        let Decided::Done(proposal) = decided else {
            return Err(ApiError::Conflict {
                detail: "предложение уже закрыто".into(),
                extra: serde_json::Map::new(),
            });
        };
        return Ok(Json(json!({
            "proposal": super::proposals::proposal_json(p, &proposal, &super::proposals::spaces_of(source_db).await?),
            "state": "review", "result_ref": result,
        })));
    }

    let published = publish_copy(
        st,
        p,
        team_owner,
        &team,
        &team_space,
        &source,
        &proposal,
        path.as_deref(),
        &files,
        files_hash,
        files_bytes,
        true,
        None,
    )
    .await?;
    let result = published.result;
    let decided = pr::decide(
        source_db,
        proposal.id,
        Decision {
            to: DecisionKind::Accepted,
            by: p.actor(),
            note: None,
            result_ref: Some(result.clone()),
            verified: false,
            space: None,
        },
    )
    .await?;
    let Decided::Done(proposal) = decided else {
        return Err(ApiError::Conflict {
            detail: "предложение уже закрыто".into(),
            extra: serde_json::Map::new(),
        });
    };
    Ok(Json(json!({
        "proposal": super::proposals::proposal_json(p, &proposal, &super::proposals::spaces_of(source_db).await?),
        "state": "published", "result_ref": result,
    })))
}

async fn team_counts(db: &Db, reviews: bool) -> Result<Value, ApiError> {
    db.read(move |c| {
        let number = |sql: &str| -> Result<i64, rusqlite::Error> {
            c.query_row(sql, [], |r| r.get(0))
        };
        let mut v = json!({
            "entries": number("SELECT count(*) FROM entries WHERE kind = 'insight' AND deleted_at IS NULL")?,
            "terms": number("SELECT count(*) FROM entries WHERE kind = 'term' AND deleted_at IS NULL")?,
            "notes": number("SELECT count(*) FROM nodes WHERE kind = 'note' AND deleted_at IS NULL")?,
            "files": number("SELECT count(*) FROM attachment_docs WHERE deleted_at IS NULL")?,
            "files_bytes": number("SELECT coalesce(sum(a.size), 0) FROM attachment_docs d
                LEFT JOIN attachments a ON a.node_id = d.node_id
                    AND a.blob_sha256 = d.blob_sha256 AND a.filename = d.filename
                WHERE d.deleted_at IS NULL")?,
        });
        if reviews {
            v["reviews"] = json!(number(
                "SELECT count(*) FROM proposals WHERE type = 'team_review' AND status = 'proposed'"
            )?);
        }
        Ok(v)
    })
    .await
    .map_err(ApiError::from)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReturnBody {
    #[serde(rename = "ref")]
    reference: String,
    reason: String,
}

/// `POST /team/return`: отзыв копии без изменения источника.
pub async fn return_copy(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Json(body): Json<ReturnBody>,
) -> Result<Json<Value>, ApiError> {
    if !p.is_human() {
        return Err(ApiError::TeamWrite);
    }
    let reason = body.reason.trim();
    if reason.is_empty() || reason.chars().count() > 2000 {
        return Err(ApiError::BadRequest("reason: от 1 до 2000 символов".into()));
    }
    let user = crate::auth::target_user(&st, &p, &headers).await?;
    let (letter, raw) = body
        .reference
        .split_once(':')
        .ok_or_else(|| ApiError::BadRequest("ref: <буква>:<id>".into()))?;
    let id: Id = raw
        .parse()
        .map_err(|_| ApiError::BadRequest("ref: неверный id".into()))?;
    let kind = if letter == "n" {
        "node"
    } else if zam_store::is_entry_ref_letter(letter) {
        "entry"
    } else {
        return Err(ApiError::BadRequest(
            "ref: запись или заметка команды".into(),
        ));
    };
    let (_, team, _) = team_db(&st).await?;
    let row = {
        let kind = kind.to_string();
        team.read(move |c| {
            Ok(c.query_row(
                "SELECT proposer, returned_at FROM team_sources
                     WHERE target_kind = ?1 AND target_id = ?2",
                rusqlite::params![kind, id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?)
        })
        .await?
        .ok_or(ApiError::NotFound)?
    };
    if row.1.is_some() {
        return Ok(Json(json!({"ref": body.reference, "state": "returned"})));
    }
    let proposer = row.0.parse::<Id>().ok();
    let moderator = role(&st, &p, user.id).await?.can_moderate();
    if !moderator && proposer != Some(user.id) {
        return Err(ApiError::Denied(
            "вернуть может автор своей публикации или модератор".into(),
        ));
    }
    let reason = format!("возвращено автору: {reason}");
    if kind == "node" {
        zam_store::delete_node(&team, id, AuthorKind::Human).await?;
    } else {
        let mut attribution = Attribution::new(AuthorKind::Human);
        attribution.user_id = Some(user.id);
        attribution.message = Some(reason.clone());
        zam_store::retract_entry(&team, id, None, &reason, &attribution).await?;
    }
    team.write(move |tx| {
        tx.execute(
            "UPDATE team_sources SET returned_at = ?3 WHERE target_kind = ?1 AND target_id = ?2",
            rusqlite::params![kind, id, zam_store::time::fmt_ts(zam_store::time::now())],
        )?;
        Ok(())
    })
    .await?;
    st.index.notify();
    st.system
        .audit(
            &p.actor(),
            Some(user.id),
            "team.return",
            Some(&body.reference),
            None,
            json!({"ref": body.reference}),
        )
        .await?;
    Ok(Json(json!({"ref": body.reference, "state": "returned"})))
}

/// `GET /team`: состояние, роль и числа доступной общей памяти.
pub async fn get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let user = crate::auth::target_user(&st, &p, &headers).await?;
    let settings = settings(&st).await?;
    let role = if settings.enabled && scope_allows_team(&p) {
        role(&st, &p, user.id).await?
    } else {
        TeamRole::None
    };
    let counts = if settings.enabled && role.can_read() {
        let (_, db, _) = team_db(&st).await?;
        team_counts(&db, role.can_moderate()).await?
    } else {
        json!({"entries": 0, "terms": 0, "notes": 0, "files": 0, "files_bytes": 0})
    };
    Ok(Json(json!({
        "enabled": settings.enabled,
        "name": settings.name,
        "role": role.as_str(),
        "can_propose": role.can_propose(),
        "can_moderate": role.can_moderate(),
        "counts": counts,
    })))
}

/// `GET /admin/team`.
pub async fn admin_get(_: AdminOnly, State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!(settings(&st).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchSettings {
    rev: u64,
    enabled: Option<bool>,
    name: Option<String>,
    default_role: Option<String>,
    review_all: Option<bool>,
}

/// `PATCH /admin/team`: оптимистичная правка настройки `team` администратором.
pub async fn admin_patch(
    _: AdminOnly,
    State(st): State<AppState>,
    p: Principal,
    Json(body): Json<PatchSettings>,
) -> Result<Json<Value>, ApiError> {
    let before = settings(&st).await?;
    let result = st
        .system
        .update_setting("team", move |old| {
            let old = match old {
                Some(v) => match serde_json::from_value::<TeamSettings>(v) {
                    Ok(v) => v,
                    Err(e) => {
                        return (
                            None,
                            Err(ApiError::Internal(format!("настройка team: {e}"))),
                        );
                    }
                },
                None => TeamSettings::default(),
            };
            if old.rev != body.rev {
                let mut extra = serde_json::Map::new();
                extra.insert("code".into(), json!("settings_changed"));
                extra.insert("rev".into(), json!(old.rev));
                return (
                    None,
                    Err(ApiError::Conflict {
                        detail: "настройки команды изменились: перечитайте GET /admin/team".into(),
                        extra,
                    }),
                );
            }
            let mut next = old.clone();
            if let Some(v) = body.enabled {
                next.enabled = v;
            }
            if let Some(v) = body.name {
                let name = v.trim();
                if name.is_empty() || name.chars().count() > 100 {
                    return (
                        None,
                        Err(ApiError::BadRequest("name: от 1 до 100 символов".into())),
                    );
                }
                next.name = name.to_string();
            }
            if let Some(v) = body.default_role.as_deref() {
                let Some(role) = TeamRole::parse(v) else {
                    return (
                        None,
                        Err(ApiError::BadRequest(
                            "default_role: none | read | write".into(),
                        )),
                    );
                };
                if role == TeamRole::Moderate {
                    return (
                        None,
                        Err(ApiError::BadRequest(
                            "default_role: moderate назначается только явно".into(),
                        )),
                    );
                }
                next.default_role = role;
            }
            if let Some(v) = body.review_all {
                next.review_all = v;
            }
            next.rev = next.rev.saturating_add(1);
            (Some(json!(next.clone())), Ok(next))
        })
        .await??;
    let mut changes = Vec::new();
    if before.enabled != result.enabled {
        changes.push("enabled");
    }
    if before.name != result.name {
        changes.push("name");
    }
    if before.default_role != result.default_role {
        changes.push("default_role");
    }
    if before.review_all != result.review_all {
        changes.push("review_all");
    }
    if result.enabled {
        st.system.ensure_team().await?;
    }
    st.system
        .audit(
            &p.actor(),
            Some(st.admin_id),
            "team.settings",
            Some("team"),
            None,
            json!({"changes": changes, "rev": result.rev}),
        )
        .await?;
    Ok(Json(json!(result)))
}

/// `GET /admin/team/members`.
pub async fn members(_: AdminOnly, State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let settings = settings(&st).await?;
    let items = st.system.team_members(settings.default_role).await?;
    Ok(Json(json!({"members": items})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberRole {
    role: String,
}

/// `PUT /admin/team/members/{user_id}`.
pub async fn set_member(
    _: AdminOnly,
    State(st): State<AppState>,
    p: Principal,
    Path(user): Path<String>,
    Json(body): Json<MemberRole>,
) -> Result<Json<Value>, ApiError> {
    let user: Id = user
        .parse()
        .map_err(|_| ApiError::BadRequest("user_id: неверный id".into()))?;
    let role = TeamRole::parse(&body.role)
        .ok_or_else(|| ApiError::BadRequest("role: none | read | write | moderate".into()))?;
    let old = st
        .system
        .team_role(user, settings(&st).await?.default_role)
        .await?;
    st.system.set_team_role(user, role, st.admin_id).await?;
    st.system
        .audit(
            &p.actor(),
            Some(st.admin_id),
            "team.member.role",
            Some(&format!("u:{user}")),
            None,
            json!({"user": user, "from": old.as_str(), "to": role.as_str()}),
        )
        .await?;
    Ok(Json(json!({"user": user, "role": role.as_str()})))
}

#[derive(Debug, Clone)]
struct ReviewFile {
    sha: String,
    name: String,
    mime: String,
    size: u64,
}

async fn review_files(team: &Db, review: Id) -> Result<Vec<ReviewFile>, ApiError> {
    team.read(move |c| {
        let mut st = c.prepare_cached(
            "SELECT blob_sha256, filename, mime, size FROM team_review_files
             WHERE proposal = ?1 ORDER BY filename, blob_sha256",
        )?;
        let proposal = format!("o:{review}");
        let rows = st.query_map([proposal], |r| {
            Ok(ReviewFile {
                sha: r.get(0)?,
                name: r.get(1)?,
                mime: r.get(2)?,
                size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .await
    .map_err(ApiError::from)
}

async fn release_review_files(team: &Db, review: Id) -> Result<(), ApiError> {
    let files = review_files(team, review).await?;
    team.write(move |tx| {
        let proposal = format!("o:{review}");
        for file in files {
            let deleted = tx.execute(
                "DELETE FROM team_review_files WHERE proposal = ?1 AND blob_sha256 = ?2
                    AND filename = ?3",
                rusqlite::params![proposal, file.sha, file.name],
            )?;
            if deleted == 1 {
                tx.execute(
                    "UPDATE blobs SET refcount = max(refcount - 1, 0) WHERE sha256 = ?1",
                    [&file.sha],
                )?;
            }
        }
        Ok(())
    })
    .await?;
    Ok(())
}

async fn move_review_files(
    st: &AppState,
    team_owner: Id,
    team: &Db,
    review: Id,
    target: Id,
) -> Result<(), ApiError> {
    let files = review_files(team, review).await?;
    if files.is_empty() {
        return Ok(());
    }
    let store = BlobStore::new(&st.data_dir.blobs_dir(), team_owner);
    let _share = store.share().await;
    for file in files {
        let kind = super::blobs::sniff_blob(
            store.path_of(&file.sha),
            file.name.clone(),
            st.cfg.docs.limits(),
        )
        .await;
        let intake = DocIntake::classify(kind, file.size, st.cfg.docs.limits().max_bytes);
        zam_store::attach(
            team,
            target,
            &file.sha,
            file.size,
            &file.name,
            &file.mime,
            intake,
            AuthorKind::Human,
        )
        .await?;
        team.write(move |tx| {
            let proposal = format!("o:{review}");
            let deleted = tx.execute(
                "DELETE FROM team_review_files WHERE proposal = ?1 AND blob_sha256 = ?2
                    AND filename = ?3",
                rusqlite::params![proposal, file.sha, file.name],
            )?;
            if deleted == 1 {
                tx.execute(
                    "UPDATE blobs SET refcount = max(refcount - 1, 0) WHERE sha256 = ?1",
                    [&file.sha],
                )?;
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

async fn require_moderator(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
) -> Result<Id, ApiError> {
    if !p.is_human() {
        return Err(ApiError::TeamWrite);
    }
    let user = crate::auth::target_user(st, p, headers).await?.id;
    if role(st, p, user).await?.can_moderate() {
        Ok(user)
    } else {
        Err(ApiError::TeamRole(role(st, p, user).await?.as_str()))
    }
}

async fn load_review(team: &Db, raw: &str) -> Result<Proposal, ApiError> {
    let id = raw
        .trim()
        .strip_prefix("o:")
        .unwrap_or(raw.trim())
        .parse::<Id>()
        .map_err(|_| ApiError::BadRequest("review: o:<id>".into()))?;
    let review = pr::get(team, id).await?.ok_or(ApiError::NotFound)?;
    if review.ptype != ProposalType::TeamReview {
        return Err(ApiError::NotFound);
    }
    Ok(review)
}

#[derive(Deserialize)]
pub struct ReviewsQuery {
    status: Option<String>,
    limit: Option<usize>,
}

/// `GET /team/reviews`.
pub async fn reviews(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Query(q): Query<ReviewsQuery>,
) -> Result<Json<Value>, ApiError> {
    require_moderator(&st, &p, &headers).await?;
    let (_, team, _) = team_db(&st).await?;
    let status = q
        .status
        .as_deref()
        .map(|s| {
            ProposalStatus::parse(s)
                .ok_or_else(|| ApiError::BadRequest("status: неверный статус".into()))
        })
        .transpose()?;
    let items = pr::list(
        &team,
        pr::ListFilter {
            ptype: ProposalType::TeamReview,
            status,
            author_kind: None,
            limit: q.limit.unwrap_or(50).clamp(1, 200),
        },
    )
    .await?;
    let spaces = super::proposals::spaces_of(&team).await?;
    Ok(Json(json!({
        "reviews": items.iter().map(|x| super::proposals::proposal_json(&p, x, &spaces)).collect::<Vec<_>>()
    })))
}

/// `GET /team/reviews/{id}`.
pub async fn review_get(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_moderator(&st, &p, &headers).await?;
    let (_, team, _) = team_db(&st).await?;
    let review = load_review(&team, &id).await?;
    let spaces = super::proposals::spaces_of(&team).await?;
    let mut card = super::proposals::proposal_json(&p, &review, &spaces);
    card["similar"] = review.payload["similar"].clone();
    card["dedup"] = review.payload["dedup"].clone();
    card["files"] = json!(
        review_files(&team, review.id)
            .await?
            .iter()
            .map(|f| json!({
                "sha256": f.sha, "name": f.name, "mime": f.mime, "size": f.size,
            }))
            .collect::<Vec<_>>()
    );
    Ok(Json(card))
}

pub async fn review_file(
    State(st): State<AppState>,
    p: Principal,
    method: Method,
    headers: HeaderMap,
    Path((id, sha, filename)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    require_moderator(&st, &p, &headers).await?;
    super::blobs::check_sha(&sha)?;
    let (owner, team, _) = team_db(&st).await?;
    let review = load_review(&team, &id).await?;
    let file = review_files(&team, review.id)
        .await?
        .into_iter()
        .find(|file| file.sha == sha && file.name == filename)
        .ok_or(ApiError::NotFound)?;
    super::blobs::serve(&st, owner, &sha, &filename, &file.mime, method, &headers).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecision {
    action: String,
    target: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    text: Option<String>,
    link: Option<String>,
    note: Option<String>,
}

fn review_target(raw: &str) -> Result<(&'static str, Id), ApiError> {
    let (letter, id) = raw
        .split_once(':')
        .ok_or_else(|| ApiError::BadRequest("target: <буква>:<id>".into()))?;
    let id = id
        .parse()
        .map_err(|_| ApiError::BadRequest("target: неверный id".into()))?;
    if letter == "n" {
        Ok(("node", id))
    } else if zam_store::is_entry_ref_letter(letter) {
        Ok(("entry", id))
    } else {
        Err(ApiError::BadRequest(
            "target: запись или заметка команды".into(),
        ))
    }
}

fn review_publication(review: &Proposal) -> Result<Proposal, ApiError> {
    let original = review.payload["proposal"]
        .as_str()
        .and_then(|v| v.strip_prefix("o:"))
        .and_then(|v| v.parse::<Id>().ok())
        .ok_or_else(|| ApiError::Internal("рассмотрение Team без исходного предложения".into()))?;
    let mut publication = review.clone();
    publication.id = original;
    Ok(publication)
}

async fn retract_review_target(
    team: &Db,
    kind: &str,
    id: Id,
    user: Id,
    reason: &str,
) -> Result<(), ApiError> {
    if kind == "node" {
        zam_store::delete_node(team, id, AuthorKind::Human).await?;
    } else {
        let mut attribution = Attribution::new(AuthorKind::Human);
        attribution.user_id = Some(user);
        zam_store::retract_entry(team, id, None, reason, &attribution).await?;
    }
    Ok(())
}

async fn add_review_links(
    team: &Db,
    review: &Proposal,
    result: &str,
    raw_kind: &str,
    target: Option<&str>,
    moderator: Id,
) -> Result<(), ApiError> {
    let kind = match raw_kind {
        "contradicts" => EdgeType::Contradicts,
        "relates_to" => EdgeType::RelatesTo,
        _ => {
            return Err(ApiError::BadRequest(
                "link: contradicts | relates_to".into(),
            ));
        }
    };
    let (source_kind, source_id) = review_target(result)?;
    let src = zam_core::TargetRef {
        kind: if source_kind == "node" {
            zam_core::TargetKind::Node
        } else {
            zam_core::TargetKind::Entry
        },
        id: source_id,
    };
    let mut targets = review.payload["contradicts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect::<Vec<_>>();
    if let Some(target) = target {
        targets.push(target.to_string());
    }
    targets.sort();
    targets.dedup();
    let mut attribution = Attribution::new(AuthorKind::Human);
    attribution.user_id = Some(moderator);
    attribution.message = Some(format!("связь из рассмотрения o:{}", review.id));
    for target in targets {
        let (target_kind, target_id) = review_target(&target)?;
        let dst = zam_core::TargetRef {
            kind: if target_kind == "node" {
                zam_core::TargetKind::Node
            } else {
                zam_core::TargetKind::Entry
            },
            id: target_id,
        };
        if src != dst {
            team.add_edge(NewEdge { src, dst, kind }, &attribution)
                .await?;
        }
    }
    Ok(())
}

/// `POST /team/reviews/{id}/decide`.
pub async fn review_decide(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ReviewDecision>,
) -> Result<Json<Value>, ApiError> {
    let moderator = require_moderator(&st, &p, &headers).await?;
    let _one = super::proposals::DECIDING.lock().await;
    let (team_owner, team, team_space) = team_db(&st).await?;
    let review = load_review(&team, &id).await?;
    if review.status != ProposalStatus::Proposed {
        return Err(unprocessable("not_open", "рассмотрение уже закрыто"));
    }
    let source = review_source(team.clone(), &review)?;
    let files = review_files(&team, review.id).await?;
    let action = body.action.as_str();
    let mut result_ref = None;
    if action == "decline" {
        release_review_files(&team, review.id).await?;
    } else if action == "append" {
        let target = body
            .target
            .as_deref()
            .ok_or_else(|| ApiError::BadRequest("target: обязателен у append".into()))?;
        let target = check_team_ref(&team, target).await?;
        let (kind, target_id) = review_target(&target)?;
        let text = body.text.as_deref().unwrap_or(&source.text);
        if text.trim().is_empty() {
            return Err(ApiError::Unprocessable("text: пустой текст".into()));
        }
        super::secrets::reject(text, None)?;
        let mut attribution = Attribution::new(AuthorKind::Human);
        attribution.user_id = Some(moderator);
        attribution.message = Some(format!("из рассмотрения o:{}", review.id));
        if kind == "node" {
            let (rev, old) = node_content(&team, target_id, None).await?;
            let content = format!("{}\n\n{}", old.trim_end(), text.trim());
            zam_store::update_note(&team, target_id, rev, content, None, attribution)
                .await
                .map_err(|e| ApiError::Unprocessable(e.to_string()))?;
        } else {
            if !files.is_empty() {
                return Err(invalid(
                    "attachments_target",
                    "файлы дописываются только к заметке",
                ));
            }
            zam_store::update_entry(
                &team,
                target_id,
                None,
                EntryPatch {
                    append_body: Some(text.to_string()),
                    reason: attribution.message.clone(),
                    human_edit: true,
                    ..EntryPatch::default()
                },
                &attribution,
            )
            .await?;
        }
        if kind == "node" {
            move_review_files(&st, team_owner, &team, review.id, target_id).await?;
        }
        result_ref = Some(target);
    } else if matches!(action, "publish" | "replace" | "merge") {
        if source.kind == "entry" && !files.is_empty() {
            return Err(invalid(
                "attachments_target",
                "вложения возможны только у заметки",
            ));
        }
        let mut source = source;
        if action == "merge" {
            let text = body
                .text
                .as_deref()
                .ok_or_else(|| ApiError::BadRequest("text: обязателен у merge".into()))?;
            super::secrets::reject(text, None)?;
            source.text = text.to_string();
            if let Some(entry) = &mut source.entry {
                entry["body"] = json!(text);
            }
        }
        let targets = if action == "replace" {
            vec![
                body.target
                    .as_deref()
                    .ok_or_else(|| ApiError::BadRequest("target: обязателен у replace".into()))?
                    .to_string(),
            ]
        } else if action == "merge" {
            if body.targets.is_empty() {
                return Err(ApiError::BadRequest(
                    "targets: не меньше одной цели у merge".into(),
                ));
            }
            body.targets.clone()
        } else {
            Vec::new()
        };
        let mut replace = None;
        if let Some(first) = targets.first() {
            let checked = check_team_ref(&team, first).await?;
            let (kind, id) = review_target(&checked)?;
            if kind == "entry" && source.kind == "entry" {
                replace = Some(id);
            }
        }
        let published = publish_copy(
            &st,
            &p,
            team_owner,
            &team,
            &team_space,
            &source,
            &review_publication(&review)?,
            review.payload["path"].as_str(),
            &[],
            review.payload["files_hash"].as_str().map(str::to_string),
            review.payload["files_bytes"].as_u64().unwrap_or(0),
            false,
            replace,
        )
        .await?;
        if published.kind == "node" {
            move_review_files(&st, team_owner, &team, review.id, published.id).await?;
        }
        for target in targets.iter().skip(1) {
            let target = check_team_ref(&team, target).await?;
            let (kind, id) = review_target(&target)?;
            retract_review_target(&team, kind, id, moderator, "объединено модератором").await?;
        }
        if replace.is_none()
            && let Some(first) = targets.first()
        {
            let target = check_team_ref(&team, first).await?;
            let (kind, id) = review_target(&target)?;
            retract_review_target(&team, kind, id, moderator, "заменено модератором").await?;
        }
        result_ref = Some(published.result);
    } else {
        return Err(ApiError::BadRequest(
            "action: publish | replace | merge | append | decline".into(),
        ));
    }
    if let Some(link) = body.link.as_deref() {
        if action != "publish" {
            return Err(ApiError::BadRequest(
                "link: только у действия publish".into(),
            ));
        }
        let result = result_ref
            .as_deref()
            .ok_or_else(|| ApiError::BadRequest("publish: нет записи для связи".into()))?;
        add_review_links(
            &team,
            &review,
            result,
            link,
            body.target.as_deref(),
            moderator,
        )
        .await?;
    }
    let decided = pr::decide(
        &team,
        review.id,
        Decision {
            to: if action == "decline" {
                DecisionKind::Declined
            } else {
                DecisionKind::Accepted
            },
            by: p.actor(),
            note: body.note,
            result_ref: result_ref.clone(),
            verified: false,
            space: None,
        },
    )
    .await?;
    let Decided::Done(review) = decided else {
        return Err(unprocessable("not_open", "рассмотрение уже закрыто"));
    };
    st.index.notify();
    st.system
        .audit(
            &p.actor(),
            Some(moderator),
            "team.review.decide",
            Some(&format!("o:{}", review.id)),
            None,
            json!({"id": format!("o:{}", review.id), "action": action,
                "targets": body.targets, "target": body.target, "link": body.link}),
        )
        .await?;
    let spaces = super::proposals::spaces_of(&team).await?;
    Ok(Json(json!({
        "review": super::proposals::proposal_json(&p, &review, &spaces),
        "state": review.status.as_str(), "result_ref": result_ref,
    })))
}
