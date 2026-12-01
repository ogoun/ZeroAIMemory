//! Проверка похожих без записи (M8.7, задача 6): `POST /spaces/{space}/entries/similar` — что
//! уже лежит в памяти рядом с будущим insight. Её зовёт перенос встроенной памяти агентов
//! (`zam agent-memory import`, шаг `zam init`): запись с кандидатами не пишется, а показывается
//! человеку как «возможный дубль» — и в `--dry-run`.
//!
//! - **Тело** ([`SimilarReq`]): `title`, `body` (как у записи insight), `area` (без неё — заголовок
//!   `X-Zam-Area`), `scope: solution | global`, `min_score` (порог просмотра, по умолчанию
//!   `insights.similar_threshold`; от [`MIN_SCORE_FLOOR`] до 1), `limit` (по умолчанию
//!   [`LIMIT_DEFAULT`], до [`LIMIT_MAX`]). Лишнее поле — 400.
//! - **Доступ** — как у записи insight ([`super::insights::target_scope`]): пространство пути на
//!   запись (решение или Knowledge), `scope: global` — Knowledge пользователя запроса; Rules и
//!   Human — 422, чужое — 403/404. Ничего не пишет и записью в память не считается.
//! - **Где ищет** (один `embed_query(title + "\n" + body)`, как у дедупликации [`super::insights::dedup`]):
//!   действующие (`active`, `revisit`) insight пространства записи той же области (без
//!   `superseded`/`retracted`, проверка по SQLite) и второго пространства — Knowledge
//!   пользователя при записи в решение, решения пути при `scope: global`; заметки этих
//!   пространств; заметки Rules пользователя
//!   ([`crate::works::rules::rules_near`]). Кандидат — dense-косинус не ниже `min_score` или тот же
//!   нормализованный заголовок (у insight — заголовок записи, у правила — его первый заголовок
//!   Markdown; у заметок заголовок не сравнивается).
//! - **Ответ** 200 `{dedup: "full" | "degraded", min_score, dedup_threshold, candidates: [{id,
//!   ref: "i:<id>" | "n:<id>", kind: insight | note | rule, space: solution | knowledge | rules,
//!   title, path, status, certainty, insight_kind, reason: title | vector, score}]}` — совпавшие по
//!   заголовку первыми, затем по убыванию оценки, не больше `limit`. Без модели или при сбое
//!   векторного канала — `dedup: "degraded"`: только заголовки insight и правил. `dedup_threshold`
//!   — порог отказа записи (409 `possible-duplicate`): кандидат-insight с оценкой не ниже него
//!   запись не пропустит без `force`. Заголовки агенту — с маской секретов.
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{Id, TargetKind};
use zam_index::{VectorFilter, VectorScope};
use zam_store::{
    Certainty, DEDUP_CANDIDATES_MAX, Db, EntryKind, NodeKind, SpaceKind, get_entry, get_node,
    normalize_area, title_duplicates,
};

use super::agent_view;
use super::entries::{check_size, check_title, unprocessable};
use super::insights::{InsightNear, best_dense, dedup_dense, target_scope};
use super::json_body;
use super::scope::{Mode, space_scope};
use crate::app::AppState;
use crate::attrib::attribution;
use crate::auth::Principal;
use crate::error::ApiError;
use crate::works::rules::rules_near;

/// Кандидатов в ответе по умолчанию.
pub const LIMIT_DEFAULT: usize = 10;
/// Кандидатов в ответе — не больше.
pub const LIMIT_MAX: usize = 20;
/// Порог просмотра из запроса — не ниже: ниже на bge-m3 идут несвязанные тексты (калибровка
/// задачи 6 M8.7 — комментарий к `insights.similar_threshold`).
pub const MIN_SCORE_FLOOR: f32 = 0.5;

/// Тело `POST /spaces/{space}/entries/similar`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimilarReq {
    title: String,
    #[serde(default)]
    body: String,
    area: Option<String>,
    /// `solution` | `global` — как у записи insight.
    scope: Option<String>,
    min_score: Option<f32>,
    limit: Option<usize>,
}

/// Кандидат ответа.
#[derive(Debug, Clone)]
struct Cand {
    id: Id,
    /// `insight` | `note` | `rule`.
    kind: &'static str,
    /// `solution` | `knowledge` | `rules`.
    space: &'static str,
    title: String,
    path: Option<String>,
    status: Option<&'static str>,
    certainty: Option<Certainty>,
    insight_kind: Option<String>,
    reason: &'static str,
    score: Option<f32>,
}

impl Cand {
    fn json(&self) -> Value {
        let prefix = if self.kind == "insight" { "i" } else { "n" };
        json!({
            "id": self.id,
            "ref": format!("{prefix}:{}", self.id),
            "kind": self.kind,
            "space": self.space,
            "title": self.title,
            "path": self.path,
            "status": self.status,
            "certainty": self.certainty,
            "insight_kind": self.insight_kind,
            "reason": self.reason,
            "score": self.score,
        })
    }
}

/// Пространство поиска: база, владелец базы, пространство и метка в ответе.
struct Place {
    db: Db,
    owner: Id,
    space: Id,
    label: &'static str,
}

/// `POST /spaces/{space}/entries/similar` (см. модуль).
pub async fn similar(
    State(st): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    Path(space): Path<String>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let req: SimilarReq = json_body(body)?;
    let sc = target_scope(&st, &p, &headers, &space, req.scope.as_deref()).await?;
    check_title(&req.title)?;
    check_size(&st, &req.body)?;
    let min_score = match req.min_score {
        None => st.cfg.insights.similar_threshold,
        Some(s) if s.is_finite() && (MIN_SCORE_FLOOR..=1.0).contains(&s) => s,
        Some(_) => {
            return Err(unprocessable(format!(
                "min_score: от {MIN_SCORE_FLOOR} до 1"
            )));
        }
    };
    let limit = match req.limit {
        None => LIMIT_DEFAULT,
        Some(n) if (1..=LIMIT_MAX).contains(&n) => n,
        Some(_) => return Err(unprocessable(format!("limit: от 1 до {LIMIT_MAX}"))),
    };
    let area = req
        .area
        .clone()
        .or_else(|| attribution(&p, &headers, None).ok().and_then(|a| a.area));
    let area = normalize_area(area.as_deref());

    // пространства insight и заметок: записи и — при записи в решение — Knowledge пользователя
    let label = |k: SpaceKind| match k {
        SpaceKind::Knowledge => "knowledge",
        _ => "solution",
    };
    let mut places = vec![Place {
        db: sc.db.clone(),
        owner: sc.owner,
        space: sc.space.id,
        label: label(sc.space.kind),
    }];
    // второе пространство: при записи в решение — Knowledge пользователя, при `scope: global` из
    // решения — само решение пути (на чтение оно уже проверено)
    let other = if sc.space.kind == SpaceKind::Solution {
        space_scope(&st, &p, &headers, "knowledge", Mode::Read)
            .await
            .ok()
    } else {
        space_scope(&st, &p, &headers, &space, Mode::Read)
            .await
            .ok()
            .filter(|s| s.space.kind == SpaceKind::Solution)
    };
    if let Some(o) = other {
        places.push(Place {
            db: o.db,
            owner: o.owner,
            space: o.space.id,
            label: label(o.space.kind),
        });
    }
    let rules = space_scope(&st, &p, &headers, "rules", Mode::Read)
        .await
        .ok();

    let dense = dedup_dense(&st, &req.title, &req.body).await;
    let mut full = dense.is_some();
    let mut out: Vec<Cand> = Vec::new();
    for pl in &places {
        let mut found = title_duplicates(&pl.db, pl.space, &req.title, area.as_deref()).await?;
        if let Some(d) = &dense {
            let near = InsightNear {
                db: &pl.db,
                owner: pl.owner,
                space: pl.space,
                area: &area,
            };
            let max = limit.max(DEDUP_CANDIDATES_MAX);
            full &= near.candidates(&st, d, min_score, max, &mut found).await?;
        }
        for c in found {
            // вид insight (`data.kind`) — для человека: решение, ловушка …
            let insight_kind = match get_entry(&pl.db, c.id).await {
                Ok(e) if e.kind == EntryKind::Insight => e
                    .data
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                _ => None,
            };
            out.push(Cand {
                id: c.id,
                kind: "insight",
                space: pl.label,
                title: c.title,
                path: None,
                status: Some(c.status.as_str()),
                certainty: c.certainty,
                insight_kind,
                reason: c.reason,
                score: c.score,
            });
        }
        if let Some(d) = &dense {
            match notes_near(&st, pl, d, min_score).await? {
                Some(mut n) => out.append(&mut n),
                None => full = false,
            }
        }
    }
    if let Some(r) = &rules {
        let (near, vector) = rules_near(
            &st,
            &r.db,
            r.owner,
            r.space.id,
            &req.title,
            dense.as_deref(),
            min_score,
        )
        .await?;
        full &= vector;
        out.extend(near.into_iter().map(|x| Cand {
            id: x.node.id,
            kind: "rule",
            space: "rules",
            title: x.title,
            path: Some(x.node.path),
            status: None,
            certainty: x.node.certainty,
            insight_kind: None,
            reason: x.reason,
            score: x.score,
        }));
    }
    // совпавшие по заголовку без оценки — первыми, затем сильнейшие
    out.sort_by(|a, b| {
        b.score
            .unwrap_or(f32::INFINITY)
            .total_cmp(&a.score.unwrap_or(f32::INFINITY))
            .then(a.id.cmp(&b.id))
    });
    out.truncate(limit);
    for c in &mut out {
        agent_view::view_in_place(&p, &mut c.title);
    }
    let mode = if full { "full" } else { "degraded" };
    Ok(Json(json!({
        "dedup": mode,
        "min_score": min_score,
        "dedup_threshold": st.cfg.insights.dedup_threshold,
        "candidates": out.iter().map(Cand::json).collect::<Vec<_>>(),
    })))
}

/// Живые заметки пространства `pl` с dense-косинусом к `dense` не ниже `min_score` (проверка по
/// SQLite: точка могла пережить удаление или перенос); `None` — векторный поиск не удался.
async fn notes_near(
    st: &AppState,
    pl: &Place,
    dense: &[f32],
    min_score: f32,
) -> Result<Option<Vec<Cand>>, ApiError> {
    let filter = VectorFilter {
        scopes: vec![VectorScope {
            user_id: pl.owner,
            space_ids: vec![pl.space],
        }],
        kinds: vec!["note".into()],
        ..VectorFilter::default()
    };
    let Some(best) = best_dense(st, dense, &filter, TargetKind::Node).await else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (id, score) in best.into_iter().filter(|h| h.1 >= min_score) {
        let n = match get_node(&pl.db, id).await {
            Ok(n) => n,
            Err(zam_store::StoreError::NotFound) => continue,
            Err(e) => return Err(e.into()),
        };
        if n.deleted_at.is_some() || n.kind != NodeKind::Note || n.space_id != pl.space {
            continue;
        }
        let title =
            n.l0.clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| n.name.clone());
        out.push(Cand {
            id: n.id,
            kind: "note",
            space: pl.label,
            title,
            path: Some(n.path),
            status: None,
            certainty: n.certainty,
            insight_kind: None,
            reason: "vector",
            score: Some(score),
        });
    }
    Ok(Some(out))
}
