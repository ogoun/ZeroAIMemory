//! Проверка похожих без записи (M8.7, задача 6): `POST /spaces/{space}/entries/similar` — что
//! уже лежит в памяти рядом с будущим insight. Её зовёт перенос встроенной памяти агентов
//! (`zam agent-memory import`, шаг `zam init`): запись с кандидатами не пишется, а показывается
//! человеку как «возможный дубль» — и в `--dry-run`.
//!
//! - **Тело** ([`SimilarReq`]): `title`, `body` (как у записи insight), `area` (без неё — заголовок
//!   `X-Zam-Area`), `scope: solution | global`, `min_score` (порог просмотра dense, по умолчанию
//!   `insights.similar_threshold`; от [`MIN_SCORE_FLOOR`] до 1; порог единиц — на
//!   `features::UNIT_OFFSET` ниже), `limit` (по умолчанию [`LIMIT_DEFAULT`], до [`LIMIT_MAX`]),
//!   `rerank` (кросс-энкодер, по умолчанию нет), `trace` (и кандидаты без вердикта — разбор и
//!   калибровка). Лишнее поле — 400.
//! - **Доступ** — как у записи insight (`super::insights::target_scope`): пространство пути на
//!   запись (решение или Knowledge), `scope: global` — Knowledge пользователя запроса; Rules и
//!   Human — 422, чужое — 403/404. Ничего не пишет и записью в память не считается.
//! - **Каскад** (вопрос владельца: «не только вектор энкодера»):
//!   1. Кандидаты — объединение: действующие (`active`, `revisit`) insight той же области и заметки
//!      пространства записи и второго пространства (Knowledge при записи в решение, решение пути
//!      при `scope: global`) с dense-косинусом (лучший по точкам цели) от [`GEN_DENSE_MIN`]
//!      (`super::insights::InsightNear`, `super::insights::best_dense`); лексические — FTS
//!      ослабленным запросом из сильнейших ключей записи ([`crate::preprocess::keys`]: основы и
//!      пары с IDF по словарю FTS5, частые — 0, идентификаторы — MUST), до [`LEX_TOP`] на
//!      пространство; тот же нормализованный заголовок; **все** правила Rules пользователя
//!      ([`crate::works::rules::rules_all`]: их мало, их читает каждый дайджест).
//!   2. Признаки (`features::Features`): dense целиком; у правил и заметок — лучший dense по
//!      единицам (заголовок, предложения, пункты, строки — `features::units`; вектор единицы —
//!      `embed_query`, кэш по узлу и ревизии [`units::UnitCache`]: правила и заметки повторяются
//!      от записи к записи; срок признака — `units::UNITS_BUDGET`, по сроку у оставшихся
//!      кандидатов признака нет и `checks` без `units`; брошенный запрос не досчитывается —
//!      волна исправлений M8.10); покрытие веса ключей записи кандидатом и наоборот, MUST
//!      ([`crate::preprocess::rank::coverage`]); Jaccard 3-шинглов
//!      ([`crate::preprocess::rank::jaccard`]).
//!   3. Кросс-энкодер реранкера — только по запросу (`rerank: true`; модель — как у поиска с
//!      `rerank: on`), по [`RERANK_TOP`] сильнейшим кандидатам в пределах [`RERANK_MS`]; балл —
//!      признак для человека, в вердикт не входит (калибровка — `features`); нет модели, сбой или
//!      срок — без него (поле `rerank` ответа).
//!   4. Вердикт (`features::verdict`): `duplicate` | `possible` | без вердикта.
//! - **Ответ** 200 `{dedup: full | degraded, checks: [...], rerank: off | used | not_installed |
//!   failed | timeout, min_score, dedup_threshold, candidates: [{id, ref, kind: insight | note |
//!   rule, space: solution | knowledge | rules, title, path, status, certainty, insight_kind,
//!   verdict, reason: title | jaccard | vector | unit | words, score, features: {title, dense,
//!   unit, unit_text, cover, cover_keys, cover_back, must, must_total, jaccard, rerank}, from}]}`
//!   — дубли первыми, затем по силе причины, не больше `limit`. Без модели — `degraded`: заголовки
//!   и слова.
//!   Заголовки и единицы агенту — с маской секретов.
mod features;
mod units;

pub use units::UnitCache;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use zam_core::{Id, TargetKind};
use zam_index::{VectorFilter, VectorScope};
use zam_store::search::{DfTerm, FtsQuery, LightSearch, TargetFilter};
use zam_store::{
    Certainty, Db, DedupCandidate, Entry, EntryKind, EntryStatus, NodeKind, SpaceKind, get_entry,
    get_node, node_content, normalize_area, title_duplicates,
};

use self::features::{Features, Thresholds, Verdict};
use super::agent_view;
use super::entries::{check_size, check_title, unprocessable};
use super::insights::{InsightNear, best_dense, dedup_dense, target_scope};
use super::json_body;
use super::scope::{MemScope, Mode, Role, space_scope};
use crate::app::AppState;
use crate::attrib::attribution;
use crate::auth::Principal;
use crate::error::ApiError;
use crate::preprocess::keys::{self, Key};
use crate::preprocess::{idents, rank};
use crate::works::rules::rules_all;

/// Кандидатов в ответе по умолчанию.
pub const LIMIT_DEFAULT: usize = 10;
/// Кандидатов в ответе — не больше.
pub const LIMIT_MAX: usize = 20;
/// Порог просмотра из запроса — не ниже: ниже на bge-m3 идут несвязанные тексты.
pub const MIN_SCORE_FLOOR: f32 = 0.5;
/// Кандидат по вектору — от этого dense-косинуса (генерация каскада, не вердикт).
pub const GEN_DENSE_MIN: f32 = 0.55;
/// Кандидатов по вектору на пространство — не больше.
pub const GEN_DENSE_MAX: usize = 20;
/// Лексических кандидатов (FTS по ключам записи) на пространство — не больше.
pub const LEX_TOP: usize = 8;
/// Кандидатов на признаки — не больше (сильнейшие по генерации; правила — все).
pub const FEATURES_MAX: usize = 40;
/// Кросс-энкодер — по стольким сильнейшим кандидатам.
pub const RERANK_TOP: usize = 8;
/// Срок кросс-энкодера (загрузка и счёт), мс: на CPU — 1,5–10 с на 20 фрагментов, здесь
/// кандидатов не больше [`RERANK_TOP`]; не успел — порядок без него (M8.9 T11: 1500 → 5000).
pub const RERANK_MS: u64 = 5000;
/// Символов текста кандидата для ключей и Jaccard — не больше (длинная заметка — начало).
const TEXT_MAX_CHARS: usize = 8000;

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
    /// Кросс-энкодер (по умолчанию нет): балл — признак для человека, не вердикт.
    rerank: Option<bool>,
    /// И кандидаты без вердикта (разбор, калибровка).
    #[serde(default)]
    trace: bool,
}

/// Кандидат каскада.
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
    /// Текст для признаков.
    text: String,
    /// Ревизия узла (правило, заметка) — ключ кэша векторов единиц; у insight — нет.
    rev: Option<i64>,
    /// Insight пространства записи: его тот же заголовок — 409 при записи.
    blocks: bool,
    /// Откуда взят: `title`, `vector`, `words`, `rules`.
    from: Vec<&'static str>,
    f: Features,
    verdict: Verdict,
    reason: &'static str,
    score: Option<f64>,
}

impl Cand {
    /// Сила генерации (порядок до признаков).
    fn gen_strength(&self) -> f32 {
        if self.f.title {
            return 2.0;
        }
        self.f.dense.unwrap_or(0.0)
            + if self.from.contains(&"words") {
                0.05
            } else {
                0.0
            }
    }

    /// Предварительный балл для отбора кросс-энкодера.
    fn prelim(&self) -> f64 {
        let d = f64::from(self.f.dense.unwrap_or(0.0).max(self.f.unit.unwrap_or(0.0)));
        d + 0.2 * self.f.cover + if self.f.title { 1.0 } else { 0.0 }
    }

    fn json(&self) -> Value {
        let prefix = if self.kind == "insight" { "i" } else { "n" };
        let f = &self.f;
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
            "verdict": self.verdict.as_str(),
            "reason": self.reason,
            "score": self.score,
            "features": {
                "title": f.title,
                "dense": f.dense,
                "unit": f.unit,
                "unit_text": f.unit_text,
                "cover": f.cover,
                "cover_keys": f.cover_keys,
                "cover_back": f.cover_back,
                "must": f.must.0,
                "must_total": f.must.1,
                "jaccard": f.jaccard,
                "rerank": f.rerank,
            },
            "from": self.from,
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

/// Кандидаты по id.
#[derive(Default)]
struct Pool {
    items: Vec<Cand>,
    at: HashMap<Id, usize>,
}

impl Pool {
    /// Кандидат `id` (новый — из `make`) и отметка источника `from`.
    fn upsert(&mut self, id: Id, from: &'static str, make: impl FnOnce() -> Cand) -> &mut Cand {
        let i = match self.at.get(&id) {
            Some(i) => *i,
            None => {
                self.items.push(make());
                self.at.insert(id, self.items.len() - 1);
                self.items.len() - 1
            }
        };
        let c = &mut self.items[i];
        if !c.from.contains(&from) {
            c.from.push(from);
        }
        c
    }
}

/// Кандидат-insight записи `e` пространства `pl`.
fn insight_cand(e: &Entry, pl: &Place, blocks: bool) -> Cand {
    Cand {
        id: e.id,
        kind: "insight",
        space: pl.label,
        title: e.title.clone(),
        path: None,
        status: e.status.map(EntryStatus::as_str),
        certainty: e.certainty,
        insight_kind: e
            .data
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string),
        text: cut(&format!("{}\n{}", e.title, e.body)),
        rev: None,
        blocks,
        from: Vec::new(),
        f: Features::default(),
        verdict: Verdict::None,
        reason: "none",
        score: None,
    }
}

/// Текст до [`TEXT_MAX_CHARS`] символов.
fn cut(s: &str) -> String {
    s.chars().take(TEXT_MAX_CHARS).collect()
}

/// Живой insight `id` пространства `pl` области `area` со статусом `active`/`revisit`.
async fn live_insight(
    pl: &Place,
    id: Id,
    area: &Option<String>,
) -> Result<Option<Entry>, ApiError> {
    let e = match get_entry(&pl.db, id).await {
        Ok(e) => e,
        Err(zam_store::StoreError::NotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let ok = e.deleted_at.is_none()
        && e.kind == EntryKind::Insight
        && e.space_id == pl.space
        && &e.area == area
        && matches!(e.status, Some(EntryStatus::Active | EntryStatus::Revisit));
    Ok(ok.then_some(e))
}

/// Живая заметка `id` пространства `pl`: узел и текст для признаков.
async fn live_note(pl: &Place, id: Id) -> Result<Option<(zam_store::Node, String)>, ApiError> {
    let n = match get_node(&pl.db, id).await {
        Ok(n) => n,
        Err(zam_store::StoreError::NotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if n.deleted_at.is_some() || n.kind != NodeKind::Note || n.space_id != pl.space {
        return Ok(None);
    }
    let text = match node_content(&pl.db, n.id, None).await {
        Ok((_, t)) => t,
        Err(zam_store::StoreError::NotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let text = cut(&features::note_text(&text, n.l0.as_deref()));
    Ok(Some((n, text)))
}

/// Кандидат-заметка.
fn note_cand(n: zam_store::Node, text: String, label: &'static str) -> Cand {
    let title =
        n.l0.clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| n.name.clone());
    Cand {
        id: n.id,
        kind: "note",
        space: label,
        title,
        path: Some(n.path),
        status: None,
        certainty: n.certainty,
        insight_kind: None,
        rev: Some(n.current_rev),
        text,
        blocks: false,
        from: Vec::new(),
        f: Features::default(),
        verdict: Verdict::None,
        reason: "none",
        score: None,
    }
}

/// Ключ термина IDF (для объединения терминов нескольких текстов).
fn term_key(t: &DfTerm) -> String {
    format!("{t:?}")
}

/// Веса ключей текстов `texts` (модуль [`keys`]): IDF — по словарю FTS5 баз `dbs` (числа листов
/// складываются), один запрос на базу для всех терминов. Сбой базы — без её чисел.
async fn weigh_all(dbs: &[&Db], texts: &[&str]) -> Vec<Vec<Key>> {
    let cands: Vec<Vec<Key>> = texts
        .iter()
        .map(|t| keys::candidates(t, &idents::extract(t)))
        .collect();
    let mut terms: Vec<DfTerm> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for k in cands.iter().flatten() {
        let t = k.df_term();
        index.entry(term_key(&t)).or_insert_with(|| {
            terms.push(t);
            terms.len() - 1
        });
    }
    let mut n = 0u64;
    let mut df = vec![0u64; terms.len()];
    if !terms.is_empty() {
        for db in dbs {
            match zam_store::search::term_doc_freq(db, terms.clone()).await {
                Ok((tn, tdf)) => {
                    n += tn;
                    for (d, x) in df.iter_mut().zip(tdf) {
                        *d += x;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "IDF ключей для проверки похожих не прочитан"),
            }
        }
    }
    cands
        .into_iter()
        .map(|ks| {
            let d: Vec<u64> = ks
                .iter()
                .map(|k| index.get(&term_key(&k.df_term())).map_or(0, |i| df[*i]))
                .collect();
            keys::weigh(ks, n, &d, |_| false)
        })
        .collect()
}

/// Векторы единиц заданий `jobs` ([`units::unit_vectors`]: кэш по узлу и ревизии, `embed_query`
/// недостающих в пределах [`units::UNITS_BUDGET`], брошенный запрос — `stop`); `None` — модели
/// нет или сбой.
async fn embed_units(
    st: &AppState,
    jobs: Vec<units::UnitJob>,
    stop: units::Abandon,
) -> Option<units::UnitsOut> {
    st.index.vector_available().ok()?;
    let emb = st.index.embedder.clone()?;
    let cache = st.similar_units.clone();
    let until = Instant::now() + units::UNITS_BUDGET;
    let run = move || {
        let mut embed = |t: &str| emb.embed_query(t).map(|e| e.dense);
        units::unit_vectors(&jobs, &cache, &mut embed, until, &stop)
    };
    match tokio::task::spawn_blocking(run).await {
        Ok(Ok(m)) => {
            if !m.complete {
                tracing::info!(
                    embedded = m.embedded,
                    "проверка похожих: срок признака единиц вышел — часть кандидатов без него"
                );
            }
            Some(m)
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "эмбеддинги единиц для проверки похожих не удались");
            None
        }
        Err(j) => {
            tracing::error!(
                panic = j.is_panic(),
                "эмбеддинги единиц для проверки похожих аварийно завершились"
            );
            None
        }
    }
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
    similar_in_scope(st, p, headers, &space, sc, req).await
}

pub(crate) async fn for_team(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    title: String,
    body: String,
) -> Result<Value, ApiError> {
    let sc = space_scope(st, p, headers, "team", Mode::Read).await?;
    let req = SimilarReq {
        title,
        body,
        area: None,
        scope: None,
        min_score: None,
        limit: Some(LIMIT_DEFAULT),
        rerank: None,
        trace: false,
    };
    similar_in_scope(st.clone(), p.clone(), headers.clone(), "team", sc, req)
        .await
        .map(|Json(v)| v)
}

async fn similar_in_scope(
    st: AppState,
    p: Principal,
    headers: HeaderMap,
    source: &str,
    sc: MemScope,
    req: SimilarReq,
) -> Result<Json<Value>, ApiError> {
    // клиент оборвал запрос — счёт единиц в блокирующем потоке останавливается (страж — до конца
    // обработчика)
    let (abandon, _abandon_guard) = units::Abandon::new();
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
    let record = format!("{}\n{}", req.title.trim(), req.body);

    // пространства insight и заметок: записи и второе — при записи в решение Knowledge
    // пользователя, при `scope: global` из решения — решение пути (на чтение оно уже проверено)
    let is_team = matches!(sc.role, Role::Team(_));
    let label = |k: SpaceKind| match k {
        _ if is_team => "team",
        SpaceKind::Knowledge => "knowledge",
        _ => "solution",
    };
    let mut places = vec![Place {
        db: sc.db.clone(),
        owner: sc.owner,
        space: sc.space.id,
        label: label(sc.space.kind),
    }];
    let other = if is_team {
        None
    } else if sc.space.kind == SpaceKind::Solution {
        space_scope(&st, &p, &headers, "knowledge", Mode::Read)
            .await
            .ok()
    } else {
        space_scope(&st, &p, &headers, source, Mode::Read)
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
    let rules = if is_team {
        None
    } else {
        space_scope(&st, &p, &headers, "rules", Mode::Read)
            .await
            .ok()
    };

    // ключи записи: IDF по словарям всех баз области (база — одна на владельца)
    let mut owners: Vec<Id> = Vec::new();
    let mut dbs: Vec<&Db> = Vec::new();
    let all = places
        .iter()
        .map(|pl| (pl.owner, &pl.db))
        .chain(rules.iter().map(|r| (r.owner, &r.db)));
    for (owner, db) in all {
        if !owners.contains(&owner) {
            owners.push(owner);
            dbs.push(db);
        }
    }
    let rkeys = weigh_all(&dbs, &[&record]).await.pop().unwrap_or_default();

    let dense = dedup_dense(&st, &req.title, &req.body).await;
    let mut vector_ok = dense.is_some();
    let mut checks: Vec<&'static str> = vec!["title", "words"];

    // 1. кандидаты
    let mut pool = Pool::default();
    for (i, pl) in places.iter().enumerate() {
        let target = i == 0;
        let mut found: Vec<DedupCandidate> =
            title_duplicates(&pl.db, pl.space, &req.title, area.as_deref()).await?;
        if let Some(d) = &dense {
            let near = InsightNear {
                db: &pl.db,
                owner: pl.owner,
                space: pl.space,
                area: &area,
            };
            vector_ok &= near
                .candidates(&st, d, GEN_DENSE_MIN, GEN_DENSE_MAX, &mut found)
                .await?;
        }
        for c in found {
            let Some(e) = live_insight(pl, c.id, &area).await? else {
                continue;
            };
            let from = if c.reason == "title" {
                "title"
            } else {
                "vector"
            };
            let x = pool.upsert(e.id, from, || insight_cand(&e, pl, target));
            if c.reason == "title" {
                x.f.title = true;
            }
            if let Some(s) = c.score {
                x.f.dense = Some(x.f.dense.map_or(s, |d| d.max(s)));
            }
        }
        if let Some(d) = &dense {
            let filter = VectorFilter {
                scopes: vec![VectorScope {
                    user_id: pl.owner,
                    space_ids: vec![pl.space],
                }],
                kinds: vec!["note".into()],
                ..VectorFilter::default()
            };
            match best_dense(&st, d, &filter, TargetKind::Node).await {
                Some(best) => {
                    for (id, s) in best.into_iter().filter(|h| h.1 >= GEN_DENSE_MIN) {
                        if let Some((n, text)) = live_note(pl, id).await? {
                            let x = pool.upsert(id, "vector", || note_cand(n, text, pl.label));
                            x.f.dense = Some(s);
                        }
                    }
                }
                None => vector_ok = false,
            }
        }
        // лексические кандидаты: FTS ослабленным запросом из сильнейших ключей записи
        let query = if rkeys.is_empty() {
            req.title.clone()
        } else {
            keys::top_query(&rkeys)
        };
        let q = FtsQuery {
            text: query
                .chars()
                .take(zam_store::search::QUERY_MAX_CHARS)
                .collect(),
            space_ids: vec![pl.space],
            path_prefix: None,
            top_k: LEX_TOP * 3,
            targets: TargetFilter {
                kinds: vec!["insight".into(), "note".into()],
                statuses: vec!["active".into(), "revisit".into()],
                ..TargetFilter::default()
            },
            alias_groups: Vec::new(),
            drop_stop_words: true,
        };
        let light = LightSearch {
            channel_depth: LEX_TOP * 3,
            snippets: false,
            any_terms: true,
        };
        let hits = match zam_store::search::search_fts_channels_light(&pl.db, q, light).await {
            Ok(ch) => ch.bm25,
            Err(e) => {
                tracing::warn!(error = %e, "лексические кандидаты проверки похожих не найдены");
                Vec::new()
            }
        };
        let mut taken = 0usize;
        for h in hits {
            if taken >= LEX_TOP {
                break;
            }
            let id = h.target.id;
            if pool.at.contains_key(&id) {
                pool.upsert(id, "words", || unreachable!("кандидат уже есть"));
                taken += 1;
                continue;
            }
            match h.target.kind {
                TargetKind::Entry => {
                    if let Some(e) = live_insight(pl, id, &area).await? {
                        pool.upsert(id, "words", || insight_cand(&e, pl, target));
                        taken += 1;
                    }
                }
                TargetKind::Node => {
                    if let Some((n, text)) = live_note(pl, id).await? {
                        pool.upsert(id, "words", || note_cand(n, text, pl.label));
                        taken += 1;
                    }
                }
                _ => {}
            }
        }
    }
    // сильнейшие по генерации — до предела; правила добавляются все
    pool.items.sort_by(|a, b| {
        b.gen_strength()
            .total_cmp(&a.gen_strength())
            .then(a.id.cmp(&b.id))
    });
    pool.items.truncate(FEATURES_MAX);
    pool.at = pool
        .items
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id, i))
        .collect();
    if let Some(r) = &rules {
        let (all, vector) = rules_all(
            &st,
            &r.db,
            r.owner,
            r.space.id,
            &req.title,
            dense.as_deref(),
        )
        .await?;
        vector_ok &= vector || dense.is_none();
        for x in all {
            let text = cut(&features::note_text(&x.text, x.node.l0.as_deref()));
            let c = pool.upsert(x.node.id, "rules", || Cand {
                id: x.node.id,
                kind: "rule",
                space: "rules",
                title: x.title.clone(),
                path: Some(x.node.path.clone()),
                status: None,
                certainty: x.node.certainty,
                insight_kind: None,
                rev: Some(x.node.current_rev),
                text,
                blocks: false,
                from: Vec::new(),
                f: Features::default(),
                verdict: Verdict::None,
                reason: "none",
                score: None,
            });
            c.f.title |= x.same_title;
            if x.score.is_some() {
                c.f.dense = x.score;
            }
        }
    }

    // 2. признаки: лексика
    let cand_texts: Vec<&str> = pool.items.iter().map(|c| c.text.as_str()).collect();
    let ckeys = weigh_all(&dbs, &cand_texts).await;
    let must_total = rkeys.iter().filter(|k| k.must).count();
    for (c, ck) in pool.items.iter_mut().zip(&ckeys) {
        let (cover, hits, musts) = rank::coverage(&rkeys, &c.text);
        c.f.cover = cover;
        c.f.cover_keys = hits;
        c.f.must = (musts.len(), must_total);
        c.f.cover_back = rank::coverage(ck, &record).0;
        c.f.jaccard = rank::jaccard(&record, &c.text);
    }
    // единицы: лучший dense по заголовку и единицам правила или заметки (многопунктовые тексты;
    // у insight — одна мысль, его сходство целиком не ниже лучшего по единицам — калибровка);
    // сильнейшие кандидаты — первыми: срок признака достаётся им
    if let Some(d) = &dense {
        let mut order: Vec<usize> = (0..pool.items.len())
            .filter(|i| pool.items[*i].rev.is_some())
            .collect();
        order.sort_by(|a, b| pool.items[*b].prelim().total_cmp(&pool.items[*a].prelim()));
        let jobs: Vec<units::UnitJob> = order
            .iter()
            .map(|i| {
                let c = &pool.items[*i];
                units::UnitJob {
                    node: (c.id, c.rev.unwrap_or_default()),
                    units: features::units(&c.title, &c.text),
                }
            })
            .collect();
        match embed_units(&st, jobs, abandon).await {
            Some(out) => {
                if out.complete {
                    checks.push("units");
                }
                for (i, vecs) in order.into_iter().zip(out.vecs) {
                    let best = vecs.into_iter().flatten().max_by(|a, b| {
                        features::cosine(d, &a.1).total_cmp(&features::cosine(d, &b.1))
                    });
                    if let Some((u, v)) = best {
                        let c = &mut pool.items[i];
                        c.f.unit = Some(features::cosine(d, &v));
                        c.f.unit_text = Some(u);
                    }
                }
            }
            None => vector_ok = false,
        }
    }
    if vector_ok {
        checks.insert(1, "vector");
    }

    // 3. кросс-энкодер по сильнейшим — только по запросу: в вердикт не входит (калибровка), а на
    // CPU пара идёт около секунды, и брошенный по сроку инференс досчитывается, тормозя
    // следующие записи
    let device = st.index.device.as_ref().map(|d| d.device);
    let mut rerank_state = if req.rerank.unwrap_or(false) {
        "on"
    } else {
        "off"
    };
    if rerank_state == "on" && !pool.items.is_empty() {
        let mut order: Vec<usize> = (0..pool.items.len()).collect();
        order.sort_by(|a, b| pool.items[*b].prelim().total_cmp(&pool.items[*a].prelim()));
        let top = if req.trace {
            order.len()
        } else {
            RERANK_TOP.min(order.len())
        };
        order.truncate(top);
        let until = Instant::now() + Duration::from_millis(RERANK_MS);
        // калибровка (`trace`) ждёт загрузку и кросс-энкодер без срока
        let loaded = if req.trace {
            Ok(st.rerank.get(device).await)
        } else {
            tokio::time::timeout_at(until.into(), st.rerank.get(device)).await
        };
        rerank_state = match loaded {
            Err(_) => "timeout",
            Ok(Err(w)) if w == crate::rerank::WARN_NOT_INSTALLED => "not_installed",
            Ok(Err(_)) => "failed",
            Ok(Ok(r)) => {
                let texts: Vec<String> =
                    order.iter().map(|i| pool.items[*i].text.clone()).collect();
                let run = crate::rerank::score(r, record.clone(), texts, st.cfg.ml.rerank_tokens);
                let res = if req.trace {
                    Ok(run.await)
                } else {
                    tokio::time::timeout_at(until.into(), run).await
                };
                match res {
                    Err(_) => "timeout",
                    Ok(Err(_)) => "failed",
                    Ok(Ok(scores)) => {
                        for (i, s) in order.iter().zip(scores) {
                            pool.items[*i].f.rerank = Some(s);
                        }
                        checks.push("rerank");
                        "used"
                    }
                }
            }
        };
    }
    if rerank_state == "on" {
        // кандидатов нет — нечего оценивать
        rerank_state = "off";
    }

    // 4. вердикт
    let th = Thresholds::new(st.cfg.insights.dedup_threshold, min_score);
    for c in &mut pool.items {
        let (v, reason, score) = features::verdict(&c.f, &th, c.blocks);
        c.verdict = v;
        c.reason = reason;
        c.score = score;
    }
    let mut out: Vec<Cand> = pool
        .items
        .into_iter()
        .filter(|c| req.trace || c.verdict != Verdict::None)
        .collect();
    let rank_of = |v: Verdict| match v {
        Verdict::Duplicate => 0,
        Verdict::Possible => 1,
        Verdict::None => 2,
    };
    out.sort_by(|a, b| {
        rank_of(a.verdict)
            .cmp(&rank_of(b.verdict))
            .then(
                b.score
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&a.score.unwrap_or(f64::INFINITY)),
            )
            .then(b.prelim().total_cmp(&a.prelim()))
            .then(a.id.cmp(&b.id))
    });
    if !req.trace {
        out.truncate(limit);
    }
    for c in &mut out {
        agent_view::view_in_place(&p, &mut c.title);
        if let Some(u) = &mut c.f.unit_text {
            agent_view::view_in_place(&p, u);
        }
    }
    let mode = if vector_ok { "full" } else { "degraded" };
    Ok(Json(json!({
        "dedup": mode,
        "checks": checks,
        "rerank": rerank_state,
        "min_score": min_score,
        "dedup_threshold": st.cfg.insights.dedup_threshold,
        "candidates": out.iter().map(Cand::json).collect::<Vec<_>>(),
    })))
}
